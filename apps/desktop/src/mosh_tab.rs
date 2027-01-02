//! Mosh tabs: which client runs one, and what its pane says about a connection that no longer answers. The built-in
//! client (PROTO-112, ADR-0022) is `myxterm-moshterm`; here are its sign-in, which is the SSH tab's own, and its words.

use crate::connect::{self, SshTarget};
use crate::terminal_view::{Identity, StripNote, TerminalView};
use gpui::{Context, Task};
use myxterm_l10n::tr;
use myxterm_moshterm::{Cut, Late, Live, Options, State, UdpPorts, Why};
use myxterm_sessions::{Engine, Entry, MoshClient, SshOptions};
use myxterm_terminal::{Command, StreamSpec};
use std::sync::Arc;
use std::time::Duration;

// Its test server never gets into what we ship. A debug build of the whole workspace has it, because cargo joins the
// features of all tests; for the program alone CI looks at the feature tree (job `mosh-interop`).
#[cfg(not(any(test, debug_assertions)))]
const _: () = assert!(!myxterm_moshterm::FAKE_SERVER);

/// How a Mosh pane runs: kept for splits, Duplicate and Reconnect.
#[derive(Debug, Clone)]
pub enum MoshRun {
    /// The `mosh` program of this computer (PROTO-002).
    System(Command),
    BuiltIn(Box<BuiltIn>),
}

#[derive(Debug, Clone)]
pub struct BuiltIn {
    pub target: SshTarget,
    pub options: Options,
}

/// This computer can have a `mosh`, and MyXterm may start it.
pub(crate) const CAN_START: bool = !crate::edition::STORE && !cfg!(windows);

/// Which client opens a tab of `e`.
pub(crate) fn client(e: &Entry) -> MoshClient {
    let found = || CAN_START && crate::platform::find_program("mosh").is_some();
    e.mosh.runs(e.mosh.client.is_none() && found(), CAN_START)
}

pub(crate) fn not_direct() -> &'static str {
    tr!("Mosh sends UDP straight to the host, and UDP can't go through a jump host or proxy.")
}

pub(crate) fn no_log() -> &'static str {
    tr!(
        "Mosh sends the screen, not all output, so a log or recording would have gaps. Use SSH for that."
    )
}

/// What the built-in client needs of `e`, checked; connects to nothing.
pub(crate) fn built_in(e: &Entry) -> Result<BuiltIn, String> {
    let jump = e.jump.as_deref().is_some_and(|j| !j.trim().is_empty());
    if jump || e.ssh.proxy.is_some() || !e.ssh.proxy_command.is_empty() {
        return Err(not_direct().into());
    }
    let mut e = e.clone();
    // The SSH side only signs in and starts the server.
    e.ssh = SshOptions {
        engine: Some(Engine::Builtin),
        certificate_file: e.ssh.certificate_file.take(),
        legacy: e.ssh.legacy,
        connect_timeout_secs: e.ssh.connect_timeout_secs,
        ..SshOptions::default()
    };
    let mut options = Options::default();
    if let Some(server) = &e.mosh.server {
        options.server = server.clone();
        if !options.usable() {
            return Err(tr!(
                "path of mosh-server: a name or a full path, without quotes, backslashes or exclamation marks"
            )
            .into());
        }
    }
    if let Some(ports) = &e.mosh.ports {
        options.ports = UdpPorts::parse(ports).ok_or(tr!(
            "UDP ports: one port or a range like 60000-61000, from 1024"
        ))?;
    }
    Ok(BuiltIn {
        target: connect::checked(&e)?,
        options,
    })
}

/// The identity of a new Mosh tab of saved session `e`, or why it can't open.
pub(crate) fn identity(e: &Entry) -> Result<Identity, String> {
    match client(e) {
        MoshClient::System => {
            let (cmd, label) = connect::mosh_session(e)?;
            Ok(Identity::Mosh {
                label,
                run: MoshRun::System(cmd),
            })
        }
        MoshClient::BuiltIn => {
            connect::seen_once(e)?;
            let mut run = built_in(e)?;
            if run.target.user.is_none() {
                // The login's own name (`target_of`): the tab must say who it is from the start.
                run.target.user = crate::place::signs_on(e, Engine::Builtin)
                    .credential
                    .as_deref()
                    .and_then(crate::vault_io::cached)
                    .and_then(|c| c.username);
            }
            Ok(Identity::Mosh {
                label: run.target.label(),
                run: MoshRun::BuiltIn(Box::new(run)),
            })
        }
    }
}

/// What the identity of a tab of `e` says.
pub(crate) fn label(e: &Entry) -> Result<String, String> {
    match identity(e)? {
        Identity::Mosh { label, .. } => Ok(label),
        _ => Err(String::new()),
    }
}

