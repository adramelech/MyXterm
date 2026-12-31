//! Terminals that don't speak UTF-8 (TERM-016): old switches, mainframes' front ends, DOS programs on a serial line.
//!
//! What arrives is turned into UTF-8 on the session's I/O thread, after an in-band file transfer took its bytes out and
//! before anything else sees them: the parser, the session log, a recording and the watchers get UTF-8 only. What the
//! person types goes the other way at [`crate::Session::write`]. With UTF-8 (the default) nothing is copied.

use encoding_rs::{CoderResult, Encoding};
use std::borrow::Cow;
use std::sync::atomic::{AtomicU8, Ordering};

/// The upper half of the DOS code pages, which encoding_rs leaves out.
const CP437: &str = "ÇüéâäàåçêëèïîìÄÅÉæÆôöòûùÿÖÜ¢£¥₧ƒáíóúñÑªº¿⌐¬½¼¡«»░▒▓│┤╡╢╖╕╣║╗╝╜╛┐└┴┬├─┼╞╟╚╔╩╦╠═╬╧╨╤╥╙╘╒╓╫╪┘┌█▄▌▐▀αßΓπΣσµτΦΘΩδ∞φε∩≡±≥≤⌠⌡÷≈°∙·√ⁿ²■\u{a0}";
const CP850: &str = "ÇüéâäàåçêëèïîìÄÅÉæÆôöòûùÿÖÜø£Ø×ƒáíóúñÑªº¿®¬½¼¡«»░▒▓│┤ÁÂÀ©╣║╗╝¢¥┐└┴┬├─┼ãÃ╚╔╩╦╠═╬¤ðÐÊËÈıÍÎÏ┘┌█▄¦Ì▀ÓßÔÒõÕµþÞÚÛÙýÝ¯´\u{ad}±‗¾¶§÷¸°¨·¹³²■\u{a0}";
const CP852: &str = "ÇüéâäůćçłëŐőîŹÄĆÉĹĺôöĽľŚśÖÜŤťŁ×čáíóúĄąŽžĘę¬źČş«»░▒▓│┤ÁÂĚŞ╣║╗╝Żż┐└┴┬├─┼Ăă╚╔╩╦╠═╬¤đĐĎËďŇÍÎě┘┌█▄ŢŮ▀ÓßÔŃńňŠšŔÚŕŰýÝţ´\u{ad}˝˛ˇ˘§÷¸°¨˙űŘř■\u{a0}";

