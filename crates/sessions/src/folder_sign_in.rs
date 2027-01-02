//! Sign-in settings on a folder (SESS-002): a saved login or "SSH keys", and "become root after sign-in", for the
//! sessions in it and in its subfolders.
//!
//! The folder's value is looked up when it is used ([`Resolved`]) and never written into a session: a reader that forgets
//! to look finds no login, not a wrong one. What a folder gives is used only with the person's agreement for this session
//! and this place ([`Agreed`]): a session comes into a folder also by sync, a team, an import or another window, and none
//! of them may choose where a login goes. [`Store`](crate::Store) deletes an agreement that no longer fits with every
//! write, so it never comes back by itself (review FOLDER_SIGN_IN_R1, A-M1).

use crate::{Ask, Engine, Entry, Kind, Origin, ProxyKind, RDP_PORT, TELNET_PORT, is_false};
use serde::{Deserialize, Serialize};
use sha2::Digest as _;
use std::collections::HashMap;
use std::fmt::Write as _;

/// What a folder says about signing in.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(try_from = "Written", into = "Written")]
pub struct FolderSignIn {
    pub with: Option<SignInWith>,
    pub root: Option<BecomeRoot>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignInWith {
    /// The id of a named credential.
    Login(String),
    /// SSH keys or the agent: ends a login inherited from further up. A desktop asks for its password then.
    Keys,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BecomeRoot {
    /// Ends what is inherited from further up.
    No,
    Su,
    Sudo,
}

impl BecomeRoot {
    /// The remote command (issue #292). It asks for the password in the tab; none is stored or sent for it.
    pub fn command(self) -> Option<&'static str> {
        match self {
            BecomeRoot::No => None,
            BecomeRoot::Su => Some("su -"),
            BecomeRoot::Sudo => Some("sudo -i"),
        }
    }
}

/// [`FolderSignIn`] as the file has it.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Written {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    with: Option<With>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    credential: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    root: Option<BecomeRoot>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum With {
    Login,
    Keys,
}

impl TryFrom<Written> for FolderSignIn {
    type Error = String;

    fn try_from(w: Written) -> Result<FolderSignIn, String> {
        let with = match (w.with, w.credential) {
            (None, None) => None,
            (Some(With::Keys), None) => Some(SignInWith::Keys),
            (Some(With::Login), Some(id)) => Some(SignInWith::Login(id)),
            _ => return Err("`credential` goes with `with = \"login\"` and only with it".into()),
        };
        let s = FolderSignIn { with, root: w.root };
        s.check()?;
        Ok(s)
    }
}

impl From<FolderSignIn> for Written {
    fn from(s: FolderSignIn) -> Written {
        let (with, credential) = match s.with {
            None => (None, None),
            Some(SignInWith::Keys) => (Some(With::Keys), None),
            Some(SignInWith::Login(id)) => (Some(With::Login), Some(id)),
        };
        Written {
            with,
            credential,
            root: s.root,
        }
    }
}

impl FolderSignIn {
    pub fn is_empty(&self) -> bool {
        *self == FolderSignIn::default()
    }

    pub(crate) fn check(&self) -> Result<(), String> {
        match &self.with {
            Some(SignInWith::Login(id))
                if id.is_empty() || id.len() > 128 || !id.bytes().all(|b| b.is_ascii_graphic()) =>
            {
                Err("That isn't the id of a saved login.".into())
            }
            _ => Ok(()),
        }
    }
}

/// Folder paths with their settings, sorted by path; each is also an explicit folder.
pub(crate) type SignIns = Vec<(Vec<String>, FolderSignIn)>;

pub(crate) fn at<'a>(
    all: &'a [(Vec<String>, FolderSignIn)],
    path: &[String],
) -> Option<&'a FolderSignIn> {
    let i = all.binary_search_by(|(p, _)| p.as_slice().cmp(path)).ok()?;
    Some(&all[i].1)
}

