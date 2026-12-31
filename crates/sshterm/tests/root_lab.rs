//! Files as root (SFTP-101) against a real server with a real sudo: the crates the app runs, driven by a list of steps.
//! Ignored, and does nothing without its environment. It replaces files as root: only for a machine or a container
//! made for it.
//!
//! - `MYXTERM_ROOT_LAB`: a folder with `target` (`user host port`), `key` (a private key for the sign-in),
//!   `known_hosts`, `answers` (what is typed into sudo's cards, one a line; `!cancel` cancels) and `steps`.
//! - Steps, one a line: `start` (Files as root) · `end` · `list DIR` · `edit PATH TEXT` (opens, adds a line, saves) ·
//!   `size PATH BYTES` (opens, saves that many bytes) · `cut PATH BYTES MS COMMAND…` (as `size`, and runs a command here
//!   that many milliseconds after the save began) · `yes` / `no` (what the questions of a save get from here on) ·
//!   `shell TEXT` (a line typed in the terminal) · `sleep MS`.
//!
//! It prints what the engine said, never an answer.
#![cfg(unix)]

use myxterm_files::root::Press;
use myxterm_files::{EditAnswer, EditBaseline, Event, Files};
use myxterm_ssh::{AgentSource, Answer, Secret};
use myxterm_sshterm::{Ask, EngineLink, Hop, Reply, Request, Target, UiBroker};
use myxterm_terminal::{Palette, Session, Size};
use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

const SIZE: Size = Size {
    cols: 100,
    rows: 30,
    cell_width: 8,
    cell_height: 16,
};

struct Lab {
    session: Session,
    link: EngineLink,
    label: String,
    local: PathBuf,
    files: Option<(Files, Receiver<Event>)>,
    proceed: bool,
}

impl Lab {
    /// The next event that says something.
    fn next(&self) -> Option<Event> {
        let (_, rx) = self.files.as_ref()?;
        let end = Instant::now() + Duration::from_secs(180);
        while let Ok(e) = rx.recv_timeout(end.saturating_duration_since(Instant::now())) {
            if !matches!(
                e,
                Event::TransferStarted { .. } | Event::TransferProgress { .. } | Event::Waiting
            ) {
                return Some(e);
            }
        }
        println!("  !! nothing was said for three minutes");
        None
    }

    fn start(&mut self) {
        self.files = None;
        let login = match self.link.root_login(Press::by_a_person()) {
            Ok((login, _)) => login,
            Err(e) => return println!("  refused: {e:?}"),
        };
        let asked = login.asked();
        let (tx, rx) = std::sync::mpsc::channel();
        let files = Files::start_as_root(login, self.label.clone(), move |e| {
            let _ = tx.send(e);
        });
        self.files = Some((files, rx));
        let on = asked.is_on();
        match self.next() {
            Some(Event::RootReady { keeps }) => {
                println!(
                    "  root is ready, keeper {keeps}, asked before {on}, after {}",
                    asked.is_on()
                );
                println!("  {:?}", self.next());
            }
            e => {
                println!("  {e:?}");
                self.files = None;
            }
        }
    }

    fn open(&self, path: &str) -> Option<EditBaseline> {
        let _ = std::fs::remove_file(&self.local);
        let (files, _) = self.files.as_ref()?;
        files.download_edit(path, self.local.clone());
        match self.next()? {
            Event::EditDownloaded { baseline, .. } => {
                println!(
                    "  opened {} bytes, {:?}:{:?} {:o}",
                    baseline.size,
                    baseline.uid,
                    baseline.gid,
                    baseline.permissions.unwrap_or(0)
                );
                Some(baseline)
            }
            e => {
                println!("  not opened: {e:?}");
                None
            }
        }
    }

    fn save(&self, baseline: EditBaseline) {
        let Some((files, _)) = &self.files else {
            return;
        };
        files.upload_edit(self.local.clone(), baseline);
        loop {
            match self.next() {
                Some(Event::EditQuestion {
                    id, kind, detail, ..
                }) => {
                    println!("  question: {kind:?} · {detail}");
                    files.answer_edit(
                        id,
                        match self.proceed {
                            true => EditAnswer::Proceed,
                            false => EditAnswer::Keep,
                        },
                    );
                }
                Some(Event::EditUploaded {
                    verified, commit, ..
                }) => return println!("  saved, {verified:?}, {commit:?}"),
                e => return println!("  not saved: {e:?}"),
            }
        }
    }

