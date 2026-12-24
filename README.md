# shared-libs-rust

Rust libraries shared between projects. Each folder is its own crate in this
Cargo workspace, with its own version.

| Crate | Version | What it does |
|---|---|---|
| [`md2docx`](md2docx/) | 0.1.0 | Convert Markdown (GFM + footnotes) to a Word `.docx` document |
| [`egui-plugin`](egui-plugin/) | 0.1.0 | A plugin interface for egui apps: plugins as shared libraries (`.so`) behind a versioned C interface that exchanges JSON |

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
| `md2docx-v0.1.0` | `535d951` |
| `egui-plugin-v0.1.0` | `6b14aea` |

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

## Development

```sh
cargo test --workspace
cargo clippy --workspace --all-targets
```
