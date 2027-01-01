//! Against a real Linux host, by hand:
//! `MYX_OPS_SSH="-J jump user@host" cargo test -p myxterm-monitor --test live -- --ignored --nocapture`.
//! `MYX_OPS_IN="podman exec -i name"` goes into a container there. The host has, started by you, a script called as
//! `MYX_OPS_TASK` says (`mxqa-ops-task`): `#!/bin/sh` and `while :; do sleep 1; done`. Only this process is given
//! another priority and ended.
#![cfg(unix)]

use myxterm_monitor::procs::{self, Act, Id, List, Ours, Outcome, Word};
use myxterm_monitor::{Ask, Brief, COMMAND, Client, Model, Processes, cards, proc};
use std::process::{Command, Stdio};
use std::time::Duration;

/// `command` as the login shell there gets it.
fn host(command: &str) -> Command {
    let ssh = std::env::var("MYX_OPS_SSH").expect("MYX_OPS_SSH");
    let mut c = Command::new("ssh");
    c.args(["-o", "BatchMode=yes"]).args(ssh.split_whitespace());
    c.arg(match std::env::var("MYX_OPS_IN") {
        Ok(inside) => format!("{inside} sh -c '{}'", command.replace('\'', r"'\''")),
        Err(_) => command.to_owned(),
    });
    c
}

fn said(command: &str) -> String {
    let out = (host(command).stdin(Stdio::null()).output()).expect("ssh");
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn processes() -> List {
    let w = Word::new().expect("a word");
    let l = procs::parse(&w, &said(&procs::list(&w))).expect("a list");
    assert!(!l.more);
    l
}

#[test]
#[ignore = "needs a real host"]
fn a_real_host_shows_its_figures() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    rt.block_on(async {
        let mut c = tokio::process::Command::from(host(COMMAND));
        let mut child = (c.stdin(Stdio::piped()).stdout(Stdio::piped()))
            .kill_on_drop(true)
            .spawn()
            .expect("ssh");
        let io = tokio::io::join(
            child.stdout.take().expect("out"),
            child.stdin.take().expect("in"),
        );
        let mut c = Client::new(io);
        println!("{:?}", c.greet().await.expect("greeting"));
        let mut m = Model::default();
        m.limits(&c.ask(Ask::Limits).await.expect("limits"));
        println!("{:?}", m.limits);
        assert!(m.limits.cpus.is_some());
        let kinds = proc::mounted(&c.ask(Ask::Mounts).await.expect("mounts"));
        assert!(!kinds.is_empty());
        let df = c.ask(Ask::Disks).await.expect("disks");
        let disks = proc::mounts(&df, &kinds);
        for _ in 0..2 {
            assert!(m.sample(&c.ask(Ask::Sample).await.expect("sample")));
            let p = c.ask(Ask::Processes).await.expect("processes");
            if let Some(Processes::Busiest(b)) = m.processes(&p, 3) {
                println!("busiest: {b:?}");
            } else {
                panic!("no processes: {p}");
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
        let b = Brief::of(&m.figures, Some(&disks));
        println!("{b:#?}\nup {:?} s", m.figures.uptime_secs);
        assert!(b.cpu.is_some() && b.load.is_some() && b.memory.is_some());
        assert!(b.disk.is_some() && m.figures.uptime_secs.is_some());
        if m.limits.cards {
            let said = c.ask(Ask::Cards).await.expect("cards");
            println!("{:#?}", cards::cards(&said));
        }
    });
}

#[test]
#[ignore = "needs a real host"]
fn a_real_host_ends_only_the_same_process() {
    let l = processes();
    println!("{} processes, asked by {}", l.rows.len(), l.account);
    let ours = l.rows.iter().filter(|r| r.ours != Ours::Not);
    ours.for_each(|r| println!("  ours: {r:?}"));
    assert!(!l.account.is_empty());
    for r in l.rows.iter().take(3) {
        println!("  {r:?}");
    }
    assert!(
        l.rows.iter().any(|r| r.ours != Ours::Not),
        "the shell that lists"
    );
    let name = std::env::var("MYX_OPS_TASK").unwrap_or_else(|_| "mxqa-ops-task".into());
    let all: Vec<_> = (l.rows.iter())
        .filter(|r| r.command.ends_with(&name))
        .collect();
    let [task] = all[..] else {
        panic!("not one {name}: {all:?}")
    };
    println!("{task:?}");
    assert!(
        task.can_act() && task.ours == Ours::Not && !task.user.is_empty() && task.cpu.is_some()
    );
    assert!(task.memory > 0);
    let go = |id: Id, what| {
        let w = Word::new().expect("a word");
        let text = said(&procs::act(&w, id, what).expect("a command"));
        let o = procs::outcome(&w, &text).unwrap_or_else(|| panic!("no answer: {text}"));
        println!("{what:?}: {o:?}");
        o
    };
    assert_eq!(go(task.id, Act::Look), Outcome::Here(task.name.clone()));
    let other = Id {
        started: task.id.started + 1,
        ..task.id
    };
    for what in [Act::Look, Act::Nice(9), Act::End, Act::Kill] {
        assert_eq!(go(other, what), Outcome::Gone);
    }
    assert_eq!(go(task.id, Act::Nice(7)), Outcome::Niced(7));
    let nice = |l: &List| (l.rows.iter().find(|r| r.id == task.id)).map(|r| r.nice);
    assert_eq!(nice(&processes()), Some(7));
    assert_eq!(go(task.id, Act::End), Outcome::Ended);
    assert_eq!(nice(&processes()), None);
    assert_eq!(go(task.id, Act::End), Outcome::Gone);
}
