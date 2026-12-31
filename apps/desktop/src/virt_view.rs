//! "Virtual machines…" (VIRT-001): the machines and containers of a Proxmox VE server, over its HTTPS API with an API
//! token. What is asked, how the answer is read and when nothing is sent is `crates/virt`'s.
//!
//! The token's secret is in the OS keychain through the vault, for this one host only, and is read for each request
//! anew: this sheet keeps none. The certificate is the system's to trust, or the one the user trusted here for exactly
//! this host and port; another one stops, before the token is sent. Nothing connects before "Connect" is pressed, and a
//! machine is started, shut down or stopped only after a question that names it and its node.

use super::list_sheet::{Cell, Kept, Known, Line, ListSheet, Press, Question, Source, beside};
use super::*;
use crate::auth_card::TYPE_AHEAD_GRACE;
use crate::secure_input::SecureInput;
use crate::text_input::TextInput;
use crate::vnc_console::Screen;
use myxterm_tlstrust::pins::PinStore;
use myxterm_vault::api_tokens::ApiTokens;
use myxterm_vault::credentials::{Credential, Kind as SecretKind};
use myxterm_vault::{CredentialStore, Secret};
use myxterm_virt::{
    self as virt, Act, At, CertInfo, CertPin, Client, Done, Form as Shape, Guest, GuestId,
    Inventory, PIN_SCOPE, PROXMOX_PORT, Server, State, Token, Trouble, Trust, Wrong,
};
use std::collections::HashMap;
use std::net::IpAddr;
use std::path::PathBuf;
use std::time::Instant;

pub(super) const FILE: &str = "virtual-hosts.toml";
/// The index of the servers' token secrets, beside [`FILE`] and not in `credentials.toml`: a token is no login, so no
/// list of passwords shows it and no session, agent or snippet can name it (BUG-281).
const TOKENS: &str = "virtual-host-tokens.toml";
/// How a secret is called in the index and the keychain, before the server's name.
const LABEL: &str = "Proxmox: ";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Page {
    Servers,
    Form,
    Certificate,
    Guests,
}

/// What a question is about.
#[derive(Clone)]
pub(super) enum Change {
    Remove(Server),
    Guest {
        server: Server,
        guest: Guest,
        act: Act,
    },
}

/// Why there is no answer: words, or a certificate to look at.
#[derive(Debug)]
enum No {
    Words(String),
    /// The thread that asked is gone: nobody knows what came of it.
    Lost,
    Certificate {
        trusted: Option<[u8; 32]>,
        now: Box<CertInfo>,
    },
}

/// The certificate that stopped the connection.
struct Stopped {
    trusted: Option<[u8; 32]>,
    now: Box<CertInfo>,
    /// The keyboard is on the button that trusts it.
    trust: bool,
    since: Instant,
}

/// A new server. The stops of the keyboard are its fields, then Cancel and Save.
struct Form {
    name: Entity<TextInput>,
    host: Entity<TextInput>,
    token: Entity<TextInput>,
    secret: Entity<SecureInput>,
    environment: Entity<TextInput>,
    /// Behind the fields: 5 is Cancel, 6 Save.
    at: usize,
    error: Option<String>,
}

const CANCEL: usize = 5;
const SAVE: usize = 6;
const TOUCHED: usize = 8;

pub(super) struct Virt {
    page: Page,
    /// `None`: this MyXterm has no data folder.
    file: Option<PathBuf>,
    servers: Vec<Server>,
    server: Option<Server>,
    inventory: Inventory,
    addresses: HashMap<GuestId, Vec<virt::Address>>,
    /// The guests started or stopped here, by server, with their names: the list says late how they do (BUG-284).
    touched: Vec<(String, (GuestId, String))>,
    stopped: Option<Stopped>,
    form: Option<Form>,
    asking: bool,
    trouble: Option<String>,
    known: Known,
    /// The program that draws a console is there.
    engine: bool,
    /// Tests: connect here instead, with this secret.
    #[cfg(test)]
    test: Option<(std::net::SocketAddr, String)>,
}

type View = ListSheet<Virt>;

fn at(s: &Server) -> String {
    match s.host.contains(':') {
        true => format!("[{}]:{}", s.host, s.port),
        false => format!("{}:{}", s.host, s.port),
    }
}

fn is_prod(s: &Server) -> bool {
    myxterm_sessions::is_prod_tag(s.environment.as_deref())
}

/// The server's environment, or what a tag of the guest itself says.
fn guest_env(s: &Server, g: &Guest) -> Option<String> {
    match (g.tags.iter()).any(|t| myxterm_sessions::is_prod_env(t)) {
        true => Some("prod".into()),
        false => s.environment.clone(),
    }
}

fn wrong(w: Wrong) -> &'static str {
    match w {
        Wrong::Name => tr!("The name has characters that can't be used, or is too long."),
        Wrong::Host => tr!("Type the server's address: a host name or an IP address."),
        Wrong::Port => tr!("The port is a number from 1 to 65535."),
        Wrong::Token => tr!("The token ID looks like this: user@pve!name"),
        Wrong::Secret => tr!("Type the token's secret, as Proxmox showed it once."),
    }
}

fn words(t: Trouble) -> No {
    let said = |first: &str, w: String| match w.is_empty() {
        true => first.to_owned(),
        false => format!("{first} {w}"),
    };
    No::Words(match t {
        Trouble::Untrusted(now) => return No::Certificate { trusted: None, now },
        Trouble::Changed { trusted, now } => {
            return No::Certificate {
                trusted: Some(trusted),
                now,
            };
        }
        Trouble::Token => {
            tr!("The server doesn't accept the token: it is wrong, expired or removed.").into()
        }
        Trouble::NotAllowed(w) => said(tr!("The token may not do that."), w),
        Trouble::NotTheSame => tr!(
            "This machine isn't there any more under this number and name. Nothing was done; refresh the list."
        )
        .into(),
        Trouble::NotRunning => tr!("The machine doesn't run, so it has no screen.").into(),
        Trouble::NoServer(w) => said(tr!("The server doesn't answer."), w),
        Trouble::NotUnderstood => tr!("Something else than Proxmox VE answered there.").into(),
        Trouble::Unsure => {
            tr!("The connection broke before the answer: look at the list before you try again.")
                .into()
        }
        Trouble::Refused(w) => said(tr!("The server refused."), w),
    })
}

