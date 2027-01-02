//! What is synced, field by field, and the hash two computers compare.
//!
//! [`FIELDS`] is an allow list. A field that isn't in it never leaves this computer and is never taken from another one; a
//! test fails for a field of a session that nobody has decided about.

use crate::{names, sha};
use myxterm_sessions::agent_class::{EnvClass, LabelState, agent_class};
use myxterm_sessions::env_labels::{EnvLabel, EnvLabels};
use myxterm_sessions::look::Look;
use myxterm_sessions::{Entry, Kind, Origin};
use myxterm_snippets::Snippet;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::OnceLock;

/// The synced fields of one item, as nested JSON.
pub type Body = serde_json::Map<String, Value>;

pub const MAX_SESSIONS: usize = 20_000;
pub const MAX_FOLDERS: usize = 5_000;
const MAX_DEPTH: usize = 16;
const MAX_NAME: usize = 200;
const MAX_NOTES: usize = 64 * 1024;

/// How a change of a field is treated on the other computers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Col {
    /// Applied at once.
    Free,
    /// Applied unless the new name is one a person could take for another session's (M6).
    Name,
    /// Where the session goes: waits.
    Route,
    /// Weaker when it is set: setting it waits.
    On,
    /// A protection: clearing it waits.
    Off,
    /// The environment: waits when the session's class gets looser (M7).
    Env,
    /// Never leaves this computer.
    Local,
}

