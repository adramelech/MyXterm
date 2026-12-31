//! The page of the file servers (SRV-001): hands out one folder by TFTP and HTTP, for firmware and configuration files of
//! switches and other devices. What every server's page has is in `servers_stand.rs`.

use crate::assets::icon;
use crate::nettools_view::{caption, check_box, form_card, form_row};
use crate::servers_parts::{HandsOut, Log, folder_row, folder_shown, uploads_row};
use crate::servers_stand::{
    self, ServeChanged, Served, Stand, address_row, after_row, clients_row, field, foot, headline,
    host_port, open_rows, port, port_refused, warning,
};
use crate::text_input::TextInput;
use crate::theme::{c, color, size};
use crate::workspace::Workspace;
use gpui::{Context, Entity, EventEmitter, Task, Window, div, prelude::*, px};
use myxterm_l10n::tr;
use myxterm_net_servers::{self as srv, At, Common, Event, Files, Kind, Tftp};
#[cfg(test)]
use myxterm_net_servers::{Refusal, State, Transfer};
#[cfg(test)]
use myxterm_nettools::own::Own;
#[cfg(test)]
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;

impl EventEmitter<ServeChanged> for ServeView {}

pub struct ServeView {
    pub(crate) stand: Stand,
    folder: Option<PathBuf>,
    tftp: bool,
    http: bool,
    tftp_port: Entity<TextInput>,
    http_port: Entity<TextInput>,
    uploads: bool,
    overwrite: bool,
    log: Log,
    /// The system keeps the port: another one is offered.
    offer_port: bool,
    _pick: Option<Task<()>>,
}

impl Served for ServeView {
    fn stand(&self) -> &Stand {
        &self.stand
    }

    fn stand_mut(&mut self) -> &mut Stand {
        &mut self.stand
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        self.offer_port = false;
        match self.config(cx) {
            Ok((common, files)) => {
                self.log = Log::default();
                let services = move || {
                    // Resolves the links in the paths of this person's own places: the disk, so not on the UI's thread.
                    let env = crate::rdp_shares::env(true);
                    Files { env, ..files }.services()
                };
                servers_stand::begin(self, common, services, cx);
            }
            Err(e) => self.stand.error = Some(e),
        }
        cx.notify();
    }

    fn news(&mut self, e: Event, _: &mut Context<Self>) {
        if port_refused(&e, Kind::Tftp) {
            self.offer_port = true;
        }
        self.log.news(e);
    }

    /// What a device or a browser is given.
    fn address(&self, at: &At) -> String {
        match at.kind {
            Kind::Tftp => format!("tftp://{}/", host_port(at.addr, srv::TFTP_PORT)),
            _ => format!("http://{}/", host_port(at.addr, 80)),
        }
    }
}

impl HandsOut for ServeView {
    fn folder(&mut self) -> &mut Option<PathBuf> {
        &mut self.folder
    }

    fn folder_now(&self) -> &Option<PathBuf> {
        &self.folder
    }

    fn picking(&mut self, task: Task<()>) {
        self._pick = Some(task);
    }

    fn writes(&mut self) -> (&mut bool, &mut bool) {
        (&mut self.uploads, &mut self.overwrite)
    }

    fn writes_now(&self) -> (bool, bool) {
        (self.tftp && self.uploads, self.uploads && self.overwrite)
    }
}

impl ServeView {
    pub fn new(cx: &mut Context<Self>) -> ServeView {
        let port = |p: u16, cx: &mut Context<Self>| field(&p.to_string(), &p.to_string(), 5, cx);
        ServeView {
            stand: Stand::new(cx),
            folder: None,
            tftp: true,
            http: true,
            tftp_port: port(srv::TFTP_PORT, cx),
            http_port: port(srv::HTTP_PORT, cx),
            uploads: false,
            overwrite: false,
            log: Log::default(),
            offer_port: false,
            _pick: None,
        }
    }

    /// Transfers going on.
    pub fn busy(&self) -> usize {
        self.log.busy()
    }

