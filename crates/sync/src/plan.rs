//! Merging what other computers wrote with what is here, and what waits until a person has seen it.
//!
//! Pure: [`State::plan`] and [`State::decide`] return the [`Changes`] for the stores and leave an [`Intent`] in the state. The
//! caller saves the state, applies the changes, reads the stores again and calls [`State::settle`].

use crate::item::{self, Add, Body, Col, Index, Links, Local, What};
use crate::names::{fold, plain};
use crate::record::{MAX_RECORDS, MAX_TOTAL, Payload, Record, Was, contains, joined};
use crate::state::{Back, Cand, Intent, Peer, State, Want, whole};
use myxterm_sessions::Entry;
use myxterm_sessions::agent_class::EnvClass;
use myxterm_sessions::env_labels::{EnvLabel, EnvLabels};
use myxterm_sessions::look::Look;
use myxterm_snippets::Snippet;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// On the way out: this many deletions, or [`BIG`] changes in one pass, are asked about.
pub const BIG_DELETIONS: usize = 5;
pub const BIG: usize = 20;
pub const BIG_NEW: usize = 500;
/// Most versions of one item that wait: as many as there can be files.
const MAX_CANDS: usize = crate::folder::MAX_FILES;

/// What a pass needs to know about this computer.
pub struct Ctx<'a> {
    pub local: &'a Local,
    /// Seconds since 1970.
    pub now: u64,
    /// How many tunnels of the Tunnels page go through a session, by its local id.
    pub tunnels: &'a BTreeMap<String, usize>,
}

/// A file of another computer, opened.
#[derive(Clone)]
pub struct PeerFile {
    pub payload: Payload,
    /// SHA-256 of the sealed file.
    pub digest: String,
}

/// What a person has allowed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Go {
    /// Send many deletions or changes, or an older state.
    pub send: bool,
    /// Take many changes at once (the preview was confirmed).
    pub take: bool,
    /// First connection: sessions with the same address are the same session.
    pub link: bool,
}

/// How many items came in, were changed and deleted.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Tally {
    pub new: usize,
    pub changed: usize,
    pub gone: usize,
}

impl Tally {
    fn big(self, sessions: usize) -> bool {
        let n = self.changed + self.gone;
        n >= BIG || (n >= 5 && n * 10 > sessions) || self.new > BIG_NEW
    }

    fn plus(self, o: Tally) -> Tally {
        Tally {
            new: self.new + o.new,
            changed: self.changed + o.changed,
            gone: self.gone + o.gone,
        }
    }
}

/// What was noticed in the files.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Notes {
    /// Computers whose file is older than what was seen before.
    pub old: Vec<String>,
    /// Computers whose file is older than what *another* one has seen of them.
    pub behind: Vec<String>,
    /// Items that break a rule, or of a kind only a newer MyXterm knows.
    pub refused: usize,
    /// This computer took a new id (M5).
    pub new_id: bool,
}

/// What was found while the files were taken in, one after the other.
#[derive(Debug, Clone, Default)]
pub struct Intake {
    pub notes: Notes,
    /// The computers whose file was read.
    met: BTreeSet<String>,
    /// What waits already, counted once: number and bytes.
    waiting: Option<(usize, usize)>,
}

pub enum Planned {
    /// Nothing was changed: a person has to say whether this is to be sent.
    Ask(Tally),
    Ready(Ready),
}

pub struct Ready {
    pub changes: Changes,
    pub notes: Notes,
    pub took: Tally,
    /// More than a person should miss: all of it waits.
    pub big: bool,
    /// Sessions that have the address of one in the folder and another name (first connection).
    pub alike: usize,
    /// Items here that the folder doesn't have (first connection).
    pub sends: usize,
}

/// Why an item waits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reason {
    /// It would go to another place.
    Route,
    /// Protection that would be weaker: the fields.
    Weaker(Vec<&'static str>),
    /// This many sessions would be guarded less (M7).
    Looser(usize),
    /// The name is easily taken for that of another item, or of a deleted one (M6).
    SameName { other: String, gone: bool },
    /// It goes through a proxy command on the other computer.
    ProxyCommand,
    /// The session it is tunnelled through isn't here.
    NoTunnel,
    /// New, and a tunnel or a remote desktop here already goes through a session of this id.
    Awaited,
    /// Deleted there; another session here is tunnelled through it.
    IsTunnel,
    /// Deleted there; it is PROD here, or has something that only this computer knows.
    GoneInUse,
    /// New, and of an environment that is a lab here: AI agents may do more in it.
    Lab,
    /// PROD there, not here.
    ProdThere,
    /// A label that sessions here use would go.
    LabelUsed,
    /// The colour of a production-like label.
    LabelColour,
    /// The text of a snippet.
    Text,
    /// Came with many others.
    Many,
}

/// One field of a row: old and new, ready to be shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub field: &'static str,
    pub old: String,
    pub new: String,
    /// Where it goes, how it is guarded, what it is called, what it runs: shown always, and whole.
    pub main: bool,
}

/// A version from elsewhere.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offer {
    pub hash: String,
    pub gone: bool,
    /// Who edited it last, as the file claims.
    pub by: String,
    /// Whose files hold it.
    pub files: Vec<String>,
    pub changes: Vec<Change>,
}

/// One line of the waiting list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub key: String,
    pub what: What,
    pub name: String,
    /// Folder of a session, for telling two of one name apart.
    pub folder: String,
    pub here: bool,
    /// It was here and was deleted: keeping that tells the other computers.
    pub deleted: bool,
    pub prod: bool,
    /// Edited here and there: a choice, not a question.
    pub conflict: bool,
    pub reasons: Vec<Reason>,
    pub offers: Vec<Offer>,
    /// What the session has on this computer beyond the synced fields (M8).
    pub adds: Vec<Add>,
    /// Never taken by the bulk button (M9).
    pub single: bool,
}

/// A decision about a row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Choice {
    /// Take the offer with this hash.
    Theirs(String),
    /// Keep what is here; the others are told. For an item that is new: leave it out here.
    Mine,
}

#[derive(Debug, Clone, PartialEq)]
enum To {
    Body(Body),
    /// The item with its local fields, as it was.
    Whole(Value),
    Gone,
}

#[derive(Debug, Clone, PartialEq)]
struct Op {
    key: String,
    /// The hash it must have here; else it was edited meanwhile and is left alone.
    expect: Option<String>,
    to: To,
    /// Credentials to take off the session.
    drop: BTreeSet<String>,
    /// It leads to another place then: what was set for the host before goes off, too.
    moved: bool,
}

/// What to write into the stores. Labels go first, then sessions and folders, then snippets.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Changes {
    ops: Vec<Op>,
    links: Links,
    /// Local ids of sessions that go to another place now: consents tied to them end (M8, M13).
    pub rerouted: Vec<String>,
}

enum Standing {
    Single,
    Conflict,
    /// Nothing for a person: not here on purpose, or for a newer MyXterm to decide.
    Quiet,
}

fn is_prod(known: &Body, labels: &EnvLabels) -> bool {
    item::class(item::env(known), labels).0
}

/// Characters shown of a field that changes nothing that matters.
const SHORT: usize = 300;

fn show(v: Option<&Value>, max: usize) -> String {
    match v {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => plain(s, max),
        Some(Value::Array(a)) => {
            let parts: Vec<String> = a.iter().map(|x| show(Some(x), max)).collect();
            parts.join(" / ")
        }
        Some(v) => plain(&v.to_string(), max),
    }
}

