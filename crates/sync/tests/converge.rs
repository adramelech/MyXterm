//! Random computers: they end up equal, and no edit is lost without somebody having been asked.

mod common;
use common::*;
use myxterm_sync::plan::{Choice, Go};
use std::collections::{BTreeMap, BTreeSet};

type Seen = BTreeSet<usize>;

/// Follows every edit by its number, which is in the notes. An edit may only disappear from a computer when the content that
/// replaces it was written by somebody who had seen it, or when a person there decided.
#[derive(Default)]
struct Oracle {
    next: usize,
    /// What the author of this content had seen of the item.
    seen: BTreeMap<usize, Seen>,
    /// The same for deletions, by item, all together.
    gone: BTreeMap<String, Seen>,
    /// What each computer has seen of each item.
    knows: BTreeMap<(usize, String), Seen>,
}

fn number(notes: Option<&String>) -> usize {
    notes
        .and_then(|n| n.strip_prefix('e'))
        .and_then(|n| n.parse().ok())
        .expect("edit")
}

fn content(pc: &Pc) -> BTreeMap<String, usize> {
    let l = pc.disk.local.borrow();
    l.sessions
        .iter()
        .map(|e| (e.id.clone(), number(e.notes.as_ref())))
        .collect()
}

impl Oracle {
    fn edit(&mut self, pc: usize, id: &str) -> String {
        self.next += 1;
        let k = self.knows.entry((pc, id.to_owned())).or_default();
        k.insert(self.next);
        self.seen.insert(self.next, k.clone());
        format!("e{}", self.next)
    }

    fn delete(&mut self, pc: usize, id: &str) {
        let k = self.knows.entry((pc, id.to_owned())).or_default().clone();
        self.gone.entry(id.to_owned()).or_default().extend(k);
    }

    /// After a pass of `pc`: what changed there, and may it?
    fn check(
        &mut self,
        pc: usize,
        before: &BTreeMap<String, usize>,
        after: &BTreeMap<String, usize>,
    ) {
        for (id, old) in before {
            let had = match after.get(id) {
                Some(new) if new == old => continue,
                Some(new) => &self.seen[new],
                None => self.gone.entry(id.clone()).or_default(),
            };
            assert!(
                had.contains(old),
                "{id}: e{old} vanished on {pc} for {:?}",
                after.get(id)
            );
        }
        for (id, new) in after {
            let k = self.knows.entry((pc, id.clone())).or_default();
            k.extend(&self.seen[new]);
        }
    }
}

fn run(seed: u64, crash: bool) {
    let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let cloud = Cloud::default();
    let mut pcs = vec![
        Pc::new("A", &cloud),
        Pc::new("B", &cloud),
        Pc::new("C", &cloud),
    ];
    let mut o = Oracle::default();
    let pass = pcs[0].first();
    for pc in &mut pcs[1..] {
        pc.join(&pass);
    }
    let go = Go {
        send: true,
        ..Go::default()
    };
    let mut ids = 0;
    for _ in 0..60 {
        let n = rng.below(3);
        let before = content(&pcs[n]);
        let some = before.keys().nth(rng.below(before.len().max(1))).cloned();
        match (rng.below(10), some) {
            (0..=1, _) | (2..=5, None) => {
                ids += 1;
                let id = format!("s{ids}");
                let mut e = ssh(&id, &format!("name{ids}"), "192.0.2.1");
                e.notes = Some(o.edit(n, &id));
                pcs[n].edit(|l| l.sessions.push(e));
            }
            (2..=4, Some(id)) => {
                let note = o.edit(n, &id);
                let host = (rng.below(3) == 0).then(|| format!("192.0.2.{}", rng.below(250)));
                pcs[n].edit_session(&id, |e| {
                    e.notes = Some(note);
                    if let Some(h) = host {
                        e.host = h;
                    }
                });
            }
            (5, Some(id)) => {
                o.delete(n, &id);
                pcs[n].edit(|l| l.sessions.retain(|e| e.id != id));
            }
            _ => {
                if crash && rng.below(3) == 0 {
                    pcs[n].disk.fuse.repair();
                    let at = rng.below(9);
                    pcs[n].disk.fuse.at.set(Some((at, rng.below(2) == 0)));
                    let _ = pcs[n].go(go);
                    pcs[n].restart();
                    o.check(n, &before, &content(&pcs[n]));
                }
                let before = content(&pcs[n]);
                pcs[n].s().taken = Default::default();
                let r = pcs[n].go(go).expect("pass");
                o.check(n, &before, &content(&pcs[n]));
                if rng.below(4) == 0
                    && let Some(row) = r.rows.first()
                {
                    // Somebody was asked: what they decide has seen every version of the row.
                    let id = row
                        .key
                        .strip_prefix("session:")
                        .expect("session")
                        .to_owned();
                    let mut all = o.knows.entry((n, id.clone())).or_default().clone();
                    for f in &row.offers {
                        let note = f.changes.iter().find(|c| c.field == "notes");
                        match note {
                            Some(c) => all.extend(&o.seen[&number(Some(&c.new))]),
                            None => all.extend(o.gone.entry(id.clone()).or_default().iter()),
                        }
                    }
                    let c = match rng.below(2) {
                        0 => Choice::Mine,
                        _ => Choice::Theirs(row.offers[rng.below(row.offers.len())].hash.clone()),
                    };
                    pcs[n].decide(&row.key, c);
                    match content(&pcs[n]).get(&id) {
                        Some(e) => o.seen.get_mut(e).expect("edit").extend(&all),
                        None => o.gone.entry(id.clone()).or_default().extend(&all),
                    }
                    o.knows.insert((n, id), all);
                }
            }
        }
    }
    // Everybody syncs and one person answers what is left.
    for round in 0.. {
        assert!(round < 40, "seed {seed}: no end");
        let writes = cloud.writes.get();
        let mut asked = false;
        for pc in &mut pcs {
            pc.s().taken = Default::default();
            let r = pc.go(go).expect("pass");
            assert!(r.notes.old.is_empty() && !r.notes.new_id, "seed {seed}");
            if let Some(row) = r.rows.first().filter(|_| !asked) {
                asked = true;
                pc.take(row);
            }
            // What is left out on one computer on purpose isn't equal: take it in.
            let s = pc.sync.as_mut().expect("connected");
            s.unhide(&pc.disk, &pc.cloud).expect("unhide");
        }
        if !asked && cloud.writes.get() == writes {
            break;
        }
    }
    let sorted = |pc: &Pc| {
        let mut l = pc.disk.local.borrow().sessions.clone();
        l.sort_by(|a, b| a.id.cmp(&b.id));
        l
    };
    assert_eq!(sorted(&pcs[0]), sorted(&pcs[1]), "seed {seed}");
    assert_eq!(sorted(&pcs[0]), sorted(&pcs[2]), "seed {seed}");
    for pc in &pcs {
        assert!(
            pc.state().waiting.is_empty(),
            "seed {seed}: {:?}",
            pc.state().waiting
        );
    }
}

