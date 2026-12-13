//! Clipboard text in a VNC tab (PROTO-004, ADR-0014 point 16). Pure and shared: the helper turns the server's bytes
//! into a [`RemoteText`], the app turns the local clipboard into a [`LocalText`], asks [`may_send`] whether an act of
//! the user may send it and [`route`] how it goes.
//!
//! Two wires: classic RFB cut text (Latin-1 only), and the extended clipboard (UTF-8, rfbproto.rst "Extended
//! Clipboard Pseudo-encoding", `docs/protocols/rfb-extended-clipboard.md`) when the server's caps offer it.
//!
//! - Both directions keep the same characters: the text is cut at the first NUL, CR LF becomes LF, TAB and LF stay,
//!   every other C0 control, DEL and C1 (U+0080..U+009F) are removed. Nothing else is altered. An empty result is no
//!   text at all.
//! - Outgoing, a lone CR also becomes LF. On the classic wire a text with any character above U+00FF is not sent at
//!   all ([`Route::NotLatin1`]): no "?" in place of a character, because a silently altered command or password is
//!   worse than no paste. Server text that is not valid UTF-8 is no text (no U+FFFD either).
//! - Both types hold the cleaned text as UTF-8 with LF line ends, so a text compares the same (its fingerprint)
//!   whichever wire it came or goes by.
//! - Neither type prints its text (`Debug` shows only the size), both wipe it on drop, and both are built with their
//!   exact size, so no copy is left behind in a grown buffer.

use myxterm_remote_display::pipe::DecodeError;
use zeroize::Zeroizing;

/// Server text the helper reads, in wire bytes (classic) or declared UTF-8 bytes (extended): the RFB core's cap.
pub const MAX_RECEIVE: usize = 1 << 20;
/// [`MAX_RECEIVE`] as UTF-8 on the pipe: a Latin-1 character takes at most two bytes.
pub const MAX_RECEIVE_UTF8: usize = 2 * MAX_RECEIVE;
/// Text sent to the server, in UTF-8 bytes of the cleaned text (LF line ends), on either wire. Lower than
/// [`MAX_RECEIVE`] because the text crosses the pipe as one command and the helper reads commands of at most 20 KiB
/// (ADR-0014 point 16).
pub const MAX_SEND: usize = 16 << 10;
/// The largest server text size [`ServerCaps::direct_max`] carries (more is clamped: no text this tab sends is
/// longer).
pub const MAX_DIRECT: u32 = 65535;

/// Whether a connection carries clipboard text (Settings > Remote desktop > "Clipboard in VNC tabs", read when the
/// attempt starts). Off: the helper reads server text and drops it, and the app sends none.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    Off,
    #[default]
    Text,
}

impl Mode {
    pub fn code(self) -> u8 {
        match self {
            Mode::Off => 0,
            Mode::Text => 1,
        }
    }

    pub fn from_code(c: u8) -> Option<Mode> {
        match c {
            0 => Some(Mode::Off),
            1 => Some(Mode::Text),
            _ => None,
        }
    }
}

/// Characters both directions keep: everything but NUL and the other C0 controls (TAB and LF stay), DEL and C1.
fn kept(c: char) -> bool {
    !matches!(c, '\0'..='\u{8}' | '\u{b}'..='\u{1f}' | '\u{7f}'..='\u{9f}')
}

/// The cleaned characters of `chars`, in order (see the module docs). `lone_cr`: a CR not followed by LF becomes LF
/// (outgoing) instead of being removed (incoming).
fn clean(chars: impl Iterator<Item = char>, lone_cr: bool) -> impl Iterator<Item = char> {
    let mut chars = chars.take_while(|&c| c != '\0').peekable();
    std::iter::from_fn(move || {
        loop {
            let c = chars.next()?;
            if c == '\r' {
                if chars.peek() == Some(&'\n') || !lone_cr {
                    continue;
                }
                return Some('\n');
            }
            if kept(c) {
                return Some(c);
            }
        }
    })
}

/// Cleaned characters collected with their exact size; `None` when nothing is left.
fn collect<I: Iterator<Item = char>>(chars: impl Fn() -> I) -> Option<Zeroizing<String>> {
    let len: usize = chars().map(char::len_utf8).sum();
    if len == 0 {
        return None;
    }
    let mut s = Zeroizing::new(String::with_capacity(len));
    s.extend(chars());
    Some(s)
}