    fn step(&mut self, step: &str) {
        let (word, rest) = step.split_once(' ').unwrap_or((step, ""));
        let (path, more) = rest.split_once(' ').unwrap_or((rest, ""));
        match word {
            "start" => self.start(),
            "end" => self.files = None,
            "yes" => self.proceed = true,
            "no" => self.proceed = false,
            "sleep" => std::thread::sleep(Duration::from_millis(rest.parse().expect("ms"))),
            "shell" => {
                self.session.write(format!("{rest}\r").into_bytes());
                std::thread::sleep(Duration::from_millis(700));
            }
            "list" => {
                let Some((files, _)) = &self.files else {
                    return println!("  no files");
                };
                files.list(rest, 7);
                match self.next() {
                    Some(Event::Listing { entries, .. }) => println!("  {} names", entries.len()),
                    e => println!("  {e:?}"),
                }
            }
            "edit" => {
                if let Some(b) = self.open(path) {
                    let mut text = std::fs::read(&self.local).expect("copy");
                    text.extend_from_slice(format!("{more}\n").as_bytes());
                    std::fs::write(&self.local, text).expect("write");
                    self.save(b);
                }
            }
            "size" | "cut" => {
                let mut words = more.splitn(3, ' ');
                let n: usize = words.next().and_then(|n| n.parse().ok()).expect("bytes");
                let Some(b) = self.open(path) else { return };
                let text: Vec<u8> = (0..n).map(|i| b"0123456789abcde\n"[i % 16]).collect();
                std::fs::write(&self.local, text).expect("write");
                if word == "cut" {
                    let ms = words.next().and_then(|n| n.parse().ok()).expect("ms");
                    let command = words.next().expect("command").to_string();
                    std::thread::spawn(move || {
                        std::thread::sleep(Duration::from_millis(ms));
                        let _ = std::process::Command::new("/bin/sh")
                            .args(["-c", &command])
                            .status();
                    });
                }
                self.save(b);
            }
            other => panic!("no such step: {other}"),
        }
    }
}

/// The pane's person: signs in with the key only, and types the next answer into each of sudo's cards.
fn person(mut rx: tokio::sync::mpsc::Receiver<Request>, answers: Vec<String>) {
    std::thread::spawn(move || {
        let mut answers = answers.into_iter();
        while let Some(r) = rx.blocking_recv() {
            match r {
                Request::Card(card) => {
                    let reply = match &card.ask {
                        Ask::Sudo { question, .. } => {
                            println!("  sudo asks: {question:?}");
                            match answers.next().filter(|a| a != "!cancel") {
                                Some(a) => Reply::Answer(Answer::Secret(Secret::new(a))),
                                None => Reply::Answer(Answer::Cancel),
                            }
                        }
                        other => {
                            println!("  !! another card: {other:?}");
                            Reply::Answer(Answer::Cancel)
                        }
                    };
                    card.answer(reply);
                }
                Request::CardGone => println!("  the card goes"),
                _ => {}
            }
        }
    });
}

#[test]
#[ignore = "needs a real server with sudo, see the top of the file"]
fn a_real_sudo() {
    let Some(dir) = std::env::var_os("MYXTERM_ROOT_LAB").map(PathBuf::from) else {
        return eprintln!("MYXTERM_ROOT_LAB is not set: nothing was tried");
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
    t.hop.identity_files = vec![Path::new(&dir).join("key")];
    let (broker, rx) = UiBroker::new(&t, None, None);
    person(rx, read("answers").lines().map(str::to_string).collect());
    let link = EngineLink::default();
    let spec = myxterm_sshterm::stream_spec_linked(&t, broker, (100, 30), link.clone());
    let session = Session::spawn_stream(spec, SIZE, |_| {}).expect("session");
    let until = Instant::now() + Duration::from_secs(30);
    while !link.is_up() {
        assert!(Instant::now() < until, "no sign-in");
        std::thread::sleep(Duration::from_millis(50));
    }
    std::thread::sleep(Duration::from_millis(500));
    let mut lab = Lab {
        session,
        link,
        label: format!("{user}@{host}"),
        local: dir.join("copy"),
        files: None,
        proceed: false,
    };
    for step in read("steps").lines().filter(|l| !l.is_empty()) {
        println!("> {step}");
        lab.step(step);
    }
    let screen = lab.session.snapshot(&Palette::default());
    println!("terminal, connection up {}:", lab.link.is_up());
    for l in screen.lines.iter().filter(|l| !l.text.trim().is_empty()) {
        println!("  | {}", l.text.trim_end());
    }
    let _ = std::fs::remove_file(&lab.local);
}
