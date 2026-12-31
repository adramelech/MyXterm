//! The page of the SSH server (SRV-101): hands out one folder by SFTP and scp, and with its second switch, off at every
//! start, a shell of this computer. The server itself is `myxterm-net-servers-ssh`.

use crate::nettools_view::{caption, check_box, form_card, form_row};
use crate::servers_parts::{
    Access, Guarded, HandsOut, Log, Whose, access_form, access_rows, folder_row, folder_shown,
    guests_row, uploads_row,
};
use crate::servers_stand::{
    self, Question, ServeChanged, Served, Stand, address_row, after_row, clients_row, field, foot,
    headline, host_port, open_rows, port,
};
use crate::servers_telnet::{IDLE, idle_row, program, tell_of};
use crate::text_input::TextInput;
use crate::theme::{self, c, color};
use crate::workspace::Workspace;
use gpui::{ClipboardItem, Context, Entity, EventEmitter, Task, Window, div, prelude::*, px};
use myxterm_l10n::tr;
use myxterm_net_servers::login::{Gate, USER};
use myxterm_net_servers::share::Share;
use myxterm_net_servers::{At, Common, End, Env, Event, Service, Services, StartError};
use myxterm_net_servers_shell::LocalShell;
use myxterm_net_servers_ssh::{ClientKey, HostKey, Shell, Ssh};
use myxterm_vault::{Secret, SecretStore};
use std::collections::HashSet;
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

pub(crate) const PORT: u16 = 2222;
/// The keychain items of the server's key, and of the RSA one for old devices.
const KEY_ID: &str = "server-host-key";
const OLD_KEY_ID: &str = "server-host-key-rsa";

impl EventEmitter<ServeChanged> for SshView {}

pub struct SshView {
    pub(crate) stand: Stand,
    folder: Option<PathBuf>,
    /// Whoever signs in controls this computer. Never kept from one run to the next.
    shell: bool,
    /// Beside the shell, the folder, too.
    files: bool,
    /// Minutes without a key.
    idle: u32,
    /// Who was in during this run.
    seen: HashSet<IpAddr>,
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
    /// Old devices see this one.
    rsa: Option<HostKey>,
    /// For the next runs, too.
    kept: bool,
}

/// What Start was pressed with.
struct Wanted {
    folder: Option<PathBuf>,
    /// How long it may be without a key.
    shell: Option<Duration>,
    port: u16,
    uploads: bool,
    overwrite: bool,
    old: bool,
    new_key: bool,
    key: Option<ClientKey>,
}

impl Host {
    /// A line for each key.
    fn known_hosts(&self, at: std::net::SocketAddr) -> Option<String> {
        let lines = std::iter::once(&self.key).chain(&self.rsa);
        let lines: std::io::Result<Vec<_>> = lines.map(|k| k.known_hosts(at)).collect();
        lines.ok().map(|l| l.join("\n"))
    }
}

/// The server's keys out of the keychain, or new ones that go there. A keychain that doesn't answer gives a key for
/// this run only, and the page says so: never a file, never silently (ADR-0008). `old`: the RSA key for old devices, too.
/// Blocks.
fn host_key(store: Option<&dyn SecretStore>, fresh: bool, old: bool) -> std::io::Result<Host> {
    let (key, kept) = one_key(store, KEY_ID, fresh, false)?;
    let rsa = match old {
        true => Some(one_key(store, OLD_KEY_ID, fresh, true)?),
        false => {
            // Not needed now, and made anew when it is.
            if let Some(s) = store.filter(|_| fresh) {
                let _ = s.delete(OLD_KEY_ID);
            }
            None
        }
    };
    let kept = kept && rsa.as_ref().is_none_or(|(_, kept)| *kept);
    let rsa = rsa.map(|(key, _)| key);
    Ok(Host { key, rsa, kept })
}

