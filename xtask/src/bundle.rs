//! `cargo xtask bundle-macos [--fast]`: builds the binary and wraps it in `target/<profile>/MyXterm.app`.
//! `release` = shipping build (fat LTO, 1 CGU, ~75 s after any change); `fast` = everyday build (no LTO, 16 CGUs,
//! incremental, ~2 s after a one-file change).
//! Identity values mirror docs/PROJECT_INFO.md. Unsigned until a Developer ID exists (owner gate).

use std::path::Path;
use std::process::Command;

const BUNDLE_ID: &str = "org.myxterm.MyXterm";
/// Where the app icon lives in the repo, and the files copied into `Contents/Resources`.
const ICON_DIR: &str = "packaging/icon/macos";
const ICON_FILES: [&str; 2] = ["AppIcon.icns", "Assets.car"];

pub fn macos(root: &Path, profile: &str) -> Result<String, String> {
    let version = workspace_version(root)?;
    let commit = Command::new("git")
        .args(["rev-parse", "--short", "HEAD"])
        .current_dir(root)
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_else(|| "unknown".into());
    // `MYXTERM_FEATURES` (e.g. `myxterm-desktop/agents`, set by the release workflow): cargo features the app is
    // built with. Without it the bundle would rebuild the app with the default features only.
    let features = std::env::var("MYXTERM_FEATURES").unwrap_or_default();
    let mut args = vec![
        "build",
        "--profile",
        profile,
        "-p",
        "myxterm-desktop",
        "-p",
        "myxterm-vnc-engine",
    ];
    if !features.trim().is_empty() {
        args.extend(["--features", features.trim()]);
    }
    let status = Command::new("cargo")
        .args(&args)
        .env("MYXTERM_COMMIT", &commit)
        .current_dir(root)
        .status()
        .map_err(|e| format!("cargo: {e}"))?;
    if !status.success() {
        return Err(format!("{profile} build failed"));
    }
    build_rdp_engine(root, profile)?;
    let out = root.join("target").join(profile);
    let app = out.join("MyXterm.app");
    let macos = app.join("Contents/MacOS");
    let resources = app.join("Contents/Resources");
    if app.exists() {
        std::fs::remove_dir_all(&app).map_err(|e| format!("{}: {e}", app.display()))?;
    }
    std::fs::create_dir_all(&macos).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(&resources).map_err(|e| e.to_string())?;
    std::fs::copy(out.join("myxterm"), macos.join("MyXterm"))
        .map_err(|e| format!("copy binary: {e}"))?;
    // The RDP helper sits next to the app's executable, where the app looks for it (PROTO-003).
    std::fs::copy(
        out.join("myxterm-rdp-engine"),
        macos.join("myxterm-rdp-engine"),
    )
    .map_err(|e| format!("copy RDP engine: {e}"))?;
    // The VNC helper, same place (PROTO-004; a member of the main workspace, built with the app above).
    std::fs::copy(
        out.join("myxterm-vnc-engine"),
        macos.join("myxterm-vnc-engine"),
    )
    .map_err(|e| format!("copy VNC engine: {e}"))?;
    // The X server (SSH-018) and the notices of what is in it, when this build knows its sum. It is signed already, with the
    // hardened runtime and without entitlements, which it asks for at its start.
    if let Some(from) = x_server(root, |k| std::env::var(k).ok())? {
        for (file, to) in [(X_SERVER[0], &macos), (X_SERVER[1], &resources)] {
            std::fs::copy(from.join(file), to.join(file))
                .map_err(|e| format!("copy {}: {e}", from.join(file).display()))?;
        }
    }
    // The app icon (docs/design/APP_ICON.md): macOS 26 draws the layered icon from Assets.car (CFBundleIconName);
    // older systems read AppIcon.icns (CFBundleIconFile). With only the .icns, macOS 26 puts it on a grey plate at
    // 16 and 32 px, so both are required.
    for icon in ICON_FILES {
        std::fs::copy(root.join(ICON_DIR).join(icon), resources.join(icon))
            .map_err(|e| format!("copy {ICON_DIR}/{icon}: {e}"))?;
    }
    for doc in ["LICENSE", "NOTICE", "THIRD_PARTY_LICENSES.md"] {
        let _ = std::fs::copy(root.join(doc), resources.join(doc));
    }
    std::fs::write(
        app.join("Contents/Info.plist"),
        info_plist(&version, &commit),
    )
    .map_err(|e| e.to_string())?;
    adhoc_sign(
        &app,
        &[
            macos.join("myxterm-rdp-engine"),
            macos.join("myxterm-vnc-engine"),
        ],
    )?;
    Ok(format!(
        "built {} ({version}, {commit}, {profile}); ad-hoc signed, not notarized",
        app.display()
    ))
}

