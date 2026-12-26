//! What on the screen is worth picking with the keyboard (TERM-117): addresses, links, hashes and paths in one line of
//! text, and the letters to type for each. No terminal and no user interface here.

use std::collections::HashMap;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::ops::Range;

/// What a piece of text is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HintKind {
    Url,
    /// IPv4 or IPv6, with its prefix length or port.
    Address,
    Mac,
    Hash,
    Path,
}

/// Something to pick on the visible screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hint {
    pub kind: HintKind,
    /// What is copied: the whole piece, also where it goes on beyond the edge of the screen.
    pub text: String,
    /// The first cell of it that is in view.
    pub row: u16,
    pub col: u16,
}

/// A piece longer than this is not looked at (a line of base64 or minified code).
const MAX_LEN: usize = 2048;

/// The pieces of `line`, in order, as byte ranges. One pass; nothing overlaps.
pub fn find(line: &str) -> Vec<(Range<usize>, HintKind)> {
    let mut out = Vec::new();
    let mut start = None;
    for (i, c) in line.char_indices().chain([(line.len(), ' ')]) {
        if separates(c) {
            if let Some(s) = start.take() {
                piece(line, s..i, &mut out);
            }
        } else if start.is_none() {
            start = Some(i);
        }
    }
    out
}

/// Characters that never belong to a piece.
fn separates(c: char) -> bool {
    c.is_whitespace()
        || c.is_control()
        || matches!(
            c,
            '"' | '\'' | '`' | '<' | '>' | '|' | ';' | ',' | '│' | '┃' | '║'
        )
}

fn piece(line: &str, r: Range<usize>, out: &mut Vec<(Range<usize>, HintKind)>) {
    if r.len() > MAX_LEN {
        return;
    }
    let word = &line[r.clone()];
    if let Some(at) = url_start(word) {
        let end = at + trimmed(&word[at..]).len();
        out.push((r.start + at..r.start + end, HintKind::Url));
        return;
    }
    // `key=value`, `[address]`, `(path)`: the word itself, then what is behind its last `=` or opening bracket.
    let starts = word
        .char_indices()
        .filter(|(_, c)| matches!(c, '=' | '(' | '[' | '{' | '@'))
        .map(|(i, c)| i + c.len_utf8());
    for from in std::iter::once(0).chain(starts) {
        let tail = trimmed(&word[from..]);
        // A colon ends a word of prose or of a log ("eth0:", "file.rs:12:").
        for text in [tail.trim_end_matches(':'), tail] {
            if let Some(kind) = kind_of(text) {
                out.push((r.start + from..r.start + from + text.len(), kind));
                return;
            }
        }
    }
}

/// Without the punctuation of the sentence around it; a closing bracket stays where its opening one is inside.
fn trimmed(mut s: &str) -> &str {
    while let Some(c) = s.chars().next_back() {
        let open = match c {
            '.' | '!' | '?' => None,
            ')' => Some('('),
            ']' => Some('['),
            '}' => Some('{'),
            _ => return s,
        };
        let count = |x: char| s.chars().filter(|c| *c == x).count();
        if open.is_some_and(|o| count(o) >= count(c)) {
            return s;
        }
        s = &s[..s.len() - c.len_utf8()];
    }
    s
}

/// Where a link starts in `word`: a scheme of letters before `://` with something behind it.
fn url_start(word: &str) -> Option<usize> {
    let at = word.find("://")?;
    let head = &word[..at];
    let from = head
        .rfind(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '+' | '-')))
        .map_or(0, |i| {
            i + head[i..].chars().next().map_or(1, char::len_utf8)
        });
    let scheme = &head[from..];
    let rest = word[at + 3..].chars().next()?;
    (scheme.len() >= 2 && scheme.starts_with(|c: char| c.is_ascii_alphabetic()))
        .then_some(from)
        .filter(|_| rest.is_alphanumeric() || matches!(rest, '/' | '[' | '~'))
}

fn kind_of(s: &str) -> Option<HintKind> {
    if is_address(s) {
        Some(HintKind::Address)
    } else if is_mac(s) {
        Some(HintKind::Mac)
    } else if is_hash(s) {
        Some(HintKind::Hash)
    } else if is_path(s) {
        Some(HintKind::Path)
    } else {
        None
    }
}

