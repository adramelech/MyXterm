//! One session's file, and the few fields of a session that are shared.

use crate::canon::{self, BadForm};
use crate::keys::{For, Key, Private};
use crate::{is_hex, sha};
use myxterm_sessions::{Entry, Kind, web};
use myxterm_sync::names::turns;
use serde::{Deserialize, Serialize};
use toml::{Table, Value};

/// The largest file of a session.
pub const MAX_FILE: usize = 64 << 10;
pub const VERSION: i64 = 1;
/// The most a session's number may go up at once: else one writer could leave no number to the others (review S5).
pub const MAX_STEP: u64 = 1 << 20;
const MAX_NOTES: usize = 32 << 10;
const MAX_NAME: usize = 200;
const MAX_FOLDERS: usize = 16;
const MAX_HOPS: usize = 8;

/// What a team shares of a session. What isn't here never leaves the computer.
///
/// `None` in `environment`, `notes`, `user`, `term`, `keepalive_secs` and `connect_timeout_secs`: the team says nothing, so
/// what the person has there is theirs.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Shared {
    pub name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub folder: Vec<String>,
    pub kind: Kind,
    /// Empty for a web session, whose address says it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub host: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jump: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment: Option<String>,
    /// It is PROD on the computer of whoever shared it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub production: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub term: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keepalive_secs: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connect_timeout_secs: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
}

const FIELDS: [&str; 14] = [
    "name",
    "folder",
    "kind",
    "host",
    "port",
    "jump",
    "user",
    "url",
    "environment",
    "production",
    "term",
    "keepalive_secs",
    "connect_timeout_secs",
    "notes",
];

/// Why something can't be shared, or isn't taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unfit {
    /// A kind of session that isn't shared (yet).
    Kind,
    Name,
    Folder,
    Host,
    Port,
    Jump,
    User,
    Address,
    Environment,
    Notes,
    /// Terminal type or a time.
    Option,
    /// It goes through a proxy or gateway, or another session.
    Through,
}

/// One hop of a jump chain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hop<'a> {
    pub user: Option<&'a str>,
    /// Host and port as written, brackets included.
    pub at: &'a str,
}

/// The hops of `jump`.
pub fn hops(jump: &str) -> impl Iterator<Item = Hop<'_>> {
    jump.split(',').map(|h| {
        let h = h.trim();
        match h.rsplit_once('@') {
            Some((u, at)) => Hop { user: Some(u), at },
            None => Hop { user: None, at: h },
        }
    })
}

/// `jump` with the user of each hop as `f` says.
pub fn map_hops(jump: &str, f: impl Fn(Hop<'_>) -> Option<String>) -> String {
    let all: Vec<String> = hops(jump)
        .map(|h| match f(h) {
            Some(u) => format!("{u}@{}", h.at),
            None => h.at.to_owned(),
        })
        .collect();
    all.join(",")
}

/// As `connect::valid_host` in the app: letters and digits of ASCII, so no two that look alike.
fn host_ok(h: &str) -> bool {
    !h.is_empty()
        && h.len() <= 253
        && !h.starts_with('-')
        && (h.chars())
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ':' | '%'))
}

fn user_ok(u: &str) -> bool {
    let bad = |c: char| {
        c.is_control() || myxterm_sync::names::hidden(c) || "\"'`$&|;<>(){},!*?~#".contains(c)
    };
    !u.trim().is_empty() && u.len() <= 128 && !u.starts_with('-') && !u.chars().any(bad)
}

/// The host of a hop written as `host`, `host:port` or `[v6]:port`.
pub fn hop_host(at: &str) -> Option<&str> {
    let (host, port) = if let Some(rest) = at.strip_prefix('[') {
        let (h, p) = rest.split_once(']')?;
        (h, p.strip_prefix(':').or(p.is_empty().then_some("22"))?)
    } else {
        match at.split_once(':') {
            Some((h, p)) => (h, p),
            None => (at, "22"),
        }
    };
    let port_ok = port.parse::<u16>().is_ok_and(|p| p != 0);
    (host_ok(host) && port_ok).then_some(host)
}

