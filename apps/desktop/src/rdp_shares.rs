//! Shared folders of an RDP tab (PROTO-107; docs/design/RDP_FOLDERS_GATEWAY.md §9 and §14): what is shared, whether the
//! person has to be asked, and the words. The file work and its rules are `myxterm-rdp-folders`.
//!
//! A sessions file alone shares nothing: without an agreement kept on this computer (`rdp_folders.txt`) the tab asks
//! before it connects. PROD sessions and wide folders ask in every tab.

use myxterm_l10n::{tr, trn};
use myxterm_rdp::proto::FolderState;
use myxterm_rdp_folders::approvals::{self, Agreed, Agreement, Wanted};
use myxterm_rdp_folders::{Changes, Env, Folders, OpenFailure, Opened, Place, Spec, places};
use myxterm_sessions::{Entry, SharedFolder};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

/// All folders together have this long to open.
pub(crate) const OPEN_TIME: Duration = Duration::from_secs(15);
/// "Stop anyway?" stays this long.
pub(crate) const ARMED: Duration = Duration::from_secs(10);

const AGREEMENTS: &str = "rdp_folders.txt";

/// Only for a saved session: an agreement needs a session to belong to.
pub(crate) fn agreements_path() -> Option<PathBuf> {
    if std::env::var_os("MYXTERM_DEMO").is_some() {
        return None;
    }
    myxterm_sessions::data_dir().map(|d| d.join(AGREEMENTS))
}

/// The session store's watcher: an agreement never says more than its saved session, whichever way that was edited,
/// deleted, restored or merged (review R2 M2).
pub(crate) fn sessions_saved(sessions: &Path, entries: &[Entry]) {
    let wanted: Wanted = entries
        .iter()
        .filter(|e| !e.desktop.shared_folders.is_empty())
        .map(|e| (e.id.clone(), listed(&specs(&e.desktop.shared_folders))))
        .collect();
    let file = sessions.with_file_name(AGREEMENTS);
    if let Err(e) = approvals::sessions_are(&file, wanted) {
        eprintln!("myxterm: {AGREEMENTS} can't be written or removed: {e}"); // l10n: not-ui stderr log
    }
}

/// The folders as an agreement names them: by the path they are opened with.
pub(crate) fn listed(specs: &[Spec]) -> Vec<(String, bool)> {
    specs.iter().map(|s| (written(s), s.changes)).collect()
}

fn written(s: &Spec) -> String {
    s.path.to_string_lossy().into_owned()
}

/// This person's places. `real`: with links resolved (that reads the disk: off the UI thread).
pub(crate) fn env(real: bool) -> Env {
    let text = |p: PathBuf| {
        if real {
            std::fs::canonicalize(&p).unwrap_or(p)
        } else {
            p
        }
        .to_string_lossy()
        .into_owned()
    };
    Env {
        home: crate::platform::home_dir().map(text),
        own: [
            myxterm_sessions::data_dir(),
            crate::platform::cache_dir(),
            myxterm_paths::config_dir(),
            myxterm_paths::cache_dir(),
        ]
        .into_iter()
        .flatten()
        .map(text)
        .collect(),
    }
}

/// A folder of the sessions file as a full path (`~` is the home folder).
pub(crate) fn full_path(path: &str) -> PathBuf {
    let path = path.trim();
    if let Some(rest) = path.strip_prefix('~')
        && (rest.is_empty() || rest.starts_with(['/', '\\']))
        && let Some(home) = crate::platform::home_dir()
    {
        return home.join(rest.trim_start_matches(['/', '\\']));
    }
    PathBuf::from(path)
}

/// What kind of place it is, by its name alone: for the editor. The tab judges the opened folder.
pub(crate) fn place_by_name(path: &str) -> Place {
    places::classify(
        &full_path(path).to_string_lossy(),
        false,
        places::Os::HERE,
        &env(false),
    )
}

pub(crate) fn specs(folders: &[SharedFolder]) -> Vec<Spec> {
    folders
        .iter()
        .take(myxterm_rdp::folders::MAX_SHARES)
        .map(|f| Spec {
            path: full_path(&f.path),
            changes: f.changes,
        })
        .collect()
}

