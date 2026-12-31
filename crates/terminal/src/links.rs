//! OSC 8 hyperlinks (TERM-008): the per-session link table behind the filter's handles, and the scheme policy the UI
//! applies before anything is opened (design review OSC8_OSC133_R1 M5, M6, S9).
//!
//! The table is the memory bound: a cell only carries `mxl:<handle>`; the real targets live here, deduplicated
//! (same `id` + URI = same handle), capped at [`MAX_LINKS`] entries and [`MAX_LINK_BYTES`] bytes, oldest evicted
//! first. Handles grow monotonically and are never reused, so an evicted handle resolves to "no link", never to
//! another target. Worst case per session: [`MAX_LINK_BYTES`] of targets plus, when a hostile program opens a new
//! link on every cell, about 160 bytes of alacritty cell extras and `Hyperlink` per linked cell (≈ 320 MB for
//! 200 columns × 10 000 lines). That last part is the interim engine's per-cell attribute cost (an underline colour
//! per cell costs the same); the own grid (ADR-0001) removes it.
//!
//! The policy ([`decide`]) is the security boundary, not the filter: it re-checks the target at click time, so it
//! also holds for sessions whose output isn't filtered (Windows ConPTY).

use crate::osc_filter::{self, MAX_URI};
use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;

/// Most link targets a session keeps.
pub const MAX_LINKS: usize = 4096;
/// Most bytes of link targets (URIs + ids) a session keeps.
pub const MAX_LINK_BYTES: usize = 1 << 20;

struct Entry {
    handle: u64,
    id: Option<Box<str>>,
    uri: Box<str>,
}

#[derive(Default)]
struct Inner {
    next: u64,
    entries: VecDeque<Entry>,
    by_id: HashMap<(Box<str>, Box<str>), u64>,
    bytes: usize,
}

/// Link targets of one session, by handle.
#[derive(Default)]
pub struct LinkTable {
    inner: Mutex<Inner>,
}

impl LinkTable {
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a validated target; the same `id` + URI (or the same URI without an id) gets the same handle while
    /// it's kept. Grouping is unaffected: without an id the filter writes none, so alacritty still gives every open
    /// its own id (R2 S5).
    pub fn insert(&self, id: Option<&str>, uri: &str) -> u64 {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(&h) = g
            .by_id
            .get(&(Box::from(id.unwrap_or("\u{0}")), Box::from(uri)))
        {
            return h;
        }
        g.next += 1;
        let handle = g.next;
        let id: Option<Box<str>> = id.map(Box::from);
        let uri: Box<str> = Box::from(uri);
        g.bytes += uri.len() + id.as_ref().map_or(0, |i| i.len());
        let key_id: Box<str> = id.clone().unwrap_or_else(|| Box::from("\u{0}"));
        g.by_id.insert((key_id, uri.clone()), handle);
        g.entries.push_back(Entry { handle, id, uri });
        while g.entries.len() > MAX_LINKS || g.bytes > MAX_LINK_BYTES {
            let Some(e) = g.entries.pop_front() else {
                break;
            };
            g.bytes -= e.uri.len() + e.id.as_ref().map_or(0, |i| i.len());
            let key = (e.id.unwrap_or_else(|| Box::from("\u{0}")), e.uri);
            if g.by_id.get(&key) == Some(&e.handle) {
                g.by_id.remove(&key);
            }
        }
        handle
    }

    /// The target behind `handle`, if it's still kept.
    pub fn get(&self, handle: u64) -> Option<String> {
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let i = g.entries.binary_search_by_key(&handle, |e| e.handle).ok()?;
        Some(g.entries[i].uri.to_string())
    }

    pub fn len(&self) -> usize {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entries
            .len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Bytes of targets kept.
    pub fn bytes(&self) -> usize {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).bytes
    }
}

/// Resolves a cell's stored URI: a handle through `table` on filtered sessions; on unfiltered ones the raw URI,
/// re-validated (it never went through the filter). `None` = no usable link.
pub fn resolve(stored: &str, table: Option<&LinkTable>) -> Option<String> {
    match table {
        Some(t) => t.get(osc_filter::parse_handle(stored)?),
        None => osc_filter::valid_uri(stored.as_bytes()).then(|| stored.to_string()),
    }
}

