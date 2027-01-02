use crate::agent_forward::grant::AgentGuard;
use crate::agent_forward::serve::{AgentForwarding, AgentOutcome};
use crate::broker::{Broker, DynBroker, HostKeyStatus};
use crate::channel::{self, ChannelStream, Exec, ExecOutput, Pty, Shell};
use crate::client::{self, ClosedTx, HopInfo, SshHandle};
use crate::config::ConnectConfig;
use crate::error::{Error, Result};
use crate::forward::{
    self, DynamicForward, ForwardHandle, LocalForward, RemoteForward, RemoteForwardHandle,
};
use crate::timeline::{Reason, Recorder, StepKind};
use crate::x11::{self, InboundGate, X11Forwarding, X11Mode, X11Outcome};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::runtime::Handle as Runtime;
use tokio::sync::watch;

/// Why [`Connection::exec_command`] failed, and whether the command may have reached the server.
#[derive(Debug)]
pub struct ExecFailure {
    /// The exec request went out and no clear answer came back: the command may be running.
    pub sent: bool,
    pub error: Error,
}

/// The SFTP subsystem as a byte stream, for an SFTP client of the caller's choice (e.g. `russh_sftp`'s `SftpSession`).
/// Pumped like every channel: a stalled SFTP reader pauses only this channel's sender (consumer-driven window), never
/// the transport.
pub type SftpStream = ChannelStream;

/// Aborts a spawned task when dropped (an early return must not leave an xauth run behind).
struct AbortOnDrop<T>(tokio::task::JoinHandle<T>);
impl<T> Drop for AbortOnDrop<T> {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Each hop's DISCONNECT from `Drop` or `disconnect` gives up after this long.
const DISCONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// Connects to `config.target`, through `config.jumps` if any. See the crate docs for the security policy.
///
/// Must be called inside a tokio runtime; the connection keeps a handle to it, so dropping the `Connection` (or any channel)
/// cleans up from any thread, including one without a runtime. Dropping the returned future mid-connect cancels a pending
/// host-key prompt and closes the sockets.
pub async fn connect<B: Broker>(config: ConnectConfig, broker: Arc<B>) -> Result<Connection> {
    connect_recorded(config, broker, Recorder::off()).await
}

/// [`connect`], with every hop's steps written down in `timeline` as they happen (SSH-002). A future dropped before it
/// is done is recorded as cancelled.
pub async fn connect_recorded<B: Broker>(
    config: ConnectConfig,
    broker: Arc<B>,
    timeline: Recorder,
) -> Result<Connection> {
    let broker: Arc<dyn DynBroker> = broker;
    let _guard = timeline.guard();
    let rt = Runtime::current();
    let closed: ClosedTx = Arc::new(watch::channel(None).0);
    let gate = Arc::new(InboundGate::default());
    let hops = client::connect_chain(
        &config,
        broker,
        &rt,
        closed.clone(),
        gate.clone(),
        &timeline,
    )
    .await?;
    let mut handles = Vec::with_capacity(hops.len());
    let mut infos = Vec::with_capacity(hops.len());
    let mut ended = Vec::with_capacity(hops.len());
    for h in hops {
        handles.push(Arc::new(h.handle));
        infos.push(h.info);
        ended.push(h.ended);
    }
    Ok(Connection {
        handles,
        hops: infos,
        ended,
        stop: watch::channel(false).0,
        closed,
        rt,
        request_timeout: config.timeout,
        limits: channel::Limits::of(&config),
        gate,
        timeline,
    })
}

/// An authenticated SSH connection (with its jump hops). Every channel shares this one transport, so no second
/// authentication ever happens for shells, exec, SFTP or forwards.
///
/// Dropping it stops its forwards and disconnects every hop, innermost first, on the runtime it was created in (from any
/// thread). [`Connection::disconnect`] does the same and waits until every hop's transport has ended.
pub struct Connection {
    /// Nearest hop first; the target is last.
    handles: Vec<Arc<SshHandle>>,
    hops: Vec<HopInfo>,
    ended: Vec<watch::Receiver<bool>>,
    /// Set when the Connection is dropped or disconnected: stops forwards.
    stop: watch::Sender<bool>,
    /// Set (with a reason) when any hop's transport ends by itself.
    closed: ClosedTx,
    rt: Runtime,
    request_timeout: Duration,
    limits: channel::Limits,
    /// Which server-opened channels are accepted (X11 grants).
    gate: Arc<InboundGate>,
    /// How this connection came up.
    timeline: Recorder,
}

fn say(m: &Mutex<Option<Reason>>) -> std::sync::MutexGuard<'_, Option<Reason>> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

impl Connection {
    fn target(&self) -> &Arc<SshHandle> {
        // `connect` never builds a Connection without at least the target.
        &self.handles[self.handles.len() - 1]
    }