#[test]
fn three_computers_end_up_equal_and_lose_nothing() {
    for seed in 1..=60 {
        run(seed, false);
    }
}

#[test]
fn also_when_the_power_goes() {
    for seed in 1001..=1060 {
        run(seed, true);
    }
}

/// Both sides full at the first connection, and the clocks are wrong by years.
#[test]
fn clocks_decide_nothing() {
    let cloud = Cloud::default();
    let (mut a, mut b) = Pc::pair(&cloud);
    a.disk.now.set(1);
    b.disk.now.set(9_000_000_000);
    a.edit(|l| l.sessions.push(ssh("x", "web", "192.0.2.1")));
    a.pass();
    b.pass();
    b.edit_session("x", |e| e.notes = Some("b".into()));
    b.pass();
    a.pass();
    a.edit_session("x", |e| e.notes = Some("a, later".into()));
    a.pass();
    assert!(b.pass().rows.is_empty());
    assert_eq!(b.notes("x").as_deref(), Some("a, later"));
}

/// 10,000 sessions: sizes and times are printed, and only absurd ones fail (a debug build on a busy machine).
#[test]
fn ten_thousand_sessions() {
    let cloud = Cloud::default();
    let mut a = Pc::new("A", &cloud);
    a.edit(|l| {
        for n in 0..10_000 {
            let mut e = ssh(
                &format!("s-{n:x}"),
                &format!("host-{n}"),
                &format!("10.0.{}.{}", n / 250, n % 250),
            );
            e.folder = vec![format!("DC {}", n % 40), format!("Rack {}", n % 800)];
            e.user = Some("admin".into());
            e.notes = Some("Serial 1234, next to the door".into());
            l.sessions.push(e);
        }
    });
    let t = std::time::Instant::now();
    let pass = a.first();
    println!(
        "first file: {:?}, {} bytes",
        t.elapsed(),
        cloud.get(&a.state().file).len()
    );
    assert!((cloud.get(&a.state().file).len() as u64) < myxterm_sync::seal::MAX_FILE / 3);
    let mut b = Pc::new("B", &cloud);
    let t = std::time::Instant::now();
    let r = b.join(&pass);
    println!(
        "join: {:?}, state {} bytes",
        t.elapsed(),
        b.state().to_bytes().len()
    );
    assert_eq!((r.took.new, r.rows.len()), (10_000, 0));
    a.pass();
    a.edit_session("s-7", |e| e.notes = Some("moved".into()));
    let t = std::time::Instant::now();
    a.pass();
    println!("one edit out: {:?}", t.elapsed());
    let t = std::time::Instant::now();
    b.pass();
    println!("one edit in: {:?}", t.elapsed());
    assert_eq!(b.notes("s-7").as_deref(), Some("moved"));
    let t = std::time::Instant::now();
    b.pass();
    println!("nothing: {:?}", t.elapsed());
    assert!(t.elapsed().as_secs() < 60);
}
