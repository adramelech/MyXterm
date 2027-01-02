//! Reconnect after a dropped session (SSH-012, GAP_ANALYSIS_2026-11-28 rank 1): the pane's link state machine, the
//! PROD two-step, and the plan that re-opens the same session into the same pane.
//!
//! Rules (UI_SPEC §3.6, §5):
//! - The bar lives inside the pane; it is never a modal and never moves focus.
//! - Reconnect re-resolves the pane's **stored session id** (or, for an unsaved tab, the identity the pane was opened
//!   with). Nothing is read from screen text, and a saved session that now points somewhere else is refused, never
//!   silently followed.
//! - PROD panes need a second, deliberate press (like PROD multi-input and PROD remote desktops; RC2 S7.02 / S7.04):
//!   the first R, N, click on the bar's button or "Reconnect this tab" only arms and the bar says "PROD: press R
//!   again or click Reconnect to connect to …"; the same press again connects. Enter never reconnects a PROD pane
//!   (no keyboard default there; Enter on a focused bar button is that button's press). Esc disarms. A non-PROD pane
//!   runs on one press.
//! - Automatic reconnect (issue #327, `auto_reconnect.rs`, `workspace_auto.rs`) is off by default and never on PROD:
//!   only a lost link of a saved built-in-engine session, keys and the agent only, input held until acknowledged.
//! - Built-in-engine panes get a new connection with its own broker: the in-pane sign-in runs again and stored
//!   credentials go through the normal release rules. Nothing typed into the earlier connection is kept or resent.

use crate::connect::SshTarget;
use crate::terminal_view::{Identity, Launch};
use myxterm_l10n::tr;
use myxterm_sessions::{Entry, Kind};
use myxterm_terminal::Command;
use std::time::{Duration, Instant};

/// The reason a pane shows after the user's own Disconnect (not a lost connection).
pub fn by_user() -> &'static str {
    tr!("disconnected by you")
}

/// The reconnect bar after the user's own Disconnect: only R or the button reconnects.
pub fn by_user_bar() -> &'static str {
    tr!("Disconnected by you. Press R or click Reconnect to connect again.")
}

/// Where the pane's session is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// Running (or connecting: the identity strip shows that).
    Live,
    /// The process exited or the stream closed; the reconnect bar shows.
    Dropped,
    /// A reconnect was requested and is being opened.
    Reconnecting,
    /// The reconnect couldn't be started (the reason is in [`Link::error`]); the bar offers it again.
    Failed,
}

/// An action on the reconnect bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ask {
    Reconnect,
    /// Open the same session in a new tab (this pane stays as it is).
    Duplicate,
    Close,
}

/// What a press did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Press {
    /// Do it now.
    Run(Ask),
    /// PROD: armed; the same press again runs it.
    Armed(Ask),
    Ignored,
}

/// How long the pane must be quiet, and its bar on screen, before a key acts on the bar.
pub const KEY_QUIET: Duration = Duration::from_secs(1);

/// Keeps the rest of a typed line away from the reconnect bar (Fable FEWER_STEPS_R1, P3 M1). With the link gone in the
/// middle of `sudo systemctl restart app`, the `r` used to reconnect and what followed went to the new shell; on PROD
/// the second `r` of the word confirmed the first. A key acts on the bar only after [`KEY_QUIET`] without a key in the
/// pane and as long with the bar on screen in the focused window. Any other key clears an armed press, so the second
/// press of PROD needs no pause: nothing was typed since the first one.
#[derive(Debug, Clone, Copy, Default)]
pub struct KeyGuard {
    seen: Option<Instant>,
    key: Option<Instant>,
    refused: bool,
}

impl KeyGuard {
    /// A key went to the pane, live or not.
    pub fn typed(&mut self, now: Instant) {
        self.key = Some(now);
    }

    /// The bar was drawn in the focused window.
    pub fn shown(&mut self, now: Instant) {
        self.seen.get_or_insert(now);
    }

    /// The bar is gone: the next one starts over.
    pub fn gone(&mut self) {
        self.seen = None;
        self.refused = false;
    }

    /// Whether a bar key pressed now is meant for the bar. `armed`: the bar waits for the second press.
    pub fn admits(&mut self, now: Instant, armed: bool) -> bool {
        let quiet = |t: Instant| now.saturating_duration_since(t) >= KEY_QUIET;
        let ok = armed || (self.seen.is_some_and(quiet) && self.key.is_none_or(quiet));
        self.refused = !ok;
        ok
    }

    /// The last bar key was taken for typing: the bar says so.
    pub fn refused(&self) -> bool {
        self.refused
    }

    #[cfg(test)]
    pub fn age_for_test(&mut self) {
        let back = Instant::now() - KEY_QUIET * 2;
        self.seen = Some(back);
        self.key = self.key.map(|_| back);
    }
}

/// What the bar says after a key it took for typing.
pub fn keys_paused_text() -> &'static str {
    tr!("Keys are ignored while you type. Pause for a second, then press R.")
}

/// A reconnect for the workspace to open: always the session the pane was bound to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub session: Option<String>,
    pub attempt: u32,
}

/// One pane's link state.
#[derive(Debug, Clone)]
pub struct Link {
    session: Option<String>,
    prod: bool,
    phase: Phase,
    reason: Option<String>,
    error: Option<String>,
    armed: Option<Ask>,
    attempts: u32,
    /// The user ended the session (tab menu Disconnect): only R (no modifiers) or the button reconnects, so text
    /// typed into the dead pane never brings the session back by accident (owner test 2026-12-01).
    by_user: bool,
}

impl Default for Link {
    fn default() -> Self {
        Link {
            session: None,
            prod: false,
            phase: Phase::Live,
            reason: None,
            error: None,
            armed: None,
            attempts: 0,
            by_user: false,
        }
    }
}

