//! The app's side: [`load`] a plugin file and answer its requests through a
//! [`Bridge`].
//!
//! A plugin calls the app from its own threads; the bridge queues each
//! request, wakes the app (e.g. `egui::Context::request_repaint`) and waits.
//! The app takes the queued [`Request`]s on its UI thread, once a frame, and
//! answers each one, right away or a few frames later (a screenshot, say).

use std::ffi::{CStr, CString, c_char, c_void};
use std::fmt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::{Arc, Mutex, mpsc};
use std::thread::ThreadId;
use std::time::Duration;

use serde_json::{Value, json};

use crate::abi::{self, HostApi, InterfaceFn, StartFn, StopFn};
use crate::info::{self, Info, InfoError};
use crate::INTERFACE_VERSION;

/// How long a plugin's call waits for the app before it gives up.
const CALL_TIMEOUT: Duration = Duration::from_secs(60);

/// A plugin's request, waiting for the app's answer.
pub struct Request {
    pub method: String,
    pub params: Value,
    reply: mpsc::Sender<Result<Value, String>>,
}

impl Request {
    /// Answers it (the plugin is waiting). Dropping a request unanswered
    /// answers it with an error.
    pub fn respond(self, answer: Result<Value, String>) {
        let _ = self.reply.send(answer);
    }
}

/// Carries a plugin's requests to the app's UI thread.
pub struct Bridge {
    queue: Mutex<Vec<Request>>,
    wake: Box<dyn Fn() + Send + Sync>,
    /// The thread the app answers on; a call from it would wait forever.
    ui_thread: Mutex<Option<ThreadId>>,
}

impl Bridge {
    /// `wake` is called whenever a request arrives, from the plugin's thread.
    pub fn new(wake: impl Fn() + Send + Sync + 'static) -> Arc<Self> {
        Arc::new(Self { queue: Mutex::new(Vec::new()), wake: Box::new(wake), ui_thread: Mutex::new(None) })
    }

    /// The requests that arrived since the last call; answer each one.
    pub fn take(&self) -> Vec<Request> {
        std::mem::take(&mut *self.queue.lock().unwrap_or_else(|e| e.into_inner()))
    }

    /// Handles one request text from a plugin; returns the answer text.
    fn call(&self, request: &str) -> String {
        let answer = self.call_value(request);
        match answer {
            Ok(result) => json!({ "result": result }),
            Err(error) => json!({ "error": error }),
        }
        .to_string()
    }

    fn call_value(&self, request: &str) -> Result<Value, String> {
        if *self.ui_thread.lock().unwrap_or_else(|e| e.into_inner()) == Some(std::thread::current().id()) {
            return Err("a plugin must call the app from its own thread, not from start".into());
        }
        let request: Value = serde_json::from_str(request).map_err(|e| format!("bad request: {e}"))?;
        let method = request
            .get("method")
            .and_then(Value::as_str)
            .ok_or("bad request: no method")?
            .to_owned();
        let params = request.get("params").cloned().unwrap_or(Value::Null);
        let (reply, answer) = mpsc::channel();
        self.queue.lock().unwrap_or_else(|e| e.into_inner()).push(Request { method, params, reply });
        (self.wake)();
        match answer.recv_timeout(CALL_TIMEOUT) {
            Ok(answer) => answer,
            Err(mpsc::RecvTimeoutError::Timeout) => Err("the app did not answer in time".into()),
            Err(mpsc::RecvTimeoutError::Disconnected) => Err("the app dropped the request".into()),
        }
    }
}

unsafe extern "C" fn host_call(ctx: *mut c_void, request: *const c_char) -> *mut c_char {
    let answer = catch_unwind(AssertUnwindSafe(|| {
        let bridge = unsafe { &*ctx.cast::<Bridge>() };
        let request = if request.is_null() {
            String::new()
        } else {
            unsafe { CStr::from_ptr(request) }.to_string_lossy().into_owned()
        };
        bridge.call(&request)
    }))
    .unwrap_or_else(|_| json!({ "error": "the app failed on this request" }).to_string());
    CString::new(answer).unwrap_or_default().into_raw()
}

