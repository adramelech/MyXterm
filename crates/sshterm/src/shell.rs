//! An engine `Shell` as a terminal [`Stream`]: the tab's `Session::spawn_stream` runs [`stream_spec`]'s `connect` on
//! its reader thread, which drives the connect on the shared runtime, then reads with `block_on`. The session's writer
//! thread writes and resizes the same way. `close` (tab closed, from the UI thread) never blocks: it raises a flag
//! that wakes a pending read and drops this tab's reference to the connection; when it was the last one (no tab
//! duplicated on it, SESS-106), the connection's `Drop` disconnects every hop on the runtime.

use crate::Target;
use crate::agent_use::{AgentUse, AgentWish};
use crate::broker::{NoteAction, NoteLevel, Step, UiBroker};
use crate::files::{EngineLink, SharedConnection};
use crate::replaced::Withheld;
use bytes::Bytes;
use myxterm_ssh::agent_forward::rules::Rules;
use myxterm_ssh::agent_forward::serve::{AgentForwarding, AgentOutcome};
use myxterm_ssh::timeline::Recorder;
use myxterm_ssh::{AgentSource, TransportEnd};
use myxterm_ssh::{
    ChannelCloseReason, ChannelEvent, ChannelReader, ChannelWriter, Connection, HopLabel, Pty,
    X11Forwarding, X11Mode, X11Outcome, X11Status, X11Why,
};
use myxterm_terminal::end::{EndKind, ended};
use myxterm_terminal::{Size, Stream, StreamControl, StreamSpec};
use std::io::{self, ErrorKind, Read, Write};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::runtime::Handle;
use tokio::sync::watch;

/// Connects, after what a password manager needs from the person was asked ([`UiBroker::before_connecting`]).
pub(crate) async fn connect_asked(
    config: myxterm_ssh::ConnectConfig,
    target: &HopLabel,
    broker: Arc<UiBroker>,
    rec: Recorder,
) -> Result<myxterm_ssh::Connection, myxterm_ssh::Error> {
    if !broker.before_connecting(target).await {
        return Err(myxterm_ssh::Error::Cancelled {
            hop: Box::new(target.clone()),
        });
    }
    myxterm_ssh::connect_recorded(config, broker, rec).await
}

/// Builds the stream for one SSH tab. `initial` is the PTY size requested with the shell; the session sends the real
/// grid size right after connecting.
pub fn stream_spec(target: &Target, broker: Arc<UiBroker>, initial: (u16, u16)) -> StreamSpec {
    stream_spec_linked(target, broker, initial, EngineLink::default())
}

