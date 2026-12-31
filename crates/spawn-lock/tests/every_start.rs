//! Every start of a program in MyXterm goes through this crate: one that doesn't could get the X server's pipes (Windows),
//! and could start a program in the Mac App Store edition, which starts none but its own (reviews MAS code R1 H1, R2 MUST-2).
//!
//! The test reads the sources. Whatever is asked to `.spawn()`, `.output()`, `.status()` or `.exec()` counts as a program,
//! unless [`NO_PROGRAM`] knows it.

use std::path::{Path, PathBuf};

/// Things that are asked for one of these and are no program: file, what is asked, what
/// it is.
const NO_PROGRAM: &[(&str, &str, &str)] = &[
    ("crates/tray/src/linux.rs", "item", "the icon's own thread"),
    (
        "apps/desktop/src/agents_page.rs",
        "h.service",
        "the agent bridge",
    ),
    (
        "apps/desktop/src/agents_ws.rs",
        "h.service",
        "the agent bridge",
    ),
    (
        "apps/desktop/src/nettools_scan.rs",
        "self",
        "a tool's own state",
    ),
    (
        "apps/desktop/src/nettools_view.rs",
        "st",
        "a tool's own state",
    ),
    (
        "apps/desktop/src/zmodem_card.rs",
        "z.pane",
        "a file transfer",
    ),
    ("crates/rdp-sound/src/player.rs", "self", "the sound player"),
    (
        "crates/rdp-sound/src/player.rs",
        "self.shared",
        "the sound player",
    ),
    (
        "crates/terminal/src/lib.rs",
        "self.alerts",
        "bells and alerts",
    ),
    (
        "crates/terminal/src/lib.rs",
        "event_loop",
        "the terminal's thread; its shell has a check of its own (`shells_may_start`)",
    ),
    ("crates/terminal/src/search.rs", "find", "a search"),
    ("crates/virt/src/http.rs", "r", "an answer of a web server"),
    (
        "engines/rdp-engine/src/sound.rs",
        "self.player",
        "the sound player",
    ),
];

/// Starts of our own that don't come here, with how often.
const ON_PURPOSE: &[(&str, usize, &str)] = &[
    (
        "crates/containers/src/kube_live.rs",
        2,
        "a test by hand against a real cluster",
    ),
    (
        "crates/containers/src/stock_live.rs",
        1,
        "a test by hand and in CI against a real engine",
    ),
    (
        "crates/ssh/src/proxy.rs",
        1,
        "a process that becomes the proxy; it asks `may_become`",
    ),
];

/// What the code we keep a copy of starts, with how often and why that is all right. The App Store edition has none of it:
/// see `the_app_store_edition_takes_the_copies_starts_out`.
const IN_COPIES: &[(&str, usize, &str)] = &[
    (
        "third_party/gpui_macos/src/platform.rs",
        2,
        "restart (MyXterm never asks for it) and `open` for a folder; macOS, where no X server of ours starts",
    ),
    (
        "third_party/gpui_windows/build.rs",
        2,
        "while MyXterm is built: looks for the shader compiler",
    ),
    (
        "third_party/gpui_windows/src/platform.rs",
        1,
        "restart (MyXterm never asks for it)",
    ),
];