    /// Every hop, nearest first, with its verified host key.
    pub fn hops(&self) -> &[HopInfo] {
        &self.hops
    }

    /// The target server's SSH identification line, once the key exchange recorded it.
    pub fn server_id(&self) -> Option<&str> {
        self.hops
            .last()
            .and_then(|h| h.negotiated.as_ref())
            .map(|n| n.server_id.as_str())
    }

    /// Hops whose unknown host key the broker accepted on this connection. Persist them with
    /// [`crate::KnownHosts::add`] if the user chose to.
    pub fn new_host_keys(&self) -> impl Iterator<Item = &HopInfo> {
        self.hops
            .iter()
            .filter(|h| h.host_key_status == HostKeyStatus::AcceptedFirstUse)
    }

    /// True once any hop's transport has ended (server closed, keepalive timeout, network loss).
    pub fn is_closed(&self) -> bool {
        self.closed.borrow().is_some()
    }

    /// Resolves, with a reason, when any hop's transport ends (no polling: M8).
    pub fn closed(&self) -> impl std::future::Future<Output = String> + Send + use<> {
        let mut rx = self.closed.subscribe();
        async move {
            match rx.wait_for(|v| v.is_some()).await {
                Ok(v) => v.as_ref().map(|(r, _)| r.clone()).unwrap_or_default(),
                Err(_) => "connection dropped".into(),
            }
        }
    }

    /// How the transport ended, once it has (issue #327, Fable M8). `None` while it is up.
    pub fn transport_end(&self) -> Option<crate::TransportEnd> {
        self.closed.borrow().as_ref().map(|(_, how)| *how)
    }

    /// Test only: asks the target hop for a key re-exchange (FLOW_CONTROL_R3 S3).
    #[cfg(feature = "test-fixture")]
    #[doc(hidden)]
    pub async fn test_rekey(&self) -> Result<()> {
        self.target()
            .rekey_soon()
            .await
            .map_err(|e| Error::Channel(e.to_string()))
    }

    /// A confirmed session channel, closed again if the caller drops it before handing it to a pump.
    /// How this connection came up, for a tab that shares it ([`Recorder::sharing`]); off for one made by [`connect`].
    pub fn timeline(&self) -> &Recorder {
        &self.timeline
    }

    async fn session_channel(&self) -> Result<channel::Opening> {
        self.session_channel_or(|_| ()).await
    }

    /// [`Self::session_channel`]; `why` hears the reason of a failure.
    async fn session_channel_or(&self, why: impl Fn(Reason)) -> Result<channel::Opening> {
        if self.is_closed() {
            why(Reason::ServerClosed);
            return Err(Error::Closed);
        }
        let ch = tokio::time::timeout(self.request_timeout, self.target().channel_open_session())
            .await
            .map_err(|_| {
                why(Reason::TimedOut);
                Error::ChannelOpen("no answer in time".into())
            })?
            .inspect_err(|e| {
                why(match e {
                    // Not a jump: whatever the code, the server refused the channel.
                    russh::Error::ChannelOpenFailure(_) => Reason::RequestRefused,
                    e => Reason::of_russh(e),
                });
            })
            .map_err(|e| match e {
                russh::Error::ChannelOpenFailure(f) => Error::ChannelOpen(format!("{f:?}")),
                // The transport went away while the open was in flight (before `closed` was set).
                russh::Error::Disconnect | russh::Error::SendError => Error::Closed,
                _ if self.is_closed() => Error::Closed,
                e => Error::Channel(e.to_string()),
            })?;
        Ok(channel::Opening::new(ch, &self.rt))
    }

