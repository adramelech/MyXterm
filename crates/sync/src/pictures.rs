//! The user's own icons for sessions and folders (SESS-127, review THREE_REQUESTS_R1 I1 to I13). A synced item names a picture
//! by a number made from its pixels; the picture itself is one sealed file in a sub-folder, the same for all computers.
//!
//! A picture is nice to have: whatever goes wrong here costs that picture and never a pass. Its bytes come from whoever has
//! the key of the folder; reading them is up to the app's [`Library`], which has to check the number.

use crate::engine::{Home, Sync};
use crate::folder::{MAX_PICTURES, Object, PICTURE_EXT, Storage};
use crate::state::{State, Status};
use myxterm_sessions::icon::OwnIcon;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Largest picture, as the app keeps it.
pub const MAX_PNG: usize = 64 * 1024;
/// Longest name, in bytes.
const MAX_NAME: usize = 256;
/// Largest file: the picture, its name, and what sealing adds (it rounds up to 4 KB, so few sizes tell logos apart).
const MAX_FILE: u64 = 96 * 1024;
/// Most pictures taken in or written in one pass: at most 19 MB each way, usually a few KB each.
pub const MAX_NEW: usize = 200;
/// How long a file stays that no synced item names.
const UNNAMED_DAYS: u64 = 30;
/// Hex digits of a file's name.
const DIGITS: usize = 40;
/// First bytes of the content, then the version: neither of the two kinds of files is ever taken for the other.
const MAGIC: &[u8; 9] = b"MYXPICT\0\x01";

/// A picture as the app keeps it.
#[derive(Clone, PartialEq, Eq)]
pub struct Picture {
    /// The name the person gave it. From another computer it is anything.
    pub name: String,
    pub png: Vec<u8>,
}

/// The pictures of this computer.
pub trait Library {
    /// Which are here.
    fn have(&self) -> BTreeSet<OwnIcon>;
    fn get(&self, icon: OwnIcon) -> Option<Picture>;
    /// Keeps one from another computer, if its pixels give this number.
    fn keep(&self, icon: OwnIcon, p: Picture) -> Kept;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kept {
    Yes,
    /// It isn't this picture: not asked again before the file changes.
    Bad,
    /// No room, or it couldn't be written.
    Later,
}

/// What this computer knows of the folder of pictures.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Known {
    /// Numbers whose file was there at the last look.
    there: BTreeSet<String>,
    /// Files that no synced item names, and the day on which that was seen first.
    unnamed: BTreeMap<String, u64>,
    /// Files that held no picture we take, with size and stamp: not read again before they change.
    bad: BTreeMap<String, (u64, u64)>,
    /// Day of the last look.
    looked: u64,
}

/// The numbers that synced items name, and whether one of them is shown here (not left out by the person).
fn named(st: &State) -> BTreeMap<OwnIcon, bool> {
    let mut out = BTreeMap::new();
    for (key, r) in st.records.iter().filter(|(_, r)| !r.gone) {
        // A session's, or a folder's.
        let look = r.body.get("look").and_then(|l| l.get("icon"));
        let icon = look.or_else(|| r.body.get("icon"));
        if let Some(i) = icon.and_then(|v| OwnIcon::parse(v.as_str()?)) {
            *out.entry(i).or_default() |= !st.hidden.contains(key);
        }
    }
    out
}

fn name_of(key: &[u8; 32], icon: OwnIcon) -> String {
    use hmac::Mac as _;
    use std::fmt::Write as _;
    let Ok(mut m) = hmac::Hmac::<sha2::Sha256>::new_from_slice(key) else {
        return String::new();
    };
    m.update(icon.id().as_bytes());
    let mut out = String::with_capacity(DIGITS + 1 + PICTURE_EXT.len());
    for b in &m.finalize().into_bytes()[..DIGITS / 2] {
        let _ = write!(out, "{b:02x}");
    }
    out + "." + PICTURE_EXT
}

/// A name MyXterm gives. Not the copies that cloud drives make of a file ("… (1)", "conflicted copy").
fn ours(name: &str) -> bool {
    (name.strip_suffix(PICTURE_EXT))
        .and_then(|n| n.strip_suffix('.'))
        .is_some_and(|n| {
            n.len() == DIGITS && n.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        })
}

fn to_bytes(p: &Picture) -> Option<Vec<u8>> {
    let name = p.name.as_bytes();
    let len = u16::try_from(name.len()).ok()?;
    if name.len() > MAX_NAME || p.png.len() > MAX_PNG {
        return None;
    }
    let mut out = Vec::with_capacity(MAGIC.len() + 2 + name.len() + p.png.len());
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(name);
    out.extend_from_slice(&p.png);
    Some(out)
}

fn parse(b: &[u8]) -> Option<Picture> {
    let rest = b.strip_prefix(MAGIC)?;
    let (len, rest) = rest.split_first_chunk::<2>()?;
    let (name, png) = rest.split_at_checked(usize::from(u16::from_le_bytes(*len)))?;
    (name.len() <= MAX_NAME && png.len() <= MAX_PNG).then_some(())?;
    Some(Picture {
        name: std::str::from_utf8(name).ok()?.to_owned(),
        png: png.to_vec(),
    })
}

