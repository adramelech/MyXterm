//! Opens one port of this computer that leads to the server of a tab, for a sign-in in the browser that a command there
//! waits for, and closes it again (SSH-113; the rules are in `crates/sign-in-back`). Only a press on the card of a link
//! gets here. One at a time in the whole app; never saved, never opened again by a reconnect.

use super::*;
use crate::terminal_view::sign_in_back::{Bring, Plate};
use myxterm_sign_in_back as back;
use myxterm_sshterm::back::OnTab;
#[cfg(unix)]
use myxterm_sshterm::back::ThroughMaster;
use std::sync::Arc;

/// Over which connection of the pane.
enum Way {
    Engine(OnTab),
    #[cfg(test)]
    Test(Arc<dyn back::Open>),
    #[cfg(unix)]
    System(ThroughMaster),
}

/// The port that is open.
pub(super) struct Up {
    pane: gpui::WeakEntity<TerminalView>,
    back: back::Back,
    _follow: gpui::Task<()>,
    /// After every change of the workspace: the pane is still in a tab.
    _kept: gpui::Subscription,
}

/// One at most, and what is on its way to be one.
#[derive(Default)]
pub(super) struct SignInBack {
    up: Option<Up>,
    _next: Option<gpui::Task<()>>,
}

impl Workspace {
    /// How a stream gets to the server of this pane: over the connection the pane has, never a new one (review M5).
    fn back_way(&self, view: &Entity<TerminalView>, at: &back::Wait, cx: &App) -> Option<Way> {
        let pane = (self.tabs.iter())
            .filter_map(|t| match t {
                Tab::Terminal(t) => Some(&t.panes),
                _ => None,
            })
            .flatten()
            .find(|p| p.view == *view)?;
        let v = view.read(cx);
        if v.exited() {
            return None;
        }
        #[cfg(test)]
        if let Some(w) = tests::way() {
            return Some(Way::Test(w));
        }
        let (host, port) = (at.host.name().to_owned(), at.port);
        if let Some(link) = &pane.link {
            let link = link.is_up().then(|| link.clone())?;
            return Some(Way::Engine(OnTab { link, host, port }));
        }
        #[cfg(unix)]
        if let Identity::Ssh(t) = v.identity() {
            let to = t.files_remote()?;
            return Some(Way::System(ThroughMaster {
                ssh: myxterm_sshterm::system::OpenSsh {
                    program: crate::platform::ssh_program(),
                    options: to.options,
                    destination: to.destination,
                },
                host,
                port,
            }));
        }
        None
    }

    /// A tab that is connected by the system's `ssh`, not by the built-in engine.
    fn own_ssh(&self, view: &Entity<TerminalView>) -> bool {
        (self.tabs.iter())
            .filter_map(|t| match t {
                Tab::Terminal(t) => Some(&t.panes),
                _ => None,
            })
            .flatten()
            .any(|p| p.view == *view && p.link.is_none())
    }

    /// The card of a link is up that a command on the server waits for.
    pub(super) fn link_waits(&mut self, view: &Entity<TerminalView>, cx: &mut Context<Self>) {
        let Some(at) = view.read(cx).offer_for().cloned() else {
            return;
        };
        match self.back_way(view, &at, cx) {
            None => {
                let lacks = self.own_ssh(view);
                view.update(cx, |v, cx| v.offer_none(true, lacks, cx));
            }
            Some(Way::Engine(_)) => view.update(cx, |v, cx| v.offer_ready(cx)),
            #[cfg(test)]
            Some(Way::Test(_)) => view.update(cx, |v, cx| v.offer_ready(cx)),
            // Whether others can use this tab's connection: asked beside, as it starts a program.
            #[cfg(unix)]
            Some(Way::System(w)) => {
                let view = view.downgrade();
                let there = cx.background_spawn(async move { w.there() });
                cx.spawn(async move |_, cx| {
                    let there = there.await;
                    let _ = view.update(cx, |v, cx| match there {
                        // The card may be another one by now.
                        _ if v.offer_for() != Some(&at) => {}
                        true => v.offer_ready(cx),
                        false => v.offer_none(false, true, cx),
                    });
                })
                .detach();
            }
        }
    }

