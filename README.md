# shared-libs-rust

Rust libraries shared between projects. Each folder is its own crate in this
Cargo workspace, with its own version.

| Crate | Version | What it does |
|---|---|---|
| [`md2docx`](md2docx/) | 0.1.0 | Convert Markdown (GFM + footnotes) to a Word `.docx` document |
| [`egui-plugin`](egui-plugin/) | 0.1.0 | A plugin interface for egui apps: plugins as shared libraries (`.so`) behind a versioned C interface that exchanges JSON |
| [`egui-mcp`](egui-mcp/) | 0.1.1 | An MCP server for egui apps, run as an `egui-plugin` plugin: AI agents drive the app over stdin/stdout, and can record it to video |

## Using a crate from this repository

Every version of a crate has its own git tag, `<crate>-v<version>`, which
doesn't follow any project's own tags. Name the crate by its tag and require
that exact version:

```toml
[dependencies]
md2docx = { git = "https://github.com/navama-xyz/shared-libs-rust.git", tag = "md2docx-v0.1.0", version = "=0.1.0" }
```

Cargo finds the crate by name inside the workspace. Each project decides in
its own `Cargo.toml` which version it uses, and changes it only on purpose.
If the tag doesn't hold that version, the build stops instead of using
another one.

### Releasing a new version of a crate

1. Change the crate and raise its `version` in its `Cargo.toml`.
2. Merge it into `main`.
3. Tag that commit `<crate>-v<version>` and push the tag. A tag is never
   moved: a further change is a new version with a new tag.

| Tag | Commit |
|---|---|
| `md2docx-v0.1.0` | `4a723bd` |
| `egui-plugin-v0.1.0` | `6b14aea` |
| `egui-mcp-v0.1.0` | `e29c83b` |
| `egui-mcp-v0.1.1` | `548557d` |

## egui-plugin

A plugin is legitimate only if its `.so` has:

1. an **information record** (id, name, version, author, description,
   interface version, feature) in the ELF section `.egui_plugin_info`, which
   an app reads with `egui_plugin::info::read_file` *without loading the
   library*;
2. the entry points `egui_plugin_interface_version`, `egui_plugin_start` and
   `egui_plugin_stop`.

`egui_plugin::export_plugin!` writes both. The app loads a plugin with
`egui_plugin::host::load` and answers its JSON requests through an
`egui_plugin::host::Bridge`. See `egui-plugin/examples/hello_plugin.rs`.

## egui-mcp

The Model Context Protocol over stdio (JSON-RPC, one message per line),
written without an async runtime. Its tools (`get_state`, `list_commands`,
`run_command`, `get_layout`, `screenshot`, `move_pointer`, `click`,
`click_part`, `drag`, `type_text`, `press_key`, `scroll`, `wait`,
`start_recording`, `stop_recording`) become requests to the app's automation
hooks, listed in `egui_mcp::HOST_METHODS`; the app answers them through
`egui-plugin`'s bridge. `egui_mcp` re-exports `egui_plugin`, so a plugin crate
needs only this one:

```rust
egui_mcp::egui_plugin::export_plugin! { id: "mcp", /* … */ feature: "mcp", start: start }

fn start(host: egui_mcp::egui_plugin::plugin::Host) -> egui_mcp::egui_plugin::plugin::StartResult {
    egui_mcp::start(host, egui_mcp::Server { name: "my-app", version: "0.1.0", instructions: "…" })
}
```

Recording runs the system's `ffmpeg` (MP4, H.264, 30 fps): the plugin starts
it and hands the app its input pipe, and the app writes the window's frames
into it, with the agent's pointer drawn. When the agent closes standard
input, the server stops any recording and asks the app to quit
(`app.quit`).

## Development

```sh
cargo test --workspace
cargo clippy --workspace --all-targets
```
