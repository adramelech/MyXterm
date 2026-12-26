//! Version vectors, records, and what one computer's file holds.

use crate::item::Body;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

/// Highest number a counter may hold. A file above it is hostile, not "newer" (M5).
pub const MAX_COUNT: u64 = 1 << 53;
/// Most computers in one version vector (M5).
pub const MAX_VECTOR: usize = 64;
/// Most records in a file: 20,000 sessions and as many deletions, plus the rest.
pub const MAX_RECORDS: usize = 48_000;
/// Largest item, in bytes, with what each value costs in memory.
pub const MAX_ITEM: usize = 256 * 1024;
/// All items of a file, counted the same way.
pub const MAX_TOTAL: usize = 128 << 20;
/// Most objects and lists in a file's JSON: each costs far more memory than its two characters. A session has a dozen at
/// most, and nearly always four.
const MAX_NODES: usize = 600_000;
/// Longest entry of [`Record::has`].
const MAX_HAS: usize = 32;
/// What a value costs beside its text.
const VALUE: usize = 32;
/// First bytes of every payload, then one byte with the version (S5).
pub const MAGIC: &[u8; 8] = b"MYXSYNC\0";
pub const VERSION: u8 = 1;

/// For each computer, the number of its last edit to an item.
pub type Vector = BTreeMap<String, u64>;

/// Whether `a` has seen everything `b` has.
pub fn contains(a: &Vector, b: &Vector) -> bool {
    b.iter().all(|(d, n)| a.get(d).is_some_and(|m| m >= n))
}

/// The element-wise maximum.
pub fn join(a: &mut Vector, b: &Vector) {
    for (d, n) in b {
        let m = a.entry(d.clone()).or_default();
        *m = (*m).max(*n);
    }
}

/// The element-wise maximum, `None` when that would be more computers than a vector may name.
pub fn joined(a: &Vector, b: &Vector) -> Option<Vector> {
    let mut v = a.clone();
    join(&mut v, b);
    (v.len() <= MAX_VECTOR).then_some(v)
}

fn off(b: &bool) -> bool {
    !*b
}

/// A session or snippet as it was here when it was deleted: one that comes back under the same id is judged against it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Was {
    /// Without the fields that never matter ([`crate::item::guarded`]).
    pub body: Body,
    #[serde(default, skip_serializing_if = "off")]
    pub prod: bool,
    /// [`myxterm_sessions::agent_class::EnvClass::as_str`], with the labels of that moment.
    #[serde(default)]
    pub class: String,
}

/// One item as some computer knows it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Record {
    pub v: Vector,
    /// Name of the computer that edited it last: a claim (S7, M9).
    #[serde(default)]
    pub by: String,
    #[serde(default, skip_serializing_if = "off")]
    pub gone: bool,
    /// Kept when the item is deleted, to notice another one that takes its name (M6).
    #[serde(default)]
    pub name: String,
    /// The synced fields, and those only a newer MyXterm knows. Empty when gone.
    #[serde(default, skip_serializing_if = "Body::is_empty")]
    pub body: Body,
    /// The session was PROD where it was edited.
    #[serde(default, skip_serializing_if = "off")]
    pub prod: bool,
    /// Local-only fields set where it was edited ([`crate::item::has`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub has: Vec<String>,
    /// Hash of the synced fields. Only in this computer's own state: never sent, never believed.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub h: String,
    /// Only in this computer's own record of a deleted item, and like the hash never sent and never believed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub was: Option<Was>,
}

impl Record {
    /// Whether both hold the same for this version of MyXterm.
    pub fn same(&self, o: &Record) -> bool {
        self.gone == o.gone && (self.gone || self.h == o.h)
    }

    /// About what it takes in memory.
    pub fn weight(&self) -> usize {
        self.v.len() * 2 * VALUE + self.name.len() + object_size(&self.body)
    }
}

