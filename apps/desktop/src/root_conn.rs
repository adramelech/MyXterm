//! Files as root (SFTP-101) as a file connection of its own: `sudo sftp-server` over the terminal's connection
//! ([`myxterm_files::root`]), its copies in `edit-admin`, and its end. It belongs to one Files panel, which shows it
//! instead of its own ([`crate::files_panel`]); the pane, its tabs and Commander never hold it, so nothing that takes a
//! pane's file connection can get at it.
//!
//! It never starts by itself: [`FileConn::start_root`] takes the proof of a press, a lost connection ends it, and the
//! terminal's reconnect doesn't bring it back.

use super::*;
use myxterm_files::root::{Press, RootStop, SudoAsked};
use myxterm_sshterm::{EngineLink, NoRoot};

/// What only the connection of Files as root has.
#[derive(Default)]
pub(super) struct RootFiles {
    /// The account and host key it was last started on: copies are saved only there.
    target: Option<String>,
    /// Said by the engine: the ACL and the SELinux label can be kept.
    pub(super) keeps: bool,
    /// While it is on, the terminal pane takes no typing.
    asked: SudoAsked,
    /// Another try to delete the copies that are in use.
    retry: Option<Task<()>>,
}

/// How long after the end the copies that couldn't be deleted are tried again; after that at every look at the copies.
const RETRY_AFTER: [u64; 5] = [1, 3, 10, 30, 60];

impl FileConn {
    /// The connection of Files as root beside `normal`, not started.
    pub(crate) fn as_root(normal: &Entity<FileConn>, cx: &mut Context<Self>) -> FileConn {
        let (label, environment) = {
            let n = normal.read(cx);
            (n.label.clone(), n.environment.clone())
        };
        let mut c = FileConn::blank(None, label, environment, cx);
        let normal = normal.read(cx);
        c.remote_host = normal.remote_host.clone();
        c.root = Some(RootFiles::default());
        c.edits = EditTable::of_root_files();
        #[cfg(test)]
        if let Some(root) = normal.edits.test_root() {
            c.edits = EditTable::root_files_in(root.join("admin"));
        }
        c
    }

    /// This is the connection of Files as root.
    pub(crate) fn is_root(&self) -> bool {
        self.root.is_some()
    }

    /// The terminal's connection, when it is the built-in engine's.
    pub(crate) fn engine_link(&self) -> Option<EngineLink> {
        self.link.clone()
    }

    /// Starts Files as root on `link`. `press`: a person asked for it, here and now. `Err`: why not, and nothing was
    /// sent. Copies that wait are saved only where they came from: with some, only the same account on the same host
    /// (its key) is taken.
    pub(crate) fn start_root(
        &mut self,
        link: &EngineLink,
        press: Press,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let (login, target) = link.root_login(press).map_err(|e| match e {
            NoRoot::NotUp => not_signed_in(),
            NoRoot::NobodyHere => tr!(
                "This terminal reconnected by itself. Take it back first: press Enter in it."
            )
            .to_string(),
            NoRoot::KeyReplaced => tr!(
                "This host's key was replaced just now. Files as root works from the next connection on: reconnect the terminal first."
            )
            .to_string(),
        })?;
        self.root_target(target)?;
        self.reset(tr!("Files as root was started again"));
        let root = self.root.get_or_insert_default();
        root.retry = None;
        root.asked = login.asked();
        let label = self.label.clone();
        self.run(|notify| Files::start_as_root(login, label, notify), cx);
        Ok(())
    }

    /// Binds this connection to `target`, unless copies of another one wait.
    fn root_target(&mut self, target: String) -> Result<(), String> {
        let root = self.root.get_or_insert_default();
        if !self.edits.items.is_empty() && root.target.as_ref().is_some_and(|t| *t != target) {
            return Err(tr!(
                safety,
                "The terminal is signed in to another server or account than the changed copies came from, so they can't be saved. Stop tracking them, or sign in there again."
            )
            .into());
        }
        root.target = Some(target);
        Ok(())
    }

    /// Ends Files as root: the engine goes (its channels close, so `sftp-server` and `sudo` end), unchanged copies are
    /// deleted at once, changed ones wait for Discard or for Files as root on the same host.
    pub(crate) fn end_root(&mut self, why: String, cx: &mut Context<Self>) {
        if !self.is_root() || matches!(self.conn, Conn::Unavailable(_)) {
            return;
        }
        self.reset(&why);
        self.conn = Conn::Unavailable(why);
        self.edits.drop_unchanged();
        self.retry_stuck(cx);
        cx.emit(ConnEvent::State);
        cx.notify();
    }