/// Every field of a session. `serial`, `log`, … stand for all below them.
pub const FIELDS: &[(&str, Col)] = &[
    ("id", Col::Local),
    ("name", Col::Name),
    ("folder", Col::Name),
    ("host", Col::Route),
    ("user", Col::Route),
    ("port", Col::Route),
    ("jump", Col::Route),
    ("kind", Col::Route),
    ("identity_file", Col::Local),
    ("environment", Col::Env),
    ("notes", Col::Free),
    ("agent_notes", Col::Local),
    ("credential", Col::Local),
    // What this computer's folder may give the session (SESS-002).
    ("own", Col::Local),
    ("agreed", Col::Local),
    ("team", Col::Local),
    ("ssh.compression", Col::Free),
    ("ssh.x11", Col::On),
    ("ssh.x11_trusted", Col::On),
    ("ssh.x11_own", Col::Local),
    ("ssh.agent_forwarding", Col::On),
    // Beside it, never by itself: "always" where it was "ask" is a question on the other computer, too.
    ("ssh.agent_forwarding_use", Col::On),
    ("ssh.agent_forwarding_keys", Col::Local),
    ("ssh.keepalive_secs", Col::Free),
    ("ssh.connect_timeout_secs", Col::Free),
    ("ssh.remote_command", Col::Local),
    ("ssh.engine", Col::Local),
    ("ssh.proxy_command", Col::Local),
    ("ssh.proxy.kind", Col::Route),
    ("ssh.proxy.host", Col::Route),
    ("ssh.proxy.port", Col::Route),
    ("ssh.proxy.username", Col::Route),
    ("ssh.proxy.credential", Col::Local),
    ("ssh.legacy.sha1_kex", Col::On),
    ("ssh.legacy.group1_kex", Col::On),
    ("ssh.legacy.ssh_rsa_host_key", Col::On),
    ("ssh.legacy.cbc_ciphers", Col::On),
    ("ssh.legacy.hmac_sha1", Col::On),
    ("ssh.legacy.rsa_sha1_signatures", Col::On),
    ("ssh.forwards", Col::Local),
    ("ssh.no_auto_reconnect", Col::Off),
    ("ssh.ask_sign_in", Col::Off),
    // Off means that a command runs on the host.
    ("ssh.no_monitor", Col::Off),
    ("ssh.files_only", Col::Free),
    ("ssh.certificate_file", Col::Local),
    // Values can be private, and names such as BASH_ENV run something.
    ("ssh.env", Col::Local),
    ("ssh.root_password.credential", Col::Local),
    ("ssh.root_password.keys", Col::Local),
    ("ssh.root_password.unsure", Col::Local),
    ("serial", Col::Local),
    ("working_dir", Col::Local),
    ("shell", Col::Local),
    ("wsl_distro", Col::Local),
    ("desktop.tunnel_via", Col::Route),
    ("desktop.fullscreen", Col::Free),
    ("desktop.cert_tofu", Col::On),
    ("desktop.embed", Col::Free),
    ("desktop.nla", Col::Off),
    ("desktop.legacy_graphics", Col::Free),
    ("desktop.require_tls", Col::Off),
    ("desktop.clipboard", Col::On),
    ("desktop.clipboard_on_click", Col::On),
    ("desktop.fast_picture", Col::Free),
    ("desktop.keep_alive_mins", Col::Free),
    ("desktop.blank_password", Col::On),
    ("desktop.sharp_picture", Col::Free),
    ("desktop.keyboard", Col::Free),
    ("desktop.play_sound", Col::On),
    // This computer's monitors.
    ("desktop.monitors", Col::Local),
    ("desktop.gateway.host", Col::Route),
    ("desktop.gateway.port", Col::Route),
    // The computer's password goes to the gateway too: part of the way, as in the app's `place::of`.
    ("desktop.gateway.same_user", Col::Route),
    ("desktop.gateway.user", Col::Route),
    ("desktop.gateway.credential", Col::Local),
    ("desktop.shared_folders", Col::Local),
    ("web.url", Col::Route),
    // Written only when it is plain FTP.
    ("ftp.mode", Col::On),
    ("ftp.anonymous", Col::On),
    ("ftp.folder", Col::Route),
    ("s3.service", Col::Route),
    ("s3.region", Col::Route),
    // Written only when it is http.
    ("s3.security", Col::On),
    ("s3.addressing", Col::Route),
    ("s3.bucket", Col::Route),
    ("s3.folder", Col::Route),
    // The command as for SSH; the name on this computer is one the server believes.
    ("rlogin", Col::Local),
    ("favorite", Col::Free),
    ("log", Col::Local),
    // What this computer has installed, and a program that runs on the host.
    ("mosh", Col::Local),
    ("terminal.bell", Col::Free),
    ("terminal.paste_line_ms", Col::Free),
    ("terminal.paste_block", Col::Free),
    ("terminal.paste_block_ms", Col::Free),
    ("terminal.paste_wait", Col::Free),
    // A file of this computer.
    ("terminal.picture", Col::Local),
    ("term", Col::Free),
    ("order", Col::Local),
    ("files_auto", Col::Free),
    ("look.tint", Col::Free),
    ("look.icon", Col::Free),
    ("look.background", Col::Free),
    ("look.cursor", Col::Free),
];

/// The column of a field path; `None` for a field this version doesn't know.
pub fn column(path: &str) -> Option<(&'static str, Col)> {
    static MAP: OnceLock<HashMap<&'static str, (&'static str, Col)>> = OnceLock::new();
    MAP.get_or_init(|| FIELDS.iter().map(|&(p, c)| (p, (p, c))).collect())
        .get(path)
        .copied()
}

