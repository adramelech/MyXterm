//! The Commander's list of drives (Windows). It is a place, not a folder: [`PLACE`] stands for it in a panel's path,
//! and nothing may be read from it or written into it. Paths are looked at as text, so all of this is tested on every
//! system; the Windows calls are in `myxterm-drives`.

use crate::local::{self, LocalError, LocalListing};
pub use myxterm_drives::Kind;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc;
use std::time::Duration;

/// The path a panel has while it shows the drives. Not a path any system accepts.
pub const PLACE: &str = "::drives";

/// How long a volume label is waited for.
const LABEL_LIMIT: Duration = Duration::from_millis(1500);
/// Most characters of a volume label that are shown.
const LABEL_CHARS: usize = 64;

/// One drive, as known without touching its media.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Drive {
    pub letter: char,
    pub kind: Kind,
}

impl Drive {
    /// `D:`, the name of its row.
    pub fn name(&self) -> String {
        format!("{}:", self.letter)
    }
}

/// Where the drives come from: this machine, or a test's.
pub trait DriveSource: Send + Sync + 'static {
    /// Bit 0 is `A:`.
    fn letters(&self) -> u32;
    fn kind(&self, letter: char) -> Kind;
    /// May block.
    fn label(&self, letter: char) -> Option<String>;
    fn list_folder(&self, path: &Path) -> Result<LocalListing, LocalError> {
        local::list(path)
    }
}

struct ThisMachine;

impl DriveSource for ThisMachine {
    fn letters(&self) -> u32 {
        myxterm_drives::letters()
    }
    fn kind(&self, letter: char) -> Kind {
        myxterm_drives::kind(letter)
    }
    fn label(&self, letter: char) -> Option<String> {
        myxterm_drives::volume_label(letter)
    }
}

#[derive(Clone)]
pub struct Drives {
    source: Arc<dyn DriveSource>,
    /// Letters whose label call hasn't come back: a dead drive holds one thread, not one more with each look.
    asking: Arc<AtomicU32>,
    limit: Duration,
}

impl Drives {
    pub fn new(source: Arc<dyn DriveSource>, limit: Duration) -> Drives {
        Drives {
            source,
            asking: Arc::default(),
            limit,
        }
    }

    /// This computer's drives; `None` where there are no drive letters (macOS, Linux).
    pub fn system() -> Option<Drives> {
        cfg!(windows).then(|| Drives::new(Arc::new(ThisMachine), LABEL_LIMIT))
    }

    /// The drives, without touching any media.
    pub fn list(&self) -> Vec<Drive> {
        let mask = self.source.letters();
        ('A'..='Z')
            .filter(|&l| mask & bit(l) != 0)
            .map(|letter| Drive {
                letter,
                kind: self.source.kind(letter),
            })
            .collect()
    }

    pub fn present(&self, letter: char) -> bool {
        self.source.letters() & bit(letter) != 0
    }

    /// The volume label, waited for at most the limit. Blocks: not for the UI thread.
    pub fn label(&self, letter: char) -> Option<String> {
        let b = bit(letter);
        if self.asking.fetch_or(b, Ordering::SeqCst) & b != 0 {
            return None;
        }
        let (tx, rx) = mpsc::sync_channel(1);
        let (source, asking) = (self.source.clone(), self.asking.clone());
        let started = std::thread::Builder::new()
            .name("drive-label".into())
            .spawn(move || {
                let label = source.label(letter);
                asking.fetch_and(!b, Ordering::SeqCst);
                let _ = tx.send(label);
            });
        if started.is_err() {
            self.asking.fetch_and(!b, Ordering::SeqCst);
            return None;
        }
        let label = rx.recv_timeout(self.limit).ok().flatten()?;
        let clean: String = label
            .chars()
            .filter(|c| !c.is_control())
            .take(LABEL_CHARS)
            .collect();
        Some(clean.trim().to_string()).filter(|l| !l.is_empty())
    }

    /// Lists a folder on one of these drives. Blocks: not for the UI thread.
    pub fn list_folder(&self, path: &Path) -> Result<LocalListing, LocalError> {
        self.source.list_folder(path)
    }

    /// Whether a folder that couldn't be listed leads back to the drives: a drive's own root (empty CD drive, a
    /// network drive that is gone), or anything on a letter that isn't there any more.
    pub fn leads_back(&self, path: &str) -> bool {
        letter_of(path).is_some_and(|l| is_root(path) || !self.present(l))
    }
}

fn bit(letter: char) -> u32 {
    if letter.is_ascii_uppercase() {
        1 << (letter as u32 - 'A' as u32)
    } else {
        0
    }
}