/// What a deliberate click (or Enter on a focused link) may do with a target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkAction {
    /// A plain web address whose visible text doesn't claim another host: opens in the browser.
    Open,
    /// Opens after the user confirms (Enter) on a card showing scheme and full target.
    Confirm(Why),
    /// Shows the target with Copy as the default; opening needs a separate, deliberate key.
    CopyFirst,
    /// A local file: reveal it in the file manager after confirming. Never opened or executed.
    Reveal(std::path::PathBuf),
    /// A host address in the text (TERM-151): the card offers the ways to open it, each with its exact target.
    Address(crate::address::Address),
    /// Never opened; the card says why (the address can still be copied).
    Refuse(&'static str),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    /// A known non-web scheme (mailto, ssh, …).
    Scheme,
    /// The text on screen names a different host than the target.
    TextDiffers,
    /// The address has user info (`good.com@evil.example`), an escaped host or an over-long authority.
    OddAuthority,
    /// A web address found in the text (no OSC 8 link): the program didn't mark it as a link, so it is shown first.
    PlainText,
}

/// The action for a web address found in a line's text (TERM-107, S3.08): what [`decide`] says, except that one it
/// would open straight away is confirmed first, because nothing but the text vouches for it.
pub fn decide_plain(url: &str, local: bool, hostname: &str) -> LinkAction {
    match decide(url, url, local, hostname) {
        LinkAction::Open => LinkAction::Confirm(Why::PlainText),
        other => other,
    }
}

/// Longest authority opened without a confirmation: it always fits the link plate whole.
const MAX_SHOWN_AUTHORITY: usize = 100;

/// Schemes that are never handed to the OS opener (script, data, OS shell / search handlers, network file systems).
const NEVER: &[&str] = &[
    "javascript",
    "vbscript",
    "data",
    "blob",
    "about",
    "chrome",
    "view-source",
    "resource",
    "jar",
    "shell",
    "search",
    "search-ms",
    "smb",
    "cifs",
    "afp",
    "nfs",
    "webdav",
    "file",
];

/// Non-web schemes that may be opened after a confirmation.
const CONFIRM: &[&str] = &[
    "mailto", "ssh", "sftp", "ftp", "ftps", "tel", "telnet", "rdp", "vnc",
];

/// The action for `uri` (as stored, re-validated here) shown under `visible` text, from a session that is `local`
/// (a local shell) or remote, on a machine called `hostname`.
pub fn decide(uri: &str, visible: &str, local: bool, hostname: &str) -> LinkAction {
    if !osc_filter::valid_uri(uri.as_bytes()) || uri.len() > MAX_URI {
        return LinkAction::Refuse("this isn't a valid link address");
    }
    let (scheme, rest) = uri.split_once(':').unwrap_or((uri, ""));
    let scheme = scheme.to_ascii_lowercase();
    match scheme.as_str() {
        "http" | "https" => {
            let Some(after) = rest.strip_prefix("//") else {
                return LinkAction::Refuse("a web address needs // and a host");
            };
            let authority = after.split(['/', '?', '#']).next().unwrap_or("");
            if authority.is_empty() {
                return LinkAction::Refuse("a web address needs a host");
            }
            // An authority too long to show whole in the link plate is confirmed too (R2 S4).
            if authority.contains('@')
                || authority.contains('%')
                || authority.contains('\\')
                || authority.len() > MAX_SHOWN_AUTHORITY
            {
                return LinkAction::Confirm(Why::OddAuthority);
            }
            let host = authority_host(authority);
            if text_names_other_host(visible, host) {
                return LinkAction::Confirm(Why::TextDiffers);
            }
            LinkAction::Open
        }
        "file" => file_action(rest, local, hostname),
        s if NEVER.contains(&s) || s.starts_with("ms-") => {
            LinkAction::Refuse("MyXterm never opens this kind of link")
        }
        s if CONFIRM.contains(&s) => LinkAction::Confirm(Why::Scheme),
        _ => LinkAction::CopyFirst,
    }
}