    /// Whether sudo is being asked for it.
    pub(crate) fn sudo_asked(&self) -> SudoAsked {
        (self.root.as_ref())
            .map(|r| r.asked.clone())
            .unwrap_or_default()
    }

    #[cfg(test)]
    pub(crate) fn set_sudo_asked(&mut self, asked: SudoAsked, cx: &mut Context<Self>) {
        self.root.get_or_insert_default().asked = asked;
        cx.emit(ConnEvent::State);
    }

    /// Files as root is on, or is being started.
    pub(crate) fn root_is_on(&self) -> bool {
        self.is_root() && !matches!(self.conn, Conn::Unavailable(_))
    }

    /// Nothing is left of it: no engine, no copy, nothing that couldn't be deleted.
    pub(crate) fn root_is_over(&self) -> bool {
        !self.root_is_on() && self.edits.items.is_empty() && self.edits.stuck().is_empty()
    }

    /// Tries again to delete the copies an editor held, a few times and then no more by itself.
    fn retry_stuck(&mut self, cx: &mut Context<Self>) {
        if self.edits.stuck().is_empty() {
            return;
        }
        let task = cx.spawn(async move |this, cx| {
            for s in RETRY_AFTER {
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(s))
                    .await;
                let left = this.update(cx, |c, cx| {
                    c.delete_stuck(cx);
                    !c.edits.stuck().is_empty()
                });
                if !matches!(left, Ok(true)) {
                    break;
                }
            }
        });
        if let Some(root) = &mut self.root {
            root.retry = Some(task);
        }
    }

    /// Tries now (the button, and each look at the copies).
    pub(crate) fn delete_stuck(&mut self, cx: &mut Context<Self>) {
        if self.edits.stuck().is_empty() {
            return;
        }
        self.edits.delete_stuck();
        cx.emit(ConnEvent::State);
        cx.notify();
    }

    /// The events only Files as root has.
    pub(super) fn on_root_event(&mut self, e: &Event, cx: &mut Context<Self>) -> bool {
        if self.is_root() && !self.root_is_on() {
            return true; // said before it ended
        }
        match e {
            Event::RootReady { keeps } => {
                self.root.get_or_insert_default().keeps = *keeps;
                true
            }
            Event::RootStopped(stop) => {
                let host = self.label.clone();
                self.end_root(stopped(stop, &host), cx);
                true
            }
            Event::Unavailable { reason } if self.is_root() => {
                self.end_root(tr!("Files as root ended: {why}", why = reason), cx);
                true
            }
            _ => false,
        }
    }
}

fn not_signed_in() -> String {
    tr!("Files as root uses the terminal's connection, and the terminal isn't signed in.").into()
}

/// Why it ended or never started.
fn stopped(stop: &RootStop, host: &str) -> String {
    match stop {
        RootStop::Cancelled => tr!("Files as root was cancelled.").into(),
        RootStop::NoSudo => tr!(
            "No sudo that can be trusted on {host}: it isn't installed, or someone other than root can change it or a folder it is in.",
            host = host
        ),
        RootStop::NoServer => tr!(
            "There is no sftp-server program on {host} that only root can change, so files can't be opened as root.",
            host = host
        ),
        RootStop::NotAllowed => tr!(
            "sudo on {host} doesn't let this account run what Files as root needs.",
            host = host
        ),
        RootStop::NeedsTerminal => tr!(
            "sudo on {host} only works in a terminal (requiretty), so Files as root can't use it.",
            host = host
        ),
        RootStop::WrongPassword => tr!("sudo on {host} didn't take the password.", host = host),
        RootStop::Silent => tr!("sudo on {host} said nothing for two minutes.", host = host),
        RootStop::NotRoot => tr!(
            "sudo on {host} ran the program, but not as root. Nothing was opened.",
            host = host
        ),
        RootStop::Idle => trn!(
            n = myxterm_files::root::ROOT_IDLE.as_secs() / 60,
            one = "Files as root ended: it wasn't used for {n} minute.",
            other = "Files as root ended: it wasn't used for {n} minutes."
        ),
        RootStop::Failed(why) => tr!("Files as root ended: {why}", why = why),
    }
}
