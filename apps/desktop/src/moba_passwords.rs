//! "Passwords from MobaXterm" (VAULT-103, `docs/design/MOBAXTERM_SECRETS_IMPORT.md`): after the sessions of a
//! `MobaXterm.ini` are saved, a sheet asks for the MobaXterm master password and copies the passwords those sessions
//! name into the OS keychain.
//!
//! - Only passwords that a session of this same file names (`[name]` in its user field), or that were saved for its own
//!   SSH login (user, host and port), and only for the hosts of those sessions. A crafted file can give passwords to its own sessions and to nothing else.
//! - The master password goes from its field into the key and is wiped; the key lives until the sheet closes. A password
//!   is in plain text for as long as it takes to check it, and once more to store it.
//! - Every one is marked as imported: MyXterm asks before the first use, until a server has accepted it. See
//!   [`myxterm_vault::credentials::IndexEntry::imported`].
//! - An installed MobaXterm keeps its passwords in the registry: the sheet asks for an exported `.reg` file.
//! - The passwords of Xshell's session files take the same way ([`xshell`], SESS-133).

use crate::secure_input::SecureInput;
use crate::theme::{self, c, color, size};
use crate::type_ahead::Pause;
use crate::workspace::Workspace;
use gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight, KeyDownEvent, Task,
    Window, div, prelude::*, px,
};
use myxterm_l10n::tr;
use myxterm_moba_secrets::{Check, Form, Key, Sealed};
use myxterm_sessions::moba_saved::{self, RegError, Saved};
use myxterm_sessions::{Entry, Source, mobaxterm};
use myxterm_vault::{Credential, Kind, Secret};
use myxterm_xshell_secrets as xshell_secrets;
use std::collections::BTreeMap;
use std::sync::Arc;
use zeroize::{Zeroize, Zeroizing};

pub(crate) mod xshell;

/// The program the passwords come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Program {
    MobaXterm,
    Xshell,
}

/// A password as its file has it: encrypted.
#[derive(Debug)]
enum Value {
    MobaXterm(Sealed),
    Xshell(xshell_secrets::Sealed),
}

/// The key made from the typed master password. Both kinds are wiped on drop, and neither prints.
#[derive(Debug)]
enum Opener {
    MobaXterm(Key),
    Xshell(xshell_secrets::Key),
}

impl Opener {
    fn open(&self, value: &Value) -> Option<Zeroizing<Vec<u8>>> {
        match (self, value) {
            (Opener::MobaXterm(key), Value::MobaXterm(s)) => key.open(s).ok(),
            (Opener::Xshell(key), Value::Xshell(s)) => key.open(s).ok(),
            _ => None,
        }
    }
}

/// Hosts of one credential; a password used by more is stored more than once.
const HOSTS: usize = 64;
/// Characters in the name of a credential.
const LABEL: usize = 128;
/// What writes the file of an installed MobaXterm. The same in the command prompt and in PowerShell.
const EXPORT: &str = r"reg export HKCU\Software\Mobatek\MobaXterm MobaXterm.reg";

/// The entry of the file that holds a session's password.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Named {
    /// `[name]` in the session's user field.
    Credential(String),
    /// Saved for this login on this host ([`moba_saved::ssh_name`]).
    Login(String),
    /// Xshell: the session's file holds it.
    Own(xshell_secrets::Sealed),
}

impl Named {
    /// The user and the value in the file.
    fn find<'a>(&self, saved: &'a Saved, of: &'a Entry) -> Option<(&'a str, &'a str)> {
        match self {
            Named::Credential(n) => {
                (saved.credential_named(n)).map(|c| (c.user.as_str(), c.value.as_str()))
            }
            Named::Login(n) => (of.user.as_deref()).zip(saved.hosts.get(n).map(String::as_str)),
            Named::Own(_) => None,
        }
    }

    /// Names that are one entry of the file.
    fn key(&self) -> Named {
        match self {
            Named::Credential(n) => Named::Credential(n.to_lowercase()),
            Named::Login(_) | Named::Own(_) => self.clone(),
        }
    }
}

/// The login an SSH session of the file would have a password saved for.
fn login_of(e: &Entry) -> Option<Named> {
    let user = e
        .user
        .as_deref()
        .filter(|_| e.kind == myxterm_sessions::Kind::Ssh)?;
    let name = moba_saved::ssh_name(user, e.host.trim(), e.port.unwrap_or(22));
    Some(Named::Login(name))
}

/// What a MobaXterm file, or the session files of Xshell, offer besides the sessions.
#[derive(Debug, Clone)]
pub(crate) struct Offer {
    pub(crate) from: Program,
    /// MobaXterm's lists; empty for Xshell.
    saved: Saved,
    /// The sessions that name a saved credential, as the file has them, and that name.
    refs: Vec<(Entry, Named)>,
    /// Ids of sessions that were saved before this import.
    earlier: std::collections::HashSet<String>,
    /// Others may be able to change the session files (Xshell).
    others: bool,
}

impl Offer {
    /// `None`: nothing in the file that this sheet could import.
    pub(crate) fn new(
        saved: Saved,
        refs: Vec<(String, String)>,
        entries: &[Entry],
    ) -> Option<Offer> {
        let usable = |e: &Entry, name: &Named| {
            let v = name.find(&saved, e).map(|(_, v)| Sealed::parse(v));
            saved.in_registry || matches!(v, Some(Ok(_)))
        };
        let by_id: std::collections::HashMap<&str, &Entry> =
            entries.iter().map(|e| (e.id.as_str(), e)).collect();
        // A session that names a credential doesn't have a user of its own.
        let named: std::collections::HashSet<String> =
            refs.iter().map(|(id, _)| id.clone()).collect();
        let own = (entries.iter())
            .filter(|e| !named.contains(&e.id))
            .filter_map(|e| Some((e.clone(), login_of(e)?)));
        let refs: Vec<(Entry, Named)> = refs
            .into_iter()
            .filter_map(|(id, name)| {
                Some(((*by_id.get(id.as_str())?).clone(), Named::Credential(name)))
            })
            .chain(own)
            .filter(|(e, name)| usable(e, name))
            .collect();
        (!refs.is_empty()).then_some(Offer {
            from: Program::MobaXterm,
            saved,
            refs,
            earlier: Default::default(),
            others: false,
        })
    }

    /// Before the import is saved: remembers which sessions are there already.
    pub(crate) fn saved_before(&mut self, store: &myxterm_sessions::Store) {
        let ids = self.refs.iter().map(|(e, _)| &e.id);
        self.earlier = ids.filter(|id| store.get(id).is_some()).cloned().collect();
    }

    /// The saved sessions that could take a password now.
    pub(crate) fn targets(&self, now: &myxterm_sessions::Store) -> Vec<Target> {
        let prod = crate::place::ProdPlaces::of(now.entries());
        let session = |id: &str| now.get(id).cloned();
        let all = self.refs.iter();
        all.filter_map(|(file, name)| {
            let e = now.get(&file.id)?;
            let prod = prod.leads(e, &session);
            target(file, name, e, now).map(|t| Target { prod, ..t })
        })
        .collect()
    }

    /// The saved sessions that the file has a password for, and that are none of the [`Offer::targets`].
    fn others_than_targets(&self, now: &myxterm_sessions::Store) -> Vec<String> {
        let all = self.refs.iter();
        all.filter_map(|(file, name)| Some((file, name, now.get(&file.id)?)))
            .filter(|(file, name, e)| target(file, name, e, now).is_none())
            .map(|(_, _, e)| named(e))
            .collect()
    }

    /// Whether there will be [`Offer::targets`] once the import is saved: the sessions are there already, or will be as
    /// in the file.
    pub(crate) fn any_after_import(&self, now: &myxterm_sessions::Store) -> bool {
        (self.refs.iter()).any(|(file, name)| {
            target(file, name, now.get(&file.id).unwrap_or(file), now).is_some()
        })
    }
}

