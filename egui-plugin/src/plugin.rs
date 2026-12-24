//! The plugin's side: [`Host`] to call the app, and [`Running`] for what a
//! started plugin keeps. See [`crate::export_plugin!`].

use std::ffi::{CStr, CString, c_char, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};

use serde_json::{Value, json};

use crate::INTERFACE_VERSION;
use crate::abi::HostApi;

/// The app, as a plugin sees it. Cheap to clone and usable from any of the
/// plugin's threads, until the plugin is stopped.
#[derive(Clone, Copy)]
pub struct Host {
    ctx: *mut c_void,
    call: unsafe extern "C" fn(*mut c_void, *const c_char) -> *mut c_char,
    free: unsafe extern "C" fn(*mut c_char),
}

// The app's `call` is thread-safe by contract (abi::HostApi).
unsafe impl Send for Host {}
unsafe impl Sync for Host {}

impl Host {
    /// Calls the app and waits for its answer. Don't call it from `start`
    /// itself: start a thread first (the app answers on its UI thread).
    pub fn call(&self, method: &str, params: Value) -> Result<Value, String> {
        let request = json!({ "method": method, "params": params }).to_string();
        let request = CString::new(request).map_err(|e| e.to_string())?;
        let answer = unsafe {
            let raw = (self.call)(self.ctx, request.as_ptr());
            if raw.is_null() {
                return Err("the app gave no answer".into());
            }
            let text = CStr::from_ptr(raw).to_string_lossy().into_owned();
            (self.free)(raw);
            text
        };
        let answer: Value = serde_json::from_str(&answer).map_err(|e| e.to_string())?;
        match (answer.get("result"), answer.get("error")) {
            (_, Some(error)) => Err(error.as_str().map_or_else(|| error.to_string(), str::to_owned)),
            (Some(result), None) => Ok(result.clone()),
            (None, None) => Err("the app's answer has no result".into()),
        }
    }
}

/// A started plugin. `stop` must end everything the plugin started (its
/// threads may not call the app afterwards).
pub trait Running: Send {
    fn stop(self: Box<Self>);
}

/// What a plugin's start function returns.
pub type StartResult = Result<Box<dyn Running>, String>;

/// `egui_plugin_start`, written by [`crate::export_plugin!`].
///
/// # Safety
/// `host` must be null or point to a valid `HostApi` that outlives the plugin.
#[doc(hidden)]
pub unsafe fn __start(host: *const HostApi, start: fn(Host) -> StartResult) -> *mut c_void {
    let Some(api) = (unsafe { host.as_ref() }) else {
        return std::ptr::null_mut();
    };
    if api.interface_version != INTERFACE_VERSION {
        return std::ptr::null_mut();
    }
    let host = Host { ctx: api.ctx, call: api.call, free: api.free };
    match catch_unwind(AssertUnwindSafe(|| start(host))) {
        Ok(Ok(running)) => Box::into_raw(Box::new(running)).cast(),
        _ => std::ptr::null_mut(),
    }
}

/// `egui_plugin_stop`, written by [`crate::export_plugin!`].
///
/// # Safety
/// `state` must be null or what `__start` returned, stopped only once.
#[doc(hidden)]
pub unsafe fn __stop(state: *mut c_void) {
    if state.is_null() {
        return;
    }
    let running = unsafe { Box::from_raw(state.cast::<Box<dyn Running>>()) };
    let _ = catch_unwind(AssertUnwindSafe(move || running.stop()));
}