fn file_action(rest: &str, local: bool, hostname: &str) -> LinkAction {
    let Some(after) = rest.strip_prefix("//") else {
        return LinkAction::Refuse("a file link needs file://host/path");
    };
    let (host, path) = match after.find('/') {
        Some(i) => (&after[..i], &after[i..]),
        None => return LinkAction::Refuse("a file link needs a path"),
    };
    let host_local = host.is_empty()
        || host.eq_ignore_ascii_case("localhost")
        || (!hostname.is_empty() && host.eq_ignore_ascii_case(hostname))
        || hostname
            .split_once('.')
            .is_some_and(|(short, _)| host.eq_ignore_ascii_case(short));
    if !host_local {
        // `ls --hyperlink` on a server, or file://server/share (SMB auto-mount, NTLM leak on Windows).
        return LinkAction::Refuse(
            "this file is on another machine; MyXterm never opens it locally",
        );
    }
    if !local {
        return LinkAction::Refuse(
            "a link from a remote session never opens a file on this computer",
        );
    }
    let Some(decoded) = percent_decode(path) else {
        return LinkAction::Refuse("the file path isn't valid");
    };
    if decoded.chars().any(char::is_control) {
        return LinkAction::Refuse("the file path isn't valid");
    }
    #[cfg(windows)]
    let decoded = {
        // file:///C:/x → C:\x
        let d = decoded
            .strip_prefix('/')
            .unwrap_or(&decoded)
            .replace('/', "\\");
        if d.starts_with("\\\\") {
            return LinkAction::Refuse("network paths are never opened");
        }
        d
    };
    LinkAction::Reveal(std::path::PathBuf::from(decoded))
}

