//! JSON with comments and trailing commas, as editors write their settings and themes.

use serde::de::DeserializeOwned;

pub fn parse<T: DeserializeOwned>(text: &str) -> serde_json::Result<T> {
    serde_json::from_str(&strip(text))
}

/// Blanks out comments and trailing commas. Line numbers stay right, so error messages do too.
fn strip(text: &str) -> String {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let bytes = text.as_bytes();
    let mut out = bytes.to_vec();
    let mut comma: Option<usize> = None;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => {
                comma = None;
                i += 1;
                while i < bytes.len() && bytes[i] != b'"' {
                    i += if bytes[i] == b'\\' { 2 } else { 1 };
                }
                i += 1;
            }
            b'/' if bytes.get(i + 1) == Some(&b'/') => {
                while i < bytes.len() && bytes[i] != b'\n' {
                    out[i] = b' ';
                    i += 1;
                }
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                let end = text[i + 2..].find("*/").map_or(bytes.len(), |n| i + n + 4);
                for b in &mut out[i..end] {
                    if *b != b'\n' {
                        *b = b' ';
                    }
                }
                i = end;
            }
            b',' => {
                comma = Some(i);
                i += 1;
            }
            b'}' | b']' => {
                if let Some(at) = comma.take() {
                    out[at] = b' ';
                }
                i += 1;
            }
            b if b.is_ascii_whitespace() => i += 1,
            _ => {
                comma = None;
                i += 1;
            }
        }
    }
    // Only whole comments and single commas were replaced, by spaces, so this can't fail.
    String::from_utf8(out).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    #[test]
    fn comments_and_commas() {
        let text = "\u{feff}// top\n{\"a\": \"x // not a comment, \\\" ,}\", /* é\n */ \"b\": [1, 2, /* x */ ], }\n";
        let value: Value = parse(text).unwrap();
        assert_eq!(value, json!({"a": "x // not a comment, \" ,}", "b": [1, 2]}));
        assert!(parse::<Value>("{\"a\": /* never closed").is_err());
        assert!(parse::<Value>("[1,,2]").is_err());
        assert!(parse::<Value>("\"open").is_err());
    }
}