/// What differs from the item here, what matters most first. For one that isn't here: everything it has, and beside it
/// what it was before it was deleted (`was`). Values that matter are whole: their length has its limits in `item.rs`.
fn changes(what: What, here: Option<&Body>, was: Option<&Was>, new: &Body) -> Vec<Change> {
    let change = |field, old: Option<&Value>, new: Option<&Value>, main| {
        let max = if main { usize::MAX } else { SHORT };
        let differs = old != new;
        (here.is_none() || differs).then(|| Change {
            field,
            old: old
                .filter(|_| differs)
                .map(|v| show(Some(v), max))
                .unwrap_or_default(),
            new: show(new, max),
            main,
        })
    };
    let empty = Body::new();
    let old = here.or(was.map(|w| &w.body)).unwrap_or(&empty);
    if what == What::Session {
        let (a, b) = (item::leaves(old), item::leaves(new));
        let mut keys: Vec<(u8, &str)> = (a.iter().chain(b.iter()))
            .map(|(k, (c, _))| {
                let rank = match c {
                    Col::Route => 0,
                    Col::On | Col::Off => 1,
                    Col::Env => 2,
                    Col::Name => 3,
                    Col::Free | Col::Local => 4,
                };
                (rank, *k)
            })
            .collect();
        keys.sort_unstable();
        keys.dedup();
        return (keys.into_iter())
            .filter_map(|(rank, k)| {
                let of = |m: &BTreeMap<&str, (Col, Value)>| m.get(k).map(|v| v.1.clone());
                let field = item::column(k)?.0;
                change(field, of(&a).as_ref(), of(&b).as_ref(), rank < 4)
            })
            .collect();
    }
    let fields: &[&'static str] = match what {
        What::Snippet => &["text", "name"],
        What::Label => &["production_like", "colour", "name"],
        _ => &["icon", "heading", "tint"],
    };
    (fields.iter())
        .filter(|k| old.contains_key(**k) || new.contains_key(**k))
        .filter_map(|k| change(*k, old.get(*k), new.get(*k), what != What::Folder))
        .collect()
}

const AGENT_USE: &str = "ssh.agent_forwarding_use";

/// Whether the session goes elsewhere, and what would protect it less.
fn route_and_guards(old: &Body, new: &Body) -> (bool, Vec<&'static str>) {
    let (a, b) = (item::leaves(old), item::leaves(new));
    let keys: BTreeSet<&&str> = a.keys().chain(b.keys()).collect();
    let (mut route, mut weaker) = (false, Vec::new());
    for k in keys {
        let (x, y) = (a.get(*k), b.get(*k));
        if x.map(|v| &v.1) == y.map(|v| &v.1) {
            continue;
        }
        let set = |v: Option<&(Col, Value)>| v.is_some_and(|v| v.1 != Value::Bool(false));
        if **k == *AGENT_USE {
            // Not a switch but a word. "ask" is the careful one; "always" is a question of its own, also when it comes before
            // the switch; without a word the system's ssh hands the agent on unasked.
            let on = (b.get("ssh.agent_forwarding")).is_some_and(|v| v.1 == Value::Bool(true));
            if y.map_or(on, |v| v.1 != "ask") {
                weaker.push(*k);
            }
            continue;
        }
        match x.or(y).map(|v| v.0) {
            Some(Col::Route) => route = true,
            Some(Col::On) if set(y) => weaker.push(*k),
            Some(Col::Off) if !set(y) => weaker.push(*k),
            _ => {}
        }
    }
    (route, weaker)
}

/// Folded name to (key, name, deleted), of sessions and snippets.
type Names = HashMap<(What, String), Vec<(String, String, bool)>>;

/// What every row is judged against: this computer as it was before the pass, with the labels applied so far.
struct Gate<'a> {
    ctx: &'a Ctx<'a>,
    idx: &'a Index,
    links: &'a Links,
    labels: EnvLabels,
    names: Names,
    /// Shared ids that sessions here are tunnelled through, and by whom.
    tunnels: HashMap<String, String>,
    /// Shared ids of sessions that come in with this pass.
    coming: BTreeSet<String>,
    /// The environments in use here and by how many sessions.
    envs: BTreeMap<Option<String>, usize>,
}

