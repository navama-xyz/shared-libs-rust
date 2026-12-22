# md2docx

Convert Markdown to a Word `.docx` document, with no runtime dependencies
beyond `pulldown-cmark` and `zip`.

Supports CommonMark with the GitHub extensions: tables (with column
alignment), task lists, strikethrough, footnotes and bare-URL links.

- Headings use Word's own Heading 1–6 styles (navigation pane, table of contents)
- Real Word lists, nested, with ordered lists keeping their start number
- Hyperlinks, Word footnotes, quotes, shaded code blocks, horizontal rules
- Task items as ☒ / ☐
- Images embedded and scaled to the page width; the caller supplies them
- A4 or US Letter pages

```rust
let options = md2docx::Options { page: md2docx::PageSize::A4, title: None };
let docx = md2docx::convert("# Hello\n\nWorld", &options, &mut |_url| None)?;
std::fs::write("hello.docx", docx)?;
```

Images are loaded by the caller, which keeps the crate free of image and
network dependencies:

```rust
let mut images = |url: &str| -> Option<md2docx::Image> {
    let bytes = std::fs::read(url).ok()?;
    Some(md2docx::Image { bytes, format: md2docx::ImageFormat::Png, width: 640, height: 480 })
};
```

Try it on a file:

```sh
cargo run -p md2docx --example convert -- input.md output.docx [letter]
```
