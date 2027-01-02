//! Starting mosh-server over SSH: the command line, and what its answer means (W 8). Text in, text out; the connection
//! is the caller's.
//!
//! Security: nothing the user or the host wrote becomes part of the script. The program's path is one quoted
//! argument. The key is in the answer: nothing here prints it, and [`shown`] cuts its line out of what a person sees.

#![deny(clippy::indexing_slicing, clippy::arithmetic_side_effects)]

use crate::key::SessionKey;
use std::fmt;
use zeroize::Zeroizing;

/// Most bytes of the answer worth reading.
pub const MAX_ANSWER: usize = 64 * 1024;
pub const PROGRAM: &str = "mosh-server";
/// What stands before the port and the key.
const CONNECT: &str = "MOSH CONNECT";

/// UDP ports the server may take.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ports {
    first: u16,
    last: u16,
}

impl Default for Ports {
    fn default() -> Self {
        Ports {
            first: 60_000,
            last: 61_000,
        }
    }
}

impl Ports {
    /// "60001" or "60000-61000"; from 1024, the first not above the last.
    pub fn parse(text: &str) -> Option<Ports> {
        let (a, b) = text.split_once(['-', ':']).unwrap_or((text, text));
        let port = |t: &str| {
            let t = t.trim();
            let digits = !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit());
            digits
                .then(|| t.parse::<u16>().ok())
                .flatten()
                .filter(|p| *p >= 1024)
        };
        let (first, last) = (port(a)?, port(b)?);
        (first <= last).then_some(Ports { first, last })
    }

    fn has(self, port: u16) -> bool {
        (self.first..=self.last).contains(&port)
    }
}

impl fmt::Display for Ports {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.first == self.last {
            true => write!(f, "{}", self.first),
            false => write!(f, "{}-{}", self.first, self.last),
        }
    }
}

/// Finds the server also where a login over SSH often doesn't look, picks a UTF-8 locale the host has, and lets a
/// server nobody calls any more end after 7 days unless the account says otherwise. Constant, without a single quote,
/// backslash or `!`: tried with sh, bash, fish, tcsh and zsh as login shells.
const SCRIPT: &str = concat!(
    r#"p=$1; shift; case $p in */*) ;; *) command -v "$p" >/dev/null 2>&1 || "#,
    r#"for d in /usr/local/bin /opt/homebrew/bin /opt/local/bin; do "#,
    r#"if [ -x "$d/$p" ]; then p=$d/$p; break; fi; done;; esac; "#,
    r#"l=$(locale -a 2>/dev/null | grep -i -E "^(C|en_US)[.]utf-?8$" | head -n 1); "#,
    r#": "${MOSH_SERVER_NETWORK_TMOUT:=604800}"; export MOSH_SERVER_NETWORK_TMOUT; "#,
    r#"exec "$p" "$@" -l "LANG=${l:-en_US.UTF-8}""#,
);

/// The program's path can't be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BadProgram;

/// The path as it goes into the command, or why not: no quotes, backslashes, `!` or control characters, no option.
/// `~/` means the home directory, where the command starts.
fn program(path: &str) -> Result<String, BadProgram> {
    let path = path.trim();
    let bad = |c: char| c.is_control() || matches!(c, '\'' | '\\' | '!');
    if path.is_empty() || path.len() > 1024 || path.starts_with('-') || path.contains(bad) {
        return Err(BadProgram);
    }
    Ok(match path.strip_prefix("~/") {
        Some(rest) => format!("./{rest}"),
        None => path.to_owned(),
    })
}

/// The command line for the host's login shell. No terminal is needed.
pub fn command(server: &str, ports: Ports) -> Result<String, BadProgram> {
    let Ports { first, last } = ports;
    let p = program(server)?;
    Ok(format!(
        "sh -c '{SCRIPT}' myxterm '{p}' new -s -c 256 -p {first}:{last}"
    ))
}