/// A session as a list names it: two can have the same name.
fn named(e: &Entry) -> String {
    format!("{} ({})", e.name, e.host)
}

/// The Remote Desktop gateway on the way, as in [`crate::place::of`].
fn gateway(e: &Entry) -> Option<(String, bool)> {
    let g = e.desktop.gateway.as_ref()?;
    Some((g.address().to_ascii_lowercase(), g.same_user))
}

/// One saved session that names a credential.
#[derive(Debug, Clone)]
pub(crate) struct Target {
    file: Entry,
    name: Named,
    /// It is PROD, or leads to a machine that is ([`crate::place::ProdPlaces`]).
    prod: bool,
}

/// `now`, saved as `file` has it, if it could take the password `name`. Whether it is PROD is for the caller to say.
fn target(
    file: &Entry,
    name: &Named,
    now: &Entry,
    store: &myxterm_sessions::Store,
) -> Option<Target> {
    let t = Target {
        file: file.clone(),
        name: name.clone(),
        prod: now.is_prod(),
    };
    (t.takes(now, None) && !answered(now, store)).then_some(t)
}

/// The session's folder says how it signs in (SESS-002), or the session does, although it names nothing: a login of its own
/// would take the place of that. A key file is another matter ([`Target::takes`]).
fn answered(e: &Entry, store: &myxterm_sessions::Store) -> bool {
    let mut e = e.clone();
    (e.identity_file, e.ssh.certificate_file) = (None, None);
    store.resolve(&e).sign_in != Source::Nothing
}

impl Target {
    /// Whether the saved session `now` is still the one in the file and has nothing of its own to sign in with.
    /// `user`: the credential's user name, once it is known (a session that has it already is fine too).
    fn takes(&self, now: &Entry, user: Option<&str>) -> bool {
        // Xshell's file has the user name, too. And a key or a certificate is a login of its own: with a password beside it,
        // "Run on many hosts" would look at the password only.
        if matches!(self.name, Named::Own(_))
            && (now.identity_file.is_some()
                || now.ssh.certificate_file.is_some()
                || crate::place::of(now) != crate::place::of(&self.file))
        {
            return false;
        }
        now.credential.is_none()
            && !now.ssh.ask_sign_in
            && !now.desktop.blank_password
            && now.kind == self.file.kind
            && now.host.eq_ignore_ascii_case(&self.file.host)
            && now.port == self.file.port
            // The same address by another way is another machine (GHSA-46cm-f6wh-mw2h).
            && now.jump == self.file.jump
            && now.desktop.tunnel_via == self.file.desktop.tunnel_via
            && gateway(now) == gateway(&self.file)
            && crate::place::Via::of(&now.ssh) == crate::place::Via::of(&self.file.ssh)
            && (now.user == self.file.user || user.is_none() || now.user.as_deref() == user)
    }
}

/// Why a credential that a session names isn't imported.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Why {
    NoPassword,
    Older,
    Unreadable,
    Unusable,
    Routes,
    /// Xshell: saved under another master password, or without one.
    OtherMaster,
    /// Xshell: the master password opens it, but no password field takes it.
    NotText,
}

/// One password to import, still encrypted.
#[derive(Debug)]
struct Item {
    name: String,
    user: String,
    sealed: Value,
    sessions: Vec<Target>,
}

/// What the master password opened.
#[derive(Debug, Default)]
pub(crate) struct Plan {
    items: Vec<Item>,
    left: BTreeMap<Why, Vec<String>>,
    /// Passwords with a `?`: MobaXterm writes one for a letter its code page doesn't have.
    question: Vec<String>,
    /// Entries saved for one login that no session of the file has.
    others: usize,
    /// Xshell: sessions that have a login of their own by now, or were changed.
    own: Vec<String>,
}

/// Why a master password isn't taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Refused {
    Wrong,
    /// The check entry is missing or of another shape.
    CantCheck,
    /// The master password is right, yet most of the values don't open.
    MostUnreadable,
    /// Xshell: none of the passwords opens.
    OpensNone,
}

/// The bytes a typed master password may stand for: its text as UTF-8, or in the Windows code page MobaXterm was measured
/// with.
fn spellings(master: &str) -> Vec<Zeroizing<Vec<u8>>> {
    let mut spellings = vec![Zeroizing::new(master.as_bytes().to_vec())];
    if !master.is_ascii() {
        // Of its full size at once, so that no copy is left behind while it grows.
        let mut western = Zeroizing::new(Vec::with_capacity(master.len()));
        western.extend(master.chars().map_while(|c| u8::try_from(c).ok()));
        if western.len() == master.chars().count() {
            spellings.push(western);
        }
    }
    spellings
}

/// The key for a typed master password; the check entry decides between its [`spellings`].
fn key_for(master: &str, saved: &Saved) -> Result<Key, Refused> {
    let check = (saved.check.as_deref())
        .and_then(|v| Sealed::parse(v).ok())
        .ok_or(Refused::CantCheck)?;
    let mut verdict = Refused::Wrong;
    for bytes in spellings(master) {
        let key = Key::derive(&bytes);
        match key.check(&check) {
            Check::Right => return Ok(key),
            Check::UnknownVersion => verdict = Refused::CantCheck,
            Check::Wrong => {}
        }
    }
    Err(verdict)
}

/// Which passwords go to which sessions. Nothing is stored yet.
fn plan(saved: &Saved, targets: &[Target], key: &Key) -> Result<Plan, Refused> {
    // A right master password with mostly unreadable values means that something else is off: take nothing then.
    let (mut good, mut bad) = (0usize, 0usize);
    let values = saved.credentials.values().map(|c| &c.value);
    for value in values.chain(saved.hosts.values()) {
        match Sealed::parse(value) {
            Ok(s) if key.open(&s).is_ok() => good += 1,
            Ok(_) | Err(Form::Damaged) => bad += 1,
            Err(Form::Empty | Form::Other) => {}
        }
    }
    if bad > good {
        return Err(Refused::MostUnreadable);
    }
    let mut by_name: BTreeMap<Named, Vec<Target>> = BTreeMap::new();
    for t in targets {
        (by_name.entry(t.name.key()).or_default()).push(t.clone());
    }
    let mut unused: std::collections::BTreeSet<&str> =
        saved.hosts.keys().map(String::as_str).collect();
    let mut out = Plan::default();
    for sessions in by_name.into_values() {
        // As the first session writes it.
        let first = sessions[0].clone();
        let shown = match &first.name {
            Named::Credential(n) => n.clone(),
            Named::Login(n) => {
                let login = format!(
                    "{}@{}",
                    first.file.user.as_deref().unwrap_or_default(),
                    first.file.host.trim()
                );
                if unused.remove(n.as_str()) {
                    // The same password, saved a second time.
                    unused.remove(login.as_str());
                }
                match first.file.port {
                    None | Some(22) => login,
                    Some(p) => format!("{login}:{p}"),
                }
            }
            // Those are in `xshell::plan`.
            Named::Own(_) => continue,
        };
        let name = shown.as_str();
        let Some((user, value)) = first.name.find(saved, &first.file) else {
            if matches!(first.name, Named::Login(_)) {
                // Most sessions have none; nothing in the file is left behind.
                continue;
            }
            out.left
                .entry(Why::NoPassword)
                .or_default()
                .push(name.into());
            continue;
        };
        // One address by two routes can be two machines, and the entry doesn't say which one it was saved for.
        let one_route = sessions.iter().all(|t| {
            let (a, b) = (&t.file, &first.file);
            a.jump == b.jump && a.ssh.proxy == b.ssh.proxy
        });
        let why = match Sealed::parse(value) {
            _ if matches!(first.name, Named::Login(_)) && !one_route => Why::Routes,
            Err(Form::Empty) => Why::NoPassword,
            Err(Form::Other) => Why::Older,
            Err(Form::Damaged) => Why::Unreadable,
            Ok(sealed) => match key.open(&sealed) {
                Err(_) => Why::Unreadable,
                Ok(text) => {
                    let item = Item {
                        name: name.into(),
                        user: user.to_string(),
                        sealed: Value::MobaXterm(sealed),
                        sessions,
                    };
                    if item.usable() {
                        if text.contains(&b'?') {
                            out.question.push(name.into());
                        }
                        out.items.push(item);
                        continue;
                    }
                    Why::Unusable
                }
            },
        };
        out.left.entry(why).or_default().push(name.into());
    }
    out.others = unused.len();
    Ok(out)
}

