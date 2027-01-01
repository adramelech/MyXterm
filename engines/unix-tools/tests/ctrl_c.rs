//! Ctrl+C in a real console: it ends the command line, whatever that is made of, with status 130, and the shell stays.
#![cfg(windows)]

mod common;

use std::time::Duration;

use common::{Console, PROMPT, Place};

/// Types `line`, waits until it runs, presses Ctrl+C and looks at what is left.
#[track_caller]
fn stops(place: &Place, line: &str) {
    let mut console = place.console();
    begin(&mut console, line);
    std::thread::sleep(Duration::from_millis(1500));
    interrupt(&mut console, line);
}

/// Types `line` and waits until the shell runs it: a key pressed earlier is only typed ahead.
#[track_caller]
fn begin(console: &mut Console, line: &str) {
    console.enter(&format!("echo beg$((1))un; {line}"));
    console.wait_for("beg1un");
}

#[track_caller]
fn interrupt(console: &mut Console, line: &str) {
    console.clear();
    console.press("\x03");
    assert!(
        console.shows(PROMPT, Duration::from_secs(5)),
        "{line}: no prompt after Ctrl+C:\n{}",
        console.text()
    );
    assert_eq!(console.status(), 130, "{line}:\n{}", console.text());
    // Nothing of the command line goes on in the background.
    console.clear();
    std::thread::sleep(Duration::from_millis(1500));
    let text = console.text();
    assert!(!text.contains("tick"), "{line}: still running:\n{text}");
    assert!(console.is_alive(), "{line}: the shell is gone");
}

macro_rules! cases {
    ($($name:ident: $line:expr;)*) => {
        $(#[test]
        fn $name() {
            stops(&Place::new(), $line);
        })*
    };
}

cases! {
    a_command: "sleep 20";
    a_loop_of_nothing: "while :; do :; done";
    a_while_loop: "while true; do sleep 1; echo tick; done";
    a_for_loop: "for i in 1 2 3 4 5 6 7 8 9; do sleep 1; echo tick; done";
    an_arithmetic_loop: "for ((;;)); do ((i++)); done";
    a_loop_of_a_windows_program: "while true; do ping.exe -n 2 127.0.0.1 >/dev/null; echo tick; done";
    a_function: "f() { while :; do :; done; }; f; echo tick";
    a_loop_into_a_pipe: "(while true; do sleep 1; echo tick; done) | cat";
    a_shell_in_the_shell: "sh -c 'while true; do sleep 1; echo tick; done'; echo tick";
    a_loop_in_a_substitution: "x=$(while :; do :; done); echo tick";
    a_list: "sleep 20; echo tick";
    a_list_with_or: "sleep 20 || echo tick";
    find_with_a_command: "find . -exec sleep 20 ';'; echo tick";
}

/// Pressed while the program is only just starting: Windows doesn't tell it then.
#[test]
fn a_program_that_starts() {
    let place = Place::new();
    let mut console = place.console();
    for wait in (0..60).step_by(3) {
        let line = "sleep 0; sleep 0; sleep 20";
        begin(&mut console, line);
        std::thread::sleep(Duration::from_millis(wait));
        interrupt(&mut console, line);
    }
    // Most of the time one of them is starting.
    for wait in [300, 307, 315, 324] {
        let line = "while :; do basename a >x; done; echo tick";
        console.clear();
        begin(&mut console, line);
        std::thread::sleep(Duration::from_millis(wait));
        interrupt(&mut console, line);
    }
}

/// Pressed right after Enter, before the shell has begun the line: a loop would run on and the key would be gone.
#[test]
fn right_after_enter() {
    let place = Place::new();
    let mut console = place.console();
    for wait in [
        0, 0, 0, 1, 1, 2, 2, 3, 4, 5, 6, 8, 10, 12, 15, 20, 30, 50, 100,
    ] {
        for line in [
            "while :; do sleep 1; done",
            "while :; do :; done",
            "sleep 20",
        ] {
            console.enter(line);
            std::thread::sleep(Duration::from_millis(wait));
            console.press("\x03");
            // The line that was typed ends with the prompt's next line.
            let prompts = |console: &Console| console.text().matches(PROMPT).count();
            let start = std::time::Instant::now();
            while prompts(&console) == 0 && start.elapsed() < Duration::from_secs(5) {
                std::thread::sleep(Duration::from_millis(20));
            }
            assert!(
                prompts(&console) > 0,
                "{line}, {wait} ms: no prompt after Ctrl+C:\n{}",
                console.text()
            );
            assert_eq!(console.status(), 130, "{line}, {wait} ms");
        }
    }
}

