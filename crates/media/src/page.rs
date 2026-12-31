//! Markdown, HTML and notebooks as pages, made of the same blocks as Word documents. Scripts don't run, styles are left
//! out, and nothing is fetched from the internet: pictures from there are only named.

use crate::bad;
use crate::office::{Align, Block, Cell, Document, Paragraph, Picture, Pictures, Rgb, Run, Table};
use html5ever::tendril::TendrilSink;
use markup5ever_rcdom::{Handle, NodeData, RcDom};
use std::collections::HashMap;
use std::io;
use std::sync::Arc;
use std::time::{Duration, Instant};
use yonder_core::highlight::{Line, highlight_as};
use yonder_core::theme::Theme;

/// Gets a picture that lies beside the page, by its path as the page says it.
pub type Fetch<'a> = &'a dyn Fn(&str) -> Option<Arc<Vec<u8>>>;

/// The size of the text in points
const SIZE: f32 = 11.;
const HEADINGS: [f32; 6] = [21., 16.5, 13.5, 12., 11., 10.5];
/// Lists and quotes go in by this much.
const STEP: f32 = 18.;
/// What is nested deeper is taken as text.
const DEEPEST: usize = 120;
const PICTURES: usize = 200;
/// Together, so that a page can't fill the memory
const PICTURE_BYTES: usize = 200 << 20;
/// Colours of code may take this long, for all of it.
const PATIENCE: Duration = Duration::from_millis(500);

/// The font that stands for the one of the theme's code
pub const MONO: &str = "monospace";

pub fn markdown(text: &str, theme: &Theme, fetch: Fetch) -> Document {
    let mut maker = Maker::new(theme, fetch);
    maker.markdown(text);
    maker.done()
}

pub fn html(text: &str, theme: &Theme, fetch: Fetch) -> Document {
    let mut maker = Maker::new(theme, fetch);
    maker.html(text);
    maker.done()
}

/// A Jupyter notebook with what came out of it
pub fn notebook(text: &str, theme: &Theme, fetch: Fetch) -> io::Result<Document> {
    let all: serde_json::Value = serde_json::from_str(text).map_err(bad)?;
    let cells = all["cells"].as_array().ok_or_else(|| bad("This isn't a notebook that can be shown"))?;
    let about = &all["metadata"];
    let language = about["language_info"]["name"].as_str().or(about["kernelspec"]["language"].as_str());
    let mut maker = Maker::new(theme, fetch);
    for cell in cells {
        let source = joined(&cell["source"]);
        match cell["cell_type"].as_str() {
            Some("markdown") => maker.markdown(&source),
            Some("code") => {
                maker.code(&source, language.unwrap_or("python"), 0.);
                for output in cell["outputs"].as_array().into_iter().flatten() {
                    maker.output(output);
                }
            }
            _ => maker.code(&source, "", 0.),
        }
    }
    Ok(maker.done())
}

/// Texts in notebooks are lists of lines, or just texts.
fn joined(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Array(lines) => lines.iter().filter_map(|l| l.as_str()).collect(),
        _ => String::new(),
    }
}

/// Without the signs that colour text in a terminal
fn plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '\u{1b}' {
            out.push(c);
        } else if chars.next() == Some('[') {
            chars.by_ref().find(|c| ('@'..='~').contains(c));
        }
    }
    out
}

fn base64(text: &str) -> Option<Vec<u8>> {
    use base64::Engine;
    let text: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    base64::engine::general_purpose::STANDARD.decode(text).ok()
}

/// How the text is at one place of the page
#[derive(Clone)]
struct Style {
    run: Run,
    align: Align,
    indent: f32,
    after: f32,
    heading: u8,
    /// How many lists it is in
    lists: usize,
}

impl Style {
    fn paragraph(&self) -> Paragraph {
        Paragraph {
            heading: self.heading,
            align: self.align,
            indent: self.indent,
            before: if self.heading > 0 { 8. } else { 0. },
            after: self.after,
            lines: if self.heading > 0 { 1.05 } else { 1.2 },
            ..Default::default()
        }
    }
}

struct Maker<'a> {
    theme: &'a Theme,
    fetch: Fetch<'a>,
    start: Instant,
    out: Vec<Block>,
    now: Paragraph,
    /// For the next paragraph: a dot, or a number
    mark: Option<String>,
    pictures: Pictures,
    bytes: usize,
    anchors: HashMap<String, usize>,
    lines: Vec<(usize, usize)>,
    /// Which block of the page it is, while what is inside of that is made
    outer: Option<usize>,
}

