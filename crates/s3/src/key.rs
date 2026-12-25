//! Object keys and "folders". S3 has neither paths nor folders: a key is up to 1,024 bytes of Unicode, and `/` in it
//! is a convention. MyXterm shows and touches only keys that read as a path, so that what a panel shows is what a
//! request addresses:
//!
//! - no empty, `.` or `..` segment (a proxy in front of a server may "clean" `a//b` or `a/../b` into another
//!   object's name);
//! - no control characters, backslashes or Unicode noncharacters.
//!
//! Such keys exist in real buckets. Listings count them ([`crate::Skipped`]); they are never dropped silently.

use crate::error::Error;
use std::fmt;

/// The documented limit, in bytes of UTF-8.
pub const MAX_KEY_BYTES: usize = 1024;

/// Why `name` can't be one path segment, or `Ok`.
pub fn check_segment(name: &str) -> Result<(), &'static str> {
    if name.is_empty() {
        return Err("has an empty name in it (\"//\" or a leading \"/\")");
    }
    if name == "." || name == ".." {
        return Err("has \".\" or \"..\" as a name in it");
    }
    if name.contains('/') {
        return Err("contains \"/\"");
    }
    if name.contains('\\') {
        return Err("contains a backslash");
    }
    if name.chars().any(char::is_control) {
        return Err("contains a control character");
    }
    if name.chars().any(|c| (c as u32) & 0xFFFE == 0xFFFE) {
        return Err("contains a character XML can't carry");
    }
    Ok(())
}

fn check_path(path: &str) -> Result<(), Error> {
    if path.len() > MAX_KEY_BYTES {
        return Err(Error::InvalidKey("is longer than 1,024 bytes"));
    }
    path.split('/')
        .try_for_each(check_segment)
        .map_err(Error::InvalidKey)
}

/// The key of one object. A key ending in `/` is a folder marker ([`Prefix::marker`]).
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Key(String);

impl Key {
    pub fn new(key: impl Into<String>) -> Result<Key, Error> {
        let key = key.into();
        check_path(key.strip_suffix('/').unwrap_or(&key))?;
        if key.len() > MAX_KEY_BYTES {
            return Err(Error::InvalidKey("is longer than 1,024 bytes"));
        }
        Ok(Key(key))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// A zero-byte object that stands for a folder.
    pub fn is_folder_marker(&self) -> bool {
        self.0.ends_with('/')
    }
}

/// Escaped: control and bidi characters can't disguise a key in a message.
impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&myxterm_tlstrust::escape(self.0.as_bytes()))
    }
}

impl fmt::Debug for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Key({self})")
    }
}

/// A "folder": the empty root, or a key prefix ending in `/`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Prefix(String);

impl Prefix {
    pub fn root() -> Prefix {
        Prefix(String::new())
    }

    /// `path` with or without its last `/`; `""` is the root.
    pub fn new(path: &str) -> Result<Prefix, Error> {
        if path.is_empty() {
            return Ok(Prefix::root());
        }
        let bare = path.strip_suffix('/').unwrap_or(path);
        check_path(bare)?;
        Ok(Prefix(format!("{bare}/")))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn is_root(&self) -> bool {
        self.0.is_empty()
    }

    pub fn file(&self, name: &str) -> Result<Key, Error> {
        check_segment(name).map_err(Error::InvalidKey)?;
        Key::new(format!("{}{name}", self.0))
    }

    pub fn folder(&self, name: &str) -> Result<Prefix, Error> {
        check_segment(name).map_err(Error::InvalidKey)?;
        Prefix::new(&format!("{}{name}", self.0))
    }

    /// The zero-byte object that makes an empty folder visible. The root has none.
    pub fn marker(&self) -> Option<Key> {
        (!self.is_root()).then(|| Key(self.0.clone()))
    }
}

/// An entity tag: an opaque version of an object's content. **Not** a checksum in general (multipart and encrypted
/// objects), so it is only ever compared, never recomputed.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ETag(String);

impl ETag {
    /// From a header or an XML element, with or without quotes. `None` for text that can't be one.
    pub fn parse(s: &str) -> Option<ETag> {
        let s = s.trim();
        let bare = s
            .strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
            .unwrap_or(s);
        let weak = bare.starts_with("W/\"") && bare.ends_with('"') && bare.len() > 4;
        let core = if weak { &bare[3..bare.len() - 1] } else { bare };
        let ok = !core.is_empty()
            && core.len() <= 256
            && core.bytes().all(|b| b.is_ascii_graphic() && b != b'"');
        ok.then(|| ETag(bare.to_string()))
    }

