//! Reading the folder: which list of people holds, and which files are the newest versions of the sessions. Decides nothing
//! about the sessions here; that is [`crate::plan`].

use crate::folder::{At, Listing, Object, Storage};
use crate::keys::Key;
use crate::list::{self, BadList, Chain, Person, Role, Stop, walk};
use crate::session::{BadDoc, Doc, MAX_FILE, MAX_STEP};
use crate::state::{Content, File, MAX_HELD, MAX_SESSIONS, Standing, Team, Why};
use myxterm_sync::names::fold;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io;

/// Most bytes of sessions that a pass reads by itself: somebody who touches every file must not keep this computer and its
/// line busy (review S8).
pub const BUDGET: usize = 4 << 20;
/// A file that is this young when it is read is read once more: many shares count time in steps of two seconds.
const YOUNG_SECS: u64 = 3;

/// How the list of people in the folder stands to the one that holds here.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Lists {
    #[default]
    Fine,
    Missing,
    /// None in the folder is a list.
    Damaged,
    Newer,
    /// The folder went back to an older one.
    Older,
    /// The folder is another team's now: its id.
    OtherTeam(String),
    /// Lists that go on in different ways from the one that holds here: the names of their files.
    Two(Vec<String>),
    /// The owners change, or the lists part before the one that holds here: waits for a yes.
    Ask(Box<Offer>),
}

/// A list that waits for the person.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offer {
    /// What a yes is given to.
    pub hash: String,
    pub people: Vec<Person>,
    /// It doesn't go on from the list that holds here.
    pub split: bool,
    /// What it does to the owners. The names in it are the writer's choice, so every one comes with its key (review R2 N4).
    pub changes: Vec<OwnerChange>,
    /// Who signed the first list that is new here, as this computer knows them.
    pub by: Option<Person>,
}

/// One thing a yes to a new list would do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OwnerChange {
    New(Person),
    Gone(Person),
    /// Somebody has a name that belongs to another key here.
    OtherKey {
        now: Person,
        before: Key,
    },
    /// A known key under another name.
    Renamed {
        now: Person,
        before: String,
    },
}

/// What becomes of the owners, key by key.
pub fn owner_changes(before: &[Person], after: &[Person]) -> Vec<OwnerChange> {
    let owns = |of: &[Person], k: &Key| of.iter().any(|p| p.key == *k && p.role == Role::Owner);
    let mut out = Vec::new();
    let mut said = BTreeSet::new();
    for p in after {
        let name = fold(&p.name);
        let known = before.iter().find(|b| b.key == p.key);
        let other = (before.iter()).find(|b| b.key != p.key && fold(&b.name) == name);
        if let Some(b) = other {
            out.push(OwnerChange::OtherKey {
                now: p.clone(),
                before: b.key,
            });
            if p.role == Role::Owner {
                said.insert(name.clone());
            }
        }
        if let Some(b) = known.filter(|b| fold(&b.name) != name) {
            out.push(OwnerChange::Renamed {
                now: p.clone(),
                before: b.name.clone(),
            });
        }
        if other.is_none() && p.role == Role::Owner && !owns(before, &p.key) {
            out.push(OwnerChange::New(p.clone()));
        }
    }
    let gone = (before.iter()).filter(|p| {
        p.role == Role::Owner && !owns(after, &p.key) && !said.contains(&fold(&p.name))
    });
    out.extend(gone.cloned().map(OwnerChange::Gone));
    out
}

/// Every list of people in the folder that can be read, with the name of its file, and why the first bad one can't be.
pub(crate) fn chains(
    store: &dyn Storage,
    all: &[Object],
) -> (Vec<(String, Chain)>, Option<BadList>) {
    let (mut out, mut bad) = (Vec::new(), None);
    for o in all {
        let read = store.read(At::Root, &o.name, list::MAX_FILE);
        match read
            .map_err(|_| BadList::Format)
            .and_then(|b| Chain::parse(&b))
        {
            Ok(c) => out.push((o.name.clone(), c)),
            Err(e) => bad = bad.or(Some(e)),
        }
    }
    (out, bad)
}