    /// Pressed: a second one takes the place of the first.
    pub(super) fn bring_back(
        &mut self,
        view: &Entity<TerminalView>,
        what: &Bring,
        cx: &mut Context<Self>,
    ) {
        if crate::workspace::app_lock::locked() {
            return;
        }
        let before = self.back_take(cx);
        let (view, what) = (view.downgrade(), what.clone());
        self.sign_in_back._next = Some(cx.spawn(async move |ws, cx| {
            // The same port may be the next one.
            if let Some(b) = before {
                b.stop().await;
            }
            // Beside the window's thread: a program that has the port may be slow to say so.
            let (host, port) = (what.wait.host, what.wait.port);
            let got = cx
                .background_spawn(async move { back::listen(host, port) })
                .await;
            let _ = ws.update(cx, |ws, cx| ws.back_start(&view, &what, got, cx));
        }));
    }

    fn back_start(
        &mut self,
        view: &gpui::WeakEntity<TerminalView>,
        what: &Bring,
        got: Result<Vec<std::net::TcpListener>, back::Taken>,
        cx: &mut Context<Self>,
    ) {
        let Some(view) = view.upgrade() else {
            return;
        };
        let port = what.wait.port;
        let host = view.read(cx).host_name();
        let say = |text: String, cx: &mut Context<Self>| {
            let said = Plate::Said { text, err: true };
            view.update(cx, |v, cx| v.set_back_plate(Some(said), cx));
        };
        let Some(way) = self.back_way(&view, &what.wait, cx) else {
            return say(tr!("The connection to this host has ended.").into(), cx);
        };
        let listeners = match got {
            Ok(l) => l,
            Err(back::Taken::InUse) => {
                return say(
                    tr!(
                        "Another program on this computer uses port {port}. Close it, then open the link again.",
                        port = port
                    ),
                    cx,
                );
            }
            Err(back::Taken::Refused) => {
                return say(
                    tr!("This computer doesn't give port {port} away.", port = port),
                    cx,
                );
            }
        };
        let way: Arc<dyn back::Open> = match way {
            Way::Engine(w) => Arc::new(w),
            #[cfg(test)]
            Way::Test(w) => w,
            #[cfg(unix)]
            Way::System(w) => Arc::new(w),
        };
        let words = back::Words {
            nobody: nobody(port, &host),
            forbidden: forbidden(&host),
        };
        let started = myxterm_sshterm::runtime().and_then(|rt| {
            back::start(
                rt.handle(),
                listeners,
                &what.wait.family,
                way,
                words,
                back::Limits::default(),
            )
        });
        let Ok(back) = started else {
            return say(
                tr!("This computer doesn't give port {port} away.", port = port),
                cx,
            );
        };
        let until = (back.until.duration_since(std::time::UNIX_EPOCH)).map_or(0, |d| d.as_secs());
        let until = crate::one_time_codes::clock_at(until);
        let until = until
            .rsplit_once(':')
            .map_or(&*until, |(m, _)| m)
            .to_owned();
        let plate = Plate::Open {
            port,
            host: host.clone(),
            until,
            refused: None,
        };
        view.update(cx, |v, cx| v.set_back_plate(Some(plate), cx));
        let mut now = back.now();
        let follow = cx.spawn(async move |ws, cx| {
            let mut told = None;
            loop {
                let n = *now.borrow_and_update();
                let end = ws.update(cx, |ws, cx| {
                    if n.refused != told {
                        told = n.refused;
                        ws.back_refused(n.refused, port, &host, cx);
                    }
                    if let Some(end) = n.ended {
                        ws.back_over(end, port, &host, cx);
                    }
                });
                if end.is_err() || n.ended.is_some() || now.changed().await.is_err() {
                    return;
                }
            }
        });
        self.sign_in_back.up = Some(Up {
            pane: view.downgrade(),
            back,
            _follow: follow,
            _kept: cx.observe_self(|ws, cx| {
                let pane = ws.sign_in_back.up.as_ref().map(|u| u.pane.entity_id());
                let holds = |t: &Tab, id| match t {
                    Tab::Terminal(t) => t.panes.iter().any(|p| p.view.entity_id() == id),
                    _ => false,
                };
                // Not when the pane is released: whoever else holds it would keep the port open.
                if pane.is_some_and(|id| !ws.tabs.iter().any(|t| holds(t, id))) {
                    ws.back_end(cx);
                }
            }),
        });
        if what.open {
            cx.open_url(&what.uri);
        }
    }

