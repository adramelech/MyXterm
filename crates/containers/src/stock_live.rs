//! Against a real docker or podman, by hand: `MYX_OPS_SSH="-J jump user@host" cargo test -p myxterm-containers --
//! --ignored live_stock --nocapture`; without the variable it is the engine of this computer. The engine has, made by
//! you: the images `localhost/mxqa-ops-image:1` and `:2` (the same one), the volume `mxqa-ops-volume`, the network
//! `mxqa-ops-network` and a container or more with the labels of the Compose project `mxqa-ops-project`, stopped.
//! These, and nothing else, are started, stopped and removed.

use super::*;
use std::process::{Command, Stdio};

fn said(command: &str) -> Vec<u8> {
    let mut c = match std::env::var("MYX_OPS_SSH") {
        Ok(ssh) => {
            let mut c = Command::new("ssh");
            c.args(["-o", "BatchMode=yes"]).args(ssh.split_whitespace());
            c
        }
        Err(_) => {
            let mut c = Command::new("sh");
            c.arg("-c");
            c
        }
    };
    let out = c.arg(command).stdin(Stdio::null()).output().expect("run");
    out.stdout
}

fn word() -> Word {
    Word::new().expect("a word")
}

fn all(kind: Kind) -> Vec<Thing> {
    let w = word();
    let text = said(&list(&w, kind));
    let Answer::Found(f) = parse(&w, kind, &text) else {
        panic!("{}", String::from_utf8_lossy(&text))
    };
    assert!(f.troubles.is_empty() && !f.more, "{:?}", f.troubles);
    f.list
}

fn one(kind: Kind, name: &str) -> Option<Thing> {
    all(kind).into_iter().find(|t| t.name() == name)
}

fn go(what: Act, t: &Thing) -> Done {
    let w = word();
    let text = said(&act(&w, what, t).expect("can be done"));
    let done = parse_act(&w, t.kind(), &text);
    println!("{what:?} {}: {done:?}", t.name());
    if !matches!(done, Done::Ok | Done::Gone) {
        println!("{}", String::from_utf8_lossy(&text));
    }
    done
}

#[test]
#[ignore = "needs a real engine"]
fn live_stock() {
    for kind in Kind::ALL {
        let l = all(kind);
        println!("{kind:?}: {}", l.len());
        for t in &l {
            println!("  {t:?}");
        }
    }
    let (image, second) = ("localhost/mxqa-ops-image:1", "localhost/mxqa-ops-image:2");
    let things = [
        (Kind::Image, image),
        (Kind::Image, second),
        (Kind::Volume, "mxqa-ops-volume"),
        (Kind::Network, "mxqa-ops-network"),
        (Kind::Project, "mxqa-ops-project"),
    ];
    for (kind, name) in things {
        let t = one(kind, name).unwrap_or_else(|| panic!("no {name}"));
        let w = word();
        let (lines, _) = parse_inspect(&w, kind, &said(&inspect(&w, &t))).expect("told");
        println!("{name}: {} lines, {:?}", lines.len(), lines.first());
        assert!(!lines.is_empty());
        assert_eq!(go(Act::Look, &t), Done::Ok);
    }
    // Another one under the same name is left alone.
    let mut other = one(Kind::Image, image).expect("image");
    if let Item::Image(i) = &mut other.item {
        i.id = Id::new(&"0".repeat(64)).expect("id");
    }
    assert_eq!(go(Act::Remove, &other), Done::Gone);
    let mut other = one(Kind::Volume, "mxqa-ops-volume").expect("volume");
    if let Item::Volume(v) = &mut other.item {
        v.made = "2001-01-01 00:00:00".into();
    }
    assert_eq!(go(Act::Remove, &other), Done::Gone);

    let mut other = one(Kind::Project, "mxqa-ops-project").expect("project");
    if let Item::Project(p) = &mut other.item {
        p.parts.pop();
        p.running = p.parts.len();
    }
    assert_eq!(go(Act::Stop, &other), Done::Gone);

    let project = || one(Kind::Project, "mxqa-ops-project").expect("project");
    let running = |t: &Thing| match &t.item {
        Item::Project(p) => (p.running, p.parts.len()),
        _ => unreachable!(),
    };
    let (_, n) = running(&project());
    assert_eq!(go(Act::Start, &project()), Done::Ok);
    assert_eq!(running(&project()), (n, n));
    assert_eq!(go(Act::Restart, &project()), Done::Ok);
    assert_eq!(running(&project()), (n, n));
    assert_eq!(go(Act::Stop, &project()), Done::Ok);
    assert_eq!(running(&project()), (0, n));
    if project().can(Act::Remove) {
        assert_eq!(go(Act::Remove, &project()), Done::Ok);
        assert!(one(Kind::Project, "mxqa-ops-project").is_none());
    }
    for (kind, name) in &things[..4] {
        let t = one(*kind, name).expect("still there");
        assert_eq!(go(Act::Remove, &t), Done::Ok);
        assert!(one(*kind, name).is_none(), "{name} is gone");
        assert_eq!(go(Act::Remove, &t), Done::Gone);
        if *name == image {
            assert!(one(Kind::Image, second).is_some(), "the other name stays");
        }
    }
}
