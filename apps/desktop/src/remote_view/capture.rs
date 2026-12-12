//! Keyboard capture: the release chord, the chords the OS keeps, and the local modifiers in the protocol crates'
//! terms. Each view keeps its own interceptor (RDP's carries clipboard policy that VNC does not have).

use gpui::Keystroke;
use myxterm_remote_display::input::Mods;

/// Releases a captured keyboard (shown in the strip). Not Ctrl+Alt+key (AltGr, UI_SPEC §6).
pub const RELEASE_CHORD: &str = crate::platform::key("⌘;", "Ctrl+Shift+Space");

pub fn is_release_chord(k: &Keystroke) -> bool {
    let m = &k.modifiers;
    if cfg!(target_os = "macos") {
        k.key == ";" && m.platform && !m.control && !m.alt
    } else {
        k.key == "space" && m.control && m.shift && !m.alt && !m.platform
    }
}

/// Chords the OS or the app keeps even while the keyboard is captured.
pub fn os_reserved(k: &Keystroke) -> bool {
    cfg!(target_os = "macos")
        && k.modifiers.platform
        && matches!(k.key.as_str(), "q" | "tab" | "h" | "m" | "`")
}

/// Tab or Shift+Tab with no other modifier (Ctrl+Tab and Cmd+Tab belong to the app and the OS).
pub fn plain_tab(m: &gpui::Modifiers) -> bool {
    !m.control && !m.alt && !m.platform
}

/// GPUI's modifiers as the protocol crates' [`Mods`].
pub fn mods(m: &gpui::Modifiers) -> Mods {
    Mods {
        control: m.control,
        alt: m.alt,
        shift: m.shift,
        platform: m.platform,
    }
}

/// macOS: ⌘C, ⌘X and ⌘V mean copy, cut and paste in the remote session too, so they go as Ctrl+key (as Microsoft's
/// Mac client does), not as Win+key (Win+V is Windows' clipboard history). Other ⌘ chords are unchanged.
pub fn clipboard_chord(key: &str, m: Mods, mac: bool) -> Mods {
    if mac && m.platform && !m.control && !m.alt && matches!(key, "c" | "x" | "v") {
        Mods {
            control: true,
            platform: false,
            ..m
        }
    } else {
        m
    }
}
