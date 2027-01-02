//! rlogin and rsh sessions (PROTO-101): what may open, and how. Everything about them goes through [`spec`]: the general
//! switch (Settings > Hosts), the switch for a production host, the names that may be sent.
//!
//! Neither protocol hides or proves anything, so both switches are kept on this computer only, where a team, a synced
//! folder, an import or a restored backup can't turn them on.

use crate::telnet_via::Through;
use crate::terminal_view::Identity;
use myxterm_l10n::tr;
use myxterm_rlogin::protocol::{self, Bad};
use myxterm_rlogin::{Config, Control, Error, Reader, Size};
use myxterm_sessions::rlogin::SendSize;
use myxterm_sessions::{Entry, Kind};
use myxterm_terminal::{Stream, StreamControl, StreamSpec};
use std::collections::BTreeMap;
use std::io::{self, Read};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

const CONNECT: Duration = Duration::from_secs(15);

/// Where a session leads and what it sends there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub host: String,
    pub port: u16,
    /// The user on the server.
    pub user: String,
    /// The name this side gives for itself.
    pub local_user: String,
    /// rsh: this one command. `None`: rlogin.
    pub command: Option<String>,
    term: String,
    size: SendSize,
    pub via: Option<Box<Through>>,
}

impl Plan {
    /// Checked: a name or a command that must not be sent is an error in words.
    pub fn of(e: &Entry, sessions: &[Entry]) -> Result<Plan, String> {
        let user = e.user.as_deref().unwrap_or("").trim().to_string();
        let own = e.rlogin.local_user.as_deref().unwrap_or("").trim();
        let p = Plan {
            host: e.host.trim().to_string(),
            port: e.port.unwrap_or(e.rlogin.default_port()),
            local_user: if own.is_empty() { &user } else { own }.to_string(),
            user,
            command: e.rlogin.command().map(str::to_string),
            term: match e.term {
                Some(_) => e.term_type()?.to_string(),
                None => protocol::DEFAULT_TERM.to_string(),
            },
            size: e.rlogin.size,
            via: crate::telnet_via::of(e, sessions)?,
        };
        if p.host.is_empty() {
            return Err(tr!("the session has no host").into());
        }
        let bad = match &p.command {
            Some(c) => protocol::shell_greeting(&p.local_user, &p.user, c.as_bytes()).err(),
            None => protocol::login_greeting(&p.local_user, &p.user, &p.term).err(),
        };
        match bad {
            Some(b) => Err(bad_words(b)),
            None => Ok(p),
        }
    }

    /// "RLOGIN" or "RSH", as the strip and the status bar show it.
    pub fn plate(&self) -> &'static str {
        match self.command {
            Some(_) => "RSH", // l10n: not-ui a plate: English in every language
            None => "RLOGIN", // l10n: not-ui a plate: English in every language
        }
    }

    pub fn is_command(&self) -> bool {
        self.command.is_some()
    }

    fn usual_port(&self) -> u16 {
        if self.is_command() {
            protocol::SHELL_PORT
        } else {
            protocol::LOGIN_PORT
        }
    }

    /// `user@host[:port]`.
    pub fn place(&self) -> String {
        let port = match self.port {
            p if p == self.usual_port() => String::new(),
            p => format!(":{p}"),
        };
        format!("{}@{}{port}", self.user, self.host)
    }

    /// The same user of the same server the same way, for the same command.
    pub fn same_destination(&self, o: &Plan) -> bool {
        self.host.eq_ignore_ascii_case(&o.host)
            && (self.port, &self.user, &self.local_user) == (o.port, &o.user, &o.local_user)
            && self.command == o.command
            && crate::telnet_via::same(&self.via, &o.via)
    }

    /// What the switch for a production host is bound to: everything that decides who can read along and what happens
    /// there, the SSH server on the way by its address.
    fn key(&self) -> String {
        use sha2::{Digest, Sha256};
        let mut h = Sha256::new();
        let port = self.port.to_string();
        let host = self.host.to_ascii_lowercase();
        let way = (self.via.as_ref()).map_or(String::new(), |v| v.leads_to());
        for part in [
            host.as_str(),
            &port,
            &self.user,
            &self.local_user,
            self.command.as_deref().unwrap_or(""),
            &way,
        ] {
            h.update((part.len() as u64).to_be_bytes());
            h.update(part.as_bytes());
        }
        h.finalize().iter().map(|b| format!("{b:02x}")).collect()
    }
}

