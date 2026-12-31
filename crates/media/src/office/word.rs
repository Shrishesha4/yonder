//! Word documents

use super::xml::Node;
use super::{Align, Block, Cell, Link, Paragraph, Parts, Picture, Pictures, Run, Table, points, rgb};
use crate::bad;
use std::collections::HashMap;
use std::io;

#[derive(Debug, Default)]
pub struct Document {
    pub blocks: Vec<Block>,
    pub pictures: Pictures,
    /// Where links inside of it lead: the number of a block
    pub anchors: std::collections::HashMap<String, usize>,
    /// For a page made of text: from which line on, counted from zero, it is which block
    pub lines: Vec<(usize, usize)>,
}

/// How a style changes what it is based on
#[derive(Default)]
struct Style<'a> {
    base: Option<&'a str>,
    paragraph: Option<&'a Node>,
    letters: Option<&'a Node>,
    heading: u8,
}

struct Level {
    format: String,
    text: String,
    start: u32,
    indent: f32,
}

struct Reader<'a> {
    styles: HashMap<&'a str, Style<'a>>,
    usual: &'a str,
    /// The look of everything before its style
    first: (Run, Paragraph),
    /// The levels of a list by its number
    lists: HashMap<&'a str, HashMap<u8, Level>>,
    counts: HashMap<(String, u8), u32>,
    links: HashMap<String, Link>,
    notes: Vec<String>,
}

/// The unit is a twentieth of a point.
fn twentieth(node: &Node, name: &str) -> Option<f32> {
    node.number(name).map(|n| n / 20.)
}

fn letters(run: &mut Run, from: &Node) {
    for (name, to) in [("b", 0), ("i", 1), ("u", 2), ("strike", 3), ("dstrike", 3)] {
        if let Some(on) = from.on(name) {
            *[&mut run.bold, &mut run.italic, &mut run.underlined, &mut run.struck][to] = on;
        }
    }
    if let Some(size) = from.val("sz").and_then(|s| s.parse::<f32>().ok()) {
        run.size = (size / 2.).clamp(1., 400.);
    }
    if let Some(colour) = from.val("color") {
        run.colour = rgb(colour);
    }
    if let Some(font) = from.kid("rFonts").and_then(|f| f.get("ascii")) {
        run.font = Some(font.into());
    }
    if let Some(shade) = from.kid("shd").and_then(|s| s.get("fill")) {
        run.back = rgb(shade);
    }
    match from.val("highlight") {
        Some("none") => run.back = None,
        Some(name) => run.back = marker(name).or(run.back),
        None => {}
    }
    match from.val("vertAlign") {
        Some("superscript") => run.raised = 1,
        Some("subscript") => run.raised = -1,
        Some(_) => run.raised = 0,
        None => {}
    }
}

fn marker(name: &str) -> Option<[u8; 3]> {
    Some(match name {
        "yellow" => [255, 255, 0],
        "green" => [0, 255, 0],
        "cyan" => [0, 255, 255],
        "magenta" => [255, 0, 255],
        "blue" => [0, 0, 255],
        "red" => [255, 0, 0],
        "darkBlue" => [0, 0, 139],
        "darkCyan" => [0, 139, 139],
        "darkGreen" => [0, 100, 0],
        "darkMagenta" => [139, 0, 139],
        "darkRed" => [139, 0, 0],
        "darkYellow" => [128, 128, 0],
        "darkGray" => [169, 169, 169],
        "lightGray" => [211, 211, 211],
        "black" => [0, 0, 0],
        _ => return None,
    })
}

fn shape(paragraph: &mut Paragraph, from: &Node) {
    match from.val("jc") {
        Some("center") => paragraph.align = Align::Centre,
        Some("right" | "end") => paragraph.align = Align::Right,
        Some(_) => paragraph.align = Align::Left,
        None => {}
    }
    if let Some(space) = from.kid("spacing") {
        paragraph.before = twentieth(space, "before").unwrap_or(paragraph.before);
        paragraph.after = twentieth(space, "after").unwrap_or(paragraph.after);
        if let Some(line) = space.number("line")
            && !matches!(space.get("lineRule"), Some("exact" | "atLeast"))
        {
            paragraph.lines = (line / 240.).clamp(0.8, 4.);
        }
    }
    if let Some(indent) = from.kid("ind") {
        paragraph.indent = twentieth(indent, "left").or(twentieth(indent, "start")).unwrap_or(paragraph.indent);
    }
}

