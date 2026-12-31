//! Network tools > File server (SRV-001): hands out one folder by TFTP and HTTP, for firmware and configuration files of
//! switches and other devices. The servers are `myxterm-net-servers`; this is their page.
//!
//! Nothing listens until a person presses Start here, on the address chosen here ("this computer only" at first).
//! Nothing of it is saved, so nothing listens after a restart. Closing the tab ends it, and so does the chosen time.
//! While it listens the status bar says SERVING in every window ([`NettoolsView::serving`]).
//!
//! [`NettoolsView::serving`]: crate::nettools_view::NettoolsView::serving

use crate::assets::icon;
use crate::nettools_view::{caption, check_box, form_card, form_row};
use crate::text_input::TextInput;
use crate::theme::{self, c, color, size};
use crate::workspace::Workspace;
use futures::{StreamExt, channel::mpsc};
use gpui::{
    ClipboardItem, Context, Entity, EventEmitter, FontWeight, Task, Window, div, prelude::*, px,
};
use myxterm_l10n::{tr, trn};
use myxterm_net_servers::{
    self as srv, Clients, Config, End, Event, Inbox, Proto, Refusal, Run, StartError, State, Tftp,
    Transfer,
};
use myxterm_nettools::own::{self, Own};
use std::collections::VecDeque;
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// It started or stopped to listen.
pub struct ServeChanged;

impl EventEmitter<ServeChanged> for ServeView {}

#[derive(Clone, Copy, PartialEq, Eq)]
enum After {
    Quarter,
    Hour,
    Shift,
    Never,
}

impl After {
    const ALL: [After; 4] = [After::Quarter, After::Hour, After::Shift, After::Never];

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

pub struct ServeView {
    folder: Option<PathBuf>,
    /// The first one is "this computer only".
    places: Vec<Own>,
    place: Own,
    tftp: bool,
    http: bool,
    tftp_port: Entity<TextInput>,
    http_port: Entity<TextInput>,
    uploads: bool,
    overwrite: bool,
    clients: Entity<TextInput>,
    after: After,
    /// Perhaps not listening yet.
    run: Option<Run>,
    starting: bool,
    open: Vec<(Proto, SocketAddr)>,
    /// Newest first.
    transfers: VecDeque<Transfer>,
    quiet: u64,
    error: Option<String>,
    /// Said after an end that nobody asked for.
    note: Option<String>,
    /// The system keeps the port: another one is offered.
    offer_port: bool,
    copied: Option<Proto>,
    _task: Option<Task<()>>,
    _look: Option<Task<()>>,
    _pick: Option<Task<()>>,
}

impl ServeView {
    pub fn new(cx: &mut Context<Self>) -> ServeView {
        let field = |hint: &str, value: String, max: usize, cx: &mut Context<Self>| {
            let hint = hint.to_string();
            cx.new(move |cx| {
                TextInput::new(&hint, &value, cx)
                    .mono()
                    .first_line_paste()
                    .max_len(max)
            })
        };
        let port = |p: u16, cx: &mut Context<Self>| field(&p.to_string(), p.to_string(), 5, cx);
        ServeView {
            folder: None,
            places: vec![own::loopback()],
            place: own::loopback(),
            tftp: true,
            http: true,
            tftp_port: port(srv::TFTP_PORT, cx),
            http_port: port(srv::HTTP_PORT, cx),
            uploads: false,
            overwrite: false,
            clients: field(
                tr!("empty: private addresses and this network"),
                String::new(),
                400,
                cx,
            ),
            after: After::Hour,
            run: None,
            starting: false,
            open: Vec::new(),
            transfers: VecDeque::new(),
            quiet: 0,
            error: None,
            note: None,
            offer_port: false,
            copied: None,
            _task: None,
            _look: None,
            _pick: None,
        }
    }

    pub fn running(&self) -> bool {
        self.run.is_some() || self.starting
    }