/// The last name of a path, for a message.
pub(crate) fn short(path: &std::path::Path) -> String {
    let name = path.file_name().unwrap_or(path.as_os_str());
    myxterm_rdp_folders::names::drive_name(&name.to_string_lossy(), &[])
}

/// Why this place is marked, for the editor and the question.
pub(crate) fn place_text(p: Place) -> Option<&'static str> {
    Some(match p {
        Place::Ordinary => return None,
        Place::Home => tr!(
            safety,
            "This is your whole home folder. MyXterm asks before each tab shares it."
        ),
        Place::Disk => tr!(
            safety,
            "This is a whole disk. MyXterm asks before each tab shares it."
        ),
        Place::Private => tr!(
            safety,
            "Programs keep keys, passwords or settings here. MyXterm asks before each tab shares it."
        ),
        Place::System => tr!(
            safety,
            "This folder belongs to the operating system. MyXterm asks before each tab shares it."
        ),
        Place::Own => tr!(
            safety,
            "MyXterm keeps its own files here. It can't be shared."
        ),
    })
}

/// Why "Allow changes" can't be ticked.
pub(crate) fn no_changes_text(p: Place) -> Option<&'static str> {
    Some(match p {
        Place::Ordinary | Place::Own => return None,
        Place::Home => tr!(
            safety,
            "Changes can't be allowed for your whole home folder. Share a folder inside it instead."
        ),
        Place::Disk => tr!(
            safety,
            "Changes can't be allowed for a whole disk. Share a folder inside it instead."
        ),
        Place::Private | Place::System => tr!(
            safety,
            "Changes can't be allowed for a folder with keys or settings. Share another folder instead."
        ),
    })
}

fn failure_text(name: &str, why: OpenFailure) -> String {
    match why {
        OpenFailure::NotFound => tr!("Folder not found: {name}", name = name),
        OpenFailure::Denied if cfg!(target_os = "macos") => tr!(
            "No access to {name}. Allow MyXterm in System Settings > Privacy & Security > Files and Folders.",
            name = name
        ),
        OpenFailure::Denied => tr!("No access to {name}", name = name),
        OpenFailure::NotFolder => tr!("Not a folder: {name}", name = name),
        OpenFailure::NoAnswer => tr!("{name} didn't answer in time.", name = name),
        OpenFailure::Own => tr!(
            safety,
            "{name} holds MyXterm's own files and is never shared.",
            name = name
        ),
    }
}

/// The folders of one connection while the question is on the card, or on the way to the helper.
#[derive(Default)]
pub(crate) struct Ready {
    pub opened: Vec<Opened>,
    /// Folders on another computer that nobody agreed to yet: not even opened before the answer, because opening them
    /// signs in there.
    pub held: Vec<Spec>,
    /// Folders that couldn't be opened, said in one line each.
    pub failed: Vec<String>,
}

impl std::fmt::Debug for Ready {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Ready({} of {})",
            self.opened.len(),
            self.opened.len() + self.held.len() + self.failed.len()
        )
    }
}

impl Ready {
    /// Opens the folders that `hold` doesn't keep back: off the UI thread, and at most [`OPEN_TIME`].
    pub fn open(specs: &[Spec], hold: impl Fn(&Spec) -> bool) -> Ready {
        let mut ready = Ready::default();
        let (held, specs): (Vec<Spec>, Vec<Spec>) = specs.iter().cloned().partition(hold);
        ready.held = held;
        for (r, s) in myxterm_rdp_folders::open_all(&specs, &env(true), OPEN_TIME)
            .into_iter()
            .zip(&specs)
        {
            match r {
                Ok(o) => ready.opened.push(o),
                Err(why) => ready.failed.push(failure_text(&short(&s.path), why)),
            }
        }
        ready
    }

    pub fn list(&self) -> Vec<Agreed> {
        self.opened
            .iter()
            .map(|o| Agreed {
                real: o.real.clone(),
                written: o.written.clone(),
                changes: o.changes,
            })
            .collect()
    }