unsafe extern "C" fn host_free(text: *mut c_char) {
    if !text.is_null() {
        drop(unsafe { CString::from_raw(text) });
    }
}

/// Why a plugin could not be loaded.
#[derive(Debug)]
pub enum LoadError {
    /// The file is not a usable plugin (checked without loading it).
    Info(InfoError),
    /// It provides another feature than the one asked for.
    WrongFeature { wanted: String, found: String },
    /// The system could not load the library.
    Library(String),
    /// Loaded, but its entry points disagree with its record.
    Interface(u32),
    /// Its start function failed.
    Start,
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LoadError::Info(e) => e.fmt(f),
            LoadError::WrongFeature { wanted, found } => {
                write!(f, "This plugin provides \"{found}\", not \"{wanted}\".")
            }
            LoadError::Library(why) => write!(f, "The plugin could not be loaded: {why}"),
            LoadError::Interface(v) => write!(
                f,
                "The plugin reports interface version {v}; this app uses version {INTERFACE_VERSION}."
            ),
            LoadError::Start => write!(f, "The plugin could not start."),
        }
    }
}

impl std::error::Error for LoadError {}

/// A loaded, started plugin. Dropping it stops the plugin, then unloads it.
pub struct Plugin {
    pub info: Info,
    state: *mut c_void,
    stop: StopFn,
    // Kept alive while the plugin runs: it holds pointers to both.
    _host: Box<HostApi>,
    _bridge: Arc<Bridge>,
    // Last, so the library is unloaded after everything else.
    _library: libloading::Library,
}

impl Drop for Plugin {
    fn drop(&mut self) {
        unsafe { (self.stop)(self.state) };
    }
}

/// Loads the plugin at `path` for `feature` and starts it, answering its
/// requests through `bridge`. Call it on the thread that answers them (the
/// app's UI thread). The file is checked first without loading it (FR-40).
pub fn load(path: &Path, feature: &str, bridge: Arc<Bridge>) -> Result<Plugin, LoadError> {
    let info = info::read_file(path).map_err(LoadError::Info)?;
    if info.feature != feature {
        return Err(LoadError::WrongFeature { wanted: feature.into(), found: info.feature });
    }
    *bridge.ui_thread.lock().unwrap_or_else(|e| e.into_inner()) = Some(std::thread::current().id());

    // Loading runs the library's initialisers: the user agreed to that when
    // installing it (FR-39).
    let library = unsafe { libloading::Library::new(path) }.map_err(|e| LoadError::Library(e.to_string()))?;
    let symbol = |name: &str| format!("{name}\0").into_bytes();
    let (interface, start, stop) = unsafe {
        let interface = *library
            .get::<InterfaceFn>(&symbol(abi::SYMBOL_INTERFACE))
            .map_err(|e| LoadError::Library(e.to_string()))?;
        let start = *library
            .get::<StartFn>(&symbol(abi::SYMBOL_START))
            .map_err(|e| LoadError::Library(e.to_string()))?;
        let stop = *library
            .get::<StopFn>(&symbol(abi::SYMBOL_STOP))
            .map_err(|e| LoadError::Library(e.to_string()))?;
        (interface, start, stop)
    };
    let version = unsafe { interface() };
    if version != INTERFACE_VERSION {
        return Err(LoadError::Interface(version));
    }

    let host = Box::new(HostApi {
        interface_version: INTERFACE_VERSION,
        ctx: Arc::as_ptr(&bridge).cast_mut().cast(),
        call: host_call,
        free: host_free,
    });
    let state = unsafe { start(&*host) };
    if state.is_null() {
        return Err(LoadError::Start);
    }
    Ok(Plugin { info, state, stop, _host: host, _bridge: bridge, _library: library })
}