pub fn bad_words(b: Bad) -> String {
    match b {
        Bad::User => tr!(
            "The user name can't be sent: it needs letters, digits and . _ - $ + only, and must start with a letter, a digit or _."
        ),
        Bad::LocalUser => tr!(
            "The name of this computer's user can't be sent: it needs letters, digits and . _ - $ + only, and must start with a letter, a digit or _."
        ),
        Bad::Term => tr!("This terminal type can't be sent."),
        Bad::Command => tr!("The command is empty, too long or has control characters."),
    }
    .into()
}

/// The general switch, as the settings say it.
static ON: AtomicBool = AtomicBool::new(false);
#[cfg(test)]
thread_local! {
    static TEST_ON: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

pub const SETTING: &str = "rlogin_rsh_allowed";

/// Tells every window what the switch in Settings says.
pub fn set_switch(on: bool) {
    #[cfg(test)]
    TEST_ON.set(Some(on));
    ON.store(on, Ordering::Relaxed);
}

/// Whether rlogin and rsh may be used here at all: the switch in Settings, unless a policy locks it (then it is off).
/// Telnet is not meant by it.
pub fn rlogin_rsh_allowed() -> bool {
    let on = ON.load(Ordering::Relaxed);
    #[cfg(test)]
    let on = {
        let _ = on;
        TEST_ON.get().unwrap_or(false)
    };
    on && crate::workspace::settings_page::Policy::current()
        .lock_of(SETTING)
        .is_none()
}

/// The production hosts that somebody at this computer allowed: session id and what it was then ([`Plan::key`]).
#[derive(Debug, Default, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Allowed {
    #[serde(default)]
    prod: BTreeMap<String, String>,
}

/// Far above any real use.
const MAX_ALLOWED: usize = 4096;

impl Allowed {
    fn path() -> Option<PathBuf> {
        myxterm_paths::config_dir().map(|d| d.join("rlogin-allowed.toml"))
    }

    /// Nothing when the file is missing or can't be read.
    pub fn load() -> Allowed {
        Self::path()
            .and_then(|p| myxterm_paths::store::read(&p).ok().flatten())
            .and_then(|b| String::from_utf8(b).ok())
            .and_then(|t| toml::from_str(&t).ok())
            .unwrap_or_default()
    }

    pub fn allows(&self, id: &str, plan: &Plan) -> bool {
        !id.is_empty() && self.prod.get(id) == Some(&plan.key())
    }

    /// Whether anything changed.
    pub fn set(&mut self, id: &str, plan: Option<&Plan>) -> bool {
        match plan {
            Some(p) if self.prod.len() < MAX_ALLOWED || self.prod.contains_key(id) => {
                let key = p.key();
                self.prod.insert(id.to_string(), key.clone()) != Some(key)
            }
            _ => self.prod.remove(id).is_some(),
        }
    }

    pub fn save(&self) -> Result<(), String> {
        let path = Self::path().ok_or("no config folder")?; // l10n: not-ui error text for logs
        let text = toml::to_string(self).map_err(|e| e.to_string())?;
        if let Some(dir) = path.parent() {
            myxterm_paths::store::ensure_private_dir(dir).map_err(|e| e.to_string())?;
        }
        myxterm_paths::store::write_atomic(&path, text.as_bytes(), false).map_err(|e| e.to_string())
    }
}