    fn back_refused(
        &mut self,
        why: Option<back::Refused>,
        port: u16,
        host: &str,
        cx: &mut Context<Self>,
    ) {
        let (Some(why), Some(up)) = (why, &self.sign_in_back.up) else {
            return;
        };
        let text = match why {
            back::Refused::Nobody => nobody(port, host),
            back::Refused::Forbidden => forbidden(host),
        };
        let _ = up.pane.update(cx, |v, cx| v.back_refused(text, cx));
    }

    /// It ended by itself.
    fn back_over(&mut self, end: back::End, port: u16, host: &str, cx: &mut Context<Self>) {
        let text = match end {
            back::End::Used | back::End::Gone => tr!(
                "The browser's answer went to {host}. Port {port} is closed again.",
                host = host,
                port = port
            ),
            back::End::Time => tr!(
                "Port {port} is closed again: five minutes are over. To go on, open the link again.",
                port = port
            ),
            back::End::Connection => {
                tr!(
                    "Port {port} is closed again: the connection has ended.",
                    port = port
                )
            }
        };
        let pane = self.sign_in_back.up.as_ref().map(|u| u.pane.clone());
        self.back_take(cx);
        if let Some(pane) = pane {
            let said = Plate::Said { text, err: false };
            let _ = pane.update(cx, |v, cx| v.set_back_plate(Some(said), cx));
        }
    }

    /// Takes the plate away and hands out the port. Dropping that closes it.
    fn back_take(&mut self, cx: &mut Context<Self>) -> Option<back::Back> {
        self.sign_in_back._next = None;
        let up = self.sign_in_back.up.take()?;
        let _ = up.pane.update(cx, |v, cx| v.set_back_plate(None, cx));
        Some(up.back)
    }

    /// Closes the port and everything that goes through it: Stop, the lock, sleep.
    pub(super) fn back_end(&mut self, cx: &mut Context<Self>) {
        drop(self.back_take(cx));
    }

    /// "Close the sign-in port", the keyboard's way to Stop.
    pub(super) fn back_stop(&mut self, cx: &mut Context<Self>) {
        if self.sign_in_back.up.is_none() {
            self.info = Some(tr!("No port is open for a sign-in").to_owned());
        }
        self.back_end(cx);
        cx.notify();
    }

    /// The same when it belongs to this pane, whose connection has ended.
    pub(super) fn back_end_of(&mut self, pane: gpui::EntityId, cx: &mut Context<Self>) {
        let its = |u: &Up| u.pane.entity_id() == pane;
        if self.sign_in_back.up.as_ref().is_some_and(its) {
            self.back_end(cx);
        }
    }
}

fn nobody(port: u16, host: &str) -> String {
    tr!(
        "Nothing answers on port {port} of {host}. If the command runs in a container or on a computer you went on to from there, MyXterm can't reach it.",
        port = port,
        host = host
    )
}

fn forbidden(host: &str) -> String {
    tr!(
        "{host} allows no forwarded connections, so the sign-in can't be brought there.",
        host = host
    )
}

#[cfg(test)]
#[path = "sign_in_back_tests.rs"]
mod tests;