/// [`stream_spec`], plus `link`: filled once the shell is open and ended when the connection goes (connect failed,
/// shell ended, tab closed), so the tab's Files panel can open SFTP on the same connection.
pub fn stream_spec_linked(
    target: &Target,
    broker: Arc<UiBroker>,
    initial: (u16, u16),
    link: EngineLink,
) -> StreamSpec {
    let config = target.connect_config();
    let label = target.label();
    let (term, env) = (target.term.clone(), target.env.clone());
    let (x11, own) = (target.x11, target.x11_own.clone());
    let unattended = target.unattended;
    let agent = AgentWished::of(target);
    let command = target.command.clone();
    let forwards = target.forwards.clone();
    let target_label = target.hop_label();
    StreamSpec {
        connecting: Some(format!("Connecting to {label} (built-in SSH)…")),
        connect: Box::new(move || {
            // Whatever ends this closure early (error, cancel) ends the link too; `Ctl` takes over once connected.
            let guard = EndOnDrop(Some(link.clone()));
            let rt = crate::runtime()?;
            // Detection on this (the session's reader) thread: it may probe localhost:6000 on Windows.
            let x11 = x11.map(|mode| match &own {
                None => x11_forwarding(mode, &broker),
                // Gate R2, M3: a host that breaks the connection gets no second try at the X server with nobody there.
                Some(x) if unattended => Err(match x.launcher.ready() {
                    Err(line) => X11Unavailable::Own(line),
                    Ok(()) => X11Unavailable::Unattended,
                }),
                Some(x) => crate::own_x::forwarding(x, mode, target_label.clone(), &broker, &link)
                    .map(|f| noting(f, &broker))
                    .map_err(X11Unavailable::Own),
            });
            let b = broker.clone();
            let rec = Recorder::new();
            broker.timeline(&rec);
            let timeline = rec.clone();
            let opened = rt.block_on(async move {
                let conn = tokio::select! {
                    r = connect_asked(config, &target_label, b.clone(), rec.clone()) => r,
                    () = b.pane_closed() => return Err(io::Error::new(ErrorKind::Interrupted, "cancelled: the tab was closed")),
                };
                let conn = match conn {
                    Ok(c) => c,
                    Err(e) => {
                        b.failed(&e);
                        return Err(io::Error::other(e.to_string()));
                    }
                };
                b.progress(target_label, Step::OpeningShell);
                let withheld = b.withholds_acts(&conn);
                let command = command.filter(|_| note_command(&b, withheld));
                let x11 = x11.filter(|_| note_x11(&b, withheld));
                let uses = AgentUse::new(&agent.user, &agent.host, agent.known_hosts.clone());
                uses.join(&b);
                let agent = agent.forwarding(&conn, &uses, &b, withheld);
                let runs_command = command.is_some();
                let pty = Pty::new(term, u32::from(initial.0), u32::from(initial.1)).with_env(env).recorded(&rec);
                let shell = tokio::select! {
                    r = open_shell(&conn, pty, x11, agent.as_ref(), command.as_deref(), &b) => r,
                    () = b.pane_closed() => return Err(io::Error::new(ErrorKind::Interrupted, "cancelled: the tab was closed")),
                };
                match shell {
                    Ok(s) => Ok((conn, s, runs_command, withheld, uses)),
                    Err(e) => {
                        note_refused(&b, &conn, runs_command, &e);
                        b.failed(&e);
                        Err(io::Error::other(open_failed(runs_command, &e)))
                    }
                }
            })?;
            let (conn, shell, runs_command, withheld, uses) = opened;
            let conn = Arc::new(conn);
            // MCP-001: the keys this human connection verified are the only source of an agent grant's pins.
            crate::seen_keys::record(conn.hops());
            broker.connected(&conn);
            // Issue #335: in the background, after the shell; never delays or ends the terminal.
            crate::forwards::start(
                &conn,
                forwards,
                withheld,
                broker.clone(),
                rt.handle(),
                link.ended(),
            );
            let banner = connected_line(&conn);
            let stream = into_stream(
                rt.handle(),
                conn,
                shell,
                &link,
                Arc::new(AtomicUsize::new(1)), // this tab's slot
                withheld,
                runs_command,
                banner,
                broker,
                timeline,
                uses,
            );
            guard.disarm();
            Ok(stream)
        }),
    }
}

/// The open shell as the tab's stream: its control holds this tab's reference to `conn` and this tab's slot in
/// `shells` (already reserved); `link` goes up on `conn`.
#[allow(clippy::too_many_arguments)]
fn into_stream(
    rt: &Handle,
    conn: Arc<Connection>,
    shell: myxterm_ssh::Shell,
    link: &EngineLink,
    shells: Arc<AtomicUsize>,
    withheld: Withheld,
    command: bool,
    banner: String,
    broker: Arc<UiBroker>,
    timeline: Recorder,
    agent: Arc<AgentUse>,
) -> Stream {
    let (reader, writer) = shell.split();
    let writer = Arc::new(writer);
    let (close_tx, close_rx) = watch::channel(false);
    let ctl = Arc::new(Ctl::new(
        rt.clone(),
        writer.clone(),
        conn.clone(),
        close_tx,
        link.clone(),
        shells.clone(),
    ));
    link.set_up_counted(
        &conn,
        rt.clone(),
        shells,
        withheld,
        Some(broker.clone()),
        timeline,
        Some(agent),
    );
    drop(conn); // the control holds this tab's strong reference
    let sent = Arc::new(AtomicBool::new(false));
    Stream {
        reader: Box::new(ShellRead {
            rx: reader,
            rt: rt.clone(),
            ctl: ctl.clone(),
            close: close_rx,
            cur: Bytes::new(),
            exit: None,
            command,
            broker,
            opened: Instant::now(),
            sent: sent.clone(),
        }),
        writer: Box::new(ShellWrite {
            tx: writer,
            rt: rt.clone(),
            sent,
        }),
        control: ctl,
        banner: Some(banner),
    }
}

/// Most shells one connection carries through duplicated tabs (SESS-106). OpenSSH's `MaxSessions` defaults to 10, and
/// every tab also uses channels for its Files panel (SFTP, helper commands); beyond this a duplicate signs in anew.
pub const MAX_SHARED_SHELLS: usize = 4;

/// How long a shell that ended with no word from the server waits for the transport to report how it ended (issue
/// #327, Fable code review S10). Only the reader thread waits.
const TRANSPORT_END_WAIT: Duration = Duration::from_secs(3);

