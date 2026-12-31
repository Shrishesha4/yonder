//! PowerPoint slides. What a slide doesn't say itself comes from its layout, and then from its master.

use super::word::{counted, dot};
use super::xml::Node;
use super::{Align, Block, Cell, Link, Paragraph, Parts, Pictures, Rgb, Run, Table, points, rgb};
use crate::bad;
use std::collections::HashMap;
use std::io;

#[derive(Debug, Default)]
pub struct Slides {
    /// In points
    pub size: (f32, f32),
    pub slides: Vec<Slide>,
    pub pictures: Pictures,
}

#[derive(Debug, Default)]
pub struct Slide {
    pub back: Option<Fill>,
    pub shapes: Vec<Shape>,
    /// What only the speaker sees
    pub notes: String,
}

/// With how much of it is there, from 0 to 1
pub type Colour = (Rgb, f32);

#[derive(Clone, Debug, PartialEq)]
pub enum Fill {
    Plain(Colour),
    /// From one colour to another, at an angle in degrees: 0 is to the right, and 90 down.
    Blend(Colour, Colour, f32),
    /// Its name among the pictures
    Picture(String),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Line {
    pub colour: Colour,
    pub width: f32,
}

/// A step of an outline. Places are parts of the shape's size.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Step {
    Move([f32; 2]),
    Line([f32; 2]),
    Curve([f32; 2], [f32; 2], [f32; 2]),
    Close,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Outline {
    #[default]
    Box,
    /// With round corners, of this size in points
    Round(f32),
    Oval,
    Steps(Vec<Step>),
}

#[derive(Clone, Debug, Default)]
pub struct Shape {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    /// Degrees to the right
    pub turn: f32,
    pub outline: Outline,
    pub fill: Option<Fill>,
    pub line: Option<Line>,
    /// The part of the picture that is shown: left, top, right, bottom, from 0 to 1
    pub crop: Option<[f32; 4]>,
    pub text: Vec<Paragraph>,
    /// Where the text stands: at the top, in the middle or at the bottom
    pub stands: Align,
    /// Left, top, right, bottom
    pub inset: [f32; 4],
    pub table: Option<Table>,
}

type Theme = HashMap<String, Rgb>;

/// A master, a layout or a slide
struct Level {
    whole: Node,
    links: HashMap<String, Link>,
}

struct Reader {
    theme: Theme,
    /// The theme's fonts for titles and for text
    fonts: [Option<String>; 2],
    presentation: Node,
}

/// How a group places what is in it
#[derive(Clone, Copy)]
struct Place {
    x: f32,
    y: f32,
    sx: f32,
    sy: f32,
}

impl Reader {
    fn colour(&self, node: &Node) -> Option<Colour> {
        node.kids.iter().find_map(|kid| {
            let base = match &*kid.name {
                "srgbClr" => rgb(kid.get("val")?)?,
                "sysClr" => rgb(kid.get("lastClr")?)?,
                "schemeClr" => *self.theme.get(kid.get("val")?)?,
                "prstClr" => match kid.get("val")? {
                    "white" => [255; 3],
                    "red" => [255, 0, 0],
                    "green" => [0, 128, 0],
                    "blue" => [0, 0, 255],
                    "yellow" => [255, 255, 0],
                    "gray" | "grey" => [128; 3],
                    _ => [0; 3],
                },
                "scrgbClr" => ["r", "g", "b"].map(|n| (kid.number(n).unwrap_or(0.) / 100_000. * 255.) as u8),
                _ => return None,
            };
            Some(changed(base, kid))
        })
    }

    fn fill(&self, node: &Node, links: &HashMap<String, Link>) -> Option<Option<Fill>> {
        for kid in &node.kids {
            return Some(match &*kid.name {
                "noFill" => None,
                "solidFill" => self.colour(kid).map(Fill::Plain),
                "gradFill" => {
                    let mut stops: Vec<(f32, Colour)> =
                        kid.kid("gsLst")?.all("gs").filter_map(|s| Some((s.number("pos")?, self.colour(s)?))).collect();
                    stops.sort_by(|a, b| a.0.total_cmp(&b.0));
                    let angle = kid.kid("lin").and_then(|l| l.number("ang")).unwrap_or(5_400_000.) / 60_000.;
                    Some(Fill::Blend(stops.first()?.1, stops.last()?.1, angle))
                }
                "pattFill" => kid.kid("fgClr").and_then(|c| self.colour(c)).map(Fill::Plain),
                "blipFill" => {
                    let id = kid.kid("blip")?.prefixed("embed")?;
                    links.get(id).filter(|l| !l.outside).map(|l| Fill::Picture(l.target.clone()))
                }
                _ => continue,
            });
        }
        None
    }

    fn letters(&self, run: &mut Run, from: &Node, links: &HashMap<String, Link>) {
        if let Some(size) = from.number("sz") {
            run.size = (size / 100.).clamp(1., 1000.);
        }
        let on = |n: &str| from.get(n).map(|v| !matches!(v, "0" | "false" | "none" | "noStrike"));
        run.bold = on("b").unwrap_or(run.bold);
        run.italic = on("i").unwrap_or(run.italic);
        run.underlined = on("u").unwrap_or(run.underlined);
        run.struck = on("strike").unwrap_or(run.struck);
        if let Some(raised) = from.number("baseline") {
            run.raised = if raised == 0. { 0 } else { raised.signum() as i8 };
        }
        if let Some(Some(Fill::Plain((colour, _)) | Fill::Blend((colour, _), ..))) = self.fill(from, links) {
            run.colour = Some(colour);
        }
        if let Some(font) = from.kid("latin").and_then(|f| f.get("typeface")) {
            run.font = match font {
                "+mj-lt" => self.fonts[0].as_deref().map(Into::into),
                "+mn-lt" => self.fonts[1].as_deref().map(Into::into),
                font => Some(font.into()),
            };
        }
        if let Some(link) = from.kid("hlinkClick").and_then(|l| links.get(l.prefixed("id")?)).filter(|l| l.outside) {
            run.link = Some(link.target.clone());
            run.underlined = true;
        }
    }

