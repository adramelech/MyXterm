//! "Tell me when it appears" (AUTO-101): the user's words, looked for in what a session writes. Facts only, no UI.
//!
//! [`Words`] is one list for all sessions; the UI changes it. Every session has a [`Watcher`] on the thread that reads
//! its output. While no word is watched, a chunk costs one atomic load. With words, each finished line is matched as
//! text (no escape sequences), at most until the first hit; after a hit the session rests for [`REST`], so a flood of
//! hits costs no more than reading its lines. No timer, and no allocation per byte or per line.
//!
//! A line counts when it ends: a question that waits on an unfinished line is not found. Output is untrusted: a hit
//! says that a text appeared, never that something happened, and nothing may act on it by itself.

use myxterm_highlight::Rule;
use myxterm_sessionlog::PlainText;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

/// After a hit a session looks for nothing for this long.
pub const REST: Duration = Duration::from_secs(1);
/// Bytes of the line kept before the hit, so that a hit far to the right is still in what is shown.
const BEFORE: usize = 40;

#[derive(Clone)]
pub struct Word {
    /// As the user wrote it.
    pub text: Arc<str>,
    pub rule: Rule,
}

/// The words of all sessions.
#[derive(Default)]
pub struct Words {
    /// Counts the changes.
    version: AtomicU64,
    list: Mutex<Arc<[Word]>>,
}

impl Words {
    pub fn set(&self, words: impl IntoIterator<Item = Word>) {
        *self.list.lock().unwrap_or_else(|e| e.into_inner()) =
            words.into_iter().take(myxterm_highlight::MAX_OWN).collect();
        self.version.fetch_add(1, Ordering::Release);
    }

    fn get(&self) -> Arc<[Word]> {
        self.list.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

/// Gets the word as the user wrote it and the line, from a little before the hit.
pub type Found = Box<dyn FnMut(&Arc<str>, &str) + Send>;

/// One session's side.
pub struct Watcher {
    words: Arc<Words>,
    version: u64,
    list: Arc<[Word]>,
    /// Only while a word is watched.
    text: Option<PlainText>,
    rest: Option<Instant>,
    found: Found,
}

impl Watcher {
    pub fn new(words: Arc<Words>, found: Found) -> Watcher {
        Watcher {
            words,
            version: 0,
            list: Arc::default(),
            text: None,
            rest: None,
            found,
        }
    }

    /// The next chunk of the session's output.
    pub fn observe(&mut self, bytes: &[u8]) {
        let version = self.words.version.load(Ordering::Acquire);
        if version != self.version {
            self.version = version;
            self.list = self.words.get();
            if self.list.is_empty() {
                self.text = None;
            } else if self.text.is_none() {
                self.text = Some(PlainText::new());
            }
        }
        let Some(text) = &mut self.text else {
            return;
        };
        if self.rest.is_some_and(|t| t.elapsed() >= REST) {
            self.rest = None;
        }
        let (list, rest, found) = (&self.list, &mut self.rest, &mut self.found);
        // The clock of the log lines, not needed here.
        text.feed(bytes, SystemTime::UNIX_EPOCH, &mut |line, _| {
            if rest.is_some() {
                return;
            }
            let hit = list
                .iter()
                .find_map(|w| w.rule.find(line).map(|at| (w, at.start)));
            if let Some((word, start)) = hit {
                *rest = Some(Instant::now());
                let from = line.floor_char_boundary(start.saturating_sub(BEFORE));
                found(&word.text, &line[from..]);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use myxterm_highlight::Role;

    type Seen = Arc<Mutex<Vec<(String, String)>>>;

    fn word(text: &str, pattern: bool) -> Word {
        Word {
            text: text.into(),
            rule: Rule::own(Role::Warning, text, pattern).expect("a rule"),
        }
    }

    fn watcher(words: &Arc<Words>) -> (Watcher, Seen) {
        let seen = Seen::default();
        let s = seen.clone();
        let found = move |w: &Arc<str>, l: &str| {
            s.lock().expect("seen").push((w.to_string(), l.to_owned()));
        };
        (Watcher::new(words.clone(), Box::new(found)), seen)
    }

    fn take(seen: &Seen) -> Vec<(String, String)> {
        std::mem::take(&mut *seen.lock().expect("seen"))
    }

    #[test]
    fn a_word_is_found_in_the_text_of_a_finished_line() {
        let words = Arc::new(Words::default());
        let (mut w, seen) = watcher(&words);
        w.observe(b"BGP down\r\n");
        assert!(take(&seen).is_empty(), "nothing is watched");

        words.set([word("bgp", false), word(r"code [1-9]\d*", true)]);
        // Colours and chunk borders inside the word change nothing.
        for chunk in ["neighbour B\x1b[1mG", "P\x1b[0m is ", "down"] {
            w.observe(chunk.as_bytes());
        }
        assert!(take(&seen).is_empty(), "the line isn't finished");
        w.observe(b"\r\n");
        let hit = |w: &str, l: &str| vec![(w.to_owned(), l.to_owned())];
        assert_eq!(take(&seen), hit("bgp", "neighbour BGP is down"));

        // A second later it looks again; a part of another word is no hit.
        w.observe(b"exit code 2\r\n");
        assert!(take(&seen).is_empty(), "it rests");
        w.rest = Instant::now().checked_sub(REST);
        w.observe(b"bgpd started\r\nexit code 0\r\nexit code 2\r\nbgp\r\n");
        assert_eq!(take(&seen), hit(r"code [1-9]\d*", "exit code 2"));

        words.set([]);
        w.rest = None;
        w.observe(b"bgp\r\n");
        assert!(take(&seen).is_empty() && w.text.is_none());
    }

    #[test]
    fn a_hit_far_to_the_right_is_in_what_is_shown() {
        let words = Arc::new(Words::default());
        words.set([word("panic", false)]);
        let (mut w, seen) = watcher(&words);
        w.observe(format!("{} panic here\r\n", "é".repeat(500)).as_bytes());
        let (_, line) = take(&seen).remove(0);
        assert!(line.ends_with("é panic here") && line.len() < 60, "{line}");
    }
}