enum Kind {
    Utf8,
    /// ISO 8859-1. By name encoding_rs would give Windows-1252, which has letters where this one has controls.
    Latin1,
    /// One byte, one character; 0x80 to 0x9F are the eight-bit controls of a VT220.
    Iso(&'static Encoding),
    /// One byte, one character, no controls above 0x7F.
    Single(&'static Encoding),
    Dos(&'static str),
    /// Up to four bytes a character.
    Multi(&'static Encoding),
}

use Kind::{Dos, Iso, Latin1, Multi, Single, Utf8};

/// Whose letters a charset has. The app says it in its own language.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Region {
    All,
    Us,
    Western,
    Central,
    Cyrillic,
    Greek,
    Turkish,
    Baltic,
    Russian,
    Ukrainian,
    ChineseSimplified,
    ChineseTraditional,
    Japanese,
    Korean,
}

/// Every charset: its name in the session file, its name for people, its letters, and how it is read. The order is the menu's;
/// new ones may go anywhere, only the names are stored.
static ALL: &[(&str, &str, Region, Kind)] = &[
    ("utf-8", "UTF-8", Region::All, Utf8),
    ("iso-8859-1", "ISO 8859-1", Region::Western, Latin1),
    (
        "iso-8859-2",
        "ISO 8859-2",
        Region::Central,
        Iso(encoding_rs::ISO_8859_2),
    ),
    (
        "iso-8859-5",
        "ISO 8859-5",
        Region::Cyrillic,
        Iso(encoding_rs::ISO_8859_5),
    ),
    (
        "iso-8859-7",
        "ISO 8859-7",
        Region::Greek,
        Iso(encoding_rs::ISO_8859_7),
    ),
    (
        "iso-8859-15",
        "ISO 8859-15",
        Region::Western,
        Iso(encoding_rs::ISO_8859_15),
    ),
    (
        "windows-1250",
        "Windows-1250",
        Region::Central,
        Single(encoding_rs::WINDOWS_1250),
    ),
    (
        "windows-1251",
        "Windows-1251",
        Region::Cyrillic,
        Single(encoding_rs::WINDOWS_1251),
    ),
    (
        "windows-1252",
        "Windows-1252",
        Region::Western,
        Single(encoding_rs::WINDOWS_1252),
    ),
    (
        "windows-1253",
        "Windows-1253",
        Region::Greek,
        Single(encoding_rs::WINDOWS_1253),
    ),
    (
        "windows-1254",
        "Windows-1254",
        Region::Turkish,
        Single(encoding_rs::WINDOWS_1254),
    ),
    (
        "windows-1257",
        "Windows-1257",
        Region::Baltic,
        Single(encoding_rs::WINDOWS_1257),
    ),
    ("cp437", "DOS CP437", Region::Us, Dos(CP437)),
    ("cp850", "DOS CP850", Region::Western, Dos(CP850)),
    ("cp852", "DOS CP852", Region::Central, Dos(CP852)),
    (
        "cp866",
        "DOS CP866",
        Region::Cyrillic,
        Single(encoding_rs::IBM866),
    ),
    (
        "koi8-r",
        "KOI8-R",
        Region::Russian,
        Single(encoding_rs::KOI8_R),
    ),
    (
        "koi8-u",
        "KOI8-U",
        Region::Ukrainian,
        Single(encoding_rs::KOI8_U),
    ),
    (
        "gb18030",
        "GB18030",
        Region::ChineseSimplified,
        Multi(encoding_rs::GB18030),
    ),
    (
        "big5",
        "Big5",
        Region::ChineseTraditional,
        Multi(encoding_rs::BIG5),
    ),
    (
        "euc-jp",
        "EUC-JP",
        Region::Japanese,
        Multi(encoding_rs::EUC_JP),
    ),
    (
        "shift_jis",
        "Shift_JIS",
        Region::Japanese,
        Multi(encoding_rs::SHIFT_JIS),
    ),
    (
        "euc-kr",
        "EUC-KR",
        Region::Korean,
        Multi(encoding_rs::EUC_KR),
    ),
];

/// A terminal's character set. The default is UTF-8.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Charset(u8);

impl Charset {
    pub fn all() -> impl Iterator<Item = Charset> {
        (0..ALL.len()).filter_map(|i| u8::try_from(i).ok().map(Charset))
    }

    /// By its name in a session file; `None` for one this version doesn't know.
    pub fn named(name: &str) -> Option<Charset> {
        Charset::all().find(|c| c.name().eq_ignore_ascii_case(name.trim()))
    }

    pub fn name(self) -> &'static str {
        self.entry().0
    }

    /// For people. Not translated: these are the names in other terminals and in devices' manuals.
    pub fn label(self) -> &'static str {
        self.entry().1
    }

    pub fn region(self) -> Region {
        self.entry().2
    }

    pub fn is_utf8(self) -> bool {
        self.0 == 0
    }

    fn entry(self) -> &'static (&'static str, &'static str, Region, Kind) {
        &ALL[usize::from(self.0)]
    }

    /// What is sent for `bytes`, or the first character this charset has no code for. Then nothing may be sent: a `?`
    /// in its place, as other programs do, is a wildcard in a shell. Bytes that aren't UTF-8 (a mouse report of the
    /// old kind) stay what they are.
    pub fn encode<'a>(self, bytes: Cow<'a, [u8]>) -> Result<Cow<'a, [u8]>, char> {
        if self.is_utf8() || bytes.is_ascii() {
            return Ok(bytes);
        }
        let Ok(text) = std::str::from_utf8(&bytes) else {
            return Ok(bytes);
        };
        let mut out = Vec::with_capacity(text.len());
        if let Multi(encoding) = self.entry().3 {
            let mut one = [0; 4];
            for c in text.chars() {
                let (code, _, missing) = encoding.encode(c.encode_utf8(&mut one));
                if missing {
                    return Err(c);
                }
                out.extend_from_slice(&code);
            }
        } else {
            let table = self.table();
            for c in text.chars() {
                match table.iter().position(|t| *t == c) {
                    _ if c.is_ascii() => out.push(c as u8),
                    // 0x80 to 0x9F are controls there: nobody types them.
                    Some(i) if !c.is_control() => out.push(0x80 + u8::try_from(i).unwrap_or(0)),
                    _ => return Err(c),
                }
            }
        }
        Ok(Cow::Owned(out))
    }

    /// The characters of the bytes 0x80 to 0xFF. An ISO charset's controls stay controls (U+0080 to U+009F).
    fn table(self) -> [char; 128] {
        let mut table = [char::REPLACEMENT_CHARACTER; 128];
        let of = |encoding: &'static Encoding, byte: u8, iso: bool| {
            let one = [byte];
            let (text, _) = encoding.decode_without_bom_handling(&one);
            let c = text.chars().next().unwrap_or(char::REPLACEMENT_CHARACTER);
            // Unassigned bytes come as controls: harmless in a web page, the start of a command in a terminal.
            if c.is_control() && !iso {
                char::REPLACEMENT_CHARACTER
            } else {
                c
            }
        };
        for (byte, c) in (0x80..=0xff_u8).zip(table.iter_mut()) {
            *c = match &self.entry().3 {
                Utf8 | Multi(_) => char::REPLACEMENT_CHARACTER,
                Latin1 => char::from(byte),
                Iso(e) => of(e, byte, true),
                Single(e) => of(e, byte, false),
                Dos(t) => {
                    let at = usize::from(byte - 0x80);
                    t.chars().nth(at).unwrap_or(char::REPLACEMENT_CHARACTER)
                }
            };
        }
        table
    }
}