    /// Opens an interactive shell on a PTY.
    pub async fn open_shell(&self, pty: Pty) -> Result<Shell> {
        self.open_pty(pty, None).await
    }

    /// Runs `command` on a PTY instead of the login shell, as `ssh -t host 'command'` does (a saved session's remote
    /// command, issue #292: `sudo -i`, `su -`). The command is one string passed to the remote shell verbatim, like
    /// OpenSSH's; the session ends when it exits. NUL and an empty command are refused.
    pub async fn open_command(&self, pty: Pty, command: &str) -> Result<Shell> {
        check_command(command)?;
        self.open_pty(pty, Some(command)).await
    }

    /// [`Connection::open_command`] with X11 forwarding (see [`Connection::open_shell_x11`]).
    pub async fn open_command_x11(
        &self,
        pty: Pty,
        fwd: &X11Forwarding,
        command: &str,
    ) -> Result<(Shell, X11Outcome)> {
        check_command(command)?;
        self.open_pty_x11(pty, fwd, Some(command)).await
    }

    async fn open_pty(&self, pty: Pty, command: Option<&str>) -> Result<Shell> {
        let rec = pty.timeline.clone();
        let _guard = rec.guard();
        let r = self.open_pty_steps(pty, command, &rec).await;
        rec.ended(r.as_ref().err());
        r
    }

    async fn open_pty_steps(
        &self,
        pty: Pty,
        command: Option<&str>,
        rec: &Recorder,
    ) -> Result<Shell> {
        rec.enter_target(StepKind::Channel);
        let mut ch = self.session_channel_or(|why| rec.fail(why)).await?;
        rec.enter_target(StepKind::Pty);
        let mut pending = channel::Pending::default();
        ch.request_pty(true, &pty.term, pty.cols, pty.rows, 0, 0, &[])
            .await
            .map_err(|e| Error::Channel(e.to_string()))?;
        channel::wait_reply(&mut ch, &mut pending, "pty", self.request_timeout).await?;
        send_env(&ch, &pty).await?;
        rec.enter_target(StepKind::Shell);
        self.start(&mut ch, &mut pending, command).await?;
        let (reader, writer) =
            channel::open_halves(ch.into_inner(), pending, self.limits, &self.rt);
        Ok(Shell { reader, writer })
    }

    /// The last request on a PTY channel: the login shell, or `command`.
    async fn start(
        &self,
        ch: &mut channel::Opening,
        pending: &mut channel::Pending,
        command: Option<&str>,
    ) -> Result<()> {
        match command {
            None => {
                ch.request_shell(true)
                    .await
                    .map_err(|e| Error::Channel(e.to_string()))?;
                channel::wait_reply(ch, pending, "shell", self.request_timeout).await
            }
            Some(c) => {
                ch.exec(true, c)
                    .await
                    .map_err(|e| Error::Channel(e.to_string()))?;
                channel::wait_reply(ch, pending, "command", self.request_timeout).await
            }
        }
    }

    /// Opens a shell, or `command`, on a PTY with what the session forwards. The agent goes to nothing else: a caller that
    /// opens a connection for a run, a file or a check has no way to ask for it by accident.
    pub async fn open_pty_with(
        &self,
        pty: Pty,
        command: Option<&str>,
        x11: Option<&X11Forwarding>,
        agent: Option<&AgentForwarding>,
    ) -> Result<(Shell, Option<X11Outcome>, Option<AgentOutcome>)> {
        if let Some(c) = command {
            check_command(c)?;
        }
        let rec = pty.timeline.clone();
        let _guard = rec.guard();
        let r = self
            .open_pty_with_steps(pty, x11, agent, command, &rec)
            .await;
        rec.ended(r.as_ref().err());
        r
    }

    /// How many channels to the agent were refused because nothing is forwarded.
    pub fn refused_agent_channels(&self) -> u64 {
        self.gate.agent.refused()
    }