    /// `styles` go from the farthest to the nearest one, and hold a look for each level.
    fn text(&self, body: &Node, styles: &[&Node], usual: &Run, links: &HashMap<String, Link>) -> Vec<Paragraph> {
        let shrink = body.at("bodyPr/normAutofit");
        let scale = shrink.and_then(|s| s.number("fontScale")).unwrap_or(100_000.) / 100_000.;
        let own = body.kid("lstStyle");
        let mut counts: HashMap<u8, (String, u32)> = HashMap::new();
        let mut out = Vec::new();
        for node in body.all("p") {
            let how = node.kid("pPr");
            let level = how.and_then(|h| h.number("lvl")).unwrap_or(0.) as u8;
            let name = format!("lvl{}pPr", level + 1);
            let mut paragraph = Paragraph { lines: 1., ..Default::default() };
            let mut run = usual.clone();
            // The dot, or how to count, with the colour that is only for it
            let mut mark: Option<(&str, &str)> = None;
            let levels = styles.iter().copied().chain(own).filter_map(|s| s.kid(&name));
            for from in levels.chain(how) {
                match from.get("algn") {
                    Some("ctr") => paragraph.align = Align::Centre,
                    Some("r") => paragraph.align = Align::Right,
                    Some(_) => paragraph.align = Align::Left,
                    None => {}
                }
                if let Some(left) = from.get("marL") {
                    paragraph.indent = points(Some(left));
                }
                for (name, to) in [("spcBef", 0), ("spcAft", 1)] {
                    let Some(space) = from.kid(name) else { continue };
                    let value = match (space.kid("spcPts"), space.kid("spcPct")) {
                        (Some(p), _) => p.number("val").unwrap_or(0.) / 100.,
                        (_, Some(p)) => p.number("val").unwrap_or(0.) / 100_000. * run.size,
                        _ => 0.,
                    };
                    *[&mut paragraph.before, &mut paragraph.after][to] = value * scale;
                }
                if let Some(lines) = from.at("lnSpc/spcPct").and_then(|l| l.number("val")) {
                    paragraph.lines = (lines / 100_000.).clamp(0.5, 4.);
                }
                for kid in &from.kids {
                    match &*kid.name {
                        "buNone" => mark = None,
                        "buChar" => mark = Some(("char", kid.get("char").unwrap_or("•"))),
                        "buAutoNum" => mark = Some(("count", kid.get("type").unwrap_or("arabicPeriod"))),
                        _ => {}
                    }
                }
                if let Some(letters) = from.kid("defRPr") {
                    self.letters(&mut run, letters, links);
                }
            }
            for kid in &node.kids {
                let mut run = run.clone();
                if let Some(how) = kid.kid("rPr") {
                    self.letters(&mut run, how, links);
                }
                run.size *= scale;
                run.text = match &*kid.name {
                    "r" | "fld" => kid.kid("t").map(|t| t.text.clone()).unwrap_or_default(),
                    "br" => "\n".into(),
                    _ => continue,
                };
                paragraph.push(run);
            }
            counts.retain(|l, _| *l <= level);
            match mark {
                Some(("count", kind)) if !paragraph.runs.is_empty() => {
                    let start = how.and_then(|h| h.at("buAutoNum")).and_then(|b| b.number("startAt")).unwrap_or(1.);
                    let count = counts.entry(level).or_insert((kind.into(), start as u32 - 1));
                    if count.0 != kind {
                        *count = (kind.into(), start as u32 - 1);
                    }
                    count.1 += 1;
                    let format = match kind {
                        k if k.starts_with("alphaLc") => "lowerLetter",
                        k if k.starts_with("alphaUc") => "upperLetter",
                        k if k.starts_with("romanLc") => "lowerRoman",
                        k if k.starts_with("romanUc") => "upperRoman",
                        _ => "decimal",
                    };
                    let n = counted(format, count.1);
                    paragraph.mark = Some(match kind {
                        k if k.ends_with("ParenBoth") => format!("({n})"),
                        k if k.ends_with("ParenR") => format!("{n})"),
                        k if k.ends_with("Plain") => n,
                        _ => format!("{n}."),
                    });
                }
                Some((_, text)) if !paragraph.runs.is_empty() => paragraph.mark = Some(dot(text)),
                _ => _ = counts.remove(&level),
            }
            if paragraph.runs.is_empty() {
                // It is as high as its letters would be.
                let end = node.kid("endParaRPr").and_then(|e| e.number("sz")).map_or(run.size, |s| s / 100.);
                paragraph.runs.push(Run { size: end * scale, ..run });
            }
            out.push(paragraph);
        }
        out
    }
}

/// A colour with the changes that stand in it, such as being half as bright
fn changed(base: Rgb, how: &Node) -> Colour {
    let mut c = base.map(|c| c as f32 / 255.);
    let mut there = 1.;
    for kid in &how.kids {
        let part = kid.number("val").unwrap_or(100_000.) / 100_000.;
        match &*kid.name {
            "alpha" => there = part.clamp(0., 1.),
            "tint" => c = c.map(|c| c * part + 1. - part),
            "shade" => c = c.map(|c| c * part),
            "lumMod" | "lumOff" => {
                let (high, low) = (c[0].max(c[1]).max(c[2]), c[0].min(c[1]).min(c[2]));
                let light = (high + low) / 2.;
                let new = if &*kid.name == "lumMod" { light * part } else { light + part }.clamp(0., 1.);
                // The hue and how much of it there is stay.
                let room = |l: f32| 1. - (2. * l - 1.).abs();
                let stretch = if room(light) > 0. { room(new) / room(light) } else { 0. };
                c = c.map(|c| (new + (c - light) * stretch).clamp(0., 1.));
            }
            _ => {}
        }
    }
    (c.map(|c| (c * 255.).round() as u8), there)
}

/// The place of a shape, or none if it has none itself
fn frame(node: &Node, place: Place) -> Option<([f32; 4], f32, [bool; 2])> {
    let (off, ext) = (node.kid("off")?, node.kid("ext")?);
    let (x, y) = (points(off.get("x")), points(off.get("y")));
    let (w, h) = (points(ext.get("cx")), points(ext.get("cy")));
    let turn = node.number("rot").unwrap_or(0.) / 60_000.;
    let flipped = |n| matches!(node.get(n), Some("1" | "true"));
    let at = [place.x + x * place.sx, place.y + y * place.sy, w * place.sx, h * place.sy];
    Some((at, turn, [flipped("flipH"), flipped("flipV")]))
}

fn ready_made(name: &str, w: f32, h: f32, first: Option<f32>, second: Option<f32>) -> Outline {
    let part = |v: Option<f32>, usual: f32| v.map_or(usual, |v| (v / 100_000.).clamp(0., 1.));
    let steps = |all: &[[f32; 2]]| {
        let mut out: Vec<Step> = all.iter().map(|p| Step::Line(*p)).collect();
        out[0] = Step::Move(all[0]);
        out.push(Step::Close);
        Outline::Steps(out)
    };
    // How long the point of an arrow is, as a part of the shape's width or height
    let short = w.min(h).max(0.01);
    let tip = |v: Option<f32>, side: f32| (part(v, 0.5) * short / side.max(0.01)).min(1.);
    match name {
        "rect" => Outline::Box,
        n if n.starts_with("round") || n == "flowChartAlternateProcess" => Outline::Round(part(first, 0.16667) * short),
        "ellipse" | "flowChartConnector" => Outline::Oval,
        "flowChartTerminator" => Outline::Round(short / 2.),
        "triangle" | "flowChartExtract" => steps(&[[part(first, 0.5), 0.], [1., 1.], [0., 1.]]),
        "rtTriangle" => steps(&[[0., 0.], [1., 1.], [0., 1.]]),
        "diamond" | "flowChartDecision" => steps(&[[0.5, 0.], [1., 0.5], [0.5, 1.], [0., 0.5]]),
        "parallelogram" | "flowChartInputOutput" => {
            let t = part(first, 0.25) * short / w.max(0.01);
            steps(&[[t, 0.], [1., 0.], [1. - t, 1.], [0., 1.]])
        }
        "trapezoid" => {
            let t = part(first, 0.25) * short / w.max(0.01);
            steps(&[[t, 0.], [1. - t, 0.], [1., 1.], [0., 1.]])
        }
        "homePlate" => {
            let t = 1. - tip(first, w);
            steps(&[[0., 0.], [t, 0.], [1., 0.5], [t, 1.], [0., 1.]])
        }
        "chevron" => {
            let t = tip(first, w);
            steps(&[[0., 0.], [1. - t, 0.], [1., 0.5], [1. - t, 1.], [0., 1.], [t, 0.5]])
        }
        "hexagon" => {
            let t = part(first, 0.25) * short / w.max(0.01);
            steps(&[[t, 0.], [1. - t, 0.], [1., 0.5], [1. - t, 1.], [t, 1.], [0., 0.5]])
        }
        "octagon" => {
            let (x, y) = (0.29289 * short / w.max(0.01), 0.29289 * short / h.max(0.01));
            steps(&[[x, 0.], [1. - x, 0.], [1., y], [1., 1. - y], [1. - x, 1.], [x, 1.], [0., 1. - y], [0., y]])
        }
        "pentagon" => steps(&[[0.5, 0.], [1., 0.382], [0.809, 1.], [0.191, 1.], [0., 0.382]]),
        "rightArrow" | "leftArrow" => {
            let (b, t) = ((1. - part(first, 0.5)) / 2., 1. - tip(second, w));
            let all = [[0., b], [t, b], [t, 0.], [1., 0.5], [t, 1.], [t, 1. - b], [0., 1. - b]];
            steps(&if name == "leftArrow" { all.map(|[x, y]| [1. - x, y]) } else { all })
        }
        "downArrow" | "upArrow" => {
            let (b, t) = ((1. - part(first, 0.5)) / 2., 1. - tip(second, h));
            let all = [[b, 0.], [b, t], [0., t], [0.5, 1.], [1., t], [1. - b, t], [1. - b, 0.]];
            steps(&if name == "upArrow" { all.map(|[x, y]| [x, 1. - y]) } else { all })
        }
        "star5" => {
            let star: Vec<[f32; 2]> = (0..10)
                .map(|i| {
                    let (r, a) = (if i % 2 == 0 { 0.5 } else { 0.2 }, i as f32 * std::f32::consts::PI / 5.);
                    [0.5 + r * a.sin(), 0.525 - r * 1.05 * a.cos()]
                })
                .collect();
            steps(&star)
        }
        "plus" | "mathPlus" => {
            let t = part(first, 0.25);
            steps(&[
                [t, 0.],
                [1. - t, 0.],
                [1. - t, t],
                [1., t],
                [1., 1. - t],
                [1. - t, 1. - t],
                [1. - t, 1.],
                [t, 1.],
                [t, 1. - t],
                [0., 1. - t],
                [0., t],
                [t, t],
            ])
        }
        n if n == "line" || n.contains("Connector") => Outline::Steps(vec![Step::Move([0., 0.]), Step::Line([1., 1.])]),
        _ => Outline::Box,
    }
}

/// An outline that someone drew
fn drawn(node: &Node) -> Option<Outline> {
    let mut out = Vec::new();
    for path in node.kid("pathLst")?.all("path") {
        let (w, h) = (path.number("w").unwrap_or(0.), path.number("h").unwrap_or(0.));
        let point = |p: &Node| -> Option<[f32; 2]> { Some([p.number("x")? / w.max(1.), p.number("y")? / h.max(1.)]) };
        let mut last = [0., 0.];
        for step in &path.kids {
            let all: Vec<[f32; 2]> = step.all("pt").filter_map(point).collect();
            out.push(match (&*step.name, &all[..]) {
                ("moveTo", [p, ..]) => Step::Move(*p),
                ("lnTo", [p, ..]) => Step::Line(*p),
                ("cubicBezTo", [a, b, c, ..]) => Step::Curve(*a, *b, *c),
                ("quadBezTo", [a, b, ..]) => {
                    let near = |p: [f32; 2]| [p[0] + (a[0] - p[0]) * 2. / 3., p[1] + (a[1] - p[1]) * 2. / 3.];
                    Step::Curve(near(last), near(*b), *b)
                }
                ("close", _) => Step::Close,
                _ => continue,
            });
            last = all.last().copied().unwrap_or(last);
        }
    }
    (out.len() > 1).then_some(Outline::Steps(out))
}

fn flip(outline: &mut Outline, [x, y]: [bool; 2]) {
    let Outline::Steps(steps) = outline else { return };
    let turn = |p: &mut [f32; 2]| {
        *p = [if x { 1. - p[0] } else { p[0] }, if y { 1. - p[1] } else { p[1] }];
    };
    for step in steps {
        match step {
            Step::Move(p) | Step::Line(p) => turn(p),
            Step::Curve(a, b, c) => [a, b, c].into_iter().for_each(turn),
            Step::Close => {}
        }
    }
}

/// What kind of placeholder a shape is, and its number
fn holder(shape: &Node) -> Option<(&str, Option<&str>)> {
    let which = shape.kids.iter().find(|k| k.name.starts_with("nv"))?.at("nvPr/ph")?;
    Some((which.get("type").unwrap_or("obj"), which.get("idx")))
}

/// The placeholder in a layout or master that a shape fills in
fn above<'a>(shape: &Node, level: &'a Level, master: bool) -> Option<&'a Node> {
    let (kind, number) = holder(shape)?;
    let alike = |a: &str| match a {
        "ctrTitle" => "title",
        "subTitle" | "obj" | "tbl" | "chart" | "dgm" | "pic" | "media" => "body",
        a => match a {
            "title" => "title",
            "body" => "body",
            "dt" => "dt",
            "ftr" => "ftr",
            _ => "sldNum",
        },
    };
    let all = || level.whole.at("cSld/spTree").into_iter().flat_map(|t| t.all("sp"));
    let by_number = || all().find(|s| holder(s).is_some_and(|(_, n)| n.is_some() && n == number));
    let by_kind = |exact: bool| {
        all().find(|s| holder(s).is_some_and(|(k, _)| if exact { k == kind } else { alike(k) == alike(kind) }))
    };
    (if master { None } else { by_number() }).or_else(|| by_kind(true)).or_else(|| by_kind(false))
}

