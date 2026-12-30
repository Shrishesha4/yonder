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
    const LONGEST: usize = 1000;
    let start = Instant::now();
    let Some(syntax) = syntax(name, text.lines().next().unwrap_or("")) else {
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
            match parser.parse_line(&with_end, syntaxes()) {
                Ok(ops) => {
                    let mut at = 0;
                    for (style, piece) in HighlightIterator::new(&mut state, &ops, &with_end, &highlighter) {
                        let end = (at + piece.len()).min(line.len());
                        let c = style.foreground;
                        let span = Span {
                            range: at..end,
                            color: Color(u32::from_be_bytes([c.r, c.g, c.b, c.a])),
                            bold: style.font_style.contains(FontStyle::BOLD),
                            italic: style.font_style.contains(FontStyle::ITALIC),
                        };
                        at = end;
                        match spans.last_mut() {
                            Some(l) if (l.color, l.bold, l.italic) == (span.color, span.bold, span.italic) => {
                                l.range.end = end
                            }
                            _ if !span.range.is_empty() => spans.push(span),
                            _ => {}
                        }
                    }
                }
                Err(_) => tired = true,
            }
            tired |= start.elapsed() > patience;
        }
        lines.push(Line { text: line, spans });
    }
    lines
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
    fn patience_ends() {
        let text = "let a = 1; // x\n".repeat(20_000);
        let start = Instant::now();
        let lines = highlight("a.rs", &text, &theme(), Duration::from_millis(50));
        assert_eq!(lines.len(), 20_000);
        assert!(lines.last().unwrap().spans.is_empty());
        assert!(start.elapsed() < Duration::from_secs(4), "{:?}", start.elapsed());
    }
}
