//! Computers that share a folder, all in memory, with a fuse that ends the power at any step.
#![allow(dead_code)]

use myxterm_sessions::env_labels::{EnvColour, EnvLabel, EnvLabels};
use myxterm_sessions::{Entry, Kind};
use myxterm_snippets::Snippet;
use myxterm_sync::engine::{Home, Joining, Report, Step, Sync, Trouble};
use myxterm_sync::folder::{Object, Storage};
use myxterm_sync::item::Local;
use myxterm_sync::plan::{Changes, Choice, Go, Row};
use myxterm_sync::record::Payload;
use myxterm_sync::seal::Secrets;
use myxterm_sync::state::State;
use myxterm_vault_format::KdfParams;
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::io;
use std::rc::Rc;

pub fn kdf() -> KdfParams {
    KdfParams::insecure_for_tests(64, 1, 1)
}

/// Content and stamp by name.
pub type Files = BTreeMap<String, (Vec<u8>, u64)>;

/// Something a person does at a bad moment.
pub type Edit = Box<dyn FnOnce(&mut Local)>;

/// Counts steps; the power goes at the chosen one, before or after it took effect.
#[derive(Default)]
pub struct Fuse {
    pub steps: Cell<usize>,
    pub at: Cell<Option<(usize, bool)>>,
    dead: Cell<bool>,
}

impl Fuse {
    fn step<T>(&self, f: impl FnOnce() -> T) -> Result<T, String> {
        let n = self.steps.get();
        self.steps.set(n + 1);
        let gone = || Err("power".to_owned());
        if self.dead.get() {
            return gone();
        }
        match self.at.get() {
            Some((at, after)) if at == n => {
                self.dead.set(true);
                if after {
                    f();
                }
                gone()
            }
            _ => Ok(f()),
        }
    }

    pub fn repair(&self) {
        self.dead.set(false);
        self.at.set(None);
        self.steps.set(0);
    }
}

#[derive(Clone, Default)]
pub struct Cloud {
    pub files: Rc<RefCell<Files>>,
    clock: Rc<Cell<u64>>,
    pub fuse: Rc<Fuse>,
    pub writes: Rc<Cell<usize>>,
    pub reads: Rc<Cell<usize>>,
    pub full: Rc<Cell<bool>>,
    pub unmounted: Rc<Cell<bool>>,
}

impl Cloud {
    /// The same folder, seen from a computer with this fuse.
    fn of(&self, fuse: &Rc<Fuse>) -> Cloud {
        Cloud {
            fuse: fuse.clone(),
            ..self.clone()
        }
    }

    pub fn put(&self, name: &str, bytes: Vec<u8>) {
        self.clock.set(self.clock.get() + 1);
        let v = (bytes, self.clock.get());
        self.files.borrow_mut().insert(name.to_owned(), v);
    }

    pub fn get(&self, name: &str) -> Vec<u8> {
        self.files.borrow()[name].0.clone()
    }

    fn there(&self) -> io::Result<()> {
        if self.unmounted.get() {
            return Err(io::ErrorKind::NotFound.into());
        }
        Ok(())
    }
}

impl Storage for Cloud {
    fn list(&self) -> io::Result<Vec<Object>> {
        self.there()?;
        let mut l: Vec<Object> = (self.files.borrow().iter())
            .map(|(n, (b, s))| Object {
                name: n.clone(),
                size: b.len() as u64,
                stamp: *s,
                ready: true,
            })
            .collect();
        l.sort_by_key(|o| std::cmp::Reverse(o.stamp));
        Ok(l)
    }

    fn read(&self, name: &str, _max: u64) -> io::Result<Vec<u8>> {
        self.there()?;
        self.reads.set(self.reads.get() + 1);
        let f = self.files.borrow();
        let (b, _) = f.get(name).ok_or(io::ErrorKind::NotFound)?;
        Ok(b.clone())
    }

    fn replace(&self, name: &str, bytes: &[u8]) -> io::Result<()> {
        self.there()?;
        if self.full.get() {
            return Err(io::ErrorKind::StorageFull.into());
        }
        self.writes.set(self.writes.get() + 1);
        (self.fuse.step(|| self.put(name, bytes.to_vec()))).map_err(io::Error::other)
    }

    fn remove(&self, name: &str) -> io::Result<()> {
        self.there()?;
        self.files.borrow_mut().remove(name);
        Ok(())
    }
}