struct Drawing<'a> {
    reader: &'a Reader,
    /// From the slide up to its master
    levels: Vec<&'a Level>,
    out: Vec<Shape>,
}

impl Drawing<'_> {
    /// `own` is false for what a slide takes from its layout. Its placeholders are only examples then.
    fn tree(&mut self, tree: &Node, level: usize, own: bool, place: Place) {
        let links = &self.levels[level].links;
        for node in &tree.kids {
            if self.out.len() > 5000 {
                return;
            }
            let hidden = node.kids.iter().find(|k| k.name.starts_with("nv")).and_then(|n| n.kid("cNvPr"));
            if hidden.and_then(|h| h.get("hidden")).is_some_and(|h| h == "1" || h == "true") {
                continue;
            }
            match &*node.name {
                "sp" | "cxnSp" if own || holder(node).is_none() => self.shape(node, level, place),
                "pic" if own || holder(node).is_none() => {
                    let Some(how) = node.kid("spPr") else { continue };
                    let from = self.levels[level + 1..].iter().find_map(|l| above(node, l, false)?.at("spPr/xfrm"));
                    let Some(at) = how.kid("xfrm").or(from).and_then(|x| frame(x, place)) else { continue };
                    let picture = self.reader.fill(node, links).flatten();
                    let crop = node.at("blipFill/srcRect").map(|c| {
                        let side = |n: &str| c.number(n).unwrap_or(0.) / 100_000.;
                        [side("l"), side("t"), 1. - side("r"), 1. - side("b")]
                    });
                    let mut shape = Shape { fill: picture, crop, line: self.line(how, None, links), ..placed(at) };
                    if let Some(kind) = how.kid("prstGeom").and_then(|g| g.get("prst")) {
                        shape.outline = match ready_made(kind, shape.w, shape.h, None, None) {
                            Outline::Steps(_) => Outline::Box,
                            other => other,
                        };
                    }
                    self.out.push(shape);
                }
                "graphicFrame" => self.framed(node, level, place),
                "grpSp" => {
                    let Some(xfrm) = node.at("grpSpPr/xfrm") else { continue };
                    let Some(([x, y, w, h], ..)) = frame(xfrm, place) else { continue };
                    let (Some(off), Some(ext)) = (xfrm.kid("chOff"), xfrm.kid("chExt")) else { continue };
                    let (cw, ch) = (points(ext.get("cx")), points(ext.get("cy")));
                    let (sx, sy) = (if cw > 0. { w / cw } else { 1. }, if ch > 0. { h / ch } else { 1. });
                    let (cx, cy) = (points(off.get("x")), points(off.get("y")));
                    self.tree(node, level, own, Place { x: x - cx * sx, y: y - cy * sy, sx, sy });
                }
                "AlternateContent" => {
                    if let Some(inside) = node.kid("Choice").or(node.kid("Fallback")) {
                        self.tree(inside, level, own, place);
                    }
                }
                _ => {}
            }
        }
    }

    fn line(&self, how: &Node, style: Option<&Node>, links: &HashMap<String, Link>) -> Option<Line> {
        let ln = how.kid("ln");
        let width = ln.and_then(|l| l.get("w")).map_or(0.75, |w| points(Some(w)));
        match ln.and_then(|l| self.reader.fill(l, links)) {
            Some(Some(Fill::Plain(colour) | Fill::Blend(colour, ..))) => Some(Line { colour, width }),
            Some(_) => None,
            None => {
                let style = style?.kid("lnRef").filter(|r| r.get("idx") != Some("0"))?;
                Some(Line { colour: self.reader.colour(style)?, width })
            }
        }
    }

    fn shape(&mut self, node: &Node, level: usize, place: Place) {
        let reader = self.reader;
        let links = &self.levels[level].links;
        let Some(how) = node.kid("spPr") else { return };
        // What it fills in, from the nearest to the farthest
        let count = self.levels.len();
        let above: Vec<&Node> =
            (level + 1..count).filter_map(|l| above(node, self.levels[l], l + 1 == count)).collect();
        let inherited = |path: &str| above.iter().find_map(|a| a.at(path));
        let Some(at) = how.kid("xfrm").or(inherited("spPr/xfrm")).and_then(|x| frame(x, place)) else { return };
        let mut shape = placed(at);
        let geometry = how.kid("prstGeom").or(inherited("spPr/prstGeom"));
        if let Some(custom) = how.kid("custGeom") {
            shape.outline = drawn(custom).unwrap_or_default();
        } else if let Some(kind) = geometry.and_then(|g| g.get("prst")) {
            let value = |i: usize| {
                let guide = geometry?.kid("avLst")?.kids.get(i)?.get("fmla")?;
                guide.strip_prefix("val ")?.trim().parse::<f32>().ok()
            };
            shape.outline = ready_made(kind, shape.w, shape.h, value(0), value(1));
        }
        flip(&mut shape.outline, at.2);
        let style = node.kid("style");
        shape.fill = match reader.fill(how, links) {
            Some(fill) => fill,
            None => {
                let from = above.iter().find_map(|a| reader.fill(a.kid("spPr")?, links));
                let styled = || {
                    let from = style?.kid("fillRef").filter(|r| r.get("idx") != Some("0"))?;
                    reader.colour(from).map(Fill::Plain)
                };
                from.unwrap_or_else(styled)
            }
        };
        if matches!(&shape.outline, Outline::Steps(s) if s.len() == 2) {
            shape.fill = None;
        }
        shape.line = self.line(how, style, links);

        let kind = holder(node).map(|(k, _)| k);
        if let Some(body) = node.kid("txBody") {
            let master = &self.levels[count - 1].whole;
            let class = match kind {
                Some("title" | "ctrTitle") => "txStyles/titleStyle",
                Some("dt" | "ftr" | "sldNum") | None => "txStyles/otherStyle",
                Some(_) => "txStyles/bodyStyle",
            };
            let mut styles: Vec<&Node> = Vec::new();
            styles.extend(reader.presentation.kid("defaultTextStyle").filter(|_| kind.is_none()));
            styles.extend(master.at(class));
            styles.extend(above.iter().rev().filter_map(|a| a.at("txBody/lstStyle")));
            let mut usual = Run { size: 18., colour: reader.theme.get("tx1").copied(), ..Default::default() };
            if let Some(colour) = style.and_then(|s| s.kid("fontRef")).and_then(|f| reader.colour(f)) {
                usual.colour = Some(colour.0);
            }
            shape.text = reader.text(body, &styles, &usual, links);
            // The colour that a shape's style gives counts more than the usual one of all text.
            if kind.is_none() && usual.colour != reader.theme.get("tx1").copied() {
                let common = reader.theme.get("tx1").copied();
                for run in shape.text.iter_mut().flat_map(|p| &mut p.runs).filter(|r| r.colour == common) {
                    run.colour = usual.colour;
                }
            }
            let own = body.kid("bodyPr");
            let from = |name: &str| {
                let inherited = || above.iter().find_map(|a| a.at("txBody/bodyPr")?.get(name));
                own.and_then(|b| b.get(name)).or_else(inherited)
            };
            shape.stands = match from("anchor") {
                Some("ctr") => Align::Centre,
                Some("b") => Align::Right,
                _ => Align::Left,
            };
            let inset = |name: &str, usual: f32| from(name).map_or(usual, |v| points(Some(v)));
            shape.inset = [inset("lIns", 7.2), inset("tIns", 3.6), inset("rIns", 7.2), inset("bIns", 3.6)];
            if shape.text.iter().all(|p| p.text().trim().is_empty()) {
                shape.text.clear();
            }
        }
        if shape.fill.is_some() || shape.line.is_some() || !shape.text.is_empty() {
            self.out.push(shape);
        }
    }

    /// Tables, and what only Office itself can draw
    fn framed(&mut self, node: &Node, level: usize, place: Place) {
        let reader = self.reader;
        let links = &self.levels[level].links;
        let Some(at) = node.kid("xfrm").and_then(|x| frame(x, place)) else { return };
        let mut shape = placed(at);
        let Some(data) = node.at("graphic/graphicData") else { return };
        let Some(from) = data.kid("tbl") else {
            let name = match data.get("uri").and_then(|u| u.rsplit('/').next()) {
                Some("chart" | "chartex") => "A chart",
                Some("diagram") => "A diagram",
                _ => "Something that only PowerPoint shows",
            };
            let grey = [128, 128, 128];
            shape.line = Some(Line { colour: (grey, 0.6), width: 0.75 });
            let run = Run { text: name.into(), size: 14., colour: Some(grey), ..Default::default() };
            shape.text = vec![Paragraph { align: Align::Centre, lines: 1., runs: vec![run], ..Default::default() }];
            shape.stands = Align::Centre;
            return self.out.push(shape);
        };
        let mut table = Table::default();
        if let Some(grid) = from.kid("tblGrid") {
            table.columns = grid.all("gridCol").map(|c| points(c.get("w")).max(0.1)).collect();
        }
        let whole: f32 = table.columns.iter().sum();
        table.columns.iter_mut().for_each(|c| *c /= whole);
        let on = |name: &str| from.kid("tblPr").and_then(|p| p.get(name)).is_some_and(|v| v == "1" || v == "true");
        let (head, bands) = (on("firstRow"), on("bandRow"));
        let styled = from.at("tblPr/tableStyleId").is_some_and(|s| !s.text.starts_with("{2D5ABB26"));
        let accent = reader.theme.get("accent1").copied().filter(|_| styled);
        for (y, row) in from.all("tr").enumerate() {
            let mut cells = Vec::new();
            for cell in row.all("tc") {
                if cell.get("hMerge").is_some_and(|m| m == "1" || m == "true") {
                    continue;
                }
                let is_head = head && y == 0 && accent.is_some();
                let mut usual = Run { size: 18., colour: reader.theme.get("tx1").copied(), ..Default::default() };
                if is_head {
                    (usual.colour, usual.bold) = (Some([255; 3]), true);
                }
                let text = cell.kid("txBody").map(|b| reader.text(b, &[], &usual, links)).unwrap_or_default();
                let own = cell.kid("tcPr").and_then(|p| reader.fill(p, links));
                let usual = accent.map(|a| match (is_head, bands && (y + usize::from(!head)) % 2 == 1) {
                    (true, _) => a,
                    (_, true) => a.map(|c| (c as f32 * 0.2 + 204.) as u8),
                    _ => a.map(|c| (c as f32 * 0.08 + 234.) as u8),
                });
                cells.push(Cell {
                    blocks: text.into_iter().map(Block::Text).collect(),
                    span: cell.get("gridSpan").and_then(|s| s.parse().ok()).unwrap_or(1).clamp(1, 100),
                    back: match own {
                        Some(Some(Fill::Plain((colour, _)) | Fill::Blend((colour, _), ..))) => Some(colour),
                        Some(_) => None,
                        None => usual,
                    },
                    joined: cell.get("vMerge").is_some_and(|m| m == "1" || m == "true"),
                });
            }
            table.rows.push(cells);
        }
        shape.table = Some(table);
        self.out.push(shape);
    }
}