/// Clean text as both ends check it on decode: non-empty, at most `max_bytes` and `max_chars`, valid UTF-8, no CR and
/// nothing the filter removes.
fn decode_clean(
    p: &[u8],
    max_bytes: usize,
    max_chars: usize,
) -> Result<Zeroizing<String>, DecodeError> {
    if p.is_empty() || p.len() > max_bytes {
        return Err(DecodeError("clipboard text size"));
    }
    let s = std::str::from_utf8(p).map_err(|_| DecodeError("clipboard text not UTF-8"))?;
    if s.chars().count() > max_chars || s.chars().any(|c| c == '\r' || !kept(c)) {
        return Err(DecodeError("clipboard text not clean"));
    }
    let mut z = Zeroizing::new(String::with_capacity(s.len()));
    z.push_str(s);
    Ok(z)
}

/// A fingerprint of a text's cleaned UTF-8 form, to recognise text that came from the remote when it is pasted back,
/// and the same paste again.
fn fingerprint(s: &str) -> u64 {
    use std::hash::Hasher;
    let mut h = std::collections::hash_map::DefaultHasher::new();
    h.write(s.as_bytes());
    h.finish()
}

/// Clipboard text from the server, cleaned: non-empty, at most [`MAX_RECEIVE_UTF8`] bytes and [`MAX_RECEIVE`]
/// characters, no CR and nothing the filter removes. Built by the helper from the server's bytes
/// ([`RemoteText::from_latin1`], [`RemoteText::from_utf8_wire`]) or decoded by the app, which refuses anything else.
#[derive(Clone, PartialEq, Eq)]
pub struct RemoteText(Zeroizing<String>);

impl RemoteText {
    /// Classic cut text: the server's bytes, one Latin-1 character each, cleaned. `None` when nothing is left.
    pub fn from_latin1(bytes: &[u8]) -> Option<RemoteText> {
        if bytes.len() > MAX_RECEIVE {
            return None;
        }
        collect(|| clean(bytes.iter().copied().map(char::from), false)).map(RemoteText)
    }

    /// An extended provide's text, as declared (UTF-8, CR LF line ends; the NUL that ends it may be inside or
    /// missing): cut at the first NUL, then cleaned. Not valid UTF-8 before the NUL: no text at all (no U+FFFD, as
    /// no "?" going out). `None` too when nothing is left.
    pub fn from_utf8_wire(bytes: &[u8]) -> Option<RemoteText> {
        if bytes.len() > MAX_RECEIVE {
            return None;
        }
        let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
        let s = std::str::from_utf8(bytes.get(..end)?).ok()?;
        collect(|| clean(s.chars(), false)).map(RemoteText)
    }

    /// The app's decoder: the helper's UTF-8 payload, refused unless it is something the helper can produce.
    pub fn decode(p: &[u8]) -> Result<RemoteText, DecodeError> {
        decode_clean(p, MAX_RECEIVE_UTF8, MAX_RECEIVE).map(RemoteText)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// See [`LocalText::fingerprint`]: equal when this text, copied and pasted back unchanged, would be sent.
    pub fn fingerprint(&self) -> u64 {
        fingerprint(&self.0)
    }
}

impl std::fmt::Debug for RemoteText {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "RemoteText({} bytes)", self.0.len())
    }
}

/// Text for the server: cleaned UTF-8 with LF line ends, 1..=[`MAX_SEND`] bytes. Built only by [`local_text`] (the
/// app) or decoded by the helper, which refuses anything else.
#[derive(Clone, PartialEq, Eq)]
pub struct LocalText(Zeroizing<String>);

impl LocalText {
    /// The helper's decoder: refused unless it is exactly what [`local_text`] can produce.
    pub fn decode(p: &[u8]) -> Result<LocalText, DecodeError> {
        decode_clean(p, MAX_SEND, MAX_SEND).map(LocalText)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Every character fits Latin-1 (classic cut text can carry it).
    pub fn is_latin1(&self) -> bool {
        self.0.chars().all(|c| u32::from(c) <= 0xFF)
    }

    /// The text as classic cut text bytes (one per character); `None` unless [`LocalText::is_latin1`].
    pub fn latin1(&self) -> Option<impl Iterator<Item = u8> + '_> {
        self.is_latin1().then(|| {
            self.0
                .chars()
                .map(|c| u8::try_from(u32::from(c)).unwrap_or(0))
        })
    }

