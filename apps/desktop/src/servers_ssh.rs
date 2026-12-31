//! The page of the SSH server (SRV-101): hands out one folder by SFTP and scp, and nothing else. The server itself is
//! `myxterm-net-servers-ssh`.

use crate::nettools_view::{caption, check_box, form_card, form_row};
use crate::servers_parts::{
    Access, Guarded, HandsOut, Log, access_form, access_rows, folder_row, folder_shown, guests_row,
    uploads_row,
};
use crate::servers_stand::{
    self, ServeChanged, Served, Stand, address_row, after_row, clients_row, field, foot, headline,
    host_port, open_rows, port,
};
use crate::text_input::TextInput;
use crate::theme::{self, c, color};
use crate::workspace::Workspace;
use gpui::{ClipboardItem, Context, Entity, EventEmitter, Task, Window, div, prelude::*, px};
use myxterm_l10n::tr;
use myxterm_net_servers::login::{Gate, USER};
use myxterm_net_servers::share::Share;
use myxterm_net_servers::{At, Common, Env, Event, Service, Services, StartError};
use myxterm_net_servers_ssh::{ClientKey, HostKey, Ssh};
use myxterm_vault::{Secret, SecretStore};
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

pub(crate) const PORT: u16 = 2222;
/// The keychain item of the server's key.
const KEY_ID: &str = "server-host-key";

impl EventEmitter<ServeChanged> for SshView {}

pub struct SshView {
    pub(crate) stand: Stand,
    folder: Option<PathBuf>,
    port: Entity<TextInput>,
    access: Access,
    /// The public key of a client that needs no password.
    key: Entity<TextInput>,
    uploads: bool,
    overwrite: bool,
    old: bool,
    /// The kept key goes at the next start.
    new_key: bool,
    host: Arc<OnceLock<Host>>,
    line_copied: bool,
    log: Log,
    _pick: Option<Task<()>>,
}

/// What the page says about the key that the server proves itself with.
struct Host {
    key: HostKey,
    /// For the next runs, too.
    kept: bool,
}

/// What Start was pressed with.
struct Wanted {
    folder: PathBuf,
    port: u16,
    uploads: bool,
    overwrite: bool,
    old: bool,
    new_key: bool,
    key: Option<ClientKey>,
}

/// The server's key out of the keychain, or a new one that goes there. A keychain that doesn't answer gives a key for
/// this run only, and the page says so: never a file, never silently (ADR-0008). Blocks.
fn host_key(store: Option<&dyn SecretStore>, fresh: bool) -> std::io::Result<Host> {
    let old = store
        .filter(|_| !fresh)
        .and_then(|s| s.get(KEY_ID).ok().flatten())
        .and_then(|s| HostKey::from_text(std::str::from_utf8(s.expose()).ok()?));
    if let Some(key) = old {
        return Ok(Host { key, kept: true });
    }
    let key = HostKey::made()?;
    let text = key.text()?;
    let kept = store.is_some_and(|s| s.set(KEY_ID, &Secret::from_slice(text.as_bytes())).is_ok());
    Ok(Host { key, kept })
}

/// A portable program leaves nothing on the computer it runs on.
fn store() -> Option<Box<dyn SecretStore>> {
    (!myxterm_paths::is_portable()).then(crate::sync_disk::secrets)
}

impl Wanted {
    /// Waits for the disk and the keychain: on the servers' own thread.
    fn services(self, gate: Arc<Gate>, page: &OnceLock<Host>) -> Result<Services, StartError> {
        let other = |e: std::io::Error| StartError::Other(e.to_string());
        let env: Env = crate::rdp_shares::env(true);
        let share = Share::open(&self.folder, &env, self.uploads, self.overwrite)?;
        let host = host_key(store().as_deref(), self.new_key).map_err(other)?;
        let ssh = Ssh {
            port: self.port,
            share: Arc::new(share),
            gate,
            key: self.key,
            host: host.key.clone(),
            old: self
                .old
                .then(HostKey::made_rsa)
                .transpose()
                .map_err(other)?,
        };
        let _ = page.set(host);
        Ok(vec![Box::new(ssh) as Box<dyn Service>])
    }
}

