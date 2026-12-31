//! Colours for code in previews, with the rules of the chosen theme.

use crate::theme::{Color, Theme};
use std::ops::Range;
use std::path::Path;
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use syntect::highlighting::{
    FontStyle, HighlightIterator, HighlightState, Highlighter, ScopeSelectors, StyleModifier, Theme as Colors,
    ThemeItem, ThemeSettings,
};
use syntect::parsing::{ParseState, ScopeStack, SyntaxReference, SyntaxSet};

#[derive(Clone, Debug, PartialEq)]
pub struct Span {
    pub range: Range<usize>,
    pub color: Color,
    pub bold: bool,
    pub italic: bool,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Line {
    pub text: String,
    pub spans: Vec<Span>,
}

fn syntaxes() -> &'static SyntaxSet {
    static SET: OnceLock<SyntaxSet> = OnceLock::new();
    SET.get_or_init(two_face::syntax::extra_newlines)
}

fn syntax(name: &str, first_line: &str) -> Option<&'static SyntaxReference> {
    let set = syntaxes();
    let ext = Path::new(name).extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    // Close relatives of languages that are known
    let ext = match ext.as_str() {
        "jsonc" | "json5" | "webmanifest" => "json",
        "mts" | "cts" => "ts",
        "zsh" | "bashrc" | "zshrc" | "env" => "sh",
        "conf" | "cfg" | "service" => "ini",
        other => other,
    };
    let by_name = set.find_syntax_by_extension(name).or_else(|| set.find_syntax_by_extension(ext));
    by_name.or_else(|| set.find_syntax_by_first_line(first_line)).filter(|s| s.name != "Plain Text")
}

fn colors(theme: &Theme) -> Colors {
    let convert = |c: Color| {
        let [r, g, b, a] = c.0.to_be_bytes();
        syntect::highlighting::Color { r, g, b, a }
    };
    let back = theme.colors.background;
    let item = |rule: &crate::theme::Rule| {
        let mut style = FontStyle::empty();
        style.set(FontStyle::BOLD, rule.bold);
        style.set(FontStyle::ITALIC, rule.italic);
        let scope: ScopeSelectors = rule.scope.parse().ok()?;
        let style = StyleModifier {
            foreground: rule.color.map(|c| convert(c.over(back).readable_on(back, 3.0))),
            background: None,
            font_style: (rule.bold || rule.italic).then_some(style),
        };
        Some(ThemeItem { scope, style })
    };
    Colors {
        name: None,
        author: None,
        settings: ThemeSettings { foreground: Some(convert(theme.code_text)), ..Default::default() },
        scopes: theme.rules.iter().filter(|r| !r.scope.trim().is_empty()).filter_map(item).collect(),
    }
}

/// Splits a text into lines and colours them. Gives up on colours, not on text, if it takes too long.
pub fn highlight(name: &str, text: &str, theme: &Theme, patience: Duration) -> Vec<Line> {
    colour(syntax(name, text.lines().next().unwrap_or("")), text, theme, patience)
}

/// The same for code whose language is known by name, such as `rust` or `js`
pub fn highlight_as(language: &str, text: &str, theme: &Theme, patience: Duration) -> Vec<Line> {
    let found = || syntax(&format!("x.{language}"), "").or_else(|| syntaxes().find_syntax_by_token(language));
    colour((!language.is_empty()).then(found).flatten(), text, theme, patience)
}

fn colour(syntax: Option<&SyntaxReference>, text: &str, theme: &Theme, patience: Duration) -> Vec<Line> {
    let start = Instant::now();
    let Some(syntax) = syntax else {
        return text.lines().map(|l| Line { text: shorten(l, LONGEST), spans: Vec::new() }).collect();
    };
    let colors = colors(theme);
    let highlighter = Highlighter::new(&colors);
    let mut parser = ParseState::new(syntax);
    let mut state = HighlightState::new(&highlighter, ScopeStack::new());
    let mut lines = Vec::new();
    let mut tired = false;
    let mut with_end = String::new();
    for raw in text.lines() {
        let line = shorten(raw, LONGEST);
        let mut spans: Vec<Span> = Vec::new();
        // Lines of minified code are long, slow to colour, and nobody reads them.
        if !tired && raw.len() <= LONGEST {
            with_end.clear();
            with_end.push_str(&line);
            with_end.push('\n');
            match coloured(&mut parser, &mut state, &with_end, &highlighter) {
                Some(made) => spans = made,
                None => tired = true,
            }
            tired |= start.elapsed() > patience;
        }
        lines.push(Line { text: line, spans });
    }
    lines
}

/// Colours the lines of a text that is being worked on, as far as they are looked at. It remembers how far it came, so
/// that a change only costs the lines after it.
pub struct Painter {
    syntax: Option<&'static SyntaxReference>,
    colors: Colors,
    /// How things stood before every so many-th line
    marks: Vec<(ParseState, HighlightState)>,
    lines: Vec<Vec<Span>>,
}

const EVERY: usize = 64;
/// Longer lines are left as they are.
const LONGEST: usize = 1000;

impl Painter {
    pub fn new(name: &str, first_line: &str, theme: &Theme) -> Self {
        Self { syntax: syntax(name, first_line), colors: colors(theme), marks: Vec::new(), lines: Vec::new() }
    }