    /// Whether the yes to `asked` is a yes to this too: the same folders, and those that were held back if they turned
    /// out to be ordinary ones.
    pub fn as_asked(&self, asked: &Ready) -> bool {
        let shown = asked.list();
        self.list().iter().zip(&self.opened).all(|(a, o)| {
            shown.contains(a)
                || (!o.place.wide() && asked.held.iter().any(|s| written(s) == a.written))
        })
    }

    /// The question's list: what can be changed first, then the wide ones, so that nothing important is only below the
    /// edge.
    pub fn lines(&self) -> Vec<Line> {
        let opened = self.opened.iter().map(|o| Line {
            name: line(&o.name, o.changes),
            path: o.real.clone(),
            note: place_text(o.place),
            changes: o.changes,
        });
        let held = self.held.iter().map(|s| Line {
            name: line(&short(&s.path), s.changes),
            path: written(s),
            note: Some(tr!(
                safety,
                "Network folder: it is opened when you agree. This computer may sign in there with your account."
            )),
            changes: s.changes,
        });
        let mut all: Vec<Line> = opened.chain(held).collect();
        all.sort_by_key(|l| (!l.changes, l.note.is_none()));
        all
    }

    fn wide(&self) -> bool {
        self.opened.iter().any(|o| o.place.wide())
    }
}

/// One folder in the question.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Line {
    pub name: String,
    pub path: String,
    pub note: Option<&'static str>,
    pub changes: bool,
}

/// "5 folders · 2 can be changed", above the question's list: true for all of it, also for what has to be scrolled to.
pub(crate) fn count_text(lines: &[Line]) -> String {
    let mut s = crate::workspace::folders_n(lines.len());
    s.push_str(&changed_text(lines.iter().filter(|l| l.changes).count()));
    s
}

/// The folders a tab shares now.
pub(crate) struct Live {
    pub folders: Arc<Folders>,
    /// Name on the remote computer and rights.
    pub list: Vec<(String, bool)>,
    pub state: FolderState,
}

/// A tab's sharing. "Off" is for this tab's life: nothing but a new tab shares again.
#[derive(Default)]
pub(crate) struct Shares {
    pub wanted: Vec<Spec>,
    pub off: bool,
    /// What the person agreed to in this tab.
    agreed: Option<Agreement>,
    /// Where agreements are kept.
    pub file: Option<PathBuf>,
    pub live: Option<Live>,
    /// "Stop anyway?" until then.
    pub armed: Option<std::time::Instant>,
    /// The helper's queue was full when it was stopped: sent before anything that waits in the outbox.
    pub stop_unsent: bool,
    /// To remember when the connection is up (then its certificate is known).
    pub to_remember: Option<Agreement>,
    /// The agreements file covered this connection. It may hold more than the session asks for: that goes when the
    /// connection is up.
    pub known: bool,
    /// Paths as on Windows, where opening a network path signs in.
    #[cfg(test)]
    pub as_windows: bool,
}

impl Shares {
    pub fn new(folders: &[SharedFolder]) -> Shares {
        Shares {
            wanted: if myxterm_rdp_folders::SUPPORTED {
                specs(folders)
            } else {
                Vec::new()
            },
            // A test never reads or writes the person's own file.
            file: if cfg!(test) { None } else { agreements_path() },
            ..Shares::default()
        }
    }

    /// Whether the person has to be asked before `ready` is shared. `known`: the agreements file covers `wanted`.
    pub fn must_ask(&self, ready: &Ready, prod: bool, wanted: &Agreement, known: bool) -> bool {
        if !ready.held.is_empty() {
            return true;
        }
        if ready.opened.is_empty() {
            return false;
        }
        let here = self.agreed.as_ref().is_some_and(|a| {
            // Agreed before the certificate was trusted in this tab: that was the person's own next step.
            let pin = a.pin.or(wanted.pin);
            Agreement { pin, ..a.clone() }.covers(wanted)
        });
        !here && (prod || ready.wide() || !known)
    }