/// `[session.own]`: the session has chosen for itself although it names nothing ("SSH keys / agent", "No"), so that its
/// folder's value isn't used.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Own {
    #[serde(default, skip_serializing_if = "is_false")]
    pub sign_in: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub root: bool,
}

impl Own {
    pub(crate) fn is_default(&self) -> bool {
        *self == Own::default()
    }
}

/// `[session.agreed]`: what the person agreed to take from the folder, for one place. It gives nothing by itself: the
/// folder must still give the same. Made only by [`Op::Agree`](crate::Op::Agree).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Agreed {
    /// How `place` was made ([`PLACE`]).
    pub v: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root: Option<BecomeRoot>,
    /// Hash of the machine and the way to it.
    pub place: String,
    /// It was given while the session was PROD.
    #[serde(default, skip_serializing_if = "is_false")]
    pub prod: bool,
}

/// Where one of the two settings of a session comes from.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Source<T> {
    /// Neither the session nor a folder above it says anything.
    #[default]
    Nothing,
    /// The session's own value decides, also one that can't be used (a deleted login).
    Own,
    /// The nearest folder that says something.
    Folder {
        path: Vec<String>,
        value: T,
        state: State,
    },
}

/// What becomes of a folder's value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// Used.
    Given,
    /// The person hasn't agreed to it for this place ([`Store::offer`](crate::Store::offer)).
    Waits,
    /// The team's question ([`Ask`]) comes first.
    TeamFirst,
    /// Not used: the session's Remote Desktop Gateway gets the computer's password as well.
    SharedWithGateway,
}

/// What signs a session in. `credential` and `remote_command` are what may be used now: the session's own or a folder's.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Resolved {
    pub credential: Option<String>,
    pub remote_command: Option<String>,
    pub sign_in: Source<SignInWith>,
    pub root: Source<BecomeRoot>,
}

impl Resolved {
    /// The session's own values alone, for one that no folder may give anything to.
    pub fn own(e: &Entry) -> Resolved {
        resolve(e, &[], |_| None)
    }

    /// The folder's login that isn't used, with its folder and the reason.
    pub fn unused_login(&self) -> Option<(&[String], &str, State)> {
        match &self.sign_in {
            Source::Folder {
                path,
                value: SignInWith::Login(id),
                state,
            } if *state != State::Given => Some((path, id, *state)),
            _ => None,
        }
    }
}

/// What the person is asked to agree to for one session, as it was shown. [`Op::Agree`](crate::Op::Agree) refuses it when
/// anything of it has changed since.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Offer {
    pub id: String,
    pub credential: Option<String>,
    pub root: Option<BecomeRoot>,
    /// The session is PROD: not part of an agreement for many at once unless it is chosen by name.
    pub prod: bool,
    place: String,
}

impl Offer {
    pub(crate) fn agreed(self) -> Agreed {
        Agreed {
            v: PLACE,
            credential: self.credential,
            root: self.root,
            place: self.place,
            prod: self.prod,
        }
    }
}

/// What the sessions of a folder would do with a sign-in ([`Store::preview`](crate::Store::preview)).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Preview {
    /// What has to be agreed to first, in the order of the list.
    pub offers: Vec<Offer>,
    /// Sessions that use what the folders give already.
    pub given: usize,
    /// SSH and remote desktop sessions with a sign-in of their own: they keep it.
    pub own: usize,
    /// Remote desktops whose gateway gets the computer's password as well: they take no login.
    pub gateway: usize,
    /// Sessions with a question of their team open.
    pub team: usize,
}

/// Everything that is needed to look up a session.
pub(crate) struct Tree<'a> {
    sign_ins: &'a [(Vec<String>, FolderSignIn)],
    entries: &'a [Entry],
    /// Made at the first question: only a desktop behind an SSH session needs another session.
    by_id: std::cell::OnceCell<HashMap<&'a str, &'a Entry>>,
}

