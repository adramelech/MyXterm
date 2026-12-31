//! What can be typed into the session filter (SESS-113): words, `field:value`, and `-` for "not". Every part has to
//! fit. An unknown field is an ordinary word, so an address like `fe80::1` is found as before.
//!
//! The text of an entry ([`Entry::search_text`]) is built once and searched on every key press, so its fields stand in
//! it behind [`MARK`]: `core-sw 10.0.0.2 …⟨MARK⟩kind:ssh⟨MARK⟩env:prod⟨MARK⟩…`.

use crate::{Entry, Kind, is_prod_tag};

const MARK: char = '\u{1}';

/// The names before the `:`.
pub const FIELDS: [&str; 8] = [
    "name", "host", "user", "port", "folder", "env", "kind", "is",
];

/// The text of the shell row that isn't a saved session.
pub const LOCAL_SHELL: &str = "\u{1}kind:local\u{1}";

struct Part {
    not: bool,
    field: Option<&'static str>,
    value: String,
}

impl Part {
    fn fits(&self, words: &str, fields: &str) -> bool {
        let hit = match self.field {
            None => words.contains(&self.value),
            Some(name) => (fields.split(MARK))
                .filter_map(|f| f.strip_prefix(name)?.strip_prefix(':'))
                .any(|v| match name {
                    // `kind:s` isn't "every kind with an s", and port 22 isn't 2222.
                    "kind" | "is" => v.starts_with(&self.value),
                    "port" => v == self.value,
                    _ => v.contains(&self.value),
                }),
        };
        hit != self.not
    }
}

/// A parsed filter. An empty one fits everything.
#[derive(Default)]
pub struct Query(Vec<Part>);

impl Query {
    pub fn parse(text: &str) -> Query {
        let mut parts = Vec::new();
        // Quotes keep a value with spaces together: folder:"DC East".
        let (mut word, mut quoted) = (String::new(), false);
        for c in text.chars().chain([' ']) {
            match c {
                '"' => quoted = !quoted,
                c if c.is_whitespace() && !quoted => parts.extend(part(&std::mem::take(&mut word))),
                c => word.extend(c.to_lowercase()),
            }
        }
        // A quote that isn't closed yet, while it is typed.
        parts.extend(part(word.trim_end()));
        Query(parts)
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Whether an entry with this [`Entry::search_text`] fits.
    pub fn fits(&self, search_text: &str) -> bool {
        let (words, fields) = search_text.split_once(MARK).unwrap_or((search_text, ""));
        self.0.iter().all(|p| p.fits(words, fields))
    }
}

/// `None` for nothing yet: an empty word, a lone `-`, a field without its value.
fn part(word: &str) -> Option<Part> {
    let (not, word) = match word.strip_prefix('-') {
        Some(w) => (true, w),
        None => (false, word),
    };
    let (field, value) = (word.split_once(':'))
        .and_then(|(f, v)| Some((Some(*FIELDS.iter().find(|n| **n == f)?), v)))
        .unwrap_or((None, word));
    (!value.is_empty()).then(|| Part {
        not,
        field,
        value: value.to_owned(),
    })
}

fn kind(k: Kind) -> &'static str {
    match k {
        Kind::Ssh => "ssh",
        Kind::Local => "local",
        Kind::Serial => "serial",
        Kind::Telnet => "telnet",
        Kind::Rdp => "rdp",
        Kind::Vnc => "vnc",
        Kind::Mosh => "mosh",
        Kind::Web => "web",
        Kind::Ftp => "ftp",
        Kind::S3 => "s3",
        Kind::Rlogin => "rlogin",
    }
}

pub(crate) fn search_text(e: &Entry) -> String {
    let (folder, env) = (e.folder.join("/"), e.environment.as_deref().unwrap_or(""));
    let user = e.user.as_deref().unwrap_or("");
    let mut s = format!(
        "{} {} {} {user} {folder} {env}{MARK}name:{}{MARK}host:{}{MARK}folder:{folder}{MARK}kind:{}{MARK}",
        e.name,
        e.host,
        e.serial.port,
        e.name,
        e.host,
        kind(e.kind),
    );
    let mut add = |field: &str, value: &str| {
        s.extend([field, ":", value]);
        s.push(MARK);
    };
    if !user.is_empty() {
        add("user", user);
    }
    if let Some(p) = e.port {
        add("port", &p.to_string());
    }
    add("env", if env.trim().is_empty() { "none" } else { env });
    if is_prod_tag(e.environment.as_deref()) {
        add("env", "prod");
    }
    if e.favorite {
        add("is", "favorite");
    }
    s.to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry() -> Entry {
        Entry {
            name: "core-sw-2".into(),
            host: "fe80::1".into(),
            user: Some("Ops".into()),
            port: Some(2222),
            folder: vec!["DC East".into(), "Racks".into()],
            environment: Some("Live".into()),
            favorite: true,
            ..Entry::default()
        }
    }

    #[test]
    fn words_fields_and_not() {
        let e = entry();
        for yes in [
            "",
            "  ",
            "-",
            "kind:",
            "env:",
            "CORE ops",
            "fe80::1",
            "host:fe80::1",
            "kind:ssh",
            "KIND:SS",
            "env:prod",
            "env:live",
            "-env:lab",
            "is:fav",
            "user:ops",
            "port:2222",
            "folder:\"dc east\"",
            "folder:\"dc ea",
            "\"east/racks\"",
            "folder:racks -kind:rdp core",
        ] {
            assert!(e.matches(yes), "{yes}");
        }
        for no in [
            "west",
            "kind:sh",
            "kind:rdp",
            "env:none",
            "-env:prod",
            "-core",
            "port:22",
            "user:core",
            "folder:\"dc west\"",
            "nofield:core",
            // The names of the fields aren't words of every session.
            "kind",
            "folder",
            "favorite",
        ] {
            assert!(!e.matches(no), "{no}");
        }
        let plain = Entry::default();
        assert!(plain.matches("env:none") && !plain.matches("is:favorite"));
        assert!(Query::parse("kind:local").fits(LOCAL_SHELL));
        assert!(Query::parse(" - \"\" ").is_empty());
    }
}