    /// Opens an interactive shell on a PTY with X11 forwarding (SSH-018): the request goes between the PTY and the
    /// shell, as OpenSSH sends it. X11 problems never fail the shell; they come back as [`X11Outcome::Unavailable`].
    /// The forwarding ends with this shell (its channel closing or its reader dropped), not with the Connection.
    pub async fn open_shell_x11(
        &self,
        pty: Pty,
        fwd: &X11Forwarding,
    ) -> Result<(Shell, X11Outcome)> {
        self.open_pty_x11(pty, fwd, None).await
    }

    async fn open_pty_x11(
        &self,
        pty: Pty,
        fwd: &X11Forwarding,
        command: Option<&str>,
    ) -> Result<(Shell, X11Outcome)> {
        let (shell, outcome, _) = self.open_pty_with(pty, command, Some(fwd), None).await?;
        let none = || X11Outcome::Unavailable("internal error (no answer about X11)".into());
        Ok((shell, outcome.unwrap_or_else(none)))
    }

    async fn open_pty_with_steps(
        &self,
        pty: Pty,
        x11: Option<&X11Forwarding>,
        agent: Option<&AgentForwarding>,
        command: Option<&str>,
        rec: &Recorder,
    ) -> Result<(Shell, Option<X11Outcome>, Option<AgentOutcome>)> {
        // The xauth run may wait for a socket-activated X server; it needs nothing from the server, so start it now.
        let prepared = x11.map(|f| {
            let own = f.clone();
            let run = self.rt.spawn(async move { x11::prepare(&own).await });
            (f, AbortOnDrop(run))
        });
        rec.enter_target(StepKind::Channel);
        let mut ch = self.session_channel_or(|why| rec.fail(why)).await?;
        rec.enter_target(StepKind::Pty);
        let mut pending = channel::Pending::default();
        ch.request_pty(true, &pty.term, pty.cols, pty.rows, 0, 0, &[])
            .await
            .map_err(|e| Error::Channel(e.to_string()))?;
        channel::wait_reply(&mut ch, &mut pending, "pty", self.request_timeout).await?;
        send_env(&ch, &pty).await?;
        let (x11_guard, x11_outcome) = match prepared {
            None => (None, None),
            Some((fwd, run)) => {
                let (g, o) = (self.request_x11(&mut ch, &mut pending, fwd, run, rec)).await?;
                (g, Some(o))
            }
        };
        let (agent_guard, agent_outcome) = match agent {
            None => (None, None),
            Some(fwd) => {
                let (g, o) = self.request_agent(&mut ch, &mut pending, fwd).await?;
                (g, Some(o))
            }
        };
        rec.enter_target(StepKind::Shell);
        self.start(&mut ch, &mut pending, command).await?;
        let hooks: Vec<channel::OnEnd> = (x11_guard.iter().map(|g| g.end_hook()))
            .chain(agent_guard.iter().map(|g| g.end_hook()))
            .collect();
        let end = (!hooks.is_empty()).then(|| {
            let all: channel::OnEnd = Box::new(move || hooks.into_iter().for_each(|h| h()));
            (
                all,
                Box::new((x11_guard, agent_guard)) as Box<dyn Send + Sync>,
            )
        });
        let (reader, writer) =
            channel::open_halves_with(ch.into_inner(), pending, self.limits, end, &self.rt);
        Ok((Shell { reader, writer }, x11_outcome, agent_outcome))
    }

    /// Asks the server to forward the agent on this shell's channel. A server that says no costs the shell nothing.
    async fn request_agent(
        &self,
        ch: &mut channel::Opening,
        pending: &mut channel::Pending,
        fwd: &AgentForwarding,
    ) -> Result<(Option<AgentGuard>, AgentOutcome)> {
        if fwd.source == crate::AgentSource::Disabled {
            return Ok((None, AgentOutcome::NoAgent));
        }
        let signed_in = self.hops.last().and_then(|h| h.user_key.as_deref());
        let Some(keys) = fwd.keys.for_connection(signed_in) else {
            return Ok((None, AgentOutcome::NoKey));
        };
        let fwd = &AgentForwarding {
            keys,
            ..fwd.clone()
        };
        // The target's own key exchange, never a jump host's.
        let (id, forwarded) = (self.gate.agent).install(fwd, self.target().agent_session_binding());
        let guard = AgentGuard::new(&self.gate, id);
        ch.agent_forward(true)
            .await
            .map_err(|e| Error::Channel(e.to_string()))?;
        match channel::wait_reply(ch, pending, "agent", self.request_timeout).await {
            Ok(()) => Ok((Some(guard), AgentOutcome::On(forwarded))),
            // Dropping the guard ends the grant, with any channel opened meanwhile.
            Err(Error::RequestRefused(_)) => Ok((None, AgentOutcome::Refused)),
            Err(e) => Err(e),
        }
    }