/// The charset in force, set by the view and read by the I/O thread with its next bytes.
#[derive(Default)]
pub(crate) struct CharsetSlot(AtomicU8);

impl CharsetSlot {
    pub(crate) fn set(&self, charset: Charset) {
        self.0.store(charset.0, Ordering::Relaxed);
    }
    pub(crate) fn get(&self) -> Charset {
        Charset(self.0.load(Ordering::Relaxed))
    }
}

enum How {
    Table(Box<[char; 128]>),
    Multi(encoding_rs::Decoder),
}

/// The I/O thread's side: received bytes to UTF-8.
pub(crate) struct CharsetReader {
    slot: std::sync::Arc<CharsetSlot>,
    now: Charset,
    how: Option<How>,
    /// Kept from chunk to chunk: a read of 64 KiB needs at most four times that.
    out: Vec<u8>,
}

impl CharsetReader {
    pub(crate) fn new(slot: std::sync::Arc<CharsetSlot>) -> CharsetReader {
        CharsetReader {
            slot,
            now: Charset::default(),
            how: None,
            out: Vec::new(),
        }
    }

    pub(crate) fn read<'a>(&'a mut self, bytes: &'a [u8]) -> &'a [u8] {
        let charset = self.slot.get();
        if charset != self.now {
            self.now = charset;
            self.how = match &charset.entry().3 {
                Utf8 => None,
                Multi(e) => Some(How::Multi(e.new_decoder_without_bom_handling())),
                _ => Some(How::Table(Box::new(charset.table()))),
            };
        }
        match &mut self.how {
            None => bytes,
            Some(How::Table(_)) if bytes.is_ascii() => bytes,
            Some(How::Table(table)) => {
                self.out.clear();
                let mut utf8 = [0; 4];
                for b in bytes {
                    let c = match b.checked_sub(0x80) {
                        None => {
                            self.out.push(*b);
                            continue;
                        }
                        Some(i) => table[usize::from(i)],
                    };
                    if c.is_control() {
                        // An eight-bit control is ESC and a letter. Written so, it means the same to every reader.
                        self.out.extend_from_slice(&[0x1b, b - 0x40]);
                    } else {
                        self.out
                            .extend_from_slice(c.encode_utf8(&mut utf8).as_bytes());
                    }
                }
                &self.out
            }
            Some(How::Multi(decoder)) => {
                let need = decoder
                    .max_utf8_buffer_length(bytes.len())
                    .unwrap_or(bytes.len() * 4);
                if self.out.len() < need {
                    self.out.resize(need, 0);
                }
                let (result, _, n, _) = decoder.decode_to_utf8(bytes, &mut self.out, false);
                debug_assert_eq!(result, CoderResult::InputEmpty);
                // These sets have no eight-bit controls either, but a byte without a letter comes as one.
                let control = |w: &[u8]| w[0] == 0xc2 && w[1] < 0xa0;
                if self.out[..n].windows(2).any(control) {
                    let text = String::from_utf8_lossy(&self.out[..n]);
                    let c1 = |c: char| ('\u{80}'..='\u{9f}').contains(&c);
                    self.out = text.replace(c1, "\u{fffd}").into_bytes();
                    return &self.out;
                }
                &self.out[..n]
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn read(name: &str, chunks: &[&[u8]]) -> String {
        let slot = Arc::new(CharsetSlot::default());
        slot.set(Charset::named(name).expect("known"));
        let mut r = CharsetReader::new(slot);
        let mut all = Vec::new();
        for c in chunks {
            all.extend_from_slice(r.read(c));
        }
        String::from_utf8(all).expect("UTF-8")
    }

    fn sent(name: &str, text: &str) -> Result<Vec<u8>, char> {
        let c = Charset::named(name).expect("known");
        c.encode(Cow::Borrowed(text.as_bytes()))
            .map(Cow::into_owned)
    }

    #[test]
    fn the_same_bytes_are_other_letters_in_every_charset() {
        for (name, bytes, text) in [
            ("iso-8859-1", &b"caf\xe9 \xa4"[..], "café ¤"),
            ("iso-8859-15", b"caf\xe9 \xa4", "café €"),
            ("windows-1252", b"\x80 \x93x\x94 \x9d", "€ “x” \u{fffd}"),
            ("cp437", b"\xc9\xcd\xbb \x81 \xe1", "╔═╗ ü ß"),
            ("cp850", b"\xc9\xcd\xbb \x81 \x9b", "╔═╗ ü ø"),
            ("cp852", b"\xc9\xcd\xbb \xa5", "╔═╗ ą"),
            ("cp866", b"\x8f\xe0\xa8", "При"),
            ("koi8-r", b"\xf0\xd2\xc9", "При"),
            ("windows-1251", b"\xcf\xf0\xe8", "При"),
            ("shift_jis", b"\x8a\xbf\x8e\x9a", "漢字"),
            ("euc-jp", b"\xb4\xc1\xbb\xfa", "漢字"),
            ("gb18030", b"\xba\xba\xd7\xd6", "汉字"),
            ("big5", b"\xba\x7e\xa6\x72", "漢字"),
            ("euc-kr", b"\xc7\xd1", "한"),
        ] {
            assert_eq!(read(name, &[bytes]), text, "{name}");
            // The same when every byte comes alone.
            let single: Vec<&[u8]> = bytes.chunks(1).collect();
            assert_eq!(read(name, &single), text, "{name} byte by byte");
            if !text.contains('\u{fffd}') {
                assert_eq!(sent(name, text).as_deref(), Ok(bytes), "{name} back");
            }
        }
    }

    #[test]
    fn a_character_the_charset_lacks_is_named_instead_of_sent() {
        assert_eq!(sent("iso-8859-1", "10 €"), Err('€'));
        assert_eq!(sent("cp437", "я"), Err('я'));
        assert_eq!(sent("shift_jis", "é"), Err('é'));
        assert_eq!(sent("utf-8", "я").as_deref(), Ok("я".as_bytes()));
        assert_eq!(sent("cp437", "ls -l\r").as_deref(), Ok(&b"ls -l\r"[..]));
        // A mouse report of the old kind is no text.
        let report = &b"\x1b[M \xf0\x21"[..];
        let koi = Charset::named("koi8-r").expect("known");
        assert_eq!(koi.encode(Cow::Borrowed(report)).as_deref(), Ok(report));
        // No charset types a control by its high byte.
        for c in Charset::all().filter(|c| !c.is_utf8()) {
            let csi = c.encode(Cow::Borrowed("\u{9b}31m".as_bytes()));
            // GB18030 has a code of four bytes for it, none of them a control.
            assert!(csi.is_err() || c.name() == "gb18030", "{}", c.name());
        }
    }

    /// Only the ISO charsets have eight-bit controls; elsewhere no single high byte may begin a command.
    #[test]
    fn eight_bit_controls_only_where_the_charset_has_them() {
        assert_eq!(
            read("iso-8859-1", &[b"\x9b31mred\x9b0m"]),
            "\x1b[31mred\x1b[0m"
        );
        // Four bytes of GB18030 can say any character, U+009B too.
        assert_eq!(
            read("gb18030", &[b"\x81\x30\x83\x37", b"31mx"]),
            "\u{fffd}31mx"
        );
        for c in Charset::all().filter(|c| !c.is_utf8() && !c.name().starts_with("iso-")) {
            let high: Vec<u8> = (0x80..=0xff).collect();
            let text = read(c.name(), &[&high]);
            assert!(
                !text.chars().any(char::is_control),
                "{}: {text:?}",
                c.name()
            );
        }
    }

    #[test]
    fn every_table_is_whole_and_every_name_is_found_again() {
        for (name, table) in [("cp437", CP437), ("cp850", CP850), ("cp852", CP852)] {
            assert_eq!(table.chars().count(), 128, "{name}");
        }
        for c in Charset::all() {
            assert_eq!(Charset::named(c.name()), Some(c));
        }
        assert_eq!(Charset::named("UTF-8"), Some(Charset::default()));
        assert_eq!(Charset::named("utf-7"), None);
    }

    #[test]
    fn utf8_is_not_copied_and_a_change_counts_at_once() {
        let slot = Arc::new(CharsetSlot::default());
        let mut r = CharsetReader::new(slot.clone());
        let bytes = "é".as_bytes();
        assert_eq!(r.read(bytes).as_ptr(), bytes.as_ptr());
        slot.set(Charset::named("iso-8859-1").expect("known"));
        assert_eq!(r.read(bytes), "Ã©".as_bytes());
        slot.set(Charset::default());
        assert_eq!(r.read(bytes), bytes);
    }
}
