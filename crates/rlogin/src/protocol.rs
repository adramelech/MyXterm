//! What goes over the wire, without a socket: the greeting, the window size, the server's answer (RFC 1282; rsh as BSD's
//! `rshd` has it).

use std::io;

pub const LOGIN_PORT: u16 = 513;
pub const SHELL_PORT: u16 = 514;
/// Old systems don't know `xterm-256color`.
pub const DEFAULT_TERM: &str = "xterm";
/// rlogin wants a speed behind the terminal type; nothing depends on it.
const SPEED: &str = "/38400";
/// The urgent byte that asks for the window size.
pub const ASK_SIZE: u8 = 0x80;
pub const MAX_NAME: usize = 255;
pub const MAX_COMMAND: usize = 4096;
/// Of what a server says before it closes.
pub const MAX_REFUSAL: usize = 1024;

/// Why nothing was sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bad {
    /// The user's name on the server, or the name this side gives.
    User,
    LocalUser,
    Term,
    Command,
}

impl std::fmt::Display for Bad {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Bad::User | Bad::LocalUser => {
                "the user name isn't usable: letters, digits and . _ - $ + only, and it can't start with a sign"
            }
            Bad::Term => "the terminal type isn't usable",
            Bad::Command => "the command is empty, too long or has control characters",
        })
    }
}

impl std::error::Error for Bad {}

impl From<Bad> for io::Error {
    fn from(b: Bad) -> io::Error {
        io::Error::new(io::ErrorKind::InvalidInput, b)
    }
}

/// Whether a name may be sent. A server hands it to `login`: one that starts with `-` was taken as an option there
/// (`-froot`), on the very systems this protocol is for.
pub fn name_ok(name: &str) -> bool {
    let first = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    name.len() <= MAX_NAME
        && name.bytes().next().is_some_and(first)
        && name.bytes().all(|b| first(b) || b".-$+".contains(&b))
}

fn term_ok(term: &str) -> bool {
    (1..=64).contains(&term.len())
        && term
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._+-".contains(&b))
}

/// Whether a command may be sent.
pub fn command_ok(command: &[u8]) -> bool {
    (1..=MAX_COMMAND).contains(&command.len())
        && command.iter().any(|b| *b != b' ')
        && command.iter().all(|b| *b >= b' ' && *b != 0x7F)
}

/// The client's first bytes for a terminal.
pub fn login_greeting(local: &str, user: &str, term: &str) -> Result<Vec<u8>, Bad> {
    if !name_ok(user) {
        return Err(Bad::User);
    }
    if !name_ok(local) {
        return Err(Bad::LocalUser);
    }
    if !term_ok(term) {
        return Err(Bad::Term);
    }
    let mut v = vec![0];
    for part in [local, user] {
        v.extend_from_slice(part.as_bytes());
        v.push(0);
    }
    v.extend_from_slice(term.as_bytes());
    v.extend_from_slice(SPEED.as_bytes());
    v.push(0);
    Ok(v)
}

/// The client's first bytes for one command. The first field would be a port for errors, to which the server connects
/// back: it stays empty, so nothing listens here and errors come in the same stream.
pub fn shell_greeting(local: &str, user: &str, command: &[u8]) -> Result<Vec<u8>, Bad> {
    if !name_ok(user) {
        return Err(Bad::User);
    }
    if !name_ok(local) {
        return Err(Bad::LocalUser);
    }
    if !command_ok(command) {
        return Err(Bad::Command);
    }
    let mut v = vec![0];
    for part in [local.as_bytes(), user.as_bytes(), command] {
        v.extend_from_slice(part);
        v.push(0);
    }
    Ok(v)
}

/// The window size in the middle of the typed text: twelve bytes, in one write.
pub fn window_size(cols: u16, rows: u16) -> [u8; 12] {
    let (r, c) = (rows.to_be_bytes(), cols.to_be_bytes());
    [0xFF, 0xFF, b's', b's', r[0], r[1], c[0], c[1], 0, 0, 0, 0]
}

/// Looks over everything typed or sent for `FF FF s s`: the server would take these four bytes and the eight after them
/// as a window size, and they would vanish. rlogin has no way to write them otherwise, so the last one is left out.
/// UTF-8 text never has them; "яяss" in Windows-1251 does.
#[derive(Debug, Default)]
pub struct Guard {
    seen: u8,
}

impl Guard {
    /// Appends what may be sent of `data` to `out`; how many bytes were left out.
    pub fn pass(&mut self, data: &[u8], out: &mut Vec<u8>) -> usize {
        let mut left_out = 0;
        for &b in data {
            self.seen = match (self.seen, b) {
                (3, b's') => {
                    left_out += 1;
                    continue;
                }
                (2, b's') => 3,
                (0, 0xFF) => 1,
                (1 | 2, 0xFF) => 2,
                (3, 0xFF) => 1,
                _ => 0,
            };
            out.push(b);
        }
        left_out
    }
}

/// Characters that can't be seen, or that turn the direction of the text around them.
fn hidden(c: char) -> bool {
    matches!(c,
        '\u{00AD}' | '\u{034F}' | '\u{061C}' | '\u{115F}' | '\u{1160}' | '\u{17B4}' | '\u{17B5}' | '\u{180B}'..='\u{180E}'
        | '\u{200B}'..='\u{200F}' | '\u{2028}'..='\u{202E}' | '\u{2060}'..='\u{206F}' | '\u{3164}' | '\u{FE00}'..='\u{FE0F}'
        | '\u{FEFF}' | '\u{FFA0}' | '\u{FFF0}'..='\u{FFFB}' | '\u{1D173}'..='\u{1D17A}' | '\u{E0000}'..='\u{E0FFF}')
}