/// The words of a list's number: 3, c, iii
pub(super) fn counted(format: &str, n: u32) -> String {
    let letters = || {
        let mut out = String::new();
        for _ in 0..(n.saturating_sub(1) / 26 + 1).min(20) {
            out.push((b'a' + ((n.max(1) - 1) % 26) as u8) as char);
        }
        out
    };
    let roman = || {
        let mut n = n.min(3999);
        let mut out = String::new();
        for (value, text) in [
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
        ] {
            while n >= value {
                out.push_str(text);
                n -= value;
            }
        }
        out
    };
    match format {
        "lowerLetter" => letters(),
        "upperLetter" => letters().to_uppercase(),
        "lowerRoman" => roman(),
        "upperRoman" => roman().to_uppercase(),
        "decimalZero" => format!("{n:02}"),
        "none" => String::new(),
        _ => n.to_string(),
    }
}

/// The dots of old fonts that only had pictures
pub(super) fn dot(text: &str) -> String {
    match text.chars().next() {
        Some('\u{f0b7}' | '\u{b7}') | None => "•".into(),
        Some('\u{f0a7}') => "▪".into(),
        Some('o') if text.len() == 1 => "◦".into(),
        Some('\u{f0d8}') => "➢".into(),
        Some('\u{f0fc}') => "✓".into(),
        Some('\u{f0e0}') => "→".into(),
        Some('\u{f000}'..='\u{f0ff}') => "•".into(),
        _ => text.into(),
    }
}

impl<'a> Reader<'a> {
    fn new(styles: Option<&'a Node>, numbering: Option<&'a Node>, links: HashMap<String, Link>) -> Self {
        let mut first = (Run::default(), Paragraph { lines: 1., ..Default::default() });
        let mut all = HashMap::new();
        let mut usual = "Normal";
        if let Some(styles) = styles {
            if let Some(from) = styles.at("docDefaults/rPrDefault/rPr") {
                letters(&mut first.0, from);
            }
            if let Some(from) = styles.at("docDefaults/pPrDefault/pPr") {
                shape(&mut first.1, from);
            }
            for style in styles.all("style") {
                let Some(id) = style.get("styleId") else { continue };
                if style.get("type") == Some("paragraph") && matches!(style.get("default"), Some("1" | "true")) {
                    usual = id;
                }
                let name = style.val("name").unwrap_or(id).to_lowercase();
                let level = style.at("pPr/outlineLvl").and_then(|l| l.number("val")).map(|l| l as u8 + 1);
                let heading = match name.strip_prefix("heading ").and_then(|n| n.parse().ok()).or(level) {
                    Some(n @ 1..=6) => n,
                    _ if name == "title" => 1,
                    _ => 0,
                };
                all.insert(
                    id,
                    Style {
                        base: style.val("basedOn"),
                        paragraph: style.kid("pPr"),
                        letters: style.kid("rPr"),
                        heading,
                    },
                );
            }
        }
        let mut lists = HashMap::new();
        if let Some(numbering) = numbering {
            for list in numbering.all("num") {
                let (Some(id), Some(kind)) = (list.get("numId"), list.val("abstractNumId")) else { continue };
                let Some(kind) = numbering.all("abstractNum").find(|a| a.get("abstractNumId") == Some(kind)) else {
                    continue;
                };
                let level = |l: &Node| {
                    let level = Level {
                        format: l.val("numFmt").unwrap_or("decimal").into(),
                        text: l.val("lvlText").unwrap_or("").into(),
                        start: l.val("start").and_then(|s| s.parse().ok()).unwrap_or(1),
                        indent: l
                            .at("pPr/ind")
                            .and_then(|i| twentieth(i, "left").or(twentieth(i, "start")))
                            .unwrap_or(0.),
                    };
                    Some((l.get("ilvl")?.parse::<u8>().ok()?, level))
                };
                lists.insert(id, kind.all("lvl").filter_map(level).collect());
            }
        }
        Self { styles: all, usual, first, lists, counts: HashMap::new(), links, notes: Vec::new() }
    }