/// Those that no other one goes on from. A copy counts once.
pub(crate) fn tips<'a>(all: &[&'a (String, Chain)]) -> Vec<&'a (String, Chain)> {
    let hashes: Vec<Vec<String>> = all.iter().map(|(_, c)| c.hashes()).collect();
    let covered = |n: usize| {
        (hashes.iter().enumerate()).any(|(m, h)| {
            m != n && h.starts_with(&hashes[n]) && (h.len() > hashes[n].len() || m < n)
        })
    };
    (0..all.len())
        .filter(|n| !covered(*n))
        .map(|n| all[n])
        .collect()
}

/// What the last pass found, for the page.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Found {
    pub lists: Lists,
    /// Files with a list that doesn't go on from the one that holds here, while exactly one other does (review R2 S3).
    pub strays: Vec<String>,
    /// The lists in the folder when they were read last.
    seen: Vec<Object>,
    /// Files that aren't used, by reason.
    pub bad: BTreeMap<Why, usize>,
    /// There are more files than are looked at, or more sessions than a team may have.
    pub too_many: bool,
    /// Not everything was read; the next pass goes on.
    pub rest: bool,
    /// Bytes of sessions read by the last pass.
    pub read: usize,
}

fn why(e: BadDoc) -> Why {
    match e {
        BadDoc::Format => Why::Damaged,
        BadDoc::Newer => Why::Newer,
        BadDoc::Team => Why::OtherTeam,
        BadDoc::Unsigned => Why::Unsigned,
        BadDoc::Unfit(_) => Why::Refused,
    }
}

impl Team {
    /// Looks at the folder. `yes`: the hash of the list the person has agreed to. `budget`: most bytes to read.
    pub fn look(
        &mut self,
        store: &dyn Storage,
        yes: Option<&str>,
        budget: usize,
        now: u64,
    ) -> io::Result<()> {
        let l = store.list()?;
        self.read_lists(store, &l.lists, yes, now);
        self.read_sessions(store, &l, budget, now);
        Ok(())
    }

    fn read_lists(&mut self, store: &dyn Storage, all: &[Object], yes: Option<&str>, now: u64) {
        if yes.is_none() && !all.is_empty() && self.found.seen == all {
            return;
        }
        let (all_there, bad) = chains(store, all);
        self.found.seen = all.to_vec();
        self.found.strays.clear();
        let (ours, others): (Vec<_>, Vec<_>) =
            all_there.iter().partition(|(_, c)| c.id() == self.id);
        let ends = tips(&ours);
        let goes_on: Vec<_> = (ends.iter().copied())
            .filter(|(_, c)| c.hashes().starts_with(&self.lists))
            .collect();
        let agreed = |c: &Chain| yes == Some(c.last().hash.as_str());
        let agreed = ends.iter().copied().find(|(_, c)| agreed(c));
        let (file, chain) = match (agreed.as_ref(), &goes_on[..], &ends[..]) {
            (Some(c), ..) | (None, [c], _) | (None, [], [c]) => c,
            (None, [], []) => {
                self.found.lists = match (others.first(), bad) {
                    (Some((_, c)), _) => Lists::OtherTeam(c.id().to_owned()),
                    (None, Some(BadList::Newer)) => Lists::Newer,
                    (None, Some(_)) => Lists::Damaged,
                    (None, None) => Lists::Missing,
                };
                return;
            }
            // Nothing is taken from any of them.
            (None, [], all) | (None, all, _) => {
                self.found.lists = Lists::Two(all.iter().map(|(n, _)| n.clone()).collect());
                return;
            }
        };
        self.found.strays = (ends.iter())
            .filter(|(n, _)| n != file)
            .map(|(n, _)| n.clone())
            .collect();
        let w = walk(&self.lists, chain, yes);
        if let Some(to) = w.to {
            self.hold(chain, to, now);
        }
        self.found.lists = match w.stop {
            Stop::No => Lists::Fine,
            Stop::Older => Lists::Older,
            Stop::Owners(h) => Lists::Ask(Box::new(self.new_list(chain, h, false))),
            Stop::Split(h) => Lists::Ask(Box::new(self.new_list(chain, h, true))),
            Stop::OtherTeam => Lists::OtherTeam(chain.id().to_owned()),
        };
    }