impl<'a> Tree<'a> {
    pub(crate) fn new(
        entries: &'a [Entry],
        sign_ins: &'a [(Vec<String>, FolderSignIn)],
    ) -> Tree<'a> {
        Tree {
            sign_ins,
            entries,
            by_id: Default::default(),
        }
    }

    pub(crate) fn get(&self, id: &str) -> Option<&'a Entry> {
        let by_id = self.by_id.get_or_init(|| {
            let mut by_id = HashMap::with_capacity(self.entries.len());
            for e in self.entries {
                by_id.entry(e.id.as_str()).or_insert(e);
            }
            by_id
        });
        by_id.get(id).copied()
    }

    pub(crate) fn resolve(&self, e: &Entry) -> Resolved {
        resolve(e, self.sign_ins, |id| self.get(id))
    }

    /// What `e` would take from its folders with an agreement, whether it has that or not.
    pub(crate) fn needs(&self, e: &Entry) -> Option<Offer> {
        self.needed(e, &self.resolve(e)).map(|(o, _)| o)
    }

    /// [`Self::needs`] when some of it isn't agreed to.
    pub(crate) fn offer(&self, e: &Entry) -> Option<Offer> {
        self.needed(e, &self.resolve(e))
            .and_then(|(o, waits)| waits.then_some(o))
    }

    pub(crate) fn preview<'e>(&self, entries: impl Iterator<Item = &'e Entry>) -> Preview {
        let mut out = Preview::default();
        for e in entries.filter(|e| takes(e)) {
            let r = self.resolve(e);
            if let Some((offer, true)) = self.needed(e, &r) {
                out.offers.push(offer);
                continue;
            }
            match &r.sign_in {
                Source::Own => out.own += 1,
                Source::Folder { state, .. } => match state {
                    State::Given => out.given += 1,
                    State::TeamFirst => out.team += 1,
                    State::SharedWithGateway => out.gateway += 1,
                    State::Waits => {}
                },
                Source::Nothing => {}
            }
        }
        out
    }

    fn needed(&self, e: &Entry, r: &Resolved) -> Option<(Offer, bool)> {
        let mut waits = false;
        let mut open = |s: &State| {
            waits |= *s == State::Waits;
            matches!(s, State::Given | State::Waits)
        };
        let credential = match &r.sign_in {
            Source::Folder {
                value: SignInWith::Login(id),
                state,
                ..
            } if open(state) => Some(id.clone()),
            _ => None,
        };
        let root = match &r.root {
            Source::Folder { value, state, .. } if value.command().is_some() && open(state) => {
                Some(*value)
            }
            _ => None,
        };
        (credential.is_some() || root.is_some()).then(|| {
            let offer = Offer {
                id: e.id.clone(),
                credential,
                root,
                prod: e.is_prod(),
                place: place(e, |id| self.get(id)),
            };
            (offer, waits)
        })
    }

    /// The part of the session's agreement that still fits. The team's open question changes nothing here: it only keeps
    /// the agreement from being used ([`State::TeamFirst`]), and a new place ends it.
    fn kept(&self, e: &Entry) -> Option<Agreed> {
        let a = e.agreed.as_ref()?;
        let mut bare = None;
        if e.team.is_some() {
            bare = Some(Entry {
                team: None,
                ..e.clone()
            });
        }
        let r = self.resolve(bare.as_ref().unwrap_or(e));
        let used = |s: &State| *s == State::Given;
        let credential = matches!(&r.sign_in, Source::Folder { value: SignInWith::Login(_), state, .. } if used(state));
        let root = matches!(&r.root, Source::Folder { value, state, .. } if value.command().is_some() && used(state));
        (credential || root).then(|| Agreed {
            credential: a.credential.clone().filter(|_| credential),
            root: a.root.filter(|_| root),
            ..a.clone()
        })
    }
}

/// Deletes every agreement that doesn't fit the folder's value and the place of now.
pub(crate) fn settle(entries: &mut [Entry], sign_ins: &[(Vec<String>, FolderSignIn)]) {
    if entries.iter().all(|e| e.agreed.is_none()) {
        return;
    }
    let tree = Tree::new(entries, sign_ins);
    let kept: Vec<Option<Agreed>> = entries.iter().map(|e| tree.kept(e)).collect();
    for (e, a) in entries.iter_mut().zip(kept) {
        e.agreed = a;
    }
}

