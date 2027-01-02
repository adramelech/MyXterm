//! Bytes to text and back, without a loss either way.

use crate::Refused;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Encoding {
    Utf8,
    /// With the mark in front that some Windows programs write.
    Utf8Mark,
    /// With bytes in it that aren't: each is a character of its own here (see `NONE`) and goes back as it was.
    Utf8Broken,
    Utf16Le,
    Utf16Be,
    /// One of the older ones. Windows-1252 unless somebody chose: every byte has its own character there.
    Old(&'static encoding_rs::Encoding),
}

/// The older encodings that a file can be read as, for a list: Western, Central European, Cyrillic, Greek, Turkish, Baltic,
/// Hebrew, Arabic, Thai, Vietnamese, Japanese, Chinese, Korean.
pub static OLD: [&encoding_rs::Encoding; 21] = [
    encoding_rs::WINDOWS_1252,
    encoding_rs::ISO_8859_15,
    encoding_rs::WINDOWS_1250,
    encoding_rs::ISO_8859_2,
    encoding_rs::WINDOWS_1251,
    encoding_rs::KOI8_R,
    encoding_rs::KOI8_U,
    encoding_rs::IBM866,
    encoding_rs::ISO_8859_5,
    encoding_rs::WINDOWS_1253,
    encoding_rs::WINDOWS_1254,
    encoding_rs::WINDOWS_1257,
    encoding_rs::WINDOWS_1255,
    encoding_rs::WINDOWS_1256,
    encoding_rs::WINDOWS_874,
    encoding_rs::WINDOWS_1258,
    encoding_rs::SHIFT_JIS,
    encoding_rs::EUC_JP,
    encoding_rs::GB18030,
    encoding_rs::BIG5,
    encoding_rs::EUC_KR,
];

impl Encoding {
    /// What a file that isn't UTF-8 is read as.
    pub fn western() -> Encoding {
        Encoding::Old(encoding_rs::WINDOWS_1252)
    }

    /// Its name, the same in every language.
    pub fn name(self) -> &'static str {
        match self {
            Encoding::Utf8 | Encoding::Utf8Broken => "UTF-8",
            Encoding::Utf8Mark => "UTF-8 BOM",
            Encoding::Utf16Le | Encoding::Utf16Be => "UTF-16",
            Encoding::Old(e) => e.name(),
        }
    }

    /// Its name in a draft: each has one of its own.
    pub(crate) fn id(self) -> &'static str {
        match self {
            Encoding::Utf8Broken => "UTF-8 with other bytes",
            Encoding::Utf16Le => "UTF-16LE",
            Encoding::Utf16Be => "UTF-16BE",
            e => e.name(),
        }
    }

    pub(crate) fn by_id(id: &str) -> Option<Encoding> {
        use Encoding::{Old, Utf8, Utf8Broken, Utf8Mark, Utf16Be, Utf16Le};
        ([Utf8, Utf8Mark, Utf8Broken, Utf16Le, Utf16Be].into_iter())
            .chain(OLD.iter().map(|e| Old(e)))
            .find(|e| e.id() == id)
    }
}

/// A byte that a one-byte encoding has no character for is this and its number (a private character, as in the WHATWG's
/// x-user-defined), so that it goes back as it was.
const NONE: u32 = 0xf700;

/// The byte that `c` stands for, if it is one of those.
pub(crate) fn raw_byte(c: char) -> Option<u8> {
    u32::from(c)
        .checked_sub(NONE)
        .and_then(|b| u8::try_from(b).ok())
        .filter(|b| *b >= 0x80)
}

/// `data` as UTF-8 with every wrong byte as a character of its own. So are the three bytes of a real character that means
/// such a byte here. Also how many longer characters and how many wrong bytes there are.
fn from_broken(data: &[u8]) -> (String, usize, usize) {
    let raw = |b: &u8| char::from_u32(NONE + u32::from(*b)).unwrap_or('\u{fffd}');
    let mut text = String::with_capacity(data.len() + 64);
    let (mut long, mut wrong) = (0, 0);
    for piece in data.utf8_chunks() {
        for c in piece.valid().chars() {
            if raw_byte(c).is_some() {
                text.extend(c.encode_utf8(&mut [0; 4]).as_bytes().iter().map(raw));
                continue;
            }
            long += usize::from(!c.is_ascii());
            text.push(c);
        }
        wrong += piece.invalid().len();
        text.extend(piece.invalid().iter().map(raw));
    }
    (text, long, wrong)
}

fn to_broken(text: &str, out: &mut Vec<u8>) {
    for c in text.chars() {
        match raw_byte(c) {
            Some(b) => out.push(b),
            None => out.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes()),
        }
    }
}