impl<'a> Gate<'a> {
    fn new(state: &'a State, ctx: &'a Ctx<'a>, idx: &'a Index) -> Gate<'a> {
        let mut names: Names = HashMap::new();
        let here = (idx.items.iter()).map(|(k, h)| (k, &h.name, false));
        let skipped = idx.skipped.iter().map(|(k, n)| (k, n, false));
        let gone = (state.records.iter())
            .filter(|(_, r)| r.gone)
            .map(|(k, r)| (k, &r.name, true));
        // The name a session had until it was renamed counts too: else two passes do what M6 forbids in one.
        let former = state.former.iter().map(|(k, n)| (k, n, true));
        for (key, name, gone) in here.chain(skipped).chain(gone).chain(former) {
            if let Some((what @ (What::Session | What::Snippet), _)) = What::of(key) {
                let at = names.entry((what, fold(name))).or_default();
                at.push((key.clone(), name.clone(), gone));
            }
        }
        let mut tunnels = HashMap::new();
        let mut envs: BTreeMap<Option<String>, usize> = BTreeMap::new();
        for e in &ctx.local.sessions {
            if let Some(via) = &e.desktop.tunnel_via {
                let id = item::shared(&state.links, via).to_owned();
                tunnels.insert(id, item::shared(&state.links, &e.id).to_owned());
            }
            *envs.entry(e.environment.clone()).or_default() += 1;
        }
        Gate {
            ctx,
            idx,
            links: &state.links,
            labels: ctx.local.labels.clone(),
            names,
            tunnels,
            coming: BTreeSet::new(),
            envs,
        }
    }

    fn class(&self, known: &Body) -> (bool, EnvClass) {
        item::class(item::env(known), &self.labels)
    }

    fn same_name(&self, what: What, key: &str, name: &str) -> Option<Reason> {
        (self.names.get(&(what, fold(name))))
            .into_iter()
            .flatten()
            // Its own former name is no other item's, unless it was deleted: then it is the name of what was here.
            .find(|(k, _, _)| k != key || !self.idx.items.contains_key(key))
            .map(|(_, other, gone)| Reason::SameName {
                other: plain(other, 80),
                gone: *gone,
            })
    }

    /// What the session with this shared id has on this computer beyond the synced fields.
    fn adds(&self, id: &str, here: Option<&item::Here>) -> Vec<Add> {
        let entry = here.and_then(|h| self.ctx.local.sessions.get(h.at));
        let mut out = entry.map(item::adds).unwrap_or_default();
        let n = tunnels(self.ctx, self.links, id);
        if n > 0 {
            out.push(Add::Tunnels(n));
        }
        out
    }

    fn label_with(&self, name: &str, rec: &Record) -> Option<EnvLabels> {
        let mut l = self.labels.clone();
        if rec.gone {
            l.remove(name);
            return Some(l);
        }
        put_label(&mut l, name, &rec.body).then_some(l)
    }

    /// Why `rec` may not simply replace what is here. `mine`: the own record.
    fn reasons(&self, key: &str, rec: &Record, mine: Option<&Record>) -> Vec<Reason> {
        let Some((what, id)) = What::of(key) else {
            return Vec::new();
        };
        let here = self.idx.items.get(key);
        let mut out = Vec::new();
        match what {
            What::Session if rec.gone => {
                if self.tunnels.get(id).is_some_and(|by| by != id) {
                    out.push(Reason::IsTunnel);
                }
                let kept = |h: &item::Here| {
                    is_prod(&h.known, &self.labels)
                        || self.adds(id, Some(h)).iter().any(Add::is_kept_here)
                };
                if here.is_some_and(kept) {
                    out.push(Reason::GoneInUse);
                }
            }
            What::Session => self.session(key, rec, mine, here.map(|h| &h.known), &mut out),
            What::Label => {
                let old = self.labels.get(id);
                let used: usize = (self.envs.iter())
                    .filter(|(e, _)| e.as_deref().is_some_and(|e| item::label_key(e) == key))
                    .map(|(_, n)| n)
                    .sum();
                let new: Option<EnvLabel> = label_of(rec);
                if rec.gone && used > 0 {
                    out.push(Reason::LabelUsed);
                }
                if old.is_some_and(|o| o.production_like) {
                    if new.as_ref().is_some_and(|n| !n.production_like) || rec.gone {
                        out.push(Reason::Weaker(vec!["production_like"]));
                    }
                    if new.is_some_and(|n| old.is_some_and(|o| o.colour != n.colour)) {
                        out.push(Reason::LabelColour);
                    }
                }
                if let Some(after) = self.label_with(id, rec) {
                    let n: usize = (self.envs.iter())
                        .filter(|(e, _)| {
                            let of = |l| item::class(e.as_deref(), l);
                            item::looser(of(&self.labels), of(&after))
                        })
                        .map(|(_, n)| n)
                        .sum();
                    if n > 0 {
                        out.push(Reason::Looser(n));
                    }
                }
            }
            What::Snippet if !rec.gone => {
                let was = mine.and_then(|m| m.was.as_ref()).map(|w| &w.body);
                let old = here.map(|h| &h.known).or(was);
                if old.is_some_and(|o| o.get("text") != rec.body.get("text")) {
                    out.push(Reason::Text);
                }
                if here.is_none_or(|h| h.name != rec.name) {
                    out.extend(self.same_name(what, key, &rec.name));
                }
            }
            What::Snippet | What::Folder => {}
        }
        out
    }

    fn session(
        &self,
        key: &str,
        rec: &Record,
        mine: Option<&Record>,
        here: Option<&Body>,
        out: &mut Vec<Reason>,
    ) {
        // One that was deleted here and comes back is the old one to everybody who sees it: judged against that.
        let was = mine.and_then(|m| m.was.as_ref()).filter(|_| here.is_none());
        let old = here.or(was.map(|w| &w.body));
        let (route, weaker) = route_and_guards(old.unwrap_or(&Body::new()), &rec.body);
        if route && old.is_some() {
            out.push(Reason::Route);
        }
        if !weaker.is_empty() {
            out.push(Reason::Weaker(weaker));
        }
        let after = self.class(&rec.body);
        let before = match (here, was) {
            (Some(h), _) => Some(self.class(h)),
            (None, Some(w)) => {
                let class = EnvClass::parse(&w.class).unwrap_or(EnvClass::Prod);
                Some((w.prod, class))
            }
            (None, None) => None,
        };
        if before.is_some_and(|b| item::looser(b, after)) {
            out.push(Reason::Looser(1));
        }
        if here.is_none() && rec.prod && !after.0 {
            out.push(Reason::ProdThere);
        }
        if here.is_none() && after.1 == EnvClass::Lab {
            out.push(Reason::Lab);
        }
        let place = |b: &Body| (b.get("name").cloned(), b.get("folder").cloned());
        if here.is_none_or(|h| place(h) != place(&rec.body)) {
            out.extend(self.same_name(What::Session, key, &rec.name));
        }
        let proxied = |r: &Record| r.has.iter().any(|h| h == item::HAS_PROXY_COMMAND);
        let own = (self.idx.items.get(key))
            .and_then(|h| self.ctx.local.sessions.get(h.at))
            .is_some_and(|e| !e.ssh.proxy_command.is_empty());
        if proxied(rec) && !own && !(here.is_some() && mine.is_some_and(proxied)) {
            out.push(Reason::ProxyCommand);
        }
        if let Some(via) = tunnel(&rec.body)
            && !self.idx.items.contains_key(&What::Session.key(via))
            && !self.coming.contains(via)
        {
            out.push(Reason::NoTunnel);
        }
        // One deleted here is judged against what it was; after a new connection nothing remembers it (S15).
        let id = What::of(key).map_or("", |(_, id)| id);
        let awaited = self.tunnels.contains_key(id) || tunnels(self.ctx, self.links, id) > 0;
        if old.is_none() && awaited {
            out.push(Reason::Awaited);
        }
    }
}

/// How many tunnels go through the session with this shared id.
fn tunnels(ctx: &Ctx<'_>, links: &Links, shared: &str) -> usize {
    (ctx.tunnels.iter())
        .find(|(l, _)| item::shared(links, l) == shared)
        .map_or(0, |(_, n)| *n)
}

/// The id here of the session with this shared id.
fn local_id(links: &Links, shared: &str) -> String {
    (links.iter())
        .find(|(_, s)| *s == shared)
        .map_or(shared, |(l, _)| l)
        .to_owned()
}

/// The shared id of the session this one is tunnelled through.
fn tunnel(b: &Body) -> Option<&str> {
    b.get("desktop")?.get("tunnel_via")?.as_str()
}

fn label_of(rec: &Record) -> Option<EnvLabel> {
    let known = item::normal(What::Label, &rec.name.trim().to_lowercase(), &rec.body).ok()?;
    serde_json::from_value(Value::Object(known.known)).ok()
}

fn put_label(l: &mut EnvLabels, name: &str, body: &Body) -> bool {
    let Ok(n) = item::normal(What::Label, &name.trim().to_lowercase(), body) else {
        return false;
    };
    let Ok(label) = serde_json::from_value::<EnvLabel>(Value::Object(n.known)) else {
        return false;
    };
    if l.get(name).is_some() {
        l.update(name, label).is_ok()
    } else {
        l.add(label).is_ok()
    }
}

