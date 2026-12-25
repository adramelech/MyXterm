//! Tries the OS side by hand, without the app: takes a key nobody uses, looks whether a second process is refused, gives
//! it back. Shows no window.
//!
//! ```text
//! cargo run -p myxterm-quick-terminal --example try_key
//! ```

use myxterm_quick_terminal::{Chord, pointer_area, register, support};

const KEY: &str = "cmd-ctrl-alt-shift-f19";

fn main() {
    let key = Chord::parse(KEY).expect("a chord");
    let take = || register(&key, Box::new(|| {})).map(drop);
    if std::env::args().nth(1).as_deref() == Some("second") {
        println!("  a second process: {:?}", take());
        return;
    }
    println!("support: {:?}", support());
    println!("free area of the pointer's screen: {:?}", pointer_area());
    let start = std::time::Instant::now();
    let first = register(&key, Box::new(|| {}));
    println!("{KEY}: {:?} in {:?}", first.as_ref().err(), start.elapsed());
    println!("  again in this process: {:?}", take());
    let me = std::env::current_exe().expect("own path");
    let _ = std::process::Command::new(me).arg("second").status();
    drop(first);
    println!("  after giving it back: {:?}", take());
    for system in ["cmd-shift-3", "ctrl-up", "cmd-space", "cmd-tab"] {
        let c = Chord::parse(system).expect("a chord");
        println!("{system}: {:?}", register(&c, Box::new(|| {})).map(drop));
    }
}