impl No {
    /// For a place that only has words.
    fn words(self) -> String {
        match self {
            No::Words(w) => w,
            No::Lost => tr!("The server doesn't answer.").into(),
            No::Certificate { trusted: None, .. } => {
                tr!("The server's certificate isn't trusted: nothing was sent. Refresh the list.")
                    .into()
            }
            No::Certificate { .. } => {
                tr!("The server's certificate changed: nothing was sent. Refresh the list.").into()
            }
        }
    }
}

type Tokens = CredentialStore<ApiTokens<Box<dyn myxterm_vault::SecretStore>>>;

/// The store of the token secrets: the same keychain as the passwords, with an index and records of its own.
fn tokens() -> Result<Tokens, String> {
    let (dir, secrets) = crate::credentials_view::store_place()?;
    CredentialStore::load(dir.join(TOKENS), ApiTokens(secrets)).map_err(|e| e.to_string())
}

/// The server with its secret and its trusted certificate, for one request. Blocks on the keychain.
fn client(
    s: &Server,
    #[cfg(test)] test: Option<(std::net::SocketAddr, String)>,
) -> Result<Client, No> {
    let pin = match crate::rdp_view::pins_path() {
        Some(p) => crate::rdp_view::pin_in_scope(&p, PIN_SCOPE, &s.host, s.port)
            .map_err(No::Words)?
            .map(CertPin),
        None => None,
    };
    let mut to = At {
        kind: s.kind,
        host: s.host.clone(),
        port: s.port,
        trust: Trust::Platform,
        pin,
        connect_to: None,
    };
    let bad = |w: Wrong| No::Words(wrong(w).into());
    #[cfg(test)]
    if let Some((addr, secret)) = test {
        to.connect_to = Some(addr);
        return Ok(Client::new(to, Token::new(&s.token, &secret).map_err(bad)?));
    }
    let _ = &mut to;
    let to_it = myxterm_vault::Destination {
        host: &s.host,
        encrypted: true,
        prod: is_prod(s),
        exact_scope: true,
        // "Connect" and the question before a change name the server.
        confirmed: true,
        // Tokens have no user name; server and secret come from one record, which can only be added or removed.
        user: None,
        in_band: false,
    };
    let rel = tokens().and_then(|t| {
        t.release_to(&s.credential, &to_it)
            .map_err(|e| e.to_string())
    });
    let rel = rel.map_err(|e| {
        No::Words(tr!(
            "The token's secret can't be read: {e}. Remove the server here and add it again.",
            e = e
        ))
    })?;
    let secret = std::str::from_utf8(rel.secret.expose()).map_err(|_| bad(Wrong::Secret))?;
    Ok(Client::new(to, Token::new(&s.token, secret).map_err(bad)?))
}

/// Saves the secret in the keychain, then the server. Blocks.
fn save(file: PathBuf, mut s: Server, secret: Secret) -> Result<Server, String> {
    let _one_at_a_time = crate::vault_io::write_lock();
    let mut hosts = virt::Store::load(&file).map_err(|e| e.to_string())?;
    let mut vault = tokens()?;
    let mut c = Credential::new(&format!("{LABEL}{}", s.name), SecretKind::Password);
    c.hosts = vec![s.host.clone()];
    s.credential = vault.add(c, &secret).map_err(|e| e.to_string())?;
    match hosts.add(s.clone()) {
        Ok(id) => Ok(Server { id, ..s }),
        Err(e) => {
            let _ = vault.delete(&s.credential);
            Err(e.to_string())
        }
    }
}

/// Takes the server off the list, then its secret out of the keychain. Blocks.
fn remove(file: PathBuf, s: &Server) -> Result<(), String> {
    let _one_at_a_time = crate::vault_io::write_lock();
    remove_locked(file, s)
}

/// The caller holds [`crate::vault_io::write_lock`].
fn remove_locked(file: PathBuf, s: &Server) -> Result<(), String> {
    let mut hosts = virt::Store::load(&file).map_err(|e| e.to_string())?;
    match hosts.remove(&s.id) {
        Ok(()) | Err(virt::Error::Gone) => {}
        Err(e) => return Err(e.to_string()),
    }
    let mut vault = tokens()?;
    match vault.get(&s.credential).is_some() {
        true => vault
            .delete(&s.credential)
            .map(|_| ())
            .map_err(|e| e.to_string()),
        false => Ok(()),
    }
}

/// The stored token secrets for the Credentials page: id and the server's name. What is in the keychain can always be seen
/// and removed there, also when its server is gone from the list.
pub(crate) fn stored_tokens() -> Result<Vec<(String, String)>, String> {
    let (dir, _) = crate::credentials_view::store_place()?;
    let hosts = virt::Store::load(dir.join(FILE)).ok();
    let vault = tokens()?;
    let row = |e: &myxterm_vault::IndexEntry| {
        let mut servers = hosts.iter().flat_map(|h| h.all());
        let name = match servers.find(|s| s.credential == e.id) {
            Some(s) => s.name.clone(),
            None => e.label.strip_prefix(LABEL).unwrap_or(&e.label).to_owned(),
        };
        (e.id.clone(), name)
    };
    Ok(vault.list().iter().map(row).collect())
}

/// Removes a stored token secret and the server it is for, which is of no use without it. The caller holds
/// [`crate::vault_io::write_lock`].
pub(crate) fn forget_token_locked(id: &str) -> Result<(), String> {
    let (dir, _) = crate::credentials_view::store_place()?;
    let file = dir.join(FILE);
    let hosts = virt::Store::load(&file).map_err(|e| e.to_string())?;
    match hosts.all().iter().find(|s| s.credential == id) {
        Some(s) => remove_locked(file, s),
        None => (tokens()?.delete(id))
            .map(|_| ())
            .map_err(|e| e.to_string()),
    }
}

pub(crate) fn removing(name: &str) -> String {
    tr!("Removing \u{201c}{name}\u{201d}\u{2026}", name = name)
}

pub(crate) fn removed(name: &str, r: Result<(), String>) -> Result<String, String> {
    match r {
        Ok(()) => Ok(tr!("\u{201c}{name}\u{201d} was removed.", name = name)),
        Err(e) => Err(tr!(
            "\u{201c}{name}\u{201d} wasn't removed completely: {e}",
            name = name,
            e = e
        )),
    }
}

fn number(g: &Guest) -> String {
    let form = match g.id.form() {
        Shape::Machine => "VM",   // l10n: not-ui Proxmox's word
        Shape::Container => "CT", // l10n: not-ui Proxmox's word
    };
    format!("{form} {}", g.id.number())
}