/// The drive letter a path starts with (`D:`, `d:\x`, `\\?\D:\x`).
pub fn letter_of(path: &str) -> Option<char> {
    let path = path.strip_prefix(r"\\?\").unwrap_or(path);
    let mut c = path.chars();
    let letter = c.next().filter(char::is_ascii_alphabetic)?;
    (c.next() == Some(':')).then(|| letter.to_ascii_uppercase())
}

/// `D:\` for what a person types to mean a drive: `D:`, `d:\`, `D:/`.
pub fn typed_root(typed: &str) -> Option<String> {
    let letter = letter_of(typed)?;
    matches!(typed.get(2..), Some("" | "\\" | "/")).then(|| format!("{letter}:\\"))
}

/// Whether `path` is the top of a drive (`C:\`) or of a share (`\\server\share`): above it are only the drives.
pub fn is_root(path: &str) -> bool {
    let (share, rest) = match path.strip_prefix(r"\\?\UNC\") {
        Some(rest) => (true, rest),
        None => match path.strip_prefix(r"\\?\") {
            Some(rest) => (false, rest),
            None => match path.strip_prefix(r"\\") {
                Some(rest) => (true, rest),
                None => (false, path),
            },
        },
    };
    if share {
        rest.split(['\\', '/']).filter(|n| !n.is_empty()).count() == 2
    } else {
        typed_root(rest).is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// Labels of `slow` letters don't come back until the test lets them.
    struct Fake {
        mask: AtomicU32,
        gate: Mutex<mpsc::Receiver<()>>,
        calls: AtomicU32,
    }

    impl DriveSource for Fake {
        fn letters(&self) -> u32 {
            self.mask.load(Ordering::SeqCst)
        }
        fn kind(&self, letter: char) -> Kind {
            match letter {
                'C' => Kind::Disk,
                'D' => Kind::Cd,
                _ => Kind::Network,
            }
        }
        fn label(&self, letter: char) -> Option<String> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            match letter {
                'C' => Some("Sys\u{7}tem ".into()),
                'D' => None,
                _ => {
                    let _ = self.gate.lock().map(|g| g.recv());
                    Some("late".into())
                }
            }
        }
    }

    #[test]
    fn drives_are_listed_without_labels_and_a_dead_one_is_not_waited_for() {
        let (tx, gate) = mpsc::channel();
        let fake = Arc::new(Fake {
            mask: AtomicU32::new(bit('C') | bit('D') | bit('Z')),
            gate: Mutex::new(gate),
            calls: AtomicU32::new(0),
        });
        let d = Drives::new(fake.clone(), Duration::from_millis(50));
        let list = d.list();
        assert_eq!(
            list.iter().map(Drive::name).collect::<Vec<_>>(),
            ["C:", "D:", "Z:"]
        );
        assert_eq!(list[2].kind, Kind::Network);
        assert_eq!(
            fake.calls.load(Ordering::SeqCst),
            0,
            "listing reads no media"
        );
        assert_eq!(d.label('C').as_deref(), Some("System"));
        assert_eq!(d.label('D'), None, "an empty CD drive");
        let start = std::time::Instant::now();
        assert_eq!(d.label('Z'), None);
        assert!(start.elapsed() < Duration::from_secs(5));
        assert_eq!(d.label('Z'), None);
        assert_eq!(
            fake.calls.load(Ordering::SeqCst),
            3,
            "one thread per dead drive"
        );
        drop(tx);
        fake.mask.store(bit('C'), Ordering::SeqCst);
        assert!(d.present('C') && !d.present('Z'));
        assert!(d.leads_back(r"Z:\deep\folder"), "the drive vanished");
        assert!(d.leads_back(r"C:\"), "a root that can't be read");
        assert!(!d.leads_back(r"C:\Users"));
        assert!(!d.leads_back(r"\\nas\share\"));
    }

    #[test]
    fn roots_and_typed_drives_are_read_from_the_text() {
        for p in [
            "C:",
            r"C:\",
            r"\\?\C:\",
            r"\\nas\share",
            r"\\nas\share\",
            r"\\?\UNC\nas\share\",
        ] {
            assert!(is_root(p), "{p}");
        }
        for p in ["/", "", PLACE, r"C:\a", r"\\nas", r"\\nas\share\a", "C:a"] {
            assert!(!is_root(p), "{p}");
        }
        assert_eq!(typed_root("d:").as_deref(), Some(r"D:\"));
        assert_eq!(typed_root(r"D:\").as_deref(), Some(r"D:\"));
        assert_eq!(typed_root(r"D:\x"), None);
        assert_eq!(typed_root("dir"), None);
        assert_eq!(letter_of(r"\\?\e:\a"), Some('E'));
        assert_eq!(letter_of(r"\\nas\share"), None);
    }
}