impl Item {
    /// Whether the store takes it, for every session.
    fn usable(&self) -> bool {
        self.credentials(true).iter().all(|(c, _)| c.storable())
            && mobaxterm::usable_user(&self.user)
    }

    /// The credentials to store for this password, each with the sessions it is for: one, or more when it is used on
    /// more hosts than a credential may name. Without `prod`: neither PROD sessions nor their hosts.
    fn credentials(&self, prod: bool) -> Vec<(Credential, Vec<Target>)> {
        let mut by_host: BTreeMap<String, Vec<Target>> = BTreeMap::new();
        for t in self.sessions.iter().filter(|t| prod || !t.prod) {
            let host = t.file.host.to_ascii_lowercase();
            by_host.entry(host).or_default().push(t.clone());
        }
        let hosts: Vec<(String, Vec<Target>)> = by_host.into_iter().collect();
        hosts
            .chunks(HOSTS)
            .enumerate()
            .map(|(i, part)| {
                let label = if i == 0 {
                    self.name.clone()
                } else {
                    format!("{} ({})", self.name, i + 1)
                };
                let mut c = Credential::new(&label, Kind::Password);
                c.username = Some(self.user.clone());
                // A `*` would be a pattern and not a host.
                c.hosts = part.iter().map(|(h, _)| h.replace('*', " ")).collect();
                (c, part.iter().flat_map(|(_, t)| t.clone()).collect())
            })
            .collect()
    }
}

impl Plan {
    /// (passwords, sessions) that Import would write.
    fn counts(&self, prod: bool) -> (usize, usize) {
        let n = |i: &Item| i.sessions.iter().filter(|t| prod || !t.prod).count();
        let sessions: Vec<usize> = self.items.iter().map(n).filter(|n| *n > 0).collect();
        (sessions.len(), sessions.iter().sum())
    }

    /// "root → admin (3)": the sessions whose user name Import would replace. In a file from somebody else this is
    /// where a session would start to sign in as another person.
    fn new_users(&self, prod: bool) -> Vec<String> {
        let mut out: BTreeMap<(String, String), usize> = BTreeMap::new();
        for i in &self.items {
            for t in i.sessions.iter().filter(|t| prod || !t.prod) {
                let old = t.file.user.clone().unwrap_or_default();
                if old != i.user {
                    *out.entry((old, i.user.clone())).or_default() += 1;
                }
            }
        }
        out.into_iter()
            .map(|((old, new), n)| format!("{old} \u{2192} {new} ({n})"))
            .collect()
    }

    fn prod_sessions(&self) -> usize {
        self.counts(true).1 - self.counts(false).1
    }
}

/// A saved session and the credential it gets.
#[derive(Debug)]
pub(crate) struct Link {
    target: Target,
    credential: String,
    user: String,
}

/// What was stored in the keychain.
#[derive(Debug)]
pub(crate) struct Stored {
    pub(crate) links: Vec<Link>,
    /// (stored, of) and what the keychain said when it refused.
    pub(crate) failed: Option<(usize, usize, String)>,
}

impl Stored {
    pub(crate) fn credentials(&self) -> Vec<String> {
        let ids: std::collections::BTreeSet<String> =
            self.links.iter().map(|l| l.credential.clone()).collect();
        ids.into_iter().collect()
    }
}

/// Writes the passwords of `plan` (blocking: the vault thread). The rows and the keychain items are separate steps, so
/// that a keychain dialog left open doesn't hold up every other credential write.
fn store(plan: &Plan, prod: bool, key: &Opener) -> Result<Stored, String> {
    let mut list = Vec::new();
    let mut sessions = Vec::new();
    for i in &plan.items {
        for (c, targets) in i.credentials(prod) {
            let text = (key.open(&i.sealed)).ok_or_else(|| cant_read().to_string())?;
            list.push((c, Secret::from_slice(&text)));
            sessions.push((targets, i.user.clone()));
        }
    }
    let secs = (std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH))
        .map_or(0, |d| d.as_secs());
    let mut unique = [0u8; 4];
    getrandom::fill(&mut unique).map_err(|e| e.to_string())?;
    let from = match key {
        Opener::MobaXterm(_) => "moba",
        Opener::Xshell(_) => "xshell",
    };
    let batch = format!("{from}-{secs}-{:08x}", u32::from_le_bytes(unique));
    let text = |e: myxterm_vault::Error| e.to_string();
    let open = crate::credentials_view::open_store;
    let (items, s) = {
        let _one_at_a_time = crate::vault_io::write_lock();
        let mut s = open()?;
        (s.begin_import(&batch, &list).map_err(text)?, s)
    };
    let (stored, refused) = myxterm_vault::store_import(s.secrets(), &items);
    drop(s);
    // Without the lock anything could happen to the rows meanwhile, "Remove" in Credentials for one.
    let (kept, orphan) = {
        let _one_at_a_time = crate::vault_io::write_lock();
        open()?.finish_import(&batch, &stored)
    };
    let refused = refused.or(orphan);
    let mut links = Vec::new();
    for ((item, (targets, user)), (c, _)) in items.iter().zip(sessions).zip(&list) {
        let id = &item.id().to_string();
        if !kept.contains(id) {
            continue;
        }
        let mut c = c.clone();
        c.id = id.clone();
        crate::vault_io::remember_details(&c);
        links.extend(targets.into_iter().map(|target| Link {
            target,
            credential: id.clone(),
            user: user.clone(),
        }));
    }
    Ok(Stored {
        links,
        failed: refused.map(|e| (kept.len(), items.len(), e.to_string())),
    })
}

/// Points the sessions at their new credentials, with one write. A session that was changed meanwhile is left alone.
/// How many were changed; and the credentials that no session uses, also when nothing could be written.
pub(crate) fn link(
    store: &mut myxterm_sessions::Store,
    links: &[Link],
) -> (Result<usize, String>, Vec<String>) {
    let mut unused: std::collections::BTreeSet<String> =
        links.iter().map(|l| l.credential.clone()).collect();
    let all: Vec<String> = unused.iter().cloned().collect();
    let places = crate::place::ProdPlaces::of(store.entries());
    let session = |id: &str| store.get(id).cloned();
    let entries: Vec<Entry> = links
        .iter()
        .filter_map(|l| {
            let mut e = store.get(&l.target.file.id)?.clone();
            let same = e.user == l.target.file.user || e.user.as_deref() == Some(&l.user);
            // It became PROD while the sheet was open: it wasn't in what the user agreed to.
            let prod = !l.target.prod && places.leads(&e, &session);
            let takes = l.target.takes(&e, Some(&l.user)) && !answered(&e, store);
            if !same || prod || !takes {
                return None;
            }
            unused.remove(&l.credential);
            // What the file called the user was the credential's name.
            e.user = Some(l.user.clone());
            e.credential = Some(l.credential.clone());
            Some(e)
        })
        .collect();
    match store.update_many(entries) {
        Ok(n) => (Ok(n), unused.into_iter().collect()),
        Err(e) => (Err(e.to_string()), all),
    }
}

fn cant_read() -> &'static str {
    tr!("One of the passwords couldn't be read again; nothing was stored.")
}