/// Its name, or its number when it has none: what is on the button, and what is typed on PROD.
fn named(g: &Guest) -> String {
    match g.name.is_empty() {
        true => number(g),
        false => g.name.clone(),
    }
}

fn what(g: &Guest) -> String {
    match g.name.is_empty() {
        true => number(g),
        false => format!("{} \u{201c}{}\u{201d}", number(g), g.name),
    }
}

fn state(g: &Guest) -> String {
    let s = match &g.state {
        State::Running => tr!(ctx = "a virtual machine", "running").to_owned(),
        State::Stopped => tr!(ctx = "a virtual machine", "stopped").to_owned(),
        State::Paused => tr!(ctx = "a virtual machine", "paused").to_owned(),
        State::Unknown => tr!(ctx = "a virtual machine", "unknown").to_owned(),
        State::Other(s) => s.clone(),
    };
    match g.lock.is_empty() {
        true => s,
        false => format!("{s} \u{b7} {}", g.lock),
    }
}

impl Virt {
    fn work<T: Send + 'static>(
        &self,
        s: &Server,
        f: impl FnOnce(Client) -> Result<T, Trouble> + Send + 'static,
    ) -> impl Future<Output = Result<T, No>> + Send + 'static {
        let s = s.clone();
        #[cfg(test)]
        let test = self.test.clone();
        async move {
            beside(move || {
                client(
                    &s,
                    #[cfg(test)]
                    test,
                )
                .and_then(|c| f(c).map_err(words))
            })
            .await
            .unwrap_or(Err(No::Lost))
        }
    }

    fn addresses(&self, g: &Guest) -> Vec<String> {
        (self.addresses.get(&g.id).into_iter().flatten())
            .map(|a| a.ip.to_string())
            .collect()
    }

    /// What is saved for the address that the row shows. The guest says itself which ones it has, so no other one of
    /// them opens a session, and none of a network inside it (every computer with containers has the same).
    fn kept(&self, g: &Guest) -> Kept {
        let first = self.addresses.get(&g.id).and_then(|a| a.first());
        let ip = first.filter(|a| !a.inner).map(|a| a.ip.to_string());
        self.known.of(ip.as_deref())
    }

    /// Whether the list of this server is what the sheet shows: an answer for another one comes too late.
    fn shows(&self, server: &Server) -> bool {
        self.page == Page::Guests && self.server.as_ref().is_some_and(|s| s.id == server.id)
    }

    /// [`guest_env`], or that of a saved session of the guest when that one is production.
    fn env(&self, s: &Server, g: &Guest) -> Option<String> {
        let env = guest_env(s, g);
        let prod = |e: &Option<String>| myxterm_sessions::is_prod_tag(e.as_deref());
        if prod(&env) {
            return env;
        }
        // By any of its addresses: to take too much for production is the safe side.
        let all = self.addresses(g);
        let saved = self.known.of(all.iter().map(String::as_str)).environment;
        Some(saved).filter(prod).unwrap_or(env)
    }

    fn touch(&mut self, s: &Server, g: &Guest) {
        self.touched
            .retain(|(id, (g2, _))| (id, g2) != (&s.id, &g.id));
        self.touched
            .push((s.id.clone(), (g.id.clone(), g.name.clone())));
        // Each one is a request with every refresh.
        if self.touched.len() > TOUCHED {
            self.touched.remove(0);
        }
    }

    fn touched(&self, s: &Server) -> Vec<(GuestId, String)> {
        (self.touched.iter())
            .filter(|(id, _)| *id == s.id)
            .map(|(_, g)| g.clone())
            .collect()
    }

    fn load(&mut self) {
        let Some(file) = &self.file else {
            self.trouble =
                Some(tr!("MyXterm has no data folder, so no server can be saved.").into());
            return;
        };
        match virt::Store::load(file) {
            Ok(s) => self.servers = s.all().to_vec(),
            Err(e) => {
                self.servers.clear();
                self.trouble = Some(e.to_string());
            }
        }
    }
}

fn turn(v: &mut View, page: Page, window: &mut Window, cx: &mut Context<View>) {
    // Two servers may both have a node "pve" with a VM 100: nothing of the one before stays or still comes. (A server
    // that is being saved is no list: its answer still counts.)
    if v.s.page != Page::Form {
        v.forget();
    }
    v.s.inventory = Inventory::default();
    v.s.addresses.clear();
    v.s.page = page;
    (v.s.trouble, v.s.stopped, v.s.form) = (None, None, None);
    if page == Page::Servers {
        v.s.server = None;
    }
    v.turned(window, cx);
    Virt::refresh(v, cx);
}

fn stop(v: &mut View, trusted: Option<[u8; 32]>, now: Box<CertInfo>, cx: &mut Context<View>) {
    v.s.page = Page::Certificate;
    v.s.inventory = Inventory::default();
    v.s.stopped = Some(Stopped {
        trusted,
        now,
        trust: false,
        since: cx.background_executor().now(),
    });
    v.refocus = true;
}

impl Source for Virt {
    type Act = Change;
    const ID: &'static str = "virt"; // l10n: not-ui id

