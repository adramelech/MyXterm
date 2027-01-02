//! A desktop that goes through a saved SSH session (PROTO-113): who carries it, the sign-in in this tab, and how it ends.
//!
//! - The helper never dials and gets no address, only the name the computer's certificate must carry. No port is opened on
//!   this computer.
//! - It starts when the way is open, so that a question about the SSH server can wait as long as it takes.
//! - A computer behind an SSH server isn't the computer of that name reached directly, through a gateway or through another
//!   server: its trusted certificate, its NLA record and the agreement about shared folders are kept for the pair.

use super::*;
use crate::rdp_shares::Ready;
use crate::remote_view::sign_in::{Around, SignInEvent, SshSignIn, end_text};
use crate::ssh_inside::{self, How, NotStarted};
use gpui::{Entity, Subscription};
use myxterm_tunnels::stdio::StdioChild;
use myxterm_tunnels::stdio::relay::{Limits, RelayTunnel};
use myxterm_vnc::policy::{TunnelEnd, TunnelNames, ssh_details};

/// The saved session on the way and those of its jump hosts.
type Way = (Option<Entry>, Vec<Entry>);

/// A stream the helper hasn't got yet. Its end is waited for elsewhere, never on the UI thread.
pub(super) struct Stream(Option<StdioChild>);

impl Stream {
    pub(super) fn new(child: StdioChild) -> Stream {
        Stream(Some(child))
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        if let Some(child) = self.0.take() {
            std::thread::spawn(move || drop(child));
        }
    }
}

/// What a sign-in is waited for with.
struct Waiting {
    engine: PathBuf,
    request: ConnectRequest,
    ready: Ready,
}

#[derive(Default)]
pub(super) struct Ssh {
    /// The session goes through a saved one, whether that one still exists or not.
    on: bool,
    /// It did until it was edited: the computer reached directly may be another one of the same name or address.
    left: bool,
    via: Option<Entry>,
    jumps: Vec<Entry>,
    /// The way as it was edited while a connection used the other one.
    next: Option<(bool, Way)>,
    how: Option<How>,
    /// The system's ssh was tried for this attempt and couldn't sign in.
    failed: bool,
    sign_in: Option<(Entity<SshSignIn>, [Subscription; 2])>,
    waiting: Option<Box<Waiting>>,
    tunnel: Option<RelayTunnel>,
    /// What to begin again with where the system's ssh couldn't sign in and nobody chose it.
    again: Option<(PathBuf, ConnectRequest)>,
    /// Stand-ins, never the real programs.
    #[cfg(test)]
    pub(super) engine_for_test: Option<PathBuf>,
    #[cfg(test)]
    pub(super) program_for_test: Option<PathBuf>,
}

/// `host:port` of the SSH server, as pins and records spell it.
fn addr(v: &Entry) -> String {
    myxterm_vnc::records::via_addr(&v.host, v.port.unwrap_or(22)).to_ascii_lowercase()
}

/// The whole way to it, for keys: the same address behind another jump host or proxy is another computer (review
/// REMOTE_DESKTOPS_CODE_R1 S2).
fn way(v: &Entry) -> String {
    let jumps: Vec<String> = (v.jump.as_deref().unwrap_or_default().split(','))
        .map(|j| j.trim().to_ascii_lowercase())
        .filter(|j| !j.is_empty())
        .collect();
    let proxy = crate::place::Via::of(&v.ssh);
    if jumps.is_empty() && proxy == crate::place::Via::Direct {
        return addr(v);
    }
    // Hashed: a proxy command may hold anything, and this is written to the files of pins and records.
    use sha2::Digest as _;
    let through = sha2::Sha256::digest(format!("{jumps:?} {proxy:?}"));
    format!("{through:x}|{}", addr(v))
}

