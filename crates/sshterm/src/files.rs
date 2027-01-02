//! The Files panel over a built-in-engine tab's own connection (SFTP-001 on SSH-013): [`EngineLink`] is the tab's
//! seat for its [`Connection`], filled once the shell is open, and implements [`myxterm_files::Channels`] so the
//! Files engine opens its SFTP subsystem and helper commands as new channels on that connection. No second login, no
//! second host-key prompt.
//!
//! Ownership: each tab's stream control holds one strong reference to the connection; a tab duplicated on the same
//! connection (SESS-106) holds another, so the transport ends with the **last** tab using it. The link holds a `Weak`,
//! upgraded only while a channel is being opened. A tab's link ends when that tab's shell ends or the tab closes, even
//! if the transport lives on for another tab: its Files panel watches [`Channels::closed`], which resolves on the
//! link's end as well as the transport's, and drops its SFTP session; its forwards stop on [`EngineLink::ended`]. A
//! failing SFTP channel closes only itself: the shell channel and the transport keep running (the pump design of
//! `myxterm_ssh::channel`).

use crate::agent_use::AgentUse;
use crate::broker::UiBroker;
use crate::replaced::Withheld;
use myxterm_files::root::{AskSudo, Press, RootLogin, SudoQuestion};
use myxterm_files::{BoxFuture, Channels, CommandOutput, OpenError, SftpIo};
use myxterm_ssh::timeline::Recorder;
use myxterm_ssh::{ChannelEvent, Connection, Error};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError, Weak};
use tokio::runtime::Handle;
use tokio::sync::watch;

#[derive(Clone)]
enum State {
    /// Signing in, or the shell isn't open yet.
    Connecting,
    Up {
        conn: Weak<Connection>,
        rt: Handle,
        /// Shells open on this connection, across every tab that shares it (SESS-106).
        shells: Arc<AtomicUsize>,
        /// What the session does by itself was withheld on this connection ([`UiBroker::withholds_acts`]): in every
        /// tab that shares it.
        ///
        /// [`UiBroker::withholds_acts`]: crate::UiBroker
        withheld: Withheld,
        /// Whom sudo's questions go to ([`EngineLink::root_login`]): this tab's pane, also when the connection is shared.
        broker: Option<Arc<UiBroker>>,
        /// This tab's record of its connection (SSH-002): the Files panel's SFTP is a step in it.
        timeline: Recorder,
        /// The connection's forwarded agent (SSH-017), the same in every tab that shares it.
        agent: Option<Arc<AgentUse>>,
    },
    /// Will never be up again (sign-in failed or cancelled, shell ended, tab closed).
    Ended(String),
}

/// A tab's connection seat, shared by the tab (which fills and ends it) and its Files panel (which opens channels).
/// Cheap to clone.
#[derive(Clone)]
pub struct EngineLink {
    state: Arc<watch::Sender<State>>,
    own_x: Arc<Mutex<OwnXSeat>>,
}

/// MyXterm's own X server of this connection, started without the PROD question and with windows that don't say PROD.
#[derive(Default)]
enum OwnXSeat {
    #[default]
    None,
    Has(Weak<myxterm_x_server::Own>),
    /// The tab is PROD since; also when that came before the X server was set up.
    NowProd,
}

impl Default for EngineLink {
    fn default() -> Self {
        EngineLink {
            state: Arc::new(watch::channel(State::Connecting).0),
            own_x: Arc::default(),
        }
    }
}

impl std::fmt::Debug for EngineLink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let s = match &*self.state.borrow() {
            State::Connecting => "connecting".to_string(),
            State::Up { .. } => "up".to_string(),
            State::Ended(r) => format!("ended: {r}"),
        };
        f.debug_tuple("EngineLink").field(&s).finish()
    }
}