    /// Whether a folder has to wait for the answer: a network path nobody agreed to in this tab or in `session` before.
    pub fn hold(&self, session: &str) -> impl Fn(&Spec) -> bool + Send + use<> {
        #[cfg(test)]
        let windows = self.as_windows || cfg!(windows);
        #[cfg(not(test))]
        let windows = cfg!(windows);
        let os = if windows {
            places::Os::Windows
        } else {
            places::Os::HERE
        };
        let here: Vec<String> = (self.agreed.iter())
            .flat_map(|a| a.folders.iter().map(|f| f.written.clone()))
            .collect();
        let (file, session) = (self.file.clone(), session.to_string());
        move |s| {
            let path = written(s);
            places::network(&path, os).is_some_and(|share| {
                !here.contains(&path)
                    && !file
                        .as_ref()
                        .is_some_and(|f| approvals::knows_network(f, &session, &share))
            })
        }
    }

    /// "Connect and share".
    pub fn agree(&mut self, ready: &Ready, prod: bool, a: Agreement) {
        self.agreed = Some(a.clone());
        // Asked in every tab anyway: nothing to remember.
        self.to_remember = (!prod && !ready.wide()).then_some(a);
    }

    /// The connection's sharing ends with it.
    pub fn end(&mut self) {
        if let Some(l) = self.live.take() {
            l.folders.stop();
        }
        self.armed = None;
        self.stop_unsent = false;
        self.to_remember = None;
        self.known = false;
    }

    /// Whether something is shared right now.
    pub fn sharing(&self) -> bool {
        (self.live.as_ref())
            .is_some_and(|l| matches!(l.state, FolderState::Waiting | FolderState::Shared))
    }
}

/// "Reports (read only)".
pub(crate) fn line(name: &str, changes: bool) -> String {
    if changes {
        tr!(safety, "{name} (changes allowed)", name = name)
    } else {
        tr!(safety, "{name} (read only)", name = name)
    }
}

/// "Shares 2 folders · 1 can be changed". "Offers …" until the remote computer has taken them: it has no drive before that.
pub(crate) fn strip_text(list: &[(String, bool)], state: FolderState) -> String {
    let n = list.len();
    let mut s = if state == FolderState::Shared {
        trn!(
            safety,
            n = n,
            one = "Shares {n} folder",
            other = "Shares {n} folders"
        )
    } else {
        trn!(
            safety,
            n = n,
            one = "Offers {n} folder",
            other = "Offers {n} folders"
        )
    };
    s.push_str(&changed_text(list.iter().filter(|(_, w)| *w).count()));
    s
}

/// " · 2 can be changed", or nothing.
fn changed_text(n: usize) -> String {
    if n == 0 {
        return String::new();
    }
    let t = trn!(
        safety,
        n = n,
        one = "{n} can be changed",
        other = "{n} can be changed"
    );
    format!(" · {t}")
}

/// The strip's tooltip while folders are shared.
pub(crate) fn tip_text(l: &Live) -> String {
    let mut s = String::new();
    if l.state != FolderState::Shared {
        s.push_str(tr!(
            "The remote computer hasn't taken the folders yet. If it stays like this, reconnect."
        ));
        s.push('\n');
    }
    for (name, changes) in &l.list {
        s.push_str(&line(name, *changes));
        s.push('\n');
    }
    let Changes {
        created,
        changed,
        deleted,
        renamed,
        fetched,
    } = l.folders.changes();
    if created + changed + deleted + renamed > 0 {
        s.push_str(&tr!(
            safety,
            "Changed by the remote computer so far: {created} created, {changed} changed, {renamed} renamed, {deleted} deleted.",
            created = created,
            changed = changed,
            renamed = renamed,
            deleted = deleted
        ));
        s.push('\n');
    }
    if fetched > 0 {
        s.push_str(&trn!(
            n = fetched as usize,
            one = "{n} file was downloaded from the cloud because the remote computer opened it.",
            other =
                "{n} files were downloaded from the cloud because the remote computer opened them."
        ));
        s.push('\n');
    }
    s.push_str(tr!(
        "Links and special files aren't shown there. Click to stop sharing in this tab."
    ));
    s
}