    async fn request_x11(
        &self,
        ch: &mut channel::Opening,
        pending: &mut channel::Pending,
        fwd: &X11Forwarding,
        mut run: AbortOnDrop<std::result::Result<x11::Prepared, String>>,
        rec: &Recorder,
    ) -> Result<(Option<x11::GrantGuard>, X11Outcome)> {
        // The local xauth run is this computer's time.
        let waiting = rec.wait();
        let prepared = match (&mut run.0).await {
            Ok(r) => r,
            Err(e) => Err(format!("internal error: {e}")),
        };
        drop(waiting);
        Ok(match prepared {
            Err(why) => (None, X11Outcome::Unavailable(why)),
            Ok(p) => {
                // Our own server has its own cookie; nothing is looked for.
                let cookie = p.real.is_some() || fwd.own.is_some();
                let fake = x11::hex(&p.fake[..]);
                // Installed before the request: a fast server may open a channel right after its reply.
                match self.gate.install(p, fwd, &self.rt) {
                    Err(why) => (None, X11Outcome::Unavailable(why)),
                    Ok(guard) => {
                        ch.request_x11(true, false, "MIT-MAGIC-COOKIE-1", fake, fwd.display.screen)
                            .await
                            .map_err(|e| Error::Channel(e.to_string()))?;
                        match channel::wait_reply(ch, pending, "x11", self.request_timeout).await {
                            Ok(()) => (
                                Some(guard),
                                X11Outcome::Active {
                                    mode: fwd.mode,
                                    display: fwd.display.raw.clone(),
                                    cookie,
                                    lifetime: (fwd.mode == X11Mode::Untrusted).then_some(fwd.untrusted_lifetime),
                                    remote_display: fwd.own.is_none() && !fwd.display.target.is_local(),
                                    own: fwd.own.is_some(),
                                },
                            ),
                            // Dropping the guard revokes the grant, including any channel opened meanwhile.
                            Err(Error::RequestRefused(_)) => (
                                None,
                                X11Outcome::Unavailable(
                                    "the server refused it (X11Forwarding is off in its sshd_config, or xauth is missing there)"
                                        .into(),
                                ),
                            ),
                            Err(e) => return Err(e),
                        }
                    }
                }
            }
        })
    }

    /// Runs a command given as argv (quoted for a POSIX remote shell, see [`crate::shell_quote`]). No PTY.
    pub async fn exec<S: AsRef<str>>(&self, argv: &[S]) -> Result<Exec> {
        let command = channel::shell_quote(argv)?;
        let mut ch = self.session_channel().await?;
        let mut pending = channel::Pending::default();
        ch.exec(true, command)
            .await
            .map_err(|e| Error::Channel(e.to_string()))?;
        channel::wait_reply(&mut ch, &mut pending, "exec", self.request_timeout).await?;
        let (reader, writer) =
            channel::open_halves(ch.into_inner(), pending, self.limits, &self.rt);
        Ok(Exec { reader, writer })
    }

    /// A stream to `host:port` as the SSH server reaches it (`ssh -W`): no listener on this computer. Dropping it closes the
    /// channel.
    pub async fn open_direct(&self, host: &str, port: u16) -> Result<ChannelStream> {
        if self.is_closed() {
            return Err(Error::Closed);
        }
        if host.is_empty() || host.contains('\0') || port == 0 {
            return Err(Error::Config("no address to connect to".into()));
        }
        let open = self
            .target()
            .channel_open_direct_tcpip(host, u32::from(port), "127.0.0.1", 0);
        match tokio::time::timeout(self.request_timeout, open).await {
            Ok(Ok(ch)) => Ok(ChannelStream::new(ch, self.limits, &self.rt)),
            Ok(Err(russh::Error::ChannelOpenFailure(f))) => {
                Err(Error::ChannelOpen(format!("{f:?}")))
            }
            Ok(Err(_)) if self.is_closed() => Err(Error::Closed),
            Ok(Err(e)) => Err(Error::ChannelOpen(e.to_string())),
            Err(_) => Err(Error::ChannelOpen("no answer in time".into())),
        }
    }