/// The value of an attribute
fn get(node: &Handle, name: &str) -> Option<String> {
    let NodeData::Element { attrs, .. } = &node.data else { return None };
    attrs.borrow().iter().find(|a| &*a.name.local == name).map(|a| a.value.to_string())
}

fn tag(node: &Handle) -> &str {
    if let NodeData::Element { name, .. } = &node.data { &name.local } else { "" }
}

/// All of the text in it, as it is
fn text_in(node: &Handle) -> String {
    let mut out = String::new();
    let mut rest = vec![node.clone()];
    while let Some(node) = rest.pop() {
        match &node.data {
            NodeData::Text { contents } => out.push_str(&contents.borrow()),
            _ if tag(&node) == "br" => out.push('\n'),
            _ => rest.extend(node.children.borrow().iter().rev().cloned()),
        }
    }
    out
}

/// Pixels out of `12`, `12px` or `50%`, in points
fn length(text: &str) -> Option<f32> {
    let text = text.trim();
    if let Some(part) = text.strip_suffix('%') {
        // Of the width that text has on a page
        return part.trim().parse::<f32>().ok().map(|p| p.clamp(1., 100.) * 4.55);
    }
    text.trim_end_matches("px").trim().parse::<f32>().ok().filter(|n| *n > 0.).map(|n| n * 0.75)
}