    /// The question about the last list of `chain`.
    fn new_list(&self, chain: &Chain, hash: String, split: bool) -> Offer {
        let l = chain.lists();
        let same = (self.lists.iter().zip(l))
            .take_while(|(h, l)| **h == l.hash)
            .count();
        // Signed by an owner of a list that this computer has held: so the name is one the person knows.
        let by = same.checked_sub(1).zip(l.get(same));
        let people = chain.last().people.clone();
        Offer {
            hash,
            split,
            changes: owner_changes(&self.people, &people),
            by: by.and_then(|(before, l1)| l[before].person(&l1.by).cloned()),
            people,
        }
    }

    fn read_sessions(&mut self, store: &dyn Storage, l: &Listing, budget: usize, now: u64) {
        // What was there when the person joined was asked for; what comes later isn't (review R2 S13).
        if self.first && self.joining.is_none() {
            self.joining = Some(l.sessions.iter().map(|o| o.name.clone()).collect());
        }
        let (mut read, mut rest) = (0, false);
        let mut docs: HashMap<String, Doc> = HashMap::new();
        if !l.cut {
            let there: BTreeSet<&str> = l.sessions.iter().map(|o| o.name.as_str()).collect();
            self.files.retain(|n, _| there.contains(n.as_str()));
            if let Some(j) = &mut self.joining {
                j.retain(|n| there.contains(n.as_str()));
            }
        }
        // Goes on where the last pass had to stop, so that files at the front can't keep the others from being read.
        let from = l.sessions.partition_point(|o| o.name < self.next);
        self.next.clear();
        for o in l.sessions[from..].iter().chain(&l.sessions[..from]) {
            let known = (self.files.get(&o.name)).is_some_and(|f| {
                let settled = f.sure || now.saturating_sub(f.read) < YOUNG_SECS;
                (f.size, f.stamp) == (o.size, o.stamp) && settled
            });
            if known {
                continue;
            }
            let size = usize::try_from(o.size).unwrap_or(usize::MAX);
            if size <= MAX_FILE && read + size > budget {
                if !rest {
                    self.next.clone_from(&o.name);
                }
                rest = true;
                continue;
            }
            let what = if size > MAX_FILE {
                Content::Bad(Why::Damaged)
            } else {
                read += size;
                match self.read_one(store, &o.name) {
                    Ok(d) => {
                        let c = Content::Signed {
                            id: d.id.clone(),
                            rev: d.rev,
                            hash: d.hash.clone(),
                            by: d.by,
                        };
                        docs.insert(o.name.clone(), d);
                        c
                    }
                    Err(w) => Content::Bad(w),
                }
            };
            let again = (self.files.get(&o.name))
                .is_some_and(|f| (f.size, f.stamp) == (o.size, o.stamp) && !f.sure);
            let f = File {
                size: o.size,
                stamp: o.stamp,
                read: now,
                sure: again || o.stamp / 1_000_000_000 + YOUNG_SECS < now,
                what,
            };
            self.files.insert(o.name.clone(), f);
        }
        if let Some(j) = &mut self.joining {
            j.retain(|n| !self.files.contains_key(n));
        }
        self.found.bad.clear();
        for f in self.files.values() {
            if let Content::Bad(w) = f.what {
                *self.found.bad.entry(w).or_default() += 1;
            }
        }
        (self.found.read, self.found.rest, self.found.too_many) = (read, rest, l.cut);
        self.newest(store, &docs, now);
    }