pub(crate) fn resolve<'a>(
    e: &Entry,
    sign_ins: &[(Vec<String>, FolderSignIn)],
    by_id: impl Fn(&str) -> Option<&'a Entry>,
) -> Resolved {
    // "Ask each time" is stronger than a login of its own.
    let asks = e.kind == Kind::Ssh && e.ssh.ask_sign_in;
    let mut out = Resolved {
        credential: e.credential.clone().filter(|_| !asks),
        remote_command: e.ssh.remote_command.clone(),
        ..Resolved::default()
    };
    let own_sign_in = has_own_sign_in(e);
    let own_root = e.ssh.remote_command.is_some() || e.own.root;
    let takes = takes(e);
    // Worked out only when a folder gives something that needs it.
    let agreed = std::cell::OnceCell::new();
    let agreed = || {
        *agreed.get_or_init(|| {
            e.agreed.as_ref().is_some_and(|a| {
                a.v == PLACE && (a.prod || !e.is_prod()) && a.place == place(e, &by_id)
            })
        })
    };
    let team_first = e.team.as_ref().is_some_and(|t| t.ask != Ask::No);
    let state = |same: &dyn Fn(&Agreed) -> bool| {
        if team_first {
            State::TeamFirst
        } else if e.agreed.as_ref().is_some_and(same) && agreed() {
            State::Given
        } else {
            State::Waits
        }
    };

    if own_sign_in {
        out.sign_in = Source::Own;
    } else if takes && let Some((path, value)) = nearest(sign_ins, &e.folder, |s| s.with.as_ref()) {
        let state = match value {
            SignInWith::Keys => State::Given,
            SignInWith::Login(_) if shares_with_gateway(e) => State::SharedWithGateway,
            SignInWith::Login(id) => state(&|a| a.credential.as_ref() == Some(id)),
        };
        if let (SignInWith::Login(id), State::Given) = (value, state) {
            out.credential = Some(id.clone());
        }
        out.sign_in = Source::Folder {
            path: path.to_vec(),
            value: value.clone(),
            state,
        };
    }

    if own_root {
        out.root = Source::Own;
    } else if takes
        && e.kind == Kind::Ssh
        && let Some((path, value)) = nearest(sign_ins, &e.folder, |s| s.root.as_ref())
    {
        let state = match value.command() {
            None => State::Given,
            Some(_) => state(&|a| a.root == Some(*value)),
        };
        if state == State::Given {
            out.remote_command = value.command().map(str::to_owned);
        }
        out.root = Source::Folder {
            path: path.to_vec(),
            value: *value,
            state,
        };
    }
    out
}

/// Whether the session answers for itself how it signs in. Any of these is an answer, also for a kind that has no use for
/// it: the folder then gives nothing.
fn has_own_sign_in(e: &Entry) -> bool {
    e.credential.is_some()
        || e.identity_file.is_some()
        || e.ssh.certificate_file.is_some()
        || e.ssh.ask_sign_in
        || e.desktop.blank_password
        || e.own.sign_in
}

/// Whether a folder can give the session anything. A host of `~/.ssh/config` isn't saved here, so nothing could be agreed
/// to for it.
fn takes(e: &Entry) -> bool {
    e.origin == Origin::Saved && matches!(e.kind, Kind::Ssh | Kind::Rdp)
}

/// How many sessions get each login from a folder, agreed to or not: (login, folder that has it, sessions).
pub(crate) fn given(
    entries: &[Entry],
    sign_ins: &[(Vec<String>, FolderSignIn)],
) -> Vec<(String, Vec<String>, usize)> {
    let mut out: Vec<(String, Vec<String>, usize)> = (sign_ins.iter())
        .filter_map(|(path, s)| match &s.with {
            Some(SignInWith::Login(id)) => Some((id.clone(), path.clone(), 0)),
            _ => None,
        })
        .collect();
    if out.is_empty() {
        return out;
    }
    for e in entries.iter().filter(|e| takes(e) && !has_own_sign_in(e)) {
        if let Some((path, SignInWith::Login(_))) =
            nearest(sign_ins, &e.folder, |s| s.with.as_ref())
            && let Ok(i) = out.binary_search_by(|(_, p, _)| p.as_slice().cmp(path))
        {
            out[i].2 += 1;
        }
    }
    out
}