/// A computer's profile, as on its disk.
#[derive(Default)]
pub struct Disk {
    pub state: RefCell<Option<Vec<u8>>>,
    pub local: RefCell<Local>,
    pub keychain: RefCell<BTreeMap<String, Vec<u8>>>,
    pub fuse: Rc<Fuse>,
    pub now: Cell<u64>,
    /// Credentials that may go to any host.
    pub open: RefCell<Vec<String>>,
    /// Tunnels of the Tunnels page by session.
    pub tunnels: RefCell<BTreeMap<String, usize>>,
    /// The state can't be written just now.
    pub no_save: Cell<bool>,
    pub backups: Cell<usize>,
    pub no_backup: Cell<bool>,
    pub no_tunnels: Cell<bool>,
    /// Sessions the app was told go elsewhere now.
    pub rerouted: RefCell<Vec<String>>,
    /// Runs between the state's save and the stores' write: somebody edits just then.
    pub meanwhile: RefCell<Option<Edit>>,
}

impl Home for Disk {
    fn state(&self) -> Result<Option<State>, String> {
        Ok(self.state.borrow().as_deref().and_then(State::parse))
    }
    fn save(&self, s: &State) -> Result<(), String> {
        if self.no_save.get() {
            return Err("disk full".into());
        }
        let b = s.to_bytes();
        self.fuse.step(|| *self.state.borrow_mut() = Some(b))
    }
    fn local(&self) -> Result<Local, String> {
        Ok(self.local.borrow().clone())
    }
    fn apply(&self, c: &Changes) -> Result<(), String> {
        if let Some(f) = self.meanwhile.borrow_mut().take() {
            f(&mut self.local.borrow_mut());
        }
        self.rerouted.borrow_mut().extend(c.rerouted.clone());
        let l = &self.local;
        self.fuse.step(|| c.labels(&mut l.borrow_mut().labels))?;
        self.fuse.step(|| {
            let l = &mut *l.borrow_mut();
            c.sessions(&mut l.sessions, &mut l.folders, &mut l.looks);
        })?;
        self.fuse.step(|| c.snippets(&mut l.borrow_mut().snippets))
    }
    fn backup(&self) -> Result<(), String> {
        if self.no_backup.get() {
            return Err("disk full".into());
        }
        self.backups.set(self.backups.get() + 1);
        Ok(())
    }
    fn now(&self) -> u64 {
        self.now.get()
    }
    fn any_host(&self, c: &str) -> bool {
        self.open.borrow().iter().any(|o| o == c)
    }
    fn tunnels(&self) -> Result<BTreeMap<String, usize>, String> {
        if self.no_tunnels.get() {
            return Err("unreadable".into());
        }
        Ok(self.tunnels.borrow().clone())
    }
    fn secret(&self, id: &str) -> Result<Option<Secrets>, String> {
        Ok(self
            .keychain
            .borrow()
            .get(id)
            .and_then(|b| Secrets::parse(b)))
    }
    fn keep_secret(&self, id: &str, s: &Secrets) -> Result<(), String> {
        let b = s.to_bytes().to_vec();
        self.keychain.borrow_mut().insert(id.to_owned(), b);
        Ok(())
    }
    fn forget_secret(&self, id: &str) -> Result<(), String> {
        self.keychain.borrow_mut().remove(id);
        Ok(())
    }
}

/// Writes a file as another computer with the key would.
pub fn forge(cloud: &Cloud, pc: &mut Pc, name: &str, f: impl FnOnce(&mut Payload)) {
    let bytes = cloud.get(&pc.state().file.clone());
    let mut p = pc.s().keys.read(&bytes).expect("own file");
    f(&mut p);
    let sealed = pc.s().keys.seal(&p.to_bytes()).expect("seal");
    cloud.put(name, sealed);
}

pub struct Pc {
    pub name: &'static str,
    pub disk: Disk,
    pub cloud: Cloud,
    pub sync: Option<Sync>,
}

impl Pc {
    /// Not connected.
    pub fn new(name: &'static str, cloud: &Cloud) -> Pc {
        let disk = Disk::default();
        disk.now.set(1_800_000_000);
        Pc {
            name,
            cloud: cloud.of(&disk.fuse),
            disk,
            sync: None,
        }
    }