impl Link {
    /// The saved session this pane shows (`None` for quick connect and default local tabs) and whether it is PROD.
    /// The session is set once when the pane is created and a reconnect never changes it; whether it is PROD
    /// follows the saved session ([`Link::set_prod`]).
    /// The saved session the pane is bound to.
    pub fn session(&self) -> Option<&str> {
        self.session.as_deref()
    }

    pub fn bind(&mut self, session: Option<String>, prod: bool) {
        self.session = session;
        self.prod = prod;
    }

    /// The bound session is PROD now, or no longer is (it was edited, or its environment label changed, while the
    /// pane was open: BUG-072). An armed press is dropped either way, so the bar never shows "press again" for a
    /// rule that has just changed: a pane that became PROD arms on its next press, one that stopped being PROD runs
    /// it.
    pub fn set_prod(&mut self, prod: bool) {
        if self.prod != prod {
            self.prod = prod;
            self.armed = None;
        }
    }

    pub fn phase(&self) -> Phase {
        self.phase
    }

    pub fn prod(&self) -> bool {
        self.prod
    }

    /// Why the session ended, as the stream or the process reported it.
    pub fn reason(&self) -> Option<&str> {
        self.reason.as_deref()
    }

    /// Why the last reconnect couldn't start.
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn armed(&self) -> Option<Ask> {
        self.armed
    }

    /// Something else was typed: the next press is a first one again.
    pub fn disarm(&mut self) {
        self.armed = None;
    }

    /// Reconnects started in this pane.
    pub fn attempts(&self) -> u32 {
        self.attempts
    }

    /// The bar is showing: dropped, or a reconnect failed.
    pub fn is_down(&self) -> bool {
        matches!(self.phase, Phase::Dropped | Phase::Failed)
    }

    /// The session ended. Repeated exit notices keep the first reason unless it had none.
    pub fn dropped(&mut self, reason: Option<String>) {
        match self.phase {
            Phase::Live | Phase::Reconnecting => {
                self.by_user = false;
                self.phase = Phase::Dropped;
                self.reason = reason;
                self.armed = None;
            }
            Phase::Dropped | Phase::Failed => {
                if self.reason.is_none() {
                    self.reason = reason;
                }
            }
        }
    }

    /// A bar button or its key (R, N) in the pane, or "Reconnect this tab" from the tab menu. Only while the bar
    /// shows. Close never needs arming (the session is already gone); Reconnect and Duplicate connect somewhere, so on
    /// PROD the first press arms (the bar says so) and only the same press again runs it (RC2 S7.02).
    pub fn press(&mut self, ask: Ask) -> Press {
        if !self.is_down() {
            return Press::Ignored;
        }
        if ask == Ask::Close {
            self.armed = None;
            return Press::Run(ask);
        }
        if self.prod && self.armed != Some(ask) {
            self.armed = Some(ask);
            return Press::Armed(ask);
        }
        self.armed = None;
        Press::Run(ask)
    }

    /// A plain key (no Ctrl/Alt/Cmd) in the pane while the bar shows: R reconnects, N duplicates as a new tab (PROD:
    /// the first press arms, the second runs), Enter reconnects except on PROD (no keyboard default there), Esc
    /// disarms.
    pub fn key(&mut self, key: &str) -> Press {
        if !self.is_down() {
            return Press::Ignored;
        }
        match key {
            "r" => self.press(Ask::Reconnect),
            "n" => self.press(Ask::Duplicate),
            "enter" if self.prod => Press::Ignored,
            "enter" => self.press(Ask::Reconnect),
            "escape" => {
                self.armed = None;
                Press::Ignored
            }
            _ => Press::Ignored,
        }
    }

    /// Starts a reconnect of the bound session (after [`Press::Run`]`(Reconnect)`).
    pub fn begin(&mut self) -> Option<Request> {
        if !self.is_down() {
            return None;
        }
        self.phase = Phase::Reconnecting;
        self.attempts += 1;
        self.error = None;
        self.armed = None;
        Some(Request {
            session: self.session.clone(),
            attempt: self.attempts,
        })
    }

    /// The new session is running in the pane.
    pub fn started(&mut self) {
        if self.phase == Phase::Reconnecting {
            self.phase = Phase::Live;
            self.reason = None;
            self.by_user = false;
        }
    }

    /// The user disconnected this live session on purpose (the bar says so; see [`Link::key_with`]).
    pub fn disconnected_by_user(&mut self) {
        let was_live = !self.is_down();
        self.dropped(Some(by_user().into()));
        if was_live {
            self.reason = Some(by_user().into());
            self.by_user = true;
        }
    }

    /// The session ended because the user disconnected it, not because the connection dropped.
    pub fn is_by_user(&self) -> bool {
        self.by_user
    }

    /// [`Link::key`] with the Shift state. After the user's own Disconnect only a plain R reconnects (PROD: R arms,
    /// then R again); every other key, Enter and N included, does nothing. A dropped connection keeps the full set.
    pub fn key_with(&mut self, key: &str, shift: bool) -> Press {
        if self.by_user && self.is_down() {
            return match key {
                "r" if !shift => self.press(Ask::Reconnect),
                "escape" => {
                    self.armed = None;
                    Press::Ignored
                }
                _ => Press::Ignored,
            };
        }
        self.key(key)
    }

    /// The reconnect couldn't be started; the bar shows `error` and offers it again.
    pub fn failed(&mut self, error: String) {
        if self.phase == Phase::Reconnecting {
            self.phase = Phase::Failed;
            self.error = Some(error);
        }
    }
}

