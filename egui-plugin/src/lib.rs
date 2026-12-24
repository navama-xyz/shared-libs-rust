//! A plugin interface for egui apps (md-editor RD v0.7 FR-40, D-069, D-070).
//!
//! A plugin is a Linux x86_64 shared library (`.so`). It is legitimate only
//! if it carries:
//!
//! 1. an **information record** as plain data, in the ELF section
//!    [`INFO_SECTION`]: id, name, version, author, description, the interface
//!    version it implements and the feature it provides. An app reads it with
//!    [`info::read_file`] *without loading the library*, so it can show the
//!    plugin to the user before any of its code runs;
//! 2. the three **C entry points** in [`abi`]: one that reports the interface
//!    version, one that starts the plugin with the app's host functions and
//!    one that stops it.
//!
//! App and plugin talk in JSON through those functions: the plugin calls the
//! app with `{"method": …, "params": …}` and gets `{"result": …}` or
//! `{"error": …}` back. Nothing crosses the boundary but C types and JSON
//! text, so a plugin built with another compiler or other crate versions
//! works with any app that implements the same [`INTERFACE_VERSION`].
//!
//! A plugin is written with [`export_plugin!`] and the [`plugin`] module; an
//! app loads one with [`host::load`] and answers its requests through a
//! [`host::Bridge`].
//!
//! This crate has no egui dependency, so the interface doesn't change with
//! egui versions.

pub mod abi;
pub mod host;
pub mod info;
pub mod plugin;

pub use info::{Info, InfoError};

/// The version of this interface. An app loads only plugins that implement
/// the same one.
pub const INTERFACE_VERSION: u32 = 1;

/// The ELF section that holds a plugin's information record.
pub const INFO_SECTION: &str = ".egui_plugin_info";

/// The first line of the information record.
pub const INFO_MAGIC: &str = "egui-plugin-info";

/// Copies a string into a byte array of its length, for the information
/// record (used by [`export_plugin!`]).
#[doc(hidden)]
pub const fn __bytes<const N: usize>(text: &str) -> [u8; N] {
    let bytes = text.as_bytes();
    let mut out = [0u8; N];
    let mut i = 0;
    while i < N {
        out[i] = bytes[i];
        i += 1;
    }
    out
}

/// Makes this crate a plugin: embeds its information record and exports the
/// interface's entry points. Each value must be a string literal (or a macro
/// such as `env!` that gives one) on one line.
///
/// ```ignore
/// egui_plugin::export_plugin! {
///     id: "hello",
///     name: "Hello",
///     version: env!("CARGO_PKG_VERSION"),
///     author: "NAVAMA.xyz",
///     description: "Says hello to the app.",
///     feature: "hello",
///     start: start,
/// }
///
/// fn start(host: egui_plugin::plugin::Host) -> Result<Box<dyn egui_plugin::plugin::Running>, String> { … }
/// ```
#[macro_export]
macro_rules! export_plugin {
    (
        id: $id:expr,
        name: $name:expr,
        version: $version:expr,
        author: $author:expr,
        description: $description:expr,
        feature: $feature:expr,
        start: $start:path $(,)?
    ) => {
        const __EGUI_PLUGIN_INFO_TEXT: &str = concat!(
            "egui-plugin-info\n",
            "interface=1\n",
            "id=", $id, "\n",
            "name=", $name, "\n",
            "version=", $version, "\n",
            "author=", $author, "\n",
            "description=", $description, "\n",
            "feature=", $feature, "\n",
        );
        // The record above says interface 1: keep it in step with the crate.
        const _: () = assert!($crate::INTERFACE_VERSION == 1);

        #[used]
        #[unsafe(link_section = ".egui_plugin_info")]
        static __EGUI_PLUGIN_INFO: [u8; __EGUI_PLUGIN_INFO_TEXT.len()] =
            $crate::__bytes(__EGUI_PLUGIN_INFO_TEXT);

        /// Entry point: the interface version this plugin implements.
        #[unsafe(no_mangle)]
        pub extern "C" fn egui_plugin_interface_version() -> u32 {
            // Referenced from an exported function, so the linker keeps the record.
            ::std::hint::black_box(&__EGUI_PLUGIN_INFO);
            $crate::INTERFACE_VERSION
        }

        /// Entry point: starts the plugin with the app's host functions.
        ///
        /// # Safety
        /// `host` must point to a valid `HostApi` that outlives the plugin.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn egui_plugin_start(
            host: *const $crate::abi::HostApi,
        ) -> *mut ::std::ffi::c_void {
            unsafe { $crate::plugin::__start(host, $start) }
        }

        /// Entry point: stops the plugin.
        ///
        /// # Safety
        /// `state` must be what `egui_plugin_start` returned, stopped once.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn egui_plugin_stop(state: *mut ::std::ffi::c_void) {
            unsafe { $crate::plugin::__stop(state) }
        }
    };
}