impl Shared {
    /// The rules of the session editor and some more, for a session from anywhere.
    pub fn check(&self) -> Result<(), Unfit> {
        let line = |s: &str, max: usize| {
            s.chars().count() <= max && !s.chars().any(|c| c.is_control() || turns(c))
        };
        let need = |ok: bool, why| if ok { Ok(()) } else { Err(why) };
        let kinds = matches!(
            self.kind,
            Kind::Ssh | Kind::Mosh | Kind::Telnet | Kind::Rdp | Kind::Vnc | Kind::Web
        );
        need(kinds, Unfit::Kind)?;
        need(
            !self.name.trim().is_empty() && line(&self.name, MAX_NAME),
            Unfit::Name,
        )?;
        let folder =
            |n: &String| myxterm_sessions::validate_folder_name(n).as_ref() == Ok(n) && line(n, 64);
        let folders = self.folder.len() <= MAX_FOLDERS && self.folder.iter().all(folder);
        need(folders, Unfit::Folder)?;
        if self.kind == Kind::Web {
            let url = self.url.as_deref().map(web::parse_url);
            need(matches!(url, Some(Ok(_))), Unfit::Address)?;
            need(self.host.is_empty() && self.port.is_none(), Unfit::Host)?;
        } else {
            need(self.url.is_none(), Unfit::Address)?;
            need(host_ok(&self.host), Unfit::Host)?;
        }
        need(self.port != Some(0), Unfit::Port)?;
        if let Some(j) = &self.jump {
            let hop = |h: Hop<'_>| {
                hop_host(h.at).is_some() && h.user.is_none_or(|u| user_ok(u) && !u.contains(' '))
            };
            // `hops` trims each one, so a tab or a line break around a hop has to be refused here: it would reach the screen.
            let plain = !j.contains("  ") && !j.chars().any(|c| c.is_whitespace() && c != ' ');
            let ok =
                self.kind == Kind::Ssh && plain && hops(j).count() <= MAX_HOPS && hops(j).all(hop);
            need(ok, Unfit::Jump)?;
        }
        need(self.user.as_deref().is_none_or(user_ok), Unfit::User)?;
        let env = self.environment.as_deref();
        need(
            env.is_none_or(|e| !e.trim().is_empty() && line(e, 64)),
            Unfit::Environment,
        )?;
        let times = [self.keepalive_secs, self.connect_timeout_secs];
        let options = (self.term.as_deref()).is_none_or(myxterm_sessions::valid_term)
            && times.iter().flatten().all(|s| (1..=3600).contains(s));
        need(options, Unfit::Option)?;
        let notes = |n: &String| {
            let bad = |c: char| turns(c) || (c.is_control() && !matches!(c, '\n' | '\r' | '\t'));
            n.len() <= MAX_NOTES && !n.chars().any(bad)
        };
        need(self.notes.as_ref().is_none_or(notes), Unfit::Notes)
    }

    /// What the team would get of a session here. `folder`: its folder inside the team's. User names, notes and the query of
    /// a web address stay out: the caller adds what the person ticked.
    pub fn of(e: &Entry, folder: &[String], production: bool) -> Result<Shared, Unfit> {
        let ssh = matches!(e.kind, Kind::Ssh);
        let through = e.ssh.proxy.is_some()
            || !e.ssh.proxy_command.is_empty()
            || e.desktop.tunnel_via.is_some()
            || (e.kind == Kind::Rdp && e.desktop.gateway.is_some());
        if through {
            return Err(Unfit::Through);
        }
        let web = e.kind == Kind::Web;
        let some = |s: &Option<String>| {
            (s.as_deref().map(str::trim).filter(|s| !s.is_empty())).map(str::to_owned)
        };
        let url = web.then(|| web::parse_url(&e.web.url).map(|u| u.shown));
        let terminal = matches!(e.kind, Kind::Ssh | Kind::Mosh | Kind::Telnet);
        let s = Shared {
            name: e.name.trim().to_owned(),
            folder: folder.to_vec(),
            kind: e.kind,
            host: if web {
                String::new()
            } else {
                e.host.trim().to_owned()
            },
            port: e.port.filter(|_| !web),
            jump: some(&e.jump)
                .filter(|_| ssh)
                .map(|j| map_hops(&j, |_| None)),
            user: None,
            url: url.transpose().map_err(|_| Unfit::Address)?,
            environment: some(&e.environment),
            production,
            term: e.term.clone().filter(|_| terminal),
            keepalive_secs: e.ssh.keepalive_secs.filter(|_| ssh),
            connect_timeout_secs: e.ssh.connect_timeout_secs.filter(|_| ssh),
            notes: None,
        };
        s.check()?;
        Ok(s)
    }

    /// Where it goes and as whom: a change of this waits for the person.
    pub fn place(&self) -> (Kind, &str, Option<u16>, Option<&str>, Option<&str>) {
        (
            self.kind,
            &self.host,
            self.port,
            self.jump.as_deref(),
            self.url.as_deref(),
        )
    }
}