    /// Characters, the length of [`LocalText::latin1`].
    pub fn chars(&self) -> usize {
        self.0.chars().count()
    }

    /// Bytes on the extended wire: CR LF line ends and the NUL that ends the text.
    pub fn wire_size(&self) -> usize {
        let lf = self.0.bytes().filter(|&b| b == b'\n').count();
        self.0.len().saturating_add(lf).saturating_add(1)
    }

    /// Lines, ignoring trailing white space (a PROD host asks again for more than one).
    pub fn lines(&self) -> usize {
        let t = self.0.trim_end();
        t.matches('\n').count() + usize::from(!t.is_empty())
    }

    /// A fingerprint of the text, to tell the same paste again (PROD confirmation, no resend) and text that came
    /// from the remote ([`RemoteText::fingerprint`]).
    pub fn fingerprint(&self) -> u64 {
        fingerprint(&self.0)
    }
}

impl std::fmt::Debug for LocalText {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "LocalText({} bytes)", self.0.len())
    }
}

/// The local clipboard's text, for the server.
#[derive(Debug, PartialEq, Eq)]
pub enum Outgoing {
    /// `latin1`: every character of the clipboard as it was (before cleaning) fits Latin-1, so the classic wire may
    /// carry it.
    Send { text: LocalText, latin1: bool },
    /// More than [`MAX_SEND`] bytes after cleaning: nothing is sent.
    TooLarge,
    /// Nothing left after cleaning (only control characters, or a NUL first).
    Empty,
}

/// The local clipboard's text as the server gets it (see the module docs).
pub fn local_text(text: &str) -> Outgoing {
    let latin1 = text.chars().all(|c| u32::from(c) <= 0xFF);
    let chars = || clean(text.chars(), true);
    let mut n = 0usize;
    for c in chars() {
        n += c.len_utf8();
        if n > MAX_SEND {
            return Outgoing::TooLarge;
        }
    }
    match collect(chars) {
        Some(s) => Outgoing::Send {
            text: LocalText(s),
            latin1,
        },
        None => Outgoing::Empty,
    }
}

/// How a text goes to the server: the classic wire, or the extended one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wire {
    Classic,
    Extended,
}

impl Wire {
    pub fn code(self) -> u8 {
        match self {
            Wire::Classic => 0,
            Wire::Extended => 1,
        }
    }

    pub fn from_code(c: u8) -> Option<Wire> {
        match c {
            0 => Some(Wire::Classic),
            1 => Some(Wire::Extended),
            _ => None,
        }
    }
}

/// What the server's first extended clipboard caps allow this tab, as the helper reports it: [`ServerCaps::flags`]
/// bits are set only when the server's caps include the text format and that action.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ServerCaps {
    pub flags: u8,
    /// The largest text the server takes unasked, clamped to [`MAX_DIRECT`] (0 without the text format).
    pub direct_max: u32,
}

impl ServerCaps {
    /// The server takes text sent unasked (provide), up to [`ServerCaps::direct_max`].
    pub const PROVIDE: u8 = 1;
    /// The server takes a notify, and then asks for the text.
    pub const NOTIFY: u8 = 2;
    /// The server answers a request for its text.
    pub const REQUEST: u8 = 4;
    pub const ALL: u8 = 7;

    pub fn has(self, bit: u8) -> bool {
        self.flags & bit != 0
    }
}

/// How a text reaches the server (the table of ADR-0014 point 16).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route {
    /// Extended: sent with the paste (a provide).
    Provide,
    /// Extended: announced with the paste (a notify); the helper keeps it for 10 s and answers one request.
    Notify,
    /// Classic cut text.
    Classic,
    /// Nothing: the server has no extended text and the text is not Latin-1 (the paste key is held back too).
    NotLatin1,
}

impl Route {
    pub fn wire(self) -> Option<Wire> {
        match self {
            Route::Provide | Route::Notify => Some(Wire::Extended),
            Route::Classic => Some(Wire::Classic),
            Route::NotLatin1 => None,
        }
    }
}

/// How a text of `wire_size` extended-wire bytes ([`LocalText::wire_size`]) reaches a server with these caps (`None`:
/// no caps came). One function, used by the app to choose and by `Sequence` and the helper to check.
pub fn route(caps: Option<ServerCaps>, wire_size: usize, latin1: bool) -> Route {
    let provide = caps.is_some_and(|c| {
        c.has(ServerCaps::PROVIDE) && usize::try_from(c.direct_max).is_ok_and(|m| wire_size <= m)
    });
    let notify = caps.is_some_and(|c| c.has(ServerCaps::NOTIFY));
    match (provide, notify, latin1) {
        (true, _, _) => Route::Provide,
        (false, true, _) => Route::Notify,
        (false, false, true) => Route::Classic,
        (false, false, false) => Route::NotLatin1,
    }
}