/// Whether `conn` is the connection `target` describes: the same hops (host, port, login name), jump hosts first. A
/// duplicate shares a connection only then (never "the same host" by name alone: SESS-106 wrong-host guard).
fn same_hops(conn: &Connection, target: &Target) -> bool {
    let want = target.jumps.iter().chain(std::iter::once(&target.hop));
    let have = conn.hops();
    have.len() == target.jumps.len() + 1
        && have.iter().zip(want).all(|(h, w)| {
            h.label.host.eq_ignore_ascii_case(&w.host)
                && h.label.port == w.port
                && h.label.user == w.user
        })
}

/// A duplicated tab (SESS-106): a new shell channel on `shared`, the connection of the tab it duplicates, with no new
/// sign-in. Only for an explicit Duplicate (or split) of a tab whose link is up; never for opening, restoring,
/// reopening or reconnecting a session.
///
/// `fallback` is the normal new connection to `target`, with its own broker and sign-in. It runs instead when the
/// connection isn't `target`'s, already carries [`MAX_SHARED_SHELLS`], refuses another channel or has ended, and the
/// pane says why. The shared reference is dropped before it runs, so a fallback sign-in never keeps the other tab's
/// transport alive. A refused remote command or PTY fails as on a first open (another sign-in would fail the same
/// way), and closing the tab while the channel opens cancels without a fallback.
///
/// The duplicate runs the session's port forwards only if `target` gives it them (it owns them: the owner tab is gone);
/// they stop when this tab ends, like any tab's. It sets up no X11 forwarding (one grant per connection): the pane says
/// to use a new sign-in for X11.
pub fn stream_spec_shared(
    shared: SharedConnection,
    target: &Target,
    broker: Arc<UiBroker>,
    initial: (u16, u16),
    link: EngineLink,
    fallback: StreamSpec,
) -> StreamSpec {
    let label = target.label();
    let (term, env) = (target.term.clone(), target.env.clone());
    let x11 = target.x11.is_some();
    let agent = AgentWished::of(target);
    let command = target.command.clone();
    let forwards = target.forwards.clone();
    let same = same_hops(&shared.conn, target);
    let hop_count = target.jumps.len() + 1;
    let target_label = HopLabel {
        index: hop_count - 1,
        count: hop_count,
        host: target.hop.host.clone(),
        port: target.hop.port,
        user: target.hop.user.clone(),
    };
    let fallback = fallback.connect;
    StreamSpec {
        connecting: Some(format!(
            "Opening a new shell on the existing connection to {label}…"
        )),
        connect: Box::new(move || {
            // A slot is taken here, before the channel opens; every way out below gives it back or hands it to the
            // tab's control.
            let skip = if !same {
                Some(
                    "The tab's connection doesn't match this session's hosts; connecting again."
                        .to_string(),
                )
            } else if !reserve(&shared.shells, MAX_SHARED_SHELLS) {
                Some(format!(
                    "{MAX_SHARED_SHELLS} tabs already share this connection; connecting again."
                ))
            } else {
                None
            };
            if let Some(why) = skip {
                drop(shared);
                broker.note(NoteLevel::Info, why);
                return fallback();
            }
            let SharedConnection {
                conn,
                rt,
                shells,
                withheld,
                agent: uses,
            } = shared;
            let uses = uses.unwrap_or_else(|| {
                AgentUse::new(&agent.user, &agent.host, agent.known_hosts.clone())
            });
            uses.join(&broker);
            let agent = agent.forwarding(&conn, &uses, &broker, withheld);
            let unreserve = |shells: &AtomicUsize| shells.fetch_sub(1, Ordering::AcqRel);
            let guard = EndOnDrop(Some(link.clone()));
            let b = broker.clone();
            let c = conn.clone();
            let command = command.filter(|_| note_command(&broker, withheld));
            let runs_command = command.is_some();
            // How the connection came up is known from the tab that made it; the shell is this tab's own.
            let rec = conn.timeline().sharing();
            broker.timeline(&rec);
            let timeline = rec.clone();
            let opened = rt.block_on(async move {
                b.progress(target_label, Step::OpeningShell);
                let pty = Pty::new(term, u32::from(initial.0), u32::from(initial.1))
                    .with_env(env)
                    .recorded(&rec);
                tokio::select! {
                    r = open_shell(&c, pty, None, agent.as_ref(), command.as_deref(), &b) => Some(r),
                    () = b.pane_closed() => None,
                }
            });
            let shell = match opened {
                None => {
                    unreserve(&shells);
                    return Err(io::Error::new(
                        ErrorKind::Interrupted,
                        "cancelled: the tab was closed",
                    ));
                }
                Some(Ok(s)) => s,
                Some(Err(
                    e @ (myxterm_ssh::Error::ChannelOpen(_) | myxterm_ssh::Error::Closed),
                )) => {
                    unreserve(&shells);
                    drop(conn);
                    let why = match e {
                        myxterm_ssh::Error::Closed => {
                            "The other tab's connection had ended; connecting again.".to_string()
                        }
                        e => format!("{e}; connecting again with a new sign-in."),
                    };
                    broker.note(NoteLevel::Warn, why);
                    // The fallback ends the link itself if it fails.
                    guard.disarm();
                    return fallback();
                }
                Some(Err(e)) => {
                    unreserve(&shells);
                    note_refused(&broker, &conn, runs_command, &e);
                    drop(conn);
                    broker.failed(&e);
                    return Err(io::Error::other(open_failed(runs_command, &e)));
                }
            };
            broker.connected_shared(&conn);
            if x11 {
                broker.note(
                    NoteLevel::Info,
                    "X11 forwarding isn't set up in a tab that shares its connection; for X11, use Duplicate, new sign-in in \
                    the command palette.",
                );
            }
            // The session's forwards, if this tab owns them (the owner tab closed before this duplicate opened).
            crate::forwards::start(&conn, forwards, withheld, broker.clone(), &rt, link.ended());
            let banner = format!(
                "{} New shell on the existing connection: no new sign-in.",
                connected_line(&conn)
            );
            guard.disarm();
            Ok(into_stream(
                &rt,
                conn,
                shell,
                &link,
                shells,
                withheld,
                runs_command,
                banner,
                broker,
                timeline,
                uses,
            ))
        }),
    }
}

