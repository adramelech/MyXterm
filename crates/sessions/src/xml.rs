//! XML as the importers that keep everything in attributes need it: elements and attributes, nothing else.
//!
//! Security (REG-025, untrusted input): a DOCTYPE is refused and no entity is ever expanded beyond the five predefined
//! ones and character references (quick-xml knows no others); size and depth are bounded; an overlong attribute is
//! dropped and remembered ([`Fields`]).

use crate::putty::{Fields, ImportError, MAX_FILE_BYTES, decode_text};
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
    Close {
        depth: usize,
    },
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
    loop {
        let (start, empty) = match reader.read_event().map_err(|e| bad(&e.to_string()))? {
            Event::DocType(_) => return Err(bad("DOCTYPE declarations are not allowed")),
            Event::Start(e) => (e, false),
            Event::Empty(e) => (e, true),
            Event::End(_) => {
                depth = depth.saturating_sub(1);
                on(Tag::Close { depth })?;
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
        let name = start.local_name();
        on(Tag::Open {
            depth,
            name: &String::from_utf8_lossy(name.as_ref()),
            attributes,
        })?;
        if empty {
            on(Tag::Close { depth })?;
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