impl State {
    /// After the files were taken in ([`State::take_in`]): finds what was edited here, and works out what to write. Nothing is changed when it
    /// returns [`Planned::Ask`] or an error: work on a copy.
    pub fn plan(
        &mut self,
        intake: Intake,
        ctx: &Ctx<'_>,
        go: Go,
        before: Tally,
    ) -> Result<Planned, String> {
        let mut notes = intake.notes;
        self.behind(&intake.met, &mut notes);
        let mut alike = 0;
        self.name_odd(ctx.local);
        if self.first {
            alike = self.link(ctx.local, go.link);
        }
        let idx = ctx.local.index(&self.links);
        if idx.items.len() > crate::record::MAX_RECORDS - crate::state::MAX_GONE
            || ctx.local.sessions.len() > item::MAX_SESSIONS
        {
            return Err("more than 20,000 sessions".to_owned());
        }
        let edits = self.edits(&idx);
        if !self.first && !go.send {
            let gone = edits.iter().filter(|(_, new)| !new).count();
            let changed = (edits.iter())
                .filter(|(k, new)| *new && self.records.get(k).is_some_and(|r| !r.gone))
                .count();
            let t = Tally {
                new: 0,
                changed,
                gone,
            };
            // No session left at all is more often a lost file than a wish.
            let none = ctx.local.sessions.is_empty()
                && (edits.iter())
                    .any(|(k, new)| !new && matches!(What::of(k), Some((What::Session, _))));
            if none || gone >= BIG_DELETIONS || t.big(self.records.len() - self.gone()) {
                return Ok(Planned::Ask(t));
            }
        }
        let sends = edits.len();
        for (key, _) in edits {
            self.edited(&key, ctx.local, &idx);
        }
        if self.gone() > crate::state::MAX_GONE {
            return Err("more than 20,000 deleted items; connect with a new folder".to_owned());
        }
        let keys: Vec<String> = self.waiting.keys().cloned().collect();
        for key in &keys {
            self.resolve(key, &idx);
        }
        let mut take = Vec::new();
        {
            let mut gate = Gate::new(self, ctx, &idx);
            // Labels come first in the order of [`What`]: a session is judged with the labels it will have.
            // A tunnel comes before what goes through it.
            let mut keys: Vec<(What, bool, &String)> = (self.waiting.iter())
                .filter_map(|(k, c)| Some((What::of(k)?.0, tunnel(&c[0].rec.body).is_some(), k)))
                .collect();
            keys.sort();
            for (what, _, key) in keys {
                let c = &self.waiting[key][0];
                if !matches!(self.standing(key, &idx), Standing::Single)
                    || (c.held && !go.take)
                    || !gate.reasons(key, &c.rec, self.records.get(key)).is_empty()
                {
                    continue;
                }
                if what == What::Label {
                    let name = key.strip_prefix("label:").unwrap_or_default();
                    match gate.label_with(name, &c.rec) {
                        Some(l) => gate.labels = l,
                        None => continue,
                    }
                }
                if let Some((What::Session, id)) = What::of(key)
                    && !c.rec.gone
                {
                    gate.coming.insert(id.to_owned());
                }
                take.push(key.clone());
            }
        }
        let mut took = Tally::default();
        for key in &take {
            match (idx.items.contains_key(key), self.waiting[key][0].rec.gone) {
                (_, true) => took.gone += 1,
                (true, _) => took.changed += 1,
                (false, _) => took.new += 1,
            }
        }
        let big = !go.take && took.plus(before).big(ctx.local.sessions.len());
        let mut changes = Changes::default();
        if big {
            for key in &take {
                if let Some(c) = self.waiting.get_mut(key) {
                    c.iter_mut().for_each(|c| c.held = true);
                }
            }
            took = Tally::default();
        } else {
            let picks = take.into_iter().map(|k| {
                let rec = self.waiting[&k][0].rec.clone();
                (k, rec)
            });
            let picks: Vec<(String, Record)> = picks.collect();
            changes = self.prepare(picks, ctx, &idx);
        }
        Ok(Planned::Ready(Ready {
            changes,
            notes,
            took,
            big,
            alike,
            sends,
        }))
    }

    /// Remembers what a file says, without judging it. One file at a time, so that only one is in memory.
    pub fn take_in(&mut self, f: PeerFile, intake: &mut Intake) -> Result<(), String> {
        let p = f.payload;
        if p.dev == self.dev {
            if p.seq < self.seq || (p.seq == self.seq && f.digest == self.digest) {
                return Ok(());
            }
            // Another one writes as this computer, or this one was put back to an older state (M1, M5).
            self.new_id(true)?;
            intake.notes.new_id = true;
        }
        let used = p.seen.get(&self.dev).is_some_and(|n| *n > self.seq)
            || (p.records.values()).any(|r| r.v.get(&self.dev).is_some_and(|n| *n > self.clock));
        if used {
            self.new_id(false)?;
            intake.notes.new_id = true;
        }
        let known = self.peers.get(&p.dev).map(|k| (k.seq, k.digest.clone()));
        let first = intake.met.insert(p.dev.clone());
        match &known {
            Some((seq, _)) if p.seq < *seq => {
                if first {
                    intake.notes.old.push(p.name.clone());
                    // It can only find out from us that its numbers are behind (M5). Told once.
                    self.unsent |= self.told.get(&p.dev) != Some(seq);
                }
                return Ok(());
            }
            Some((seq, digest)) if p.seq == *seq && *digest == f.digest => return Ok(()),
            _ => {}
        }
        for (key, rec) in p.records {
            self.offer(key, rec, &p.dev, intake);
        }
        self.peers.insert(
            p.dev,
            Peer {
                name: p.name,
                seq: p.seq,
                digest: f.digest,
                time: p.time,
                seen: p.seen,
            },
        );
        Ok(())
    }

    /// Whose file is older than what another one has seen of it.
    fn behind(&self, met: &BTreeSet<String>, notes: &mut Notes) {
        for (dev, p) in &self.peers {
            let most = (self.peers.values()).filter_map(|o| o.seen.get(dev)).max();
            if met.contains(dev) && most.is_some_and(|n| *n > p.seq) {
                notes.behind.push(p.name.clone());
            }
        }
    }

    fn offer(&mut self, key: String, mut rec: Record, dev: &str, intake: &mut Intake) {
        let notes = &mut intake.notes;
        let Some((what, id)) = What::of(&key) else {
            notes.refused += 1;
            return;
        };
        if self.full.contains(&key) {
            return;
        }
        if let Some(mine) = self.records.get(&key)
            && contains(&mine.v, &rec.v)
            && (mine.v != rec.v || (mine.gone == rec.gone && mine.body == rec.body))
        {
            return;
        }
        if rec.gone {
            rec.name = plain(&rec.name, 200);
        } else {
            match item::normal(what, id, &rec.body) {
                Ok(n) => {
                    rec.body = item::with(&n.known, &n.rest);
                    (rec.h, rec.name) = (n.hash, n.name);
                }
                Err(_) => {
                    notes.refused += 1;
                    return;
                }
            }
        }
        let all = intake.waiting.get_or_insert_with(|| {
            let c = self.waiting.values().flatten();
            c.fold((0, 0), |(n, b), c| (n + 1, b + c.rec.weight()))
        });
        let weight = rec.weight();
        let of_item = self.waiting.get(&key).map_or(0, Vec::len);
        if of_item >= MAX_CANDS || all.0 >= MAX_RECORDS || all.1 + weight > MAX_TOTAL {
            notes.refused += 1;
            return;
        }
        *all = (all.0 + 1, all.1 + weight);
        self.waiting.entry(key).or_default().push(Cand {
            rec,
            from: vec![dev.to_owned()],
            held: false,
        });
    }

    /// Sessions from an import have ids made of names (`putty:Office/router 1`). In the folder they get one that fits
    /// everywhere, the same on every computer that imported the same file.
    pub(crate) fn name_odd(&mut self, local: &Local) {
        let via = local
            .sessions
            .iter()
            .filter_map(|e| e.desktop.tunnel_via.as_deref());
        let odd: BTreeSet<&str> = (local.sessions.iter().map(|e| e.id.as_str()))
            .chain(via.filter(|v| !v.is_empty()))
            .filter(|id| item::id_ok(id).is_err() && !self.links.contains_key(*id))
            .collect();
        if odd.is_empty() {
            return;
        }
        let mut taken: BTreeSet<String> = (local.sessions.iter())
            .map(|e| item::shared(&self.links, &e.id).to_owned())
            .collect();
        for id in odd {
            let free = (0..).find_map(|n: usize| {
                let seed = if n == 0 {
                    id.to_owned()
                } else {
                    format!("{id}\n{n}")
                };
                let made = format!("s-sync-{}", &crate::sha(seed.as_bytes())[..16]);
                (!taken.contains(&made)).then_some(made)
            });
            if let Some(made) = free {
                taken.insert(made.clone());
                self.links.insert(id.to_owned(), made);
            }
        }
    }