/// The session's remote command isn't run by itself right after a replaced host key ([`UiBroker::withholds_acts`]): the
/// login shell opens instead and a note says why. Returns whether it may run.
fn note_command(b: &UiBroker, held: Withheld) -> bool {
    b.note_withheld(
        held,
        "The session's remote command wasn't run",
        "Reconnect to run it.",
    )
    .is_none()
}

/// As [`note_command`], for X11: a server that isn't who it says would reach this computer's screen and keyboard.
fn note_x11(b: &UiBroker, held: Withheld) -> bool {
    b.note_withheld(
        held,
        "X11 forwarding wasn't set up",
        "Reconnect to use X11 programs.",
    )
    .is_none()
}

/// What a session wants of agent forwarding, and what it takes to do it.
struct AgentWished {
    wish: Option<AgentWish>,
    source: AgentSource,
    legacy_sha1: bool,
    by_person: bool,
    user: String,
    host: String,
    known_hosts: Vec<std::path::PathBuf>,
}

impl AgentWished {
    fn of(target: &Target) -> AgentWished {
        AgentWished {
            wish: target.agent_forward.clone(),
            source: target.agent.clone(),
            legacy_sha1: target.legacy.rsa_sha1_user_sig,
            by_person: !target.unattended,
            user: target.hop.user.clone(),
            host: target.hop.host.clone(),
            known_hosts: target.known_hosts.clone(),
        }
    }

    /// `None`: off, or withheld right after a replaced host key, with a note.
    fn forwarding(
        self,
        conn: &Connection,
        uses: &Arc<AgentUse>,
        b: &UiBroker,
        held: Withheld,
    ) -> Option<Forwarding> {
        let wish = self.wish?;
        b.note_withheld(
            held,
            "Your SSH agent wasn't forwarded",
            "Reconnect to forward it.",
        )
        .is_none()
        .then(|| Forwarding {
            what: AgentForwarding {
                source: self.source,
                keys: wish.keys,
                rules: Rules {
                    mode: wish.mode,
                    prod: wish.prod,
                    first_contact: (conn.hops().last())
                        .is_none_or(|h| !h.host_key_status.verified_before()),
                    legacy_sha1: self.legacy_sha1,
                },
                by_person: self.by_person,
                person: uses.clone(),
            },
            uses: uses.clone(),
        })
    }
}

struct Forwarding {
    what: AgentForwarding,
    uses: Arc<AgentUse>,
}