fn placed(([x, y, w, h], turn, _): ([f32; 4], f32, [bool; 2])) -> Shape {
    Shape { x, y, w, h, turn, ..Default::default() }
}

fn level(parts: &mut Parts, name: &str) -> Option<Level> {
    Some(Level { whole: parts.xml(name)?, links: parts.links(name) })
}

fn linked(level: &Level, kind: &str) -> Option<String> {
    level.links.values().find(|l| l.kind == kind).map(|l| l.target.clone())
}

/// The theme's colours, by the names that slides use for them
fn theme(theme: Option<&Node>, master: &Node) -> (Theme, [Option<String>; 2]) {
    let mut out = Theme::new();
    if let Some(scheme) = theme.and_then(|t| t.at("themeElements/clrScheme")) {
        for kid in &scheme.kids {
            let value = kid.kids.first().and_then(|c| c.get("lastClr").or(c.get("val"))).and_then(rgb);
            out.extend(value.map(|v| (kid.name.to_string(), v)));
        }
    }
    for (name, usual) in [("bg1", "lt1"), ("tx1", "dk1"), ("bg2", "lt2"), ("tx2", "dk2")] {
        let to = master.kid("clrMap").and_then(|m| m.get(name)).unwrap_or(usual);
        let value = out.get(to).copied().unwrap_or(if name.starts_with("bg") { [255; 3] } else { [0; 3] });
        out.insert(name.into(), value);
    }
    let font = |which: &str| {
        let font = theme?.at("themeElements/fontScheme")?.kid(which)?.kid("latin")?.get("typeface")?;
        Some(font.to_string()).filter(|f| !f.is_empty())
    };
    (out, [font("majorFont"), font("minorFont")])
}

