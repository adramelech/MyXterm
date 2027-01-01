//! Embedded assets (the original MyXterm icon set in assets/icons, Apache-2.0). Compiled into the binary:
//! no file access or network at runtime.

use gpui::{AssetSource, Result, SharedString};
use std::borrow::Cow;

macro_rules! icons {
    ($($name:literal),* $(,)?) => {
        const ICONS: &[(&str, &[u8])] = &[$((concat!("icons/", $name, ".svg"), include_bytes!(concat!("../assets/icons/", $name, ".svg")))),*];
    };
}

/// JetBrains Mono 2.304 (OFL-1.1, assets/fonts/JetBrainsMono-OFL.txt): Regular, Medium, Bold. Registered at startup.
pub fn fonts() -> Vec<Cow<'static, [u8]>> {
    vec![
        Cow::Borrowed(include_bytes!("../assets/fonts/JetBrainsMono-Regular.ttf").as_slice()),
        Cow::Borrowed(include_bytes!("../assets/fonts/JetBrainsMono-Medium.ttf").as_slice()),
        Cow::Borrowed(include_bytes!("../assets/fonts/JetBrainsMono-Bold.ttf").as_slice()),
    ]
}

/// Issue #391: font files the user puts in the `fonts` folder of MyXterm's data folder (next to a portable copy, where
/// installing fonts may not be allowed). Bounded: at most this many files, each and all together at most these sizes.
pub const USER_FONTS_MAX_FILES: usize = 32;
pub const USER_FONT_MAX_BYTES: u64 = 32 * 1024 * 1024;
pub const USER_FONTS_MAX_TOTAL: u64 = 128 * 1024 * 1024;

/// The `fonts` folder in MyXterm's data folder (it may not exist).
pub fn user_fonts_dir() -> Option<std::path::PathBuf> {
    myxterm_paths::config_dir().map(|d| d.join("fonts"))
}

/// How many user font files loaded at start (shown under the font setting).
pub static USER_FONTS_LOADED: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

/// The font files in `dir`: regular files (no links) ending in .ttf, .otf or .ttc, sorted by name, within the bounds
/// above. Returns the files read and, for the log, the ones left out and why. A missing folder is empty.
pub fn read_user_fonts(dir: &std::path::Path) -> (Vec<(String, Vec<u8>)>, Vec<String>) {
    let mut fonts = Vec::new();
    let mut skipped = Vec::new();
    let Ok(rd) = std::fs::read_dir(dir) else {
        return (fonts, skipped);
    };
    let mut entries: Vec<_> = rd.filter_map(|e| e.ok()).collect();
    entries.sort_by_key(|e| e.file_name());
    let mut total = 0u64;
    for e in entries {
        let name = e.file_name().to_string_lossy().into_owned();
        let ext_ok = std::path::Path::new(&name)
            .extension()
            .and_then(|x| x.to_str())
            .is_some_and(|x| matches!(x.to_ascii_lowercase().as_str(), "ttf" | "otf" | "ttc"));
        if !ext_ok {
            continue;
        }
        // symlink_metadata: a link is left out, never followed.
        let Ok(m) = std::fs::symlink_metadata(e.path()) else {
            continue;
        };
        if !m.is_file() {
            skipped.push(format!("{name}: not a regular file"));
            continue;
        }
        if fonts.len() >= USER_FONTS_MAX_FILES {
            skipped.push(format!(
                "{name}: more than {USER_FONTS_MAX_FILES} font files"
            ));
            continue;
        }
        if m.len() > USER_FONT_MAX_BYTES || total + m.len() > USER_FONTS_MAX_TOTAL {
            skipped.push(format!("{name}: too large"));
            continue;
        }
        match std::fs::read(e.path()) {
            Ok(bytes) => {
                total += bytes.len() as u64;
                fonts.push((name, bytes));
            }
            Err(err) => skipped.push(format!("{name}: {err}")),
        }
    }
    (fonts, skipped)
}

icons!(
    "arrow-down",
    "arrow-right",
    "arrow-up",
    "bolt",
    "check",
    "chevron-down",
    "chevron-left",
    "chevron-right",
    "chevron-up",
    "clock",
    "columns",
    "contrast",
    "close",
    "copy",
    "desktop",
    "disconnected",
    "download",
    "eye",
    "eye-off",
    "file",
    "folder",
    "folder-plus",
    "gear",
    "globe",
    "grid",
    "home",
    "import",
    "info",
    "key",
    "keyboard",
    "link",
    "maximize",
    "list",
    "lock",
    "menu",
    "minus",
    "monitor",
    "moon",
    "multi-input",
    "panel-right",
    "pencil",
    "pause",
    "pin",
    "play",
    "plug",
    "plus",
    "pulse",
    "qr-code",
    "record",
    "refresh",
    "search",
    "server",
    "sidebar",
    "split-down",
    "split-right",
    "star",
    "status-error",
    "status-ok",
    "sun",
    "theme",
    "trash",
    "terminal",
    "upload",
    "warning",
    // Connection-type glyphs: their own family, 16 × 16 grid, stroke 1.5 (SESSION_TREE_R1 §3).
    "kind-ftp",
    "kind-s3",
    "kind-local",
    "kind-mosh",
    "kind-other",
    "kind-rdp",
    "kind-serial",
    "kind-sftp",
    "kind-ssh",
    "kind-telnet",
    "kind-vnc",
    "kind-web",
    // Tree folders (ENV_COLOUR_R1 §7.2): 16 × 16, filled (kind glyphs are stroked: filled vs stroked is the
    // separation). The open variant is only the drop target. GPUI draws an SVG as an alpha mask tinted by the
    // text colour, so a filled path tints like a stroked one.
    "tree-folder",
    "tree-folder-open",
    // Session icons (issue #343): device glyphs, stroked like the kind glyphs, 16 x 16 at 1.5. Drawn for MyXterm,
    // nothing traced from a vendor stencil set (FABLE_TINT_ICONS_2026-12-19 B-M7).
    "dev-access-point",
    "dev-cloud",
    "dev-console-server",
    "dev-container",
    "dev-database",
    "dev-firewall",
    "dev-hypervisor",
    "dev-load-balancer",
    "dev-out-of-band",
    "dev-power",
    "dev-router",
    "dev-server",
    "dev-storage",
    "dev-switch",
    // Folder icons (issue #343): filled, like the tree folder (filled = folder, stroked = session). Drawn for MyXterm.
    "fold-cloud",
    "fold-globe",
    "fold-home",
    "fold-pin",
    "fold-rack",
    "fold-shield",
    "fold-site",
);