    fn title(&self) -> &'static str {
        match self.page {
            Page::Servers => tr!("Proxmox servers"),
            Page::Form => tr!("Add a Proxmox server"),
            Page::Certificate => match self.stopped.as_ref().and_then(|s| s.trusted) {
                Some(_) => tr!(safety, "The certificate changed"),
                None => tr!(safety, "Do you trust this certificate?"),
            },
            Page::Guests => tr!("Virtual machines"),
        }
    }

    fn refresh(v: &mut View, cx: &mut Context<View>) {
        v.s.trouble = None;
        let Some(server) = v.s.server.clone().filter(|_| v.s.page == Page::Guests) else {
            v.s.asking = false;
            v.s.load();
            // An open Credentials page lists the servers too.
            let ws = v.ws.clone();
            cx.defer(move |cx| {
                let _ = ws.update(cx, |ws, cx| ws.credentials_changed(cx));
            });
            return v.changed(cx);
        };
        v.s.asking = true;
        let touched = v.s.touched(&server);
        let asked = v.s.work(&server, move |c| c.inventory_after(&touched));
        v.ask(
            asked,
            move |v, r, cx| {
                if !v.s.shows(&server) {
                    return;
                }
                v.s.asking = false;
                match r {
                    Ok(i) => {
                        let running: Vec<GuestId> = (i.guests.iter())
                            .filter(|g| g.state == State::Running)
                            .map(|g| g.id.clone())
                            .collect();
                        v.s.addresses.retain(|id, _| running.contains(id));
                        v.s.inventory = i;
                        // The list is there already; the addresses come from the guests themselves and take longer.
                        let asked = v.s.work(&server, move |c| {
                            let mut found = HashMap::new();
                            c.addresses(&running, |id, ips| {
                                found.insert(id.clone(), ips);
                            });
                            Ok(found)
                        });
                        v.ask(
                            asked,
                            move |v, r, _| {
                                if let Ok(found) = r
                                    && v.s.shows(&server)
                                {
                                    v.s.addresses = found;
                                }
                            },
                            cx,
                        );
                    }
                    Err(No::Certificate { trusted, now }) => stop(v, trusted, now, cx),
                    Err(no) => {
                        // What was listed before may no longer be so.
                        v.s.inventory = Inventory::default();
                        v.s.trouble = Some(no.words());
                    }
                }
            },
            cx,
        );
    }

    fn lines(&self, _: &str) -> Vec<Line> {
        if self.page == Page::Servers {
            return (self.servers.iter())
                .map(|s| Line {
                    key: s.id.clone(),
                    dot: None,
                    env: s.environment.clone(),
                    cells: vec![
                        Cell::name(0.4, s.name.clone()),
                        Cell::name(0.35, at(s)),
                        Cell::new(0.25, s.token.clone()),
                    ],
                    whole: format!("{}\n{}\n{}", s.name, at(s), s.token),
                })
                .collect();
        }
        let Some(server) = self.server.as_ref().filter(|_| self.page == Page::Guests) else {
            return Vec::new();
        };
        (self.inventory.guests.iter())
            .map(|g| {
                let ips = self.addresses(g);
                let runs = g.state == State::Running;
                let col = match g.state {
                    State::Running => color::OK,
                    State::Stopped => color::TEXT_TERTIARY,
                    _ => color::WARN,
                };
                let env = self.env(server, g).filter(|_| !is_prod(server));
                let size = format!(
                    "{} CPU \u{b7} {} MB", // l10n: not-ui units
                    g.processors,
                    g.memory / (1024 * 1024)
                );
                Line {
                    key: format!("{} {}", g.id.node(), number(g)),
                    dot: Some((col, runs)),
                    env: env.filter(|e| myxterm_sessions::is_prod_env(e)),
                    cells: vec![
                        Cell::name(0.12, number(g)),
                        Cell::name(0.34, g.name.clone()),
                        Cell::new(0.18, state(g)),
                        Cell::new(0.14, g.id.node()),
                        Cell::name(0.22, ips.first().cloned().unwrap_or_default()),
                    ],
                    whole: [
                        format!("{} \u{b7} {}", number(g), g.name),
                        state(g),
                        g.id.node().to_owned(),
                        size,
                        g.tags.join(", "),
                        ips.join("\n"),
                    ]
                    .into_iter()
                    .filter(|t| !t.is_empty())
                    .collect::<Vec<_>>()
                    .join("\n"),
                }
            })
            .collect()
    }

    fn whose(&self, _: &App) -> (Option<String>, String) {
        match &self.server {
            Some(s) => (
                s.environment.clone(),
                format!("{} \u{b7} {} \u{b7} {}", s.name, at(s), s.token),
            ),
            None => (
                None,
                tr!("MyXterm asks a server only when you press Connect.").into(),
            ),
        }
    }

    fn of_row(&self, i: usize) -> Vec<Press> {
        use ButtonKind::{Primary, Secondary};
        if self.page == Page::Servers {
            return vec![
                Press::new(
                    "virt-connect",
                    tr!(ctx = "a virtualization server", "Connect"),
                    Primary,
                ),
                Press::new(
                    "virt-remove",
                    tr!(
                        ctx = "button: a virtualization server, asks first",
                        "Remove\u{2026}"
                    ),
                    Secondary,
                ),
            ];
        }
        let Some(g) = self.inventory.guests.get(i) else {
            return Vec::new();
        };
        let mut v = Vec::new();
        if let Kept {
            ssh: Some(_),
            name: Some(name),
            ..
        } = self.kept(g)
        {
            // By its name: the address it was found by is only what the machine says.
            let open = tr!(
                ctx = "button: {name} is a saved session",
                "Open {name}",
                name = crate::vnc_view::cut(&name, 24)
            );
            v.push(Press::new("virt-saved", open, Primary));
        }
        // l10n: not-ui names of protocols
        v.push(Press::new("virt-ssh", "SSH\u{2026}", Secondary));
        v.push(Press::new("virt-rdp", "RDP\u{2026}", Secondary)); // l10n: not-ui name of a protocol
        v.push(Press::new("virt-vnc", "VNC\u{2026}", Secondary)); // l10n: not-ui name of a protocol
        if has_screen(g) && self.engine {
            v.push(Press::new(
                "virt-console",
                tr!(ctx = "a virtual machine", "Console"),
                Secondary,
            ));
        }
        match g.state {
            State::Unknown => {}
            State::Stopped => v.push(Press::new(
                "virt-start",
                tr!(
                    ctx = "button: a virtual machine, asks first",
                    "Start\u{2026}"
                ),
                Secondary,
            )),
            _ => {
                v.push(Press::new(
                    "virt-shutdown",
                    tr!(
                        ctx = "button: a virtual machine, asks first",
                        "Shut down\u{2026}"
                    ),
                    Secondary,
                ));
                v.push(Press::new(
                    "virt-stop",
                    tr!(
                        ctx = "button: a virtual machine, asks first",
                        "Stop\u{2026}"
                    ),
                    Secondary,
                ));
            }
        }
        v
    }

    fn of_all(&self) -> Vec<Press> {
        use ButtonKind::{Ghost, Primary, Secondary};
        match self.page {
            Page::Servers if self.file.is_none() => Vec::new(),
            Page::Servers => {
                let kind = if self.servers.is_empty() {
                    Primary
                } else {
                    Secondary
                };
                vec![Press::new("virt-add", tr!("Add a server\u{2026}"), kind)]
            }
            _ => vec![
                Press::new("virt-servers", tr!("Servers\u{2026}"), Ghost),
                Press::new(
                    "virt-refresh",
                    tr!(ctx = "containers of a host", "Refresh"),
                    Ghost,
                ),
            ],
        }
    }

    fn press(
        v: &mut View,
        id: &'static str,
        row: Option<usize>,
        window: &mut Window,
        cx: &mut Context<View>,
    ) {
        v.said = None;
        match (id, row) {
            ("virt-refresh", _) => Virt::refresh(v, cx),
            ("virt-servers", _) => turn(v, Page::Servers, window, cx),
            ("virt-add", _) => open_form(v, window, cx),
            ("virt-connect", Some(i)) => {
                v.s.server = v.s.servers.get(i).cloned();
                turn(v, Page::Guests, window, cx);
            }
            ("virt-remove", Some(i)) => {
                let Some(s) = v.s.servers.get(i).cloned() else {
                    return;
                };
                let q = Question {
                    title: tr!(
                        "Remove \u{201c}{name}\u{201d} from this list?",
                        name = s.name
                    ),
                    text: vec![
                        format!("{} \u{b7} {}", at(&s), s.token),
                        tr!(
                            "The token's secret is removed from the {store}. On the server nothing changes: delete the token there too if nobody needs it.",
                            store = crate::credentials_view::store_name()
                        ),
                    ],
                    go: tr!(button, ctx = "a virtualization server", "Remove").into(),
                    name: s.name.clone(),
                    act: Change::Remove(s),
                };
                v.question(q, async { Ok(()) }, window, cx);
            }
            ("virt-saved", Some(i)) => {
                let g = v.s.inventory.guests.get(i);
                let Some(saved) = g.and_then(|g| v.s.kept(g).ssh) else {
                    return;
                };
                v.close_and(
                    move |ws, window, cx| {
                        if let Some(e) = ws.entry_by_id(&saved).cloned() {
                            ws.open_entry(&e, false, window, cx);
                        }
                    },
                    cx,
                );
            }
            ("virt-ssh", Some(i)) => new_session(v, i, Kind::Ssh, cx),
            ("virt-rdp", Some(i)) => new_session(v, i, Kind::Rdp, cx),
            ("virt-vnc", Some(i)) => new_session(v, i, Kind::Vnc, cx),
            ("virt-console", Some(i)) => open_console(v, i, cx),
            ("virt-start", Some(i)) => ask_power(v, i, Act::Start, window, cx),
            ("virt-shutdown", Some(i)) => ask_power(v, i, Act::Shutdown, window, cx),
            ("virt-stop", Some(i)) => ask_power(v, i, Act::Stop, window, cx),
            _ => {}
        }
    }

    fn notes(&self) -> Vec<(bool, String)> {
        let mut v = Vec::new();
        if self.asking {
            v.push((false, tr!("Asking the server\u{2026}").into()));
            return v;
        }
        if let Some(t) = &self.trouble {
            v.push((true, t.clone()));
            return v;
        }
        match self.page {
            Page::Servers if self.servers.is_empty() => v.push((
                false,
                tr!("No server yet. MyXterm signs in to Proxmox VE with an API token that you make there.")
                    .into(),
            )),
            Page::Guests => {
                if self.inventory.guests.is_empty() {
                    v.push((
                        false,
                        tr!("No virtual machines here, or the token may not see them (VM.Audit).")
                            .into(),
                    ));
                }
                for n in self.inventory.nodes.iter().filter(|n| !n.online) {
                    v.push((true, tr!("The node {name} is offline.", name = n.name)));
                }
                if self.inventory.more {
                    v.push((false, tr!("There are more than this list shows.").into()));
                }
            }
            _ => {}
        }
        v
    }

    fn back(v: &mut View, window: &mut Window, cx: &mut Context<View>) -> bool {
        if v.s.page == Page::Servers {
            return false;
        }
        turn(v, Page::Servers, window, cx);
        true
    }

    fn prod(&self, act: &Change, _: &App) -> bool {
        match act {
            // Only this list changes.
            Change::Remove(_) => false,
            Change::Guest { server, guest, .. } => {
                myxterm_sessions::is_prod_tag(self.env(server, guest).as_deref())
            }
        }
    }

    fn go(v: &mut View, change: Change, cx: &mut Context<View>) {
        match change {
            Change::Remove(s) => {
                let Some(file) = v.s.file.clone() else {
                    return;
                };
                let busy = removing(&s.name);
                let work = async move {
                    let name = s.name.clone();
                    match beside(move || remove(file, &s)).await {
                        Some(r) => match removed(&name, r) {
                            Ok(said) => (false, said),
                            Err(said) => (true, said),
                        },
                        None => (true, crate::vault_io::lost().into()),
                    }
                };
                v.carry_out(busy, work, cx);
            }
            Change::Guest { server, guest, act } => {
                let what = what(&guest);
                let busy = match act {
                    Act::Start => tr!("Starting {what}\u{2026}", what = what),
                    Act::Shutdown => tr!("Shutting down {what}\u{2026}", what = what),
                    Act::Stop => tr!("Stopping {what}\u{2026}", what = what),
                };
                let (id, name) = (guest.id.clone(), guest.name.clone());
                v.s.touch(&server, &guest);
                let asked = v.s.work(&server, move |c| c.act(&id, &name, act));
                let server = server.name;
                let work = async move {
                    match asked.await {
                        Ok(Done::Well) => (
                            false,
                            match act {
                                Act::Start => tr!(
                                    "{what} on {server} was started.",
                                    what = what,
                                    server = server
                                ),
                                Act::Shutdown | Act::Stop => {
                                    tr!("{what} on {server} is off.", what = what, server = server)
                                }
                            },
                        ),
                        Ok(Done::StillAtIt) => (
                            false,
                            tr!(
                                "{server} is still working on {what}. Refresh to see how it ends.",
                                what = what,
                                server = server
                            ),
                        ),
                        Ok(Done::Failed(why)) => (
                            true,
                            tr!(
                                "{server} tried and gave up on {what}: {why}",
                                what = what,
                                server = server,
                                why = why
                            ),
                        ),
                        // It may have been sent before the thread was lost.
                        Err(No::Lost) => (
                            true,
                            format!("{what} \u{b7} {server}: {}", words(Trouble::Unsure).words()),
                        ),
                        Err(no) => (true, format!("{what} \u{b7} {server}: {}", no.words())),
                    }
                };
                v.carry_out(busy, work, cx);
            }
        }
    }

    fn paged(&self) -> bool {
        matches!(self.page, Page::Form | Page::Certificate)
    }

    fn page_focus(v: &View, cx: &App) -> Option<FocusHandle> {
        let f = v.s.form.as_ref()?;
        Some(match f.at {
            0 => f.host.focus_handle(cx),
            1 => f.token.focus_handle(cx),
            2 => f.secret.focus_handle(cx),
            3 => f.name.focus_handle(cx),
            4 => f.environment.focus_handle(cx),
            _ => return None,
        })
    }

    fn page_key(
        v: &mut View,
        key: &str,
        shift: bool,
        window: &mut Window,
        cx: &mut Context<View>,
    ) -> bool {
        if let Some(s) = v.s.stopped.as_mut() {
            match key {
                "tab" | "left" | "right" => s.trust = !s.trust && s.trusted.is_none(),
                "enter" | "space" if s.trust => trust(v, window, cx),
                "enter" | "space" => decline(v, window, cx),
                _ => return false,
            }
            cx.notify();
            return true;
        }
        let Some(f) = v.s.form.as_mut() else {
            return false;
        };
        // A click may have taken the keyboard to another field.
        let fields = [
            f.host.focus_handle(cx),
            f.token.focus_handle(cx),
            f.secret.focus_handle(cx),
            f.name.focus_handle(cx),
            f.environment.focus_handle(cx),
        ];
        if let Some(i) = fields.iter().position(|h| h.is_focused(window)) {
            f.at = i;
        }
        match key {
            "tab" => {
                let n = SAVE + 1;
                f.at = (f.at + if shift { n - 1 } else { 1 }) % n;
                let h = v.focus_handle(cx);
                window.focus(&h, cx);
                cx.notify();
            }
            "enter" | "space" if f.at == CANCEL => turn(v, Page::Servers, window, cx),
            "enter" => submit(v, window, cx),
            "space" if f.at == SAVE => submit(v, window, cx),
            _ => return false,
        }
        true
    }

    fn page(v: &View, cx: &mut Context<View>) -> Option<gpui::AnyElement> {
        match v.s.page {
            Page::Form => Some(form(v.s.form.as_ref()?, v.s.asking)),
            Page::Certificate => {
                let (server, stopped) = (v.s.server.as_ref()?, v.s.stopped.as_ref()?);
                Some(certificate(server, stopped, cx))
            }
            _ => None,
        }
    }

    fn page_buttons(v: &View, cx: &mut Context<View>) -> Option<gpui::AnyElement> {
        let ring = |b: gpui::Stateful<gpui::Div>, on: bool| b.when(on, super::list_sheet::marked);
        let row = div().flex().flex_wrap().justify_end().gap_3();
        let cancel = |on: bool, words: &'static str| {
            ring(
                Workspace::button("virt-cancel", "", words, false)
                    .debug_selector(|| "virt-cancel".into()),
                on,
            )
        };
        if let Some(s) = &v.s.stopped {
            let back = cancel(!s.trust, tr!(ctx = "notifications", "Close"))
                .on_click(cx.listener(|v, _, window, cx| decline(v, window, cx)));
            let go = s.trusted.is_none().then(|| {
                ring(
                    Workspace::button_kind(
                        "virt-trust",
                        "",
                        tr!(button, "Trust this certificate"),
                        ButtonKind::Danger,
                    )
                    .debug_selector(|| "virt-trust".into()),
                    s.trust,
                )
                .on_click(cx.listener(|v, ev: &gpui::ClickEvent, window, cx| {
                    // The keyboard answers through `page_key`.
                    if !ev.is_keyboard() {
                        trust(v, window, cx);
                    }
                }))
            });
            return Some(row.child(back).children(go).into_any_element());
        }
        let f = v.s.form.as_ref()?;
        let back = cancel(f.at == CANCEL, tr!(button, ctx = "session tree", "Cancel"))
            .on_click(cx.listener(|v, _, window, cx| turn(v, Page::Servers, window, cx)));
        let save = ring(
            Workspace::button(
                "virt-save",
                "",
                tr!(button, ctx = "a virtualization server", "Save"),
                true,
            )
            .debug_selector(|| "virt-save".into()),
            f.at == SAVE,
        )
        .when(v.s.asking, |d| d.opacity(0.45))
        .on_click(cx.listener(|v, ev: &gpui::ClickEvent, window, cx| {
            if !ev.is_keyboard() {
                submit(v, window, cx);
            }
        }));
        Some(row.child(back).child(save).into_any_element())
    }
}

