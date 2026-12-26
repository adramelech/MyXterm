//! Release side of the update system (UPD-001):
//! - `cargo xtask update-metadata`: writes `latest.json` for a release from the built artifacts (every artifact gets
//!   a target with its URL, SHA-256 and size; `expires` = date + 120 days) and checks the result with the same
//!   parser the app uses. Signing is a separate, owner-approved step (docs/release/UPDATE_KEYS.md).
//! - `cargo xtask flatpak-symbols`: the "Flatpak build has no checker symbol" scan.

use myxterm_update::metadata;
use std::path::Path;
use std::process::Command;

/// How long signed metadata stays valid.
pub const VALID_DAYS: i64 = 120;

/// The `targets` id of a release artifact, from its file name (`None`: not an installable artifact).
/// macOS has one package per architecture (ADR-0013): each id names exactly one of them, so a copy (which looks up
/// `macos-<its own arch>-app`) never gets the other architecture's package. Linux likewise (#363): the aarch64 files
/// (`aarch64` in the tar.gz, rpm and AppImage names, Debian's `arm64` in the .deb) are the `linux-arm64-*` ids, the
/// ids an aarch64 copy looks up (`myxterm_update::target::Arch::Arm64`).
pub fn target_id(name: &str, version: &str, tag: &str) -> Option<&'static str> {
    let table: [(String, &'static str); 14] = [
        (format!("myxterm-macos-arm64-{tag}.zip"), "macos-arm64-app"),
        (format!("myxterm-macos-arm64-{tag}.dmg"), "macos-arm64-dmg"),
        (
            format!("myxterm-macos-x86_64-{tag}.zip"),
            "macos-x86_64-app",
        ),
        (
            format!("myxterm-macos-x86_64-{tag}.dmg"),
            "macos-x86_64-dmg",
        ),
        (
            format!("myxterm-windows-x86_64-{tag}.zip"),
            "windows-x86_64-zip",
        ),
        (
            format!("myxterm-windows-x86_64-{tag}.msi"),
            "windows-x86_64-msi",
        ),
        (
            format!("myxterm-linux-x86_64-{tag}.tar.gz"),
            "linux-x86_64-tar",
        ),
        (format!("myxterm_{version}_amd64.deb"), "linux-x86_64-deb"),
        (
            format!("myxterm-{version}-1.x86_64.rpm"),
            "linux-x86_64-rpm",
        ),
        (
            format!("MyXterm-{version}-x86_64.AppImage"),
            "linux-x86_64-appimage",
        ),
        (
            format!("myxterm-linux-aarch64-{tag}.tar.gz"),
            "linux-arm64-tar",
        ),
        (format!("myxterm_{version}_arm64.deb"), "linux-arm64-deb"),
        (
            format!("myxterm-{version}-1.aarch64.rpm"),
            "linux-arm64-rpm",
        ),
        (
            format!("MyXterm-{version}-aarch64.AppImage"),
            "linux-arm64-appimage",
        ),
    ];
    table.iter().find(|(n, _)| n == name).map(|(_, id)| *id)
}

/// Files in the release folder that are not artifacts.
fn ignored(name: &str) -> bool {
    matches!(
        name,
        "SHA256SUMS" | "latest.json" | "latest.json.minisig" | "SHA256SUMS.minisig"
    )
}

/// One artifact: file name, size, SHA-256 (hex).
pub struct Artifact {
    pub name: String,
    pub size: u64,
    pub sha256: String,
}

pub struct Release<'a> {
    pub version: &'a str,
    pub tag: &'a str,
    pub channel: &'a str,
    pub notes: &'a str,
    pub date: i64,
    /// `none` | `low` | `medium` | `high` | `critical`. Publisher rule: severity is cumulative (a later ordinary
    /// release that follows a security fix keeps the highest severity of the releases it supersedes, or sets
    /// `min_safe_version`), because clients judge only the newest file.
    pub severity: &'a str,
    pub advisories: Vec<String>,
    pub min_safe_version: Option<&'a str>,
    /// MyXterm's own X server up to this build must not start (SSH-018): [`crate::x_server_stop::for_release`].
    pub x_server_stop: Option<u32>,
}