/// Whether saved session `e` leads somewhere else now than the tab of `run`: then none of its logins is for that tab.
pub(crate) fn moved(e: &Entry, run: &BuiltIn) -> bool {
    match identity(e) {
        Ok(Identity::Mosh {
            run: MoshRun::BuiltIn(now),
            ..
        }) => !crate::reconnect::same_destination(
            &Identity::Ssh(now.target),
            &Identity::Ssh(run.target.clone()),
        ),
        _ => true,
    }
}

/// A connection that is ready to start.
pub struct Start {
    pub spec: StreamSpec,
    pub requests: tokio::sync::mpsc::Receiver<myxterm_sshterm::Request>,
    pub prod: bool,
    pub live: Arc<Live>,
    pub news: tokio::sync::watch::Receiver<()>,
}

/// Prepares one connection: the SSH tab's own broker, so the same host-key check, sign-in card and rules for saved logins.
pub(crate) fn prepare(
    run: &BuiltIn,
    entry: Option<&Entry>,
    sessions: &[Entry],
    prod: bool,
    size: (u16, u16),
) -> Result<(Identity, Start), String> {
    if crate::session_log::LogPolicy::current().forces(prod) {
        return Err(no_log().into());
    }
    let without = entry
        .filter(|e| moved(e, run))
        .map(crate::ssh_tab::without_saved_sign_in);
    let entry = without.as_ref().or(entry);
    // Somebody opened it: a Mosh tab never reconnects by itself. A password manager is asked only on a press.
    let by = Some(myxterm_sshterm::Managers::Ask);
    let (target, t, broker, requests) =
        crate::ssh_tab::sign_in_parts(&run.target, entry, sessions, prod, by)?;
    let (tell, news) = tokio::sync::watch::channel(());
    let live = Live::new(move || {
        let _ = tell.send(());
    });
    live.ask_before_late(prod);
    let spec = myxterm_moshterm::stream_spec(&t, run.options.clone(), broker, size, live.clone());
    let start = Start {
        spec,
        requests,
        prod,
        live,
        news,
    };
    let identity = Identity::Mosh {
        label: target.label(),
        run: MoshRun::BuiltIn(Box::new(BuiltIn {
            target,
            options: run.options.clone(),
        })),
    };
    Ok((identity, start))
}

/// The built-in client's side of a pane.
pub(crate) struct Seat {
    pub live: Arc<Live>,
    _news: Task<()>,
    /// Draws the strip anew while it shows a time that grows.
    tick: Option<Task<()>>,
    /// A paste was cut off, and nothing was typed since.
    cut: Option<Cut>,
    /// The pane asks about late input; the tab has its mark.
    pub asks: bool,
}

impl Seat {
    pub fn new(
        live: Arc<Live>,
        mut news: tokio::sync::watch::Receiver<()>,
        cx: &mut Context<TerminalView>,
    ) -> Seat {
        let task = cx.spawn(async move |this, cx| {
            while news.changed().await.is_ok() {
                if this.update(cx, |v, cx| v.mosh_news(cx)).is_err() {
                    break;
                }
            }
        });
        Seat {
            live,
            _news: task,
            tick: None,
            cut: None,
            asks: false,
        }
    }

    /// Something on the strip changes by itself.
    fn moves(&self) -> Option<Duration> {
        self.waits()
            .or_else(|| self.live.sending().map(|_| Duration::ZERO))
    }

    /// The host doesn't answer: the picture is old and no key is taken.
    fn waits(&self) -> Option<Duration> {
        match self.live.state() {
            State::NotConfirmed(d) | State::Silent(d) => Some(d),
            _ => None,
        }
    }
}

/// "12 s", "5 min", "3 h".
pub(crate) fn time(d: Duration) -> String {
    let s = d.as_secs();
    match s {
        0..60 => tr!(ctx = "a length of time", "{n} s", n = s),
        60..3600 => tr!(ctx = "a length of time", "{n} min", n = s / 60),
        _ => tr!(ctx = "a length of time", "{n} h", n = s / 3600),
    }
}

/// An outage ended a paste: how much of it went out. Nothing goes on by itself.
pub(crate) fn cut_off(c: Cut) -> String {
    tr!(
        safety,
        "Paste cut off: {sent} of {of} bytes went out, the rest was dropped.",
        sent = c.sent,
        of = c.of
    )
}

/// The same with what to do about it.
pub(crate) fn cut_note(c: Cut) -> String {
    let what = tr!(
        safety,
        "The last of them may not have arrived. Look at the screen before you paste again."
    );
    format!("{} {what}", cut_off(c))
}

