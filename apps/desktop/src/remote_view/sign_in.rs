//! The sign-in of the SSH session a remote desktop goes through (PROTO-113), in the desktop's own tab: the same cards as in
//! a terminal tab of that session, the same list of server keys and the same saved passwords. It starts with the tab's
//! Connect and ends with an open stream to the computer behind the SSH server; there is no listener that another program
//! could use.
//!
//! A card takes the keyboard only from the tab it is in, and only while the tab has it.

use crate::auth_card::{AuthEvent, AuthPane};
use crate::ssh_inside;
use gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, IntoElement, Render, Subscription, Task,
    Window, div, prelude::*, px,
};
use myxterm_l10n::tr;
use myxterm_sessions::Entry;
use myxterm_sshterm::inside::{ByHand, NotOpened};
use myxterm_tunnels::stdio::{SshFailure, StdioChild};
use myxterm_vnc::policy::{SshReach, TunnelEnd, TunnelLost, TunnelNames};

pub(crate) enum SignInEvent {
    /// The stream is open: take it with [`SshSignIn::take`].
    Opened,
    /// It will not open; the details in the engine's own words.
    Failed(SshFailure, String),
    /// The person said no.
    Cancelled,
    /// "Remember this password" stored it: it belongs to saved session `session`.
    Remembered {
        session: String,
        made_for: String,
        credential: String,
        label: String,
    },
}

pub(crate) struct SshSignIn {
    via: Entry,
    jumps: Vec<Entry>,
    host: String,
    port: u16,
    /// The tab's own focus: where the keyboard goes back to after a card.
    tab: FocusHandle,
    pane: Option<(Entity<AuthPane>, Subscription)>,
    child: Option<StdioChild>,
    /// Said with the cards: a saved password that couldn't be read.
    note: Option<String>,
    /// A card came and the keyboard may follow it.
    follow: bool,
    task: Option<Task<()>>,
}

impl EventEmitter<SignInEvent> for SshSignIn {}

impl SshSignIn {
    /// Signs in to `via` and opens the way to `host:port` as that server reaches it. `Err`: the session can't be used, and
    /// nothing was started.
    pub(crate) fn start(
        via: &Entry,
        jumps: &[Entry],
        host: &str,
        port: u16,
        tab: FocusHandle,
        cx: &mut App,
    ) -> Result<Entity<SshSignIn>, String> {
        let plan = ssh_inside::plan(via, jumps)?;
        let unread = plan.unread_credentials();
        let this = cx.new(|_| SshSignIn {
            via: via.clone(),
            jumps: jumps.to_vec(),
            host: ssh_inside::bare(host).to_string(),
            port,
            tab,
            pane: None,
            child: None,
            note: None,
            follow: false,
            task: None,
        });
        this.update(cx, |v, cx| {
            if unread.is_empty() {
                return v.connect(cx);
            }
            // The login name and the kind of a saved credential, off the UI thread (it may wait for a keychain dialog).
            let read =
                crate::vault_io::spawn(move || crate::vault_io::read_details_blocking(&unread));
            v.task = Some(cx.spawn(async move |this, cx| {
                let read = read.await;
                let _ = this.update(cx, |v, cx| {
                    if let Ok(Err(why)) = read {
                        v.note = Some(tr!(
                            "\"{name}\": {why}; signing in without it.",
                            name = v.via.name.as_str(),
                            why = why
                        ));
                    }
                    if let Err(e) = v.connect(cx) {
                        cx.emit(SignInEvent::Failed(SshFailure::Other, e));
                    }
                });
            }));
            Ok(())
        })?;
        Ok(this)
    }