    /// Runs `command` (one string, passed to the remote shell **verbatim**: the caller quotes it) without a PTY and
    /// returns its stdin/stdout as a byte stream (stderr ignored). Used by the Files panel's SCP mode (SFTP-002),
    /// which quotes its single path argument itself. NUL is refused. Dropping the stream closes the channel.
    pub async fn open_exec_stream(&self, command: &str) -> Result<ChannelStream> {
        if command.is_empty() || command.contains('\0') {
            return Err(Error::Config("empty command or NUL in it".into()));
        }
        let mut ch = self.session_channel().await?;
        let mut pending = channel::Pending::default();
        ch.exec(true, command)
            .await
            .map_err(|e| Error::Channel(e.to_string()))?;
        channel::wait_reply(&mut ch, &mut pending, "exec", self.request_timeout).await?;
        Ok(ChannelStream::with_pending(
            ch.into_inner(),
            pending,
            self.limits,
            &self.rt,
        ))
    }

    /// [`Connection::open_exec_stream`] with stderr beside it (bounded; pieces nobody takes in time are dropped).
    pub async fn open_exec_stream_with_errors(
        &self,
        command: &str,
    ) -> Result<(ChannelStream, tokio::sync::mpsc::Receiver<Vec<u8>>)> {
        Ok(self.open_exec_stream(command).await?.with_errors())
    }

    /// Runs `command` exactly as given (one SSH `exec` string, interpreted by the account's login shell), without a PTY,
    /// and closes stdin at once so a command that reads it gets EOF instead of waiting. For Run on N hosts (AUTO-002),
    /// where the user typed the command and saw its exact bytes before anything ran; everything else uses
    /// [`Connection::exec`] with structured argv.
    ///
    /// The error says whether the exec request had been sent: a refusal or a failure to open the channel means the
    /// command never ran; a lost reply means it may have.
    pub async fn exec_command(&self, command: &str) -> std::result::Result<Exec, ExecFailure> {
        if command.is_empty() || command.contains('\0') {
            return Err(ExecFailure {
                sent: false,
                error: Error::Config("empty command or NUL byte".into()),
            });
        }
        let mut ch = self
            .session_channel()
            .await
            .map_err(|error| ExecFailure { sent: false, error })?;
        let mut pending = channel::Pending::default();
        ch.exec(true, command.as_bytes().to_vec())
            .await
            .map_err(|e| ExecFailure {
                sent: false,
                error: Error::Channel(e.to_string()),
            })?;
        match channel::wait_reply(&mut ch, &mut pending, "exec", self.request_timeout).await {
            Ok(()) => {}
            Err(error @ Error::RequestRefused(_)) => {
                return Err(ExecFailure { sent: false, error });
            }
            Err(error) => return Err(ExecFailure { sent: true, error }),
        }
        let (reader, writer) =
            channel::open_halves(ch.into_inner(), pending, self.limits, &self.rt);
        let _ = writer.eof().await;
        Ok(Exec { reader, writer })
    }

    /// Runs argv and collects stdout/stderr up to `max_bytes` in total (then closes the channel and sets `truncated`).
    pub async fn exec_output<S: AsRef<str>>(
        &self,
        argv: &[S],
        max_bytes: usize,
    ) -> Result<ExecOutput> {
        let exec = self.exec(argv).await?;
        Ok(channel::collect(exec, max_bytes).await)
    }

    /// Opens the `sftp` subsystem and returns its byte stream. A server without SFTP fails here (no hang).
    pub async fn open_sftp_stream(&self) -> Result<SftpStream> {
        self.open_sftp_stream_recorded(&Recorder::off()).await
    }