/// What a computer's file says.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Payload {
    pub version: u8,
    pub app: String,
    /// The writer's id, random, new at every connect.
    pub dev: String,
    pub name: String,
    pub seq: u64,
    /// Seconds since 1970, for people only.
    pub time: u64,
    /// The highest number the writer has seen of each other computer.
    #[serde(default)]
    pub seen: Vector,
    #[serde(default)]
    pub records: BTreeMap<String, Record>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BadPayload {
    /// Written by a newer MyXterm this one can't read.
    Newer,
    /// Not a sync file, damaged, or beyond the limits.
    Refused,
}

impl Payload {
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = MAGIC.to_vec();
        out.push(VERSION);
        out.extend(serde_json::to_vec(self).unwrap_or_default());
        out
    }

    /// Reads what [`Payload::to_bytes`] wrote. The magic and every limit come before anything is used.
    pub fn parse(bytes: &[u8]) -> Result<Payload, BadPayload> {
        let rest = bytes.strip_prefix(MAGIC).ok_or(BadPayload::Refused)?;
        let (version, json) = rest.split_first().ok_or(BadPayload::Refused)?;
        if *version > VERSION {
            return Err(BadPayload::Newer);
        }
        if nodes(json) > MAX_NODES {
            return Err(BadPayload::Refused);
        }
        let mut p: Payload = serde_json::from_slice(json).map_err(|_| BadPayload::Refused)?;
        let ok = valid_dev(&p.dev)
            && p.seq <= MAX_COUNT
            && p.seen.len() <= 4 * MAX_VECTOR
            && valid_vector(&p.seen)
            && p.records.len() <= MAX_RECORDS
            && p.records.iter().all(|(k, r)| {
                k.len() <= 2048
                    && !r.v.is_empty()
                    && r.v.len() <= MAX_VECTOR
                    && valid_vector(&r.v)
                    && r.name.len() <= 1024
                    && r.has.len() <= 16
                    && object_size(&r.body) <= MAX_ITEM
            })
            && p.records.values().map(Record::weight).sum::<usize>() <= MAX_TOTAL;
        if !ok {
            return Err(BadPayload::Refused);
        }
        p.name = computer_name(&p.name);
        for r in p.records.values_mut() {
            r.by = computer_name(&r.by);
            r.h.clear();
            r.was = None;
            r.has.retain(|h| h.len() <= MAX_HAS);
            if r.gone {
                r.body.clear();
            }
        }
        Ok(p)
    }
}

