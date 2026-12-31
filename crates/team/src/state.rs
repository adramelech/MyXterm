//! What this computer remembers of its teams: `teams.json` in the profile. It holds what `sessions.toml` and the team's folder
//! hold already, and no secret: an editor's private key is in the OS keychain.

use crate::keys::Key;
use crate::list::{Chain, Person, Role};
use crate::session::{Doc, Shared};
use myxterm_sessions::{Entry, Kind};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

const FORMAT: u8 = 1;
/// Most teams of one computer.
pub const MAX_TEAMS: usize = 8;
/// Most sessions of a team, removed ones included.
pub const MAX_SESSIONS: usize = 5_000;
/// The most that is held of one team, in bytes of `teams.json` (review R2 S5). A full team with long notes has room.
pub const MAX_HELD: usize = 16 << 20;
/// Most names that are remembered of teams that were left.
const MAX_FORMER: usize = 20_000;
/// Former names of one session, beside those that are kept in any case.
const MAX_NAMES: usize = 4;
const MAX_NOTES: usize = 20;

/// Where a session leads. Compared, and shown in the questions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Place {
    pub kind: Kind,
    pub host: String,
    pub port: Option<u16>,
    pub jump: Option<String>,
    pub url: Option<String>,
}

/// The port a kind of session uses when none is written.
fn usual_port(kind: Kind) -> Option<u16> {
    match kind {
        Kind::Ssh | Kind::Mosh => Some(22),
        Kind::Telnet => Some(23),
        Kind::Rdp => Some(3389),
        Kind::Vnc => Some(5900),
        // The address of a web page has its own; that of FTP depends on its TLS. The others have none.
        Kind::Web | Kind::Ftp | Kind::S3 | Kind::Local | Kind::Serial | Kind::Rlogin => None,
    }
}

impl Place {
    pub fn of(e: &Entry) -> Place {
        let web = e.kind == Kind::Web;
        let text = |s: &Option<String>| {
            (s.as_deref().map(str::trim).filter(|s| !s.is_empty())).map(str::to_owned)
        };
        Place {
            kind: e.kind,
            host: if web {
                String::new()
            } else {
                e.host.trim().to_owned()
            },
            port: e.port.filter(|_| !web),
            jump: text(&e.jump).filter(|_| matches!(e.kind, Kind::Ssh)),
            url: web.then(|| e.web.url.clone()),
        }
    }

    pub fn shared(s: &Shared) -> Place {
        Place {
            kind: s.kind,
            host: s.host.clone(),
            port: s.port,
            jump: s.jump.clone(),
            url: s.url.clone(),
        }
    }

    /// Whether this place, which is the person's, is the team's place `team`. A user name in a hop is the person's own
    /// unless the team gives one.
    pub fn is(&self, team: &Place) -> bool {
        let port = |p: &Place| p.port.or(usual_port(p.kind));
        let url = |p: &Place| {
            let u = p.url.as_deref()?;
            Some(myxterm_sessions::web::parse_url(u).map_or_else(|_| u.to_owned(), |u| u.url))
        };
        self.kind == team.kind
            && self.host.eq_ignore_ascii_case(&team.host)
            && port(self) == port(team)
            && url(self) == url(team)
            && same_jump(self.jump.as_deref(), team.jump.as_deref())
    }
}

fn same_jump(mine: Option<&str>, team: Option<&str>) -> bool {
    use crate::session::hops;
    match (mine, team) {
        (None, None) => true,
        (Some(m), Some(t)) => {
            let (m, t): (Vec<_>, Vec<_>) = (hops(m).collect(), hops(t).collect());
            m.len() == t.len()
                && (m.iter().zip(&t)).all(|(m, t)| {
                    m.at.eq_ignore_ascii_case(t.at) && t.user.is_none_or(|u| m.user == Some(u))
                })
        }
        _ => false,
    }
}