fn refused_text(why: Refused) -> &'static str {
    match why {
        Refused::Wrong => tr!("That isn't the master password of this file."),
        Refused::CantCheck => tr!(
            "MyXterm can't check the master password with this file, so it imports no passwords. Files of MobaXterm 25 and later with a master password work."
        ),
        Refused::MostUnreadable => tr!(
            "The master password is right, but most of the saved passwords can't be read. Nothing is imported."
        ),
        Refused::OpensNone => tr!(
            "This master password opens none of them. Passwords that Xshell saved without a master password can't be read here."
        ),
    }
}

fn reg_text(why: RegError) -> &'static str {
    match why {
        RegError::TooLarge => tr!("This file is too large to be MobaXterm's registry key."),
        RegError::NotReg => tr!("This isn't a file that the Windows registry was exported to."),
        RegError::OtherKeys => {
            tr!("This file holds keys of other programs too. Export only the MobaXterm key.")
        }
        RegError::NoPasswords => tr!("There are no saved passwords in this file."),
    }
}

/// A name from the file as it is drawn: short, without characters that are invisible or turn the text around.
fn shown_name(n: &str) -> String {
    let hidden = |c: char| {
        c.is_control()
            || matches!(c, '\u{AD}' | '\u{61C}' | '\u{200B}'..='\u{200F}' | '\u{2028}'..='\u{202E}'
                | '\u{2060}'..='\u{206F}' | '\u{FEFF}')
    };
    n.chars().filter(|c| !hidden(*c)).take(80).collect()
}

/// Up to three names, and how many more. Names come from the file.
fn names(list: &[String]) -> String {
    let shown: Vec<String> = list.iter().take(3).map(|n| shown_name(n)).collect();
    let shown = shown.join(", ");
    match list.len().saturating_sub(3) {
        0 => shown,
        more => tr!("{names} and {more} more", names = shown, more = more),
    }
}

/// The report's lines: what Import would write, then everything that stays behind and why.
fn report(plan: &Plan, saved: &Saved, stale: usize, prod: bool) -> Vec<String> {
    let (passwords, sessions) = plan.counts(prod);
    let mut out = vec![
        tr!("Passwords to import: {n}", n = passwords),
        tr!("Sessions that will use them: {n}", n = sessions),
    ];
    let users = plan.new_users(prod);
    if !users.is_empty() {
        // All of them, as far as a sheet can: a changed name is what to look at in a file from somebody else.
        let more = users.len().saturating_sub(12);
        let mut list: Vec<String> = users.iter().take(12).map(|u| shown_name(u)).collect();
        if more > 0 {
            list.push(format!("+{more}"));
        }
        out.push(tr!(
            "User names that change in saved sessions: {list}",
            list = list.join(", ")
        ));
    }
    for (why, list) in &plan.left {
        let names = names(list);
        out.push(match why {
            Why::NoPassword => tr!("Left out, no password is saved for them: {names}", names = names),
            Why::Older => tr!(
                "Left out, not in the format of MobaXterm 25 and later: {names}. Saving them again in a current MobaXterm may convert them.",
                names = names
            ),
            Why::Unreadable => tr!(
                "Left out, can't be read (a letter outside English, or another master password): {names}",
                names = names
            ),
            Why::Routes => tr!(
                "Left out, sessions reach this address by different jump hosts or proxies: {names}",
                names = names
            ),
            Why::Unusable => tr!(
                "Left out, MyXterm can't use the user name or the address: {names}",
                names = names
            ),
            Why::OtherMaster => tr!(
                "Left out, this master password doesn't open them: {names}",
                names = names
            ),
            Why::NotText => tr!(
                "Left out, the password has a character that MyXterm can't use, such as a tab: {names}",
                names = names
            ),
        });
    }
    if !plan.question.is_empty() {
        out.push(tr!(
            "Contains a question mark, so MobaXterm may have lost a letter: {names}",
            names = names(&plan.question)
        ));
    }
    if !plan.own.is_empty() {
        out.push(tr!(
            "Left out, they have a login, a key or a folder's sign-in already, or were changed: {names}",
            names = names(&plan.own)
        ));
    }
    if plan.others > 0 {
        out.push(tr!(
            "Left out, not saved for the SSH login of an imported session: {n}",
            n = plan.others
        ));
    }
    if saved.unread > 0 {
        out.push(tr!("Lines that couldn't be read: {n}", n = saved.unread));
    }
    if stale > 0 {
        out.push(tr!(
            "Older entries in the .ini file, ignored: {n}",
            n = stale
        ));
    }
    out
}

pub(crate) enum SheetEvent {
    Stored(Stored),
    /// Skip / Esc: nothing was stored.
    Closed,
}