/// Whether two identities name the same destination: same kind, user, host (case-insensitive), port, jump and container.
/// Engine and display details may differ.
pub fn same_destination(a: &Identity, b: &Identity) -> bool {
    // Without a port the system's ssh takes it from ~/.ssh/config, so that isn't always 22.
    // Without a user the built-in engine signs in as this computer's user.
    type Key<'a> = (
        Option<String>,
        String,
        Option<u16>,
        Option<&'a str>,
        Option<&'a myxterm_containers::Place>,
    );
    fn ssh_key(t: &SshTarget) -> Key<'_> {
        (
            (t.user.clone()).or_else(|| t.is_builtin().then(crate::connect::local_user).flatten()),
            t.host.to_ascii_lowercase(),
            t.port.or(t.is_builtin().then_some(22)),
            t.jump.as_deref(),
            t.container.as_deref(),
        )
    }
    match (a, b) {
        (Identity::Local { .. }, Identity::Local { .. }) => true,
        (Identity::Ssh(x), Identity::Ssh(y)) => ssh_key(x) == ssh_key(y),
        (Identity::Mosh { label: x, .. }, Identity::Mosh { label: y, .. }) => x == y,
        (Identity::Pod { place: x }, Identity::Pod { place: y }) => x == y,
        (Identity::Serial { port: x, .. }, Identity::Serial { port: y, .. }) => x == y,
        (Identity::Rlogin(x), Identity::Rlogin(y)) => x.same_destination(y),
        (
            Identity::Telnet {
                host: hx,
                port: px,
                via: vx,
            },
            Identity::Telnet {
                host: hy,
                port: py,
                via: vy,
            },
        ) => hx.eq_ignore_ascii_case(hy) && px == py && crate::telnet_via::same(vx, vy),
        _ => false,
    }
}

/// Destination text for messages.
fn describe(id: &Identity) -> String {
    match id {
        Identity::Local { shell } => format!("local {shell}"),
        Identity::Ssh(t) => t.place(),
        Identity::Mosh { label, .. } => format!("mosh {label}"),
        Identity::Pod { place } => place.name.clone(),
        Identity::Serial { port, .. } => port.clone(),
        Identity::Rlogin(p) => {
            let how = if p.is_command() { "rsh" } else { "rlogin" };
            match &p.via {
                Some(v) => format!(
                    "{how} {} {}",
                    p.place(),
                    tr!(ctx = "identity strip", "via {jump}", jump = v.name)
                ),
                None => format!("{how} {}", p.place()),
            }
        }
        Identity::Telnet { host, port, via } => match via {
            Some(v) => format!(
                "telnet {host}:{port} {}",
                tr!(ctx = "identity strip", "via {jump}", jump = v.name)
            ),
            None => format!("telnet {host}:{port}"),
        },
    }
}

/// How to re-open a pane, before any connection is made.
#[derive(Debug)]
pub enum Relaunch {
    /// A process on a PTY: local shell, system OpenSSH, mosh.
    Pty {
        cmd: Command,
        identity: Identity,
    },
    Telnet {
        host: String,
        port: u16,
        /// The TTYPE answer (TERM-126).
        term: String,
        via: Option<Box<crate::telnet_via::Through>>,
    },
    Serial(Box<Entry>),
    /// rlogin, rsh: opened from the saved session like the first time, so its switches are asked again (PROTO-101).
    Rlogin(Box<crate::rlogin::Plan>),
    /// Built-in Mosh client (PROTO-112): a new sign-in and a new server on the host.
    Mosh {
        label: String,
        run: Box<crate::mosh_tab::BuiltIn>,
    },
    /// Built-in SSH engine: a new connection and a new broker. Only the destination is carried over (the target has
    /// no secret fields); the sign-in runs again in the pane.
    Engine {
        target: SshTarget,
    },
}

impl Relaunch {
    /// The identity the re-opened pane will show (built-in engine: before the credential's user name is filled in,
    /// which [`crate::ssh_tab::prepare`] does the same way as the first open).
    pub fn identity(&self) -> Identity {
        match self {
            Relaunch::Pty { identity, .. } => identity.clone(),
            Relaunch::Telnet {
                host, port, via, ..
            } => Identity::Telnet {
                host: host.clone(),
                port: *port,
                via: via.clone(),
            },
            Relaunch::Serial(e) => Identity::Serial {
                port: myxterm_serial::preferred_path(e.serial.port.trim()),
                settings: crate::backends::line_words(&e.serial),
                break_len: crate::backends::break_duration(&e.serial),
            },
            Relaunch::Rlogin(p) => Identity::Rlogin(p.clone()),
            Relaunch::Mosh { label, run } => Identity::Mosh {
                label: label.clone(),
                run: crate::mosh_tab::MoshRun::BuiltIn(run.clone()),
            },
            Relaunch::Engine { target } => Identity::Ssh(target.clone()),
        }
    }
}