/// As in bash: Ctrl+C at the prompt is for the line that is being typed, and a command in the background goes on.
#[test]
fn the_background_at_the_prompt() {
    let place = Place::new();
    let mut console = place.console();
    console.enter("ping.exe -t 127.0.0.1 > pings &");
    console.wait_for(PROMPT);
    std::thread::sleep(Duration::from_millis(1500));
    console.clear();
    console.press("\x03");
    console.wait_for(PROMPT);
    std::thread::sleep(Duration::from_millis(1500));
    console.enter("jobs; echo li''st");
    console.wait_for("list");
    assert!(console.text().contains("Running"), "{}", console.text());
    // With a command in front of it, the key goes to every program of the tab, as the help page says.
    begin(&mut console, "sleep 20");
    std::thread::sleep(Duration::from_millis(1500));
    interrupt(&mut console, "sleep 20");
    console.enter("jobs; echo li''st");
    console.wait_for("list");
    assert!(!console.text().contains("Running"), "{}", console.text());
}

/// It may hold text that nobody has saved: Ctrl+C never ends it by force, however early the key comes.
#[test]
fn a_program_with_a_window() {
    let place = Place::new();
    // Our own program, marked as one with a window: Windows doesn't attach it to the console.
    let mut program = std::fs::read(common::PROGRAM).expect("our program");
    let header = u32::from_le_bytes(program[0x3C..0x40].try_into().expect("4 bytes")) as usize;
    assert_eq!(program[header + 92], 3, "a console program");
    program[header + 92] = 2;
    std::fs::write(place.path().join("window.exe"), program).expect("the copy");
    place.file("w.sh", "echo >began; sleep 2; echo >saved\n");
    // A virus scanner reads a new program at its first start, for longer than the test may take.
    assert_eq!(place.sh("./window.exe true").status, 0);
    let mut console = place.console();
    for wait in [0, 20, 40, 80, 160, 320, 1000] {
        for line in ["./window.exe sh w.sh", "sleep 20 | ./window.exe sh w.sh"] {
            let is_there = |name| place.path().join(name).is_file();
            for name in ["began", "saved"] {
                let _ = std::fs::remove_file(place.path().join(name));
            }
            console.clear();
            begin(&mut console, line);
            std::thread::sleep(Duration::from_millis(wait));
            console.clear();
            console.press("\x03");
            assert!(
                console.shows(PROMPT, Duration::from_secs(10)),
                "{line}, {wait} ms: no prompt:\n{}",
                console.text()
            );
            // The key can also come before the shell has started it.
            assert!(is_there("began") || wait < 1000, "{line}: never started");
            let ended = is_there("began") && !is_there("saved");
            assert!(!ended, "{line}, {wait} ms: ended by force");
        }
    }
}

#[test]
fn a_script() {
    let place = Place::new();
    place.file(
        "loop.sh",
        "while true; do sleep 1; echo tick; done\necho tick\n",
    );
    stops(&place, "sh loop.sh");
}

/// A program that takes Ctrl+C for itself and ends normally doesn't end the script around it, as in bash.
#[test]
fn a_program_with_its_own_ctrl_c() {
    let place = Place::new();
    let mut console = place.console();
    let catch = "powershell.exe -NoProfile -Command \"[Console]::TreatControlCAsInput=$true; 'waiting'; \
                 while([Console]::ReadKey($true).Key -ne 'C'){}; exit 0\"";
    console.enter(&format!(
        "for i in 1; do {}; echo after=$i.; done",
        catch.replace('$', "\\$")
    ));
    console.wait_for("waiting\r\n");
    std::thread::sleep(Duration::from_millis(300));
    console.press("\x03");
    console.wait_for("after=1.");
}

/// The prompt itself: Ctrl+C drops the line that is being typed.
#[test]
fn at_the_prompt() {
    let place = Place::new();
    let mut console = place.console();
    console.press("echo never");
    std::thread::sleep(Duration::from_millis(300));
    console.clear();
    console.press("\x03");
    console.wait_for(PROMPT);
    console.enter("echo still=$((40+2)).");
    console.wait_for("still=42.");
}

/// A trap for the end of the script runs, and a script can't be made deaf by `||`.
#[test]
fn the_exit_trap_runs() {
    let place = Place::new();
    place.file(
        "t.sh",
        "trap 'echo cleaned > done.txt' EXIT\nwhile true; do sleep 1 || true; done\n",
    );
    stops(&place, "sh t.sh");
    assert_eq!(place.read("done.txt"), "cleaned\n");
}