    /// Transfers going on.
    pub fn busy(&self) -> usize {
        let on = |t: &&Transfer| t.state == State::Running;
        self.transfers.iter().filter(on).count()
    }

    /// Where files are handed out, for the window's mark.
    pub fn serving(&self) -> Option<String> {
        let at: Vec<String> = self.open.iter().map(|(p, a)| address(*p, *a)).collect();
        (!at.is_empty()).then(|| at.join("  "))
    }

    /// The page came up: looks which addresses this computer has now.
    pub fn shown(&mut self, cx: &mut Context<Self>) {
        let look = cx.background_executor().spawn(async { own::addresses() });
        self._look = Some(cx.spawn(async move |this, cx| {
            let found = look.await;
            let _ = this.update(cx, |v, cx| v.found(found, cx));
        }));
    }

    fn found(&mut self, found: Vec<Own>, cx: &mut Context<Self>) {
        self.places = std::iter::once(own::loopback()).chain(found).collect();
        // The chosen address went away with its network: never another one in its place by itself.
        if !self.running() && !self.places.contains(&self.place) {
            self.place = own::loopback();
        }
        cx.notify();
    }

    fn choose_folder(&mut self, cx: &mut Context<Self>) {
        let rx = crate::system_dialog::open_paths(
            gpui::PathPromptOptions {
                files: false,
                directories: true,
                multiple: false,
                prompt: Some(gpui::SharedString::new_static(tr!(
                    "Choose the folder to hand out"
                ))),
            },
            cx,
        );
        self._pick = Some(cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let _ = this.update(cx, |v, cx| {
                v.folder = paths.into_iter().next();
                v.error = None;
                cx.notify();
            });
        }));
    }

    fn config(&self, cx: &Context<Self>) -> Result<Config, String> {
        let port = |e: &Entity<TextInput>| match e.read(cx).text().trim().parse::<u16>() {
            Ok(p) if p > 0 => Ok(p),
            _ => Err(tr!("A port is a number from 1 to 65535.").to_string()),
        };
        let folder =
            (self.folder.clone()).ok_or_else(|| tr!("Choose a folder first.").to_string())?;
        if !self.tftp && !self.http {
            return Err(tr!("Switch on TFTP, HTTP or both.").into());
        }
        let net = srv::clients::Net {
            addr: self.place.ip,
            prefix: self.place.prefix,
        };
        let clients = Clients::parse(&self.clients.read(cx).text(), net).map_err(|bad| {
            tr!(
                "\u{201c}{text}\u{201d} isn't an address. Write 192.0.2.7 or 192.0.2.0/24.",
                text = srv::shown(&bad)
            )
        })?;
        Ok(Config {
            folder,
            env: Default::default(),
            ip: self.place.ip,
            card: self.place.card.clone(),
            tftp: match self.tftp {
                true => Some(Tftp {
                    port: port(&self.tftp_port)?,
                    uploads: self.uploads,
                    overwrite: self.uploads && self.overwrite,
                }),
                false => None,
            },
            http: match self.http {
                true => Some(port(&self.http_port)?),
                false => None,
            },
            clients,
            stop_after: self.after.time(),
        })
    }

    pub(crate) fn start(&mut self, cx: &mut Context<Self>) {
        if self.running() {
            return;
        }
        (self.error, self.note, self.offer_port) = (None, None, false);
        let config = match self.config(cx) {
            Ok(c) => c,
            Err(e) => {
                self.error = Some(e);
                cx.notify();
                return;
            }
        };
        self.starting = true;
        self.transfers.clear();
        self.quiet = 0;
        // Resolves the links in the paths of this person's own places: the disk, so not here.
        let env = cx
            .background_executor()
            .spawn(async { crate::rdp_shares::env(true) });
        self._task = Some(cx.spawn(async move |this, cx| {
            let config = Config {
                env: env.await,
                ..config
            };
            // The servers never wait for the page and never fill its queue: news lie in the inbox, and the channel only
            // says that there are some.
            let (inbox, (tx, mut rx)) = (Arc::new(Inbox::default()), mpsc::channel::<()>(1));
            let (news, tx) = (inbox.clone(), Mutex::new(tx));
            let begun = this.update(cx, |v, cx| {
                v.starting = false;
                match srv::start(config, move |e| {
                    news.put(e);
                    if let Ok(mut tx) = tx.lock() {
                        let _ = tx.try_send(());
                    }
                }) {
                    Ok(run) => v.run = Some(run),
                    Err(e) => v.error = Some(e.to_string()),
                }
                cx.notify();
            });
            if begun.is_err() {
                return;
            }
            while rx.next().await.is_some() {
                let news = inbox.take();
                let told = this.update(cx, |v, cx| {
                    for e in news {
                        v.handle(e, cx);
                    }
                });
                if told.is_err() {
                    break;
                }
            }
        }));
        cx.notify();
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        if let Some(r) = &self.run {
            r.stop();
        }
        cx.notify();
    }

    pub(crate) fn handle(&mut self, e: Event, cx: &mut Context<Self>) {
        match e {
            Event::Listening(at) => {
                self.open = at;
                cx.emit(ServeChanged);
            }
            Event::Transfer(t) => match self.transfers.iter_mut().find(|o| o.id == t.id) {
                Some(old) => *old = t,
                None => {
                    self.transfers.push_front(t);
                    self.transfers.truncate(Inbox::SHOWN);
                }
            },
            Event::Quiet(n) => self.quiet += n,
            Event::Ended(end) => {
                self.run = None;
                self.open.clear();
                self.copied = None;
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
                    End::Failed(e) => {
                        self.offer_port = matches!(
                            e,
                            StartError::PortReserved(Proto::Tftp, _)
                                | StartError::PortTaken(Proto::Tftp, _)
                        );
                        self.error = Some(start_error(&e));
                    }
                }
                cx.emit(ServeChanged);
            }
        }
        cx.notify();
    }

    #[cfg(test)]
    pub(crate) fn http_only_for_test(
        &mut self,
        folder: PathBuf,
        port: u16,
        cx: &mut Context<Self>,
    ) {
        (self.folder, self.tftp) = (Some(folder), false);
        self.http_port
            .update(cx, |p, cx| p.set_text(&port.to_string(), cx));
    }

    /// Made-up addresses and transfers; nothing listens.
    #[cfg(test)]
    pub(crate) fn show_for_test(&mut self, on: bool, cx: &mut Context<Self>) {
        let at = |s: &str| s.parse::<IpAddr>().expect("address");
        let lan = Own {
            card: "en0".into(),
            ip: at("192.0.2.17"),
            prefix: 24,
        };
        let v6 = Own {
            ip: at("2001:db8::17"),
            prefix: 64,
            ..lan.clone()
        };
        self._look = None;
        self.found(vec![lan.clone(), v6], cx);
        (self.place, self.uploads) = (lan.clone(), true);
        self.folder = Some("/Users/me/firmware/switches".into());
        if !on {
            return;
        }
        self.starting = true;
        self.handle(
            Event::Listening(vec![
                (Proto::Tftp, SocketAddr::new(lan.ip, 69)),
                (Proto::Http, SocketAddr::new(lan.ip, 8080)),
            ]),
            cx,
        );
        let mb = 1 << 20;
        for (id, proto, client, name, upload, done, total, state) in [
            (
                1,
                Proto::Tftp,
                "192.0.2.31",
                "c2960-lanbasek9.bin",
                false,
                38 * mb,
                Some(38 * mb),
                State::Done,
            ),
            (
                2,
                Proto::Tftp,
                "192.0.2.31",
                "sw-31.cfg",
                true,
                4711,
                None,
                State::Done,
            ),
            (
                3,
                Proto::Http,
                "192.0.2.40",
                "nxos.9.3.13.bin",
                false,
                812 * mb,
                Some(1900 * mb),
                State::Running,
            ),
            (
                4,
                Proto::Tftp,
                "192.0.2.77",
                "../../etc/passwd",
                false,
                0,
                None,
                State::Failed(Refusal::BadName),
            ),
        ] {
            self.handle(
                Event::Transfer(Transfer {
                    id,
                    proto,
                    client: at(client),
                    name: name.into(),
                    upload,
                    done,
                    total,
                    state,
                }),
                cx,
            );
        }
        self.handle(Event::Quiet(12), cx);
    }

    fn form(&self, cx: &mut Context<Self>) -> gpui::Div {
        let mut d = form_card().child(form_row(
            tr!(ctx = "network tools form", "Folder"),
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .min_w_0()
                        .max_w_full()
                        .truncate()
                        .font_family(theme::MONO_FONT)
                        .text_color(c(if self.folder.is_some() {
                            color::TEXT
                        } else {
                            color::TEXT_TERTIARY
                        }))
                        .child(match &self.folder {
                            Some(f) => f.display().to_string(),
                            None => tr!("no folder yet").to_string(),
                        }),
                )
                .child(
                    Workspace::button(
                        "srv-folder",
                        "folder",
                        tr!(ctx = "network tools", "Choose\u{2026}"),
                        false,
                    )
                    .on_click(cx.listener(|v, _, _, cx| v.choose_folder(cx))),
                )
                .into_any_element(),
        ));
        let mut places = div().flex().flex_wrap().gap_2();
        for (i, p) in self.places.iter().enumerate() {
            let text = match p.ip.is_loopback() {
                true => tr!("This computer only").to_string(),
                false => format!("{} \u{00b7} {}", p.ip, p.card),
            };
            let this = p.clone();
            places = places.child(chip(("srv-place", i), *p == self.place, text).on_click(
                cx.listener(move |v, _, _, cx| {
                    v.place = this.clone();
                    v.error = None;
                    cx.notify();
                }),
            ));
        }
        d = d.child(form_row(
            tr!(ctx = "network tools form", "Address"),
            places.into_any_element(),
        ));
        if !self.place.ip.is_loopback() {
            d = d.child(form_row(
                "",
                div()
                    .debug_selector(|| "srv-warn".into())
                    .min_w_0()
                    .text_color(c(color::WARN))
                    .child(if self.tftp && self.uploads {
                        tr!(
                            "Everybody who reaches {ip} can read this folder and put files into it: TFTP and HTTP have no sign-in and no encryption.",
                            ip = self.place.ip
                        )
                    } else {
                        tr!(
                            "Everybody who reaches {ip} can read this folder: TFTP and HTTP have no sign-in and no encryption.",
                            ip = self.place.ip
                        )
                    })
                    .into_any_element(),
            ));
        }
        // Two of them from one place: "port" is no text to copy (two would have the same id).
        let server = |box_: gpui::Stateful<gpui::Div>, port: &Entity<TextInput>| {
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(box_)
                .child(
                    div()
                        .text_size(px(size::UI_SECONDARY))
                        .text_color(c(color::TEXT_TERTIARY))
                        .child(tr!(ctx = "network tools form", "port")),
                )
                .child(div().w(px(72.0)).flex_none().child(port.clone()))
        };
        // l10n: not-ui protocol names
        let tftp = check_box("srv-tftp", self.tftp, "TFTP").on_click(cx.listener(|v, _, _, cx| {
            v.tftp = !v.tftp;
            cx.notify();
        }));
        // l10n: not-ui protocol names
        let http = check_box("srv-http", self.http, "HTTP").on_click(cx.listener(|v, _, _, cx| {
            v.http = !v.http;
            cx.notify();
        }));
        d = d.child(form_row(
            tr!(ctx = "network tools form", "Servers"),
            div()
                .flex()
                .flex_wrap()
                .gap_x_6()
                .gap_y_2()
                .child(server(tftp, &self.tftp_port))
                .child(server(http, &self.http_port))
                .into_any_element(),
        ));
        if self.tftp {
            let uploads = check_box(
                "srv-uploads",
                self.uploads,
                tr!("Devices may also send files here (TFTP)"),
            )
            .on_click(cx.listener(|v, _, _, cx| {
                v.uploads = !v.uploads;
                v.overwrite = false;
                cx.notify();
            }));
            let mut up = div().flex().flex_col().gap_1().child(uploads);
            if self.uploads {
                up = up
                    .child(
                        check_box(
                            "srv-overwrite",
                            self.overwrite,
                            tr!("They may replace files that are there"),
                        )
                        .on_click(cx.listener(|v, _, _, cx| {
                            v.overwrite = !v.overwrite;
                            cx.notify();
                        })),
                    )
                    .child(caption(upload_limit()));
            }
            d = d.child(form_row("", up.into_any_element()));
        }
        let mut after = div().flex().flex_wrap().gap_2();
        for (i, a) in After::ALL.into_iter().enumerate() {
            after = after.child(chip(("srv-after", i), a == self.after, a.label()).on_click(
                cx.listener(move |v, _, _, cx| {
                    v.after = a;
                    cx.notify();
                }),
            ));
        }
        d.child(form_row(
            tr!(ctx = "network tools form", "Allowed clients"),
            self.clients.clone().into_any_element(),
        ))
        .child(form_row(
            tr!(ctx = "network tools form", "Stops after"),
            after.into_any_element(),
        ))
        .child(form_row(
            "",
            caption(tr!("Files and folders whose name starts with a dot, and links, are never handed out. Closing this tab stops the servers."))
                .into_any_element(),
        ))
    }

    /// What a device is given, to copy.
    fn listening(&self, cx: &mut Context<Self>) -> gpui::Div {
        let mut d = form_card().child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(c(color::WARN))
                .child(div().size(px(8.0)).rounded_full().bg(c(color::WARN)))
                .child(if self.open.is_empty() {
                    tr!("Starting\u{2026}")
                } else {
                    tr!("Files are being handed out")
                }),
        );
        for (proto, at) in self.open.iter().copied() {
            let copied = self.copied == Some(proto);
            d = d.child(form_row(
                proto.name(),
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .min_w_0()
                            .font_family(theme::MONO_FONT)
                            .child(address(proto, at)),
                    )
                    .child(
                        Workspace::button(
                            match proto {
                                Proto::Tftp => "srv-copy-tftp",
                                Proto::Http => "srv-copy-http",
                            },
                            if copied { "check" } else { "copy" },
                            if copied {
                                tr!(ctx = "network tools", "Copied")
                            } else {
                                tr!(ctx = "network tools", "Copy")
                            },
                            false,
                        )
                        .on_click(cx.listener(move |v, _, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(address(proto, at)));
                            v.copied = Some(proto);
                            cx.notify();
                        })),
                    )
                    .into_any_element(),
            ));
        }
        let folder = self.folder.as_ref().map(|f| f.display().to_string());
        d.child(form_row(
            tr!(ctx = "network tools form", "Folder"),
            div()
                .min_w_0()
                .max_w_full()
                .truncate()
                .font_family(theme::MONO_FONT)
                .child(folder.unwrap_or_default())
                .into_any_element(),
        ))
        .child(form_row(
            "",
            caption(match (self.tftp && self.uploads, self.overwrite) {
                (false, _) => tr!("Devices can only read."),
                (true, false) => tr!("Devices can read and send new files."),
                (true, true) => tr!("Devices can read, send files and replace files."),
            })
            .into_any_element(),
        ))
        .when(self.tftp && self.uploads, |d| {
            d.child(form_row("", caption(upload_limit()).into_any_element()))
        })
    }

    fn rows(&self) -> gpui::Div {
        let mut list = div()
            .flex()
            .flex_col()
            .rounded(px(8.0))
            .border_1()
            .border_color(c(color::SEPARATOR))
            .bg(c(color::SURFACE))
            .px_3()
            .py_2()
            .gap(px(2.0))
            .font_family(theme::MONO_FONT)
            .text_size(px(size::UI_SECONDARY));
        if self.transfers.is_empty() {
            list = list.child(
                div()
                    .font_family(theme::UI_FONT)
                    .text_color(c(color::TEXT_TERTIARY))
                    .child(tr!("No device has asked for a file yet. If one can't get through, look at this computer's firewall.")),
            );
        }
        for t in &self.transfers {
            let (col, words) = state_words(t);
            let cell = |w: f32, text: String, col: u32| {
                div()
                    .w(px(w))
                    .max_w_full()
                    .flex_none()
                    .truncate()
                    .text_color(c(col))
                    .child(text)
            };
            list = list.child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_x_3()
                    .min_h(px(18.0))
                    .child(cell(
                        66.0,
                        // An arrow alone would say nothing to a screen reader; the words follow in the last column.
                        format!(
                            "{} {}",
                            if t.upload { "\u{2191}" } else { "\u{2193}" },
                            t.proto.name()
                        ),
                        color::TEXT_TERTIARY,
                    ))
                    .child(cell(130.0, t.client.to_string(), color::TEXT))
                    .child(cell(230.0, t.name.clone(), color::TEXT))
                    .child(div().min_w_0().max_w_full().text_color(c(col)).child(words)),
            );
        }
        list.when(self.quiet > 0, |d| {
            d.child(
                div()
                    .font_family(theme::UI_FONT)
                    .text_color(c(color::TEXT_TERTIARY))
                    .child(trn!(
                        n = self.quiet,
                        one = "{n} more refused request isn't listed.",
                        other = "{n} more refused requests aren't listed."
                    )),
            )
        })
    }
}

