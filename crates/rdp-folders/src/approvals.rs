//! Which folders the person agreed to share, with which computer: kept on this computer, outside the sessions file
//! (review RDP_FOLDERS_GATEWAY_R1 M4). A sessions file can come from anybody; this file is only ever written after a
//! "Connect and share" in a tab. Not a secret, but it decides about access: MyXterm's own folder, where it lies, can't be
//! shared ([`crate::Place::Own`]).
//!
//! One line per session, fields separated by tabs: session, host, port, certificate pin or `-`, then for each folder `r`
//! or `w` and its real path, and the path the session names it by. What doesn't parse is no agreement.
//!
//! An agreement only ever grows by a yes. It shrinks with the saved session ([`sessions_are`]), at once: otherwise a sessions
//! file from yesterday would bring back what the person took away today.

// MyXterm's own file, not one in a shared folder: ordinary paths are right here.
#![allow(clippy::disallowed_methods)]

use crate::places::{self, Os};
use myxterm_paths::store;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

const MAX_FILE: u64 = 4 << 20;
const MAX_LINES: usize = 20_000;
const HEAD: &str = "# MyXterm: folders you agreed to share with a remote desktop, per session. Remove a line to be asked again.\n";

/// What was agreed, or what is about to be shared.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Agreement {
    pub session: String,
    pub host: String,
    pub port: u16,
    /// The certificate the person trusted for this host; `None`: the system trusts it.
    pub pin: Option<[u8; 32]>,
    pub folders: Vec<Agreed>,
}

/// One folder of an [`Agreement`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Agreed {
    /// The real path of the folder that was opened: what counts.
    pub real: String,
    /// The path the session names it by: which of the session's folders it belongs to.
    pub written: String,
    /// "Changes allowed".
    pub changes: bool,
}

impl Agreement {
    /// Whether `wanted` asks for nothing beyond this: the same session, computer and certificate, no other folder, no
    /// more rights.
    pub fn covers(&self, wanted: &Agreement) -> bool {
        self.session == wanted.session
            && self.host.eq_ignore_ascii_case(&wanted.host)
            && self.port == wanted.port
            && self.pin == wanted.pin
            && wanted.folders.iter().all(|w| {
                self.folders
                    .iter()
                    .any(|a| a.real == w.real && (a.changes || !w.changes))
            })
    }
}

fn escape(s: &str, out: &mut String) {
    for c in s.chars() {
        if c == '%' || c.is_control() {
            let mut b = [0; 4];
            for b in c.encode_utf8(&mut b).bytes() {
                out.push_str(&format!("%{b:02x}"));
            }
        } else {
            out.push(c);
        }
    }
}