/// Files that use `output_elsewhere` / `status_elsewhere`, which don't wait for a turn, with how often: those starts never
/// run in the Windows app beside an X server. A new one has to be looked at.
const ELSEWHERE: &[(&str, usize, &str)] = &[
    ("crates/update/src/proxy.rs", 1, "macOS only"),
    ("crates/vault/src/askpass.rs", 1, "macOS only"),
    (
        "crates/ssh/src/proxy.rs",
        1,
        "a process of its own that becomes the proxy",
    ),
    ("crates/sshterm/src/sole.rs", 1, "macOS only"),
    ("crates/win-key/src/lib.rs", 1, "Linux only (loginctl)"),
    ("crates/zmodem/src/sink.rs", 1, "macOS only"),
    ("apps/desktop/src/rdp_files.rs", 2, "macOS only"),
    ("apps/desktop/src/about.rs", 1, "macOS only"),
    ("apps/desktop/src/link_programs.rs", 1, "Linux (xdg-mime)"),
    ("apps/desktop/src/connect.rs", 1, "macOS, Linux (ssh -V)"),
    ("apps/desktop/src/shell_idle.rs", 1, "macOS only"),
    (
        "apps/desktop/src/platform.rs",
        2,
        "macOS (open), Linux (xdg-mime)",
    ),
    (
        "apps/desktop/src/self_check.rs",
        6,
        "--self-check: a process of its own",
    ),
    (
        "apps/desktop/src/updates.rs",
        1,
        "the update helper: a process of its own",
    ),
];

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// The Rust files under `dir` that are part of a program: path from the root, text.
fn sources(dir: &str) -> Vec<(String, String)> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                let name = e.file_name();
                if !["tests", "benches", "examples", "fuzz", "target"]
                    .iter()
                    .any(|d| name == *d)
                {
                    walk(&p, out);
                }
            } else if p.extension().is_some_and(|x| x == "rs")
                && !p.to_string_lossy().ends_with("tests.rs")
            {
                out.push(p);
            }
        }
    }
    let root = root();
    let mut files = Vec::new();
    walk(&root.join(dir), &mut files);
    files
        .into_iter()
        .map(|f| {
            let name = f.strip_prefix(&root).unwrap().to_string_lossy();
            (
                name.replace('\\', "/"),
                std::fs::read_to_string(&f).unwrap(),
            )
        })
        .collect()
}

/// `text` with comments and the insides of texts and characters blanked out, so that a brace or a quote is code. Every
/// line stays where it is.
fn code(text: &str) -> Vec<char> {
    let mut t: Vec<char> = text.chars().collect();
    let blank = |t: &mut Vec<char>, from: usize, to: usize| {
        for c in &mut t[from..to] {
            if *c != '\n' {
                *c = ' ';
            }
        }
    };
    let mut i = 0;
    while i < t.len() {
        let next = t.get(i + 1).copied().unwrap_or(' ');
        let word_before = i > 0 && (t[i - 1].is_alphanumeric() || t[i - 1] == '_');
        match t[i] {
            '/' if next == '/' => {
                let end = (i..t.len()).find(|&k| t[k] == '\n').unwrap_or(t.len());
                blank(&mut t, i, end);
                i = end;
            }
            '/' if next == '*' => {
                let (mut depth, mut k) = (1, i + 2);
                while k < t.len() && depth > 0 {
                    match (t[k], t.get(k + 1).copied().unwrap_or(' ')) {
                        ('/', '*') => (depth, k) = (depth + 1, k + 2),
                        ('*', '/') => (depth, k) = (depth - 1, k + 2),
                        _ => k += 1,
                    }
                }
                let end = k.min(t.len());
                blank(&mut t, i, end);
                i = end;
            }
            // r"…", r#"…"#, br"…"
            'r' if (!word_before || t[i - 1] == 'b') && (next == '"' || next == '#') => {
                let hashes = t[i + 1..].iter().take_while(|c| **c == '#').count();
                let open = i + 1 + hashes;
                if t.get(open) != Some(&'"') {
                    i += 1; // r#name
                    continue;
                }
                let end = (open + 1..t.len())
                    .find(|&k| {
                        t[k] == '"'
                            && t[k + 1..]
                                .iter()
                                .take(hashes)
                                .filter(|c| **c == '#')
                                .count()
                                == hashes
                    })
                    .unwrap_or(t.len());
                blank(&mut t, open + 1, end);
                i = end + 1 + hashes;
            }
            '"' => {
                let mut k = i + 1;
                while k < t.len() && t[k] != '"' {
                    k += if t[k] == '\\' { 2 } else { 1 };
                }
                let end = k.min(t.len());
                blank(&mut t, i + 1, end);
                i = end + 1;
            }
            // A character, not a lifetime.
            '\'' if next == '\\' => {
                let end = (i + 3..t.len()).find(|&k| t[k] == '\'').unwrap_or(t.len());
                blank(&mut t, i + 1, end);
                i = end + 1;
            }
            '\'' if t.get(i + 2) == Some(&'\'') => {
                blank(&mut t, i + 1, i + 2);
                i += 3;
            }
            _ => i += 1,
        }
    }
    t
}

fn find(code: &[char], what: &str, from: usize) -> Option<usize> {
    let w: Vec<char> = what.chars().collect();
    (from..code.len().saturating_sub(w.len() - 1)).find(|&i| code[i..].starts_with(&w))
}