/// Whether some field lies below `path`.
fn holds_fields(path: &str) -> bool {
    matches!(
        path,
        "ssh"
            | "ssh.proxy"
            | "ssh.legacy"
            | "desktop"
            | "desktop.gateway"
            | "web"
            | "ftp"
            | "s3"
            | "look"
            | "terminal"
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum What {
    Label,
    Folder,
    Session,
    Snippet,
}

impl What {
    fn prefix(self) -> &'static str {
        match self {
            What::Label => "label:",
            What::Folder => "folder:",
            What::Session => "session:",
            What::Snippet => "snippet:",
        }
    }

    pub fn key(self, id: &str) -> String {
        format!("{}{id}", self.prefix())
    }

    /// The kind and id of an item's key; `None` for one this version doesn't know.
    pub fn of(key: &str) -> Option<(What, &str)> {
        [What::Label, What::Folder, What::Session, What::Snippet]
            .into_iter()
            .find_map(|w| key.strip_prefix(w.prefix()).map(|id| (w, id)))
            .filter(|(_, id)| !id.is_empty())
    }
}

pub fn label_key(name: &str) -> String {
    What::Label.key(&name.trim().to_lowercase())
}

fn folder_key(path: &[String]) -> String {
    What::Folder.key(&path.join("/"))
}

/// JSON with sorted keys and no spaces: the same bytes on every computer (S8).
fn canon(v: &Value, out: &mut String) {
    match v {
        Value::Object(m) => {
            let mut keys: Vec<&String> = m.keys().collect();
            keys.sort_unstable();
            out.push('{');
            for (n, k) in keys.into_iter().enumerate() {
                if n > 0 {
                    out.push(',');
                }
                canon(&Value::String(k.clone()), out);
                out.push(':');
                canon(&m[k.as_str()], out);
            }
            out.push('}');
        }
        Value::Array(a) => {
            out.push('[');
            for (n, x) in a.iter().enumerate() {
                if n > 0 {
                    out.push(',');
                }
                canon(x, out);
            }
            out.push(']');
        }
        other => out.push_str(&other.to_string()),
    }
}

/// The hash of an item's synced fields. Fixed by a test vector: another value would make every item look edited.
pub fn hash(what: What, known: &Body) -> String {
    let mut s = what.prefix().to_owned();
    canon(&Value::Object(known.clone()), &mut s);
    sha(s.as_bytes())
}

fn is_nothing(v: &Value) -> bool {
    match v {
        Value::Null => true,
        Value::Array(a) => a.is_empty(),
        Value::Object(m) => m.is_empty(),
        _ => false,
    }
}

/// Parts `from` into the synced fields and all the rest.
fn split(prefix: &str, from: Body, known: &mut Body, rest: &mut Body) {
    for (k, v) in from {
        if is_nothing(&v) {
            continue;
        }
        let path = if prefix.is_empty() {
            k.clone()
        } else {
            format!("{prefix}.{k}")
        };
        match (column(&path), v) {
            (Some((_, Col::Local)), v) => {
                rest.insert(k, v);
            }
            (Some(_), v) => {
                known.insert(k, v);
            }
            (None, Value::Object(m)) if holds_fields(&path) => {
                let (mut a, mut b) = (Body::new(), Body::new());
                split(&path, m, &mut a, &mut b);
                if !a.is_empty() {
                    known.insert(k.clone(), Value::Object(a));
                }
                if !b.is_empty() {
                    rest.insert(k, Value::Object(b));
                }
            }
            (None, v) => {
                rest.insert(k, v);
            }
        }
    }
}

/// What of a record's body this version doesn't know.
pub fn unknown(what: What, body: &Body) -> Body {
    let keys: &[&str] = match what {
        What::Session => {
            let (mut known, mut rest) = (Body::new(), Body::new());
            split("", body.clone(), &mut known, &mut rest);
            return rest;
        }
        What::Folder => &FOLDER_KEYS,
        What::Label => &["name", "colour", "production_like"],
        What::Snippet => &["name", "text"],
    };
    let mut rest = body.clone();
    rest.retain(|k, v| !keys.contains(&k.as_str()) && !is_nothing(v));
    rest
}

/// `known` and what this version doesn't know, as one body.
pub fn with(known: &Body, rest: &Body) -> Body {
    let mut b = rest.clone();
    lay(&mut b, known);
    b
}

/// `over` on top of `base`, object by object.
fn lay(base: &mut Body, over: &Body) {
    for (k, v) in over {
        match (base.get_mut(k), v) {
            (Some(Value::Object(a)), Value::Object(b)) => lay(a, b),
            _ => {
                base.insert(k.clone(), v.clone());
            }
        }
    }
}

/// Every field of a session's body as (path, column, value).
pub fn leaves(b: &Body) -> BTreeMap<&'static str, (Col, Value)> {
    fn walk(prefix: &str, b: &Body, out: &mut BTreeMap<&'static str, (Col, Value)>) {
        for (k, v) in b {
            let path = if prefix.is_empty() {
                k.clone()
            } else {
                format!("{prefix}.{k}")
            };
            match (column(&path), v) {
                (Some((p, c)), v) => {
                    out.insert(p, (c, v.clone()));
                }
                (None, Value::Object(m)) => walk(&path, m, out),
                _ => {}
            }
        }
    }
    let mut out = BTreeMap::new();
    walk("", b, &mut out);
    out
}

