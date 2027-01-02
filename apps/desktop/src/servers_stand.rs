//! What the page of every built-in server has (SRV-001): the address, who may ask, how long, Start and Stop, and what a
//! person is told at the end. The servers are `myxterm-net-servers`.
//!
//! Nothing listens until a person presses Start here: no saved session, command line, link, script or agent leads to
//! [`begin`]. Nothing of it is saved, so nothing listens after a restart. Closing the tab ends it, and so does the time.

use crate::host_key_rule::HostKeyRule;
use crate::nettools_view::{caption, form_row};
use crate::text_input::TextInput;
use crate::theme::{self, c, color, size};
use crate::workspace::{ButtonKind, Workspace};
use futures::{StreamExt, channel::mpsc};
use gpui::{ClipboardItem, Context, Entity, EventEmitter, Render, Task, div, prelude::*, px};
use myxterm_l10n::{tr, trn};
use myxterm_net_servers::{
    self as srv, At, Clients, Common, End, Event, Inbox, Kind, Run, Services, StartError,
};
use myxterm_nettools::own::{self, Own};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// It started or stopped to listen.
pub struct ServeChanged;

/// A server's page.
pub(crate) trait Served: Render + EventEmitter<ServeChanged> + Sized {
    fn stand(&self) -> &Stand;
    fn stand_mut(&mut self) -> &mut Stand;
    /// Start was pressed.
    fn start(&mut self, cx: &mut Context<Self>);
    /// News of this kind of server alone.
    fn news(&mut self, e: Event, cx: &mut Context<Self>);
    /// What to type on the other side.
    fn address(&self, at: &At) -> String;
    /// It can't be opened to a network yet.
    const ONLY_HERE: bool = false;
    /// Asked before a start on a network address, and the button that says yes. It is asked once while MyXterm runs, or
    /// before every start. `None`: nothing to ask.
    fn question(&self) -> Option<Question> {
        Some(Question {
            text: tr!(
                "Nothing is encrypted here. Whoever is on the way between this computer and the devices can read and change what is sent."
            ),
            yes: tr!("Start without encryption"),
            always: false,
        })
    }
}

pub(crate) struct Question {
    pub text: &'static str,
    pub yes: &'static str,
    pub always: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum After {
    Quarter,
    Hour,
    Shift,
    Never,
}

impl After {
    /// On a network address nothing stays open for days: the same address may be in another network tomorrow.
    fn offered(own_computer: bool) -> &'static [After] {
        const ALL: [After; 4] = [After::Quarter, After::Hour, After::Shift, After::Never];
        if own_computer { &ALL } else { &ALL[..3] }
    }

    fn time(self) -> Option<Duration> {
        let minutes = match self {
            After::Quarter => 15,
            After::Hour => 60,
            After::Shift => 8 * 60,
            After::Never => return None,
        };
        Some(Duration::from_secs(minutes * 60))
    }

    fn label(self) -> &'static str {
        match self {
            After::Quarter => tr!("15 minutes"),
            After::Hour => tr!("1 hour"),
            After::Shift => tr!("8 hours"),
            After::Never => tr!("Until I stop it"),
        }
    }
}

/// The first Start on a network address in this run of the program asks.
/// The questions that were answered with yes: one yes says nothing about another question.
static AGREED: Mutex<Vec<&str>> = Mutex::new(Vec::new());

fn agreed_to(q: &Question) -> bool {
    let all = AGREED.lock().unwrap_or_else(|p| p.into_inner());
    !q.always && all.contains(&q.text)
}

fn agree(q: &'static str) {
    AGREED.lock().unwrap_or_else(|p| p.into_inner()).push(q);
}

pub(crate) struct Stand {
    /// The first one is "this computer only".
    pub places: Vec<Own>,
    pub place: Own,
    pub clients: Entity<TextInput>,
    pub after: After,
    /// Perhaps not listening yet.
    run: Option<Run>,
    pub open: Vec<At>,
    pub error: Option<String>,
    /// Said after an end that nobody asked for.
    pub note: Option<String>,
    /// The end is near.
    soon: bool,
    /// Start waits for a yes.
    asks: bool,
    /// The yes to it, for the next start alone.
    agreed: bool,
    copied: Option<At>,
    #[cfg(test)]
    pub made_up: bool,
    /// Instead of `after`.
    #[cfg(test)]
    pub ends_after: Option<Duration>,
    #[cfg(test)]
    pub made_up_guests: Vec<srv::Present>,
    _task: Option<Task<()>>,
    _look: Option<Task<()>>,
}