    /// [`Self::open_sftp_stream`] as a step in the tab's `timeline`. A later one takes the place of an earlier one.
    pub async fn open_sftp_stream_recorded(&self, timeline: &Recorder) -> Result<SftpStream> {
        let step = timeline.sftp();
        let failed = Mutex::new(None);
        let r = self.open_sftp_steps(&failed).await;
        step.finish(match &r {
            Ok(_) => None,
            Err(e) => Some(say(&failed).take().unwrap_or_else(|| e.reason())),
        });
        r
    }

    /// `failed`: the reason, where the error doesn't say it.
    async fn open_sftp_steps(&self, failed: &Mutex<Option<Reason>>) -> Result<SftpStream> {
        let mut ch = self
            .session_channel_or(|why| *say(failed) = Some(why))
            .await?;
        ch.request_subsystem(true, "sftp")
            .await
            .map_err(|e| Error::Channel(e.to_string()))?;
        let mut pending = channel::Pending::default();
        match channel::wait_reply(
            &mut ch,
            &mut pending,
            "sftp subsystem",
            self.request_timeout,
        )
        .await
        {
            Ok(()) => {}
            Err(Error::RequestRefused(_)) => {
                return Err(Error::SftpUnavailable(
                    "the server has no SFTP subsystem".into(),
                ));
            }
            Err(e) => {
                *say(failed) = Some(e.reason());
                return Err(Error::SftpUnavailable(e.to_string()));
            }
        }
        if !pending.is_empty() {
            *say(failed) = Some(Reason::Protocol);
            return Err(Error::SftpUnavailable(
                "the server sent data before the SFTP handshake".into(),
            ));
        }
        Ok(ChannelStream::new(ch.into_inner(), self.limits, &self.rt))
    }

    /// Opens SFTP and runs the protocol handshake with `russh_sftp`, bounded by the connection timeout.
    pub async fn open_sftp(&self) -> Result<russh_sftp::client::SftpSession> {
        let stream = self.open_sftp_stream().await?;
        tokio::time::timeout(
            self.request_timeout,
            russh_sftp::client::SftpSession::new(stream),
        )
        .await
        .map_err(|_| Error::SftpUnavailable("no SFTP handshake reply".into()))?
        .map_err(|e| Error::SftpUnavailable(e.to_string()))
    }

    /// Starts a local port forward. Loopback-only unless `spec.allow_non_loopback`. It stops when its handle is dropped,
    /// when the Connection is dropped, or when the transport ends.
    pub async fn forward_local(&self, spec: LocalForward) -> Result<ForwardHandle> {
        forward::start(forward::Ctx {
            handle: self.target().clone(),
            spec,
            socks: false,
            stop: self.stop.subscribe(),
            closed: self.closed.subscribe(),
            open_timeout: self.request_timeout,
            limits: self.limits,
            rt: self.rt.clone(),
        })
        .await
    }

    /// Starts a dynamic (SOCKS5) forward, `ssh -D` (issue #335). Loopback-only unless `spec.allow_non_loopback`; it
    /// stops like [`Connection::forward_local`].
    pub async fn forward_dynamic(&self, spec: DynamicForward) -> Result<ForwardHandle> {
        let mut local = LocalForward::new("", 0);
        local.bind = spec.bind;
        local.allow_non_loopback = spec.allow_non_loopback;
        local.max_connections = spec.max_connections;
        forward::start(forward::Ctx {
            handle: self.target().clone(),
            spec: local,
            socks: true,
            stop: self.stop.subscribe(),
            closed: self.closed.subscribe(),
            open_timeout: self.request_timeout,
            limits: self.limits,
            rt: self.rt.clone(),
        })
        .await
    }

    /// Asks the target server to listen and carry connections back here, `ssh -R` (issue #335). Only its port's
    /// `forwarded-tcpip` channels are accepted; it stops when its handle or the Connection is dropped.
    pub async fn forward_remote(&self, spec: RemoteForward) -> Result<RemoteForwardHandle> {
        self.start_remote(spec, None).await
    }