impl Served for SshView {
    fn stand(&self) -> &Stand {
        &self.stand
    }

    fn stand_mut(&mut self) -> &mut Stand {
        &mut self.stand
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        let ready = self
            .wanted(cx)
            .and_then(|(c, w)| Ok((c, w, self.access.open(false, cx)?)));
        match ready {
            Ok((common, wanted, gate)) => {
                self.log = Log::default();
                self.line_copied = false;
                self.host = Arc::default();
                let page = Arc::clone(&self.host);
                let services = move || wanted.services(gate, &page);
                servers_stand::begin(self, common, services, cx);
            }
            Err(e) => self.stand.error = Some(e),
        }
        cx.notify();
    }

    fn news(&mut self, e: Event, _: &mut Context<Self>) {
        match e {
            Event::Listening(_) => self.new_key = false,
            Event::Ended(_) => self.access.close(),
            e => self.log.news(e),
        }
    }

    const ONLY_HERE: bool = true;

    fn address(at: &At) -> String {
        format!("sftp://{USER}@{}/", host_port(at.addr, 22))
    }
}

impl HandsOut for SshView {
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

impl Guarded for SshView {
    fn access(&self) -> &Access {
        &self.access
    }

    fn access_mut(&mut self) -> &mut Access {
        &mut self.access
    }
}

impl SshView {
    pub fn new(cx: &mut Context<Self>) -> SshView {
        SshView {
            stand: Stand::new(cx),
            folder: None,
            port: field(&PORT.to_string(), &PORT.to_string(), 5, cx),
            access: Access::new(cx),
            key: field(
                tr!("empty, or one line that starts with ssh-"),
                "",
                4000,
                cx,
            ),
            uploads: false,
            overwrite: false,
            old: false,
            new_key: false,
            host: Arc::default(),
            line_copied: false,
            log: Log::default(),
            _pick: None,
        }
    }

    pub fn busy(&self) -> usize {
        self.log.busy()
    }

    fn wanted(&self, cx: &Context<Self>) -> Result<(Common, Wanted), String> {
        let folder =
            (self.folder.clone()).ok_or_else(|| tr!("Choose a folder first.").to_string())?;
        let key = self.key.read(cx).text();
        let key = match key.trim() {
            "" => None,
            k => Some(ClientKey::parse(k).ok_or_else(|| {
                tr!("That isn't a public key. Paste the one line of a file whose name ends with .pub.")
                    .to_string()
            })?),
        };
        let wanted = Wanted {
            folder,
            port: port(&self.port, cx)?,
            uploads: self.uploads,
            overwrite: self.uploads && self.overwrite,
            old: self.old,
            new_key: self.new_key,
            key,
        };
        Ok((self.stand.common(cx)?, wanted))
    }

    /// Made up; nothing listens.
    #[cfg(test)]
    pub(crate) fn show_for_test(&mut self, on: bool, cx: &mut Context<Self>) {
        self.folder = Some("/Users/me/firmware/switches".into());
        self.uploads = true;
        if !on {
            return;
        }
        let ip = std::net::Ipv4Addr::LOCALHOST.into();
        self.stand.made_up = true;
        self.access.open(false, cx).expect("password");
        let host = host_key(None, false).expect("key");
        assert!(self.host.set(host).is_ok());
        let kind = myxterm_net_servers::Kind::Ssh;
        self.stand.made_up_guests = vec![myxterm_net_servers::Present {
            id: 1,
            kind,
            ip,
            since: Default::default(),
            idle: Default::default(),
        }];
        let at = At {
            kind,
            via: myxterm_net_servers::Via::Tcp,
            addr: std::net::SocketAddr::new(ip, PORT),
        };
        servers_stand::handle(self, Event::Listening(vec![at]), cx);
        let t = myxterm_net_servers::Transfer {
            id: 1,
            kind,
            client: ip,
            name: "/fgt-backup.conf".into(),
            upload: true,
            done: 48_213,
            total: Some(48_213),
            state: myxterm_net_servers::State::Done,
        };
        servers_stand::handle(self, Event::Transfer(t), cx);
    }