/// The fields of a session or snippet that a change is judged by: all but the free ones.
pub fn guarded(what: What, body: &Body) -> Body {
    fn strip(prefix: &str, b: &mut Body) {
        b.retain(|k, v| {
            let path = if prefix.is_empty() {
                k.clone()
            } else {
                format!("{prefix}.{k}")
            };
            match (column(&path), v) {
                (Some((_, c)), _) => !matches!(c, Col::Free | Col::Local),
                (None, Value::Object(m)) if holds_fields(&path) => {
                    strip(&path, m);
                    !m.is_empty()
                }
                _ => false,
            }
        });
    }
    let mut b = body.clone();
    match what {
        What::Session => strip("", &mut b),
        _ => b.retain(|k, _| matches!(k.as_str(), "name" | "text")),
    }
    b
}

/// Why an item isn't synced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unfit {
    /// A local shell or a serial port: belongs to one computer.
    LocalKind,
    /// Belongs to a team folder: that brings it to every computer that has joined, and its questions are asked there.
    Team,
    /// Breaks a rule of the editor, or hides characters.
    Invalid(&'static str),
}

fn text_ok(s: &str, max: usize, what: &'static str) -> Result<(), Unfit> {
    let bad = s.chars().any(|c| c.is_control() || names::turns(c));
    if bad || s.chars().count() > max {
        return Err(Unfit::Invalid(what));
    }
    Ok(())
}

/// A name that goes to a program or a server: nothing invisible, not an option.
fn target_ok(s: &str, spaces: bool, what: &'static str) -> Result<(), Unfit> {
    let bad = |c: char| c.is_control() || names::hidden(c) || (c.is_whitespace() && !spaces);
    if s.len() > 1024 || s.starts_with('-') || s.chars().any(bad) {
        return Err(Unfit::Invalid(what));
    }
    Ok(())
}

/// An id as MyXterm makes them. One from a file may end up in a file's name or a log one day.
pub(crate) fn id_ok(id: &str) -> Result<(), Unfit> {
    let fine = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-');
    if id.is_empty() || id.len() > 64 || id.starts_with(['-', '.']) || !id.bytes().all(fine) {
        return Err(Unfit::Invalid("id"));
    }
    Ok(())
}

fn folder_ok(path: &[String]) -> Result<(), Unfit> {
    let same = |n: &String| myxterm_sessions::validate_folder_name(n).as_ref() == Ok(n);
    if path.len() > MAX_DEPTH || !path.iter().all(same) {
        return Err(Unfit::Invalid("folder"));
    }
    path.iter().try_for_each(|n| text_ok(n, 64, "folder"))
}