/// The X server and its notices, in the folder that `MYXTERM_X_SERVER` names.
const X_SERVER: [&str; 2] = ["myxterm-xserver", "X-SERVER-NOTICES.txt"];

/// The folder with the X server for this bundle. A MyXterm without the sum starts none, and one with it would miss the file:
/// both or neither.
fn x_server(
    root: &Path,
    env: impl Fn(&str) -> Option<String>,
) -> Result<Option<std::path::PathBuf>, String> {
    let set = |k| env(k).filter(|v| !v.trim().is_empty());
    match (set("MYXTERM_X_SERVER"), set("MYXTERM_X_SERVER_SHA256")) {
        (None, None) => Ok(None),
        (Some(folder), Some(_)) => Ok(Some(root.join(folder))),
        _ => Err("MYXTERM_X_SERVER and MYXTERM_X_SERVER_SHA256 go together".into()),
    }
}

/// Ad-hoc signs the bundle (no Developer ID yet) and checks the result. Without it only the linker's signature on
/// the executable exists, the resources are not sealed, and macOS calls a downloaded (quarantined) copy "damaged"
/// with no Open Anyway (seen 2026-11-30 on a second Mac). Ad-hoc signed, Gatekeeper shows its normal "can't be
/// verified" prompt and Privacy & Security offers Open Anyway. Nested code first, then the bundle (no `--deep`).
fn adhoc_sign(app: &Path, helpers: &[std::path::PathBuf]) -> Result<(), String> {
    let run = |args: &[&std::ffi::OsStr]| -> Result<(), String> {
        let status = Command::new("codesign")
            .args(args)
            .status()
            .map_err(|e| format!("codesign: {e}"))?;
        if status.success() {
            Ok(())
        } else {
            Err(format!("codesign {args:?} failed"))
        }
    };
    use std::ffi::OsStr;
    for helper in helpers {
        run(&[
            OsStr::new("--force"),
            OsStr::new("--sign"),
            OsStr::new("-"),
            helper.as_os_str(),
        ])?;
    }
    run(&[
        OsStr::new("--force"),
        OsStr::new("--sign"),
        OsStr::new("-"),
        app.as_os_str(),
    ])?;
    run(&[
        OsStr::new("--verify"),
        OsStr::new("--deep"),
        OsStr::new("--strict"),
        OsStr::new("--verbose=2"),
        app.as_os_str(),
    ])
}

/// Builds `myxterm-rdp-engine` (its own workspace, RDP_EMBED_R1 B1) into the same `target/<profile>`.
pub fn build_rdp_engine(root: &Path, profile: &str) -> Result<(), String> {
    let status = Command::new("cargo")
        .args([
            "build",
            "--profile",
            profile,
            "--manifest-path",
            "engines/rdp-engine/Cargo.toml",
            "--target-dir",
            "target",
        ])
        .current_dir(root)
        .status()
        .map_err(|e| format!("cargo: {e}"))?;
    if !status.success() {
        return Err(format!("RDP engine {profile} build failed"));
    }
    Ok(())
}

/// `MYXTERM_VERSION` (set by the release workflow from the tag), else the desktop crate's version.
fn workspace_version(root: &Path) -> Result<String, String> {
    if let Ok(v) = std::env::var("MYXTERM_VERSION")
        && !v.is_empty()
    {
        return Ok(v);
    }
    let manifest =
        std::fs::read_to_string(root.join("apps/desktop/Cargo.toml")).map_err(|e| e.to_string())?;
    manifest
        .lines()
        .find_map(|l| {
            l.strip_prefix("version = \"")
                .and_then(|v| v.strip_suffix('"'))
        })
        .map(str::to_string)
        .ok_or_else(|| "no version in apps/desktop/Cargo.toml".into())
}

/// App Transport Security for web tabs (PROTO-008, review M8): without it macOS refuses plain HTTP to a device by name
/// and certificates our own pin check accepts, in web content only. The exception is for web content alone
/// (`NSAllowsArbitraryLoadsInWebContent`); every other connection the app makes is Rust code that ATS never covered.
/// What a web tab may load stays decided by its own policy (one host, HTTPS pins, downgrade stop). Shared with the
/// web engine's test, which embeds the same keys.
const ATS: &str = include_str!("../../crates/webview/ats-keys.plist.part");

