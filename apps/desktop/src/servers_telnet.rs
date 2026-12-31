//! The page of the Telnet server (SRV-105). Whoever signs in there works on this computer as the person who runs MyXterm,
//! so the page says that before anything else, a network address asks at every start, and Start is refused while MyXterm
//! has administrator rights. The server itself is `myxterm_net_servers_shell`.

use crate::nettools_view::{caption, form_card, form_row};
use crate::servers_parts::{Access, Guarded, Log, Whose, access_form, access_rows, guests_row};
use crate::servers_stand::{
    self, Question, ServeChanged, Served, Stand, address_row, after_row, chip, client_text,
    clients_row, field, foot, headline, minutes, open_rows, port, port_refused, warning,
};
use crate::text_input::TextInput;
use crate::theme::{c, color};
use crate::workspace::Workspace;
use crate::workspace::notices::Notices;
use crate::workspace::toasts::Severity;
use gpui::{Context, Entity, EventEmitter, Window, div, prelude::*, px};
use myxterm_l10n::tr;
use myxterm_net_servers::{At, Common, Event, GuestNews, Kind, Service};
use myxterm_net_servers_shell::{LocalShell, OTHER_PORT, PORT, Program, Telnet};
use std::collections::HashSet;
use std::net::IpAddr;
use std::time::Duration;

impl EventEmitter<ServeChanged> for TelnetView {}

pub struct TelnetView {
    pub(crate) stand: Stand,
    port: Entity<TextInput>,
    access: Access,
    idle: u32,
    /// Those who were refused.
    log: Log,
    /// The system keeps the port: another one is offered.
    offer_port: bool,
    /// Who was in during this run.
    seen: HashSet<IpAddr>,
}

impl Served for TelnetView {
    fn stand(&self) -> &Stand {
        &self.stand
    }

    fn stand_mut(&mut self) -> &mut Stand {
        &mut self.stand
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        self.offer_port = false;
        let ready = self.wanted(cx).and_then(|w| {
            let gate = self.access.open(Whose::TheFirstToAShell, cx)?;
            Ok((w, gate))
        });
        match ready {
            Ok(((common, port), gate)) => {
                self.log = Log::default();
                self.seen.clear();
                let idle = Duration::from_secs(u64::from(self.idle) * 60);
                let services = move || {
                    let telnet = Telnet {
                        port,
                        gate,
                        shells: LocalShell::new(program()?)?,
                        idle,
                    };
                    Ok(vec![Box::new(telnet) as Box<dyn Service>])
                };
                servers_stand::begin(self, common, services, cx);
            }
            Err(e) => self.stand.error = Some(e),
        }
        cx.notify();
    }

    fn news(&mut self, e: Event, cx: &mut Context<Self>) {
        if port_refused(&e, Kind::Telnet) {
            self.offer_port = true;
        }
        match e {
            Event::Ended(_) => self.access.close(cx),
            Event::Guest(g) => {
                tell_of(&g, &mut self.seen, cx);
                cx.emit(ServeChanged);
            }
            e => self.log.news(e),
        }
    }

    /// Not before the shell over SSH may be (code review R2, M2).
    const ONLY_HERE: bool = true;

    fn address(&self, at: &At) -> String {
        match at.addr.port() {
            PORT => format!("telnet {}", at.addr.ip()),
            p => format!("telnet {} {p}", at.addr.ip()),
        }
    }

    fn question(&self) -> Option<Question> {
        Some(Question {
            text: tr!(
                safety,
                "Whoever signs in can do everything on this computer that you can do, and whoever is on the way can read the password and take over the connection."
            ),
            yes: tr!(safety, "Start a shell without encryption"),
            always: true,
        })
    }
}

impl Guarded for TelnetView {
    fn access(&self) -> &Access {
        &self.access
    }

    fn access_mut(&mut self) -> &mut Access {
        &mut self.access
    }

    fn opens_a_shell(&self) -> bool {
        true
    }
}

/// Minutes without a key after which a guest's shell ends, at first.
pub(crate) const IDLE: u32 = 15;

pub(crate) fn idle_row<V: Served>(
    now: u32,
    of: fn(&mut V) -> &mut u32,
    cx: &mut Context<V>,
) -> gpui::Div {
    let mut row = div().flex().flex_wrap().gap_2();
    for (i, m) in [5, IDLE, 60].into_iter().enumerate() {
        row = row.child(
            chip(("srv-idle", i), now == m, minutes(m)).on_click(cx.listener(
                move |v, _, _, cx| {
                    *of(v) = m;
                    cx.notify();
                },
            )),
        );
    }
    form_row(
        tr!(ctx = "network tools form", "Without a key for"),
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(row)
            .child(caption(tr!("Then the connection ends.")))
            .into_any_element(),
    )
}