/// The session editor with the guest's address and name filled in; what isn't known is typed there.
fn new_session(v: &mut View, i: usize, kind: Kind, cx: &mut Context<View>) {
    let (Some(s), Some(g)) = (v.s.server.as_ref(), v.s.inventory.guests.get(i)) else {
        return;
    };
    let ips = v.s.addresses(g);
    let host = ips.first().map_or("", String::as_str);
    let mut e = myxterm_sessions::entry(&g.name, host, None, None);
    e.kind = kind;
    e.environment = v.s.env(s, g);
    v.close_and(move |ws, window, cx| ws.open_prefilled(e, window, cx), cx);
}

/// Whether "Console" is offered. Not for a container: its first console leaves a program on the server that keeps
/// holding the console's port (Proxmox VE 9.3), so later ones often stay silent. SSH is the way into a container.
fn has_screen(g: &Guest) -> bool {
    g.state == State::Running && g.id.form() == Shape::Machine
}

/// The guest's own screen in a tab. Every attempt signs in anew, with the secret and the certificate of that moment.
fn open_console(v: &mut View, i: usize, cx: &mut Context<View>) {
    let (Some(s), Some(g)) = (v.s.server.clone(), v.s.inventory.guests.get(i).cloned()) else {
        return;
    };
    let mut e = myxterm_sessions::entry(&named(&g), &s.host, None, None);
    e.kind = Kind::Vnc;
    e.environment = v.s.env(&s, &g);
    let screen = Screen {
        what: format!("{} \u{b7} {}", what(&g), g.id.node()),
        server: s.name.clone(),
        open: {
            #[cfg(test)]
            let test = v.s.test.clone();
            std::sync::Arc::new(move || {
                client(
                    &s,
                    #[cfg(test)]
                    test.clone(),
                )
                .and_then(|c| c.console(&g.id, &g.name).map_err(words))
                .map_err(No::words)
            })
        },
    };
    v.close_and(
        move |ws, window, cx| ws.open_screen_tab(&e, screen, window, cx),
        cx,
    );
}