/// The app icon ("Trail", APP-102) for the About page: the 256 px tile rendered by packaging/icon/build.sh, which is
/// the one source of the icon (docs/design/APP_ICON.md). Shown at 56 logical px, so 256 stays sharp on 2x and 3x.
/// Only the bytes are embedded; GPUI decodes the PNG off the UI thread the first time About is drawn.
pub const APP_ICON: &str = "images/app-icon.png";
pub(crate) const APP_ICON_PNG: &[u8] = include_bytes!("../../../packaging/icon/png/tile-256.png");

pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if path == APP_ICON {
            return Ok(Some(Cow::Borrowed(APP_ICON_PNG)));
        }
        Ok(ICONS
            .iter()
            .find(|(p, _)| *p == path)
            .map(|(_, b)| Cow::Borrowed(*b)))
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        Ok(ICONS
            .iter()
            .filter(|(p, _)| p.starts_with(path))
            .map(|(p, _)| SharedString::from(*p))
            .collect())
    }
}

/// A themed icon: tinted by the given colour, sized in logical pixels.
pub fn icon(name: &'static str, size: f32, color: u32) -> gpui::Svg {
    use gpui::{Styled, px, svg};
    // A name nobody drew shows as nothing, which is easy to miss.
    #[cfg(test)]
    assert!(
        name.is_empty()
            || Assets
                .load(&format!("icons/{name}.svg"))
                .is_ok_and(|i| i.is_some()),
        "no icon {name}"
    );
    svg()
        .path(SharedString::from(format!("icons/{name}.svg")))
        .size(px(size))
        .flex_none()
        .text_color(crate::theme::c(color))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_icon_is_embedded_and_valid_svg() {
        for (path, bytes) in ICONS {
            let text = std::str::from_utf8(bytes).expect("utf8");
            assert!(
                text.starts_with("<svg") && text.trim_end().ends_with("</svg>"),
                "{path}"
            );
            assert!(Assets.load(path).expect("load").is_some());
        }
        assert!(Assets.load("icons/nope.svg").expect("load").is_none());
        assert_eq!(Assets.list("icons/").expect("list").len(), ICONS.len());
    }

    #[test]
    fn app_icon_is_an_embedded_256_px_png() {
        let bytes = Assets.load(APP_ICON).expect("load").expect("embedded");
        assert!(bytes.starts_with(b"\x89PNG\r\n\x1a\n"), "PNG signature");
        // IHDR: width and height, big-endian, at bytes 16..24.
        assert_eq!(&bytes[16..24], &[0, 0, 1, 0, 0, 0, 1, 0], "256 x 256");
    }
}

#[cfg(test)]
mod user_font_tests {
    use super::*;

    /// Issue #391: only .ttf/.otf/.ttc regular files are read, in name order; other files and a missing folder give
    /// nothing; links are never followed.
    #[test]
    fn the_fonts_folder_reads_only_font_files() {
        let dir = std::env::temp_dir().join(format!("myxterm-fonts-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(read_user_fonts(&dir).0.is_empty(), "missing folder");
        std::fs::create_dir_all(&dir).expect("dir");
        std::fs::write(dir.join("b.TTF"), b"bb").expect("w");
        std::fs::write(dir.join("a.otf"), b"a").expect("w");
        std::fs::write(dir.join("readme.txt"), b"x").expect("w");
        std::fs::create_dir(dir.join("sub.ttf")).expect("w");
        #[cfg(unix)]
        std::os::unix::fs::symlink(dir.join("a.otf"), dir.join("link.ttc")).expect("link");
        let (fonts, skipped) = read_user_fonts(&dir);
        let names: Vec<&str> = fonts.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, ["a.otf", "b.TTF"]);
        assert!(
            skipped.iter().any(|s| s.starts_with("sub.ttf")),
            "{skipped:?}"
        );
        #[cfg(unix)]
        assert!(
            skipped.iter().any(|s| s.starts_with("link.ttc")),
            "{skipped:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