/// The rules of the session editor, for a session from a file.
fn check(e: &Entry) -> Result<(), Unfit> {
    if matches!(e.kind, Kind::Local | Kind::Serial) {
        return Err(Unfit::LocalKind);
    }
    if e.team.is_some() {
        return Err(Unfit::Team);
    }
    if e.name.trim().is_empty() {
        return Err(Unfit::Invalid("name"));
    }
    text_ok(&e.name, MAX_NAME, "name")?;
    folder_ok(&e.folder)?;
    target_ok(&e.host, false, "host")?;
    target_ok(e.user.as_deref().unwrap_or(""), true, "user")?;
    target_ok(e.jump.as_deref().unwrap_or(""), true, "jump")?;
    text_ok(e.environment.as_deref().unwrap_or(""), 64, "environment")?;
    let notes = e.notes.as_deref().unwrap_or("");
    let turned = |c: char| matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}');
    if notes.len() > MAX_NOTES
        || (notes.chars())
            .any(|c| turned(c) || (c.is_control() && !matches!(c, '\n' | '\r' | '\t')))
    {
        return Err(Unfit::Invalid("notes"));
    }
    if let Some(p) = &e.ssh.proxy
        && p.validate().is_err()
    {
        return Err(Unfit::Invalid("proxy"));
    }
    if let Some(g) = &e.desktop.gateway {
        target_ok(g.user.as_deref().unwrap_or(""), true, "gateway")?;
        g.validate().map_err(|_| Unfit::Invalid("gateway"))?;
    }
    if e.term
        .as_deref()
        .is_some_and(|t| !myxterm_sessions::valid_term(t))
    {
        return Err(Unfit::Invalid("term"));
    }
    if e.kind == Kind::Web && myxterm_sessions::web::parse_url(&e.web.url).is_err() {
        return Err(Unfit::Invalid("web address"));
    }
    if e.kind == Kind::S3 && e.s3.check(&e.host, e.port).is_err() {
        return Err(Unfit::Invalid("S3"));
    }
    text_ok(e.ftp.folder.as_deref().unwrap_or(""), 4096, "FTP folder")?;
    Ok(())
}

fn object<T: serde::Serialize>(v: &T) -> Body {
    match serde_json::to_value(v) {
        Ok(Value::Object(m)) => m,
        _ => Body::new(),
    }
}

/// The synced fields of a session here. `sync_id` gives the shared id of another session here (for `tunnel_via`).
pub fn session_body(e: &Entry, sync_id: &dyn Fn(&str) -> Option<String>) -> Result<Body, Unfit> {
    check(e)?;
    let (mut known, mut rest) = (Body::new(), Body::new());
    split("", object(e), &mut known, &mut rest);
    remap(&mut known, sync_id);
    if let Some(via) = (known.get("desktop")).and_then(|d| d.get("tunnel_via")) {
        id_ok(via.as_str().unwrap_or_default())?;
    }
    Ok(known)
}

fn remap(known: &mut Body, id: &dyn Fn(&str) -> Option<String>) {
    if let Some(Value::Object(d)) = known.get_mut("desktop")
        && let Some(Value::String(via)) = d.get_mut("tunnel_via")
        && let Some(new) = id(via)
    {
        *via = new;
    }
}

/// `base` with the synced fields replaced by those of `known`; all its local fields stay. `local_id` is the way back of
/// [`session_body`]'s `sync_id`.
pub fn put_session(
    base: &Entry,
    known: &Body,
    local_id: &dyn Fn(&str) -> Option<String>,
) -> Result<Entry, Unfit> {
    let (mut dropped, mut all) = (Body::new(), Body::new());
    split("", object(base), &mut dropped, &mut all);
    let mut known = known.clone();
    remap(&mut known, local_id);
    lay(&mut all, &known);
    if let Some(Value::Object(ssh)) = all.get_mut("ssh")
        && ssh.get("proxy").is_some_and(|p| p.get("host").is_none())
    {
        // The proxy went, the credential for it is of no use.
        ssh.remove("proxy");
    }
    if let Some(Value::Object(d)) = all.get_mut("desktop")
        && d.get("gateway").is_some_and(|g| g.get("host").is_none())
    {
        d.remove("gateway");
    }
    all.entry("host")
        .or_insert_with(|| Value::String(String::new()));
    let mut e: Entry =
        serde_json::from_value(Value::Object(all)).map_err(|_| Unfit::Invalid("format"))?;
    e.origin = Origin::Saved;
    if e.kind == Kind::Web {
        e.host = myxterm_sessions::web::parse_url(&e.web.url)
            .map(|u| u.host)
            .unwrap_or_default();
    }
    check(&e)?;
    Ok(e)
}