    /// Makes the folder's key.
    pub fn first(&mut self) -> String {
        let j = Joining::new(self.name, "0.1.6", "/f", kdf()).expect("new");
        let pass = j.passphrase.to_string();
        let (s, _) = j
            .finish(&self.disk, &self.cloud, false, &[])
            .expect("finish");
        self.sync = Some(s);
        pass
    }

    pub fn joining(&self, pass: &str) -> Joining {
        let go = &mut |_, _| true;
        Joining::join(self.name, "0.1.6", "/f", &self.cloud, pass, go).expect("join")
    }

    pub fn join(&mut self, pass: &str) -> Report {
        let j = self.joining(pass);
        let (s, r) = j
            .finish(&self.disk, &self.cloud, false, &[])
            .expect("finish");
        self.sync = Some(s);
        r
    }

    /// Two computers with the same key, connected and quiet.
    pub fn pair(cloud: &Cloud) -> (Pc, Pc) {
        let (mut a, mut b) = (Pc::new("Desktop", cloud), Pc::new("Laptop", cloud));
        let pass = a.first();
        b.join(&pass);
        a.pass();
        (a, b)
    }

    pub fn s(&mut self) -> &mut Sync {
        self.sync.as_mut().expect("connected")
    }

    pub fn passphrase(&self) -> String {
        let s = self.sync.as_ref().expect("connected");
        s.passphrase(&self.disk).expect("passphrase").to_string()
    }

    pub fn state(&self) -> &State {
        &self.sync.as_ref().expect("connected").state
    }

    pub fn go(&mut self, go: Go) -> Result<Report, Trouble> {
        let s = self.sync.as_mut().expect("connected");
        s.pass(&self.disk, &self.cloud, go, false)
    }

    pub fn try_pass(&mut self) -> Result<Report, Trouble> {
        self.go(Go::default())
    }

    pub fn pass(&mut self) -> Report {
        self.try_pass().expect("pass")
    }

    pub fn step(&mut self, step: &Step) -> Report {
        let s = self.sync.as_mut().expect("connected");
        s.step(&self.disk, &self.cloud, step).expect("step")
    }

    pub fn decide(&mut self, key: &str, c: Choice) -> Report {
        let s = self.sync.as_mut().expect("connected");
        let step = Step::Decide(vec![(key.to_owned(), c)]);
        s.step(&self.disk, &self.cloud, &step).expect("decide")
    }

    /// Takes the first offer of a row.
    pub fn take(&mut self, r: &Row) -> Report {
        self.decide(&r.key, Choice::Theirs(r.offers[0].hash.clone()))
    }

    /// The app starts again with what is on the disk.
    pub fn restart(&mut self) {
        self.disk.fuse.repair();
        self.sync = Sync::open(&self.disk).expect("open");
    }

    pub fn edit(&self, f: impl FnOnce(&mut Local)) {
        f(&mut self.disk.local.borrow_mut());
    }

    pub fn edit_session(&self, id: &str, f: impl FnOnce(&mut Entry)) {
        self.edit(|l| f(l.sessions.iter_mut().find(|e| e.id == id).expect("session")));
    }

    pub fn session(&self, id: &str) -> Option<Entry> {
        let l = self.disk.local.borrow();
        l.sessions.iter().find(|e| e.id == id).cloned()
    }

    pub fn notes(&self, id: &str) -> Option<String> {
        self.session(id)?.notes
    }
}

pub fn ssh(id: &str, name: &str, host: &str) -> Entry {
    Entry {
        id: id.into(),
        name: name.into(),
        host: host.into(),
        kind: Kind::Ssh,
        ..Entry::default()
    }
}

pub fn snippet(id: &str, name: &str, text: &str) -> Snippet {
    Snippet {
        id: id.into(),
        name: name.into(),
        text: text.into(),
    }
}

pub fn label(name: &str, production_like: bool) -> EnvLabel {
    EnvLabel {
        name: name.into(),
        colour: EnvColour::Blue,
        production_like,
    }
}

pub fn labels(l: &[EnvLabel]) -> EnvLabels {
    EnvLabels::new(l.to_vec()).expect("labels")
}

/// Small and repeatable.
pub struct Rng(pub u64);

impl Rng {
    pub fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        usize::try_from(self.0 % n as u64).expect("small")
    }
}
