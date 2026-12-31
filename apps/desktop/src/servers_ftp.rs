//! The page of the FTP server (SRV-103): for old devices that know nothing better. The server itself is
//! `myxterm_net_servers::ftp`.

use crate::nettools_view::{caption, check_box, form_card, form_row};
use crate::servers_parts::{
    Access, Guarded, HandsOut, Log, Whose, access_form, access_rows, folder_row, folder_shown,
    guests_row, uploads_row,
};
use crate::servers_stand::{
    self, ServeChanged, Served, Stand, address_row, after_row, clients_row, field, foot, headline,
    host_port, open_rows, port, port_refused, warning,
};
use crate::text_input::TextInput;
use crate::workspace::Workspace;
use gpui::{Context, Entity, EventEmitter, Task, Window, div, prelude::*, px};
use myxterm_l10n::tr;
use myxterm_net_servers::ftp::{self, DATA_PORTS, Ftp};
use myxterm_net_servers::share::Share;
use myxterm_net_servers::{At, Common, Event, Kind, Service};
use std::path::PathBuf;
use std::sync::Arc;

impl EventEmitter<ServeChanged> for FtpView {}

pub struct FtpView {
    pub(crate) stand: Stand,
    folder: Option<PathBuf>,
    port: Entity<TextInput>,
    access: Access,
    anonymous: bool,
    uploads: bool,
    overwrite: bool,
    log: Log,
    /// The system keeps the port: another one is offered.
    offer_port: bool,
    _pick: Option<Task<()>>,
}

impl Served for FtpView {
    fn stand(&self) -> &Stand {
        &self.stand
    }

    fn stand_mut(&mut self) -> &mut Stand {
        &mut self.stand
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        self.offer_port = false;
        let ready = self
            .wanted(cx)
            .and_then(|w| Ok((w, self.access.open(Whose::TheFirst, cx)?)));
        match ready {
            Ok(((common, folder, port), gate)) => {
                self.log = Log::default();
                let (uploads, overwrite) = (self.uploads, self.uploads && self.overwrite);
                let anonymous = self.anonymous;
                let services = move || {
                    // Waits for the disk: on the servers' own thread.
                    let env = crate::rdp_shares::env(true);
                    let ftp = Ftp {
                        port,
                        share: Arc::new(Share::open(&folder, &env, uploads, overwrite)?),
                        gate,
                        anonymous,
                    };
                    Ok(vec![Box::new(ftp) as Box<dyn Service>])
                };
                servers_stand::begin(self, common, services, cx);
            }
            Err(e) => self.stand.error = Some(e),
        }
        cx.notify();
    }

    fn news(&mut self, e: Event, cx: &mut Context<Self>) {
        if port_refused(&e, Kind::Ftp) {
            self.offer_port = true;
        }
        match e {
            Event::Ended(_) => self.access.close(cx),
            e => self.log.news(e),
        }
    }

    fn address(&self, at: &At) -> String {
        format!("ftp://{}/", host_port(at.addr, ftp::PORT))
    }
}

impl HandsOut for FtpView {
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
        (self.uploads, self.uploads && self.overwrite)
    }
}

impl Guarded for FtpView {
    fn access(&self) -> &Access {
        &self.access
    }

    fn access_mut(&mut self) -> &mut Access {
        &mut self.access
    }

    fn opens_a_shell(&self) -> bool {
        false
    }
}

impl FtpView {
    pub fn new(cx: &mut Context<Self>) -> FtpView {
        let usual = ftp::PORT.to_string();
        FtpView {
            stand: Stand::new(cx),
            folder: None,
            port: field(&usual, &usual, 5, cx),
            access: Access::new(cx),
            anonymous: false,
            uploads: false,
            overwrite: false,
            log: Log::default(),
            offer_port: false,
            _pick: None,
        }
    }

    pub fn busy(&self) -> usize {
        self.log.busy()
    }

    fn wanted(&self, cx: &Context<Self>) -> Result<(Common, PathBuf, u16), String> {
        let folder =
            (self.folder.clone()).ok_or_else(|| tr!("Choose a folder first.").to_string())?;
        Ok((self.stand.common(cx)?, folder, port(&self.port, cx)?))
    }