    /// The name of the language, if it is known
    pub fn language(&self) -> Option<&'static str> {
        self.syntax.map(|s| s.name.as_str())
    }

    /// Everything from this line on may look different now.
    pub fn changed(&mut self, line: usize) {
        self.lines.truncate(line);
        self.marks.truncate(line / EVERY + 1);
    }

    /// Colours up to line `to`, for as long as there is time. True if it got there.
    pub fn paint(&mut self, text: &[String], to: usize, patience: Duration) -> bool {
        let to = to.min(text.len());
        let Some(syntax) = self.syntax else { return true };
        if self.lines.len() >= to {
            return true;
        }
        let start = Instant::now();
        let highlighter = Highlighter::new(&self.colors);
        if self.marks.is_empty() {
            self.marks.push((ParseState::new(syntax), HighlightState::new(&highlighter, ScopeStack::new())));
        }
        // On from the last mark
        let from = (self.lines.len() / EVERY).min(self.marks.len() - 1);
        self.marks.truncate(from + 1);
        let (mut parser, mut state) = self.marks[from].clone();
        let mut with_end = String::new();
        for n in from * EVERY..text.len() {
            if n % EVERY == 0 && n / EVERY == self.marks.len() {
                self.marks.push((parser.clone(), state.clone()));
                if n >= to {
                    return true;
                }
                if start.elapsed() > patience {
                    return false;
                }
            }
            let line = &text[n];
            let mut spans = Vec::new();
            if line.len() <= LONGEST {
                with_end.clear();
                with_end.push_str(line);
                with_end.push('\n');
                spans = coloured(&mut parser, &mut state, &with_end, &highlighter).unwrap_or_default();
            }
            if n < self.lines.len() {
                self.lines[n] = spans;
            } else {
                self.lines.push(spans);
            }
        }
        true
    }

    /// The colours of a line, or none if nobody got to it yet
    pub fn spans(&self, line: usize) -> &[Span] {
        self.lines.get(line).map_or(&[], |s| s)
    }
}

/// The colours of the next line. It ends with a line break.
fn coloured(
    parser: &mut ParseState,
    state: &mut HighlightState,
    line: &str,
    highlighter: &Highlighter,
) -> Option<Vec<Span>> {
    let ops = parser.parse_line(line, syntaxes()).ok()?;
    let mut spans: Vec<Span> = Vec::new();
    let mut at = 0;
    for (style, piece) in HighlightIterator::new(state, &ops, line, highlighter) {
        let end = (at + piece.len()).min(line.len() - 1);
        let c = style.foreground;
        let span = Span {
            range: at..end,
            color: Color(u32::from_be_bytes([c.r, c.g, c.b, c.a])),
            bold: style.font_style.contains(FontStyle::BOLD),
            italic: style.font_style.contains(FontStyle::ITALIC),
        };
        at = end;
        match spans.last_mut() {
            Some(l) if (l.color, l.bold, l.italic) == (span.color, span.bold, span.italic) => l.range.end = end,
            _ if !span.range.is_empty() => spans.push(span),
            _ => {}
        }
    }
    Some(spans)
}

/// Also replaces tabs and characters that have no shape.
fn shorten(line: &str, longest: usize) -> String {
    let mut out = String::with_capacity(line.len().min(longest) + 4);
    for c in line.chars() {
        if out.len() >= longest {
            out.push('…');
            break;
        }
        match c {
            '\t' => out.push_str("    "),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn theme() -> Theme {
        crate::theme::all()[0].load().unwrap()
    }

    #[test]
    fn colours_code() {
        let patience = Duration::from_secs(5);
        for (name, text) in [
            ("a.rs", "// hi\nfn main() { let x = \"é\"; }"),
            ("a.ts", "const x: number = 1"),
            ("a.toml", "[a]\nb = 1"),
            ("Dockerfile", "FROM scratch\nRUN x"),
            ("run", "#!/bin/bash\necho hi"),
            ("a.jsonc", "{\"a\": 1}"),
        ] {
            let lines = highlight(name, text, &theme(), patience);
            assert_eq!(lines.len(), text.lines().count());
            assert!(lines.iter().any(|l| l.spans.len() > 1), "{name}: {lines:?}");
            for line in &lines {
                for span in &line.spans {
                    assert!(line.text.get(span.range.clone()).is_some(), "{name}: {span:?} in {:?}", line.text);
                }
            }
        }
        let plain = highlight("notes.unknown", "one\ttwo\nthree", &theme(), patience);
        assert_eq!((plain.len(), plain[0].text.as_str(), plain[0].spans.len()), (2, "one    two", 0));
    }

    #[test]
    fn paints_only_what_changed() {
        let mut text: Vec<String> = (0..1000).map(|i| format!("let a{i} = \"x\"; // {i}")).collect();
        let forever = Duration::from_secs(60);
        let mut painter = Painter::new("a.rs", &text[0], &theme());
        assert_eq!(painter.language(), Some("Rust"));
        assert!(painter.paint(&text, 100, forever) && painter.lines.len() < 200);
        assert!(painter.paint(&text, 1000, forever));
        let whole = highlight("a.rs", &text.join("\n"), &theme(), forever);
        assert!((0..1000).all(|i| painter.spans(i) == whole[i].spans));
        // A comment that isn't closed changes all that follows.
        text.insert(500, "/* open".into());
        painter.changed(500);
        assert!(painter.paint(&text, 1001, forever));
        assert_eq!((painter.spans(499).len() > 1, painter.spans(900).len()), (true, 1));
        assert!(!Painter::new("a.rs", "", &theme()).paint(&text, 1001, Duration::ZERO));
        assert_eq!(Painter::new("a.unknown", "x", &theme()).language(), None);
    }

    #[test]
    fn patience_ends() {
        let text = "let a = 1; // x\n".repeat(20_000);
        let start = Instant::now();
        let lines = highlight("a.rs", &text, &theme(), Duration::from_millis(50));
        assert_eq!(lines.len(), 20_000);
        assert!(lines.last().unwrap().spans.is_empty());
        assert!(start.elapsed() < Duration::from_secs(4), "{:?}", start.elapsed());
    }
}
