#![allow(dead_code)]

use myxterm_sessions::env_labels::EnvLabels;
use myxterm_sessions::{Ask, Entry};
use myxterm_team::folder::{At, Listing, Object, Storage};
use myxterm_team::keys::Private;
use myxterm_team::lines::Invite;
use myxterm_team::list::{Chain, Person, Role};
use myxterm_team::look::{Lists, Offer};
use myxterm_team::plan::{Changes, Choice, Ctx, Reason, Stale, Theirs, Waiting, find};
use myxterm_team::publish::{Item, Me, Refused};
use myxterm_team::session::Shared;
use myxterm_team::state::{State, Team};
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

pub fn key(n: u8) -> Private {
    Private::from_bytes(&[n; 32]).expect("32 bytes")
}

pub fn person(name: &str, n: u8, role: Role) -> Person {
    Person {
        name: name.into(),
        key: key(n).key(),
        role,
    }
}

pub fn owner(name: &str, n: u8) -> Person {
    person(name, n, Role::Owner)
}

pub fn editor(name: &str, n: u8) -> Person {
    person(name, n, Role::Editor)
}

/// Anna (1) made the team, Ben (2) edits.
pub fn team() -> Chain {
    let c = Chain::found("Net ops", "Anna", &key(1), 100).expect("a team");
    c.with(vec![owner("Anna", 1), editor("Ben", 2)], &key(1), 200)
        .expect("a second list")
}

pub fn shared(name: &str, host: &str) -> Shared {
    Shared {
        name: name.into(),
        host: host.into(),
        ..Shared::default()
    }
}

pub fn entry(id: &str, name: &str, host: &str) -> Entry {
    Entry {
        id: id.into(),
        name: name.into(),
        host: host.into(),
        ..Entry::default()
    }
}

/// By whether it is in the root, and name: content and time.
pub type Files = BTreeMap<(bool, String), (Vec<u8>, u64)>;

/// A team's folder in memory that counts what is read.
#[derive(Default)]
pub struct Mem {
    files: Mutex<Files>,
    pub reads: AtomicUsize,
}

impl Mem {
    pub fn put(&self, at: At, name: &str, bytes: &[u8]) {
        static STAMP: AtomicU64 = AtomicU64::new(1);
        let stamp = STAMP.fetch_add(1, Ordering::SeqCst);
        let mut f = self.files.lock().unwrap();
        f.insert((at == At::Root, name.into()), (bytes.to_vec(), stamp));
    }

    pub fn remove(&self, at: At, name: &str) {
        self.files
            .lock()
            .unwrap()
            .remove(&(at == At::Root, name.to_owned()));
    }

    pub fn get(&self, at: At, name: &str) -> Vec<u8> {
        self.files.lock().unwrap()[&(at == At::Root, name.to_owned())]
            .0
            .clone()
    }

    pub fn names(&self) -> Vec<String> {
        let f = self.files.lock().unwrap();
        f.keys().filter(|k| !k.0).map(|k| k.1.clone()).collect()
    }

    /// Everything in it, to go back to later.
    pub fn copy(&self) -> Files {
        self.files.lock().unwrap().clone()
    }

    pub fn back_to(&self, c: Files) {
        *self.files.lock().unwrap() = c;
    }

    pub fn touch_all(&self) {
        let all = self.copy();
        for ((root, name), (bytes, _)) in all {
            self.put(if root { At::Root } else { At::Sessions }, &name, &bytes);
        }
    }
}

impl Storage for Mem {
    fn list(&self) -> io::Result<Listing> {
        let f = self.files.lock().unwrap();
        let all = |root: bool| {
            (f.iter().filter(move |(k, _)| k.0 == root))
                .map(|(k, (b, s))| Object {
                    name: k.1.clone(),
                    size: b.len() as u64,
                    stamp: *s,
                })
                .collect()
        };
        Ok(Listing {
            lists: all(true),
            sessions: all(false),
            cut: false,
        })
    }

    fn read(&self, at: At, name: &str, _: usize) -> io::Result<Vec<u8>> {
        if at == At::Sessions {
            self.reads.fetch_add(1, Ordering::SeqCst);
        }
        let f = self.files.lock().unwrap();
        let b = f.get(&(at == At::Root, name.to_owned()));
        b.map(|b| b.0.clone())
            .ok_or_else(|| io::ErrorKind::NotFound.into())
    }

