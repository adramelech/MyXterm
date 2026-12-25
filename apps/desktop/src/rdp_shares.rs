//! Shared folders of an RDP tab (PROTO-107; docs/design/RDP_FOLDERS_GATEWAY.md §9 and §14): what is shared, whether the
//! person has to be asked, and the words. The file work and its rules are `myxterm-rdp-folders`.
//!
//! A sessions file alone shares nothing: without an agreement kept on this computer (`rdp_folders.txt`) the tab asks
//! before it connects. PROD sessions and wide folders ask in every tab.

use myxterm_l10n::{tr, trn};
use myxterm_rdp::proto::FolderState;
use myxterm_rdp_folders::approvals::Agreement;
use myxterm_rdp_folders::{Changes, Env, Folders, OpenFailure, Opened, Place, Spec, places};
use myxterm_sessions::SharedFolder;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

/// All folders together have this long to open.
pub(crate) const OPEN_TIME: Duration = Duration::from_secs(15);
/// "Stop anyway?" stays this long.
pub(crate) const ARMED: Duration = Duration::from_secs(10);

/// Only for a saved session: an agreement needs a session to belong to.
pub(crate) fn agreements_path() -> Option<PathBuf> {
    if std::env::var_os("MYXTERM_DEMO").is_some() {
        return None;
    }
    myxterm_sessions::data_dir().map(|d| d.join("rdp_folders.txt"))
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
    /// Folders that couldn't be opened, said in one line each.
    pub failed: Vec<String>,
}

impl std::fmt::Debug for Ready {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Ready({} of {})",
            self.opened.len(),
            self.opened.len() + self.failed.len()
        )
    }
}

impl Ready {
    /// Opens the folders: off the UI thread, and at most [`OPEN_TIME`].
    pub fn open(specs: &[Spec]) -> Ready {
        let mut ready = Ready::default();
        for (r, s) in myxterm_rdp_folders::open_all(specs, &env(true), OPEN_TIME)
            .into_iter()
            .zip(specs)
        {
            match r {
                Ok(o) => ready.opened.push(o),
                Err(why) => ready.failed.push(failure_text(&short(&s.path), why)),
            }
        }
        ready
    }

    /// Real path and rights of each.
    pub fn list(&self) -> Vec<(String, bool)> {
        self.opened
            .iter()
            .map(|o| (o.real.clone(), o.changes))
            .collect()
    }

    fn wide(&self) -> bool {
        self.opened.iter().any(|o| o.place.wide())
    }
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
}

impl Shares {
    pub fn new(folders: &[SharedFolder]) -> Shares {
        Shares {
            wanted: specs(folders),
            // A test never reads or writes the person's own file.
            file: if cfg!(test) { None } else { agreements_path() },
            ..Shares::default()
        }
    }

    /// Whether the person has to be asked before `ready` is shared. `known`: the agreements file covers `wanted`.
    pub fn must_ask(&self, ready: &Ready, prod: bool, wanted: &Agreement, known: bool) -> bool {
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

/// "Shares 2 folders · 1 can be changed".
pub(crate) fn strip_text(list: &[(String, bool)]) -> String {
    let n = list.len();
    let mut s = trn!(
        safety,
        n = n,
        one = "Shares {n} folder",
        other = "Shares {n} folders"
    );
    let w = list.iter().filter(|(_, w)| *w).count();
    if w > 0 {
        s.push_str(" · ");
        s.push_str(&trn!(
            safety,
            n = w,
            one = "{n} can be changed",
            other = "{n} can be changed"
        ));
    }
    s
}

/// The strip's tooltip while folders are shared.
pub(crate) fn tip_text(l: &Live) -> String {
    let mut s = String::new();
    for (name, changes) in &l.list {
        s.push_str(&line(name, *changes));
        s.push('\n');
    }
    let Changes {
        created,
        changed,
        deleted,
        renamed,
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
mod tests {
    use super::*;
    use myxterm_rdp_folders::approvals;

    fn ready(dir: &std::path::Path, changes: bool) -> Ready {
        Ready::open(&[Spec {
            path: dir.to_path_buf(),
            changes,
        }])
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
        let dir = tempfile::tempdir().unwrap();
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

    #[test]
    fn nothing_opened_is_no_question() {
        let dir = tempfile::tempdir().unwrap();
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
        assert_eq!(strip_text(&list), "Shares 2 folders · 1 can be changed");
        assert_eq!(strip_text(&list[..1]), "Shares 1 folder");
    }
}