const FOLDER_KEYS: [&str; 3] = ["tint", "icon", "heading"];

fn folder_body(look: Option<&Look>) -> Body {
    let mut b = look.map(object).unwrap_or_default();
    b.retain(|k, v| FOLDER_KEYS.contains(&k.as_str()) && v.is_string());
    b
}

/// A folder's look with the synced keys replaced; its place among its siblings and unknown keys stay.
pub fn put_look(base: Option<&Look>, known: &Body) -> Look {
    let mut b = base.map(object).unwrap_or_default();
    b.retain(|k, _| !FOLDER_KEYS.contains(&k.as_str()));
    lay(&mut b, known);
    serde_json::from_value(Value::Object(b)).unwrap_or_default()
}

/// An item from a file, checked and brought into the form this version hashes.
#[derive(Debug, Clone, PartialEq)]
pub struct Normal {
    pub known: Body,
    /// What this version doesn't know: passed on, never applied.
    pub rest: Body,
    pub hash: String,
    pub name: String,
}

/// Checks the body of the item `key` as it came from a file.
pub fn normal(what: What, id: &str, body: &Body) -> Result<Normal, Unfit> {
    let bad = |_| Unfit::Invalid("format");
    let of = |known: Body, rest: Body, name: String| Normal {
        hash: hash(what, &known),
        known,
        rest,
        name,
    };
    let keep = |body: &Body, keys: &[&str]| -> (Body, Body) {
        (body.clone().into_iter())
            .filter(|(_, v)| !is_nothing(v))
            .partition(|(k, _)| keys.contains(&k.as_str()))
    };
    match what {
        What::Session => {
            id_ok(id)?;
            let (mut known, mut rest) = (Body::new(), Body::new());
            split("", body.clone(), &mut known, &mut rest);
            let base = Entry {
                id: id.to_owned(),
                ..Entry::default()
            };
            let e = put_session(&base, &known, &|_| None)?;
            let known = session_body(&e, &|_| None)?;
            Ok(of(known, rest, e.name))
        }
        What::Folder => {
            let path = folder_path(id);
            folder_ok(&path)?;
            let (known, rest) = keep(body, &FOLDER_KEYS);
            for v in known.values() {
                text_ok(v.as_str().ok_or(Unfit::Invalid("format"))?, 64, "folder")?;
            }
            Ok(of(known, rest, path.last().cloned().unwrap_or_default()))
        }
        What::Label => {
            let (known, rest) = keep(body, &["name", "colour", "production_like"]);
            let l: EnvLabel = serde_json::from_value(Value::Object(known)).map_err(bad)?;
            let l = (EnvLabels::new(vec![l]).ok())
                .and_then(|l| l.labels().first().cloned())
                .ok_or(Unfit::Invalid("label"))?;
            if label_key(&l.name) != What::Label.key(id) {
                return Err(Unfit::Invalid("label"));
            }
            Ok(of(object(&l), rest, l.name))
        }
        What::Snippet => {
            id_ok(id)?;
            let (known, rest) = keep(body, &["name", "text"]);
            let field = |k: &str| known.get(k).and_then(Value::as_str).unwrap_or_default();
            let (name, text) = (field("name").to_owned(), field("text").to_owned());
            if known.len() != 2
                || myxterm_snippets::clean(&name, &text) != Ok((name.clone(), text.clone()))
            {
                return Err(Unfit::Invalid("snippet"));
            }
            text_ok(&name, MAX_NAME, "name")?;
            if text.chars().any(names::turns) {
                return Err(Unfit::Invalid("snippet"));
            }
            Ok(of(known, rest, name))
        }
    }
}

pub fn folder_path(id: &str) -> Vec<String> {
    id.split('/').map(str::to_owned).collect()
}

fn snippet_body(s: &Snippet) -> Body {
    let mut b = object(s);
    b.remove("id");
    b
}