/// Plans the reconnect of a pane showing `current`, bound to saved session `session` (resolved by the caller to
/// `entry` from the store). `ssh_target` turns a saved entry into its SSH target (the workspace's resolver);
/// `local_default` is the default local shell; `sessions` holds the SSH session a Telnet session goes through. Refuses when the saved session is gone or now points elsewhere.
pub fn plan(
    current: &Identity,
    session: Option<&str>,
    entry: Option<&Entry>,
    ssh_target: impl Fn(&Entry) -> Result<SshTarget, String>,
    local_default: impl Fn() -> Command,
    sessions: &[Entry],
) -> Result<Relaunch, String> {
    if session.is_some() && entry.is_none() {
        return Err(tr!(
            "the saved session no longer exists; open the host again from Hosts or the sidebar"
        )
        .into());
    }
    let ssh = |target: SshTarget| {
        if target.is_builtin() {
            Relaunch::Engine { target }
        } else {
            Relaunch::Pty {
                cmd: target.command(),
                identity: Identity::Ssh(target),
            }
        }
    };
    let mosh = |identity: Identity| match identity {
        Identity::Mosh {
            label,
            run: crate::mosh_tab::MoshRun::BuiltIn(run),
        } => Relaunch::Mosh { label, run },
        Identity::Mosh {
            run: crate::mosh_tab::MoshRun::System(ref cmd),
            ..
        } => Relaunch::Pty {
            cmd: cmd.clone(),
            identity,
        },
        _ => unreachable!("only for Mosh"),
    };
    let relaunch = match (current, entry) {
        (Identity::Local { .. }, Some(e)) if e.kind == Kind::Local => {
            let (cmd, shell, _) = crate::shells::session_command(e);
            Relaunch::Pty {
                cmd,
                identity: Identity::Local { shell },
            }
        }
        (Identity::Local { .. }, None) => Relaunch::Pty {
            cmd: local_default(),
            identity: current.clone(),
        },
        (Identity::Ssh(_), Some(e)) if e.kind == Kind::Ssh => ssh(ssh_target(e)?),
        // A files-only connection gets a mark of its own each time (SFTP-110).
        (Identity::Ssh(t), None) if t.files.is_some() => ssh(t.for_files()),
        (Identity::Ssh(t), None) => ssh(t.clone()),
        (Identity::Mosh { .. }, Some(e)) if e.kind == Kind::Mosh => {
            mosh(crate::mosh_tab::identity(e)?)
        }
        // By now another pod may have the name; only the list asks for its UID.
        (Identity::Pod { .. }, _) => {
            return Err(tr!("open it again from the list of pods").into());
        }
        (Identity::Mosh { .. }, None) => mosh(current.clone()),
        (Identity::Telnet { .. }, Some(e)) if e.kind == Kind::Telnet => Relaunch::Telnet {
            host: e.host.trim().to_string(),
            port: e.port.unwrap_or(myxterm_sessions::TELNET_PORT),
            term: e
                .term_type()
                .unwrap_or(myxterm_sessions::DEFAULT_TERM)
                .to_string(),
            via: crate::telnet_via::of(e, sessions)?,
        },
        (Identity::Telnet { host, port, via }, None) => Relaunch::Telnet {
            host: host.clone(),
            port: *port,
            term: myxterm_sessions::DEFAULT_TERM.to_string(),
            via: via.clone(),
        },
        (Identity::Rlogin(_), Some(e)) if e.kind == Kind::Rlogin => {
            Relaunch::Rlogin(Box::new(crate::rlogin::Plan::of(e, sessions)?))
        }
        (Identity::Rlogin(_), None) => {
            return Err(tr!("this tab has no saved session to reopen").into());
        }
        (Identity::Serial { .. }, Some(e)) if e.kind == Kind::Serial => {
            if e.serial.port.trim().is_empty() {
                return Err(tr!("the saved session has no serial port any more").into());
            }
            Relaunch::Serial(Box::new(e.clone()))
        }
        (Identity::Serial { .. }, None) => {
            return Err(tr!("this serial tab has no saved session to reopen").into());
        }
        (_, Some(e)) => {
            return Err(tr!(
                "\"{name}\" is now a different kind of session; open it from Hosts",
                name = e.name
            ));
        }
    };
    let next = relaunch.identity();
    if !same_destination(current, &next) {
        return Err(tr!(
            "the saved session now points to {now} (this tab was {was}); open it from Hosts to connect there",
            now = describe(&next),
            was = describe(current)
        ));
    }
    Ok(relaunch)
}

/// A launch for [`crate::terminal_view::TerminalView::restart`], plus, for built-in-engine sessions, the seat of the
/// new connection (the pane's Files follow it).
pub type Planned = (Launch, Identity, Option<myxterm_sshterm::EngineLink>);

/// Turns a plan into a launch for [`crate::terminal_view::TerminalView::restart`]. `size` is the pane's grid.
pub fn launch(
    mut relaunch: Relaunch,
    entry: Option<&Entry>,
    sessions: &[Entry],
    prod: bool,
    size: (u16, u16),
    unattended: bool,
) -> Result<Planned, String> {
    // Issue #327: only the built-in engine reconnects with nobody at the pane (Fable M9).
    if unattended && !matches!(relaunch, Relaunch::Engine { .. }) {
        return Err(tr!("only the built-in SSH engine reconnects by itself").into());
    }
    if let Relaunch::Pty {
        cmd,
        identity: Identity::Ssh(target),
    } = &mut relaunch
        && !target.is_builtin()
    {
        target.system_agent(prod, cmd)?;
    }
    Ok(match relaunch {
        #[cfg(unix)]
        Relaunch::Pty {
            mut cmd,
            identity: Identity::Ssh(mut target),
        } if !target.is_builtin() => {
            // System OpenSSH: the new ssh gets its own askpass socket and the pane's password card (VAULT-101).
            let launch = match crate::ssh_tab::system_sign_in(&mut target, entry, prod, &mut cmd) {
                Ok(plan) => Launch::SystemSsh {
                    cmd,
                    plan: Box::new(plan),
                },
                Err(_) => Launch::Pty(cmd),
            };
            (launch, Identity::Ssh(target), None)
        }
        Relaunch::Pty { cmd, identity } => (Launch::Pty(cmd), identity, None),
        Relaunch::Mosh { run, .. } => {
            let (identity, start) = crate::mosh_tab::prepare(&run, entry, sessions, prod, size)?;
            (Launch::Mosh(Box::new(start)), identity, None)
        }
        Relaunch::Telnet {
            host,
            port,
            term,
            via,
        } => (
            Launch::Stream(crate::backends::telnet_spec(
                &host,
                port,
                &term,
                size,
                via.clone(),
            )),
            Identity::Telnet { host, port, via },
            None,
        ),
        Relaunch::Serial(e) => {
            let identity = Relaunch::Serial(e.clone()).identity();
            (
                Launch::Stream(crate::backends::serial_spec(&e.serial)),
                identity,
                None,
            )
        }
        Relaunch::Rlogin(_) => {
            let e = entry.ok_or_else(|| tr!("this tab has no saved session to reopen"))?;
            let (spec, identity) = crate::rlogin::spec(e, sessions, size)?;
            (Launch::Stream(spec), identity, None)
        }
        Relaunch::Engine { target } => {
            // A fresh connection seat; the workspace hands it to the pane's Files connection.
            let link = myxterm_sshterm::EngineLink::default();
            let (target, spec, requests) = crate::ssh_tab::prepare(
                &target,
                entry,
                sessions,
                prod,
                size,
                link.clone(),
                // Nobody pressed Connect for this very moment (the drop may be old): a password manager waits for a press.
                (!unattended).then_some(myxterm_sshterm::Managers::Ask),
            )?;
            (
                Launch::Engine {
                    spec,
                    requests,
                    prod,
                },
                Identity::Ssh(target),
                Some(link),
            )
        }
    })
}