/// Says what became of it, unless it is on: then the plate says it.
fn note_agent(b: &UiBroker, f: &Forwarding, o: Option<AgentOutcome>) {
    let text = match o {
        Some(AgentOutcome::On(on)) => return f.uses.is_on(&on),
        Some(AgentOutcome::Refused) => {
            "This server doesn't allow agent forwarding, so your keys stay on this computer."
        }
        Some(AgentOutcome::NoAgent) => {
            "Agent forwarding is on, but this session uses no SSH agent, so there is nothing to forward."
        }
        Some(AgentOutcome::NoKey) => {
            "Agent forwarding wasn't set up: only the key you signed in with is forwarded, and this sign-in used none. Choose \
             the keys in Edit session > Advanced."
        }
        None => return,
    };
    b.note(NoteLevel::Warn, text);
}

/// Why X11 forwarding can't be used.
enum X11Unavailable {
    /// None was found on this computer.
    Found { reason: String, why: X11Why },
    /// MyXterm's own can't be used: the whole line for the pane.
    Own(String),
    /// MyXterm's own isn't started for a connection that nobody asked for (an automatic reconnect).
    Unattended,
}

/// Tests: the X server [`stream_spec`] uses instead of looking for one (a test machine may have none).
#[cfg(feature = "test-hooks")]
#[doc(hidden)]
pub static TEST_X11: Mutex<Option<X11Status>> = Mutex::new(None);

fn x11_status() -> X11Status {
    #[cfg(feature = "test-hooks")]
    if let Some(s) = TEST_X11.lock().unwrap_or_else(|p| p.into_inner()).clone() {
        return s;
    }
    myxterm_ssh::x11::detect::detect(true)
}

/// `f`, with its notes going to the pane.
fn noting(mut f: X11Forwarding, broker: &Arc<UiBroker>) -> X11Forwarding {
    let weak = Arc::downgrade(broker);
    f.notify = Some(Arc::new(move |text| {
        if let Some(b) = weak.upgrade() {
            b.note(NoteLevel::Warn, text);
        }
    }));
    f
}

/// What X11 forwarding will use, or why it can't (reported as a note; the session connects anyway).
fn x11_forwarding(mode: X11Mode, broker: &Arc<UiBroker>) -> Result<X11Forwarding, X11Unavailable> {
    match x11_status() {
        X11Status::Available { display, .. } => {
            Ok(noting(X11Forwarding::new(mode, display), broker))
        }
        X11Status::Unavailable { reason, why } => Err(X11Unavailable::Found { reason, why }),
    }
}

/// The button of the note about a missing X server.
fn x11_action(why: X11Why) -> Option<NoteAction> {
    match why {
        X11Why::XQuartzStopped => Some(NoteAction::StartXQuartz),
        X11Why::NoServer => Some(NoteAction::GetXServer),
        X11Why::Other => None,
    }
}

/// Why the shell (or the session's remote command) couldn't be opened, as the pane shows it.
fn open_failed(command: bool, e: &myxterm_ssh::Error) -> String {
    match (command, e) {
        (false, e) => format!("couldn't open a shell: {e}"),
        (true, myxterm_ssh::Error::RequestRefused(_)) => {
            "couldn't run the session's remote command: the server \
            refused it (clear Remote command in Edit session > Advanced to get the login shell)"
                .into()
        }
        (true, e) => format!("couldn't run the session's remote command: {e}"),
    }
}

/// A login shell that the server ends sooner than this, with nothing sent to it, was never a terminal for this account
/// (BUG-313): `internal-sftp` and `nologin` answer at once and read nothing. Who leaves with `exit` or Ctrl+D has typed;
/// the time keeps out shells that a server ends later for a reason of its own (idle, a slow login script).
const SHELL_GONE_WITHIN: Duration = Duration::from_secs(5);

/// Whether a shell that the server ended was never a terminal. `sent`: something was sent to it.
fn never_a_terminal(command: bool, sent: bool, after: Duration) -> bool {
    !command && !sent && after < SHELL_GONE_WITHIN
}

/// Says that the account has no terminal, and offers its files. It opens nothing, and the connection ends as always.
fn note_no_terminal(b: &UiBroker) {
    b.note_with(
        NoteLevel::Info,
        "This account seems to have no terminal. Its files may still open.",
        Some(NoteAction::OpenFiles),
    );
}

/// [`note_no_terminal`], when the server refused the login shell or its PTY on a connection that is still there.
fn note_refused(b: &UiBroker, conn: &Connection, command: bool, e: &myxterm_ssh::Error) {
    if !command
        && matches!(e, myxterm_ssh::Error::RequestRefused(_))
        && conn.transport_end().is_none()
    {
        note_no_terminal(b);
    }
}

