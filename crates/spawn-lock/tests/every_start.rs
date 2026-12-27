//! Every start of a program in MyXterm takes the lock (`spawn_alone`): one that doesn't could get the X server's pipes.

use std::path::{Path, PathBuf};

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
    ("crates/zmodem/src/sink.rs", 1, "macOS only"),
    ("apps/desktop/src/rdp_files.rs", 2, "macOS only"),
    ("apps/desktop/src/about.rs", 1, "macOS only"),
    ("apps/desktop/src/shell_idle.rs", 1, "macOS only"),
    (
        "apps/desktop/src/platform.rs",
        2,
        "macOS (open), Linux (xdg-mime)",
    ),
    (
        "apps/desktop/src/self_check.rs",
        5,
        "--self-check: a process of its own",
    ),
    (
        "apps/desktop/src/updates.rs",
        1,
        "the update helper: a process of its own",
    ),
];

fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let p = e.path();
        if p.is_dir() {
            let name = e.file_name();
            if !["tests", "benches", "examples", "fuzz", "target"]
                .iter()
                .any(|d| name == *d)
            {
                sources(&p, out);
            }
        } else if p.extension().is_some_and(|x| x == "rs")
            && !p.to_string_lossy().ends_with("tests.rs")
        {
            out.push(p);
        }
    }
}

/// Lines of `text` (without its test module) that start a program without the lock.
fn bare_starts(text: &str) -> Vec<usize> {
    let lines: Vec<&str> = text.lines().collect();
    let end = lines
        .iter()
        .position(|l| l.trim_start().starts_with("mod tests {"))
        .unwrap_or(lines.len());
    let mut found = Vec::new();
    for (i, line) in lines[..end].iter().enumerate() {
        if line.trim_start().starts_with("//") {
            continue;
        }
        let Some(at) = [".spawn()", ".output()", ".status()"]
            .iter()
            .find_map(|s| line.find(s))
        else {
            continue;
        };
        // The whole chain: back to the first line that doesn't begin with a dot.
        let mut first = i;
        while first > 0 && lines[first].trim_start().starts_with('.') {
            first -= 1;
        }
        let chain = lines[first..i].concat() + &line[..at];
        let last = |s: &str| {
            let word = s.rsplit(|c: char| !c.is_alphanumeric() && c != '_').next();
            matches!(word, Some("cmd" | "c" | "command"))
        };
        if chain.contains("Command::new(")
            || chain.contains("command(")
            || last(&chain)
            || (first < i && last(lines[first].trim_end()))
        {
            found.push(i + 1);
        }
    }
    found
}

#[test]
fn a_bare_start_is_found() {
    let bare = "let c = std::process::Command::new(p)\n    .arg(a)\n    .spawn();\n";
    assert_eq!(bare_starts(bare), [3]);
    assert_eq!(bare_starts("let c = cmd.output()?;"), [1]);
    assert_eq!(
        bare_starts("let _ = cmd\n    .stdin(x)\n    .status();"),
        [3]
    );
    assert!(bare_starts(&bare.replace("spawn()", "spawn_alone()")).is_empty());
    assert!(bare_starts("let s = pane.status();").is_empty());
}

#[test]
fn no_program_starts_without_the_lock() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut files = Vec::new();
    sources(&root.join("crates"), &mut files);
    sources(&root.join("apps"), &mut files);
    assert!(files.len() > 200, "looked in the wrong place");
    let mut bad = Vec::new();
    for f in files {
        let name = f
            .strip_prefix(&root)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        if name.starts_with("crates/spawn-lock/") {
            continue;
        }
        let text = std::fs::read_to_string(&f).unwrap();
        // No exception, whatever the system: this is also what keeps the App Store edition from starting programs
        // (review MAS code R1, H1).
        let found = bare_starts(&text);
        if !found.is_empty() {
            bad.push(format!("{name}: lines {found:?}"));
        }
        let known = ELSEWHERE
            .iter()
            .find(|(n, ..)| *n == name)
            .map_or(0, |e| e.1);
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
    assert!(
        bad.is_empty(),
        "use myxterm_spawn_lock::SpawnAlone::spawn_alone: {bad:#?}"
    );
}