/// What the bar says while a PROD press is armed: the second press it waits for and where it connects (RC2 S7.04:
/// "PROD: press R again or click Reconnect to connect to …"). `None` for Close, which is never armed.
pub fn armed_text(ask: Ask, dest: &str) -> Option<String> {
    match ask {
        Ask::Reconnect => Some(tr!(
            safety,
            "PROD: press R again or click Reconnect to connect to {dest}",
            dest = dest
        )),
        Ask::Duplicate => Some(tr!(
            safety,
            "PROD: press N again or click Duplicate to open {dest} in a new tab",
            dest = dest
        )),
        Ask::Close => None,
    }
}

/// Tab order of the reconnect bar (RC1 S7.04): from the terminal (`None`) Tab goes to the first button and
/// Shift+Tab to the last; from button `i` Tab goes to the next and past the last back to the terminal (`None`).
pub fn bar_tab(from: Option<usize>, back: bool, n: usize) -> Option<usize> {
    if n == 0 {
        return None;
    }
    match (from, back) {
        (None, false) => Some(0),
        (None, true) => Some(n - 1),
        (Some(i), false) => (i + 1 < n).then_some(i + 1),
        (Some(i), true) => i.checked_sub(1),
    }
}

/// Local wall-clock time as HH:MM for the marker (the system time zone; UTC if it can't be determined).
pub fn clock_hhmm() -> String {
    jiff::ZonedDateTime::now().strftime("%H:%M").to_string()
}

/// The dim line drawn under the carried-over scrollback, when the attempt starts: it never says the new session is up
/// (that may still fail; RC-0.1.5 QA). A serial device keeps running across a reconnect; every
/// other session is a new process (no tmux/screen detection yet, so it never claims the old one survived). An
/// automatic reconnect (issue #327) says so, so the scrollback shows which reconnects nobody asked for (Fable S5).
pub fn marker(identity: &Identity, hhmm: &str, automatic: bool) -> String {
    match identity {
        Identity::Serial { .. } => format!("— reconnect {hhmm} —"), // l10n: not-ui drawn into the terminal grid
        Identity::Local { .. } => {
            // l10n: not-ui drawn into the terminal grid, English in every language
            format!("— restarted {hhmm} · new shell, previous process lost —")
        }
        _ if automatic => {
            // l10n: not-ui drawn into the terminal grid, English in every language
            format!("— automatic reconnect {hhmm} · new session below, previous process gone —")
        }
        _ => {
            // l10n: not-ui drawn into the terminal grid, English in every language
            format!("— reconnect {hhmm} · new session below, previous process gone —")
        }
    }
}

#[cfg(test)]
mod tests {
    /// After the user's Disconnect the pane is down with its own reason, nothing is armed, and Reconnect runs at
    /// once for a non-PROD pane (twice for PROD), exactly like a dropped connection.
    #[test]
    fn a_user_disconnect_is_a_down_state_with_its_own_reason() {
        let mut l = Link::default();
        l.bind(Some("s1".into()), false);
        l.disconnected_by_user();
        assert!(l.is_by_user());
        assert!(l.is_down());
        assert_eq!(l.reason(), Some(by_user()));
        assert_eq!(l.armed(), None);
        // A late exit notice from the hung-up process keeps the user's reason.
        l.dropped(Some("exit code 129".into()));
        assert_eq!(l.reason(), Some(by_user()));
        assert_eq!(l.press(Ask::Reconnect), Press::Run(Ask::Reconnect));
        let mut p = Link::default();
        p.bind(Some("db".into()), true);
        p.disconnected_by_user();
        assert_eq!(p.press(Ask::Reconnect), Press::Armed(Ask::Reconnect));
        assert_eq!(p.press(Ask::Reconnect), Press::Run(Ask::Reconnect));
    }

    /// Owner test 2026-12-01: after a deliberate Disconnect, typing must not reconnect. Only a plain R does (PROD:
    /// R arms, R again connects); Enter, N, Shift+R and any other key do nothing.
    #[test]
    fn after_a_user_disconnect_only_plain_r_reconnects() {
        let mut l = Link::default();
        l.bind(Some("s1".into()), false);
        l.disconnected_by_user();
        for k in ["enter", "n", "a", "l", "s", " ", "space", "1", "tab", "up"] {
            assert_eq!(l.key_with(k, false), Press::Ignored, "{k}");
        }
        assert_eq!(l.key_with("r", true), Press::Ignored, "Shift+R");
        assert_eq!(l.key_with("r", false), Press::Run(Ask::Reconnect));
        // Reconnected: the next drop is a lost connection again, with the full key set.
        l.begin();
        l.started();
        assert!(!l.is_by_user());
        l.dropped(Some("Connection reset by peer".into()));
        assert!(!l.is_by_user());
        assert_eq!(l.key_with("enter", false), Press::Run(Ask::Reconnect));
        // PROD: R arms, R again runs; Enter never confirms.
        let mut p = Link::default();
        p.bind(Some("db".into()), true);
        p.disconnected_by_user();
        assert_eq!(p.key_with("enter", false), Press::Ignored);
        assert_eq!(p.key_with("r", false), Press::Armed(Ask::Reconnect));
        assert_eq!(p.key_with("enter", false), Press::Ignored);
        assert_eq!(p.key_with("r", false), Press::Run(Ask::Reconnect));
    }