pub(crate) fn field<V: 'static>(
    hint: &str,
    value: &str,
    max: usize,
    cx: &mut Context<V>,
) -> Entity<TextInput> {
    let (hint, value) = (hint.to_string(), value.to_string());
    cx.new(move |cx| {
        TextInput::new(&hint, &value, cx)
            .mono()
            .first_line_paste()
            .max_len(max)
    })
}

pub(crate) fn port(e: &Entity<TextInput>, cx: &gpui::App) -> Result<u16, String> {
    match e.read(cx).text().trim().parse::<u16>() {
        Ok(p) if p > 0 => Ok(p),
        _ => Err(tr!("A port is a number from 1 to 65535.").into()),
    }
}

impl Stand {
    pub fn new<V: 'static>(cx: &mut Context<V>) -> Stand {
        Stand {
            places: vec![own::loopback()],
            place: own::loopback(),
            clients: field(
                tr!("empty: private addresses and this network"),
                "",
                400,
                cx,
            ),
            after: After::Hour,
            run: None,
            open: Vec::new(),
            error: None,
            note: None,
            soon: false,
            asks: false,
            agreed: false,
            copied: None,
            #[cfg(test)]
            made_up: false,
            #[cfg(test)]
            ends_after: None,
            #[cfg(test)]
            made_up_guests: Vec::new(),
            _task: None,
            _look: None,
        }
    }

    pub fn running(&self) -> bool {
        #[cfg(test)]
        if self.made_up {
            return true;
        }
        self.run.is_some()
    }

    pub fn on_a_network(&self) -> bool {
        !self.place.ip.is_loopback()
    }

    pub fn found(&mut self, found: Vec<Own>) {
        self.places = std::iter::once(own::loopback()).chain(found).collect();
        // The chosen address went away with its network: never another one in its place by itself.
        if !self.running() && !self.places.contains(&self.place) {
            self.place = own::loopback();
        }
    }

    pub fn choose(&mut self, place: Own) {
        self.place = place;
        self.error = None;
        (self.asks, self.agreed) = (false, false);
        if !After::offered(!self.on_a_network()).contains(&self.after) {
            self.after = After::Shift;
        }
    }

    pub fn common(&self, cx: &gpui::App) -> Result<Common, String> {
        let net = srv::clients::Net {
            addr: self.place.ip,
            prefix: self.place.prefix,
        };
        let text = self.clients.read(cx).text();
        let clients = Clients::parse(&text, net, own::tunnel(&self.place.card)).map_err(|bad| {
            tr!(
                "\u{201c}{text}\u{201d} isn't an address. Write 192.0.2.7 or 192.0.2.0/24.",
                text = srv::shown(&bad)
            )
        })?;
        let stop_after = self.after.time();
        #[cfg(test)]
        let stop_after = self.ends_after.or(stop_after);
        Ok(Common {
            ip: self.place.ip,
            card: self.place.card.clone(),
            clients,
            stop_after,
        })
    }

    pub fn stop(&self) {
        if let Some(r) = &self.run {
            r.stop();
        }
    }

    /// Who is signed in now.
    pub fn present(&self) -> Vec<srv::Present> {
        #[cfg(test)]
        if !self.made_up_guests.is_empty() {
            return self.made_up_guests.clone();
        }
        self.run.as_ref().map(Run::present).unwrap_or_default()
    }

    /// Ends one client's connection, or all with `None`.
    pub fn disconnect(&self, id: Option<u64>) {
        if let Some(r) = &self.run {
            r.disconnect(id);
        }
    }

    /// Far hosts whose tunnels end here.
    fn tunnels(&self) -> Vec<srv::Tunnel> {
        self.run.as_ref().map(Run::tunnels).unwrap_or_default()
    }

    /// Whether the window's mark changes.
    fn heard(&mut self, e: &Event) -> bool {
        match e {
            Event::Listening(at) => {
                self.open.clone_from(at);
                true
            }
            Event::EndsSoon => {
                self.soon = true;
                false
            }
            Event::Ended(end) => {
                #[cfg(test)]
                {
                    self.made_up = false;
                }
                self.run = None;
                self.open.clear();
                (self.copied, self.soon) = (None, false);
                match end {
                    End::Stopped => {}
                    End::TimeUp => {
                        self.note = Some(tr!("Stopped: the chosen time is over.").into());
                    }
                    End::AddressGone(ip) => {
                        self.note = Some(tr!(
                            "Stopped: this computer doesn't have the address {ip} any more.",
                            ip = ip
                        ));
                    }
                    End::Slept => {
                        self.note = Some(tr!("Stopped: this computer was asleep, and may be in another network now.").into());
                    }
                    End::Failed(e) => self.error = Some(start_error(e)),
                }
                true
            }
            _ => false,
        }
    }
}