/// How the remote side ended, from its exit status.
fn exit_reason(command: bool, status: u32) -> String {
    match (command, status) {
        (true, 0) => "the remote command ended".into(),
        (true, s) => format!("the remote command exited with status {s}"),
        (false, s) => format!("the remote shell exited with status {s}"),
    }
}

const UNATTENDED_X: &str = "This tab reconnected by itself, so MyXterm's X server stays off and remote windows can't open. Reconnect it by hand to use them.";

/// Opens the shell, with X11 forwarding when the session asks for it. X11 problems become a note, never a failure.
/// With a remote command, that command runs on the PTY instead of the login shell (issue #292).
async fn open_shell(
    conn: &Connection,
    pty: Pty,
    x11: Option<Result<X11Forwarding, X11Unavailable>>,
    agent: Option<&Forwarding>,
    command: Option<&str>,
    b: &UiBroker,
) -> myxterm_ssh::Result<myxterm_ssh::Shell> {
    let x11 = match x11 {
        None => None,
        Some(Err(why)) => {
            let (line, action) = match why {
                X11Unavailable::Found { reason, why } => {
                    (X11Outcome::Unavailable(reason).line(), x11_action(why))
                }
                X11Unavailable::Own(line) => (line, None),
                X11Unavailable::Unattended => (UNATTENDED_X.into(), Some(NoteAction::Reconnect)),
            };
            b.note_with(NoteLevel::Warn, line, action);
            None
        }
        Some(Ok(f)) => Some(f),
    };
    let (shell, outcome, forwarded) = conn
        .open_pty_with(pty, command, x11.as_ref(), agent.map(|a| &a.what))
        .await?;
    if let Some(o) = outcome {
        let level = match &o {
            X11Outcome::Active {
                cookie: true,
                remote_display: false,
                ..
            } => NoteLevel::Info,
            _ => NoteLevel::Warn,
        };
        b.note(level, o.line());
    }
    if let Some(a) = agent {
        note_agent(b, a, forwarded);
    }
    Ok(shell)
}

/// "Connected to db (ssh-ed25519 SHA256:…, known host); signed in with publickey." Our text, from verified data.
pub(crate) fn connected_line(conn: &Connection) -> String {
    let Some(t) = conn.hops().last() else {
        return "Connected.".into();
    };
    let trust = t.host_key_status.label();
    // Where the trust came from and which certificate signed in, for who has to answer "why did it let me in?".
    let host = match &t.host_certificate {
        Some(c) => format!(" Trusted through its {c}."),
        None => String::new(),
    };
    let user = match &t.user_certificate {
        Some(c) => format!(" {}", c.used_text()),
        None => String::new(),
    };
    let via = if conn.hops().len() > 1 {
        format!(" through {} jump host(s)", conn.hops().len() - 1)
    } else {
        String::new()
    };
    format!(
        "Connected to {}@{}{via} ({} {}, {trust}); signed in with {}.{host}{user}",
        t.label.user,
        t.label.host,
        t.host_key.algorithm(),
        t.host_key.fingerprint(),
        t.authenticated_with
    )
}

struct Ctl {
    rt: Handle,
    writer: Arc<ChannelWriter>,
    /// This tab's strong reference (the Files panel's link holds a `Weak`). Closing the tab drops it; the transport
    /// ends when no other tab duplicated on it (SESS-106) holds one.
    conn: Mutex<Option<Arc<Connection>>>,
    close: watch::Sender<bool>,
    read_timeout: Mutex<Option<Duration>>,
    link: EngineLink,
    /// Shells on this connection, across its tabs. This tab's slot was reserved before its channel opened
    /// ([`reserve`]) and is released once, on close or drop.
    shells: Arc<AtomicUsize>,
    released: AtomicBool,
    /// The exit status, once the server said one.
    status: Mutex<Option<u32>>,
}

impl Ctl {
    fn new(
        rt: Handle,
        writer: Arc<ChannelWriter>,
        conn: Arc<Connection>,
        close: watch::Sender<bool>,
        link: EngineLink,
        shells: Arc<AtomicUsize>,
    ) -> Ctl {
        Ctl {
            rt,
            writer,
            conn: Mutex::new(Some(conn)),
            close,
            read_timeout: Mutex::new(None),
            link,
            shells,
            released: AtomicBool::new(false),
            status: Mutex::new(None),
        }
    }