/// A name this computer has had for a session, and where it led.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Former {
    pub name: String,
    pub place: Place,
    /// The session of the team that had it.
    #[serde(default)]
    pub id: String,
    /// The session was removed, or this computer had added something to it: no renaming pushes this name out (review R2 S4).
    #[serde(default)]
    pub kept: bool,
}

/// How much text takes in `teams.json`.
fn text(s: &str) -> usize {
    let twice = |b: &u8| matches!(b, b'"' | b'\\' | b'\n' | b'\r' | b'\t');
    s.len() + s.bytes().filter(|b| twice(b)).count()
}

/// How much a version of the team takes.
pub(crate) fn weight(b: &Shared) -> usize {
    let some = |s: &Option<String>| s.as_deref().map_or(0, text);
    let folder: usize = b.folder.iter().map(|f| text(f) + 3).sum();
    let long = [&b.jump, &b.user, &b.url, &b.environment, &b.term, &b.notes];
    400 + text(&b.name) + text(&b.host) + folder + long.map(some).iter().sum::<usize>()
}

/// What was found in one file of the folder, so that an unchanged one isn't read again.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct File {
    pub size: u64,
    pub stamp: u64,
    /// When it was read (this computer's clock, seconds).
    pub read: u64,
    /// It was read well after it was written. Else a second change in the same moment could look like none.
    pub sure: bool,
    pub what: Content,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Content {
    /// Properly signed, by whomever.
    Signed {
        id: String,
        rev: u64,
        hash: String,
        by: Key,
    },
    Bad(Why),
}

/// Why a file isn't used.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Why {
    /// It can't be read, or it is no session.
    Damaged,
    /// Changed outside MyXterm, or never signed.
    Unsigned,
    Newer,
    OtherTeam,
    /// Something in it breaks a rule for sessions.
    Refused,
}

/// How the file of a session stands. Whatever it is, the session here stays as it is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Standing {
    #[default]
    Fine,
    /// There is none.
    Missing,
    /// Only an older one than was seen before.
    Older,
    /// Two different ones with the same number.
    Two,
    /// Signed by somebody who isn't in the team.
    Stranger,
    Bad(Why),
}

/// What a computer adds to a session and what went off when the team sent it elsewhere (review M4).
pub type Off = Box<Entry>;

/// One session of the team as this computer knows it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Held {
    /// The team's values that were taken last. `None`: nothing was taken yet.
    pub base: Option<Shared>,
    pub name: String,
    pub rev: u64,
    pub hash: String,
    pub by: Option<Key>,
    /// Fields that a newer MyXterm wrote and this one doesn't know.
    pub unknown: usize,
    /// When the version that was taken came here (this computer's clock).
    pub at: u64,
    /// The highest number ever seen from somebody who was in the team then.
    pub highest: u64,
    /// A newer version that waits for the person.
    pub waiting: Option<Doc>,
    /// It came with too many others at once.
    pub held_back: bool,
    /// A session of `sessions.toml` was made of it.
    pub here: bool,
    /// The person doesn't want it here.
    pub hidden: bool,
    /// The team has removed it.
    pub gone: bool,
    pub standing: Standing,
    pub off: Option<Off>,
    /// Where the session leads by the name it has here, when it was published with the address that this person's ssh config
    /// makes of that name: the same place in other words.
    pub alias: Option<Place>,
    /// Who signed the version that the notes came with.
    pub notes_by: Option<Key>,
    /// The team has changed the notes and nobody has looked at them since (review R2 S12).
    pub notes_new: bool,
    /// The person has refused something of `base` (review R3 M1). It outlives later versions, which may still say it, and ends
    /// when the session here says the same as the team.
    pub refused: bool,
}

impl Held {
    /// The version a new one must follow.
    pub fn top(&self) -> (u64, &str) {
        match &self.waiting {
            Some(d) => (d.rev, &d.hash),
            None => (self.rev, &self.hash),
        }
    }

    /// Version `b` is about to be the base: another name for the place holds only as long as the team says the same place.
    pub(crate) fn new_place(&mut self, b: &Shared) {
        let same = |o: &Shared| Place::shared(o) == Place::shared(b);
        if !self.base.as_ref().is_some_and(same) {
            self.alias = None;
        }
    }
}

