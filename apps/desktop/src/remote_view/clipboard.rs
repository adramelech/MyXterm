//! Clipboard rules both remote-desktop tabs follow (RDP_CLIPBOARD_R1, ADR-0014 point 16): which chords copy and
//! paste in the remote, when remote text may reach the local clipboard by itself, and how soon a PROD confirmation
//! must come. Each view keeps its own transport (RDP's channel asks, VNC's cut text pushes).

use myxterm_remote_display::input::Mods;
use std::time::Duration;

/// Remote text reaches the local clipboard only this soon after the user's last input in that pane
/// (RDP_CLIPBOARD_R1 Q1): a remote that copies on its own can't swap the clipboard behind the user's back.
pub const REMOTE_COPY_WINDOW: Duration = Duration::from_secs(3);

/// A second paste press confirming a multi-line paste into a PROD host must come this soon (RDP_CLIPBOARD_R1 B7).
pub const PROD_CONFIRM_WINDOW: Duration = Duration::from_secs(5);

/// What remote text may do on arrival.
#[derive(Debug, PartialEq, Eq)]
pub enum RemoteCopy {
    /// Straight to the OS clipboard.
    Write,
    /// Kept in the pane; "Copy remote text" in the strip puts it on the clipboard.
    Hold,
}

/// An encrypted route: written when the pane has the keyboard and was used within [`REMOTE_COPY_WINDOW`].
pub fn remote_copy(captured: bool, since_input: Option<Duration>) -> RemoteCopy {
    match since_input {
        Some(d) if captured && d <= REMOTE_COPY_WINDOW => RemoteCopy::Write,
        _ => RemoteCopy::Hold,
    }
}

/// Copy or cut in the remote (after [`super::capture::clipboard_chord`]): Ctrl+C, Ctrl+X, Ctrl+Insert.
pub fn is_copy(key: &str, m: Mods) -> bool {
    m.control && !m.alt && !m.platform && matches!(key, "c" | "x" | "insert")
}

/// Paste in the remote: Ctrl+V (after [`super::capture::clipboard_chord`]) or Shift+Insert.
pub fn is_paste(key: &str, m: Mods) -> bool {
    (key == "v" && m.control && !m.alt && !m.platform)
        || (key == "insert" && m.shift && !m.control && !m.alt && !m.platform)
}