    /// Gives this tab's shell slot back (once).
    fn release(&self) {
        if !self.released.swap(true, Ordering::AcqRel) {
            self.shells.fetch_sub(1, Ordering::AcqRel);
        }
    }
}

/// Takes one of the connection's shell slots if fewer than `max` are taken (check and take in one step, so two
/// duplicates at once can't both pass at `max - 1`).
fn reserve(shells: &AtomicUsize, max: usize) -> bool {
    shells
        .try_update(Ordering::AcqRel, Ordering::Acquire, |n| {
            (n < max).then_some(n + 1)
        })
        .is_ok()
}

/// Ends the link if connecting never completes.
pub(crate) struct EndOnDrop(pub(crate) Option<EngineLink>);

impl EndOnDrop {
    pub(crate) fn disarm(mut self) {
        self.0 = None;
    }
}

impl Drop for EndOnDrop {
    fn drop(&mut self) {
        if let Some(l) = self.0.take() {
            l.end("the connection couldn't be opened");
        }
    }
}

impl Drop for Ctl {
    fn drop(&mut self) {
        self.link.end("the terminal session ended");
        self.release();
    }
}

impl Ctl {
    /// Whether the connection is still there (this tab holds it and its transport hasn't ended).
    fn connected(&self) -> bool {
        (self.conn.lock().unwrap_or_else(|p| p.into_inner()))
            .as_ref()
            .is_some_and(|c| c.transport_end().is_none())
    }

    /// Why and how the transport ended, after the shell channel ended with no exit status and no EOF or CLOSE from
    /// the server (issue #327, Fable M8 and code review S10): the transport's end is what ended the channel, and it
    /// may be reported a moment later, so this waits up to [`TRANSPORT_END_WAIT`]. `None`: no end arrived in time;
    /// the caller says "unknown", which is never retried.
    fn transport_end(&self) -> Option<(String, EndKind)> {
        let (fut, conn) = {
            let conn = self.conn.lock().unwrap_or_else(|p| p.into_inner());
            let c = conn.as_ref()?.clone();
            (c.closed(), c)
        };
        let reason = self
            .rt
            .block_on(async { tokio::time::timeout(TRANSPORT_END_WAIT, fut).await })
            .ok()?;
        Some((reason, end_kind(&conn)))
    }
}

/// How the transport of `conn`, which has ended, ended.
pub(crate) fn end_kind(conn: &Connection) -> EndKind {
    match conn.transport_end() {
        Some(TransportEnd::Lost) => EndKind::Lost,
        Some(TransportEnd::ByServer) => EndKind::ClosedByPeer,
        Some(TransportEnd::Other) | None => EndKind::Unknown,
    }
}

