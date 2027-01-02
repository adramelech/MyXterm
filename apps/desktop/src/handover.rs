//! `--session` and `--workspace` when a MyXterm is already running (discussion #464): that one gets the names and adds
//! tabs, this process prints a line and ends. The exchange is `myxterm-open-running`; here is who does what:
//!
//! - [`start`], first thing in `main`: the instance that gets the lock is the one others hand to. It decides from the
//!   lock and the answer alone: no settings, no store, no update step (review M4), so a hand-over never counts as a
//!   start of a freshly updated version;
//! - [`begin`], before the window: listen, and keep what comes until the window takes it;
//! - `Workspace::open_handed`: tabs that wait for Connect, behind the one in front. A request comes from another
//!   process, so it connects nothing, reads no password and moves no keyboard focus (review M1, S1).

use crate::cli::{self, Open};
use futures::channel::mpsc::UnboundedReceiver;
use myxterm_local_endpoint::Lock;
use myxterm_open_running::{Gate, Item, LOCK_FILE, Listening, Outcome, Refusal, Request, send};
use std::io::ErrorKind;
use std::path::Path;
use std::sync::{Arc, Mutex};

/// How this process goes on.
#[derive(Debug)]
pub(crate) enum Start {
    /// It handed over, or was asked wrongly: end with this code (see [`cli::HELP`]).
    Exit(i32),
    /// It opens its window.
    Window(Role),
}

/// Whether other processes can hand to this one.
#[derive(Debug)]
pub(crate) enum Role {
    /// No: a demo, or a data folder that can't be locked.
    Alone,
    /// Yes, at once with the lock; without it, when the instance that holds it ends.
    Listener(Option<Lock>),
}

const EXIT_USAGE: i32 = 2;
const EXIT_NO_ANSWER: i32 = 3;
pub(crate) const EXIT_REFUSED: i32 = 4;

/// Hands `r` over, or says how this process starts. `data`: the data folder; `None` for a demo, whose invented sessions
/// are nobody's target.
pub(crate) fn start(r: &cli::Request, data: Option<&Path>) -> Start {
    let Some(data) = data else {
        return Start::Window(Role::Alone);
    };
    match Lock::try_acquire(data, LOCK_FILE) {
        Ok(Some(lock)) => return Start::Window(Role::Listener(Some(lock))),
        Ok(None) => {}
        // The first start of all: nobody else can be running on it.
        Err(e) if e.kind() == ErrorKind::NotFound => return Start::Window(Role::Listener(None)),
        Err(e) => {
            eprintln!("myxterm: other starts can't open sessions in this window: {e}"); // l10n: not-ui stderr log
            return Start::Window(Role::Alone);
        }
    }
    if r.is_empty() || r.own_window() {
        return Start::Window(Role::Listener(None));
    }
    if !r.incomplete.is_empty() {
        crate::platform::attach_console();
        for o in &r.incomplete {
            eprintln!("myxterm: {o} needs a name after it."); // l10n: not-ui command line output
        }
        return Start::Exit(EXIT_USAGE);
    }
    let names = r.open.iter().filter_map(|o| match o {
        Open::Session(n) => Some(Item::Session(n.clone())),
        Open::Workspace(n) => Some(Item::Workspace(n.clone())),
        Open::Folder(_) => None, // has a window of its own, see above
    });
    let asked = Request {
        open: names.collect(),
        drop_terminal: r.drop_terminal,
        links: r.link.iter().cloned().collect(),
    };
    let (code, text) = match send(data, &asked) {
        Ok(o) => said(o),
        // It ended meanwhile: this process is the instance now.
        Err(lock) => return Start::Window(Role::Listener(Some(lock))),
    };
    crate::platform::attach_console();
    if code == 0 {
        println!("{text}");
    } else {
        eprintln!("myxterm: {text}");
    }
    Start::Exit(code)
}

/// The exit code and the line for `o`.
fn said(o: Outcome) -> (i32, &'static str) {
    // l10n: not-ui command line output
    match o {
        Outcome::NotListening => (
            EXIT_NO_ANSWER,
            "a MyXterm is running, but it takes no requests. --new opens a separate one.",
        ),
        Outcome::Sent => (0, "Sent to the MyXterm that is running."),
        Outcome::NoAnswer => (
            EXIT_NO_ANSWER,
            "the MyXterm that is running did not confirm. It may still open the tabs; --new opens a separate MyXterm.",
        ),
        Outcome::Refused(why) => (
            EXIT_REFUSED,
            match why {
                Refusal::Busy => "the MyXterm that is running has too many requests waiting.",
                Refusal::Quitting => {
                    "the MyXterm that is running is closing. Try again in a moment."
                }
                Refusal::Bad => {
                    "too many names, or a name that is too long or has control characters."
                }
                Refusal::Version => {
                    "the MyXterm that is running is another version. Restart it, or use --new."
                }
            },
        ),
    }
}

/// The endpoint and what came through it.
pub(crate) struct Inbox {
    /// Told to refuse at quit; dropped with the process.
    pub listening: Listening,
    pub gate: Arc<Gate>,
    pub requests: UnboundedReceiver<Request>,
}