fn from_old(e: &'static encoding_rs::Encoding, data: &[u8]) -> Result<String, Refused> {
    if !e.is_single_byte() {
        let text = e
            .decode_without_bom_handling_and_without_replacement(data)
            .ok_or(Refused::NotInEncoding)?;
        // Some characters have two codes; the other one would come back.
        return match e.encode(&text) {
            (again, _, false) if *again == *data => Ok(text.into_owned()),
            _ => Err(Refused::NotInEncoding),
        };
    }
    let mut table = ['\0'; 256];
    for (ch, b) in table.iter_mut().zip(0..=255u8) {
        let one = [b];
        let text = e.decode_without_bom_handling_and_without_replacement(&one);
        *ch = (text.and_then(|t| t.chars().next()))
            .or(char::from_u32(NONE + u32::from(b)))
            .unwrap_or('\u{fffd}');
    }
    Ok(data.iter().map(|b| table[usize::from(*b)]).collect())
}

fn to_old(e: &'static encoding_rs::Encoding, text: &str, out: &mut Vec<u8>) -> Result<(), char> {
    let (all, _, missing) = e.encode(text);
    if !missing {
        out.extend_from_slice(&all);
        return Ok(());
    }
    for c in text.chars() {
        let mut room = [0; 4];
        let (bytes, _, missing) = e.encode(c.encode_utf8(&mut room));
        if !missing {
            out.extend_from_slice(&bytes);
            continue;
        }
        let kept = u32::from(c)
            .checked_sub(NONE)
            .and_then(|b| u8::try_from(b).ok());
        match kept.filter(|_| e.is_single_byte()) {
            Some(b) => out.push(b),
            None => return Err(c),
        }
    }
    Ok(())
}

/// Controls that a text file doesn't have.
fn odd(c: char) -> bool {
    c.is_control() && !matches!(c, '\t' | '\n' | '\r' | '\u{1b}' | '\u{c}' | '\u{8}')
}

fn utf16(rest: &[u8], read: fn([u8; 2]) -> u16) -> Result<String, Refused> {
    let (pairs, more) = rest.as_chunks::<2>();
    let text: Result<String, _> = char::decode_utf16(pairs.iter().map(|b| read(*b))).collect();
    match text {
        Ok(t) if more.is_empty() && !t.contains('\0') => Ok(t),
        _ => Err(Refused::NotText),
    }
}

pub(crate) fn decode(data: &[u8]) -> Result<(String, Encoding), Refused> {
    match data {
        [0xff, 0xfe, rest @ ..] => {
            return utf16(rest, u16::from_le_bytes).map(|t| (t, Encoding::Utf16Le));
        }
        [0xfe, 0xff, rest @ ..] => {
            return utf16(rest, u16::from_be_bytes).map(|t| (t, Encoding::Utf16Be));
        }
        _ => {}
    }
    if data.contains(&0) {
        return Err(Refused::NotText);
    }
    let (rest, plain) = match data.strip_prefix(b"\xef\xbb\xbf") {
        Some(r) => (r, Encoding::Utf8Mark),
        None => (data, Encoding::Utf8),
    };
    let (text, encoding) = match std::str::from_utf8(rest) {
        Ok(t) => (t.to_owned(), plain),
        Err(_) => match from_broken(data) {
            // More real characters than wrong bytes: they are UTF-8 by no chance.
            (text, long, wrong) if long > wrong => (text, Encoding::Utf8Broken),
            // The mark, if there is one, is three characters then, and goes back as three bytes.
            _ => (
                from_old(encoding_rs::WINDOWS_1252, data)?,
                Encoding::western(),
            ),
        },
    };
    // Compressed or encrypted data rarely has no zero byte, but it is full of these.
    if is_noise(&text) {
        return Err(Refused::NotText);
    }
    Ok((text, encoding))
}

fn is_noise(text: &str) -> bool {
    let (mut strange, mut all) = (0, 0);
    for c in text.chars().take(4096) {
        all += 1;
        strange += usize::from(odd(c));
    }
    strange * 20 > all
}

/// The text of `data` in the encoding somebody chose.
pub(crate) fn decode_as(data: &[u8], as_: Encoding) -> Result<String, Refused> {
    let rest = data.strip_prefix(mark(as_)).ok_or(Refused::NotInEncoding)?;
    match as_ {
        Encoding::Utf8 | Encoding::Utf8Mark => {
            (std::str::from_utf8(rest).map(str::to_owned)).map_err(|_| Refused::NotInEncoding)
        }
        Encoding::Utf8Broken if rest.contains(&0) => Err(Refused::NotText),
        Encoding::Utf8Broken => Ok(from_broken(rest).0),
        Encoding::Utf16Le => utf16(rest, u16::from_le_bytes),
        Encoding::Utf16Be => utf16(rest, u16::from_be_bytes),
        Encoding::Old(e) => from_old(e, rest),
    }
}

/// The text of a part of a file, only to be looked at: what isn't in the encoding is a sign.
pub(crate) fn decode_part(data: &[u8], as_: Encoding) -> String {
    let wide = |read: fn([u8; 2]) -> u16| {
        let (pairs, _) = data.as_chunks::<2>();
        char::decode_utf16(pairs.iter().map(|b| read(*b)))
            .map(|c| c.unwrap_or('\u{fffd}'))
            .collect()
    };
    match as_ {
        Encoding::Utf8 | Encoding::Utf8Mark | Encoding::Utf8Broken => {
            String::from_utf8_lossy(data).into_owned()
        }
        Encoding::Utf16Le => wide(u16::from_le_bytes),
        Encoding::Utf16Be => wide(u16::from_be_bytes),
        Encoding::Old(e) => e.decode_without_bom_handling(data).0.into_owned(),
    }
}

