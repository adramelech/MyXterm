//! Packet capture (TOOL-102) on a real host, over MyXterm's own SSH engine as the app does it. Ignored, and does nothing
//! without its environment: only for a machine whose owner agrees, in a network made for tests.
//!
//! `MYXTERM_CAPTURE_LAB`: a folder with `target` (`user host port`), `key` (a private key for the sign-in),
//! `known_hosts` and `steps`, one a line: `cards` · `capture CARD SECONDS STOP-AFTER-SECONDS sudo|user FILTER…`
//! (0: isn't stopped) · `drop CARD SECONDS` (the terminal goes away in the middle) · `two CARD` (two terminals to the same
//! host, each with a capture; the first goes away).
#![cfg(unix)]

use myxterm_files::Channels as _;
use myxterm_nettools::capture::{self as cap, At, Options, Pipe, Step};
use myxterm_nettools::{Event, Run};
use myxterm_ssh::AgentSource;
use myxterm_sshterm::{EngineLink, Hop, Target, UiBroker};
use myxterm_terminal::{Session, Size};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

const SIZE: Size = Size {
    cols: 100,
    rows: 30,
    cell_width: 8,
    cell_height: 16,
};

fn on(link: &EngineLink) -> At {
    let link = link.clone();
    At::Host(Box::new(move |command| {
        Box::pin(async move {
            let (io, errors) = link.open_exec_with_errors(command).await?;
            let pipe: Box<dyn Pipe> = Box::new(io);
            Ok((pipe, errors))
        })
    }))
}

/// Prints what is said until the end; `after`: does that once so much time went by.
fn follow(rx: &Receiver<Event>, after: Option<Duration>, mut act: impl FnMut()) {
    let begun = Instant::now();
    let mut due = after;
    loop {
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(Event::Capture(Step::Count { .. })) => {}
            Ok(e) => {
                println!("  {:>5} ms  {e:?}", begun.elapsed().as_millis());
                if matches!(e, Event::Finished(_)) {
                    return;
                }
            }
            Err(_) => assert!(begun.elapsed() < Duration::from_secs(90), "it never ends"),
        }
        if due.is_some_and(|d| begun.elapsed() >= d) {
            due = None;
            act();
        }
    }
}

#[test]
#[ignore = "needs a real host, see the top of the file"]
fn a_real_host() {
    let Some(dir) = std::env::var_os("MYXTERM_CAPTURE_LAB").map(PathBuf::from) else {
        return eprintln!("MYXTERM_CAPTURE_LAB is not set: nothing was tried");
    };
    let read = |name: &str| std::fs::read_to_string(dir.join(name)).expect(name);
    let target = read("target");
    let [user, host, port] = target.split_whitespace().collect::<Vec<_>>()[..] else {
        panic!("target: user host port")
    };
    let mut t = Target::new(
        Hop::new(host, port.parse().expect("port"), user),
        vec![dir.join("known_hosts")],
    );
    t.agent = AgentSource::Disabled;
    t.timeout = Some(Duration::from_secs(15));
    t.hop.identity_files = vec![dir.join("key")];
    // Nobody answers a question here: the key alone signs in.
    let sign_in = || {
        let (broker, _cards) = UiBroker::new(&t, None, None);
        let link = EngineLink::default();
        let spec = myxterm_sshterm::stream_spec_linked(&t, broker, (100, 30), link.clone());
        let session = Session::spawn_stream(spec, SIZE, |_| {}).expect("session");
        let until = Instant::now() + Duration::from_secs(30);
        while !link.is_up() {
            assert!(Instant::now() < until, "no sign-in");
            std::thread::sleep(Duration::from_millis(50));
        }
        (link, Some(session))
    };
    let (link, mut session) = sign_in();
    let file = dir.join("lab.pcap");
    let start_on = |link: &EngineLink,
                    file: &std::path::Path,
                    card: &str,
                    seconds: u64,
                    sudo: bool,
                    filter: &str|
     -> (Run, Receiver<Event>) {
        let o = Options {
            card: card.into(),
            filter: filter.into(),
            headers: false,
            max_bytes: 10_000_000,
            max_time: Duration::from_secs(seconds),
            sudo,
        };
        let (tx, rx) = channel();
        let run = cap::capture(
            on(link),
            o.check().expect("options"),
            file.to_path_buf(),
            move |e| {
                let _ = tx.send(e);
            },
        );
        (run.expect("run"), rx)
    };
    let start = |card: &str, seconds: u64, sudo: bool, filter: &str| {
        start_on(&link, &file, card, seconds, sudo, filter)
    };
    for step in read("steps").lines().filter(|l| !l.is_empty()) {
        println!("> {step}");
        let mut w = step.splitn(6, ' ');
        let mut word = || w.next().unwrap_or("");
        let number = |s: &str| s.parse::<u64>().expect("a number");
        match word() {
            "cards" => {
                let (tx, rx) = channel();
                let _run = cap::cards(on(&link), move |e| {
                    let _ = tx.send(e);
                })
                .expect("run");
                follow(&rx, None, || {});
            }
            "capture" => {
                let (card, seconds, stop) = (word(), number(word()), number(word()));
                let sudo = word() == "sudo";
                let (run, rx) = start(card, seconds, sudo, word());
                let stop = (stop > 0).then_some(Duration::from_secs(stop));
                follow(&rx, stop, || run.stop());
            }
            "drop" => {
                let (_run, rx) = start(word(), number(word()), true, "udp port 9");
                follow(&rx, Some(Duration::from_secs(4)), || session = None);
            }
            "two" => {
                let (card, second_file) = (word(), dir.join("lab2.pcap"));
                let (second, _open) = sign_in();
                assert!(!link.same(&second), "two terminals are two places");
                let (_run, rx) = start(card, 60, true, "udp port 9");
                let (run2, rx2) = start_on(&second, &second_file, card, 60, true, "udp port 9");
                follow(&rx, Some(Duration::from_secs(4)), || session = None);
                println!("  the first is up: {}, and tries again:", link.is_up());
                let (_run, rx) = start(card, 60, true, "udp port 9");
                follow(&rx, None, || {});
                println!("  the second is up: {}, stopped now:", second.is_up());
                std::thread::sleep(Duration::from_secs(3));
                run2.stop();
                follow(&rx2, None, || {});
                let _ = std::fs::remove_file(&second_file);
            }
            other => panic!("no such step: {other}"),
        }
        println!("  terminal's connection up: {}", link.is_up());
    }
    let _ = std::fs::remove_file(&file);
}