#[cfg(test)]
pub(crate) fn agree_for_test(q: &'static str) {
    agree(q);
}

/// The page came up: looks which addresses this computer has now.
pub(crate) fn shown<V: Served>(v: &mut V, cx: &mut Context<V>) {
    let look = cx.background_executor().spawn(async { own::addresses() });
    v.stand_mut()._look = Some(cx.spawn(async move |this, cx| {
        let found = look.await;
        let _ = this.update(cx, |v, cx| {
            v.stand_mut().found(found);
            cx.notify();
        });
    }));
}

/// Starts what `services` makes, on the servers' own thread; it may wait for a disk. A network address asks first.
pub(crate) fn begin<V: Served>(
    v: &mut V,
    common: Common,
    services: impl FnOnce() -> Result<Services, StartError> + Send + 'static,
    cx: &mut Context<V>,
) {
    let open = v.question().is_none_or(|q| agreed_to(&q));
    let s = v.stand_mut();
    let agreed = std::mem::take(&mut s.agreed) || open;
    if s.on_a_network() && !agreed {
        s.asks = true;
        cx.notify();
        return;
    }
    s.asks = false;
    // The servers never wait for the page and never fill its queue: news lie in the inbox, and the channel only says
    // that there are some.
    let (inbox, (tx, mut rx)) = (Arc::new(Inbox::default()), mpsc::channel::<()>(1));
    let (news, tx) = (inbox.clone(), Mutex::new(tx));
    let told = move |e| {
        news.put(e);
        if let Ok(mut tx) = tx.lock() {
            let _ = tx.try_send(());
        }
    };
    match srv::start(common, services, told) {
        Ok(run) => s.run = Some(run),
        Err(e) => s.error = Some(e.to_string()),
    }
    s._task = Some(cx.spawn(async move |this, cx| {
        while rx.next().await.is_some() {
            let news = inbox.take();
            let told = this.update(cx, |v, cx| {
                for e in news {
                    handle(v, e, cx);
                }
            });
            if told.is_err() {
                break;
            }
        }
    }));
    cx.notify();
}

pub(crate) fn handle<V: Served>(v: &mut V, e: Event, cx: &mut Context<V>) {
    if v.stand_mut().heard(&e) {
        cx.emit(ServeChanged);
    }
    v.news(e, cx);
    cx.notify();
}

pub(crate) fn address_row<V: Served>(v: &V, cx: &mut Context<V>) -> gpui::Div {
    let s = v.stand();
    let mut places = div().flex().flex_wrap().gap_2();
    let all = if V::ONLY_HERE { 1 } else { s.places.len() };
    for (i, p) in s.places.iter().take(all).enumerate() {
        let text = match p.ip.is_loopback() {
            true => tr!("This computer only").to_string(),
            false => format!("{} \u{00b7} {}", p.ip, p.card),
        };
        let this = p.clone();
        places = places.child(
            chip(("srv-place", i), *p == s.place, text).on_click(cx.listener(
                move |v, _, _, cx| {
                    v.stand_mut().choose(this.clone());
                    cx.notify();
                },
            )),
        );
    }
    form_row(
        tr!(ctx = "network tools form", "Address"),
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(places)
            .when(!s.on_a_network(), |d| {
                d.child(caption(tr!(
                    "Only programs on this computer can connect. Whoever comes through a tunnel of one of your SSH sessions waits for your yes; a tunnel of the system's ssh isn't noticed."
                )))
            })
            .into_any_element(),
    )
}