/// A tab's live connection, lent to a new shell on it (SESS-106): see [`EngineLink::shared`].
pub struct SharedConnection {
    pub(crate) conn: Arc<Connection>,
    pub(crate) rt: Handle,
    pub(crate) shells: Arc<AtomicUsize>,
    pub(crate) withheld: Withheld,
    pub(crate) agent: Option<Arc<AgentUse>>,
}

impl SharedConnection {
    /// Shells open on this connection now, across all its tabs.
    pub fn shells(&self) -> usize {
        self.shells.load(Ordering::Acquire)
    }
}

impl EngineLink {
    /// A link that is already up on `conn` (whose channels run on `rt`). The caller keeps `conn` alive.
    pub fn for_connection(conn: &Arc<Connection>, rt: Handle) -> EngineLink {
        let link = EngineLink::default();
        link.set_up(conn, rt);
        link
    }

    pub(crate) fn set_up(&self, conn: &Arc<Connection>, rt: Handle) {
        self.set_up_counted(
            conn,
            rt,
            Arc::default(),
            Withheld::No,
            None,
            Recorder::off(),
            None,
        );
    }

    /// [`EngineLink::set_up`] with the connection's shell count (shared by every tab on the connection) and whether the
    /// session's own acts were withheld on it. `timeline` is this tab's record.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn set_up_counted(
        &self,
        conn: &Arc<Connection>,
        rt: Handle,
        shells: Arc<AtomicUsize>,
        withheld: Withheld,
        broker: Option<Arc<UiBroker>>,
        timeline: Recorder,
        agent: Option<Arc<AgentUse>>,
    ) {
        self.state.send_replace(State::Up {
            conn: Arc::downgrade(conn),
            rt,
            shells,
            withheld,
            broker,
            timeline,
            agent,
        });
    }

    /// Files as root on this tab's connection (SFTP-101): sudo asks in this tab's pane. `press`: a person asked for it,
    /// here and now. With it, whose files these are ([`EngineLink::deploy_target`]). Both are of the connection as it is
    /// now, not of what a reconnect puts here later (R2 S2). Refused right after a replaced host key, like everything
    /// else the server would get out of it, and in a tab that reconnected with nobody at it.
    pub fn root_login(&self, press: Press) -> Result<(RootLogin, String), NoRoot> {
        let now = self.state.borrow().clone();
        let State::Up {
            broker, withheld, ..
        } = &now
        else {
            return Err(NoRoot::NotUp);
        };
        match withheld {
            Withheld::No => {}
            // Whoever comes to the tab now can't look at the key any more either: reconnecting by hand shows it.
            Withheld::UntilReconnect | Withheld::NobodyHere => return Err(NoRoot::KeyReplaced),
        }
        let broker = broker.clone().ok_or(NoRoot::NotUp)?;
        if !broker.somebody_is_here() {
            return Err(NoRoot::NobodyHere);
        }
        let pinned = EngineLink {
            state: Arc::new(watch::channel(now).0),
            own_x: Arc::default(),
        };
        let (conn, _) = pinned.conn().map_err(|_| NoRoot::NotUp)?;
        let hop = conn.hops().last().ok_or(NoRoot::NotUp)?.label.clone();
        let target = Self::account(&conn).map_err(|_| NoRoot::NotUp)?;
        let ask = Arc::new(PaneAsk { broker, hop });
        let channels = Arc::new(Pinned {
            to: pinned,
            tab: self.clone(),
        });
        Ok((RootLogin::new(channels, ask, press), target))
    }

    /// A person took the tab back that reconnected by itself: Files as root may be asked for on this connection
    /// (check P2). Nothing else changes: what the sign-in withheld stays withheld.
    pub fn taken_back(&self) {
        if let State::Up {
            broker: Some(b), ..
        } = &*self.state.borrow()
        {
            b.somebody_came();
        }
    }

    /// This tab's connection, for a new shell on it (SESS-106): only while the link is up and the transport alive.
    /// The caller holds a strong reference for as long as it keeps the result, so a duplicate takes it only for its
    /// own channel open and drops it before anything else (a fallback sign-in never pins this transport).
    pub fn shared(&self) -> Option<SharedConnection> {
        match &*self.state.borrow() {
            State::Up {
                conn,
                rt,
                shells,
                withheld,
                agent,
                ..
            } => {
                let conn = conn.upgrade().filter(|c| !c.is_closed())?;
                Some(SharedConnection {
                    conn,
                    rt: rt.clone(),
                    shells: shells.clone(),
                    withheld: *withheld,
                    agent: agent.clone(),
                })
            }
            _ => None,
        }
    }

    /// Resolves once this link has ended (its tab closed, its shell ended, or connecting failed), even if the
    /// transport lives on for another tab. Runtime-agnostic.
    pub fn ended(&self) -> impl std::future::Future<Output = ()> + Send + 'static {
        let mut rx = self.state.subscribe();
        async move {
            let _ = rx.wait_for(|s| matches!(s, State::Ended(_))).await;
        }
    }

    /// `own` belongs to this tab, which wasn't PROD when it was opened.
    pub(crate) fn has_own_x(&self, own: &Arc<myxterm_x_server::Own>) {
        let mut seat = self.own_x.lock().unwrap_or_else(PoisonError::into_inner);
        if matches!(*seat, OwnXSeat::NowProd) {
            own.fail(crate::own_x::NOW_PROD);
        } else {
            *seat = OwnXSeat::Has(Arc::downgrade(own));
        }
    }

    /// The tab was marked PROD while it was open: its X server ends, with a line in the pane, and doesn't start again on
    /// this connection. The next connection asks (SSH-018, gate R2 SHOULD 4).
    pub fn became_prod(&self) {
        let mut seat = self.own_x.lock().unwrap_or_else(PoisonError::into_inner);
        if let OwnXSeat::Has(own) = std::mem::replace(&mut *seat, OwnXSeat::NowProd)
            && let Some(own) = own.upgrade()
        {
            own.fail(crate::own_x::NOW_PROD);
        }
    }

    /// Whether both are the seat of the same tab's same connection (a tab that reconnected has a new one).
    pub fn same(&self, other: &EngineLink) -> bool {
        Arc::ptr_eq(&self.state, &other.state)
    }

    /// Whether both sit on one live connection: the same tab, or a duplicate that shares it.
    pub fn same_connection(&self, other: &EngineLink) -> bool {
        self.same(other)
            || matches!(
                (&*self.state.borrow(), &*other.state.borrow()),
                (State::Up { conn: a, .. }, State::Up { conn: b, .. }) if Weak::ptr_eq(a, b)
            )
    }

    /// Marks the link ended (first reason wins). Channels already open close with the connection.
    pub fn end(&self, reason: impl Into<String>) {
        let reason = reason.into();
        self.state.send_if_modified(|s| {
            if matches!(s, State::Ended(_)) {
                return false;
            }
            *s = State::Ended(reason);
            true
        });
    }

    /// True while the connection is signed in with its shell open.
    pub fn is_up(&self) -> bool {
        matches!(&*self.state.borrow(), State::Up { conn, .. } if conn.strong_count() > 0)
    }

    /// Resolves `true` once up, `false` if the link ended first. Runtime-agnostic (the UI awaits it on its executor).
    pub fn up(&self) -> impl std::future::Future<Output = bool> + Send + 'static {
        let mut rx = self.state.subscribe();
        async move {
            matches!(
                rx.wait_for(|s| !matches!(s, State::Connecting))
                    .await
                    .map(|s| s.clone()),
                Ok(State::Up { .. })
            )
        }
    }

    /// Whose connection this really is, whatever its tab or its session is called: the user, host and port of the last
    /// hop. `None` while it isn't up.
    pub fn signed_in_as(&self) -> Option<(String, String, u16)> {
        let (conn, _) = self.conn().ok()?;
        let hop = &conn.hops().last()?.label;
        Some((hop.user.clone(), hop.host.clone(), hop.port))
    }

    /// The account a deploy would add a key to: `user@host:port, host key SHA256:…` of the connection's target hop, read
    /// from the connection itself (not from the pane's title or the session), KEY_MANAGER_R1 B4.
    pub fn deploy_target(&self) -> Result<String, String> {
        let (conn, _) = self.conn()?;
        Self::account(&conn)
    }

    fn account(conn: &Connection) -> Result<String, String> {
        let target = myxterm_ssh::deploy::deploy_target(conn)
            .ok_or_else(|| "the connection has no target hop".to_string())?;
        let fp = conn
            .hops()
            .last()
            .map(|h| h.host_key.fingerprint())
            .unwrap_or_default();
        Ok(format!("{target}, host key {fp}"))
    }

    /// Appends `key` to the target account's `~/.ssh/authorized_keys` over this connection (SSH-111). Runs on the
    /// connection's runtime; dropping the future stops it. Returns the outcome and the account it was done on.
    ///
    /// `expected` is the account the user confirmed ([`EngineLink::deploy_target`]); if the connection now points
    /// elsewhere (a reconnect to another host), nothing is sent (KEY_MANAGER_R3 S1).
    pub fn deploy_key(
        &self,
        key: myxterm_ssh::keys::KeyInfo,
        expected: String,
        timeout: std::time::Duration,
    ) -> impl std::future::Future<
        Output = Result<(myxterm_ssh::deploy::DeployOutcome, String), String>,
    > + Send
    + 'static {
        let got = self.conn();
        async move {
            let (conn, rt) = got?;
            AbortOnDrop(rt.spawn(async move {
                let target = Self::account(&conn)?;
                if target != expected {
                    return Err(format!(
                        "the tab's connection changed (now {target}); nothing was sent"
                    ));
                }
                myxterm_ssh::deploy::deploy_public_key(&conn, &key, timeout)
                    .await
                    .map(|o| (o, target))
            }))
            .await
            .unwrap_or_else(|_| Err("the deploy stopped".into()))
        }
    }

    /// The key of every host on the way, as this connection checked it, the server's last. `None` while it isn't up.
    pub fn host_keys(&self) -> Option<Vec<String>> {
        let (conn, _) = self.conn().ok()?;
        let keys = conn.hops().iter().map(|h| h.host_key.fingerprint());
        Some(keys.collect())
    }

    fn conn(&self) -> Result<(Arc<Connection>, Handle), String> {
        match &*self.state.borrow() {
            State::Up { conn, rt, .. } => conn
                .upgrade()
                .map(|c| (c, rt.clone()))
                .ok_or_else(|| "the terminal's connection has ended".to_string()),
            State::Connecting => Err("the terminal isn't signed in yet".into()),
            State::Ended(r) => Err(r.clone()),
        }
    }
}