/// The sharing ended or never began: strip word and tooltip.
pub(crate) fn ended_text(s: FolderState) -> Option<(&'static str, &'static str)> {
    Some(match s {
        FolderState::Waiting | FolderState::Shared => return None,
        FolderState::Refused => (
            tr!("Folders not accepted"),
            tr!(
                "The remote computer doesn't accept shared folders. Its administrator may have switched drive redirection off."
            ),
        ),
        FolderState::Stopped => (
            tr!(ctx = "remote desktop", "Sharing stopped"),
            tr!(
                "No folder of this computer is shared in this tab. Open the session again to share."
            ),
        ),
        FolderState::Broken => (
            tr!(ctx = "remote desktop", "Sharing stopped"),
            tr!(
                safety,
                "Sharing stopped: the remote computer sent something unexpected. The desktop works as usual."
            ),
        ),
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A new folder of the kind that can be shared with changes: Windows' own one for temporary files is among the settings (AppData).
    pub(crate) fn ordinary_dir() -> tempfile::TempDir {
        if cfg!(windows) {
            let exe = std::env::current_exe().unwrap();
            tempfile::tempdir_in(exe.parent().unwrap()).unwrap()
        } else {
            tempfile::tempdir().unwrap()
        }
    }

    fn ready(dir: &std::path::Path, changes: bool) -> Ready {
        let spec = Spec {
            path: dir.to_path_buf(),
            changes,
        };
        Ready::open(&[spec], |_| false)
    }

    fn wanted(r: &Ready, pin: Option<[u8; 32]>) -> Agreement {
        Agreement {
            session: "s-1".into(),
            host: "desk.example.test".into(),
            port: 3389,
            pin,
            folders: r.list(),
        }
    }

    /// R1 M4: a sessions file alone shares nothing, also not a narrow folder; one yes is enough for this computer and
    /// this certificate; PROD asks in every tab.
    #[test]
    fn a_tab_asks_until_somebody_agreed_here() {
        if !myxterm_rdp_folders::SUPPORTED {
            return;
        }
        let dir = ordinary_dir();
        let file = dir.path().join("agreed.txt");
        let shared = dir.path().join("Work");
        std::fs::create_dir(&shared).unwrap();
        let r = ready(&shared, true);
        assert_eq!((r.opened.len(), r.failed.len()), (1, 0));
        let a = wanted(&r, Some([1; 32]));
        let known = |a: &Agreement| approvals::agreed(&file, a);
        let mut tab = Shares::default();
        assert!(tab.must_ask(&r, false, &a, known(&a)));
        tab.agree(&r, false, a.clone());
        assert!(!tab.must_ask(&r, false, &a, false), "this tab said yes");
        assert!(
            !tab.must_ask(&r, true, &a, false),
            "also when it became PROD"
        );
        let other_pin = wanted(&r, Some([2; 32]));
        assert!(tab.must_ask(&r, false, &other_pin, known(&other_pin)));
        // Said yes before the certificate was trusted.
        let mut first = Shares::default();
        first.agree(&r, false, wanted(&r, None));
        assert!(!first.must_ask(&r, false, &a, false));
        approvals::remember(&file, tab.to_remember.as_ref().unwrap()).unwrap();

        let second = Shares::default();
        assert!(!second.must_ask(&r, false, &a, known(&a)));
        assert!(second.must_ask(&r, true, &a, known(&a)), "PROD");
        assert!(second.must_ask(&r, false, &other_pin, known(&other_pin)));
        let other = dir.path().join("Other");
        std::fs::create_dir(&other).unwrap();
        let o = ready(&other, false);
        let more = wanted(&o, Some([1; 32]));
        assert!(second.must_ask(&o, false, &more, known(&more)));

        // PROD is never remembered.
        let mut prod = Shares::default();
        prod.agree(&r, true, a);
        assert!(prod.to_remember.is_none());
    }

    /// R2 M2, from the session editor's and the session list's side: the real session store, saved, edited, deleted.
    #[test]
    fn a_session_that_shares_less_takes_its_agreement_along() {
        if !myxterm_rdp_folders::SUPPORTED {
            return;
        }
        let dir = ordinary_dir();
        let work = dir.path().join("Work");
        std::fs::create_dir(&work).unwrap();
        let file = dir.path().join(AGREEMENTS);
        let mut store = myxterm_sessions::Store::load(dir.path().join("sessions.toml")).unwrap();
        store.watch(sessions_saved);
        let with = |changes| {
            vec![SharedFolder {
                path: work.to_string_lossy().into_owned(),
                changes,
            }]
        };
        let mut e = myxterm_sessions::entry("desk", "desk.example.test", None, None);
        e.kind = myxterm_sessions::Kind::Rdp;
        e.desktop.shared_folders = with(true);
        let id = store.add(e).unwrap();
        let r = ready(&work, true);
        let full = Agreement {
            session: id.clone(),
            ..wanted(&r, None)
        };
        let agree = || {
            approvals::remember(&file, &full).unwrap();
            assert!(approvals::agreed(&file, &full));
        };
        let set = |store: &mut myxterm_sessions::Store, folders| {
            let mut e = store.get(&id).unwrap().clone();
            e.desktop.shared_folders = folders;
            store.update(e).unwrap();
        };
        for less in [with(false), Vec::new()] {
            agree();
            let read_only = Agreement {
                folders: ready(&work, false).list(),
                ..full.clone()
            };
            let some = !less.is_empty();
            set(&mut store, less);
            assert_eq!(approvals::agreed(&file, &read_only), some);
            set(&mut store, with(true));
            assert!(!approvals::agreed(&file, &full), "put back");
        }
        // A rename of the session takes nothing away.
        agree();
        let mut e = store.get(&id).unwrap().clone();
        e.name = "other".into();
        store.update(e).unwrap();
        assert!(approvals::agreed(&file, &full));
        // Deleted, and put back by hand under the same id.
        let text = std::fs::read(dir.path().join("sessions.toml")).unwrap();
        assert!(store.remove(&id).unwrap());
        std::fs::write(dir.path().join("sessions.toml"), text).unwrap();
        let mut again = myxterm_sessions::Store::load(dir.path().join("sessions.toml")).unwrap();
        again.watch(sessions_saved);
        assert!(again.get(&id).is_some());
        assert!(!approvals::agreed(&file, &full));
    }

    /// R2 S7: the count is over all folders, and what can be changed is at the top wherever the file has it.
    #[test]
    fn the_question_names_the_important_folders_first() {
        if !myxterm_rdp_folders::SUPPORTED {
            return;
        }
        let dir = ordinary_dir();
        let list: Vec<Spec> = (0..8)
            .map(|i| {
                let path = dir.path().join(format!("F{i}"));
                std::fs::create_dir(&path).unwrap();
                Spec {
                    path,
                    changes: i == 7,
                }
            })
            .collect();
        let r = Ready::open(&list, |s| s.path.ends_with("F6"));
        assert_eq!((r.opened.len(), r.held.len()), (7, 1));
        let lines = r.lines();
        assert_eq!(count_text(&lines), "8 folders · 1 can be changed");
        assert_eq!(lines[0].name, "F7 (changes allowed)");
        assert_eq!(lines[1].name, "F6 (read only)");
        assert!(lines[1].note.is_some());
    }

    #[test]
    fn nothing_opened_is_no_question() {
        if !myxterm_rdp_folders::SUPPORTED {
            return;
        }
        let dir = ordinary_dir();
        let r = ready(&dir.path().join("gone"), false);
        assert_eq!(r.failed, ["Folder not found: gone"]);
        assert!(!Shares::default().must_ask(&r, true, &wanted(&r, None), false));
    }

    #[test]
    fn a_home_folder_is_said_to_be_one() {
        assert_eq!(place_by_name("~"), Place::Home);
        assert_eq!(place_by_name("~/.ssh"), Place::Private);
        assert_eq!(place_by_name("~/Reports/2026"), Place::Ordinary);
        assert!(no_changes_text(Place::Home).is_some());
        let list = [("A".to_string(), false), ("B".to_string(), true)];
        let now = FolderState::Shared;
        assert_eq!(
            strip_text(&list, now),
            "Shares 2 folders · 1 can be changed"
        );
        assert_eq!(strip_text(&list[..1], now), "Shares 1 folder");
        // No drive is there yet: it isn't said to be.
        let now = FolderState::Waiting;
        assert_eq!(
            strip_text(&list, now),
            "Offers 2 folders · 1 can be changed"
        );
        assert_eq!(strip_text(&list[..1], now), "Offers 1 folder");
    }
}
