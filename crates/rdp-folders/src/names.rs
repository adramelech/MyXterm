//! Paths and names from the server (design section 4). The same rules on every system, so a name that means something
//! special to Windows is refused on Linux too, and a local file with such a name is not shown: the server never sees a
//! name it can't open.

use crate::places::Os;
use myxterm_rdp::folders::{MAX_PATH, Status};

/// Most components of one path.
pub const MAX_DEPTH: usize = 32;
/// Longest component: bytes on Linux and macOS, UTF-16 units on Windows.
pub const MAX_NAME: usize = 255;
/// Most `*` and `<` in one pattern (after `**` became `*`): matching stays cheap for any name.
const MAX_STARS: usize = 8;

/// Splits a path from the server (`\a\b.txt`) into names that each passed the rules. Empty: the shared folder itself.
pub fn split(path: &str) -> Result<Vec<String>, Status> {
    if path.encode_utf16().count() > MAX_PATH {
        return Err(Status::OBJECT_NAME_INVALID);
    }
    let path = path.strip_prefix('\\').unwrap_or(path);
    let path = path.strip_suffix('\\').unwrap_or(path);
    if path.is_empty() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for name in path.split('\\') {
        if out.len() == MAX_DEPTH || !fine(name) {
            return Err(Status::OBJECT_NAME_INVALID);
        }
        out.push(name.to_string());
    }
    Ok(out)
}

/// Whether one name may be used and shown.
pub fn fine(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_NAME
        && !matches!(name, "." | "..")
        // macOS gives these a meaning of their own (a file's other fork; files by number; how links are followed).
        && !["..namedfork", ".vol", ".nofollow", ".resolve"]
            .iter()
            .any(|n| n.eq_ignore_ascii_case(name))
        && !name.chars().any(|c| {
            c.is_control()
                || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
                // A name that didn't survive the way here (an unpaired surrogate).
                || c == '\u{FFFD}'
                || bidi(c)
        })
        && !name.ends_with(['.', ' '])
        && !device(name)
}