    fn connect(&mut self, cx: &mut Context<Self>) -> Result<(), String> {
        let plan = ssh_inside::plan(&self.via, &self.jumps)?;
        let first = plan.by_hand()?;
        let ByHand { child, opened } =
            myxterm_sshterm::inside::open_by_hand(first.attempt, &self.host, self.port)
                .map_err(|e| e.to_string())?;
        let (tab, prod) = (self.tab.clone(), plan.prod);
        let pane = cx.new(|cx| AuthPane::new(first.requests, prod, false, tab, cx).inline());
        let sub = cx.subscribe(&pane, Self::on_pane);
        self.pane = Some((pane, sub));
        self.stop();
        self.child = Some(child);
        self.task = Some(cx.spawn(async move |this, cx| {
            let opened = opened.await;
            let _ = this.update(cx, |v, cx| v.opened(opened.ok(), cx));
        }));
        cx.notify();
        Ok(())
    }

    fn opened(&mut self, how: Option<Result<(), NotOpened>>, cx: &mut Context<Self>) {
        cx.emit(match how {
            Some(Ok(())) => SignInEvent::Opened,
            // The card about the changed key stays: replacing it there connects again.
            Some(Err(NotOpened::Failed {
                why: SshFailure::HostKeyChanged,
                ..
            })) => return cx.notify(),
            Some(Err(NotOpened::Failed { why, text })) => SignInEvent::Failed(why, text),
            Some(Err(NotOpened::Cancelled)) | None => SignInEvent::Cancelled,
        });
        cx.notify();
    }

    /// The open stream, once.
    pub(crate) fn take(&mut self) -> Option<StdioChild> {
        self.child.take()
    }

    /// Ends the stream. Its end is waited for elsewhere, never on the UI thread.
    fn stop(&mut self) {
        if let Some(child) = self.child.take() {
            std::thread::spawn(move || drop(child));
        }
    }

    /// A question waits for an answer, or the server's key has changed.
    pub(crate) fn asks(&self, cx: &App) -> bool {
        (self.pane.as_ref()).is_some_and(|(p, _)| {
            let p = p.read(cx);
            p.needs_attention() || p.shows_hard_stop()
        })
    }

    fn on_pane(&mut self, _: Entity<AuthPane>, ev: &AuthEvent, cx: &mut Context<Self>) {
        match ev {
            AuthEvent::Changed => self.follow = self.asks(cx),
            // Disconnect on the changed key.
            AuthEvent::CloseRequested => cx.emit(SignInEvent::Cancelled),
            AuthEvent::Remembered {
                session,
                made_for,
                credential,
                label,
            } => cx.emit(SignInEvent::Remembered {
                session: session.clone(),
                made_for: made_for.clone(),
                credential: credential.clone(),
                label: label.clone(),
            }),
            AuthEvent::KeyReplaced => {
                if let Err(e) = self.connect(cx) {
                    cx.emit(SignInEvent::Failed(SshFailure::Other, e));
                }
            }
            AuthEvent::Note(n) => self.note = Some(n.text.clone()),
            // Only a terminal tab's failure card has these.
            AuthEvent::EditSession | AuthEvent::Details => {}
        }
        cx.notify();
    }
}

impl Drop for SshSignIn {
    fn drop(&mut self) {
        self.stop();
    }
}

impl Render for SshSignIn {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.follow)
            && self.tab.is_focused(window)
            && let Some(card) = (self.pane.as_ref()).and_then(|(p, _)| p.read(cx).focus_target(cx))
        {
            window.focus(&card, cx);
        }
        div()
            .debug_selector(|| "ssh-sign-in".into())
            .w(px(520.0))
            .max_w_full()
            .flex()
            .flex_col()
            .gap_2()
            .children(
                (self.note.clone()).map(|n| super::chrome::note(n, crate::theme::color::WARN)),
            )
            .children(self.pane.as_ref().map(|(p, _)| p.clone()))
    }
}