    /// [`Connection::forward_remote`] for a destination that must know who comes: `visitors` learns of every connection
    /// where the server says it came from, may refuse it, and hears by which address of this machine it goes on.
    pub async fn forward_remote_for(
        &self,
        spec: RemoteForward,
        visitors: Arc<dyn forward::Visitors>,
    ) -> Result<RemoteForwardHandle> {
        self.start_remote(spec, Some(visitors)).await
    }

    async fn start_remote(
        &self,
        spec: RemoteForward,
        visitors: Option<Arc<dyn forward::Visitors>>,
    ) -> Result<RemoteForwardHandle> {
        let label = &self.hops[self.hops.len() - 1].label;
        forward::start_remote(forward::RemoteCtx {
            handle: self.target().clone(),
            gate: self.gate.clone(),
            spec,
            visitors,
            server: (label.host.clone(), label.port),
            open_timeout: self.request_timeout,
            limits: self.limits,
            rt: self.rt.clone(),
        })
        .await
    }

    /// Disconnects every hop (innermost first) and waits, bounded, until each hop's transport has ended.
    pub async fn disconnect(mut self) {
        let _ = self.stop.send(true);
        self.gate.shutdown();
        // Issue #327 (Fable code review S11): our own disconnect is never "lost", whatever russh reports after it.
        client::mark_closed(
            &self.closed,
            "disconnected".into(),
            client::TransportEnd::Other,
        );
        let handles: Vec<Arc<SshHandle>> = self.handles.drain(..).rev().collect();
        let ended: Vec<watch::Receiver<bool>> = self.ended.drain(..).rev().collect();
        for (h, mut e) in handles.into_iter().zip(ended) {
            let _ = tokio::time::timeout(
                DISCONNECT_TIMEOUT,
                h.disconnect(russh::Disconnect::ByApplication, "", "en"),
            )
            .await;
            drop(h);
            let _ = tokio::time::timeout(DISCONNECT_TIMEOUT, e.wait_for(|v| *v)).await;
        }
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        let _ = self.stop.send(true);
        self.gate.shutdown();
        if self.handles.is_empty() {
            return; // `disconnect` already ran
        }
        client::mark_closed(
            &self.closed,
            "disconnected".into(),
            client::TransportEnd::Other,
        );
        let handles: Vec<Arc<SshHandle>> = self.handles.drain(..).rev().collect();
        // The captured runtime, not the ambient one: tabs are dropped on the UI thread, where no runtime is current (B4).
        self.rt.spawn(async move {
            for h in handles {
                let _ = tokio::time::timeout(
                    DISCONNECT_TIMEOUT,
                    h.disconnect(russh::Disconnect::ByApplication, "", "en"),
                )
                .await;
            }
        });
    }
}

impl std::fmt::Debug for Connection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Connection")
            .field("hops", &self.hops)
            .finish_non_exhaustive()
    }
}

/// The longest remote command [`Connection::open_command`] sends. A typed one has at most 1024 bytes (the session
/// editor's limit); the programs MyXterm starts itself in a container, a pod or tmux are longer. Below what small SSH
/// servers take (Dropbear: 9000).
pub const MAX_COMMAND: usize = 8 * 1024;

async fn send_env(ch: &channel::Opening, pty: &Pty) -> Result<()> {
    for (name, value) in &pty.env {
        ch.set_env(false, name.as_str(), value.as_str())
            .await
            .map_err(|e| Error::Channel(e.to_string()))?;
    }
    Ok(())
}

/// A remote command for [`Connection::open_command`]: not empty, at most [`MAX_COMMAND`] bytes, and no control
/// characters (a line break would start a second command; NUL ends the string on the server side). The callers check
/// this too; this is the last line before the wire.
fn check_command(command: &str) -> Result<()> {
    if command.trim().is_empty() {
        return Err(Error::Channel("the remote command is empty".into()));
    }
    if command.len() > MAX_COMMAND {
        return Err(Error::Channel(format!(
            "the remote command is longer than {MAX_COMMAND} bytes"
        )));
    }
    if command.chars().any(char::is_control) {
        return Err(Error::Channel(
            "the remote command contains a control character".into(),
        ));
    }
    Ok(())
}