    /// RC1 S7.04: Tab and Shift+Tab reach every bar button and come back to the terminal.
    #[test]
    fn tab_and_shift_tab_reach_every_bar_button() {
        let mut seen = vec![];
        let mut at = None;
        loop {
            at = bar_tab(at, false, 3);
            match at {
                Some(i) => seen.push(i),
                None => break,
            }
        }
        assert_eq!(seen, vec![0, 1, 2]);
        let mut seen = vec![];
        let mut at = None;
        loop {
            at = bar_tab(at, true, 3);
            match at {
                Some(i) => seen.push(i),
                None => break,
            }
        }
        assert_eq!(seen, vec![2, 1, 0]);
    }

    /// A dropped connection (not the user's Disconnect) keeps today's bar keys.
    #[test]
    fn a_dropped_connection_keeps_the_full_bar_keys() {
        let mut l = Link::default();
        l.bind(Some("s1".into()), false);
        l.dropped(Some("Connection reset by peer".into()));
        assert!(!l.is_by_user());
        assert_eq!(l.key_with("enter", false), Press::Run(Ask::Reconnect));
        let mut l = Link::default();
        l.dropped(None);
        assert_eq!(l.key_with("n", false), Press::Run(Ask::Duplicate));
        let mut l = Link::default();
        l.dropped(None);
        assert_eq!(l.key_with("x", false), Press::Ignored);
    }

    use super::*;
    use myxterm_sessions::Engine;

    fn down(prod: bool) -> Link {
        let mut l = Link::default();
        l.bind(Some("s-1".into()), prod);
        l.dropped(Some("exit code 255".into()));
        l
    }

    fn ssh(host: &str, builtin: bool) -> SshTarget {
        let mut t = SshTarget {
            user: Some("ops".into()),
            host: host.into(),
            port: Some(22),
            ..Default::default()
        };
        // Explicit either way: the platform default differs (built-in on Windows).
        t.options.engine = Some(if builtin {
            Engine::Builtin
        } else {
            Engine::System
        });
        t
    }

    fn entry(kind: Kind, host: &str) -> Entry {
        let mut e = Entry {
            id: "s-1".into(),
            name: "box".into(),
            host: host.into(),
            user: Some("ops".into()),
            port: Some(22),
            kind,
            ..Default::default()
        };
        e.ssh.engine = Some(Engine::System);
        e
    }

    #[test]
    fn dropped_reconnecting_connected() {
        let mut l = Link::default();
        l.bind(Some("s-1".into()), false);
        assert_eq!(l.phase(), Phase::Live);
        assert_eq!(l.press(Ask::Reconnect), Press::Ignored, "no bar while live");
        assert_eq!(l.begin(), None);
        l.dropped(Some("Connection reset by peer".into()));
        assert_eq!(l.phase(), Phase::Dropped);
        assert_eq!(l.reason(), Some("Connection reset by peer"));
        // A second exit notice for the same session keeps the first reason.
        l.dropped(Some("other".into()));
        assert_eq!(l.reason(), Some("Connection reset by peer"));
        assert_eq!(l.key("r"), Press::Run(Ask::Reconnect));
        let req = l.begin().expect("request");
        assert_eq!(l.phase(), Phase::Reconnecting);
        assert_eq!(req.attempt, 1);
        l.started();
        assert_eq!(l.phase(), Phase::Live);
        assert_eq!(l.reason(), None);
        assert!(!l.is_down());
    }

    #[test]
    fn failed_reconnect_offers_it_again_and_drops_again() {
        let mut l = down(false);
        assert_eq!(l.key("enter"), Press::Run(Ask::Reconnect));
        l.begin().expect("request");
        l.failed("mosh isn't installed".into());
        assert_eq!(l.phase(), Phase::Failed);
        assert_eq!(l.error(), Some("mosh isn't installed"));
        assert!(l.is_down());
        assert_eq!(l.press(Ask::Reconnect), Press::Run(Ask::Reconnect));
        let req = l.begin().expect("retry");
        assert_eq!(req.attempt, 2);
        assert_eq!(l.error(), None, "a new attempt clears the old error");
        l.started();
        // The new stream fails to connect: it reports an exit, and the bar comes back with the new reason.
        l.dropped(Some("Connection refused".into()));
        assert_eq!(l.phase(), Phase::Dropped);
        assert_eq!(l.reason(), Some("Connection refused"));
        // Stale results never move the state.
        l.started();
        l.failed("late".into());
        assert_eq!(l.phase(), Phase::Dropped);
    }

    #[test]
    fn reconnect_always_targets_the_bound_session() {
        let mut l = down(false);
        for attempt in 1..=3 {
            assert_eq!(l.press(Ask::Reconnect), Press::Run(Ask::Reconnect));
            let req = l.begin().expect("request");
            assert_eq!(
                req,
                Request {
                    session: Some("s-1".into()),
                    attempt
                }
            );
            l.started();
            l.dropped(None);
        }
        // A failed attempt doesn't change the target either.
        l.press(Ask::Reconnect);
        l.begin().expect("request");
        l.failed("refused".into());
        l.press(Ask::Reconnect);
        assert_eq!(l.begin().expect("retry").session.as_deref(), Some("s-1"));
        // Unsaved tabs reconnect from their own identity, never from a looked-up id.
        let mut quick = Link::default();
        quick.dropped(None);
        quick.press(Ask::Reconnect);
        assert_eq!(quick.begin().expect("request").session, None);
    }