/// Something that happened to the list of people, to be said.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Note {
    pub at: u64,
    pub by: String,
    pub added: Vec<String>,
    pub removed: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Team {
    pub id: String,
    /// The folder on this computer.
    pub folder: String,
    /// The team's folder among the sessions here. Chosen once; what the list says is only shown (review S7).
    pub root: String,
    /// The person has compared the code or used an invitation (review M2).
    pub checked: bool,
    /// The hashes of all lists up to the one that holds.
    pub lists: Vec<String>,
    /// `team.toml` as it was then, so that an owner can put it back.
    pub chain: String,
    /// The team's name for itself.
    pub name: String,
    pub people: Vec<Person>,
    /// This computer's own key, and where the private half is in the keychain.
    pub me: Option<Key>,
    pub secret: String,
    /// The name the person uses in the team.
    pub my_name: String,
    /// The user name this person signs in with, where the team gives none.
    pub user: Option<String>,
    pub sessions: BTreeMap<String, Held>,
    pub former: Vec<Former>,
    pub files: BTreeMap<String, File>,
    pub notes: Vec<Note>,
    /// When something new last came from the team (this computer's clock).
    pub moved: u64,
    pub joined: u64,
    /// The first pass isn't over: what comes was asked for by joining.
    pub first: bool,
    /// Files that were there when the person joined and weren't read yet. `None`: the folder wasn't looked at yet.
    pub joining: Option<BTreeSet<String>>,
    /// The file after which the next pass goes on reading.
    pub next: String,
    #[serde(skip)]
    pub found: crate::look::Found,
}

impl Team {
    pub fn role(&self) -> Option<Role> {
        let me = self.me?;
        self.people.iter().find(|p| p.key == me).map(|p| p.role)
    }

    pub fn has(&self, key: &Key) -> bool {
        self.people.iter().any(|p| p.key == *key)
    }

    /// The name of whoever has `key`, from the list and never from a file (review S2).
    pub fn person(&self, key: &Key) -> Option<&str> {
        (self.people.iter())
            .find(|p| p.key == *key)
            .map(|p| p.name.as_str())
    }

    pub fn code(&self) -> String {
        crate::list::team_code(&self.id)
    }

    /// How often the list of people can still change.
    pub fn lists_left(&self) -> usize {
        crate::list::MAX_LISTS.saturating_sub(self.lists.len())
    }

    /// How much of [`MAX_HELD`] is used.
    pub(crate) fn weight(&self) -> usize {
        let held = self.sessions.values().map(|h| {
            let waits = h.waiting.as_ref().and_then(|d| d.body.as_ref());
            300 + h.base.as_ref().map_or(0, weight) + waits.map_or(0, weight)
        });
        let former = self.former.iter().map(|f| {
            let p = &f.place;
            let some = |s: &Option<String>| s.as_deref().map_or(0, text);
            200 + text(&f.name) + text(&p.host) + some(&p.jump) + some(&p.url)
        });
        held.sum::<usize>() + former.sum::<usize>()
    }

    /// Somebody who was taken off the list signs nothing any more: what waited from them is dropped.
    pub(crate) fn drop_strangers(&mut self) {
        let keys: Vec<_> = self.people.iter().map(|p| p.key).collect();
        for h in self.sessions.values_mut() {
            if h.waiting.as_ref().is_some_and(|d| !keys.contains(&d.by)) {
                (h.waiting, h.held_back) = (None, false);
            }
        }
    }