    /// First connection: a session here and one in the folder that are the same get one id. Returns how many more have the
    /// same address and another name or folder; with `alike` those are linked too.
    fn link(&mut self, local: &Local, alike: bool) -> usize {
        type Address = (Value, Value, Value, Value);
        let address = |b: &Body| -> Address {
            let g = |k: &str| b.get(k).cloned().unwrap_or(Value::Null);
            let host = match b.get("web").and_then(|w| w.get("url")) {
                Some(url) => url.clone(),
                None => g("host"),
            };
            (g("kind"), host, g("port"), g("user"))
        };
        let place = |b: &Body| (b.get("name").cloned(), b.get("folder").cloned());
        let idx = local.index(&self.links);
        let taken: BTreeSet<&str> = self.links.values().map(String::as_str).collect();
        let mut theirs: HashMap<Address, Vec<(&str, &Body)>> = HashMap::new();
        for (key, c) in &self.waiting {
            if let (Some((What::Session, id)), [c]) = (What::of(key), c.as_slice())
                && !c.rec.gone
                && !idx.items.contains_key(key)
                && !idx.skipped.contains_key(key)
                && !taken.contains(id)
            {
                (theirs.entry(address(&c.rec.body)).or_default()).push((id, &c.rec.body));
            }
        }
        let mut ours: HashMap<Address, Vec<(&str, &Body)>> = HashMap::new();
        for (key, h) in &idx.items {
            if let Some((What::Session, id)) = What::of(key)
                && !self.waiting.contains_key(key)
            {
                // Its own id: one that imports made is linked already.
                let own = local.sessions.get(h.at).map_or(id, |e| e.id.as_str());
                (ours.entry(address(&h.known)).or_default()).push((own, &h.known));
            }
        }
        let mut new = Vec::new();
        let mut offered = 0;
        for (a, mine) in &ours {
            let Some(theirs) = theirs.get(a) else {
                continue;
            };
            let mut left = (0, 0);
            for (id, b) in mine {
                let same: Vec<_> = theirs.iter().filter(|t| place(t.1) == place(b)).collect();
                let twins = mine.iter().filter(|m| place(m.1) == place(b)).count();
                match same.as_slice() {
                    [one] if twins == 1 => new.push(((*id).to_owned(), one.0.to_owned())),
                    _ => left.0 += 1,
                }
            }
            left.1 = theirs.len() - (mine.len() - left.0).min(theirs.len());
            // Only one on each side: no doubt which is meant.
            if left == (1, 1) && mine.len() == 1 && theirs.len() == 1 {
                offered += 1;
                if alike {
                    new.push((mine[0].0.to_owned(), theirs[0].0.to_owned()));
                }
            }
        }
        self.links.extend(new.into_iter().filter(|(a, b)| a != b));
        offered
    }

    /// Keys whose item here differs from the own record; `false`: it was deleted.
    fn edits(&self, idx: &Index) -> Vec<(String, bool)> {
        let changed = idx.items.iter().filter(|(k, h)| {
            !self.full.contains(*k)
                && (self.records.get(*k))
                    .is_none_or(|r| r.gone || self.hidden.contains(*k) || r.h != h.hash)
        });
        let gone = self.records.iter().filter(|(k, r)| {
            !r.gone
                && !idx.items.contains_key(*k)
                && !idx.skipped.contains_key(*k)
                && !self.hidden.contains(*k)
                && !self.full.contains(*k)
        });
        (changed.map(|(k, _)| (k.clone(), true)))
            .chain(gone.map(|(k, _)| (k.clone(), false)))
            .collect()
    }

    /// Records the edit made here to `key`.
    fn edited(&mut self, key: &str, local: &Local, idx: &Index) {
        let old = self.records.get(key).cloned().unwrap_or_default();
        self.hidden.remove(key);
        let mut rec = Record {
            v: old.v.clone(),
            by: self.name.clone(),
            gone: true,
            name: old.name.clone(),
            ..Record::default()
        };
        if let (Some(h), Some((what, _))) = (idx.items.get(key), What::of(key)) {
            rec.gone = false;
            rec.name.clone_from(&h.name);
            rec.h.clone_from(&h.hash);
            rec.body = item::with(&h.known, &item::unknown(what, &old.body));
            if what == What::Session {
                rec.prod = is_prod(&h.known, &local.labels);
                rec.has = local.sessions.get(h.at).map(item::has).unwrap_or_default();
            }
        }
        // Somebody else made the same change, or had the item already: theirs is it.
        let theirs = (self.waiting.get(key).into_iter().flatten())
            .find(|c| c.rec.same(&rec) && contains(&c.rec.v, &old.v))
            .map(|c| c.rec.clone());
        match theirs {
            Some(r) => rec = r,
            None if self.bump(&mut rec.v) => {}
            None => return self.leave_out(key),
        }
        if rec.gone {
            rec.was = State::was(key, &old, &local.labels);
        }
        self.renamed(key, &rec.name);
        self.records.insert(key.to_owned(), rec);
        self.unsent = true;
        self.drop_contained(key);
    }

    /// Brings the candidates of `key` down to those that say something new, and takes over what needs no store.
    fn resolve(&mut self, key: &str, idx: &Index) {
        let Some(mut c) = self.waiting.remove(key) else {
            return;
        };
        let what = What::of(key).map(|w| w.0);
        let rest = |r: &Record| what.map(|w| item::unknown(w, &r.body));
        // Equal content under two vectors is one version that both have seen (M3).
        let mut n = 0;
        while n < c.len() {
            let mut m = n + 1;
            while m < c.len() {
                if c[n].rec.same(&c[m].rec) && rest(&c[n].rec) == rest(&c[m].rec) {
                    let o = c.remove(m);
                    if !merge_into(&mut c[n].rec, &o.rec) {
                        return self.leave_out(key);
                    }
                    c[n].held &= o.held;
                    for f in o.from {
                        if !c[n].from.contains(&f) {
                            c[n].from.push(f);
                        }
                    }
                } else {
                    m += 1;
                }
            }
            n += 1;
        }
        let vectors: Vec<_> = c.iter().map(|c| c.rec.v.clone()).collect();
        c.retain(|c| {
            !vectors
                .iter()
                .any(|v| *v != c.rec.v && contains(v, &c.rec.v))
        });
        let mut full = false;
        if let Some(mine) = self.records.get_mut(key) {
            let mut joined = false;
            c.retain(|c| {
                if !mine.same(&c.rec) {
                    return !contains(&mine.v, &c.rec.v) || mine.v == c.rec.v;
                }
                if contains(&mine.v, &c.rec.v) && mine.v != c.rec.v {
                    return false;
                }
                if c.rec.v == mine.v {
                    return false;
                }
                if contains(&c.rec.v, &mine.v) {
                    // Only what this version doesn't know has changed, or nothing.
                    let (h, was) = (std::mem::take(&mut mine.h), mine.was.take());
                    *mine = Record {
                        h,
                        was,
                        ..c.rec.clone()
                    };
                } else if rest(mine) == rest(&c.rec) {
                    full |= !merge_into(mine, &c.rec);
                } else {
                    return true;
                }
                joined = true;
                false
            });
            if joined {
                self.unsent = true;
                let v = mine.v.clone();
                c.retain(|c| !contains(&v, &c.rec.v));
            }
        }
        if full {
            return self.leave_out(key);
        }
        if c.is_empty() {
            return;
        }
        // Nothing here to change: a deletion of what isn't here, or a change of what is left out here.
        let absent = !idx.items.contains_key(key) && !idx.skipped.contains_key(key);
        let hidden = self.hidden.contains(key);
        let over = |r: &Record| self.records.get(key).is_none_or(|m| contains(&r.v, &m.v));
        if let [one] = c.as_slice()
            && absent
            && over(&one.rec)
            && (hidden || one.rec.gone)
        {
            if one.rec.gone {
                self.hidden.remove(key);
            }
            let mut rec = one.rec.clone();
            if rec.gone {
                rec.was = self.records.get(key).and_then(|m| m.was.clone());
            }
            self.records.insert(key.to_owned(), rec);
            self.unsent = true;
            return;
        }
        self.waiting.insert(key.to_owned(), c);
    }