fn unescape(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            out.push(u8::from_str_radix(s.get(i + 1..i + 3)?, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn line(a: &Agreement) -> String {
    let mut s = String::new();
    escape(&a.session, &mut s);
    s.push('\t');
    escape(&a.host, &mut s);
    s.push_str(&format!("\t{}\t", a.port));
    match &a.pin {
        Some(p) => p.iter().for_each(|b| s.push_str(&format!("{b:02x}"))),
        None => s.push('-'),
    }
    for f in &a.folders {
        s.push_str(if f.changes { "\tw" } else { "\tr" });
        escape(&f.real, &mut s);
        s.push('\t');
        escape(&f.written, &mut s);
    }
    s.push('\n');
    s
}

fn parse(line: &str) -> Option<Agreement> {
    if line.starts_with('#') {
        return None;
    }
    let mut f = line.split('\t');
    let session = unescape(f.next()?)?;
    let host = unescape(f.next()?)?;
    let port = f.next()?.parse().ok()?;
    let pin = match f.next()? {
        "-" => None,
        hex if hex.len() == 64 && hex.is_ascii() => {
            let mut p = [0; 32];
            for (i, b) in p.iter_mut().enumerate() {
                *b = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).ok()?;
            }
            Some(p)
        }
        _ => return None,
    };
    let mut folders = Vec::new();
    while let Some(real) = f.next() {
        let changes = match real.as_bytes().first()? {
            b'r' => false,
            b'w' => true,
            _ => return None,
        };
        folders.push(Agreed {
            real: unescape(&real[1..])?,
            written: unescape(f.next()?)?,
            changes,
        });
    }
    (!session.is_empty() && !folders.is_empty()).then_some(Agreement {
        session,
        host,
        port,
        pin,
        folders,
    })
}

fn read(path: &Path) -> std::io::Result<Vec<Agreement>> {
    match std::fs::metadata(path) {
        Ok(m) if m.len() > MAX_FILE => return Err(std::io::Error::other("the file is too large")),
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    }
    let text = std::fs::read_to_string(path)?;
    Ok(text.lines().take(MAX_LINES).filter_map(parse).collect())
}

/// What each saved session shares now: the written path of every folder, and "changes allowed".
pub type Wanted = HashMap<String, Vec<(String, bool)>>;

/// The saved sessions as they are now, per agreements file ([`sessions_are`]). An agreement never holds more, in the file or
/// here: also when a file can't be written, or when a tab opened before the change remembers its own.
static NOW: Mutex<BTreeMap<PathBuf, Wanted>> = Mutex::new(BTreeMap::new());

fn now() -> MutexGuard<'static, BTreeMap<PathBuf, Wanted>> {
    NOW.lock().unwrap_or_else(|p| p.into_inner())
}

/// Takes away what `wanted` doesn't ask for (any more). `true`: something went.
fn narrow_one(a: &mut Agreement, wanted: &[(String, bool)]) -> bool {
    let before = a.folders.len();
    a.folders
        .retain(|f| wanted.iter().any(|(p, _)| *p == f.written));
    let mut went = a.folders.len() != before;
    for f in &mut a.folders {
        if f.changes && !wanted.iter().any(|(p, w)| *w && *p == f.written) {
            f.changes = false;
            went = true;
        }
    }
    went
}

fn narrow_to(a: &mut Agreement, wanted: Option<&Wanted>) -> bool {
    match wanted {
        Some(w) => narrow_one(a, w.get(&a.session).map_or(&[], Vec::as_slice)),
        None => false,
    }
}

/// Whether the person agreed to `wanted` before. A file that can't be read is no agreement.
pub fn agreed(path: &Path, wanted: &Agreement) -> bool {
    let now = now();
    let now = now.get(path);
    !wanted.session.is_empty()
        && read(path).is_ok_and(|all| {
            all.into_iter().any(|mut a| {
                narrow_to(&mut a, now);
                a.covers(wanted)
            })
        })
}

/// Whether the person agreed before to share something of this network share in this session: signing in there is nothing
/// new then. `share` is what [`places::network`] says.
pub fn knows_network(path: &Path, session: &str, share: &str) -> bool {
    let now = now();
    let now = now.get(path);
    !session.is_empty()
        && read(path).is_ok_and(|all| {
            all.into_iter()
                .filter(|a| a.session == session)
                .any(|mut a| {
                    narrow_to(&mut a, now);
                    a.folders
                        .iter()
                        .any(|f| places::network(&f.written, Os::Windows).as_deref() == Some(share))
                })
        })
}

enum Stop {
    Nothing,
    Io(std::io::Error),
}

impl From<std::io::Error> for Stop {
    fn from(e: std::io::Error) -> Stop {
        Stop::Io(e)
    }
}

/// Changes the file under the lock that every MyXterm takes, from what is in it at that moment. `change` returns whether
/// there is something to write.
fn rewrite(path: &Path, change: impl FnOnce(&mut Vec<Agreement>) -> bool) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let r = store::save_checked(path, store::Fingerprint::of(None), false, |disk| {
        let mut all = match disk {
            store::OnDisk::Unchanged | store::OnDisk::Changed(None) => Vec::new(),
            store::OnDisk::Changed(Some(b)) => {
                let text = std::str::from_utf8(&b).map_err(std::io::Error::other)?;
                text.lines().take(MAX_LINES).filter_map(parse).collect()
            }
        };
        if !change(&mut all) {
            return Err(Stop::Nothing);
        }
        let from = all.len().saturating_sub(MAX_LINES - 1);
        let text = all[from..]
            .iter()
            .fold(HEAD.to_string(), |t, a| t + &line(a));
        Ok(text.into_bytes())
    });
    match r {
        Ok(_) | Err(Stop::Nothing) => Ok(()),
        Err(Stop::Io(e)) => Err(e),
    }
}