enum Step {
    /// An installed MobaXterm: the `.reg` file is still to be chosen.
    Registry,
    Master,
    Report(Arc<Plan>, Arc<Opener>),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Stop {
    Secret,
    Prod,
    Copy,
    Main,
    Skip,
}

pub(crate) struct MobaSheet {
    from: Program,
    saved: Arc<Saved>,
    targets: Arc<Vec<Target>>,
    /// Of them, those that were saved before this import.
    earlier: Vec<String>,
    /// See [`Plan::own`].
    own: Vec<String>,
    /// See [`Offer::others`].
    others: bool,
    step: Step,
    /// Entries of the `.ini` that don't count, because the passwords are in the registry.
    stale: usize,
    from_reg: bool,
    prod: bool,
    secret: Entity<SecureInput>,
    focus: FocusHandle,
    prod_focus: FocusHandle,
    copy_focus: FocusHandle,
    main_focus: FocusHandle,
    skip_focus: FocusHandle,
    busy: Option<String>,
    error: Option<String>,
    /// When the step on screen began: an Enter or a click meant for the one before doesn't answer it.
    since: std::time::Instant,
    pause: Pause,
    _task: Option<Task<()>>,
}

impl EventEmitter<SheetEvent> for MobaSheet {}

impl Focusable for MobaSheet {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl MobaSheet {
    pub(crate) fn new(
        offer: &Offer,
        now: &myxterm_sessions::Store,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> MobaSheet {
        let targets = offer.targets(now);
        let secret = cx.new(|cx| {
            let hint = match offer.from {
                Program::MobaXterm => tr!(ctx = "password field", "MobaXterm master password"),
                Program::Xshell => tr!("Xshell's master password"),
            };
            SecureInput::new(hint, cx)
        });
        let registry = offer.saved.in_registry;
        let sheet = MobaSheet {
            from: offer.from,
            saved: Arc::new(offer.saved.clone()),
            earlier: (targets.iter())
                .filter(|t| offer.earlier.contains(&t.file.id))
                .map(|t| named(&t.file))
                .collect(),
            own: match offer.from {
                Program::MobaXterm => Vec::new(),
                Program::Xshell => offer.others_than_targets(now),
            },
            others: offer.others,
            targets: Arc::new(targets),
            step: if registry {
                Step::Registry
            } else {
                Step::Master
            },
            stale: if registry {
                offer.saved.credentials.len() + offer.saved.passwords
            } else {
                0
            },
            from_reg: registry,
            prod: false,
            secret,
            focus: cx.focus_handle(),
            prod_focus: cx.focus_handle(),
            copy_focus: cx.focus_handle(),
            main_focus: cx.focus_handle(),
            skip_focus: cx.focus_handle(),
            busy: None,
            error: None,
            since: cx.background_executor().now(),
            pause: Pause::new(cx.background_executor().now()),
            _task: None,
        };
        if offer.from == Program::Xshell {
            window.focus(&sheet.focus, cx);
            crate::type_ahead::after_pause(window, cx, |v, window, cx| {
                let quiet = v.pause.quiet(cx.background_executor().now());
                if quiet && v.focus.is_focused(window) {
                    window.focus(&v.handle(Stop::Secret, cx), cx);
                }
                quiet
            });
            return sheet;
        }
        let first = if registry { Stop::Main } else { Stop::Secret };
        window.focus(&sheet.handle(first, cx), cx);
        sheet
    }

    fn stops(&self) -> Vec<Stop> {
        match &self.step {
            Step::Registry => vec![Stop::Copy, Stop::Main, Stop::Skip],
            Step::Master => vec![Stop::Secret, Stop::Main, Stop::Skip],
            Step::Report(p, _) => {
                let mut v = Vec::new();
                if p.prod_sessions() > 0 {
                    v.push(Stop::Prod);
                }
                if p.counts(self.prod).0 > 0 {
                    v.push(Stop::Main);
                }
                v.push(Stop::Skip);
                v
            }
        }
    }

    fn handle(&self, s: Stop, cx: &App) -> FocusHandle {
        match s {
            Stop::Secret => self.secret.focus_handle(cx),
            Stop::Prod => self.prod_focus.clone(),
            Stop::Copy => self.copy_focus.clone(),
            Stop::Main => self.main_focus.clone(),
            Stop::Skip => self.skip_focus.clone(),
        }
    }

    fn focused(&self, window: &Window, cx: &App) -> Option<Stop> {
        self.stops()
            .into_iter()
            .find(|s| self.handle(*s, cx).is_focused(window))
    }

    fn tab(&mut self, back: bool, window: &mut Window, cx: &mut Context<Self>) {
        let stops = self.stops();
        let n = stops.len();
        let at = self
            .focused(window, cx)
            .and_then(|f| stops.iter().position(|s| *s == f));
        let to = match at {
            None => 0,
            Some(i) if back => (i + n - 1) % n,
            Some(i) => (i + 1) % n,
        };
        window.focus(&self.handle(stops[to], cx), cx);
    }

    /// Skip / Esc. While passwords are being stored the sheet stays: closing it wouldn't stop that.
    fn close(&mut self, cx: &mut Context<Self>) {
        if self.busy.is_some() && matches!(self.step, Step::Report(..)) {
            return;
        }
        self.secret.update(cx, |t, cx| t.clear(cx));
        self._task = None;
        cx.emit(SheetEvent::Closed);
    }

    fn main(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy.is_some() {
            return;
        }
        match &self.step {
            Step::Registry => self.choose_reg(window, cx),
            Step::Master => self.check(window, cx),
            // A second press that was meant for "Read passwords": the report is there to be read.
            Step::Report(..)
                if cx.background_executor().now().duration_since(self.since)
                    < crate::auth_card::TYPE_AHEAD_GRACE => {}
            Step::Report(p, key) => {
                let (p, key) = (p.clone(), key.clone());
                if p.counts(self.prod).0 > 0 {
                    self.import(p, key, window, cx);
                }
            }
        }
    }

    fn choose_reg(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rx = crate::system_dialog::open_paths(
            gpui::PathPromptOptions {
                files: true,
                directories: false,
                multiple: false,
                prompt: Some(gpui::SharedString::new_static(tr!(
                    "Choose MobaXterm's exported .reg file"
                ))),
            },
            cx,
        );
        self._task = Some(cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let read = cx
                .background_executor()
                .spawn(async move { read_reg(&path) });
            let result = read.await;
            let _ = this.update_in(cx, |v, window, cx| v.reg_read(result, window, cx));
        }));
    }

    fn reg_read(
        &mut self,
        result: Result<Saved, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match result {
            // No master password was set in that MobaXterm: said before anybody types one.
            Ok(saved) if saved.check.is_none() => {
                self.error = Some(refused_text(Refused::CantCheck).into())
            }
            Ok(saved) => {
                self.saved = Arc::new(saved);
                self.step = Step::Master;
                self.error = None;
                window.focus(&self.handle(Stop::Secret, cx), cx);
            }
            Err(e) => self.error = Some(e),
        }
        cx.notify();
    }

    /// The typed master password: checked and used off the UI thread; the field is empty again at once.
    fn check(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(why) = self.secret.read(cx).input_problem() {
            self.error = Some(crate::secure_input::problem_text(why).into());
            cx.notify();
            return;
        }
        let mut master = self.secret.update(cx, |t, cx| t.take_zeroizing(cx));
        if master.is_empty() {
            self.error = Some(tr!("Type the master password.").into());
            cx.notify();
            return;
        }
        let (saved, targets, from) = (self.saved.clone(), self.targets.clone(), self.from);
        self.busy = Some(tr!("Reading the passwords\u{2026}").into());
        self.error = None;
        let work = cx.background_executor().spawn(async move {
            let key = match from {
                Program::MobaXterm => key_for(&master, &saved),
                Program::Xshell => {
                    let read = xshell::plan(&targets, &master);
                    master.zeroize();
                    return read;
                }
            };
            master.zeroize();
            let key = key?;
            plan(&saved, &targets, &key).map(|p| (p, Opener::MobaXterm(key)))
        });
        self._task = Some(cx.spawn_in(window, async move |this, cx| {
            let r = work.await;
            let _ = this.update_in(cx, |v, window, cx| v.checked(r, window, cx));
        }));
        cx.notify();
    }

    fn checked(
        &mut self,
        r: Result<(Plan, Opener), Refused>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.busy = None;
        let to = match r {
            Ok((mut p, key)) => {
                p.own = std::mem::take(&mut self.own);
                let to = if p.counts(false).0 > 0 {
                    Stop::Main
                } else {
                    Stop::Skip
                };
                self.step = Step::Report(Arc::new(p), Arc::new(key));
                self.since = cx.background_executor().now();
                to
            }
            Err(why) => {
                self.error = Some(refused_text(why).into());
                Stop::Secret
            }
        };
        window.focus(&self.handle(to, cx), cx);
        cx.notify();
    }

    fn import(
        &mut self,
        p: Arc<Plan>,
        key: Arc<Opener>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = crate::credentials_view::store_name();
        self.busy = Some(tr!(
            "Storing the passwords in the {store}\u{2026}",
            store = name
        ));
        self.error = None;
        let prod = self.prod;
        let rx = crate::vault_io::spawn(move || {
            // A desktop without a keyring says so before anything is written.
            if cfg!(target_os = "linux") && std::env::var_os("MYXTERM_DEMO").is_none() {
                myxterm_vault::probe_platform_store().map_err(|e| e.to_string())?;
            }
            store(&p, prod, &key)
        });
        self._task = Some(cx.spawn_in(window, async move |this, cx| {
            let timer = (cx.background_executor()).timer(crate::vault_io::STORE_TIMEOUT);
            let r = match crate::vault_io::first_or_late(rx, timer).await {
                crate::vault_io::Waited::Done(r) => r,
                crate::vault_io::Waited::Late(rx) => {
                    let _ = this.update(cx, |v, cx| {
                        v.busy = Some(crate::vault_io::slow_text(name));
                        cx.notify();
                    });
                    rx.await.ok()
                }
            };
            let r = r.unwrap_or_else(|| Err(crate::vault_io::lost().into()));
            let _ = this.update(cx, |v, cx| {
                v.busy = None;
                match r {
                    Ok(s) => cx.emit(SheetEvent::Stored(s)),
                    Err(e) => {
                        v.error = Some(tr!("No password was stored: {e}", e = e));
                        cx.notify();
                    }
                }
            });
        }));
        cx.notify();
    }

    fn copy(&mut self, cx: &mut Context<Self>) {
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(EXPORT.into()));
    }