    fn standing(&self, key: &str, idx: &Index) -> Standing {
        let c = self.waiting.get(key).map(Vec::as_slice).unwrap_or_default();
        let mine = self.records.get(key);
        if c.is_empty() || self.hidden.contains(key) || idx.skipped.contains_key(key) {
            return Standing::Quiet;
        }
        if mine.is_some_and(|m| c.iter().all(|c| c.rec.same(m))) {
            return Standing::Quiet;
        }
        match c {
            [one] if mine.is_none_or(|m| contains(&one.rec.v, &m.v) && one.rec.v != m.v) => {
                Standing::Single
            }
            _ => Standing::Conflict,
        }
    }

    /// The waiting list, PROD first.
    pub fn rows(&self, ctx: &Ctx<'_>) -> Vec<Row> {
        if self.waiting.is_empty() {
            return Vec::new();
        }
        let idx = ctx.local.index(&self.links);
        let gate = Gate::new(self, ctx, &idx);
        let mut out = Vec::new();
        for (key, cands) in &self.waiting {
            if (self.intent.as_ref()).is_some_and(|i| i.items.contains_key(key)) {
                continue; // On its way (the preview).
            }
            let conflict = match self.standing(key, &idx) {
                Standing::Quiet => continue,
                Standing::Single => false,
                Standing::Conflict => true,
            };
            let Some((what, id)) = What::of(key) else {
                continue;
            };
            let here = idx.items.get(key);
            let mine = self.records.get(key);
            let mut reasons: Vec<Reason> = Vec::new();
            for c in cands {
                for r in gate.reasons(key, &c.rec, mine) {
                    if !reasons.contains(&r) {
                        reasons.push(r);
                    }
                }
            }
            if reasons.is_empty() && !conflict {
                reasons.push(Reason::Many);
            }
            let prod = what == What::Session
                && (here.is_some_and(|h| is_prod(&h.known, &gate.labels))
                    || (cands.iter()).any(|c| c.rec.prod || is_prod(&c.rec.body, &gate.labels)));
            let adds = match what {
                What::Session => gate.adds(id, here),
                _ => Vec::new(),
            };
            let was = mine.and_then(|m| m.was.as_ref());
            let shown = here.map_or(&cands[0].rec.body, |h| &h.known);
            out.push(Row {
                what,
                name: plain(here.map_or(&cands[0].rec.name, |h| &h.name), 200),
                folder: match what {
                    What::Folder => plain(id, 200),
                    _ => show(shown.get("folder"), SHORT),
                },
                here: here.is_some(),
                deleted: here.is_none() && mine.is_some_and(|m| m.gone),
                prod,
                conflict,
                // Only what came with many others, and would have gone in by itself otherwise, is for the bulk button:
                // it also takes rows that nobody has looked at.
                single: conflict || prod || reasons != [Reason::Many],
                reasons,
                offers: (cands.iter())
                    .map(|c| Offer {
                        hash: c.rec.h.clone(),
                        gone: c.rec.gone,
                        by: c.rec.by.clone(),
                        files: self.names_of(&c.from),
                        changes: if c.rec.gone {
                            Vec::new()
                        } else {
                            changes(what, here.map(|h| &h.known), was, &c.rec.body)
                        },
                    })
                    .collect(),
                adds,
                key: key.clone(),
            });
        }
        out.sort_by(|a, b| {
            (!a.prod, !a.conflict, a.what, &a.name).cmp(&(!b.prod, !b.conflict, b.what, &b.name))
        });
        out
    }

    /// Carries out what a person chose. A choice about a version that isn't offered any more is left out. Nothing is
    /// changed on an error: work on a copy.
    pub fn decide(&mut self, picks: &[(String, Choice)], ctx: &Ctx<'_>) -> Changes {
        let idx = ctx.local.index(&self.links);
        let mut take = Vec::new();
        for (key, choice) in picks {
            let edited = match (idx.hash(key), self.records.get(key)) {
                (Some(h), Some(r)) => r.gone || r.h != h,
                (Some(_), None) => true,
                (None, Some(r)) => !r.gone,
                (None, None) => false,
            };
            if edited && !self.hidden.contains(key) && !idx.skipped.contains_key(key) {
                self.edited(key, ctx.local, &idx);
                self.resolve(key, &idx);
            }
            let Some(cands) = self.waiting.get(key).cloned() else {
                continue;
            };
            let conflict = !matches!(self.standing(key, &idx), Standing::Single);
            let mine = self.records.get(key).cloned();
            let first = mine.as_ref().map(|m| m.v.clone()).unwrap_or_default();
            let all = (cands.iter()).try_fold(first, |v, c| joined(&v, &c.rec.v));
            // The decider has seen every version, and that is an edit of its own (M3).
            let own = conflict || (*choice == Choice::Mine && mine.is_some());
            let Some(all) = all.and_then(|mut v| (!own || self.bump(&mut v)).then_some(v)) else {
                self.leave_out(key);
                continue;
            };
            match choice {
                Choice::Theirs(hash) => {
                    let Some(c) = cands.iter().find(|c| c.rec.h == *hash) else {
                        continue;
                    };
                    let mut rec = c.rec.clone();
                    if conflict {
                        rec.v = all;
                    }
                    take.push((key.clone(), rec));
                }
                Choice::Mine => {
                    let lost = cands[0].rec.clone();
                    self.waiting.remove(key);
                    self.unsent = true;
                    let Some(mut rec) = mine else {
                        // New elsewhere: left out here, and no word to the others.
                        let mut rec = lost;
                        rec.v = all;
                        self.hidden.insert(key.clone());
                        self.records.insert(key.clone(), rec);
                        continue;
                    };
                    rec.v = all;
                    rec.by.clone_from(&self.name);
                    // What was turned down can still be had: it is what "Take back" of this step brings.
                    let was = self.as_it_would_be(key, &lost, ctx, &idx);
                    let back = Back {
                        was,
                        now: (!rec.gone).then(|| rec.h.clone()),
                        name: rec.name.clone(),
                    };
                    self.records.insert(key.clone(), rec);
                    self.keep_back(ctx.now, [(key.clone(), back)].into(), true);
                }
            }
        }
        self.prepare(take, ctx, &idx)
    }

    /// Adds what was left out here after all.
    pub fn unhide(&mut self, ctx: &Ctx<'_>) -> Changes {
        let idx = ctx.local.index(&self.links);
        let picks = (std::mem::take(&mut self.hidden).into_iter())
            .filter(|k| !idx.items.contains_key(k))
            .filter_map(|k| self.records.get(&k).map(|r| (k.clone(), r.clone())))
            .collect();
        self.prepare(picks, ctx, &idx)
    }