impl Slides {
    pub fn open(data: Vec<u8>) -> io::Result<Self> {
        let mut parts = Parts::open(data)?;
        let main = parts.links("").into_values().find(|l| l.kind == "officeDocument").map(|l| l.target);
        let main = main.unwrap_or("ppt/presentation.xml".into());
        let whole = parts.xml(&main).ok_or_else(|| bad("This isn't a presentation, or it is damaged"))?;
        let list = whole.kid("sldIdLst");
        if &*whole.name != "presentation" {
            return Err(bad("This isn't a presentation"));
        }
        let size = whole.kid("sldSz").map(|s| (points(s.get("cx")), points(s.get("cy"))));
        let links = parts.links(&main);
        let ids = list.into_iter().flat_map(|l| l.all("sldId")).filter_map(|s| s.prefixed("id"));
        let names: Vec<String> = ids.filter_map(|id| links.get(id)).map(|l| l.target.clone()).collect();

        let mut reader = Reader { theme: Theme::new(), fonts: [None, None], presentation: whole };
        let mut layouts: HashMap<String, (Level, String)> = HashMap::new();
        let mut masters: HashMap<String, (Level, Theme, [Option<String>; 2])> = HashMap::new();
        let mut slides = Vec::new();
        for name in names.iter().take(2000) {
            // One damaged slide isn't a reason to show none.
            let Some(slide) = level(&mut parts, name) else {
                slides.push(Slide::default());
                continue;
            };
            let layout = linked(&slide, "slideLayout").unwrap_or_default();
            if !layouts.contains_key(&layout)
                && let Some(read) = level(&mut parts, &layout)
            {
                let master = linked(&read, "slideMaster").unwrap_or_default();
                if !masters.contains_key(&master)
                    && let Some(read) = level(&mut parts, &master)
                {
                    let look = linked(&read, "theme").and_then(|t| parts.xml(&t));
                    let (colours, fonts) = theme(look.as_ref(), &read.whole);
                    masters.insert(master.clone(), (read, colours, fonts));
                }
                layouts.insert(layout.clone(), (read, master));
            }
            let (mut levels, mut master) = (vec![&slide], None);
            if let Some((layout, name)) = layouts.get(&layout) {
                levels.push(layout);
                master = masters.get(name);
            }
            if let Some((level, colours, fonts)) = master {
                levels.push(level);
                (reader.theme, reader.fonts) = (colours.clone(), fonts.clone());
            }
            let back = levels.iter().find_map(|l| {
                let bg = l.whole.at("cSld/bg")?;
                let own = bg.kid("bgPr").and_then(|b| reader.fill(b, &l.links)).flatten();
                own.or_else(|| reader.colour(bg.kid("bgRef")?).map(Fill::Plain))
            });
            let notes = linked(&slide, "notesSlide").and_then(|n| parts.xml(&n)).map(|n| speech(&n));
            let start = Place { x: 0., y: 0., sx: 1., sy: 1. };
            let shows = |l: &Level| !matches!(l.whole.get("showMasterSp"), Some("0" | "false"));
            // The layout says whether the master is seen, and the slide whether either is.
            let deepest = match () {
                _ if !shows(&slide) => 0,
                _ if levels.len() > 2 && !shows(levels[1]) => 1,
                _ => levels.len() - 1,
            };
            let mut drawing = Drawing { reader: &reader, levels: levels.clone(), out: Vec::new() };
            for (i, level) in levels.iter().enumerate().take(deepest + 1).rev() {
                if let Some(tree) = level.whole.at("cSld/spTree") {
                    drawing.tree(tree, i, i == 0, start);
                }
            }
            let shapes = drawing.out;
            slides.push(Slide { back, shapes, notes: notes.unwrap_or_default() });
        }
        if slides.is_empty() {
            return Err(bad("This presentation has no slides"));
        }
        let fills = slides.iter().flat_map(|s| s.back.iter().chain(s.shapes.iter().filter_map(|s| s.fill.as_ref())));
        let names: Vec<String> =
            fills.filter_map(|f| if let Fill::Picture(name) = f { Some(name.clone()) } else { None }).collect();
        let size = size.filter(|(w, h)| *w > 1. && *h > 1.).unwrap_or((960., 540.));
        Ok(Self { size, pictures: parts.pictures(names), slides })
    }