/// Appends `text`; a character that the encoding doesn't have is the error.
pub(crate) fn encode(text: &str, as_: Encoding, out: &mut Vec<u8>) -> Result<(), char> {
    match as_ {
        Encoding::Utf8 | Encoding::Utf8Mark => out.extend_from_slice(text.as_bytes()),
        Encoding::Utf8Broken => to_broken(text, out),
        Encoding::Utf16Le => out.extend(text.encode_utf16().flat_map(u16::to_le_bytes)),
        Encoding::Utf16Be => out.extend(text.encode_utf16().flat_map(u16::to_be_bytes)),
        Encoding::Old(e) => return to_old(e, text, out),
    }
    Ok(())
}

pub(crate) fn mark(as_: Encoding) -> &'static [u8] {
    match as_ {
        Encoding::Utf8Mark => b"\xef\xbb\xbf",
        Encoding::Utf16Le => b"\xff\xfe",
        Encoding::Utf16Be => b"\xfe\xff",
        Encoding::Utf8 | Encoding::Utf8Broken | Encoding::Old(_) => b"",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every byte goes back as it was, also one that the encoding has no character for.
    #[test]
    fn every_byte_goes_back_in_every_one_byte_encoding() {
        let all: Vec<u8> = (0..=255).collect();
        for e in OLD.iter().filter(|e| e.is_single_byte()) {
            let text = decode_as(&all, Encoding::Old(e)).expect("a text");
            assert_eq!(text.chars().count(), 256, "{}", e.name());
            let mut back = Vec::new();
            encode(&text, Encoding::Old(e), &mut back).expect("all there");
            assert_eq!(back, all, "{}", e.name());
            // And one by one, as in a line that is put together again.
            for c in text.chars() {
                encode(&c.to_string(), Encoding::Old(e), &mut Vec::new()).expect("there");
            }
        }
    }

    /// Two characters and one byte that is none: still UTF-8, and all of it goes back. So does a private character that means
    /// a byte here.
    #[test]
    fn a_wrong_byte_in_utf8_stays_what_it_is() {
        let data = b"\xef\xbb\xbf# \xd0\x9f\xd1\x80\xff\xef\x9f\xbf\xe2\x82\n";
        let (text, e) = decode(data).expect("a text");
        assert_eq!(e, Encoding::western(), "as many wrong ones as right ones");
        assert_eq!(text.chars().count(), data.len());
        let data = [&data[..], "привет".as_bytes()].concat();
        let (text, e) = decode(&data).expect("a text");
        assert_eq!(e, Encoding::Utf8Broken);
        assert!(text.contains("Пр\u{f7ff}\u{f7ef}\u{f79f}\u{f7bf}\u{f7e2}\u{f782}\n"));
        let mut back = Vec::new();
        encode(&text, e, &mut back).expect("all there");
        assert_eq!(back, data);
        // A Western text: hardly two of its letters look like one of UTF-8.
        assert_eq!(
            decode(b"caf\xe9 \xc3\xa9t\xe9").expect("a text").1,
            Encoding::western()
        );
        assert_eq!(
            decode_as(b"a\xff", Encoding::Utf8Broken).as_deref(),
            Ok("a\u{f7ff}")
        );
    }

    #[test]
    fn a_chosen_encoding_is_taken_or_refused_whole() {
        let old = |e| Encoding::Old(e);
        let cyrillic = b"\xcf\xf0\xe8\xe2\xe5\xf2";
        assert_eq!(
            decode_as(cyrillic, old(encoding_rs::WINDOWS_1251)).as_deref(),
            Ok("Привет")
        );
        assert_eq!(
            decode_as(b"\x8f\xe0\xa8\xa2\xa5\xe2", old(encoding_rs::IBM866)).as_deref(),
            Ok("Привет")
        );
        assert_eq!(
            decode_as(b"\x93\xfa\x96\x7b", old(encoding_rs::SHIFT_JIS)).as_deref(),
            Ok("日本")
        );
        // Not in it, or with a code that would come back as another one.
        for data in [&b"\xff\xff"[..], b"\x93", b"\x87\x90"] {
            assert_eq!(
                decode_as(data, old(encoding_rs::SHIFT_JIS)),
                Err(Refused::NotInEncoding),
                "{data:x?}"
            );
        }
        assert_eq!(
            decode_as(b"\xff", Encoding::Utf8),
            Err(Refused::NotInEncoding)
        );
        let mut out = Vec::new();
        assert_eq!(
            encode("a\u{65e5}", old(encoding_rs::WINDOWS_1251), &mut out),
            Err('\u{65e5}')
        );
    }
}
