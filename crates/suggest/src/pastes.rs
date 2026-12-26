//! What was pasted into terminals, to paste it again (TERM-118): in memory only, few and small, and nothing that looks
//! like a password.
//!
//! [`worth_keeping`] looks at the text and at the prompt it goes to. That can't know every secret, so the caller also
//! waits until the terminal shows the text ([`Mark`]): a password goes to a prompt that shows nothing, and is not kept.

use std::collections::VecDeque;
use std::sync::Arc;

use crate::secret;

pub const MAX_KEPT: usize = 50;
/// Longest text kept, in bytes: a file that was pasted is not something to pick from a list.
pub const MAX_ONE: usize = 64 * 1024;
/// All of them together, in bytes.
pub const MAX_ALL: usize = 1024 * 1024;

/// Whether `text` may be kept at all. `prompt`: what stands before the cursor it is pasted at.
pub fn worth_keeping(text: &str, prompt: &str) -> bool {
    text.len() <= MAX_ONE
        && text.chars().filter(|c| !c.is_whitespace()).take(2).count() == 2
        && !text
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\t' | '\n' | '\r'))
        && !secret::prompt_is_secret(prompt)
        && !text.lines().any(secret::line_is_secret)
        && !text.contains("PRIVATE KEY-----")
}

/// The start of a text's first line and the end of its last one, without spaces: how it is recognized on the screen,
/// where lines wrap and editors indent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mark {
    head: String,
    tail: String,
}

impl Mark {
    const CHARS: usize = 24;

    pub fn of(text: &str) -> Option<Mark> {
        let mut lines = text.lines().map(squeeze).filter(|l| !l.is_empty());
        let first = lines.next()?;
        let last = lines.next_back().unwrap_or_else(|| first.clone());
        let skip = last.chars().count().saturating_sub(Self::CHARS);
        Some(Mark {
            head: first.chars().take(Self::CHARS).collect(),
            tail: last.chars().skip(skip).collect(),
        })
    }

    /// How often its beginning and its end are on `screen`: the visible text without spaces and line ends ([`squeeze`]).
    pub fn seen(&self, screen: &str) -> (usize, usize) {
        let count = |part: &str| screen.matches(part).count();
        (count(&self.head), count(&self.tail))
    }

    /// Whether `screen` shows it once more than `before` the paste. A password that stood there already, as a user name
    /// for example, doesn't count.
    pub fn came(&self, before: (usize, usize), screen: &str) -> bool {
        let now = self.seen(screen);
        now.0 > before.0 || now.1 > before.1
    }
}

pub fn squeeze(text: &str) -> String {
    text.chars().filter(|c| !c.is_whitespace()).collect()
}

/// The texts, newest first, each once.
#[derive(Debug, Default)]
pub struct Pastes {
    kept: VecDeque<Arc<str>>,
    bytes: usize,
}

impl Pastes {
    pub fn keep(&mut self, text: Arc<str>) {
        if text.len() > MAX_ONE {
            return;
        }
        if let Some(i) = self.kept.iter().position(|k| *k == text) {
            self.take(i);
        }
        self.bytes += text.len();
        self.kept.push_front(text);
        while self.kept.len() > MAX_KEPT || self.bytes > MAX_ALL {
            self.take(self.kept.len() - 1);
        }
    }

    fn take(&mut self, i: usize) {
        if let Some(t) = self.kept.remove(i) {
            self.bytes -= t.len();
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = &Arc<str>> {
        self.kept.iter()
    }

    pub fn is_empty(&self) -> bool {
        self.kept.is_empty()
    }

    pub fn clear(&mut self) {
        *self = Pastes::default();
    }
}

/// One row for a text: its first line with something on it, and how many more lines there are.
pub fn row(text: &str) -> (String, usize) {
    const LONG: usize = 200;
    let mut lines = text.lines().filter(|l| !l.trim().is_empty());
    let first = lines.next().unwrap_or_default().trim();
    let mut shown: String = first.chars().take(LONG).collect();
    if first.chars().nth(LONG).is_some() {
        shown.push('\u{2026}');
    }
    (shown.replace('\t', " "), lines.count())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_secret_is_kept() {
        assert!(worth_keeping("systemctl restart nginx\n", "root@web1:~# "));
        assert!(worth_keeping("a: 1\nb:\t2\n", ""));
        assert!(!worth_keeping("hunter2-long", "Password: "));
        for prompt in [
            "[sudo] Passwort für ops: ",
            "Kennwort: ",
            "[sudo] пароль для ops: ",
            "[sudo] Mot de passe de ops : ",
            "[sudo] contraseña para ops: ",
            "[sudo] senha para ops: ",
            "[sudo] ops 的密码：",
            "请输入口令：",
        ] {
            assert!(!worth_keeping("hunter2-long", prompt), "{prompt}");
        }
        assert!(!worth_keeping("hunter2-long", "[sudo] password for ops: "));
        assert!(!worth_keeping("export API_TOKEN=abc\nls\n", "$ "));
        assert!(!worth_keeping(
            "-----BEGIN OPENSSH PRIVATE KEY-----\nabc\n",
            "$ "
        ));
        assert!(!worth_keeping(" \n", "$ "));
        assert!(!worth_keeping("ls\x1b[A", "$ "));
        assert!(!worth_keeping(&"x".repeat(MAX_ONE + 1), "$ "));
    }

    #[test]
    fn a_text_is_recognized_across_wraps_and_indents_only_when_it_is_there() {
        let m = Mark::of("  interface Gi0/1\n    description uplink to core\n\n").expect("mark");
        assert!(m.came((0, 0), &squeeze("sw1(config)# interface\n Gi0/1")));
        assert!(m.came((0, 0), &squeeze("  descrip\ntion uplink to core  ~\n~")));
        assert!(!m.came((0, 0), &squeeze("Passcode:\n")));
        // Already there before the paste, and nothing came.
        let m = Mark::of("admin").expect("a mark");
        let prompt = squeeze("[sudo] Kode for admin:");
        assert!(!m.came(m.seen(&prompt), &prompt));
        assert!(m.came(m.seen(&prompt), &squeeze("[sudo] Kode for admin: admin")));
        assert_eq!(Mark::of("\n \n"), None);
    }

    #[test]
    fn the_newest_is_first_each_once_and_the_store_stays_small() {
        let mut p = Pastes::default();
        for i in 0..MAX_KEPT + 5 {
            p.keep(format!("line {i}").into());
        }
        assert_eq!(p.iter().count(), MAX_KEPT);
        p.keep("line 20".into());
        assert_eq!(p.iter().count(), MAX_KEPT);
        assert_eq!(p.iter().next().map(|t| &**t), Some("line 20"));
        for i in 0..40u8 {
            p.keep(
                String::from_utf8(vec![b'a' + i % 26; MAX_ONE - usize::from(i)])
                    .expect("ascii")
                    .into(),
            );
        }
        assert!(p.iter().map(|t| t.len()).sum::<usize>() <= MAX_ALL);
        assert_eq!(p.bytes, p.iter().map(|t| t.len()).sum::<usize>());
        p.clear();
        assert!(p.is_empty() && p.bytes == 0);
    }

    #[test]
    fn a_row_shows_the_first_line_and_counts_the_rest() {
        assert_eq!(row("\n  a\tb\nc\n\nd\n"), ("a b".into(), 2));
        assert_eq!(row(&"y".repeat(300)).0.chars().count(), 201);
    }
}