/// The name under which links reach a heading, as GitHub makes it
fn slug(text: &str) -> String {
    let small = text.trim().to_lowercase();
    let keep = small.chars().filter(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_'));
    keep.map(|c| if c == ' ' { '-' } else { c }).collect()
}

fn letters(mut n: usize) -> String {
    let mut out = Vec::new();
    while n > 0 {
        out.push(b'a' + ((n - 1) % 26) as u8);
        n = (n - 1) / 26;
    }
    out.iter().rev().map(|b| *b as char).collect()
}

fn roman(mut n: usize) -> String {
    const SIGNS: [(usize, &str); 13] = [
        (1000, "m"),
        (900, "cm"),
        (500, "d"),
        (400, "cd"),
        (100, "c"),
        (90, "xc"),
        (50, "l"),
        (40, "xl"),
        (10, "x"),
        (9, "ix"),
        (5, "v"),
        (4, "iv"),
        (1, "i"),
    ];
    let mut out = String::new();
    for (worth, sign) in SIGNS {
        while n >= worth && out.len() < 30 {
            out.push_str(sign);
            n -= worth;
        }
    }
    out
}

impl<'a> Maker<'a> {
    fn new(theme: &'a Theme, fetch: Fetch<'a>) -> Self {
        Self {
            theme,
            fetch,
            start: Instant::now(),
            out: Vec::new(),
            now: Paragraph::default(),
            mark: None,
            pictures: Pictures::new(),
            bytes: 0,
            anchors: HashMap::new(),
            lines: Vec::new(),
            outer: None,
        }
    }

    fn done(mut self) -> Document {
        self.flush();
        Document { blocks: self.out, pictures: self.pictures, anchors: self.anchors, lines: self.lines }
    }

    fn markdown(&mut self, text: &str) {
        use pulldown_cmark::{CowStr, Event, Options, Parser};
        // What stands between lines at the top is about the page.
        let head = text.strip_prefix("---\n").or(text.strip_prefix("---\r\n"));
        let head = head.and_then(|t| ["\n---\n", "\n---\r\n"].iter().find_map(|end| t.split_once(end)));
        let (text, before) = match head {
            Some((about, rest)) if self.out.is_empty() => {
                self.code(about, "yaml", 0.);
                (rest, about.lines().count() + 2)
            }
            _ => (text, 0),
        };
        let with = Options::ENABLE_TABLES
            | Options::ENABLE_FOOTNOTES
            | Options::ENABLE_STRIKETHROUGH
            | Options::ENABLE_TASKLISTS
            | Options::ENABLE_GFM
            | Options::ENABLE_DEFINITION_LIST
            | Options::ENABLE_MATH;
        let mut page = String::with_capacity(text.len() * 3 / 2);
        // In front of every part that isn't inside of another one stands which line it is, so that the page can follow
        // the text.
        let (mut depth, mut line, mut upto) = (0_usize, before, 0);
        let events = Parser::new_ext(text, with).into_offset_iter().flat_map(|(event, range)| {
            let mark = (depth == 0 && matches!(event, Event::Start(_) | Event::Rule)).then(|| {
                line += text.get(upto..range.start).map_or(0, |t| t.matches('\n').count());
                upto = upto.max(range.start);
                Event::Html(CowStr::from(format!("<a data-line={line}></a>")))
            });
            match event {
                Event::Start(_) => depth += 1,
                Event::End(_) => depth = depth.saturating_sub(1),
                _ => {}
            }
            [mark, Some(event)].into_iter().flatten()
        });
        pulldown_cmark::html::push_html(&mut page, events);
        self.html(&page);
    }

    fn html(&mut self, text: &str) {
        let page = html5ever::parse_document(RcDom::default(), Default::default()).one(text);
        let style = Style {
            run: Run { size: SIZE, ..Run::default() },
            align: Align::Left,
            indent: 0.,
            after: 7.,
            heading: 0,
            lists: 0,
        };
        self.flush();
        self.now = style.paragraph();
        self.walk(&page.document, &style, 0);
        self.flush();
    }

    /// Ends the paragraph.
    fn flush(&mut self) {
        let mut done = Paragraph { runs: Vec::new(), ..self.now.clone() };
        std::mem::swap(&mut done, &mut self.now);
        while let Some(last) = done.runs.last_mut() {
            let kept = last.text.trim_end_matches([' ', '\n']).len();
            last.text.truncate(kept);
            if kept > 0 {
                break;
            }
            done.runs.pop();
        }
        if !done.runs.is_empty() {
            done.mark = self.mark.take();
            self.out.push(Block::Text(done));
        }
    }

    fn say(&mut self, text: &str, style: &Style) {
        let mut out = String::with_capacity(text.len());
        let mut space = self.now.runs.last().is_none_or(|r| r.text.ends_with([' ', '\n']));
        for c in text.chars() {
            if c.is_ascii_whitespace() {
                if !space {
                    out.push(' ');
                }
                space = true;
            } else {
                out.push(c);
                space = false;
            }
        }
        self.now.push(Run { text: out, ..style.run.clone() });
    }

    /// Something that starts on a line of its own, and what is in it
    fn block(&mut self, node: &Handle, style: &Style, outer: &Style, depth: usize) {
        self.flush();
        self.now = style.paragraph();
        self.inside(node, style, depth);
        self.flush();
        self.now = outer.paragraph();
    }

    fn inside(&mut self, node: &Handle, style: &Style, depth: usize) {
        for child in node.children.borrow().iter() {
            self.walk(child, style, depth + 1);
        }
    }

    /// Makes blocks that are inside of another one.
    fn apart(&mut self, style: &Style, make: impl FnOnce(&mut Self)) -> Vec<Block> {
        self.flush();
        let first = self.outer.is_none();
        if first {
            self.outer = Some(self.out.len());
        }
        let out = std::mem::take(&mut self.out);
        let (mark, now) = (self.mark.take(), std::mem::replace(&mut self.now, style.paragraph()));
        make(self);
        self.flush();
        (self.mark, self.now) = (mark, now);
        if first {
            self.outer = None;
        }
        std::mem::replace(&mut self.out, out)
    }

    /// Adds something that isn't text, as far in as the text around it.
    fn put(&mut self, block: Block, indent: f32) {
        self.flush();
        // A dot whose text begins with something else stands alone.
        if let Some(mark) = self.mark.take() {
            self.out.push(Block::Text(Paragraph { mark: Some(mark), indent, lines: 1.2, ..Default::default() }));
        }
        self.out.push(match indent > 0. {
            true => Block::Part { indent, line: None, blocks: vec![block] },
            false => block,
        });
    }

    fn code(&mut self, text: &str, language: &str, indent: f32) {
        let text = text.trim_end().trim_start_matches(['\n', '\r']);
        let left = PATIENCE.saturating_sub(self.start.elapsed());
        self.put(Block::Code(highlight_as(language, text, self.theme, left)), indent);
    }

    /// What a cell of a notebook wrote or drew
    fn output(&mut self, output: &serde_json::Value) {
        let words = |text: String| text.lines().map(|l| Line { text: l.into(), spans: Vec::new() }).collect::<Vec<_>>();
        let made = &output["data"];
        for kind in ["image/png", "image/jpeg", "image/svg+xml"] {
            let text = joined(&made[kind]);
            if !text.is_empty() {
                let data = if kind.contains("svg") { Some(text.into_bytes()) } else { base64(&text) };
                if let Some(data) = data {
                    let name = format!("output {}", self.pictures.len());
                    self.picture(name, Arc::new(data), 0., 0., 0.);
                }
                return;
            }
        }
        let page = joined(&made["text/html"]);
        if !page.is_empty() {
            return self.html(&page);
        }
        let marks = joined(&made["text/markdown"]);
        if !marks.is_empty() {
            return self.markdown(&marks);
        }
        let text = [&made["text/plain"], &output["text"], &output["traceback"]].into_iter().map(joined);
        let text = plain(&text.collect::<String>());
        if !text.trim().is_empty() {
            let line = if output["output_type"] == "error" { [0xd6, 0x45, 0x45] } else { QUOTE };
            self.put(Block::Part { indent: 0., line: Some(line), blocks: vec![Block::Code(words(text))] }, 0.);
        }
    }

    fn picture(&mut self, name: String, data: Arc<Vec<u8>>, w: f32, h: f32, indent: f32) {
        self.bytes += data.len();
        self.pictures.insert(name.clone(), data);
        self.put(Block::Picture(Picture { name, w, h }), indent);
    }

    fn shown(&mut self, node: &Handle, style: &Style) {
        let src = get(node, "src").unwrap_or_default();
        let size = |name| get(node, name).as_deref().and_then(length).unwrap_or(0.);
        let (w, h) = (size("width"), size("height"));
        if self.pictures.contains_key(&src) {
            return self.put(Block::Picture(Picture { name: src, w, h }), style.indent);
        }
        let web = src.starts_with("//") || src.split_once("://").is_some_and(|(s, _)| s.len() > 1);
        let room = self.pictures.len() < PICTURES && self.bytes < PICTURE_BYTES;
        let data = match src.strip_prefix("data:") {
            _ if !room || web || src.is_empty() => None,
            Some(data) => data.split_once(";base64,").and_then(|(_, d)| base64(d)).map(Arc::new),
            None => (self.fetch)(&src),
        };
        if let Some(data) = data {
            return self.picture(src, data, w, h, style.indent);
        }
        // It can't be shown, but it can be named.
        let alt = get(node, "alt").filter(|a| !a.trim().is_empty());
        let name = alt.or(get(node, "title")).unwrap_or_else(|| "picture".into());
        let link = style.run.link.clone().or(web.then_some(src));
        let run = Run { link, italic: true, ..style.run.clone() };
        self.say(&format!(" {} ", name.trim()), &Style { run, ..style.clone() });
    }

    fn table(&mut self, node: &Handle, style: &Style, depth: usize) {
        fn rows(node: &Handle, out: &mut Vec<Handle>) {
            for child in node.children.borrow().iter() {
                match tag(child) {
                    "tr" => out.push(child.clone()),
                    "thead" | "tbody" | "tfoot" => rows(child, out),
                    "caption" => out.insert(0, child.clone()),
                    _ => {}
                }
            }
        }
        let mut found = Vec::new();
        rows(node, &mut found);
        let mut made: Vec<Vec<Cell>> = Vec::new();
        // How long the longest text of each column is, and how many more rows a cell above reaches down.
        let (mut longest, mut down) = (Vec::<usize>::new(), Vec::<usize>::new());
        for row in found {
            if tag(&row) == "caption" {
                self.block(&row, &Style { align: Align::Centre, ..style.clone() }, style, depth);
                continue;
            }
            let mut cells = Vec::new();
            for cell in row.children.borrow().iter().filter(|c| matches!(tag(c), "td" | "th")) {
                while down.get(at(&cells)).is_some_and(|d| *d > 0) {
                    down[at(&cells)] -= 1;
                    cells.push(Cell { span: 1, joined: true, ..Default::default() });
                }
                let number = |name: &str| get(cell, name).and_then(|n| n.trim().parse::<usize>().ok()).unwrap_or(1);
                let (span, reach) = (number("colspan").clamp(1, 100), number("rowspan").clamp(1, 1000));
                let mut inner = Style { indent: 0., after: 1., lists: 0, ..style.clone() };
                inner.run.bold |= tag(cell) == "th";
                inner.align = aligned(cell).unwrap_or(Align::Left);
                let blocks = self.apart(&inner, |this| this.inside(cell, &inner, depth));
                let from = at(&cells);
                longest.resize(longest.len().max(from + span), 1);
                down.resize(down.len().max(from + span), 0);
                let long = blocks.iter().map(width).max().unwrap_or(1);
                for column in from..from + span {
                    longest[column] = longest[column].max(long / span);
                    down[column] = reach - 1;
                }
                cells.push(Cell { blocks, span, ..Default::default() });
            }
            while at(&cells) < down.len() && down[at(&cells)] > 0 {
                down[at(&cells)] -= 1;
                cells.push(Cell { span: 1, joined: true, ..Default::default() });
            }
            if !cells.is_empty() {
                made.push(cells);
            }
        }
        if made.is_empty() {
            return;
        }
        for row in &mut made {
            // Every row reaches the right side.
            let missing = longest.len().saturating_sub(at(row));
            if missing > 0 {
                row.push(Cell { span: missing, ..Default::default() });
            }
        }
        let parts: Vec<f32> = longest.iter().map(|l| (*l as f32).clamp(5., 60.).sqrt()).collect();
        let whole: f32 = parts.iter().sum();
        let table = Table { columns: parts.iter().map(|p| p / whole).collect(), rows: made };
        self.put(Block::Table(table), style.indent);
    }

    fn list(&mut self, node: &Handle, style: &Style, depth: usize) {
        let ordered = tag(node) == "ol";
        let mut number = get(node, "start").and_then(|s| s.trim().parse().ok()).unwrap_or(1_usize);
        let kind = get(node, "type").unwrap_or_default();
        let inner = Style { indent: style.indent + STEP, after: 3., lists: style.lists + 1, ..style.clone() };
        self.flush();
        let from = self.out.len();
        for item in node.children.borrow().iter() {
            if tag(item) != "li" {
                self.walk(item, &inner, depth + 1);
                continue;
            }
            if let Some(mark) = self.mark.take() {
                self.out.push(Block::Text(Paragraph { mark: Some(mark), ..style.paragraph() }));
            }
            self.mark = Some(match &kind[..] {
                _ if !ordered => ["•", "◦", "▪"][style.lists.min(2)].into(),
                "a" => letters(number) + ".",
                "A" => letters(number).to_uppercase() + ".",
                "i" => roman(number) + ".",
                "I" => roman(number).to_uppercase() + ".",
                _ => format!("{number}."),
            });
            number += 1;
            self.block(item, &inner, style, depth + 1);
            if let Some(mark) = self.mark.take() {
                self.out.push(Block::Text(Paragraph { mark: Some(mark), ..inner.paragraph() }));
            }
        }
        // What follows keeps its distance.
        if style.lists == 0
            && let Some(Block::Text(last)) = self.out[from..].last_mut()
        {
            last.after = last.after.max(8.);
        }
        self.now = style.paragraph();
    }

    fn walk(&mut self, node: &Handle, style: &Style, depth: usize) {
        match &node.data {
            NodeData::Text { contents } => return self.say(&contents.borrow(), style),
            NodeData::Document => return self.inside(node, style, depth),
            NodeData::Element { .. } => {}
            _ => return,
        }
        let hidden = get(node, "style").is_some_and(|s| s.replace(' ', "").contains("display:none"));
        if hidden || get(node, "hidden").is_some() {
            return;
        }
        if depth > DEEPEST {
            return self.say(&text_in(node), style);
        }
        let name = tag(node);
        if let Some(id) = get(node, "id").or(if name == "a" { get(node, "name") } else { None }) {
            self.anchors.entry(id).or_insert(self.outer.unwrap_or(self.out.len()));
        }
        let mut inner = style.clone();
        let run = &mut inner.run;
        match name {
            "head" | "script" | "style" | "title" | "template" | "iframe" | "object" | "svg" | "math" | "select"
            | "textarea" | "link" | "meta" => {}
            "br" => self.now.push(Run { text: "\n".into(), ..style.run.clone() }),
            "hr" => self.put(Block::Rule, style.indent),
            "img" => self.shown(node, style),
            "video" | "audio" => {
                let src = get(node, "src")
                    .or_else(|| node.children.borrow().iter().find(|c| tag(c) == "source").and_then(|c| get(c, "src")));
                if let Some(src) = src {
                    run.link = Some(src.clone());
                    self.say(&format!(" ▶ {} ", src.rsplit('/').next().unwrap_or(&src)), &inner);
                }
            }
            "input" => {
                if get(node, "type").is_some_and(|t| t == "checkbox") {
                    let mark = if get(node, "checked").is_some() { "☑" } else { "☐" };
                    match &mut self.mark {
                        Some(dot) => *dot = mark.into(),
                        None => self.say(mark, style),
                    }
                }
            }
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                inner.heading = name.as_bytes()[1] - b'0';
                (run.size, run.bold) = (HEADINGS[inner.heading as usize - 1], true);
                (inner.after, inner.align) = (6., aligned(node).unwrap_or(style.align));
                self.flush();
                let at = self.outer.unwrap_or(self.out.len());
                let slug = slug(&text_in(node));
                let same = |n: usize| if n == 0 { slug.clone() } else { format!("{slug}-{n}") };
                if let Some(free) = (0..1000).map(same).find(|s| !self.anchors.contains_key(s)) {
                    self.anchors.insert(free, at);
                }
                self.block(node, &inner, style, depth);
            }
            "ul" | "ol" | "menu" => self.list(node, style, depth),
            "li" => self.block(node, &inner, style, depth),
            "dt" => {
                run.bold = true;
                inner.after = 1.;
                self.block(node, &inner, style, depth);
            }
            "dd" => {
                inner.indent += STEP;
                self.block(node, &inner, style, depth);
            }
            "summary" => {
                run.bold = true;
                self.block(node, &inner, style, depth);
            }
            "pre" => {
                let class = |n: &Handle| get(n, "class").unwrap_or_default();
                let mut classes = class(node);
                node.children.borrow().iter().for_each(|c| classes += &format!(" {}", class(c)));
                let named = classes.split_whitespace().find_map(|c| {
                    ["language-", "lang-", "highlight-source-"].iter().find_map(|start| c.strip_prefix(start))
                });
                self.code(&text_in(node), named.unwrap_or_default(), style.indent);
            }
            "blockquote" => {
                let class = get(node, "class").unwrap_or_default();
                let kind = NOTES.iter().find(|(name, ..)| class.ends_with(&format!("markdown-alert-{name}")));
                (inner.indent, inner.lists) = (0., 0);
                let blocks = self.apart(&inner, |this| {
                    if let Some((_, title, colour)) = kind {
                        let run = Run { bold: true, colour: Some(*colour), ..inner.run.clone() };
                        this.say(title, &Style { run, ..inner.clone() });
                        this.now.after = 3.;
                        this.flush();
                        this.now = inner.paragraph();
                    }
                    this.inside(node, &inner, depth);
                });
                let line = Some(kind.map_or(QUOTE, |k| k.2));
                self.put(Block::Part { indent: 0., line, blocks }, style.indent);
            }
            "table" => {
                self.table(node, style, depth);
                self.now = style.paragraph();
            }
            "b" | "strong" => self.inline(node, Style { run: Run { bold: true, ..inner.run }, ..inner }, depth),
            "i" | "em" | "cite" | "dfn" | "var" => {
                self.inline(node, Style { run: Run { italic: true, ..inner.run }, ..inner }, depth)
            }
            "u" | "ins" => self.inline(node, Style { run: Run { underlined: true, ..inner.run }, ..inner }, depth),
            "s" | "del" | "strike" => {
                self.inline(node, Style { run: Run { struck: true, ..inner.run }, ..inner }, depth)
            }
            "sup" if get(node, "class").is_some_and(|c| c == "footnote-definition-label") => {
                self.mark = Some(text_in(node).trim().to_string() + ".");
            }
            "sup" | "sub" => {
                run.raised = if name == "sup" { 1 } else { -1 };
                self.inline(node, inner, depth);
            }
            "code" | "kbd" | "samp" | "tt" => {
                run.font = Some(MONO.into());
                self.inline(node, inner, depth);
            }
            "mark" => {
                (run.back, run.colour) = (Some([0xff, 0xe8, 0x8a]), Some([0x1b, 0x1d, 0x21]));
                self.inline(node, inner, depth);
            }
            "a" if get(node, "data-line").is_some() => {
                self.flush();
                self.now = style.paragraph();
                let line = get(node, "data-line").and_then(|l| l.parse().ok());
                self.lines.extend(line.map(|l| (l, self.outer.unwrap_or(self.out.len()))));
            }
            "a" => {
                run.link = get(node, "href").filter(|h| !h.trim().is_empty()).or(run.link.take());
                self.inline(node, inner, depth);
            }
            "q" => {
                self.say("“", style);
                self.inline(node, inner, depth);
                self.now.push(Run { text: "”".into(), ..style.run.clone() });
            }
            "span" if get(node, "class").is_some_and(|c| c.starts_with("math")) => {
                run.font = Some(MONO.into());
                self.inline(node, inner, depth);
            }
            _ if is_block(name) => {
                if get(node, "class").is_some_and(|c| c == "footnote-definition") {
                    inner.indent += STEP;
                }
                inner.align = if name == "center" { Align::Centre } else { aligned(node).unwrap_or(style.align) };
                self.block(node, &inner, style, depth);
            }
            _ => self.inside(node, style, depth),
        }
    }

    fn inline(&mut self, node: &Handle, style: Style, depth: usize) {
        self.inside(node, &style, depth);
    }
}