/// Why Files as root can't start here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoRoot {
    /// The terminal isn't signed in, or has ended.
    NotUp,
    /// The host's key was replaced just before this connection: not before the next one.
    KeyReplaced,
    /// The tab reconnected by itself and nobody has taken it back yet.
    NobodyHere,
}

/// One connection of a tab and no later one: gone when the tab ends or stands on another.
struct Pinned {
    to: EngineLink,
    tab: EngineLink,
}

impl Pinned {
    fn stands(&self) -> Result<(), String> {
        match (&*self.to.state.borrow(), &*self.tab.state.borrow()) {
            (State::Up { conn: a, .. }, State::Up { conn: b, .. }) if a.ptr_eq(b) => Ok(()),
            (_, State::Ended(why)) => Err(why.clone()),
            _ => Err("the terminal's connection has ended".into()),
        }
    }
}

impl Channels for Pinned {
    fn is_ready(&self) -> bool {
        self.stands().is_ok() && self.to.is_ready()
    }

    fn ready(&self) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async move { self.stands() })
    }

    fn open_sftp(&self) -> BoxFuture<'_, Result<Box<dyn SftpIo>, OpenError>> {
        Box::pin(async move {
            self.stands().map_err(OpenError::Failed)?;
            self.to.open_sftp().await
        })
    }

    fn exec(
        &self,
        argv: Vec<String>,
        stdin: Vec<u8>,
        max_stdout: usize,
    ) -> BoxFuture<'_, Result<CommandOutput, String>> {
        Box::pin(async move {
            self.stands()?;
            self.to.exec(argv, stdin, max_stdout).await
        })
    }

    fn server_software(&self) -> Option<String> {
        self.to.server_software()
    }

    fn open_exec_with_errors(
        &self,
        command: String,
    ) -> BoxFuture<'_, Result<myxterm_files::root::Command, String>> {
        Box::pin(async move {
            self.stands()?;
            self.to.open_exec_with_errors(command).await
        })
    }

    fn closed(&self) -> BoxFuture<'static, String> {
        let gone = self.to.closed();
        let mut tab = self.tab.state.subscribe();
        let mine = match &*self.to.state.borrow() {
            State::Up { conn, .. } => conn.clone(),
            _ => Weak::new(),
        };
        // `gone` alone would not see the tab end while other tabs keep the connection open.
        Box::pin(async move {
            let left = async move {
                let other = |s: &State| !matches!(s, State::Up { conn, .. } if conn.ptr_eq(&mine));
                match tab.wait_for(other).await.map(|s| s.clone()) {
                    Ok(State::Ended(why)) => why,
                    Ok(_) => "the terminal's connection has ended".to_string(),
                    Err(_) => "the tab was closed".to_string(),
                }
            };
            tokio::select! {
                why = gone => why,
                why = left => why,
            }
        })
    }
}