/// Words that say that a secret stands beside them.
const TELLS: [&str; 12] = [
    "password",
    "passwd",
    "passphrase",
    "pwd",
    "pw:",
    "pw=",
    "secret",
    "private key",
    "token",
    "api key",
    "apikey",
    "enable:",
];

/// Whether a text looks as if it held a secret. The second net only: people write secrets in many ways (review S1).
pub fn tells_a_secret(text: &str) -> bool {
    let t = text.to_lowercase();
    TELLS.iter().any(|w| t.contains(w)) || t.contains("://") && t.contains('@')
}

/// A session's file, checked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Doc {
    pub id: String,
    pub rev: u64,
    pub name: String,
    /// `None`: it was removed from the team.
    pub body: Option<Shared>,
    /// Whose key: whether that person is in the team is for the list to say.
    pub by: Key,
    /// A claim.
    pub time: u64,
    pub hash: String,
    /// Fields this version doesn't know: such a file is never signed again here.
    #[serde(default)]
    pub unknown: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BadDoc {
    Format,
    Newer,
    /// Of another team, or no team's.
    Team,
    /// Not signed, or changed after it was signed.
    Unsigned,
    Unfit(Unfit),
}

impl From<BadForm> for BadDoc {
    fn from(_: BadForm) -> BadDoc {
        BadDoc::Format
    }
}

/// The name of the file of the session `id`; `None` for an id we didn't make.
pub fn file_name(id: &str) -> Option<String> {
    is_hex(id, 16).then(|| format!("{id}.toml"))
}

