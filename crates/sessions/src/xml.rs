//! XML as the importers need it: elements, their attributes, and the text inside an element that has no others.
//!
//! Security (REG-025, untrusted input): a DOCTYPE is refused and no entity is ever expanded beyond the five predefined
//! ones and character references (quick-xml knows no others); size and depth are bounded; an overlong attribute is
//! dropped and remembered ([`Fields`]).

use crate::putty::{Fields, ImportError, MAX_FIELD_BYTES, MAX_FILE_BYTES, decode_text};
use quick_xml::XmlVersion;
use quick_xml::events::Event;

pub(crate) const MAX_DEPTH: usize = 64;

pub(crate) enum Tag<'a> {
    /// `depth` is 0 for the root element.
    Open {
        depth: usize,
        name: &'a str,
        attributes: Fields,
    },
    /// `text`: what stood in the element since its last inner one, cut a little above [`MAX_FIELD_BYTES`] (so that
    /// [`Fields`] still sees that it was too long).
    Close { depth: usize, text: &'a str },
}

fn push(to: &mut String, more: &str) {
    if to.len() <= MAX_FIELD_BYTES {
        to.extend(more.chars().take(MAX_FIELD_BYTES + 1));
    }
}

/// Reads the whole document, calling `on` for every element. `what` names the file in the error.
pub(crate) fn read(
    bytes: &[u8],
    what: &str,
    mut on: impl FnMut(Tag) -> Result<(), ImportError>,
) -> Result<(), ImportError> {
    if bytes.len() > MAX_FILE_BYTES {
        return Err(ImportError::TooLarge(MAX_FILE_BYTES));
    }
    let bad = |why: &str| ImportError::Malformed(format!("not a valid {what} file: {why}"));
    let text = decode_text(bytes);
    let mut reader = quick_xml::Reader::from_str(&text);
    reader.config_mut().check_end_names = true;
    let (mut depth, mut roots) = (0usize, 0usize);
    let mut inside = String::new();
    loop {
        let (start, empty) = match reader.read_event().map_err(|e| bad(&e.to_string()))? {
            Event::DocType(_) => return Err(bad("DOCTYPE declarations are not allowed")),
            Event::Start(e) => (e, false),
            Event::Empty(e) => (e, true),
            Event::End(_) => {
                depth = depth.saturating_sub(1);
                on(Tag::Close {
                    depth,
                    text: &inside,
                })?;
                inside.clear();
                continue;
            }
            Event::Text(t) => {
                let t = t.xml10_content().map_err(|e| bad(&e.to_string()))?;
                push(&mut inside, &t);
                continue;
            }
            Event::CData(t) => {
                let t = t.decode().map_err(|e| bad(&e.to_string()))?;
                push(&mut inside, &t);
                continue;
            }
            Event::GeneralRef(r) => {
                let known = match r.resolve_char_ref() {
                    Ok(Some(c)) => Some(c),
                    Ok(None) => match r.decode().map_err(|e| bad(&e.to_string()))?.as_ref() {
                        "amp" => Some('&'),
                        "lt" => Some('<'),
                        "gt" => Some('>'),
                        "quot" => Some('"'),
                        "apos" => Some('\''),
                        _ => None,
                    },
                    Err(_) => None,
                };
                let c = known.ok_or_else(|| bad("an unknown entity"))?;
                push(&mut inside, c.encode_utf8(&mut [0; 4]));
                continue;
            }
            Event::Eof => break,
            _ => continue,
        };
        if depth >= MAX_DEPTH {
            return Err(bad("nested too deeply"));
        }
        if depth == 0 {
            roots += 1;
            if roots > 1 {
                return Err(bad("more than one root element"));
            }
        }
        let mut attributes = Fields::default();
        for a in start.attributes() {
            let a = a.map_err(|_| bad("a broken attribute"))?;
            let value = a
                .normalized_value(XmlVersion::Implicit1_0)
                .map_err(|_| bad("an unknown entity"))?;
            attributes.insert(&String::from_utf8_lossy(a.key.as_ref()), &value);
        }
        inside.clear();
        let name = start.local_name();
        on(Tag::Open {
            depth,
            name: &String::from_utf8_lossy(name.as_ref()),
            attributes,
        })?;
        if empty {
            on(Tag::Close { depth, text: "" })?;
        } else {
            depth += 1;
        }
    }
    if depth != 0 {
        return Err(bad("the file is cut off"));
    }
    if roots == 0 {
        return Err(bad("no XML element found"));
    }
    Ok(())
}
