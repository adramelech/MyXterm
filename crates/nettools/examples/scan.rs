//! The network scanner without the app: `scan <networks> [ports] [names]`. For tries on a lab machine; scan only
//! networks you may scan.

use myxterm_nettools::{
    Event,
    scan::{self, Step},
};

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let word = |i: usize| a.get(i).map_or("", String::as_str);
    let plan = scan::plan(
        word(0),
        word(1),
        word(2) == "names",
        &myxterm_nettools::own::addresses(),
    )
    .expect("a plan");
    println!("{} hosts, asks: {:?}", plan.hosts.len(), plan.ask);
    let (tx, rx) = std::sync::mpsc::channel();
    let run = scan::scan(plan, move |e| {
        let _ = tx.send(e);
    });
    let _run = run.expect("a scan");
    let t = std::time::Instant::now();
    let mut found = std::collections::BTreeMap::new();
    for e in rx {
        match e {
            Event::Scan(Step::Host(f)) => {
                found.insert(f.ip, f);
            }
            Event::Scan(Step::Progress { part, done, all }) if done == all => {
                println!("{:6.1} s {part:?} {done}/{all}", t.elapsed().as_secs_f32());
            }
            Event::Scan(s @ (Step::NoNames | Step::LocalNetwork)) => println!("{s:?}"),
            Event::Finished(o) => {
                println!("{o:?} after {:.1} s", t.elapsed().as_secs_f32());
                break;
            }
            _ => {}
        }
    }
    for f in found.values() {
        println!(
            "{:15} {:?} own={} {:?} {:?} {:?} {:?}",
            f.ip,
            f.seen,
            f.own,
            f.mac.map(scan::mac_text),
            f.mac.and_then(scan::maker),
            f.name,
            f.open
        );
    }
}