/// What the strip says while the host doesn't answer, and after a paste that was cut off until the next key. The end of
/// it is never cut.
pub(crate) fn strip(state: &State, host: &str, cut: Option<Cut>) -> Option<StripNote> {
    let first = match state {
        State::NotConfirmed(d) => tr!(safety, "Not confirmed for {time}.", time = time(*d)),
        State::Silent(d) => tr!(
            safety,
            "last heard from {host} {time} ago.",
            host = host,
            time = time(*d)
        ),
        _ => return cut.map(|c| StripNote::new(cut_off(c), true)),
    };
    let first = match cut {
        Some(c) => format!("{first} {}", cut_off(c)),
        None => first,
    };
    let kept = tr!(
        safety,
        ctx = "Mosh: the host doesn't answer",
        "Keys aren't taken."
    );
    let mut note = StripNote::new(format!("{first} {kept}"), true);
    note.keep = kept.len();
    Some(note)
}

/// The longer explanation, on hover.
pub(crate) fn explained(state: &State, host: &str) -> Option<String> {
    let old = match state {
        State::NotConfirmed(d) | State::Silent(d) => *d,
        _ => return None,
    };
    Some(tr!(
        safety,
        "{host} hasn't confirmed your last input. What you typed before may still arrive when the connection is back. The screen is {time} old.",
        host = host,
        time = time(old)
    ))
}

/// What the strip says while a paste is still going out.
pub(crate) fn sending(left: usize) -> Option<StripNote> {
    let first = tr!(
        "Still sending a paste, {n} KB left.",
        n = left.div_ceil(1024)
    );
    let kept = tr!(
        ctx = "Mosh: a paste is still going out",
        "Keys aren't taken. Esc stops it."
    );
    let mut note = StripNote::new(format!("{first} {kept}"), true);
    note.keep = kept.len();
    Some(note)
}

/// The same while the host doesn't confirm: the paste waits, and goes on by itself if the host answers soon.
pub(crate) fn paste_waits(state: &State, left: usize) -> Option<StripNote> {
    let State::NotConfirmed(d) = state else {
        return None;
    };
    let mut note = sending(left)?;
    let first = tr!(safety, "Not confirmed for {time}.", time = time(*d));
    note.text = format!("{first} {}", note.text);
    Some(note)
}

pub(crate) fn stopped(left: usize) -> String {
    tr!(
        "The paste stopped. Its last {n} bytes weren't sent; what was sent before may still arrive.",
        n = left
    )
}

pub(crate) fn delivered_late(l: Late) -> String {
    tr!(
        safety,
        "The connection is back. Input you typed {time} ago ({n} bytes) was delivered now.",
        time = time(l.ago),
        n = l.bytes
    )
}

pub(crate) fn not_taken(n: u64) -> String {
    tr!(
        safety,
        "The connection is back. {n} bytes of input weren't taken while the host didn't answer.",
        n = n
    )
}

/// The host is back and didn't get what was typed before the gap (code review 2, R1).
pub(crate) fn late_question(l: Late) -> String {
    tr!(
        safety,
        "The connection is back. Input you typed {time} ago ({n} bytes) didn't arrive. It is sent only if you say so.",
        time = time(l.ago),
        n = l.bytes
    )
}

/// Closing a tab whose host doesn't answer leaves its shell there.
pub(crate) fn left_behind(host: &str) -> String {
    tr!(
        safety,
        "{host} can't be reached now. The shell there stays open until mosh-server gives up, after 7 days unless the host sets another time.",
        host = host
    )
}

/// Why no session came up.
pub(crate) fn words(why: &Why) -> String {
    match why {
        Why::NotDirect => not_direct().into(),
        Why::BadProgram => {
            tr!("The path of mosh-server can't have quotes, backslashes or exclamation marks.").into()
        }
        Why::NotInstalled => {
            tr!("mosh-server isn't installed on the host. Install the package \u{201c}mosh\u{201d} there, or give its path in the session.").into()
        }
        Why::NoUtf8(said) => tr!("mosh-server needs a UTF-8 locale on the host: {said}", said = said),
        Why::Failed(said) if said.is_empty() => {
            tr!("mosh-server ended without saying why.").into()
        }
        Why::Failed(said) => tr!("mosh-server didn't start: {said}", said = said),
        Why::Strange => tr!("The host's answer isn't that of a mosh-server.").into(),
        Why::NoUdp(port) => tr!(
            "mosh-server started, but no answer came over UDP port {port}. A firewall may block it.",
            port = port
        ),
        Why::Here(said) => tr!("Couldn't open a UDP socket: {said}", said = said),
    }
}

impl TerminalView {
    /// Opens a tab of the built-in client.
    pub(crate) fn open_mosh(
        identity: Identity,
        start: Start,
        cx: &mut gpui::App,
    ) -> std::io::Result<gpui::Entity<TerminalView>> {
        let view = TerminalView::open_engine(start.spec, identity, start.requests, start.prod, cx)?;
        view.update(cx, |v, cx| {
            v.mosh = Some(Seat::new(start.live, start.news, cx));
        });
        Ok(view)
    }