    /// From what it is based on to the style itself. Some files have styles that are based on each other.
    fn chain(&self, id: &str) -> Vec<&Style<'a>> {
        let mut out = Vec::new();
        let mut next = self.styles.get(id);
        while let Some(style) = next
            && out.len() < 20
        {
            out.push(style);
            next = style.base.and_then(|b| self.styles.get(b));
        }
        out.reverse();
        out
    }

    fn mark(&mut self, list: &str, level: u8) -> Option<(String, f32)> {
        let levels = self.lists.get(list)?;
        let this = levels.get(&level)?;
        let count = self.counts.entry((list.into(), level)).or_insert(this.start.wrapping_sub(1));
        *count = count.wrapping_add(1);
        self.counts.retain(|(l, n), _| l != list || *n <= level);
        if this.format == "bullet" {
            return Some((dot(&this.text), this.indent));
        }
        let mut text = this.text.clone();
        for n in 0..=level {
            let Some(l) = levels.get(&n) else { continue };
            let count = self.counts.get(&(list.to_string(), n)).copied().unwrap_or(l.start);
            text = text.replace(&format!("%{}", n + 1), &counted(&l.format, count));
        }
        Some((text, this.indent))
    }

    fn blocks(&mut self, body: &Node, out: &mut Vec<Block>) {
        for node in &body.kids {
            match &*node.name {
                "p" => self.paragraph(node, out),
                "tbl" => out.push(Block::Table(self.table(node))),
                "sdt" => {
                    if let Some(inside) = node.kid("sdtContent") {
                        self.blocks(inside, out);
                    }
                }
                "ins" | "customXml" | "smartTag" => self.blocks(node, out),
                "AlternateContent" => {
                    if let Some(inside) = node.kid("Choice").or(node.kid("Fallback")) {
                        self.blocks(inside, out);
                    }
                }
                _ => {}
            }
        }
    }

    fn paragraph(&mut self, node: &Node, out: &mut Vec<Block>) {
        let (mut run, mut paragraph) = self.first.clone();
        let how = node.kid("pPr");
        let style = how.and_then(|p| p.val("pStyle")).unwrap_or(self.usual);
        let mut list: (Option<String>, u8) = (None, 0);
        let mut number = |p: &Node| {
            if let Some(n) = p.kid("numPr") {
                list.0 = n.val("numId").map(Into::into).or(list.0.take());
                list.1 = n.val("ilvl").and_then(|l| l.parse().ok()).unwrap_or(list.1);
            }
        };
        for style in self.chain(style) {
            if let Some(from) = style.paragraph {
                shape(&mut paragraph, from);
                number(from);
            }
            if let Some(from) = style.letters {
                letters(&mut run, from);
            }
            if style.heading > 0 {
                paragraph.heading = style.heading;
            }
        }
        if let Some(how) = how {
            number(how);
            // The list's own place, unless the paragraph has one
            if let (Some(id), level) = &list
                && let Some((mark, indent)) = self.mark(id, *level)
            {
                paragraph.mark = Some(mark).filter(|m| !m.is_empty());
                paragraph.indent = indent;
            }
            shape(&mut paragraph, how);
            if how.on("pageBreakBefore") == Some(true) {
                out.push(Block::Page);
            }
        }
        let mut after = Vec::new();
        self.runs(node, &run, None, &mut paragraph, out, &mut after);
        out.push(Block::Text(paragraph));
        out.append(&mut after);
    }

    /// `out` takes what comes before the rest of the paragraph, and `after` what comes after it.
    fn runs(
        &mut self,
        node: &Node,
        usual: &Run,
        link: Option<&str>,
        paragraph: &mut Paragraph,
        out: &mut Vec<Block>,
        after: &mut Vec<Block>,
    ) {
        for kid in &node.kids {
            match &*kid.name {
                "r" => {
                    let mut run = Run { link: link.map(Into::into), ..usual.clone() };
                    if let Some(how) = kid.kid("rPr") {
                        if let Some(style) = how.val("rStyle") {
                            for style in self.chain(style) {
                                if let Some(from) = style.letters {
                                    letters(&mut run, from);
                                }
                            }
                        }
                        letters(&mut run, how);
                        if how.on("vanish") == Some(true) {
                            continue;
                        }
                    }
                    self.run(kid, &run, paragraph, out, after);
                }
                "hyperlink" => {
                    let to = kid.prefixed("id").and_then(|id| self.links.get(id)).filter(|l| l.outside);
                    let to = to.map(|l| l.target.clone());
                    self.runs(kid, usual, to.as_deref().or(link), paragraph, out, after);
                }
                "ins" | "smartTag" | "fldSimple" | "customXml" => {
                    self.runs(kid, usual, link, paragraph, out, after);
                }
                "sdt" => {
                    if let Some(inside) = kid.kid("sdtContent") {
                        self.runs(inside, usual, link, paragraph, out, after);
                    }
                }
                // Formulas, as far as they are letters
                "oMath" | "oMathPara" => {
                    let mut text = String::new();
                    fn all(node: &Node, text: &mut String) {
                        if &*node.name == "t" {
                            text.push_str(&node.text);
                        }
                        node.kids.iter().for_each(|k| all(k, text));
                    }
                    all(kid, &mut text);
                    paragraph.push(Run { text, italic: true, ..usual.clone() });
                }
                _ => {}
            }
        }
    }

    fn run(&mut self, node: &Node, run: &Run, paragraph: &mut Paragraph, out: &mut Vec<Block>, after: &mut Vec<Block>) {
        for kid in &node.kids {
            let mut text = |text: &str| paragraph.push(Run { text: text.into(), ..run.clone() });
            match &*kid.name {
                "t" => text(&kid.text),
                "tab" => text("\t"),
                "noBreakHyphen" => text("-"),
                "cr" => text("\n"),
                "br" if kid.get("type") == Some("page") => {
                    if paragraph.runs.is_empty() {
                        out.push(Block::Page);
                    } else {
                        after.push(Block::Page);
                    }
                }
                "br" => text("\n"),
                "sym" => {
                    let c = kid.get("char").and_then(|c| u32::from_str_radix(c, 16).ok()).and_then(char::from_u32);
                    text(&c.map(|c| dot(&c.to_string())).unwrap_or_default());
                }
                "footnoteReference" | "endnoteReference" => {
                    if let Some(id) = kid.get("id") {
                        self.notes.push(format!("{}{id}", &kid.name[..1]));
                        let text = self.notes.len().to_string();
                        paragraph.push(Run { text, raised: 1, ..run.clone() });
                    }
                }
                "drawing" | "pict" | "object" => self.drawing(kid, after),
                "AlternateContent" => {
                    if let Some(inside) = kid.kid("Choice").or(kid.kid("Fallback")) {
                        self.run(inside, run, paragraph, out, after);
                    }
                }
                _ => {}
            }
        }
    }

    /// Pictures, and boxes with text
    fn drawing(&mut self, node: &Node, after: &mut Vec<Block>) {
        if let Some(text) = node.find("txbxContent") {
            return self.blocks(text, after);
        }
        let id = node.find("blip").and_then(|b| b.prefixed("embed"));
        let Some(id) = id.or_else(|| node.find("imagedata").and_then(|i| i.prefixed("id"))) else { return };
        let Some(link) = self.links.get(id).filter(|l| !l.outside) else { return };
        let extent = node.find("extent");
        let side = |n: &str| points(extent.and_then(|e| e.get(n)));
        after.push(Block::Picture(Picture { name: link.target.clone(), w: side("cx"), h: side("cy") }));
    }

    fn table(&mut self, node: &Node) -> Table {
        let mut table = Table::default();
        if let Some(grid) = node.kid("tblGrid") {
            table.columns = grid.all("gridCol").map(|c| c.number("w").unwrap_or(1.).max(1.)).collect();
        }
        let whole: f32 = table.columns.iter().sum();
        table.columns.iter_mut().for_each(|c| *c /= whole);
        fn rows<'n>(node: &'n Node, out: &mut Vec<&'n Node>) {
            for kid in &node.kids {
                match &*kid.name {
                    "tr" => out.push(kid),
                    "sdt" | "sdtContent" | "ins" => rows(kid, out),
                    _ => {}
                }
            }
        }
        let mut all = Vec::new();
        rows(node, &mut all);
        for row in all {
            let mut cells = Vec::new();
            for cell in row.all("tc") {
                let mut blocks = Vec::new();
                self.blocks(cell, &mut blocks);
                let how = cell.kid("tcPr");
                let span = how.and_then(|h| h.val("gridSpan")).and_then(|s| s.parse().ok()).unwrap_or(1);
                let merge = how.and_then(|h| h.kid("vMerge"));
                cells.push(Cell {
                    blocks,
                    span: span.clamp(1, 100),
                    back: how.and_then(|h| h.kid("shd")).and_then(|s| s.get("fill")).and_then(rgb),
                    joined: merge.is_some_and(|m| m.get("val") != Some("restart")),
                });
            }
            table.rows.push(cells);
        }
        let most = table.rows.iter().map(|r| r.iter().map(|c| c.span).sum::<usize>()).max().unwrap_or(1).max(1);
        if table.columns.len() < most {
            table.columns = vec![1. / most as f32; most];
        }
        table
    }
}

