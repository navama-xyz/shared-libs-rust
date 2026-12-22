//! Convert Markdown to a Word `.docx` document.
//!
//! Supports CommonMark with the GitHub extensions md-editor uses: tables, task
//! lists, strikethrough, footnotes and bare-URL links. Headings use Word's
//! own Heading 1–6 styles, lists are real Word lists, links are hyperlinks,
//! footnotes are Word footnotes and images are embedded.
//!
//! ```no_run
//! let options = md2docx::Options { page: md2docx::PageSize::A4, title: None };
//! let bytes = md2docx::convert("# Hello\n\nWorld", &options, &mut |_url| None).unwrap();
//! std::fs::write("hello.docx", bytes).unwrap();
//! ```

mod package;
mod xml;

use std::collections::HashMap;
use std::fmt;

use pulldown_cmark::{Alignment, Event, HeadingLevel, Options as ParseOptions, Parser, Tag, TagEnd};

use package::{Parts, Rel, RelKind};
use xml::escape;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PageSize {
    /// 210 × 297 mm.
    #[default]
    A4,
    /// 8.5 × 11 in.
    Letter,
}

impl PageSize {
    /// Width and height in twentieths of a point.
    fn twips(self) -> (u32, u32) {
        match self {
            PageSize::A4 => (11906, 16838),
            PageSize::Letter => (12240, 15840),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Options {
    pub page: PageSize,
    /// Document title for the file's properties; the first heading when `None`.
    pub title: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageFormat {
    Png,
    Jpeg,
    Gif,
}

impl ImageFormat {
    fn extension(self) -> &'static str {
        match self {
            ImageFormat::Png => "png",
            ImageFormat::Jpeg => "jpeg",
            ImageFormat::Gif => "gif",
        }
    }
}

/// An image to embed, as the caller loaded it.
pub struct Image {
    pub bytes: Vec<u8>,
    pub format: ImageFormat,
    /// Size in pixels; shown at 96 dpi, scaled down to fit the page width.
    pub width: u32,
    pub height: u32,
}

#[derive(Debug)]
pub struct Error(String);

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

/// Converts Markdown to the bytes of a .docx file. `images` is asked for each
/// image URL as written in the Markdown; returning `None` puts the alt text
/// in its place.
pub fn convert(
    markdown: &str,
    options: &Options,
    images: &mut dyn FnMut(&str) -> Option<Image>,
) -> Result<Vec<u8>, Error> {
    let mut writer = Writer::new(options.page, images);
    let parse = ParseOptions::ENABLE_TABLES
        | ParseOptions::ENABLE_FOOTNOTES
        | ParseOptions::ENABLE_STRIKETHROUGH
        | ParseOptions::ENABLE_TASKLISTS;
    for event in Parser::new_ext(markdown, parse) {
        writer.event(event);
    }
    writer.finish(options)
}

const TWIPS_MARGIN: u32 = 1440; // 1 inch
const EMU_PER_TWIP: u64 = 635;
const EMU_PER_PIXEL: u64 = 9525; // at 96 dpi
const LIST_INDENT: u32 = 720;

struct Para {
    style: Option<&'static str>,
    runs: String,
    align: Option<&'static str>,
    /// A task list item's checkbox was written: no bullet for this paragraph.
    task: bool,
}

struct List {
    /// Numbering id: 1 for bullets, a fresh one per ordered list.
    num_id: u32,
    /// The next paragraph is the first of an item (gets the bullet/number).
    item_start: bool,
}

struct Table {
    aligns: Vec<Alignment>,
    column: usize,
    head: bool,
    cell_width: u32,
}

struct Writer<'a> {
    page: PageSize,
    images: &'a mut dyn FnMut(&str) -> Option<Image>,
    /// Output buffers: the body, then a table cell or a footnote on top.
    outs: Vec<String>,
    para: Option<Para>,
    bold: u32,
    italic: u32,
    strike: u32,
    /// Where the open link's runs start in the paragraph, and its relationship id.
    link: Option<(usize, Option<String>)>,
    heading: Option<u8>,
    first_heading: Option<String>,
    quote: usize,
    lists: Vec<List>,
    code: Option<String>,
    table: Option<Table>,
    image: Option<(String, String)>,
    /// Inside a footnote definition (no hyperlinks or images there).
    in_footnote: bool,
    /// The footnote's number still has to start its first paragraph.
    footnote_ref_pending: bool,
    footnote_ids: HashMap<String, u32>,
    footnotes: Vec<(u32, String)>,
    rels: Vec<Rel>,
    media: Vec<(String, Vec<u8>)>,
    ordered_lists: Vec<(u32, u32)>,
    drawings: u32,
}

impl<'a> Writer<'a> {
    fn new(page: PageSize, images: &'a mut dyn FnMut(&str) -> Option<Image>) -> Self {
        Self {
            page,
            images,
            outs: vec![String::new()],
            para: None,
            bold: 0,
            italic: 0,
            strike: 0,
            link: None,
            heading: None,
            first_heading: None,
            quote: 0,
            lists: Vec::new(),
            code: None,
            table: None,
            image: None,
            in_footnote: false,
            footnote_ref_pending: false,
            footnote_ids: HashMap::new(),
            footnotes: Vec::new(),
            rels: Vec::new(),
            media: Vec::new(),
            ordered_lists: Vec::new(),
            drawings: 0,
        }
    }

    fn out(&mut self) -> &mut String {
        self.outs.last_mut().expect("the body buffer is always there")
    }

    fn text_width_twips(&self) -> u32 {
        self.page.twips().0 - 2 * TWIPS_MARGIN
    }

    fn event(&mut self, event: Event) {
        if let Some(code) = &mut self.code {
            match event {
                Event::Text(t) => code.push_str(&t),
                Event::End(TagEnd::CodeBlock) => self.end_code_block(),
                _ => {}
            }
            return;
        }
        if let Some((_, alt)) = &mut self.image {
            match event {
                Event::Text(t) | Event::Code(t) => alt.push_str(&t),
                Event::End(TagEnd::Image) => self.end_image(),
                _ => {}
            }
            return;
        }
        match event {
            Event::Start(tag) => self.start(tag),
            Event::End(tag) => self.end(tag),
            Event::Text(t) => {
                if let (Some(_), Some(title)) = (self.heading, &mut self.first_heading)
                    && self.heading == Some(1)
                    && title.is_empty()
                {
                    title.push_str(&t);
                }
                self.text(&t);
            }
            Event::Code(t) => {
                let run = self.run(&t, Some("CodeChar"));
                self.para_mut().runs.push_str(&run);
            }
            Event::SoftBreak => self.text(" "),
            Event::HardBreak => self.para_mut().runs.push_str("<w:r><w:br/></w:r>"),
            Event::Rule => {
                self.flush();
                self.out().push_str(r#"<w:p><w:pPr><w:pStyle w:val="Rule"/></w:pPr></w:p>"#);
            }
            Event::TaskListMarker(checked) => {
                // ☒ / ☐ like Word's own check boxes (☑ is also an emoji and
                // falls back badly). A symbol font that has both (Windows).
                let run = format!(
                    r#"<w:r><w:rPr><w:rFonts w:ascii="Segoe UI Symbol" w:hAnsi="Segoe UI Symbol" w:eastAsia="Segoe UI Symbol" w:cs="Segoe UI Symbol"/></w:rPr><w:t xml:space="preserve">{} </w:t></w:r>"#,
                    if checked { "☒" } else { "☐" }
                );
                let para = self.para_mut();
                para.runs.push_str(&run);
                para.task = true;
            }
            Event::FootnoteReference(label) => {
                let id = self.footnote_id(&label);
                self.para_mut().runs.push_str(&format!(
                    r#"<w:r><w:rPr><w:rStyle w:val="FootnoteReference"/></w:rPr><w:footnoteReference w:id="{id}"/></w:r>"#
                ));
            }
            Event::InlineHtml(html) => {
                if html.trim_start().to_ascii_lowercase().starts_with("<br") {
                    self.para_mut().runs.push_str("<w:r><w:br/></w:r>");
                }
            }
            Event::Html(html) => {
                // Shown as code, as in the preview.
                self.flush();
                for line in html.trim_end_matches('\n').split('\n') {
                    self.code_line(line);
                }
            }
            _ => {}
        }
    }

    fn start(&mut self, tag: Tag) {
        match tag {
            Tag::Paragraph => self.open_para(),
            Tag::Heading { level, .. } => {
                self.flush();
                let n = match level {
                    HeadingLevel::H1 => 1,
                    HeadingLevel::H2 => 2,
                    HeadingLevel::H3 => 3,
                    HeadingLevel::H4 => 4,
                    HeadingLevel::H5 => 5,
                    HeadingLevel::H6 => 6,
                };
                self.heading = Some(n);
                if n == 1 && self.first_heading.is_none() {
                    self.first_heading = Some(String::new());
                }
                const STYLES: [&str; 6] = ["Heading1", "Heading2", "Heading3", "Heading4", "Heading5", "Heading6"];
                let mut para = self.new_para();
                para.style = Some(STYLES[n as usize - 1]);
                self.para = Some(para);
            }
            Tag::BlockQuote(_) => {
                self.flush();
                self.quote += 1;
            }
            Tag::CodeBlock(_) => {
                self.flush();
                self.code = Some(String::new());
            }
            Tag::List(start) => {
                self.flush();
                let num_id = match start {
                    None => 1,
                    Some(start) => {
                        self.ordered_lists.push((self.lists.len() as u32, start as u32));
                        self.ordered_lists.len() as u32 + 1
                    }
                };
                self.lists.push(List { num_id, item_start: false });
            }
            Tag::Item => {
                self.flush();
                if let Some(list) = self.lists.last_mut() {
                    list.item_start = true;
                }
            }
            Tag::FootnoteDefinition(label) => {
                self.flush();
                let id = self.footnote_id(&label);
                self.outs.push(String::new());
                self.in_footnote = true;
                // The note's number goes at the start of its first paragraph.
                self.footnote_ref_pending = true;
                self.footnotes.push((id, String::new()));
            }
            Tag::Table(aligns) => {
                self.flush();
                let columns = aligns.len().max(1) as u32;
                let cell_width = self.text_width_twips() / columns;
                let mut grid = String::new();
                for _ in 0..columns {
                    grid.push_str(&format!(r#"<w:gridCol w:w="{cell_width}"/>"#));
                }
                self.out().push_str(&format!(
                    r#"<w:tbl><w:tblPr><w:tblStyle w:val="TableGrid"/><w:tblW w:w="5000" w:type="pct"/><w:tblLook w:val="04A0" w:firstRow="1" w:lastRow="0" w:firstColumn="0" w:lastColumn="0" w:noHBand="0" w:noVBand="1"/></w:tblPr><w:tblGrid>{grid}</w:tblGrid>"#
                ));
                self.table = Some(Table { aligns, column: 0, head: false, cell_width });
            }
            Tag::TableHead => {
                if let Some(t) = &mut self.table {
                    t.head = true;
                    t.column = 0;
                }
                self.bold += 1;
                self.out().push_str("<w:tr><w:trPr><w:tblHeader/></w:trPr>");
            }
            Tag::TableRow => {
                if let Some(t) = &mut self.table {
                    t.column = 0;
                }
                self.out().push_str("<w:tr>");
            }
            Tag::TableCell => {
                self.outs.push(String::new());
                self.open_para();
                let align = self.table.as_ref().and_then(|t| t.aligns.get(t.column)).copied();
                self.para_mut().align = match align {
                    Some(Alignment::Center) => Some("center"),
                    Some(Alignment::Right) => Some("right"),
                    _ => None,
                };
            }
            Tag::Emphasis => self.italic += 1,
            Tag::Strong => self.bold += 1,
            Tag::Strikethrough => self.strike += 1,
            Tag::Link { dest_url, .. } => {
                let start = self.para_mut().runs.len();
                let rel = if dest_url.starts_with('#') || self.in_footnote {
                    None
                } else {
                    Some(self.add_rel(RelKind::Hyperlink, dest_url.to_string()))
                };
                self.link = Some((start, rel));
            }
            Tag::Image { dest_url, .. } => {
                self.para_mut();
                self.image = Some((dest_url.to_string(), String::new()));
            }
            _ => {}
        }
    }

    fn end(&mut self, tag: TagEnd) {
        match tag {
            TagEnd::Paragraph => self.flush(),
            TagEnd::Heading(_) => {
                self.flush();
                self.heading = None;
            }
            TagEnd::BlockQuote(_) => {
                self.flush();
                self.quote = self.quote.saturating_sub(1);
            }
            TagEnd::List(_) => {
                self.flush();
                self.lists.pop();
            }
            TagEnd::Item => self.flush(),
            TagEnd::FootnoteDefinition => {
                self.flush();
                let body = self.outs.pop().unwrap_or_default();
                self.in_footnote = false;
                if let Some(last) = self.footnotes.last_mut() {
                    last.1 = body;
                }
            }
            TagEnd::Table => {
                self.out().push_str("</w:tbl>");
                // Word needs a paragraph between a table and what follows.
                self.out().push_str(r#"<w:p><w:pPr><w:spacing w:after="0"/></w:pPr></w:p>"#);
                self.table = None;
            }
            TagEnd::TableHead => {
                self.bold = self.bold.saturating_sub(1);
                self.out().push_str("</w:tr>");
                if let Some(t) = &mut self.table {
                    t.head = false;
                }
            }
            TagEnd::TableRow => self.out().push_str("</w:tr>"),
            TagEnd::TableCell => {
                self.flush();
                let content = self.outs.pop().unwrap_or_default();
                let (width, shade) = match &mut self.table {
                    Some(t) => {
                        t.column += 1;
                        (t.cell_width, t.head)
                    }
                    None => (0, false),
                };
                let shading = if shade { r#"<w:shd w:val="clear" w:color="auto" w:fill="F3F4F6"/>"# } else { "" };
                let content = if content.is_empty() { "<w:p/>".to_owned() } else { content };
                self.out().push_str(&format!(
                    r#"<w:tc><w:tcPr><w:tcW w:w="{width}" w:type="dxa"/>{shading}</w:tcPr>{content}</w:tc>"#
                ));
            }
            TagEnd::Emphasis => self.italic = self.italic.saturating_sub(1),
            TagEnd::Strong => self.bold = self.bold.saturating_sub(1),
            TagEnd::Strikethrough => self.strike = self.strike.saturating_sub(1),
            TagEnd::Link => {
                if let Some((start, Some(rel))) = self.link.take()
                    && let Some(para) = &mut self.para
                {
                    let inner = para.runs.split_off(start.min(para.runs.len()));
                    para.runs.push_str(&format!(r#"<w:hyperlink r:id="{rel}" w:history="1">{inner}</w:hyperlink>"#));
                }
            }
            _ => {}
        }
    }

    fn open_para(&mut self) {
        self.flush();
        self.para = Some(self.new_para());
    }

    /// The open paragraph, opening one if text arrives outside any (tight lists).
    fn para_mut(&mut self) -> &mut Para {
        if self.para.is_none() {
            self.para = Some(self.new_para());
        }
        self.para.as_mut().expect("just opened")
    }

    fn new_para(&mut self) -> Para {
        let mut runs = String::new();
        if std::mem::take(&mut self.footnote_ref_pending) {
            runs.push_str(
                r#"<w:r><w:rPr><w:rStyle w:val="FootnoteReference"/></w:rPr><w:footnoteRef/></w:r><w:r><w:t xml:space="preserve"> </w:t></w:r>"#,
            );
        }
        Para { style: None, runs, align: None, task: false }
    }

    /// Writes the open paragraph, with list, quote and footnote formatting.
    fn flush(&mut self) {
        let Some(para) = self.para.take() else {
            return;
        };
        let mut ppr = String::new();
        let style = para.style.or(if self.in_footnote {
            Some("FootnoteText")
        } else if self.quote > 0 {
            Some("Quote")
        } else {
            None
        });
        if let Some(style) = style {
            ppr.push_str(&format!(r#"<w:pStyle w:val="{style}"/>"#));
        }
        let depth = self.lists.len() as u32;
        if let Some(list) = self.lists.last_mut() {
            let first = std::mem::take(&mut list.item_start);
            if first && !para.task {
                ppr.push_str(&format!(r#"<w:numPr><w:ilvl w:val="{}"/><w:numId w:val="{}"/></w:numPr>"#, depth - 1, list.num_id));
            } else {
                // Later paragraphs of an item and task items line up with the item's text.
                ppr.push_str(&format!(r#"<w:ind w:left="{}"/>"#, LIST_INDENT * depth));
            }
            // Items in a list sit close together.
            ppr.push_str(r#"<w:spacing w:after="60"/>"#);
        } else if self.quote > 1 {
            ppr.push_str(&format!(r#"<w:ind w:left="{}"/>"#, 360 * self.quote as u32));
        }
        if let Some(align) = para.align {
            ppr.push_str(&format!(r#"<w:jc w:val="{align}"/>"#));
        }
        let ppr = if ppr.is_empty() { String::new() } else { format!("<w:pPr>{ppr}</w:pPr>") };
        let xml = format!("<w:p>{ppr}{}</w:p>", para.runs);
        self.out().push_str(&xml);
    }

    /// A run of text with the current formatting.
    fn run(&self, text: &str, char_style: Option<&str>) -> String {
        let mut rpr = String::new();
        let style = char_style.or(if self.link.as_ref().is_some_and(|l| l.1.is_some()) { Some("Hyperlink") } else { None });
        if let Some(style) = style {
            rpr.push_str(&format!(r#"<w:rStyle w:val="{style}"/>"#));
        }
        if self.bold > 0 {
            rpr.push_str("<w:b/><w:bCs/>");
        }
        if self.italic > 0 {
            rpr.push_str("<w:i/><w:iCs/>");
        }
        if self.strike > 0 {
            rpr.push_str("<w:strike/>");
        }
        let rpr = if rpr.is_empty() { String::new() } else { format!("<w:rPr>{rpr}</w:rPr>") };
        let mut out = String::new();
        for (i, part) in text.split('\t').enumerate() {
            if i > 0 {
                out.push_str(&format!("<w:r>{rpr}<w:tab/></w:r>"));
            }
            if !part.is_empty() {
                out.push_str(&format!(r#"<w:r>{rpr}<w:t xml:space="preserve">{}</w:t></w:r>"#, escape(part)));
            }
        }
        out
    }

    /// Text, with bare http(s) URLs turned into links (as in md-editor's preview).
    fn text(&mut self, text: &str) {
        if self.link.is_some() || self.in_footnote {
            let run = self.run(text, None);
            self.para_mut().runs.push_str(&run);
            return;
        }
        for (piece, is_url) in split_urls(text) {
            if is_url {
                let rel = self.add_rel(RelKind::Hyperlink, piece.to_owned());
                let run = self.run(piece, Some("Hyperlink"));
                self.para_mut()
                    .runs
                    .push_str(&format!(r#"<w:hyperlink r:id="{rel}" w:history="1">{run}</w:hyperlink>"#));
            } else {
                let run = self.run(piece, None);
                self.para_mut().runs.push_str(&run);
            }
        }
    }

    fn end_code_block(&mut self) {
        let code = self.code.take().unwrap_or_default();
        let code = code.strip_suffix('\n').unwrap_or(&code).to_owned();
        for line in code.split('\n') {
            self.code_line(line);
        }
        // Space after the block, like after a paragraph.
        self.out().push_str(r#"<w:p><w:pPr><w:spacing w:after="0" w:line="120" w:lineRule="exact"/></w:pPr></w:p>"#);
    }

    fn code_line(&mut self, line: &str) {
        let indent = if self.lists.is_empty() { String::new() } else { format!(r#"<w:ind w:left="{}"/>"#, LIST_INDENT * self.lists.len() as u32) };
        let mut runs = String::new();
        for (i, part) in line.split('\t').enumerate() {
            if i > 0 {
                runs.push_str("<w:r><w:tab/></w:r>");
            }
            if !part.is_empty() {
                runs.push_str(&format!(r#"<w:r><w:t xml:space="preserve">{}</w:t></w:r>"#, escape(part)));
            }
        }
        let xml = format!(r#"<w:p><w:pPr><w:pStyle w:val="Code"/>{indent}</w:pPr>{runs}</w:p>"#);
        self.out().push_str(&xml);
    }

    fn end_image(&mut self) {
        let Some((url, alt)) = self.image.take() else {
            return;
        };
        let image = if self.in_footnote { None } else { (self.images)(&url) };
        let Some(image) = image else {
            // Like the preview's placeholder: the alt text (or URL) in brackets.
            let label = if alt.is_empty() { url } else { alt };
            self.italic += 1;
            let run = self.run(&format!("[{label}]"), None);
            self.italic -= 1;
            self.para_mut().runs.push_str(&run);
            return;
        };
        self.drawings += 1;
        let n = self.drawings;
        let name = format!("image{n}.{}", image.format.extension());
        let rel = self.add_rel(RelKind::Image, format!("media/{name}"));
        // 96 dpi, scaled down to the text width (and the list indent).
        let indent = LIST_INDENT * self.lists.len() as u32;
        let max_cx = u64::from(self.text_width_twips() - indent) * EMU_PER_TWIP;
        let (mut cx, mut cy) = (u64::from(image.width.max(1)) * EMU_PER_PIXEL, u64::from(image.height.max(1)) * EMU_PER_PIXEL);
        if cx > max_cx {
            cy = cy * max_cx / cx;
            cx = max_cx;
        }
        let alt = escape(&alt);
        let drawing = format!(
            r#"<w:r><w:drawing><wp:inline distT="0" distB="0" distL="0" distR="0"><wp:extent cx="{cx}" cy="{cy}"/><wp:docPr id="{n}" name="Picture {n}" descr="{alt}"/><wp:cNvGraphicFramePr><a:graphicFrameLocks noChangeAspect="1"/></wp:cNvGraphicFramePr><a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/picture"><pic:pic><pic:nvPicPr><pic:cNvPr id="{n}" name="{name}" descr="{alt}"/><pic:cNvPicPr/></pic:nvPicPr><pic:blipFill><a:blip r:embed="{rel}"/><a:stretch><a:fillRect/></a:stretch></pic:blipFill><pic:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="{cx}" cy="{cy}"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></pic:spPr></pic:pic></a:graphicData></a:graphic></wp:inline></w:drawing></w:r>"#
        );
        self.media.push((name, image.bytes));
        self.para_mut().runs.push_str(&drawing);
    }

    fn add_rel(&mut self, kind: RelKind, target: String) -> String {
        let id = format!("rId{}", self.rels.len() + 1);
        self.rels.push(Rel { id: id.clone(), kind, target });
        id
    }

    /// Word footnote ids start at 2 (0 and 1 are the separators).
    fn footnote_id(&mut self, label: &str) -> u32 {
        let next = self.footnote_ids.len() as u32 + 2;
        *self.footnote_ids.entry(label.to_owned()).or_insert(next)
    }

    fn finish(mut self, options: &Options) -> Result<Vec<u8>, Error> {
        self.flush();
        let (w, h) = self.page.twips();
        let m = TWIPS_MARGIN;
        let body = format!(
            r#"{}<w:sectPr><w:footnotePr><w:numFmt w:val="decimal"/></w:footnotePr><w:pgSz w:w="{w}" w:h="{h}"/><w:pgMar w:top="{m}" w:right="{m}" w:bottom="{m}" w:left="{m}" w:header="720" w:footer="720" w:gutter="0"/></w:sectPr>"#,
            self.outs.first().map(String::as_str).unwrap_or_default()
        );
        // Footnotes that are referenced but never defined still need an entry.
        for (label, id) in &self.footnote_ids {
            if !self.footnotes.iter().any(|(i, _)| i == id) {
                self.footnotes.push((*id, format!(r#"<w:p><w:pPr><w:pStyle w:val="FootnoteText"/></w:pPr><w:r><w:t>{}</w:t></w:r></w:p>"#, escape(label))));
            }
        }
        self.footnotes.sort_by_key(|f| f.0);
        let title = options.title.clone().or(self.first_heading.take()).unwrap_or_default();
        package::write_zip(&Parts {
            title: title.trim(),
            body: &body,
            footnotes: &self.footnotes,
            rels: &self.rels,
            media: &self.media,
            ordered_lists: &self.ordered_lists,
        })
        .map_err(|e| Error(format!("can't write the .docx: {e}")))
    }
}

/// Splits text at bare http(s) URLs: (piece, is_url). Trailing punctuation
/// stays out of the URL.
fn split_urls(text: &str) -> Vec<(&str, bool)> {
    let mut out = Vec::new();
    let mut rest = text;
    loop {
        let found = ["https://", "http://"].iter().filter_map(|p| rest.find(p)).min();
        let Some(start) = found else {
            break;
        };
        let end = rest[start..].find(char::is_whitespace).map_or(rest.len(), |i| start + i);
        let url = rest[start..end].trim_end_matches(['.', ',', ';', ':', '!', '?', ')', ']', '\'', '"']);
        if url.len() <= "https://".len() {
            out.push((&rest[..end], false));
            rest = &rest[end..];
            continue;
        }
        if start > 0 {
            out.push((&rest[..start], false));
        }
        out.push((url, true));
        rest = &rest[start + url.len()..];
    }
    if !rest.is_empty() {
        out.push((rest, false));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    fn parts(markdown: &str, page: PageSize) -> HashMap<String, Vec<u8>> {
        let mut images = |url: &str| {
            (url == "pic.png").then(|| Image { bytes: vec![1, 2, 3], format: ImageFormat::Png, width: 2000, height: 1000 })
        };
        let bytes = convert(markdown, &Options { page, title: None }, &mut images).unwrap();
        let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
        (0..zip.len())
            .map(|i| {
                let mut file = zip.by_index(i).unwrap();
                let mut data = Vec::new();
                file.read_to_end(&mut data).unwrap();
                (file.name().unwrap().to_string(), data)
            })
            .collect()
    }

    fn text(parts: &HashMap<String, Vec<u8>>, name: &str) -> String {
        String::from_utf8(parts[name].clone()).unwrap()
    }

    #[test]
    fn package_has_the_required_parts() {
        let p = parts("# Title\n\nHello", PageSize::A4);
        for name in [
            "[Content_Types].xml",
            "_rels/.rels",
            "docProps/core.xml",
            "word/document.xml",
            "word/styles.xml",
            "word/numbering.xml",
            "word/settings.xml",
            "word/footnotes.xml",
            "word/_rels/document.xml.rels",
        ] {
            assert!(p.contains_key(name), "missing {name}");
        }
        assert!(text(&p, "docProps/core.xml").contains("<dc:title>Title</dc:title>"));
        assert!(text(&p, "word/document.xml").contains(r#"<w:pgSz w:w="11906" w:h="16838"/>"#));
    }

    #[test]
    fn letter_page_size() {
        let p = parts("x", PageSize::Letter);
        assert!(text(&p, "word/document.xml").contains(r#"<w:pgSz w:w="12240" w:h="15840"/>"#));
    }

    #[test]
    fn headings_inline_formatting_and_links() {
        let p = parts("## Sub\n\n**b** *i* ~~s~~ `c` [link](https://e.com) and https://x.org.", PageSize::A4);
        let doc = text(&p, "word/document.xml");
        assert!(doc.contains(r#"<w:pStyle w:val="Heading2"/>"#));
        assert!(doc.contains(r#"<w:rPr><w:b/><w:bCs/></w:rPr><w:t xml:space="preserve">b</w:t>"#));
        assert!(doc.contains("<w:i/>") && doc.contains("<w:strike/>"));
        assert!(doc.contains(r#"<w:rStyle w:val="CodeChar"/>"#));
        assert_eq!(doc.matches("<w:hyperlink").count(), 2);
        let rels = text(&p, "word/_rels/document.xml.rels");
        assert!(rels.contains(r#"Target="https://e.com""#) && rels.contains(r#"Target="https://x.org""#));
    }

    #[test]
    fn lists_tasks_and_ordered_starts() {
        let p = parts("- a\n  - b\n\n3. x\n4. y\n\n- [x] done\n- [ ] todo\n", PageSize::A4);
        let doc = text(&p, "word/document.xml");
        assert!(doc.contains(r#"<w:ilvl w:val="1"/><w:numId w:val="1"/>"#));
        assert!(doc.contains(r#"<w:numId w:val="2"/>"#));
        assert!(doc.contains("☒ ") && doc.contains("☐ "));
        let numbering = text(&p, "word/numbering.xml");
        assert!(numbering.contains(r#"<w:startOverride w:val="3"/>"#));
    }

    #[test]
    fn tables_quotes_code_and_rules() {
        let p = parts("| a | b |\n|:-|-:|\n| 1 | 2 |\n\n> quote\n\n```\nfn x() {\n\tok\n}\n```\n\n---\n", PageSize::A4);
        let doc = text(&p, "word/document.xml");
        assert_eq!(doc.matches("<w:tc>").count(), 4);
        assert!(doc.contains("<w:tblHeader/>") && doc.contains(r#"<w:jc w:val="right"/>"#));
        assert!(doc.contains(r#"<w:pStyle w:val="Quote"/>"#));
        assert_eq!(doc.matches(r#"<w:pStyle w:val="Code"/>"#).count(), 3);
        assert!(doc.contains("<w:tab/>"));
        assert!(doc.contains(r#"<w:pStyle w:val="Rule"/>"#));
    }

    #[test]
    fn footnotes_become_word_footnotes() {
        let p = parts("Text[^n].\n\n[^n]: The note.\n", PageSize::A4);
        assert!(text(&p, "word/document.xml").contains(r#"<w:footnoteReference w:id="2"/>"#));
        let notes = text(&p, "word/footnotes.xml");
        assert!(notes.contains(r#"<w:footnote w:id="2">"#) && notes.contains("The note."));
        // The number and the text share one paragraph.
        assert_eq!(notes.matches("<w:p>").count() - 2, 1);
    }

    #[test]
    fn images_are_embedded_and_scaled_or_replaced_by_alt_text() {
        let p = parts("![a pic](pic.png) ![missing](nope.png)", PageSize::A4);
        assert_eq!(p["word/media/image1.png"], vec![1, 2, 3]);
        let doc = text(&p, "word/document.xml");
        // 2000 px is wider than the text area, so it is scaled to the text width.
        let max = (11906u64 - 2 * 1440) * 635;
        assert!(doc.contains(&format!(r#"<wp:extent cx="{max}" cy="{}"/>"#, max / 2)));
        assert!(doc.contains("[missing]"));
    }

    #[test]
    fn text_is_escaped() {
        let doc = text(&parts("a < b & c", PageSize::A4), "word/document.xml");
        // The parser may split the text into several runs; each part is escaped.
        assert!(doc.contains("&lt;") && doc.contains("&amp;"));
        assert!(!doc.contains("a < b"));
    }

    #[test]
    fn url_splitting() {
        assert_eq!(split_urls("see https://e.com/x."), vec![("see ", false), ("https://e.com/x", true), (".", false)]);
        assert_eq!(split_urls("no links"), vec![("no links", false)]);
    }
}