    fn config(&self, cx: &Context<Self>) -> Result<(Common, Files), String> {
        let folder =
            (self.folder.clone()).ok_or_else(|| tr!("Choose a folder first.").to_string())?;
        if !self.tftp && !self.http {
            return Err(tr!("Switch on TFTP, HTTP or both.").into());
        }
        let common = self.stand.common(cx)?;
        let files = Files {
            folder,
            env: Default::default(),
            tftp: match self.tftp {
                true => Some(Tftp {
                    port: port(&self.tftp_port, cx)?,
                    uploads: self.uploads,
                    overwrite: self.uploads && self.overwrite,
                }),
                false => None,
            },
            http: match self.http {
                true => Some(port(&self.http_port, cx)?),
                false => None,
            },
        };
        Ok((common, files))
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
        self.stand.found(vec![lan.clone(), v6]);
        self.stand.choose(lan.clone());
        self.uploads = true;
        self.folder = Some("/Users/me/firmware/switches".into());
        if !on {
            return;
        }
        self.stand.made_up = true;
        self.handle(
            Event::Listening(vec![
                at_port(Kind::Tftp, lan.ip, 69),
                at_port(Kind::Http, lan.ip, 8080),
            ]),
            cx,
        );
        let mb = 1 << 20;
        for (id, kind, client, name, upload, done, total, state) in [
            (
                1,
                Kind::Tftp,
                "192.0.2.31",
                "c2960-lanbasek9.bin",
                false,
                38 * mb,
                Some(38 * mb),
                State::Done,
            ),
            (
                2,
                Kind::Tftp,
                "192.0.2.31",
                "sw-31.cfg",
                true,
                4711,
                None,
                State::Done,
            ),
            (
                3,
                Kind::Http,
                "192.0.2.40",
                "nxos.9.3.13.bin",
                false,
                812 * mb,
                Some(1900 * mb),
                State::Running,
            ),
            (
                4,
                Kind::Tftp,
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
                    kind,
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

    #[cfg(test)]
    pub(crate) fn handle(&mut self, e: Event, cx: &mut Context<Self>) {
        servers_stand::handle(self, e, cx);
    }

    fn form(&self, cx: &mut Context<Self>) -> gpui::Div {
        let mut d = form_card().child(folder_row(self, cx));
        d = d.child(address_row(self, cx));
        if self.stand.on_a_network() {
            let ip = self.stand.place.ip;
            d = d.child(warning(if self.tftp && self.uploads {
                tr!(
                    "Everybody who reaches {ip} can read this folder and put files into it: TFTP and HTTP have no sign-in and no encryption.",
                    ip = ip
                )
            } else {
                tr!(
                    "Everybody who reaches {ip} can read this folder: TFTP and HTTP have no sign-in and no encryption.",
                    ip = ip
                )
            }));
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
            d = d.child(uploads_row(
                self,
                tr!("Devices may also send files here (TFTP)"),
                cx,
            ));
        }
        d.child(clients_row(self))
        .child(after_row(self, cx))
        .child(form_row(
            "",
            caption(tr!("Files and folders whose name starts with a dot, and links, are never handed out. Closing this tab stops the servers."))
                .into_any_element(),
        ))
    }

    /// What a device is given, to copy.
    fn listening(&self, cx: &mut Context<Self>) -> gpui::Div {
        let d = form_card()
            .child(headline(&self.stand, tr!("Files are being handed out")))
            .children(open_rows(self, cx));
        d.child(folder_shown(self))
    }
}

/// Made up, for tests.
#[cfg(test)]
fn at_port(kind: Kind, ip: IpAddr, port: u16) -> At {
    let via = match kind {
        Kind::Tftp => srv::Via::Udp,
        _ => srv::Via::Tcp,
    };
    let addr = SocketAddr::new(ip, port);
    At { kind, via, addr }
}

impl Render for ServeView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let running = self.stand.running();
        let body = if running {
            self.listening(cx)
        } else {
            self.form(cx)
        };
        let body = foot(self, body, cx).when(self.offer_port && !running, |d| {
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
                            (v.offer_port, v.stand.error) = (false, None);
                            cx.notify();
                        })),
                    )
                    .child(caption(tr!(
                        "The device must be told the port, and not every device can be."
                    ))),
            )
        });
        let shows = running || !self.log.is_empty();
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(body)
            .map(|d| match shows {
                true => d.child(self.log.rows()),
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