/// From [`begin`] to the window.
static INBOX: Mutex<Option<Inbox>> = Mutex::new(None);

/// Listens for this run, before the window opens: another start right after this one finds it, and waits in the queue.
pub(crate) fn begin(role: Role, data: Option<&Path>) {
    let (Role::Listener(lock), Some(data)) = (role, data) else {
        return;
    };
    // The very first start: the folder every setting goes to, made now so its lock can exist.
    if lock.is_none() && !data.exists() && myxterm_paths::ensure_writable().is_ok() {
        let _ = std::fs::create_dir_all(data);
    }
    let gate = Arc::new(Gate::default());
    // Bounded by the gate: it refuses more than a few waiting requests.
    let (tx, requests) = futures::channel::mpsc::unbounded();
    let up = myxterm_open_running::listen(data, lock, gate.clone(), move |r| {
        let _ = tx.unbounded_send(r);
    });
    match up {
        Ok(listening) => {
            let inbox = Inbox {
                listening,
                gate,
                requests,
            };
            *INBOX.lock().unwrap_or_else(|p| p.into_inner()) = Some(inbox);
        }
        Err(e) => eprintln!("myxterm: other starts can't open sessions in this window: {e}"), // l10n: not-ui stderr log
    }
}

/// The toast about handed names, while it is on screen: further requests update it instead of stacking up.
#[derive(Default)]
pub(crate) struct Told {
    pub toast: u64,
    pub names: Vec<String>,
    pub tabs: usize,
    /// The first of the tabs: what Show shows.
    pub first: u64,
}

/// The requests of this run, if it listens: called once, by the workspace.
pub(crate) fn take() -> Option<Inbox> {
    INBOX.lock().unwrap_or_else(|p| p.into_inner()).take()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(args: &[&str]) -> cli::Request {
        cli::parse(args.iter().map(|s| s.to_string()))
    }

    #[test]
    fn who_hands_over_and_who_opens_a_window() {
        let d = tempfile::tempdir().unwrap();
        let dir = d.path();
        let names = read(&["--session", "a"]);
        assert!(matches!(start(&names, None), Start::Window(Role::Alone)));
        assert!(
            matches!(
                start(&names, Some(&dir.join("none"))),
                Start::Window(Role::Listener(None))
            ),
            "the first start of all"
        );
        // The first one is the instance, whatever it was asked for (review M5).
        let Start::Window(Role::Listener(Some(lock))) = start(&names, Some(dir)) else {
            panic!("alone here");
        };
        // Others open windows of their own when nothing was named, or with --new.
        for own in [read(&[]), read(&["--new", "--session", "a"])] {
            assert!(matches!(
                start(&own, Some(dir)),
                Start::Window(Role::Listener(None))
            ));
        }
        assert!(matches!(
            start(&read(&["--session"]), Some(dir)),
            Start::Exit(EXIT_USAGE)
        ));
        let gate = Arc::new(Gate::default());
        let (tx, rx) = std::sync::mpsc::channel();
        let up = myxterm_open_running::listen(dir, Some(lock), gate.clone(), move |r| {
            let _ = tx.send(r);
        })
        .unwrap();
        let before: Vec<_> = files(dir);
        let r = read(&["--workspace", "Night shift", "--session=Lab/web"]);
        assert!(matches!(start(&r, Some(dir)), Start::Exit(0)));
        assert_eq!(
            rx.recv().unwrap().open,
            [
                Item::Workspace("Night shift".into()),
                Item::Session("Lab/web".into())
            ]
        );
        assert_eq!(files(dir), before, "it leaves nothing behind (review M4)");
        gate.quit();
        assert!(matches!(start(&r, Some(dir)), Start::Exit(EXIT_REFUSED)));
        drop(up);
    }

    /// Everything in the data folder but the endpoint's own socket folder.
    fn files(dir: &Path) -> Vec<std::path::PathBuf> {
        let mut v: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| !p.ends_with("run"))
            .collect();
        v.sort();
        v
    }

    /// Review M4: nothing that counts starts or reads settings comes before the hand-over in `main`.
    #[test]
    fn the_hand_over_comes_first() {
        let main = include_str!("main.rs");
        let at = |s: &str| main.find(s).unwrap_or_else(|| panic!("{s}"));
        assert!(at("handover::start(") < at("\n    crash_reports();"));
        assert!(at("handover::start(") < at("updates::early_start()"));
        assert!(at("updates::early_start()") < at("handover::begin("));
        assert!(at("handover::begin(") < at("with_platform("));
    }

    #[test]
    fn every_answer_has_its_exit_code() {
        let codes: Vec<i32> = [
            Outcome::Sent,
            Outcome::NotListening,
            Outcome::NoAnswer,
            Outcome::Refused(Refusal::Busy),
            Outcome::Refused(Refusal::Version),
        ]
        .map(|o| said(o).0)
        .to_vec();
        assert_eq!(codes, [0, 3, 3, 4, 4]);
        for c in ["\n  0 ", "\n  2 ", "\n  3 ", "\n  4 "] {
            assert!(cli::HELP.contains(c), "{c} is in --help");
        }
    }
}