/// The tab's pane, asked in sudo's name.
struct PaneAsk {
    broker: Arc<UiBroker>,
    hop: myxterm_ssh::HopLabel,
}

impl AskSudo for PaneAsk {
    fn ask(&self, q: SudoQuestion) -> BoxFuture<'_, Option<zeroize::Zeroizing<String>>> {
        Box::pin(self.broker.ask_sudo(self.hop.clone(), q))
    }
}

/// Aborts a task on the connection's runtime when the waiting future is dropped (a cancelled checksum closes its
/// channel at once).
struct AbortOnDrop<T>(tokio::task::JoinHandle<T>);

impl<T> Drop for AbortOnDrop<T> {
    fn drop(&mut self) {
        self.0.abort();
    }
}

impl<T> std::future::Future for AbortOnDrop<T> {
    type Output = Result<T, tokio::task::JoinError>;
    fn poll(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Self::Output> {
        std::pin::Pin::new(&mut self.0).poll(cx)
    }
}

impl Channels for EngineLink {
    fn is_ready(&self) -> bool {
        self.is_up()
    }

    fn ready(&self) -> BoxFuture<'_, Result<(), String>> {
        let mut rx = self.state.subscribe();
        Box::pin(async move {
            match rx
                .wait_for(|s| !matches!(s, State::Connecting))
                .await
                .map(|s| s.clone())
            {
                Ok(State::Up { .. }) => Ok(()),
                Ok(State::Ended(r)) => Err(r),
                _ => Err("the tab was closed".into()),
            }
        })
    }