pub(crate) fn how_shells_end() -> gpui::AnyElement {
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(caption(tr!("Two shells at once, one for each address. Programs that were started in a shell end with its connection, and when you quit MyXterm.")))
        // Windows ends them with MyXterm, whatever happens to it.
        .when(!cfg!(windows), |d| {
            d.child(caption(tr!("If MyXterm crashes or is killed, programs that a guest started can go on running.")))
        })
        .into_any_element()
}

/// Seen from every tab, without taking the keyboard: somebody who wasn't in during this run (`seen`) is now.
pub(crate) fn tell_of<V>(g: &GuestNews, seen: &mut HashSet<IpAddr>, cx: &mut Context<V>) {
    if g.left.is_some() || !seen.insert(g.ip) {
        return;
    }
    let who = client_text(g.ip);
    let text = if g.kind == Kind::Ssh {
        tr!(
            safety,
            "{who} signed in by SSH and can control this computer now.",
            who = who
        )
    } else {
        tr!(
            safety,
            "{who} signed in by Telnet and controls this computer now.",
            who = who
        )
    };
    cx.default_global::<Notices>().add(&text, Severity::Warning);
}

/// The shell of a new local tab, by its full path.
pub(crate) fn program() -> Result<Program, myxterm_net_servers::StartError> {
    let none = |what: &str| myxterm_net_servers::StartError::Other(what.to_string());
    let (name, args, _) = crate::platform::local_shell();
    #[cfg(windows)]
    let path = myxterm_terminal::full_path(&name).ok_or_else(|| none(&name))?;
    #[cfg(not(windows))]
    let path = std::path::PathBuf::from(&name);
    let home = std::env::home_dir().ok_or_else(|| none("no home folder"))?; // l10n: not-ui a system error
    Ok(Program { path, args, home })
}

impl TelnetView {
    pub fn new(cx: &mut Context<Self>) -> TelnetView {
        let usual = PORT.to_string();
        TelnetView {
            stand: Stand::new(cx),
            port: field(&usual, &usual, 5, cx),
            access: Access::new(cx),
            idle: IDLE,
            log: Log::default(),
            offer_port: false,
            seen: HashSet::new(),
        }
    }

    /// `None`: nothing is open.
    pub fn guests_in_control(&self) -> Option<usize> {
        (!self.stand.open.is_empty()).then(|| self.stand.present().len())
    }

    fn wanted(&self, cx: &Context<Self>) -> Result<(Common, u16), String> {
        Ok((self.stand.common(cx)?, port(&self.port, cx)?))
    }

    /// Said before Start and while it runs, also with "This computer only".
    fn what_it_is() -> gpui::Div {
        warning(tr!(safety, "Whoever signs in can do everything on this computer that you can do. Telnet has no encryption: others in the network can read the password and what is typed.").into())
    }

    fn form(&self, cx: &mut Context<Self>) -> gpui::Div {
        form_card()
            .child(Self::what_it_is())
            .child(address_row(self, cx))
            .child(form_row(
                tr!(ctx = "network tools form", "Port"),
                div()
                    .w(px(72.0))
                    .child(self.port.clone())
                    .into_any_element(),
            ))
            .child(access_form(self, cx))
            .child(clients_row(self))
            .child(idle_row(self.idle, |v: &mut Self| &mut v.idle, cx))
            .child(after_row(self, cx))
            .child(form_row("", how_shells_end()))
    }

    fn listening(&self, cx: &mut Context<Self>) -> gpui::Div {
        form_card()
            .child(headline(
                &self.stand,
                tr!(safety, "This computer can be controlled from elsewhere"),
            ))
            .child(Self::what_it_is())
            .children(open_rows(self, cx))
            .children(access_rows(self, cx))
            .child(guests_row(self, cx))
    }

    #[cfg(test)]
    pub(crate) fn show_for_test(&mut self, cx: &mut Context<Self>) {
        let at = At {
            kind: Kind::Telnet,
            via: myxterm_net_servers::Via::Tcp,
            addr: "127.0.0.1:2323".parse().expect("address"),
        };
        self.access
            .open(Whose::TheFirstToAShell, cx)
            .expect("password");
        self.stand.made_up = true;
        servers_stand::handle(self, Event::Listening(vec![at]), cx);
    }
}

impl Render for TelnetView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let running = self.stand.running();
        let body = match running {
            true => self.listening(cx),
            false => self.form(cx),
        };
        let body = foot(self, body, cx).when(self.offer_port && !running, |d| {
            let other =
                Workspace::button("srv-other-port", "", tr!("Use port 2323 for Telnet"), false);
            d.child(
                div()
                    .flex()
                    .child(other.on_click(cx.listener(|v, _, _, cx| {
                        let other = OTHER_PORT.to_string();
                        v.port.update(cx, |p, cx| p.set_text(&other, cx));
                        (v.offer_port, v.stand.error) = (false, None);
                        cx.notify();
                    }))),
            )
        });
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(body)
            .when(!self.log.is_empty(), |d| {
                d.child(div().text_color(c(color::TEXT)).child(self.log.rows()))
            })
    }
}

#[cfg(test)]
#[path = "servers_telnet_tests.rs"]
mod tests;
