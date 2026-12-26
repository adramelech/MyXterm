//! Who is in the team (review M1). The file holds every list there ever was; each names the one before it by its hash and is
//! signed by an owner of that one. So a member that was away for a year can walk to today's list, and nobody can jump there.

use crate::canon::{self, BadForm};
use crate::keys::{For, Key, Private, encode, grouped};
use crate::{is_hex, plain_name, sha};
use myxterm_sync::names::fold;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use toml::{Table, Value};

pub const MAX_LISTS: usize = 256;
/// So many of the last lists only take people off: whoever has a stolen key can't fill the file and stay (review R2 L2).
pub const KEPT_FOR_REMOVALS: usize = 16;
pub const MAX_PEOPLE: usize = 32;
pub const MAX_OWNERS: usize = 3;
pub const MAX_PERSON: usize = 40;
pub const MAX_TEAM_NAME: usize = 64;
/// The largest `team.toml`.
pub const MAX_FILE: usize = 2 << 20;
/// The format this version writes and understands.
pub const VERSION: i64 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// Signs lists and sessions.
    Owner,
    /// Signs sessions.
    Editor,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Person {
    pub name: String,
    pub key: Key,
    pub role: Role,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Fields {
    rev: u32,
    /// The hash of the list before; empty for the first.
    prev: String,
    /// The first list only: random, so that no two teams are one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    seed: Option<String>,
    team: String,
    people: Vec<Person>,
    key: Key,
    time: u64,
}

/// One checked list.
#[derive(Debug, Clone, PartialEq)]
pub struct List {
    pub rev: u32,
    /// What the team calls itself.
    pub team: String,
    pub people: Vec<Person>,
    /// Who signed it.
    pub by: Key,
    /// A claim: shown, never used to decide.
    pub time: u64,
    /// Names this list for ever.
    pub hash: String,
    /// As it is in the file, with what this version doesn't know.
    table: Table,
}

impl List {
    pub fn person(&self, key: &Key) -> Option<&Person> {
        self.people.iter().find(|p| p.key == *key)
    }

    pub fn role(&self, key: &Key) -> Option<Role> {
        self.person(key).map(|p| p.role)
    }

    pub fn owners(&self) -> BTreeSet<Key> {
        (self.people.iter())
            .filter(|p| p.role == Role::Owner)
            .map(|p| p.key)
            .collect()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BadList {
    /// Not a list at all.
    Format,
    /// Written by a newer MyXterm.
    Newer,
    /// Nobody who may has signed the list with this number, or it doesn't follow the one before.
    Chain(u32),
    /// The people of the list with this number break a rule.
    People(u32),
    /// There can't be more lists.
    Full,
}

impl From<BadForm> for BadList {
    fn from(_: BadForm) -> BadList {
        BadList::Format
    }
}

/// Every list of a team, checked from the first to the last.
#[derive(Debug, Clone, PartialEq)]
pub struct Chain {
    lists: Vec<List>,
}

fn people_ok(people: &[Person]) -> bool {
    let owners = people.iter().filter(|p| p.role == Role::Owner).count();
    let names: BTreeSet<String> = people.iter().map(|p| fold(&p.name)).collect();
    let keys: BTreeSet<Key> = people.iter().map(|p| p.key).collect();
    (1..=MAX_OWNERS).contains(&owners)
        && people.len() <= MAX_PEOPLE
        && names.len() == people.len()
        && keys.len() == people.len()
        && people.iter().all(|p| plain_name(&p.name, MAX_PERSON))
}

impl Chain {
    /// Reads and checks a `team.toml`.
    pub fn parse(bytes: &[u8]) -> Result<Chain, BadList> {
        if bytes.len() > MAX_FILE {
            return Err(BadList::Format);
        }
        let mut t = canon::parse(bytes)?;
        match t.get("version").and_then(Value::as_integer) {
            Some(VERSION) => {}
            Some(v) if v > VERSION => return Err(BadList::Newer),
            _ => return Err(BadList::Format),
        }
        let Some(Value::Array(lists)) = t.remove("list") else {
            return Err(BadList::Format);
        };
        if lists.is_empty() || lists.len() > MAX_LISTS {
            return Err(BadList::Format);
        }
        let mut chain = Chain { lists: Vec::new() };
        for l in lists {
            let Value::Table(l) = l else {
                return Err(BadList::Format);
            };
            let l = chain.check(l)?;
            chain.lists.push(l);
        }
        Ok(chain)
    }

    /// Whether `table` may come next.
    fn check(&self, table: Table) -> Result<List, BadList> {
        let mut content = table.clone();
        let Some(Value::String(sig)) = content.remove("sig") else {
            return Err(BadList::Format);
        };
        let text = canon::canon(&content)?;
        let f: Fields = (Value::Table(content).try_into()).map_err(|_| BadList::Format)?;
        let before = self.lists.last();
        let follows = match before {
            None => {
                f.rev == 1 && f.prev.is_empty() && f.seed.as_ref().is_some_and(|s| is_hex(s, 32))
            }
            // The team's name stands in the questions: it stays the one people joined (review R2 L4).
            Some(b) => {
                f.rev == b.rev + 1 && f.prev == b.hash && f.seed.is_none() && f.team == b.team
            }
        };
        if !people_ok(&f.people) || !plain_name(&f.team, MAX_TEAM_NAME) {
            return Err(BadList::People(f.rev));
        }
        // The first list is signed by an owner it names itself: its hash is the team's id, which is what people compare.
        let may = (before
            .map_or(f.people.as_slice(), |b| b.people.as_slice())
            .iter())
        .any(|p| p.key == f.key && p.role == Role::Owner);
        if !follows || !may || !f.key.verifies(For::List, &text, &sig) {
            return Err(BadList::Chain(f.rev));
        }
        Ok(List {
            rev: f.rev,
            team: f.team,
            people: f.people,
            by: f.key,
            time: f.time,
            hash: sha(&crate::keys::message(For::List, &text)),
            table,
        })
    }

    fn add(&mut self, f: &Fields, by: &Private) -> Result<(), BadList> {
        let mut t = Table::try_from(f).map_err(|_| BadList::Format)?;
        let sig = by.sign(For::List, &canon::canon(&t)?);
        t.insert("sig".into(), Value::String(sig));
        // Checked like one from the folder: what we write must be what others take.
        let l = self.check(t)?;
        self.lists.push(l);
        Ok(())
    }

    /// A new team with one owner.
    pub fn found(team: &str, owner: &str, by: &Private, time: u64) -> Result<Chain, BadList> {
        let mut c = Chain { lists: Vec::new() };
        let f = Fields {
            rev: 1,
            prev: String::new(),
            seed: Some(crate::random_hex::<16>().map_err(|_| BadList::Format)?),
            team: team.to_owned(),
            people: vec![Person {
                name: owner.to_owned(),
                key: by.key(),
                role: Role::Owner,
            }],
            key: by.key(),
            time,
        };
        c.add(&f, by)?;
        Ok(c)
    }

    /// This chain with one more list. `by` must be an owner of the last one.
    pub fn with(&self, people: Vec<Person>, by: &Private, time: u64) -> Result<Chain, BadList> {
        if self.lists.len() >= MAX_LISTS {
            return Err(BadList::Full);
        }
        let last = self.last();
        let f = Fields {
            rev: last.rev + 1,
            prev: last.hash.clone(),
            seed: None,
            team: last.team.clone(),
            people,
            key: by.key(),
            time,
        };
        let mut c = self.clone();
        c.add(&f, by)?;
        Ok(c)
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut t = Table::new();
        t.insert("version".into(), Value::Integer(VERSION));
        let lists = self.lists.iter().map(|l| Value::Table(l.table.clone()));
        t.insert("list".into(), Value::Array(lists.collect()));
        let text = toml::to_string(&t).unwrap_or_default();
        format!(
            "# The people of a MyXterm team. Signed: it can only be changed in MyXterm.\n{text}"
        )
        .into_bytes()
    }

    pub fn lists(&self) -> &[List] {
        &self.lists
    }

    /// Never empty: [`Chain::parse`] and [`Chain::found`] see to it.
    pub fn last(&self) -> &List {
        &self.lists[self.lists.len() - 1]
    }

    /// The team's id.
    pub fn id(&self) -> &str {
        &self.lists[0].hash
    }

    /// The lists up to the one at `to`.
    pub(crate) fn until(&self, to: usize) -> Chain {
        let n = self.lists.len().min(to + 1);
        Chain {
            lists: self.lists[..n].to_vec(),
        }
    }

    pub fn hashes(&self) -> Vec<String> {
        self.lists.iter().map(|l| l.hash.clone()).collect()
    }
}

/// What people compare to know that they mean the same team. It never changes.
pub fn team_code(id: &str) -> String {
    let bytes: Vec<u8> = (0..id.len() / 2)
        .filter_map(|n| u8::from_str_radix(id.get(2 * n..2 * n + 2)?, 16).ok())
        .collect();
    let text = encode(&bytes);
    grouped(text.get(..20).unwrap_or(&text))
}

/// Whether `typed` is the code of the team `id`, however it was written.
pub fn is_code(typed: &str, id: &str) -> bool {
    let plain = |s: &str| -> String {
        (s.chars().filter(|c| !c.is_whitespace() && *c != '-'))
            .flat_map(char::to_lowercase)
            .map(|c| match c {
                'o' => '0',
                'i' | 'l' => '1',
                c => c,
            })
            .collect()
    };
    is_hex(id, 64) && plain(typed) == plain(&team_code(id))
}

/// Why a member doesn't go on to the last list of the folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stop {
    /// It has come to the last one.
    No,
    /// The folder's lists end before the one this member has.
    Older,
    /// The owners change: waits for a yes to the list with this hash.
    Owners(String),
    /// The lists part before the one this member has: waits for a yes too.
    Split(String),
    /// Another team.
    OtherTeam,
}

/// How far a member may go.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Walk {
    /// The place in the chain of the list that holds now; `None`: the one the member has, which isn't in this chain or is
    /// already the last.
    pub to: Option<usize>,
    pub stop: Stop,
}

/// Walks from the lists a member has seen (`held`, hashes from the first on) along `chain`. `yes`: the hash of the last list
/// the person has agreed to.
pub fn walk(held: &[String], chain: &Chain, yes: Option<&str>) -> Walk {
    let l = chain.lists();
    let stay = |stop| Walk { to: None, stop };
    if held.first().map(String::as_str) != Some(chain.id()) {
        return stay(Stop::OtherTeam);
    }
    let same = (held.iter().zip(l))
        .take_while(|(h, l)| **h == l.hash)
        .count();
    let last = l.len() - 1;
    let agreed = yes == Some(l[last].hash.as_str());
    if same == l.len() {
        let stop = if same == held.len() {
            Stop::No
        } else {
            Stop::Older
        };
        return stay(stop);
    }
    if same < held.len() && !agreed {
        return stay(Stop::Split(l[last].hash.clone()));
    }
    let mut to = same - 1;
    while to < last {
        if l[to].owners() != l[to + 1].owners() && !agreed {
            let stop = Stop::Owners(l[last].hash.clone());
            return Walk {
                to: (to >= held.len()).then_some(to),
                stop,
            };
        }
        to += 1;
    }
    Walk {
        to: Some(to),
        stop: Stop::No,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Review R2 L4: the name in the questions is the one the team was joined under.
    #[test]
    fn a_list_with_another_team_name_is_none() {
        let k = Private::from_bytes(&[1; 32]).unwrap();
        let mut c = Chain::found("Net ops", "Anna", &k, 1).unwrap();
        let next = |c: &Chain, team: &str| Fields {
            rev: c.last().rev + 1,
            prev: c.last().hash.clone(),
            seed: None,
            team: team.into(),
            people: c.last().people.clone(),
            key: k.key(),
            time: 2,
        };
        let f = next(&c, "Head office");
        assert_eq!(c.add(&f, &k), Err(BadList::Chain(2)));
        let f = next(&c, "Net ops");
        assert_eq!(c.add(&f, &k), Ok(()));
        assert_eq!(c.until(0).last().rev, 1);
        assert_eq!(c.until(9), c);
    }
}