/// The helper's last word: what the SSH connection does after it is of no interest.
pub(super) fn says_the_end(u: &Update) -> bool {
    matches!(
        u,
        Update::Event(
            Event::Failed { .. }
                | Event::Closed { .. }
                | Event::CertUntrusted(_)
                | Event::CertChanged { .. }
        ) | Update::Exited(_)
    )
}

impl Ssh {
    pub(super) fn on(&self) -> bool {
        self.on
    }

    /// The way in the keys of certificates and records. `:` twice: neither a host nor a gateway's address.
    pub(super) fn key(&self) -> Option<String> {
        let key = self.via.as_ref().map(|v| format!("ssh:{}", way(v)));
        key.or_else(|| self.on.then(|| "ssh:gone:0".to_string()))
    }

    /// The SSH server as the strip names it: the port only when it isn't the usual one.
    pub(super) fn shown(&self) -> Option<String> {
        let v = self.via.as_ref()?;
        Some(match v.port.unwrap_or(22) {
            22 => v.host.trim().to_string(),
            _ => addr(v),
        })
    }

    fn names(&self, target: String) -> TunnelNames {
        let v = self.via.as_ref();
        TunnelNames {
            via: v.map_or_else(String::new, |v| v.name.clone()),
            ssh: v.map_or_else(String::new, addr),
            target,
            jump: v.is_some_and(|v| v.jump.as_deref().is_some_and(|j| !j.trim().is_empty())),
        }
    }

    /// An edited way that leads through another server waits for this connection's end.
    pub(super) fn moves(&self) -> bool {
        (self.next.as_ref()).is_some_and(|(on, (via, _))| {
            *on != self.on || via.as_ref().map(way) != self.via.as_ref().map(way)
        })
    }

    /// Takes the edited way over; whether it leads through another server.
    pub(super) fn settle(&mut self) -> bool {
        let moves = self.moves();
        if let Some((on, (via, jumps))) = self.next.take() {
            self.left = !on && (self.on || self.left);
            (self.on, self.via, self.jumps) = (on, via, jumps);
        }
        moves
    }

    pub(super) fn asks(&self, cx: &App) -> bool {
        self.waiting.is_some() && (self.sign_in.as_ref()).is_some_and(|(s, _)| s.read(cx).asks(cx))
    }

    pub(super) fn sign_in(&self) -> Option<Entity<SshSignIn>> {
        self.sign_in.as_ref().map(|(s, _)| s.clone())
    }

    /// The name of the SSH session while the way through it isn't open yet.
    pub(super) fn opening(&self) -> Option<&str> {
        let opens = self.waiting.is_some() || self.tunnel.as_ref().is_some_and(|t| !t.first_byte());
        self.via.as_ref().filter(|_| opens).map(|v| v.name.as_str())
    }

    pub(super) fn ending(&self) {
        if let Some(t) = &self.tunnel {
            t.mark_ending();
        }
    }

    /// Lets go of this attempt's connection.
    pub(super) fn end(&mut self) {
        if let Some(t) = self.tunnel.take() {
            t.mark_ending();
            // Waited for by nobody: the next attempt has an ssh of its own.
            let _ = t.close(Limits::DEFAULT);
        }
        self.sign_in = None;
        self.waiting = None;
        self.again = None;
    }

    /// The helper speaks through `child` from here on.
    pub(super) fn carry(
        &mut self,
        mut child: Stream,
        relay: myxterm_remote_display::relay::Relay,
        wake: &futures::channel::mpsc::UnboundedSender<()>,
    ) -> std::io::Result<()> {
        let Some(child) = child.0.take() else {
            return Err(std::io::ErrorKind::NotConnected.into());
        };
        let wake = wake.clone();
        let wake = Box::new(move || {
            let _ = wake.unbounded_send(());
        });
        self.tunnel = Some(RelayTunnel::start(child, relay, Limits::DEFAULT, wake)?);
        Ok(())
    }
}