/// Blanks out what stands under one of the attributes `without`: a module, a function, a statement.
fn take_out(code: &mut [char], without: &[&str]) {
    for a in without {
        let mut from = 0;
        while let Some(start) = find(code, a, from) {
            let mut end = (start..code.len())
                .find(|&k| code[k] == ']')
                .unwrap_or(code.len());
            end += 1;
            // Rather too short than too long: what is left over is looked at.
            let mut depth = 0;
            while end < code.len() {
                match code[end] {
                    '{' | '(' | '[' => depth += 1,
                    '}' | ')' | ']' => {
                        depth -= 1;
                        if depth < 0 || (depth == 0 && code[end] == '}') {
                            break;
                        }
                    }
                    ';' | ',' if depth == 0 => break,
                    _ => {}
                }
                end += 1;
            }
            let end = (end + 1).min(code.len());
            for c in &mut code[start..end] {
                if *c != '\n' {
                    *c = ' ';
                }
            }
            from = end;
        }
    }
}

const TESTS: &[&str] = &["#[cfg(test)]", "#[cfg(all(test"];

/// What the call at `dot` is made on, without its white space: back over names, `.`, `::`, `?` and whole brackets.
fn asked(code: &[char], dot: usize) -> String {
    let mut i = dot;
    let mut depth = 0;
    while i > 0 {
        let c = code[i - 1];
        let inside = match c {
            ')' | ']' => {
                depth += 1;
                true
            }
            '(' | '[' => {
                depth -= 1;
                depth >= 0
            }
            _ if depth > 0 => true,
            c if c.is_whitespace() => {
                // Only before the next link of a chain: `return cmd` is not one name.
                let rest = code[i..dot + 1].iter().find(|c| !c.is_whitespace());
                rest == Some(&'.')
            }
            c => c.is_alphanumeric() || matches!(c, '_' | '.' | ':' | '?'),
        };
        if !inside {
            break;
        }
        i -= 1;
    }
    code[i..dot].iter().filter(|c| !c.is_whitespace()).collect()
}

/// Lines of `code` that start a program without this crate, with what is started.
fn bare_starts(file: &str, code: &[char]) -> Vec<(usize, String)> {
    let mut found = Vec::new();
    let line = |at: usize| code[..at].iter().filter(|c| **c == '\n').count() + 1;
    for call in [".spawn()", ".output()", ".status()", ".exec()"] {
        let mut from = 0;
        while let Some(at) = find(code, call, from) {
            from = at + 1;
            let on = asked(code, at);
            if !NO_PROGRAM.iter().any(|(f, w, _)| *f == file && *w == on) {
                found.push((line(at), on));
            }
        }
    }
    // As a function: `.map(Command::spawn)`.
    for call in ["Command::spawn", "Command::output", "Command::status"] {
        let mut from = 0;
        while let Some(at) = find(code, call, from) {
            from = at + 1;
            let after = code.get(at + call.len());
            if !after.is_some_and(|c| c.is_alphanumeric() || *c == '_') {
                found.push((line(at), call.to_owned()));
            }
        }
    }
    found.sort();
    found
}

fn starts_in(file: &str, text: &str, without: &[&str]) -> Vec<(usize, String)> {
    let mut code = code(text);
    take_out(&mut code, TESTS);
    take_out(&mut code, without);
    bare_starts(file, &code)
}

#[test]
fn a_bare_start_is_found() {
    let lines = |t: &str| -> Vec<usize> {
        starts_in("x.rs", t, &[])
            .into_iter()
            .map(|(l, _)| l)
            .collect()
    };
    let bare = "let c = std::process::Command::new(p)\n    .arg(a)\n    .spawn();\n";
    assert_eq!(lines(bare), [3]);
    assert!(lines(&bare.replace("spawn()", "spawn_alone()")).is_empty());
    assert_eq!(lines("let c = cmd.output()?;"), [1]);
    assert_eq!(lines("let _ = cmd\n    .stdin(x)\n    .status();"), [3]);
    // The spellings that round 2 of the review got past the first version.
    assert_eq!(lines("let child = cmd.arg(x)\n    .spawn();"), [2]);
    assert_eq!(lines("ssh.spawn(); tool.output();"), [1, 1]);
    assert_eq!(lines("(c.stdin(a)\n .stdout(b)).spawn()"), [2]);
    assert_eq!(lines("make().map(Command::spawn);"), [1]);
    assert_eq!(lines("Command::spawn_alone(&mut c);"), [0usize; 0]);
    let after = "#[cfg(test)]\nmod tests {\n  fn a() { x(\"}\", '}', r#\"}\"#); cmd.spawn(); }\n}\nfn b() { c.exec(); }";
    assert_eq!(lines(after), [5]);
    let field = "X {\n#[cfg(test)]\nhook: None,\nchild: cmd.spawn(),\n}";
    assert_eq!(lines(field), [4]);
    // Not in a comment, nor in a text.
    assert!(
        lines("// cmd.spawn()\n/* c.output() /* */ c.status() */ let s = \"\\\" cmd.spawn()\";")
            .is_empty()
    );
    // What is asked, not what stands before it.
    let state = |t: &str| starts_in("crates/terminal/src/search.rs", t, &[]);
    assert!(state("fn f<'a>(x: &'a T) { return find.status(); }").is_empty());
    assert_eq!(state("ssh_find.status()").len(), 1);
    assert_eq!(starts_in("x.rs", "find.status()", &[]).len(), 1);
}