    pub fn text(&self) -> String {
        let mut out = String::new();
        for slide in &self.slides {
            for shape in &slide.shapes {
                shape.text.iter().for_each(|p| out.push_str(&(p.text() + "\n")));
                for row in shape.table.iter().flat_map(|t| &t.rows) {
                    let cells = row.iter().map(|c| {
                        let text = |b: &Block| if let Block::Text(p) = b { p.text() } else { String::new() };
                        c.blocks.iter().map(text).collect::<Vec<_>>().join(" ")
                    });
                    out.push_str(&(cells.collect::<Vec<_>>().join("\t") + "\n"));
                }
            }
            out.push('\n');
        }
        out.trim_end().into()
    }
}

fn speech(notes: &Node) -> String {
    let all = notes.at("cSld/spTree").into_iter().flat_map(|t| t.all("sp"));
    let body = all.filter(|s| holder(s).is_some_and(|(k, _)| k == "body")).filter_map(|s| s.kid("txBody"));
    let line = |p: &Node| p.kids.iter().filter_map(|r| r.kid("t")).map(|t| t.text.as_str()).collect::<String>();
    body.flat_map(|b| b.all("p")).map(line).collect::<Vec<_>>().join("\n").trim().into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::office::zipped;

    fn open(slide: &str) -> Slides {
        let links = |all: &[(&str, &str, &str)]| {
            let one = |(id, kind, to): &(&str, &str, &str)| {
                format!(r#"<Relationship Id="{id}" Type="http://x/{kind}" Target="{to}"/>"#)
            };
            format!("<Relationships>{}</Relationships>", all.iter().map(one).collect::<String>())
        };
        Slides::open(zipped(&[
            ("ppt/presentation.xml", r#"<p:presentation xmlns:p="p" xmlns:r="r"><p:sldIdLst><p:sldId id="256" r:id="s1"/></p:sldIdLst><p:sldSz cx="12192000" cy="6858000"/></p:presentation>"#),
            ("ppt/_rels/presentation.xml.rels", &links(&[("s1", "slide", "slides/slide1.xml")])),
            ("ppt/slides/_rels/slide1.xml.rels", &links(&[("l", "slideLayout", "../slideLayouts/l.xml"), ("p", "image", "../media/a.png"), ("n", "notesSlide", "../notes/n.xml")])),
            ("ppt/slideLayouts/_rels/l.xml.rels", &links(&[("m", "slideMaster", "../slideMasters/m.xml")])),
            ("ppt/slideMasters/_rels/m.xml.rels", &links(&[("t", "theme", "../theme/t.xml")])),
            ("ppt/theme/t.xml", r#"<a:theme><a:themeElements><a:clrScheme><a:dk1><a:sysClr val="windowText" lastClr="101010"/></a:dk1><a:lt1><a:srgbClr val="FFFFFF"/></a:lt1><a:accent1><a:srgbClr val="4472C4"/></a:accent1></a:clrScheme>
                <a:fontScheme><a:majorFont><a:latin typeface="Big"/></a:majorFont></a:fontScheme></a:themeElements></a:theme>"#),
            ("ppt/slideMasters/m.xml", r#"<p:sldMaster><p:cSld><p:bg><p:bgRef idx="1"><a:schemeClr val="bg1"/></p:bgRef></p:bg><p:spTree>
                <p:sp><p:nvSpPr><p:nvPr><p:ph type="title"/></p:nvPr></p:nvSpPr><p:spPr><a:xfrm><a:off x="127000" y="254000"/><a:ext cx="1270000" cy="635000"/></a:xfrm></p:spPr><p:txBody><a:bodyPr anchor="ctr"/><a:p><a:r><a:t>Click here</a:t></a:r></a:p></p:txBody></p:sp>
                <p:sp><p:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="127000" cy="127000"/></a:xfrm><a:solidFill><a:srgbClr val="00FF00"/></a:solidFill></p:spPr></p:sp></p:spTree></p:cSld>
                <p:clrMap bg1="lt1" tx1="dk1"/><p:txStyles><p:titleStyle><a:lvl1pPr algn="ctr"><a:defRPr sz="4400"><a:solidFill><a:schemeClr val="tx1"/></a:solidFill><a:latin typeface="+mj-lt"/></a:defRPr></a:lvl1pPr></p:titleStyle></p:txStyles></p:sldMaster>"#),
            ("ppt/slideLayouts/l.xml", r#"<p:sldLayout><p:cSld><p:spTree><p:sp><p:nvSpPr><p:nvPr><p:ph type="title"/></p:nvPr></p:nvSpPr><p:spPr/></p:sp></p:spTree></p:cSld></p:sldLayout>"#),
            ("ppt/notes/n.xml", r#"<p:notes><p:cSld><p:spTree><p:sp><p:nvSpPr><p:nvPr><p:ph type="body"/></p:nvPr></p:nvSpPr><p:txBody><a:p><a:r><a:t>Say hi</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld></p:notes>"#),
            ("ppt/media/a.png", "a picture"),
            ("ppt/slides/slide1.xml", &format!("<p:sld><p:cSld><p:spTree>{slide}</p:spTree></p:cSld></p:sld>")),
        ])).unwrap()
    }

    #[test]
    fn takes_what_is_missing_from_the_master() {
        let deck = open(
            r#"<p:sp><p:nvSpPr><p:nvPr><p:ph type="title"/></p:nvPr></p:nvSpPr><p:spPr/><p:txBody><a:bodyPr/><a:p><a:r><a:rPr b="1"/><a:t>Hello</a:t></a:r></a:p></p:txBody></p:sp>"#,
        );
        assert_eq!(deck.size, (960., 540.));
        let slide = &deck.slides[0];
        assert_eq!((&slide.back, slide.notes.as_str()), (&Some(Fill::Plain(([255; 3], 1.))), "Say hi"));
        // The green square of the master, but not its example of a title
        assert_eq!(slide.shapes.len(), 2);
        assert_eq!(slide.shapes[0].fill, Some(Fill::Plain(([0, 255, 0], 1.))));
        let title = &slide.shapes[1];
        assert_eq!((title.x, title.y, title.w, title.h, title.stands), (10., 20., 100., 50., Align::Centre));
        let (paragraph, run) = (&title.text[0], &title.text[0].runs[0]);
        assert_eq!((paragraph.align, run.size, run.bold, run.colour), (Align::Centre, 44., true, Some([16; 3])));
        assert_eq!(run.font.as_deref(), Some("Big"));
        assert_eq!(deck.text(), "Hello");
    }

    #[test]
    fn draws_shapes_groups_pictures_and_tables() {
        let deck = open(
            r#"<p:grpSp><p:grpSpPr><a:xfrm><a:off x="1270000" y="0"/><a:ext cx="2540000" cy="1270000"/><a:chOff x="0" y="0"/><a:chExt cx="1270000" cy="1270000"/></a:xfrm></p:grpSpPr>
              <p:sp><p:spPr><a:xfrm rot="5400000"><a:off x="127000" y="127000"/><a:ext cx="127000" cy="127000"/></a:xfrm><a:prstGeom prst="roundRect"/></p:spPr>
                <p:style><a:lnRef idx="0"/><a:fillRef idx="1"><a:schemeClr val="accent1"><a:lumMod val="50000"/></a:schemeClr></a:fillRef></p:style></p:sp></p:grpSp>
            <p:pic><p:blipFill><a:blip r:embed="p"/><a:srcRect l="25000"/></p:blipFill><p:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="127000" cy="127000"/></a:xfrm></p:spPr></p:pic>
            <p:cxnSp><p:spPr><a:xfrm flipV="1"><a:off x="0" y="0"/><a:ext cx="127000" cy="127000"/></a:xfrm><a:prstGeom prst="line"/><a:ln w="25400"><a:solidFill><a:srgbClr val="FF0000"/></a:solidFill></a:ln></p:spPr></p:cxnSp>
            <p:graphicFrame><p:xfrm><a:off x="0" y="0"/><a:ext cx="1270000" cy="1270000"/></p:xfrm><a:graphic><a:graphicData><a:tbl><a:tblPr firstRow="1"><a:tableStyleId>{5C22544A}</a:tableStyleId></a:tblPr><a:tblGrid><a:gridCol w="1"/><a:gridCol w="1"/></a:tblGrid>
              <a:tr><a:tc><a:txBody><a:p><a:r><a:t>Head</a:t></a:r></a:p></a:txBody></a:tc><a:tc/></a:tr></a:tbl></a:graphicData></a:graphic></p:graphicFrame>
            <p:sp><p:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="1270000" cy="1270000"/></a:xfrm></p:spPr><p:txBody><a:bodyPr/><a:p><a:pPr><a:buAutoNum type="arabicPeriod"/></a:pPr><a:r><a:t>one</a:t></a:r></a:p><a:p><a:pPr><a:buAutoNum type="arabicPeriod"/></a:pPr><a:r><a:t>two</a:t></a:r></a:p></p:txBody></p:sp>"#,
        );
        let [_, round, picture, line, table, list] = &deck.slides[0].shapes[..] else {
            panic!("{:#?}", deck.slides[0])
        };
        assert_eq!((round.x, round.y, round.w, round.h, round.turn), (120., 10., 20., 10., 90.));
        assert!(matches!(round.outline, Outline::Round(r) if (r - 1.6667).abs() < 0.01));
        assert_eq!(round.fill, Some(Fill::Plain(([32, 56, 100], 1.))));
        assert_eq!(
            (&picture.fill, picture.crop),
            (&Some(Fill::Picture("ppt/media/a.png".into())), Some([0.25, 0., 1., 1.]))
        );
        assert!(deck.pictures.contains_key("ppt/media/a.png"));
        assert_eq!(line.outline, Outline::Steps(vec![Step::Move([0., 1.]), Step::Line([1., 0.])]));
        assert_eq!(line.line, Some(Line { colour: ([255, 0, 0], 1.), width: 2. }));
        let cell = &table.table.as_ref().unwrap().rows[0][0];
        assert_eq!(cell.back, Some([0x44, 0x72, 0xc4]));
        let marks: Vec<_> = list.text.iter().map(|p| p.mark.clone().unwrap()).collect();
        assert_eq!(marks, ["1.", "2."]);
    }
}