/// Takes rights away. If that can't be written the whole file goes: being asked again is the smaller harm.
fn take_away(path: &Path, mut change: impl FnMut(&mut Agreement) -> bool) -> std::io::Result<()> {
    let mut run = |all: &mut Vec<Agreement>| {
        let mut went = false;
        for a in all.iter_mut() {
            went |= change(a);
        }
        all.retain(|a| !a.folders.is_empty());
        went
    };
    // Mostly there is nothing to do: then without the lock.
    if let Ok(mut all) = read(path)
        && !run(&mut all)
    {
        return Ok(());
    }
    rewrite(path, run).or_else(|_| std::fs::remove_file(path))
}

/// The saved sessions were loaded or changed: every agreement shrinks to what its session still asks for, and goes with its
/// session. What was taken away once is asked again, whoever puts it back into the sessions file (review R2 M2).
pub fn sessions_are(path: &Path, wanted: Wanted) -> std::io::Result<()> {
    let mut now = now();
    let r = take_away(path, |a| narrow_to(a, Some(&wanted)));
    now.insert(path.to_path_buf(), wanted);
    r
}

/// One session shares only this (in a tab that connects without a question).
pub fn narrow(path: &Path, session: &str, wanted: &[(String, bool)]) -> std::io::Result<()> {
    let _now = now();
    take_away(path, |a| a.session == session && narrow_one(a, wanted))
}