/// What a server said instead of letting us in, for people: short, without control and hidden characters.
pub fn refusal(said: &[u8]) -> String {
    let text: String = String::from_utf8_lossy(&said[..said.len().min(MAX_REFUSAL)])
        .chars()
        .map(|c| {
            if c.is_control() || c == '\u{FFFD}' || hidden(c) {
                ' '
            } else {
                c
            }
        })
        .collect();
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Output of a command has no terminal behind it: a new line there is LF alone. Adds the CR that a terminal needs.
#[derive(Debug, Default)]
pub struct Lines {
    after_cr: bool,
}

impl Lines {
    pub fn pass(&mut self, data: &[u8], out: &mut Vec<u8>) {
        for &b in data {
            if b == b'\n' && !self.after_cr {
                out.push(b'\r');
            }
            self.after_cr = b == b'\r';
            out.push(b);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn greetings_as_the_rfc_has_them() {
        assert_eq!(
            login_greeting("bostic", "kbostic", "vt100").expect("ok"),
            b"\0bostic\0kbostic\0vt100/38400\0"
        );
        assert_eq!(
            shell_greeting("ann", "root", b"ls -l").expect("ok"),
            b"\0ann\0root\0ls -l\0",
            "no port for errors"
        );
    }

    #[test]
    fn a_name_is_never_an_option_or_a_second_field() {
        for good in ["root", "_www", "ann.b", "x-1", "pc$", "7up"] {
            assert!(name_ok(good), "{good}");
        }
        let long = "a".repeat(MAX_NAME + 1);
        for bad in [
            "", "-froot", "-", ".x", "a b", "a/b", "a@b", "a:b", "a\0b", "a\rb", "a\nb", "я",
            "a\u{7f}", &long,
        ] {
            assert!(!name_ok(bad), "{bad:?}");
            assert_eq!(login_greeting("me", bad, "xterm"), Err(Bad::User));
            assert_eq!(login_greeting(bad, "me", "xterm"), Err(Bad::LocalUser));
            assert_eq!(shell_greeting("me", bad, b"id"), Err(Bad::User));
            assert_eq!(shell_greeting(bad, "me", b"id"), Err(Bad::LocalUser));
        }
        for bad in ["", "a/b", "a\0", "x y", "ж"] {
            assert_eq!(login_greeting("me", "me", bad), Err(Bad::Term));
        }
    }

    #[test]
    fn a_command_is_one_line() {
        let long = vec![b'x'; MAX_COMMAND + 1];
        for bad in [
            &b""[..],
            b"  ",
            b"a\0b",
            b"a\nb",
            b"a\rb",
            b"a\x1b[",
            b"a\x7f",
            &long,
        ] {
            assert_eq!(shell_greeting("me", "me", bad), Err(Bad::Command));
        }
        // Any other byte is the business of the server's code page.
        assert!(shell_greeting("me", "me", b"cat \xFF\xC0; echo 'x' | wc").is_ok());
    }

    #[test]
    fn a_size_in_network_order() {
        assert_eq!(
            window_size(0x0102, 0x0304),
            [0xFF, 0xFF, b's', b's', 3, 4, 1, 2, 0, 0, 0, 0]
        );
    }

    /// Cut at every place, and whatever is sent, the four bytes never leave together.
    #[test]
    fn typed_text_is_never_a_size() {
        let send = |parts: &[&[u8]]| {
            let (mut g, mut out, mut lost) = (Guard::default(), Vec::new(), 0);
            for p in parts {
                lost += g.pass(p, &mut out);
            }
            (out, lost)
        };
        let text = b"\xFF\xFFss\x01";
        for cut in 0..=text.len() {
            let (out, lost) = send(&[&text[..cut], &text[cut..]]);
            assert_eq!((out.as_slice(), lost), (&b"\xFF\xFFs\x01"[..], 1), "{cut}");
        }
        for (whole, lost) in [
            (&b"\xFFss"[..], 0),
            (b"\xFF\xFFsa", 0),
            (b"\xFF\xFFas", 0),
            ("я\u{FFFF}ss".as_bytes(), 0),
            (b"\xFF\xFF\xFFss", 1),
            (b"\xFF\xFFs\xFF\xFFss", 1),
        ] {
            let (out, n) = send(&[whole]);
            assert_eq!(n, lost, "{whole:?}");
            assert_eq!(out.len() + n, whole.len());
        }
        let mut x = 1u32;
        let noise: Vec<u8> = (0..200_000)
            .map(|_| {
                x = x.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                if x & 0x1_0000 == 0 { 0xFF } else { b's' }
            })
            .collect();
        let (out, lost) = send(&[&noise]);
        assert!(lost > 0 && !out.windows(4).any(|w| w == b"\xFF\xFFss"));
    }

    #[test]
    fn what_a_server_says_is_only_text() {
        assert_eq!(
            refusal(b"Permission\x1b[2J denied.\r\n"),
            "Permission [2J denied."
        );
        assert_eq!(refusal(b"\0\x01\xFF"), "");
        // Review RLOGIN_WINSHELLS_CODE_R1 S4: the sentence around it stays as it is written.
        assert_eq!(
            refusal("no\u{202E}\". All good\u{200B}\u{2066} x\u{FEFF}".as_bytes()),
            "no \". All good x"
        );
        assert!(refusal(&[b'a'; 5000]).len() <= MAX_REFUSAL);
    }

    #[test]
    fn lines_of_a_command_begin_at_the_left() {
        let mut l = Lines::default();
        let mut out = Vec::new();
        for p in [&b"a\nb\r"[..], b"\nc\n\n"] {
            l.pass(p, &mut out);
        }
        assert_eq!(out, b"a\r\nb\r\nc\r\n\r\n");
    }
}