/// One of them, and whether it stays. An error at reading is no "there is none": the person may have refused once, and
/// the key that clients know must not be written over for that (code review R1, C-S4).
fn one_key(
    store: Option<&dyn SecretStore>,
    id: &str,
    fresh: bool,
    rsa: bool,
) -> std::io::Result<(HostKey, bool)> {
    let mut writes = true;
    if let Some(s) = store.filter(|_| !fresh) {
        match s.get(id) {
            Ok(there) => {
                if let Some(key) = there.and_then(|s| HostKey::from_bytes(s.expose(), rsa)) {
                    return Ok((key, true));
                }
            }
            Err(_) => writes = false,
        }
    }
    let key = if rsa {
        HostKey::made_rsa()?
    } else {
        HostKey::made()?
    };
    let bytes = key.bytes()?;
    let kept = store
        .filter(|_| writes)
        .is_some_and(|s| s.set(id, &Secret::from_slice(&bytes)).is_ok());
    Ok((key, kept))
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
        let open = |f| Share::open(f, &env, self.uploads, self.overwrite);
        let share = self.folder.as_deref().map(open).transpose()?;
        let shell = match self.shell {
            Some(idle) => Some(Shell {
                shells: LocalShell::new(program()?)?,
                idle,
            }),
            None => None,
        };
        let host = host_key(store().as_deref(), self.new_key, self.old).map_err(other)?;
        let ssh = Ssh {
            port: self.port,
            share: share.map(Arc::new),
            shell,
            gate,
            key: self.key,
            host: host.key.clone(),
            old: host.rsa.clone(),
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
            .and_then(|(c, w)| Ok((c, w, self.access.open(self.whose(), cx)?)));
        match ready {
            Ok((common, wanted, gate)) => {
                self.log = Log::default();
                self.seen.clear();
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

    fn news(&mut self, e: Event, cx: &mut Context<Self>) {
        match e {
            Event::Listening(_) => self.new_key = false,
            Event::Ended(how) => {
                self.access.close(cx);
                // After an error the person corrects something and starts again. After a run the shell is off.
                self.shell &= matches!(how, End::Failed(_));
            }
            Event::Guest(g) if self.shell => {
                tell_of(&g, &mut self.seen, cx);
                cx.emit(ServeChanged);
            }
            e => self.log.news(e),
        }
    }

    const ONLY_HERE: bool = true;

    fn address(&self, at: &At) -> String {
        match self.hands_out() {
            true => format!("sftp://{USER}@{}/", host_port(at.addr, 22)),
            false => shell_line(at),
        }
    }

    fn question(&self) -> Option<Question> {
        self.shell.then(|| Question {
            text: what_a_shell_is(),
            yes: tr!(safety, "Start a shell for others"),
            always: true,
        })
    }
}

fn what_a_shell_is() -> &'static str {
    tr!(
        safety,
        "Whoever signs in can do everything on this computer that you can do."
    )
}

/// What to type for a shell.
fn shell_line(at: &At) -> String {
    match at.addr.port() {
        22 => format!("ssh {USER}@{}", at.addr.ip()),
        p => format!("ssh -p {p} {USER}@{}", at.addr.ip()),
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
            shell: false,
            files: true,
            idle: IDLE,
            seen: HashSet::new(),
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

    /// Whether the folder is handed out: without the shell, always.
    fn hands_out(&self) -> bool {
        self.files || !self.shell
    }

    fn whose(&self) -> Whose {
        match self.shell {
            true => Whose::AnybodyToAShell,
            false => Whose::Anybody,
        }
    }

    /// Who is signed in and could have a shell. `None`: nobody can.
    pub fn guests_in_control(&self) -> Option<usize> {
        (self.shell && !self.stand.open.is_empty()).then(|| self.stand.present().len())
    }

    fn wanted(&self, cx: &Context<Self>) -> Result<(Common, Wanted), String> {
        let folder = match (self.hands_out(), &self.folder) {
            (false, _) => None,
            (true, Some(f)) => Some(f.clone()),
            (true, None) => return Err(tr!("Choose a folder first.").to_string()),
        };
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
            shell: (self.shell).then(|| Duration::from_secs(u64::from(self.idle) * 60)),
            port: port(&self.port, cx)?,
            uploads: self.uploads,
            overwrite: self.uploads && self.overwrite,
            old: self.old,
            new_key: self.new_key,
            key,
        };
        Ok((self.stand.common(cx)?, wanted))
    }

    #[cfg(all(test, target_os = "macos"))] // the picture tests
    pub(crate) fn shell_for_test(&mut self) {
        self.shell = true;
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
        self.access.open(Whose::Anybody, cx).expect("password");
        let host = host_key(None, false, false).expect("key");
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
        // The App Store edition has no shell on this computer, so none for others.
        let shell = (!crate::edition::STORE).then(|| {
            check_box(
                "srv-shell",
                self.shell,
                tr!(safety, "Also a shell on this computer"),
            )
            .on_click(cx.listener(|v, _, _, cx| {
                v.shell = !v.shell;
                cx.notify();
            }))
        });
        let files = self.shell.then(|| {
            check_box("srv-files", self.files, tr!("Hand out a folder, too")).on_click(cx.listener(
                |v, _, _, cx| {
                    v.files = !v.files;
                    cx.notify();
                },
            ))
        });
        form_card()
            .children(shell.map(|s| form_row("", s.into_any_element())))
            .when(self.shell, |d| d.child(servers_stand::warning(what_a_shell_is().into())))
            .children(files.map(|f| form_row("", f.into_any_element())))
            .when(self.hands_out(), |d| d.child(folder_row(self, cx)))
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
            .when(self.hands_out(), |d| {
                d.child(uploads_row(
                    self,
                    tr!("Devices may also send files here"),
                    cx,
                ))
            })
            .when(self.shell, |d| {
                d.child(idle_row(self.idle, |v: &mut Self| &mut v.idle, cx))
            })
            .child(form_row("", old.into_any_element()))
            .child(clients_row(self))
            .child(after_row(self, cx))
            .child(form_row(
                "",
                caption(match self.shell {
                    false => tr!("Only files: no shell, no commands and no tunnels. Files and folders whose name starts with a dot, and links, are never handed out."),
                    true => tr!("Two shells at once, one for each address. Programs that were started in a shell end with its connection."),
                })
                .into_any_element(),
            ))
    }

    fn listening(&self, cx: &mut Context<Self>) -> gpui::Div {
        let mut d = form_card()
            .child(headline(
                &self.stand,
                match self.shell {
                    true => tr!(safety, "This computer can be controlled from elsewhere"),
                    false => tr!("Files are being handed out"),
                },
            ))
            .when(self.shell, |d| {
                d.child(servers_stand::warning(what_a_shell_is().into()))
            })
            .children(open_rows(self, cx))
            .children(
                (self.stand.open.first())
                    .filter(|_| self.shell && self.files)
                    .map(|at| {
                        form_row(
                            tr!(ctx = "network tools form", "Shell"),
                            div()
                                .font_family(theme::MONO_FONT)
                                .child(shell_line(at))
                                .into_any_element(),
                        )
                    }),
            )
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
                if let Some(lines) = v.host.get().and_then(|h| h.known_hosts(addr)) {
                    cx.write_to_clipboard(ClipboardItem::new_string(lines));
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
                        .child(host.key.fingerprint())
                        .children(host.rsa.as_ref().map(|k| {
                            // l10n: not-ui a kind of key and its fingerprint
                            div().child(format!("RSA {}", k.fingerprint()))
                        })),
                )
                .child(div().child(line))
                .child(caption(match host.kept {
                    true => tr!("Clients show this at their first sign-in. It stays the same at the next start."),
                    false => tr!("Clients show this at their first sign-in. It is for this run only: the keychain doesn't keep the key."),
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
        d.when(self.hands_out(), |d| d.child(folder_shown(self)))
            .child(guests_row(self, cx))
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
