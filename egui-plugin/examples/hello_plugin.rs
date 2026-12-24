//! A minimal plugin for the tests (tests/load.rs): on start it asks the app
//! for "greeting", then tells the app what it got with "done".

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;

use egui_plugin::plugin::{Host, Running, StartResult};
use serde_json::json;

egui_plugin::export_plugin! {
    id: "hello",
    name: "Hello",
    version: env!("CARGO_PKG_VERSION"),
    author: "NAVAMA.xyz",
    description: "Says hello to the app (a test plugin).",
    feature: "hello",
    start: start,
}

struct Hello {
    stopped: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Running for Hello {
    fn stop(mut self: Box<Self>) {
        self.stopped.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn start(host: Host) -> StartResult {
    let stopped = Arc::new(AtomicBool::new(false));
    let flag = stopped.clone();
    let thread = std::thread::spawn(move || {
        let greeting = host.call("greeting", json!({ "from": "hello" }));
        if !flag.load(Ordering::SeqCst) {
            let _ = host.call("done", json!({ "got": greeting.unwrap_or_else(|e| e.into()) }));
        }
    });
    Ok(Box::new(Hello { stopped, thread: Some(thread) }))
}