    fn open_sftp(&self) -> BoxFuture<'_, Result<Box<dyn SftpIo>, OpenError>> {
        Box::pin(async move {
            let (conn, rt) = self.conn().map_err(OpenError::Failed)?;
            let timeline = match &*self.state.borrow() {
                State::Up { timeline, .. } => timeline.clone(),
                _ => Recorder::off(),
            };
            // Opened on the connection's runtime (its timers and channel pumps live there); the stream itself is
            // runtime-agnostic and is driven by the Files thread.
            let opened = AbortOnDrop(rt.spawn(async move {
                let r = conn.open_sftp_stream_recorded(&timeline).await;
                drop(conn);
                r
            }))
            .await
            .map_err(|e| OpenError::Failed(e.to_string()))?;
            match opened {
                Ok(stream) => Ok(Box::new(stream) as Box<dyn SftpIo>),
                Err(Error::SftpUnavailable(r)) => Err(OpenError::NoSftp(r)),
                Err(e) => Err(OpenError::Failed(e.to_string())),
            }
        })
    }

    fn exec(
        &self,
        argv: Vec<String>,
        stdin: Vec<u8>,
        max_stdout: usize,
    ) -> BoxFuture<'_, Result<CommandOutput, String>> {
        Box::pin(async move {
            let (conn, rt) = self.conn()?;
            AbortOnDrop(rt.spawn(async move {
                let exec = conn.exec(&argv).await;
                drop(conn); // the channel lives on its own; the tab may close meanwhile
                let mut exec = exec.map_err(|e| e.to_string())?;
                if !stdin.is_empty() {
                    exec.writer.write(&stdin).await.map_err(|e| e.to_string())?;
                }
                let _ = exec.writer.eof().await;
                let mut out = CommandOutput::default();
                while let Some(ev) = exec.recv().await {
                    match ev {
                        ChannelEvent::Data(d) => {
                            let room = max_stdout.saturating_sub(out.stdout.len());
                            out.stdout.extend_from_slice(&d[..d.len().min(room)]);
                            if d.len() > room {
                                break; // capped: dropping `exec` closes the channel
                            }
                        }
                        ChannelEvent::ExitStatus(s) => out.exit_status = Some(s),
                        _ => {}
                    }
                }
                Ok(out)
            }))
            .await
            .map_err(|e| e.to_string())?
        })
    }

    fn server_software(&self) -> Option<String> {
        self.conn()
            .ok()
            .and_then(|(c, _)| c.server_id().map(str::to_string))
    }

    fn open_exec(&self, command: String) -> BoxFuture<'_, Result<Box<dyn SftpIo>, String>> {
        Box::pin(async move {
            let (conn, rt) = self.conn()?;
            // Opened on the connection's runtime like SFTP; the stream is then driven by the Files thread. A failing
            // SCP channel closes only itself (the shell channel is a different channel on the same pump design).
            let opened = AbortOnDrop(rt.spawn(async move {
                let r = conn.open_exec_stream(&command).await;
                drop(conn);
                r
            }))
            .await
            .map_err(|e| e.to_string())?;
            opened
                .map(|s| Box::new(s) as Box<dyn SftpIo>)
                .map_err(|e| e.to_string())
        })
    }

    fn open_exec_with_errors(
        &self,
        command: String,
    ) -> BoxFuture<'_, Result<myxterm_files::root::Command, String>> {
        Box::pin(async move {
            let (conn, rt) = self.conn()?;
            let opened = AbortOnDrop(rt.spawn(async move {
                let r = conn.open_exec_stream_with_errors(&command).await;
                drop(conn);
                r
            }))
            .await
            .map_err(|e| e.to_string())?;
            opened
                .map(|(s, errors)| (Box::new(s) as Box<dyn SftpIo>, errors))
                .map_err(|e| e.to_string())
        })
    }

    fn closed(&self) -> BoxFuture<'static, String> {
        let mut rx = self.state.subscribe();
        let conn_closed = match &*self.state.borrow() {
            State::Up { conn, .. } => conn.upgrade().map(|c| c.closed()),
            _ => None,
        };
        Box::pin(async move {
            let ended = async {
                match rx
                    .wait_for(|s| matches!(s, State::Ended(_)))
                    .await
                    .map(|s| s.clone())
                {
                    Ok(State::Ended(r)) => r,
                    _ => "the tab was closed".to_string(),
                }
            };
            match conn_closed {
                Some(c) => tokio::select! {
                    r = c => r,
                    r = ended => r,
                },
                None => ended.await,
            }
        })
    }
}