fn info_plist(version: &str, commit: &str) -> String {
    // CFBundleShortVersionString is "major.minor.patch" only; the full version (pre-release, build) goes in CFBundleVersion.
    let short = version.split(['-', '+']).next().unwrap_or(version);
    let build = if version.contains('+') {
        version.to_string()
    } else {
        format!("{version}+{commit}")
    };
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>MyXterm</string>
  <key>CFBundleDisplayName</key><string>MyXterm</string>
  <key>CFBundleIdentifier</key><string>{BUNDLE_ID}</string>
  <key>CFBundleExecutable</key><string>MyXterm</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>{short}</string>
  <key>CFBundleVersion</key><string>{build}</string>
  <key>CFBundleIconFile</key><string>AppIcon</string>
  <key>CFBundleIconName</key><string>AppIcon</string>
  <key>LSMinimumSystemVersion</key><string>13.0</string>
  <key>LSApplicationCategoryType</key><string>public.app-category.developer-tools</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSSupportsAutomaticGraphicsSwitching</key><true/>
  <key>NSAppleEventsUsageDescription</key><string>A program you started in a MyXterm tab wants to control another app.</string>
  <key>NSLocalNetworkUsageDescription</key><string>MyXterm connects to servers and devices in your network: for your sessions and the programs in your tabs, for the network scan and for the file server.</string>
  <key>NSHumanReadableCopyright</key><string>© 2026 Pavel Stegnii and MyXterm contributors. Apache-2.0. Free and open source forever.</string>
{ATS}</dict>
</plist>
"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_plist_names_the_icon_for_both_old_and_new_macos() {
        let plist = info_plist("1.2.3-beta.1", "abc1234");
        assert!(plist.contains("<key>CFBundleIconFile</key><string>AppIcon</string>"));
        assert!(plist.contains("<key>CFBundleIconName</key><string>AppIcon</string>"));
        assert!(plist.contains("<key>CFBundleShortVersionString</key><string>1.2.3</string>"));
    }

    /// Without this text macOS asks about the local network without saying what for.
    #[test]
    fn the_plist_says_why_the_local_network() {
        let plist = info_plist("1.2.3", "abc1234");
        let why = plist
            .split("<key>NSLocalNetworkUsageDescription</key><string>")
            .nth(1)
            .and_then(|r| r.split("</string>").next())
            .expect("the text");
        assert!(why.contains("your network") && why.ends_with('.'), "{why}");
    }

    #[test]
    fn web_content_alone_is_exempt_from_app_transport_security() {
        let plist = info_plist("1.2.3", "abc1234");
        let ats = plist
            .split("<key>NSAppTransportSecurity</key>")
            .nth(1)
            .and_then(|r| r.split("</dict>").next())
            .expect("an NSAppTransportSecurity dict");
        assert!(ats.contains("<key>NSAllowsArbitraryLoadsInWebContent</key><true/>"));
        assert!(
            !ats.contains("<key>NSAllowsArbitraryLoads</key>"),
            "never for the whole app"
        );
        assert_eq!(ats.matches("<key>").count(), 1, "nothing else: {ats}");
        // On a Mac, the system's own parser must read it and see the key in place.
        if cfg!(target_os = "macos") {
            let dir = std::env::temp_dir().join(format!("myxterm-ats-{}", std::process::id()));
            std::fs::create_dir_all(&dir).expect("temp dir");
            let file = dir.join("Info.plist");
            std::fs::write(&file, &plist).expect("write plist");
            let out = std::process::Command::new("/usr/bin/plutil")
                .args([
                    "-extract",
                    "NSAppTransportSecurity.NSAllowsArbitraryLoadsInWebContent",
                    "raw",
                ])
                .arg(&file)
                .output()
                .expect("plutil");
            let _ = std::fs::remove_dir_all(&dir);
            assert_eq!(
                String::from_utf8_lossy(&out.stdout).trim(),
                "true",
                "{out:?}"
            );
        }
        assert!(
            plist.contains("</dict>\n</dict>\n</plist>"),
            "inside the top-level dict"
        );
    }

    #[test]
    fn the_x_server_comes_with_its_sum_or_not_at_all() {
        let ask = |folder: &'static str, sum: &'static str| {
            x_server(Path::new("/repo"), move |k| {
                let v = if k == "MYXTERM_X_SERVER" { folder } else { sum };
                (!v.is_empty()).then(|| v.to_string())
            })
        };
        assert_eq!(ask("", ""), Ok(None));
        assert_eq!(ask("/x", "ab"), Ok(Some("/x".into())));
        assert_eq!(ask("x", "ab"), Ok(Some("/repo/x".into())));
        assert!(ask("/x", "").is_err() && ask("", "ab").is_err());
        assert!(ask("/x", " ").is_err());
    }

    #[test]
    fn the_icon_files_the_bundle_copies_are_in_the_repo() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        for icon in ICON_FILES {
            let path = root.join(ICON_DIR).join(icon);
            let len = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
            assert!(len > 0, "{} is missing or empty", path.display());
        }
    }
}