#[test]
fn no_program_starts_without_the_lock() {
    let mut bad = Vec::new();
    let mut files = 0;
    for (name, text) in ["crates", "apps", "engines"].into_iter().flat_map(sources) {
        files += 1;
        // The Unix shell on Windows (TOOL-105) is a program of its own that starts what people type into it. It has no
        // pipes of the X server, and the App Store edition doesn't have it.
        if name.starts_with("crates/spawn-lock/") || name.starts_with("engines/unix-tools/") {
            continue;
        }
        // No exception for a system: this is also what keeps the App Store edition from starting programs.
        let found = starts_in(&name, &text, &[]);
        let known = ON_PURPOSE.iter().find(|e| e.0 == name).map_or(0, |e| e.1);
        if found.len() != known {
            bad.push(format!("{name}: {found:?}, {known} known"));
        }
        let known = ELSEWHERE.iter().find(|e| e.0 == name).map_or(0, |e| e.1);
        let elsewhere = ["output_elsewhere()", "status_elsewhere()"]
            .iter()
            .map(|w| text.matches(w).count())
            .sum::<usize>();
        if elsewhere != known {
            bad.push(format!("{name}: {elsewhere} without a turn, {known} known"));
        }
        // A process that becomes another program asks, too.
        if text.matches(".exec()").count() != text.matches("may_become(").count() {
            bad.push(format!("{name}: exec() without may_become"));
        }
    }
    assert!(files > 200, "looked in the wrong place");
    assert!(
        bad.is_empty(),
        "use myxterm_spawn_lock::SpawnAlone::spawn_alone, or say in NO_PROGRAM what it is: {bad:#?}"
    );
}

#[test]
fn the_copies_start_only_what_is_known() {
    let mut found: Vec<(String, usize)> = sources("third_party")
        .iter()
        .map(|(n, t)| (n.clone(), starts_in(n, t, &[]).len()))
        .filter(|(_, n)| *n > 0)
        .collect();
    found.sort();
    let known: Vec<(String, usize)> = IN_COPIES.iter().map(|e| (e.0.to_owned(), e.1)).collect();
    assert_eq!(found, known, "look at what is new, and why it may start");
}

/// The macOS backend is the only copy with a start that is in the App Store edition; its feature `no-programs` takes both
/// out, and the edition turns it on.
#[test]
fn the_app_store_edition_takes_the_copies_starts_out() {
    let without = ["#[cfg(not(feature = \"\"))]"];
    let mut seen = 0;
    for (name, text) in sources("third_party/gpui_macos") {
        // Texts are blanked out in `code`; the one feature that counts gets a mark there.
        let text = text.replace("not(feature = \"no-programs\")", "not(feature = \"\")");
        seen += starts_in(&name, &text, &[]).len();
        let left = starts_in(&name, &text, &without);
        assert!(
            left.is_empty(),
            "{name}: {left:?} needs cfg(not(feature = \"no-programs\"))"
        );
    }
    assert!(seen > 0);
    let app = std::fs::read_to_string(root().join("apps/desktop/Cargo.toml")).unwrap();
    let edition = app.split("\nmac-app-store = [").nth(1).unwrap();
    let edition = edition.split(']').next().unwrap();
    for on in ["gpui_macos/no-programs", "myxterm-spawn-lock/mac-app-store"] {
        assert!(edition.contains(on), "{on}");
    }
}