    /// RC2 S7.02 / S7.04 (UI_SPEC §5): a PROD pane never reconnects on one press. The first R, N, click on the bar's
    /// button or "Reconnect this tab" only arms (the bar says what the second press does); the same press again
    /// runs it, by keyboard and by mouse alike. Enter never confirms on PROD, Esc disarms, a new drop starts unarmed.
    #[test]
    fn prod_needs_a_second_press_and_enter_never_confirms() {
        // Keyboard: R arms, R again connects.
        let mut l = down(true);
        assert_eq!(l.key("enter"), Press::Ignored, "Enter is no choice on PROD");
        assert_eq!(l.armed(), None);
        assert_eq!(l.key("r"), Press::Armed(Ask::Reconnect), "first R arms");
        assert_eq!(l.armed(), Some(Ask::Reconnect));
        assert_eq!(l.phase(), Phase::Dropped, "nothing connects on the first R");
        assert_eq!(
            l.key("enter"),
            Press::Ignored,
            "Enter can't confirm on PROD"
        );
        assert_eq!(l.key("r"), Press::Run(Ask::Reconnect), "second R connects");
        // Mouse: the first click on Reconnect arms, the second connects (RC2 S7.02).
        let mut l = down(true);
        assert_eq!(l.press(Ask::Reconnect), Press::Armed(Ask::Reconnect));
        assert!(l.is_down(), "the first click doesn't connect");
        assert_eq!(l.press(Ask::Reconnect), Press::Run(Ask::Reconnect));
        assert!(l.begin().is_some());
        // Mixed: R arms, a click confirms (the bar says "press R again or click Reconnect").
        l.started();
        l.dropped(None);
        assert_eq!(l.armed(), None, "a new drop starts unarmed");
        assert_eq!(l.key("r"), Press::Armed(Ask::Reconnect));
        assert_eq!(l.press(Ask::Reconnect), Press::Run(Ask::Reconnect));
        // Esc disarms; another action re-arms for itself instead of running.
        let mut l = down(true);
        assert_eq!(l.key("r"), Press::Armed(Ask::Reconnect));
        assert_eq!(l.key("escape"), Press::Ignored);
        assert_eq!(l.armed(), None, "Esc disarms");
        assert_eq!(l.key("r"), Press::Armed(Ask::Reconnect));
        assert_eq!(l.key("n"), Press::Armed(Ask::Duplicate));
        assert_eq!(l.key("n"), Press::Run(Ask::Duplicate));
        // The tab menu's "Reconnect this tab" is the same press: it arms, R in the pane then connects.
        let mut l = down(true);
        assert_eq!(l.press(Ask::Reconnect), Press::Armed(Ask::Reconnect));
        assert_eq!(l.key("r"), Press::Run(Ask::Reconnect));
        // Close is never armed: the session is already gone.
        let mut l = down(true);
        assert_eq!(l.press(Ask::Close), Press::Run(Ask::Close));
        // Non-PROD: one press, and Enter reconnects.
        let mut dev = down(false);
        assert_eq!(dev.press(Ask::Reconnect), Press::Run(Ask::Reconnect));
        let mut dev = down(false);
        assert_eq!(dev.key("enter"), Press::Run(Ask::Reconnect));
        let mut dev = down(false);
        assert_eq!(dev.key("r"), Press::Run(Ask::Reconnect));
        assert_eq!(dev.key("x"), Press::Ignored);
    }

    /// RC2 S7.04: the armed bar names the second press and the destination; Close has no armed text.
    #[test]
    fn the_armed_bar_says_press_again() {
        assert_eq!(
            armed_text(Ask::Reconnect, "db1.example").as_deref(),
            Some("PROD: press R again or click Reconnect to connect to db1.example")
        );
        assert_eq!(
            armed_text(Ask::Duplicate, "db1.example").as_deref(),
            Some("PROD: press N again or click Duplicate to open db1.example in a new tab")
        );
        assert_eq!(armed_text(Ask::Close, "db1.example"), None);
    }

    #[test]
    fn plan_reopens_the_same_destination_from_the_saved_session() {
        let current = Identity::Ssh(ssh("db1.example", false));
        let e = entry(Kind::Ssh, "db1.example");
        let target = |e: &Entry| crate::connect::from_entry(e);
        let r = plan(
            &current,
            Some("s-1"),
            Some(&e),
            target,
            Command::default,
            &[],
        )
        .expect("plan");
        assert!(
            match &r {
                Relaunch::Pty {
                    identity: Identity::Ssh(t),
                    ..
                } => !crate::edition::STORE && t.host == "db1.example",
                // The App Store edition has only this engine.
                Relaunch::Engine { target: t } => crate::edition::STORE && t.host == "db1.example",
                _ => false,
            },
            "{r:?}"
        );
        // Host case and an explicit default port are the same destination; the system's ssh may read another port from
        // ~/.ssh/config when none is given.
        for builtin in [true, false] {
            let written = Identity::Ssh(ssh("DB1.example", builtin));
            let left_out = Identity::Ssh(SshTarget {
                port: None,
                ..ssh("db1.example", builtin)
            });
            // The App Store edition has only the built-in engine.
            let builtin = builtin || crate::edition::STORE;
            assert_eq!(same_destination(&written, &left_out), builtin);
            // Without a user the built-in engine signs in as this computer's; the system's ssh reads one from its config.
            if let Some(me) = crate::connect::local_user() {
                let as_user = |user| {
                    Identity::Ssh(SshTarget {
                        user,
                        ..ssh("db1.example", builtin)
                    })
                };
                assert_eq!(
                    same_destination(&as_user(None), &as_user(Some(me))),
                    builtin
                );
                let other = as_user(Some("not-me".into()));
                assert!(!same_destination(&as_user(None), &other));
            }
        }
    }