fn ask_power(v: &mut View, i: usize, act: Act, window: &mut Window, cx: &mut Context<View>) {
    let (Some(server), Some(guest)) = (v.s.server.clone(), v.s.inventory.guests.get(i).cloned())
    else {
        return;
    };
    let what = what(&guest);
    let node = guest.id.node().to_owned();
    let named = named(&guest);
    let (title, go, then) = match act {
        Act::Start => (
            tr!("Start {what} on the node {node}?", what = what, node = node),
            tr!(
                button,
                ctx = "button: a virtual machine",
                "Start {name}",
                name = named
            ),
            tr!("It starts as if its power button was pressed."),
        ),
        Act::Shutdown => (
            tr!(
                "Shut down {what} on the node {node}?",
                what = what,
                node = node
            ),
            tr!(
                button,
                ctx = "button: a virtual machine",
                "Shut down {name}",
                name = named
            ),
            tr!(
                "Its system is asked to shut down; everybody who works on it loses the connection."
            ),
        ),
        Act::Stop => (
            tr!("Stop {what} on the node {node}?", what = what, node = node),
            tr!(
                button,
                ctx = "button: a virtual machine",
                "Stop {name}",
                name = named
            ),
            tr!("This cuts its power: what isn't saved is lost, and its disks may need a repair."),
        ),
    };
    let (id, name, was) = (guest.id.clone(), guest.name.clone(), guest.state.clone());
    let touched = v.s.touched(&server);
    let asked = v.s.work(&server, move |c| c.inventory_after(&touched));
    let look = async move {
        let list = asked.await.map_err(No::words)?;
        match list.guests.iter().find(|g| g.id == id && g.name == name) {
            None => Err(words(Trouble::NotTheSame).words()),
            Some(g) if g.state != was => Err(tr!(
                "It is no longer as the list says: {state}. Refresh the list.",
                state = state(g)
            )),
            Some(_) => Ok(()),
        }
    };
    let q = Question {
        title,
        text: vec![
            format!(
                "{} \u{b7} {} \u{b7} {}",
                server.name,
                at(&server),
                state(&guest)
            ),
            then.into(),
        ],
        go,
        name: named,
        act: Change::Guest { server, guest, act },
    };
    v.question(q, look, window, cx);
}