impl Document {
    pub fn open(data: Vec<u8>) -> io::Result<Self> {
        let mut parts = Parts::open(data)?;
        // Where the document itself is stands in the links of the whole archive.
        let main = parts.links("").into_values().find(|l| l.kind == "officeDocument").map(|l| l.target);
        let main = main.unwrap_or("word/document.xml".into());
        let whole = parts.xml(&main).ok_or_else(|| bad("This isn't a Word document, or it is damaged"))?;
        let body = whole.kid("body").ok_or_else(|| bad("This isn't a Word document"))?;
        let links = parts.links(&main);
        let mut part = |kind: &str| {
            let link = links.values().find(|l| l.kind == kind)?;
            parts.xml(&link.target)
        };
        let (styles, numbering) = (part("styles"), part("numbering"));
        let (feet, ends) = (part("footnotes"), part("endnotes"));
        let mut reader = Reader::new(styles.as_ref(), numbering.as_ref(), links);
        let mut blocks = Vec::new();
        reader.blocks(body, &mut blocks);
        for (i, id) in std::mem::take(&mut reader.notes).into_iter().enumerate() {
            let all = if id.starts_with('f') { &feet } else { &ends };
            let name = if id.starts_with('f') { "footnote" } else { "endnote" };
            let Some(note) = all.as_ref().and_then(|a| a.all(name).find(|n| n.get("id") == Some(&id[1..]))) else {
                continue;
            };
            let from = blocks.len();
            reader.blocks(note, &mut blocks);
            if let Some(Block::Text(first)) = blocks.get_mut(from) {
                first.mark = Some((i + 1).to_string());
            }
        }
        // Empty lines at the end are only there because Word wants one.
        while matches!(blocks.last(), Some(Block::Text(p)) if p.runs.is_empty()) {
            blocks.pop();
        }
        let mut names = Vec::new();
        named(&blocks, &mut names);
        Ok(Self { pictures: parts.pictures(names), blocks, ..Self::default() })
    }