/// The session goes there directly, but the computer of that name is known behind an SSH server only.
pub(super) fn known_behind_ssh_only(entry: &Entry) -> bool {
    let d = &entry.desktop;
    let port = entry.port.unwrap_or(RDP_PORT);
    d.tunnel_via.is_none()
        && d.gateway.is_none()
        && host_security().is_some_and(|h| h.only_through_ssh(entry.host.trim(), port))
}

impl RdpView {
    /// The saved SSH session this one goes through as it is now (`None`: it is gone), and those of its jump hosts. A
    /// running connection keeps its own; call it before [`Self::set_entry`].
    pub(crate) fn set_way(
        &mut self,
        entry: &Entry,
        via: Option<Entry>,
        jumps: Vec<Entry>,
        cx: &mut Context<Self>,
    ) {
        self.ssh.next = Some((entry.desktop.tunnel_via.is_some(), (via, jumps)));
        self.settle_edit(cx);
    }

    /// Whether this tab goes through `via`, or would with the next connection.
    pub(crate) fn goes_through(&self, via: Option<&Entry>) -> bool {
        !self.is_live() || self.ssh.via.as_ref().map(way) == via.map(way)
    }

    /// The same name behind another SSH server may be another computer: as for a gateway, the saved password waits for a tick
    /// until this one was signed in to. So it does when the session leaves the SSH server.
    pub(super) fn settle_place(&mut self) {
        if (self.ssh.on() || self.ssh.left) && self.credential.is_some() {
            use myxterm_rdp::host_security::Seen;
            let host = self.record_host();
            self.credential_new_place =
                host_security().is_none_or(|h| h.get(&host, self.port) == Seen::None);
            self.use_credential &= !self.credential_new_place;
        }
    }

    /// Who carries the next attempt. Nothing was started; `Err` says why it can't be.
    pub(super) fn choose_way(&mut self) -> Result<(), String> {
        self.ssh.how = None;
        self.ssh.failed = false;
        if !self.ssh.on {
            return Ok(());
        }
        if self.gw().is_some() {
            return Err(tr!(
                "Choose one way to the computer: a Remote Desktop Gateway or an SSH tunnel."
            )
            .into());
        }
        let how = ssh_inside::how(self.ssh.via.as_ref(), myxterm_paths::is_portable())
            .map_err(|end| self.way_text(end))?;
        self.ssh.how = Some(how);
        Ok(())
    }

    fn way_text(&self, end: TunnelEnd) -> String {
        let target = match self.host.contains(':') {
            true => format!("[{}]:{}", self.host, self.port),
            false => format!("{}:{}", self.host, self.port),
        };
        let own = self.ssh.how == Some(How::Own);
        end_text(end, &self.ssh.names(target), own)
    }

    /// Opens the way for `request`; the helper starts when it is open.
    pub(super) fn open_way(
        &mut self,
        engine: PathBuf,
        request: ConnectRequest,
        ready: Ready,
        cx: &mut Context<Self>,
    ) {
        let (Some(how), Some(via)) = (self.ssh.how.clone(), self.ssh.via.clone()) else {
            return self.way_failed(TunnelEnd::ViaMissing, &[], cx);
        };
        self.phase = Phase::Connecting(Stage::Connecting);
        #[cfg(not(test))]
        let program = myxterm_tunnels::stdio::stdio_program();
        #[cfg(test)]
        let program = self.ssh.program_for_test.clone();
        if let How::System { carrier, .. } = &how {
            match ssh_inside::start_system(program.as_deref(), carrier, &self.host, self.port) {
                Ok(child) => {
                    let again = (engine.clone(), request.clone());
                    self.launch(engine, request, ready, Some(child), cx);
                    if self.client.is_some() {
                        self.ssh.again = Some(again);
                    }
                    return;
                }
                Err(NotStarted::Missing) if how.goes_on(TunnelEnd::SshMissing) => {
                    self.ssh.how = Some(How::Own);
                }
                Err(NotStarted::Missing) => {
                    return self.way_failed(TunnelEnd::SshMissing, &[], cx);
                }
                Err(NotStarted::Session(m)) => return self.back_to_card(Some(m), cx),
                Err(NotStarted::Failed(e)) => {
                    let m = tr!("Couldn't start ssh: {e}", e = e);
                    return self.back_to_card(Some(m), cx);
                }
            }
        }
        let tab = self.focus.clone();
        let jumps = self.ssh.jumps.clone();
        let around = Around {
            prod: self.prod,
            ssh: program,
            ssh_failed: self.ssh.failed,
        };
        match SshSignIn::start(&via, &jumps, &self.host, self.port, tab, around, cx) {
            Ok(s) => {
                let subs = [
                    cx.subscribe(&s, Self::on_sign_in),
                    cx.observe(&s, |_, _, cx| cx.notify()),
                ];
                self.ssh.sign_in = Some((s, subs));
                self.ssh.waiting = Some(Box::new(Waiting {
                    engine,
                    request,
                    ready,
                }));
                cx.notify();
            }
            Err(m) => self.back_to_card(Some(m), cx),
        }
    }