    /// Said before Start and while it runs.
    fn open_text(&self) -> String {
        match (self.anonymous, self.uploads) {
            (true, true) => tr!("Everybody who reaches this address can read this folder and put files into it."),
            (true, false) => tr!("Everybody who reaches this address can read this folder."),
            (false, _) => tr!("Nothing is encrypted: whoever is on the way can read the password and the files. Use the SSH server if the device can."),
        }
        .into()
    }

    fn form(&self, cx: &mut Context<Self>) -> gpui::Div {
        let anonymous = check_box(
            "srv-anonymous",
            self.anonymous,
            tr!("Devices without a sign-in may come in, too (anonymous)"),
        )
        .on_click(cx.listener(|v, _, _, cx| {
            v.anonymous = !v.anonymous;
            cx.notify();
        }));
        let ports = tr!(
            "Data goes over another port, {first} to {last}, or to one that the device names. A firewall must let both through.",
            first = DATA_PORTS.start(),
            last = DATA_PORTS.end()
        );
        form_card()
            .child(folder_row(self, cx))
            .child(address_row(self, cx))
            .when(self.stand.on_a_network(), |d| {
                d.child(warning(self.open_text()))
            })
            .child(form_row(
                tr!(ctx = "network tools form", "Port"),
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(div().w(px(72.0)).child(self.port.clone()))
                    .child(caption(ports))
                    .into_any_element(),
            ))
            .child(access_form(self, cx))
            .child(form_row("", anonymous.into_any_element()))
            .child(uploads_row(self, tr!("Devices may also send files here"), cx))
            .child(clients_row(self))
            .child(after_row(self, cx))
            .child(form_row(
                "",
                caption(tr!("The password belongs to the first computer that signs in with it. Files and folders whose name starts with a dot, and links, are never handed out."))
                    .into_any_element(),
            ))
    }

    fn listening(&self, cx: &mut Context<Self>) -> gpui::Div {
        form_card()
            .child(headline(&self.stand, tr!("Files are being handed out")))
            .children(open_rows(self, cx))
            .children(access_rows(self, cx))
            .child(warning(self.open_text()))
            .child(folder_shown(self))
            .child(guests_row(self, cx))
    }
}

impl Render for FtpView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let running = self.stand.running();
        let body = match running {
            true => self.listening(cx),
            false => self.form(cx),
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
                            tr!("Use port 2121 for FTP"),
                            false,
                        )
                        .on_click(cx.listener(|v, _, _, cx| {
                            let other = ftp::OTHER_PORT.to_string();
                            v.port.update(cx, |p, cx| p.set_text(&other, cx));
                            (v.offer_port, v.stand.error) = (false, None);
                            cx.notify();
                        })),
                    )
                    .child(caption(tr!(
                        "The device must be told the port, and not every device can be."
                    ))),
            )
        });
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(body)
            .when(running || !self.log.is_empty(), |d| {
                d.child(self.log.rows())
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;
    use myxterm_net_servers::{End, StartError};

    /// SRV-103: off, for this computer only, with a password, read-only, with an end.
    #[gpui::test]
    fn the_first_settings_are_the_careful_ones(cx: &mut TestAppContext) {
        let (v, cx) = cx.add_window_view(|_, cx| FtpView::new(cx));
        cx.simulate_resize(gpui::size(px(900.0), px(1000.0)));
        v.update(cx, |v, cx| {
            assert!(!v.stand.running() && !v.anonymous && !v.uploads);
            assert!(v.wanted(cx).is_err(), "no folder is chosen for anybody");
            v.folder = Some("/some/folder".into());
            let (c, _, port) = v.wanted(cx).expect("wanted");
            assert!(c.ip.is_loopback() && c.stop_after.is_some());
            assert_eq!(port, 21);
            let kept = StartError::PortReserved(Kind::Ftp, 21);
            servers_stand::handle(v, Event::Ended(End::Failed(kept)), cx);
            assert!(v.offer_port && v.stand.error.is_some());
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("srv-warn").is_none());
        v.update(cx, |v, cx| {
            v.stand.choose(myxterm_nettools::own::Own {
                card: "eth0".into(),
                ip: "192.0.2.5".parse().expect("address"),
                prefix: 24,
            });
            cx.notify();
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("srv-warn").is_some(), "it is said");
    }
}