/// What the folders on the way to `folder` say, whatever a session has of its own: the nearest sign-in and the nearest
/// "become root", each with its folder. For the editor, whose session may not be saved yet.
#[allow(clippy::type_complexity)]
pub fn folder_says<'s, 'f>(
    sign_ins: &'s [(Vec<String>, FolderSignIn)],
    folder: &'f [String],
) -> (
    Option<(&'f [String], &'s SignInWith)>,
    Option<(&'f [String], &'s BecomeRoot)>,
) {
    (
        nearest(sign_ins, folder, |s| s.with.as_ref()),
        nearest(sign_ins, folder, |s| s.root.as_ref()),
    )
}

/// The deepest folder on the way to `folder` that says something, and what.
fn nearest<'s, 'f, T>(
    sign_ins: &'s [(Vec<String>, FolderSignIn)],
    folder: &'f [String],
    pick: impl Fn(&'s FolderSignIn) -> Option<&'s T>,
) -> Option<(&'f [String], &'s T)> {
    (1..=folder.len()).rev().find_map(|n| {
        let path = &folder[..n];
        Some((path, pick(at(sign_ins, path)?)?))
    })
}

fn shares_with_gateway(e: &Entry) -> bool {
    e.kind == Kind::Rdp && (e.desktop.gateway.as_ref()).is_some_and(|g| g.same_user)
}

/// How [`place`] writes a place down. A change of its rules needs a new number: every agreement is then asked for again.
pub const PLACE: u32 = 1;

/// The machine and the whole way to it (GHSA-46cm-f6wh-mw2h): the same private address behind another gateway or proxy is
/// another machine. The hash of a text with the length before each part, so that no two places read the same.
fn place<'a>(e: &Entry, by_id: impl Fn(&str) -> Option<&'a Entry>) -> String {
    let mut text = String::with_capacity(128);
    way(&mut text, e);
    match e.desktop.tunnel_via.as_deref() {
        None => part(&mut text, None),
        Some(id) => {
            part(&mut text, Some(id));
            // Where that session leads now, not only which one it is.
            match by_id(id) {
                None => part(&mut text, None),
                Some(t) => {
                    way(&mut text, t);
                    part(&mut text, t.desktop.tunnel_via.as_deref());
                }
            }
        }
    }
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(64);
    for b in sha2::Sha256::digest(text.as_bytes()) {
        out.push(char::from(HEX[usize::from(b >> 4)]));
        out.push(char::from(HEX[usize::from(b & 15)]));
    }
    out
}

fn part(text: &mut String, p: Option<&str>) {
    let Some(p) = p else {
        return text.push_str("-;");
    };
    let _ = write!(text, "{}:", p.len());
    text.push_str(p);
    text.push(';');
}