fn upload_limit() -> String {
    tr!(
        "At most {files} received files and {size} until you stop the servers.",
        files = srv::MAX_FILES,
        size = crate::file_list::human_size(srv::MAX_BYTES)
    )
}

/// What a device or a browser is given.
fn address(proto: Proto, at: SocketAddr) -> String {
    let host = match at.ip() {
        IpAddr::V6(a) => format!("[{a}]"),
        IpAddr::V4(a) => a.to_string(),
    };
    match (proto, at.port()) {
        (Proto::Tftp, srv::TFTP_PORT) => format!("tftp://{host}/"),
        (Proto::Tftp, p) => format!("tftp://{host}:{p}/"),
        (Proto::Http, 80) => format!("http://{host}/"),
        (Proto::Http, p) => format!("http://{host}:{p}/"),
    }
}

fn state_words(t: &Transfer) -> (u32, String) {
    let size = |n: u64| crate::file_list::human_size(n);
    match &t.state {
        State::Running => (
            color::ACCENT,
            match t.total.filter(|n| *n > 0) {
                Some(all) => tr!(
                    "{percent} % of {size}",
                    percent = (u128::from(t.done) * 100 / u128::from(all)).min(100),
                    size = size(all)
                ),
                None => size(t.done),
            },
        ),
        State::Done if t.upload => (color::OK, tr!("received, {size}", size = size(t.done))),
        State::Done => (color::OK, tr!("sent, {size}", size = size(t.done))),
        State::Failed(why) => (
            match why {
                Refusal::Stopped | Refusal::Client(_) => color::TEXT_SECONDARY,
                _ => color::WARN,
            },
            refusal(why),
        ),
    }
}