    /// Instead of sending what differs here: brings this computer back to what was last sent and taken.
    pub fn revert(&mut self, ctx: &Ctx<'_>) -> Changes {
        let idx = ctx.local.index(&self.links);
        let picks = (self.edits(&idx).into_iter())
            .filter_map(|(k, _)| self.records.get(&k).map(|r| (k.clone(), r.clone())))
            .collect();
        self.prepare(picks, ctx, &idx)
    }

    /// Takes the last changes back. They are edits like any other then: the next pass sends them. Returns the names of items
    /// that were edited since and stay.
    pub fn take_back(&mut self, ctx: &Ctx<'_>) -> (Changes, Vec<String>) {
        let idx = ctx.local.index(&self.links);
        let Some(g) = self.undo.pop() else {
            return (Changes::default(), Vec::new());
        };
        let mut left = Vec::new();
        let mut out = self.no_changes();
        for (key, b) in g.items {
            if idx.hash(&key) != b.now.as_deref() {
                left.push(b.name);
                continue;
            }
            let was = (b.was.clone())
                .and_then(|w| serde_json::from_value::<Entry>(w).ok())
                .and_then(|e| {
                    let to_shared = |id: &str| self.links.get(id).cloned();
                    item::session_body(&e, &to_shared).ok()
                });
            out.rerouted
                .extend(was.and_then(|to| self.moved(&key, &to, ctx, &idx)));
            out.ops.push(Op {
                key,
                expect: b.now,
                to: b.was.map_or(To::Gone, To::Whole),
                drop: BTreeSet::new(),
                // Undone: the whole session as it was here.
                moved: false,
            });
        }
        (out, left)
    }

    fn no_changes(&self) -> Changes {
        Changes {
            links: self.links.clone(),
            ..Changes::default()
        }
    }

    /// The local id of the session, if `new` leads somewhere else than what is here, or was here until it was deleted.
    fn moved(&self, key: &str, new: &Body, ctx: &Ctx<'_>, idx: &Index) -> Option<String> {
        let (What::Session, id) = What::of(key)? else {
            return None;
        };
        let was = self.records.get(key).and_then(|m| m.was.as_ref());
        let old = (idx.items.get(key).map(|h| &h.known)).or(was.map(|w| &w.body));
        let elsewhere = old.is_some_and(|old| route_and_guards(old, new).0);
        // One that wasn't here, and yet a tunnel goes through it: whoever set that up meant the one before.
        let revived = !idx.items.contains_key(key) && tunnels(ctx, &self.links, id) > 0;
        let moved = elsewhere || revived;
        moved.then(|| local_id(&self.links, id))
    }

    /// Credentials of the session here, which don't follow it to another place (M8): the same address by another way is
    /// another machine, and Telnet and FTP have no host key that would tell (GHSA-46cm-f6wh-mw2h).
    fn detach(&self, key: &str, ctx: &Ctx<'_>) -> BTreeSet<String> {
        let entry = (What::of(key)).and_then(|(_, id)| ctx.local.session(&self.links, id));
        let Some(e) = entry else {
            return BTreeSet::new();
        };
        let proxy = e.ssh.proxy.as_ref().and_then(|p| p.credential.as_ref());
        let gateway = (e.desktop.gateway.as_ref()).and_then(|g| g.credential.as_ref());
        (e.credential.iter().chain(proxy).chain(gateway))
            .cloned()
            .collect()
    }

    fn as_it_would_be(&self, key: &str, rec: &Record, ctx: &Ctx<'_>, idx: &Index) -> Option<Value> {
        if rec.gone {
            return None;
        }
        let moved = self.moved(key, &rec.body, ctx, idx).is_some();
        let mut copy = ctx.local.clone();
        let mut c = self.no_changes();
        c.ops.push(Op {
            key: key.to_owned(),
            expect: idx.hash(key).map(str::to_owned),
            to: To::Body(known_of(key, &rec.body)),
            drop: if moved {
                self.detach(key, ctx)
            } else {
                BTreeSet::new()
            },
            moved,
        });
        c.apply(&mut copy);
        whole(&copy, &copy.index(&self.links), key)
    }

    /// The changes that make these records true here, and the intent that goes with them.
    fn prepare(&mut self, picks: Vec<(String, Record)>, ctx: &Ctx<'_>, idx: &Index) -> Changes {
        let mut intent = Intent {
            at: ctx.now,
            items: BTreeMap::new(),
        };
        let mut out = Changes::default();
        for (key, mut rec) in picks {
            let here = idx.items.get(&key);
            let now = (!rec.gone).then(|| rec.h.clone());
            let (mut drop, mut moved) = (BTreeSet::new(), false);
            if rec.gone {
                rec.was =
                    (self.records.get(&key)).and_then(|m| State::was(&key, m, &ctx.local.labels));
            } else if let Some(id) = self.moved(&key, &rec.body, ctx, idx) {
                out.rerouted.push(id);
                (drop, moved) = (self.detach(&key, ctx), true);
            }
            if let (Some((What::Session, id)), None, false) = (What::of(&key), here, rec.gone)
                && ctx.local.sessions.iter().any(|e| e.id == id)
            {
                // A session here has this id and is linked under another one.
                let own = format!("s-sync-{}", &crate::sha(id.as_bytes())[..16]);
                self.links.insert(own, id.to_owned());
            }
            out.ops.push(Op {
                expect: here.map(|h| h.hash.clone()),
                to: if rec.gone {
                    To::Gone
                } else {
                    To::Body(known_of(&key, &rec.body))
                },
                drop,
                moved,
                key: key.clone(),
            });
            let marked = matches!(What::of(&key), Some((What::Session | What::Snippet, _)));
            let want = Want {
                back: Back {
                    was: whole(ctx.local, idx, &key),
                    now,
                    name: here.map_or_else(|| rec.name.clone(), |h| h.name.clone()),
                },
                fresh: (marked && here.is_none() && !rec.gone).then(|| rec.by.clone()),
                rec,
            };
            intent.items.insert(key, want);
        }
        out.links = self.links.clone();
        if !intent.items.is_empty() {
            self.intent = Some(intent);
        }
        out
    }
}

/// The rows the bulk button takes, and how many it leaves (M9).
pub fn bulk(rows: &[Row]) -> (Vec<(String, Choice)>, usize) {
    let (many, one): (Vec<&Row>, Vec<&Row>) = rows.iter().partition(|r| !r.single);
    let picks = (many.iter())
        .filter_map(|r| {
            Some((
                r.key.clone(),
                Choice::Theirs(r.offers.first()?.hash.clone()),
            ))
        })
        .collect();
    (picks, one.len())
}

fn known_of(key: &str, body: &Body) -> Body {
    let Some((what, id)) = What::of(key) else {
        return Body::new();
    };
    item::normal(what, id, body)
        .map(|n| n.known)
        .unwrap_or_default()
}

/// False: together they name too many computers.
#[must_use]
fn merge_into(a: &mut Record, b: &Record) -> bool {
    let Some(v) = joined(&a.v, &b.v) else {
        return false;
    };
    a.v = v;
    a.prod |= b.prod;
    for h in &b.has {
        if !a.has.contains(h) {
            a.has.push(h.clone());
        }
    }
    a.has.sort();
    // The same on every computer, whoever joins.
    if b.by > a.by {
        a.by.clone_from(&b.by);
    }
    true
}

impl Changes {
    pub fn is_empty(&self) -> bool {
        self.ops.is_empty()
    }

    pub fn len(&self) -> usize {
        self.ops.len()
    }

