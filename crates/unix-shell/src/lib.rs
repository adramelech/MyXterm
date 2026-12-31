//! MyXterm's own Unix shell for Windows (TOOL-105, ADR-0023): the program beside MyXterm that a local tab may run, and the
//! check that it is the one this MyXterm was built with. The shell itself is a program of its own, `engines/unix-tools`.

#![forbid(unsafe_code)]

use sha2::{Digest, Sha256};
use std::fs::{File, OpenOptions};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::SystemTime;

/// What a saved session holds instead of a path: the program's folder is another one in every kind of installation. No
/// absolute path looks like this, so an earlier MyXterm opens its usual shell and says why.
pub const SAVED_AS: &str = "unix";

/// The program, beside MyXterm's own.
pub const PROGRAM: &str = "myxterm-unix.exe";

/// Tells the shell where its history file is.
pub const HISTORY_VARIABLE: &str = "MYXTERM_UNIX_HISTORY";

/// The history file in MyXterm's data folder, beside the sessions and with the same rights.
pub const HISTORY_FILE: &str = "unix-shell-history";

/// The SHA-256 of the program that was packaged with this MyXterm, as the release build knows it.
const SUM: Option<&str> = option_env!("MYXTERM_UNIX_SHA256");

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// It isn't beside MyXterm: another system than Windows, or an edition without it.
    Missing,
    /// It isn't the file that came with this MyXterm.
    Another,
    Unreadable(String),
}

/// A program that may be started. Windows lets nobody change, replace or rename it while the file is open.
#[derive(Debug)]
struct Checked {
    path: PathBuf,
    _open: File,
}

/// What is known about the program without reading it again.
enum Known {
    Ours(Checked),
    /// Another program, by its path, length and change time.
    Another(PathBuf, Stamp),
}

type Stamp = Option<(u64, SystemTime)>;

static KNOWN: Mutex<Option<Known>> = Mutex::new(None);

impl Known {
    /// The answer for the program at `path`; `None`: it has to be read.
    fn answer(&self, path: &Path) -> Option<Result<PathBuf, Refusal>> {
        match self {
            Self::Ours(it) => (it.path == path).then(|| Ok(it.path.clone())),
            Self::Another(it, seen) => (it == path && seen.is_some() && stamp(path) == *seen)
                .then_some(Err(Refusal::Another)),
        }
    }
}

fn stamp(path: &Path) -> Stamp {
    let file = std::fs::metadata(path).ok()?;
    Some((file.len(), file.modified().ok()?))
}

/// Whether the program lies in `folder`, the one with MyXterm's own program. Reads nothing.
pub fn installed(folder: &Path) -> bool {
    cfg!(windows) && folder.is_absolute() && folder.join(PROGRAM).is_file()
}

/// Whether [`checked`] has to read the program first: then it is called off the UI thread. Never waits.
pub fn unread(folder: &Path) -> bool {
    let path = folder.join(PROGRAM);
    // Another thread that holds the lock is reading it now.
    installed(folder)
        && KNOWN.try_lock().map_or(true, |known| {
            known.as_ref().and_then(|it| it.answer(&path)).is_none()
        })
}

/// The program in `folder` when it is the one that came with this MyXterm. It is read once (23 MB) and then stays open as long as
/// MyXterm runs, as MyXterm's own program does: what can't change needs no second look. Another program is read again only
/// when its length or change time is another.
pub fn checked(folder: &Path) -> Result<PathBuf, Refusal> {
    if !installed(folder) {
        return Err(Refusal::Missing);
    }
    let path = folder.join(PROGRAM);
    let mut known = KNOWN.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(answer) = known.as_ref().and_then(|it| it.answer(&path)) {
        return answer;
    }
    let before = stamp(&path);
    let found = first_check(&path);
    let answer = found
        .as_ref()
        .map(|it| it.path.clone())
        .map_err(Clone::clone);
    *known = match found {
        Ok(ours) => Some(Known::Ours(ours)),
        Err(Refusal::Another) => Some(Known::Another(path, before)),
        Err(_) => None,
    };
    answer
}

