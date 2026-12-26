//! MyXterm developer tasks: `cargo xtask <command>`.
//!
//! Cross-platform by design (no shell scripts), so Windows contributors run exactly the same commands.

#![forbid(unsafe_code)]

mod bundle;
mod fixtures;
mod l10n;
mod release_notes;
mod status;
mod update_meta;
mod x_server_stop;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

const USAGE: &str = "\
Usage: cargo xtask <command>

Commands:
  status            Validate docs/features.toml + docs/bugs.toml and regenerate the numbers in docs/PROJECT_STATUS.md
  status --check    Validate and fail (exit 1) if PROJECT_STATUS.md is out of date (for CI)
  bundle-macos      Build target/release/MyXterm.app (shipping build: fat LTO, slow, unsigned)
  bundle-macos --fast
                    Build target/fast/MyXterm.app (everyday build: seconds after a change)
  bundle-mas        Build target/mas/release/MyXterm.app: the Mac App Store edition (then scripts/release/macos-mas.sh)
  bundle-mas --fast
  run               bundle-macos --fast, then open the app
  ssh-fixtures keys|up|down|status
                    Manage the test-only SSH servers in test-infrastructure/ssh (needs ssh-keygen + docker)
  update-metadata --dist <dir> --version <v> --tag <t> [--channel stable|preview] [--changelog <CHANGELOG.md>]
                  [--notes-file <f>] [--date <unix>] --out <file>
                    Write latest.json for a release from its artifacts (unsigned; signing is a separate step). Notes:
                    the version's CHANGELOG section, else a multi-line --notes-file, else the Unreleased section,
                    else the --notes-file, else a pointer to the release page
  stop-x-server <build>
                    From the next release on, MyXterm's own X server up to this build must not start. Can't be undone
  flatpak-symbols   Check that a build without the update checker contains none of its symbols (needs nm)
  l10n extract [--check]
                    Write l10n/app/source.toml, every tr!/trn! message of the app (--check: fail if out of date)
  l10n check [--strict] [--untrusted-base <git-ref>]
                    Check the source index, the catalogs, the dependency rule and SharedString copies (with a base: a
                    fork's change may not mark text reviewed; --strict: also list the style warnings
                    of the catalogs; style errors always fail, see l10n/README.md)
  l10n audit        Fail on bare UI text in the files of l10n/migrated.txt
  l10n status       Per language: translated, reviewed, draft, stale
  l10n carry <old-key> <new-key>
                    An English edit that keeps the meaning: move its translations to the new key
  l10n fmt          Rewrite the catalogs in canonical order
  help              Show this help
";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        ["status"] => run(status::Mode::Write),
        ["status", "--check"] => run(status::Mode::Check),
        ["ssh-fixtures", action] => report(fixtures::run(&repo_root(), action)),
        ["update-metadata", rest @ ..] => report(update_meta::run(&repo_root(), rest)),
        ["stop-x-server", build] => report(x_server_stop::raise(&repo_root(), build)),
        ["l10n", rest @ ..] => report(l10n::run(&repo_root(), rest)),
        ["flatpak-symbols"] => report(update_meta::flatpak_symbols(&repo_root())),
        ["bundle-macos"] => report(bundle::macos(&repo_root(), "release")),
        ["bundle-macos", "--fast"] => report(bundle::macos(&repo_root(), "fast")),
        ["bundle-mas"] => report(bundle::mac_app_store(&repo_root(), "release")),
        ["bundle-mas", "--fast"] => report(bundle::mac_app_store(&repo_root(), "fast")),
        ["run"] => report(bundle::macos(&repo_root(), "fast").and_then(|msg| {
            let app = repo_root().join("target/fast/MyXterm.app");
            std::process::Command::new("open")
                .arg(&app)
                .status()
                .map_err(|e| format!("open: {e}"))
                .map(|_| format!("{msg}\nopened {}", app.display()))
        })),
        [] | ["help"] | ["--help"] | ["-h"] => {
            print!("{USAGE}");
            ExitCode::SUCCESS
        }
        other => {
            eprintln!("error: unknown command: {}\n\n{USAGE}", other.join(" "));
            ExitCode::from(2)
        }
    }
}

fn run(mode: status::Mode) -> ExitCode {
    report(status::run(&repo_root(), mode))
}

fn report(outcome: Result<String, String>) -> ExitCode {
    match outcome {
        Ok(message) => {
            println!("{message}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}

/// The repository root is the parent of the `xtask` crate directory. `cargo run` sets `CARGO_MANIFEST_DIR` for the
/// process, so the checkout that runs the command wins over the path baked in at compile time (a binary shared
/// between worktrees through one target directory once read another worktree's files).
fn repo_root() -> PathBuf {
    let manifest = std::env::var_os("CARGO_MANIFEST_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")));
    Path::new(&manifest)
        .parent()
        .expect("xtask lives inside the repository")
        .to_path_buf()
}
