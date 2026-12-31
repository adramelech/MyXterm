//! The user's own icons between computers (SESS-127, review THREE_REQUESTS_R1 I1 to I9).

mod common;
use common::*;
use myxterm_sessions::icon::OwnIcon;
use myxterm_sync::folder::{Folder, PICTURE_EXT, Storage as _};
use myxterm_sync::pictures::{Kept, Library, Picture, clear};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};

/// A "picture" is good when its first byte is its number.
#[derive(Default)]
struct Shelf {
    all: RefCell<BTreeMap<OwnIcon, Picture>>,
    tried: Cell<usize>,
}

impl Shelf {
    fn with(n: u8) -> Shelf {
        let s = Shelf::default();
        s.add(n);
        s
    }
    fn add(&self, n: u8) {
        let p = Picture {
            name: format!("logo {n}"),
            png: vec![n, 0, 0],
        };
        self.all.borrow_mut().insert(OwnIcon(n.into()), p);
    }
}

impl Library for Shelf {
    fn have(&self) -> BTreeSet<OwnIcon> {
        self.all.borrow().keys().copied().collect()
    }
    fn get(&self, i: OwnIcon) -> Option<Picture> {
        self.all.borrow().get(&i).cloned()
    }
    fn keep(&self, i: OwnIcon, p: Picture) -> Kept {
        self.tried.set(self.tried.get() + 1);
        let good = p.png.first().is_some_and(|b| OwnIcon((*b).into()) == i);
        if !good {
            return Kept::Bad;
        }
        self.all.borrow_mut().insert(i, p);
        Kept::Yes
    }
}

fn icon(pc: &Pc, id: &str, n: Option<u8>) {
    pc.edit_session(id, |e| e.look.icon = n.map(|n| OwnIcon(n.into()).id()));
}

fn pictures(pc: &mut Pc, store: &Cloud, lib: &Shelf) -> usize {
    let s = pc.sync.as_mut().expect("connected");
    s.pictures(&pc.disk, store, lib)
}

fn day(pc: &Pc, days: u64) {
    pc.disk.now.set(pc.disk.now.get() + days * 86_400);
}

/// Two computers; the first has a session with picture 5.
fn two() -> (Pc, Pc, Cloud, Shelf, Shelf) {
    let cloud = Cloud::default();
    let (mut a, mut b) = Pc::pair(&cloud);
    a.edit(|l| l.sessions.push(ssh("s", "web", "web.example")));
    icon(&a, "s", Some(5));
    a.pass();
    b.pass();
    (a, b, Cloud::default(), Shelf::with(5), Shelf::default())
}

#[test]
fn a_picture_goes_along_with_the_session() {
    let (mut a, mut b, dir, la, lb) = two();
    la.add(9);
    assert_eq!(pictures(&mut b, &dir, &lb), 0, "not there yet, no error");
    assert_eq!(pictures(&mut a, &dir, &la), 0);
    assert_eq!(dir.files.borrow().len(), 1, "only what a synced item names");
    assert_eq!(pictures(&mut b, &dir, &lb), 1);
    assert!(lb.get(OwnIcon(5)) == la.get(OwnIcon(5)));
    // I2, I3: no reading, no writing and no listing when nothing is lacking.
    let (r, w) = (dir.reads.get(), dir.writes.get());
    dir.unmounted.set(true);
    assert_eq!(pictures(&mut a, &dir, &la) + pictures(&mut b, &dir, &lb), 0);
    dir.unmounted.set(false);
    assert_eq!((dir.reads.get(), dir.writes.get()), (r, w));
    // Both have it: nobody writes over the other's file, today or tomorrow.
    day(&a, 1);
    day(&b, 1);
    pictures(&mut a, &dir, &la);
    pictures(&mut b, &dir, &lb);
    assert_eq!(dir.writes.get(), 1);
}

/// I9: a file that somebody removed comes back, from whoever has the picture.
#[test]
fn a_missing_file_is_written_again() {
    let (mut a, mut b, dir, la, lb) = two();
    pictures(&mut a, &dir, &la);
    pictures(&mut b, &dir, &lb);
    clear(&dir);
    day(&b, 1);
    pictures(&mut b, &dir, &lb);
    assert_eq!(dir.files.borrow().len(), 1);
}