/// Whether `e` is production, itself or by its way: the SSH session, or a jump host in front of that.
pub fn is_prod(e: &Entry, sessions: &[Entry]) -> bool {
    e.is_prod() || myxterm_sessions::is_prod_tag(crate::ssh_tab::env_of(e, sessions).as_deref())
}

/// The one way to open such a session, with nothing sent yet. An error says in words what is in the way.
pub fn spec(
    e: &Entry,
    sessions: &[Entry],
    grid: (u16, u16),
) -> Result<(StreamSpec, Identity), String> {
    if e.kind != Kind::Rlogin {
        return Err("not an rlogin session".into()); // l10n: not-ui a mistake of ours
    }
    if !rlogin_rsh_allowed() {
        return Err(tr!(
            "rlogin and rsh are turned off on this computer. Settings > Hosts > \"Allow rlogin and rsh\" turns them on."
        )
        .into());
    }
    let plan = Plan::of(e, sessions)?;
    if is_prod(e, sessions) && !Allowed::load().allows(&e.id, &plan) {
        return Err(tr!(
            safety,
            "it is a production host, where everything you type, passwords included, could be read and changed on the way. If you want that, edit the session and turn on \"Allow for this production host\". A change of host, port, names, command or way turns it off again."
        )
        .into());
    }
    Ok((open(plan.clone(), grid), Identity::Rlogin(Box::new(plan))))
}

fn open(plan: Plan, grid: (u16, u16)) -> StreamSpec {
    let connecting = Some(match &plan.via {
        Some(v) => tr!(
            "Connecting to {host} ({kind}) through {via}…",
            host = plan.place(),
            kind = plan.plate(),
            via = v.name
        ),
        None => tr!(
            "Connecting to {host} ({kind})…",
            host = plan.place(),
            kind = plan.plate()
        ),
    });
    // As for Telnet: in tests the documentation range is never dialled (BUG-197).
    #[cfg(test)]
    if plan.host.starts_with("192.0.2.") {
        return StreamSpec {
            connecting: None,
            connect: Box::new(|| {
                loop {
                    std::thread::park();
                }
            }),
        };
    }
    StreamSpec {
        connecting,
        connect: Box::new(move || {
            let cfg = Config {
                host: plan.host.clone(),
                port: plan.port,
                user: plan.user.clone(),
                local_user: plan.local_user.clone(),
                connect_timeout: CONNECT,
            };
            let size = match plan.size {
                // The server's question is an urgent byte, which an SSH channel doesn't carry.
                SendSize::Auto => Size::usual(plan.via.is_none()),
                SendSize::AtStart => Size::AtStart,
                SendSize::Never => Size::Never,
            };
            let made = match (&plan.via, &plan.command) {
                (None, None) => myxterm_rlogin::login(&cfg, &plan.term, size, grid),
                (None, Some(c)) => myxterm_rlogin::shell(&cfg, c.as_bytes()),
                (Some(v), command) => {
                    let t = crate::telnet_via::for_rlogin(v, &plan.host, plan.port)?;
                    match command {
                        None => myxterm_rlogin::login_over(t, &cfg, &plan.term, size, grid),
                        Some(c) => myxterm_rlogin::shell_over(t, &cfg, c.as_bytes()),
                    }
                }
            };
            let conn = made.map_err(|e| in_words(e, &plan))?;
            let control = Arc::new(Ctl {
                control: conn.control,
            });
            Ok(Stream {
                banner: Some(banner(&plan)),
                reader: Box::new(Told {
                    from: conn.reader,
                    control: control.clone(),
                    left_out: false,
                    say: Vec::new(),
                }),
                writer: Box::new(conn.writer),
                control,
            })
        }),
    }
}