/// `%XX` decoding to UTF-8; `None` for bad escapes or invalid UTF-8.
fn percent_decode(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let hex = b.get(i + 1..i + 3)?;
            let v = u8::from_str_radix(std::str::from_utf8(hex).ok()?, 16).ok()?;
            out.push(v);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// Host of an authority (`user@host:port`, `[v6]:port`), lower-cased by the caller's comparisons.
fn authority_host(authority: &str) -> &str {
    let a = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    if let Some(v6) = a.strip_prefix('[') {
        return v6.split(']').next().unwrap_or("");
    }
    a.split(':').next().unwrap_or(a)
}

/// Whether the visible text names a host (a URL or a bare `name.tld`) other than `host` or one of its parents /
/// subdomains. Plain words ("docs", "click here") name nothing.
pub fn text_names_other_host(visible: &str, host: &str) -> bool {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    let norm = |h: &str| h.trim_start_matches("www.").to_string();
    let target = norm(&host);
    for word in visible
        .split(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"' | '\'' | '(' | ')'))
    {
        let w =
            word.trim_matches(|c: char| matches!(c, '.' | ',' | ';' | ':' | '!' | '?' | '[' | ']'));
        let named = match w.split_once("://") {
            Some((_, r)) => authority_host(r.split(['/', '?', '#']).next().unwrap_or("")),
            None => {
                let h = w.split(['/', '?', '#']).next().unwrap_or("");
                let h = authority_host(h);
                // name.tld: a dot, letters in the last label, no spaces.
                let tld = h.rsplit('.').next().unwrap_or("");
                if !h.contains('.')
                    || tld.len() < 2
                    || !tld.chars().all(|c| c.is_ascii_alphabetic())
                {
                    continue;
                }
                h
            }
        };
        let named = norm(&named.trim_end_matches('.').to_ascii_lowercase());
        if named.is_empty() {
            continue;
        }
        let related = named == target
            || target.ends_with(&format!(".{named}"))
            || named.ends_with(&format!(".{target}"));
        if !related {
            return true;
        }
    }
    false
}

/// The target as shown to the user before activation: never decoded (punycode stays punycode), and when it's
/// longer than `max` characters, the path is elided in the middle while scheme and full authority are always kept.
pub fn display(uri: &str, max: usize) -> String {
    if uri.len() <= max {
        return uri.to_string();
    }
    let (head, path) = match uri.find("://") {
        Some(i) => {
            let start = i + 3;
            let end = uri[start..]
                .find(['/', '?', '#'])
                .map_or(uri.len(), |j| start + j);
            (&uri[..end], &uri[end..])
        }
        None => {
            let c = uri.find(':').map_or(0, |i| i + 1);
            (&uri[..c], &uri[c..])
        }
    };
    let room = max.saturating_sub(head.len() + 1);
    if room < 8 {
        // The authority alone fills the space: show it whole, elide all of the path.
        return format!("{head}…");
    }
    let keep_tail = room / 3;
    let keep_head = room - keep_tail;
    // ASCII only (validated), so byte slicing is safe; clamp defensively anyway.
    let a = path.get(..keep_head.min(path.len())).unwrap_or("");
    let b = path
        .get(path.len().saturating_sub(keep_tail)..)
        .unwrap_or("");
    format!("{head}{a}…{b}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_dedupes_ids_and_never_reuses_handles() {
        let t = LinkTable::new();
        let a = t.insert(Some("1"), "https://a.test/");
        let b = t.insert(Some("1"), "https://a.test/");
        let c = t.insert(None, "https://a.test/");
        let d = t.insert(None, "https://a.test/");
        assert_eq!(a, b);
        assert_eq!(c, d, "no-id opens of one target share an entry");
        assert_ne!(a, c);
        assert_eq!(t.get(c).as_deref(), Some("https://a.test/"));
        let mut last = d;
        for i in 0..(MAX_LINKS * 2) {
            let h = t.insert(None, &format!("https://x.test/{i}"));
            assert!(h > last);
            last = h;
        }
        assert_eq!(t.len(), MAX_LINKS);
        assert_eq!(t.get(a), None, "evicted handle resolves to nothing");
        assert_eq!(
            t.get(last).as_deref(),
            Some(&*format!("https://x.test/{}", MAX_LINKS * 2 - 1))
        );
        // A re-registered id after eviction gets a new handle.
        let e = t.insert(Some("1"), "https://a.test/");
        assert!(e > last);
    }

    #[test]
    fn table_bytes_are_capped() {
        let t = LinkTable::new();
        let long = format!("https://a.test/{}", "x".repeat(2000));
        for _ in 0..2000 {
            t.insert(None, &long);
        }
        assert!(t.bytes() <= MAX_LINK_BYTES);
        assert!(t.len() < 2000);
    }

    #[test]
    fn resolve_needs_a_kept_handle_or_a_valid_raw_uri() {
        let t = LinkTable::new();
        let h = t.insert(None, "https://a.test/");
        assert_eq!(
            resolve(&format!("mxl:{h}"), Some(&t)).as_deref(),
            Some("https://a.test/")
        );
        assert_eq!(
            resolve("https://a.test/", Some(&t)),
            None,
            "raw URI on a filtered session"
        );
        assert_eq!(resolve("mxl:999", Some(&t)), None);
        assert_eq!(
            resolve("https://a.test/", None).as_deref(),
            Some("https://a.test/")
        );
        assert_eq!(resolve("c:\\x", None), None);
    }

    #[test]
    fn web_links_open_unless_something_is_off() {
        let d = |u: &str, v: &str| decide(u, v, false, "mac.local");
        assert_eq!(d("https://example.com/x", "the docs"), LinkAction::Open);
        let long_host = format!("https://{}.example.com/", "a".repeat(120));
        assert_eq!(d(&long_host, "x"), LinkAction::Confirm(Why::OddAuthority));
        assert_eq!(d("HTTP://Example.com", "example.com"), LinkAction::Open);
        assert_eq!(
            d("https://docs.example.com/", "example.com"),
            LinkAction::Open
        );
        assert_eq!(
            d("https://www.example.com/", "https://example.com"),
            LinkAction::Open
        );
        assert_eq!(
            d("https://evil.test/", "https://paypal.com/login"),
            LinkAction::Confirm(Why::TextDiffers)
        );
        assert_eq!(
            d("https://evil.test/", "paypal.com"),
            LinkAction::Confirm(Why::TextDiffers)
        );
        assert_eq!(
            d("https://good.com@evil.test/", "x"),
            LinkAction::Confirm(Why::OddAuthority)
        );
        assert_eq!(
            d("https://%65vil.test/", "x"),
            LinkAction::Confirm(Why::OddAuthority)
        );
        assert!(matches!(d("https:evil", "x"), LinkAction::Refuse(_)));
        assert!(matches!(d("https:/evil", "x"), LinkAction::Refuse(_)));
        assert!(matches!(d("https:\\\\evil", "x"), LinkAction::Refuse(_)));
        assert!(matches!(d("https://", "x"), LinkAction::Refuse(_)));
    }

    #[test]
    fn dangerous_schemes_never_open() {
        for u in [
            "javascript:alert(1)",
            "JavaScript:alert(1)",
            "data:text/html,x",
            "vbscript:x",
            "ms-msdt:/id",
            "ms-officecmd:x",
            "search-ms:query=x",
            "smb://server/share",
            "shell:startup",
            "blob:https://a/x",
        ] {
            assert!(
                matches!(decide(u, "x", true, "h"), LinkAction::Refuse(_)),
                "{u}"
            );
        }
        assert!(matches!(
            decide("C:\\Windows\\calc.exe", "x", true, "h"),
            LinkAction::Refuse(_)
        ));
    }

    #[test]
    fn known_schemes_confirm_and_unknown_ones_copy_first() {
        assert_eq!(
            decide("ssh://root@db1", "db1", false, "h"),
            LinkAction::Confirm(Why::Scheme)
        );
        assert_eq!(
            decide("mailto:a@b.test", "mail", false, "h"),
            LinkAction::Confirm(Why::Scheme)
        );
        assert_eq!(
            decide("x-myapp://do?it", "x", false, "h"),
            LinkAction::CopyFirst
        );
        assert_eq!(
            decide("vscode://file/x", "x", true, "h"),
            LinkAction::CopyFirst
        );
    }

    #[test]
    fn file_links_reveal_only_local_files_from_local_sessions() {
        #[cfg(not(windows))]
        assert_eq!(
            decide("file:///tmp/a%20b.txt", "a b.txt", true, "mac.local"),
            LinkAction::Reveal("/tmp/a b.txt".into())
        );
        assert!(matches!(
            decide("file://localhost/tmp/x", "x", true, "m"),
            LinkAction::Reveal(_)
        ));
        assert!(matches!(
            decide("file://mac/tmp/x", "x", true, "mac.local"),
            LinkAction::Reveal(_)
        ));
        // Remote session, other host, UNC, no slashes, bad escapes.
        assert!(matches!(
            decide("file:///tmp/x", "x", false, "m"),
            LinkAction::Refuse(_)
        ));
        assert!(matches!(
            decide("file://web01/etc/passwd", "x", true, "m"),
            LinkAction::Refuse(_)
        ));
        assert!(matches!(
            decide("file://server/share/x.exe", "x", true, "m"),
            LinkAction::Refuse(_)
        ));
        assert!(matches!(
            decide("file:/tmp/x", "x", true, "m"),
            LinkAction::Refuse(_)
        ));
        assert!(matches!(
            decide("file:///tmp/%zz", "x", true, "m"),
            LinkAction::Refuse(_)
        ));
        assert!(matches!(
            decide("file:///tmp/%0a", "x", true, "m"),
            LinkAction::Refuse(_)
        ));
    }

    #[test]
    fn display_keeps_scheme_and_authority() {
        let u = format!("https://login.example.com/{}/end", "p".repeat(300));
        let s = display(&u, 80);
        assert!(s.starts_with("https://login.example.com/"), "{s}");
        assert!(s.ends_with("end"), "{s}");
        assert!(s.contains('…'));
        assert!(s.chars().count() <= 80);
        assert_eq!(display("https://a.test/", 80), "https://a.test/");
        let long_host = format!("https://{}.test/x", "h".repeat(100));
        assert!(display(&long_host, 40).starts_with(&long_host[..long_host.len() - 2]));
    }

    #[test]
    fn host_naming_heuristic() {
        assert!(!text_names_other_host("click here", "a.test"));
        // A file name that is also a valid host name (".md" is a TLD) asks: the safe side.
        assert!(text_names_other_host("README.md", "github.com"));
        assert!(text_names_other_host("see bank.com now", "evil.test"));
        assert!(!text_names_other_host("github.com/org/repo", "github.com"));
    }

    /// S3.08: a plain web address is never opened by the click alone; odd ones keep their stronger reason.
    #[test]
    fn a_plain_web_address_is_confirmed_first() {
        assert_eq!(
            decide_plain("https://example.com/docs", false, "box"),
            LinkAction::Confirm(Why::PlainText)
        );
        assert_eq!(
            decide_plain("https://good.example@evil.example/", false, "box"),
            LinkAction::Confirm(Why::OddAuthority)
        );
    }
}