fn is_address(s: &str) -> bool {
    if s.len() > 60 || !s.contains(['.', ':']) {
        return false;
    }
    let number = |t: &str, max: u32| {
        !t.is_empty()
            && t.bytes().all(|b| b.is_ascii_digit())
            && t.parse::<u32>().is_ok_and(|n| n <= max)
    };
    if let Some((ip, bits)) = s.split_once('/') {
        return (ip.parse::<Ipv4Addr>().is_ok() && number(bits, 32))
            || (ip.parse::<Ipv6Addr>().is_ok() && number(bits, 128));
    }
    if let Some((ip, port)) = s.split_once(':')
        && ip.parse::<Ipv4Addr>().is_ok()
    {
        return number(port, 65535);
    }
    if let Some(rest) = s.strip_prefix('[')
        && let Some((ip, tail)) = rest.split_once(']')
    {
        return ip.parse::<Ipv6Addr>().is_ok()
            && (tail.is_empty() || tail.strip_prefix(':').is_some_and(|p| number(p, 65535)));
    }
    let bare = s.split_once('%').map_or(s, |(ip, _)| ip);
    s.parse::<Ipv4Addr>().is_ok() || (bare != "::" && bare.parse::<Ipv6Addr>().is_ok())
}

/// `00:1a:2b:3c:4d:5e`, `00-1A-…` and Cisco's `001a.2b3c.4d5e`.
fn is_mac(s: &str) -> bool {
    let groups = |sep: char, n: usize, len: usize| {
        s.split(sep).count() == n
            && s.split(sep)
                .all(|g| g.len() == len && g.bytes().all(|b| b.is_ascii_hexdigit()))
    };
    groups(':', 6, 2) || groups('-', 6, 2) || groups('.', 3, 4)
}

/// A git commit, a digest, a container id or a UUID; `sha256:` and `SHA256:` in front of a digest count to it. A number
/// or a word that happens to be made of a to f is none.
fn is_hash(s: &str) -> bool {
    if let Some((name, digest)) = s.split_once(':') {
        let known = ["sha1", "sha256", "sha384", "sha512", "md5"];
        // An SSH fingerprint: 43 characters of base64.
        let base64 = |d: &str| {
            d.len() == 43
                && d.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/'))
        };
        return known.contains(&name.to_ascii_lowercase().as_str())
            && ((digest.len() >= 32 && digest.bytes().all(|b| b.is_ascii_hexdigit()))
                || base64(digest));
    }
    let groups: Vec<&str> = s.split('-').collect();
    if groups.len() == 5 {
        return groups.iter().map(|g| g.len()).eq([8, 4, 4, 4, 12])
            && (groups.iter()).all(|g| g.bytes().all(|b| b.is_ascii_hexdigit()));
    }
    let mixed = s.bytes().any(|b| b.is_ascii_digit()) && s.bytes().any(|b| b.is_ascii_alphabetic());
    (7..=128).contains(&s.len()) && mixed && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// `/etc/hosts`, `~/x`, `./x`, `../x`, `src/main.rs:12`, `C:\x`, `\\server\share`.
fn is_path(s: &str) -> bool {
    let b = s.as_bytes();
    let drive =
        b.len() > 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'\\' | b'/');
    if drive || (s.starts_with("\\\\") && s[2..].contains('\\')) {
        return true;
    }
    let named = |t: &str| t.chars().any(char::is_alphanumeric);
    if let Some(rest) = ["~/", "./", "../"].iter().find_map(|p| s.strip_prefix(p)) {
        return named(rest);
    }
    if let Some(rest) = s.strip_prefix('/') {
        return named(rest) && !rest.starts_with('/');
    }
    // Without a sign at the start only with an ending on its last part, so that "and/or" and "24/7" stay text.
    s.rsplit_once('/').is_some_and(|(dir, file)| {
        named(dir)
            && !dir.contains(':')
            && file.rsplit_once('.').is_some_and(|(name, end)| {
                let end = end.split(':').next().unwrap_or("");
                !name.is_empty()
                    && (1..=8).contains(&end.len())
                    && end.starts_with(|c: char| c.is_ascii_alphabetic())
                    && end.bytes().all(|c| c.is_ascii_alphanumeric())
            })
    })
}

/// The letters for labels, the easiest to reach first.
const LETTERS: &[u8; 26] = b"fjdkslaghrueiwoqptyvbncmxz";

