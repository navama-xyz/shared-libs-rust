//! An MCP server for egui apps (md-editor RD v0.7 FR-42 to FR-45), run as an
//! [`egui_plugin`] plugin.
//!
//! The app starts with the plugin loaded (md-editor: `md-editor --mcp`); an
//! AI agent talks to it in the Model Context Protocol, JSON-RPC over the
//! process's standard input and output, one message per line. Each MCP tool
//! becomes requests to the app's automation hooks (see [`HOST_METHODS`]).
//!
//! A plugin crate is a few lines:
//!
//! ```ignore
//! egui_mcp::egui_plugin::export_plugin! {
//!     id: "mcp", name: "MCP server", version: env!("CARGO_PKG_VERSION"),
//!     author: "NAVAMA.xyz", description: "Lets AI agents drive the app.",
//!     feature: "mcp", start: start,
//! }
//!
//! fn start(host: egui_mcp::egui_plugin::plugin::Host) -> egui_mcp::egui_plugin::plugin::StartResult {
//!     egui_mcp::start(host, egui_mcp::Server { name: "md-editor", version: env!("CARGO_PKG_VERSION"), instructions: "…" })
//! }
//! ```
//!
//! It is written for MCP's stdio transport without an async runtime: one
//! thread reads requests and answers them in order.

pub use egui_plugin;

mod protocol;
mod recording;
mod tools;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use egui_plugin::plugin::{Host, Running, StartResult};

/// The app's automation hooks this server calls (answered by the app through
/// its `egui_plugin::host::Bridge`):
///
/// | Method | Used for |
/// |---|---|
/// | `app.info` | the app's name and version |
/// | `state.get` | `get_state` |
/// | `commands.list`, `command.run` | `list_commands`, `run_command` |
/// | `layout.get` | `get_layout`, `click_part` |
/// | `input.send` | pointer, keyboard and text tools |
/// | `screenshot` | `screenshot` |
/// | `status.set` | `{connected}` while an agent is connected, `{recording}` while recording |
/// | `app.quit` | the agent closed standard input: the app saves and closes |
/// | `recording.prepare`, `recording.start`, `recording.stop` | `start_recording`, `stop_recording` |
pub const HOST_METHODS: [&str; 12] = [
    "app.info",
    "app.quit",
    "state.get",
    "commands.list",
    "command.run",
    "layout.get",
    "input.send",
    "screenshot",
    "status.set",
    "recording.prepare",
    "recording.start",
    "recording.stop",
];

/// What the server tells the agent about itself.
#[derive(Clone, Copy)]
pub struct Server {
    pub name: &'static str,
    pub version: &'static str,
    /// Shown to the agent when it connects: how to use the tools well.
    pub instructions: &'static str,
}

struct Mcp {
    stopped: Arc<AtomicBool>,
}

impl Running for Mcp {
    fn stop(self: Box<Self>) {
        // The reader thread is blocked on standard input; it ends when the
        // agent closes it, or with the process.
        self.stopped.store(true, Ordering::SeqCst);
    }
}

/// Starts the MCP server on standard input and output.
pub fn start(host: Host, server: Server) -> StartResult {
    let stopped = Arc::new(AtomicBool::new(false));
    let flag = stopped.clone();
    std::thread::Builder::new()
        .name("egui-mcp".into())
        .spawn(move || protocol::serve(host, server, flag))
        .map_err(|e| e.to_string())?;
    Ok(Box::new(Mcp { stopped }))
}