/// Remembers `a` in place of what was agreed for its session, as far as the saved session still asks for it.
pub fn remember(path: &Path, a: &Agreement) -> std::io::Result<()> {
    let now = now();
    let mut a = a.clone();
    narrow_to(&mut a, now.get(path));
    if a.session.is_empty() || a.folders.is_empty() {
        return Ok(());
    }
    rewrite(path, |all| {
        if all.contains(&a) {
            return false;
        }
        all.retain(|x| x.session != a.session);
        all.push(a);
        true
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(real: &str, written: &str, changes: bool) -> Agreed {
        Agreed {
            real: real.into(),
            written: written.into(),
            changes,
        }
    }

    fn a() -> Agreement {
        Agreement {
            session: "s-1".into(),
            host: "desk.example.test".into(),
            port: 3389,
            pin: Some([7; 32]),
            folders: vec![
                folder("/Users/me/Work\t%41\nx", "/work\t", true),
                folder("/Users/me/Отчёты", "/Users/me/Отчёты", false),
            ],
        }
    }

    #[test]
    fn an_agreement_comes_back_as_it_was() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("sub").join("rdp_folders.txt");
        assert!(!agreed(&p, &a()));
        remember(&p, &a()).unwrap();
        assert!(agreed(&p, &a()));
        assert_eq!(read(&p).unwrap(), [a()]);
        // One per session: the last one.
        let mut b = a();
        b.folders.pop();
        remember(&p, &b).unwrap();
        assert!(agreed(&p, &b) && !agreed(&p, &a()));
        let mut other = a();
        other.session = "s-2".into();
        remember(&p, &other).unwrap();
        assert!(agreed(&p, &b) && agreed(&p, &other));
        // The lock of the settings files, and nothing left over.
        assert_eq!(std::fs::read_dir(p.parent().unwrap()).unwrap().count(), 2);
    }

    fn wants(a: &Agreement) -> Wanted {
        let list = a.folders.iter().map(|f| (f.written.clone(), f.changes));
        Wanted::from([(a.session.clone(), list.collect())])
    }

    /// Review R2 M2: what was taken away in the saved session is gone from the file at once, and putting it back into the
    /// sessions file by other means doesn't bring the old yes back.
    #[test]
    fn what_was_taken_away_is_asked_again() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("f");
        let full = a();
        let mut read_only = a();
        read_only.folders[0].changes = false;
        let mut fewer = a();
        fewer.folders.remove(0);
        let other = Agreement {
            session: "s-2".into(),
            ..a()
        };
        for (what, now, left) in [
            ("read only", wants(&read_only), Some(&read_only)),
            ("removed", wants(&fewer), Some(&fewer)),
            ("deleted", Wanted::new(), None),
        ] {
            let _ = std::fs::remove_file(&p);
            let mut all = wants(&full);
            all.extend(wants(&other));
            sessions_are(&p, all.clone()).unwrap();
            remember(&p, &full).unwrap();
            remember(&p, &other).unwrap();
            sessions_are(&p, all.clone()).unwrap();
            assert!(agreed(&p, &full), "nothing changed, nothing went");

            let mut now = now.clone();
            now.extend(wants(&other));
            sessions_are(&p, now).unwrap();
            let kept: Vec<Agreement> = left.cloned().into_iter().chain([other.clone()]).collect();
            assert_eq!(read(&p).unwrap(), kept, "{what}");
            // A tab from before the change says what it knew.
            remember(&p, &full).unwrap();
            assert!(!agreed(&p, &full), "{what}, an old tab");
            // Back in the sessions file: edited, restored.
            sessions_are(&p, all).unwrap();
            assert!(!agreed(&p, &full), "{what}, put back");
            assert!(agreed(&p, &other), "{what}, another session");
        }
    }

    /// The same for one tab, which knows only its own folders. One that isn't there today stays agreed.
    #[test]
    fn a_tab_that_wants_less_takes_the_rest_away() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("f");
        narrow(&p, "s-1", &[]).unwrap();
        assert!(!p.exists(), "nothing to do, nothing made");
        remember(&p, &a()).unwrap();
        let mut list = wants(&a()).remove("s-1").unwrap();
        narrow(&p, "s-1", &list).unwrap();
        narrow(&p, "s-9", &[]).unwrap();
        assert_eq!(read(&p).unwrap(), [a()]);
        list[0].1 = false;
        narrow(&p, "s-1", &list).unwrap();
        assert!(!agreed(&p, &a()));
        narrow(&p, "s-1", &list[..1]).unwrap();
        assert_eq!(read(&p).unwrap()[0].folders.len(), 1);
    }

    /// Rights that can't be taken away in the file go with the file.
    #[cfg(unix)]
    #[test]
    fn a_file_that_cant_be_rewritten_goes() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("f");
        remember(&p, &a()).unwrap();
        // The lock can't be taken: it isn't a file.
        std::fs::remove_file(dir.path().join(".f.lock")).unwrap();
        std::fs::create_dir(dir.path().join(".f.lock")).unwrap();
        sessions_are(&p, Wanted::new()).unwrap();
        assert!(!p.exists());
    }

    #[test]
    fn a_network_share_is_known_for_its_session_only() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("f");
        let mut n = a();
        n.folders = vec![folder(r"\\?\UNC\dfs\y\x", r"\\Host\Share\x", false)];
        remember(&p, &n).unwrap();
        assert!(knows_network(&p, "s-1", r"\\host\share"));
        assert!(!knows_network(&p, "s-1", r"\\host\other"));
        assert!(!knows_network(&p, "s-2", r"\\host\share"));
        assert!(!knows_network(&p, "", r"\\host\share"));
    }

    #[test]
    fn anything_else_or_more_is_asked_again() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("f");
        remember(&p, &a()).unwrap();
        type Change = fn(&mut Agreement);
        let more: [(&str, Change); 7] = [
            ("another session", |a| a.session = "s-2".into()),
            ("another computer", |a| a.host = "evil.example.test".into()),
            ("another port", |a| a.port = 3390),
            ("another certificate", |a| a.pin = Some([8; 32])),
            ("no certificate of its own", |a| a.pin = None),
            ("another folder", |a| a.folders[1].real = "/Users/me".into()),
            ("more rights", |a| a.folders[1].changes = true),
        ];
        for (why, change) in more {
            let mut w = a();
            change(&mut w);
            assert!(!agreed(&p, &w), "{why}");
        }
        let mut less = a();
        less.folders[0].changes = false;
        less.folders.pop();
        assert!(agreed(&p, &less), "fewer folders, fewer rights");
        // An unsaved session has no name to agree under.
        let mut none = a();
        none.session.clear();
        remember(&p, &none).unwrap();
        assert!(!agreed(&p, &none));
    }

    #[test]
    fn a_damaged_line_agrees_to_nothing() {
        let good = line(&a());
        assert_eq!(parse(good.trim_end_matches('\n')), Some(a()));
        for bad in [
            "",
            "# s\th\t1\t-\tr/x\t/x",
            "s\th\t1\t-",
            "s\th\t1\t-\tr/x",
            "s\th\tx\t-\tr/x\t/x",
            "s\th\t1\tzz\tr/x\t/x",
            "s\th\t1\t-\tx/x\t/x",
            "s\th\t1\t-\t",
            "s\th\t1\t-\tr%4\t/x",
            "s\th\t1\t-\tr/x\t%ff",
        ] {
            assert_eq!(parse(bad), None, "{bad:?}");
        }
        let long = format!("s\th\t1\t{}\tr/x\t/x", "é".repeat(32));
        assert_eq!(parse(&long), None);
    }
}
