//! APP-101: every file MyXterm writes goes through `myxterm-paths`, so portable mode can't be bypassed by a new
//! writer. This scans the workspace sources and fails on a direct look-up of a profile directory outside this crate.
//! Comment lines are skipped (docs may name `%APPDATA%`); the few legitimate readers are listed with their reason.

use std::path::{Path, PathBuf};

/// Patterns that resolve a per-user profile directory by hand.
const FORBIDDEN: &[&str] = &[
    "dirs::",
    "directories::",
    "dirs_next::",
    "home::home_dir",
    "\"APPDATA\"",
    "\"LOCALAPPDATA\"",
    "\"USERPROFILE\"",
    "\"XDG_CONFIG_HOME\"",
    "\"XDG_DATA_HOME\"",
    "\"XDG_CACHE_HOME\"",
    "\"XDG_STATE_HOME\"",
    "var_os(\"HOME\")",
    "var(\"HOME\")",
    "Library/Application Support",
    "Library/Caches",
];

/// (file, pattern, why it is not a MyXterm data location).
const ALLOWED: &[(&str, &str, &str)] = &[
    (
        "apps/desktop/src/link_programs.rs",
        "XDG_DATA_HOME",
        "SESS-004: where the desktop looks for the entries of programs that open links; written only when the user presses \
         \"Use MyXterm\", no data of MyXterm",
    ),
    (
        "crates/mac-sandbox/src/grants.rs",
        "var_os(\"HOME\")",
        "App Store edition: refuses the home folder as a folder to open to the app (MAS-001); compares paths, writes nothing",
    ),
    (
        "apps/desktop/src/self_check.rs",
        "var_os(\"HOME\")",
        "--self-check of the App Store edition: looks whether the sandbox keeps it out of the real home folder (MAS-001)",
    ),
    (
        "apps/desktop/src/self_check.rs",
        "Library/Application Support",
        "the same check, for the folder of the website edition's data",
    ),
    (
        "apps/desktop/src/self_check.rs",
        "\"APPDATA\"",
        "--self-check --registry-probe: a child process writes a test file straight into %APPDATA% on purpose, outside MyXterm's folders, to check MSIX virtualization (ADR-0012); never MyXterm data",
    ),
    (
        "crates/vault/src/external.rs",
        "\"XDG_",
        "names of variables passed through to password-manager CLIs; MyXterm writes nothing there",
    ),
    (
        "crates/vault/src/external.rs",
        "\"USERPROFILE\",",
        "the same on Windows: a name in the list of what the CLI may get, never read as a folder here",
    ),
    (
        "crates/vault/src/external.rs",
        "\"APPDATA\",",
        "the same on Windows: a name in the list of what the CLI may get, never read as a folder here",
    ),
    (
        "crates/vault/src/external.rs",
        "\"LOCALAPPDATA\",",
        "the same on Windows: a name in the list of what the CLI may get, never read as a folder here",
    ),
    (
        "crates/sessions/src/putty.rs",
        "\"XDG_CONFIG_HOME\"",
        "reads PuTTY's own session folder for import (read-only, another program's files)",
    ),
    (
        "apps/desktop/src/import_view.rs",
        "\"APPDATA\"",
        "finds MobaXterm's own ini to offer it for import (read-only, another program's file)",
    ),
    (
        "apps/desktop/src/import_view.rs",
        "Library/Application Support",
        "text only: tells the user where Tabby keeps its file",
    ),
    (
        "apps/desktop/src/ftp_ui_tests.rs",
        "var_os(\"HOME\")",
        "tests only: the throw-away home folder the test process was started with, for sample files",
    ),
    (
        "crates/x-launch/src/win.rs",
        "\"LOCALAPPDATA\"",
        "a variable the caged X server gets, whose own folder Windows derives from it; MyXterm writes nothing there",
    ),
    (
        "apps/desktop/src/shells.rs",
        "\"LOCALAPPDATA\"",
        "finds per-user installed programs (Git Bash, WSL) to offer as local shells; read-only",
    ),
    (
        "crates/local-tool/src/lib.rs",
        "\"LOCALAPPDATA\"",
        "where winget links the programs it installed (kubectl); read-only",
    ),
    (
        "apps/desktop/src/desktop_shortcut.rs",
        "\"LOCALAPPDATA\"",
        "where Windows keeps the start command of a Store app, for a shortcut to it; read-only",
    ),
    (
        "crates/elevation/src/env.rs",
        "\"USERPROFILE\"",
        "builds the clean environment block of the elevated administrator shell (ADR-0015): the user's own profile \
         folders from the Windows known-folder API, for the child process; never MyXterm data",
    ),
    (
        "crates/elevation/src/env.rs",
        "\"APPDATA\"",
        "same environment block for the elevated shell (ADR-0015); never MyXterm data",
    ),
    (
        "crates/elevation/src/env.rs",
        "\"LOCALAPPDATA\"",
        "same environment block for the elevated shell (ADR-0015); never MyXterm data",
    ),
    (
        "engines/unix-tools/src/shell.rs",
        "var_os(\"HOME\")",
        "the Unix shell on Windows (TOOL-105), a program of its own: its `~` and its start files are the user's, as in \
         every shell; its history file comes from MyXterm",
    ),
    (
        "crates/update/src/policy.rs",
        "Library/Application Support",
        "the machine-wide, root-owned update policy an administrator sets (UPD-001); read-only, and it must not \
         follow a portable folder, or a copied stick could switch the admin's update policy off",
    ),
];