const QUOTE: Rgb = [0x8d, 0x95, 0xa1];
const NOTES: [(&str, &str, Rgb); 5] = [
    ("note", "Note", [0x3b, 0x82, 0xe6]),
    ("tip", "Tip", [0x2e, 0xa0, 0x5f]),
    ("important", "Important", [0x94, 0x66, 0xe0]),
    ("warning", "Warning", [0xc6, 0x8a, 0x1c]),
    ("caution", "Caution", [0xd6, 0x45, 0x45]),
];

/// Which column comes next
fn at(cells: &[Cell]) -> usize {
    cells.iter().map(|c| c.span).sum()
}

/// About how many letters wide it is
fn width(block: &Block) -> usize {
    match block {
        Block::Text(p) => p.text().split('\n').map(|l| l.chars().count()).max().unwrap_or(0),
        Block::Picture(_) => 30,
        Block::Code(lines) => lines.iter().map(|l| l.text.chars().count()).max().unwrap_or(0),
        Block::Part { blocks, .. } => blocks.iter().map(width).max().unwrap_or(0),
        _ => 20,
    }
}

fn aligned(node: &Handle) -> Option<Align> {
    let style = get(node, "style").unwrap_or_default().replace(' ', "");
    let said = style.split(';').find_map(|s| s.strip_prefix("text-align:")).map(str::to_string);
    match said.or(get(node, "align"))?.trim() {
        "center" => Some(Align::Centre),
        "right" | "end" => Some(Align::Right),
        "left" | "start" => Some(Align::Left),
        _ => None,
    }
}

