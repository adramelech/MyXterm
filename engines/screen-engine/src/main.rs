//! The helper process. Everything it does is in the library; here it is tied to stdin, stdout and the system.

#![forbid(unsafe_code)]
#![cfg_attr(windows, windows_subsystem = "windows")]

use std::io::Write;
use std::sync::Arc;
use std::sync::mpsc::{TrySendError, sync_channel};
use std::time::Duration;

use myxterm_helper::{Offer, exit_code};
use myxterm_screen_engine::keeper::{self, EVENTS, WORDS, Word};
use myxterm_screen_engine::parent;
use myxterm_screen_engine::system::Sys;
use myxterm_screen_share::pipe::{Command, Event, MAX_COMMAND};

/// So long it may live without MyXterm, if it hangs. The pipe's end alone ends it sooner.
#[cfg(any(windows, target_os = "linux"))]
const AFTER_APP: Duration = Duration::from_secs(4);
const NAME: &str = "myxterm-screen-engine";

/// One picture of a 4K screen twice (as it is, and as guests have it), and room for three guests.
#[global_allocator]
static ALLOC: myxterm_alloc_cap::Capped = myxterm_alloc_cap::Capped::new(512 << 20);

#[cfg(windows)]
fn system() -> Option<(Sys, myxterm_screen::win::Watch)> {
    // The driver's own memory is not in `ALLOC`'s count.
    if !myxterm_screen::win::cage(1 << 30) {
        return None;
    }
    myxterm_screen::win::be_aware();
    // Nobody else ends it when MyXterm is killed: it lets go of a guest's keys then, which takes no second.
    if !myxterm_screen::win::end_after_parent(AFTER_APP) {
        return None;
    }
    let watch = myxterm_screen::win::Watch::start().ok()?;
    let system = myxterm_screen_engine::windows::Windows::default();
    Some((Arc::new(system), watch))
}

#[cfg(target_os = "linux")]
fn system() -> Option<(Sys, ())> {
    use myxterm_screen::x11;

    // Before the first thread.
    if !myxterm_screen::linux::no_more_rights() {
        return None;
    }
    if !myxterm_screen::linux::end_after_parent(AFTER_APP) {
        return None;
    }
    if let Err(why) = x11::check() {
        eprintln!("{NAME}: this screen can't be shared: {why:?}");
        return None;
    }
    let system = myxterm_screen_engine::x11::X11::new(std::os::unix::process::parent_id());
    Some((Arc::new(system), ()))
}

/// Not built for this system yet.
#[cfg(not(any(windows, target_os = "linux")))]
fn system() -> Option<(Sys, ())> {
    None
}

fn main() {
    // Killed with the app it couldn't let go of a guest's keys.
    myxterm_helper::start_and_outlive(NAME);
    if !parent::is_the_app() {
        eprintln!("{NAME}: only MyXterm starts this");
        std::process::exit(exit_code::USAGE);
    }
    let Some((system, _watch)) = system() else {
        eprintln!("{NAME}: can't share this screen");
        std::process::exit(exit_code::SETUP);
    };

    let (to, words) = sync_channel(WORDS);
    let (events, told) = sync_channel::<Event>(EVENTS);
    // A thread of its own: an app that reads nothing must not keep a guest at the keyboard.
    let writer = std::thread::Builder::new()
        .name("events".into())
        .spawn(move || {
            let mut out = std::io::stdout().lock();
            for e in told {
                if out
                    .write_all(&e.encode())
                    .and_then(|()| out.flush())
                    .is_err()
                {
                    return;
                }
            }
        });
    let Ok(writer) = writer else {
        std::process::exit(exit_code::SETUP);
    };
    let app = keeper::App(to.clone());
    let back = keeper::Back::default();
    let read = back.clone();
    myxterm_helper::spawn_commands(
        MAX_COMMAND,
        move |tag, body: &[u8]| {
            let c = Command::decode(tag, body)?;
            read.read(&c);
            Ok(c)
        },
        |c| matches!(c, Command::End),
        move |c| match app.0.try_send(Word::App(c)) {
            Ok(()) => Offer::Sent,
            Err(TrySendError::Full(Word::App(c))) => Offer::Full(c),
            Err(_) => Offer::Closed,
        },
        || {},
    );
    let _ = keeper::run(&words, &to, &events, &Arc::clone(&system), &back);
    drop((words, events));
    // The last word goes out, if the app still reads.
    for _ in 0..50 {
        if writer.is_finished() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    std::process::exit(exit_code::OK);
}