/// What is on this computer, read from its files.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Local {
    pub sessions: Vec<Entry>,
    /// Folders with a record of their own.
    pub folders: Vec<Vec<String>>,
    pub looks: Vec<(Vec<String>, Look)>,
    pub labels: EnvLabels,
    pub snippets: Vec<Snippet>,
}

/// One item as it is here.
#[derive(Debug, Clone, PartialEq)]
pub struct Here {
    pub known: Body,
    pub hash: String,
    pub name: String,
    /// Its place in the list of [`Local`] (sessions and snippets).
    pub at: usize,
}

/// The items here, by key.
#[derive(Debug, Clone, Default)]
pub struct Index {
    pub items: BTreeMap<String, Here>,
    /// Present here and not synced: key and name.
    pub skipped: BTreeMap<String, String>,
    /// Of those: local shells and serial ports.
    pub local_kinds: usize,
    /// Of those: sessions of a team folder.
    pub teams: usize,
}

impl Index {
    pub fn hash(&self, key: &str) -> Option<&str> {
        self.items.get(key).map(|h| h.hash.as_str())
    }
}

/// Ids of sessions that are linked under another id (local id to shared id).
pub type Links = BTreeMap<String, String>;

/// The shared id of a session here.
pub fn shared<'a>(links: &'a Links, id: &'a str) -> &'a str {
    links.get(id).map_or(id, String::as_str)
}

impl Local {
    pub fn index(&self, links: &Links) -> Index {
        let sync_id = |id: &str| links.get(id).cloned();
        let mut out = Index::default();
        for (at, e) in self.sessions.iter().enumerate() {
            let key = What::Session.key(shared(links, &e.id));
            let fit = id_ok(shared(links, &e.id)).and_then(|()| session_body(e, &sync_id));
            match fit {
                Ok(known) if !out.items.contains_key(&key) => {
                    out.items.insert(
                        key,
                        Here {
                            hash: hash(What::Session, &known),
                            known,
                            name: e.name.clone(),
                            at,
                        },
                    );
                }
                why => {
                    out.local_kinds += usize::from(why == Err(Unfit::LocalKind));
                    out.teams += usize::from(why == Err(Unfit::Team));
                    out.skipped.insert(key, e.name.clone());
                }
            }
        }
        let looks: HashMap<&Vec<String>, &Look> = self.looks.iter().map(|(p, l)| (p, l)).collect();
        let paths: BTreeSet<&Vec<String>> =
            (self.folders.iter()).chain(looks.keys().copied()).collect();
        for path in paths {
            let known = folder_body(looks.get(path).copied());
            let name = path.last().cloned().unwrap_or_default();
            if path.is_empty() || folder_ok(path).is_err() {
                out.skipped.insert(folder_key(path), name);
                continue;
            }
            let hash = hash(What::Folder, &known);
            let here = Here {
                known,
                hash,
                name,
                at: 0,
            };
            out.items.insert(folder_key(path), here);
        }
        for (at, l) in self.labels.labels().iter().enumerate() {
            let known = object(l);
            let here = Here {
                hash: hash(What::Label, &known),
                known,
                name: l.name.clone(),
                at,
            };
            out.items.insert(label_key(&l.name), here);
        }
        for (at, s) in self.snippets.iter().enumerate() {
            let known = snippet_body(s);
            let key = What::Snippet.key(&s.id);
            match normal(What::Snippet, &s.id, &known) {
                Ok(n) => {
                    let here = Here {
                        known: n.known,
                        hash: n.hash,
                        name: n.name,
                        at,
                    };
                    out.items.insert(key, here);
                }
                Err(_) => {
                    out.skipped.insert(key, s.name.clone());
                }
            }
        }
        out
    }

    /// The session here with this shared id.
    pub fn session<'a>(&'a self, links: &Links, shared_id: &str) -> Option<&'a Entry> {
        self.sessions
            .iter()
            .find(|e| shared(links, &e.id) == shared_id)
    }
}