fn way(text: &mut String, e: &Entry) {
    let system = matches!(e.kind, Kind::Ssh) && e.ssh.engine() == Engine::System;
    let kind = match e.kind {
        Kind::Ssh if system => "ssh system",
        Kind::Ssh => "ssh",
        Kind::Local => "local",
        Kind::Serial => "serial",
        Kind::Telnet => "telnet",
        Kind::Rlogin => "rlogin",
        Kind::Rdp => "rdp",
        Kind::Vnc => "vnc",
        Kind::Mosh => "mosh",
        Kind::Web => "web",
        Kind::Ftp => "ftp",
        Kind::S3 => "s3",
    };
    let port = e.port.or(match e.kind {
        // The system's ssh takes the port from ~/.ssh/config then.
        Kind::Ssh if !system => Some(22),
        Kind::Rdp => Some(RDP_PORT),
        Kind::Telnet => Some(TELNET_PORT),
        Kind::Rlogin => Some(e.rlogin.default_port()),
        Kind::Ssh => None,
        Kind::Local | Kind::Serial | Kind::Vnc | Kind::Mosh | Kind::Web | Kind::Ftp | Kind::S3 => {
            None
        }
    });
    part(text, Some(kind));
    part(text, Some(&e.host.trim().to_ascii_lowercase()));
    part(text, port.map(|p| p.to_string()).as_deref());
    part(text, e.user.as_deref().map(str::trim));
    let jump = e.jump.as_deref().map(str::trim).filter(|j| !j.is_empty());
    part(text, jump);
    // As the engines read the options: the command first.
    if !e.ssh.proxy_command.is_empty() {
        part(text, Some("command"));
        part(text, Some(&e.ssh.proxy_command.len().to_string()));
        for word in &e.ssh.proxy_command {
            part(text, Some(word));
        }
    } else if let Some(p) = &e.ssh.proxy {
        part(
            text,
            Some(match p.kind {
                ProxyKind::Socks5 => "socks5",
                ProxyKind::Http => "http",
            }),
        );
        part(text, Some(&p.host.trim().to_ascii_lowercase()));
        part(text, Some(&p.port.to_string()));
    } else {
        part(text, None);
    }
    match &e.desktop.gateway {
        None => part(text, None),
        Some(g) => {
            part(text, Some(&g.address()));
            part(text, Some(if g.same_user { "same" } else { "own" }));
        }
    }
}

/// Whether the folder `p` is there, by a record of its own or because a session or subfolder names it.
pub(crate) fn exists(p: &[String], folders: &[Vec<String>], entries: &[Entry]) -> bool {
    (folders.iter().chain(entries.iter().map(|e| &e.folder))).any(|f| f.starts_with(p))
}

/// Three-way merge of base, ours and theirs, one value per folder. `trees` are the folders and sessions of the same three.
/// `Err`: the folders whose setting was changed on both sides, or changed on one and gone on the other. The setting itself
/// makes a record for a folder that only its sessions named, so it would otherwise bring the old name back, empty and with
/// a login.
pub(crate) fn merge(
    [base, ours, theirs]: [&SignIns; 3],
    trees: [(&[Vec<String>], &[Entry]); 3],
    folders: &mut Vec<Vec<String>>,
    entries: &[Entry],
) -> Result<SignIns, Vec<Vec<String>>> {
    let there = |i: usize, p: &[String]| exists(p, trees[i].0, trees[i].1);
    let paths: std::collections::BTreeSet<&Vec<String>> = [base, ours, theirs]
        .into_iter()
        .flatten()
        .map(|(p, _)| p)
        .collect();
    let (mut out, mut clash) = (SignIns::new(), Vec::new());
    for p in paths {
        let (b, o, t) = (at(base, p), at(ours, p), at(theirs, p));
        let value = if o == b || o == t {
            t
        } else if t == b {
            o
        } else {
            clash.push(p.clone());
            continue;
        };
        let Some(value) = value else { continue };
        // Where the value comes from, and the side that may have lost the folder.
        let lost = match (o == b, t == b) {
            (false, true) => !there(2, p),
            (true, false) => !there(1, p),
            _ => false,
        };
        if lost && there(0, p) {
            clash.push(p.clone());
            continue;
        }
        if !folders.contains(p) {
            if !exists(p, folders, entries) {
                continue;
            }
            folders.push(p.clone());
        }
        out.push((p.clone(), value.clone()));
    }
    folders.sort();
    if clash.is_empty() {
        Ok(out)
    } else {
        Err(clash)
    }
}

