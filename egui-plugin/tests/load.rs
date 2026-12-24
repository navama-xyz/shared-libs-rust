//! Loads the example plugin (examples/hello_plugin.rs, built by `cargo test`)
//! and talks to it through the interface.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use egui_plugin::host::{self, Bridge, LoadError};
use egui_plugin::{InfoError, info};
use serde_json::json;

/// target/<profile>/examples/libhello_plugin.so: found by walking up from this
/// test's executable, wherever this cargo version puts it.
fn hello_plugin() -> PathBuf {
    let exe = std::env::current_exe().unwrap();
    exe.ancestors()
        .map(|dir| dir.join("examples").join("libhello_plugin.so"))
        .find(|p| p.exists())
        .expect("examples/libhello_plugin.so (built by cargo test)")
}

#[test]
fn reads_the_record_without_loading() {
    let info = info::read_file(&hello_plugin()).unwrap();
    assert_eq!(info.id, "hello");
    assert_eq!(info.name, "Hello");
    assert_eq!(info.version, env!("CARGO_PKG_VERSION"));
    assert_eq!(info.author, "NAVAMA.xyz");
    assert_eq!(info.feature, "hello");
    assert_eq!(info.interface, egui_plugin::INTERFACE_VERSION);
}

#[test]
fn a_plugin_calls_the_app_from_its_thread() {
    let bridge = Bridge::new(|| {});
    let plugin = host::load(&hello_plugin(), "hello", bridge.clone()).unwrap();
    assert_eq!(plugin.info.id, "hello");

    // Play the app's UI thread: answer requests as they come.
    let mut done = None;
    let deadline = Instant::now() + Duration::from_secs(10);
    while done.is_none() && Instant::now() < deadline {
        for request in bridge.take() {
            let method = request.method.clone();
            match method.as_str() {
                "greeting" => {
                    assert_eq!(request.params, json!({ "from": "hello" }));
                    request.respond(Ok(json!("hi there")));
                }
                "done" => {
                    done = Some(request.params.clone());
                    request.respond(Ok(json!(null)));
                }
                other => request.respond(Err(format!("unknown method {other}"))),
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(done, Some(json!({ "got": "hi there" })));
    drop(plugin); // stops it and unloads it
}

#[test]
fn refuses_a_plugin_for_another_feature() {
    let err = host::load(&hello_plugin(), "mcp", Bridge::new(|| {})).err().unwrap();
    assert!(matches!(err, LoadError::WrongFeature { .. }));
    assert_eq!(err.to_string(), "This plugin provides \"hello\", not \"mcp\".");
}

#[test]
fn refuses_a_library_without_the_record() {
    // A real shared library that is not a plugin.
    let libc = ["/usr/lib64/libc.so.6", "/lib/x86_64-linux-gnu/libc.so.6"]
        .into_iter()
        .map(PathBuf::from)
        .find(|p| p.exists());
    if let Some(libc) = libc {
        assert_eq!(info::read_file(&libc), Err(InfoError::NoRecord));
    }
}