    /// Without the quotes.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The header form.
    pub(crate) fn quoted(&self) -> String {
        if self.0.starts_with("W/\"") {
            self.0.clone()
        } else {
            format!("\"{}\"", self.0)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn keys_that_do_not_read_as_a_path_are_refused() {
        for bad in [
            "",
            "/",
            "/a",
            "a//b",
            "a//",
            "./a",
            "a/..",
            "../a",
            "a/./b",
            "a\\b",
            "a\nb",
            "a\0",
            "a\u{85}b",
            "a\u{FFFE}",
        ] {
            assert!(Key::new(bad).is_err(), "{bad:?}");
        }
        assert!(Key::new("a".repeat(1025)).is_err());
        assert!(Key::new(format!("{}/", "a".repeat(1024))).is_err());
        for ok in [
            "a",
            "a/b",
            "a/b/",
            " a ",
            "-R",
            "a&<b>\"'",
            "é/日本",
            "...",
            "a..b",
        ] {
            assert_eq!(Key::new(ok).unwrap().as_str(), ok);
        }
    }

    #[test]
    fn prefixes_join_names() {
        let p = Prefix::new("logs/2026").unwrap();
        assert_eq!(p.as_str(), "logs/2026/");
        assert_eq!(p, Prefix::new("logs/2026/").unwrap());
        assert_eq!(p.file("x.txt").unwrap().as_str(), "logs/2026/x.txt");
        assert_eq!(p.folder("12").unwrap().as_str(), "logs/2026/12/");
        assert!(p.file("a/b").is_err());
        assert!(p.folder("..").is_err());
        assert!(p.marker().unwrap().is_folder_marker());
        assert!(Prefix::root().marker().is_none());
        assert!(Prefix::new("/").is_err());
    }

    #[test]
    fn keys_print_escaped() {
        let k = Key::new("a\u{202E}gpj.exe").unwrap();
        assert_eq!(k.to_string(), "a\\u{202e}gpj.exe");
        assert!(!format!("{k:?}").contains('\u{202E}'));
    }

    #[test]
    fn etags() {
        let e = ETag::parse("\"abc-3\"").unwrap();
        assert_eq!(e, ETag::parse("abc-3").unwrap());
        assert_eq!(e.quoted(), "\"abc-3\"");
        assert_eq!(ETag::parse("W/\"x\"").unwrap().quoted(), "W/\"x\"");
        for bad in ["", "\"\"", "a b", "a\r\nX: y", "a\"b", "W/\"\""] {
            assert!(ETag::parse(bad).is_none(), "{bad:?}");
        }
    }

    proptest! {
        #[test]
        fn an_accepted_key_has_only_plain_segments(s in any::<String>()) {
            if let Ok(k) = Key::new(s.clone()) {
                let p = k.as_str().strip_suffix('/').unwrap_or(k.as_str());
                prop_assert!(p.split('/').all(|x| check_segment(x).is_ok()));
                prop_assert_eq!(k.as_str(), s);
            }
        }

        #[test]
        fn an_etag_is_always_a_safe_header_value(s in any::<String>()) {
            if let Some(e) = ETag::parse(&s) {
                prop_assert!(hyper::header::HeaderValue::from_str(&e.quoted()).is_ok());
            }
        }
    }
}