fn first_check(path: &Path) -> Result<Checked, Refusal> {
    // A developer's build knows no sum and takes what lies there; a finished one without a sum takes nothing.
    let sum = match SUM {
        None | Some("") if cfg!(debug_assertions) => None,
        sum => Some(sum.unwrap_or_default()),
    };
    check(path.to_path_buf(), sum)
}

fn check(path: PathBuf, sum: Option<&str>) -> Result<Checked, Refusal> {
    let unreadable = |e: std::io::Error| Refusal::Unreadable(e.to_string());
    let mut open = OpenOptions::new();
    open.read(true);
    #[cfg(windows)]
    std::os::windows::fs::OpenOptionsExt::share_mode(&mut open, 1); // FILE_SHARE_READ
    let mut file = open.open(&path).map_err(unreadable)?;
    if let Some(sum) = sum {
        let mut hash = Sha256::new();
        let mut part = vec![0; 256 * 1024];
        loop {
            match file.read(&mut part).map_err(unreadable)? {
                0 => break,
                n => hash.update(&part[..n]),
            }
        }
        let is: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
        // `black_box`: the sum stays readable in the program, for scripts/release/unix-tools-pair.sh.
        if is != std::hint::black_box(sum) {
            return Err(Refusal::Another);
        }
    }
    Ok(Checked { path, _open: file })
}

#[cfg(test)]
mod tests {
    use super::*;

    const ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

    #[test]
    fn only_the_very_file() {
        let dir = tempfile::tempdir().expect("a folder");
        let path = dir.path().join(PROGRAM);
        assert!(matches!(
            check(path.clone(), Some(ABC)),
            Err(Refusal::Unreadable(_))
        ));
        std::fs::write(&path, "abc").expect("write");
        assert_eq!(check(path.clone(), Some(ABC)).expect("ours").path, path);
        for sum in ["", &ABC.to_uppercase(), &ABC[1..]] {
            assert_eq!(
                check(path.clone(), Some(sum)).err(),
                Some(Refusal::Another),
                "{sum:?}"
            );
        }
        std::fs::write(&path, "abd").expect("write");
        assert_eq!(check(path, Some(ABC)).err(), Some(Refusal::Another));
    }

    #[test]
    fn known_without_reading() {
        let dir = tempfile::tempdir().expect("a folder");
        let path = dir.path().join(PROGRAM);
        std::fs::write(&path, "abc").expect("write");
        let ours = Known::Ours(check(path.clone(), Some(ABC)).expect("ours"));
        assert_eq!(ours.answer(&path), Some(Ok(path.clone())));
        assert_eq!(ours.answer(Path::new("elsewhere")), None);
        drop(ours);
        let another = Known::Another(path.clone(), stamp(&path));
        assert_eq!(another.answer(&path), Some(Err(Refusal::Another)));
        // A new file has to be read.
        std::fs::write(&path, "abcd").expect("write");
        assert_eq!(another.answer(&path), None);
        std::fs::remove_file(&path).expect("deleted");
        assert_eq!(another.answer(&path), None);
        assert_eq!(Known::Another(path.clone(), None).answer(&path), None);
    }

    #[test]
    fn missing() {
        let dir = tempfile::tempdir().expect("a folder");
        assert_eq!(checked(dir.path()).err(), Some(Refusal::Missing));
        // A relative folder would be looked for wherever MyXterm was started.
        assert!(!installed(Path::new("")));
        std::fs::write(dir.path().join(PROGRAM), "x").expect("write");
        assert_eq!(installed(dir.path()), cfg!(windows));
    }

    #[cfg(windows)]
    #[test]
    fn nobody_changes_it_until_it_runs() {
        let dir = tempfile::tempdir().expect("a folder");
        let path = dir.path().join(PROGRAM);
        std::fs::write(&path, "abc").expect("write");
        let ours = check(path.clone(), Some(ABC)).expect("ours");
        assert!(std::fs::write(&path, "other").is_err());
        assert!(std::fs::rename(&path, dir.path().join("aside.exe")).is_err());
        assert!(std::fs::remove_file(&path).is_err());
        drop(ours);
        std::fs::write(&path, "other").expect("free again");
    }
}