/// Builds and validates `latest.json`.
pub fn build(rel: &Release, artifacts: &[Artifact]) -> Result<String, String> {
    if !matches!(rel.channel, "stable" | "preview") {
        return Err(format!(
            "channel must be stable or preview, not {:?}",
            rel.channel
        ));
    }
    let mut targets = serde_json::Map::new();
    for a in artifacts {
        if ignored(&a.name) {
            continue;
        }
        let id = target_id(&a.name, rel.version, rel.tag).ok_or_else(|| {
            format!(
                "{}: no update target for this file name (add it to xtask/src/update_meta.rs)",
                a.name
            )
        })?;
        targets.insert(
            id.to_string(),
            serde_json::json!({
                "url": format!("https://github.com/adramelech/MyXterm/releases/download/{}/{}", rel.tag, a.name),
                "sha256": a.sha256,
                "size": a.size,
            }),
        );
    }
    if targets.is_empty() {
        return Err("no artifacts".into());
    }
    let notes = metadata::plain_text(rel.notes, metadata::NOTES_MAX)
        .map_err(|e| format!("release notes: {e}"))?;
    let doc = serde_json::json!({
        "schema": metadata::SCHEMA,
        "channel": rel.channel,
        "version": rel.version,
        "date": metadata::rfc3339(rel.date),
        "expires": metadata::rfc3339(rel.date + VALID_DAYS * 86_400),
        "notes": notes,
        "notes_url": format!("https://github.com/adramelech/MyXterm/releases/tag/{}", rel.tag),
        "security": { "severity": rel.severity, "advisories": rel.advisories },
        "targets": targets,
        "provenance": "https://github.com/adramelech/MyXterm/attestations",
    });
    let mut doc = doc;
    if let Some(m) = rel.min_safe_version {
        doc["min_safe_version"] = serde_json::json!(m);
    }
    if let Some(n) = rel.x_server_stop {
        doc["x_server"] = serde_json::json!({ "stop_up_to": n });
    }
    let text = serde_json::to_string_pretty(&doc).map_err(|e| e.to_string())? + "\n";
    // The app's own parser must accept it.
    metadata::parse(text.as_bytes())
        .map_err(|e| format!("generated latest.json is invalid: {e}"))?;
    Ok(text)
}

/// The release notes signed into `latest.json` (BUG-063: they were the tag message, "MyXterm 0.1.0-rc.5", alone):
/// the version's own CHANGELOG section; else a real annotated-tag message (more than one line); else the CHANGELOG's
/// Unreleased section; else whatever the notes file says; else a pointer to the release page.
pub fn choose_notes(version: &str, changelog: Option<&str>, notes_file: Option<&str>) -> String {
    let file = notes_file.map(str::trim).filter(|t| !t.is_empty());
    let from_log = changelog.and_then(|c| crate::release_notes::from_changelog(c, version));
    let (own, unreleased) = match from_log {
        Some(n) if n.starts_with(crate::release_notes::UNRELEASED_INTRO) => (None, Some(n)),
        other => (other, None),
    };
    let substantial = file.filter(|t| t.lines().filter(|l| !l.trim().is_empty()).count() > 1);
    own.or(substantial.map(str::to_string))
        .or(unreleased)
        .or(file.map(str::to_string))
        .unwrap_or_else(|| format!("MyXterm {version}. The release page lists the changes."))
}

/// `cargo xtask update-metadata --dist <dir> --version <v> --tag <t> --channel <c> [--notes-file <f>] [--date <unix>]
/// [--severity <s>] [--advisory <text>]… [--min-safe <version>] --out <file>`
pub fn run(root: &Path, args: &[&str]) -> Result<String, String> {
    let get = |flag: &str| {
        args.iter()
            .position(|a| *a == flag)
            .and_then(|i| args.get(i + 1))
            .copied()
    };
    let dist = get("--dist").ok_or("--dist <dir> is required")?;
    let version = get("--version").ok_or("--version is required")?;
    let tag = get("--tag").ok_or("--tag is required")?;
    let channel = get("--channel").unwrap_or("preview");
    let out = get("--out").ok_or("--out <file> is required")?;
    let notes_file = match get("--notes-file") {
        Some(f) => Some(std::fs::read_to_string(f).map_err(|e| format!("{f}: {e}"))?),
        None => None,
    };
    let changelog = match get("--changelog") {
        Some(f) => Some(std::fs::read_to_string(f).map_err(|e| format!("{f}: {e}"))?),
        None => None,
    };
    let notes = choose_notes(version, changelog.as_deref(), notes_file.as_deref());
    let date = match get("--date") {
        Some(d) => d.parse::<i64>().map_err(|_| "--date is Unix seconds")?,
        None => myxterm_update::now_secs(),
    };
    let mut artifacts = Vec::new();
    let mut entries: Vec<_> = std::fs::read_dir(dist)
        .map_err(|e| format!("{dist}: {e}"))?
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let name = e.file_name().to_string_lossy().into_owned();
        let path = e.path();
        let size = e.metadata().map_err(|e| e.to_string())?.len();
        let sha =
            myxterm_update::download::sha256_file(&path).map_err(|e| format!("{name}: {e}"))?;
        artifacts.push(Artifact {
            name,
            size,
            sha256: metadata::hex(&sha),
        });
    }
    let text = build(
        &Release {
            version,
            tag,
            channel,
            notes: &notes,
            date,
            severity: get("--severity").unwrap_or("none"),
            advisories: args
                .windows(2)
                .filter(|w| w[0] == "--advisory")
                .map(|w| w[1].to_string())
                .collect(),
            min_safe_version: get("--min-safe"),
            x_server_stop: crate::x_server_stop::for_release(root)?,
        },
        &artifacts,
    )?;
    std::fs::write(out, &text).map_err(|e| format!("{out}: {e}"))?;
    Ok(format!(
        "wrote {out} ({} artifacts)",
        artifacts.iter().filter(|a| !ignored(&a.name)).count()
    ))
}