impl StreamControl for Ctl {
    fn exit_status(&self) -> Option<u32> {
        *self.status.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn resize(&self, size: Size) {
        // Runs on the session's writer thread. A failure means the channel is gone; the reader reports it.
        let w = self.writer.clone();
        let _ = self
            .rt
            .block_on(async move { w.resize(u32::from(size.cols), u32::from(size.rows)).await });
    }

    fn set_read_timeout(&self, timeout: Option<Duration>) {
        *self.read_timeout.lock().unwrap_or_else(|p| p.into_inner()) = timeout;
    }

    fn close(&self) {
        // Never blocks: wake the reader, close this tab's channel (its remote shell or command ends even when another
        // tab keeps the connection, SESS-106), then drop this tab's reference (the last one's Drop disconnects on the
        // runtime).
        self.close.send_replace(true);
        self.writer.close_now();
        self.release();
        self.link.end("the terminal session ended");
        let conn = self.conn.lock().unwrap_or_else(|p| p.into_inner()).take();
        drop(conn);
    }
}

enum Got {
    Event(Option<ChannelEvent>),
    Closed,
    TimedOut,
}

struct ShellRead {
    rx: ChannelReader,
    rt: Handle,
    ctl: Arc<Ctl>,
    close: watch::Receiver<bool>,
    cur: Bytes,
    /// How the remote side ended, and whether it ended by itself (an exit status, not a signal).
    exit: Option<(String, bool)>,
    /// The session's remote command runs instead of the login shell: the exit reason names it.
    command: bool,
    broker: Arc<UiBroker>,
    opened: Instant,
    /// Something was sent to the shell: typed, pasted, or an answer of the terminal.
    sent: Arc<AtomicBool>,
}

impl ShellRead {
    /// The server ended the shell by itself: when that looks like an account with no terminal, the pane says so. What
    /// the server printed doesn't count: it is in any language, and it is the server's word.
    fn server_ended(&self) {
        let sent = self.sent.load(Ordering::Acquire);
        if never_a_terminal(self.command, sent, self.opened.elapsed()) && self.ctl.connected() {
            note_no_terminal(&self.broker);
        }
    }
}

impl Read for ShellRead {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            if !self.cur.is_empty() {
                let n = self.cur.len().min(buf.len());
                buf[..n].copy_from_slice(&self.cur.split_to(n));
                return Ok(n);
            }
            let timeout = *self
                .ctl
                .read_timeout
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            let (rx, close) = (&mut self.rx, &mut self.close);
            let got = self.rt.block_on(async move {
                let sleep = async {
                    match timeout {
                        Some(t) => tokio::time::sleep(t).await,
                        None => std::future::pending().await,
                    }
                };
                tokio::select! {
                    ev = rx.recv() => Got::Event(ev),
                    _ = close.wait_for(|c| *c) => Got::Closed,
                    () = sleep => Got::TimedOut,
                }
            });
            match got {
                Got::Closed => return Ok(0),
                Got::TimedOut => return Err(ErrorKind::TimedOut.into()),
                Got::Event(Some(ChannelEvent::Data(d) | ChannelEvent::Stderr(d))) => self.cur = d,
                Got::Event(Some(ChannelEvent::ExitStatus(s))) => {
                    *self.ctl.status.lock().unwrap_or_else(|p| p.into_inner()) = Some(s);
                    self.exit = Some((exit_reason(self.command, s), true));
                }
                Got::Event(Some(ChannelEvent::ExitSignal { signal, .. })) => {
                    let what = if self.command { "command" } else { "shell" };
                    self.exit = Some((format!("the remote {what} was killed by {signal}"), false));
                }
                Got::Event(Some(ChannelEvent::Eof)) => {}
                Got::Event(None) => {
                    if let Some(why) = self
                        .rx
                        .close_reason()
                        .as_ref()
                        .and_then(ChannelCloseReason::describe)
                    {
                        // A limit of ours closed the channel: not the server, not the network.
                        return Err(ended(EndKind::Failed, format!("shell: {why}")));
                    }
                    if let Some((e, by_itself)) = self.exit.take() {
                        if by_itself {
                            self.server_ended();
                        }
                        return Err(ended(EndKind::Exited, e));
                    }
                    // Fable code review 2: the server sent EOF or CLOSE, so it ended the shell (`exit` on a device that
                    // sends no exit status, its idle timeout), even if it then closed the socket with no disconnect
                    // message. Never "lost".
                    if self.rx.peer_ended() {
                        self.server_ended();
                        return Err(ended(EndKind::ClosedByPeer, "closed by the remote end"));
                    }
                    return Err(match self.ctl.transport_end() {
                        Some((r, EndKind::Lost)) => {
                            ended(EndKind::Lost, format!("connection lost: {r}"))
                        }
                        Some((r, kind)) => ended(kind, r),
                        None => ended(EndKind::Unknown, "the session ended"),
                    });
                }
            }
        }
    }
}

struct ShellWrite {
    tx: Arc<ChannelWriter>,
    rt: Handle,
    sent: Arc<AtomicBool>,
}

impl Write for ShellWrite {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        // Before it goes out: the shell may end on it at once.
        self.sent.store(true, Ordering::Release);
        let tx = self.tx.clone();
        self.rt
            .block_on(async move { tx.write(buf).await })
            .map_err(|e| io::Error::new(ErrorKind::BrokenPipe, e.to_string()))?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod no_terminal_tests {
    use super::*;

    #[test]
    fn only_an_untouched_login_shell_that_ends_at_once() {
        let s = Duration::from_secs;
        assert!(never_a_terminal(false, false, s(0)));
        assert!(never_a_terminal(false, false, s(4)));
        assert!(!never_a_terminal(false, false, s(5)));
        assert!(!never_a_terminal(false, true, s(0)), "typed: a person left");
        assert!(!never_a_terminal(true, false, s(0)), "a remote command");
    }
}

#[cfg(test)]
mod x11_note_tests {
    use super::*;

    #[test]
    fn each_reason_has_its_own_button() {
        assert_eq!(x11_action(X11Why::NoServer), Some(NoteAction::GetXServer));
        assert_eq!(
            x11_action(X11Why::XQuartzStopped),
            Some(NoteAction::StartXQuartz)
        );
        assert_eq!(x11_action(X11Why::Other), None);
    }
}
