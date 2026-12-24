//! The C side of the interface: entry point names and types, and the host
//! functions an app gives a plugin. Only C types cross the boundary; data
//! travels as NUL-terminated UTF-8 JSON.

use std::ffi::{c_char, c_void};

/// `extern "C" fn() -> u32`: the interface version the plugin implements.
pub const SYMBOL_INTERFACE: &str = "egui_plugin_interface_version";
/// `unsafe extern "C" fn(*const HostApi) -> *mut c_void`: starts the plugin;
/// null means it could not start.
pub const SYMBOL_START: &str = "egui_plugin_start";
/// `unsafe extern "C" fn(*mut c_void)`: stops the plugin started with that state.
pub const SYMBOL_STOP: &str = "egui_plugin_stop";

/// Every entry point a legitimate plugin exports.
pub const REQUIRED_SYMBOLS: [&str; 3] = [SYMBOL_INTERFACE, SYMBOL_START, SYMBOL_STOP];

pub type InterfaceFn = unsafe extern "C" fn() -> u32;
pub type StartFn = unsafe extern "C" fn(host: *const HostApi) -> *mut c_void;
pub type StopFn = unsafe extern "C" fn(state: *mut c_void);

/// What an app gives a plugin when it starts it. It stays valid until the
/// plugin is stopped.
#[repr(C)]
pub struct HostApi {
    /// The interface version the app implements.
    pub interface_version: u32,
    /// The app's own pointer, passed back to `call`.
    pub ctx: *mut c_void,
    /// Sends a request (`{"method": …, "params": …}`) and waits for the
    /// answer (`{"result": …}` or `{"error": …}`), which the plugin gives
    /// back with `free`. Safe to call from any of the plugin's threads, but
    /// not from inside `egui_plugin_start` (the app answers on its UI thread,
    /// which is busy starting the plugin then).
    pub call: unsafe extern "C" fn(ctx: *mut c_void, request: *const c_char) -> *mut c_char,
    /// Frees an answer from `call`.
    pub free: unsafe extern "C" fn(text: *mut c_char),
}