/// A server that waits for us.
pub struct Started {
    pub port: u16,
    pub key: SessionKey,
    /// Its process on the host, for the person to read. Never used to end it: numbers are given out again.
    pub pid: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartError {
    NotInstalled,
    /// The host has no UTF-8 locale for it. With its own words.
    NoUtf8(String),
    /// It ended without a key. With its own words.
    Failed(String),
    /// The answer isn't one a server gives: a port we didn't ask for, a broken key, two different answers.
    Strange,
}

/// Reads the answer of [`command`]. Text around the server's line, such as a greeting, is skipped.
pub fn answer(
    out: &[u8],
    err: &[u8],
    code: Option<u32>,
    ports: Ports,
) -> Result<Started, StartError> {
    let mut found: Option<&[u8]> = None;
    for line in lines(out).filter_map(|l| l.strip_prefix(b"MOSH CONNECT ")) {
        if found.is_some_and(|f| f != line) {
            return Err(StartError::Strange);
        }
        found = Some(line);
    }
    if let Some(line) = found {
        return started(line, err, ports).ok_or(StartError::Strange);
    }
    // A key can still be in it, on a line that isn't the server's.
    let words = shown(&Zeroizing::new([out, b"\n", err].concat()));
    Err(match code {
        Some(127) => StartError::NotInstalled,
        _ if words.to_ascii_lowercase().contains("locale") => StartError::NoUtf8(words),
        _ => StartError::Failed(words),
    })
}

fn started(line: &[u8], err: &[u8], ports: Ports) -> Option<Started> {
    let mut words = line.split(|b| *b == b' ');
    let (port, key, None) = (words.next()?, words.next()?, words.next()) else {
        return None;
    };
    let port = std::str::from_utf8(port)
        .ok()?
        .parse()
        .ok()
        .filter(|p| ports.has(*p))?;
    let key = SessionKey::from_text(key).ok()?;
    let pid = lines(err).find_map(|l| {
        let l = std::str::from_utf8(l).ok()?;
        let n = l.strip_prefix("[mosh-server detached, pid = ")?;
        n.strip_suffix(']')?.parse().ok()
    });
    Some(Started { port, key, pid })
}

fn lines(text: &[u8]) -> impl Iterator<Item = &[u8]> {
    text.split(|b| matches!(b, b'\n' | b'\r'))
}

/// What the host said, for a person: never a key, no control or invisible characters, at most 500 characters.
pub fn shown(text: &[u8]) -> String {
    // Cleaned first and looked at then: what a removed character splits would come together afterwards.
    let unseen = |c: &char| {
        c.is_control()
            || matches!(c, '\u{ad}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}')
    };
    let mut all = String::new();
    for line in lines(text) {
        // Three bytes for each wrong one is the most it grows by.
        let mut clean = Zeroizing::new(String::with_capacity(line.len().saturating_mul(3)));
        for part in line.utf8_chunks() {
            let wrong = (!part.invalid().is_empty()).then_some(char::REPLACEMENT_CHARACTER);
            let all = part.valid().chars().chain(wrong);
            clean.extend(
                all.map(|c| if c == '\t' { ' ' } else { c })
                    .filter(|c| !unseen(c)),
            );
        }
        // Anywhere in the line: a prompt without a line end may stand before it.
        if clean.contains(CONNECT) {
            continue;
        }
        for word in clean.split_whitespace() {
            // Whatever stands around it.
            if SessionKey::from_text(word.as_bytes()).is_ok() {
                continue;
            }
            if !all.is_empty() {
                all.push(' ');
            }
            all.push_str(word);
        }
    }
    // Put together from two lines: nothing a server says.
    if all.contains(CONNECT) {
        return String::new();
    }
    all.chars().take(500).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "AAECAwQFBgcICQoLDA0ODw";

    #[test]
    fn ports() {
        let p = |t| Ports::parse(t).map(|p| p.to_string());
        assert_eq!(p("60000-61000").as_deref(), Some("60000-61000"));
        assert_eq!(p(" 60001 : 60002 ").as_deref(), Some("60001-60002"));
        assert_eq!(p("65535").as_deref(), Some("65535"));
        for bad in [
            "",
            "-",
            "0",
            "1023",
            "65536",
            "5-",
            "61000-60000",
            "+60000",
            "60000-60001-60002",
            "a",
        ] {
            assert_eq!(p(bad), None, "{bad}");
        }
    }

    #[test]
    fn the_path_stays_one_argument() {
        for bad in ["", " ", "-x", "a'b", "a\\b", "a!b", "a\nb", "a\u{1b}b"] {
            assert_eq!(command(bad, Ports::default()), Err(BadProgram), "{bad:?}");
        }
        let c = command("/opt/my tools/mosh-server; $(x)", Ports::default()).unwrap();
        assert!(
            c.ends_with(" myxterm '/opt/my tools/mosh-server; $(x)' new -s -c 256 -p 60000:61000"),
            "{c}"
        );
        assert!(
            command("~/bin/mosh-server", Ports::default())
                .unwrap()
                .contains(" './bin/mosh-server' ")
        );
        assert!(!SCRIPT.contains(['\'', '\\', '!', '\n']));
    }

    /// The whole line in a real shell, with a stand-in for the server that prints its arguments.
    #[cfg(unix)]
    #[test]
    fn a_shell_runs_it() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("mxmosh start {}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("server $(echo x)");
        std::fs::write(
            &path,
            "#!/bin/sh\necho \"$# $MOSH_SERVER_NETWORK_TMOUT $*\"\n",
        )
        .unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        let run = |server: &str| {
            let mut c = std::process::Command::new("/bin/sh");
            c.arg("-c").arg(command(server, Ports::default()).unwrap());
            c.env_remove("MOSH_SERVER_NETWORK_TMOUT").output().unwrap()
        };
        let out = run(path.to_str().unwrap());
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(
            text.starts_with("8 604800 new -s -c 256 -p 60000:61000 -l LANG="),
            "{text}"
        );
        assert_eq!(run("mxmosh-is-not-here").status.code(), Some(127));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn finds_the_line() {
        let p = Ports::default();
        let err = b"\nmosh-server (mosh 1.4.0) [build mosh 1.4.0]\n\n[mosh-server detached, pid = 4242]\n";
        let out = format!("Welcome!\r\n\r\nMOSH CONNECT 60001 {KEY}\r\n");
        let s = answer(out.as_bytes(), err, Some(0), p).ok().unwrap();
        assert_eq!((s.port, s.pid), (60_001, Some(4242)));
        let twice = format!("{out}{out}");
        assert!(answer(twice.as_bytes(), b"", None, p).is_ok());
        let other = "MOSH CONNECT 60002 AAECAwQFBgcICQoLDA0ODw";
        for bad in [
            format!("{out}{other}"),
            format!("MOSH CONNECT 59999 {KEY}"),
            format!("MOSH CONNECT 60001 {KEY} more"),
            format!("MOSH CONNECT 60001 {KEY}="),
            format!("MOSH CONNECT  60001 {KEY}"),
            "MOSH CONNECT 60001".into(),
            "MOSH CONNECT ".into(),
        ] {
            assert_eq!(
                answer(bad.as_bytes(), b"", Some(0), p).err(),
                Some(StartError::Strange),
                "{bad}"
            );
        }
    }

    #[test]
    fn says_what_went_wrong() {
        let p = Ports::default();
        let err = |o: &[u8], e: &[u8], c| answer(o, e, c, p).err();
        assert_eq!(
            err(b"", b"sh: mosh-server: not found", Some(127)),
            Some(StartError::NotInstalled)
        );
        let e = err(
            b"",
            b"mosh-server needs a UTF-8 native locale to run.\n",
            Some(1),
        );
        assert!(matches!(e, Some(StartError::NoUtf8(t)) if t.starts_with("mosh-server needs")));
        assert_eq!(
            err(b"hi\x1b[31m\n", b"no port\n", Some(1)),
            Some(StartError::Failed("hi[31m no port".into()))
        );
        assert_eq!(err(b"", b"", None), Some(StartError::Failed(String::new())));
    }

    #[test]
    fn a_key_is_never_shown() {
        let text = format!("a\nMOSH CONNECT 60001 {KEY}\nprompt$ MOSH CONNECT 1 {KEY}\r\nb");
        assert_eq!(shown(text.as_bytes()), "a b");
        assert_eq!(shown(&[b'x'; 9000]).len(), 500);
        // Found by fuzzing: the line was looked at before the control characters went out of it.
        for split in ["\0", "\u{1b}", "\u{200b}", "\n"] {
            let text = format!("a MOSH CONN{split}ECT 60001 {KEY} b\nc {KEY}");
            assert!(!shown(text.as_bytes()).contains(KEY), "{split:?}");
        }
        assert_eq!(shown("a\u{202e}b\tc".as_bytes()), "ab c");
    }
}