    fn of(&self, w: What) -> impl Iterator<Item = (&str, &Op)> {
        (self.ops.iter()).filter_map(move |o| match What::of(&o.key) {
            Some((x, id)) if x == w => Some((id, o)),
            _ => None,
        })
    }

    pub fn has_labels(&self) -> bool {
        self.of(What::Label).next().is_some()
    }

    pub fn has_sessions(&self) -> bool {
        self.of(What::Session)
            .chain(self.of(What::Folder))
            .next()
            .is_some()
    }

    /// Local ids of the sessions this takes away, for the list of deleted ones (S3).
    pub fn sessions_gone(&self) -> Vec<String> {
        let back: HashMap<&str, &str> = (self.links.iter())
            .map(|(a, b)| (b.as_str(), a.as_str()))
            .collect();
        (self.of(What::Session))
            .filter(|(_, op)| op.to == To::Gone)
            .map(|(id, _)| (*back.get(id).unwrap_or(&id)).to_owned())
            .collect()
    }

    pub fn has_snippets(&self) -> bool {
        self.of(What::Snippet).next().is_some()
    }

    /// Every store in memory; the app calls the three below, one write each.
    pub fn apply(&self, l: &mut Local) {
        self.labels(&mut l.labels);
        self.sessions(&mut l.sessions, &mut l.folders, &mut l.looks);
        self.snippets(&mut l.snippets);
    }

    pub fn labels(&self, l: &mut EnvLabels) {
        for (name, op) in self.of(What::Label) {
            let only = Local {
                labels: l.clone(),
                ..Local::default()
            };
            if only.index(&self.links).hash(&op.key) != op.expect.as_deref() {
                continue;
            }
            match &op.to {
                To::Gone => drop(l.remove(name)),
                To::Body(b) => drop(put_label(l, name, b)),
                To::Whole(Value::Object(b)) => drop(put_label(l, name, b)),
                To::Whole(_) => {}
            }
        }
    }

    pub fn sessions(
        &self,
        entries: &mut Vec<Entry>,
        folders: &mut Vec<Vec<String>>,
        looks: &mut Vec<(Vec<String>, Look)>,
    ) {
        if !self.has_sessions() {
            return;
        }
        let back: HashMap<&str, &str> = (self.links.iter())
            .map(|(a, b)| (b.as_str(), a.as_str()))
            .collect();
        let local_id = |id: &str| back.get(id).map(|s| (*s).to_owned());
        let sync_id = |id: &str| self.links.get(id).cloned();
        let at: HashMap<String, usize> = (entries.iter().enumerate())
            .map(|(n, e)| (item::shared(&self.links, &e.id).to_owned(), n))
            .collect();
        let mut gone = BTreeSet::new();
        for (id, op) in self.of(What::Session) {
            let here = at.get(id).copied();
            let now = here.map(|n| {
                item::session_body(&entries[n], &sync_id).map(|b| item::hash(What::Session, &b))
            });
            let same = match (&now, &op.expect) {
                (None, None) => true,
                (Some(Ok(h)), Some(e)) => h == e,
                _ => false,
            };
            if !same {
                continue;
            }
            let base = here.map_or_else(
                || Entry {
                    id: local_id(id).unwrap_or_else(|| id.to_owned()),
                    ..Entry::default()
                },
                |n| entries[n].clone(),
            );
            let new = match &op.to {
                To::Gone => {
                    gone.extend(here);
                    continue;
                }
                To::Body(b) => item::put_session(&base, b, &local_id).ok(),
                To::Whole(v) => serde_json::from_value(v.clone()).ok(),
            };
            let Some(mut e) = new else { continue };
            if e.credential.as_ref().is_some_and(|c| op.drop.contains(c)) {
                e.credential = None;
            }
            if let Some(p) = &mut e.ssh.proxy
                && p.credential.as_ref().is_some_and(|c| op.drop.contains(c))
            {
                p.credential = None;
            }
            if let Some(g) = &mut e.desktop.gateway
                && g.credential.as_ref().is_some_and(|c| op.drop.contains(c))
            {
                g.credential = None;
            }
            if op.moved {
                e.mosh.elsewhere();
            }
            match here {
                Some(n) => entries[n] = e,
                None => entries.push(e),
            }
        }
        let mut n = 0;
        entries.retain(|_| {
            n += 1;
            !gone.contains(&(n - 1))
        });
        let only = Local {
            folders: folders.clone(),
            looks: looks.clone(),
            ..Local::default()
        };
        let idx = only.index(&self.links);
        for (id, op) in self.of(What::Folder) {
            if idx.hash(&op.key) != op.expect.as_deref() {
                continue;
            }
            let path = item::folder_path(id);
            let old = looks.iter().position(|(p, _)| *p == path);
            let old = old.map(|n| looks.remove(n).1);
            let look = match &op.to {
                To::Gone => {
                    folders.retain(|p| *p != path);
                    continue;
                }
                To::Body(b) => item::put_look(old.as_ref(), b),
                To::Whole(v) => serde_json::from_value(v.clone()).unwrap_or_default(),
            };
            if !folders.contains(&path) {
                folders.push(path.clone());
            }
            if !look.is_empty() {
                looks.push((path, look));
            }
        }
        folders.sort();
        looks.sort_by(|a, b| a.0.cmp(&b.0));
    }

    pub fn snippets(&self, list: &mut Vec<Snippet>) {
        if !self.has_snippets() {
            return;
        }
        let only = Local {
            snippets: list.clone(),
            ..Local::default()
        };
        let idx = only.index(&self.links);
        for (id, op) in self.of(What::Snippet) {
            if idx.hash(&op.key) != op.expect.as_deref() || idx.skipped.contains_key(&op.key) {
                continue;
            }
            let b = match &op.to {
                To::Gone => {
                    list.retain(|s| s.id != id);
                    continue;
                }
                To::Body(b) | To::Whole(Value::Object(b)) => b,
                To::Whole(_) => continue,
            };
            let text = |k: &str| {
                b.get(k)
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned()
            };
            let new = Snippet {
                id: id.to_owned(),
                name: text("name"),
                text: text("text"),
            };
            match list.iter_mut().find(|s| s.id == id) {
                Some(s) => *s = new,
                None => list.push(new),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// SSH-017: without the word the system's ssh hands the agent on unasked, so losing it is no less than "always".
    #[test]
    fn asking_about_each_use_of_the_agent_is_a_protection() {
        let body = |on: bool, how: Option<&str>| -> Body {
            let mut ssh = json!({ "agent_forwarding": on });
            if let Some(h) = how {
                ssh["agent_forwarding_use"] = json!(h);
            }
            match json!({ "ssh": ssh }) {
                Value::Object(o) => o,
                _ => unreachable!(),
            }
        };
        let ask = body(true, Some("ask"));
        for (old, new, waits) in [
            (&ask, body(true, Some("always")), true),
            (&ask, body(true, None), true),
            (&ask, body(false, None), false),
            (&body(false, None), body(false, Some("always")), true),
            (&body(true, Some("always")), ask.clone(), false),
            (&body(true, None), ask.clone(), false),
            (&ask, ask.clone(), false),
        ] {
            let (route, weaker) = route_and_guards(old, &new);
            assert!(!route);
            assert_eq!(!weaker.is_empty(), waits, "{old:?} -> {new:?}: {weaker:?}");
        }
        assert_eq!(
            route_and_guards(&body(false, None), &ask).1,
            ["ssh.agent_forwarding"]
        );
    }
}