/// What the PROD guards and the rules for AI agents make of an environment, with the labels of this computer.
pub fn class(env: Option<&str>, labels: &EnvLabels) -> (bool, EnvClass) {
    let prod = env
        .is_some_and(|e| myxterm_sessions::is_prod_alias(e) || labels.is_production_like(e.trim()));
    (prod, agent_class(env, LabelState::Loaded(labels)))
}

/// Whether `after` guards less than `before` (M7).
pub fn looser(before: (bool, EnvClass), after: (bool, EnvClass)) -> bool {
    (before.0 && !after.0) || after.1.looser_than(before.1)
}

/// The environment in a session's body.
pub fn env(known: &Body) -> Option<&str> {
    known.get("environment").and_then(Value::as_str)
}

/// What a session here has that the synced fields don't show (M8). `Forwards`, `SharedFolders`, `Variables`, `Tunnels`: how
/// many.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Add {
    Credential,
    /// The password it may send to `su` or `sudo`.
    RootPassword,
    ProxyCredential,
    /// The password for the Remote Desktop Gateway.
    GatewayCredential,
    KeyFile,
    AgentForwarding,
    TrustedX11,
    /// MyXterm's own X server is on for it.
    OwnXServer,
    Forwards(usize),
    /// A command, or the path of a mosh-server.
    StartCommand,
    ProxyCommand,
    SharedFolders(usize),
    Variables(usize),
    /// Tunnels of the Tunnels page that go through it.
    Tunnels(usize),
}

impl Add {
    /// Would be lost, or stop working, if another computer's deletion took the session away.
    pub fn is_kept_here(&self) -> bool {
        matches!(
            self,
            Add::Credential
                | Add::RootPassword
                | Add::ProxyCredential
                | Add::GatewayCredential
                | Add::Forwards(_)
                | Add::StartCommand
                | Add::ProxyCommand
                | Add::Tunnels(_)
        )
    }
}

pub fn adds(e: &Entry) -> Vec<Add> {
    let s = &e.ssh;
    let mut out = Vec::new();
    let mut add = |on: bool, a: Add| {
        if on {
            out.push(a);
        }
    };
    add(e.credential.is_some(), Add::Credential);
    add(s.root_password.is_some(), Add::RootPassword);
    let proxy = s.proxy.as_ref().is_some_and(|p| p.credential.is_some());
    add(proxy, Add::ProxyCredential);
    let gateway = e.desktop.gateway.as_ref();
    add(
        gateway.is_some_and(|g| g.credential.is_some()),
        Add::GatewayCredential,
    );
    add(
        e.identity_file.is_some() || s.certificate_file.is_some(),
        Add::KeyFile,
    );
    add(s.agent_forwarding, Add::AgentForwarding);
    add(s.x11 && s.x11_trusted, Add::TrustedX11);
    add(s.x11 && s.x11_own.is_some(), Add::OwnXServer);
    add(!s.forwards.is_empty(), Add::Forwards(s.forwards.len()));
    let command =
        (s.remote_command.as_ref().or(e.rlogin.command.as_ref())).or(e.mosh.server.as_ref());
    add(command.is_some(), Add::StartCommand);
    add(!s.proxy_command.is_empty(), Add::ProxyCommand);
    let folders = e.desktop.shared_folders.len();
    add(folders > 0, Add::SharedFolders(folders));
    add(!s.env.is_empty(), Add::Variables(s.env.len()));
    out
}

/// A proxy command here: the other computers don't get it and must be told.
pub const HAS_PROXY_COMMAND: &str = "proxy_command";

/// Names of local-only fields the sender has set, without values.
pub fn has(e: &Entry) -> Vec<String> {
    let s = &e.ssh;
    [
        (!s.proxy_command.is_empty(), HAS_PROXY_COMMAND),
        (
            s.remote_command.is_some() || e.rlogin.command.is_some(),
            "remote_command",
        ),
        (!s.forwards.is_empty(), "forwards"),
    ]
    .into_iter()
    .filter(|(on, _)| *on)
    .map(|(_, n)| n.to_owned())
    .collect()
}