fn is_block(name: &str) -> bool {
    const ALL: [&str; 23] = [
        "html",
        "body",
        "p",
        "div",
        "section",
        "article",
        "main",
        "header",
        "footer",
        "nav",
        "aside",
        "figure",
        "figcaption",
        "address",
        "details",
        "form",
        "fieldset",
        "legend",
        "center",
        "dl",
        "noscript",
        "search",
        "hgroup",
    ];
    ALL.contains(&name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn theme() -> Theme {
        yonder_core::theme::all().into_iter().find(|c| c.name == "Yonder Day").unwrap().load().unwrap()
    }

    /// A page in short: one line for each block
    fn short(blocks: &[Block]) -> String {
        let mut out = String::new();
        for block in blocks {
            match block {
                Block::Text(p) => {
                    let sign = "#".repeat(p.heading.into()) + &">".repeat((p.indent / STEP) as usize);
                    let mark = p.mark.clone().unwrap_or_default();
                    let text: String = p
                        .runs
                        .iter()
                        .map(|r| {
                            let mut t = r.text.replace('\n', "/");
                            for (on, sign) in [
                                (r.bold && p.heading == 0, "*"),
                                (r.italic, "_"),
                                (r.struck, "~"),
                                (r.font.is_some(), "`"),
                                (r.raised > 0, "^"),
                            ] {
                                if on {
                                    t = format!("{sign}{t}{sign}");
                                }
                            }
                            r.link.as_ref().map_or(t.clone(), |l| format!("[{t}]({l})"))
                        })
                        .collect();
                    out += [&sign[..], &mark, &text]
                        .into_iter()
                        .filter(|s| !s.is_empty())
                        .collect::<Vec<_>>()
                        .join(" ")
                        .as_str();
                }
                Block::Code(lines) => {
                    out += &format!("code {}", lines.iter().map(|l| &l.text[..]).collect::<Vec<_>>().join("/"))
                }
                Block::Part { blocks, line, .. } => {
                    let sign = if line.is_some() { "|" } else { ":" };
                    out += &format!("{sign}{}", short(blocks).trim_end().replace('\n', &format!("\n{sign}")));
                }
                Block::Table(t) => {
                    let row = |r: &Vec<Cell>| {
                        let cell = |c: &Cell| match c.joined {
                            true => "^".into(),
                            false => short(&c.blocks).trim_end().replace('\n', "+") + &"<".repeat(c.span - 1),
                        };
                        r.iter().map(cell).collect::<Vec<_>>().join(" ; ")
                    };
                    out += &t.rows.iter().map(row).collect::<Vec<_>>().join("\n");
                }
                Block::Picture(p) => out += &format!("picture {} {}x{}", p.name, p.w, p.h),
                Block::Rule => out += "---",
                Block::Page => out += "page",
            }
            out.push('\n');
        }
        out
    }

    fn md(text: &str) -> String {
        short(&markdown(text, &theme(), &|_| None).blocks)
    }

    fn page(text: &str) -> String {
        short(&html(text, &theme(), &|_| None).blocks)
    }

    #[test]
    fn markdown_becomes_blocks() {
        assert_eq!(md("# A *b*\n\nText **bold** and\n_so on_ `x = 1`."), "# A _b_\nText *bold* and _so on_ `x = 1`.\n");
        assert_eq!(md("- one\n- two\n  1. a\n  2. b\n\nafter"), "> • one\n> • two\n>> 1. a\n>> 2. b\nafter\n");
        assert_eq!(md("- [x] done\n- [ ] not yet"), "> ☑ done\n> ☐ not yet\n");
        assert_eq!(md("```rust\nfn a() {}\n\n    b\n```"), "code fn a() {}//    b\n");
        assert_eq!(md("1. x\n\n   ```\n   y\n   ```"), "> 1. x\n:code y\n");
        assert_eq!(md("a|b\n-|-:\n1|~~2~~"), "*a* ; *b*\n1 ; ~2~\n");
        assert_eq!(md("> a\n>\n> b\n\n---"), "|a\n|b\n---\n");
        assert_eq!(md("> [!TIP]\n> Try it"), "|*Tip*\n|Try it\n");
        assert_eq!(md("---\ntitle: x\n---\nText"), "code title: x\nText\n");
        assert_eq!(md("See[^1].\n\n[^1]: There."), "See[^1^](#1).\n> 1. There.\n");
    }

    #[test]
    fn html_becomes_blocks() {
        assert_eq!(page("<title>t</title><script>x()</script><p>a <b>b</b>\n c<br>d"), "a *b* c/d\n");
        assert_eq!(page("a<div>b<div>c</div>d</div>e"), "a\nb\nc\nd\ne\n");
        assert_eq!(page("<p hidden>x</p><p style='display: none'>y</p>z"), "z\n");
        assert_eq!(page("<table><tr><th>a<td rowspan=2>b<tr><td>c<tr><td colspan=2>d</table>"), "*a* ; b\nc ; ^\nd<\n");
        assert_eq!(page("<ol type=a start=2><li>x<li><ul><li>y</ul></ol>"), "> b. x\n> c.\n>> ◦ y\n");
        assert_eq!(page("<a href=' '>x</a> <a href='#y'>z</a>"), "x [z](#y)\n");
    }

    #[test]
    fn pictures_beside_it_are_shown_and_others_named() {
        let fetch = |path: &str| (path == "a.png").then(|| Arc::new(vec![1, 2, 3]));
        let made =
            markdown("![far](https://x.example/b.png)\n![gone](c.png)\n\n<img src=a.png width=40>", &theme(), &fetch);
        assert_eq!(short(&made.blocks), "[_far _](https://x.example/b.png)_gone_\npicture a.png 30x0\n");
        assert_eq!(made.pictures.len(), 1);
        let made = html("<img src='data:image/png;base64,AQID'>", &theme(), &fetch);
        assert_eq!(made.pictures.values().next().unwrap()[..], [1, 2, 3]);
    }

    #[test]
    fn links_find_their_headings() {
        let made = markdown("Text\n\n## How it works!\n\n### Same\n### Same\n<a id=here></a>x", &theme(), &|_| None);
        let find = |name: &str| made.anchors.get(name).copied();
        assert_eq!((find("how-it-works"), find("same"), find("same-1")), (Some(1), Some(2), Some(3)));
        assert_eq!(find("here"), Some(4));
        let made = markdown("---\na: b\n---\n# x\n\ny\nz\n\n---\n- a\n\n  b\n- c", &theme(), &|_| None);
        assert_eq!(made.lines, [(3, 1), (5, 2), (8, 3), (9, 4)]);
    }

    #[test]
    fn a_deep_or_broken_page_does_no_harm() {
        let made = page(&("<div>".repeat(20_000) + "deep"));
        assert_eq!(made, "deep\n");
        let made = page(&("<b><i>".repeat(5_000) + "x<table><p>y"));
        assert!(made.contains('x') && made.contains('y'));
        page("<table><tr><td rowspan=999999 colspan=999999>a<tr><td>b");
    }

    #[test]
    fn notebooks_show_code_and_what_came_out() {
        let text = r##"{"metadata":{"language_info":{"name":"python"}},"cells":[
            {"cell_type":"markdown","source":["# Tides\n","text"]},
            {"cell_type":"code","source":"print(1)","outputs":[
                {"output_type":"stream","text":["\u001b[31m1\u001b[0m\n"]},
                {"output_type":"display_data","data":{"image/png":"AQID","text/plain":"<Figure>"}},
                {"output_type":"execute_result","data":{"text/html":["<b>x</b>"]}}]}]}"##;
        let made = notebook(text, &theme(), &|_| None).unwrap();
        assert_eq!(short(&made.blocks), "# Tides\ntext\ncode print(1)\n|code 1\npicture output 0 0x0\n*x*\n");
        assert!(notebook("{}", &theme(), &|_| None).is_err());
    }
}