    fn read_one(&self, store: &dyn Storage, name: &str) -> Result<Doc, Why> {
        let b = (store.read(At::Sessions, name, MAX_FILE)).map_err(|_| Why::Damaged)?;
        Doc::parse(&b, &self.id).map_err(why)
    }

    /// Finds the newest version of every session among the files.
    fn newest(&mut self, store: &dyn Storage, docs: &HashMap<String, Doc>, now: u64) {
        struct One<'a> {
            file: &'a str,
            rev: u64,
            hash: &'a str,
            known: bool,
        }
        self.drop_strangers();
        let keys: Vec<_> = self.people.iter().map(|p| p.key).collect();
        let mut room = MAX_HELD.saturating_sub(self.weight());
        self.sessions
            .retain(|_, h| h.rev > 0 || h.waiting.is_some());
        let files = std::mem::take(&mut self.files);
        let mut by_id: BTreeMap<&str, Vec<One<'_>>> = BTreeMap::new();
        for (name, f) in &files {
            if let Content::Signed { id, rev, hash, by } = &f.what {
                by_id.entry(id).or_default().push(One {
                    file: name,
                    rev: *rev,
                    hash,
                    known: keys.contains(by),
                });
            }
        }
        let bad_at = |id: &str| match files.get(&format!("{id}.toml")).map(|f| &f.what) {
            Some(Content::Bad(w)) => Standing::Bad(*w),
            _ => Standing::Missing,
        };
        for (id, h) in &mut self.sessions {
            if !by_id.contains_key(id.as_str()) {
                h.standing = bad_at(id);
            }
        }
        for (id, all) in by_id {
            let held = self.sessions.get(id);
            let (top, hash) = held.map_or((0, ""), |h| h.top());
            let fits = |o: &&One<'_>| o.known && o.rev <= top + MAX_STEP;
            let Some(best) = all.iter().filter(fits).max_by_key(|o| o.rev) else {
                if let Some(h) = self.sessions.get_mut(id) {
                    h.standing = match bad_at(id) {
                        Standing::Missing => Standing::Stranger,
                        s => s,
                    };
                }
                continue;
            };
            let two = |rev: u64, hash: &str| {
                (all.iter()).any(|o| o.known && o.rev == rev && o.hash != hash)
            };
            let standing = if best.rev < top {
                Standing::Older
            } else if two(best.rev, best.hash) || (best.rev == top && best.hash != hash) {
                Standing::Two
            } else {
                Standing::Fine
            };
            if held.is_none() && self.sessions.len() >= MAX_SESSIONS {
                self.found.too_many = true;
                continue;
            }
            let doc = (standing == Standing::Fine && best.rev > top)
                .then(|| match docs.get(best.file) {
                    Some(d) => Some(d.clone()),
                    // Read earlier, when its signer wasn't in the team yet, or another version was the newest.
                    None => {
                        let b = store.read(At::Sessions, best.file, MAX_FILE).ok()?;
                        Doc::parse(&b, &self.id)
                            .ok()
                            .filter(|d| d.hash == best.hash)
                    }
                })
                .flatten();
            if held.is_none() && doc.is_none() {
                continue;
            }
            // One writer must not fill the memory and the disk of everybody (review R2 S5).
            if let Some(d) = &doc {
                let more = d.body.as_ref().map_or(0, crate::state::weight);
                if more > room {
                    self.found.too_many = true;
                    continue;
                }
                room -= more;
            }
            let h = self.sessions.entry(id.to_owned()).or_default();
            h.standing = standing;
            h.highest = h.highest.max(best.rev);
            if let Some(d) = doc {
                if h.name.is_empty() {
                    h.name.clone_from(&d.name);
                }
                h.waiting = Some(d);
                self.moved = now;
            }
        }
        self.files = files;
    }
}