/// The folders of a [`merge`] that failed, for its message.
pub(crate) fn names(paths: &[Vec<String>]) -> String {
    let list: Vec<String> = (paths.iter().take(3))
        .map(|p| format!("\u{201c}{}\u{201d}", p.join(" / ")))
        .collect();
    let more = paths.len().saturating_sub(3);
    let more = if more > 0 {
        format!(" and {more} more")
    } else {
        String::new()
    };
    format!("{}{more}", list.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Proxy, RdpGateway, entry};

    fn none(_: &str) -> Option<&'static Entry> {
        None
    }

    /// The text behind the hash is a format on people's disks: changed by accident, it would end every agreement.
    #[test]
    fn a_place_is_written_the_same_for_ever() {
        let mut e = entry("db", " Host.Example ", Some("ops"), None);
        e.ssh.engine = Some(Engine::Builtin);
        e.jump = Some("gw1,ops@gw2:2222".into());
        let mut text = String::new();
        way(&mut text, &e);
        assert_eq!(
            text,
            "3:ssh;12:host.example;2:22;3:ops;16:gw1,ops@gw2:2222;-;-;"
        );
        e.jump = None;
        e.ssh.proxy = Some(Proxy {
            kind: ProxyKind::Http,
            host: "Px".into(),
            port: 8080,
            username: Some("not part of it".into()),
            credential: None,
        });
        e.desktop.gateway = Some(RdpGateway {
            host: "GW".into(),
            ..RdpGateway::default()
        });
        let mut text = String::new();
        way(&mut text, &e);
        assert_eq!(
            text,
            "3:ssh;12:host.example;2:22;3:ops;-;4:http;2:px;4:8080;6:gw:443;3:own;"
        );
        let mut e = entry("db", "10.0.0.5", None, None);
        e.ssh.engine = Some(Engine::Builtin);
        // SHA-256 of "3:ssh;8:10.0.0.5;2:22;-;-;-;-;-;".
        assert_eq!(place(&e, none), VECTOR);
        assert_eq!(PLACE, 1);
    }

    const VECTOR: &str = "04e92e9bd86437d0f3db2cf8631d5e462f20089f1d69d9c42ad251af61e25fbc";

    #[test]
    fn parts_cant_run_into_each_other() {
        let of = |words: &[&str], jump: Option<&str>| {
            let mut e = entry("x", "h", None, None);
            e.ssh.engine = Some(Engine::Builtin);
            e.ssh.proxy_command = words.iter().map(|w| (*w).to_owned()).collect();
            e.jump = jump.map(str::to_owned);
            place(&e, none)
        };
        let all = [
            of(&["a", "b"], None),
            of(&["a b"], None),
            of(&["a;1:b"], None),
            of(&["ab"], None),
            of(&[], Some("a")),
            of(&["a"], Some("b")),
            of(&["b"], Some("a")),
            of(&[], None),
        ];
        let set: std::collections::BTreeSet<&String> = all.iter().collect();
        assert_eq!(set.len(), all.len());
    }

    /// The look through 10,000 agreements that every save does. The numbers are in `docs/performance/PERFORMANCE_BUDGET.md`.
    #[test]
    fn settle_cost_at_10k_sessions() {
        let folder = |i: usize| vec![format!("Site {}", i % 40), format!("Rack {}", i % 7)];
        let mut sign_ins: SignIns = (0..40)
            .map(|i| {
                let with = Some(SignInWith::Login(format!("c-{i}")));
                (vec![format!("Site {i}")], FolderSignIn { with, root: None })
            })
            .collect();
        sign_ins.sort_by(|a, b| a.0.cmp(&b.0));
        let mut all: Vec<Entry> = (0..10_000)
            .map(|i| {
                let mut e = entry("x", &format!("10.0.{}.{}", i / 250, i % 250), None, None);
                (e.id, e.folder) = (format!("s-{i}"), folder(i));
                e
            })
            .collect();
        let offers: Vec<Offer> = {
            let t = Tree::new(&all, &sign_ins);
            all.iter().filter_map(|e| t.offer(e)).collect()
        };
        for (e, o) in all.iter_mut().zip(offers) {
            e.agreed = Some(o.agreed());
        }
        let t = std::time::Instant::now();
        settle(&mut all, &sign_ins);
        let took = t.elapsed();
        println!("10k agreements looked through in {took:?}");
        crate::tests::costs_at_most(took, 20);
        assert!(all.iter().all(|e| e.agreed.is_some()));
    }
}