    /// Takes over the lists up to `to`.
    pub(crate) fn hold(&mut self, chain: &Chain, to: usize, now: u64) {
        let l = &chain.lists()[to];
        let names = |of: &[Person], not: &[Person]| -> Vec<String> {
            (of.iter())
                .filter(|p| !not.iter().any(|n| n.key == p.key && n.role == p.role))
                .map(|p| p.name.clone())
                .collect()
        };
        if !self.people.is_empty() {
            let by = (self.person(&l.by))
                .or_else(|| l.person(&l.by).map(|p| p.name.as_str()))
                .or_else(|| {
                    let mut before = chain.lists()[..to].iter().rev();
                    before.find_map(|b| b.person(&l.by).map(|p| p.name.as_str()))
                });
            let note = Note {
                at: now,
                by: by.unwrap_or_default().to_owned(),
                added: names(&l.people, &self.people),
                removed: names(&self.people, &l.people),
            };
            if !note.added.is_empty() || !note.removed.is_empty() {
                self.notes.push(note);
                let old = self.notes.len().saturating_sub(MAX_NOTES);
                self.notes.drain(..old);
            }
        }
        self.lists = chain.hashes()[..=to].to_vec();
        self.name.clone_from(&l.team);
        self.people.clone_from(&l.people);
        self.moved = now;
        // Up to the one that holds: an invitation names no list that this person hasn't agreed to (review R2 S1).
        self.chain = String::from_utf8(chain.until(to).to_bytes()).unwrap_or_default();
        self.drop_strangers();
    }

    /// Session `id` had this name and led there. `kept`: the name stays taken whatever happens to the session's name.
    #[doc(hidden)]
    pub fn remember(&mut self, id: &str, name: &str, place: Place, kept: bool) {
        let same = |f: &&mut Former| f.id == id && f.name == name && f.place == place;
        if let Some(f) = self.former.iter_mut().find(same) {
            f.kept |= kept;
            return;
        }
        self.former.push(Former {
            name: name.to_owned(),
            place,
            id: id.to_owned(),
            kept,
        });
        let own = |f: &Former| f.id == id && !f.kept;
        if self.former.iter().filter(|f| own(f)).count() > MAX_NAMES {
            // The first is the one people knew before anybody began to rename.
            let second = (self.former.iter().enumerate())
                .filter(|(_, f)| own(f))
                .nth(1);
            if let Some(n) = second.map(|(n, _)| n) {
                self.former.remove(n);
            }
        }
    }

    /// Session `id` is gone from the team: all its names stay taken.
    pub(crate) fn keep_names(&mut self, id: &str) {
        (self.former.iter_mut().filter(|f| f.id == id)).for_each(|f| f.kept = true);
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    format: u8,
    pub teams: Vec<Team>,
    /// Names from teams that were left.
    pub former: Vec<Former>,
}

impl State {
    pub fn to_bytes(&self) -> Vec<u8> {
        #[derive(Serialize)]
        struct Written<'a> {
            format: u8,
            teams: &'a [Team],
            former: &'a [Former],
        }
        let s = Written {
            format: FORMAT,
            teams: &self.teams,
            former: &self.former,
        };
        serde_json::to_vec(&s).unwrap_or_default()
    }

    /// `None`: it can't be used. Then every team has to be joined again; the sessions and their marks stay.
    pub fn parse(bytes: &[u8]) -> Option<State> {
        let s: State = serde_json::from_slice(bytes).ok()?;
        let whole = |t: &Team| t.lists.first() == Some(&t.id) && !t.root.is_empty();
        (s.format == FORMAT && s.teams.len() <= MAX_TEAMS && s.teams.iter().all(whole)).then_some(s)
    }

    pub fn team(&self, id: &str) -> Option<&Team> {
        self.teams.iter().find(|t| t.id == id)
    }

    /// Takes a team out and keeps its names as good as taken.
    pub(crate) fn forget(&mut self, id: &str) -> Option<Team> {
        let at = self.teams.iter().position(|t| t.id == id)?;
        let t = self.teams.remove(at);
        self.former.extend(t.former.iter().cloned());
        self.trim();
        Some(t)
    }

    /// The oldest names of teams that were left go first, those that aren't kept before the others.
    pub(crate) fn trim(&mut self) {
        let mut over = self.former.len().saturating_sub(MAX_FORMER);
        self.former.retain(|f| {
            let goes = over > 0 && !f.kept;
            over -= usize::from(goes);
            !goes
        });
        self.former.drain(..over);
    }
}