    fn write(&self, at: At, name: &str, bytes: &[u8]) -> io::Result<()> {
        self.put(at, name, bytes);
        Ok(())
    }
}

/// One person's MyXterm.
pub struct Pc {
    pub state: State,
    pub list: Vec<Entry>,
    pub labels: EnvLabels,
    pub tunnels: BTreeMap<String, usize>,
    pub now: u64,
    pub key: u8,
    pub team: String,
}

impl Pc {
    pub fn new(key: u8) -> Pc {
        Pc {
            state: State::default(),
            list: Vec::new(),
            labels: EnvLabels::default(),
            tunnels: BTreeMap::new(),
            now: 1_000,
            key,
            team: String::new(),
        }
    }

    /// Runs something of the state with this computer's sessions, and writes what it says.
    pub fn with<T>(&mut self, f: impl FnOnce(&mut State, &str, &Ctx<'_>) -> (Changes, T)) -> T {
        self.now += 10;
        let ctx = Ctx {
            sessions: &self.list,
            labels: &self.labels,
            tunnels: &self.tunnels,
            now: self.now,
        };
        // Through its file, as it happens for real.
        let mut s = State::parse(&self.state.to_bytes()).expect("a state");
        let (ch, out) = f(&mut s, &self.team, &ctx);
        ch.apply(&mut self.list).expect("nobody edits meanwhile");
        self.state = s;
        out
    }

    fn me(&self, name: &str) -> Me {
        let tops = self.list.iter().filter_map(|e| e.folder.first().cloned());
        Me {
            name: name.into(),
            user: None,
            folder: "/team".into(),
            tops: tops.collect(),
            now: self.now,
        }
    }

    pub fn join(&mut self, m: &Mem, line: Option<&str>) -> Result<(), Refused> {
        self.join_with(m, line, usize::MAX)
    }

    pub fn join_with(&mut self, m: &Mem, line: Option<&str>, budget: usize) -> Result<(), Refused> {
        self.join_only(m, line)?;
        self.pass_with(m, None, budget);
        Ok(())
    }

    /// Without the first look.
    pub fn join_only(&mut self, m: &Mem, line: Option<&str>) -> Result<(), Refused> {
        let line = line.map(|l| Invite::parse(l).expect("a line"));
        let me = self.me("");
        self.team = (self.state).join(m, line.as_ref(), &me, &self.list)?;
        Ok(())
    }

    /// This team takes over from the team `old`.
    pub fn follow(&mut self, old: &str, only: Option<&BTreeSet<String>>) -> Result<(), Stale> {
        self.with(|s, team, ctx| match s.follow_new(old, team, only, ctx) {
            Ok(ch) => (ch, Ok(())),
            Err(e) => (Changes::default(), Err(e)),
        })
    }

    /// The list of people that waits for a yes.
    pub fn offer(&self) -> Offer {
        match &self.t().found.lists {
            Lists::Ask(o) => (**o).clone(),
            l => panic!("{l:?}"),
        }
    }

    pub fn found(&mut self, m: &Mem, name: &str) {
        let (k, me) = (key(self.key), self.me(name));
        let id = self.state.found(m, "Net ops", &me, &k, "secret");
        self.team = id.expect("a team");
    }

    pub fn t(&self) -> &Team {
        self.state.team(&self.team).expect("in the team")
    }

    pub fn t_mut(&mut self) -> &mut Team {
        let id = self.team.clone();
        self.state
            .teams
            .iter_mut()
            .find(|t| t.id == id)
            .expect("in the team")
    }

    pub fn pass(&mut self, m: &Mem) {
        self.pass_with(m, None, usize::MAX);
    }

    pub fn pass_with(&mut self, m: &Mem, yes: Option<&str>, budget: usize) {
        self.with(|s, team, ctx| {
            let t = s.teams.iter_mut().find(|t| t.id == team).unwrap();
            t.look(m, yes, budget, ctx.now).unwrap();
            (s.settle(team, ctx), ())
        });
    }

    /// Publishes; the id in the team.
    pub fn publish(&mut self, m: &Mem, id: Option<&str>, b: &Shared) -> Result<String, Refused> {
        let item = Item::Session {
            id: id.map(str::to_owned),
            body: Box::new(b.clone()),
        };
        self.item(m, &item)
    }

    pub fn item(&mut self, m: &Mem, i: &Item) -> Result<String, Refused> {
        self.now += 10;
        let (k, now) = (key(self.key), self.now);
        let list = self.list.clone();
        self.t_mut().publish(m, i, &list, &k, now)
    }

    /// Somebody who published a session from nowhere takes it in and opens it.
    pub fn have(&mut self, id: &str) {
        self.say(id, Choice::Show);
        self.say(id, Choice::Seen);
    }

    /// The owner puts Ben (2) and others on the list; they sign with their keys.
    pub fn add(&mut self, m: &Mem, name: &str, n: u8, role: Role) -> Result<(), Refused> {
        self.now += 10;
        let (k, now) = (key(self.key), self.now);
        self.t_mut().add_person(m, person(name, n, role), &k, now)
    }

    pub fn remove(&mut self, m: &Mem, n: u8) -> Result<(), Refused> {
        self.now += 10;
        let (k, now) = (key(self.key), self.now);
        self.t_mut().remove_person(m, &key(n).key(), &k, now)
    }

    pub fn waiting(&self) -> Vec<Waiting> {
        let ctx = Ctx {
            sessions: &self.list,
            labels: &self.labels,
            tunnels: &self.tunnels,
            now: self.now,
        };
        self.state.waiting(&self.team, &ctx)
    }

    pub fn reasons(&self, id: &str) -> Vec<Reason> {
        let w = self.waiting().into_iter().find(|w| w.id == id);
        w.map(|w| w.reasons).unwrap_or_default()
    }

    pub fn say(&mut self, id: &str, c: Choice) {
        let seen = self.t().sessions[id].top().1.to_owned();
        self.answer(id, c, Some(&seen)).expect("an answer");
    }

    pub fn answer(&mut self, id: &str, c: Choice, seen: Option<&str>) -> Result<(), Stale> {
        self.with(|s, team, ctx| match s.decide(team, id, c, seen, ctx) {
            Ok(ch) => (ch, Ok(())),
            Err(e) => (Changes::default(), Err(e)),
        })
    }

    /// What the question for "Use the team's" shows.
    pub fn theirs(&mut self, id: &str) -> Option<Theirs> {
        self.with(|s, team, ctx| (Changes::default(), s.theirs(team, id, ctx)))
    }

    pub fn get(&self, id: &str) -> Option<&Entry> {
        find(&self.list, &self.team, id)
    }

    pub fn edit(&mut self, id: &str, f: impl FnOnce(&mut Entry)) {
        let own = self.get(id).expect("here").id.clone();
        f(self.list.iter_mut().find(|e| e.id == own).unwrap());
    }

    pub fn ask(&self, id: &str) -> Ask {
        self.get(id)
            .expect("here")
            .team
            .as_ref()
            .expect("a mark")
            .ask
    }
}

/// Anna (1) made a team, Ben (2) edits, a member reads and has joined by the line.
pub struct World {
    pub m: Mem,
    pub anna: Pc,
    pub ben: Pc,
    pub member: Pc,
}

pub fn world() -> World {
    let m = Mem::default();
    let (mut anna, mut ben, mut member) = (Pc::new(1), Pc::new(2), Pc::new(0));
    anna.found(&m, "Anna");
    anna.add(&m, "Ben", 2, Role::Editor).unwrap();
    let line = anna.t().invite().unwrap();
    ben.join(&m, Some(&line)).unwrap();
    ben.t_mut().me = Some(key(2).key());
    member.join(&m, Some(&line)).unwrap();
    World {
        m,
        anna,
        ben,
        member,
    }
}

impl World {
    /// Ben publishes a session, the member takes it in and connects once.
    pub fn known(&mut self, b: &Shared) -> String {
        let id = self.ben.publish(&self.m, None, b).unwrap();
        self.member.pass(&self.m);
        self.member.say(&id, Choice::Seen);
        id
    }

    /// Ben changes it.
    pub fn change(&mut self, id: &str, b: &Shared) {
        self.ben.publish(&self.m, Some(id), b).unwrap();
        self.member.pass(&self.m);
    }
}