// -------------------------------------------------------------------- the certificate

fn decline(v: &mut View, window: &mut Window, cx: &mut Context<View>) {
    // Not by the key that was on its way when the certificate appeared.
    let now = cx.background_executor().now();
    if (v.s.stopped.as_ref())
        .is_some_and(|s| now.saturating_duration_since(s.since) >= TYPE_AHEAD_GRACE)
    {
        turn(v, Page::Servers, window, cx);
    }
}

fn trust(v: &mut View, window: &mut Window, cx: &mut Context<View>) {
    let now = cx.background_executor().now();
    let (Some(server), Some(s)) = (v.s.server.clone(), v.s.stopped.as_ref()) else {
        return;
    };
    if s.trusted.is_some() || now.saturating_duration_since(s.since) < TYPE_AHEAD_GRACE {
        return;
    }
    let pin = CertPin(s.now.sha256);
    let kept = match crate::rdp_view::pins_path() {
        None => Err(tr!("MyXterm has no data folder, so no certificate can be trusted.").into()),
        Some(p) => PinStore::open(&p)
            .and_then(|mut pins| pins.insert_new(PIN_SCOPE, &server.host, server.port, pin))
            // `false`: another window trusted one meanwhile; the next connection compares with that one.
            .map(|_| ())
            .map_err(|e| tr!("The certificate can't be saved as trusted: {e}", e = e)),
    };
    turn(v, Page::Guests, window, cx);
    if let Err(e) = kept {
        v.said = Some((true, e));
    }
}

fn certificate(server: &Server, s: &Stopped, _: &App) -> gpui::AnyElement {
    let text = |t: String| {
        div()
            .text_size(px(size::UI_SECONDARY))
            .text_color(c(color::TEXT_SECONDARY))
            .child(t)
    };
    let address = at(server);
    let body = div()
        .debug_selector(|| "virt-certificate".into())
        .flex()
        .flex_col()
        .gap_2();
    let body = match &s.trusted {
        None => body
            .child(text(tr!(
                safety,
                "This computer doesn't trust the certificate that {address} presented. The token wasn't sent.",
                address = address
            )))
            .child(text(
                tr!(
                    safety,
                    "Compare the fingerprint with the server's own: Proxmox shows it under Node > System > Certificates, and \u{201c}pvenode cert info\u{201d} prints it. Trust it only when they are the same."
                )
                .into(),
            )),
        Some(old) => body
            .child(
                text(tr!(
                    safety,
                    "You trusted another certificate for {address}. The token wasn't sent: someone may be intercepting the connection.",
                    address = address
                ))
                .text_color(c(color::PROD_TEXT)),
            )
            .child(text(
                tr!(
                    safety,
                    "If the server really got a new certificate, remove its old line (it begins with \u{201c}proxmox {address}\u{201d}) from cert_pins.txt in MyXterm's data folder, then connect again.",
                    address = address
                ),
            ))
            .child(
                text(String::new())
                .child(crate::rdp_view::fingerprint_text(&crate::vnc_view::trusted(
                    &virt::fingerprint_hex(old),
                )))
                .font_family(theme::MONO_FONT),
            ),
    };
    body.child(crate::rdp_view::RdpView::cert_lines(&s.now))
        .into_any_element()
}

// -------------------------------------------------------------------- a new server

fn open_form(v: &mut View, window: &mut Window, cx: &mut Context<View>) {
    let field = |placeholder: &str, max: usize, cx: &mut Context<View>| {
        cx.new(|cx| {
            TextInput::new(placeholder, "", cx)
                .mono()
                .first_line_paste()
                .max_len(max)
        })
    };
    turn(v, Page::Form, window, cx);
    v.s.form = Some(Form {
        host: field(
            tr!("host name or IP address, :8006 if no other port is given"),
            260,
            cx,
        ),
        token: field("user@pve!myxterm", 200, cx), // l10n: not-ui example of a token id
        secret: cx.new(|cx| SecureInput::new(tr!("the secret that Proxmox showed once"), cx)),
        name: field(
            tr!("how it is called in this list; the address if left empty"),
            100,
            cx,
        ),
        environment: field(tr!("prod, staging, lab\u{2026} (optional)"), 40, cx),
        at: 0,
        error: None,
    });
    let h = v.focus_handle(cx);
    window.focus(&h, cx);
    cx.notify();
}