fn refusal(why: &Refusal) -> String {
    match why {
        Refusal::NotFound => tr!("there is no such file").into(),
        Refusal::BadName => tr!("a name that isn't handed out").into(),
        Refusal::Denied => tr!("not a file that can be handed out").into(),
        Refusal::Outside => tr!("no answer given: not among the allowed clients").into(),
        Refusal::Busy => tr!("too many transfers at once").into(),
        Refusal::ReadOnly => tr!("sending files here is switched off").into(),
        Refusal::Exists => tr!("a file with this name is there already").into(),
        Refusal::TooBig => tr!("too big").into(),
        Refusal::Full => tr!("not enough room on this disk").into(),
        Refusal::Limit => tr!("the limit for received files is reached").into(),
        Refusal::NoAnswer => tr!("the device stopped answering").into(),
        Refusal::NoRoute if cfg!(target_os = "macos") => tr!("macOS didn't let the answer out. Allow MyXterm in System Settings > Privacy & Security > Local Network.").into(),
        Refusal::NoRoute => tr!("the answer couldn't be sent: no route, or a firewall").into(),
        Refusal::Client(said) if said.is_empty() => tr!("ended by the device").into(),
        Refusal::Client(said) => tr!("ended by the device: {text}", text = said),
        Refusal::Protocol => tr!("not a request this server knows").into(),
        Refusal::TooLong => tr!("it took too long").into(),
        Refusal::Disk => tr!("the file couldn't be read or written").into(),
        Refusal::Stopped => tr!(ctx = "network tools status", "Stopped").into(),
    }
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
        StartError::NoAddress(ip) => {
            tr!("This computer doesn't have the address {ip} any more.", ip = ip)
        }
        StartError::Other(e) => tr!("The servers couldn't start: {m}", m = e),
    }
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

