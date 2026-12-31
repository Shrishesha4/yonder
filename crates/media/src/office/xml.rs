//! A small tree out of XML, without the names of who defined what

use quick_xml::events::{BytesStart, Event};

#[derive(Debug, Default)]
pub struct Node {
    pub name: Box<str>,
    attributes: Vec<(Box<str>, Box<str>)>,
    pub kids: Vec<Node>,
    /// The letters in it, without those in nodes in it
    pub text: String,
}

/// Nothing Office writes is this deep, and dropping a deeper tree needs too much of the stack.
const DEEPEST: usize = 250;

impl Node {
    fn of(start: &BytesStart) -> Self {
        let name = start.local_name().as_ref().into();
        let attribute = |a: quick_xml::events::attributes::Attribute| {
            let value = a.normalized_value(quick_xml::XmlVersion::Implicit1_0).ok()?;
            Some((a.key.as_ref().into(), value.into_owned().into()))
        };
        Self { name, attributes: start.attributes().flatten().filter_map(attribute).collect(), ..Default::default() }
    }

    /// An attribute, with or without a prefix. The one without comes first.
    pub fn get(&self, name: &str) -> Option<&str> {
        let plain = self.attributes.iter().find(|(n, _)| &**n == name);
        plain.map(|(_, v)| &**v).or_else(|| self.prefixed(name))
    }

    /// An attribute that has a prefix, such as the `id` in `r:id`
    pub fn prefixed(&self, name: &str) -> Option<&str> {
        let is = |n: &str| n.split_once(':').is_some_and(|(_, n)| n == name);
        self.attributes.iter().find(|(n, _)| is(n)).map(|(_, v)| &**v)
    }

    pub fn all<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Node> {
        self.kids.iter().filter(move |k| &*k.name == name)
    }

    pub fn kid(&self, name: &str) -> Option<&Node> {
        self.kids.iter().find(|k| &*k.name == name)
    }

    /// Goes down several steps, such as `spPr/xfrm/off`.
    pub fn at(&self, path: &str) -> Option<&Node> {
        path.split('/').try_fold(self, |node, name| node.kid(name))
    }

    /// The first one with this name, however deep
    pub fn find(&self, name: &str) -> Option<&Node> {
        self.kids.iter().find_map(|k| if &*k.name == name { Some(k) } else { k.find(name) })
    }

    /// The `val` of a kid
    pub fn val(&self, name: &str) -> Option<&str> {
        self.kid(name)?.get("val")
    }

    /// Whether something is switched on: by being there, unless it says otherwise
    pub fn on(&self, name: &str) -> Option<bool> {
        self.kid(name).map(|k| !matches!(k.get("val"), Some("0" | "false" | "off" | "none")))
    }

    pub fn number(&self, name: &str) -> Option<f32> {
        self.get(name)?.parse().ok()
    }
}

/// None if it isn't XML, or too deep
pub fn read(bytes: &[u8]) -> Option<Node> {
    let mut reader = quick_xml::Reader::from_reader(bytes);
    let mut open: Vec<Node> = vec![Node::default()];
    loop {
        match reader.read_event().ok()? {
            Event::Start(start) => {
                if open.len() > DEEPEST {
                    return None;
                }
                open.push(Node::of(&start));
            }
            Event::Empty(start) => {
                let node = Node::of(&start);
                open.last_mut()?.kids.push(node);
            }
            Event::End(_) => {
                let node = open.pop()?;
                open.last_mut()?.kids.push(node);
            }
            Event::Text(text) => open.last_mut()?.text.push_str(&text),
            Event::CData(text) => open.last_mut()?.text.push_str(&text),
            Event::GeneralRef(entity) => {
                let c = match entity.resolve_char_ref() {
                    Ok(Some(c)) => c,
                    _ => match &*entity {
                        "amp" => '&',
                        "lt" => '<',
                        "gt" => '>',
                        "quot" => '"',
                        "apos" => '\'',
                        _ => continue,
                    },
                };
                open.last_mut()?.text.push(c);
            }
            Event::Eof => break,
            _ => {}
        }
    }
    if open.len() != 1 {
        return None;
    }
    open.pop()?.kids.into_iter().next()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_trees() {
        let node = read(br#"<?xml version="1.0"?><w:a r:id="1" id="2" x="&lt;&#65;"><w:b w:val="0"/><c>x &amp; &#x41;<d/></c></w:a>"#);
        let node = node.unwrap();
        assert_eq!(
            (&*node.name, node.get("id"), node.prefixed("id"), node.get("x")),
            ("a", Some("2"), Some("1"), Some("<A"))
        );
        assert_eq!((node.on("b"), node.on("c"), node.on("e")), (Some(false), Some(true), None));
        assert_eq!(node.kid("c").unwrap().text, "x & A");
        assert!(node.at("c/d").is_some() && node.find("d").is_some());
        assert!(read(b"<a><b>").is_none() && read(b"").is_none());
    }
}