impl Doc {
    /// Reads a file of the team `team`.
    pub fn parse(bytes: &[u8], team: &str) -> Result<Doc, BadDoc> {
        if bytes.len() > MAX_FILE {
            return Err(BadDoc::Format);
        }
        let mut t = canon::parse(bytes)?;
        match t.get("version").and_then(Value::as_integer) {
            Some(VERSION) => {}
            Some(v) if v > VERSION => return Err(BadDoc::Newer),
            _ => return Err(BadDoc::Format),
        }
        if t.get("team").and_then(Value::as_str) != Some(team) {
            return Err(BadDoc::Team);
        }
        let Some(Value::Table(signed)) = t.get_mut("signed") else {
            return Err(BadDoc::Unsigned);
        };
        let Some(Value::String(sig)) = signed.remove("sig") else {
            return Err(BadDoc::Unsigned);
        };
        let by = (signed.get("key").and_then(Value::as_str)).and_then(Key::parse);
        let by = by.ok_or(BadDoc::Unsigned)?;
        let time = signed.get("time").and_then(Value::as_integer);
        let text = canon::canon(&t)?;
        if !by.verifies(For::Session, &text, &sig) {
            return Err(BadDoc::Unsigned);
        }
        let int = |v: Option<i64>| v.and_then(|v| u64::try_from(v).ok()).ok_or(BadDoc::Format);
        let (time, rev) = (int(time)?, int(t.get("rev").and_then(Value::as_integer))?);
        let id = t
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        if !is_hex(&id, 16) || rev == 0 {
            return Err(BadDoc::Format);
        }
        let more =
            |t: &Table, known: &[&str]| t.keys().filter(|k| !known.contains(&k.as_str())).count();
        let mut unknown = more(
            &t,
            &[
                "version", "team", "id", "rev", "removed", "session", "signed",
            ],
        );
        if let Some(Value::Table(s)) = t.get("signed") {
            unknown += more(s, &["key", "time"]);
        }
        let Some(Value::Table(s)) = t.remove("session") else {
            return Err(BadDoc::Format);
        };
        let removed = match t.get("removed") {
            None => false,
            Some(Value::Boolean(b)) => *b,
            Some(_) => return Err(BadDoc::Format),
        };
        let name = s
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let body = if removed {
            let only = Shared {
                name: name.clone(),
                host: "x".into(),
                ..Shared::default()
            };
            only.check().map_err(BadDoc::Unfit)?;
            unknown += more(&s, &["name"]);
            None
        } else {
            unknown += more(&s, &FIELDS);
            let b: Shared = Value::Table(s).try_into().map_err(|_| BadDoc::Format)?;
            b.check().map_err(BadDoc::Unfit)?;
            Some(b)
        };
        Ok(Doc {
            id,
            rev,
            name,
            body,
            by,
            time,
            hash: sha(text.as_bytes()),
            unknown,
        })
    }

    /// The file for a session (`Ok`) or for the removal of one (`Err`: its name), and what everybody reads out of it.
    pub fn write(
        team: &str,
        id: &str,
        rev: u64,
        body: Result<&Shared, &str>,
        by: &Private,
        time: u64,
    ) -> Result<(Vec<u8>, Doc), BadDoc> {
        let int = |v: u64| {
            i64::try_from(v)
                .map(Value::Integer)
                .map_err(|_| BadDoc::Format)
        };
        let mut t = Table::new();
        t.insert("version".into(), Value::Integer(VERSION));
        t.insert("team".into(), Value::String(team.to_owned()));
        t.insert("id".into(), Value::String(id.to_owned()));
        t.insert("rev".into(), int(rev)?);
        let s = match body {
            Ok(b) => Table::try_from(b).map_err(|_| BadDoc::Format)?,
            Err(name) => {
                t.insert("removed".into(), Value::Boolean(true));
                Table::from_iter([("name".to_owned(), Value::String(name.to_owned()))])
            }
        };
        t.insert("session".into(), Value::Table(s));
        let mut signed = Table::new();
        signed.insert("key".into(), Value::String(by.key().to_string()));
        signed.insert("time".into(), int(time)?);
        t.insert("signed".into(), Value::Table(signed.clone()));
        let sig = by.sign(For::Session, &canon::canon(&t)?);
        signed.insert("sig".into(), Value::String(sig));
        t.insert("signed".into(), Value::Table(signed));
        let text = toml::to_string(&t).map_err(|_| BadDoc::Format)?;
        let bytes = format!("# A session of a MyXterm team. Signed: change it in MyXterm.\n{text}")
            .into_bytes();
        let doc = Doc::parse(&bytes, team)?;
        Ok((bytes, doc))
    }
}

/// Signs a file's text as it is (tests: what a newer version would write).
#[doc(hidden)]
pub fn sign_again(text: &str, by: &Private) -> Option<Vec<u8>> {
    let mut t = canon::parse(text.as_bytes()).ok()?;
    let signed = t.get_mut("signed")?.as_table_mut()?;
    signed.remove("sig");
    signed.insert("key".into(), Value::String(by.key().to_string()));
    let sig = by.sign(For::Session, &canon::canon(&t).ok()?);
    (t.get_mut("signed")?.as_table_mut()?).insert("sig".into(), Value::String(sig));
    Some(toml::to_string(&t).ok()?.into_bytes())
}