    fn on_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let k = &ev.keystroke;
        let now = cx.background_executor().now();
        if self.from == Program::Xshell
            && self.focus.is_focused(window)
            && !self.pause.key(now, &k.key)
        {
            return cx.stop_propagation();
        }
        let at = self.focused(window, cx);
        match k.key.as_str() {
            // The Enter that pressed Import on the card before, still held, answers nothing here.
            // Nor does the Esc that closed the card of the keys.
            "enter" | "space" | "escape" if crate::held_key::held(ev, cx) => {}
            "escape" => self.close(cx),
            "enter" if at == Some(Stop::Secret) => self.main(window, cx),
            "enter" | "space" => match at {
                Some(Stop::Main) => self.main(window, cx),
                Some(Stop::Skip) => self.close(cx),
                Some(Stop::Copy) => self.copy(cx),
                // Its own click handler answers Space.
                _ => return,
            },
            "tab" => self.tab(k.modifiers.shift, window, cx),
            _ => return,
        }
        cx.stop_propagation();
    }
}

fn read_reg(path: &std::path::Path) -> Result<Saved, String> {
    use std::io::Read;
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .and_then(|f| {
            f.take(moba_saved::MAX_FILE_BYTES as u64 + 1)
                .read_to_end(&mut bytes)
        })
        .map_err(|e| tr!("Couldn't read {path}: {e}", path = path.display(), e = e))?;
    moba_saved::from_reg(&bytes).map_err(|why| reg_text(why).to_string())
}

impl Render for MobaSheet {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let store = crate::credentials_view::store_name();
        let line = |text: String, col| {
            div()
                .text_size(px(size::UI_SECONDARY))
                .text_color(c(col))
                .child(text)
        };
        let mut body = div().flex().flex_col().gap_2();
        let main: &'static str = match &self.step {
            Step::Registry => {
                body = body
                    .child(line(
                        tr!("An installed MobaXterm keeps its saved passwords in the Windows registry. Run this command on that computer, then choose the file it writes. The file contains the passwords, encrypted with your master password.").into(),
                        color::TEXT_SECONDARY,
                    ))
                    .child(
                        div()
                            .p_2()
                            .rounded(px(size::R_MD))
                            .bg(c(color::APP))
                            .font_family(theme::MONO_FONT)
                            .text_size(px(size::UI_SECONDARY))
                            .text_color(c(color::TEXT))
                            .child(EXPORT),
                    );
                tr!(button, "Choose the file\u{2026}")
            }
            Step::Master => {
                body = body
                    .child(line(
                        match self.from {
                            Program::MobaXterm => tr!(
                                "Some of these sessions use passwords that MobaXterm saved. Type the MobaXterm master password to copy them to the {store}, or skip this.",
                                store = store
                            ),
                            Program::Xshell => tr!(
                                "Some of these sessions use passwords that Xshell saved. Type Xshell's master password to copy them to the {store}, or skip this.",
                                store = store
                            ),
                        },
                        color::TEXT_SECONDARY,
                    ))
                    .children((self.from == Program::Xshell).then(|| {
                        let text = tr!("Passwords that Xshell saved without a master password can't be read here.");
                        line(text.into(), color::TEXT_SECONDARY)
                    }))
                    .children((self.from == Program::Xshell && !self.earlier.is_empty()).then(|| {
                        let text = tr!("Sessions saved earlier that also get a password: {names}.", names = names(&self.earlier));
                        line(text, color::TEXT_SECONDARY)
                    }))
                    .children(self.others.then(|| {
                        let text = tr!(safety, "Others may be able to change these session files, and with that where a password goes: look at the address when MyXterm asks before the first use.");
                        line(text.into(), color::WARN)
                    }))
                    .child(self.secret.clone())
                    .child(line(
                        tr!("The master password itself isn't stored.").into(),
                        color::TEXT_TERTIARY,
                    ))
                    .children((self.from == Program::Xshell).then(|| {
                        let text = tr!("Skipped passwords can come later: import the same file or folder again.");
                        line(text.into(), color::TEXT_TERTIARY)
                    }));
                tr!(button, "Read passwords")
            }
            Step::Report(p, _) => {
                for (i, l) in report(p, &self.saved, self.stale, self.prod)
                    .into_iter()
                    .enumerate()
                {
                    body = body.child(line(
                        l,
                        if i < 2 {
                            color::TEXT
                        } else {
                            color::TEXT_SECONDARY
                        },
                    ));
                }
                if self.from_reg {
                    body = body.child(line(
                        tr!(safety, "Delete the exported file afterwards: with the master password, anyone can read the passwords in it.").into(),
                        color::TEXT_SECONDARY,
                    ));
                }
                if self.from == Program::Xshell && p.counts(true).0 > 0 {
                    body = body.child(line(
                        tr!(safety, "Xshell's session files keep their copies, and those are weakly protected: delete the files when you don't need them any more.").into(),
                        color::TEXT_SECONDARY,
                    ));
                }
                let prod = p.prod_sessions();
                if prod > 0 {
                    body = body.child(crate::rdp_view::checkbox(
                        "moba-prod",
                        &self.prod_focus,
                        self.prod,
                        tr!(safety, "Also for PROD sessions: {n}", n = prod),
                        |v: &mut Self, _| v.prod = !v.prod,
                        cx,
                    ));
                }
                if p.counts(true).0 > 0 {
                    body = body.child(line(
                        tr!("MyXterm asks before it sends one of these passwords for the first time. Once a server has accepted it, it is used without asking.").into(),
                        color::TEXT_TERTIARY,
                    ));
                }
                tr!(button, "Import passwords")
            }
        };
        if let Some(b) = &self.busy {
            body = body.child(
                line(b.clone(), color::TEXT_SECONDARY)
                    .id("moba-busy")
                    .role(gpui::Role::Status)
                    .aria_label(b.clone()),
            );
        } else if let Some(e) = &self.error {
            body = body.child(
                line(e.clone(), color::WARN)
                    .id("moba-error")
                    .role(gpui::Role::Alert)
                    .aria_label(e.clone()),
            );
        }
        let title = match self.from {
            Program::MobaXterm => tr!("Passwords from MobaXterm"),
            Program::Xshell => tr!("Passwords from Xshell"),
        };
        let stops = self.stops();
        let buttons = div()
            .flex()
            .flex_wrap()
            .justify_end()
            .gap_2()
            .when(stops.contains(&Stop::Copy), |d| {
                d.child(
                    Workspace::button(
                        "moba-copy",
                        "copy",
                        tr!(button, ctx = "password import", "Copy command"),
                        false,
                    )
                    .track_focus(&self.copy_focus)
                    .on_click(cx.listener(|v, _, _, cx| v.copy(cx))),
                )
            })
            .child(
                Workspace::button(
                    "moba-skip",
                    "",
                    if stops.len() == 1 {
                        tr!(button, ctx = "password import", "Close")
                    } else {
                        tr!(button, "Skip passwords")
                    },
                    false,
                )
                .track_focus(&self.skip_focus)
                .on_click(cx.listener(|v, _, _, cx| v.close(cx))),
            )
            .when(stops.contains(&Stop::Main), |d| {
                d.child(
                    Workspace::button("moba-main", "", main, true)
                        .debug_selector(|| "moba-main".into())
                        .track_focus(&self.main_focus)
                        .on_click(cx.listener(|v, _, window, cx| v.main(window, cx))),
                )
            });
        div()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(theme::scrim())
            .occlude()
            .child(crate::page_scroll::block(
                "moba-sheet-bar",
                div()
                    .w(px(520.0))
                    .max_w(gpui::relative(0.92))
                    .max_h(gpui::relative(0.92))
                    .flex()
                    .flex_col(),
                div()
                    .id("moba-sheet")
                    .track_focus(&self.focus)
                    .role(gpui::Role::Dialog)
                    .aria_label(title)
                    // Tab goes to the key handler, too, and waits for the pause as every key.
                    .key_context(crate::keybinds::CARD_KEYS)
                    .on_key_down(cx.listener(Self::on_key))
                    .w_full()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p_4()
                    .bg(c(color::SURFACE))
                    .border_1()
                    .border_color(c(color::SEPARATOR_STRONG))
                    .rounded(px(size::R_XL))
                    .shadow(theme::elevation(3))
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(
                        div()
                            .text_size(px(14.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c(color::TEXT))
                            .child(title),
                    )
                    .child(body)
                    .child(buttons),
            ))
    }
}

