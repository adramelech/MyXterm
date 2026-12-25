//! Reading the server's XML: untrusted input. The document is already bounded in bytes by the reader of the response
//! ([`crate::conn`]); here depth and element count are bounded too, a DOCTYPE is refused (so no entity can be defined,
//! external or expanding), and only the five predefined entities and character references are resolved.

use quick_xml::XmlVersion;
use quick_xml::events::Event;

pub(crate) const MAX_DEPTH: usize = 12;
/// A listing page of 1,000 keys has about 15,000 elements, 10,000 buckets about 50,000.
pub(crate) const MAX_ELEMENTS: usize = 100_000;

/// One element: its local name (namespaces are ignored), its text if it has no child elements, its children.
#[derive(Debug, Default)]
pub(crate) struct Element {
    pub name: String,
    pub text: String,
    pub children: Vec<Element>,
}

impl Element {
    pub fn child(&self, name: &str) -> Option<&Element> {
        self.children.iter().find(|c| c.name == name)
    }

    pub fn all<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Element> {
        self.children.iter().filter(move |c| c.name == name)
    }

    /// The text of child `name`, or `""`.
    pub fn text_of(&self, name: &str) -> &str {
        self.child(name).map_or("", |c| c.text.as_str())
    }
}

/// Parses a whole document into its root element. The error is a fixed text: nothing of the document is quoted.
pub(crate) fn parse(bytes: &[u8]) -> Result<Element, &'static str> {
    let text = std::str::from_utf8(bytes).map_err(|_| "it isn't UTF-8")?;
    let mut reader = quick_xml::Reader::from_str(text);
    reader.config_mut().check_end_names = true;
    let mut stack: Vec<Element> = Vec::new();
    let mut root: Option<Element> = None;
    let mut elements = 0usize;

    let mut close = |stack: &mut Vec<Element>, done: Element| match stack.last_mut() {
        Some(parent) => {
            parent.text.clear();
            parent.children.push(done);
            Ok(())
        }
        None if root.is_none() => {
            root = Some(done);
            Ok(())
        }
        None => Err("it has more than one root element"),
    };
    loop {
        let event = reader.read_event().map_err(|_| "it isn't well-formed")?;
        let open = |e: &quick_xml::events::BytesStart<'_>| Element {
            name: String::from_utf8_lossy(e.local_name().as_ref()).into_owned(),
            ..Element::default()
        };
        let piece: String = match event {
            Event::DocType(_) => return Err("it has a DOCTYPE"),
            Event::Start(e) => {
                elements += 1;
                if stack.len() >= MAX_DEPTH {
                    return Err("it is nested too deeply");
                }
                stack.push(open(&e));
                String::new()
            }
            Event::Empty(e) => {
                elements += 1;
                close(&mut stack, open(&e))?;
                String::new()
            }
            Event::End(_) => {
                let done = stack.pop().ok_or("it isn't well-formed")?;
                close(&mut stack, done)?;
                String::new()
            }
            Event::Text(t) => t
                .xml10_content()
                .map_err(|_| "it isn't well-formed")?
                .into_owned(),
            Event::CData(t) => t.decode().map_err(|_| "it isn't well-formed")?.into_owned(),
            Event::GeneralRef(r) => match r.resolve_char_ref() {
                Ok(Some(c)) => c.to_string(),
                Ok(None) => match r.decode().map_err(|_| "it isn't well-formed")?.as_ref() {
                    "amp" => "&".into(),
                    "lt" => "<".into(),
                    "gt" => ">".into(),
                    "quot" => "\"".into(),
                    "apos" => "'".into(),
                    _ => return Err("it uses an unknown entity"),
                },
                Err(_) => return Err("it isn't well-formed"),
            },
            Event::Decl(d) => {
                // XML 1.1 would allow other characters and line ends.
                if !matches!(
                    d.xml_version(),
                    Ok(XmlVersion::Explicit1_0 | XmlVersion::Implicit1_0)
                ) {
                    return Err("it isn't XML 1.0");
                }
                String::new()
            }
            Event::Comment(_) | Event::PI(_) => String::new(),
            Event::Eof => break,
        };
        if elements > MAX_ELEMENTS {
            return Err("it has too many elements");
        }
        match stack.last_mut() {
            Some(open) if open.children.is_empty() => open.text.push_str(&piece),
            Some(_) => {}
            // The white space a server sends to keep the connection alive is outside the root.
            None if piece.trim().is_empty() => {}
            None => return Err("it has text outside the root element"),
        }
    }
    if !stack.is_empty() {
        return Err("it is cut off");
    }
    root.ok_or("it is empty")
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn reads_elements_text_and_references() {
        let d = parse(
            b"<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n  <R xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\">\
              <A> x &amp; y&#13;</A><A><![CDATA[<z>]]></A><B/><C><D>1</D></C></R>\n  ",
        )
        .unwrap();
        assert_eq!(d.name, "R");
        let a: Vec<_> = d.all("A").map(|e| e.text.as_str()).collect();
        assert_eq!(a, [" x & y\r", "<z>"]);
        assert_eq!(d.text_of("B"), "");
        assert_eq!(d.child("C").unwrap().text_of("D"), "1");
    }

    #[test]
    fn hostile_documents_are_refused() {
        let bomb =
            b"<!DOCTYPE lolz [<!ENTITY lol \"lol\"><!ENTITY lol2 \"&lol;&lol;\">]><R>&lol2;</R>";
        assert_eq!(parse(bomb).unwrap_err(), "it has a DOCTYPE");
        let external = b"<!DOCTYPE r [<!ENTITY x SYSTEM \"file:///etc/passwd\">]><r>&x;</r>";
        assert_eq!(parse(external).unwrap_err(), "it has a DOCTYPE");
        assert_eq!(
            parse(b"<r>&lol;</r>").unwrap_err(),
            "it uses an unknown entity"
        );
        let deep = "<a>".repeat(MAX_DEPTH + 1);
        assert_eq!(
            parse(deep.as_bytes()).unwrap_err(),
            "it is nested too deeply"
        );
        let many = format!("<r>{}</r>", "<a/>".repeat(MAX_ELEMENTS + 1));
        assert_eq!(
            parse(many.as_bytes()).unwrap_err(),
            "it has too many elements"
        );
        for bad in [
            &b""[..],
            b"   ",
            b"plain text",
            b"<r>",
            b"<r><a></r>",
            b"<r/><r/>",
            b"<r/>x",
            b"\xFF<r/>",
            b"<?xml version=\"1.1\"?><r/>",
        ] {
            assert!(parse(bad).is_err(), "{bad:?}");
        }
    }

    proptest! {
        #[test]
        fn never_panics(b in proptest::collection::vec(any::<u8>(), 0..400)) {
            let _ = parse(&b);
        }

        #[test]
        fn never_panics_on_markup(s in "(<[/!?]?[ab]?[ ]?[/]?>|&[a-z#0-9]{0,4};|[ab \\[\\]\"=-]){0,60}") {
            let _ = parse(s.as_bytes());
        }

        #[test]
        fn text_survives_our_own_escaping(s in "[^\\p{C}]{0,60}") {
            let doc = format!("<r><k>{}</k></r>", crate::encode::xml_escape(&s));
            let parsed = parse(doc.as_bytes()).unwrap();
            prop_assert_eq!(parsed.text_of("k"), s);
        }
    }
}