    fn mosh_host(&self) -> String {
        match self.identity() {
            Identity::Mosh {
                run: MoshRun::BuiltIn(b),
                ..
            } => b.target.host.clone(),
            _ => self.identity().default_title(),
        }
    }

    /// The session's state changed, or it has something to say.
    fn mosh_news(&mut self, cx: &mut Context<Self>) {
        use myxterm_sshterm::NoteLevel;
        let Some(m) = &mut self.mosh else { return };
        let late = m.live.take_late();
        let cut = m.live.take_cut();
        m.cut = cut.or(m.cut);
        let back = matches!(m.live.state(), State::Live { .. });
        let lost = if back { m.live.take_dropped() } else { 0 };
        let asks = m.live.waits_for_yes().is_some();
        if std::mem::replace(&mut m.asks, asks) != asks {
            cx.emit(crate::terminal_view::TerminalEvent::Attention);
        }
        if late.is_some() || cut.is_some() || lost > 0 {
            // What the host has isn't what was typed.
            self.forget_line();
        }
        if let Some(l) = late {
            self.add_note(NoteLevel::Warn, delivered_late(l), cx);
        }
        if let Some(c) = cut {
            self.add_note(NoteLevel::Warn, cut_note(c), cx);
        }
        if lost > 0 {
            self.add_note(NoteLevel::Warn, not_taken(lost), cx);
        }
        self.mosh_tick(cx);
        cx.notify();
    }

    fn mosh_tick(&mut self, cx: &mut Context<Self>) {
        let Some(m) = &mut self.mosh else { return };
        if m.moves().is_none() {
            m.tick = None;
        } else if m.tick.is_none() {
            m.tick = Some(cx.spawn(async move |this, cx| {
                loop {
                    let shown = this.update(cx, |v, cx| {
                        cx.notify();
                        v.mosh.as_ref().and_then(Seat::moves)
                    });
                    let Ok(Some(age)) = shown else { break };
                    let next = if age.as_secs() < 60 { 1 } else { 30 };
                    cx.background_executor()
                        .timer(Duration::from_secs(next))
                        .await;
                }
            }));
        }
    }

    pub(crate) fn mosh_strip(&self) -> Option<StripNote> {
        let m = self.mosh.as_ref().filter(|_| !self.exited())?;
        let (state, left) = (m.live.state(), m.live.sending());
        left.and_then(|n| paste_waits(&state, n))
            .or_else(|| strip(&state, &self.mosh_host(), m.cut))
            .or_else(|| sending(left?))
    }

    /// Keys while a paste is still going out: they would come after it, much later on a slow line. So they are held
    /// back, as in a slow paste, and Esc or Ctrl+C stops it. `true`: they went no further.
    pub(crate) fn mosh_keys(&mut self, bytes: &[u8], cx: &mut Context<Self>) -> bool {
        let Some(m) = &mut self.mosh else {
            return false;
        };
        if m.live.sending().is_none() {
            // Whoever types has seen it.
            if m.waits().is_none() {
                m.cut = None;
            }
            return false;
        }
        if matches!(bytes, b"\x1b" | b"\x03") {
            self.stop_mosh_paste(cx);
        }
        cx.notify();
        true
    }

    /// For the tooltip on the host: the UDP address, and what an old picture means.
    pub(crate) fn mosh_details(&self) -> Option<String> {
        let m = self.mosh.as_ref()?;
        let to = m.live.server().map(|s| {
            tr!(
                ctx = "tooltip of the identity strip",
                "Mosh over UDP to {address} port {port}",
                address = s.address.ip(),
                port = s.address.port()
            )
        });
        let old = explained(&m.live.state(), &self.mosh_host()).filter(|_| !self.exited());
        let parts: Vec<String> = [to, old].into_iter().flatten().collect();
        (!parts.is_empty()).then(|| parts.join("\n"))
    }

    /// Why the built-in client's session never came up, in the program's language.
    pub(crate) fn mosh_why(&self) -> Option<String> {
        self.mosh.as_ref()?.live.why().as_ref().map(words)
    }

    /// Closing this pane now can't end the shell on the host.
    pub(crate) fn mosh_left_behind(&self) -> Option<String> {
        let m = self.mosh.as_ref().filter(|_| !self.exited())?;
        m.waits()?;
        if m.live.waits_for_yes().is_some() {
            // It answers, only that input waits.
            return None;
        }
        Some(left_behind(&self.mosh_host()))
    }
}

#[cfg(test)]
#[path = "mosh_tab_tests.rs"]
mod tests;