    fn on_sign_in(&mut self, s: Entity<SshSignIn>, ev: &SignInEvent, cx: &mut Context<Self>) {
        match ev {
            SignInEvent::Opened => {
                let child = s.update(cx, |s, _| s.take());
                match (child, self.ssh.waiting.take()) {
                    (Some(child), Some(w)) => {
                        self.launch(w.engine, w.request, w.ready, Some(child), cx);
                    }
                    // Cancelled just before.
                    (child, _) => drop(child.map(Stream::new)),
                }
            }
            SignInEvent::Failed(why, text) => {
                let end = ssh_inside::tunnel_end(*why, None);
                self.way_failed(end, std::slice::from_ref(text), cx);
            }
            SignInEvent::Elsewhere(text) => self.back_to_card(Some(text.clone()), cx),
            SignInEvent::Cancelled => self.cancel(cx),
            SignInEvent::Remembered {
                session,
                made_for,
                credential,
                label,
            } => cx.emit(RdpEvent::AssignCredential {
                session: session.clone(),
                made_for: made_for.clone(),
                credential: credential.clone(),
                label: label.clone(),
                gateway: None,
            }),
        }
        cx.notify();
    }

    /// The SSH connection decided the end: read before the helper's events, whose own words would be about what follows
    /// from it. `true`: the attempt ended here, or goes on with MyXterm's own sign-in.
    pub(super) fn ssh_ended(&mut self, cx: &mut Context<Self>) -> bool {
        let Some((end, lines)) = self.ssh.tunnel.as_ref().and_then(ssh_inside::ended) else {
            return false;
        };
        if self.ssh.how.as_ref().is_some_and(|h| h.goes_on(end))
            && let Some((engine, request)) = self.ssh.again.take()
        {
            // The gate is that of the same sign-in: nothing was asked yet.
            self.end_attempt();
            self.ssh.how = Some(How::Own);
            self.ssh.failed = true;
            self.open_folders(engine, request, cx);
            cx.notify();
            return true;
        }
        self.way_failed(end, &lines, cx);
        true
    }

    fn way_failed(&mut self, end: TunnelEnd, lines: &[String], cx: &mut Context<Self>) {
        let text = self.way_text(end);
        let words = lines.iter().any(|l| !l.trim().is_empty());
        if let Some(cl) = &self.client {
            cl.kill();
        }
        self.phase = if words {
            Phase::Ended {
                text: ssh_details(lines),
                error: true,
                summary: Some(text),
            }
        } else {
            Phase::Ended {
                text,
                error: true,
                summary: None,
            }
        };
        // Everything else ends as when the helper is gone.
        self.took(vec![Update::Exited(None)], cx);
    }
}

#[cfg(test)]
mod tests;