    #[test]
    fn plan_refuses_a_session_that_now_points_elsewhere_or_is_gone() {
        let current = Identity::Ssh(ssh("db1.example", false));
        let moved = entry(Kind::Ssh, "db2.example");
        let target = |e: &Entry| crate::connect::from_entry(e);
        let err = plan(
            &current,
            Some("s-1"),
            Some(&moved),
            target,
            Command::default,
            &[],
        )
        .expect_err("different host");
        assert!(
            err.contains("db2.example") && err.contains("db1.example"),
            "{err}"
        );
        let err =
            plan(&current, Some("s-1"), None, target, Command::default, &[]).expect_err("deleted");
        assert!(err.contains("no longer exists"), "{err}");
        let telnet = entry(Kind::Telnet, "db1.example");
        assert!(
            plan(
                &current,
                Some("s-1"),
                Some(&telnet),
                target,
                Command::default,
                &[]
            )
            .is_err()
        );
        // Another user on the same host is another identity.
        assert!(!same_destination(
            &current,
            &Identity::Ssh(SshTarget {
                user: Some("root".into()),
                ..ssh("db1.example", false)
            })
        ));
        assert!(!same_destination(
            &current,
            &Identity::Ssh(SshTarget {
                jump: Some("bastion".into()),
                ..ssh("db1.example", false)
            })
        ));
    }

    #[test]
    fn unsaved_tabs_reconnect_from_their_own_identity() {
        let current = Identity::Ssh(ssh("10.0.0.5", false));
        let never =
            |_: &Entry| -> Result<SshTarget, String> { unreachable!("no entry to resolve") };
        let r = plan(&current, None, None, never, Command::default, &[]).expect("plan");
        assert!(same_destination(&current, &r.identity()));
        let telnet = Identity::Telnet {
            host: "sw1".into(),
            port: 2323,
            via: None,
        };
        let r = plan(&telnet, None, None, never, Command::default, &[]).expect("plan");
        assert!(
            matches!(r, Relaunch::Telnet { ref host, port: 2323, ref term, via: None } if host == "sw1" && term == "xterm-256color")
        );
        // A saved telnet session reconnects with its own terminal type (TERM-126).
        let mut e = myxterm_sessions::entry("sw1", "sw1", None, Some(2323));
        e.kind = Kind::Telnet;
        e.term = Some("VT100".into());
        let r = plan(&telnet, Some("s-1"), Some(&e), never, Command::default, &[]).expect("plan");
        assert!(matches!(r, Relaunch::Telnet { ref term, .. } if term == "VT100"));
        let serial = Identity::Serial {
            port: "/dev/ttyUSB0".into(),
            settings: "9600 8N1".into(),
            break_len: std::time::Duration::from_millis(250),
        };
        assert!(plan(&serial, None, None, never, Command::default, &[]).is_err());
    }

    #[test]
    fn builtin_engine_reconnect_carries_only_the_destination() {
        let target = ssh("db1.example", true);
        let current = Identity::Ssh(target.clone());
        let never = |_: &Entry| -> Result<SshTarget, String> { unreachable!() };
        let r = plan(&current, None, None, never, Command::default, &[]).expect("plan");
        // A new engine connection (new broker, sign-in in the pane again), not a PTY command line, and its only
        // input is the destination the pane was opened with: no answer, password or passphrase from the earlier
        // connection exists in the plan to be replayed.
        match r {
            Relaunch::Engine { target: t } => assert_eq!(t, target),
            other => panic!("expected a built-in-engine relaunch, got {other:?}"),
        }
        let mut e = entry(Kind::Ssh, "db1.example");
        e.ssh.engine = Some(Engine::Builtin);
        let saved = plan(
            &current,
            Some("s-1"),
            Some(&e),
            crate::connect::from_entry,
            Command::default,
            &[],
        )
        .expect("plan");
        assert!(matches!(saved, Relaunch::Engine { .. }));
    }

    #[test]
    fn only_builtin_engine_launches_hand_files_a_new_seat() {
        let never = |_: &Entry| -> Result<SshTarget, String> { unreachable!() };
        let engine = plan(
            &Identity::Ssh(ssh("db1.example", true)),
            None,
            None,
            never,
            Command::default,
            &[],
        )
        .expect("plan");
        let (_, _, link) = launch(engine, None, &[], false, (80, 24), false).expect("launch");
        assert!(
            link.is_some(),
            "Files must follow the new engine connection"
        );
        let telnet = plan(
            &Identity::Telnet {
                host: "sw1".into(),
                port: 23,
                via: None,
            },
            None,
            None,
            never,
            Command::default,
            &[],
        )
        .expect("plan");
        let (_, _, link) = launch(telnet, None, &[], false, (80, 24), false).expect("launch");
        assert!(link.is_none());
    }

    #[test]
    fn marker_is_honest_about_the_lost_process() {
        let ssh = Identity::Ssh(ssh("h", false));
        assert_eq!(
            marker(&ssh, "14:03", false),
            "— reconnect 14:03 · new session below, previous process gone —"
        );
        let serial = Identity::Serial {
            port: "/dev/ttyUSB0".into(),
            settings: "9600 8N1".into(),
            break_len: std::time::Duration::from_millis(250),
        };
        assert_eq!(marker(&serial, "09:30", false), "— reconnect 09:30 —");
        assert_eq!(
            marker(&ssh, "14:05", true),
            "— automatic reconnect 14:05 · new session below, previous process gone —",
            "an automatic reconnect says so (issue #327, Fable S5)"
        );
        let now = clock_hhmm();
        let b = now.as_bytes();
        assert!(
            b.len() == 5 && b[2] == b':' && now.chars().filter(char::is_ascii_digit).count() == 4,
            "{now}"
        );
    }
}