/// "pve.example.test", "pve.example.test:8006", "[2001:db8::1]:8006", also as an address copied from the browser.
fn address(text: &str) -> Result<(String, u16), Wrong> {
    let t = text.trim();
    let t = t.strip_prefix("https://").unwrap_or(t);
    if t.contains("://") {
        return Err(Wrong::Host);
    }
    let t = t.split(['/', '#', '?']).next().unwrap_or(t);
    let bare = |h: &str| h.trim_matches(['[', ']']).to_owned();
    // An IPv6 address without brackets has no port.
    if t.parse::<IpAddr>().is_ok() || !t.contains(':') || t.ends_with(']') {
        return Ok((bare(t), PROXMOX_PORT));
    }
    let (h, p) = t.rsplit_once(':').ok_or(Wrong::Host)?;
    Ok((bare(h), p.parse().map_err(|_| Wrong::Port)?))
}

fn submit(v: &mut View, window: &mut Window, cx: &mut Context<View>) {
    if v.s.asking {
        return;
    }
    let (Some(f), Some(file)) = (v.s.form.as_mut(), v.s.file.clone()) else {
        return;
    };
    let text = |t: &Entity<TextInput>, cx: &App| t.read(cx).text().trim().to_owned();
    let built = address(&text(&f.host, cx)).and_then(|(host, port)| {
        let name = Some(text(&f.name, cx)).filter(|n| !n.is_empty());
        let s = Server {
            id: String::new(),
            kind: virt::Kind::Proxmox,
            name: name.unwrap_or_else(|| host.clone()),
            host,
            port,
            token: text(&f.token, cx),
            credential: String::new(),
            environment: Some(text(&f.environment, cx)).filter(|e| !e.is_empty()),
        };
        s.check()?;
        let secret = f.secret.read(cx).copy_zeroizing();
        match f.secret.read(cx).input_problem() {
            Some(_) => Err(Wrong::Secret),
            None => Token::new(&s.token, &secret).map(|_| s),
        }
    });
    let s = match built {
        Ok(s) => s,
        Err(w) => {
            // Said, not silently turned into https: the user may think of another port or server.
            let plain = text(&f.host, cx)
                .to_ascii_lowercase()
                .starts_with("http://");
            f.error = Some(match w {
                Wrong::Host if plain => {
                    tr!("MyXterm asks Proxmox over https only. Type the address without http://.")
                        .into()
                }
                w => wrong(w).into(),
            });
            f.at = match w {
                Wrong::Host | Wrong::Port => 0,
                Wrong::Token => 1,
                Wrong::Secret => 2,
                Wrong::Name => 3,
            };
            let h = v.focus_handle(cx);
            window.focus(&h, cx);
            return cx.notify();
        }
    };
    f.error = None;
    let secret = f.secret.update(cx, |t, cx| {
        t.take_with(cx, |s| Secret::from_slice(s.as_bytes()))
    });
    v.s.asking = true;
    // On the vault's own thread: the keychain may ask the user something first.
    let saved = crate::vault_io::spawn(move || save(file, s, secret));
    v.ask(
        async move {
            saved
                .await
                .unwrap_or_else(|_| Err(crate::vault_io::lost().into()))
        },
        |v, r, cx| {
            v.s.asking = false;
            match r {
                Ok(s) => {
                    v.s.page = Page::Servers;
                    v.s.form = None;
                    v.said = Some((
                        false,
                        tr!(
                            "\u{201c}{name}\u{201d} was saved, its secret in the {store}.",
                            name = s.name,
                            store = crate::credentials_view::store_name()
                        ),
                    ));
                    v.refocus = true;
                    Virt::refresh(v, cx);
                }
                Err(e) => {
                    if let Some(f) = v.s.form.as_mut() {
                        f.error = Some(tr!("Not saved: {e}", e = e));
                        f.at = 2;
                        v.refocus = true;
                    }
                }
            }
        },
        cx,
    );
}

fn form(f: &Form, saving: bool) -> gpui::AnyElement {
    let row = |label: &'static str, field: gpui::AnyElement| {
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .text_size(px(size::UI_SECONDARY))
                    .text_color(c(color::TEXT_SECONDARY))
                    .child(label),
            )
            .child(field)
    };
    let note = |text: String, col: u32| {
        div()
            .text_size(px(size::UI_SECONDARY))
            .text_color(c(col))
            .child(text)
    };
    div()
        .flex()
        .flex_col()
        .gap_3()
        .child(note(
            tr!("In Proxmox: Datacenter > Permissions > API Tokens. Leave Privilege Separation on, don't use root@pam, and give the token only what it is to do here: the role PVEAuditor to look, a role of its own with VM.Audit + VM.GuestAgent.Audit + VM.PowerMgmt to start and stop, and + VM.Console for the screens.")
                .into(),
            color::TEXT_SECONDARY,
        ))
        .child(row(
            tr!(ctx = "a virtualization server", "Address"),
            f.host.clone().into_any_element(),
        ))
        .child(row(tr!("Token ID"), f.token.clone().into_any_element()))
        .child(row(tr!("Token secret"), f.secret.clone().into_any_element()))
        .child(row(
            tr!(ctx = "a virtualization server", "Name"),
            f.name.clone().into_any_element(),
        ))
        .child(row(
            tr!(ctx = "a virtualization server", "Environment"),
            f.environment.clone().into_any_element(),
        ))
        .children(f.error.clone().map(|e| note(e, color::WARN)))
        .when(saving, |d| {
            d.child(note(
                tr!(
                    "Saving the secret in the {store}\u{2026}",
                    store = crate::credentials_view::store_name()
                ),
                color::TEXT_SECONDARY,
            ))
        })
        .into_any_element()
}

impl Workspace {
    pub(super) fn open_virt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let s = Virt {
            page: Page::Servers,
            file: match std::env::var_os("MYXTERM_DEMO") {
                Some(_) => Some(demo_dir().join(FILE)),
                None => myxterm_sessions::data_dir().map(|d| d.join(FILE)),
            },
            servers: Vec::new(),
            server: None,
            inventory: Inventory::default(),
            addresses: HashMap::new(),
            touched: Vec::new(),
            stopped: None,
            form: None,
            asking: false,
            trouble: None,
            known: self.known(),
            engine: myxterm_vnc::engine_path().is_some(),
            #[cfg(test)]
            test: None,
        };
        self.open_list(s, window, cx);
    }
}

#[cfg(test)]
#[path = "virt_view_tests.rs"]
mod tests;