/// Builds the `probe` example with and without the checker and scans the symbols.
pub fn flatpak_symbols(root: &Path) -> Result<String, String> {
    let target = std::env::var_os("CARGO_TARGET_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| root.join("target"));
    let probe = target.join("debug/examples/probe");
    let markers = ["myxterm_update3net", "myxterm_update5check"];
    let mut found = Vec::new();
    for features in [&[][..], &["--no-default-features"][..]] {
        let status = Command::new(std::env::var("CARGO").unwrap_or_else(|_| "cargo".into()))
            .args(["build", "-p", "myxterm-update", "--example", "probe"])
            .args(features)
            .current_dir(root)
            .status()
            .map_err(|e| format!("cargo: {e}"))?;
        if !status.success() {
            return Err("building the probe failed".into());
        }
        let nm = Command::new("nm")
            .arg(&probe)
            .output()
            .map_err(|e| format!("nm: {e}"))?;
        let syms = String::from_utf8_lossy(&nm.stdout);
        found.push(
            syms.lines()
                .filter(|l| markers.iter().any(|m| l.contains(m)))
                .count(),
        );
    }
    match (found[0], found[1]) {
        (0, _) => Err(
            "positive control failed: the default build has no checker symbols (scan is broken)"
                .into(),
        ),
        (with, 0) => Ok(format!(
            "checker symbols: {with} with the checker, 0 in the Flatpak build"
        )),
        (_, n) => Err(format!(
            "the Flatpak build still contains {n} checker symbols"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// BUG-063: the notes come from CHANGELOG.md, not the one-line tag message.
    #[test]
    fn notes_prefer_the_changelog_over_a_one_line_tag_message() {
        let log = "## [Unreleased]\n### Fixed\n- **New fix**: x.\n\n## [1.2.0] - 2026-12-01\n### Added\n- **Old feature**: y.\n";
        let tag = "MyXterm 1.3.0-rc.1\n";
        let n = choose_notes("1.3.0-rc.1", Some(log), Some(tag));
        assert!(
            n.contains("New fix") && n.starts_with(crate::release_notes::UNRELEASED_INTRO),
            "{n}"
        );
        assert_eq!(
            choose_notes("1.2.0", Some(log), Some(tag)),
            "Added:\n- Old feature"
        );
        let written = "MyXterm 1.3.0-rc.1\n\nFaster SFTP.\n";
        assert_eq!(
            choose_notes("1.3.0-rc.1", Some(log), Some(written)),
            written.trim(),
            "a real tag message wins over Unreleased"
        );
        assert_eq!(
            choose_notes("1.3.0-rc.1", None, Some(tag)),
            "MyXterm 1.3.0-rc.1"
        );
        assert_eq!(
            choose_notes("1.3.0-rc.1", None, None),
            "MyXterm 1.3.0-rc.1. The release page lists the changes."
        );
    }

    fn rel_clone<'a>(r: &Release<'a>) -> Release<'a> {
        Release {
            version: r.version,
            tag: r.tag,
            channel: r.channel,
            notes: r.notes,
            date: r.date,
            severity: r.severity,
            advisories: r.advisories.clone(),
            min_safe_version: r.min_safe_version,
            x_server_stop: r.x_server_stop,
        }
    }

    fn art(name: &str) -> Artifact {
        Artifact {
            name: name.into(),
            size: 1234,
            sha256: "cd".repeat(32),
        }
    }

    #[test]
    fn every_release_artifact_maps_to_a_target_and_the_app_accepts_the_file() {
        let (v, t) = ("0.5.0", "v0.5.0");
        let files = [
            "MyXterm-0.5.0-aarch64.AppImage",
            "MyXterm-0.5.0-x86_64.AppImage",
            "SHA256SUMS",
            "myxterm-0.5.0-1.aarch64.rpm",
            "myxterm-0.5.0-1.x86_64.rpm",
            "myxterm-linux-aarch64-v0.5.0.tar.gz",
            "myxterm-linux-x86_64-v0.5.0.tar.gz",
            "myxterm-macos-arm64-v0.5.0.dmg",
            "myxterm-macos-arm64-v0.5.0.zip",
            "myxterm-macos-x86_64-v0.5.0.dmg",
            "myxterm-macos-x86_64-v0.5.0.zip",
            "myxterm-windows-x86_64-v0.5.0.msi",
            "myxterm-windows-x86_64-v0.5.0.zip",
            "myxterm_0.5.0_amd64.deb",
            "myxterm_0.5.0_arm64.deb",
        ];
        let arts: Vec<Artifact> = files.iter().map(|f| art(f)).collect();
        let rel = Release {
            version: v,
            tag: t,
            channel: "preview",
            notes: "Line one.\nLine two.",
            date: 1_796_083_200,
            severity: "none",
            advisories: vec![],
            min_safe_version: None,
            x_server_stop: None,
        };
        let text = build(&rel, &arts).expect("build");
        let r = metadata::parse(text.as_bytes()).expect("parse");
        assert_eq!(r.targets.len(), 14);
        assert_eq!(r.expires - r.date, VALID_DAYS * 86_400);
        assert_eq!(
            r.targets["macos-arm64-app"].url.to_string(),
            "https://github.com/adramelech/MyXterm/releases/download/v0.5.0/myxterm-macos-arm64-v0.5.0.zip"
        );
        // ADR-0013: what an installed copy of each architecture looks up (the app's own target_id) is its own
        // architecture's package, never the other one.
        use myxterm_update::target::{Arch, InstallKind, Os, select, target_id as app_target};
        let app = InstallKind::MacApp {
            bundle: "/Applications/MyXterm.app".into(),
        };
        for (arch, file) in [
            (Arch::Arm64, "myxterm-macos-arm64-v0.5.0.zip"),
            (Arch::X86_64, "myxterm-macos-x86_64-v0.5.0.zip"),
        ] {
            let t = select(&r, app_target(Os::Macos, arch, &app).as_deref()).expect("found");
            assert_eq!(t.url.file_name(), Some(file), "{arch:?}");
        }
        assert_eq!(
            r.targets["macos-x86_64-dmg"].url.file_name(),
            Some("myxterm-macos-x86_64-v0.5.0.dmg")
        );
        for id in [
            "windows-x86_64-msi",
            "windows-x86_64-zip",
            "linux-x86_64-deb",
            "linux-x86_64-rpm",
            "linux-x86_64-appimage",
        ] {
            assert!(r.targets.contains_key(id), "{id}");
        }
        // #363: each Linux install kind on each architecture finds its own architecture's file, never the other one.
        for (kind, arm, x64) in [
            (
                InstallKind::Deb,
                "myxterm_0.5.0_arm64.deb",
                "myxterm_0.5.0_amd64.deb",
            ),
            (
                InstallKind::Rpm,
                "myxterm-0.5.0-1.aarch64.rpm",
                "myxterm-0.5.0-1.x86_64.rpm",
            ),
            (
                InstallKind::LinuxTarball,
                "myxterm-linux-aarch64-v0.5.0.tar.gz",
                "myxterm-linux-x86_64-v0.5.0.tar.gz",
            ),
            (
                InstallKind::AppImageReadOnly,
                "MyXterm-0.5.0-aarch64.AppImage",
                "MyXterm-0.5.0-x86_64.AppImage",
            ),
        ] {
            for (arch, file) in [(Arch::Arm64, arm), (Arch::X86_64, x64)] {
                let t = select(&r, app_target(Os::Linux, arch, &kind).as_deref()).expect("found");
                assert_eq!(t.url.file_name(), Some(file), "{kind:?} {arch:?}");
            }
        }
    }

    #[test]
    fn an_x86_64_only_release_offers_an_aarch64_copy_nothing() {
        // A release from before #363 (x86_64 Linux files only): an aarch64 copy must find no target, never the x86_64
        // package.
        use myxterm_update::target::{Arch, InstallKind, Os, select, target_id as app_target};
        let files = [
            "MyXterm-0.5.0-x86_64.AppImage",
            "myxterm-0.5.0-1.x86_64.rpm",
            "myxterm-linux-x86_64-v0.5.0.tar.gz",
            "myxterm_0.5.0_amd64.deb",
        ];
        let arts: Vec<Artifact> = files.iter().map(|f| art(f)).collect();
        let rel = Release {
            version: "0.5.0",
            tag: "v0.5.0",
            channel: "stable",
            notes: "x",
            date: 1_796_083_200,
            severity: "none",
            advisories: vec![],
            min_safe_version: None,
            x_server_stop: None,
        };
        let r = metadata::parse(build(&rel, &arts).expect("build").as_bytes()).expect("parse");
        for kind in [
            InstallKind::Deb,
            InstallKind::Rpm,
            InstallKind::LinuxTarball,
            InstallKind::AppImageReadOnly,
        ] {
            let id = app_target(Os::Linux, Arch::Arm64, &kind);
            assert!(select(&r, id.as_deref()).is_none(), "{kind:?}");
            assert!(select(&r, app_target(Os::Linux, Arch::X86_64, &kind).as_deref()).is_some());
        }
    }

    /// Gate R2, M6: a release made without a thought for the X server still says which of its builds must not start.
    #[test]
    fn every_release_repeats_the_x_servers_stop() {
        let d = crate::x_server_stop::tests::checkout("0");
        let dist = d.path().join("dist");
        std::fs::create_dir(&dist).unwrap();
        std::fs::write(dist.join("myxterm_0.5.0_amd64.deb"), b"x").unwrap();
        let out = d.path().join("latest.json");
        let made = || {
            let (dist, out) = (dist.to_str().unwrap(), out.to_str().unwrap());
            let a = [
                "--dist",
                dist,
                "--version",
                "0.5.0",
                "--tag",
                "v0.5.0",
                "--out",
                out,
            ];
            run(d.path(), &a)?;
            let text = std::fs::read(out).unwrap();
            Ok::<_, String>(metadata::parse(&text).unwrap().x_server_stop)
        };
        assert_eq!(made(), Ok(None));
        crate::x_server_stop::raise(d.path(), "3").unwrap();
        assert_eq!(made(), Ok(Some(3)));
        std::fs::remove_file(d.path().join(crate::x_server_stop::FILE)).unwrap();
        assert!(made().is_err(), "no release without the file");
    }

    #[test]
    fn unknown_files_and_bad_input_are_errors() {
        let rel = Release {
            version: "0.5.0",
            tag: "v0.5.0",
            channel: "preview",
            notes: "x",
            date: 1_796_083_200,
            severity: "none",
            advisories: vec![],
            min_safe_version: None,
            x_server_stop: None,
        };
        assert!(build(&rel, &[art("surprise.exe")]).is_err());
        let sec = Release {
            severity: "high",
            advisories: vec!["GHSA-x: agent forwarding".into()],
            min_safe_version: Some("0.4.2"),
            x_server_stop: Some(3),
            ..rel_clone(&rel)
        };
        let r = metadata::parse(
            build(&sec, &[art("myxterm_0.5.0_amd64.deb")])
                .expect("sec")
                .as_bytes(),
        )
        .expect("parse");
        assert!(r.severity.is_high());
        assert_eq!(
            r.min_safe_version.map(|v| v.to_string()).as_deref(),
            Some("0.4.2")
        );
        assert_eq!(r.x_server_stop, Some(3));
        let plain = build(&rel, &[art("myxterm_0.5.0_amd64.deb")]).expect("plain");
        assert!(!plain.contains("x_server"), "only when needed");
        let typo = Release {
            severity: "urgent",
            ..rel_clone(&rel)
        };
        assert!(build(&typo, &[art("myxterm_0.5.0_amd64.deb")]).is_err());
        assert!(build(&rel, &[art("SHA256SUMS")]).is_err(), "no artifacts");
        let beta = Release {
            channel: "beta",
            ..rel
        };
        assert!(build(&beta, &[art("myxterm_0.5.0_amd64.deb")]).is_err());
        let bidi = Release {
            notes: "a\u{202e}b",
            channel: "preview",
            ..beta
        };
        assert!(build(&bidi, &[art("myxterm_0.5.0_amd64.deb")]).is_err());
    }
}