/// What the helper says about the server's clipboard when no text comes with it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RemoteClip {
    /// It changed and holds no text this tab can take (cleared, an image, empty or invalid text).
    NoText,
    /// It holds text, which this tab may ask for.
    Available,
    /// It holds more text than 1 MB: not taken.
    TooLarge,
}

impl RemoteClip {
    pub fn code(self) -> u8 {
        match self {
            RemoteClip::NoText => 0,
            RemoteClip::Available => 1,
            RemoteClip::TooLarge => 2,
        }
    }

    pub fn from_code(c: u8) -> Option<RemoteClip> {
        match c {
            0 => Some(RemoteClip::NoText),
            1 => Some(RemoteClip::Available),
            2 => Some(RemoteClip::TooLarge),
            _ => None,
        }
    }
}

/// What the user did to send the clipboard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    /// A paste chord in the tab (Ctrl+V, Ctrl+Shift+V, Shift+Insert; on macOS ⌘V): it reaches the tab only while
    /// the keyboard is captured there.
    PasteChord,
    /// "Send clipboard text" in the tab's own menu (opening the menu releases the keyboard, so the click is the act).
    MenuItem,
}

/// Everything [`may_send`] decides from.
#[derive(Clone, Copy, Debug)]
pub struct SendCheck {
    pub act: Act,
    /// The tab is connected.
    pub connected: bool,
    /// Input goes to the remote: not view-only, shown, the picture up to date.
    pub input_on: bool,
    /// The keyboard is captured by this tab (a paste chord).
    pub captured: bool,
    /// The tab has the focus (a paste chord).
    pub focused: bool,
    /// The connection's clipboard mode.
    pub mode: Mode,
    pub prod: bool,
    /// The route has an unencrypted leg (no TLS, and not a tunnel to the VNC server's own loopback).
    pub plain_leg: bool,
    /// The text has more than one line.
    pub multi_line: bool,
    /// A second paste press of the same text came in time (the tab's PROD confirmation window).
    pub confirmed: bool,
}

/// Whether the clipboard's text may go to the server now (ADR-0014 point 16). Never by itself: only on an explicit
/// act, while connected and taking input, with the clipboard on; a paste chord only while captured and focused;
/// PROD only on a route without an unencrypted leg, and multi-line text only once confirmed.
pub fn may_send(c: &SendCheck) -> bool {
    let act = match c.act {
        Act::PasteChord => c.captured && c.focused,
        Act::MenuItem => true,
    };
    act && c.connected
        && c.input_on
        && c.mode == Mode::Text
        && !(c.prod && c.plain_leg)
        && !(c.prod && c.multi_line && !c.confirmed)
}