/// Characters that make a name look like another one in a list.
fn bidi(c: char) -> bool {
    matches!(c, '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

/// Windows' device names, which it recognises with any extension.
fn device(name: &str) -> bool {
    let stem = name
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end_matches(' ')
        .to_ascii_uppercase();
    if matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CLOCK$" | "CONIN$" | "CONOUT$"
    ) {
        return true;
    }
    let Some(n) = stem.strip_prefix("COM").or(stem.strip_prefix("LPT")) else {
        return false;
    };
    let mut n = n.chars();
    matches!(n.next(), Some('0'..='9' | '¹' | '²' | '³')) && n.next().is_none()
}

/// Whether the server may write to, create or rename to this name: a file manager acts on some as soon as somebody opens
/// the folder.
pub fn creatable(name: &str) -> bool {
    creatable_on(name, Os::HERE)
}

fn creatable_on(name: &str, os: Os) -> bool {
    // Both ways: a file system may take `ſ` or `ı` for the letter it becomes in upper case.
    let name = name.to_uppercase().to_lowercase();
    if ["desktop.ini", "autorun.inf", ".ds_store", ".localized"].contains(&name.as_str()) {
        return false;
    }
    // Explorer fetches a shortcut's icon from wherever it says, and signs in there with the person's own account.
    os != Os::Windows
        || ![
            ".lnk",
            ".url",
            ".scf",
            ".pif",
            ".website",
            ".library-ms",
            ".searchconnector-ms",
        ]
        .iter()
        .any(|end| name.ends_with(end))
}

fn fold(c: char) -> char {
    c.to_lowercase().next().unwrap_or(c)
}

/// Whether two names are the same file to a system that ignores case (Windows, macOS).
pub fn same(a: &str, b: &str) -> bool {
    a.chars().map(fold).eq(b.chars().map(fold))
}

/// The last component of a directory query: a name or a pattern with Windows' wildcards.
#[derive(Debug, Clone)]
pub struct Pattern {
    chars: Vec<char>,
    /// No wildcard: this one name.
    pub exact: Option<String>,
}

/// Splits a query's path (`\dir\*.txt`) into the directory's names and the pattern.
pub fn split_query(path: &str) -> Result<(Vec<String>, Pattern), Status> {
    let (dir, last) = path.rsplit_once('\\').unwrap_or(("", path));
    Ok((split(dir)?, Pattern::new(last)?))
}

impl Pattern {
    pub fn new(text: &str) -> Result<Pattern, Status> {
        if text.len() > MAX_NAME {
            return Err(Status::OBJECT_NAME_INVALID);
        }
        let wild = |c: char| matches!(c, '*' | '?' | '<' | '>' | '"');
        if text.is_empty() || text == "*.*" {
            return Pattern::new("*");
        }
        if !text.contains(wild) {
            if !fine(text) {
                return Err(Status::OBJECT_NAME_INVALID);
            }
            return Ok(Pattern {
                chars: Vec::new(),
                exact: Some(text.to_string()),
            });
        }
        let mut chars: Vec<char> = Vec::new();
        for c in text.chars() {
            if c.is_control() || matches!(c, '/' | '\\' | ':' | '|') {
                return Err(Status::OBJECT_NAME_INVALID);
            }
            if !(c == '*' && chars.last() == Some(&'*')) {
                chars.push(fold(c));
            }
        }
        if chars.iter().filter(|c| matches!(c, '*' | '<')).count() > MAX_STARS {
            return Err(Status::OBJECT_NAME_INVALID);
        }
        Ok(Pattern { chars, exact: None })
    }

    /// `*` any characters, `?` one; `<` any up to the last dot, `>` one or nothing at a dot or the end, `"` a dot or
    /// nothing at the end (how Windows rewrites `*.` , `?` and `.` of a DOS pattern).
    pub fn matches(&self, name: &str) -> bool {
        if let Some(e) = &self.exact {
            return same(e, name);
        }
        let name: Vec<char> = name.chars().map(fold).collect();
        let last_dot = name.iter().rposition(|c| *c == '.');
        let p = &self.chars;
        let mut at = vec![false; p.len() + 1];
        at[0] = true;
        let mut next = vec![false; p.len() + 1];
        for (k, c) in name.iter().enumerate() {
            next.fill(false);
            for i in 0..p.len() {
                if !at[i] {
                    continue;
                }
                match p[i] {
                    '*' => {
                        at[i + 1] = true;
                        next[i] = true;
                    }
                    '<' => {
                        at[i + 1] = true;
                        if last_dot == Some(k) {
                            next[i + 1] = true;
                        } else {
                            next[i] = true;
                        }
                    }
                    '?' => next[i + 1] = true,
                    '>' if *c == '.' => at[i + 1] = true,
                    '>' => next[i + 1] = true,
                    '"' => next[i + 1] |= *c == '.',
                    l => next[i + 1] |= l == *c,
                }
            }
            if !next.contains(&true) {
                return false;
            }
            std::mem::swap(&mut at, &mut next);
        }
        for i in 0..p.len() {
            if at[i] && matches!(p[i], '*' | '<' | '>' | '"') {
                at[i + 1] = true;
            }
        }
        at[p.len()]
    }
}

/// The name a shared folder gets on the remote computer: the folder's own, made harmless, short and different from the
/// `taken` ones.
pub fn drive_name(leaf: &str, taken: &[String]) -> String {
    const LONGEST: usize = 32;
    let mut base: String = leaf
        .chars()
        .map(|c| if fine(&format!("a{c}a")) { c } else { '_' })
        .take(LONGEST)
        .collect();
    base = base.trim().trim_end_matches('.').trim_end().to_string();
    if !fine(&base) {
        base = "Folder".into();
    }
    let free = |n: &str| !taken.iter().any(|t| same(t, n));
    if free(&base) {
        return base;
    }
    (2..)
        .map(|i| {
            let tail = format!(" {i}");
            let head: String = base.chars().take(LONGEST - tail.len()).collect();
            format!("{}{tail}", head.trim_end())
        })
        .find(|n| free(n))
        .unwrap_or(base)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Design section 4: every way to say something else than "a file in this folder" is refused before a system call.
    #[test]
    fn hostile_paths_are_refused() {
        let long = "a".repeat(256);
        let deep = "\\a".repeat(MAX_DEPTH + 1);
        let far = format!("\\{}", "ab\\".repeat(MAX_PATH));
        for bad in [
            "..",
            "\\..",
            "\\..\\etc\\passwd",
            "\\a\\..\\..\\b",
            "\\a\\..",
            "\\a\\.\\b",
            "\\.",
            "\\...",
            "\\. .",
            "\\.. ",
            "\\..\\",
            "\\\\server\\share",
            "\\\\?\\C:\\Windows",
            "\\\\.\\PhysicalDrive0",
            "\\??\\C:\\x",
            "C:\\Windows",
            "C:",
            "\\C:\\Windows",
            "\\C:x",
            "/etc/passwd",
            "\\a/../../b",
            "\\a/b",
            "\\a\\\\b",
            "\\file.txt:secret",
            "\\file.txt::$DATA",
            "\\dir:$I30:$INDEX_ALLOCATION",
            "\\file.txt.",
            "\\file.txt ",
            "\\dir.\\x",
            "\\CON",
            "\\con.txt",
            "\\a\\Nul",
            "\\aux.tar.gz",
            "\\PRN ",
            "\\nul .txt",
            "\\COM1",
            "\\com0",
            "\\COM¹.log",
            "\\lpt9.x",
            "\\LPT³",
            "\\CONIN$",
            "\\conout$",
            "\\CLOCK$",
            "\\a*b",
            "\\a?",
            "\\a\"b",
            "\\<a>",
            "\\a|b",
            "\\a\0b",
            "\\a\u{1}",
            "\\a\u{7f}",
            "\\a\u{85}",
            "\\a\nb",
            "\\gpj\u{202E}.exe",
            "\\a\u{200F}",
            "\\a\u{FFFD}",
            "\\f\\..namedfork\\rsrc",
            "\\f\\..NamedFork",
            "\\.vol\\1\\2",
            "\\.nofollow",
            "\\.Resolve\\1\\etc",
            &format!("\\{long}"),
            &format!("\\{}", "я".repeat(128)),
            &deep,
            &far,
        ] {
            assert_eq!(split(bad), Err(Status::OBJECT_NAME_INVALID), "{bad:?}");
        }
    }

    #[test]
    fn ordinary_paths_pass() {
        let ok = |p: &str| split(p).unwrap();
        assert!(ok("").is_empty());
        assert!(ok("\\").is_empty());
        assert_eq!(ok("a"), ["a"]);
        assert_eq!(ok("\\a\\b.txt"), ["a", "b.txt"]);
        assert_eq!(ok("\\a\\"), ["a"]);
        for name in [
            "..a",
            ".bashrc",
            "a..b",
            " lead",
            "com",
            "COM10",
            "company",
            "console",
            "null",
            "auxiliary.txt",
            "Отчёт 2026.docx",
            "報告.txt",
            "a'b&c;$(x) `y`.sh",
            "100%.txt",
        ] {
            assert_eq!(ok(&format!("\\{name}")), [name]);
        }
        assert_eq!(ok(&"\\a".repeat(MAX_DEPTH)).len(), MAX_DEPTH);
        assert_eq!(ok(&format!("\\{}", "a".repeat(255))).len(), 1);
    }

    #[test]
    fn patterns_match_as_windows_does() {
        let m = |p: &str, n: &str| Pattern::new(p).unwrap().matches(n);
        for (p, yes, no) in [
            ("*", vec!["a", "a.b", ".x"], vec![]),
            ("*.*", vec!["a", "a.b"], vec![]),
            (
                "*.txt",
                vec!["a.txt", "A.TXT", "a.b.txt"],
                vec!["a.txt2", "txt"],
            ),
            ("a?c", vec!["abc", "a.c"], vec!["ac", "abbc"]),
            ("<", vec!["foo"], vec!["foo.txt"]),
            ("<.txt", vec!["a.b.txt"], vec!["a.txt.b"]),
            ("fo>>", vec!["fo", "foo", "fooo"], vec!["foooo"]),
            ("foo\"*", vec!["foo", "foo.txt"], vec!["foot"]),
            ("*отчёт*", vec!["Мой ОТЧЁТ.doc"], vec!["отчет"]),
            ("a", vec!["A"], vec!["ab"]),
        ] {
            for n in yes {
                assert!(m(p, n), "{p} {n}");
            }
            for n in no {
                assert!(!m(p, n), "{p} {n}");
            }
        }
        for bad in ["a:b*", "*/x", "a|*", "..", "nul", "*a*a*a*a*a*a*a*a*a*"] {
            assert!(Pattern::new(bad).is_err(), "{bad}");
        }
        assert!(Pattern::new(&"*".repeat(200)).is_ok(), "one star");
    }

    /// The matcher against a plain recursive one on every short text, and a pattern made to be slow.
    #[test]
    fn the_matcher_agrees_with_a_simple_one_and_is_never_slow() {
        fn slow(p: &[char], n: &[char]) -> bool {
            match (p.first(), n.first()) {
                (None, None) => true,
                (Some('*'), _) => slow(&p[1..], n) || (!n.is_empty() && slow(p, &n[1..])),
                (Some('?'), Some(_)) => slow(&p[1..], &n[1..]),
                (Some(a), Some(b)) if a == b => slow(&p[1..], &n[1..]),
                _ => false,
            }
        }
        let words = |alphabet: &str| {
            let a: Vec<char> = alphabet.chars().collect();
            let mut all = vec![String::new()];
            let mut last = all.clone();
            for _ in 0..5 {
                last = last
                    .iter()
                    .flat_map(|w| a.iter().map(move |c| format!("{w}{c}")))
                    .collect();
                all.extend(last.clone());
            }
            all
        };
        let names = words("ab");
        for p in words("ab*?") {
            if p.is_empty() || !p.contains(['*', '?']) {
                continue;
            }
            let pattern = Pattern::new(&p).unwrap();
            let pc: Vec<char> = p.chars().collect();
            for n in &names {
                let nc: Vec<char> = n.chars().collect();
                assert_eq!(pattern.matches(n), slow(&pc, &nc), "{p} {n}");
            }
        }
        let p = Pattern::new(&format!("{}b", "*aaaaaaaaaaaaaaaa".repeat(8))).unwrap();
        let start = std::time::Instant::now();
        for _ in 0..200 {
            assert!(!p.matches(&"a".repeat(255)));
        }
        assert!(start.elapsed() < std::time::Duration::from_secs(5));
    }

    #[test]
    fn drive_names_are_harmless_and_unique() {
        assert_eq!(drive_name("Reports", &[]), "Reports");
        assert_eq!(drive_name("Reports", &["reports".into()]), "Reports 2");
        assert_eq!(
            drive_name("Reports", &["reports".into(), "Reports 2".into()]),
            "Reports 3"
        );
        assert_eq!(drive_name("a:b\u{202e}c\n", &[]), "a_b_c_");
        assert_eq!(drive_name("nul", &[]), "Folder");
        assert_eq!(drive_name("", &[]), "Folder");
        assert_eq!(drive_name("Документы", &[]), "Документы");
        let long = drive_name(&"x".repeat(80), &["x".repeat(32)]);
        assert_eq!(long.chars().count(), 32);
        assert!(long.ends_with(" 2"));
    }

    #[test]
    fn names_a_file_manager_acts_on_cant_be_made() {
        for n in [
            "desktop.ini",
            "Desktop.INI",
            "AutoRun.inf",
            ".DS_Store",
            ".localized",
            "de\u{17F}ktop.ini",
            "desktop.\u{131}n\u{131}",
        ] {
            assert!(!creatable(n), "{n}");
        }
        assert!(creatable("desktop.ini.txt"));
        for n in ["a.lnk", "Site.URL", "x.Scf", "x.library-ms", "x.PIF"] {
            assert!(!creatable_on(n, Os::Windows), "{n}");
            assert!(creatable_on(n, Os::Mac), "{n}");
        }
        assert!(creatable_on("lnk", Os::Windows) && creatable_on("a.lnk.txt", Os::Windows));
    }
}