/// What the cards say about a stream through an SSH session that ended. `own`: MyXterm's own engine carried it, whose
/// sign-in can ask.
pub(crate) fn end_text(end: TunnelEnd, n: &TunnelNames, own: bool) -> String {
    let (via, ssh, target) = (n.via.as_str(), n.ssh.as_str(), n.target.as_str());
    match end {
        TunnelEnd::HostKeyUnknown => tr!(
            safety,
            "The host key of “{via}” ({ssh}) isn't saved yet. Open that SSH session once, check the fingerprint, then connect here again. Nothing was sent to the remote computer.",
            via = via,
            ssh = ssh
        ),
        TunnelEnd::HostKeyChanged => tr!(
            safety,
            "“{via}” ({ssh}) presented a different host key than the one saved. This can mean an attack. MyXterm stopped; nothing was sent to the remote computer. Check with the server's owner first.",
            via = via,
            ssh = ssh
        ),
        TunnelEnd::AuthFailed if own => tr!("“{via}” did not accept the sign-in.", via = via),
        TunnelEnd::AuthFailed => tr!(
            "“{via}” accepted none of your SSH keys. The system's ssh asks for no password here: set the engine of that SSH session to Built-in to sign in with one.",
            via = via
        ),
        TunnelEnd::ForwardClosed => tr!(
            "The SSH connection through “{via}” worked, but the connection on to {target} ended before anything arrived. Check the address and the port, that the remote desktop is running there, and that the SSH server allows forwarding (AllowTcpForwarding, PermitOpen). The name is looked up on the SSH server.",
            via = via,
            target = target
        ),
        TunnelEnd::NoAnswer => tr!(
            "For 30 s nothing arrived from {target} through “{via}”. The SSH server may be unable to reach that address, or a firewall drops the connection.",
            target = target,
            via = via
        ),
        TunnelEnd::SshUnreachable(r) => match r {
            SshReach::NotFound => tr!(
                "The SSH server “{via}” ({ssh}) could not be found.",
                via = via,
                ssh = ssh
            ),
            SshReach::Refused => tr!(
                "The SSH server “{via}” ({ssh}) refused the connection.",
                via = via,
                ssh = ssh
            ),
            SshReach::TimedOut => tr!(
                "The SSH server “{via}” ({ssh}) did not answer.",
                via = via,
                ssh = ssh
            ),
            SshReach::NoRoute | SshReach::NoReason => tr!(
                "The SSH server “{via}” ({ssh}) can't be reached.",
                via = via,
                ssh = ssh
            ),
        },
        TunnelEnd::Died(how) => match how {
            TunnelLost::StoppedAnswering => tr!(
                "The SSH server “{via}” stopped answering. The remote desktop was disconnected.",
                via = via
            ),
            TunnelLost::ClosedByServer => tr!(
                "The SSH server “{via}” closed the connection. The remote desktop was disconnected.",
                via = via
            ),
            TunnelLost::Lost => tr!(
                "The SSH connection through “{via}” was lost. The remote desktop was disconnected.",
                via = via
            ),
        },
        TunnelEnd::SshMissing => tr!("The system's OpenSSH client isn't installed.").to_string(),
        TunnelEnd::SshRefusedOptions => {
            tr!("This computer's ssh is too old for MyXterm's settings.").to_string()
        }
        TunnelEnd::ViaMissing => {
            tr!("The SSH session on the way no longer exists. Edit the session.").to_string()
        }
        TunnelEnd::ViaNotSsh => tr!(
            "“{via}” is not an SSH session. Edit the session.",
            via = via
        ),
        TunnelEnd::ViaProxied | TunnelEnd::ViaJump(_) => tr!(
            "“{via}” goes through a proxy or a jump host, which the system's ssh can't do here. Set the engine of that SSH session to Built-in.",
            via = via
        ),
        TunnelEnd::ViaAsks => tr!(
            "“{via}” asks who signs in on every connect, so a remote desktop can't go through it. Edit the session.",
            via = via
        ),
        TunnelEnd::Other(_) => tr!(
            "The SSH connection through “{via}” could not be made. The details say why.",
            via = via
        ),
    }
}