/// Always in the page while the address is one of a network.
pub(crate) fn warning(text: String) -> gpui::Div {
    form_row(
        "",
        div()
            .debug_selector(|| "srv-warn".into())
            .min_w_0()
            .text_color(c(color::WARN))
            .child(text)
            .into_any_element(),
    )
}

pub(crate) fn clients_row<V: Served>(v: &V) -> gpui::Div {
    form_row(
        tr!(ctx = "network tools form", "Allowed clients"),
        v.stand().clients.clone().into_any_element(),
    )
}

pub(crate) fn after_row<V: Served>(v: &V, cx: &mut Context<V>) -> gpui::Div {
    let s = v.stand();
    let mut after = div().flex().flex_wrap().gap_2();
    for (i, a) in After::offered(!s.on_a_network())
        .iter()
        .copied()
        .enumerate()
    {
        after = after.child(
            chip(("srv-after", i), a == s.after, a.label()).on_click(cx.listener(
                move |v, _, _, cx| {
                    v.stand_mut().after = a;
                    cx.notify();
                },
            )),
        );
    }
    form_row(
        tr!(ctx = "network tools form", "Stops after"),
        after.into_any_element(),
    )
}

/// The addresses to type on the other side, each with Copy.
pub(crate) fn open_rows<V: Served>(v: &V, cx: &mut Context<V>) -> Vec<gpui::Div> {
    let s = v.stand();
    let one = |(i, at): (usize, At)| {
        let copied = s.copied == Some(at);
        form_row(
            at.kind.name(),
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .min_w_0()
                        .font_family(theme::MONO_FONT)
                        .child(v.address(&at)),
                )
                .child(
                    Workspace::button(
                        if i == 0 { "srv-copy-1" } else { "srv-copy-2" },
                        if copied { "check" } else { "copy" },
                        if copied {
                            tr!(ctx = "network tools", "Copied")
                        } else {
                            tr!(ctx = "network tools", "Copy")
                        },
                        false,
                    )
                    .on_click(cx.listener(move |v, _, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(v.address(&at)));
                        v.stand_mut().copied = Some(at);
                        cx.notify();
                    })),
                )
                .into_any_element(),
        )
    };
    let mut rows: Vec<_> = s.open.iter().copied().enumerate().map(one).collect();
    let tunnels = s.tunnels();
    if !tunnels.is_empty() {
        rows.push(tunnels_row(tunnels, cx));
    }
    rows
}

/// A remote forward of one of our own SSH sessions leads to these servers: the far host is no program on this computer,
/// so it waits for a yes, once for each run (review R1, M9).
fn tunnels_row<V: Served>(all: Vec<srv::Tunnel>, cx: &mut Context<V>) -> gpui::Div {
    let rule = HostKeyRule::of(cx);
    let mut list = div()
        .debug_selector(|| "srv-tunnels".into())
        .flex()
        .flex_col()
        .gap_1();
    for (i, t) in all.into_iter().enumerate() {
        let text = match t.allowed {
            true => tr!("comes in through a tunnel"),
            false => tr!(safety, "wants to come in through a tunnel"),
        };
        let row = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(
                div()
                    .min_w_0()
                    .font_family(theme::MONO_FONT)
                    .child(host_text(&t.host, t.port, 22)),
            )
            .when(rule.is_prod_name(&t.host), |d| {
                // l10n: not-ui the PROD plate
                d.child(crate::workspace::plate("PROD".into(), color::PROD, false))
            })
            .child(div().min_w_0().child(text));
        let (host, port, allowed) = (t.host, t.port, t.allowed);
        list = list.child(row.when(!allowed, |d| {
            d.child(
                Workspace::button_kind(
                    ("srv-tunnel", i),
                    "",
                    tr!(safety, "Let it in"),
                    ButtonKind::Secondary,
                )
                .on_click(cx.listener(move |v, _, _, cx| {
                    if let Some(r) = &v.stand().run {
                        r.allow_tunnel(&host, port);
                    }
                    cx.notify();
                })),
            )
        }));
    }
    form_row(
        tr!(ctx = "network tools form", "Tunnels"),
        list.into_any_element(),
    )
}

