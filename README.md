# shared-libs-rust

Rust libraries shared between projects. Each folder is its own crate in this
Cargo workspace.

| Crate | What it does |
|---|---|
| [`md2docx`](md2docx/) | Convert Markdown (GFM + footnotes) to a Word `.docx` document |

## Using a crate from this repository

```toml
[dependencies]
md2docx = { git = "ssh://git@github.com/zukigit/shared-libs-rust.git", tag = "md2docx-v0.1.0" }
```

Cargo finds the crate by name inside the workspace.

## Development

```sh
cargo test --workspace
cargo clippy --workspace --all-targets
```