    pub fn text(&self) -> String {
        let mut out = String::new();
        fn all(blocks: &[Block], out: &mut String) {
            for block in blocks {
                match block {
                    Block::Text(p) => {
                        out.push_str(&p.mark.as_ref().map(|m| format!("{m} ")).unwrap_or_default());
                        out.push_str(&p.text());
                        out.push('\n');
                    }
                    Block::Table(t) => {
                        for row in &t.rows {
                            for cell in row {
                                let mut text = String::new();
                                all(&cell.blocks, &mut text);
                                out.push_str(text.trim_end());
                                out.push('\t');
                            }
                            out.pop();
                            out.push('\n');
                        }
                    }
                    Block::Code(lines) => lines.iter().for_each(|l| {
                        out.push_str(&l.text);
                        out.push('\n');
                    }),
                    Block::Part { blocks, .. } => all(blocks, out),
                    Block::Picture(_) | Block::Page | Block::Rule => {}
                }
            }
        }
        all(&self.blocks, &mut out);
        out
    }
}

fn named(blocks: &[Block], out: &mut Vec<String>) {
    for block in blocks {
        match block {
            Block::Picture(p) => out.push(p.name.clone()),
            Block::Table(t) => t.rows.iter().flatten().for_each(|c| named(&c.blocks, out)),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::office::zipped;

    const HEAD: &str = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships""#;

    fn open(body: &str) -> Document {
        let link = |id: &str, kind: &str, target: &str, more: &str| {
            format!(r#"<Relationship Id="{id}" Type="http://x/{kind}" Target="{target}" {more}/>"#)
        };
        Document::open(zipped(&[
            ("_rels/.rels", &format!("<Relationships>{}</Relationships>", link("r1", "officeDocument", "word/document.xml", ""))),
            ("word/_rels/document.xml.rels", &format!("<Relationships>{}{}{}{}{}</Relationships>",
                link("s", "styles", "styles.xml", ""), link("n", "numbering", "numbering.xml", ""),
                link("f", "footnotes", "footnotes.xml", ""), link("p", "image", "media/a.png", ""),
                link("l", "hyperlink", "https://example.com/", "TargetMode=\"External\""))),
            ("word/styles.xml", &format!(r#"<w:styles {HEAD}><w:docDefaults><w:rPrDefault><w:rPr><w:sz w:val="20"/></w:rPr></w:rPrDefault></w:docDefaults>
                <w:style w:type="paragraph" w:default="1" w:styleId="Normal"><w:name w:val="Normal"/><w:pPr><w:spacing w:after="160"/></w:pPr></w:style>
                <w:style w:type="paragraph" w:styleId="H1"><w:name w:val="heading 1"/><w:basedOn w:val="Normal"/><w:rPr><w:b/><w:sz w:val="32"/><w:color w:val="2F5496"/></w:rPr></w:style>
                <w:style w:type="paragraph" w:styleId="Loop"><w:basedOn w:val="Loop"/></w:style></w:styles>"#)),
            ("word/numbering.xml", &format!(r#"<w:numbering {HEAD}><w:abstractNum w:abstractNumId="7"><w:lvl w:ilvl="0"><w:start w:val="1"/><w:numFmt w:val="decimal"/><w:lvlText w:val="%1."/><w:pPr><w:ind w:left="720"/></w:pPr></w:lvl>
                <w:lvl w:ilvl="1"><w:start w:val="1"/><w:numFmt w:val="lowerLetter"/><w:lvlText w:val="%1.%2)"/></w:lvl></w:abstractNum>
                <w:abstractNum w:abstractNumId="8"><w:lvl w:ilvl="0"><w:numFmt w:val="bullet"/><w:lvlText w:val="&#xF0B7;"/></w:lvl></w:abstractNum>
                <w:num w:numId="1"><w:abstractNumId w:val="7"/></w:num><w:num w:numId="2"><w:abstractNumId w:val="8"/></w:num></w:numbering>"#)),
            ("word/footnotes.xml", &format!(r#"<w:footnotes {HEAD}><w:footnote w:id="2"><w:p><w:r><w:t>Below</w:t></w:r></w:p></w:footnote></w:footnotes>"#)),
            ("word/media/a.png", "a picture"),
            ("word/document.xml", &format!("<w:document {HEAD}><w:body>{body}</w:body></w:document>")),
        ])).unwrap()
    }

    #[test]
    fn reads_text_with_its_look() {
        let doc = open(
            r#"<w:p><w:pPr><w:pStyle w:val="H1"/><w:jc w:val="center"/></w:pPr><w:r><w:t>Title</w:t></w:r></w:p>
            <w:p><w:r><w:t xml:space="preserve">Plain </w:t></w:r><w:r><w:rPr><w:b/><w:color w:val="FF0000"/></w:rPr><w:t>red &amp; bold</w:t></w:r>
              <w:del><w:r><w:delText>gone</w:delText></w:r></w:del><w:ins><w:r><w:t xml:space="preserve"> new</w:t></w:r></w:ins>
              <w:hyperlink r:id="l"><w:r><w:t>link</w:t></w:r></w:hyperlink><w:r><w:footnoteReference w:id="2"/></w:r></w:p>
            <w:p><w:pPr><w:pStyle w:val="Loop"/></w:pPr><w:r><w:br w:type="page"/><w:t>Next</w:t></w:r></w:p><w:p/>"#,
        );
        let texts: Vec<_> = doc
            .blocks
            .iter()
            .filter_map(|b| match b {
                Block::Text(p) => Some(p),
                _ => None,
            })
            .collect();
        let title = &texts[0];
        assert_eq!((title.heading, title.align, title.after), (1, Align::Centre, 8.));
        let run = &title.runs[0];
        assert_eq!((run.size, run.bold, run.colour), (16., true, Some([0x2f, 0x54, 0x96])));
        let second = &texts[1];
        assert_eq!(second.text(), "Plain red & bold newlink1");
        assert_eq!((second.runs[0].size, second.runs[1].bold, second.runs[1].colour), (10., true, Some([255, 0, 0])));
        assert_eq!(second.runs[3].link.as_deref(), Some("https://example.com/"));
        assert_eq!(second.runs[4].raised, 1);
        assert!(doc.blocks.contains(&Block::Page));
        let last = texts.last().unwrap();
        assert_eq!((last.text().as_str(), last.mark.as_deref()), ("Below", Some("1")));
    }

    #[test]
    fn counts_lists() {
        let item = |list: u8, level: u8| {
            format!(
                r#"<w:p><w:pPr><w:numPr><w:ilvl w:val="{level}"/><w:numId w:val="{list}"/></w:numPr></w:pPr><w:r><w:t>x</w:t></w:r></w:p>"#
            )
        };
        let all: String = [(1, 0), (1, 1), (1, 1), (1, 0), (1, 1), (2, 0)].map(|(l, n)| item(l, n)).concat();
        let doc = open(&all);
        let marks: Vec<String> = doc
            .blocks
            .iter()
            .filter_map(|b| match b {
                Block::Text(p) => p.mark.clone(),
                _ => None,
            })
            .collect();
        assert_eq!(marks, ["1.", "1.a)", "1.b)", "2.", "2.a)", "•"]);
        assert_eq!([1, 4, 9, 14, 40].map(|n| counted("lowerRoman", n)), ["i", "iv", "ix", "xiv", "xl"]);
        assert_eq!([1, 26, 27].map(|n| counted("upperLetter", n)), ["A", "Z", "AA"]);
    }

    #[test]
    fn reads_tables_and_pictures() {
        let doc = open(
            r#"<w:tbl><w:tblGrid><w:gridCol w:w="1000"/><w:gridCol w:w="3000"/></w:tblGrid>
            <w:tr><w:tc><w:tcPr><w:gridSpan w:val="2"/><w:shd w:fill="DDEEFF"/></w:tcPr><w:p><w:r><w:t>Wide</w:t></w:r></w:p></w:tc></w:tr>
            <w:tr><w:tc><w:p><w:r><w:t>a</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:drawing><inline><extent cx="1270000" cy="635000"/><blip r:embed="p"/></inline></w:drawing></w:r></w:p></w:tc></w:tr></w:tbl>"#,
        );
        let Block::Table(table) = &doc.blocks[0] else { panic!("no table") };
        assert_eq!(table.columns, [0.25, 0.75]);
        assert_eq!((table.rows[0][0].span, table.rows[0][0].back), (2, Some([0xdd, 0xee, 0xff])));
        assert!(table.rows[1][1].blocks.contains(&Block::Picture(Picture {
            name: "word/media/a.png".into(),
            w: 100.,
            h: 50.
        })));
        assert_eq!(**doc.pictures["word/media/a.png"], *b"a picture");
        assert_eq!(doc.text(), "Wide\na\t\n");
    }
}