impl Render for ServeView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let running = self.running();
        let button = if running {
            Workspace::button(
                "srv-stop",
                "close",
                tr!(ctx = "network tools", "Stop"),
                false,
            )
            .on_click(cx.listener(|v, _, _, cx| v.stop(cx)))
            .debug_selector(|| "serve-stop".into())
        } else {
            Workspace::button(
                "srv-start",
                "chevron-right",
                tr!(ctx = "network tools", "Start"),
                true,
            )
            .on_click(cx.listener(|v, _, _, cx| v.start(cx)))
            .debug_selector(|| "serve-start".into())
        };
        let body = if running {
            self.listening(cx)
        } else {
            self.form(cx)
        };
        let body = body
            .when_some(self.error.clone(), |d, e| {
                d.child(div().text_color(c(color::ERROR)).child(e))
            })
            .when_some(self.note.clone(), |d, n| {
                d.child(div().text_color(c(color::TEXT_SECONDARY)).child(n))
            })
            .when(self.offer_port, |d| {
                d.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .child(
                            Workspace::button(
                                "srv-other-port",
                                "",
                                tr!("Use port 6969 for TFTP"),
                                false,
                            )
                            .on_click(cx.listener(|v, _, _, cx| {
                                v.tftp_port.update(cx, |p, cx| {
                                    p.set_text(&srv::OTHER_TFTP_PORT.to_string(), cx);
                                });
                                (v.offer_port, v.error) = (false, None);
                                cx.notify();
                            })),
                        )
                        .child(caption(tr!(
                            "The device must be told the port, and not every device can be."
                        ))),
                )
            })
            .child(div().flex().justify_end().pt_1().child(button));
        let shows = running || !self.transfers.is_empty();
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(body)
            .map(|d| match shows {
                true => d.child(self.rows()),
                false => d.child(
                    div()
                        .pt_6()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap_2()
                        .text_color(c(color::TEXT_TERTIARY))
                        .child(icon("folder", 28.0, color::TEXT_TERTIARY))
                        .child(tr!("Nothing listens until you press Start.")),
                ),
            })
    }
}

#[cfg(test)]
#[path = "nettools_serve_tests.rs"]
mod tests;