fn workspace() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("workspace root")
}

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let p = e.path();
        let name = e.file_name();
        if name == "target" || name == ".git" {
            continue;
        }
        if p.is_dir() {
            rust_files(&p, out);
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
}

fn hits(pattern: &str, line: &str) -> bool {
    line.match_indices(pattern).any(|(i, _)| {
        // `dirs::` must be the crate, not `program_dirs::` or similar.
        !pattern.ends_with("::")
            || line[..i]
                .chars()
                .next_back()
                .is_none_or(|c| !(c.is_alphanumeric() || c == '_'))
    })
}

#[test]
fn profile_directories_are_resolved_only_by_myxterm_paths() {
    let root = workspace();
    let mut files = Vec::new();
    for top in ["crates", "apps", "engines", "xtask"] {
        rust_files(&root.join(top), &mut files);
    }
    assert!(files.len() > 50, "scanned only {} files", files.len());
    let own = root.join("crates/paths");
    // The Unix shell's copies of other projects' code: `HOME` and `~` of a shell, no data of MyXterm (TOOL-105).
    let copies = root.join("engines/unix-tools/vendor");
    let mut bad = Vec::new();
    for f in &files {
        if f.starts_with(&own) || f.starts_with(&copies) {
            continue;
        }
        let rel = f
            .strip_prefix(&root)
            .expect("inside")
            .to_string_lossy()
            .replace('\\', "/");
        // Test code (integration tests, examples, `#[cfg(test)] mod` at the end of a file) may build fixture paths.
        if ["/tests/", "/examples/", "/benches/"]
            .iter()
            .any(|d| rel.contains(d))
        {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(f) else {
            continue;
        };
        let lines: Vec<&str> = text.lines().collect();
        for (n, line) in lines.iter().enumerate() {
            let code = line.trim_start();
            if code == "#[cfg(test)]"
                && lines
                    .get(n + 1)
                    .is_some_and(|l| l.trim_start().starts_with("mod "))
            {
                break;
            }
            if code.starts_with("//") {
                continue;
            }
            for pat in FORBIDDEN {
                if !hits(pat, code) {
                    continue;
                }
                let allowed = ALLOWED
                    .iter()
                    .any(|(file, p, _)| *file == rel && code.contains(p));
                if !allowed {
                    bad.push(format!("{rel}:{}: {pat}: {}", n + 1, code.trim()));
                }
            }
        }
    }
    assert!(
        bad.is_empty(),
        "profile directories must come from myxterm_paths (portable mode, APP-101):\n{}",
        bad.join("\n")
    );
}

#[test]
fn the_check_catches_what_it_should() {
    assert!(hits("dirs::", "let d = dirs::config_dir();"));
    assert!(!hits("dirs::", "crate::platform::program_dirs::x"));
    assert!(hits("\"APPDATA\"", "std::env::var_os(\"APPDATA\")"));
}