/// Every connection of every remote forward asks here first (review R1, M9).
pub(crate) fn tunnel_comes(a: myxterm_ssh::Arrival<'_>) -> myxterm_ssh::May {
    use myxterm_ssh::May;
    use srv::doors::May as At;
    // Nobody could tell this guest from a program on this computer.
    if crate::share_screen::leads_to(a.to) {
        return May::No;
    }
    match srv::doors::tunnel(a.to, a.host, a.port, a.by.map(|b| b.ip())) {
        At::Elsewhere => May::Yes,
        At::Waits => May::No,
        At::Comes(who) => May::Announced(Box::new(|through| Box::new(who.by(through)))),
    }
}

/// A client as the pages show it. One behind a tunnel is never "this computer": it is who the SSH server says.
pub(crate) fn client_text(ip: std::net::IpAddr) -> String {
    let Some(far) = srv::doors::who(ip) else {
        return ip.to_string();
    };
    let server = host_text(&far.host, far.port, 22);
    match far.by {
        Some(address) => tr!(
            safety,
            "through {server}: {address}",
            server = server,
            address = address
        ),
        None => tr!(
            safety,
            "through {server}: address not known",
            server = server
        ),
    }
}

/// `host`, with the port if it isn't the usual one.
fn host_text(host: &str, port: u16, usual: u16) -> String {
    match port == usual {
        true => host.to_string(),
        false if host.contains(':') => format!("[{host}]:{port}"),
        false => format!("{host}:{port}"),
    }
}

/// What went wrong, what ended, the question before the first Start on a network address, and Start or Stop.
pub(crate) fn foot<V: Served>(v: &V, body: gpui::Div, cx: &mut Context<V>) -> gpui::Div {
    let s = v.stand();
    let running = s.running();
    let button = if running {
        Workspace::button(
            "srv-stop",
            "close",
            tr!(ctx = "network tools", "Stop"),
            false,
        )
        .on_click(cx.listener(|v, _, _, cx| {
            v.stand().stop();
            cx.notify();
        }))
        .debug_selector(|| "serve-stop".into())
    } else {
        Workspace::button(
            "srv-start",
            "chevron-right",
            tr!(ctx = "network tools", "Start"),
            true,
        )
        .on_click(cx.listener(|v, _, _, cx| pressed(v, cx)))
        .debug_selector(|| "serve-start".into())
    };
    body.when_some(s.error.clone(), |d, e| {
        d.child(div().text_color(c(color::ERROR)).child(e))
    })
    .when_some(s.note.clone(), |d, n| {
        d.child(div().text_color(c(color::TEXT_SECONDARY)).child(n))
    })
    .when(s.soon, |d| {
        d.child(
            div()
                .debug_selector(|| "srv-soon".into())
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .child(div().min_w_0().text_color(c(color::WARN)).child(tr!(
                    "This server stops in 5 minutes, and every connection with it."
                )))
                .child(
                    Workspace::button("srv-longer", "clock", tr!("One hour more"), false).on_click(
                        cx.listener(|v, _, _, cx| {
                            let s = v.stand_mut();
                            if let Some(r) = &s.run {
                                r.longer(Duration::from_secs(3600));
                            }
                            s.soon = false;
                            cx.notify();
                        }),
                    ),
                ),
        )
    })
    .when_some(v.question().filter(|_| s.asks && !running), |d, q| {
        let (always, text) = (q.always, q.text);
        d.child(
            div()
                .debug_selector(|| "srv-asks".into())
                .flex()
                .flex_col()
                .gap_2()
                .child(q.text)
                .when(cfg!(windows), |d| {
                    d.child(caption(tr!(
                        "Windows may ask whether MyXterm can be reached. Its answer counts for all of MyXterm, not only for this server."
                    )))
                })
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .child(
                            Workspace::button(
                                "srv-agree",
                                "",
                                q.yes,
                                false,
                            )
                            .debug_selector(|| "serve-agree".into())
                            .on_click(cx.listener(move |v, _, _, cx| {
                                match always {
                                    true => v.stand_mut().agreed = true,
                                    false => agree(text),
                                }
                                pressed(v, cx);
                            })),
                        )
                        .child(
                            Workspace::button(
                                "srv-not",
                                "",
                                tr!(ctx = "network tools", "Cancel"),
                                false,
                            )
                            .on_click(cx.listener(|v, _, _, cx| {
                                v.stand_mut().asks = false;
                                cx.notify();
                            })),
                        ),
                ),
        )
    })
    .when(!s.asks || running, |d| {
        d.child(div().flex().justify_end().pt_1().child(button))
    })
}