fn valid_dev(d: &str) -> bool {
    d.len() == 16 && d.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn valid_vector(v: &Vector) -> bool {
    v.iter()
        .all(|(d, n)| valid_dev(d) && (1..=MAX_COUNT).contains(n))
}

fn size(v: &Value) -> usize {
    VALUE
        + match v {
            Value::String(s) => s.len(),
            Value::Array(a) => a.iter().map(size).sum(),
            Value::Object(m) => object_size(m),
            _ => 0,
        }
}

fn object_size(b: &Body) -> usize {
    b.iter().map(|(k, v)| VALUE + k.len() + size(v)).sum()
}

/// How many objects and lists a JSON text opens, before anything is built from it.
fn nodes(json: &[u8]) -> usize {
    let (mut n, mut text, mut escaped) = (0, false, false);
    for b in json {
        match b {
            _ if escaped => escaped = false,
            b'\\' if text => escaped = true,
            b'"' => text = !text,
            b'{' | b'[' if !text => n += 1,
            _ => {}
        }
    }
    n
}

/// A computer's name as it is shown: one short line without anything hidden.
pub fn computer_name(name: &str) -> String {
    let s: String = (name.chars())
        .filter(|c| !c.is_control() && !crate::names::hidden(*c))
        .take(40)
        .collect();
    let s = s.trim();
    if s.is_empty() {
        "?".to_owned()
    } else {
        s.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(l: &[(&str, u64)]) -> Vector {
        l.iter().map(|(d, n)| ((*d).to_owned(), *n)).collect()
    }

    #[test]
    fn vectors() {
        let (a, b) = (v(&[("a", 2), ("b", 1)]), v(&[("a", 1), ("c", 1)]));
        assert!(contains(&a, &v(&[("a", 1)])));
        assert!(!contains(&a, &b) && !contains(&b, &a));
        let mut j = a.clone();
        join(&mut j, &b);
        assert_eq!(j, v(&[("a", 2), ("b", 1), ("c", 1)]));
    }

    fn payload() -> Payload {
        let d = "0123456789abcdef";
        let r = Record {
            v: v(&[(d, 1)]),
            ..Record::default()
        };
        Payload {
            version: 1,
            dev: d.into(),
            seq: 1,
            records: [("label:x".to_owned(), r)].into(),
            ..Payload::default()
        }
    }

    #[test]
    fn what_is_beyond_the_limits_is_refused_whole() {
        let refused = |f: &dyn Fn(&mut Payload)| {
            let mut p = payload();
            f(&mut p);
            assert_eq!(Payload::parse(&p.to_bytes()), Err(BadPayload::Refused));
        };
        assert!(Payload::parse(&payload().to_bytes()).is_ok());
        let first = |p: &mut Payload, f: &dyn Fn(&mut Record)| {
            p.records.values_mut().for_each(f);
        };
        refused(&|p| p.seq = MAX_COUNT + 1);
        refused(&|p| p.dev = "../../etc".into());
        refused(&|p| first(p, &|r| r.v = v(&[("0123456789abcdef", MAX_COUNT + 1)])));
        refused(&|p| first(p, &|r| r.v = v(&[("0123456789abcdef", 0)])));
        refused(&|p| {
            first(p, &|r| {
                r.v = (0..65).map(|n| (format!("{n:016x}"), 1)).collect();
            });
        });
        refused(&|p| {
            first(p, &|r| {
                (r.body).insert("text".into(), Value::String("x".repeat(MAX_ITEM + 1)));
            });
        });
        let mut newer = payload().to_bytes();
        newer[8] = 2;
        assert_eq!(Payload::parse(&newer), Err(BadPayload::Newer));
        assert_eq!(Payload::parse(b"MYXVAULT{}"), Err(BadPayload::Refused));
        let deep = [MAGIC.as_slice(), &[1], "[".repeat(100_000).as_bytes()].concat();
        assert_eq!(Payload::parse(&deep), Err(BadPayload::Refused));
        // What only the own state holds is not believed, and what the others have set is one of a few short words.
        let mut p = payload();
        first(&mut p, &|r| {
            r.h = "forged".into();
            r.was = Some(Was::default());
            r.has = vec!["forwards".into(), "x".repeat(33)];
        });
        let back = Payload::parse(&p.to_bytes()).expect("parse");
        let r = &back.records["label:x"];
        assert!(r.h.is_empty() && r.was.is_none());
        assert_eq!(r.has, ["forwards"]);
    }

    /// Lists and objects cost far more memory than text: a small file can't take a gigabyte.
    #[test]
    fn what_a_value_costs_is_counted() {
        let with = |json: &str| {
            let mut p = payload();
            let r = p.records.get_mut("label:x").expect("there");
            (r.body).insert("x".into(), serde_json::from_str(json).expect("json"));
            Payload::parse(&p.to_bytes()).map(drop)
        };
        let many = |one: &str, n: usize| format!("[{}{one}]", format!("{one},").repeat(n - 1));
        assert_eq!(with(&many("[]", 4_000)), Ok(()));
        assert_eq!(with(&many("[]", 9_000)), Err(BadPayload::Refused));
        assert_eq!(with(&many("0", 9_000)), Err(BadPayload::Refused));
        assert_eq!(nodes(br#"{"a":["[{",{"b\"{":[]}]}"#), 4);
        let flood = format!("[{}0]", "{\"a\":0},".repeat(MAX_NODES + 1));
        let bytes = [MAGIC.as_slice(), &[1], flood.as_bytes()].concat();
        assert_eq!(Payload::parse(&bytes), Err(BadPayload::Refused));
    }
}