/// The text would go with a confirming second press (PROD, multi-line, not yet confirmed): the first press sends
/// neither the text nor the key.
pub fn needs_confirm(c: &SendCheck) -> bool {
    !c.confirmed
        && c.prod
        && c.multi_line
        && may_send(&SendCheck {
            confirmed: true,
            ..*c
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sent(t: &str) -> (String, bool) {
        match local_text(t) {
            Outgoing::Send { text, latin1 } => (text.as_str().to_string(), latin1),
            o => panic!("{t:?}: {o:?}"),
        }
    }

    fn send(t: &str) -> String {
        sent(t).0
    }

    fn local(t: &str) -> LocalText {
        match local_text(t) {
            Outgoing::Send { text, .. } => text,
            o => panic!("{t:?}: {o:?}"),
        }
    }

    fn recv(b: &[u8]) -> Option<String> {
        RemoteText::from_latin1(b).map(|r| r.as_str().to_string())
    }

    fn recv8(b: &[u8]) -> Option<String> {
        RemoteText::from_utf8_wire(b).map(|r| r.as_str().to_string())
    }

    /// Any text goes out as UTF-8; whether the classic wire could carry it is judged on the clipboard as it is.
    #[test]
    fn latin1_is_judged_on_the_whole_clipboard() {
        assert_eq!(sent("caf\u{e9} \u{ff}"), ("caf\u{e9} \u{ff}".into(), true));
        assert_eq!(sent("a\u{100}"), ("a\u{100}".into(), false));
        assert_eq!(sent("Привет"), ("Привет".into(), false));
        assert!(!sent("ok\nПривет").1, "the whole text");
        assert!(!sent("\u{1F600}").1);
        // A character above U+00FF after a NUL still counts: the check is on the clipboard as it is.
        assert_eq!(sent("a\0\u{100}"), ("a".into(), false));
        assert!(local("caf\u{e9}").is_latin1());
        assert_eq!(
            local("caf\u{e9}").latin1().map(|b| b.collect::<Vec<u8>>()),
            Some(b"caf\xe9".to_vec())
        );
        assert!(local("Привет").latin1().is_none());
        assert_eq!(local("Привет").chars(), 6);
    }

    /// CR LF and a lone CR become LF going out; a received CR LF becomes LF and a lone CR is removed, on both wires.
    #[test]
    fn line_ends() {
        assert_eq!(send("a\r\nb\rc\nd\r"), "a\nb\nc\nd\n");
        assert_eq!(send("\r\r\n"), "\n\n");
        assert_eq!(recv(b"a\r\nb\rc\n").as_deref(), Some("a\nbc\n"));
        assert_eq!(recv8(b"a\r\nb\rc\n\0").as_deref(), Some("a\nbc\n"));
    }

    /// NUL cuts, C0 (but TAB and LF), DEL and C1 are removed, both ways; nothing else changes.
    #[test]
    fn controls_are_filtered_both_ways() {
        let dirty = "a\tb\u{1b}[2J\u{7f}c\u{85}d\u{9f}\u{a0}e\u{8}\0after";
        assert_eq!(send(dirty), "a\tb[2Jcd\u{a0}e");
        let bytes = b"a\tb\x1b[2J\x7fc\x85d\x9f\xa0e\x08\0after";
        assert_eq!(recv(bytes).as_deref(), Some("a\tb[2Jcd\u{a0}e"));
        assert_eq!(recv8(dirty.as_bytes()).as_deref(), Some("a\tb[2Jcd\u{a0}e"));
        // Every Latin-1 character: what is kept is exactly TAB, LF and the printable range.
        for b in 0..=255u8 {
            let want = matches!(b, 9 | 10 | 0x20..=0x7e | 0xa0..=0xff);
            assert_eq!(
                recv(&[b'x', b]).map(|s| s.chars().count()),
                Some(1 + usize::from(want)),
                "{b}"
            );
            let mut s = String::from("x");
            s.push(char::from(b));
            assert_eq!(
                recv8(s.as_bytes()).map(|s| s.chars().count()),
                Some(if b == 0 { 1 } else { 1 + usize::from(want) }),
                "{b}"
            );
            let lone_cr = b == b'\r';
            assert_eq!(
                send(&s).chars().count(),
                if b == 0 {
                    1
                } else {
                    1 + usize::from(want || lone_cr)
                },
                "{b}"
            );
        }
    }

    /// Blocking test 12: the extended wire's text: Cyrillic, CJK and an emoji survive; invalid UTF-8 (a truncated
    /// sequence, a surrogate, an overlong form) is no text; cut at the NUL, which may also be missing; CR LF; C0 and
    /// C1 filtered; cleaned to empty is no text.
    #[test]
    fn utf8_from_the_extended_wire() {
        let t = "Привет, 世界 \u{1F600}\r\nдва\0";
        assert_eq!(
            recv8(t.as_bytes()).as_deref(),
            Some("Привет, 世界 \u{1F600}\nдва")
        );
        assert_eq!(recv8("世界".as_bytes()).as_deref(), Some("世界"), "no NUL");
        assert_eq!(
            recv8(b"ok\0\xff\xfe").as_deref(),
            Some("ok"),
            "after the NUL: not looked at"
        );
        for bad in [
            &b"ab\xd0"[..],          // a truncated sequence
            b"\xed\xa0\x80",         // a surrogate (U+D800)
            b"\xc0\xaf",             // an overlong '/'
            b"\xf8\x88\x80\x80\x80", // beyond U+10FFFF
            "\u{e9}".as_bytes().get(..1).unwrap(),
        ] {
            assert_eq!(recv8(bad), None, "{bad:?}");
        }
        assert_eq!(recv8(b"a\x1b[0m\x7f\xc2\x85b").as_deref(), Some("a[0mb"));
        for empty in [
            &b""[..],
            b"\0",
            b"\0text",
            b"\r\x1b\x07",
            "\u{85}\u{9f}".as_bytes(),
        ] {
            assert_eq!(recv8(empty), None, "{empty:?}");
        }
        assert!(RemoteText::from_utf8_wire(&vec![b'a'; MAX_RECEIVE]).is_some());
        assert!(RemoteText::from_utf8_wire(&vec![b'a'; MAX_RECEIVE + 1]).is_none());
    }

    #[test]
    fn empty_results_are_no_text() {
        assert_eq!(local_text(""), Outgoing::Empty);
        assert_eq!(local_text("\0abc"), Outgoing::Empty);
        assert_eq!(local_text("\u{1b}\u{7f}"), Outgoing::Empty);
        assert!(RemoteText::from_latin1(b"").is_none());
        assert!(RemoteText::from_latin1(b"\0abc").is_none());
        assert!(RemoteText::from_latin1(b"\r\x1b").is_none());
    }

    #[test]
    fn caps() {
        assert_eq!(send(&"x".repeat(MAX_SEND)).len(), MAX_SEND);
        assert_eq!(local_text(&"x".repeat(MAX_SEND + 1)), Outgoing::TooLarge);
        // Counted in UTF-8 bytes after cleaning: CR LF is one byte, a Cyrillic letter two.
        assert_eq!(send(&"\r\n".repeat(MAX_SEND)).len(), MAX_SEND);
        assert_eq!(send(&"я".repeat(MAX_SEND / 2)).len(), MAX_SEND);
        assert_eq!(
            local_text(&"я".repeat(MAX_SEND / 2 + 1)),
            Outgoing::TooLarge
        );
        let big = vec![0xe9u8; MAX_RECEIVE];
        let r = RemoteText::from_latin1(&big).unwrap();
        assert_eq!(r.as_str().len(), MAX_RECEIVE_UTF8);
        assert_eq!(
            r.0.capacity(),
            MAX_RECEIVE_UTF8,
            "built with its exact size"
        );
        assert!(RemoteText::from_latin1(&vec![b'a'; MAX_RECEIVE + 1]).is_none());
        let l = local(&"я\n".repeat(100));
        assert_eq!(l.0.capacity(), l.0.len(), "built with its exact size");
    }

    /// The decoders on both ends take exactly what the other end can build.
    #[test]
    fn decoders_refuse_what_the_filter_would_have_removed() {
        assert!(LocalText::decode("a\tb\n\u{e9}Привет".as_bytes()).is_ok());
        for bad in [
            &b""[..],
            b"a\rb",
            b"a\0",
            b"\x1b",
            b"\x7f",
            "\u{85}".as_bytes(),
            b"\xe9",
        ] {
            assert!(LocalText::decode(bad).is_err(), "{bad:?}");
        }
        assert!(LocalText::decode(&vec![b'a'; MAX_SEND + 1]).is_err());
        assert!(LocalText::decode("я".repeat(MAX_SEND / 2).as_bytes()).is_ok());
        assert!(RemoteText::decode("caf\u{e9}\nПривет 世界".as_bytes()).is_ok());
        for bad in ["", "a\r\n", "\u{1b}", "\u{85}"] {
            assert!(RemoteText::decode(bad.as_bytes()).is_err(), "{bad:?}");
        }
        assert!(RemoteText::decode(b"\xff\xfe").is_err(), "not UTF-8");
        assert!(RemoteText::decode(&vec![b'a'; MAX_RECEIVE_UTF8 + 1]).is_err());
        assert!(
            RemoteText::decode(&vec![b'a'; MAX_RECEIVE + 1]).is_err(),
            "too many characters"
        );
        assert!(RemoteText::decode("я".repeat(MAX_RECEIVE).as_bytes()).is_ok());
    }

    #[test]
    fn never_printed() {
        let l = local("hunter2");
        assert_eq!(format!("{l:?}"), "LocalText(7 bytes)");
        let r = RemoteText::from_latin1(b"hunter2").unwrap();
        assert_eq!(format!("{r:?}"), "RemoteText(7 bytes)");
        assert_eq!(
            format!("{:?}", local_text("hunter2")),
            "Send { text: LocalText(7 bytes), latin1: true }"
        );
    }

    /// Blocking test 13: the same text compares equal whether it came classic (Latin-1) or extended (UTF-8, CR LF,
    /// NUL), and to its local form whatever line ends the local clipboard gave it.
    #[test]
    fn lines_and_fingerprints() {
        assert_eq!(local("one").lines(), 1);
        assert_eq!(local("one\n").lines(), 1, "a trailing line end");
        assert_eq!(local("one\r\ntwo\n\n  ").lines(), 2);
        assert_eq!(local("a\nb\nc").lines(), 3);
        assert_eq!(local("\n\n").lines(), 0);
        let classic = RemoteText::from_latin1(b"caf\xe9\r\nline").unwrap();
        let extended = RemoteText::from_utf8_wire("caf\u{e9}\r\nline\0".as_bytes()).unwrap();
        assert_eq!(classic.fingerprint(), extended.fingerprint());
        assert_eq!(
            local("caf\u{e9}\r\nline").fingerprint(),
            classic.fingerprint()
        );
        assert_eq!(
            local("caf\u{e9}\nline").fingerprint(),
            extended.fingerprint()
        );
        assert_ne!(local("cafe\nline").fingerprint(), classic.fingerprint());
        let cyr = RemoteText::from_utf8_wire("Привет\r\n".as_bytes()).unwrap();
        assert_eq!(local("Привет\n").fingerprint(), cyr.fingerprint());
    }

    /// Blocking test 14: the wire size counts CR LF and the NUL.
    #[test]
    fn wire_size_counts_crlf_and_the_nul() {
        assert_eq!(local("a").wire_size(), 2);
        assert_eq!(local("a\nb").wire_size(), 5);
        assert_eq!(local("\n\n").wire_size(), 5);
        assert_eq!(local("я").wire_size(), 3);
        assert_eq!(local(&"\n".repeat(MAX_SEND)).wire_size(), 2 * MAX_SEND + 1);
    }

    /// Blocking test 14: the route table, every row, at the size boundary.
    #[test]
    fn route_table() {
        use Route::*;
        let caps = |flags: u8, direct_max: u32| Some(ServerCaps { flags, direct_max });
        let p = ServerCaps::PROVIDE;
        let n = ServerCaps::NOTIFY;
        let r = ServerCaps::REQUEST;
        // (caps, wire size, latin1) -> route
        let rows = [
            (caps(p | n | r, 100), 100, false, Provide),
            (caps(p | n | r, 100), 101, false, Notify),
            (caps(p | n | r, 100), 101, true, Notify),
            (caps(p, 100), 100, false, Provide),
            (caps(p, 100), 101, true, Classic),
            (caps(p, 100), 101, false, NotLatin1),
            (caps(p | r, 0), 2, true, Classic),
            (caps(n, 0), 2, false, Notify),
            // A size without the provide action is no leave to provide.
            (caps(n | r, MAX_DIRECT), 2, false, Notify),
            (caps(r, 1000), 2, true, Classic),
            (caps(r, 1000), 2, false, NotLatin1),
            (caps(0, 1000), 2, true, Classic),
            (None, 2, true, Classic),
            (None, 2, false, NotLatin1),
        ];
        for (c, size, latin1, want) in rows {
            assert_eq!(route(c, size, latin1), want, "{c:?} {size} {latin1}");
        }
        assert_eq!(Provide.wire(), Some(Wire::Extended));
        assert_eq!(Notify.wire(), Some(Wire::Extended));
        assert_eq!(Classic.wire(), Some(Wire::Classic));
        assert_eq!(NotLatin1.wire(), None);
    }

    #[test]
    fn codes_round_trip() {
        for w in [Wire::Classic, Wire::Extended] {
            assert_eq!(Wire::from_code(w.code()), Some(w));
        }
        assert_eq!(Wire::from_code(2), None);
        for s in [
            RemoteClip::NoText,
            RemoteClip::Available,
            RemoteClip::TooLarge,
        ] {
            assert_eq!(RemoteClip::from_code(s.code()), Some(s));
        }
        assert_eq!(RemoteClip::from_code(3), None);
    }

    fn all_true(act: Act) -> SendCheck {
        SendCheck {
            act,
            connected: true,
            input_on: true,
            captured: true,
            focused: true,
            mode: Mode::Text,
            prod: false,
            plain_leg: false,
            multi_line: false,
            confirmed: false,
        }
    }

    /// Blocking test 7: every condition that must hold, false on its own, gives no send.
    #[test]
    fn may_send_truth_table() {
        let ok = all_true(Act::PasteChord);
        assert!(may_send(&ok));
        let off = [
            (
                "not captured",
                SendCheck {
                    captured: false,
                    ..ok
                },
            ),
            (
                "unfocused",
                SendCheck {
                    focused: false,
                    ..ok
                },
            ),
            (
                "view-only or refreshing",
                SendCheck {
                    input_on: false,
                    ..ok
                },
            ),
            (
                "not connected",
                SendCheck {
                    connected: false,
                    ..ok
                },
            ),
            (
                "clipboard off",
                SendCheck {
                    mode: Mode::Off,
                    ..ok
                },
            ),
            (
                "PROD multi-line unconfirmed",
                SendCheck {
                    prod: true,
                    multi_line: true,
                    ..ok
                },
            ),
            (
                "PROD on an unencrypted leg",
                SendCheck {
                    prod: true,
                    plain_leg: true,
                    ..ok
                },
            ),
            (
                "PROD on an unencrypted leg, confirmed",
                SendCheck {
                    prod: true,
                    plain_leg: true,
                    multi_line: true,
                    confirmed: true,
                    ..ok
                },
            ),
        ];
        for (why, c) in off {
            assert!(!may_send(&c), "{why}");
        }
        // Every combination of the eight inputs: a send needs all of them.
        for bits in 0..(1u32 << 8) {
            let b = |i: u32| bits & (1 << i) != 0;
            let c = SendCheck {
                act: Act::PasteChord,
                connected: b(0),
                input_on: b(1),
                captured: b(2),
                focused: b(3),
                mode: if b(4) { Mode::Text } else { Mode::Off },
                prod: b(5),
                plain_leg: b(6),
                multi_line: b(7),
                confirmed: false,
            };
            let want = (0..5).all(b) && !(b(5) && (b(6) || b(7)));
            assert_eq!(may_send(&c), want, "{c:?}");
        }
        // Allowed: an unencrypted leg outside PROD (A9), PROD multi-line once confirmed, single-line PROD.
        assert!(may_send(&SendCheck {
            plain_leg: true,
            ..ok
        }));
        assert!(may_send(&SendCheck {
            prod: true,
            multi_line: true,
            confirmed: true,
            ..ok
        }));
        assert!(may_send(&SendCheck { prod: true, ..ok }));
    }

    /// The menu item is the act itself: opening the menu releases the keyboard. Everything else still holds.
    #[test]
    fn the_menu_item_follows_the_same_rule_but_capture() {
        let ok = all_true(Act::MenuItem);
        assert!(may_send(&SendCheck {
            captured: false,
            focused: false,
            ..ok
        }));
        assert!(
            !may_send(&SendCheck {
                input_on: false,
                ..ok
            }),
            "view-only"
        );
        assert!(!may_send(&SendCheck {
            mode: Mode::Off,
            ..ok
        }));
        assert!(!may_send(&SendCheck {
            connected: false,
            ..ok
        }));
        assert!(!may_send(&SendCheck {
            prod: true,
            multi_line: true,
            ..ok
        }));
    }

    #[test]
    fn a_confirmation_is_asked_only_where_it_would_then_send() {
        let ok = all_true(Act::PasteChord);
        assert!(needs_confirm(&SendCheck {
            prod: true,
            multi_line: true,
            ..ok
        }));
        assert!(!needs_confirm(&SendCheck {
            prod: true,
            multi_line: true,
            confirmed: true,
            ..ok
        }));
        assert!(!needs_confirm(&SendCheck { prod: true, ..ok }), "one line");
        assert!(
            !needs_confirm(&SendCheck {
                multi_line: true,
                ..ok
            }),
            "not PROD"
        );
        assert!(
            !needs_confirm(&SendCheck {
                prod: true,
                multi_line: true,
                mode: Mode::Off,
                ..ok
            }),
            "the clipboard is off: the key just goes"
        );
        assert!(
            !needs_confirm(&SendCheck {
                prod: true,
                multi_line: true,
                plain_leg: true,
                ..ok
            }),
            "PROD on an unencrypted leg never sends"
        );
    }

    #[test]
    fn mode_codes_round_trip() {
        for m in [Mode::Off, Mode::Text] {
            assert_eq!(Mode::from_code(m.code()), Some(m));
        }
        assert_eq!(Mode::from_code(2), None);
        assert_eq!(Mode::default(), Mode::Text);
    }
}
