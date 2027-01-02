//! What a file looks like (SFTP-004 preview): text lines, a table or an image from the bytes read of it.
//!
//! The bytes come from a server and are not trusted: the kind is taken from the content, never from the name alone;
//! sizes are checked before anything is decoded; control and direction characters are shown as signs. Nothing here
//! reads files, writes files or starts anything.

#![forbid(unsafe_code)]

mod json;
pub mod markdown;
mod picture;
mod table;
mod text;

pub use markdown::Markdown;
pub use picture::{MAX_SIDE, Picture};
pub use table::{MAX_COLUMNS, Table};
pub use text::{Encoding, MAX_SHOWN, Text};

/// How much of a text is read: enough for a long configuration file, little enough to be there at once.
pub const TEXT_BYTES: u64 = 2 << 20;
/// Images are read whole or not at all.
pub const IMAGE_BYTES: u64 = 16 << 20;

/// How many bytes are wanted of a file that starts with `head`.
pub fn wanted(head: &[u8]) -> u64 {
    if picture::kind(head).is_some() {
        IMAGE_BYTES
    } else {
        TEXT_BYTES
    }
}

/// The endings of Markdown files.
pub const MARKDOWN: [&str; 4] = ["md", "markdown", "mdown", "mkd"];

pub enum Shown {
    Empty,
    Text(Text),
    /// A table, and the same file as text.
    Table(Table, Text),
    /// JSON spaced out, and the file as it is.
    Json(Text, Text),
    /// Markdown as formatted text, and the file as it is.
    Markdown(Markdown, Text),
    Picture(Picture),
    /// Not something this can show.
    Binary,
    /// An image that can't be shown, with the reason.
    BadPicture(Refused),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    /// Larger than [`IMAGE_BYTES`], or more pixels than can be shown.
    TooLarge,
    Damaged,
}

/// `name`: the file's name, for telling a CSV from other text. `complete`: `data` is the whole file.
pub fn show(name: &str, data: &[u8], complete: bool) -> Shown {
    if data.is_empty() {
        return Shown::Empty;
    }
    if let Some(kind) = picture::kind(data) {
        if !complete {
            return Shown::BadPicture(Refused::TooLarge);
        }
        return match picture::decode(kind, data) {
            Ok(p) => Shown::Picture(p),
            Err(why) => Shown::BadPicture(why),
        };
    }
    let Some(text) = Text::decode(data, complete) else {
        return Shown::Binary;
    };
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase());
    match ext.as_deref() {
        Some("csv" | "tsv" | "tab") => match Table::parse(&text, ext.as_deref() != Some("csv")) {
            Some(t) => Shown::Table(t, text),
            None => Shown::Text(text),
        },
        Some(e) if complete && MARKDOWN.contains(&e) => match Markdown::parse(text.whole()) {
            Some(m) => Shown::Markdown(m, text),
            None => Shown::Text(text),
        },
        // Half a JSON file can't be spaced out reliably.
        _ if complete && matches!(text.first_sign(), Some('{' | '[')) => {
            match json::spaced(text.whole()) {
                Some(s) => Shown::Json(Text::of(s, text.encoding()), text),
                None => Shown::Text(text),
            }
        }
        _ => Shown::Text(text),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(s: &Shown) -> &'static str {
        match s {
            Shown::Empty => "empty",
            Shown::Text(_) => "text",
            Shown::Table(..) => "table",
            Shown::Json(..) => "json",
            Shown::Markdown(..) => "markdown",
            Shown::Picture(_) => "picture",
            Shown::Binary => "binary",
            Shown::BadPicture(_) => "bad picture",
        }
    }

    #[test]
    fn the_content_decides_what_is_shown() {
        for (file, data, complete, want) in [
            ("a", &b""[..], true, "empty"),
            ("a.png", b"just text", true, "text"),
            ("a.txt", b"\x89PNG\r\n\x1a\nrest", true, "bad picture"),
            ("a.json", b"{\"a\": [1, 2]}", true, "json"),
            ("noname", b" [1]", true, "json"),
            ("a.json", b"{\"a\": [1, 2", false, "text"),
            ("a.json", b"{not json}", true, "text"),
            ("a.csv", b"a,b\n1,2\n", true, "table"),
            ("a.tsv", b"a\tb\n1\t2\n", true, "table"),
            ("a.csv", b"no table here", true, "text"),
            ("README.MD", b"# Title\n", true, "markdown"),
            ("a.md", b"# half a fi", false, "text"),
            ("a.md", b"\x89PNG\r\n\x1a\nrest", true, "bad picture"),
            ("a.txt", b"# Title\n", true, "text"),
            ("a.txt", b"a,b\n1,2\n", true, "text"),
            ("a", b"\x7fELF\x02\x01\x01\x00\x00\x00", true, "binary"),
        ] {
            assert_eq!(name(&show(file, data, complete)), want, "{file} {data:?}");
        }
    }

    #[test]
    fn only_images_are_read_beyond_the_text_limit() {
        assert_eq!(wanted(b"\x89PNG\r\n\x1a\n"), IMAGE_BYTES);
        assert_eq!(wanted(b"hello"), TEXT_BYTES);
        assert_eq!(wanted(b""), TEXT_BYTES);
    }

    /// Whatever the bytes are, nothing panics.
    #[test]
    fn damaged_files_never_panic() {
        let mut seed = 0x9E37_79B9_7F4A_7C15u64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let starts: [&[u8]; 9] = [
            b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR",
            b"\xff\xd8\xff\xe0\0\x10JFIF",
            b"GIF89a",
            b"RIFF\x40\0\0\0WEBPVP8 ",
            b"BM",
            b"\xff\xfe",
            b"{\"a\":[",
            b"\"a\",",
            b"",
        ];
        for i in 0..4000 {
            let mut data = starts[i % starts.len()].to_vec();
            let len = next() % 300;
            // Every second file of printable signs, so that the text paths are reached too.
            data.extend((0..len).map(|_| {
                let b = next() as u8;
                if i % 2 == 0 {
                    b
                } else {
                    b" \t\n\",{}[]:1a;#*`>-|!(<)"[usize::from(b) % 23]
                }
            }));
            for file in ["f", "f.csv", "f.tsv", "f.md"] {
                match show(file, &data, i % 3 != 0) {
                    Shown::Text(t) | Shown::Json(t, _) => {
                        (0..t.lines()).for_each(|l| drop(t.line(l)));
                    }
                    Shown::Markdown(m, _) => assert!(m.blocks().len() <= 2 * data.len()),
                    Shown::Table(t, _) => {
                        (0..t.rows()).for_each(|r| assert!(t.cell(r, 0).len() < 9000));
                    }
                    _ => {}
                }
            }
        }
    }
}