    fn form(&self, cx: &mut Context<Self>) -> gpui::Div {
        let old = div()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                check_box(
                    "srv-old",
                    self.old,
                    tr!("Also weak algorithms, for old devices (SHA-1, CBC)"),
                )
                .on_click(cx.listener(|v, _, _, cx| {
                    v.old = !v.old;
                    cx.notify();
                })),
            )
            .child(
                check_box(
                    "srv-new-key",
                    self.new_key,
                    tr!("Make a new server key. Clients that know the old one will warn."),
                )
                .on_click(cx.listener(|v, _, _, cx| {
                    v.new_key = !v.new_key;
                    cx.notify();
                })),
            );
        form_card()
            .child(folder_row(self, cx))
            .child(address_row(self, cx))
            .child(form_row(
                tr!(ctx = "network tools form", "Port"),
                div()
                    .w(px(72.0))
                    .child(self.port.clone())
                    .into_any_element(),
            ))
            .child(access_form(self, cx))
            .child(form_row(
                tr!(ctx = "network tools form", "Public key"),
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(self.key.clone())
                    .child(caption(tr!("Whoever has the private key to it needs no password.")))
                    .into_any_element(),
            ))
            .child(uploads_row(
                self,
                tr!("Devices may also send files here"),
                cx,
            ))
            .child(form_row("", old.into_any_element()))
            .child(clients_row(self))
            .child(after_row(self, cx))
            .child(form_row(
                "",
                caption(tr!("Only files: no shell, no commands and no tunnels. Files and folders whose name starts with a dot, and links, are never handed out."))
                    .into_any_element(),
            ))
    }

    fn listening(&self, cx: &mut Context<Self>) -> gpui::Div {
        let mut d = form_card()
            .child(headline(&self.stand, tr!("Files are being handed out")))
            .children(open_rows(self, cx))
            .children(access_rows(self, cx));
        if let (Some(host), Some(at)) = (self.host.get(), self.stand.open.first()) {
            let addr = at.addr;
            let copied = self.line_copied;
            let line = Workspace::button(
                "srv-known-hosts",
                if copied { "check" } else { "copy" },
                if copied {
                    tr!(ctx = "network tools", "Copied")
                } else {
                    tr!("Copy the line for known_hosts")
                },
                false,
            )
            .on_click(cx.listener(move |v, _, _, cx| {
                if let Some(Ok(line)) = v.host.get().map(|h| h.key.known_hosts(addr)) {
                    cx.write_to_clipboard(ClipboardItem::new_string(line));
                    v.line_copied = true;
                    cx.notify();
                }
            }));
            let words = div()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .debug_selector(|| "srv-fingerprint".into())
                        .min_w_0()
                        .font_family(theme::MONO_FONT)
                        .child(host.key.fingerprint()),
                )
                .child(div().child(line))
                .child(caption(match host.kept {
                    true => tr!("Clients show this at their first sign-in. It stays the same at the next start."),
                    false => tr!("Clients show this at their first sign-in. It is for this run only: there is no keychain to keep the key in."),
                }));
            d = d.child(form_row(
                tr!(ctx = "network tools form", "Server key"),
                words.into_any_element(),
            ));
        }
        if self.old {
            d = d.child(servers_stand::warning(
                tr!("Weak algorithms are on, for old devices.").into(),
            ));
        }
        d.child(folder_shown(self)).child(guests_row(self, cx))
    }
}

impl Render for SshView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let running = self.stand.running();
        let body = match running {
            true => self.listening(cx),
            false => self.form(cx),
        };
        let body = foot(self, body, cx);
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(body)
            .when(running || !self.log.is_empty(), |d| {
                d.child(self.log.rows())
            })
            .text_color(c(color::TEXT))
    }
}

#[cfg(test)]
#[path = "servers_ssh_tests.rs"]
mod tests;