fn pressed<V: Served>(v: &mut V, cx: &mut Context<V>) {
    if v.stand().running() {
        return;
    }
    let s = v.stand_mut();
    (s.error, s.note) = (None, None);
    v.start(cx);
}

/// The first line of a page while it runs: `text` once it listens.
pub(crate) fn headline(s: &Stand, text: &'static str) -> gpui::Div {
    let text = match s.open.is_empty() {
        true => tr!("Starting\u{2026}"),
        false => text,
    };
    div()
        .flex()
        .items_center()
        .gap_2()
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_color(c(color::WARN))
        .child(div().size(px(8.0)).rounded_full().bg(c(color::WARN)))
        .child(text)
}

fn start_error(e: &StartError) -> String {
    match e {
        StartError::Nothing => tr!("Switch on TFTP, HTTP or both.").into(),
        StartError::FolderNotFound => tr!("This folder isn't there.").into(),
        StartError::FolderDenied => tr!("This folder can't be opened: no permission.").into(),
        StartError::FolderNoAnswer => tr!("This folder doesn't answer.").into(),
        StartError::FolderKind(_) => tr!("This folder isn't handed out: it is a whole disk, a home folder, or holds settings or programs. Choose a folder with only the files for your devices.").into(),
        StartError::PortReserved(p, n) => tr!(
            "The system keeps port {port} ({server}) for administrators, or another service reserved it. MyXterm doesn't ask for more rights: choose another port.",
            port = n,
            server = p.name()
        ),
        StartError::PortTaken(p, n) => tr!(
            "Port {port} ({server}) is in use by another program.",
            port = n,
            server = p.name()
        ),
        StartError::OnlyHere(p) => tr!(
            "The {server} server runs only with the address \u{201c}This computer only\u{201d} for now.",
            server = p.name()
        ),
        StartError::Elevated => tr!(safety, "MyXterm runs with administrator rights, and so would everybody who signs in. Start MyXterm without them.").into(),
        StartError::NoAddress(ip) => {
            tr!("This computer doesn't have the address {ip} any more.", ip = ip)
        }
        StartError::Other(e) => tr!("The servers couldn't start: {m}", m = e),
    }
}

/// Whether a run of `kind` ended because its port can't be had.
pub(crate) fn port_refused(e: &Event, kind: Kind) -> bool {
    matches!(e, Event::Ended(End::Failed(StartError::PortReserved(k, _) | StartError::PortTaken(k, _))) if *k == kind)
}

/// An address and a port as they are typed.
pub(crate) fn host_port(at: std::net::SocketAddr, usual: u16) -> String {
    let host = match at.ip() {
        std::net::IpAddr::V6(a) => format!("[{a}]"),
        std::net::IpAddr::V4(a) => a.to_string(),
    };
    match at.port() {
        p if p == usual => host,
        p => format!("{host}:{p}"),
    }
}

/// The label of a choice.
pub(crate) fn minutes(n: u32) -> String {
    trn!(n = n, one = "{n} minute", other = "{n} minutes")
}

/// One of several choices.
pub(crate) fn chip(
    id: impl Into<gpui::ElementId>,
    on: bool,
    label: impl Into<gpui::SharedString>,
) -> gpui::Stateful<gpui::Div> {
    crate::workspace::focusable_flat(div().id(id))
        .h(px(26.0))
        .px_2()
        .max_w_full()
        .flex()
        .items_center()
        .gap_2()
        .rounded(px(size::R_MD))
        .cursor_pointer()
        .border_1()
        .border_color(c(if on {
            color::ACCENT
        } else {
            color::SEPARATOR_STRONG
        }))
        .when(on, |d| d.bg(c(color::SELECTED)))
        .hover(|s| s.bg(c(color::HOVER)))
        .text_size(px(size::UI_SECONDARY))
        .text_color(c(color::TEXT))
        .child(div().min_w_0().truncate().child(label.into()))
}