impl Sync {
    /// After a pass: takes in the pictures that synced items name and this computer lacks, writes those that are here and not
    /// in `store`, and removes what nothing has named for a month. Returns how many came in. The folder is listed only when a
    /// picture is lacking or was never seen there, and otherwise once a day: somebody may have removed a file.
    pub fn pictures(&mut self, home: &dyn Home, store: &dyn Storage, lib: &dyn Library) -> usize {
        // Under the old passphrase: what this computer wrote nobody could read.
        if (self.state.files.values()).any(|k| k.status == Status::OtherKey) {
            return 0;
        }
        let named = named(&self.state);
        let known = &self.state.pictures;
        if named.is_empty() && *known == Known::default() {
            return 0;
        }
        let day = home.now() / 86_400;
        let have = lib.have();
        let settled = |(i, shown): (&OwnIcon, &bool)| match have.contains(i) {
            true => known.there.contains(&i.id()),
            false => !shown,
        };
        if known.looked == day && named.iter().all(settled) {
            return 0;
        }
        let objects = match store.list() {
            Ok(o) => o,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(_) => return 0,
        };
        let mut now = known.clone();
        now.looked = day;
        let came = self.exchange(&named, &have, &objects, &mut now, store, lib);
        if now != self.state.pictures {
            self.state.pictures = now;
            // Not on the disk: the same is found out again.
            let _ = home.save(&self.state);
        }
        came
    }

    fn exchange(
        &mut self,
        named: &BTreeMap<OwnIcon, bool>,
        have: &BTreeSet<OwnIcon>,
        objects: &[Object],
        now: &mut Known,
        store: &dyn Storage,
        lib: &dyn Library,
    ) -> usize {
        let key = self.keys.name_key();
        let files: BTreeMap<&str, &Object> = (objects.iter())
            .filter(|o| ours(&o.name))
            .map(|o| (o.name.as_str(), o))
            .collect();
        let names: BTreeMap<OwnIcon, String> =
            named.keys().map(|i| (*i, name_of(&key, *i))).collect();
        now.there = (names.iter())
            .filter(|(_, n)| files.contains_key(n.as_str()))
            .map(|(i, _)| i.id())
            .collect();
        now.bad.retain(|n, _| files.contains_key(n.as_str()));

        let mut came = 0;
        let lacking = (names.iter()).filter(|(i, _)| !have.contains(*i) && named[*i]);
        for (icon, name) in lacking.take(MAX_NEW) {
            let Some(o) = files.get(name.as_str()).filter(|o| o.ready) else {
                continue;
            };
            let is = (o.size, o.stamp);
            if o.size > MAX_FILE || now.bad.get(name) == Some(&is) {
                continue;
            }
            // Not to be read just now: tried again.
            let Ok(bytes) = store.read(name, MAX_FILE) else {
                continue;
            };
            let picture = self.keys.open_bytes(&bytes).and_then(|b| parse(&b));
            match picture.map_or(Kept::Bad, |p| lib.keep(*icon, p)) {
                Kept::Yes => came += 1,
                Kept::Bad => {
                    now.bad.insert(name.clone(), is);
                }
                Kept::Later => break,
            }
        }

        // With a full listing nobody can tell what isn't there. One that is there is never replaced: each computer's file has
        // other bytes for the same picture, and a cloud drive would make copies of it for ever.
        if objects.len() < MAX_PICTURES {
            let absent = (names.iter())
                .filter(|(i, n)| have.contains(*i) && !files.contains_key(n.as_str()));
            for (icon, name) in absent.take(MAX_NEW) {
                let Some(bytes) = lib.get(*icon).as_ref().and_then(to_bytes) else {
                    continue;
                };
                let written = self
                    .keys
                    .seal(&bytes)
                    .is_ok_and(|b| store.replace(name, &b).is_ok());
                if !written {
                    break;
                }
                now.there.insert(icon.id());
            }
        }

        let wanted: BTreeSet<&str> = names.values().map(String::as_str).collect();
        let idle = files.keys().filter(|n| !wanted.contains(*n));
        now.unnamed = idle
            .map(|n| {
                let since = now.unnamed.get(*n).copied().unwrap_or(now.looked);
                ((*n).to_owned(), since)
            })
            .collect();
        let day = now.looked;
        now.unnamed.retain(|n, since| {
            day.saturating_sub(*since) < UNNAMED_DAYS || store.remove(n).is_err()
        });
        came
    }
}

/// Removes every picture file from `store`: after a new passphrase, when nobody can read them any more, and when the last
/// computer leaves the folder. Files of other names stay.
pub fn clear(store: &dyn Storage) {
    for o in store.list().unwrap_or_default() {
        if ours(&o.name) {
            let _ = store.remove(&o.name);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_have_one_form_and_tell_nothing() {
        let (a, b) = (OwnIcon(1), OwnIcon(2));
        let n = name_of(&[7; 32], a);
        assert!(ours(&n), "{n}");
        assert_eq!(n, name_of(&[7; 32], a));
        assert_ne!(n, name_of(&[7; 32], b));
        assert_ne!(n, name_of(&[8; 32], a), "another folder, another name");
        for other in [
            "a.mxpicture".to_owned(),
            n.to_uppercase(),
            n.replace(".mx", " (1).mx"),
            n.replace("mxpicture", "mxsync"),
            format!("x{n}"),
        ] {
            assert!(!ours(&other), "{other}");
        }
    }

    #[test]
    fn the_content_is_read_within_its_limits() {
        let p = Picture {
            name: "Rack".into(),
            png: vec![1, 2, 3],
        };
        let b = to_bytes(&p).unwrap();
        assert!(parse(&b).is_some_and(|q| q == p));
        for n in 0..b.len() - p.png.len() {
            assert!(parse(&b[..n]).is_none(), "{n}");
        }
        assert!(crate::record::Payload::parse(&b).is_err(), "no computer's");
        let large = Picture {
            png: vec![0; MAX_PNG + 1],
            ..p.clone()
        };
        assert!(to_bytes(&large).is_none());
        let long = Picture {
            name: "x".repeat(MAX_NAME + 1),
            ..p
        };
        assert!(to_bytes(&long).is_none());
    }
}