/// The label of each hint. The same text has the same label; one letter each while they suffice, else two, so no label
/// is the start of another. The hints nearest to the bottom come first. A text that had a label in `before` keeps it.
/// Hints beyond 676 different texts have none.
pub fn labels(hints: &[Hint], before: &HashMap<String, String>) -> HashMap<String, String> {
    let mut texts: Vec<&str> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for h in hints.iter().rev() {
        if seen.insert(h.text.as_str()) {
            texts.push(&h.text);
        }
    }
    let len = if texts.len() <= LETTERS.len() { 1 } else { 2 };
    let mut out: HashMap<String, String> = texts
        .iter()
        .filter_map(|t| {
            let l = before.get(*t).filter(|l| l.len() == len)?;
            Some(((*t).to_string(), l.clone()))
        })
        .collect();
    let taken: std::collections::HashSet<String> = out.values().cloned().collect();
    let letter = |i: usize| char::from(LETTERS[i]);
    let all = LETTERS.len().pow(if len == 1 { 1 } else { 2 });
    let mut free = (0..all)
        .map(|i| match len {
            1 => letter(i).to_string(),
            _ => format!("{}{}", letter(i / LETTERS.len()), letter(i % LETTERS.len())),
        })
        .filter(|l| !taken.contains(l));
    for t in texts {
        if !out.contains_key(t) {
            let Some(l) = free.next() else { break };
            out.insert(t.to_string(), l);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(line: &str) -> Vec<(&str, HintKind)> {
        find(line).into_iter().map(|(r, k)| (&line[r], k)).collect()
    }

    #[test]
    fn finds_what_an_engineer_copies() {
        use HintKind::{Address, Hash, Mac, Path, Url};
        for (line, want) in [
            (
                "inet 192.0.2.17/24 brd 192.0.2.255 scope",
                vec![("192.0.2.17/24", Address), ("192.0.2.255", Address)],
            ),
            (
                "tcp LISTEN 0.0.0.0:22 [::1]:631",
                vec![("0.0.0.0:22", Address), ("[::1]:631", Address)],
            ),
            (
                "from 2001:db8::1%eth0, fe80::1/64.",
                vec![("2001:db8::1%eth0", Address), ("fe80::1/64", Address)],
            ),
            ("host=198.51.100.7;user=x", vec![("198.51.100.7", Address)]),
            ("ssh admin@192.0.2.5", vec![("192.0.2.5", Address)]),
            (
                "link/ether 00:1a:2b:3c:4d:5e brd",
                vec![("00:1a:2b:3c:4d:5e", Mac)],
            ),
            (
                "Gi0/1  001a.2b3c.4d5e  DYNAMIC",
                vec![("001a.2b3c.4d5e", Mac)],
            ),
            (
                "see (https://example.org/a_(b)?x=1).",
                vec![("https://example.org/a_(b)?x=1", Url)],
            ),
            (
                "url=ssh://git@example.org:22/r.git",
                vec![("ssh://git@example.org:22/r.git", Url)],
            ),
            ("5743623e Merge branch", vec![("5743623e", Hash)]),
            (
                "sha256:9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08 ok",
                vec![(
                    "sha256:9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08",
                    Hash,
                )],
            ),
            (
                "id 123e4567-e89b-12d3-a456-426614174000",
                vec![("123e4567-e89b-12d3-a456-426614174000", Hash)],
            ),
            (
                "--> apps/desktop/src/main.rs:71:9",
                vec![("apps/desktop/src/main.rs:71:9", Path)],
            ),
            (
                "cat '/etc/hosts' ~/.ssh/config: ../x",
                vec![
                    ("/etc/hosts", Path),
                    ("~/.ssh/config", Path),
                    ("../x", Path),
                ],
            ),
            (
                "C:\\Users\\me \\\\srv\\share",
                vec![("C:\\Users\\me", Path), ("\\\\srv\\share", Path)],
            ),
        ] {
            assert_eq!(found(line), want, "{line}");
        }
    }

    #[test]
    fn leaves_ordinary_text_alone() {
        for line in [
            "and/or 24/7 1/2 a / b // comment",
            "deadbeef facade 1234567 12:34:56 1.2.3 v0.1.6 300.1.1.1",
            "total 48 drwxr-xr-x 5 me staff 160 Dec 25 23:59 .",
            ":: :// http:// std::io::Error ::",
            "привет: мир/труд",
            "",
        ] {
            assert_eq!(found(line), vec![], "{line}");
        }
        assert_eq!(found(&"a".repeat(5000)), vec![]);
    }

    fn hint(text: &str) -> Hint {
        Hint {
            kind: HintKind::Path,
            text: text.into(),
            row: 0,
            col: 0,
        }
    }

    #[test]
    fn labels_are_short_and_stay_with_their_text() {
        let hints: Vec<Hint> = ["/a", "/b", "/a", "/c"].map(hint).to_vec();
        let l = labels(&hints, &HashMap::new());
        assert_eq!(
            (l["/c"].as_str(), l["/a"].as_str(), l["/b"].as_str()),
            ("f", "j", "d")
        );
        // New output: what was there keeps its letter, the new one gets a free one.
        let next: Vec<Hint> = ["/b", "/c", "/new"].map(hint).to_vec();
        let n = labels(&next, &l);
        assert_eq!((&n["/c"], &n["/b"]), (&l["/c"], &l["/b"]));
        assert!(n["/new"] != n["/c"] && n["/new"] != n["/b"]);
        // Many: two letters each, all different, and an end.
        let many: Vec<Hint> = (0..700).map(|i| hint(&format!("/{i}"))).collect();
        let m = labels(&many, &l);
        assert_eq!(m.len(), 676);
        assert!(m.values().all(|l| l.len() == 2));
        let different: std::collections::HashSet<_> = m.values().collect();
        assert_eq!(different.len(), 676);
    }
}
