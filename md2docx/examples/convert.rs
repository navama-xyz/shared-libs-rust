//! `cargo run -p md2docx --example convert -- input.md output.docx [letter]`
//!
//! Converts a Markdown file; images are left as their alt text.

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 3 {
        eprintln!("usage: convert <input.md> <output.docx> [a4|letter]");
        std::process::exit(2);
    }
    let markdown = std::fs::read_to_string(&args[1]).expect("read the input file");
    let page = match args.get(3).map(String::as_str) {
        Some("letter") => md2docx::PageSize::Letter,
        _ => md2docx::PageSize::A4,
    };
    let options = md2docx::Options { page, title: None };
    let docx = md2docx::convert(&markdown, &options, &mut |_url| None).expect("convert");
    std::fs::write(&args[2], docx).expect("write the output file");
}