/// The line over the server's first text.
fn banner(plan: &Plan) -> String {
    let mut s = match &plan.via {
        Some(v) => tr!(
            safety,
            "Through {via}: SSH protects the way to it; from there to {host} nothing is encrypted: everything you type, passwords included, can be read and changed on the way.",
            via = v.name,
            host = plan.host
        ),
        None => tr!(
            safety,
            "Connected to {host}. Nothing is encrypted and nothing proves the server: everything you type, passwords included, can be read and changed on the way.",
            host = plan.host
        ),
    };
    if plan.is_command() {
        s.push(' ');
        s.push_str(tr!(
            "The command gets no input, and Ctrl+C doesn't reach it: after you close this tab it may still be running on the server."
        ));
    }
    s
}

fn in_words(e: Error, plan: &Plan) -> io::Error {
    let refused = |kind, text: String| io::Error::new(kind, text);
    let port_text = |low: bool| -> &'static str {
        if low {
            tr!("The server may not trust this computer and this user name.")
        } else {
            tr!(
                "Either the server doesn't trust this computer and this user name, or it accepts only connections from ports below 1024, which this one didn't have."
            )
        }
    };
    match e {
        Error::Io(e) => e,
        Error::Bad(b) => refused(io::ErrorKind::InvalidInput, bad_words(b)),
        Error::ClosedAtOnce { low_port } => refused(
            io::ErrorKind::ConnectionRefused,
            tr!(
                "{host} closed the connection at once. {why}",
                host = plan.host,
                why = port_text(low_port)
            ),
        ),
        Error::Refused { said, low_port } => {
            let mut text = if said.is_empty() {
                tr!("{host} refused.", host = plan.host)
            } else {
                tr!("{host} refused: \"{said}\".", host = plan.host, said = said)
            };
            if plan.is_command() {
                text.push(' ');
                text.push_str(tr!(
                    "rsh knows no password: the server decides by address and name."
                ));
            }
            if !low_port {
                text.push(' ');
                text.push_str(port_text(false));
            }
            refused(io::ErrorKind::PermissionDenied, text)
        }
        Error::NoAnswer => refused(
            io::ErrorKind::TimedOut,
            tr!(
                "{host} took the connection but doesn't answer. Is it an rlogin or rsh server?",
                host = plan.host
            ),
        ),
    }
}

struct Ctl {
    control: Control,
}

impl StreamControl for Ctl {
    fn resize(&self, size: myxterm_terminal::Size) {
        // A failed write means the socket is gone; the reader reports it.
        let _ = self.control.resize(size.cols, size.rows);
    }
    fn set_read_timeout(&self, timeout: Option<Duration>) {
        let _ = self.control.set_read_timeout(timeout);
    }
    fn close(&self) {
        self.control.close()
    }
    /// rlogin takes four of the possible bytes for itself, so a file sent in the terminal could arrive damaged; a command
    /// has nobody to receive one.
    fn transfers(&self) -> bool {
        false
    }
}

/// The server's bytes, and a line of ours when typed bytes had to be left out.
struct Told {
    from: Reader,
    control: Arc<Ctl>,
    left_out: bool,
    say: Vec<u8>,
}

impl Read for Told {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.say.is_empty() {
            let n = self.from.read(buf)?;
            // What was left out is told with the answer of the server to the rest, and only behind a whole line: in the
            // middle of an escape sequence it would spoil both.
            self.left_out |= self.control.control.left_out() > 0;
            if self.left_out && n > 0 && buf[n - 1] == b'\n' {
                self.left_out = false;
                let text = tr!(
                    "MyXterm left out an \"s\": rlogin takes the characters before it, with it, as a window size."
                );
                self.say = format!("\r\x1b[2m{text}\x1b[0m\r\n").into_bytes();
            }
            return Ok(n);
        }
        let n = self.say.len().min(buf.len());
        buf[..n].copy_from_slice(&self.say[..n]);
        self.say.drain(..n);
        Ok(n)
    }
}

#[cfg(test)]
mod tests;