impl MobaSheet {
    #[cfg(test)]
    pub(crate) fn problem(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// Passwords are on their way into the store, and no session has one yet.
    pub(crate) fn stores(&self) -> bool {
        self.busy.is_some() && matches!(self.step, Step::Report(..))
    }

    #[cfg(test)]
    pub(crate) fn is_busy(&self) -> bool {
        self.busy.is_some()
    }

    #[cfg(test)]
    pub(crate) fn lines_for_test(&self) -> Vec<String> {
        match &self.step {
            Step::Report(p, _) => report(p, &self.saved, self.stale, self.prod),
            _ => Vec::new(),
        }
    }

    /// The button of the step on screen.
    #[cfg(test)]
    pub(crate) fn press_for_test(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.main(window, cx);
    }

    /// Nothing was typed and nothing answered.
    #[cfg(test)]
    pub(crate) fn untouched(&self, cx: &App) -> bool {
        self.secret.read(cx).is_empty() && self.error.is_none() && matches!(self.step, Step::Master)
    }

    #[cfg(test)]
    pub(crate) fn saved_earlier(&self) -> &[String] {
        &self.earlier
    }

    #[cfg(test)]
    pub(crate) fn at_report(&self) -> bool {
        matches!(self.step, Step::Report(..))
    }

    /// The passwords came from an exported file that should be deleted now.
    pub(crate) fn used_reg_file(&self) -> bool {
        self.from_reg
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use myxterm_sessions::Store;

    // Written by MobaXterm Home 26.7 with made-up passwords (see crates/moba-secrets/tests).
    const MASTER: &str = "QA317f75939e97d94fd9ad06ac";
    const PLAIN: &str = "QA21262b9ee4a029de";
    const CHECK: &str = "_@wcU0YKY+IiMtxEFWBMSQOCgU5eNlnZRzud3ERl4Q2q/XaGZcXdu6M=";
    const VALUE: &str = "_@J2wN0TuZSV+zcGVRxY4M99ineXDc4tr4dtR5GsFPsS";
    /// The same password with a letter outside ASCII.
    const OTHER: &str = "_@Pky5rE1cHvfA5s8A73ztwKthOoMyrSp9CQpIpMrMQRcy9A";

    fn ini() -> String {
        let ssh = |name: &str, host: &str, user: &str| {
            format!(
                "{name}= #109#0%{host}%22%{user}%%-1%-1%%%22%%0%0%0%%%-1%0%0%0%%1080%%0%0%1#F\r\n"
            )
        };
        format!(
            "[Bookmarks]\r\nSubRep=\r\nImgNum=42\r\n{}{}{}{}{}{}{}rdp= #91#4%WIN1%3389%[switches]%0#F\r\n\
             [Passwords]\r\nmobauser@mobaserver={CHECK}\r\nssh22:x@y={VALUE}\r\n\
             [Credentials]\r\nswitches=admin:{VALUE}\r\nempty=bob:\r\nold=carol:AbCd0123\r\n\
             letters=dan:{OTHER}\r\nunused=eve:{VALUE}\r\ndash=-oProxyCommand:{VALUE}\r\n",
            ssh("sw1", "192.0.2.1", "[switches]"),
            ssh("sw2", "192.0.2.2", "[switches]"),
            ssh("own", "192.0.2.3", "root"),
            ssh("e", "192.0.2.4", "[empty]"),
            ssh("o", "192.0.2.5", "[old]"),
            ssh("l", "192.0.2.6", "[letters]"),
            ssh("d", "192.0.2.7", "[dash]"),
        )
    }

    fn offer(text: &str) -> (Option<Offer>, Vec<Entry>) {
        let p = mobaxterm::parse(text);
        let o = Offer::new(moba_saved::from_ini(text), p.refs, &p.entries);
        (o, p.entries)
    }

    fn sessions(name: &str, entries: Vec<Entry>) -> Store {
        let dir = std::env::temp_dir().join(format!("myxterm-moba-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("folder");
        let mut s = Store::load(dir.join("sessions.toml")).expect("store");
        s.import(entries).expect("import");
        s
    }

    fn id(s: &Store, name: &str) -> String {
        let e = s.entries().iter().find(|e| e.name == name);
        e.expect("session").id.clone()
    }

    #[test]
    fn only_named_passwords_go_to_the_sessions_that_name_them() {
        let (offer, entries) = offer(&ini());
        let offer = offer.expect("something to offer");
        let mut s = sessions("plan", entries);
        // One of them is PROD, and one got a credential of its own meanwhile.
        let mut prod = s.get(&id(&s, "sw2")).expect("sw2").clone();
        prod.environment = Some("prod".into());
        s.update(prod).expect("update");

        let targets = offer.targets(&s);
        let key = key_for(MASTER, &offer.saved).expect("the right one");
        let p = plan(&offer.saved, &targets, &key).expect("a plan");
        assert_eq!(p.items.len(), 1);
        let item = &p.items[0];
        assert_eq!(
            (item.name.as_str(), item.user.as_str()),
            ("switches", "admin")
        );
        let opener = Opener::MobaXterm(key_for(MASTER, &offer.saved).expect("again"));
        assert!(opener.open(&item.sealed).expect("opens").as_slice() == PLAIN.as_bytes());
        assert_eq!(p.left[&Why::Unusable], ["dash"]);
        assert_eq!((p.counts(false), p.counts(true)), ((1, 2), (1, 3)));
        assert_eq!(p.prod_sessions(), 1);

        // Without the tick neither the PROD session nor its address.
        let c = &item.credentials(false)[0].0;
        assert_eq!(c.hosts, ["192.0.2.1", "win1"]);
        assert!(c.username.as_deref() == Some("admin") && !c.allow_unencrypted);
        assert_eq!(item.credentials(true)[0].0.hosts.len(), 3);

        let lines = report(&p, &offer.saved, 0, false);
        assert_eq!(lines[0], "Passwords to import: 1");
        // A session that somebody else's file would sign in as another person is named before anything is written.
        let changed = lines
            .iter()
            .find(|l| l.starts_with("User names that change"));
        assert!(
            changed
                .expect("said")
                .ends_with("switches \u{2192} admin (2)"),
            "{lines:?}"
        );
        assert!(
            lines.iter().any(|l| l.contains("an imported session: 1")),
            "{lines:?}"
        );
    }

    /// A password saved for one SSH login (the names as MobaXterm 26.7 writes them) goes to the sessions with exactly that
    /// user, host and port, unless they take different routes to it.
    #[test]
    fn a_password_saved_for_a_login_goes_to_its_sessions() {
        let logins = format!(
            "[Passwords]\r\nssh22:root@192.0.2.3={VALUE}\r\nroot@192.0.2.3={VALUE}\r\n\
             ssh2222:root@192.0.2.3={VALUE}\r\nssh22:Root@192.0.2.3={VALUE}\r\n"
        );
        let text = ini().replace("[Passwords]\r\n", &logins);
        let (offer, mut entries) = offer(&text);
        let offer = offer.expect("offer");
        let own = entries.iter().position(|e| e.name == "own").expect("own");
        let mut twin = entries[own].clone();
        (twin.id, twin.name) = ("moba-twin".into(), "twin".into());
        entries.push(twin.clone());
        let s = sessions("login", entries.clone());
        let key = key_for(MASTER, &offer.saved).expect("the right one");
        let p = plan(&offer.saved, &offer.targets(&s), &key).expect("a plan");
        let item = p.items.iter().find(|i| i.name == "root@192.0.2.3");
        let item = item.expect("the login's");
        assert_eq!((item.user.as_str(), item.sessions.len()), ("root", 1));
        let (c, _) = &item.credentials(true)[0];
        assert_eq!(c.hosts, ["192.0.2.3"]);
        assert_eq!(p.items.len(), 2, "and the named one");
        assert_eq!(p.new_users(true), ["switches \u{2192} admin (3)"]);
        // Another port, another user (they differ in case) and x@y: no session has them.
        assert_eq!(p.others, 3);

        let mut both = |jump: Option<&str>| {
            twin.jump = jump.map(Into::into);
            let mut entries = entries.clone();
            *entries.last_mut().expect("twin") = twin.clone();
            let offer = Offer::new(moba_saved::from_ini(&text), Vec::new(), &entries);
            let offer = offer.expect("offer");
            let s = sessions("routes", entries);
            let p = plan(&offer.saved, &offer.targets(&s), &key).expect("a plan");
            (p.items.len(), p.left.get(&Why::Routes).map(Vec::len))
        };
        assert_eq!(both(None), (1, None));
        assert_eq!(both(Some("ops@gw.lab")), (0, Some(1)));
    }

    /// Every credential a session names is accounted for, also when nothing about it can be imported.
    #[test]
    fn what_stays_behind_is_named() {
        let text = ini();
        let p = mobaxterm::parse(&text);
        let saved = moba_saved::from_ini(&text);
        let s = sessions("left", p.entries.clone());
        let targets: Vec<Target> = (p.refs.iter())
            .map(|(id, name)| Target {
                file: s.get(id).expect("saved").clone(),
                name: Named::Credential(name.clone()),
                prod: false,
            })
            .collect();
        let key = key_for(MASTER, &saved).expect("key");
        let p = plan(&saved, &targets, &key).expect("plan");
        assert_eq!(p.left[&Why::NoPassword], ["empty"]);
        assert_eq!(p.left[&Why::Older], ["old"]);
        assert_eq!(p.left[&Why::Unreadable], ["letters"]);
        assert_eq!(p.left[&Why::Unusable], ["dash"]);
    }

    #[test]
    fn a_master_password_that_cant_be_checked_opens_nothing() {
        let saved = moba_saved::from_ini(&ini());
        for wrong in ["x", "qa317f75939e97d94fd9ad06ac", "\u{44f}", "\u{fc}"] {
            assert_eq!(
                key_for(wrong, &saved).err(),
                Some(Refused::Wrong),
                "{wrong}"
            );
        }
        for check in [None, Some("AbCd".to_string()), Some(VALUE.to_string())] {
            let saved = Saved {
                check,
                ..saved.clone()
            };
            assert_eq!(key_for(MASTER, &saved).err(), Some(Refused::CantCheck));
        }
        // Right, but most of the values are damaged: something else is off.
        let text = ini()
            .replace("bob:", "bob:_@x")
            .replace(&format!("eve:{VALUE}"), "eve:_@x")
            .replace(&format!("Command:{VALUE}"), "Command:_@x");
        let saved = moba_saved::from_ini(&text);
        let key = key_for(MASTER, &saved).expect("key");
        assert_eq!(plan(&saved, &[], &key).err(), Some(Refused::MostUnreadable));
    }

    #[test]
    fn a_file_without_usable_names_offers_nothing() {
        let text = ini();
        let none = text.replace(VALUE, "").replace(OTHER, "");
        assert!(offer(&none).0.is_none(), "no master password was set");
        assert!(offer(&text.replace('[', "(")).0.is_none());
        // An installed MobaXterm has them elsewhere: that is offered whatever the file holds.
        let installed = format!("[Misc]\r\nPasswordsInRegistry=1\r\n{none}");
        assert!(offer(&installed).0.expect("offered").saved.in_registry);
    }

    /// Any difference between the file and the saved session keeps the password away from it, also when the session is
    /// edited while the sheet is open.
    #[test]
    fn a_changed_session_gets_nothing() {
        let (offer, entries) = offer(&ini());
        let offer = offer.expect("offer");
        let mut s = sessions("link", entries);
        let sw1 = id(&s, "sw1");
        let links = |targets: Vec<Target>| -> Vec<Link> {
            let one = |target| Link {
                target,
                credential: "c-1".into(),
                user: "admin".into(),
            };
            targets.into_iter().map(one).collect()
        };
        let all = links(offer.targets(&s));
        let original = s.get(&sw1).expect("sw1").clone();
        let changes: [fn(&mut Entry); 10] = [
            |e| {
                e.desktop.gateway = Some(myxterm_sessions::RdpGateway {
                    host: "gw.lab".into(),
                    ..Default::default()
                })
            },
            |e| e.jump = Some("ops@gw.lab".into()),
            |e| e.ssh.proxy_command = vec!["nc".into()],
            |e| e.host = "192.0.2.99".into(),
            |e| e.port = Some(2222),
            |e| e.user = Some("someone".into()),
            |e| e.credential = Some("c-mine".into()),
            |e| e.ssh.ask_sign_in = true,
            |e| e.desktop.blank_password = true,
            |e| e.kind = myxterm_sessions::Kind::Rdp,
        ];
        for change in changes {
            let mut e = original.clone();
            change(&mut e);
            s.update(e.clone()).expect("update");
            let one: Vec<Link> = links(
                (offer.targets(&s))
                    .into_iter()
                    .filter(|t| t.file.id == sw1)
                    .collect(),
            );
            let _ = link(&mut s, &one);
            let mine: Vec<Link> = links(
                all.iter()
                    .filter(|l| l.target.file.id == sw1)
                    .map(|l| l.target.clone())
                    .collect(),
            );
            assert_eq!(link(&mut s, &mine), (Ok(0), vec!["c-1".into()]), "{e:?}");
            assert_eq!(s.get(&sw1).expect("sw1").credential, e.credential);
        }
        // PROD only since the sheet was shown: not what the user agreed to.
        let mut prod = original.clone();
        prod.environment = Some("prod".into());
        s.update(prod).expect("update");
        let (n, unused) = link(&mut s, &all[..1]);
        assert_eq!((n, unused), (Ok(0), vec!["c-1".to_string()]));
        s.update(original).expect("back");
        assert_eq!(link(&mut s, &all), (Ok(all.len()), Vec::new()));
        let e = s.get(&sw1).expect("sw1");
        assert_eq!(
            (e.user.as_deref(), e.credential.as_deref()),
            (Some("admin"), Some("c-1"))
        );
        assert!(s.get(&id(&s, "own")).expect("own").credential.is_none());
    }

    #[test]
    fn a_password_for_many_hosts_is_stored_in_parts() {
        let file = |i: usize| Target {
            file: Entry {
                host: format!("h{i}.example"),
                ..Entry::default()
            },
            name: Named::Credential("n".into()),
            prod: false,
        };
        let item = Item {
            name: "n".into(),
            user: "u".into(),
            sealed: Value::MobaXterm(Sealed::parse(VALUE).expect("value")),
            sessions: (0..HOSTS + 1).map(file).collect(),
        };
        let parts = item.credentials(false);
        assert_eq!(parts.len(), 2);
        assert_eq!((parts[0].1.len(), parts[1].1.len()), (HOSTS, 1));
        assert_eq!(parts[1].0.label, "n (2)");
        assert!(parts.iter().all(|(c, _)| c.storable()));
        // A `*` in an address isn't taken as "every host".
        let mut star = item;
        star.sessions = vec![file(1)];
        star.sessions[0].file.host = "*".into();
        assert!(!star.credentials(false)[0].0.storable());
    }

    #[test]
    fn nothing_prints_a_password() {
        let saved = moba_saved::from_ini(&ini());
        let key = key_for(MASTER, &saved).expect("key");
        let p = plan(&saved, &[], &key).expect("plan");
        let text = format!("{saved:?} {p:?} {key:?}");
        assert!(!text.contains(PLAIN) && !text.contains("_@"), "{text}");
    }
}