/// I9: a month after the last synced item named it. An item that names it again starts the time anew.
#[test]
fn an_unused_file_goes_after_a_month() {
    let (mut a, _, dir, la, _) = two();
    dir.put("holiday.jpg", b"mine".to_vec());
    pictures(&mut a, &dir, &la);
    let mut later = |icon_now: Option<u8>, days: u64| {
        icon(&a, "s", icon_now);
        day(&a, days);
        a.pass();
        pictures(&mut a, &dir, &la);
        dir.files.borrow().len()
    };
    assert_eq!(later(None, 1), 2);
    assert_eq!(later(None, 29), 2);
    assert_eq!(later(Some(5), 1), 2);
    assert_eq!(later(None, 1), 2);
    assert_eq!(later(None, 29), 2);
    assert_eq!(later(None, 1), 1);
    assert!(dir.files.borrow().contains_key("holiday.jpg"), "not ours");
}

/// I3, I4: a file under a name of ours that holds something else costs one try, and none again until it changes.
#[test]
fn a_bad_file_is_tried_once() {
    let (mut a, mut b, dir, la, lb) = two();
    pictures(&mut a, &dir, &la);
    let name = dir.files.borrow().keys().next().cloned().expect("file");
    let good = dir.get(&name);
    // Another picture's content, sealed by somebody with the key.
    a.edit(|l| l.sessions.push(ssh("t", "db", "db.example")));
    icon(&a, "t", Some(6));
    a.pass();
    let odd = Shelf::with(6);
    pictures(&mut a, &dir, &odd);
    let other = (dir.files.borrow().keys())
        .find(|n| **n != name)
        .cloned()
        .expect("second");
    let six = dir.get(&other);
    for bytes in [
        six,
        good[..good.len() - 1].to_vec(),
        b"no file of ours".to_vec(),
    ] {
        dir.put(&name, bytes);
        let reads = dir.reads.get();
        assert_eq!(pictures(&mut b, &dir, &lb), 0);
        assert_eq!(pictures(&mut b, &dir, &lb), 0);
        assert_eq!(dir.reads.get(), reads + 1);
    }
    assert!(
        lb.tried.get() <= 1,
        "what doesn't open never gets to the reader"
    );
    // The copy a cloud drive makes isn't looked at, and doesn't stand for the file.
    dir.files.borrow_mut().remove(&name);
    dir.put(&name.replace('.', " (1)."), good.clone());
    assert_eq!(pictures(&mut b, &dir, &lb), 0);
    dir.put(&name, good);
    assert_eq!(pictures(&mut b, &dir, &lb), 1);
}

/// I8: under a new passphrase the files have other names. Who still has the old one stays out until it is typed.
#[test]
fn a_new_passphrase_writes_them_anew() {
    let (mut a, mut b, dir, la, lb) = two();
    pictures(&mut a, &dir, &la);
    let old = dir.files.borrow().keys().next().cloned().expect("file");
    let pass = {
        let s = a.sync.as_mut().expect("connected");
        s.change_passphrase(&a.disk, &a.cloud, kdf())
            .expect("changed")
    };
    clear(&dir);
    pictures(&mut a, &dir, &la);
    let new = dir.files.borrow().keys().next().cloned().expect("file");
    assert_ne!(old, new);
    b.pass();
    lb.add(5);
    pictures(&mut b, &dir, &lb);
    assert_eq!(dir.files.borrow().len(), 1, "nothing under the old key");
    {
        let s = b.sync.as_mut().expect("connected");
        s.retype(&b.disk, &b.cloud, &pass, &mut |_, _| true)
            .expect("typed");
    }
    b.pass();
    pictures(&mut b, &dir, &Shelf::default());
    assert_eq!(dir.files.borrow().len(), 1);
}

/// I1: what a computer lists as computers never has a picture in it, and the other way round.
#[test]
fn pictures_have_a_folder_and_an_ending_of_their_own() {
    let d = tempfile::tempdir().expect("dir");
    let f = Folder::new(d.path());
    let p = f.pictures();
    assert!(p.list().is_err(), "it isn't made before the first picture");
    let name = format!("{}.{PICTURE_EXT}", "a".repeat(40));
    p.replace(&name, b"one").expect("written");
    f.replace("pc.mxsync", b"two").expect("written");
    assert_eq!(f.list().expect("list").len(), 1);
    assert_eq!(p.list().expect("list").len(), 1);
    assert!(p.replace("pc.mxsync", b"x").is_err() && f.read(&name, 9).is_err());
    // The folder of the person isn't there (a drive that is off): none is made.
    let gone = Folder::new(d.path().join("gone"));
    assert!(gone.pictures().replace(&name, b"x").is_err());
}
