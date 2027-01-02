//! One terminal pane: identity strip + GPU-painted grid + input, selection, scrollback and the paste guard.

use crate::auth_card::{AuthEvent, AuthPane, TypeAheadFate};
use crate::connect::SshTarget;
use crate::enter_rule;
use crate::keys::{self, Mods};
use crate::reconnect::{Ask, Link, Phase, Press, Request};
use crate::theme::{self, c, color, lit, size};
use crate::{
    ClearScrollback, Copy, CopyCommandAndOutput, CopyLastOutput, CopyMode, CopyWithTimes,
    DismissPaneNotes, Find, FocusLinks, NextPrompt, Paste, PickText, PrevPrompt, ScrollLeft,
    ScrollRight, SendBreak, SendRootPassword, SendSavedPassword, ShowPaneIdentity, StartXQuartz,
    SuggestCommand, ToggleLineTimes, ToggleQuietWatch, ToggleWatchOnly, ZoomIn, ZoomOut, ZoomReset,
};
use find_bar::{FindBar, FindBarEvent};
use futures::StreamExt;
use gpui::{
    App, Bounds, ClipboardItem, Context, ElementInputHandler, Entity, EntityInputHandler,
    EventEmitter, FocusHandle, Focusable, FontStyle, FontWeight, KeyDownEvent, Modifiers,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point, ScrollDelta,
    ScrollEvent, SharedString, Subscription, Task, TextAlign, TextRun, UTF16Selection,
    UnderlineStyle, Window, canvas, div, fill, point, prelude::*, px, size as gsize,
};
use myxterm_sshterm::{Note, NoteAction, NoteLevel};
use myxterm_terminal::alerts::{Alert, QUIET_AFTER, Quiet};
use myxterm_terminal::mouse::{self, MouseMode};
use myxterm_terminal::{
    CellSide, Command, LinkAction, LinkHit, Notice, NoticeInbox, NoticeSet, Palette, SelectKind,
    Session, Size, Snapshot, StreamSpec, Why,
};
use unicode_width::UnicodeWidthChar;

#[path = "compose.rs"]
mod compose;
#[path = "paste_kept.rs"]
mod paste_kept;
pub(crate) use paste_kept::Kept;
#[path = "long_lines.rs"]
pub(crate) mod long_lines;
#[path = "pane_bell.rs"]
mod pane_bell;
pub(crate) use pane_bell::REST as BELL_REST;
#[path = "copy_view.rs"]
mod copy_view;
#[path = "pane_title.rs"]
mod pane_title;
#[path = "tmux_pane.rs"]
mod tmux_pane;
pub(crate) use tmux_pane::SignIn as TmuxSignIn;
#[path = "watch_only.rs"]
mod watch_only;
#[path = "watch_words.rs"]
pub(crate) mod watch_words;
pub(crate) use watch_only::TAG as LOCKED_TAG;

#[path = "agent_use_card.rs"]
mod agent_use_card;
#[path = "find_bar.rs"]
mod find_bar;
#[path = "focus_report.rs"]
mod focus_report;
#[path = "mosh_late.rs"]
mod mosh_late;
#[path = "pane_record.rs"]
mod pane_record;
pub(crate) use pane_record::RecordTo;
#[path = "paste_upload.rs"]
mod paste_upload;
#[path = "replay_view.rs"]
pub(crate) mod replay_view;
#[path = "root_password.rs"]
pub(crate) mod root_password;
#[path = "slow_paste.rs"]
mod slow_paste;
#[path = "suggest_view.rs"]
pub(crate) mod suggest_view;
#[path = "x_offer.rs"]
mod x_offer;
#[path = "zmodem_card.rs"]
mod zmodem_card;

/// Inner padding of the terminal pane in logical px (VISUAL_POLISH_R1 §4.5), before device-pixel snapping.
const PAD_X: f32 = 8.0;
const PAD_Y: f32 = 6.0;

/// Rounds a logical length to whole device pixels, so the grid origin and rows land on the pixel grid at any scale
/// factor (1.0, 1.25, 1.5, 2.0 …), not only on Retina.
fn snap(v: f32, scale: f32) -> f32 {
    let scale = if scale > 0.0 { scale } else { 1.0 };
    (v * scale).round() / scale
}

/// The row height for `font_size`: the usual 1.2 lines, or the face's own ascent + descent when that is taller, rounded
/// up to whole logical px and snapped to device pixels.
fn line_height(font_size: f32, glyph_h: f32, scale: f32) -> f32 {
    let usual = (font_size * size::LINE_HEIGHT).round();
    let need = if glyph_h.is_finite() {
        glyph_h.ceil()
    } else {
        0.0
    };
    snap(usual.max(need), scale)
}

/// A cell's width on whole device pixels (issue #277): the font's advance (7.8 px for JetBrains Mono at 13 px)
/// rounded to the nearest device pixel, at least one. Every glyph is drawn at a multiple of it from a device-aligned
/// origin ([`aligned_pad`]), so no glyph lands between pixels and every copy of a letter is rasterized alike.
fn cell_width(advance: f32, scale: f32) -> f32 {
    let scale = if scale > 0.0 { scale } else { 1.0 };
    let advance = if advance.is_finite() && advance > 0.0 {
        advance
    } else {
        8.0
    };
    (advance * scale).round().max(1.0) / scale
}

/// The padding that puts the grid's first cell at `origin + pad` on a device pixel (issue #277): `pad`, or up to one
/// device pixel more. Layout positions are whole logical px, which fall between device pixels at 125 % or 150 %.
fn aligned_pad(origin: f32, pad: f32, scale: f32) -> f32 {
    let scale = if scale > 0.0 { scale } else { 1.0 };
    // The tolerance keeps an edge that is already on a pixel (up to float error) where it is.
    ((origin + pad) * scale - 1e-3).ceil() / scale - origin
}

/// Ctrl + wheel zooms the pane under the pointer (issue #278), on every platform: ⌘ + wheel is not used on macOS,
/// where pinch stays the system's. Any other modifier with it leaves the wheel as it was (Shift: scrollback).
fn wheel_zooms(m: &Modifiers) -> bool {
    m.control && !m.alt && !m.shift && !m.platform && !m.function
}

/// Lines GPUI reports for one wheel notch: Windows multiplies by "lines to scroll" (3 by default; another setting
/// changes the notches per step), GPUI's Linux backends by 3. `None`: macOS hands over AppKit's accelerated line
/// delta (a slow notch can be a tenth of a line, a fast one several), so each line event there is one step.
const WHEEL_LINES_PER_NOTCH: Option<f32> = if cfg!(target_os = "macos") {
    None
} else {
    Some(3.0)
};
/// Trackpad (pixel) scrolling per zoom step.
const ZOOM_PX_PER_STEP: f32 = 48.0;

/// The zoom steps one wheel event is worth, at most one either way: a mouse notch is a step, a high-resolution wheel
/// or a trackpad adds its parts up ([`take_zoom_steps`]). Positive is away from the user: larger text.
fn wheel_zoom_steps(delta: &ScrollDelta, lines_per_notch: Option<f32>) -> f32 {
    let steps = match (delta, lines_per_notch) {
        (ScrollDelta::Lines(l), Some(per)) => l.y / per.max(1.0),
        (ScrollDelta::Lines(l), None) if l.y != 0.0 => l.y.signum(),
        (ScrollDelta::Lines(_), None) => 0.0,
        (ScrollDelta::Pixels(p), _) => f32::from(p.y) / ZOOM_PX_PER_STEP,
    };
    if steps.is_finite() {
        steps.clamp(-1.0, 1.0)
    } else {
        0.0
    }
}

/// Adds `steps` to the pane's zoom accumulator and returns the whole steps to take now (-1, 0 or 1). Turning the
/// other way starts over, so a leftover fraction never swallows the first notch back.
fn take_zoom_steps(acc: &mut f32, steps: f32) -> f32 {
    if steps == 0.0 {
        return 0.0;
    }
    if *acc != 0.0 && acc.signum() != steps.signum() {
        *acc = 0.0;
    }
    *acc += steps;
    // A hair of tolerance: three thirds of a notch are one notch, not 0.99999994.
    let whole = (*acc + acc.signum() * 1e-4).trunc();
    *acc -= whole;
    if acc.abs() < 1e-3 {
        *acc = 0.0;
    }
    whole
}

/// A pane's zoom after `delta` (0 = back to the base size), so that base + zoom stays in the terminal range.
fn zoomed(base: f32, zoom: f32, delta: f32) -> f32 {
    if delta == 0.0 {
        return 0.0;
    }
    crate::theme::TerminalLook::clamp_size(base + zoom + delta) - base
}

/// How long a font or base-size change from Settings holds the grid before panes resize (trailing; review M3).
const METRICS_HOLD: std::time::Duration = std::time::Duration::from_millis(150);

/// Selection autoscroll (issue #275, BUG-131): while a selection drag is above or below the grid, the view scrolls one
/// step per tick, so a selection can reach into the scrollback and past one screen. The timer runs only then.
const AUTOSCROLL_TICK: std::time::Duration = std::time::Duration::from_millis(50);
/// The largest autoscroll step, in lines (300 lines a second at [`AUTOSCROLL_TICK`]).
const AUTOSCROLL_MAX_LINES: i32 = 15;

/// The autoscroll step for a selection drag at `y` px below the grid's top edge, with the grid `grid_h` px tall and
/// rows `cell_h` px tall: 0 over the grid, else lines to scroll (positive = up into the scrollback, as
/// [`myxterm_terminal::Session::scroll`]). One line just past the edge, one more for every two rows farther, at most
/// [`AUTOSCROLL_MAX_LINES`].
fn autoscroll_lines(y: f32, grid_h: f32, cell_h: f32) -> i32 {
    let past = if y < 0.0 {
        -y
    } else if y > grid_h {
        y - grid_h
    } else {
        return 0;
    };
    if !past.is_finite() || !cell_h.is_finite() || cell_h <= 0.0 {
        return 0;
    }
    let extra = (past / (2.0 * cell_h)).min(AUTOSCROLL_MAX_LINES as f32) as i32;
    let n = (1 + extra).min(AUTOSCROLL_MAX_LINES);
    if y < 0.0 { n } else { -n }
}

/// Padding (x, y) in logical px, snapped to device pixels.
fn padding(scale: f32) -> (f32, f32) {
    (snap(PAD_X, scale), snap(PAD_Y, scale))
}

/// Terminal grid that fits a pane of `width` × `height` logical px with cells of `cell_w` × `line_h`, inside the
/// padding. Overlays (find bar, paste guard) are not inputs: they never change cols or rows.
fn grid_dims(width: f32, height: f32, cell_w: f32, line_h: f32, scale: f32) -> (u16, u16) {
    let (px_, py) = padding(scale);
    let w = (width - 2.0 * px_).max(0.0);
    let h = (height - 2.0 * py).max(0.0);
    // A hair of tolerance so 2 × 8 + 80 × 7.8 = 640 doesn't lose a column to float error.
    let cols = ((w / cell_w.max(1.0)) + 1e-3).floor().clamp(2.0, 1000.0) as u16;
    let rows = ((h / line_h.max(1.0)) + 1e-3).floor().clamp(1.0, 500.0) as u16;
    (cols, rows)
}

/// Overlay scrollbar (issue #175): drawn over the grid's right edge, never in a gutter, so it never changes the
/// terminal's columns or rows. Shown on the primary screen with scrollback, while the view is scrolled back, for
/// [`SB_LINGER`] after a scroll, and while the pointer is near it or drags it.
const SB_WIDTH: f32 = 6.0;
/// The thumb's width while the pointer is over the bar or drags it.
const SB_WIDTH_HOVER: f32 = 10.0;
/// Gap between the thumb and the pane's right edge, and at the track's ends.
const SB_INSET: f32 = 2.0;
/// The strip at the right edge where the pointer counts as "near" (shows the bar, takes clicks and drags).
const SB_HIT: f32 = 14.0;
const SB_MIN_THUMB: f32 = 24.0;
/// How long the bar stays after the last scroll or after the pointer leaves it.
const SB_LINGER: std::time::Duration = std::time::Duration::from_millis(1000);
/// Most lines one wheel event sends to the program (as reports or cursor keys): a fling is not a flood.
const WHEEL_MAX_LINES: usize = 50;

#[derive(Default)]
struct Scrollbar {
    /// Shown until then (after a scroll, or after the pointer left the bar).
    until: Option<std::time::Instant>,
    /// The one-shot hide timer: it sleeps until `until`, hides the bar and ends (no repeating timer).
    timer: Option<Task<()>>,
    /// The pointer is in the bar's strip at the right edge.
    hover: bool,
    /// Dragging the thumb: where on the thumb (px from its top) it was grabbed.
    drag: Option<f32>,
}

/// Whether the overlay scrollbar is drawn.
fn scrollbar_shown(alt_screen: bool, history: usize, offset: usize, sb: &Scrollbar) -> bool {
    !alt_screen
        && history > 0
        && (offset > 0 || sb.until.is_some() || sb.hover || sb.drag.is_some())
}

/// The thumb in a track `track` px tall: (top, height) in px from the track's top. Its height is the visible share
/// of all rows (at least `min`, at most the track); at offset 0 (live) it sits at the bottom, at `history` at the
/// top. `None` without scrollback.
fn thumb_geometry(
    history: usize,
    rows: u16,
    offset: usize,
    track: f32,
    min: f32,
) -> Option<(f32, f32)> {
    if history == 0 || track <= 0.0 {
        return None;
    }
    let rows = f32::from(rows.max(1));
    let total = history as f32 + rows;
    let h = (track * rows / total).max(min).min(track);
    let offset = offset.min(history) as f32;
    let top = (track - h) * (1.0 - offset / history as f32);
    Some((top, h))
}

/// The scrollback offset that puts the thumb's top at `top` px (clamped to the track): the inverse of
/// [`thumb_geometry`] for a drag.
fn offset_for_thumb_top(history: usize, top: f32, track: f32, thumb_h: f32) -> usize {
    let travel = track - thumb_h;
    if history == 0 || travel <= 0.0 {
        return 0;
    }
    let frac = (top / travel).clamp(0.0, 1.0);
    ((1.0 - frac) * history as f32).round() as usize
}

/// "Shift+arrow keys switch tabs and scroll", app-wide, off by default.
static SHIFT_ARROWS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub(crate) fn set_shift_arrows(on: bool) {
    SHIFT_ARROWS.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// Shift+PgUp / Shift+PgDn (issue #175), and Shift+Up / Shift+Down by a line if that is chosen (SESS-126): how many
/// lines to scroll the view (positive = back into history), or `None`
/// when the key is not one of them and goes on as usual. Only on the primary screen: on the alternate screen (vim,
/// less, htop) the keys go to the program. Shift+Home / Shift+End are left alone (PSReadLine selects with them).
fn scroll_key(key: &str, mods: Mods, platform: bool, alt_screen: bool, rows: u16) -> Option<i32> {
    if alt_screen || !mods.shift || mods.ctrl || mods.alt || platform {
        return None;
    }
    let page = i32::from(rows.max(1));
    match key {
        "pageup" => Some(page),
        "pagedown" => Some(-page),
        "up" | "down" if SHIFT_ARROWS.load(std::sync::atomic::Ordering::Relaxed) => {
            Some(if key == "up" { 1 } else { -1 })
        }
        _ => None,
    }
}

/// Clipboard chords on Windows/Linux (plain Ctrl+letter belongs to the shell there): Ctrl+Shift+C / Ctrl+Insert copy,
/// Ctrl+Shift+V / Shift+Insert paste. On macOS ⌘C/⌘V are key bindings and this returns `None`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ClipChord {
    Copy,
    Paste,
}

/// Alt+F4 on Windows is the system's (BUG-244): left alone it becomes a close request, with the question about live
/// sessions. Handled here it went to the program as `ESC [1;3S`. Elsewhere the window manager takes the key first, and one
/// that has no use for it leaves it to the program.
fn closes_the_window(k: &gpui::Keystroke, windows: bool) -> bool {
    let m = &k.modifiers;
    windows && k.key == "f4" && m.alt && !m.control && !m.shift && !m.platform
}

fn clip_chord(key: &str, ctrl: bool, shift: bool, alt: bool, mac: bool) -> Option<ClipChord> {
    if mac || alt {
        return None;
    }
    match (key.to_ascii_lowercase().as_str(), ctrl, shift) {
        ("c", true, true) | ("insert", true, false) => Some(ClipChord::Copy),
        ("v", true, true) | ("insert", false, true) => Some(ClipChord::Paste),
        _ => None,
    }
}

/// Who a tab is connected to. One per tab, never moved in bulk: an unboxed SSH target costs nothing worth an indirection
/// in every match.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone)]
pub enum Identity {
    Local {
        shell: String,
    },
    Ssh(SshTarget),
    /// A serial console: the port, its line settings ("9600 8N1"; for the port of a virtual machine, that it is one)
    /// and the BREAK length.
    Serial {
        port: String,
        settings: String,
        break_len: std::time::Duration,
    },
    /// Telnet. Always cleartext ([`myxterm_telnet::CLEARTEXT`]); the strip says so in the warning colour.
    Telnet {
        host: String,
        port: u16,
        /// Carried by this SSH session as far as its server (TUN-101).
        via: Option<Box<crate::telnet_via::Through>>,
    },
    /// rlogin, or one command over rsh (PROTO-101). Always cleartext, as Telnet.
    Rlogin(Box<crate::rlogin::Plan>),
    /// Mosh: `user@host[:port]` and how it runs, reused by splits.
    Mosh {
        label: String,
        run: crate::mosh_tab::MoshRun,
    },
    /// A container of a pod, or its log, through this computer's own `kubectl` (CONT-001).
    Pod {
        place: Box<myxterm_containers::Place>,
    },
}

impl Identity {
    /// The tab title before the remote sets one.
    pub fn default_title(&self) -> String {
        match self {
            Identity::Local { shell } => shell.clone(),
            Identity::Ssh(t) => t.place(),
            Identity::Serial { port, .. } => {
                port.rsplit(['/', '\\']).next().unwrap_or(port).to_string()
            }
            Identity::Telnet { host, port, .. } => format!("telnet {host}:{port}"),
            Identity::Rlogin(p) => match &p.command {
                Some(c) => format!("rsh {}: {c}", p.host),
                None => format!("rlogin {}", p.host),
            },
            Identity::Mosh { label, .. } => label.clone(),
            Identity::Pod { place } => crate::connect::container_words(place),
        }
    }

    /// The container the pane is in, or whose log it shows (PROTO-104).
    pub fn container(&self) -> Option<&myxterm_containers::Place> {
        match self {
            Identity::Ssh(t) => t.container.as_deref(),
            Identity::Pod { place } => Some(place),
            _ => None,
        }
    }

    /// Mosh by the built-in client (PROTO-112).
    pub fn is_built_in_mosh(&self) -> bool {
        use crate::mosh_tab::MoshRun;
        matches!(
            self,
            Identity::Mosh {
                run: MoshRun::BuiltIn(_),
                ..
            }
        )
    }

    /// Serial, telnet, built-in-engine SSH or built-in Mosh: no process on a PTY.
    pub fn is_stream(&self) -> bool {
        match self {
            Identity::Serial { .. } | Identity::Telnet { .. } | Identity::Rlogin(_) => true,
            Identity::Ssh(t) => t.is_builtin(),
            Identity::Mosh { .. } => self.is_built_in_mosh(),
            _ => false,
        }
    }
}

/// Telnet and serial consoles: the saved session's credential, sent only when the user presses "Send saved password"
/// (VAULT_R1 §5). Never sent by itself on a matched prompt: the remote's text is untrusted and the channel has no
/// server authentication, so whoever controls the wire or the device could print "Password:" to collect it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedPassword {
    pub id: String,
    pub label: String,
    /// The scope host the vault checks: the Telnet host, or `serial:` + the serial port's device name
    /// ("serial:ttyUSB0", "serial:COM3"). The port of a virtual machine (SER-101) is named by its whole path: anybody
    /// can make a socket called `ttyUSB0` somewhere.
    pub host: String,
    pub still: myxterm_sshterm::broker::Still,
}

/// The scope host of a Telnet or serial session's saved password (see [`SavedPassword::host`]).
pub fn saved_password_host(e: &myxterm_sessions::Entry) -> Option<String> {
    let h = match e.kind {
        myxterm_sessions::Kind::Telnet => e.host.trim().to_string(),
        // A namespace of its own, so a serial credential can never match a host name.
        myxterm_sessions::Kind::Serial => {
            let port = e.serial.port.trim();
            if myxterm_serial::is_virtual(port) {
                return Some(format!("serial:{port}"));
            }
            format!("serial:{}", port.rsplit(['/', '\\']).next().unwrap_or(port))
        }
        // Only Telnet and serial send a saved password into the terminal (a web session never: review M6).
        myxterm_sessions::Kind::Ssh
        | myxterm_sessions::Kind::Local
        | myxterm_sessions::Kind::Rdp
        | myxterm_sessions::Kind::Vnc
        | myxterm_sessions::Kind::Mosh
        | myxterm_sessions::Kind::Web
        | myxterm_sessions::Kind::Ftp
        | myxterm_sessions::Kind::S3
        // Never: whoever is on the way could ask for it.
        | myxterm_sessions::Kind::Rlogin => return None,
    };
    (!h.is_empty()).then_some(h)
}

/// Whether a Telnet or serial pane is connected to the device its saved session names now. The session may have been
/// edited since the pane was opened: its login is then for another device (GHSA-46cm-f6wh-mw2h).
pub fn is_device_of(identity: &Identity, e: &myxterm_sessions::Entry) -> bool {
    match identity {
        Identity::Telnet { host, port, via } => {
            // The same address through another server is another device. Where that server's own session leads:
            // `Workspace::saved_password_for`.
            let same_way = match (via, e.desktop.tunnel_via.as_deref()) {
                (None, None) => true,
                (Some(v), Some(id)) => v.is_session(id),
                _ => false,
            };
            same_way
                && e.kind == myxterm_sessions::Kind::Telnet
                && host.trim().eq_ignore_ascii_case(e.host.trim())
                && *port == e.port.unwrap_or(myxterm_sessions::TELNET_PORT)
        }
        Identity::Serial { port, .. } => {
            e.kind == myxterm_sessions::Kind::Serial
                && *port == myxterm_serial::preferred_path(e.serial.port.trim())
        }
        Identity::Local { .. }
        | Identity::Ssh(_)
        | Identity::Mosh { .. }
        | Identity::Rlogin(_)
        | Identity::Pod { .. } => false,
    }
}

/// Whether `scope` (a [`SavedPassword::host`]) names the device this pane is connected to: the last check before the
/// vault is asked, from the pane's own identity.
pub(crate) fn is_scope_of(identity: &Identity, scope: &str) -> bool {
    match identity {
        Identity::Telnet { host, .. } => host.trim().eq_ignore_ascii_case(scope),
        Identity::Serial { port, .. } if myxterm_serial::is_virtual(port) => {
            scope.strip_prefix("serial:") == Some(port.as_str())
        }
        Identity::Serial { port, .. } => scope.strip_prefix("serial:").is_some_and(|name| {
            // The scope has the name as saved, the pane the path it opened (macOS: `tty.X` is opened as `cu.X`).
            let (dir, open) = port.split_at(port.rfind(['/', '\\']).map_or(0, |i| i + 1));
            !name.is_empty()
                && (name == open
                    || myxterm_serial::preferred_path(&format!("{dir}{name}")) == *port)
        }),
        Identity::Local { .. }
        | Identity::Ssh(_)
        | Identity::Mosh { .. }
        | Identity::Rlogin(_)
        | Identity::Pod { .. } => false,
    }
}

pub enum TerminalEvent {
    TitleChanged,
    /// "Open Credentials" on a sign-in card: the program of a password manager has to be looked at there.
    OpenCredentials,
    Exited,
    CloseRequested,
    /// User input in a pane that is a multi-input member: the workspace forwards it to the other members.
    Input(Vec<u8>),
    /// A confirmed paste in a multi-input member; each receiver applies its own bracketed-paste mode.
    Pasted {
        text: String,
        /// It came from a mouse button: a PROD or ADMIN receiver shows it first, whatever is in it (issue #467).
        mouse: bool,
    },
    /// The user stopped a slow paste that the other members of the group run too.
    PasteStopped,
    /// A file was pasted here: the pane's file connection is needed ([`TerminalView::upload_connection`]).
    FilesWanted,
    /// The shell reported a new working directory (OSC 7); read it with [`TerminalView::cwd`].
    CwdChanged,
    /// The user pressed Enter in this pane (the Files panel asks where the terminal is now, for shells without OSC 7).
    Submitted,
    /// A sign-in card started or stopped waiting (tab badge), or the connection came up (identity strip).
    Attention,
    /// The sign-in card was clicked: its pane is the one the user is at.
    Pressed,
    /// Output arrived while the workspace watches this pane (its tab is in the background, issue #322). Sent once:
    /// the pane stops watching until the workspace arms it again ([`TerminalView::set_output_watch`]).
    Output,
    /// A long command ended, a program sent a message or rang the bell, or the pane went quiet (TERM-145).
    Alert(myxterm_terminal::alerts::Alert),
    /// Reconnect pressed on the reconnect bar (SSH-012): re-open the bound session into this pane, then call
    /// [`TerminalView::restart`] or [`TerminalView::reconnect_failed`].
    ReconnectRequested(Request),
    /// Automatic reconnect (issue #327): the try with this token came up (signed in, shell open). Input is held.
    AutoUp(u64),
    /// The user stopped automatic reconnect in this pane (Stop, Esc), or acknowledged a pane that came back.
    AutoChanged,
    /// Enter in a pane that came back by itself: a person is at it again.
    TakenBack,
    /// "Reconnect" on a note of a live pane: end this connection and make it again, as its menu and bar would.
    ReconnectLive,
    /// "Open files" on the note that the account has no terminal (BUG-313): its files, on a connection of their own.
    OpenFiles,
    /// "Duplicate as new tab" on the reconnect bar.
    DuplicateRequested,
    /// "Edit session…" on the failure card.
    EditSession,
    /// "Details" on the failure card or the reconnect bar: the steps of this pane's attempts (SSH-002).
    ConnectionDetails,
    /// Issue #391: the pane's context menu, at this window position: a right click the setting gives no paste and no
    /// program took, Ctrl+right-click (Cmd on macOS) always, or the Menu key (`keyboard`: the first row is ready).
    ContextMenu {
        at: gpui::Point<Pixels>,
        keyboard: bool,
    },
    /// Something to tell the user about this pane's session log (a failure is a lasting warning, TERM-014).
    Log(crate::session_log::Tell),
    /// "Remember this password" stored a password as `credential` (in the OS store already): point saved session
    /// `session` at it (one write of the sessions file, which never holds a secret).
    AssignCredential {
        session: String,
        /// Where that session led when the password was asked for ([`crate::place::of`]).
        made_for: String,
        credential: String,
        label: String,
    },
    /// The root password of saved session `session` is about to be sent (`unsure`), or has worked (AUTO-107).
    RootPasswordSent {
        session: String,
        credential: String,
        unsure: bool,
    },
    /// A pane action from the identity strip (APP_REVIEW_R1 #5), acting on this pane.
    Pane(PaneAction),
    /// A press on the pane's multi-input control (a click, or Enter / Space while it has the keyboard): include or
    /// exclude this pane, two presses for a PROD or ADMIN one (the workspace decides).
    MultiInputPress(crate::multi_input::Press),
    /// TERM-107: Cmd/Ctrl-click on a host address in the output. The text comes from the remote side: it may be put into
    /// the connection box, never connected to.
    ConnectTo(String),
    /// The user chose Telnet, the web page or ping for an address on its card (TERM-151).
    OpenAddress(
        myxterm_terminal::address::Address,
        myxterm_terminal::address::How,
    ),
    /// TERM-125: the user ran this command line here (echo-checked; see `cmd_history`). The workspace records it.
    /// `here`: the host it belongs to, when that is sure (TERM-147).
    Command {
        text: String,
        here: Option<std::sync::Arc<str>>,
    },
}

/// The identity strip's pane buttons (APP_REVIEW_R1 #5). The workspace runs them through the same split and close
/// paths as the shortcuts, so a live pane still gets the close sheet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PaneAction {
    SplitRight,
    SplitDown,
    Close,
}

/// How [`TerminalView::restart`] starts the pane's next session.
pub enum Launch {
    Pty(Command),
    Stream(StreamSpec),
    /// Built-in-engine SSH: a new connection with its own broker queue (the sign-in runs again in the pane).
    Engine {
        spec: StreamSpec,
        requests: tokio::sync::mpsc::Receiver<myxterm_sshterm::Request>,
        prod: bool,
    },
    /// Mosh by the built-in client (PROTO-112): a new sign-in, a new server.
    Mosh(Box<crate::mosh_tab::Start>),
    /// System OpenSSH with the in-pane password card (VAULT-101): `cmd` already carries the askpass variables.
    #[cfg(unix)]
    SystemSsh {
        cmd: Command,
        plan: Box<crate::ssh_tab::SystemPlan>,
    },
}

pub struct TerminalView {
    /// Takes the session's notices. Before `session`, so it goes first: the closing session's last notice comes from its own
    /// thread and would wake a task that nobody needs any more.
    _io: Task<()>,
    session: Session,
    /// TERM-113: this terminal shows a pane of a tmux session.
    tmux: Option<tmux_pane::Seat>,
    /// PROTO-112: the built-in Mosh client runs here.
    pub(crate) mosh: Option<crate::mosh_tab::Seat>,
    focus: FocusHandle,
    /// When you last typed in this pane (not input mirrored from another pane): a remote program's clipboard write
    /// (OSC 52) is applied only right after (TERM-020).
    typed_at: Option<std::time::Instant>,
    /// When the user left the session: Ctrl+D, `exit` or `logout`. Any key or paste after that takes it back.
    left_at: Option<std::time::Instant>,
    /// The note on the strip says why the pane is still there ([`Self::stays_open`]).
    stays: bool,
    palette: Palette,
    /// What `palette` was built from (TERM-126, #330): rebuilt only when one of these changes. `None` before the
    /// first frame.
    palette_key: Option<PaletteKey>,
    /// `palette` without the environment tint (issue #330): what "Save output" writes (review A-S12).
    palette_plain: Palette,
    /// The highlight colour of each role for `palette`, resolved with it (review A-M9: kept with the palette, so
    /// panes tinted differently never re-resolve per frame).
    roles: myxterm_highlight::RoleColours,
    /// Issues #330, #442: the bound session's own tint and cursor colour.
    colours: crate::env_tint::SessionColours,
    /// Bumped whenever an input of the tint changes (environment, identity, `colours`): part of the palette key.
    tint_inputs: u32,
    /// The wash in effect, in percent (0: none).
    tint_pct: u32,
    /// The pane shows the scheme's own background and isn't production's: a background image may be behind it
    /// (APP-123).
    plain_ground: bool,
    identity: Identity,
    title: String,
    /// TERM-125: the line being typed, followed for the command history.
    line_buf: crate::cmd_history::LineBuffer,
    /// Command suggestions (TERM-147).
    sg: suggest_view::State,
    exited: bool,
    /// The size this pane draws at: Settings → Terminal's base size plus this pane's own `zoom`, clamped (TERM-103).
    font_size: f32,
    /// This pane's zoom, in points over or under the base size; ⌘0 / Ctrl+0 sets it back to 0.
    zoom: f32,
    /// A local shell's own history file ([`Self::history`]).
    history: Option<std::rc::Rc<str>>,
    /// Line times are shown in this pane (TERM-123); kept over a reconnect.
    line_times: bool,
    /// Long lines without wrapping (TERM-146): this pane's own switch, `None` as in Settings. Kept over a reconnect.
    long_lines: Option<bool>,
    /// The saved session's own terminal options.
    options: myxterm_sessions::terminal::TerminalOptions,
    /// TERM-109.
    /// A paste that is being sent slowly (TERM-104).
    slow: Option<slow_paste::SlowPaste>,
    bell: pane_bell::Bell,
    /// TERM-110: the next title is looked at when this is over.
    title_rest: Option<Task<()>>,
    /// SAFE-002.
    watch: watch_only::Watch,
    copying: copy_view::Copying,
    /// The bar for moving sideways then.
    side: long_lines::SideBar,
    /// "Tell me when it goes quiet": runs only from the first output after arming to the silence or the cancel.
    quiet_timer: Option<Task<()>>,
    /// Whether output in this pane is announced to the workspace (issue #322: the tab's "new output" mark).
    output_watch: OutputWatch,
    /// Output was taken while arming the watch (it re-arms the notice) and not drawn yet: the next frame treats it
    /// as changed, so the links under the pointer are re-read.
    damage_carry: bool,
    /// The font this pane draws with and the [`crate::theme::TerminalLook`] generation it came from.
    font: gpui::Font,
    look_generation: Option<u32>,
    /// A font or base-size change from Settings holds the grid for a moment (review M3): a run of stepper clicks
    /// resizes every program once, not once per click. Dropping the task cancels the release.
    metrics_hold: Option<Task<()>>,
    cell: (Pixels, Pixels),
    bounds: Option<Bounds<Pixels>>,
    scroll_acc: f32,
    /// Ctrl + wheel parts of a zoom step not taken yet (issue #278).
    zoom_acc: f32,
    selecting: bool,
    /// Where the pointer was at the last move of the selection drag (window px), for autoscroll ticks.
    sel_pointer: Option<Point<Pixels>>,
    /// The selection autoscroll timer (issue #275): runs only while a selection drag is past the grid's top or
    /// bottom edge; dropped on the release, on blur and when the window goes to the background.
    autoscroll: Option<Task<()>>,
    /// The button whose press went to the program as a mouse report (TERM-102): its motion and release go there too.
    mouse_held: Option<mouse::Button>,
    /// The cell of the last reported mouse event: motion is reported only when the pointer reaches another cell.
    mouse_cell: Option<(u16, u16)>,
    /// The button of a press that only moved focus into a PROD pane (F4 decision, BUG-101): its drag and release
    /// are swallowed too.
    mouse_swallowed: Option<mouse::Button>,
    /// Blur and window-deactivation hooks that end a held press (registered at the first render, which has a window).
    mouse_subs: Vec<Subscription>,
    /// Whether this pane had the keyboard when its focus was last looked at (`focus_report.rs`).
    focus_told: bool,
    /// Where the link plate was drawn this frame: the pointer over it is not over the grid (no report).
    plate_bounds: std::rc::Rc<std::cell::Cell<Option<Bounds<Pixels>>>>,
    pending_paste: Option<PendingPaste>,
    /// What the server may do with the SSH agent, and its question (SSH-017).
    agent: agent_use_card::PaneAgent,
    /// The text of the compose box closed without sending (AUTO-102). In memory only.
    compose_draft: Vec<String>,
    /// A short note in the identity strip: the last Send BREAK on a serial tab, prompt navigation, copy output.
    break_note: Option<StripNote>,
    /// The line at the prompt began with a paste for this pane only (AUTO-001). Also kept outside a multi-input group: it
    /// may join one before the line is run.
    alone_line: bool,
    /// The next paste is a line that Enter comes behind (AUTO-001).
    enter_next: Option<Run>,
    /// The prompt behind which the user began to type last, and whether that is where the shell marks its prompts.
    prompt: Option<String>,
    at_mark: bool,
    /// [`Session::outputs`] when something was typed or pasted last.
    asked: Option<u64>,
    /// [`Session::outputs`] of the last frame, and when it was drawn with them first.
    drawn_outputs: (u64, std::time::Instant),
    /// A changed host key was replaced from this pane's card at this time (HH:MM), and whether the connection made
    /// after it is up: the strip says so for that connection (HOST_KEY_REPLACE_R1 S1).
    key_replaced: Option<(String, bool)>,
    /// The pane is a saved session (its failure card offers "Edit session…").
    saved: bool,
    /// System OpenSSH ended by refusing a changed host key: the bar says where that is handled (openssh_changed.rs).
    openssh_changed: bool,
    /// The OSC 8 link under the pointer (TERM-008): underlined; its real target is shown in the link status line.
    hover_link: Option<LinkHit>,
    /// A link waiting for the user's decision (confirm / copy first / refused), shown as a card.
    link_card: Option<LinkCard>,
    /// Keyboard access to the links on screen: the list and the focused one (TERM-008 acceptance 1).
    link_focus: Option<(Vec<LinkHit>, usize)>,
    /// The cell the pointer is on, so the hovered link is re-read when output changes it (R2 N2).
    hover_cell: Option<(u16, u16)>,
    /// When a link card or link focus appeared: Enter does nothing for a moment, so a key press meant for something
    /// else (or a held key) can't confirm it (R2 N3).
    link_armed_at: Option<std::time::Instant>,
    /// One-shot timer flushing an open synchronized update (DEC 2026) on a local PTY (OSC8_OSC133_R1 M4).
    sync_timer: Option<Task<()>>,
    /// The overlay scrollbar's state (issue #175).
    sb: Scrollbar,
    /// IME pre-edit text (e.g. Japanese/Chinese composition), drawn at the cursor until committed.
    marked: Option<String>,
    /// Cursor cell from the last frame, for placing the IME candidate window.
    last_cursor: Option<(u16, u16)>,
    /// Per painted frame: the grid size of the screen drawn and the session's grid size then (tests only).
    #[cfg(test)]
    drawn_frames: Vec<((u16, u16), (u16, u16))>,
    /// Multi-input: this pane is a member of its tab's group (pushed by the workspace whenever the tab's multi-input
    /// or the pane's membership changes). Typed bytes and pastes are reported for the other members only while it is
    /// set and the pane can take input ([`Self::can_take_input`], asked at each keystroke).
    member: bool,
    /// When the window last came to the front, until a paste button is pressed: that press may be the one that raised
    /// it, whichever of the two the system reports first (issue #467, review M3).
    raised_at: Option<std::time::Instant>,
    /// When a right click last copied the selection ("Right: copy or paste").
    right_copied_at: Option<std::time::Instant>,
    /// Multi-input: this pane's own control in its identity strip (pushed by the workspace; `None` while the tab's
    /// multi-input is off), its keyboard focus and where it was last drawn (the workspace asks both, so a press on
    /// it is never taken for "another press" that clears a two-step include).
    mi: Option<crate::multi_input::Shown>,
    mi_focus: FocusHandle,
    mi_hitbox: std::rc::Rc<std::cell::RefCell<Option<gpui::Hitbox>>>,
    /// The last Enter / Space key-down on the control was a key repeat: its activation is not a press (§2.4).
    mi_key_held: bool,
    /// Tests: what reached this pane from multi-input (bytes, then pastes as UTF-8).
    #[cfg(test)]
    mirrored: Vec<u8>,
    /// Tests: what typing wrote to this pane's session.
    #[cfg(test)]
    written: Vec<u8>,
    /// Tests: the ADMIN class as a fake token would give it (the token is never read off Windows).
    #[cfg(test)]
    admin_override: Option<bool>,
    /// Tests: the forwards this pane reports, as if its engine had published them.
    #[cfg(test)]
    forwards_override: Option<myxterm_sshterm::Forwards>,
    /// Padding from the last layout, grown by up to a device pixel so the grid starts on one (issue #277).
    pad: (Pixels, Pixels),
    /// The plain device-pixel-snapped padding the grid fit uses ([`grid_dims`], [`Self::cols_at`]). The grid may then
    /// end up to one device pixel further right and down than the fit assumed: inside the far padding.
    fit_pad: (Pixels, Pixels),
    find: Option<Entity<FindBar>>,
    _find_events: Option<Subscription>,
    /// Built-in-engine SSH: progress, sign-in cards and notes for this pane's connection (auth_card.rs).
    auth: Option<Entity<AuthPane>>,
    /// When the pane's current session started (the first open, or the last reconnect).
    opened: std::time::Instant,
    _auth_events: Option<Subscription>,
    /// System OpenSSH: stops the pane's askpass thread when the pane, or this `ssh`, goes away.
    #[cfg(unix)]
    _system: Option<myxterm_sshterm::system::SystemGuard>,
    /// TEAM-001: ssh is still asked what it would do; it starts after that.
    waiting: Option<crate::teams_gate::Waiting>,
    /// Logging that was asked for meanwhile.
    log_later: Option<(
        crate::app_settings::LogSettings,
        myxterm_sessionlog::Names,
        bool,
    )>,
    /// Last OSC 7 report (TERM-011).
    cwd: Option<myxterm_terminal::WorkingDir>,
    /// Dropped / reconnecting state behind the reconnect bar (SSH-012).
    /// The bound session's environment (prod / staging / lab / custom), drawn on the identity strip (UI_SPEC §5).
    environment: Option<String>,
    /// The saved session's name, for the strip of a pane that shares its tab with others (issue #342): the tab's title
    /// names only the first.
    split_name: Option<String>,
    link: Link,
    /// key_down already gave this keystroke to the reconnect bar (so the committed-text path skips it).
    bar_key_taken: bool,
    /// Repeats of the key that put a command in are dropped.
    held_key: crate::held_key::HeldKey,
    /// The reconnect bar's buttons (Reconnect, Duplicate, Close) as Tab stops (RC1 S7.04).
    bar_focus: [FocusHandle; 3],
    /// Its "Details", there when the last attempt failed at a known step (SSH-002).
    details_focus: FocusHandle,
    /// The record of the current attempt; `None` with the system's ssh, and until the engine sent it.
    record: Option<myxterm_ssh::timeline::Recorder>,
    /// The attempts before it, newest first, at most [`crate::conn_details::KEPT`] with the current one.
    past_attempts: std::collections::VecDeque<myxterm_ssh::timeline::Attempt>,
    /// The current attempt is the built-in engine's.
    built_in: bool,
    /// The pane's session log (TERM-014).
    log: Option<PaneLog>,
    /// REC-001: a recording that runs, and what starts one with each connection.
    recording: Option<pane_record::PaneRecording>,
    record_each: Option<RecordTo>,
    /// A recording asked for while a question stands where the session will be.
    record_later: Option<RecordTo>,
    /// A split divider is being dragged: the grid keeps its size until the drag settles, so the PTY or SSH channel
    /// gets one window change instead of one per mouse move (APP_REVIEW_R1 #4).
    resize_held: bool,
    /// Telnet / serial: the saved password offered as "Send saved password" (never sent by itself).
    saved_password: Option<SavedPassword>,
    /// "Send root password" (AUTO-107).
    root: root_password::Root,
    /// The keychain read of a press in progress (one at a time).
    _saved_task: Option<Task<()>>,
    /// In-band ZMODEM transfers (XFER-101); `None` where the session's output can't be filtered.
    zm: Option<zmodem_card::Zm>,
    /// A pasted picture or file: its card, or its upload (XFER-105).
    upload: Option<paste_upload::PasteUpload>,
    /// The keyboard of that card's folder field, as it was at the last render.
    upload_field: Option<FocusHandle>,
    /// Grows with everything sent to the shell as input, whoever sent it.
    inputs: u64,
    /// Grows with every session this pane starts.
    sessions: u64,
    /// Notes for this pane (engine notes, X11 status): a bar under the identity strip that pushes the terminal down,
    /// never drawn over its lines (PR #50 live test). Oldest dropped beyond [`MAX_NOTES`].
    notes: Vec<Note>,
    /// The "no X server" card over the terminal's top right corner (`x_offer.rs`).
    x_offer: bool,
    /// Built-in-engine SSH: keys typed while the connection is being made, sent once the shell is open (BUG-083).
    type_ahead: TypeAhead,
    /// Automatic reconnect (issue #327): where this pane is in it.
    auto: crate::auto_reconnect::Auto,
    /// The automatic reconnect's Stop button: the bar's first Tab stop while a try waits (Fable M13).
    stop_focus: FocusHandle,
    /// The engine said "signed in, shell open" at least once in this pane (Fable M7, Q5).
    was_up: bool,
    /// How the automatic try that just ended went, for the workspace's scheduler.
    auto_result: Option<(u64, myxterm_auto_reconnect::Attempt)>,
    /// This session was started by an automatic try and nobody has acknowledged it yet (Fable code review 1): input
    /// is dropped whatever the scheduler did meanwhile (a sibling's stop relabels the pane before its shell opens).
    unattended: bool,
    /// sudo is being asked for this pane's Files as root (SFTP-101): what is typed here meanwhile is dropped, between
    /// two questions too, and the pane is out of multi-input. Whether that was said already.
    sudo: (myxterm_files::root::SudoAsked, bool),
    /// The automatic try was stopped while it ran and its session was ended for it: its end is not a try's result.
    auto_aborted: bool,
    /// When the pane came back by itself, and when a key was last dropped while it was held (Fable code review S9:
    /// Enter acknowledges only after a second of quiet, so an Enter typed into the old shell doesn't).
    held_since: Option<std::time::Instant>,
    dropped_at: Option<std::time::Instant>,
    /// When a key was last dropped whose line began before the connection took any ([`Self::rest_of_a_cut_line`]).
    cut: Option<std::time::Instant>,
    /// Keeps typed text away from the reconnect bar.
    bar_guard: crate::reconnect::KeyGuard,
    /// The transcript before the first automatic try of this run (Fable code review S13): every try starts from it,
    /// so tries that fail add no lines or markers. Dropped once the pane is acknowledged or restarted by the user.
    auto_base: Option<String>,
    /// Tests: how the session "ended", without a real engine.
    #[cfg(test)]
    end_for_test: Option<myxterm_terminal::end::EndKind>,
    #[cfg(test)]
    trust_for_test: Option<crate::strip_trust::Trust>,
}

/// Keys typed into a built-in-engine SSH pane before its shell is open (BUG-083). A real terminal keeps type-ahead:
/// QA double-clicked a session that signs in with a key and typed `echo qa157` at once, and the shell got `ho qa157`
/// because everything typed before the engine reported the open shell was dropped. Now it is kept, bounded, and
/// sent in order once the shell is open ([`TypeAheadFate::Send`]: host key verified, signed in). If a card comes up
/// in that attempt (host key, password, MFA, "send stored password?") or the attempt fails, all of it is dropped and
/// never sent, to the card or the shell ([`TypeAheadFate::Drop`]); the pane says how much.
#[derive(Debug, Default)]
pub(crate) struct TypeAhead {
    buf: Vec<u8>,
    /// Characters not kept: over [`TypeAhead::MAX`].
    over: usize,
}

impl TypeAhead {
    /// At most this much is kept (bounded, CLAUDE.md §4); what comes after it is counted, not kept.
    pub const MAX: usize = 4096;

    /// Keeps `bytes` (a key's whole sequence or nothing, so an escape sequence is never cut).
    pub fn hold(&mut self, bytes: &[u8]) {
        if self.buf.len() + bytes.len() <= Self::MAX && self.over == 0 {
            self.buf.extend_from_slice(bytes);
        } else {
            self.over += chars(bytes);
        }
    }

    /// What was kept, to be sent now, and how many characters past [`TypeAhead::MAX`] were not; empty afterwards.
    pub fn take(&mut self) -> (Vec<u8>, usize) {
        (
            std::mem::take(&mut self.buf),
            std::mem::take(&mut self.over),
        )
    }

    /// Drops everything kept; returns how many typed characters that was (kept or not).
    pub fn discard(&mut self) -> usize {
        let n = chars(&self.buf) + self.over;
        self.buf = Vec::new();
        self.over = 0;
        n
    }

    pub fn is_empty(&self) -> bool {
        self.buf.is_empty() && self.over == 0
    }
}

/// Characters in typed bytes, for "N typed characters were not sent" (an escape sequence counts as one key).
fn chars(bytes: &[u8]) -> usize {
    if bytes.first() == Some(&0x1b) && bytes.len() > 1 {
        return 1;
    }
    String::from_utf8_lossy(bytes).chars().count()
}

/// The pane's note for keys typed while a session with a remote command connects (shown once: notes are unique).
fn remote_command_type_ahead() -> &'static str {
    myxterm_l10n::tr!(
        "Keys typed while connecting were not sent: this session runs its remote command instead of the login shell, and it may ask for a password first."
    )
}

/// The pane's note for keys typed before the tmux session is there.
fn tmux_type_ahead() -> &'static str {
    myxterm_l10n::tr!(
        "What you typed while tmux was connecting was not sent. Stop for a moment, then type it again."
    )
}

/// The pane's note for type-ahead that was dropped.
fn prod_reconnect_type_ahead() -> &'static str {
    myxterm_l10n::tr!(
        safety,
        "Keys typed while a PROD session reconnects are not sent. Type them again once it is open."
    )
}

fn type_ahead_note(n: usize) -> String {
    myxterm_l10n::trn!(
        n = n,
        one = "{n} typed character was not sent: a sign-in question came up, or the connection failed, before the shell opened.",
        other = "{n} typed characters were not sent: a sign-in question came up, or the connection failed, before the shell opened."
    )
}

/// A short note at the end of the identity strip (Send BREAK, prompt navigation, copy output, PROD mouse paste).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct StripNote {
    pub text: String,
    /// Said as an error.
    pub err: bool,
    /// Bytes at the end of `text` that are never cut or split across lines (the key to use instead, BUG-084). When
    /// the strip has no room for the whole note on one line, the note wraps onto a second line inside it (BUG-087).
    pub keep: usize,
    /// A shorter form of the part before the kept end, for a pane too narrow for the whole note even on two lines:
    /// then this goes on the first line and the kept end on the second (BUG-087).
    pub short: Option<String>,
}

impl StripNote {
    pub fn new(text: impl Into<String>, err: bool) -> StripNote {
        StripNote {
            text: text.into(),
            err,
            keep: 0,
            short: None,
        }
    }

    /// The part that may be cut and the part that never is.
    pub fn parts(&self) -> (&str, &str) {
        let at = self.text.len().saturating_sub(self.keep);
        let at = (0..=at)
            .rev()
            .find(|i| self.text.is_char_boundary(*i))
            .unwrap_or(0);
        self.text.split_at(at)
    }

    /// The text as drawn: the part that is never cut has no break opportunity (its spaces are no-break spaces), so
    /// when the note wraps that part stays whole on one line (BUG-087).
    pub fn display(&self) -> String {
        let (cut, kept) = self.parts();
        format!("{cut}{}", kept.replace(' ', "\u{a0}"))
    }
}

impl From<(String, bool)> for StripNote {
    fn from((text, err): (String, bool)) -> StripNote {
        StripNote::new(text, err)
    }
}

/// The multi-input control's word and reason for a pane that is `m`, `host` and environment `env` (its armed
/// question names the host and its tag; MULTI_HOST_SPLIT.md §2.4).
pub(crate) fn mi_words(
    m: crate::multi_input::Shown,
    host: &str,
    env: Option<&str>,
    keyboard: bool,
) -> (String, Option<String>) {
    use crate::multi_input::{Guard, Why};
    let tag = |g: Guard| match g {
        Guard::Admin => crate::admin::TAG.to_string(),
        _ => env.unwrap_or("PROD").to_string(), // l10n: not-ui the PROD plate's own word
    };
    if m.receiving {
        // A PROD or ADMIN pane that receives says so, in its colour (the most dangerous state, review S5.5).
        let why = m.guard.guarded().then(|| tag(m.guard));
        return (crate::strip_fit::words::receiving().to_string(), why);
    }
    // The question names the host, cut to its floor: the strip shows it whole right after.
    let host = mi_host(host);
    if m.armed {
        return (
            crate::strip_fit::words::include_armed(&host, &tag(m.guard)),
            None,
        );
    }
    if keyboard
        && !m.member
        && m.guard.guarded()
        && m.why.is_none_or(|w| matches!(w, Why::Prod | Why::Admin))
    {
        // The keyboard came here from the palette: what to do stays on screen until it is done (review S3.3).
        return (
            myxterm_l10n::tr!(
                safety,
                ctx = "identity strip: the keyboard is on a PROD pane's multi-input control",
                "Include {host} ({tag}): press Enter",
                host = host,
                tag = tag(m.guard)
            )
            .to_string(),
            None,
        );
    }
    let why = m.why.map(|w| match w {
        Why::Prod => tag(Guard::Prod),
        Why::Admin => tag(Guard::Admin),
        Why::You => myxterm_l10n::tr!(
            safety,
            ctx = "multi-input: why a pane does not receive",
            "excluded"
        )
        .to_string(),
        Why::Joined => myxterm_l10n::tr!(
            safety,
            ctx = "multi-input: why a pane does not receive (it came from another tab)",
            "joined"
        )
        .to_string(),
        Why::New => myxterm_l10n::tr!(
            safety,
            ctx = "multi-input: why a pane does not receive (it was added after Start)",
            "new pane"
        )
        .to_string(),
        Why::Container => myxterm_l10n::tr!(
            safety,
            ctx = "multi-input: why a pane does not receive (it is in a container of a host)",
            "container"
        )
        .to_string(),
        Why::SigningIn => myxterm_l10n::tr!(
            safety,
            ctx = "multi-input: why a pane does not receive",
            "signing in"
        )
        .to_string(),
        Why::Ended => myxterm_l10n::tr!(
            safety,
            ctx = "multi-input: why a pane does not receive (its session ended)",
            "ended"
        )
        .to_string(),
        Why::Locked => myxterm_l10n::tr!(
            safety,
            ctx = "multi-input: why a pane does not receive",
            "input locked"
        )
        .to_string(),
    });
    (crate::strip_fit::words::not_receiving().to_string(), why)
}

/// The host in the control's question: at most [`MI_HOST_MAX`] characters, an ellipsis for the rest.
pub(crate) fn mi_host(host: &str) -> String {
    if host.chars().count() <= MI_HOST_MAX {
        host.to_string()
    } else {
        let mut h: String = host.chars().take(MI_HOST_MAX - 1).collect();
        h.push('\u{2026}');
        h
    }
}

/// The longest host the multi-input control's question names whole.
pub(crate) const MI_HOST_MAX: usize = 24;

/// Right or middle click in a PROD pane (UI_SPEC §5): why nothing was pasted, and the key that pastes. The key, with
/// "use", is never cut (BUG-084: on Windows the note ended at "Ctrl+Shift", on macOS without the final "V"); in a
/// narrow pane the note wraps onto two lines, or in a very narrow one takes its short form, instead of cutting the
/// reason (BUG-087).
pub(crate) fn prod_paste_note(mac: bool) -> StripNote {
    // Safety text on a space-limited surface (review M7): a reviewed translation or English. The key is a value,
    // never a word of the translation (M8); the reason and the key are two messages, so the key stays the end that
    // is never cut in every language.
    let tail = use_key(crate::keybinds::label_on("paste", mac), "paste");
    let reason = myxterm_l10n::tr!(safety, "Mouse paste is off in PROD sessions:");
    StripNote {
        text: format!("{reason} {tail}"),
        err: true,
        keep: tail.len(),
        short: Some(myxterm_l10n::tr!(safety, "Mouse paste off in PROD:").to_owned()),
    }
}

/// [`prod_paste_note`] for a middle click while right clicks may paste there (issue #467).
pub(crate) fn prod_middle_note(mac: bool) -> StripNote {
    let tail = use_key(crate::keybinds::label_on("paste", mac), "paste");
    let reason = myxterm_l10n::tr!(safety, "Middle-click paste is off in PROD sessions:");
    StripNote {
        text: format!("{reason} {tail}"),
        err: true,
        keep: tail.len(),
        short: Some(myxterm_l10n::tr!(safety, "Middle click off in PROD:").to_owned()),
    }
}

/// The end of a PROD note that is never cut: "use ⌘V", or where the command is when the user left it no shortcut.
fn use_key(key: &str, command: &str) -> String {
    myxterm_l10n::tr!(
        safety,
        note = "The end of a note on the identity strip: the key to press instead.",
        "use {key}",
        key = crate::keybinds::how_with(key, command)
    )
}

/// Ctrl+C or Ctrl+V in a PROD pane with "Ctrl+C copies the selection" / "Ctrl+V pastes" on (TERM-127, UI_SPEC §5):
/// the key went to the program as always (^C interrupts), and this says which key copies or pastes there. Built like
/// [`prod_paste_note`], so the key is never cut.
pub(crate) fn prod_ctrl_note(paste: bool) -> StripNote {
    let (reason, tail, short) = if paste {
        (
            myxterm_l10n::tr!(
                safety,
                "{key} pastes only outside PROD sessions:",
                key = "Ctrl+V"
            ),
            use_key(crate::keybinds::label_on("paste", false), "paste"),
            myxterm_l10n::tr!(safety, "{key} paste off in PROD:", key = "Ctrl+V"),
        )
    } else {
        (
            myxterm_l10n::tr!(
                safety,
                "{key} copies only outside PROD sessions:",
                key = "Ctrl+C"
            ),
            use_key(crate::keybinds::label_on("copy", false), "copy"),
            myxterm_l10n::tr!(safety, "{key} copy off in PROD:", key = "Ctrl+C"),
        )
    };
    StripNote {
        text: format!("{reason} {tail}"),
        err: true,
        keep: tail.len(),
        short: Some(short),
    }
}

/// Pane notes kept at most.
const MAX_NOTES: usize = 4;

/// Adds a note: an identical one isn't repeated, and the oldest goes beyond [`MAX_NOTES`].
/// The engine's words for it, in the language of the app.
fn no_terminal_text() -> &'static str {
    myxterm_l10n::tr!("This account seems to have no terminal. Its files may still open.")
}

fn push_note(notes: &mut Vec<Note>, n: Note) {
    if notes.contains(&n) {
        return;
    }
    if notes.len() == MAX_NOTES {
        notes.remove(0);
    }
    notes.push(n);
}

/// The notes a pane starts with: for a system-ssh tab whose X11 can't work because XQuartz isn't running, an offer to
/// start it (the X11 status itself is the dim line in the terminal). The built-in engine sends its own.
fn initial_notes(identity: &Identity) -> Vec<Note> {
    let mut notes = match identity {
        Identity::Ssh(t) if !t.is_builtin() && t.system_x11().start_xquartz => vec![xquartz_note()],
        _ => Vec::new(),
    };
    if let Identity::Ssh(t) = identity
        && let Some(text) = crate::edition::left_out(
            crate::edition::STORE,
            t.options.x11_mode() != myxterm_sessions::X11Forward::Off,
        )
    {
        notes.push(Note {
            level: NoteLevel::Info,
            text: crate::edition::see_more(text.into()),
            action: None,
        });
    }
    notes.extend(command_note(identity, false));
    notes
}

/// The session's remote command, when it has one: it runs instead of the login shell (issue #292).
fn remote_command(identity: &Identity) -> Option<&str> {
    match identity {
        Identity::Ssh(t) => t.remote_command(),
        _ => None,
    }
}

/// The strip names the user who signed in, so it also says that the session's command asks for root. That is what
/// MyXterm started, not what the server says about itself (ROOT_PASSWORD_R1 S6).
fn root_at_sign_in(identity: &Identity) -> Option<&'static str> {
    use myxterm_sshterm::root_step::How;
    let command = remote_command(identity).filter(|_| identity.container().is_none())?;
    Some(match How::of(command)? {
        How::Su => myxterm_l10n::tr!(ctx = "identity strip", "su to root at sign-in"),
        How::Sudo => myxterm_l10n::tr!(ctx = "identity strip", "sudo to root at sign-in"),
    })
}

/// What a pane that doesn't show the login shell says first.
fn command_note(identity: &Identity, prod: bool) -> Option<Note> {
    container_note(identity, prod).or_else(|| remote_command_note(identity, prod))
}

/// A pane in a container says so, and never whose shell it is as the host sees it: the user inside is the container's.
fn container_note(identity: &Identity, prod: bool) -> Option<Note> {
    let p = identity.container()?;
    let level = if prod {
        NoteLevel::Warn
    } else {
        NoteLevel::Info
    };
    if let Some(pod) = p.pod() {
        let (container, context) = (pod.container.as_str(), pod.context.as_str());
        let name = format!("{}/{}", pod.namespace.as_str(), pod.pod.as_str());
        return Some(Note {
            level,
            text: match p.what {
                myxterm_containers::What::Shell => myxterm_l10n::tr!(
                    "This tab is inside the container \u{201c}{container}\u{201d} of the pod {name}, in the cluster of the context \u{201c}{context}\u{201d}. Commands run as the container's own user, often root.",
                    container = container,
                    name = name,
                    context = context
                ),
                myxterm_containers::What::Logs => myxterm_l10n::tr!(
                    "This tab shows the log of the container \u{201c}{container}\u{201d} of the pod {name}, in the cluster of the context \u{201c}{context}\u{201d}, as it grows. Ctrl+C ends it.",
                    container = container,
                    name = name,
                    context = context
                ),
            },
            action: None,
        });
    }
    let Identity::Ssh(t) = identity else {
        return None;
    };
    Some(Note {
        level,
        text: match p.what {
            myxterm_containers::What::Shell => myxterm_l10n::tr!(
                "This tab is inside the container \u{201c}{name}\u{201d} on {host}, not on the host itself. Commands run as the container's own user, often root.",
                name = p.name,
                host = t.label()
            ),
            myxterm_containers::What::Logs => myxterm_l10n::tr!(
                "This tab shows the log of the container \u{201c}{name}\u{201d} on {host} as it grows. Ctrl+C ends it.",
                name = p.name,
                host = t.label()
            ),
        },
        action: None,
    })
}

/// Names the command that runs instead of the login shell, on both engines, so a session from an import or a shared
/// file never starts one unseen (BUILTIN_REMOTE_CMD_R1 M2). A warning on PROD (UI_SPEC §5).
fn remote_command_note(identity: &Identity, prod: bool) -> Option<Note> {
    const SHOWN: usize = 120;
    let cmd = remote_command(identity)
        .filter(|c| identity.container().is_none() && !myxterm_tmux::is_control(c))?;
    let mut shown: String = cmd
        .chars()
        .filter(|c| !c.is_control())
        .take(SHOWN)
        .collect();
    if cmd.chars().count() > SHOWN {
        shown.push('…');
    }
    Some(Note {
        level: if prod {
            NoteLevel::Warn
        } else {
            NoteLevel::Info
        },
        text: myxterm_l10n::tr!(
            "This session runs its remote command instead of the login shell: {shown}",
            shown = shown
        ),
        action: matches!(identity, Identity::Ssh(t) if t.root.is_some())
            .then_some(NoteAction::RootPassword),
    })
}

fn xquartz_note() -> Note {
    Note {
        level: NoteLevel::Warn,
        text: myxterm_l10n::tr!(
            "XQuartz isn't running, so this connection has no X11: start XQuartz, then reconnect the tab."
        )
        .into(),
        action: Some(NoteAction::StartXQuartz),
    }
}

/// The note after "Start XQuartz" was pressed.
fn started_note(r: std::io::Result<()>) -> Note {
    match r {
        Ok(()) => Note {
            level: NoteLevel::Info,
            text: myxterm_l10n::tr!(
                "XQuartz is starting. Reconnect this tab (or open a new one) to forward X11."
            )
            .into(),
            action: None,
        },
        Err(e) => Note {
            level: NoteLevel::Warn,
            text: myxterm_l10n::tr!("Couldn't start XQuartz: {e}", e = e),
            action: None,
        },
    }
}

/// A running session log: the logger, what it was started with (a reconnect starts it again the same way) and the
/// state the identity strip shows.
struct PaneLog {
    logger: myxterm_sessionlog::Logger,
    settings: crate::app_settings::LogSettings,
    names: myxterm_sessionlog::Names,
    state: crate::session_log::LogState,
    /// The file being written (from the logger's events), for a reconnect that continues it.
    path: Option<std::path::PathBuf>,
    /// Required by policy (PROD): Stop is refused.
    forced: bool,
    _events: Task<()>,
}

struct PendingPaste {
    text: String,
    check: crate::paste_guard::PasteCheck,
    /// What the card shows of the text (issue #226), built once when the card opens.
    preview: crate::paste_guard::Preview,
    /// Asked because the pane is PROD (a line break in any paste).
    prod: bool,
    /// The pane is ADMIN (issue #360): the same strict rule as PROD, and the card says so.
    admin: bool,
    /// Mirrored here by multi-input from another pane.
    mirrored: bool,
    /// Asked for with a mouse button.
    mouse: bool,
    /// Issue #302: the lines E lets the user edit (`None`: not editable: hidden characters, other line breaks, too
    /// long, or mirrored from another pane, where that pane's card decides).
    editable: Option<(Vec<String>, bool)>,
    /// The lines being edited, once E was pressed.
    edit: Option<PasteEdit>,
    /// Written here, not pasted (AUTO-102, compose.rs).
    compose: bool,
    /// For this pane only: multi-input doesn't get it (AUTO-001, [`TerminalView::insert_here`]).
    alone: bool,
}

fn no_input() -> &'static str {
    myxterm_l10n::tr!("That terminal can't take input right now: nothing was inserted.")
}

/// A line that a button runs.
struct Run {
    text: String,
    /// Nothing stood on the line before.
    on_empty: bool,
}

/// The paste card's lines while the user edits them (issue #302): one field per line, the trailing break kept.
struct PasteEdit {
    rows: Vec<Entity<crate::text_input::TextInput>>,
    trailing: bool,
    /// The list scrolls to the line that takes the keyboard (issue #302 M3).
    scroll: gpui::ScrollHandle,
}

impl PasteEdit {
    fn text(&self, cx: &App) -> String {
        let lines: Vec<String> = self.rows.iter().map(|r| r.read(cx).text()).collect();
        crate::paste_guard::join_edited(&lines, self.trailing)
    }
}

/// A link the user activated that needs a decision before anything opens.
struct LinkCard {
    /// The real target (validated again at click time).
    uri: String,
    /// The text it was drawn under.
    text: String,
    action: LinkAction,
}

/// A session that ends this soon after Ctrl+D or `exit` was ended by the user.
const ENDED_BY_USER: std::time::Duration = std::time::Duration::from_secs(3);

impl EventEmitter<TerminalEvent> for TerminalView {}

/// Whether a pane announces new output (issue #322).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OutputWatch {
    /// Shown, or never in the background: nothing is announced.
    Off,
    /// In the background: the next output sends [`TerminalEvent::Output`].
    Armed,
    /// Announced once; stays so until shown.
    Fired,
}

impl Focusable for TerminalView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// A dim line drawn before a system-ssh session's output: the X11 forwarding status (SSH-018), when the session
/// forwards X11. Drawn locally, never sent to ssh.
fn local_notice(identity: &Identity) -> Vec<u8> {
    let Identity::Ssh(t) = identity else {
        return Vec::new();
    };
    if t.is_builtin() {
        return Vec::new(); // the built-in engine reports X11 as an in-pane note
    }
    match t.system_x11().notice {
        Some(n) => {
            let clean: String = n.chars().filter(|c| !c.is_control()).collect();
            format!("\x1b[2m{clean}\x1b[0m\r\n").into_bytes()
        }
        None => Vec::new(),
    }
}

impl TerminalView {
    /// Starts `cmd` on a PTY and creates the view. Fails if the process can't be started.
    pub fn open(
        mut cmd: Command,
        identity: Identity,
        cx: &mut App,
    ) -> std::io::Result<Entity<TerminalView>> {
        let history = matches!(identity, Identity::Local { .. })
            .then(|| crate::workspace::give_history(&mut cmd, None, cx))
            .flatten();
        let (inbox, notify) = notice_inbox();
        let initial = Size {
            cols: 100,
            rows: 30,
            cell_width: 8,
            cell_height: 16,
        };
        let prelude = local_notice(&identity);
        if let Some(q) = crate::teams_gate::question(&cmd, &identity) {
            let session = Session::spawn_stream_seeded(q.spec, initial, &prelude, notify)?;
            return Ok(cx.new(|cx| {
                let mut view = TerminalView::from_parts(session, inbox, identity, cx);
                view.wait_for_config(Launch::Pty(cmd), prelude, q.fine, q.hold, cx);
                view
            }));
        }
        let session = start_program(&cmd, initial, &prelude, notify, cx)?;
        Ok(cx.new(|cx| {
            let mut view = TerminalView::from_parts(session, inbox, identity, cx);
            view.history = history;
            view
        }))
    }

    /// Starts a serial or telnet session and creates the view. Connecting runs on the session's I/O thread: the tab
    /// opens at once and shows "Connecting…", then the device output or the error.
    pub fn open_stream(
        spec: StreamSpec,
        identity: Identity,
        cx: &mut App,
    ) -> std::io::Result<Entity<TerminalView>> {
        Self::open_stream_seeded(spec, identity, &[], cx)
    }

    /// [`Self::open_stream`] with `prelude` drawn first (tests seed output this way: no reader thread touches the
    /// UI's executor).
    pub(crate) fn open_stream_seeded(
        spec: StreamSpec,
        identity: Identity,
        prelude: &[u8],
        cx: &mut App,
    ) -> std::io::Result<Entity<TerminalView>> {
        let (inbox, notify) = notice_inbox();
        let initial = Size {
            cols: 100,
            rows: 30,
            cell_width: 8,
            cell_height: 16,
        };
        let session = Session::spawn_stream_seeded(spec, initial, prelude, notify)?;
        Ok(cx.new(|cx| TerminalView::from_parts(session, inbox, identity, cx)))
    }

    /// Delivers a session's notices to the view: everything that arrived since the last wake-up, at once. The
    /// session sends each kind once until the view takes it, and the inbox is one bit per kind, so nothing on this
    /// path grows with what the remote sends (no queue, no allocation per wake-up). Ends with the view.
    fn pump(inbox: std::sync::Arc<NoticeInbox>, cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            loop {
                let got = inbox.recv().await;
                if this.update(cx, |view, cx| view.handle(got, cx)).is_err() {
                    break;
                }
            }
        })
    }

    fn from_parts(
        session: Session,
        inbox: std::sync::Arc<NoticeInbox>,
        identity: Identity,
        cx: &mut Context<Self>,
    ) -> TerminalView {
        let io = Self::pump(inbox, cx);
        watch_words::watch(&session);
        let title = identity.default_title();
        let notes = initial_notes(&identity);
        let mut view = TerminalView {
            session,
            tmux: None,
            mosh: None,
            focus: cx.focus_handle(),
            typed_at: None,
            left_at: None,
            stays: false,
            palette: crate::theme::terminal_palette(),
            palette_key: None,
            palette_plain: crate::theme::terminal_palette(),
            roles: {
                let p = crate::theme::terminal_palette();
                myxterm_highlight::RoleColours::resolve(&p.ansi, p.foreground, p.background)
            },
            colours: Default::default(),
            tint_inputs: 0,
            tint_pct: 0,
            plain_ground: false,
            identity,
            title,
            line_buf: Default::default(),
            sg: Default::default(),
            exited: false,
            font_size: size::TERMINAL_FONT,
            zoom: 0.0,
            history: None,
            line_times: false,
            long_lines: None,
            options: Default::default(),
            slow: None,
            bell: Default::default(),
            title_rest: None,
            watch: Default::default(),
            copying: Default::default(),
            side: Default::default(),
            quiet_timer: None,
            font: theme::mono_font(),
            look_generation: None,
            output_watch: OutputWatch::Off,
            damage_carry: false,
            metrics_hold: None,
            cell: (px(8.0), px(16.0)),
            bounds: None,
            scroll_acc: 0.0,
            zoom_acc: 0.0,
            selecting: false,
            sel_pointer: None,
            autoscroll: None,
            mouse_held: None,
            mouse_cell: None,
            mouse_swallowed: None,
            mouse_subs: Vec::new(),
            focus_told: false,
            plate_bounds: Default::default(),
            pending_paste: None,
            agent: agent_use_card::PaneAgent::default(),
            compose_draft: Vec::new(),
            break_note: None,
            alone_line: false,
            root: Default::default(),
            enter_next: None,
            prompt: None,
            at_mark: true,
            asked: None,
            drawn_outputs: (0, std::time::Instant::now()),
            key_replaced: None,
            saved: false,
            openssh_changed: false,
            hover_link: None,
            link_card: None,
            link_focus: None,
            hover_cell: None,
            link_armed_at: None,
            sync_timer: None,
            sb: Scrollbar::default(),
            marked: None,
            last_cursor: None,
            #[cfg(test)]
            drawn_frames: Vec::new(),
            member: false,
            raised_at: None,
            right_copied_at: None,
            mi: None,
            mi_focus: cx.focus_handle(),
            mi_hitbox: Default::default(),
            mi_key_held: false,
            #[cfg(test)]
            mirrored: Vec::new(),
            #[cfg(test)]
            written: Vec::new(),
            #[cfg(test)]
            admin_override: None,
            #[cfg(test)]
            forwards_override: None,
            pad: (px(PAD_X), px(PAD_Y)),
            fit_pad: (px(PAD_X), px(PAD_Y)),
            find: None,
            _find_events: None,
            auth: None,
            opened: std::time::Instant::now(),
            _auth_events: None,
            _io: io,
            cwd: None,
            link: Link::default(),
            environment: None,
            split_name: None,
            bar_key_taken: false,
            held_key: Default::default(),
            bar_focus: [cx.focus_handle(), cx.focus_handle(), cx.focus_handle()],
            details_focus: cx.focus_handle(),
            record: None,
            past_attempts: Default::default(),
            built_in: false,
            log: None,
            recording: None,
            record_each: None,
            record_later: None,
            resize_held: false,
            saved_password: None,
            _saved_task: None,
            #[cfg(unix)]
            _system: None,
            waiting: None,
            log_later: None,
            zm: None,
            upload: None,
            upload_field: None,
            inputs: 0,
            sessions: 0,
            notes,
            x_offer: false,
            type_ahead: TypeAhead::default(),
            auto: crate::auto_reconnect::Auto::Off,
            stop_focus: cx.focus_handle(),
            was_up: false,
            auto_result: None,
            unattended: false,
            sudo: Default::default(),
            auto_aborted: false,
            held_since: None,
            dropped_at: None,
            cut: None,
            bar_guard: Default::default(),
            auto_base: None,
            #[cfg(test)]
            end_for_test: None,
            #[cfg(test)]
            trust_for_test: None,
        };
        view.attach_zmodem(cx);
        view.look_for_x_server(cx);
        view
    }

    /// Opens a built-in-engine SSH tab: the stream connects on the session's thread while `requests` (the broker's
    /// queue) drive the in-pane sign-in. `prod` removes keyboard defaults from host-key cards (UI_SPEC §5).
    pub fn open_engine(
        spec: StreamSpec,
        identity: Identity,
        requests: tokio::sync::mpsc::Receiver<myxterm_sshterm::Request>,
        prod: bool,
        cx: &mut App,
    ) -> std::io::Result<Entity<TerminalView>> {
        let view = TerminalView::open_stream(spec, identity, cx)?;
        view.update(cx, |v, cx| v.attach_auth(requests, prod, false, cx));
        Ok(view)
    }

    /// System OpenSSH (VAULT-101): starts answering the pane's `ssh` password prompts with the saved credential or
    /// the in-pane card. Without a child pid (not a PTY session) nothing starts and ssh asks in the terminal.
    #[cfg(unix)]
    pub fn start_system_sign_in(
        &mut self,
        plan: crate::ssh_tab::SystemPlan,
        cx: &mut Context<Self>,
    ) {
        // TEAM-001: ssh starts once it has said what it would do; the plan goes with it.
        if let Some(w) = &mut self.waiting {
            if let Launch::Pty(cmd) = &w.launch {
                w.launch = Launch::SystemSsh {
                    cmd: cmd.clone(),
                    plan: Box::new(plan),
                };
            }
            return;
        }
        let Some(pid) = self.session.child_pid() else {
            return;
        };
        let prod = plan.prod;
        let (guard, requests) = plan.start(pid);
        self._system = Some(guard);
        self.attach_auth(requests, prod, true, cx);
        self.agent_for_prod(prod);
    }

    /// A new sign-in pane for one connection attempt (the earlier one, with anything typed into it, is dropped).
    fn attach_auth(
        &mut self,
        requests: tokio::sync::mpsc::Receiver<myxterm_sshterm::Request>,
        prod: bool,
        pty: bool,
        cx: &mut Context<Self>,
    ) {
        let focus = self.focus.clone();
        let auth = cx.new(|cx| AuthPane::new(requests, prod, pty, focus, cx));
        auth.update(cx, |a, _| a.saved = self.saved);
        self.built_in = !pty;
        // Type-ahead belongs to one connection attempt.
        self.drop_type_ahead(cx);
        self.agent_reset();
        self._auth_events = Some(cx.subscribe(&auth, |this, _, ev: &AuthEvent, cx| match ev {
            AuthEvent::Changed => {
                this.agent_changed(cx);
                if let Some(a) = &this.auth {
                    let record = a.read(cx).timeline();
                    if record.is_some() && this.record.as_ref() != record {
                        this.record = record.cloned();
                    }
                }
                if let Some((_, up)) = &mut this.key_replaced
                    && this
                        .auth
                        .as_ref()
                        .is_some_and(|a| a.read(cx).connected().is_some())
                {
                    *up = true;
                }
                this.auto_sign_in_changed(cx);
                this.settle_type_ahead(cx);
                this.root_follow(cx);
                cx.emit(TerminalEvent::Attention);
                cx.notify();
            }
            AuthEvent::Pressed => cx.emit(TerminalEvent::Pressed),
            AuthEvent::CloseRequested => cx.emit(TerminalEvent::CloseRequested),
            AuthEvent::Remembered {
                session,
                made_for,
                credential,
                label,
            } => cx.emit(TerminalEvent::AssignCredential {
                session: session.clone(),
                made_for: made_for.clone(),
                credential: credential.clone(),
                label: label.clone(),
            }),
            AuthEvent::Note(n) => {
                // The card once per session; later tabs of it get the plain note.
                let mut n = n.clone();
                if n.action == Some(NoteAction::OpenFiles) {
                    n.text = no_terminal_text().into();
                }
                if n.action == Some(NoteAction::GetXServer) {
                    n.action = None;
                    if this.offer_x_server(cx) {
                        cx.notify();
                        return;
                    }
                }
                push_note(&mut this.notes, n);
                cx.notify();
            }
            AuthEvent::EditSession => cx.emit(TerminalEvent::EditSession),
            AuthEvent::OpenCredentials => cx.emit(TerminalEvent::OpenCredentials),
            AuthEvent::Details => cx.emit(TerminalEvent::ConnectionDetails),
            AuthEvent::KeyReplaced => this.connect_after_replace(cx),
        }));
        self.auth = Some(auth);
    }

    /// See [`Self::split_name`]. Called by every draw of the tab.
    pub fn set_split_name(&mut self, name: Option<String>, cx: &mut Context<Self>) {
        if self.split_name != name {
            self.split_name = name;
            cx.notify();
        }
    }

    pub fn set_saved(&mut self, saved: bool, cx: &mut Context<Self>) {
        self.saved = saved;
        if let Some(a) = &self.auth {
            a.update(cx, |a, _| a.saved = saved);
        }
    }

    /// The user replaced this host's changed key on the card with "Replace key and connect": connects again at once.
    /// On PROD too, without the bar's second press: that button said so (HOST_KEY_REPLACE_R1 M7).
    fn connect_after_replace(&mut self, cx: &mut Context<Self>) {
        self.key_replaced = Some((crate::reconnect::clock_hhmm(), false));
        if self.auto != crate::auto_reconnect::Auto::Off {
            self.auto = crate::auto_reconnect::Auto::Off;
            cx.emit(TerminalEvent::AutoChanged);
        }
        // The stop ended the session; its exit notice may still be on its way.
        if self.link.phase() == crate::reconnect::Phase::Live {
            self.link.dropped(None);
        }
        if let Some(req) = self.link.begin() {
            cx.emit(TerminalEvent::ReconnectRequested(req));
        }
        cx.notify();
    }

    /// The strip's note for the connection made right after its host key was replaced.
    fn key_replaced_note(&self) -> Option<StripNote> {
        let (at, up) = self.key_replaced.as_ref()?;
        up.then(|| {
            StripNote::new(
                myxterm_l10n::tr!(
                    safety,
                    ctx = "identity strip",
                    "host key replaced {time}",
                    time = at.as_str()
                ),
                false,
            )
        })
    }

    /// The saved session this pane shows, whether it is PROD (SSH-012) and its environment for the identity strip
    /// (PREMIUM_R3 T1). Set by the workspace when the pane opens; [`Self::rebind_safety`] keeps it current.
    pub fn bind_session(
        &mut self,
        session: Option<String>,
        prod: bool,
        environment: Option<String>,
    ) {
        self.link.bind(session, prod);
        self.mosh_late_rule();
        self.environment = environment;
        self.tint_inputs = self.tint_inputs.wrapping_add(1);
        self.relevel_command_note();
    }

    /// Issues #330, #442: the bound session's own tint and cursor colour. Repaints only on a change; the palette is
    /// rebuilt on the next frame.
    pub fn set_colours(
        &mut self,
        colours: crate::env_tint::SessionColours,
        cx: &mut Context<Self>,
    ) {
        if self.colours != colours {
            self.colours = colours;
            self.tint_inputs = self.tint_inputs.wrapping_add(1);
            cx.notify();
        }
    }

    /// The environment wash in effect, in percent (0: none).
    #[cfg(test)]
    pub fn tint_percent(&self) -> u32 {
        self.tint_pct
    }

    /// The remote-command note follows the pane's PROD state (a warning on PROD).
    fn relevel_command_note(&mut self) {
        if let Some(n) = command_note(&self.identity, self.link.prod()) {
            for note in self.notes.iter_mut().filter(|o| o.text == n.text) {
                note.level = n.level;
            }
        }
    }

    /// The bound session's PROD state and environment as they are now (BUG-072): the workspace calls this for every
    /// open pane when saved sessions or environment labels change, in both directions. Every guard of the pane
    /// (paste card, right-click paste, reconnect's second press, the saved-password button, the strip) reads
    /// [`Link::prod`], so they all follow at once. A pane that became PROD loses its "Send saved password" offer.
    pub fn rebind_safety(
        &mut self,
        prod: bool,
        environment: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if self.link.prod() == prod && self.environment == environment {
            return;
        }
        self.link.set_prod(prod);
        self.mosh_late_rule();
        self.environment = environment;
        self.tint_inputs = self.tint_inputs.wrapping_add(1);
        self.relevel_command_note();
        if prod {
            self.saved_password = None;
            self.agent_became_prod();
        }
        cx.notify();
    }

    /// The bound session's environment, as last bound.
    pub fn environment(&self) -> Option<&str> {
        self.environment.as_deref()
    }

    /// A note in the pane's note bar (e.g. why this tab can't use stored passwords).
    /// The built-in engine's forwards of this connection and their states (issue #335); `None` for a pane without
    /// in-pane sign-in (system OpenSSH, local).
    pub fn forwards(&self, cx: &App) -> Option<myxterm_sshterm::Forwards> {
        #[cfg(test)]
        if let Some(f) = &self.forwards_override {
            return Some(f.clone());
        }
        self.auth
            .as_ref()
            .and_then(|a| a.read(cx).forwards().cloned())
    }

    /// The strip's LAN plate (issue #335, M6.4): the built-in engine's network listeners that are up; for system
    /// OpenSSH, the network forwards it was asked for while it runs (it reports no state).
    fn lan_mark(&self, cx: &App) -> Option<(String, String)> {
        let Identity::Ssh(t) = &self.identity else {
            return None;
        };
        if self.exited {
            return None;
        }
        if t.is_builtin() {
            use myxterm_sshterm::{ForwardState, Listening};
            let live = self.forwards(cx).filter(|f| !f.ended)?;
            // Fable M11: typed addresses; a remote rule listens on the server, never here.
            let binds: Vec<String> = live
                .rows
                .iter()
                .filter(|s| s.lan())
                .filter_map(|s| match &s.state {
                    ForwardState::Listening(Listening::Local(a) | Listening::Socks(a)) => {
                        Some(a.to_string())
                    }
                    _ => None,
                })
                .collect();
            // Fable M10: the tab's SOCKS proxy is shown while it is up, never hidden.
            let proxy = live.proxy().and_then(|p| match &p.state {
                ForwardState::Listening(Listening::Socks(a)) => Some(*a),
                _ => None,
            });
            crate::session_forwards::exposure_mark(&binds, proxy, &t.host)
        } else {
            let binds: Vec<String> = t
                .options
                .forwards
                .iter()
                .filter(|f| f.listens_on_network())
                .map(|f| format!("{}:{}", f.bind, f.port))
                .collect();
            crate::session_forwards::lan_mark(&binds, true)
        }
    }

    pub fn add_note(&mut self, level: NoteLevel, text: String, cx: &mut Context<Self>) {
        push_note(
            &mut self.notes,
            Note {
                level,
                text,
                action: None,
            },
        );
        cx.notify();
    }

    /// What "Send saved password" would send here now.
    pub(crate) fn saved_password(&self) -> Option<&SavedPassword> {
        self.saved_password.as_ref()
    }

    /// Telnet / serial: offer "Send saved password" for this credential (None hides it).
    pub fn set_saved_password(&mut self, p: Option<SavedPassword>) {
        self.saved_password = p;
    }

    /// "Send saved password" (Telnet / serial, VAULT_R1 §5): one press, one release of the session's credential for
    /// exactly this host over an unencrypted channel, written to the session with a carriage return. The vault
    /// refuses a credential without "may be sent unencrypted" or an explicit host, and any PROD session. The keychain
    /// read runs off the UI thread. This is the only place that sends it: nothing in the output path does.
    fn send_saved_password(
        &mut self,
        _: &SendSavedPassword,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !matches!(
            self.identity,
            Identity::Telnet { .. } | Identity::Serial { .. }
        ) || self._saved_task.is_some()
            || self.secret_locked_out(cx)
        {
            return;
        }
        let Some(p) = self.saved_password.clone() else {
            return;
        };
        if !is_scope_of(&self.identity, &p.host) {
            self.break_note = Some(
                (
                    myxterm_l10n::tr!("Not sent: the session changed meanwhile").into(),
                    true,
                )
                    .into(),
            );
            cx.notify();
            return;
        }
        let prod = self.link.prod();
        let asked = p.clone();
        let read = cx.background_executor().spawn(async move {
            crate::ssh_tab::release_to(
                &p.id,
                &p.still,
                &myxterm_vault::Destination {
                    user: None,
                    host: &p.host,
                    encrypted: false,
                    prod,
                    exact_scope: true,
                    // The user's own command, each time.
                    confirmed: true,
                    in_band: false,
                },
            )
            .map(|r| r.secret)
        });
        let label = self
            .saved_password
            .as_ref()
            .map(|p| p.label.clone())
            .unwrap_or_default();
        self._saved_task = Some(cx.spawn(async move |this, cx| {
            let result = read.await;
            let _ = this.update(cx, |v, cx| {
                v._saved_task = None;
                v.break_note = Some(
                    match result {
                        // Locked since.
                        Ok(_) if v.locked_out(cx) => return,
                        // The session was edited while the vault answered: this password is no longer this pane's.
                        Ok(_)
                            if v.saved_password.as_ref() != Some(&asked)
                                || v.link.prod() != prod =>
                        {
                            (
                                myxterm_l10n::tr!("Not sent: the session changed meanwhile").into(),
                                true,
                            )
                        }
                        Ok(_) if v.slow.is_some() => {
                            v.break_note = Some(slow_paste::busy_note());
                            return cx.notify();
                        }
                        Ok(secret) if !v.exited => {
                            v.session.scroll_to_bottom();
                            v.line_buf.poison();
                            v.alone_line = false;
                            if v.session.write_secret(secret.expose(), None) {
                                (
                                    myxterm_l10n::tr!(
                                        "Sent the saved password of \u{201c}{label}\u{201d}",
                                        label = label
                                    ),
                                    false,
                                )
                            } else {
                                (
                                    myxterm_l10n::tr!("Not sent: the pane takes no input now")
                                        .into(),
                                    true,
                                )
                            }
                        }
                        Ok(_) => (
                            myxterm_l10n::tr!("Not sent: the session ended").into(),
                            true,
                        ),
                        Err(e) => (
                            myxterm_l10n::tr!("Saved password not sent: {e}", e = e),
                            true,
                        ),
                    }
                    .into(),
                );
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// The pane's link state (reconnect bar).
    pub fn link(&self) -> &Link {
        &self.link
    }

    /// Where this pane is in automatic reconnect (issue #327).
    pub fn auto(&self) -> &crate::auto_reconnect::Auto {
        &self.auto
    }

    /// The workspace's scheduler moved this pane (waiting, a try starting, stopped, not automatic).
    pub fn set_auto(&mut self, auto: crate::auto_reconnect::Auto, cx: &mut Context<Self>) {
        if self.auto != auto {
            self.auto = auto;
            cx.notify();
        }
    }

    /// The engine said "signed in, shell open" at least once in this pane (Fable M7).
    pub fn was_up(&self) -> bool {
        self.was_up
    }

    /// How this pane's present attempt went (SESS-112), with what tells one attempt from the next. `None`: still
    /// going, ended by the user, or a kind of session that doesn't say.
    pub(crate) fn attempt_outcome(
        &self,
        cx: &App,
    ) -> Option<(gpui::EntityId, myxterm_sessions::last::Outcome)> {
        let pane = self.auth.as_ref()?;
        let auth = pane.read(cx);
        let how = match auth.failure() {
            _ if auth.connected().is_some() => myxterm_sessions::last::Outcome::Connected,
            Some(f) => crate::workspace::last_view::outcome_of(f)?,
            None => return None,
        };
        Some((pane.entity_id(), how))
    }

    /// How the pane's session ended (Fable M8), once it has.
    pub fn end_kind(&self) -> Option<myxterm_terminal::end::EndKind> {
        #[cfg(test)]
        if self.end_for_test.is_some() {
            return self.end_for_test;
        }
        self.session.end_kind()
    }

    /// Tests: the scheme the pane was last drawn in.
    #[cfg(test)]
    pub(crate) fn drawn_scheme_for_test(&self) -> Option<myxterm_terminal::Scheme> {
        self.palette_key.as_ref().and_then(|k| k.scheme)
    }

    /// Tests: its sign-in card.
    #[cfg(test)]
    pub(crate) fn auth_for_test(&self) -> Option<Entity<AuthPane>> {
        self.auth.clone()
    }

    /// Tests: the link is lost (keepalive timeout) after the pane had signed in, without a real engine.
    #[cfg(test)]
    pub(crate) fn lose_for_test(&mut self, cx: &mut Context<Self>) {
        self.was_up = true;
        self.end_for_test = Some(myxterm_terminal::end::EndKind::Lost);
        self.drop_for_test(cx);
    }

    /// Tests: an automatic try with this token starts in this pane, as `restart` does for it (its session is the
    /// pane's own local shell here).
    #[cfg(test)]
    pub(crate) fn try_for_test(&mut self, token: u64, cx: &mut Context<Self>) {
        self.auto = crate::auto_reconnect::Auto::Trying { token };
        self.unattended = true;
        self.auto_aborted = false;
        self.exited = false;
        cx.notify();
    }

    /// Tests: the automatic try in this pane came up (the engine's "signed in, shell open").
    #[cfg(test)]
    pub(crate) fn auto_up_for_test(&mut self, cx: &mut Context<Self>) {
        self.auto_came_up(cx);
    }

    /// Tests: the bar has been on screen, and the pane without a key, for more than a second.
    #[cfg(test)]
    pub(crate) fn age_bar_for_test(&mut self) {
        self.bar_guard.age_for_test();
    }

    /// Tests: the pane has been held for more than a second and no key was dropped in the last one.
    #[cfg(test)]
    pub(crate) fn age_hold_for_test(&mut self) {
        let back = std::time::Instant::now() - std::time::Duration::from_secs(2);
        self.held_since = self.held_since.map(|_| back);
        self.dropped_at = self.dropped_at.map(|_| back);
    }

    /// Tests: the pane shows `identity` (its session stays the local shell).
    #[cfg(test)]
    pub(crate) fn identity_for_test(&mut self, identity: Identity) {
        self.identity = identity;
    }

    /// Tests: the engine's note with a Reconnect button is there, and the button is pressed.
    #[cfg(test)]
    pub(crate) fn press_reconnect_note_for_test(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        push_note(
            &mut self.notes,
            Note {
                level: NoteLevel::Warn,
                text: "reconnected by itself".into(),
                action: Some(NoteAction::Reconnect),
            },
        );
        self.note_action(self.notes.len() - 1, window, cx);
    }

    /// Tests: whether this pane's session was started unattended and not acknowledged.
    #[cfg(test)]
    pub(crate) fn unattended_for_test(&self) -> bool {
        self.unattended
    }

    /// The result of the automatic try that just ended, once.
    pub fn take_auto_result(&mut self) -> Option<(u64, myxterm_auto_reconnect::Attempt)> {
        self.auto_result.take()
    }

    /// The sign-in pane changed: the engine's "signed in, shell open" is what "up" means (Fable M7). An automatic
    /// try that got there holds input until the user acknowledges (M1).
    fn auto_sign_in_changed(&mut self, cx: &mut Context<Self>) {
        let up = self
            .auth
            .as_ref()
            .is_some_and(|a| a.read(cx).connected().is_some());
        if !up {
            return;
        }
        self.was_up = true;
        self.auto_came_up(cx);
    }

    /// An unattended session came up. A try still running is held and reported; a session whose try was stopped
    /// meanwhile stays held too (its input was never the user's) and is being ended (Fable code review 1).
    fn auto_came_up(&mut self, cx: &mut Context<Self>) {
        if !self.unattended {
            return;
        }
        if let crate::auto_reconnect::Auto::Trying { token } = self.auto {
            self.auto = crate::auto_reconnect::Auto::Held {
                at: crate::reconnect::clock_hhmm(),
            };
            self.held_since = Some(std::time::Instant::now());
            self.auto_base = None;
            cx.emit(TerminalEvent::AutoUp(token));
            cx.emit(TerminalEvent::TitleChanged);
            cx.emit(TerminalEvent::Attention);
            cx.notify();
        }
    }

    /// The scheduler stopped this pane's automatic reconnect (a sibling's failure, a sleep, a budget). A try that is
    /// running is ended too, not only relabelled (Fable code review 1): its session never reaches the user.
    pub fn stop_auto_with(&mut self, auto: crate::auto_reconnect::Auto, cx: &mut Context<Self>) {
        let unacknowledged = self.unattended
            || matches!(
                self.auto,
                crate::auto_reconnect::Auto::Trying { .. }
                    | crate::auto_reconnect::Auto::Held { .. }
            );
        self.set_auto(auto, cx);
        if unacknowledged && !self.exited {
            // Ended here as a Disconnect ends it (a shut-down session reports nothing more), but not "by you": the
            // bar offers R as after any drop.
            self.auto_aborted = true;
            self.session.shut_down();
            self.drop_type_ahead(cx);
            self.auth = None;
            self._auth_events = None;
            #[cfg(unix)]
            {
                self._system = None;
            }
            self.exited = true;
            self.unattended = false;
            self.held_since = None;
            self.link.dropped(Some(
                myxterm_l10n::tr!(ctx = "reconnect bar", "the automatic reconnect was stopped")
                    .into(),
            ));
            cx.emit(TerminalEvent::Exited);
            cx.notify();
        }
    }

    /// This pane's session is an automatic try that was stopped while it ran: its end is not a result, and nothing
    /// it reports later starts another try. Until the next start.
    pub fn auto_aborted(&self) -> bool {
        self.auto_aborted
    }

    /// The session ended: an automatic try that never came up records how it went (Fable M8), and a pane that came
    /// back by itself is no longer waiting to be acknowledged.
    fn auto_session_ended(&mut self, cx: &App) {
        use crate::auto_reconnect::{Auto, attempt_of};
        self.unattended = false;
        self.held_since = None;
        if self.auto_aborted {
            return;
        }
        match self.auto {
            Auto::Trying { token } => {
                let auth = self.auth.as_ref().map(|a| a.read(cx));
                let attempt = attempt_of(
                    auth.and_then(|a| a.needs_user()),
                    auth.and_then(|a| a.failure()),
                    self.session.end_kind(),
                );
                self.auto_result = Some((token, attempt));
                self.auto = Auto::Off;
            }
            Auto::Held { .. } => self.auto = Auto::Off,
            _ => {}
        }
    }

    /// The user acknowledged a pane that came back by itself: input reaches the new shell again (Fable M1).
    fn acknowledge_auto(&mut self, cx: &mut Context<Self>) {
        if matches!(self.auto, crate::auto_reconnect::Auto::Held { .. }) {
            self.auto = crate::auto_reconnect::Auto::Off;
            self.unattended = false;
            self.held_since = None;
            cx.emit(TerminalEvent::AutoChanged);
            cx.emit(TerminalEvent::TakenBack);
            cx.notify();
        }
    }

    /// Stop or Esc while the next automatic try waits: the pane leaves automatic mode; R works as always.
    fn stop_auto(&mut self, cx: &mut Context<Self>) {
        if matches!(self.auto, crate::auto_reconnect::Auto::Waiting { .. }) {
            self.auto = crate::auto_reconnect::Auto::Off;
            cx.emit(TerminalEvent::AutoChanged);
            cx.notify();
        }
    }

    /// The reconnect bar's Tab stops in order: Stop while an automatic try waits, then Reconnect, Duplicate, Close.
    fn bar_handles(&self) -> Vec<FocusHandle> {
        let mut v = Vec::with_capacity(self.bar_focus.len() + 1);
        if matches!(self.auto, crate::auto_reconnect::Auto::Waiting { .. }) {
            v.push(self.stop_focus.clone());
        }
        // A files-only tab has no "Duplicate".
        let skip = self.carries_files().then_some(1);
        v.extend(
            (self.bar_focus.iter().enumerate())
                .filter(|(i, _)| Some(*i) != skip)
                .map(|(_, h)| h.clone()),
        );
        if self.failed_step().is_some() {
            v.push(self.details_focus.clone());
        }
        v
    }

    /// Which hop and step the current attempt failed at, in words (SSH-002).
    fn failed_step(&self) -> Option<String> {
        crate::conn_details::headline(&self.record.as_ref()?.snapshot()?)
    }

    /// The built-in engine makes this pane's connection, so its steps are known.
    pub fn steps_known(&self) -> bool {
        self.built_in
    }

    /// This pane's last attempts, newest first (SSH-002).
    pub fn attempts(&self) -> Vec<myxterm_ssh::timeline::Attempt> {
        let now = self.record.as_ref().and_then(|r| r.snapshot());
        now.into_iter()
            .chain(self.past_attempts.iter().cloned())
            .collect()
    }

    /// A reconnect-bar action: the bar's buttons, or "Reconnect this tab" from the tab menu. PROD arms first.
    pub fn press(&mut self, ask: Ask, cx: &mut Context<Self>) -> Press {
        let p = self.link.press(ask);
        self.apply_press(p, cx);
        p
    }

    /// Keys while one of the reconnect bar's buttons has focus: Tab / Shift+Tab move between the buttons and back to
    /// the terminal, Esc returns to the terminal, R and N work as in the terminal. Enter and Space press the focused
    /// button (its own click), never anything else.
    fn bar_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let handles = self.bar_handles();
        let Some(i) = handles.iter().position(|h| h.is_focused(window)) else {
            return;
        };
        let k = &ev.keystroke;
        if k.modifiers.platform || k.modifiers.control || k.modifiers.alt {
            return;
        }
        match k.key.as_str() {
            "tab" => {
                let next = crate::reconnect::bar_tab(Some(i), k.modifiers.shift, handles.len());
                match next {
                    Some(j) => window.focus(&handles[j], cx),
                    None => window.focus(&self.focus, cx),
                }
            }
            "escape" => {
                // Esc from a focused bar button stops a waiting automatic reconnect too (Fable M13).
                self.stop_auto(cx);
                window.focus(&self.focus, cx);
            }
            "r" | "n" => {
                self.bar_press_key(&k.key, k.modifiers.shift, crate::held_key::held(ev, cx), cx);
                window.focus(&self.focus, cx);
            }
            // A typed line whose Tab came here: the keyboard goes back, so its Enter presses no button.
            t if t.chars().count() == 1 => {
                self.bar_guard.typed(std::time::Instant::now());
                self.link.disarm();
                window.focus(&self.focus, cx);
            }
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    /// Open all on an ended pane's session (BUG-085): starts its reconnect as its bar's Reconnect would. The caller
    /// never does this for PROD (that needs the pane's own second press).
    pub fn begin_reconnect(&mut self, cx: &mut Context<Self>) -> Option<crate::reconnect::Request> {
        let req = self.link.begin();
        self.bar_guard.gone();
        cx.notify();
        req
    }

    /// An rsh tab: connecting again sends its command again.
    fn runs_one_command(&self) -> bool {
        matches!(&self.identity, Identity::Rlogin(p) if p.is_command())
    }

    /// A key in the ended pane, by its name or as committed text. Only one that isn't part of typing reaches the bar
    /// ([`crate::reconnect::KeyGuard`]); a held key does nothing.
    fn bar_press_key(
        &mut self,
        key: &str,
        shift: bool,
        held: bool,
        cx: &mut Context<Self>,
    ) -> Press {
        let now = std::time::Instant::now();
        // What was typed into an rsh tab as its command ended must not run the command again: only its button does.
        let bar_key = !self.runs_one_command()
            && (matches!(key, "r" | "enter") || (key == "n" && !self.carries_files()));
        let armed = self.link.armed().is_some();
        let admitted = !held && bar_key && self.bar_guard.admits(now, armed);
        self.bar_guard.typed(now);
        if held {
            return Press::Ignored;
        }
        if bar_key && !admitted {
            self.link.disarm();
            cx.notify();
            return Press::Ignored;
        }
        if !bar_key {
            self.link.disarm();
        }
        if matches!(key, "r" | "enter" | "n") && !bar_key {
            return Press::Ignored;
        }
        let p = self.link.key_with(key, shift);
        self.apply_press(p, cx);
        p
    }

    fn apply_press(&mut self, p: Press, cx: &mut Context<Self>) {
        // Any bar action ends automatic mode for this pane (issue #327): the user is here now.
        if matches!(p, Press::Run(_)) && self.auto != crate::auto_reconnect::Auto::Off {
            self.auto = crate::auto_reconnect::Auto::Off;
            cx.emit(TerminalEvent::AutoChanged);
        }
        match p {
            Press::Run(Ask::Reconnect) => {
                if let Some(req) = self.link.begin() {
                    self.bar_guard.gone();
                    cx.emit(TerminalEvent::ReconnectRequested(req));
                }
            }
            Press::Run(Ask::Duplicate) => cx.emit(TerminalEvent::DuplicateRequested),
            Press::Run(Ask::Close) => cx.emit(TerminalEvent::CloseRequested),
            Press::Armed(_) | Press::Ignored => {}
        }
        cx.notify();
    }

    /// Starts the pane's next session (SSH-012) in place of the ended one, with the same grid size. The earlier
    /// scrollback is carried over as plain text under a "— reconnect HH:MM —" line; nothing is sent to the new
    /// session. The earlier session, its sign-in pane and its find state are dropped.
    pub fn restart(
        &mut self,
        launch: Launch,
        identity: Identity,
        cx: &mut Context<Self>,
    ) -> std::io::Result<()> {
        self.start_next(launch, identity, None, cx)
    }

    /// TEAM-001: the pane's session only asks ssh what it would do ([`crate::teams_gate`]); `launch` follows when nothing
    /// speaks against it.
    fn wait_for_config(
        &mut self,
        launch: Launch,
        prelude: Vec<u8>,
        fine: futures::channel::oneshot::Receiver<()>,
        hold: crate::teams_gate::Hold,
        cx: &mut Context<Self>,
    ) {
        let id = self.sessions;
        self.waiting = Some(crate::teams_gate::Waiting {
            id,
            launch,
            prelude,
            hold,
        });
        cx.spawn(async move |this, cx| {
            if fine.await.is_ok() {
                let _ = this.update(cx, |v, cx| v.config_is_fine(id, cx));
            }
        })
        .detach();
    }

    /// The session that waited gives its place to ssh. Nothing of it is kept, and nobody hears of a second start.
    fn config_is_fine(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(w) = self.waiting.take_if(|w| w.id == id) else {
            return; // Disconnected or started anew meanwhile.
        };
        let started = self.start_next(w.launch, self.identity.clone(), Some(w.prelude), cx);
        drop(w.hold);
        if let Err(e) = started {
            self.exited = true;
            self.link.dropped(Some(e.to_string()));
            cx.emit(TerminalEvent::Exited);
            cx.notify();
        }
    }

    /// [`Self::restart`]. `asked`: ssh has said what it would do, and this is what the pane showed above the question.
    fn start_next(
        &mut self,
        launch: Launch,
        identity: Identity,
        asked: Option<Vec<u8>>,
        cx: &mut Context<Self>,
    ) -> std::io::Result<()> {
        self.waiting = None;
        let first = asked.is_none();
        let hhmm = crate::reconnect::clock_hhmm();
        let automatic = matches!(self.auto, crate::auto_reconnect::Auto::Trying { .. });
        self.unattended = automatic;
        self.auto_aborted = false;
        let marker = crate::reconnect::marker(&identity, &hhmm, automatic);
        let transcript = if automatic {
            self.auto_base
                .get_or_insert_with(|| self.session.transcript())
                .clone()
        } else {
            self.auto_base = None;
            self.session.transcript()
        };
        let prelude =
            asked.unwrap_or_else(|| myxterm_terminal::reconnect_prelude(&transcript, &marker));
        let question = match &launch {
            Launch::Pty(cmd) if first => crate::teams_gate::question(cmd, &identity),
            #[cfg(unix)]
            Launch::SystemSsh { cmd, .. } if first => crate::teams_gate::question(cmd, &identity),
            _ => None,
        };
        let (launch, wait) = match question {
            Some(q) => (
                Launch::Stream(q.spec),
                Some((launch, prelude.clone(), q.fine, q.hold)),
            ),
            None => (launch, None),
        };
        let waits = wait.is_some();
        let size = self.session.size();
        let (inbox, notify) = notice_inbox();
        #[cfg(unix)]
        let mut system = None;
        let mut mosh = None;
        let (session, auth) = match launch {
            Launch::Mosh(start) => {
                mosh = Some((start.live, start.news));
                (
                    Session::spawn_stream_seeded(start.spec, size, &prelude, notify)?,
                    Some((start.requests, start.prod)),
                )
            }
            Launch::Pty(mut cmd) => {
                if matches!(identity, Identity::Local { .. }) {
                    let keep = self.history.take();
                    self.history = crate::workspace::give_history(&mut cmd, keep, cx);
                }
                (start_program(&cmd, size, &prelude, notify, cx)?, None)
            }
            #[cfg(unix)]
            Launch::SystemSsh { cmd, plan } => {
                system = Some(plan);
                (start_program(&cmd, size, &prelude, notify, cx)?, None)
            }
            Launch::Stream(spec) => (
                Session::spawn_stream_seeded(spec, size, &prelude, notify)?,
                None,
            ),
            Launch::Engine {
                spec,
                requests,
                prod,
            } => (
                Session::spawn_stream_seeded(spec, size, &prelude, notify)?,
                Some((requests, prod)),
            ),
        };
        // The old inbox goes with its task, so a late notice from the old session can't reach this one.
        self._io = Self::pump(inbox, cx);
        self.session = session;
        self.mosh = mosh.map(|(live, news)| crate::mosh_tab::Seat::new(live, news, cx));
        // A saved password still being read was asked for the earlier connection.
        self._saved_task = None;
        watch_words::watch(&self.session);
        self.lock_session();
        self.slow = None;
        self.session.set_line_times(self.line_times);
        // Armed for the session that ended; the new one starts without it.
        self.quiet_timer = None;
        self.bell_reset();
        self.title_rest = None;
        self.sessions += 1;
        self.upload_session_over(cx);
        self.attach_zmodem(cx);
        self.type_ahead.discard();
        if let Some(a) = self.record.take().and_then(|r| r.snapshot()) {
            self.past_attempts.push_front(a);
            self.past_attempts.truncate(crate::conn_details::KEPT - 1);
        }
        self.built_in = false;
        self.auth = None;
        self.opened = std::time::Instant::now();
        self._auth_events = None;
        #[cfg(unix)]
        {
            // The earlier ssh's askpass thread stops; the new one gets its own.
            self._system = None;
            if let Some(plan) = system {
                self.start_system_sign_in(*plan, cx);
            }
        }
        if let Some((requests, prod)) = auth {
            self.attach_auth(requests, prod, false, cx);
        }
        self.title = identity.default_title();
        self.notes = initial_notes(&identity);
        self.identity = identity;
        self.x_offer = false;
        self.look_for_x_server(cx);
        self.tint_inputs = self.tint_inputs.wrapping_add(1);
        self.relevel_command_note();
        self.exited = false;
        self.left_at = None;
        self.suggest_reset();
        self.cwd = None;
        self.break_note = None;
        self.alone_line = false;
        self.line_buf = Default::default();
        (self.prompt, self.at_mark, self.asked) = (None, true, None);
        self.key_replaced = self.key_replaced.take().filter(|(_, up)| !up);
        self.openssh_changed = false;
        self.pending_paste = None;
        self.marked = None;
        if let Some(bar) = &self.find {
            bar.update(cx, |b, cx| b.set_result(None, cx));
        }
        self.link.started();
        // A running log continues on the new session: in a new file, or for an appending log in the same file
        // (SESSION_LOGGING_R1 M2: "if the file exists" applies once per pane, never to its own earlier file).
        // A session that only waits for ssh's answer (TEAM-001) has nothing to log: the next one goes on with it.
        let (old, later) = if waits {
            (None, None)
        } else {
            (self.log.take(), self.log_later.take())
        };
        if let Some(old) = old {
            let (mut settings, names, forced) =
                (old.settings.clone(), old.names.clone(), old.forced);
            if settings.if_exists == myxterm_sessions::LogIfExists::Append {
                settings.resume = old.path.clone();
            }
            drop(old);
            if let Err(e) = self.start_logging(&settings, names, forced, cx) {
                cx.emit(TerminalEvent::Log(crate::session_log::Tell::Warn(e)));
            }
        } else if let Some((settings, names, forced)) = later
            && let Err(e) = self.start_logging(&settings, names, forced, cx)
        {
            cx.emit(TerminalEvent::Log(crate::session_log::Tell::Warn(e)));
        }
        if let Some((launch, prelude, fine, hold)) = wait {
            self.wait_for_config(launch, prelude, fine, hold, cx);
        }
        self.recording_goes_on(cx);
        // A try with nobody there doesn't mark the tab each time (S13); coming back does (`auto_came_up`).
        if !automatic && first {
            cx.emit(TerminalEvent::TitleChanged);
            cx.emit(TerminalEvent::Attention);
        }
        cx.notify();
        Ok(())
    }

    /// Starts logging what this pane receives (TERM-014). The file is created off the UI thread; the strip shows LOG
    /// once it is open, or the failure. Demo mode never logs. With "lock input on failure", the session's input
    /// lock is set by the logger itself the moment a write fails, so no keystroke slips through before the UI hears.
    pub fn start_logging(
        &mut self,
        settings: &crate::app_settings::LogSettings,
        names: myxterm_sessionlog::Names,
        forced: bool,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        crate::app_settings::logging_allowed().map_err(str::to_string)?;
        if self.waiting.is_some() {
            self.log_later = Some((settings.clone(), names, forced));
            return Ok(());
        }
        if self.identity.is_built_in_mosh() {
            return Err(crate::mosh_tab::no_log().into());
        }
        if !self.session.can_observe_output() {
            return Err(myxterm_l10n::tr!(
                "Can't log this pane: output of local shells can't be logged on this platform yet."
            )
            .into());
        }
        self.end_log();
        let config = settings.config(Some(self.session.input_lock()))?;
        let (tx, mut rx) = futures::channel::mpsc::unbounded::<myxterm_sessionlog::Event>();
        let logger = myxterm_sessionlog::start(config, names.clone(), move |e| {
            let _ = tx.unbounded_send(e);
        })
        .map_err(|e| myxterm_l10n::tr!("Can't start logging: {e}", e = e))?;
        // Plain logs join soft-wrapped rows and apply a shell's redraw to the right row: they need the width, before
        // the first chunk and after every resize.
        logger.set_columns(self.session.size().cols);
        let mut tap = logger.tap();
        self.session
            .set_output_sink(Some(Box::new(move |b: &[u8]| tap.observe(b))))
            .map_err(|e| myxterm_l10n::tr!("Can't start logging: {e}", e = e))?;
        let events = cx.spawn(async move |this, cx| {
            while let Some(e) = rx.next().await {
                if this.update(cx, |v, cx| v.on_log_event(e, cx)).is_err() {
                    break;
                }
            }
        });
        self.log = Some(PaneLog {
            logger,
            settings: settings.clone(),
            names,
            state: crate::session_log::LogState::Starting,
            path: None,
            forced,
            _events: events,
        });
        cx.notify();
        Ok(())
    }

    /// Stops logging (queued output is still written). Refused when a policy requires logging on this pane.
    pub fn stop_logging(&mut self, cx: &mut Context<Self>) -> Result<(), String> {
        if self.log.as_ref().is_some_and(|l| l.forced) {
            return Err(myxterm_l10n::tr!(
                safety,
                "Logging can't be stopped: a policy requires it for production sessions."
            )
            .into());
        }
        self.end_log();
        cx.notify();
        Ok(())
    }

    /// After a failure: a new file, and input flows again once it is open.
    pub fn retry_logging(&mut self, cx: &mut Context<Self>) {
        if let Some(l) = &mut self.log {
            l.logger.retry();
            cx.notify();
        }
    }

    fn end_log(&mut self) {
        if let Some(l) = self.log.take() {
            let _ = self.session.set_output_sink(None);
            drop(l);
            // Stopping resolves a failure: whatever the logger locked is unlocked.
            self.session
                .input_lock()
                .store(false, std::sync::atomic::Ordering::Release);
        }
    }

    fn on_log_event(&mut self, e: myxterm_sessionlog::Event, cx: &mut Context<Self>) {
        let (state, tell) = crate::session_log::on_event(&e);
        if let Some(l) = self.log.as_mut()
            && let myxterm_sessionlog::Event::Opened { path }
            | myxterm_sessionlog::Event::Rotated { path }
            | myxterm_sessionlog::Event::Resumed { path, .. } = &e
        {
            l.path = Some(path.clone());
        }
        if let (Some(l), Some(s)) = (self.log.as_mut(), state) {
            l.state = s;
        }
        if let Some(t) = tell {
            cx.emit(TerminalEvent::Log(t));
        }
        cx.notify();
    }

    /// The pane's log state, when logging.
    pub fn log_state(&self) -> Option<&crate::session_log::LogState> {
        self.log.as_ref().map(|l| &l.state)
    }

    /// The user ended this pane's session (tab menu Disconnect): the process or connection is closed, the screen
    /// stays, and the reconnect bar shows "disconnected by you". Never reconnects by itself.
    pub fn disconnect(&mut self, cx: &mut Context<Self>) {
        if self.exited {
            return;
        }
        // TEAM-001: nor does the ssh start that was still asked about.
        self.waiting = None;
        self.session.shut_down();
        self.drop_type_ahead(cx);
        self.auth = None;
        self._auth_events = None;
        // System OpenSSH: the askpass thread and its socket stop with the ssh they answer (VAULT-101).
        #[cfg(unix)]
        {
            self._system = None;
        }
        self.exited = true;
        self.link.disconnected_by_user();
        cx.emit(TerminalEvent::Exited);
        cx.emit(TerminalEvent::Attention);
        cx.notify();
    }

    /// The reconnect couldn't be started: the bar shows why and offers it again.
    pub fn reconnect_failed(&mut self, error: String, cx: &mut Context<Self>) {
        self.link.failed(error);
        cx.notify();
    }

    /// A sign-in card waits in this pane (the tab shows a badge; the card never takes focus from another tab).
    /// How far this pane got since it was started, for the bulk-connect queue (RC2 S12.07).
    pub fn queue_state(&self, cx: &App) -> crate::cold::PaneState {
        crate::cold::PaneState {
            exited: self.exited,
            by_user: self.link.is_by_user(),
            attention: self.zmodem_attention() || self.mosh_asks(),
            auth: self.auth.as_ref().map(|a| a.read(cx).sign_in_facts()),
            unreported_ssh: matches!(self.identity, Identity::Ssh(_) | Identity::Mosh { .. }),
            age: self.opened.elapsed(),
        }
    }

    pub fn needs_attention(&self, cx: &App) -> bool {
        self.auth
            .as_ref()
            .is_some_and(|a| a.read(cx).needs_attention())
            || self.agent_attention()
            || self.zmodem_attention()
            || self.mosh_asks()
    }

    /// Until a built-in-engine shell is open, typed input is dropped, never queued for the remote shell (a password
    /// typed into the terminal instead of the card must not reach the shell later).
    fn input_blocked(&self, cx: &App) -> bool {
        // Issue #327 (Fable M1, M2): also while an automatic reconnect runs or waits to be acknowledged, so the pane
        // is out of multi-input then too.
        self.auto.holds_input()
            || self.unattended
            || self.sudo.0.holds(std::time::Instant::now())
            || self
                .auth
                .as_ref()
                .is_some_and(|a| a.read(cx).blocks_input())
    }

    /// Keys typed while [`Self::input_blocked`]: kept for the shell while the engine connects without a card
    /// (BUG-083); otherwise dropped. Returns whether they were kept. Never kept when the session runs a remote command:
    /// its first reader is that command (for `sudo -i` / `su -`, a password prompt), not a shell
    /// (BUILTIN_REMOTE_CMD_R1 M1).
    fn hold_type_ahead(&mut self, bytes: &[u8], cx: &mut Context<Self>) -> bool {
        let fate = self.auth.as_ref().map(|a| a.read(cx).type_ahead());
        if !self.exited
            && fate == Some(TypeAheadFate::Hold)
            && (remote_command(&self.identity).is_some() || self.identity.container().is_some())
        {
            self.drop_type_ahead(cx);
            self.cut = Some(std::time::Instant::now());
            self.add_note(NoteLevel::Info, remote_command_type_ahead().into(), cx);
            return false;
        }
        if self.exited || fate != Some(TypeAheadFate::Hold) {
            self.drop_type_ahead(cx);
            return false;
        }
        // The rest of a line typed at the old shell never runs in a new PROD one (Fable FEWER_STEPS_R1, P3 M2).
        if self.link.prod() && self.link.attempts() > 0 {
            self.drop_type_ahead(cx);
            self.cut = Some(std::time::Instant::now());
            self.add_note(NoteLevel::Info, prod_reconnect_type_ahead().into(), cx);
            return false;
        }
        self.type_ahead.hold(bytes);
        true
    }

    /// The sign-in moved: kept type-ahead goes to the shell once it is open, or is dropped for good if a card came up
    /// or the attempt failed.
    fn settle_type_ahead(&mut self, cx: &mut Context<Self>) {
        if self.type_ahead.is_empty() {
            return;
        }
        match self.auth.as_ref().map(|a| a.read(cx).type_ahead()) {
            Some(TypeAheadFate::Hold) => {}
            Some(TypeAheadFate::Send) if !self.exited => {
                let (bytes, over) = self.type_ahead.take();
                if !bytes.is_empty() {
                    self.session.scroll_to_bottom();
                    if bytes.contains(&b'\r') {
                        self.suggest_line_sent(&bytes, None, false);
                    }
                    self.line_buf.poison();
                    let _ = self.line_buf.feed(&bytes, || None);
                    self.count_input();
                    self.session.write(bytes);
                }
                if over > 0 {
                    self.add_note(
                        NoteLevel::Info,
                        myxterm_l10n::trn!(
                            n = over,
                            one = "{n} typed character was not sent: more was typed while connecting than is kept.",
                            other = "{n} typed characters were not sent: more was typed while connecting than is kept."
                        ),
                        cx,
                    );
                }
            }
            _ => self.drop_type_ahead(cx),
        }
    }

    /// Drops kept type-ahead, never to be sent; the pane says how much there was.
    fn drop_type_ahead(&mut self, cx: &mut Context<Self>) {
        let n = self.type_ahead.discard();
        if n > 0 {
            self.add_note(NoteLevel::Info, type_ahead_note(n), cx);
        }
    }

    /// Typed input was just dropped by [`Self::input_blocked`]: if a sign-in card is up, that was type-ahead, and the
    /// card's guard counts it (no key decides the card while typing goes on) and says typing was paused (BUG-066).
    fn input_held_back(&mut self, cx: &mut Context<Self>) {
        let now = std::time::Instant::now();
        if self.sudo.0.holds(now) {
            let asks = self.sudo.0.is_on();
            self.sudo.0.held_back(now);
            if !std::mem::replace(&mut self.sudo.1, true) {
                let text = if asks {
                    myxterm_l10n::tr!(
                        "sudo is being asked for Files as root. Until that is done, nothing you type in the terminal is sent."
                    )
                } else {
                    myxterm_l10n::tr!(
                        "What you typed right after sudo's question was not sent to the terminal: it could be part of a password. Stop typing for a second, then the terminal takes it again."
                    )
                };
                self.add_note(NoteLevel::Info, text.into(), cx);
            }
        }
        if let Some(a) = self.auth.clone() {
            a.update(cx, |a, cx| a.typing_held_back(cx));
        }
    }

    /// Files as root of this pane began or ended a start, or something else about it changed.
    pub(crate) fn set_sudo_asked(
        &mut self,
        asked: myxterm_files::root::SudoAsked,
        cx: &mut Context<Self>,
    ) {
        if !asked.is_on() {
            self.sudo.1 = false;
        }
        // One that just ended still holds back the rest of a word (check P3), also when nothing is left of it.
        if asked.is_on() || !self.sudo.0.holds(std::time::Instant::now()) {
            self.sudo.0 = asked;
        }
        cx.emit(TerminalEvent::Attention);
        cx.notify();
    }

    pub fn title(&self) -> &str {
        &self.title
    }

    /// Whether the terminal has a selection with text in it (the context menu's Copy row, issue #391). Read when
    /// the menu opens, not per frame.
    pub(crate) fn has_selection(&self) -> bool {
        self.session.has_selection() && self.session.selection_text().is_some_and(|t| !t.is_empty())
    }

    /// Where the Menu key opens the pane's menu: under the text cursor's cell (window coordinates).
    fn menu_key_point(&self) -> Option<Point<Pixels>> {
        let b = self.bounds?;
        let (col, row) = self.last_cursor.unwrap_or((0, 0));
        let (cw, lh) = self.cell;
        Some(point(
            b.origin.x + self.pad.0 + cw * f32::from(col),
            b.origin.y + self.pad.1 + lh * (f32::from(row) + 1.0),
        ))
    }

    /// The name of this local shell's own history file, if it has one (discussion #473).
    pub(crate) fn history(&self) -> Option<&str> {
        self.history.as_deref()
    }

    pub fn identity(&self) -> &Identity {
        &self.identity
    }

    /// The folder a new or reopened local shell should start in: the one this shell reported, when that is on this
    /// machine (a remote shell inside it reports its own), else the one the system says it is in (discussion #473).
    pub fn local_folder(&self) -> Option<String> {
        self.cwd
            .as_ref()
            .filter(|d| {
                let host = gethostname::gethostname().to_string_lossy().into_owned();
                !d.path.is_empty() && crate::cold::cwd_is_local(&d.host, &host)
            })
            .map(|d| d.path.clone())
            .or_else(|| {
                self.session
                    .child_folder()
                    .filter(|p| p.is_dir())
                    .and_then(|p| p.into_os_string().into_string().ok())
            })
    }

    /// The last directory the shell reported with OSC 7, if any (unverified: the host is the shell's claim).
    pub fn cwd(&self) -> Option<&myxterm_terminal::WorkingDir> {
        self.cwd.as_ref()
    }

    /// A mouse press in the terminal started a text selection (tests: a press on a divider must never do this).
    #[cfg(test)]
    pub(crate) fn is_selecting(&self) -> bool {
        self.selecting
    }

    /// Tests: the remote shell ended (`exit`).
    #[cfg(test)]
    pub(crate) fn exit_for_test(&mut self, cx: &mut Context<Self>) {
        self.end_for_test = Some(myxterm_terminal::end::EndKind::Exited);
        self.drop_for_test(cx);
    }

    /// Tests: a question of the sign-in comes up in the pane now.
    #[cfg(test)]
    pub(crate) fn ask_for_test(&mut self, card: myxterm_sshterm::Card, cx: &mut Context<Self>) {
        let auth = self.auth.clone().expect("an SSH pane");
        auth.update(cx, |a, cx| a.ask_for_test(card, cx));
        cx.notify();
    }

    /// Tests: a line has just gone to the program.
    #[cfg(test)]
    pub(crate) fn typed_for_test(&mut self) {
        self.typed_at = Some(std::time::Instant::now());
        self.left_at = self.typed_at;
    }

    /// Tests: the last key is a while ago.
    #[cfg(test)]
    pub(crate) fn long_since_typed_for_test(&mut self) {
        self.left_at = self.left_at.map(|at| at - ENDED_BY_USER);
    }

    /// Tests: the program ends like this.
    #[cfg(test)]
    pub(crate) fn end_for_test(
        &mut self,
        kind: myxterm_terminal::end::EndKind,
        reason: &str,
        cx: &mut Context<Self>,
    ) {
        self.end_for_test = Some(kind);
        self.exited = true;
        self.stays = false;
        self.link.dropped(Some(reason.into()));
        cx.emit(TerminalEvent::Exited);
    }

    /// Tests: the connection drops as it does when the transport fails ("Connection lost"), without a real one.
    #[cfg(test)]
    pub(crate) fn drop_for_test(&mut self, cx: &mut Context<Self>) {
        self.exited = true;
        self.auto_session_ended(cx);
        self.link.dropped(Some("connection lost".into()));
        cx.emit(TerminalEvent::Exited);
        cx.notify();
    }

    pub fn exited(&self) -> bool {
        self.exited
    }

    /// This is the sign-in and the connection of a files-only tab, drawn inside it (SFTP-110): no pane of a split, and
    /// there is no terminal to copy or to send files to.
    pub(crate) fn carries_files(&self) -> bool {
        matches!(&self.identity, Identity::Ssh(t) if t.files.is_some())
    }

    /// What its notes say, for the files-only tab that hides it once the files are there.
    pub(crate) fn note_texts(&self) -> Vec<String> {
        self.notes.iter().map(|n| n.text.clone()).collect()
    }

    /// Whether this pane is ADMIN (issue #360): a local shell whose own token was elevated (or unreadable) when it
    /// started. Read from the session, so a restarted shell answers for its new process.
    pub fn admin(&self) -> bool {
        #[cfg(test)]
        if let Some(admin) = self.admin_override {
            return admin;
        }
        crate::admin::pane_admin(
            matches!(self.identity, Identity::Local { .. }),
            self.session.shell_token(),
        )
    }

    /// Tests: the forwards this pane reports (issue #335), as if its engine had published them.
    #[cfg(test)]
    pub(crate) fn set_forwards_for_test(&mut self, f: myxterm_sshterm::Forwards) {
        self.forwards_override = Some(f);
    }

    /// Tests: what a fake token says about this pane.
    #[cfg(test)]
    pub(crate) fn set_admin_for_test(&mut self, admin: bool) {
        self.admin_override = Some(admin);
    }

    /// Tests: a paste as ⌘V / Ctrl+Shift+V or a mouse paste makes it (all go through `paste_text`).
    #[cfg(test)]
    pub(crate) fn paste_for_test(&mut self, text: &str, cx: &mut Context<Self>) {
        self.paste_text(Some(text.to_string()), cx);
    }

    /// Tests: Esc on the paste card (nothing sent).
    #[cfg(test)]
    pub(crate) fn cancel_paste_for_test(&mut self) {
        self.pending_paste = None;
    }

    /// Tests: the paste waiting on the card: (text, PROD, ADMIN).
    #[cfg(test)]
    pub(crate) fn pending_paste_for_test(&self) -> Option<(String, bool, bool)> {
        self.pending_paste
            .as_ref()
            .map(|p| (p.text.clone(), p.prod, p.admin))
    }

    /// The shell's process id when this is a live local shell (for the idle check at close, S3.01).
    pub fn local_shell_pid(&self) -> Option<u32> {
        if self.exited || !matches!(self.identity, Identity::Local { .. }) {
            return None;
        }
        self.session.child_pid()
    }

    /// Multi-input membership (MULTI_HOST_SPLIT.md §2.1): the only multi-input state the view keeps. A pane that
    /// leaves the group drops a mirrored paste still waiting on its card: that text came from the group.
    pub fn set_member(&mut self, member: bool, cx: &mut Context<Self>) {
        if self.member != member {
            // A suggestion on screen goes at once.
            cx.notify();
        }
        self.member = member;
        if !member && self.pending_paste.as_ref().is_some_and(|p| p.mirrored) {
            self.pending_paste = None;
            // Never silently (Fable A1 review S5): the card it waited on is gone, so say what happened to it.
            self.break_note = Some(StripNote::new(
                myxterm_l10n::tr!(
                    safety,
                    "A paste from multi-input was dropped, not sent: this pane left the group"
                ),
                true,
            ));
            cx.notify();
        }
    }

    /// What this pane's multi-input control shows (MULTI_HOST_SPLIT.md §3b); `None` hides it.
    pub fn set_multi_input(
        &mut self,
        shown: Option<crate::multi_input::Shown>,
        cx: &mut Context<Self>,
    ) {
        if self.mi != shown {
            self.mi = shown;
            if shown.is_none() {
                self.mi_hitbox.borrow_mut().take();
            }
            cx.notify();
        }
    }

    /// Whether a press at `pos` (window coordinates) lands on this pane's multi-input control as drawn in the frame
    /// on screen: hit-tested, so an overlay drawn over the control, or the part of it a narrow pane clips, doesn't
    /// count (Fable A2 review S1).
    pub fn multi_input_control_at(&self, pos: Point<Pixels>, window: &Window) -> bool {
        self.mi.is_some()
            && self
                .mi_hitbox
                .borrow()
                .as_ref()
                .is_some_and(|h| h.is_hovered_at(pos, window))
    }

    /// Whether this pane's multi-input control has the keyboard.
    pub fn multi_input_control_focused(&self, window: &Window) -> bool {
        self.mi.is_some() && self.mi_focus.is_focused(window)
    }

    /// Moves the keyboard to this pane's multi-input control (the palette's include for a PROD or ADMIN pane: the
    /// two presses that include it are then Enter on the control). Only on the user's own act.
    pub fn focus_multi_input_control(&self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.mi.is_none() {
            return false;
        }
        window.focus(&self.mi_focus, cx);
        true
    }

    /// Whether this pane can take input now, and if not why (Fable M3): asked at the moment of use on the sending
    /// pane (before reporting a keystroke for the others) and on every receiving one, and by the multi-input strip.
    /// Not when the session ended, while a sign-in card holds input, or while input is dropped: the session log's
    /// input lock (a failed log with "lock input on failure") or an in-band transfer that owns the wire.
    pub fn liveness(&self, cx: &App) -> crate::multi_input::Live {
        crate::multi_input::Live::of(
            self.exited,
            self.input_blocked(cx),
            self.session.input_dropped(),
        )
    }

    /// What the Ready strip may say about this pane's sign-in (Fable MI-B M1): signed in only on a positive fact.
    pub fn sign_in(&self, cx: &App) -> crate::open_split::SignIn {
        use crate::open_split::SignIn;
        if self.liveness(cx) != crate::multi_input::Live::Yes {
            return SignIn::Waiting;
        }
        match &self.identity {
            Identity::Local { .. } => SignIn::Done,
            Identity::Ssh(_) if self.vouching().is_some_and(|a| a.read(cx).signed_in()) => {
                SignIn::Done
            }
            _ => SignIn::InTerminal,
        }
    }

    /// [`Self::liveness`] is `Yes`.
    pub fn can_take_input(&self, cx: &App) -> bool {
        self.liveness(cx) == crate::multi_input::Live::Yes
    }

    /// A held press must end even when its release never reaches this pane (review F2): on blur (another pane or
    /// tab, a card) and when the window goes to the background. Bound to the window that shows the pane.
    fn bind_mouse_subs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.mouse_subs.clear();
        self.mouse_subs
            .push(cx.on_blur(&self.focus, window, |v, window, cx| {
                v.end_mouse_press(cx);
                v.tell_focus(window, cx);
            }));
        (self.mouse_subs).push(cx.on_focus(&self.focus, window, |v, window, cx| {
            v.agent_focused();
            v.tell_focus(window, cx)
        }));
        self.mouse_subs
            .push(cx.observe_window_activation(window, |v, window, cx| {
                if window.is_window_active() {
                    v.raised_at = Some(cx.background_executor().now());
                } else {
                    v.end_mouse_press(cx);
                }
                v.tell_focus(window, cx);
            }));
    }

    /// Issue #342 (Fable M5): the pane is about to be shown by another window. Runs while the old window still
    /// shows it: a held mouse press ends, and nothing stays bound to the old window (the blur and activation
    /// listeners, the find bar's events). The session is not touched.
    pub(crate) fn leave_window(&mut self, cx: &mut Context<Self>) {
        self.end_mouse_press(cx);
        self.mouse_subs.clear();
        self._find_events = None;
    }

    /// Issue #342 (Fable M5): the pane is now shown by `window`. Its listeners are bound to that window before the
    /// first input there; an open find bar answers in it again.
    pub(crate) fn enter_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.bind_mouse_subs(window, cx);
        if let Some(bar) = self.find.clone() {
            self._find_events = Some(cx.subscribe_in(&bar, window, Self::on_find_event));
        }
        cx.notify();
    }

    /// Tests: whether the pane's listeners are bound to a window (`leave_window` / `enter_window`).
    #[cfg(test)]
    pub(crate) fn window_bound_for_test(&self) -> bool {
        !self.mouse_subs.is_empty()
    }

    /// Tests: the terminal's text (scrollback and screen), as Copy would give it.
    #[cfg(test)]
    pub(crate) fn text_for_test(&self) -> String {
        self.session
            .capture_source()
            .capture(myxterm_terminal::export::Scope::Scrollback, &self.palette)
            .text_lines()
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Tests: a keystroke as the keyboard gives it (IME commits and keys all go through `typed`).
    #[cfg(test)]
    pub(crate) fn type_for_test(&mut self, bytes: &[u8], cx: &mut Context<Self>) {
        self.typed(bytes.to_vec(), cx);
    }

    /// A paste from multi-input waits on this pane's card.
    fn mirrored_paste_waits(&self) -> bool {
        self.pending_paste.as_ref().is_some_and(|p| p.mirrored)
    }

    /// Tests: everything multi-input delivered here.
    #[cfg(test)]
    pub(crate) fn mirrored_for_test(&self) -> &[u8] {
        &self.mirrored
    }

    /// Tests: what this pane's multi-input control shows, and where it was drawn.
    #[cfg(test)]
    pub(crate) fn multi_input_for_test(
        &self,
    ) -> (Option<crate::multi_input::Shown>, Option<Bounds<Pixels>>) {
        (self.mi, self.mi_hitbox.borrow().as_ref().map(|h| h.bounds))
    }

    /// Tests: the note the strip shows (a dropped mirrored paste, a break).
    #[cfg(test)]
    pub(crate) fn strip_note_for_test(&self) -> Option<String> {
        self.break_note.as_ref().map(|n| n.text.to_string())
    }

    /// Tests: whether the line at the prompt is for this pane of its group only.
    #[cfg(test)]
    pub(crate) fn alone_line_for_test(&self) -> bool {
        self.alone_line
    }

    /// Tests: what was written so far doesn't count.
    #[cfg(test)]
    pub(crate) fn forget_written_for_test(&mut self) {
        self.written.clear();
    }

    /// Tests: output was drawn just now.
    #[cfg(test)]
    pub(crate) fn drawn_now_for_test(&mut self) {
        self.drawn_outputs.1 = std::time::Instant::now();
    }

    /// Tests: the notes over the terminal go.
    #[cfg(test)]
    pub(crate) fn dismiss_notes_for_test(&mut self, cx: &mut Context<Self>) {
        self.notes.clear();
        cx.notify();
    }

    /// Tests: what typing and pasting wrote to the session.
    #[cfg(test)]
    pub(crate) fn written_for_test(&self) -> &[u8] {
        &self.written
    }

    /// Tests: the session log's input lock, as the logger sets it when a write fails.
    #[cfg(test)]
    pub(crate) fn lock_input_for_test(&self, on: bool) {
        self.session
            .input_lock()
            .store(on, std::sync::atomic::Ordering::Release);
    }

    /// Input mirrored from another pane (multi-input). Never re-broadcast. Dropped when this pane can't take input
    /// now (the workspace also takes it out of the group then).
    pub fn send_input(&mut self, bytes: &[u8], cx: &mut Context<Self>) {
        // While a mirrored paste waits on this pane's card, later mirrored keys are dropped: they would run ahead of
        // the paste (Fable A1 review S1).
        if !self.can_take_input(cx) || self.mirrored_paste_waits() {
            return;
        }
        #[cfg(test)]
        self.mirrored.extend_from_slice(bytes);
        self.count_input();
        if self.slow_mirrored(bytes, cx) || self.mosh_keys(bytes, cx) {
            return;
        }
        self.session.scroll_to_bottom();
        self.alone_line &= !slow_paste::ends_line(bytes);
        if bytes.contains(&b'\r') {
            self.suggest_line_sent(bytes, None, false);
        }
        self.note_prompt();
        self.line_buf.poison();
        let _ = self.line_buf.feed(bytes, || None);
        self.session.write(bytes.to_vec());
        self.root_follow(cx);
        cx.notify();
    }

    /// A paste mirrored from another pane (multi-input), confirmed there by that pane's rules. A PROD or ADMIN pane
    /// asks again for anything its own guard would ask for (BUG-021, issue #360): a plain source never asks for one
    /// line ending in Enter.
    /// With the mouse (`mouse`) nothing gets in unseen: one click must not type into several such hosts (issue #467).
    pub fn send_paste(&mut self, text: &str, mouse: bool, cx: &mut Context<Self>) {
        // A paste waiting on this pane's card (issue #302 M4), typed or mirrored, isn't overtaken by a mirrored one.
        if !self.can_take_input(cx) || self.pending_paste.is_some() {
            return;
        }
        let prod = self.link.prod();
        let admin = self.admin();
        let strict = crate::admin::strict_paste(prod, admin);
        let check = crate::paste_guard::check(text);
        if strict && (mouse || check.needs_confirm(strict)) {
            self.pending_paste = Some(PendingPaste {
                text: text.to_string(),
                preview: crate::paste_guard::preview(text),
                check,
                prod,
                admin,
                mirrored: true,
                mouse,
                // The pane it came from had the card (and its E); here it is pasted as sent or cancelled.
                editable: None,
                edit: None,
                compose: false,
                alone: false,
            });
            cx.emit(TerminalEvent::Attention);
            cx.notify();
            return;
        }
        #[cfg(test)]
        self.mirrored.extend_from_slice(text.as_bytes());
        self.count_input();
        self.session.scroll_to_bottom();
        self.suggest_pasted(text);
        self.line_buf.poison();
        self.paste_now(text, false, cx);
        cx.notify();
    }

    /// The beginning of this line was dropped while the pane connected, so its rest is dropped too, until typing has
    /// paused: "echo rm x" must not run as "rm x".
    fn rest_of_a_cut_line(&mut self, cx: &mut Context<Self>) -> bool {
        let now = std::time::Instant::now();
        if !self.exited && self.tmux().is_some_and(|s| !s.client.accepted()) {
            self.cut = Some(now);
            self.add_note(NoteLevel::Info, tmux_type_ahead().into(), cx);
            return true;
        }
        self.cut = (self.cut)
            .filter(|t| now.saturating_duration_since(*t) < crate::auth_card::TYPE_AHEAD_GRACE)
            .map(|_| now);
        self.cut.is_some()
    }

    /// The user still types the line that was cut, however long a busy machine took since the last key.
    #[cfg(test)]
    pub(crate) fn still_typing_for_test(&mut self) {
        assert!(self.cut.is_some(), "a line was cut");
        self.cut = Some(std::time::Instant::now());
    }

    /// Before the first key of a command line: its prompt is on the screen. In a shell that marks its prompts another one may run
    /// that doesn't (`sudo -i`): its prompt counts from here on, until the next mark.
    fn note_prompt(&mut self) {
        if !self.line_buf.nothing_since() {
            return;
        }
        let marks = self.session.marks_prompts();
        let at_mark = marks
            && self
                .session
                .prompt_input(crate::cmd_history::MAX_LINE)
                .is_some();
        let new = (self.session.cursor_line())
            .and_then(|(line, _)| enter_rule::note(self.prompt.as_deref(), &line));
        self.at_mark =
            at_mark || (marks && (self.prompt.is_none() || (self.at_mark && new.is_none())));
        self.prompt = new.or(self.prompt.take());
    }

    fn count_input(&mut self) {
        self.inputs += 1;
        self.asked = Some(self.session.outputs());
    }

    /// Writes user input to this pane's PTY and, while it is a multi-input member, reports it for the other members. Whether
    /// it was written: not when it was dropped or is kept for later.
    fn typed(&mut self, bytes: Vec<u8>, cx: &mut Context<Self>) -> bool {
        self.bar_guard.typed(std::time::Instant::now());
        if self.tmux_holds() || crate::held_key::rests(cx) {
            return false;
        }
        self.left_at = None;
        if self.auto.holds_input() || self.unattended {
            // Issue #327 (Fable M1): around an automatic reconnect keys are dropped, never kept for the new shell.
            // Enter acknowledges a pane that came back by itself, after a second of quiet (Fable code review S9);
            // Esc ends a try that is running (S12).
            let now = std::time::Instant::now();
            let quiet = |t: Option<std::time::Instant>| {
                t.is_none_or(|t| now.duration_since(t) >= std::time::Duration::from_secs(1))
            };
            let held = matches!(self.auto, crate::auto_reconnect::Auto::Held { .. });
            if held
                && bytes == b"\r"
                && self.held_since.is_some()
                && quiet(self.held_since)
                && quiet(self.dropped_at)
            {
                self.dropped_at = None;
                self.acknowledge_auto(cx);
                return false;
            }
            if bytes == b"\x1b" && matches!(self.auto, crate::auto_reconnect::Auto::Trying { .. }) {
                self.stop_auto_with(crate::auto_reconnect::Auto::Off, cx);
                cx.emit(TerminalEvent::AutoChanged);
                return false;
            }
            self.dropped_at = Some(now);
            return false;
        }
        if self.input_blocked(cx) {
            // A locked pane keeps nothing for later either.
            if self.watch_only() || !self.hold_type_ahead(&bytes, cx) {
                self.input_held_back(cx);
            }
            self.locked_out(cx);
            return false;
        }
        if self.locked_out(cx) {
            return false;
        }
        if self.rest_of_a_cut_line(cx) {
            return false;
        }
        if self.slow_keys(&bytes, cx) || self.mosh_keys(&bytes, cx) {
            return false;
        }
        // Kept type-ahead always goes first (the shell just opened and its event may not have been handled yet).
        self.settle_type_ahead(cx);
        // A pane whose own input is dropped (locked, ended) sends nothing to the others either (Fable M3). The others don't
        // run a paste that is for this pane only, so they get no answer to it.
        if self.member && !self.pastes_alone() && self.can_take_input(cx) {
            cx.emit(TerminalEvent::Input(bytes.clone()));
        }
        self.typed_at = Some(std::time::Instant::now());
        let submitted = bytes.contains(&b'\r');
        // TERM-125: follow the line; at Enter, record it only if the terminal shows it (the echo check), read before
        // the write so the Enter itself can't change the row.
        self.suggest_close_list();
        let was_empty = submitted && self.line_buf.sure_text() == Some("");
        self.note_prompt();
        let session = &self.session;
        let finished = self.line_buf.feed(&bytes, || session.cursor_point());
        // Run, cancelled or all of it deleted.
        let deleted = matches!(bytes[..], [0x7f | 8]) && self.line_buf.sure_text() == Some("");
        self.alone_line &= !slow_paste::ends_line(&bytes) && !deleted;
        let here = if submitted {
            let line = finished.as_ref().map(|f| f.text.as_str());
            self.suggest_line_sent(&bytes, line, was_empty)
        } else {
            None
        };
        let session = &self.session;
        let screen = submitted
            .then(|| session.line_before_cursor(crate::cmd_history::MAX_LINE))
            .flatten();
        if submitted {
            // By the keys, because the echo can be late; by the screen, if the line came from the history.
            let line = finished.as_ref().map(|f| f.text.as_str());
            let shown = || screen.as_ref()?.text.split_whitespace().last();
            let leaves = line.or_else(shown).is_some_and(crate::cmd_history::leaves);
            self.left_at = self.typed_at.filter(|_| leaves);
        } else if bytes == [4] {
            self.left_at = self.typed_at;
        }
        let command = finished
            .zip(screen)
            .and_then(|(f, screen)| crate::cmd_history::decide(&f, &screen));
        #[cfg(test)]
        self.written.extend_from_slice(&bytes);
        self.count_input();
        let written = self.session.write(bytes);
        // sudo echoes nothing: without this the button for its question would stay.
        self.root_follow(cx);
        if let Some(text) = command.filter(|_| written) {
            cx.emit(TerminalEvent::Command { text, here });
        }
        if submitted {
            cx.emit(TerminalEvent::Submitted);
        }
        written
    }

    /// Enter for the line that a button put here, whether it was written. Where it can't be right now it isn't typed at all:
    /// it would be kept for the next shell, or taken for the user's yes to one that came back by itself.
    fn press_enter(&mut self, cx: &mut Context<Self>) -> bool {
        self.can_take_input(cx)
            && !self.tmux_rests()
            && !crate::held_key::resting(cx)
            && self.typed(b"\r".to_vec(), cx)
    }

    /// `alone`: the other panes of a multi-input group don't get it.
    fn pasted(&mut self, text: &str, mouse: bool, alone: bool, cx: &mut Context<Self>) {
        if self.input_blocked(cx) {
            // A paste isn't kept (how it is framed depends on the remote shell's mode); keys typed around it would
            // then arrive without it, so they go too (BUG-083).
            self.drop_type_ahead(cx);
            self.input_held_back(cx);
            return;
        }
        if self.locked_out(cx) {
            return;
        }
        self.settle_type_ahead(cx);
        self.keep_paste(text, cx);
        #[cfg(test)]
        self.written.extend_from_slice(text.as_bytes());
        self.count_input();
        if self.member && !alone && self.can_take_input(cx) {
            cx.emit(TerminalEvent::Pasted {
                text: text.to_string(),
                mouse,
            });
        }
        self.suggest_pasted(text);
        self.note_prompt();
        let session = &self.session;
        self.line_buf.paste(text, || session.cursor_point());
        // One that began before multi-input was switched on is for this pane, too.
        self.paste_now(text, alone || !self.member, cx);
    }

    /// The frames painted since the last call: (grid size of the screen drawn, session grid size then).
    #[cfg(test)]
    pub(crate) fn take_drawn_frames(&mut self) -> Vec<((u16, u16), (u16, u16))> {
        std::mem::take(&mut self.drawn_frames)
    }

    pub fn grid_size(&self) -> (u16, u16) {
        let s = self.session.size();
        (s.cols, s.rows)
    }

    /// One wake-up's notices. Each kind arrives once until it is taken here (output: until the next frame takes it,
    /// see [`TerminalView::take_frame_damage`]), so under a flood this runs once per frame for a shown pane and once
    /// in all for a pane that isn't drawn.
    fn handle(&mut self, got: NoticeSet, cx: &mut Context<Self>) {
        let mut redraw = false;
        if got.contains(Notice::Bell) {
            self.bell_notice(cx);
        }
        if got.contains(Notice::Alert) {
            let found = self.session.alerts().take_found();
            let others = self.session.alerts().take();
            for alert in others.into_iter().chain([found]).flatten() {
                cx.emit(TerminalEvent::Alert(alert));
            }
            self.arm_quiet_timer(cx);
        }
        // OSC 7 (TERM-011): kept for the Files panel, which checks the host before acting on it.
        // Coalesced on the PTY side: one notice per batch of reports; take the latest.
        if got.contains(Notice::Cwd)
            && let Some(wd) = self.session.take_cwd()
        {
            self.folder_reported(wd, cx);
        }
        if got.contains(Notice::Title) {
            self.title_notice(cx);
        }
        // OSC 52 clipboard writes (tmux, vim, neovim "yank to system clipboard"): applied only when the request
        // arrived within 3 s after you typed in this pane, and only up to 1 MB, so a remote program can't replace
        // your clipboard on its own. Its own notice, so a pane that isn't drawn is judged when the request arrives
        // too. Reads are never answered (REG-014).
        if got.contains(Notice::Clipboard)
            && let Some(req) = self.session.take_clipboard_request()
            && osc52_allowed(self.typed_at, req.at, req.text.len())
        {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(req.text));
        }
        if got.contains(Notice::Exited) {
            self.root_ended(cx);
            self.exited = true;
            self.stays = false;
            self.waiting = None;
            self.stop_slow(cx);
            self.stop_quiet_watch();
            self.auto_session_ended(cx);
            // The connection ended before its shell opened: what was typed meanwhile is never sent (BUG-083).
            self.drop_type_ahead(cx);
            self.zmodem_session_ended();
            self.upload_session_over(cx);
            let why = self.mosh_why().or_else(|| self.session.exit_reason());
            self.link.dropped(why);
            self.openssh_changed = matches!(&self.identity, Identity::Ssh(t) if !t.is_builtin())
                && crate::openssh_changed::applies(
                    self.session.exit_reason().as_deref(),
                    || self.session.transcript(),
                    crate::keys_view::known_hosts_path().as_deref(),
                    myxterm_paths::known_hosts_override().is_some(),
                );
            cx.emit(TerminalEvent::Exited);
            redraw = true;
        }
        if got.contains(Notice::Damage) {
            self.root_follow(cx);
            self.announce_output(cx);
            // A pane that isn't drawn gets no frame to arm the flush timer from: do it here for its one notice.
            self.arm_sync_timer(cx);
            redraw = true;
        }
        if redraw {
            cx.notify();
        }
    }

    /// Whether output here is announced to the workspace: `true` when the pane's tab goes to the background, `false`
    /// when it is shown (issue #322). Arming takes an output notice still pending from the last frames shown, so the
    /// first output after this one wakes the view again; a pane already armed or fired is left as it is (a flooding
    /// background tab sends one event, not one per chunk).
    pub(crate) fn set_output_watch(&mut self, on: bool) {
        match (on, self.output_watch) {
            (false, _) => self.output_watch = OutputWatch::Off,
            (true, OutputWatch::Off) => {
                self.damage_carry |= self.session.take_damage();
                self.output_watch = OutputWatch::Armed;
            }
            (true, _) => {}
        }
    }

    /// New output arrived: tells the workspace once per stay in the background, however much arrives (issue #322).
    fn announce_output(&mut self, cx: &mut Context<Self>) {
        if self.output_watch == OutputWatch::Armed {
            self.output_watch = OutputWatch::Fired;
            cx.emit(TerminalEvent::Output);
        }
    }

    /// Output arriving, as its notice delivers it (tests).
    #[cfg(test)]
    pub(crate) fn output_for_test(&mut self, cx: &mut Context<Self>) {
        self.announce_output(cx);
        cx.notify();
    }

    /// Whether the workspace still has to arm this pane (it is shown, or was never watched).
    pub(crate) fn output_watch_off(&self) -> bool {
        self.output_watch == OutputWatch::Off
    }

    /// Start of a frame: takes the session's pending output notice, which re-arms it, before the screen is read. So
    /// output parsed before this point is in the frame, and output parsed after it wakes the view again; never
    /// neither. Keep it unconditional in `render`: a shown pane that got an output notice must come through here, or
    /// it stops updating. Also what the output notice used to do per chunk, now once per frame: a synchronized
    /// update whose deadline passed while the pane wasn't drawn is applied, the flush timer is armed (an update
    /// opened by a chunk that sent no notice of its own would otherwise stay open if the program went quiet), and
    /// the links under the pointer and the keyboard focus are re-read.
    fn take_frame_damage(&mut self, cx: &mut Context<Self>) {
        let mut changed = self.session.take_damage() | std::mem::take(&mut self.damage_carry);
        // While the timer is armed it does the flushing (also for a pane that isn't drawn).
        if self.sync_timer.is_none()
            && let Some(deadline) = self.session.sync_deadline()
        {
            if deadline <= std::time::Instant::now() {
                changed |= self.session.flush_sync();
            }
            self.arm_sync_timer(cx);
        }
        if changed {
            self.refresh_links();
            self.refresh_pick();
        }
    }

    /// Output may have redrawn the cells under the pointer or the focused link with another target: re-read them so
    /// the plate always shows what a click would open (R2 N2). Called while a frame is built (no `notify`: the frame
    /// that is being built shows the result).
    fn refresh_links(&mut self) {
        if let Some((col, row)) = self.hover_cell {
            // A new target is a new handle, so a changed link is a changed key.
            let fresh = self.session.link_at(col, row);
            self.apply_hover(fresh);
        }
        if let Some((links, idx)) = &self.link_focus {
            let focused = links.get(*idx).map(|h| (h.key.clone(), h.uri.clone()));
            let fresh = self.session.visible_links();
            if fresh.is_empty() {
                self.link_focus = None;
                self.session
                    .set_link_hover(self.hover_link.as_ref().map(|h| h.key.clone()));
                return;
            }
            let i = focused
                .and_then(|(k, u)| fresh.iter().position(|h| h.key == k && h.uri == u))
                .unwrap_or(0);
            self.session.set_link_hover(Some(fresh[i].key.clone()));
            self.link_focus = Some((fresh, i));
        }
    }

    /// A local PTY's synchronized update (DEC 2026) left open is flushed when its deadline passes, even if the
    /// program goes quiet: one timer, only while an update is open (no polling).
    fn arm_sync_timer(&mut self, cx: &mut Context<Self>) {
        if self.sync_timer.is_some() {
            return;
        }
        let Some(deadline) = self.session.sync_deadline() else {
            return;
        };
        self.sync_timer = Some(cx.spawn(async move |this, cx| {
            let mut deadline = deadline;
            loop {
                let wait = deadline.saturating_duration_since(std::time::Instant::now())
                    + std::time::Duration::from_millis(1);
                cx.background_executor().timer(wait).await;
                let next = this
                    .update(cx, |v, cx| {
                        if v.session.flush_sync() {
                            cx.notify();
                        }
                        let next = v.session.sync_deadline();
                        if next.is_none() {
                            v.sync_timer = None;
                        }
                        next
                    })
                    .ok()
                    .flatten();
                match next {
                    Some(d) => deadline = d,
                    None => break,
                }
            }
        }));
    }

    /// Called from the canvas prepaint with the real bounds: fits the grid to the pane. When that resized the grid,
    /// returns the resized screen for this frame to draw (BUG-086): the frame read the screen in `render`, before
    /// the resize, and GPUI drops a `notify` made while a frame is drawn, so drawing the earlier screen would leave
    /// the old size's rows and cursor in the new bounds until more output arrived. One extra read per size change;
    /// none in steady state.
    fn layout(
        &mut self,
        bounds: Bounds<Pixels>,
        cell_w: Pixels,
        line_h: Pixels,
        scale: f32,
    ) -> Option<Snapshot> {
        self.bounds = Some(bounds);
        self.cell = (cell_w, line_h);
        let (pad_x, pad_y) = padding(scale);
        self.fit_pad = (px(pad_x), px(pad_y));
        // The grid starts on a device pixel (issue #277); the fit keeps the plain padding.
        self.pad = (
            px(aligned_pad(f32::from(bounds.origin.x), pad_x, scale)),
            px(aligned_pad(f32::from(bounds.origin.y), pad_y, scale)),
        );
        let (cols, rows) = grid_dims(
            f32::from(bounds.size.width),
            f32::from(bounds.size.height),
            f32::from(cell_w),
            f32::from(line_h),
            scale,
        );
        let new = Size {
            cols,
            rows,
            cell_width: f32::from(cell_w) as u16,
            cell_height: f32::from(line_h) as u16,
        };
        if self.metrics_hold.is_some() {
            return None;
        }
        if self.tmux.is_some() {
            if let Some(l) = &self.log {
                l.logger.set_columns(self.session.size().cols);
            }
            self.recording_resized();
        }
        if new == self.session.size() || self.resize_held {
            return None;
        }
        // A pane of tmux has its size from there, and keeps it here (TERM-113).
        self.session.resize(new);
        if let Some(l) = &self.log {
            l.logger.set_columns(self.session.size().cols);
        }
        self.recording_resized();
        // Too small to apply (the session keeps its size): the screen read in `render` is still the right one.
        if self.session.size() != new {
            return None;
        }
        let snapshot = self.session.snapshot(&self.palette);
        self.last_cursor = snapshot.cursor.map(|c| (c.col, c.row));
        Some(snapshot)
    }

    /// Holds the grid at its current size while a split divider is dragged; releasing applies the final size on the
    /// next frame (one window change per drag, never one per mouse event).
    pub fn hold_resize(&mut self, hold: bool, cx: &mut Context<Self>) {
        if self.resize_held != hold {
            self.resize_held = hold;
            if !hold {
                cx.notify();
            }
        }
    }

    /// How many columns this pane would have at `width` logical px (`None` before its first layout). The same
    /// arithmetic as the real fit ([`grid_dims`], with the padding snapped at the last layout), for the "narrower
    /// than 80 columns" note.
    pub fn cols_at(&self, width: f32) -> Option<u16> {
        self.bounds?;
        let cell = f32::from(self.cell.0);
        if cell <= 0.0 {
            return None;
        }
        let w = (width - 2.0 * f32::from(self.fit_pad.0)).max(0.0);
        Some(((w / cell) + 1e-3).floor().clamp(2.0, 1000.0) as u16)
    }

    /// The cell under a window position (col, row) and the half of it the pointer is over (issue #365: a selection
    /// end takes a cell in or leaves it out by that half). Left of the grid it is the first cell's left half.
    fn cell_at(&self, pos: Point<Pixels>) -> (u16, u16, CellSide) {
        let Some(b) = self.bounds else {
            return (0, 0, CellSide::Left);
        };
        let x = ((f32::from(pos.x - b.origin.x - self.pad.0)) / f32::from(self.cell.0)).max(0.0);
        let y = (f32::from(pos.y - b.origin.y - self.pad.1)) / f32::from(self.cell.1);
        (x as u16, y.max(0.0) as u16, CellSide::at(x.fract()))
    }

    /// When the user left this session, if it has just ended by that and in an orderly way: not a lost connection, a
    /// program that was killed, or a sign-in that failed.
    pub fn left_by_user(&self) -> Option<std::time::Instant> {
        use myxterm_terminal::end::EndKind;
        let at = self.left_at.filter(|at| at.elapsed() < ENDED_BY_USER)?;
        // A full-screen program doesn't end the session it is in.
        if self.session.alt_screen() {
            return None;
        }
        let reason = self.link.reason().unwrap_or_default();
        let killed = reason.contains("killed by "); // l10n: not-ui part of an end reason
        // ssh reports a failure of its own with 255, mosh with anything but 0. A shell passes on the status of its last
        // command.
        let failed = match &self.identity {
            Identity::Ssh(_) if !self.identity.is_stream() => reason.ends_with(" 255"),
            Identity::Mosh { .. } if !self.identity.is_stream() => !reason.ends_with(" 0"),
            _ => false,
        };
        let orderly = match self.end_kind() {
            Some(EndKind::Exited) => !killed && !failed,
            // Not a server that says why it hangs up: a shutdown, for example.
            Some(EndKind::ClosedByPeer) => reason == myxterm_terminal::CLOSED_BY_REMOTE,
            // Telnet doesn't classify its ends.
            Some(EndKind::Unknown) => {
                matches!(self.identity, Identity::Telnet { .. } | Identity::Rlogin(_))
                    && reason == myxterm_terminal::CLOSED_BY_REMOTE
            }
            Some(EndKind::Lost | EndKind::ByUser | EndKind::Failed) | None => false,
        };
        orderly.then_some(at)
    }

    /// The user is typing here: not in the find bar, on a card, in another tab or in another window.
    pub fn has_keyboard(&self, window: &Window) -> bool {
        self.focus.is_focused(window) && window.is_window_active()
    }

    /// The user ended the session, but the pane stays: says why. (With MyXterm's own SSH engine a copy ends with the session.)
    pub fn stays_open(&mut self, cx: &mut Context<Self>) {
        self.stays = true;
        self.break_note = Some(StripNote::new(
            myxterm_l10n::tr!("Still open: its files were being copied or edited"),
            false,
        ));
        cx.notify();
    }

    fn key_down(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let k = &ev.keystroke;
        self.bar_key_taken = false;
        if !self.focus.is_focused(window) {
            // Focus is in a child (the find bar): its keys must never reach the PTY.
            return;
        }
        // Also one that types nothing, such as Shift+PgUp. [`Self::typed`] sets it again.
        self.left_at = None;
        let held = crate::held_key::held(ev, cx);
        if self.held_key.drops(held, std::time::Instant::now()) {
            cx.stop_propagation();
            return;
        }
        if !held {
            self.agent_typed();
        }
        // While connecting: a key pressed here may be meant for the shell, so no card gets a default button.
        if let Some(auth) = self.auth.clone().filter(|a| a.read(cx).blocks_input()) {
            auth.update(cx, |a, cx| a.key_was_pressed(cx));
        }
        if std::env::var_os("MYXTERM_DEBUG_KEYS").is_some() {
            // Opt-in diagnostics; never on by default (typed secrets must not reach logs).
            // l10n: not-ui developer diagnostics on stderr
            eprintln!(
                "key: key={:?} key_char={:?} mods={:?} held={} prefer_char={}", // l10n: not-ui developer diagnostics
                k.key, k.key_char, k.modifiers, ev.is_held, ev.prefer_character_input
            );
        }
        if k.modifiers.platform {
            // macOS: ⌘ shortcuts are app actions (UI_SPEC §6). Windows/Linux: the Win/Super key belongs to the OS.
            return;
        }
        if closes_the_window(k, cfg!(windows)) {
            return;
        }
        // Issue #391, UI_SPEC §6: the Menu key alone opens the pane's menu at the text cursor (Shift+F10 stays the
        // program's).
        if !k.modifiers.modified() && matches!(k.key.as_str(), "menu" | "contextmenu" | "apps") {
            if let Some(at) = self.menu_key_point() {
                cx.emit(TerminalEvent::ContextMenu { at, keyboard: true });
            }
            cx.stop_propagation();
            return;
        }
        // A ZMODEM transfer owns the connection (XFER-101): Ctrl+C cancels it, other keys are not sent.
        if self.zmodem_key(
            &k.key,
            k.modifiers.control,
            k.modifiers.shift,
            k.modifiers.alt,
            cx,
        ) {
            cx.stop_propagation();
            return;
        }
        // The card of a pasted file has the keys while it asks, as the paste card below.
        if self.upload_key(ev, window, cx) {
            cx.stop_propagation();
            return;
        }
        if let Some(chord) = clip_chord(
            &k.key,
            k.modifiers.control,
            k.modifiers.shift,
            k.modifiers.alt,
            mac_keys(),
        ) {
            match chord {
                ClipChord::Copy => self.copy(&Copy, window, cx),
                ClipChord::Paste => self.paste(&Paste, window, cx),
            }
            cx.stop_propagation();
            return;
        }
        if self.link_card.is_some() || self.link_focus.is_some() {
            // A held key never walks through a card or the link list (R2 N3).
            if !crate::held_key::held(ev, cx) {
                self.link_key(k, cx);
            }
            cx.stop_propagation();
            cx.notify();
            return;
        }
        if let Some(p) = &self.pending_paste {
            // Issue #302 M1: while the lines are edited the terminal itself sends nothing (a click on the grid or a
            // pane switch can put the keyboard here): only the commit chord pastes, Esc goes back to the card, any
            // other key returns the keyboard to the lines.
            if let Some(edit) = &p.edit {
                if !self.focus.is_focused(window) {
                    // A key in one of the lines (bubbling up from the card): the line and the card handle it.
                    return;
                }
                match k.key.as_str() {
                    "enter" if k.modifiers.secondary(cx) && !crate::held_key::held(ev, cx) => {
                        self.commit_paste_edit(window, cx)
                    }
                    "escape" => {
                        if let Some(p) = self.pending_paste.as_mut() {
                            p.edit = None;
                        }
                    }
                    _ => {
                        if let Some(first) = edit.rows.first() {
                            window.focus(&first.focus_handle(cx), cx);
                        }
                    }
                }
                cx.stop_propagation();
                cx.notify();
                return;
            }
            // A held E (repeats) doesn't open the editor and type into line 1.
            let can_edit =
                p.editable.is_some() && !k.modifiers.modified() && !crate::held_key::held(ev, cx);
            match k.key.as_str() {
                // A held Enter is not an answer.
                "enter" if crate::held_key::held(ev, cx) => {}
                "enter" => {
                    let (text, mirrored, mouse) = (p.text.clone(), p.mirrored, p.mouse);
                    let alone = p.alone;
                    self.pending_paste = None;
                    if mirrored {
                        // Already sent to the other panes by the one it came from: this pane only.
                        if self.can_take_input(cx) {
                            self.count_input();
                            self.session.scroll_to_bottom();
                            self.suggest_pasted(&text);
                            self.line_buf.poison();
                            self.paste_now(&text, false, cx);
                        }
                    } else {
                        self.pasted(&text, mouse, alone, cx);
                    }
                }
                "e" if can_edit => self.start_paste_edit(window, cx),
                "escape" => self.pending_paste = None,
                _ => {}
            }
            cx.stop_propagation();
            cx.notify();
            return;
        }
        // Copy mode (TERM-117), also in an ended or a locked pane: every key is its own.
        if self.copy_key(ev, window, cx) {
            cx.stop_propagation();
            return;
        }
        // Shift+PgUp / Shift+PgDn page through the scrollback on the primary screen (issue #175); on the alternate
        // screen they fall through to the program as before. Also in an exited pane: its output stays readable.
        if self.marked.is_none()
            && let Some(lines) = scroll_key(
                &k.key,
                Mods {
                    ctrl: k.modifiers.control,
                    alt: k.modifiers.alt,
                    shift: k.modifiers.shift,
                },
                k.modifiers.platform,
                self.session.alt_screen(),
                self.session.size().rows,
            )
        {
            self.session.scroll(lines);
            self.sb_poke(cx);
            cx.stop_propagation();
            cx.notify();
            return;
        }
        if self.exited {
            // Reconnect bar keys (SSH-012). Nothing runs in the pane, so no key is taken from a shell. Tab and
            // Shift+Tab reach the bar's buttons (RC1 S7.04).
            if k.key == "tab" && !k.modifiers.control && !k.modifiers.alt {
                let handles = self.bar_handles();
                let now = std::time::Instant::now();
                let armed = self.link.armed().is_some();
                // A completion's Tab isn't a step to the bar: the line's Enter would press its first button.
                if self.bar_guard.admits(now, armed)
                    && let Some(j) =
                        crate::reconnect::bar_tab(None, k.modifiers.shift, handles.len())
                {
                    window.focus(&handles[j], cx);
                }
                cx.stop_propagation();
                cx.notify();
                return;
            }
            // Esc stops a waiting automatic reconnect (issue #327), before the bar's own Esc (disarm).
            if k.key == "escape" && matches!(self.auto, crate::auto_reconnect::Auto::Waiting { .. })
            {
                self.stop_auto(cx);
                cx.stop_propagation();
                return;
            }
            if !k.modifiers.control && !k.modifiers.alt && !k.modifiers.function {
                let p = self.bar_press_key(
                    &k.key.to_ascii_lowercase(),
                    k.modifiers.shift,
                    crate::held_key::held(ev, cx),
                    cx,
                );
                // The same keystroke may also arrive as committed text (macOS text input): count it once, or a
                // PROD pane would arm and confirm on a single press. Only a key the bar used counts.
                self.bar_key_taken =
                    crate::held_key::held(ev, cx) || !matches!(p, crate::reconnect::Press::Ignored);
            } else {
                self.bar_guard.typed(std::time::Instant::now());
            }
            cx.stop_propagation();
            return;
        }
        if self.marked.is_some() {
            return; // An IME composition is in progress: every key belongs to the input method.
        }
        if self.suggest_key(ev, cx) {
            cx.stop_propagation();
            return;
        }
        // "Ctrl+C copies the selection" / "Ctrl+V pastes" (TERM-127), Windows and Linux, both opt-in.
        let selection = (k.key.eq_ignore_ascii_case("c") && ctrl_c_copies())
            .then(|| self.session.selection_text())
            .flatten();
        match ctrl_clip(
            &k.key,
            k.modifiers.control,
            k.modifiers.shift,
            k.modifiers.alt,
            mac_keys(),
            ClipSettings {
                copies: ctrl_c_copies(),
                pastes: ctrl_v_pastes(),
            },
            selection.is_some(),
            self.link.prod(),
        ) {
            None => {}
            Some(CtrlClip::Copy) => {
                // Copied and deselected, nothing sent: the next Ctrl+C has no selection and interrupts.
                if let Some(text) = selection {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                }
                self.session.selection_clear();
                cx.stop_propagation();
                cx.notify();
                return;
            }
            Some(CtrlClip::Paste) => {
                self.paste(&Paste, window, cx);
                cx.stop_propagation();
                return;
            }
            Some(CtrlClip::ProdCopy) => {
                // PROD (UI_SPEC §5): ^C goes to the program as always and the selection stays, to copy with the
                // key the note names.
                self.break_note = Some(prod_ctrl_note(false));
                self.session.scroll_to_bottom();
                self.typed(vec![0x03], cx);
                cx.stop_propagation();
                cx.notify();
                return;
            }
            Some(CtrlClip::ProdPaste) => {
                // ^V goes to the program below, as with the setting off.
                self.break_note = Some(prod_ctrl_note(true));
            }
        }
        let mods = Mods {
            ctrl: k.modifiers.control,
            alt: k.modifiers.alt,
            shift: k.modifiers.shift,
        };
        // Plain text goes through the OS text-input system (EntityInputHandler below), which gives correct results for
        // every keyboard layout, dead keys, IME, dictation and accessibility tools. So does AltGr text on Windows, which
        // arrives as Ctrl+Alt plus the layout's character (BUG-067, `platform::CTRL_ALT_IS_ALTGR`): left unhandled, the
        // key becomes WM_CHAR. Only control/navigation keys and Ctrl/Meta chords are translated here.
        // "Option as Meta" (S14.02): which side is held is read only for an Alt press under Left/Right.
        let setting = option_as_meta();
        let meta = mods.alt
            && keys::meta_applies(
                setting,
                if matches!(setting, OptionAsMeta::Left | OptionAsMeta::Right) {
                    myxterm_kbd_probe::option_keys()
                } else {
                    None
                },
            );
        if let keys::Route::Bytes(bytes) = keys::route(
            &k.key,
            k.key_char.as_deref(),
            mods,
            self.session.app_cursor(),
            meta,
            crate::platform::CTRL_ALT_IS_ALTGR,
        ) {
            self.session.scroll_to_bottom();
            self.session.selection_clear();
            self.typed(bytes, cx);
            cx.stop_propagation();
            cx.notify();
        }
    }

    fn mouse_down(&mut self, ev: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let was_focused = self.mouse_focused(window, cx);
        self.root_pressed_in_pane(cx);
        window.focus(&self.focus, cx);
        self.tmux_free();
        self.cut = None;
        self.suggest_close_list();
        // A press always starts afresh: a thumb drag whose release was never seen ends here.
        self.sb.drag = None;
        if ev.click_count == 1
            && !ev.modifiers.secondary(cx)
            && (self.sb_mouse_down(ev.position, cx) || self.side_mouse_down(ev.position, cx))
        {
            return;
        }
        // A program that asked for the mouse (mc, htop, vim, tmux) gets the press; Shift keeps it local (REG-041).
        if self.mouse_press(mouse::Button::Left, ev, was_focused, window, cx) {
            return;
        }
        let (col, row, _) = self.cell_at(ev.position);
        // ⌘-click (Ctrl-click on Windows/Linux): an OSC 8 link goes through the scheme policy (TERM-008); a plain web
        // address gets the link card first and opens in the browser on Enter (TERM-107, S3.08).
        if ev.modifiers.secondary(cx) && ev.click_count == 1 {
            if let Some(hit) = self.link_under(ev.position) {
                // Only the target the plate showed may open: if output changed it since, show the new one first.
                let shown = self
                    .hover_link
                    .as_ref()
                    .is_some_and(|h| h.key == hit.key && h.uri == hit.uri);
                if shown {
                    self.activate_link(hit, cx);
                } else {
                    let (col, row, _) = self.cell_at(ev.position);
                    self.hover_cell = Some((col, row));
                    self.set_hover(Some(hit), cx);
                    self.break_note = Some(StripNote::new(
                        myxterm_l10n::tr!("Check the link address shown, then click again"),
                        false,
                    ));
                }
                return;
            }
            // The whole line where long lines aren't wrapped (TERM-146): an address the pane's edge cuts is never
            // opened cut.
            let line = self.session.long_line_at(col, row).or_else(|| {
                let mut snap = self.session.snapshot(&self.palette);
                let line = snap.lines.get_mut(usize::from(row))?;
                Some((std::mem::take(&mut line.text), usize::from(col)))
            });
            if let Some(url) = line.as_ref().and_then(|(text, col)| url_at(text, *col)) {
                // The usual link card first (S3.08): Enter opens, C copies, Esc cancels. Never opened by the click.
                let local = matches!(self.identity, Identity::Local { .. });
                let host = gethostname::gethostname().to_string_lossy().into_owned();
                self.link_card = Some(LinkCard {
                    action: myxterm_terminal::links::decide_plain(&url, local, &host),
                    text: url.clone(),
                    uri: url,
                });
                self.link_armed_at = Some(std::time::Instant::now());
                cx.notify();
                return;
            }
            // A host address (TERM-107, TERM-151): its card offers the ways to open it. The text is untrusted, so the
            // card shows the exact target of each, and nothing opens until one is chosen.
            if let Some(host) = line.as_ref().and_then(|(text, col)| host_at(text, *col))
                && let Some(address) = myxterm_terminal::address::Address::parse(&host)
            {
                self.link_card = Some(LinkCard {
                    text: host.clone(),
                    uri: host,
                    action: LinkAction::Address(address),
                });
                self.link_armed_at = Some(std::time::Instant::now());
                cx.notify();
                return;
            }
        }
        self.stop_autoscroll();
        self.sel_pointer = Some(ev.position);
        // Shift+click extends the selection there is to the click (keeping where it started), as in xterm and
        // most terminals; dragging on from it goes on extending (issue #275). With none, it starts one.
        if ev.click_count == 1 && ev.modifiers.shift && self.session.has_selection() {
            let (col, row, side) = self.grid_cell_clamped(ev.position);
            self.session.selection_update(col, row, side);
            self.selecting = true;
            cx.notify();
            return;
        }
        let kind = match ev.click_count {
            2 => SelectKind::Word,
            n if n >= 3 => SelectKind::Line,
            _ if ev.modifiers.alt => SelectKind::Block,
            _ => SelectKind::Simple,
        };
        // A press in the padding right of the grid is past the last cell: its right half (see `grid_cell_clamped`).
        let (col, row, side) = self.grid_cell_clamped(ev.position);
        self.session.selection_start(col, row, side, kind);
        self.selecting = true;
        cx.notify();
    }

    /// The selection drag reached `pos` (window px, also outside the pane): the selection follows to the nearest
    /// grid cell, and past the grid's top or bottom edge the view starts scrolling (issue #275).
    fn drag_selection(&mut self, pos: Point<Pixels>, window: &Window, cx: &mut Context<Self>) {
        if !self.selecting || cx.has_active_drag() {
            return;
        }
        self.sel_pointer = Some(pos);
        let (col, row, side) = self.grid_cell_clamped(pos);
        self.session.selection_update(col, row, side);
        cx.notify();
        if self.autoscroll.is_none()
            && (self.autoscroll_step(pos) != 0 || self.autoscroll_columns(pos) != 0)
            && self.mouse_focused(window, cx)
        {
            self.autoscroll = Some(cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(AUTOSCROLL_TICK).await;
                    let go = this
                        .update(cx, |v, cx| v.autoscroll_tick(cx))
                        .unwrap_or(false);
                    if !go {
                        break;
                    }
                }
            }));
        }
    }

    /// The autoscroll step for a selection drag at `pos` (see [`autoscroll_lines`]).
    fn autoscroll_step(&self, pos: Point<Pixels>) -> i32 {
        let Some(b) = self.bounds else { return 0 };
        let rows = f32::from(self.session.size().rows);
        let cell_h = f32::from(self.cell.1);
        autoscroll_lines(
            f32::from(pos.y - b.origin.y - self.pad.1),
            rows * cell_h,
            cell_h,
        )
    }

    /// One autoscroll tick: scrolls the view one step toward the pointer and extends the selection to the row now at
    /// that edge. Whether to go on: the timer ends once the drag is over or the pointer is back over the grid.
    fn autoscroll_tick(&mut self, cx: &mut Context<Self>) -> bool {
        let (step, columns) = match self.sel_pointer {
            Some(pos) if self.selecting && !cx.has_active_drag() => {
                (self.autoscroll_step(pos), self.autoscroll_columns(pos))
            }
            _ => (0, 0),
        };
        let sideways = columns != 0 && self.session.scroll_sideways(columns);
        let Some(pos) = self.sel_pointer.filter(|_| step != 0 || sideways) else {
            self.autoscroll = None;
            return false;
        };
        if step != 0 {
            self.session.scroll(step);
        }
        let (col, row, side) = self.grid_cell_clamped(pos);
        self.session.selection_update(col, row, side);
        self.sb_poke(cx);
        cx.notify();
        true
    }

    fn stop_autoscroll(&mut self) {
        self.autoscroll = None;
    }

    fn mouse_move(&mut self, ev: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        // A selection only follows the button that started it: a move without it (the release was missed) ends
        // it, and a drag of something else (a split divider, files) never extends it.
        if self.selecting && ev.pressed_button != Some(MouseButton::Left) {
            self.selecting = false;
            self.stop_autoscroll();
        }
        if self.sb.drag.is_some() || self.side_held() {
            // The thumb drag follows the pointer through a window listener (see `render`), also outside the pane.
            return;
        }
        if self.mouse_motion(ev, window, cx) {
            return;
        }
        if ev.pressed_button.is_none() {
            self.sb_set_hover(self.sb_near(ev.position), cx);
            self.side_set_hover(self.side_near(ev.position), cx);
        }
        if self.selecting && !cx.has_active_drag() {
            self.drag_selection(ev.position, window, cx);
        } else if ev.pressed_button.is_none() {
            let hit = self.link_under(ev.position);
            self.hover_cell = hit.as_ref().map(|_| {
                let (col, row, _) = self.cell_at(ev.position);
                (col, row)
            });
            self.set_hover(hit, cx);
        }
    }

    /// The OSC 8 link under a window position, if the position is on a grid cell.
    fn link_under(&self, pos: Point<Pixels>) -> Option<LinkHit> {
        let (col, row) = self.grid_cell(pos)?;
        self.session.link_at(col, row)
    }

    /// The grid cell under a window position; `None` on the padding or outside the grid.
    fn grid_cell(&self, pos: Point<Pixels>) -> Option<(u16, u16)> {
        let b = self.bounds?;
        let x = f32::from(pos.x - b.origin.x - self.pad.0);
        let y = f32::from(pos.y - b.origin.y - self.pad.1);
        if x < 0.0 || y < 0.0 {
            return None;
        }
        let (col, row, _) = self.cell_at(pos);
        let size = self.session.size();
        (col < size.cols && row < size.rows).then_some((col, row))
    }

    /// The grid cell nearest a window position (a drag or release outside the grid reports the edge, as in xterm),
    /// and the half of it the pointer is over. Right of the last column the pointer is past that cell: its right half,
    /// so a selection dragged there takes the line to its end.
    fn grid_cell_clamped(&self, pos: Point<Pixels>) -> (u16, u16, CellSide) {
        let (col, row, side) = self.cell_at(pos);
        let size = self.session.size();
        let last = size.cols.saturating_sub(1);
        let side = if col > last { CellSide::Right } else { side };
        (col.min(last), row.min(size.rows.saturating_sub(1)), side)
    }

    /// Something of the pane's own waits for the user (a link card, link keyboard focus, a paste or sign-in card, a
    /// ZMODEM offer): the mouse stays local then and nothing reaches the program.
    fn mouse_busy(&self, cx: &App) -> bool {
        self.link_card.is_some()
            || self.link_focus.is_some()
            || self.session.copy_mode()
            || self.pending_paste.is_some()
            || self.slow.is_some()
            || self.input_blocked(cx)
            || self.zmodem_attention()
    }

    /// Whether a new press, motion or wheel turn with `mode` goes to the program as a report (TERM-102) rather than
    /// to the terminal (selection, scrollback, paste). `local` is the user's override: Shift (REG-041). With the
    /// input lock set or a transfer owning the wire the mouse stays local, so selection works without Shift.
    fn mouse_routes(&self, mode: &MouseMode, local: bool, cx: &App) -> bool {
        !local
            && !self.exited
            && !self.session.input_dropped()
            && mouse_to_program(mode, self.mouse_busy(cx))
    }

    /// The program's mouse modes when a new event goes to it (see [`Self::mouse_routes`]), else `None`.
    fn mouse_target(&self, local: bool, cx: &App) -> Option<MouseMode> {
        let mode = self.session.mouse_mode();
        self.mouse_routes(&mode, local, cx).then_some(mode)
    }

    /// This pane is where the user works: its terminal (or a child) has keyboard focus and the window is active.
    /// Motion and the wheel are reported only then; a press first focuses the pane (BUG-101 review F1, F3).
    fn mouse_focused(&self, window: &Window, cx: &App) -> bool {
        window.is_window_active() && self.focus.contains_focused(window, cx)
    }

    /// The modes for the release of a press the program got: it goes out whenever the program still tracks the
    /// mouse and input can reach it (a card or scrollback that came up meanwhile stops new presses only).
    fn release_target(&self, cx: &App) -> Option<MouseMode> {
        if self.exited || self.input_blocked(cx) || self.session.input_dropped() {
            return None;
        }
        let mode = self.session.mouse_mode();
        mode.reporting().then_some(mode)
    }

    /// The grid cell under a window position for a new report: `None` off the grid and over the link plate (an
    /// overlay drawn above the grid; the other cards occlude or make the pane busy).
    fn report_cell(&self, pos: Point<Pixels>) -> Option<(u16, u16)> {
        if self.plate_bounds.get().is_some_and(|b| b.contains(&pos)) {
            return None;
        }
        self.grid_cell(pos)
    }

    /// Writes a mouse report (never mirrored to other panes: its cells are this pane's). Kept type-ahead goes first;
    /// the session's input lock and a running transfer still drop it. A release past what the encoding carries goes
    /// out at its last cell, so the program never keeps a button down.
    fn send_mouse(&mut self, ev: &mouse::MouseEvent, mode: MouseMode, cx: &mut Context<Self>) {
        if !mode.tracking.wants(ev) {
            return;
        }
        let mut ev = *ev;
        if ev.action == mouse::Action::Release
            && let Some(limit) = mode.encoding.limit()
        {
            ev.col = ev.col.min(limit - 1);
            ev.row = ev.row.min(limit - 1);
        }
        if let Some(r) = mouse::encode(&ev, mode.encoding) {
            self.settle_type_ahead(cx);
            self.line_buf.poison();
            self.session.write(r.as_bytes().to_vec());
        }
    }

    /// A press of `button` in the grid: reported to the program when it asked for the mouse and neither Shift nor
    /// ⌘ (Ctrl on Windows/Linux: links) is held. Whether it was taken. A taken press focuses the pane first, so the
    /// next key goes to the same host as the click (review F1).
    ///
    /// The press that moves focus into the pane (`was_focused` false: another pane or another window had it) is
    /// decided by the pane (review F4): in a PROD pane it only focuses, and its drag and release are swallowed, so a
    /// click meant to start typing never lands on a button of htop or mc on a production host; elsewhere it is
    /// reported too, as xterm and most terminals do.
    fn mouse_press(
        &mut self,
        button: mouse::Button,
        ev: &MouseDownEvent,
        was_focused: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if ev.modifiers.secondary(cx) {
            return false;
        }
        let Some(mode) = self.mouse_target(ev.modifiers.shift, cx) else {
            return false;
        };
        let Some((col, row)) = self.report_cell(ev.position) else {
            return false;
        };
        window.focus(&self.focus, cx);
        // A press always starts afresh (a release that never came ends here).
        self.mouse_held = None;
        self.mouse_swallowed = None;
        if !was_focused && self.link.prod() {
            self.mouse_swallowed = Some(button);
            cx.notify();
            return true;
        }
        self.mouse_held = Some(button);
        self.mouse_cell = Some((col, row));
        let report = mouse::MouseEvent {
            action: mouse::Action::Press,
            button: Some(button),
            mods: mouse_mods(&ev.modifiers),
            col,
            row,
        };
        self.send_mouse(&report, mode, cx);
        true
    }

    /// Pointer motion: reported (1002 with the held button, 1003 also with none) when it reaches another cell.
    /// Whether the move belonged to the program (a held or swallowed press): then nothing local follows it.
    fn mouse_motion(
        &mut self,
        ev: &MouseMoveEvent,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.mouse_swallowed.is_some() {
            return true;
        }
        let Some(held) = self.mouse_held else {
            // A drag of something else (a selection, a divider, files) is never reported; nor is a move over a pane
            // the user is not working in, or in a window in the background (review F3).
            if ev.pressed_button.is_some() || !self.mouse_focused(window, cx) {
                return false;
            }
            let Some(mode) = self.mouse_target(ev.modifiers.shift, cx) else {
                return false;
            };
            let Some(cell) = self.report_cell(ev.position) else {
                return false;
            };
            if self.mouse_cell != Some(cell) {
                self.mouse_cell = Some(cell);
                let report = mouse::MouseEvent {
                    action: mouse::Action::Motion,
                    button: None,
                    mods: mouse_mods(&ev.modifiers),
                    col: cell.0,
                    row: cell.1,
                };
                self.send_mouse(&report, mode, cx);
            }
            return false;
        };
        let mode = self.session.mouse_mode();
        if !mode.reporting() {
            // The program stopped tracking: the drag is over, with nothing to release (review F2).
            self.mouse_held = None;
            return false;
        }
        if !self.mouse_routes(&mode, false, cx) {
            // A card came up or the view scrolled back: no motion, the release still goes out.
            return true;
        }
        // A held drag follows the pointer to the grid's edge.
        let (col, row, _) = self.grid_cell_clamped(ev.position);
        let cell = (col, row);
        if self.mouse_cell != Some(cell) {
            self.mouse_cell = Some(cell);
            let report = mouse::MouseEvent {
                action: mouse::Action::Motion,
                button: Some(held),
                mods: mouse_mods(&ev.modifiers),
                col: cell.0,
                row: cell.1,
            };
            self.send_mouse(&report, mode, cx);
        }
        true
    }

    /// The release of a button whose press went to the program: reported there (wherever the pointer is now).
    /// Whether it was such a button (or a swallowed one).
    fn mouse_release(
        &mut self,
        button: mouse::Button,
        ev: &MouseUpEvent,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.mouse_swallowed == Some(button) {
            self.mouse_swallowed = None;
            return true;
        }
        if self.mouse_held != Some(button) {
            return false;
        }
        self.mouse_held = None;
        // The press was reported, so the release is too, Shift or not.
        if let Some(mode) = self.release_target(cx) {
            let (col, row, _) = self.grid_cell_clamped(ev.position);
            self.mouse_cell = Some((col, row));
            let report = mouse::MouseEvent {
                action: mouse::Action::Release,
                button: Some(button),
                mods: mouse_mods(&ev.modifiers),
                col,
                row,
            };
            self.send_mouse(&report, mode, cx);
        }
        true
    }

    /// Ends a held press whose release this pane will not see (review F2): it lost focus (another pane, a tab
    /// switch, a card), or the window went to the background. The program gets the release at the last reported
    /// cell if it still tracks the mouse, so a later move is never taken for a drag.
    fn end_mouse_press(&mut self, cx: &mut Context<Self>) {
        // A selection drag scrolls no more once the pane or the window lost focus (issue #275).
        self.stop_autoscroll();
        self.mouse_swallowed = None;
        let Some(button) = self.mouse_held.take() else {
            return;
        };
        if let Some(mode) = self.release_target(cx) {
            let (col, row) = self.mouse_cell.unwrap_or((0, 0));
            let report = mouse::MouseEvent {
                action: mouse::Action::Release,
                button: Some(button),
                mods: mouse::Mods::default(),
                col,
                row,
            };
            self.send_mouse(&report, mode, cx);
        }
    }

    /// Right or middle button released (over the pane or, after a reported press, anywhere).
    fn mouse_up_other(&mut self, ev: &MouseUpEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let button = match ev.button {
            MouseButton::Right => mouse::Button::Right,
            MouseButton::Middle => mouse::Button::Middle,
            _ => return,
        };
        self.mouse_release(button, ev, cx);
    }

    fn set_hover(&mut self, hit: Option<LinkHit>, cx: &mut Context<Self>) {
        if self.apply_hover(hit) {
            cx.notify();
        }
    }

    /// Makes `hit` the hovered link; whether it changed.
    fn apply_hover(&mut self, hit: Option<LinkHit>) -> bool {
        if hit.as_ref().map(|h| &h.key) == self.hover_link.as_ref().map(|h| &h.key) {
            return false;
        }
        if self.link_focus.is_none() {
            self.session
                .set_link_hover(hit.as_ref().map(|h| h.key.clone()));
        }
        self.hover_link = hit;
        true
    }

    /// A deliberate activation (⌘/Ctrl-click, or Enter on a focused link). Remote output alone never gets here.
    fn activate_link(&mut self, hit: LinkHit, cx: &mut Context<Self>) {
        let local = matches!(self.identity, Identity::Local { .. });
        let host = gethostname::gethostname().to_string_lossy().into_owned();
        match myxterm_terminal::links::decide(&hit.uri, &hit.text, local, &host) {
            LinkAction::Open => cx.open_url(&hit.uri),
            action => {
                self.link_card = Some(LinkCard {
                    uri: hit.uri,
                    text: hit.text,
                    action,
                });
                self.link_armed_at = Some(std::time::Instant::now());
            }
        }
        cx.notify();
    }

    /// A way chosen on the card of an address.
    fn open_address(&mut self, how: myxterm_terminal::address::How, cx: &mut Context<Self>) {
        use myxterm_terminal::address::How;
        // What is typed on, or the second click of a double one, must not choose.
        let armed = (self.link_armed_at)
            .is_none_or(|t| t.elapsed() >= std::time::Duration::from_millis(400));
        if !armed {
            return;
        }
        let Some(LinkCard {
            action: LinkAction::Address(a),
            uri,
            ..
        }) = self.link_card.take()
        else {
            return;
        };
        cx.emit(match how {
            // Into the connection box: the user name is missing, and Enter there connects.
            How::Ssh => TerminalEvent::ConnectTo(uri),
            how => TerminalEvent::OpenAddress(a, how),
        });
        cx.notify();
    }

    /// The choices on the card of an address: key, name and exact target.
    fn address_choices(
        &self,
        a: &myxterm_terminal::address::Address,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        use myxterm_terminal::address::How;
        let rows = How::ALL.into_iter().map(|how| {
            let name = match how {
                How::Ssh => "SSH",       // l10n: not-ui protocol name
                How::Telnet => "Telnet", // l10n: not-ui protocol name
                How::Web => myxterm_l10n::tr!(ctx = "a way to open an address", "Web page"),
                How::Ping => myxterm_l10n::tr!(ctx = "network tool", "Ping"),
            };
            let cap = match how {
                How::Ssh => "↵",
                How::Telnet => "T",
                How::Web => "W",
                How::Ping => "P",
            };
            div()
                .id(("address-choice", how as usize))
                .debug_selector(move || format!("address-choice-{}", how.key()))
                .role(gpui::Role::Button)
                .aria_label(name)
                .w_full()
                .min_h(px(28.0))
                .px_2()
                .flex()
                .items_center()
                .gap_2()
                .rounded(px(size::R_SM))
                .cursor_pointer()
                .hover(|s| s.bg(c(color::HOVER)))
                .on_click(cx.listener(move |v, _, _, cx| v.open_address(how, cx)))
                .child(crate::workspace::keycap(cap))
                .child(div().w(px(80.0)).flex_none().child(name))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .font_family(theme::MONO_FONT)
                        .text_color(c(color::TEXT_SECONDARY))
                        .child(a.target(how)),
                )
        });
        div().flex().flex_col().children(rows)
    }

    /// Keys while a link card or link focus is up: nothing reaches the shell.
    fn link_key(&mut self, k: &gpui::Keystroke, cx: &mut Context<Self>) {
        let plain = !k.modifiers.control && !k.modifiers.alt && !k.modifiers.platform;
        let key = k.key.as_str();
        let armed = self
            .link_armed_at
            .is_none_or(|t| t.elapsed() >= std::time::Duration::from_millis(400));
        if key == "enter" && !armed {
            return;
        }
        if let Some(LinkAction::Address(_)) = self.link_card.as_ref().map(|c| &c.action)
            && let Some(how) = myxterm_terminal::address::How::of_key(key)
        {
            if plain {
                self.open_address(how, cx);
            }
            return;
        }
        if let Some(card) = &self.link_card {
            let uri = card.uri.clone();
            match key {
                "escape" => self.link_card = None,
                "enter" if plain => match &card.action {
                    LinkAction::Confirm(_) => {
                        cx.open_url(&uri);
                        self.link_card = None;
                    }
                    LinkAction::Reveal(path) => {
                        cx.reveal_path(path);
                        self.link_card = None;
                    }
                    // Copy-first and refused cards have no Enter action (R1 M6): no default that opens.
                    _ => {}
                },
                "c" if plain => {
                    cx.write_to_clipboard(ClipboardItem::new_string(uri));
                    self.link_card = None;
                    self.break_note = Some(StripNote::new(
                        myxterm_l10n::tr!("Link address copied"),
                        false,
                    ));
                }
                "o" if plain && card.action == LinkAction::CopyFirst => {
                    cx.open_url(&uri);
                    self.link_card = None;
                }
                _ => {}
            }
            return;
        }
        let Some((links, idx)) = self.link_focus.as_mut() else {
            return;
        };
        let n = links.len();
        match key {
            "tab" if k.modifiers.shift => *idx = (*idx + n - 1) % n,
            "tab" | "down" | "right" => *idx = (*idx + 1) % n,
            "up" | "left" => *idx = (*idx + n - 1) % n,
            "escape" => {
                self.link_focus = None;
                self.session
                    .set_link_hover(self.hover_link.as_ref().map(|h| h.key.clone()));
                return;
            }
            "c" if plain => {
                cx.write_to_clipboard(ClipboardItem::new_string(links[*idx].uri.clone()));
                self.break_note = Some(StripNote::new(
                    myxterm_l10n::tr!("Link address copied"),
                    false,
                ));
                return;
            }
            "enter" if plain => {
                let hit = links[*idx].clone();
                self.link_focus = None;
                self.session.set_link_hover(None);
                self.activate_link(hit, cx);
                return;
            }
            _ => return,
        }
        self.session.set_link_hover(Some(links[*idx].key.clone()));
    }

    /// A card of the pane's own is at its top.
    fn card_on_top(&self) -> bool {
        self.link_card.is_some()
            || self.pending_paste.is_some()
            || self.zmodem_attention()
            || self.x_offer
    }

    /// "Show who and where" (palette; B45 review S1): the keyboard way to read the whole identity when
    /// the strip cuts it (its tooltip needs a pointer). A passing confirmation, never a focus change.
    fn show_identity(&mut self, _: &ShowPaneIdentity, _: &mut Window, cx: &mut Context<Self>) {
        let words = myxterm_l10n::tr!(
            ctx = "toast: the identity is the pane's plates, user, host and connection kind",
            "This pane: {identity}",
            identity = self.identity_words(cx)
        );
        cx.emit(TerminalEvent::Log(crate::session_log::Tell::Info(words)));
    }

    /// What this pane's connection may say about its host (`strip_trust`).
    pub(crate) fn trust(&self, cx: &App) -> crate::strip_trust::Trust {
        #[cfg(test)]
        if let Some(t) = self.trust_for_test {
            return t;
        }
        // tmux hasn't said yet which session and pane this is: nothing typed goes anywhere (TERM-113).
        if !self.exited && self.tmux().is_some_and(|t| t.pane.is_none()) {
            return crate::strip_trust::Trust::Connecting;
        }
        use crate::strip_trust::Link;
        let link = match &self.identity {
            // PROTO-112: only the holder of the key can speak, and the key came over this sign-in.
            id if id.is_built_in_mosh() || matches!(id, Identity::Ssh(t) if t.is_builtin()) => {
                let last = self
                    .vouching()
                    .and_then(|a| a.read(cx).connected().and_then(|c| c.hops.last()));
                match last {
                    Some(h) if h.certificate_hold.is_some() => Link::CertificateHold,
                    last => Link::BuiltIn {
                        known: last.map(|h| h.known),
                    },
                }
            }
            Identity::Ssh(_) => Link::SystemSsh,
            Identity::Mosh { .. } => Link::Mosh,
            _ => Link::Other,
        };
        crate::strip_trust::Trust::of(link, self.exited)
    }

    /// The strip's tooltip on the host: who and where whole, then how sure that is.
    pub(crate) fn who_and_how(&self, cx: &App) -> String {
        let mut out = self.who();
        if let Some(root) = root_at_sign_in(&self.identity) {
            out.push_str("  ·  ");
            out.push_str(root);
        }
        if let Some(account) = self.session.shell_account().filter(|_| self.admin()) {
            out.push_str(&admin_account(account));
        }
        let how = self.trust(cx).sentence();
        if !how.is_empty() {
            out.push_str("  ·  ");
            out.push_str(&how);
        }
        if let Some(more) = self.mosh_details() {
            out.push('\n');
            out.push_str(&more);
        }
        out
    }

    /// User, host (or shell, port) and the jump host.
    fn who(&self) -> String {
        match &self.identity {
            Identity::Local { shell } => format!("{shell} · {}", crate::platform::local_label()),
            Identity::Ssh(t) => match &t.jump {
                Some(j) => format!(
                    "{}  ·  {}",
                    t.place(),
                    myxterm_l10n::tr!(ctx = "identity strip", "via {jump}", jump = j)
                ),
                None => t.place(),
            },
            Identity::Mosh { label, .. } => label.clone(),
            Identity::Pod { place } => format!(
                "{}  ·  kubectl, {}",
                crate::connect::container_words(place),
                crate::platform::local_label()
            ),
            Identity::Serial { port, settings, .. } => format!("{port}  {settings}"),
            Identity::Rlogin(p) => match &p.via {
                Some(v) => format!(
                    "{}  ·  {}",
                    p.place(),
                    myxterm_l10n::tr!(ctx = "identity strip", "via {jump}", jump = v.shown())
                ),
                None => p.place(),
            },
            Identity::Telnet { host, port, via } => {
                let at = if *port == myxterm_sessions::TELNET_PORT {
                    host.clone()
                } else {
                    format!("{host}:{port}")
                };
                match via {
                    Some(v) => format!(
                        "{at}  ·  {}",
                        myxterm_l10n::tr!(ctx = "identity strip", "via {jump}", jump = v.shown())
                    ),
                    None => at,
                }
            }
        }
    }

    /// Who and where, whole, as one line: the plates the strip leads with (environment, LOCAL, ADMIN, TELNET), user,
    /// host (or shell, port), the jump host, the account of an ADMIN shell, the connection kind, and how sure the host is.
    pub(crate) fn identity_words(&self, cx: &App) -> String {
        let spec = strip_spec(&self.identity, self.environment.as_deref());
        let mut out = String::new();
        let mut plate = |p: &str| {
            out.push_str(p);
            out.push_str("  ");
        };
        if let Some(env) = spec.env.as_deref() {
            plate(&crate::workspace::env_label(env));
        }
        let kind = match &self.identity {
            Identity::Local { .. } => {
                plate("LOCAL"); // l10n: not-ui a plate: English in every language
                None
            }
            Identity::Ssh(t) => {
                if let Some(p) = &t.container {
                    plate(p.plate());
                }
                Some("SSH")
            }
            Identity::Pod { place } => {
                plate(place.plate());
                None
            }
            Identity::Mosh { .. } => Some("MOSH"),
            Identity::Serial { .. } => Some("SERIAL"),
            Identity::Rlogin(p) => {
                plate(p.plate());
                None
            }
            Identity::Telnet { .. } => {
                plate("TELNET"); // l10n: not-ui a plate: English in every language
                None
            }
        };
        if self.admin() {
            plate(crate::admin::TAG);
        }
        out.push_str(&self.who());
        if let Some(account) = self.session.shell_account().filter(|_| self.admin()) {
            out.push_str(&admin_account(account));
        }
        if let Some(kind) = kind {
            out.push_str("  ·  ");
            out.push_str(kind);
        }
        let how = self.trust(cx).sentence();
        if !how.is_empty() {
            out.push_str("  ·  ");
            out.push_str(&how);
        }
        out
    }

    /// Links on screen… (palette): keyboard focus on the first link; Tab / arrows move, Enter activates.
    fn focus_links(&mut self, _: &FocusLinks, _window: &mut Window, cx: &mut Context<Self>) {
        let links = self.session.visible_links();
        if links.is_empty() {
            self.break_note = Some(StripNote::new(
                myxterm_l10n::tr!("No links on screen"),
                false,
            ));
        } else {
            self.session.set_link_hover(Some(links[0].key.clone()));
            self.link_focus = Some((links, 0));
            self.link_armed_at = Some(std::time::Instant::now());
        }
        cx.notify();
    }

    fn jump_prompt(&mut self, older: bool, cx: &mut Context<Self>) {
        if !self.session.jump_prompt(older) {
            self.break_note = Some(StripNote::new(
                if older {
                    myxterm_l10n::tr!("No earlier prompt (needs shell integration, OSC 133)")
                } else {
                    myxterm_l10n::tr!("No later prompt")
                },
                false,
            ));
        } else {
            self.break_note = None;
        }
        cx.notify();
    }

    /// TERM-123.
    pub(crate) fn line_times(&self) -> bool {
        self.line_times
    }

    fn toggle_line_times(
        &mut self,
        _: &ToggleLineTimes,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.session.has_line_times() {
            let why = myxterm_l10n::tr!(
                "Line times aren't available for programs that run on this Windows computer"
            );
            return self.say(why, cx);
        }
        self.line_times = !self.line_times;
        self.session.set_line_times(self.line_times);
        cx.notify();
        if self.line_times {
            let on = myxterm_l10n::tr!(
                "Line times are on: lines received from now on show theirs at the right"
            );
            self.say(on, cx);
        }
    }

    /// Whether "Tell me when it goes quiet" is on here (TERM-145).
    pub(crate) fn quiet_watch(&self) -> bool {
        self.session.alerts().quiet() != Quiet::Off
    }

    fn stop_quiet_watch(&mut self) {
        self.session.alerts().watch_quiet(false);
        self.quiet_timer = None;
    }

    fn toggle_quiet_watch(
        &mut self,
        _: &ToggleQuietWatch,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.quiet_watch() {
            self.stop_quiet_watch();
            return self.say(myxterm_l10n::tr!("No longer waiting for quiet"), cx);
        }
        if self.exited {
            return;
        }
        self.session.alerts().watch_quiet(true);
        let on = myxterm_l10n::tr!(
            "Waiting for quiet: you are told once, when output came and then none for {n} s",
            n = QUIET_AFTER.as_secs()
        );
        self.say(&on, cx);
    }

    /// Output came while "Tell me when it goes quiet" is on: one timer until the silence would be long enough. More
    /// output in between only makes it wait for the rest; no timer runs before the first output or after the end.
    fn arm_quiet_timer(&mut self, cx: &mut Context<Self>) {
        let Quiet::In(first) = self.session.alerts().quiet() else {
            return;
        };
        if self.quiet_timer.is_some() {
            return;
        }
        self.quiet_timer = Some(cx.spawn(async move |this, cx| {
            let mut wait = first;
            loop {
                cx.background_executor()
                    .timer(wait + std::time::Duration::from_millis(1))
                    .await;
                let next = this.update(cx, |v, cx| match v.session.alerts().quiet() {
                    Quiet::In(d) if d.is_zero() => {
                        v.stop_quiet_watch();
                        v.say(&crate::workspace::pane_alerts::went_quiet(), cx);
                        cx.emit(TerminalEvent::Alert(Alert::Quiet));
                        None
                    }
                    Quiet::In(d) => Some(d),
                    Quiet::Off | Quiet::NoOutputYet => None,
                });
                match next {
                    Ok(Some(d)) => wait = d,
                    _ => break,
                }
            }
        }));
    }

    #[cfg(test)]
    pub(crate) fn toggle_quiet_for_test(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.toggle_quiet_watch(&ToggleQuietWatch, window, cx);
    }

    #[cfg(test)]
    pub(crate) fn quiet_timer_for_test(&self) -> bool {
        self.quiet_timer.is_some()
    }

    /// The shell said which folder it is in. One inside a container is not one of the host's, whatever host name the
    /// report gives (PROTO-104).
    fn folder_reported(&mut self, wd: myxterm_terminal::WorkingDir, cx: &mut Context<Self>) {
        self.suggest_reported(&wd.host);
        if self.identity.container().is_none() && self.cwd.as_ref() != Some(&wd) {
            self.cwd = Some(wd);
            cx.emit(TerminalEvent::CwdChanged);
        }
    }

    /// Tests: the session's alerts, and their notice as the session's thread sends it.
    #[cfg(test)]
    pub(crate) fn alerts_for_test(
        &mut self,
        put: impl FnOnce(&myxterm_terminal::alerts::AlertSlot),
        cx: &mut Context<Self>,
    ) {
        put(self.session.alerts());
        let inbox = NoticeInbox::default();
        inbox.post(Notice::Alert);
        self.handle(inbox.take(), cx);
    }

    fn copy_with_times(&mut self, _: &CopyWithTimes, _window: &mut Window, cx: &mut Context<Self>) {
        let clock = crate::line_times::Clock::new();
        let text = self
            .session
            .selection_text_with_times(&|ms| clock.full(ms), "- ");
        let Some(text) = text else {
            return self.say(myxterm_l10n::tr!("Select the lines to copy first"), cx);
        };
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.say(myxterm_l10n::tr!("Copied with line times"), cx);
    }

    /// A short note on this pane's strip.
    pub(crate) fn say(&mut self, text: &str, cx: &mut Context<Self>) {
        self.break_note = Some((text.to_string(), false).into());
        cx.notify();
    }

    /// TERM-148: a command as typed, and what it printed.
    fn copy_command_and_output(
        &mut self,
        _: &CopyCommandAndOutput,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let note = match self.session.command_with_output() {
            Some(b) => {
                cx.write_to_clipboard(ClipboardItem::new_string(b.text));
                myxterm_l10n::trn!(
                    n = b.output_lines,
                    one = "Copied the command and {n} line of output",
                    other = "Copied the command and {n} lines of output"
                )
            }
            None => myxterm_l10n::tr!("No command found (needs shell integration, OSC 133)").into(),
        };
        self.say(&note, cx);
    }

    fn copy_last_output(
        &mut self,
        _: &CopyLastOutput,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.break_note = Some(
            match self.session.last_command_output() {
                Some(text) => {
                    let lines = text.lines().count();
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                    (
                        myxterm_l10n::trn!(
                            n = lines,
                            one = "Copied {n} line of output",
                            other = "Copied {n} lines of output"
                        ),
                        false,
                    )
                }
                None => (
                    myxterm_l10n::tr!("No command output found (needs shell integration, OSC 133)")
                        .into(),
                    false,
                ),
            }
            .into(),
        );
        cx.notify();
    }

    fn mouse_up(&mut self, ev: &MouseUpEvent, _window: &mut Window, cx: &mut Context<Self>) {
        self.sb_release(cx);
        if self.mouse_release(mouse::Button::Left, ev, cx) {
            return;
        }
        // "Copy on select" (TERM-124): the selection just finished with the mouse goes to the clipboard. A plain
        // click selects nothing and leaves the clipboard alone.
        let (clipboard, primary) = (copy_on_select(), primary_selection());
        if copy_on_release(self.selecting, clipboard || primary)
            && let Some(text) = self.session.selection_text()
        {
            if primary {
                write_primary(&text, cx);
            }
            if clipboard {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            }
        }
        self.selecting = false;
        self.sel_pointer = None;
        self.stop_autoscroll();
        cx.notify();
    }

    /// A left release outside the terminal (over another pane, the strip or a divider): ends this pane's selection
    /// there too. Every other pane ignores it (no redraw for a click elsewhere).
    fn mouse_up_out(&mut self, ev: &MouseUpEvent, window: &mut Window, cx: &mut Context<Self>) {
        let left = Some(mouse::Button::Left);
        if self.selecting || self.mouse_held == left || self.mouse_swallowed == left {
            self.mouse_up(ev, window, cx);
        }
    }

    /// Right or middle click: "Paste with the mouse" (TERM-124), when Settings turns that button on. In a PROD pane
    /// (UI_SPEC §5: right-click paste off) only a right click, and only with "Allow right-click paste in PROD tabs"
    /// (issue #467); the paste itself takes the same path as ⌘V / Ctrl+Shift+V, so a
    /// multi-line or hidden-character paste still waits for Enter. With "Right: copy or paste" (issue #344) a right
    /// click on a selection copies it and clears it instead, in every pane (nothing reaches the session).
    fn mouse_paste(&mut self, ev: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let right = ev.button == MouseButton::Right;
        // Issue #391: Ctrl+right-click (Cmd on macOS) opens the pane's menu whatever "Paste with the mouse" and the
        // program say, so a right-click-paste user still has it.
        if right && ev.modifiers.secondary(cx) {
            window.focus(&self.focus, cx);
            cx.emit(TerminalEvent::ContextMenu {
                at: ev.position,
                keyboard: false,
            });
            cx.notify();
            return;
        }
        let was_focused = self.mouse_focused(window, cx);
        let now = cx.background_executor().now();
        let lately =
            |t: Option<std::time::Instant>| t.is_some_and(|t| now.duration_since(t) < SAME_GESTURE);
        // The keyboard was in the terminal itself (not in its find bar), and this press didn't raise the window.
        let raised = lately(self.raised_at.take());
        let in_front = was_focused && self.focus.is_focused(window) && !raised;
        // A program that asked for the mouse gets the button instead (mc's menus, tmux); Shift pastes as before.
        let button = if right {
            mouse::Button::Right
        } else {
            mouse::Button::Middle
        };
        if self.mouse_press(button, ev, in_front, window, cx) {
            return;
        }
        // The same PROD state as every other guard of the pane (kept current by `rebind_safety`). Refused for PROD
        // only: an ADMIN pane follows the setting. Both take the strict rule in `paste_text` (issue #360 M1).
        let prod = self.link.prod();
        let admin = self.admin();
        let refused =
            crate::admin::mouse_paste_refused(prod, admin, right && right_paste_in_prod());
        // The second click of a double click, or the one after a copy, is not a paste of its own (review S7).
        let bounce = crate::admin::strict_paste(prod, admin)
            && (ev.click_count > 1 || lately(self.right_copied_at.take()));
        let setting = mouse_paste_setting();
        // Only a selection with something in it is copied: a press that never moved selected nothing, so that right
        // click pastes (an empty copy would wipe the clipboard and paste nothing; Fable M3.10).
        let selection = (right && setting.right_copies())
            .then(|| self.session.selection_text())
            .flatten();
        // TERM-152 (Linux): the middle button pastes the primary selection, unless the setting gives it the clipboard.
        let primary = !right && middle_is_primary(setting, primary_selection());
        let setting = if primary {
            crate::app_settings::MousePaste::MiddleClick
        } else {
            setting
        };
        match click_paste(setting, right, refused, selection.is_some()) {
            ClickPaste::Ignore if right => {
                window.focus(&self.focus, cx);
                cx.emit(TerminalEvent::ContextMenu {
                    at: ev.position,
                    keyboard: false,
                });
                cx.notify();
            }
            ClickPaste::Ignore => {}
            ClickPaste::Copy => {
                window.focus(&self.focus, cx);
                if let Some(text) = selection {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                }
                self.session.selection_clear();
                self.right_copied_at = Some(now);
                cx.notify();
            }
            ClickPaste::RefusedProd => {
                window.focus(&self.focus, cx);
                let mac = cfg!(target_os = "macos");
                self.break_note = Some(if right_paste_in_prod() {
                    prod_middle_note(mac)
                } else {
                    prod_paste_note(mac)
                });
                cx.notify();
            }
            // Issue #360 S1: the click that brings an ADMIN or PROD pane forward only focuses it.
            ClickPaste::Paste
                if bounce || !crate::admin::activation_click_pastes(prod, admin, in_front) =>
            {
                window.focus(&self.focus, cx);
                cx.notify();
            }
            // M2: one clipboard read, and the text read is the text checked, shown and sent (`paste_text`).
            ClickPaste::Paste => {
                window.focus(&self.focus, cx);
                if prod && !PROD_RIGHT_SAID.swap(true, std::sync::atomic::Ordering::Relaxed) {
                    // Once per run: a copied or edited settings file turns this on without the question (review S5).
                    self.break_note = Some(StripNote::new(
                        myxterm_l10n::tr!(
                            safety,
                            "Right-click paste is allowed in PROD (Settings > Terminal)"
                        ),
                        false,
                    ));
                }
                let item = if primary {
                    read_primary(cx)
                } else {
                    cx.read_from_clipboard()
                };
                if primary && item.is_none() {
                    // Nothing is selected anywhere: a click that does nothing, as elsewhere.
                    cx.notify();
                    return;
                }
                let text = self.pasted_content(item, true, cx);
                self.paste_from(text, true, false, cx);
            }
        }
    }

    fn scroll_wheel(&mut self, ev: &ScrollEvent, window: &mut Window, cx: &mut Context<Self>) {
        // Ctrl + wheel zooms this pane (issue #278), the same step and range as Ctrl+= / Ctrl+-, and goes to no
        // program, also one that asked for the mouse.
        if wheel_zooms(&ev.modifiers) {
            let steps = wheel_zoom_steps(&ev.delta, WHEEL_LINES_PER_NOTCH);
            let whole = take_zoom_steps(&mut self.zoom_acc, steps);
            if whole != 0.0 {
                self.zoom(whole, cx);
            }
            return;
        }
        self.zoom_acc = 0.0;
        if self.wheel_sideways(ev, cx) {
            return;
        }
        let line_h = self.cell.1;
        let d = ev.delta.pixel_delta(line_h);
        // Windows, X11 and macOS turn Shift+wheel into a horizontal turn: with Shift held and no vertical part, the
        // horizontal part is the turn (Shift+wheel is the local scrollback, REG-041).
        let dy = if ev.modifiers.shift && d.y == px(0.0) {
            d.x
        } else {
            d.y
        };
        let step = f32::from(dy) / f32::from(line_h);
        // A delta that is not a finite number (an X11 smooth-scroll axis with a zero increment) would poison the
        // accumulator: every later turn would send nothing.
        if !step.is_finite() {
            return;
        }
        self.scroll_acc += step;
        let lines = self.scroll_acc.trunc();
        if lines == 0.0 {
            return;
        }
        self.scroll_acc -= lines;
        let up = lines > 0.0;
        let n = (lines.abs() as usize).min(WHEEL_MAX_LINES);
        // Shift keeps the wheel on the local scrollback whatever the program asked for (REG-041).
        let shift = ev.modifiers.shift;
        // A program that asked for the mouse gets wheel reports (64 up, 65 down), one per line, from the pane the
        // user works in (review F3); over another pane the wheel stays local.
        let mode = self.session.mouse_mode();
        if self.mouse_routes(&mode, shift, cx)
            && self.mouse_focused(window, cx)
            && let Some((col, row)) = self.report_cell(ev.position)
        {
            let report = mouse::MouseEvent {
                action: mouse::Action::Press,
                button: Some(if up {
                    mouse::Button::WheelUp
                } else {
                    mouse::Button::WheelDown
                }),
                mods: mouse_mods(&ev.modifiers),
                col,
                row,
            };
            self.mouse_cell = Some((col, row));
            if let Some(r) = mouse::encode(&report, mode.encoding) {
                self.settle_type_ahead(cx);
                self.line_buf.poison();
                self.session.write(r.as_bytes().repeat(n));
            }
            return;
        }
        if !shift && mode.wheel_as_arrows() {
            // While sign-in holds input back (a card is up), the wheel sends no arrow keys either.
            if self.link_card.is_some()
                || self.link_focus.is_some()
                || self.session.copy_mode()
                || self.slow.is_some()
                || self.input_blocked(cx)
            {
                return;
            }
            // Alternate screen (vim, less) with 1007 on, as xterm and alacritty do: the wheel becomes cursor keys.
            let key = mouse::alternate_scroll_key(up, mode.app_cursor);
            self.line_buf.poison();
            self.session.write(key.repeat(n));
        } else {
            self.session.scroll(lines as i32);
            if self.selecting {
                // The wheel during a selection drag scrolls it on, as autoscroll does.
                let (col, row, side) = self.grid_cell_clamped(ev.position);
                self.session.selection_update(col, row, side);
            }
            self.sb_poke(cx);
        }
        cx.notify();
    }

    /// Shows the overlay scrollbar for [`SB_LINGER`] more (issue #175). One one-shot timer per burst: it sleeps until
    /// the latest deadline, hides the bar and ends; nothing runs without input.
    fn sb_poke(&mut self, cx: &mut Context<Self>) {
        let (_, history) = self.session.scroll_position();
        if history == 0 || self.session.alt_screen() {
            return;
        }
        self.sb.until = Some(std::time::Instant::now() + SB_LINGER);
        if self.sb.timer.is_some() {
            return;
        }
        self.sb.timer = Some(cx.spawn(async move |this, cx| {
            loop {
                let wait = this
                    .update(cx, |v, _| {
                        v.sb.until
                            .map(|u| u.saturating_duration_since(std::time::Instant::now()))
                    })
                    .ok()
                    .flatten();
                match wait {
                    Some(w) if !w.is_zero() => cx.background_executor().timer(w).await,
                    _ => break,
                }
            }
            this.update(cx, |v, cx| {
                v.sb.until = None;
                v.sb.timer = None;
                cx.notify();
            })
            .ok();
        }));
    }

    /// The scrollbar's track in window px: (top, height).
    fn sb_track(&self) -> Option<(f32, f32)> {
        let b = self.bounds?;
        let h = f32::from(b.size.height) - 2.0 * SB_INSET;
        (h > 0.0).then_some((f32::from(b.origin.y) + SB_INSET, h))
    }

    /// The scrollbar's thumb in window px while the pointer is on the bar or drags it.
    pub(crate) fn thumb_in_use(&self) -> Option<Bounds<Pixels>> {
        if self.session.alt_screen() || !(self.sb.hover || self.sb.drag.is_some()) {
            return None;
        }
        let (offset, history) = self.session.scroll_position();
        let (b, (top, track)) = self.bounds.zip(self.sb_track())?;
        let rows = self.session.size().rows;
        let (t, h) = thumb_geometry(history, rows, offset, track, SB_MIN_THUMB)?;
        Some(Bounds::new(
            point(b.right() - px(SB_HIT), px(top + t)),
            gsize(px(SB_HIT), px(h)),
        ))
    }

    /// The pointer is in the scrollbar's strip at the pane's right edge.
    fn sb_near(&self, pos: Point<Pixels>) -> bool {
        self.bounds.is_some_and(|b| {
            let (x, y) = (f32::from(pos.x), f32::from(pos.y));
            x >= f32::from(b.right()) - SB_HIT
                && x <= f32::from(b.right())
                && y >= f32::from(b.top())
                && y <= f32::from(b.bottom())
        })
    }

    /// The pointer entered or left the bar's strip: show it while there, then for [`SB_LINGER`].
    fn sb_set_hover(&mut self, near: bool, cx: &mut Context<Self>) {
        if self.sb.hover != near {
            self.sb.hover = near;
            if !near {
                self.sb_poke(cx);
            }
            cx.notify();
        }
    }

    /// A left press on the bar: on the thumb it starts a drag; on the track it pages toward the press. Whether the
    /// bar took the press (then no selection starts).
    fn sb_mouse_down(&mut self, pos: Point<Pixels>, cx: &mut Context<Self>) -> bool {
        if !self.sb_near(pos) || self.session.alt_screen() {
            return false;
        }
        let (offset, history) = self.session.scroll_position();
        let rows = self.session.size().rows;
        let Some((top, track)) = self.sb_track() else {
            return false;
        };
        let Some((t, h)) = thumb_geometry(history, rows, offset, track, SB_MIN_THUMB) else {
            return false;
        };
        let y = f32::from(pos.y) - top;
        if y >= t && y <= t + h {
            self.sb.drag = Some(y - t);
        } else {
            let page = i32::from(rows.max(1));
            self.session.scroll(if y < t { page } else { -page });
        }
        self.sb.hover = true;
        cx.notify();
        true
    }

    /// Tests elsewhere (the workspace): the centre of grid cell (col, row) in window px, once laid out.
    #[cfg(test)]
    pub(crate) fn cell_centre(&self, col: u16, row: u16) -> Option<Point<Pixels>> {
        let b = self.bounds?;
        Some(point(
            b.origin.x + self.pad.0 + self.cell.0 * (f32::from(col) + 0.5),
            b.origin.y + self.pad.1 + self.cell.1 * (f32::from(row) + 0.5),
        ))
    }

    /// Tests elsewhere (the workspace): the grid's bounds in the window, once laid out.
    #[cfg(test)]
    pub(crate) fn test_bounds(&self) -> Option<Bounds<Pixels>> {
        self.bounds
    }

    /// Tests elsewhere (the workspace): where the cells are, the size of one, and how many columns there are.
    #[cfg(test)]
    pub(crate) fn grid_for_test(&self) -> (Bounds<Pixels>, Pixels, u16) {
        let b = self.bounds.expect("laid out");
        let at = Bounds::new(b.origin + point(self.pad.0, self.pad.1), b.size);
        (at, self.cell.0, self.session.size().cols)
    }

    /// Tests elsewhere (the workspace): (scrollback offset, the thumb's centre in window px, a drag is held).
    #[cfg(test)]
    pub(crate) fn scrollbar_probe(&self) -> (usize, Option<Point<Pixels>>, bool) {
        let (offset, history) = self.session.scroll_position();
        let thumb = self
            .bounds
            .zip(self.sb_track())
            .and_then(|(b, (top, track))| {
                let (t, h) = thumb_geometry(
                    history,
                    self.session.size().rows,
                    offset,
                    track,
                    SB_MIN_THUMB,
                )?;
                Some(point(b.right() - px(4.0), px(top + t + h / 2.0)))
            });
        (offset, thumb, self.sb.drag.is_some())
    }

    /// The thumb follows a drag: the view scrolls so the thumb's top is where the pointer holds it.
    fn sb_drag_to(&mut self, y: Pixels, cx: &mut Context<Self>) {
        let Some(grab) = self.sb.drag else { return };
        let (offset, history) = self.session.scroll_position();
        let Some((top, track)) = self.sb_track() else {
            return;
        };
        let rows = self.session.size().rows;
        let Some((_, h)) = thumb_geometry(history, rows, offset, track, SB_MIN_THUMB) else {
            return;
        };
        let to = offset_for_thumb_top(history, f32::from(y) - top - grab, track, h);
        if to != offset {
            self.session.scroll_to_offset(to);
            cx.notify();
        }
    }

    fn sb_release(&mut self, cx: &mut Context<Self>) {
        if self.sb.drag.take().is_some() {
            self.sb_poke(cx);
            cx.notify();
        }
    }

    /// Removes note `i`; focus goes back to the terminal (the button had it, or the pointer was there).
    fn dismiss_note(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        if i < self.notes.len() {
            self.notes.remove(i);
            window.focus(&self.focus, cx);
            cx.notify();
        }
    }

    fn dismiss_notes(
        &mut self,
        _: &DismissPaneNotes,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.notes.is_empty() || self.x_offer {
            self.notes.clear();
            self.x_offer = false;
            cx.notify();
        }
    }

    /// A note's button. "Start XQuartz" starts it off the UI thread, then says what to do next.
    fn note_action(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(n) = self.notes.get(i) else { return };
        if n.action == Some(NoteAction::Reconnect) {
            window.focus(&self.focus, cx);
            cx.emit(TerminalEvent::ReconnectLive);
            return;
        }
        if n.action == Some(NoteAction::OpenFiles) {
            cx.emit(TerminalEvent::OpenFiles);
            return;
        }
        let Some(NoteAction::StartXQuartz) = n.action else {
            return;
        };
        let started = n.clone();
        window.focus(&self.focus, cx);
        self.start_xquartz_for(started, cx);
    }

    /// The palette's "Start XQuartz" (the keyboard way: Tab in the terminal goes to the shell, X11_R3 G3). Replaces this
    /// pane's offer, or adds the outcome as a note when there is none.
    fn start_xquartz(&mut self, _: &StartXQuartz, _window: &mut Window, cx: &mut Context<Self>) {
        let offer = self
            .notes
            .iter()
            .find(|n| n.action == Some(NoteAction::StartXQuartz))
            .cloned();
        match offer {
            Some(n) => self.start_xquartz_for(n, cx),
            None => {
                let placeholder = Note {
                    level: NoteLevel::Info,
                    text: myxterm_l10n::tr!("Starting XQuartz…").into(),
                    action: None,
                };
                push_note(&mut self.notes, placeholder.clone());
                cx.notify();
                self.start_xquartz_for(placeholder, cx);
            }
        }
    }

    /// Runs the start off the UI thread and replaces `started` (wherever it is by then) with the outcome.
    fn start_xquartz_for(&mut self, started: Note, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let r = cx
                .background_spawn(async { crate::platform::start_xquartz() })
                .await;
            let _ = this.update(cx, |v, cx| {
                // The note may have moved or gone while `open` ran: replace it where it is now.
                if let Some(slot) = v.notes.iter_mut().find(|n| **n == started) {
                    *slot = started_note(r);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// The note bar: one row per note, between the identity strip and the terminal, so it pushes the grid down
    /// instead of covering its first lines. Each row has a real button (22 px target, Tab stop, Enter/Space) to
    /// dismiss it; "Dismiss pane notes" in the palette clears them all from the keyboard.
    fn notes_bar(&self, cx: &mut Context<Self>) -> Option<gpui::Div> {
        if self.notes.is_empty() {
            return None;
        }
        let mut col = div().flex().flex_col().flex_none();
        for (i, n) in self.notes.iter().enumerate() {
            let warn = n.level == NoteLevel::Warn;
            col = col.child(
                div()
                    .h(px(28.0))
                    .px_2()
                    .flex()
                    .items_center()
                    .gap_2()
                    .border_b_1()
                    .border_color(c(color::SEPARATOR))
                    .text_size(px(size::UI_SECONDARY))
                    .map(|d| {
                        if warn {
                            d.bg(theme::tint(color::WARN)).text_color(c(color::TEXT))
                        } else {
                            d.bg(c(color::SURFACE)).text_color(c(color::TEXT_SECONDARY))
                        }
                    })
                    .child(crate::assets::icon(
                        if warn { "warning" } else { "info" },
                        13.0,
                        if warn {
                            color::WARN
                        } else {
                            color::TEXT_TERTIARY
                        },
                    ))
                    // One line, the full text in the tooltip: a long note never grows the bar (each height change
                    // resizes the terminal; X11_R3 G2).
                    .child(
                        div()
                            .id(("pane-note-text", i))
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .tooltip(crate::files_panel::tip(n.text.clone(), &[]))
                            .child(crate::select_text::select_text("notes", i, n.text.clone())),
                    )
                    .when(n.action == Some(NoteAction::Reconnect), |d| {
                        d.child(
                            crate::workspace::focusable_flat(Self::strip_button(
                                "note-reconnect",
                                myxterm_l10n::tr!(ctx = "reconnect bar", "Reconnect"),
                            ))
                            .flex_none()
                            .on_click(cx.listener(
                                move |this, _, window, cx| this.note_action(i, window, cx),
                            )),
                        )
                    })
                    .when(n.action == Some(NoteAction::OpenFiles), |d| {
                        d.child(
                            crate::workspace::focusable_flat(Self::strip_button(
                                "note-open-files",
                                myxterm_l10n::tr!("Open files"),
                            ))
                            .debug_selector(|| "note-open-files".into())
                            .flex_none()
                            .on_click(cx.listener(
                                move |this, _, window, cx| this.note_action(i, window, cx),
                            )),
                        )
                    })
                    .when(n.action == Some(NoteAction::StartXQuartz), |d| {
                        d.child(
                            crate::workspace::focusable_flat(Self::strip_button(
                                "note-start-xquartz",
                                myxterm_l10n::tr!("Start XQuartz"),
                            ))
                            .flex_none()
                            .on_click(cx.listener(
                                move |this, _, window, cx| this.note_action(i, window, cx),
                            )),
                        )
                    })
                    .children(
                        (n.action == Some(NoteAction::RootPassword))
                            .then(|| self.root_row(cx))
                            .flatten(),
                    )
                    .child(
                        crate::workspace::focusable_flat(div().id(("pane-note-close", i)))
                            .size(px(22.0))
                            .flex()
                            .flex_none()
                            .items_center()
                            .justify_center()
                            .rounded(px(size::R_SM))
                            .cursor_pointer()
                            .hover(|s| s.bg(c(color::HOVER)))
                            .tooltip(crate::files_panel::tip(
                                myxterm_l10n::tr!(ctx = "pane note", "Dismiss"),
                                &[],
                            ))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.dismiss_note(i, window, cx)
                            }))
                            .child(crate::assets::icon("close", 12.0, color::TEXT_TERTIARY)),
                    ),
            );
        }
        Some(col)
    }

    /// SER-102: the port's lines, its name and whether the session is PROD; `None` unless this is a live serial tab.
    pub(crate) fn serial_port(&self) -> Option<(myxterm_terminal::Port, String, bool)> {
        let Identity::Serial { port, .. } = &self.identity else {
            return None;
        };
        let lines = self.session.port().filter(|_| !self.exited)?;
        Some((lines, port.clone(), self.link.prod()))
    }

    /// A serial tab whose port isn't open (unplugged, taken, ended).
    pub(crate) fn serial_closed(&self) -> bool {
        matches!(self.identity, Identity::Serial { .. }) && self.serial_port().is_none()
    }

    #[cfg(all(test, target_os = "macos"))]
    pub(crate) fn port_for_picture(&self) -> Option<myxterm_terminal::Port> {
        self.session.port()
    }

    /// Whether DTR and RTS may be switched now, else why not.
    pub(crate) fn may_switch_lines(&self) -> Result<(), &'static str> {
        if self.watch_only() {
            return Err(myxterm_l10n::tr!(
                safety,
                "That terminal is watch only: nothing was switched."
            ));
        }
        if self.exited || self.slow.is_some() || self.session.may_switch_lines().is_err() {
            return Err(myxterm_l10n::tr!(
                "That terminal can't take input right now: nothing was switched."
            ));
        }
        Ok(())
    }

    /// Send BREAK (serial tabs): holds the line in BREAK for the session's length, after any queued input. Runs on
    /// the session's writer thread, so the UI never waits for it.
    fn send_break(&mut self, _: &SendBreak, _window: &mut Window, cx: &mut Context<Self>) {
        let Identity::Serial {
            port, break_len, ..
        } = &self.identity
        else {
            return;
        };
        let (break_len, machine) = (*break_len, myxterm_serial::is_virtual(port));
        if self.exited || self.locked_out(cx) {
            return;
        }
        if machine {
            let why = myxterm_l10n::tr!("A virtual port has no BREAK: nothing was sent.");
            self.break_note = Some((why.to_owned(), true).into());
            return cx.notify();
        }
        if self.slow.is_some() {
            self.break_note = Some(slow_paste::busy_note());
            return cx.notify();
        }
        self.break_note = Some(
            match self.session.send_break(break_len) {
                Ok(()) => (
                    myxterm_l10n::tr!("BREAK sent ({ms} ms)", ms = break_len.as_millis()),
                    false,
                ),
                Err(e) => (myxterm_l10n::tr!("BREAK failed: {e}", e = e), true),
            }
            .into(),
        );
        cx.notify();
    }

    fn copy(&mut self, _: &Copy, _window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = self.session.selection_text() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    fn paste(&mut self, _: &Paste, _window: &mut Window, cx: &mut Context<Self>) {
        let item = cx.read_from_clipboard();
        let text = self.pasted_content(item, false, cx);
        self.paste_text(text, cx);
    }

    /// The one way clipboard text reaches the session, whatever asked for it (the Paste action or a mouse button).
    /// TERM-125: a command from the history sheet, through the paste path (paste guard, PROD rules), never with
    /// Enter. Refused, with the reason, when this pane can't take input now.
    pub(crate) fn insert_command(
        &mut self,
        text: &str,
        cx: &mut Context<Self>,
    ) -> Result<(), &'static str> {
        self.insert(text, false, cx)
    }

    /// AUTO-001: [`Self::insert_command`] for this pane only, also while multi-input is on: one click must not type into
    /// several hosts.
    pub(crate) fn insert_here(
        &mut self,
        text: &str,
        cx: &mut Context<Self>,
    ) -> Result<(), &'static str> {
        self.insert(text, true, cx)
    }

    /// AUTO-001: [`Self::insert_here`] and then Enter, for a button on which the user ticked that. `Some`: it is there without
    /// Enter, and why. A false "without" costs the user one key, a false Enter can cost a server: so only where an empty line
    /// of this session's own shell surely waits.
    pub(crate) fn insert_and_run(
        &mut self,
        text: &str,
        cx: &mut Context<Self>,
    ) -> Result<Option<&'static str>, &'static str> {
        let prod_place = crate::place::leads_to_prod(&self.identity);
        let why = self.with_line(|line| self.no_enter(text, Some(line), prod_place));
        self.enter_next = why.is_none().then(|| Run {
            text: text.to_owned(),
            on_empty: self.with_line(|line| line.waits_empty()),
        });
        let put = self.insert(text, true, cx);
        self.enter_next = None;
        put?;
        Ok(self.asks_first().or(why))
    }

    /// AUTO-001: [`Self::insert_here`] for a button that presses no Enter here because of `why`; what there is to say then.
    pub(crate) fn insert_only(
        &mut self,
        text: &str,
        why: &'static str,
        cx: &mut Context<Self>,
    ) -> Result<Option<&'static str>, &'static str> {
        self.insert_here(text, cx)?;
        Ok(Some(self.asks_first().unwrap_or(why)))
    }

    /// The paste card is up: nothing of the text is there yet.
    fn asks_first(&self) -> Option<&'static str> {
        (self.pending_paste.is_some())
            .then(|| myxterm_l10n::tr!("Without Enter: the terminal asks about this text first."))
    }

    /// Why Enter isn't pressed behind `text` here. For every frame, so without [`crate::place::leads_to_prod`]: whoever
    /// promises an Enter asks that once.
    pub(crate) fn not_run(&self, text: &str) -> Option<&'static str> {
        self.with_line(|line| self.no_enter(text, Some(line), false))
    }

    /// `line`: `None` once the text is there and Enter is due. `prod_place`: [`crate::place::leads_to_prod`].
    fn no_enter(
        &self,
        text: &str,
        line: Option<enter_rule::Line>,
        prod_place: bool,
    ) -> Option<&'static str> {
        use enter_rule::Why;
        let place = enter_rule::Place {
            prod: self.link.prod(),
            prod_place,
            group: self.member,
            admin: self.admin(),
            away: !self.suggest_at_home(),
            program: self.session.alt_screen(),
            text,
            line,
        };
        let why = enter_rule::why_not(crate::workspace::only_at_prompt(), &place)?;
        Some(match why {
            Why::Prod | Why::Admin => crate::snippet_sheet::guarded(),
            Why::ProdPlace => crate::snippet_sheet::prod_place(),
            Why::Group => myxterm_l10n::tr!(
                safety,
                "Inserted without Enter: this pane is in a multi-input group."
            ),
            Why::Away => myxterm_l10n::tr!(
                safety,
                "Inserted without Enter: you may be on another computer here."
            ),
            Why::Program => myxterm_l10n::tr!(
                "Inserted without Enter: a program fills the terminal, such as an editor, tmux, screen or Mosh."
            ),
            Why::Lines | Why::Tab => {
                myxterm_l10n::tr!(
                    "Inserted without Enter: the text has a tab or more than one line."
                )
            }
            Why::Line => myxterm_l10n::tr!(
                "Inserted without Enter: MyXterm doesn't see for sure that an empty prompt waits. At a prompt it doesn't know yet, press Enter once yourself."
            ),
        })
    }

    /// The login shell of an SSH or local session in which nothing was typed or pasted yet, and its output is still. A console may
    /// hold half a line, and so may a tmux window.
    fn untouched(&self) -> bool {
        const STILL: std::time::Duration = std::time::Duration::from_millis(200);
        let own = match &self.identity {
            Identity::Local { .. } => true,
            Identity::Ssh(t) => t.remote_command().is_none() && t.container.is_none(),
            _ => false,
        };
        let (outputs, at) = self.drawn_outputs;
        own && self.tmux.is_none()
            && self.asked.is_none()
            && self.type_ahead.is_empty()
            && outputs == self.session.outputs()
            && at.elapsed() >= STILL
    }

    /// What is known of the line the cursor is on.
    fn with_line<T>(&self, f: impl FnOnce(enter_rule::Line) -> T) -> T {
        let (before, behind) = self.session.cursor_line().unwrap_or_default();
        let marks = self.session.marks_prompts();
        let marked = marks.then(|| self.session.at_prompt("").is_some());
        f(enter_rule::Line {
            answered: self.asked != Some(self.session.outputs()),
            marked: marked.filter(|at_prompt| *at_prompt || self.at_mark),
            noted: self.prompt.as_deref(),
            before: &before,
            behind,
            since: !self.line_buf.nothing_since(),
            first: self.untouched(),
        })
    }

    fn insert(
        &mut self,
        text: &str,
        alone: bool,
        cx: &mut Context<Self>,
    ) -> Result<(), &'static str> {
        if self.exited {
            return Err(myxterm_l10n::tr!(
                "That terminal has ended: nothing was inserted."
            ));
        }
        if self.watch_only() {
            return Err(myxterm_l10n::tr!(
                safety,
                "That terminal is watch only: nothing was inserted."
            ));
        }
        if self.input_blocked(cx)
            || self.session.input_dropped()
            || self.link_card.is_some()
            || self.link_focus.is_some()
            || self.session.copy_mode()
        {
            return Err(no_input());
        }
        if self.slow.is_some() {
            return Err(myxterm_l10n::tr!(
                "A paste is still running in that terminal: nothing was inserted."
            ));
        }
        if self.pending_paste.as_ref().is_some_and(|p| p.compose) {
            return Err(myxterm_l10n::tr!(
                "The \u{201c}Compose text\u{201d} box is open in that terminal: nothing was inserted."
            ));
        }
        if self.tmux_rests() || crate::held_key::resting(cx) {
            return Err(myxterm_l10n::tr!(
                "A terminal has just closed while you were typing: nothing was inserted. Try again in a moment."
            ));
        }
        if self.pending_paste.is_some() || self.upload_asks() {
            return Err(myxterm_l10n::tr!(
                "A paste waits for your answer in that terminal: nothing was inserted."
            ));
        }
        self.held_key.arm();
        self.paste_from(Some(text.to_string()), false, alone, cx);
        Ok(())
    }

    /// Issue #302 (SecureCRT style): E on the paste card turns its lines into fields; the first takes the keyboard.
    fn start_paste_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((lines, trailing)) = self.pending_paste.as_ref().and_then(|p| p.editable.clone())
        else {
            return;
        };
        let rows: Vec<_> = lines.iter().map(|l| Self::edit_row(l, cx)).collect();
        if let Some(first) = rows.first() {
            window.focus(&first.focus_handle(cx), cx);
        }
        if let Some(p) = self.pending_paste.as_mut() {
            p.edit = Some(PasteEdit {
                rows,
                trailing,
                scroll: gpui::ScrollHandle::new(),
            });
        }
        cx.notify();
    }

    /// Keys on the paste card while its lines are edited: Ctrl+Enter (⌘Enter) pastes what the card shows; Enter and
    /// Down go to the next line, Up to the one before; Esc goes back to the card without the edits.
    fn paste_edit_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(edit) = self.pending_paste.as_ref().and_then(|p| p.edit.as_ref()) else {
            return;
        };
        let k = &ev.keystroke;
        let row = edit
            .rows
            .iter()
            .position(|r| r.focus_handle(cx).is_focused(window));
        let plain = !k.modifiers.modified();
        let scroll = edit.scroll.clone();
        let go =
            |to: Option<usize>| to.and_then(|i| edit.rows.get(i).map(|r| (i, r.focus_handle(cx))));
        match k.key.as_str() {
            "enter" if k.modifiers.secondary(cx) && !crate::held_key::held(ev, cx) => {
                self.commit_paste_edit(window, cx);
            }
            "enter" if plain && self.pending_paste.as_ref().is_some_and(|p| p.compose) => {
                self.split_edit_row(window, cx);
            }
            "enter" | "down" if plain => {
                if let Some((i, h)) = go(row.map(|r| r + 1)) {
                    window.focus(&h, cx);
                    scroll.scroll_to_item(i);
                }
            }
            "up" if plain => {
                if let Some((i, h)) = go(row.and_then(|r| r.checked_sub(1))) {
                    window.focus(&h, cx);
                    scroll.scroll_to_item(i);
                }
            }
            "escape" => {
                self.keep_compose_draft(cx);
                match self.pending_paste.as_mut() {
                    Some(p) if !p.compose => p.edit = None,
                    _ => self.pending_paste = None,
                }
                window.focus(&self.focus, cx);
            }
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    /// Pastes the edited lines as the card shows them, through the same path as Enter on the card.
    /// The edited text is checked again as a paste (issue #302 M2): a field keeps out control characters but not
    /// every hidden one (zero-width, bidi, line separators pasted into a line). Anything the card would have marked
    /// goes back to the card, marked, and waits for Enter there; nothing is sent.
    fn commit_paste_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(mut p) = self.pending_paste.take() else {
            return;
        };
        let text = match &p.edit {
            Some(e) => e.text(cx),
            None => p.text.clone(),
        };
        window.focus(&self.focus, cx);
        if !text.is_empty() && crate::paste_guard::editable_lines(&text).is_none() {
            p.check = crate::paste_guard::check(&text);
            p.preview = crate::paste_guard::preview(&text);
            p.editable = None;
            p.edit = None;
            p.compose = false;
            p.text = text;
            self.pending_paste = Some(p);
            cx.notify();
            return;
        }
        if !text.is_empty() {
            self.pasted(&text, p.mouse, p.alone, cx);
        }
        cx.notify();
    }

    /// The × of an edited line: the line is left out of the paste.
    fn remove_paste_row(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(edit) = self.pending_paste.as_mut().and_then(|p| p.edit.as_mut()) else {
            return;
        };
        if i < edit.rows.len() {
            edit.rows.remove(i);
        }
        match edit.rows.get(i.min(edit.rows.len().saturating_sub(1))) {
            Some(r) => window.focus(&r.focus_handle(cx), cx),
            None => window.focus(&self.focus, cx),
        }
        cx.notify();
    }

    /// The paste card's lines as fields, numbered, each with its ×.
    fn paste_edit_element(&self, edit: &PasteEdit, cx: &mut Context<Self>) -> gpui::AnyElement {
        let mut list = div()
            .id("paste-edit")
            .debug_selector(|| "paste-edit".into())
            .max_h(px(if self.short_for_card() { 72.0 } else { 260.0 }))
            .overflow_y_scroll()
            .track_scroll(&edit.scroll)
            .flex()
            .flex_col()
            .gap_1()
            .py_1();
        for (i, row) in edit.rows.iter().enumerate() {
            let n = i + 1;
            list = list.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .w(px(28.0))
                            .flex_none()
                            .flex()
                            .justify_end()
                            .text_size(px(size::CAPTION))
                            .text_color(c(color::TEXT_TERTIARY))
                            .child(n.to_string()),
                    )
                    .child(
                        div()
                            .id(("paste-line", i))
                            .flex_1()
                            .min_w_0()
                            .role(gpui::Role::Group)
                            .aria_label(myxterm_l10n::tr!("Paste line {n}", n = n))
                            .child(row.clone()),
                    )
                    .child(
                        crate::workspace::focusable_flat(div().id(("paste-row-remove", i)))
                            .role(gpui::Role::Button)
                            .aria_label(myxterm_l10n::tr!("Remove line {n}", n = n))
                            .flex_none()
                            .p_1()
                            .rounded(px(size::R_SM))
                            .cursor_pointer()
                            .hover(|s| s.bg(c(color::HOVER)))
                            .child(crate::assets::icon("close", 12.0, color::TEXT_TERTIARY))
                            .on_click(cx.listener(move |t, _, window, cx| {
                                t.remove_paste_row(i, window, cx)
                            })),
                    ),
            );
        }
        if edit.rows.is_empty() {
            list = list.child(
                div()
                    .text_color(c(color::TEXT_TERTIARY))
                    .child(myxterm_l10n::tr!(
                        "Every line was removed: nothing will be pasted."
                    )),
            );
        }
        if self.pending_paste.as_ref().is_some_and(|p| p.compose) {
            list = list.child(compose::last_line_note());
        }
        if edit.trailing && !edit.rows.is_empty() {
            list = list.child(
                div()
                    .text_size(px(size::CAPTION))
                    .text_color(c(color::TEXT_TERTIARY))
                    .child(myxterm_l10n::tr!(
                        "The text ends with a line break (↵): the last line runs too."
                    )),
            );
        }
        crate::page_scroll::tracked(
            "paste-edit-bar",
            div().w_full().min_h_0().flex().flex_col(),
            &edit.scroll,
            list.pr(px(crate::page_scroll::ROOM)),
        )
        .into_any_element()
    }

    fn paste_text(&mut self, text: Option<String>, cx: &mut Context<Self>) {
        self.paste_from(text, false, false, cx);
    }

    /// `mouse`: a mouse button asked for it. In a PROD or ADMIN pane of a multi-input group such a paste always waits
    /// on the card: it goes to the other panes too (issue #467, review M2).
    fn paste_from(
        &mut self,
        text: Option<String>,
        mouse: bool,
        alone: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(text) = text else {
            return;
        };
        if mouse {
            self.tmux_free();
        }
        if self.tmux_holds() || crate::held_key::rests(cx) {
            return;
        }
        self.left_at = None;
        // Nothing reaches the shell while a link card or the link list has the keyboard (R2 S3), and a paste
        // waiting on its card is never replaced or overtaken by another (issue #302 M4).
        if self.exited
            || text.is_empty()
            || self.link_card.is_some()
            || self.link_focus.is_some()
            || self.pending_paste.is_some()
            || self.upload_asks()
        {
            return;
        }
        if self.locked_out(cx) || self.copy_mode_holds(cx) {
            return;
        }
        if self.slow.is_some() {
            self.break_note = Some(slow_paste::busy_note());
            return cx.notify();
        }
        // Paste guard (TERM-009 / SAFE-101, UI_SPEC §5): never send multi-line or hidden-character pastes without a
        // deliberate Enter, and on PROD or ADMIN nothing with a line break at all (BUG-021, issue #360 M1).
        let check = crate::paste_guard::check(&text);
        let prod = self.link.prod();
        let admin = self.admin();
        let strict = crate::admin::strict_paste(prod, admin);
        if check.needs_confirm(strict) || (mouse && strict && self.member) {
            self.pending_paste = Some(PendingPaste {
                preview: crate::paste_guard::preview(&text),
                editable: crate::paste_guard::editable_lines(&text),
                text,
                check,
                prod,
                admin,
                mirrored: false,
                mouse,
                edit: None,
                compose: false,
                alone,
            });
        } else {
            self.session.scroll_to_bottom();
            self.pasted(&text, mouse, alone, cx);
        }
        cx.notify();
    }

    /// "Save output to file…" (TERM-014, TERM-106): copies the scrollback, the visible screen or the selection *now*
    /// (off the UI thread, while the save dialog is open, so lines can't scroll away meanwhile; R1 Q6), then writes it
    /// through a private temp file renamed into place. The name's extension decides the format, `format` the one of a
    /// name without. The result (lines, host, path) is a toast or a warning banner.
    pub fn save_output(
        &mut self,
        scope: myxterm_terminal::export::Scope,
        format: myxterm_terminal::export::Format,
        folder: Option<std::path::PathBuf>,
        cx: &mut Context<Self>,
    ) {
        if scope == myxterm_terminal::export::Scope::Selection
            && self.session.selection_text().is_none()
        {
            let text = myxterm_l10n::tr!("Select text in the terminal first, then save it.");
            cx.emit(TerminalEvent::Log(crate::session_log::Tell::Warn(
                text.into(),
            )));
            return;
        }
        let src = self.session.capture_source();
        // Without the environment tint: a saved transcript looks the same whatever the pane showed (#330, A-S12).
        let palette = self.palette_plain.clone();
        let captured = cx.background_spawn(async move { src.capture(scope, &palette) });
        let ext = format.extensions()[0];
        let label = match &self.environment {
            Some(env) => format!("{} ({})", self.title, env.to_uppercase()),
            None => self.title.clone(),
        };
        let stamp = jiff::ZonedDateTime::now()
            .strftime("%Y-%m-%d_%H%M%S")
            .to_string();
        let name = format!(
            "{}_{stamp}.{ext}",
            myxterm_sessionlog::sanitize_piece(&self.title, myxterm_sessionlog::Os::CURRENT)
        );
        let dir = folder
            .filter(|d| d.is_dir())
            .or_else(crate::platform::home_dir)
            .unwrap_or_else(std::env::temp_dir);
        let rx = crate::system_dialog::save_path(&dir, Some(&name), cx);
        cx.spawn(async move |this, cx| {
            let path = match rx.await {
                Ok(Ok(Some(p))) => p,
                Ok(Err(e)) => {
                    let _ = this.update(cx, |_, cx| {
                        cx.emit(TerminalEvent::Log(crate::session_log::Tell::Warn(myxterm_l10n::tr!(
                            "Couldn't open the save dialog: {e}",
                            e = e
                        ))))
                    });
                    return;
                }
                // Cancelled: the copy is dropped.
                _ => return,
            };
            let capture = captured.await;
            let result = cx
                .background_spawn(async move {
                    // The sandbox opens the chosen name and no other.
                    let (path, format) = match crate::edition::STORE {
                        true => (path, format),
                        false => saved_name(path, format),
                    };
                    let n = myxterm_sessionlog::save_atomic(&path, |w| {
                        capture.write(format, &label, w)
                    });
                    (n, path, label, capture.alt_screen)
                })
                .await;
            let tell = match result {
                (Ok(n), path, label, alt) => {
                    let screen_only = matches!(
                        scope,
                        myxterm_terminal::export::Scope::Scrollback
                    ) && alt;
                    let place = path.display().to_string();
                    // Whole messages: the note is not assembled from English fragments.
                    crate::session_log::Tell::Info(match screen_only {
                        false => myxterm_l10n::trn!(
                            n = n,
                            one = "Saved {n} line from {label} to {place}.",
                            other = "Saved {n} lines from {label} to {place}.",
                            label = label,
                            place = place
                        ),
                        true => myxterm_l10n::trn!(
                            n = n,
                            one = "Saved {n} line from {label} to {place} (a full-screen program was showing: only its screen was saved).",
                            other = "Saved {n} lines from {label} to {place} (a full-screen program was showing: only its screen was saved).",
                            label = label,
                            place = place
                        ),
                    })
                }
                (Err(e), path, _, _) => crate::session_log::Tell::Warn(myxterm_l10n::tr!(
                    "Couldn't save the output to {place}: {e}",
                    place = path.display().to_string(),
                    e = e
                )),
            };
            let _ = this.update(cx, |_, cx| cx.emit(TerminalEvent::Log(tell)));
        })
        .detach();
    }

    fn clear_scrollback(
        &mut self,
        _: &ClearScrollback,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.session.clear_scrollback();
        cx.notify();
    }

    /// ⌘F (Ctrl+Shift+F on Windows/Linux): opens the find bar, or gives it focus again.
    fn open_find(&mut self, _: &Find, window: &mut Window, cx: &mut Context<Self>) {
        let bar = match &self.find {
            Some(bar) => bar.clone(),
            None => {
                let bar = cx.new(FindBar::new);
                self._find_events = Some(cx.subscribe_in(&bar, window, Self::on_find_event));
                self.find = Some(bar.clone());
                bar
            }
        };
        let focus = bar.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        cx.notify();
    }

    fn on_find_event(
        &mut self,
        bar: &Entity<FindBar>,
        event: &FindBarEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (query, opts) = {
            let b = bar.read(cx);
            (b.query().to_string(), b.options())
        };
        let result = match event {
            FindBarEvent::Close => {
                self.close_find(window, cx);
                return;
            }
            _ if query.is_empty() => {
                self.session.find_clear();
                None
            }
            FindBarEvent::Changed => Some(self.session.find(&query, opts)),
            FindBarEvent::Older | FindBarEvent::Newer => {
                let older = matches!(event, FindBarEvent::Older);
                match self.session.find_step(older) {
                    Some(status) => Some(Ok(status)),
                    // No active search (e.g. the last query was an invalid regex): search again.
                    None => Some(self.session.find(&query, opts)),
                }
            }
        };
        bar.update(cx, |b, cx| b.set_result(result, cx));
        cx.notify();
    }

    fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.session.copy_to_match();
        self.session.find_clear();
        self.find = None;
        self._find_events = None;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// Zooms this pane only (TERM-103), relative to Settings → Terminal → Font size; `0.0` returns it to that size.
    fn zoom(&mut self, delta: f32, cx: &mut Context<Self>) {
        let base = crate::theme::terminal_look(cx).size;
        self.zoom = zoomed(base, self.zoom, delta);
        cx.notify();
    }

    /// Holds the grid for [`METRICS_HOLD`] after a font or size change from Settings; another change restarts it.
    fn hold_for_metrics(&mut self, cx: &mut Context<Self>) {
        self.metrics_hold = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(METRICS_HOLD).await;
            let _ = this.update(cx, |v, cx| {
                v.metrics_hold = None;
                cx.notify();
            });
        }));
    }

    fn identity_strip(
        &self,
        focused: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let mut warn_text: Option<&'static str> = None;
        // #346: LEGACY whenever the session allows legacy algorithms; never hidden, never cut.
        let mut legacy: Option<(&'static str, String)> = None;
        // Issue #335 (M6.4): LAN while a forward of this tab accepts connections from the network; never hidden.
        let lan = self.lan_mark(cx);
        // SSH-017: AGENT while the server can use the SSH agent; never hidden.
        let agent = self.agent_plate();
        // `text` (who and where) is never cut; the explanation of the confidence word gives way first when the pane is
        // narrow, so a note at the strip's end stays inside the pane (BUG-081). The word itself never goes: nothing
        // there means "host key verified" (TAB_LOOK_R1 M1, `strip_trust`).
        let trust = self.trust(cx);
        // B45 review M1: who and where in parts, so "via jump" and "user@" give way before the host is cut.
        let via_words = |jump: &str| {
            format!(
                "  ·  {}",
                myxterm_l10n::tr!(ctx = "identity strip", "via {jump}", jump = jump)
            )
        };
        let mut via_text = String::new();
        let (kind, text) = match &self.identity {
            Identity::Local { shell } => (
                "LOCAL",
                format!("{shell} · {}", crate::platform::local_label()),
            ),
            Identity::Ssh(t) => {
                let via = t.jump.as_deref().map(via_words).unwrap_or_default();
                let used = self.vouching().and_then(|a| {
                    a.read(cx)
                        .connected()
                        .and_then(|c| c.hops.last())
                        .map(|h| h.legacy.clone())
                });
                legacy = legacy_mark(&t.options.legacy, used.as_deref(), t.is_builtin());
                via_text = via;
                if let Some(root) = root_at_sign_in(&self.identity) {
                    via_text.push_str(&format!("  ·  {root}"));
                }
                // No kind for SSH and mosh (TAB_LOOK_R1 C3): the usual case needs none, mosh says so after its word.
                ("", t.label())
            }
            Identity::Mosh { label, .. } if self.identity.is_built_in_mosh() => {
                ("MOSH", label.clone())
            }
            Identity::Mosh { label, .. } => ("", label.clone()),
            // The plate and the pod come from the container the pane is in.
            Identity::Pod { .. } => ("", format!("kubectl · {}", crate::platform::local_label())),
            Identity::Serial { port, settings, .. } => ("SERIAL", format!("{port}  {settings}")),
            Identity::Rlogin(p) => {
                via_text = (p.via.as_ref())
                    .map(|v| via_words(&v.shown()))
                    .unwrap_or_default();
                warn_text = Some(crate::strip_fit::words::unencrypted());
                (p.plate(), p.place())
            }
            Identity::Telnet { host, port, via } => {
                via_text = via
                    .as_ref()
                    .map(|v| via_words(&v.shown()))
                    .unwrap_or_default();
                const { assert!(myxterm_telnet::CLEARTEXT) };
                warn_text = Some(crate::strip_fit::words::unencrypted());
                (
                    "TELNET",
                    if *port == myxterm_sessions::TELNET_PORT {
                        host.clone()
                    } else {
                        format!("{host}:{port}")
                    },
                )
            }
        };
        let plain_kind = matches!(kind, "SERIAL" | "MOSH");
        let said = |w: &str| match w {
            "" => String::new(),
            w => format!("  ·  {w}"),
        };
        let (trust_text, detail) = (said(trust.word()), said(trust.detail()));
        // The last "@": a domain account ("user@domain") has one of its own.
        let (user_text, text) = match (&self.identity, text.rsplit_once('@')) {
            (Identity::Ssh(_) | Identity::Mosh { .. }, Some((u, h))) => {
                (format!("{u}@"), h.to_string())
            }
            _ => (String::new(), text),
        };
        let spec = strip_spec(&self.identity, self.environment.as_deref());
        let admin = self.admin();
        // The account an ADMIN shell runs as (different from the desktop user under over-the-shoulder elevation),
        // read from the shell's own token, never from the environment (review M2). Unread: not shown. Drawn after
        // the shell and cut after it (B45).
        let account = self
            .session
            .shell_account()
            .filter(|_| admin)
            .map(admin_account)
            .or_else(|| {
                let p = self.identity.container()?;
                Some(format!(
                    "  \u{203a}  {}",
                    crate::connect::container_words(p)
                ))
            });
        let container = self.identity.container();
        let state = if self.exited {
            Some((
                if self.identity.is_stream() {
                    "DISCONNECTED"
                } else {
                    "EXITED"
                },
                color::WARN,
            ))
        } else {
            None
        };
        // TERM-014: LOG while logging; a loud failure state (with Retry / Stop) when it fails.
        let log = self.log.as_ref().map(|l| {
            let failed = matches!(l.state, crate::session_log::LogState::Failed(_));
            (failed, failed && l.settings.lock_input)
        });
        // The reason is on the reconnect bar under the terminal (SSH-012).
        // For the BREAK button: a virtual port has none.
        let serial_live = !self.exited
            && matches!(&self.identity, Identity::Serial { port, .. } if !myxterm_serial::is_virtual(port));
        let saved_live = self.saved_password.is_some()
            && !self.exited
            && matches!(
                self.identity,
                Identity::Telnet { .. } | Identity::Serial { .. }
            );
        // An old picture first: whatever else there is to say belongs to a host that answers.
        let note = self
            .mosh_strip()
            .or_else(|| self.break_note.clone())
            .filter(|_| !self.exited || self.stays)
            .or_else(|| self.key_replaced_note().filter(|_| !self.exited));
        // What gives way, in the order of `strip_fit` (APP_REVIEW_R1 #5, BUG-087, APP-111 review M6), from the widths
        // of the strings shown, shaped: the plates, who and where and the note are never cut.
        let note_display = note.as_ref().map(StripNote::display);
        let serial_key = crate::keybinds::label("send-break");
        let saved_key = crate::keybinds::label("send-saved-password");
        let saved_label = self
            .saved_password
            .as_ref()
            .map(|p| p.label.clone())
            .filter(|_| saved_live);
        let env_text = spec.env.as_deref().map(crate::workspace::env_label);
        // Multi-input (MULTI_HOST_SPLIT.md §3b): the pane's own control, its word and its reason.
        let mi_keyboard = self.mi_focus.is_focused(window);
        let mi = self.mi.map(|m| {
            // Its question names what it would add: the container, not its host.
            let name = container.map_or(text.as_str(), |p| p.name.as_str());
            mi_words(m, name, env_text.as_deref(), mi_keyboard)
        });
        let watch = self.watch_words(&text, env_text.as_deref());
        let widths = crate::strip_fit::measure(
            &mut crate::strip_fit::Shaper { window },
            &crate::strip_fit::Parts {
                env: env_text.as_deref(),
                local: kind == "LOCAL",
                admin,
                container: container.map(|p| p.plate()),
                locked: watch.as_deref(),
                recording: self.recording(),
                text: &text,
                user: Some(user_text.as_str()).filter(|u| !u.is_empty()),
                via: Some(via_text.as_str()).filter(|v| !v.is_empty()),
                account: account.as_deref(),
                trust: Some(trust_text.as_str()).filter(|t| !t.is_empty()),
                kind: plain_kind.then_some(kind),
                telnet: kind == "TELNET",
                legacy: legacy.as_ref().map(|l| l.0),
                lan: lan.as_ref().map(|l| l.0.as_str()),
                agent: agent.as_ref().map(|l| l.0.as_str()),
                state: state.map(|s| s.0),
                log,
                note: note.as_ref().zip(note_display.as_deref()).map(|(n, long)| {
                    crate::strip_fit::NoteText {
                        long,
                        short: n.short.as_deref(),
                        key: n.parts().1,
                    }
                }),
                serial: serial_live.then_some(serial_key),
                saved: saved_label.as_deref().map(|l| (l, saved_key)),
                mi: mi.as_ref().map(|(word, why)| crate::strip_fit::MiText {
                    word,
                    why: why.as_deref(),
                }),
            },
        );
        let fit = match self.bounds {
            Some(b) => crate::strip_fit::fit(f32::from(b.size.width), &widths),
            // Before the first layout: no pane buttons yet, everything else as if wide.
            None => crate::strip_fit::Fit {
                buttons: false,
                close: false,
                ..crate::strip_fit::fit(f32::MAX, &widths)
            },
        };
        // Who and where whole, on hover once it is cut (made only then).
        let whole = (fit.text != crate::strip_fit::TextForm::Whole).then(|| {
            format!(
                "{user_text}{text}{}{via_text}",
                account.as_deref().unwrap_or_default()
            )
        });
        // An SSH pane's host says the whole of it on hover at every width: "verified" is only there.
        let hover = (whole.is_some() || trust != crate::strip_trust::Trust::Unsaid).then(|| {
            let this = cx.entity().downgrade();
            move |_: &mut Window, cx: &mut App| {
                let text = this.upgrade().map(|t| t.read(cx).who_and_how(cx));
                crate::files_panel::tip(text.unwrap_or_default(), &[])
            }
        });
        let cut = fit.text.cut();
        let agent = agent.map(|(l, tip)| match fit.compact {
            true => (crate::strip_fit::AGENT_SHORT.to_string(), tip),
            false => (l, tip),
        });
        let (legacy, lan) = if fit.compact {
            (
                legacy.map(|(l, tip)| (crate::strip_fit::LEGACY_SHORT, format!("{l} · {tip}"))),
                lan.map(|(l, tip)| {
                    (
                        crate::strip_fit::LAN_SHORT.to_string(),
                        format!("{l} · {tip}"),
                    )
                }),
            )
        } else {
            (legacy, lan)
        };
        // A serial port can only be open once: no split buttons on a serial pane.
        let can_split = !matches!(self.identity, Identity::Serial { .. }) && !self.carries_files();
        div()
            .flex()
            .flex_col()
            .flex_none()
            .child(
                div()
                    .debug_selector(|| "strip-row".into())
                    .h(px(size::IDENTITY_STRIP))
                    .px_2()
                    .flex()
                    .items_center()
                    .gap_2()
                    .overflow_hidden()
                    // R3 T4, APP_REVIEW_R1 #3: which pane has the keyboard is told four ways: the RAISED plane,
                    // primary text, the accent line on top and a keyboard glyph at the right edge. The environment
                    // plate is never dimmed (it is the same filled plate focused or not).
                    .bg(c(if focused { color::RAISED } else { color::APP }))
                    .text_size(px(size::UI_SECONDARY))
                    .text_color(c(if focused {
                        color::TEXT
                    } else {
                        color::TEXT_TERTIARY
                    }))
                    // R3 T1: the environment leads the strip, filled (the safety surface, UI_SPEC §5). Local panes
                    // get a quiet LOCAL tint; the connection kind is plain text, not a plate.
                    // B45 review S1: once who and where is cut, the plates that lead the strip carry the whole
                    // of it on hover too (a wider target than the cut host); the palette's "Show who and where" is
                    // the keyboard way.
                    .when_some(spec.env.clone(), |d, env| {
                        let plate = crate::workspace::env_plate(&env, true);
                        d.child(match whole.clone() {
                            Some(whole) => div()
                                .id("strip-env")
                                .flex_none()
                                .tooltip(crate::files_panel::tip(whole, &[]))
                                .child(plate)
                                .into_any_element(),
                            None => plate.into_any_element(),
                        })
                    })
                    .when(kind == "LOCAL", |d| {
                        let plate = crate::workspace::plate("LOCAL".into(), color::LOCAL, false);
                        d.child(match whole.clone() {
                            Some(whole) => div()
                                .id("strip-local")
                                .flex_none()
                                .tooltip(crate::files_panel::tip(whole, &[]))
                                .child(plate)
                                .into_any_element(),
                            None => plate.into_any_element(),
                        })
                    })
                    // Issue #360: an elevated local shell says ADMIN, and as whom it runs, always (no per-tab switch).
                    .when(admin, |d| {
                        d.child(
                            div()
                                .id("strip-admin")
                                .debug_selector(|| "strip-admin".into())
                                .flex_none()
                                .tooltip(crate::files_panel::tip(
                                    myxterm_l10n::tr!(
                                        safety,
                                        "This shell was started with administrator rights. Elevation later inside it (sudo, gsudo, runas) is not tracked."
                                    ),
                                    &[],
                                ))
                                .child(crate::workspace::admin_plate()),
                        )
                    })
                    // PROTO-104: a pane in a container leads with its engine, never cut, so it is never taken for its
                    // host's pane beside it (CONTAINERS_R1 M2).
                    .when_some(container, |d, p| {
                        d.child(
                            div()
                                .id("strip-container")
                                .debug_selector(|| "strip-container".into())
                                .flex_none()
                                .tooltip(crate::files_panel::tip(
                                    format!(
                                        "{}\n{}",
                                        self.identity.default_title(),
                                        p.whole_id()
                                    ),
                                    &[],
                                ))
                                .child(crate::workspace::plate(
                                    p.plate().into(),
                                    color::ACCENT,
                                    false,
                                )),
                        )
                    })
                    .when_some(watch, |d, words| d.child(self.watch_plate(words, cx)))
                    .when(self.recording(), |d| {
                        d.child(
                            div()
                                .id("strip-recording")
                                .debug_selector(|| "strip-recording".into())
                                .flex_none()
                                .tooltip(crate::files_panel::tip(
                                    myxterm_l10n::tr!("What this tab receives goes into a recording. A password that a program shows on the screen is in it too; what you type isn't, unless it is shown."),
                                    &[],
                                ))
                                .child(crate::workspace::plate(
                                    crate::strip_fit::words::recording().into(),
                                    color::WARN,
                                    true,
                                )),
                        )
                    })
                    .when_some(mi, |d, (word, why)| {
                        d.child(self.mi_control(word, why.filter(|_| fit.mi_why), cx))
                    })
                    // Who and where: whole while anything else can give way; then (B45) cut with an ellipsis in
                    // what the plates, the kind and the note's key leave, so no plate is pushed out of the pane. The
                    // shell or host goes first, the account of an ADMIN shell after it; the whole text on hover.
                    // B45 review M1/M4: "user@" and "via jump" are their own parts and go first; the host keeps at
                    // least its floor (its first label or about 12 characters), a real minimum width in the layout.
                    .when(fit.text.user() && !user_text.is_empty(), |d| {
                        d.child(strip_text("strip-user", user_text.clone(), None, focused))
                    })
                    .child(
                        strip_text("strip-text", text, cut.then_some(STRIP_HOST_SHRINK), focused)
                            .when(fit.text.user() && !user_text.is_empty(), |d| d.ml(px(-8.0)))
                            .when(cut, |d| d.min_w(px(widths.floor)))
                            .when_some(hover, |d, hover| {
                                d.tooltip(move |window, cx| hover(window, cx)(window, cx))
                            }),
                    )
                    .when_some(account, |d, account| {
                        d.child(
                            strip_text(
                                "strip-account",
                                account,
                                (fit.text == crate::strip_fit::TextForm::CutAll).then_some(1.0),
                                focused,
                            )
                            .ml(px(-8.0))
                            .when(fit.text == crate::strip_fit::TextForm::CutAll, |d| {
                                d.min_w(px(widths.account_floor))
                            })
                            .when_some(whole, |d, whole| {
                                d.tooltip(crate::files_panel::tip(whole, &[]))
                            }),
                        )
                    })
                    .when(fit.text.via() && !via_text.is_empty(), |d| {
                        d.child(strip_text("strip-via", via_text.clone(), None, focused).ml(px(-8.0)))
                    })
                    // Issue #342: whose pane this is, beside where it really goes. Only in room that nothing else
                    // needs: who and where are whole, and this is cut before a note's text.
                    .when_some(
                        (self.split_name.as_ref()).filter(|_| fit.text == crate::strip_fit::TextForm::Whole),
                        |d, name| {
                            d.child(
                                strip_text(
                                    "strip-name",
                                    format!("  \u{b7}  {name}"),
                                    Some(STRIP_NAME_SHRINK),
                                    focused,
                                )
                                .ml(px(-8.0))
                                .tooltip(crate::files_panel::tip(name.clone(), &[])),
                            )
                        },
                    )
                    // TAB_LOOK_R1 M1: the confidence word is a part of its own that never gives way.
                    .when(!trust_text.is_empty() && fit.trust, |d| {
                        d.child(strip_text("strip-trust", trust_text.clone(), None, focused).ml(px(-8.0)))
                    })
                    // No room for the word beside the host's floor: a mark, so the strip is never silent.
                    .when(!trust_text.is_empty() && fit.trust_mark(), |d| {
                        d.child(
                            div()
                                .id("strip-trust-mark")
                                .debug_selector(|| "strip-trust-mark".into())
                                .flex_none()
                                .tooltip(crate::files_panel::tip(trust.sentence(), &[]))
                                .child(crate::assets::icon(
                                    "info",
                                    crate::strip_fit::NOTE_MARK,
                                    color::TEXT_SECONDARY,
                                )),
                        )
                    })
                    // The first part of the strip to give way (cut with an ellipsis; the whole of it on hover),
                    // long before a note's text does. The strip's gap is between parts, so the detail starts right
                    // after the text.
                    .when(!detail.is_empty() && fit.trust, |d| {
                        d.child(
                            div()
                                .id("strip-detail")
                                .debug_selector(|| "strip-detail".into())
                                .ml(px(-8.0))
                                .min_w_0()
                                .map(|mut d| {
                                    d.style().flex_shrink = Some(STRIP_DETAIL_SHRINK);
                                    d
                                })
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .font_family(theme::MONO_FONT)
                                .text_color(c(if focused {
                                    color::TEXT
                                } else {
                                    color::TEXT_TERTIARY
                                }))
                                .tooltip(crate::files_panel::tip(detail.trim_start().to_string(), &[]))
                                .child(crate::select_text::select_text("strip-detail", 0, detail)),
                        )
                    })
                    // B45 review M2: the kind is the first word to go when the host would go below its floor.
                    .when(plain_kind && !fit.compact, |d| {
                        d.child(
                            div()
                                .debug_selector(|| "strip-kind".into())
                                .flex_none()
                                .text_size(px(12.0))
                                .text_color(c(color::TEXT_TERTIARY))
                                .child(kind),
                        )
                    })
                    .when(kind == "TELNET", |d| {
                        d.child(crate::workspace::plate("TELNET".into(), color::WARN, true))
                    })
                    .when_some(legacy, |d, (label, tip)| {
                        d.child(
                            div()
                                .id("strip-legacy")
                                .debug_selector(|| "strip-legacy".into())
                                .flex_none()
                                .tooltip(crate::files_panel::tip(tip, &[]))
                                .child(crate::workspace::plate(label.into(), color::WARN, true)),
                        )
                    })
                    .when_some(lan, |d, (label, tip)| {
                        d.child(
                            div()
                                .id("strip-lan")
                                .debug_selector(|| "strip-lan".into())
                                .flex_none()
                                .tooltip(crate::files_panel::tip(tip, &[]))
                                .child(crate::workspace::plate(label, color::WARN, true)),
                        )
                    })
                    .when_some(agent, |d, (label, tip)| {
                        d.child(
                            div()
                                .id("strip-agent")
                                .debug_selector(|| "strip-agent".into())
                                .flex_none()
                                .tooltip(crate::files_panel::tip(tip, &[]))
                                .child(crate::workspace::plate(label, color::WARN, true)),
                        )
                    })
                    .when_some(warn_text, |d, w| {
                        d.child("·").child(
                            div()
                                .text_color(c(color::WARN))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(w),
                        )
                    })
                    .when_some(state.filter(|_| fit.state), |d, (label, col)| {
                        d.child(crate::workspace::plate(label.to_string(), col, false))
                    })
                    .when_some(log.filter(|_| fit.log), |d, (failed, locked)| {
                        if !failed {
                            return d.child(crate::workspace::plate(
                                crate::strip_fit::words::log().into(),
                                color::OK,
                                false,
                            ));
                        }
                        d.child(crate::workspace::plate(
                            crate::strip_fit::words::log_failed().into(),
                            color::ERROR,
                            true,
                        ))
                        .when(locked, |d| {
                            d.child(
                                div()
                                    .text_color(c(color::ERROR))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(crate::strip_fit::words::input_locked()),
                            )
                        })
                        .child(
                            Self::strip_button("log-retry", crate::strip_fit::words::retry()).on_click(cx.listener(
                                |this, _, window, cx| {
                                    this.retry_logging(cx);
                                    window.focus(&this.focus, cx);
                                },
                            )),
                        )
                        .child(
                            Self::strip_button("log-stop", crate::strip_fit::words::stop_logging()).on_click(cx.listener(
                                |this, _, window, cx| {
                                    if let Err(e) = this.stop_logging(cx) {
                                        cx.emit(TerminalEvent::Log(
                                            crate::session_log::Tell::Warn(e),
                                        ));
                                    }
                                    window.focus(&this.focus, cx);
                                },
                            )),
                        )
                    })
                    .child(div().flex_1())
                    .when_some(note, |d, n| {
                        // A keyless note once who and where give way, a key once the host is at its floor (B45):
                        // the note's words go, but never silently (B45 review S2: a refused PROD paste said
                        // nothing). A small mark stays in their place, the whole note on hover.
                        if fit.note == crate::strip_fit::NoteForm::Hidden {
                            return d.child(
                                div()
                                    .id("strip-note-mark")
                                    .debug_selector(|| "strip-note-mark".into())
                                    .flex_none()
                                    .size(px(crate::strip_fit::NOTE_MARK))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    // One mark for both when the confidence word has no room either.
                                    .tooltip(crate::files_panel::tip(
                                        if fit.trust {
                                            n.text.clone()
                                        } else {
                                            format!("{} \u{b7} {}", n.text, trust.sentence())
                                        },
                                        &[],
                                    ))
                                    .child(crate::assets::icon(
                                        if n.err { "warning" } else { "info" },
                                        crate::strip_fit::NOTE_MARK,
                                        if n.err { color::ERROR } else { color::TEXT_SECONDARY },
                                    )),
                            );
                        }
                        // BUG-081/084/087: the strip's engine detail gives way first. When the note still doesn't fit
                        // on the strip's one line it wraps at word breaks onto a second line, inside the strip's own
                        // height, so the strip (and the terminal under it) never changes size; its kept end ("use
                        // Ctrl+Shift+V") never breaks. In a pane too narrow for that, its short form goes on the first
                        // line and the kept end, never cut, on the second. The whole note is on hover.
                        let tint = c(if n.err {
                            color::ERROR
                        } else {
                            color::TEXT_TERTIARY
                        });
                        let note = div()
                            .id("strip-note")
                            .debug_selector(|| "strip-note".into())
                            .min_w_0()
                            // The key alone is never cut: once the host text is cut, it is what shrinks (B45).
                            .when(fit.note == crate::strip_fit::NoteForm::Key, |d| d.flex_shrink_0())
                            .max_h(px(size::IDENTITY_STRIP))
                            .overflow_hidden()
                            .text_size(px(NOTE_TEXT))
                            .line_height(px(NOTE_LINE))
                            .text_color(tint)
                            .tooltip(crate::files_panel::tip(n.text.clone(), &[]));
                        let short = n.short.clone().filter(|_| fit.note == crate::strip_fit::NoteForm::Short);
                        d.child(match short {
                            // M6: the key alone, whole, when not even the short form fits.
                            None if fit.note == crate::strip_fit::NoteForm::Key => note.child(
                                div()
                                    .debug_selector(|| "strip-note-key".into())
                                    .flex_none()
                                    .whitespace_nowrap()
                                    .child(n.parts().1.to_string()),
                            ),
                            None => note
                                .line_clamp(NOTE_LINES)
                                .text_ellipsis()
                                .child(crate::select_text::select_text("strip-note", 0, n.display())),
                            Some(short) => note
                                .flex()
                                .flex_col()
                                .child(
                                    div()
                                        .debug_selector(|| "strip-note-short".into())
                                        .min_w_0()
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_ellipsis()
                                        .child(short),
                                )
                                .child(
                                    div()
                                        .debug_selector(|| "strip-note-key".into())
                                        .flex_none()
                                        .whitespace_nowrap()
                                        .child(n.parts().1.to_string()),
                                ),
                        })
                    })
                    .when(serial_live && fit.serial, |d| {
                        d.child(
                            div()
                                .id("send-break")
                                .h(px(18.0))
                                .px_2()
                                .flex()
                                .items_center()
                                .gap_1()
                                .rounded(px(size::R_SM))
                                .cursor_pointer()
                                .border_1()
                                .border_color(c(color::BORDER))
                                .hover(|s| s.bg(c(color::HOVER)))
                                .text_size(px(11.0))
                                .text_color(c(color::TEXT))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.send_break(&SendBreak, window, cx);
                                    window.focus(&this.focus, cx);
                                }))
                                .child(crate::assets::icon("bolt", 11.0, color::TEXT_SECONDARY))
                                .child(crate::strip_fit::words::send_break())
                                .child(
                                    div()
                                        .text_color(c(color::TEXT_TERTIARY))
                                        .child(serial_key),
                                ),
                        )
                    })
                    .when_some(saved_label.filter(|_| fit.saved), |d, label| {
                        d.child(
                            div()
                                .id("send-saved-password")
                                .h(px(18.0))
                                .px_2()
                                .flex()
                                .items_center()
                                .gap_1()
                                .rounded(px(size::R_SM))
                                .cursor_pointer()
                                .border_1()
                                .border_color(c(color::WARN))
                                .hover(|s| s.bg(c(color::HOVER)))
                                .text_size(px(11.0))
                                .text_color(c(color::TEXT))
                                .tooltip(crate::files_panel::tip(
                                    myxterm_l10n::tr!(
                                        safety,
                                        "Types the saved password of this credential once, in clear text. Never sent by itself."
                                    ),
                                    &[],
                                ))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.send_saved_password(&SendSavedPassword, window, cx);
                                    window.focus(&this.focus, cx);
                                }))
                                .child(crate::assets::icon("key", 11.0, color::WARN))
                                .child(crate::strip_fit::words::send_saved(&label))
                                .child(
                                    div()
                                        .text_color(c(color::WARN))
                                        .child(crate::strip_fit::words::unencrypted()),
                                )
                                .child(
                                    div()
                                        .text_color(c(color::TEXT_TERTIARY))
                                        .child(saved_key),
                                ),
                        )
                    })
                    .when(fit.close && !self.carries_files(), |d| {
                        d.child(
                            div()
                                .flex()
                                .flex_none()
                                .items_center()
                                .gap(px(2.0))
                                .when(can_split && fit.buttons, |d| {
                                    d.child(
                                        Self::pane_button("pane-split-r", "split-right", focused)
                                            .tooltip(crate::files_panel::tip(
                                                myxterm_l10n::tr!(ctx = "pane", "Split right"),
                                                crate::keybinds::caps("split-right"),
                                            ))
                                            .on_click(cx.listener(|_, _, _, cx| {
                                                cx.emit(TerminalEvent::Pane(PaneAction::SplitRight))
                                            })),
                                    )
                                    .child(
                                        Self::pane_button("pane-split-d", "split-down", focused)
                                            .tooltip(crate::files_panel::tip(
                                                myxterm_l10n::tr!(ctx = "pane", "Split down"),
                                                crate::keybinds::caps("split-down"),
                                            ))
                                            .on_click(cx.listener(|_, _, _, cx| {
                                                cx.emit(TerminalEvent::Pane(PaneAction::SplitDown))
                                            })),
                                    )
                                })
                                .child(
                                    Self::pane_button("pane-close", "close", focused)
                                        .tooltip(crate::files_panel::tip(
                                            myxterm_l10n::tr!("Close pane"),
                                            crate::keybinds::caps("close-tab"),
                                        ))
                                        .on_click(cx.listener(|_, _, _, cx| {
                                            cx.emit(TerminalEvent::Pane(PaneAction::Close))
                                        })),
                                ),
                        )
                    })
                    // The keyboard-focus glyph: drawn only on the pane that receives keystrokes. Its slot is
                    // always reserved so the strip text never shifts when focus moves.
                    .child(
                        div()
                            .id("strip-focus")
                            .w(px(14.0))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_end()
                            .when(focused, |d| {
                                d.child(crate::assets::icon("keyboard", 12.0, color::ACCENT))
                                    .tooltip(crate::files_panel::tip(
                                        myxterm_l10n::tr!("Keyboard input goes to this pane"),
                                        &[],
                                    ))
                            }),
                    ),
            )
            .child(match spec.band {
                // Issue #360: ADMIN draws its own band (a local shell has no environment band to replace).
                _ if admin => crate::workspace::admin_band(false),
                StripBand::Env => crate::workspace::band(self.environment.as_deref(), false)
                    .unwrap_or_else(|| div().h(px(size::BAND)).into_any_element()),
                StripBand::Plain(col) => div()
                    .h(px(size::BAND))
                    .flex_none()
                    .bg(c(col))
                    .into_any_element(),
            })
    }

    /// A 20 px icon button for a pane action in the identity strip (APP_REVIEW_R1 #5). Quiet until hovered, so the
    /// environment plate and the host stay the loudest things on the strip.
    fn pane_button(
        id: &'static str,
        icon: &'static str,
        focused: bool,
    ) -> gpui::Stateful<gpui::Div> {
        div()
            .id(id)
            .size(px(PANE_BUTTON))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(size::R_SM))
            .cursor_pointer()
            .hover(|s| s.bg(c(color::HOVER)))
            .child(crate::assets::icon(
                icon,
                12.0,
                if focused {
                    color::TEXT_SECONDARY
                } else {
                    color::TEXT_TERTIARY
                },
            ))
    }

    /// The pane's multi-input control (MULTI_HOST_SPLIT.md §3b): right after the plates, so its left edge never moves
    /// when its label changes length (armed, or the arm running out by itself); only the host text after it moves, and
    /// no button ever slides under the pointer (Fable A2 review M1). A click, or Enter / Space while it has the
    /// keyboard (one activation on release; a key repeat is no press), asks the workspace to include or exclude this
    /// pane; including a PROD or ADMIN one takes two presses there. A click never takes the keyboard.
    fn mi_control(
        &self,
        word: String,
        why: Option<String>,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let m = self.mi.unwrap_or(crate::multi_input::Shown {
            member: false,
            receiving: false,
            why: None,
            guard: crate::multi_input::Guard::None,
            armed: false,
        });
        let tint = if m.guard.guarded() && (m.receiving || !m.member) {
            color::PROD
        } else if m.receiving {
            color::BROADCAST
        } else if m.guard.guarded() {
            color::PROD
        } else {
            color::TEXT_SECONDARY
        };
        let tip = if m.member {
            myxterm_l10n::tr!(safety, "Stop sending multi-input to this pane")
        } else if m.guard.guarded() {
            myxterm_l10n::tr!(
                safety,
                "Include this pane in multi-input: press, then press again after half a second"
            )
        } else {
            myxterm_l10n::tr!(safety, "Include this pane in multi-input")
        };
        let hitbox = self.mi_hitbox.clone();
        div()
            .id("strip-mi")
            .debug_selector(|| "strip-mi".into())
            .track_focus(&self.mi_focus)
            .relative()
            .h(px(18.0))
            .px_2()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(4.0))
            .rounded(px(size::R_SM))
            .cursor_pointer()
            .border_1()
            .border_color(c(tint))
            .when(m.armed, |d| {
                d.bg(c(color::PROD)).text_color(c(color::ON_FILL))
            })
            .when(!m.armed, |d| {
                d.text_color(c(tint)).hover(|s| s.bg(c(color::HOVER)))
            })
            .focus(|s| {
                s.shadow(if m.armed {
                    theme::focus_ring()
                } else {
                    theme::focus_ring_inside()
                })
            })
            .text_size(px(11.0))
            .font_weight(FontWeight::SEMIBOLD)
            .whitespace_nowrap()
            .tooltip(crate::files_panel::tip(tip, &[]))
            .child(
                canvas(
                    |b, window, _| window.insert_hitbox(b, gpui::HitboxBehavior::Normal),
                    move |_, h, _, _| {
                        hitbox.replace(Some(h));
                    },
                )
                .absolute()
                .size_full(),
            )
            // A mouse press never moves the keyboard here (the pane would draw unfocused, and a press released off the
            // control would leave the keyboard on it): it goes to this pane's terminal, as a press anywhere on a pane.
            // Any button: GPUI focuses a focusable element on every press, so a right press used to give the control
            // the keyboard, its label became the keyboard's ("… press Enter"), and the next click, landing where the
            // longer label was, was released off the shorter one and lost (CI, Linux). A press while the keyboard is
            // already here (from the palette) leaves it here, so the label doesn't change under the pointer.
            .on_any_mouse_down(cx.listener(|v, _, window, cx| {
                window.prevent_default();
                if !v.mi_focus.is_focused(window) {
                    window.focus(&v.focus, cx);
                }
            }))
            // Escape gives the keyboard back to the terminal; a key repeat of Enter / Space is not a press.
            .on_key_down(cx.listener(|v, ev: &KeyDownEvent, window, cx| {
                match ev.keystroke.key.as_str() {
                    "escape" => {
                        window.focus(&v.focus, cx);
                        cx.stop_propagation();
                    }
                    "enter" | "space" => v.mi_key_held = crate::held_key::held(ev, cx),
                    _ => {}
                }
            }))
            .on_click(cx.listener(|v, ev: &gpui::ClickEvent, _, cx| {
                cx.emit(TerminalEvent::MultiInputPress(crate::multi_input::Press {
                    clicks: if ev.is_keyboard() {
                        1
                    } else {
                        ev.click_count()
                    },
                    repeat: ev.is_keyboard() && v.mi_key_held,
                }));
            }))
            .child(word)
            .when_some(why, |d, w| {
                d.child(
                    div()
                        .debug_selector(|| "strip-mi-why".into())
                        .child(crate::strip_fit::mi_why_text(&w)),
                )
            })
    }

    /// A small bordered button in the identity strip.
    fn strip_button(id: &'static str, label: &'static str) -> gpui::Stateful<gpui::Div> {
        div()
            .id(id)
            .h(px(18.0))
            .px_2()
            .flex()
            .items_center()
            .rounded(px(size::R_SM))
            .cursor_pointer()
            .border_1()
            .border_color(c(color::BORDER))
            .hover(|s| s.bg(c(color::HOVER)))
            .text_size(px(11.0))
            .text_color(c(color::TEXT))
            .child(label)
    }

    fn overlay(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        // The English title and body under an unreviewed translation of the paste card (review M7).
        let mut original: Option<(String, String)> = None;
        // (title, body, the full target in monospace, hint)
        let (title, body, detail, hint): (String, String, Option<String>, String) = if let Some(
            card,
        ) =
            &self.link_card
        {
            let scheme = card
                .uri
                .split_once(':')
                .map_or("", |(s, _)| s)
                .to_ascii_lowercase();
            // Link cards are safety text: a reviewed translation or English, with the key names inside each message.
            match &card.action {
                    LinkAction::Confirm(why) => (
                        match why {
                            Why::Scheme => {
                                myxterm_l10n::tr!(safety, "Open this {scheme}: link?", scheme = scheme)
                            }
                            Why::TextDiffers => myxterm_l10n::tr!(
                                safety,
                                "The text and the link go to different places"
                            )
                            .into(),
                            Why::OddAuthority => {
                                myxterm_l10n::tr!(safety, "Check this address before opening it").into()
                            }
                            Why::PlainText => {
                                myxterm_l10n::tr!(safety, "Open this web address?").into()
                            }
                        },
                        match why {
                            Why::Scheme => myxterm_l10n::tr!(
                                safety,
                                "It opens in the app your system uses for it. It goes to:"
                            )
                            .into(),
                            Why::TextDiffers => myxterm_l10n::tr!(
                                safety,
                                "The text on screen says \u{201c}{text}\u{201d}, but the link goes to:",
                                text = card.text.trim()
                            ),
                            Why::OddAuthority => myxterm_l10n::tr!(
                                safety,
                                "The address hides its real host (user info or escaped characters). It goes to:"
                            )
                            .into(),
                            Why::PlainText => myxterm_l10n::tr!(
                                safety,
                                "It was found in the text; the program didn't mark it as a link. It opens in your browser:"
                            )
                            .into(),
                        },
                        Some(card.uri.clone()),
                        myxterm_l10n::tr!(safety, "Enter: open   ·   C: copy address   ·   Esc: cancel")
                            .into(),
                    ),
                    LinkAction::CopyFirst => (
                        myxterm_l10n::tr!(safety, "Unknown kind of link ({scheme}:)", scheme = scheme),
                        myxterm_l10n::tr!(
                            safety,
                            "MyXterm doesn't know what opens this. Copy it, or open it with your system's handler:"
                        )
                        .into(),
                        Some(card.uri.clone()),
                        myxterm_l10n::tr!(
                            safety,
                            "C: copy address   ·   O: open with the system handler   ·   Esc: close"
                        )
                        .into(),
                    ),
                    LinkAction::Reveal(path) => (
                        crate::platform::key(
                            myxterm_l10n::tr!(safety, "Show this file in Finder?"),
                            myxterm_l10n::tr!(safety, "Show this file in the file manager?"),
                        )
                        .into(),
                        myxterm_l10n::tr!(
                            safety,
                            "The file is selected in a window; it is never opened or run from here."
                        )
                        .into(),
                        Some(path.display().to_string()),
                        myxterm_l10n::tr!(safety, "Enter: show   ·   C: copy address   ·   Esc: cancel")
                            .into(),
                    ),
                    LinkAction::Address(_) => (
                        myxterm_l10n::tr!(safety, "Open this address?").into(),
                        myxterm_l10n::tr!(
                            safety,
                            "It was found in the terminal's text. Nothing connects until you choose, and then from this computer, not from the host in this pane."
                        )
                        .into(),
                        None,
                        myxterm_l10n::tr!(safety, "C: copy address   ·   Esc: close").into(),
                    ),
                    LinkAction::Refuse(why) => (
                        myxterm_l10n::tr!(safety, "This link isn't opened").into(),
                        format!("{}{}.", why[..1].to_uppercase(), &why[1..]),
                        Some(card.uri.clone()),
                        myxterm_l10n::tr!(safety, "C: copy address   ·   Esc: close").into(),
                    ),
                    LinkAction::Open => return None,
                }
        } else if let Some(p) = &self.pending_paste {
            // The card's words (APP-111): a safety surface, with the English original under an unreviewed draft.
            // While editing, the count follows the rows left (removing a line says "2 lines", not the original 3).
            let lines = p.edit.as_ref().map_or(p.check.lines, |e| e.rows.len());
            let card = crate::admin::paste_card(
                lines,
                p.check.breaks > 0,
                p.prod,
                p.admin,
                match (p.mirrored, self.member && !p.alone) {
                    (true, _) => crate::admin::PasteGroup::From,
                    (false, true) => crate::admin::PasteGroup::To,
                    (false, false) => crate::admin::PasteGroup::No,
                },
                p.check.hidden,
                p.editable.is_some(),
            );
            original = card.original.map(|o| (o.title, o.body));
            let hint = match p.edit {
                Some(_) if p.compose => compose::hint(),
                Some(_) => crate::admin::paste_edit_hint(),
                None => card.text.hint,
            };
            let title = if p.compose {
                if let Some((t, _)) = &mut original {
                    *t = "Compose text".into(); // l10n: not-ui the English original
                }
                myxterm_l10n::tr!(ctx = "card", "Compose text").to_owned()
            } else {
                card.text.title
            };
            // Nothing to warn about: the box needs no words of the paste card.
            let body = if p.compose && !p.prod && !p.admin && !self.member {
                original = None;
                String::new()
            } else {
                card.text.body
            };
            (title, body, None, hint)
        } else {
            return None;
        };
        // A pane of a few rows (four of them at 200 %): what is typed or pasted comes right under the title, the rest is
        // scrolled to.
        let short = self.short_for_card();
        // The paste's own text (issue #226), under a link card never.
        let preview = self
            .link_card
            .is_none()
            .then_some(self.pending_paste.as_ref())
            .flatten()
            .map(|p| match &p.edit {
                Some(e) => self.paste_edit_element(e, cx),
                None => crate::paste_guard::preview_element(&p.preview),
            });
        let preview = match self.link_card.as_ref().map(|c| &c.action) {
            Some(LinkAction::Address(a)) => Some(self.address_choices(a, cx).into_any_element()),
            _ => preview.map(IntoElement::into_any_element),
        };
        let editing = self
            .pending_paste
            .as_ref()
            .is_some_and(|p| p.edit.is_some() && self.link_card.is_none());
        let title = div().font_weight(FontWeight::SEMIBOLD).child(title);
        let body = (!body.is_empty()).then(|| {
            div()
                .text_color(c(color::TEXT_SECONDARY))
                .child(body)
                .into_any_element()
        });
        let original = original.map(|(t, b)| {
            crate::page_scroll::block(
                "paste-original-bar",
                div().w_full().flex_none().flex().flex_col(),
                div()
                    .id("paste-original")
                    .max_h(px(120.0))
                    .overflow_y_scroll()
                    .child(crate::lang::original_block(Some(t), vec![b])),
            )
            .into_any_element()
        });
        // The whole target, wrapped, in the terminal font: what opens is what you read.
        let detail = detail.map(|t| {
            div()
                .font_family(theme::MONO_FONT)
                .text_color(c(color::TEXT))
                .child(t)
                .into_any_element()
        });
        let hint = div()
            .pt_1()
            .text_color(c(color::TEXT_TERTIARY))
            .text_size(px(size::UI_SECONDARY))
            .child(hint);
        let mut parts = vec![title.into_any_element()];
        let words = [body, original, detail].into_iter().flatten();
        if short {
            parts.extend(preview);
            parts.extend(words);
        } else {
            parts.extend(words);
            parts.extend(preview);
        }
        parts.push(hint.into_any_element());
        // No part gives way: the card scrolls instead.
        let parts = parts.into_iter().map(|p| div().flex_none().child(p));
        Some(
            div()
                .absolute()
                .top(px(if short { 4.0 } else { 12.0 }))
                .bottom(px(if short { 4.0 } else { 12.0 }))
                .left(px(12.0))
                .right(px(12.0))
                .flex()
                .justify_center()
                .items_start()
                .child(crate::page_scroll::block(
                    "pane-card-bar",
                    div()
                        // A card over the grid: pointer events on it never reach the terminal (no selection, no
                        // mouse report to the program underneath).
                        .occlude()
                        .debug_selector(|| "pane-card".into())
                        // Never wider or higher than its pane, however much is in it.
                        .min_w_0()
                        .max_h_full()
                        .flex()
                        .flex_col()
                        .when(editing, |d| d.w_full())
                        .when(editing, |d| {
                            d.on_key_down(cx.listener(Self::paste_edit_key))
                                .capture_action(cx.listener(Self::paste_into_rows))
                                .capture_action(cx.listener(Self::backspace_in_rows))
                        })
                        .max_w(px(560.0))
                        .bg(c(color::RAISED))
                        .border_1()
                        .border_color(c(color::BORDER))
                        .rounded(px(6.0))
                        .shadow(theme::elevation(2)),
                    div()
                        .id("pane-card-body")
                        .min_h_0()
                        .overflow_y_scroll()
                        .p_3()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .text_size(px(size::UI_TEXT))
                        .text_color(c(color::TEXT))
                        .children(parts),
                )),
        )
    }

    /// Whether the pane is too low for a whole card.
    fn short_for_card(&self) -> bool {
        (self.bounds).is_some_and(|b| b.size.height < px(240.0))
    }

    /// The link status line (TERM-008 acceptance 1): the real target of the link under the pointer or keyboard
    /// focus, before anything is activated. A raised plate in the UI font with the host emphasised, so remote output
    /// drawn in the grid can't pass for it; an overlay, so the grid never changes size.
    fn link_status(&self) -> Option<impl IntoElement> {
        if self.link_card.is_some() {
            return None;
        }
        let (uri, hint) = match &self.link_focus {
            Some((links, i)) => (
                links[*i].uri.as_str(),
                Some(myxterm_l10n::tr!(
                    "Link {n} of {total}   ·   Tab: next   ·   Enter: open   ·   C: copy   ·   Esc: done",
                    n = i + 1,
                    total = links.len()
                )),
            ),
            None => (self.hover_link.as_ref()?.uri.as_str(), None),
        };
        let shown = myxterm_terminal::links::display(uri, 140);
        let (head, host, tail) = split_host(&shown);
        let open_hint = crate::platform::key(
            myxterm_l10n::tr!("⌘-click to open"),
            myxterm_l10n::tr!("Ctrl+click to open"),
        );
        let plate = self.plate_bounds.clone();
        Some(
            div()
                .absolute()
                .bottom(px(8.0))
                .left(px(12.0))
                .right(px(12.0))
                .flex()
                .child(
                    div()
                        .debug_selector(|| "link-plate".into())
                        // Not occluding: the plate shows while the pointer is on a link, and it can cover that link
                        // (bottom rows); occluding would hide the hover that shows it. Its bounds keep mouse reports
                        // from going to the cell under it instead (BUG-101 review F6).
                        .relative()
                        .child(
                            canvas(move |b, _, _| plate.set(Some(b)), |_, _, _, _| {})
                                .absolute()
                                .size_full(),
                        )
                        .max_w_full()
                        .px_2()
                        .py_1()
                        .bg(c(color::RAISED))
                        .border_1()
                        .border_color(c(color::BORDER))
                        .rounded(px(size::R_SM))
                        .shadow(theme::elevation(1))
                        .flex()
                        .flex_col()
                        .gap_0p5()
                        .text_size(px(size::UI_SECONDARY))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_1()
                                .child(crate::assets::icon("link", 12.0, color::TEXT_SECONDARY))
                                .child(div().text_color(c(color::TEXT_SECONDARY)).child(head))
                                .child(
                                    div()
                                        .text_color(c(color::TEXT))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(host),
                                )
                                .child(div().text_color(c(color::TEXT_SECONDARY)).child(tail))
                                .when(hint.is_none(), |d| {
                                    d.child(
                                        div()
                                            .pl_2()
                                            .text_color(c(color::TEXT_TERTIARY))
                                            .child(open_hint),
                                    )
                                }),
                        )
                        .when_some(hint, |d, h| {
                            d.child(div().text_color(c(color::TEXT_TERTIARY)).child(h))
                        }),
                ),
        )
    }
}

/// `scheme://` · host · rest of a displayed address (no host: everything in the first part).
fn split_host(shown: &str) -> (String, String, String) {
    match shown.find("://") {
        Some(i) => {
            let start = i + 3;
            let end = shown[start..]
                .find(['/', '?', '#', '…'])
                .map_or(shown.len(), |j| start + j);
            (
                shown[..start].to_string(),
                shown[start..end].to_string(),
                shown[end..].to_string(),
            )
        }
        None => (shown.to_string(), String::new(), String::new()),
    }
}

impl Render for TerminalView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.link.is_down() {
            self.bar_guard.gone();
        } else if window.is_window_active() {
            self.bar_guard.shown(std::time::Instant::now());
        }
        // Follow the app theme and Settings → Terminal (cheap: compares two bytes and a counter; rebuilds the palette,
        // or takes the new font, only after a change).
        let look = crate::theme::terminal_look(cx);
        let key = PaletteKey {
            theme: crate::theme::theme(),
            scheme: look.scheme,
            colors: look.colors,
            tint: look.tint,
            labels: myxterm_sessions::env_labels::generation(),
            tint_inputs: self.tint_inputs,
        };
        let (look_generation, base) = (look.generation, look.size);
        let new_font = (self.look_generation != Some(look_generation)).then(|| look.font.clone());
        if self.palette_key != Some(key) {
            self.palette_key = Some(key);
            self.rebuild_palette(look, key);
        }
        if let Some(font) = new_font {
            self.font = font;
            // Not on the first frame: a new pane fits its grid at once.
            if self.look_generation.is_some() {
                self.hold_for_metrics(cx);
            }
            self.look_generation = Some(look_generation);
        }
        self.font_size = crate::theme::TerminalLook::clamp_size(base + self.zoom);
        let mono = self.font.clone();
        let font_size = px(self.font_size);
        let font_id = window.text_system().resolve_font(&mono);
        let scale = window.scale_factor();
        let advance = window
            .text_system()
            .advance(font_id, font_size, 'm')
            .map(|s| f32::from(s.width))
            .unwrap_or(8.0);
        let cell_w = px(cell_width(advance, scale));
        // A face taller than the usual 1.2 line (review M4) gets the rows it needs instead of clipping.
        let glyph_h = f32::from(window.text_system().ascent(font_id, font_size))
            + f32::from(window.text_system().descent(font_id, font_size)).abs();
        let line_h = px(line_height(self.font_size, glyph_h, scale));
        self.apply_long_lines();
        self.take_frame_damage(cx);
        self.upload_keeps_focus(window, cx);
        if self.mouse_subs.is_empty() {
            self.bind_mouse_subs(window, cx);
        }
        // Set again at prepaint while the link plate is drawn.
        self.plate_bounds.set(None);
        let outputs = self.session.outputs();
        if self.drawn_outputs.0 != outputs {
            self.drawn_outputs = (outputs, std::time::Instant::now());
        }
        let snapshot = self.session.snapshot(&self.palette);
        let palette = self.palette.clone();
        let picture =
            crate::term_picture::for_pane(self.plain_ground, self.options.picture.as_ref(), cx);
        let roles = self.roles;
        let focused = self.focus.is_focused(window);
        // The keyboard never stays on a multi-input control that went away or whose pane is now a member (a second
        // Enter there would take the pane straight out again; typing there would go nowhere): back to the terminal.
        if self.mi_focus.is_focused(window) && self.mi.is_none_or(|m| m.member) {
            let to = self.focus.clone();
            cx.defer_in(window, move |_, window, cx| window.focus(&to, cx));
        }
        self.suggest_check_list(focused, cx);
        let grey = self.suggest_grey(&snapshot, focused, cx);
        let labels = self.pick_labels();
        let entity = cx.entity();
        let input_entity = cx.entity();
        #[cfg(test)]
        let entity_for_tests = cx.entity();
        let input_focus = self.focus.clone();
        self.last_cursor = snapshot.cursor.map(|c| (c.col, c.row));
        // The overlay scrollbar (issue #175): whether it shows this frame, and wide while pointed at or dragged.
        let sb_on = scrollbar_shown(
            snapshot.alt_screen,
            snapshot.history,
            snapshot.display_offset,
            &self.sb,
        );
        let sb_wide = self.sb.hover || self.sb.drag.is_some();
        let sb_dragging = self.sb.drag.is_some();
        let (side_wide, side_held) = (self.side_wide(), self.side_held());
        let sel_dragging = self.selecting;
        let sb_entity = cx.entity();
        let marked = self.marked.clone();
        // A sign-in card takes focus only from this pane's own terminal, never from another tab or pane: the card is
        // this pane's own connection asking, and a keyboard user must be able to answer it. Typing that was meant
        // for the terminal then lands on the card, so the card's guard (auth_card.rs, BUG-066) lets no such key
        // answer it: no single-key shortcut, no default button on trust cards, half a second of no typing first.
        if focused
            && let Some(target) = self.auth.as_ref().and_then(|a| a.read(cx).focus_target(cx))
        {
            cx.defer_in(window, move |_, window, cx| window.focus(&target, cx));
        }

        let pointer = pointer_style(
            self.hover_link.is_some(),
            self.session.mouse_mode().reporting(),
            text_pointer(),
        );
        div()
            .flex()
            .flex_col()
            .size_full()
            .child(self.identity_strip(focused, window, cx))
            .when_some(self.notes_bar(cx), |d, bar| d.child(bar))
            .child(
                div()
                    .id("terminal")
                    .flex_1()
                    .relative()
                    .overflow_hidden()
                    .bg(lit(palette.background))
                    .track_focus(&self.focus)
                    .key_context({
                        let mut kc = terminal_key_context(
                            ctrl_page_tabs(),
                            alt_digit_tabs(),
                            snapshot.sideways.is_some(),
                            suggest_view::mode() != myxterm_suggest::Mode::Off,
                            snapshot.copy_mode,
                        );
                        if self.link.prod() && !self.exited {
                            kc.add(crate::select_text::PROD_TERMINAL);
                        }
                        kc
                    })
                    .on_key_down(cx.listener(Self::key_down))
                    .on_key_up(cx.listener(|v, _: &gpui::KeyUpEvent, _, _| {
                        v.held_key.key_up(std::time::Instant::now())
                    }))
                    .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
                    .on_mouse_move(cx.listener(Self::mouse_move))
                    .on_mouse_up(MouseButton::Left, cx.listener(Self::mouse_up))
                    // Released over another pane, the strip or a divider: the selection still ends here.
                    .on_mouse_up_out(MouseButton::Left, cx.listener(Self::mouse_up_out))
                    .on_mouse_down(MouseButton::Right, cx.listener(Self::mouse_paste))
                    .on_mouse_down(MouseButton::Middle, cx.listener(Self::mouse_paste))
                    // The release of a right or middle press that went to the program (TERM-102), also outside.
                    .on_mouse_up(MouseButton::Right, cx.listener(Self::mouse_up_other))
                    .on_mouse_up(MouseButton::Middle, cx.listener(Self::mouse_up_other))
                    .on_mouse_up_out(MouseButton::Right, cx.listener(Self::mouse_up_other))
                    .on_mouse_up_out(MouseButton::Middle, cx.listener(Self::mouse_up_other))
                    .on_scroll(cx.listener(Self::scroll_wheel))
                    // Files from the file manager: the same card as a paste of them (XFER-105).
                    .drag_over::<gpui::ExternalPaths>(|s, _, _, _| {
                        s.border_1().border_dashed().border_color(c(color::ACCENT))
                    })
                    .on_drop(cx.listener(|v, paths: &gpui::ExternalPaths, window, cx| {
                        window.focus(&v.focus, cx);
                        let paths = crate::drag_out::from_elsewhere(paths.paths().to_vec());
                        if !paths.is_empty() {
                            v.paste_files(paths, true, cx);
                        }
                    }))
                    .on_action(cx.listener(Self::copy))
                    .on_action(cx.listener(Self::paste))
                    .on_action(cx.listener(Self::clear_scrollback))
                    .on_action(cx.listener(Self::open_find))
                    .on_action(cx.listener(Self::send_break))
                    .on_action(cx.listener(Self::send_saved_password))
                    .on_action(cx.listener(Self::send_root_password))
                    .on_action(
                        cx.listener(|this, _: &PrevPrompt, _, cx| this.jump_prompt(true, cx)),
                    )
                    .on_action(
                        cx.listener(|this, _: &NextPrompt, _, cx| this.jump_prompt(false, cx)),
                    )
                    .on_action(cx.listener(Self::copy_last_output))
                    .on_action(cx.listener(Self::copy_command_and_output))
                    .on_action(cx.listener(Self::toggle_line_times))
                    .on_action(cx.listener(Self::toggle_watch))
                    .on_action(cx.listener(Self::toggle_copy_mode))
                    .on_action(cx.listener(Self::pick_text))
                    .on_action(cx.listener(Self::toggle_long_lines))
                    .on_action(
                        cx.listener(|this, _: &ScrollLeft, _, cx| this.step_sideways(false, cx)),
                    )
                    .on_action(
                        cx.listener(|this, _: &ScrollRight, _, cx| this.step_sideways(true, cx)),
                    )
                    .on_action(cx.listener(Self::copy_with_times))
                    .on_action(cx.listener(Self::suggest_command))
                    .on_action(cx.listener(Self::toggle_quiet_watch))
                    .on_action(cx.listener(Self::focus_links))
                    .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                        if !*hovered {
                            this.hover_cell = None;
                            this.set_hover(None, cx);
                            this.sb_set_hover(false, cx);
                            this.side_set_hover(false, cx);
                        }
                    }))
                    .on_action(cx.listener(Self::dismiss_notes))
                    .on_action(cx.listener(Self::start_xquartz))
                    .on_action(cx.listener(Self::show_identity))
                    .on_action(cx.listener(Self::answer_agent))
                    .on_action(cx.listener(|this, _: &ZoomIn, _, cx| this.zoom(1.0, cx)))
                    .on_action(cx.listener(|this, _: &ZoomOut, _, cx| this.zoom(-1.0, cx)))
                    .on_action(cx.listener(|this, _: &ZoomReset, _, cx| this.zoom(0.0, cx)))
                    .children(picture.map(|r| {
                        gpui::canvas(
                            |_, _, _| (),
                            move |b, (), window, _| crate::term_picture::paint(&r, b, window),
                        )
                        .absolute()
                        .size_full()
                    }))
                    .child(
                        canvas(
                            // The fit runs here, with the real bounds; a size change draws the resized
                            // screen in this same frame (BUG-086), with the padding of this layout.
                            move |bounds, window, cx| {
                                // Issue #391: the pointer over the text (not the scrollbar's grab zone).
                                let text_area = gpui::Bounds::new(
                                    bounds.origin,
                                    gpui::size(
                                        (bounds.size.width - px(SB_HIT)).max(px(0.0)),
                                        bounds.size.height,
                                    ),
                                );
                                let hitbox =
                                    window.insert_hitbox(text_area, gpui::HitboxBehavior::Normal);
                                let fit = entity.update(cx, |view, _| {
                                    (view.layout(bounds, cell_w, line_h, scale), view.pad)
                                });
                                (fit, hitbox)
                            },
                            move |bounds, ((resized, pad), hitbox), window, cx| {
                                window.set_cursor_style(pointer, &hitbox);
                                let snapshot = resized.as_ref().unwrap_or(&snapshot);
                                #[cfg(test)]
                                {
                                    let drawn = (snapshot.cols, snapshot.rows);
                                    entity_for_tests.update(cx, |v, _| {
                                        let grid = v.grid_size();
                                        v.drawn_frames.push((drawn, grid));
                                    });
                                }
                                myxterm_ui_scale::handle_input(
                                    window,
                                    &input_focus,
                                    ElementInputHandler::new(bounds, input_entity),
                                    cx,
                                );
                                paint_grid(
                                    snapshot,
                                    &palette,
                                    roles,
                                    bounds,
                                    pad,
                                    mono.clone(),
                                    font_size,
                                    cell_w,
                                    line_h,
                                    focused,
                                    window,
                                    cx,
                                );
                                crate::line_times::paint(
                                    snapshot,
                                    &palette,
                                    crate::line_times::Cells {
                                        origin: bounds.origin + point(pad.0, pad.1),
                                        width: cell_w,
                                        height: line_h,
                                    },
                                    (mono.clone(), font_size),
                                    window,
                                    cx,
                                );
                                if !labels.is_empty() {
                                    copy_view::paint(
                                        &labels,
                                        &palette,
                                        crate::line_times::Cells {
                                            origin: bounds.origin + point(pad.0, pad.1),
                                            width: cell_w,
                                            height: line_h,
                                        },
                                        (mono.clone(), font_size),
                                        window,
                                        cx,
                                    );
                                }
                                if let Some(grey) = grey {
                                    suggest_view::paint(
                                        &grey,
                                        snapshot,
                                        &palette,
                                        bounds.origin + point(pad.0, pad.1),
                                        mono.clone(),
                                        font_size,
                                        (cell_w, line_h),
                                        window,
                                        cx,
                                    );
                                }
                                if let Some(text) = marked.filter(|t| !t.is_empty()) {
                                    paint_marked(
                                        snapshot, &palette, bounds, pad, mono, font_size, cell_w,
                                        line_h, &text, window, cx,
                                    );
                                }
                                if sb_on {
                                    paint_scrollbar(snapshot, &palette, bounds, sb_wide, window);
                                }
                                long_lines::paint(snapshot, &palette, bounds, side_wide, window);
                                if side_held {
                                    long_lines::follow_drag(&sb_entity, window);
                                }
                                if sel_dragging {
                                    // Only while a selection is dragged: it follows the pointer outside the pane
                                    // too (above or below it, it scrolls: issue #275). Over the pane the pane's
                                    // own move handler does it.
                                    let e = sb_entity.clone();
                                    window.on_mouse_event(
                                        move |ev: &MouseMoveEvent, phase, window, cx| {
                                            if phase != gpui::DispatchPhase::Bubble
                                                || bounds.contains(&ev.position)
                                            {
                                                return;
                                            }
                                            e.update(cx, |v, cx| {
                                                if ev.pressed_button != Some(MouseButton::Left) {
                                                    v.selecting = false;
                                                    v.stop_autoscroll();
                                                    return;
                                                }
                                                v.drag_selection(ev.position, window, cx)
                                            });
                                        },
                                    );
                                }
                                if sb_dragging {
                                    // Only while the thumb is held: follow the pointer anywhere in the window.
                                    // Every move counts, also one that doesn't report the button (injected or
                                    // remote input; BUG-094): the drag ends on the release, which the platform
                                    // always delivers here (pointer capture), or on the next press.
                                    let e = sb_entity.clone();
                                    window.on_mouse_event(
                                        move |ev: &MouseMoveEvent, phase, _, cx| {
                                            if phase == gpui::DispatchPhase::Bubble {
                                                e.update(cx, |v, cx| {
                                                    v.sb_drag_to(ev.position.y, cx)
                                                });
                                            }
                                        },
                                    );
                                    let e = sb_entity.clone();
                                    window.on_mouse_event(
                                        move |ev: &MouseUpEvent, phase, _, cx| {
                                            if phase == gpui::DispatchPhase::Bubble {
                                                e.update(cx, |v, cx| {
                                                    v.sb_release(cx);
                                                    // Still on the bar: it is until the next move says otherwise.
                                                    v.sb_set_hover(v.sb_near(ev.position), cx);
                                                });
                                            }
                                        },
                                    );
                                }
                            },
                        )
                        .size_full(),
                    )
                    .children(self.bell_edge())
                    .when_some(self.overlay(cx), |d, o| d.child(o))
                    .when_some(self.zmodem_overlay(cx), |d, o| d.child(o))
                    .when_some(self.upload_overlay(cx), |d, o| d.child(o))
                    .when_some(
                        self.agent_overlay(self.card_on_top(), window, cx),
                        |d, o| d.child(o),
                    )
                    .when_some(self.link_status(), |d, o| d.child(o))
                    .when_some(self.copy_plate(), |d, o| d.child(o))
                    .when_some(self.suggest_overlay(cx), |d, o| d.child(o))
                    .when_some(self.auth.clone(), |d, a| d.child(a))
                    .when(self.x_offer, |d| d.child(self.x_offer_card(cx)))
                    .when_some(self.slow_card(cx), |d, card| d.child(card))
                    .when_some(self.mosh_card(cx), |d, card| d.child(card))
                    .children(self.alone_card(cx))
                    // Overlay: absolutely positioned, so the canvas bounds (and the grid) stay the same.
                    .when_some(self.find.clone(), |d, bar| {
                        d.child(
                            div()
                                .absolute()
                                .top(px(8.0))
                                .left(px(12.0))
                                .right(px(12.0))
                                .flex()
                                .justify_end()
                                .child(bar),
                        )
                    }),
            )
            .when(self.exited, |d| d.child(self.reconnect_bar(cx)))
            .when(
                matches!(self.auto, crate::auto_reconnect::Auto::Held { .. }),
                |d| d.child(self.auto_held_bar(cx)),
            )
    }
}

/// The least width the reconnect bar's reason keeps beside the state before the buttons wrap under it (BUG-147).
const RECONNECT_DETAIL_MIN: f32 = 96.0;

impl TerminalView {
    /// The reconnect bar (SSH-012): in the layout under the terminal (not an overlay), so the last output stays
    /// readable; it never takes focus. State and reason, then Reconnect · Duplicate as new tab · Close. On PROD the
    /// first Reconnect / Duplicate arms and the bar says what the second press will do.
    /// After an automatic reconnect (issue #327, Fable M1, S5): a sticky notice under the terminal, with no timer.
    /// Input is dropped until Enter in this pane or a click on Continue; then it reaches the new shell.
    fn auto_held_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let at = match &self.auto {
            crate::auto_reconnect::Auto::Held { at } => at.clone(),
            _ => String::new(),
        };
        let label = myxterm_l10n::tr!(ctx = "reconnect bar", "Continue");
        div()
            .id("auto-held-bar")
            .debug_selector(|| "auto-held-bar".into())
            .min_h(px(28.0))
            .pt(px(3.0))
            .pb(px(4.0))
            .flex_none()
            .px_3()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x_2()
            .gap_y_1()
            .bg(c(color::RAISED))
            .border_t_1()
            .border_color(c(color::ACCENT))
            .text_size(px(size::UI_SECONDARY))
            .child(
                div()
                    .flex_none()
                    .text_color(c(color::ACCENT))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("RECONNECTED"), // l10n: not-ui state plate
            )
            .child(
                div()
                    .id("auto-held-detail")
                    .debug_selector(|| "auto-held-detail".into())
                    .role(gpui::Role::Status)
                    .min_w(px(RECONNECT_DETAIL_MIN))
                    .flex_1()
                    .text_color(c(color::TEXT))
                    .child(crate::select_text::select_text(
                        "held",
                        0,
                        crate::auto_reconnect::held_text(&at),
                    )),
            )
            .child(
                crate::workspace::focusable_flat(div().id("auto-held-continue"))
                    .debug_selector(|| "auto-held-continue".into())
                    .role(gpui::Role::Button)
                    .aria_label(label)
                    .min_h(px(24.0))
                    .px_2()
                    .flex()
                    .flex_none()
                    .whitespace_nowrap()
                    .items_center()
                    .gap_1()
                    .rounded(px(size::R_SM))
                    .cursor_pointer()
                    .border_1()
                    .border_color(c(color::SEPARATOR_STRONG))
                    .hover(|s| s.bg(c(color::HOVER)))
                    .text_color(c(color::TEXT))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.acknowledge_auto(cx);
                        window.focus(&this.focus, cx);
                    }))
                    .child(label)
                    .child(
                        div()
                            .text_color(c(color::TEXT_TERTIARY))
                            .child(crate::platform::key("↩", "Enter")), // l10n: not-ui key name
                    ),
            )
    }

    fn reconnect_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let link = &self.link;
        use crate::auto_reconnect::Auto;
        let (state, state_col) = match (&self.auto, link.phase()) {
            // l10n: not-ui state plates stay English in every language
            (Auto::Waiting { .. }, _) => ("AUTO RECONNECT", color::ACCENT), // l10n: not-ui state plate
            (Auto::Stopped(_), _) => ("AUTO STOPPED", color::WARN), // l10n: not-ui state plate
            (_, Phase::Failed) => ("RECONNECT FAILED", color::ERROR),
            (_, Phase::Reconnecting) => ("RECONNECTING", color::ACCENT), // l10n: not-ui state plate
            _ if link.is_by_user() => ("DISCONNECTED", color::TEXT_SECONDARY), // l10n: not-ui state plate
            _ if self.identity.is_stream() => ("DISCONNECTED", color::WARN), // l10n: not-ui state plate
            _ => ("EXITED", color::WARN), // l10n: not-ui state plate
        };
        let dest = self.identity.default_title();
        let again = self.runs_one_command();
        let failed_step = self.failed_step();
        let armed = link.armed().and_then(|a| match a {
            Ask::Reconnect if again => Some(myxterm_l10n::tr!(
                safety,
                "PROD: click once more to run the command again on {dest}",
                dest = dest
            )),
            a => crate::reconnect::armed_text(a, &dest),
        });
        let (detail, detail_col) = match (armed, &self.auto) {
            (Some(text), _) => (text, color::PROD_TEXT),
            (None, Auto::Waiting { at, .. }) => {
                (crate::auto_reconnect::waiting_text(at), color::TEXT)
            }
            (None, Auto::Stopped(why)) => (why.clone(), color::TEXT_SECONDARY),
            (None, _) => match (link.error(), link.reason()) {
                (Some(e), _) => (
                    myxterm_l10n::tr!("Couldn't reconnect: {e}", e = e),
                    color::ERROR,
                ),
                (None, _) if link.is_by_user() => (
                    crate::reconnect::by_user_bar().to_string(),
                    color::TEXT_SECONDARY,
                ),
                (None, r) if failed_step.is_some() || r.is_some() => (
                    failed_step
                        .clone()
                        .or(r.map(str::to_owned))
                        .unwrap_or_default(),
                    color::TEXT_SECONDARY,
                ),
                (None, _) if self.identity.is_stream() => (
                    myxterm_l10n::tr!("The connection closed.").to_string(),
                    color::TEXT_SECONDARY,
                ),
                (None, _) => (
                    myxterm_l10n::tr!("The process in this pane has exited.").to_string(),
                    color::TEXT_SECONDARY,
                ),
            },
        };
        // Not reconnected automatically although the setting is on: the bar says why in a few words (Fable M10).
        let detail = match &self.auto {
            Auto::Ineligible(why) if self.link.armed().is_none() => format!("{detail} {why}"),
            _ => detail,
        };
        let paused = self.bar_guard.refused() && self.link.armed().is_none();
        let (detail, detail_col) = if paused {
            (
                crate::reconnect::keys_paused_text().to_string(),
                color::WARN,
            )
        } else {
            (detail, detail_col)
        };
        let waiting = matches!(self.auto, Auto::Waiting { .. });
        let attempts = link.attempts();
        let prod = link.prod();
        let armed = link.armed();
        let button = |id: &'static str,
                      label: &'static str,
                      key: &'static str,
                      ask: Ask,
                      focus: &FocusHandle,
                      cx: &mut Context<Self>| {
            crate::workspace::focusable_flat(div().id(id))
                .debug_selector(move || id.into())
                .track_focus(focus)
                .role(gpui::Role::Button)
                .aria_label(label)
                .h(px(20.0))
                .px_2()
                .flex()
                // BUG-147: alone on its line in a pane narrower than the button, the label is cut with an ellipsis
                // (the key letter stays); the whole label is its accessible name.
                .min_w_0()
                .flex_shrink_1()
                .whitespace_nowrap()
                .items_center()
                .gap_1()
                .rounded(px(size::R_SM))
                .cursor_pointer()
                .border_1()
                .border_color(c(if armed == Some(ask) {
                    color::PROD
                } else {
                    color::SEPARATOR_STRONG
                }))
                .hover(|s| s.bg(c(color::HOVER)))
                .text_color(c(color::TEXT))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.press(ask, cx);
                    // A click in this pane puts the keyboard on this pane's terminal, like a click on the grid.
                    window.focus(&this.focus, cx);
                }))
                .child(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .text_ellipsis()
                        .child(label),
                )
                .when(!key.is_empty(), |d| {
                    d.child(
                        div()
                            .flex_none()
                            .text_color(c(color::TEXT_TERTIARY))
                            .child(key),
                    )
                })
        };
        // BUG-147: in a narrow pane (a split, or 150 % and up) the buttons wrap onto their own lines under the state
        // and reason, each whole, instead of running past the pane's edge; the bar is 28 px tall while one line holds
        // it all. The pane has exited, so a taller bar costs rows of output only, never a live session's size.
        div()
            .id("reconnect-bar")
            .debug_selector(|| "reconnect-bar".into())
            .min_h(px(28.0))
            // 3 + 20 + 4 with the 1 px top border: one line is the bar's old 28 px.
            .pt(px(3.0))
            .pb(px(4.0))
            .flex_none()
            .px_3()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x_2()
            .gap_y_1()
            .bg(c(color::RAISED))
            .border_t_1()
            .border_color(c(if prod { color::PROD } else { state_col }))
            .text_size(px(size::UI_SECONDARY))
            .child(
                div()
                    .flex_none()
                    .text_color(c(state_col))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(state),
            )
            .child(
                div()
                    .id("reconnect-detail")
                    .debug_selector(|| "reconnect-detail".into())
                    // One polite announcement per automatic state change; the text never ticks (Fable M13).
                    .when(
                        waiting || paused || matches!(self.auto, Auto::Stopped(_)),
                        |d| d.role(gpui::Role::Status),
                    )
                    // The reason keeps a readable width beside the state; narrower, the buttons wrap below it.
                    .min_w(px(RECONNECT_DETAIL_MIN))
                    .flex_1()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_color(c(detail_col))
                    .child(crate::select_text::select_text("reconnect", 1, detail)),
            )
            .when(attempts > 0 && link.phase() == Phase::Dropped, |d| {
                d.child(div().flex_none().text_color(c(color::TEXT_TERTIARY)).child(
                    myxterm_l10n::trn!(
                        n = attempts,
                        one = "after {n} reconnect",
                        other = "after {n} reconnects"
                    ),
                ))
            })
            .when(prod, |d| d.child(crate::workspace::env_plate("prod", true)))
            .on_key_down(cx.listener(Self::bar_key))
            // Stop is its own button in the tab order while a try waits (Fable M13: Esc alone is not enough).
            .when(waiting, |d| {
                let label = myxterm_l10n::tr!(ctx = "reconnect bar", "Stop");
                d.child(
                    crate::workspace::focusable_flat(div().id("rc-auto-stop"))
                        .debug_selector(|| "rc-auto-stop".into())
                        .track_focus(&self.stop_focus)
                        .role(gpui::Role::Button)
                        .aria_label(label)
                        .min_h(px(24.0))
                        .px_2()
                        .flex()
                        .flex_none()
                        .whitespace_nowrap()
                        .items_center()
                        .gap_1()
                        .rounded(px(size::R_SM))
                        .cursor_pointer()
                        .border_1()
                        .border_color(c(color::ACCENT))
                        .hover(|s| s.bg(c(color::HOVER)))
                        .text_color(c(color::TEXT))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.stop_auto(cx);
                            window.focus(&this.focus, cx);
                        }))
                        .child(label)
                        .child(div().text_color(c(color::TEXT_TERTIARY)).child("Esc")), // l10n: not-ui key name
                )
            })
            .child(button(
                "rc-reconnect",
                if again {
                    myxterm_l10n::tr!(ctx = "reconnect bar", "Run the command again")
                } else {
                    myxterm_l10n::tr!(ctx = "reconnect bar", "Reconnect")
                },
                if again { "" } else { "R" },
                Ask::Reconnect,
                &self.bar_focus[0],
                cx,
            ))
            .children((!self.carries_files()).then(|| {
                button(
                    "rc-duplicate",
                    myxterm_l10n::tr!("Duplicate as new tab"),
                    "N",
                    Ask::Duplicate,
                    &self.bar_focus[1],
                    cx,
                )
            }))
            .child(button(
                "rc-close",
                myxterm_l10n::tr!(ctx = "reconnect bar", "Close"),
                crate::keybinds::label("close-tab"),
                Ask::Close,
                &self.bar_focus[2],
                cx,
            ))
            .when(failed_step.is_some(), |d| {
                let label = myxterm_l10n::tr!(ctx = "reconnect bar", "Details");
                d.child(
                    crate::workspace::focusable_flat(div().id("rc-details"))
                        .debug_selector(|| "rc-details".into())
                        .track_focus(&self.details_focus)
                        .role(gpui::Role::Button)
                        .aria_label(label)
                        .h(px(20.0))
                        .px_2()
                        .flex()
                        .min_w_0()
                        .flex_shrink_1()
                        .whitespace_nowrap()
                        .items_center()
                        .rounded(px(size::R_SM))
                        .cursor_pointer()
                        .border_1()
                        .border_color(c(color::SEPARATOR_STRONG))
                        .hover(|s| s.bg(c(color::HOVER)))
                        .text_color(c(color::TEXT))
                        .on_click(
                            cx.listener(|_, _, _, cx| cx.emit(TerminalEvent::ConnectionDetails)),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .overflow_hidden()
                                .text_ellipsis()
                                .child(label),
                        ),
                )
            })
            .when(self.openssh_changed, |d| {
                d.child(
                    div()
                        .debug_selector(|| "rc-changed-key".into())
                        .w_full()
                        .text_color(c(color::TEXT_SECONDARY))
                        .child(crate::openssh_changed::sentence()),
                )
            })
    }
}

/// The overlay scrollbar's thumb (issue #175), over the grid's right edge: never part of the layout, so the grid
/// keeps its columns and rows. Theme roles, so it reads in dark, light and high contrast.
fn paint_scrollbar(
    snapshot: &Snapshot,
    palette: &Palette,
    bounds: Bounds<Pixels>,
    wide: bool,
    window: &mut Window,
) {
    let track = f32::from(bounds.size.height) - 2.0 * SB_INSET;
    let Some((top, h)) = thumb_geometry(
        snapshot.history,
        snapshot.rows,
        snapshot.display_offset,
        track,
        SB_MIN_THUMB,
    ) else {
        return;
    };
    let w = if wide { SB_WIDTH_HOVER } else { SB_WIDTH };
    let rect = Bounds::new(
        point(
            bounds.right() - px(SB_INSET + w),
            bounds.top() + px(SB_INSET + top),
        ),
        gsize(px(w), px(h)),
    );
    // The scheme's own colours: the bar sits on the terminal background, whatever the UI theme (TERM-126).
    let colour = if wide {
        palette.scrollbar_active
    } else {
        palette.scrollbar
    };
    window.paint_quad(fill(rect, lit(colour)).corner_radii(px(w / 2.0)));
}

/// Keyword highlighting (TERM-015) is app-wide: the Settings switches flip these and windows repaint.
static HIGHLIGHT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);
/// The Rich profile (ENV_COLOUR_R1 §4.2): also addresses, interfaces, URLs and the generic success words.
static HIGHLIGHT_RICH: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// "Option as Meta" (S14.02) is app-wide like highlighting: Settings sets it, every terminal reads it per key.
static OPTION_AS_META: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

use crate::app_settings::OptionAsMeta;

pub(crate) fn set_option_as_meta(v: OptionAsMeta) {
    let n = match v {
        OptionAsMeta::Off => 0,
        OptionAsMeta::Left => 1,
        OptionAsMeta::Right => 2,
        OptionAsMeta::Both => 3,
    };
    OPTION_AS_META.store(n, std::sync::atomic::Ordering::Relaxed);
}

fn option_as_meta() -> OptionAsMeta {
    match OPTION_AS_META.load(std::sync::atomic::Ordering::Relaxed) {
        1 => OptionAsMeta::Left,
        2 => OptionAsMeta::Right,
        3 => OptionAsMeta::Both,
        _ => OptionAsMeta::Off,
    }
}

/// "Copy on select" and "Paste with the mouse" (TERM-124) are app-wide: Settings flips these.
static COPY_ON_SELECT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// Issue #391: the text (I-beam) pointer over terminal text, as Linux terminals and MobaXterm show it. On by default.
static TEXT_POINTER: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

pub(crate) fn set_text_pointer(on: bool) {
    TEXT_POINTER.store(on, std::sync::atomic::Ordering::Relaxed);
}

fn text_pointer() -> bool {
    TEXT_POINTER.load(std::sync::atomic::Ordering::Relaxed)
}

/// The mouse pointer over a terminal's text: a hand over a link it shows, the arrow while a program has the mouse
/// (its clicks go to the program, not to a selection), else the text pointer unless the setting turns it off.
fn pointer_style(over_link: bool, program_has_mouse: bool, text: bool) -> gpui::CursorStyle {
    use gpui::CursorStyle;
    if over_link {
        CursorStyle::PointingHand
    } else if program_has_mouse || !text {
        CursorStyle::Arrow
    } else {
        CursorStyle::IBeam
    }
}
static MOUSE_PASTE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// "Ctrl+PgUp / Ctrl+PgDn switch tabs" (issue #201), app-wide, on by default. Off: a focused terminal's key context
/// carries [`CTRL_PAGE_TO_PROGRAM`], whose `NoAction` bindings (main.rs) hide the tab keys there, so the keys reach
/// `key_down` and the program gets ESC [5;5~ / ESC [6;5~.
static CTRL_PAGE_TABS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

/// The key-context flag a terminal sets while Ctrl+PgUp / Ctrl+PgDn belong to its program.
pub(crate) const CTRL_PAGE_TO_PROGRAM: &str = "ctrl_page_to_program";

pub(crate) fn set_ctrl_page_tabs(on: bool) {
    CTRL_PAGE_TABS.store(on, std::sync::atomic::Ordering::Relaxed);
}

fn ctrl_page_tabs() -> bool {
    CTRL_PAGE_TABS.load(std::sync::atomic::Ordering::Relaxed)
}

/// "Alt+1 to Alt+9 switch tabs" (issue #463; Windows and Linux), app-wide, on by default. Off: a focused terminal's
/// key context carries [`ALT_DIGITS_TO_PROGRAM`] and the program gets ESC 1 … ESC 9 (nano's Alt+3, readline's counts).
static ALT_DIGIT_TABS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

/// The key-context flag a terminal sets while Alt+1…Alt+9 belong to its program.
pub(crate) const ALT_DIGITS_TO_PROGRAM: &str = "alt_digits_to_program";

pub(crate) fn set_alt_digit_tabs(on: bool) {
    ALT_DIGIT_TABS.store(on, std::sync::atomic::Ordering::Relaxed);
}

fn alt_digit_tabs() -> bool {
    ALT_DIGIT_TABS.load(std::sync::atomic::Ordering::Relaxed)
}

/// The terminal's key context: `Terminal`, plus [`CTRL_PAGE_TO_PROGRAM`] and [`ALT_DIGITS_TO_PROGRAM`] while those tab
/// keys are turned off, [`long_lines::CONTEXT`] while the view can move sideways, [`suggest_view::FLAG`] while
/// command suggestions are on, and `copy_mode`.
fn terminal_key_context(
    ctrl_page_tabs: bool,
    alt_digit_tabs: bool,
    long_lines: bool,
    suggestions: bool,
    copy_mode: bool,
) -> gpui::KeyContext {
    let mut kc = gpui::KeyContext::default();
    kc.add("Terminal"); // l10n: not-ui key context name
    if !ctrl_page_tabs {
        kc.add(CTRL_PAGE_TO_PROGRAM);
    }
    if !alt_digit_tabs {
        kc.add(ALT_DIGITS_TO_PROGRAM);
    }
    if long_lines {
        kc.add(long_lines::CONTEXT);
    }
    if suggestions {
        kc.add(suggest_view::FLAG);
    }
    if copy_mode {
        kc.add("copy_mode"); // l10n: not-ui key context name
    }
    kc
}

/// "Ctrl+C copies the selection" and "Ctrl+V pastes" (TERM-127), app-wide, both off by default.
static CTRL_C_COPIES: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static CTRL_V_PASTES: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub(crate) fn set_ctrl_c_copies(on: bool) {
    CTRL_C_COPIES.store(on, std::sync::atomic::Ordering::Relaxed);
}

fn ctrl_c_copies() -> bool {
    CTRL_C_COPIES.load(std::sync::atomic::Ordering::Relaxed)
}

pub(crate) fn set_ctrl_v_pastes(on: bool) {
    CTRL_V_PASTES.store(on, std::sync::atomic::Ordering::Relaxed);
}

fn ctrl_v_pastes() -> bool {
    CTRL_V_PASTES.load(std::sync::atomic::Ordering::Relaxed)
}

#[cfg(test)]
thread_local! {
    /// Tests on a Mac drive the Windows and Linux key handling (TERM-127) with this.
    static PC_KEYS_IN_TEST: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// A "Paste with the mouse" choice for one test's thread only, so tests running at once never see each other's.
    static MOUSE_PASTE_IN_TEST: std::cell::Cell<Option<crate::app_settings::MousePaste>> =
        const { std::cell::Cell::new(None) };
    /// "Allow right-click paste in PROD tabs" for one test's thread only.
    static RIGHT_PASTE_IN_PROD_IN_TEST: std::cell::Cell<Option<bool>> =
        const { std::cell::Cell::new(None) };
}

/// Sets "Allow right-click paste in PROD tabs" for the current test's thread until dropped.
#[cfg(test)]
pub(crate) struct RightPasteInProdInTest;

#[cfg(test)]
impl RightPasteInProdInTest {
    pub(crate) fn set(on: bool) -> RightPasteInProdInTest {
        RIGHT_PASTE_IN_PROD_IN_TEST.with(|c| c.set(Some(on)));
        RightPasteInProdInTest
    }
}

#[cfg(test)]
impl Drop for RightPasteInProdInTest {
    fn drop(&mut self) {
        RIGHT_PASTE_IN_PROD_IN_TEST.with(|c| c.set(None));
    }
}

/// Sets "Paste with the mouse" for the current test (its thread) until dropped, also when the test fails.
#[cfg(test)]
pub(crate) struct MousePasteInTest;

#[cfg(test)]
impl MousePasteInTest {
    pub(crate) fn set(choice: crate::app_settings::MousePaste) -> MousePasteInTest {
        MOUSE_PASTE_IN_TEST.with(|c| c.set(Some(choice)));
        MousePasteInTest
    }
}

#[cfg(test)]
impl Drop for MousePasteInTest {
    fn drop(&mut self) {
        MOUSE_PASTE_IN_TEST.with(|c| c.set(None));
    }
}

/// Whether the keys follow macOS (⌘C / ⌘V; plain Ctrl+C and Ctrl+V always go to the program).
fn mac_keys() -> bool {
    #[cfg(test)]
    if PC_KEYS_IN_TEST.with(|c| c.get()) {
        return false;
    }
    cfg!(target_os = "macos")
}

#[derive(Debug, Clone, Copy)]
struct ClipSettings {
    copies: bool,
    pastes: bool,
}

/// What a plain Ctrl+C or Ctrl+V does with the TERM-127 settings, when not just its usual ^C / ^V.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CtrlClip {
    /// Copy the selection, clear it, send nothing.
    Copy,
    /// Paste through the paste guard, as Ctrl+Shift+V does.
    Paste,
    /// PROD pane with a selection: ^C goes to the program, the selection stays, a note names Ctrl+Shift+C.
    ProdCopy,
    /// PROD pane: ^V goes to the program, a note names Ctrl+Shift+V.
    ProdPaste,
}

/// Plain Ctrl+C / Ctrl+V on Windows and Linux (TERM-127). `None`: the key goes to the program as usual (^C / ^V), which
/// is always the case on macOS, with the settings off, and for Ctrl+C with nothing selected.
#[allow(clippy::too_many_arguments)]
fn ctrl_clip(
    key: &str,
    ctrl: bool,
    shift: bool,
    alt: bool,
    mac: bool,
    on: ClipSettings,
    selected: bool,
    prod: bool,
) -> Option<CtrlClip> {
    if mac || !ctrl || shift || alt {
        return None;
    }
    match key.to_ascii_lowercase().as_str() {
        "c" if on.copies && selected => Some(if prod {
            CtrlClip::ProdCopy
        } else {
            CtrlClip::Copy
        }),
        "v" if on.pastes => Some(if prod {
            CtrlClip::ProdPaste
        } else {
            CtrlClip::Paste
        }),
        _ => None,
    }
}

pub(crate) fn set_copy_on_select(on: bool) {
    COPY_ON_SELECT.store(on, std::sync::atomic::Ordering::Relaxed);
}

pub(crate) fn copy_on_select() -> bool {
    COPY_ON_SELECT.load(std::sync::atomic::Ordering::Relaxed)
}

/// TERM-152: only where the desktop has a primary selection.
static PRIMARY_SELECTION: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

pub(crate) fn set_primary_selection(on: bool) {
    PRIMARY_SELECTION.store(on, std::sync::atomic::Ordering::Relaxed);
}

fn primary_selection() -> bool {
    cfg!(target_os = "linux") && PRIMARY_SELECTION.load(std::sync::atomic::Ordering::Relaxed)
}

/// Whether a middle click pastes the primary selection: not when the user gave that button the clipboard.
fn middle_is_primary(setting: crate::app_settings::MousePaste, on: bool) -> bool {
    on && !setting.pastes_on(false)
}

#[cfg(target_os = "linux")]
fn write_primary(text: &str, cx: &App) {
    cx.write_to_primary(ClipboardItem::new_string(text.to_owned()));
}

#[cfg(not(target_os = "linux"))]
fn write_primary(_: &str, _: &App) {}

#[cfg(target_os = "linux")]
fn read_primary(cx: &App) -> Option<ClipboardItem> {
    cx.read_from_primary()
}

#[cfg(not(target_os = "linux"))]
fn read_primary(_: &App) -> Option<ClipboardItem> {
    None
}

pub(crate) fn set_mouse_paste(choice: crate::app_settings::MousePaste) {
    let i = crate::app_settings::MousePaste::ALL
        .iter()
        .position(|c| *c == choice)
        .unwrap_or(0);
    MOUSE_PASTE.store(i as u8, std::sync::atomic::Ordering::Relaxed);
}

fn mouse_paste_setting() -> crate::app_settings::MousePaste {
    #[cfg(test)]
    if let Some(choice) = MOUSE_PASTE_IN_TEST.with(|c| c.get()) {
        return choice;
    }
    let i = usize::from(MOUSE_PASTE.load(std::sync::atomic::Ordering::Relaxed));
    crate::app_settings::MousePaste::ALL
        .get(i)
        .copied()
        .unwrap_or_default()
}

/// Two presses, or a window coming to the front and a press, this close together are one gesture (issue #467).
const SAME_GESTURE: std::time::Duration = std::time::Duration::from_millis(500);

/// The first right-click paste into a PROD pane of this run has said that the setting is on.
static PROD_RIGHT_SAID: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// "Allow right-click paste in PROD tabs" (issue #467), off by default; turning it on asks first (Settings). One per
/// process, as there is one [`crate::workspace::Workspace`]; a policy lock already counts as off here.
static RIGHT_PASTE_IN_PROD: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

pub(crate) fn set_right_paste_in_prod(on: bool) {
    RIGHT_PASTE_IN_PROD.store(on, std::sync::atomic::Ordering::Relaxed);
}

fn right_paste_in_prod() -> bool {
    #[cfg(test)]
    if let Some(on) = RIGHT_PASTE_IN_PROD_IN_TEST.with(|c| c.get()) {
        return on;
    }
    RIGHT_PASTE_IN_PROD.load(std::sync::atomic::Ordering::Relaxed)
}

/// Whether releasing the mouse button copies the selection: only at the end of a mouse selection, with the setting on.
fn copy_on_release(was_selecting: bool, setting: bool) -> bool {
    was_selecting && setting
}

/// What a right or middle click in a terminal does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ClickPaste {
    /// The setting doesn't give this button a paste: nothing happens.
    Ignore,
    /// "Right: copy or paste" with a selection (issue #344): copy it, clear it, send nothing. Also in PROD panes.
    Copy,
    /// The button would paste, but the pane is PROD (UI_SPEC §5): a note says so and nothing is read or sent.
    RefusedProd,
    /// Paste through the normal paste path (the paste guard still applies).
    Paste,
}

/// `selected`: the pane has a selection with something in it (an empty one, a press that never moved, is none).
fn click_paste(
    setting: crate::app_settings::MousePaste,
    right: bool,
    prod: bool,
    selected: bool,
) -> ClickPaste {
    if right && selected && setting.right_copies() {
        ClickPaste::Copy
    } else if !setting.pastes_on(right) {
        ClickPaste::Ignore
    } else if prod {
        ClickPaste::RefusedProd
    } else {
        ClickPaste::Paste
    }
}

/// Whether a pointer event goes to the program as a mouse report (TERM-102): it asked for the mouse, the view is at
/// the live bottom (scrolled back, the mouse scrolls and selects what is shown), and nothing of the pane's own waits
/// for the user. Shift, the user's override (REG-041), is checked by the caller.
fn mouse_to_program(mode: &MouseMode, busy: bool) -> bool {
    mode.reporting() && mode.display_offset == 0 && !busy
}

/// Modifier bits of a report: Shift, Alt/Option as Meta, Control. ⌘ has no xterm bit.
fn mouse_mods(m: &Modifiers) -> mouse::Mods {
    mouse::Mods {
        shift: m.shift,
        meta: m.alt,
        ctrl: m.control,
    }
}

pub(crate) fn set_highlight(on: bool) {
    HIGHLIGHT.store(on, std::sync::atomic::Ordering::Relaxed);
}

pub(crate) fn set_highlight_rich(on: bool) {
    HIGHLIGHT_RICH.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// What a pane's palette is built from (TERM-126, #330): all `Copy`, compared every frame without allocating.
#[derive(Clone, Copy, PartialEq, Debug)]
struct PaletteKey {
    theme: crate::theme::Theme,
    scheme: Option<myxterm_terminal::Scheme>,
    colors: Option<myxterm_terminal::ColorOverrides>,
    tint: crate::env_tint::TintScope,
    /// `env_labels::generation()`: a label's colour or production-like flag changed.
    labels: u64,
    tint_inputs: u32,
}

impl TerminalView {
    /// The palette for `key`: the scheme with the custom colours, then the environment wash when Settings and the
    /// pane's session ask for it (never in high contrast), then the highlight colours for the result. Runs only
    /// when the key changes.
    fn rebuild_palette(&mut self, look: &crate::theme::TerminalLook, key: PaletteKey) {
        self.palette = look.palette_for(key.theme);
        self.palette_plain = self.palette.clone();
        let hc_scheme = look.scheme_for(key.theme).is_high_contrast();
        let allowed = crate::env_tint::allowed(key.theme, hc_scheme);
        let role = allowed
            .then(|| {
                crate::env_tint::pane_role(
                    key.tint,
                    matches!(self.identity, Identity::Local { .. }),
                    self.environment.as_deref(),
                    self.colours.tint_off,
                )
            })
            .flatten();
        let own = self.colours.background.filter(|_| allowed);
        self.tint_pct = crate::env_tint::apply_for(&mut self.palette, role, own);
        // Whatever the tint settings say: a production pane never has a picture behind its text, a local one that is
        // marked so (a saved shell, BUG-252) neither.
        let prod = crate::env_tint::pane_role(
            crate::env_tint::TintScope::Production,
            false,
            self.environment.as_deref(),
            false,
        );
        self.plain_ground = allowed && self.tint_pct == 0 && own.is_none() && prod.is_none();
        if let Some(rgb) = self.colours.cursor.filter(|_| allowed) {
            crate::env_tint::apply_cursor(&mut self.palette, rgb);
        }
        self.roles = myxterm_highlight::RoleColours::resolve(
            &self.palette.ansi,
            self.palette.foreground,
            self.palette.background,
        );
    }
}

/// The built-in rules: network devices, which include the generic words and addresses, plus their configurations and
/// syslog.
pub(crate) fn built_in_sets() -> [myxterm_highlight::RuleSet; 3] {
    use myxterm_highlight::RuleSet;
    [
        RuleSet::network(),
        RuleSet::configuration(),
        RuleSet::syslog(),
    ]
}

/// The user's own rules, and the highlighters made with them (Standard, Rich), each when it is first drawn.
struct Rules {
    own: Vec<myxterm_highlight::Rule>,
    made: [Option<std::sync::Arc<myxterm_highlight::Highlighter>>; 2],
}

static RULES: std::sync::Mutex<Rules> = std::sync::Mutex::new(Rules {
    own: Vec::new(),
    made: [None, None],
});

/// HL-001. The caller repaints.
pub(crate) fn set_own_rules(own: Vec<myxterm_highlight::Rule>) {
    let made = [None, None];
    *RULES.lock().unwrap_or_else(|e| e.into_inner()) = Rules { own, made };
}

/// The rules of one profile, the user's own first. Asked once per painted terminal.
pub(crate) fn highlighter(rich: bool) -> std::sync::Arc<myxterm_highlight::Highlighter> {
    use myxterm_highlight::{Highlighter, Profile};
    let mut rules = RULES.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(h) = &rules.made[usize::from(rich)] {
        return h.clone();
    }
    let profile = if rich {
        Profile::Rich
    } else {
        Profile::Standard
    };
    let h = Highlighter::with_own(rules.own.clone(), built_in_sets(), profile);
    let h = std::sync::Arc::new(h);
    rules.made[usize::from(rich)] = Some(h.clone());
    h
}

/// Splits text runs at highlight spans and recolours only the parts still in the default foreground: colours the
/// server chose (ls, prompts, diffs) always win. A decoration only: the text and its byte ranges are unchanged.
fn apply_highlight(
    runs: Vec<TextRun>,
    spans: &[myxterm_highlight::Span],
    default_fg: gpui::Hsla,
    colour: impl Fn(myxterm_highlight::Role) -> gpui::Hsla,
) -> Vec<TextRun> {
    if spans.is_empty() {
        return runs;
    }
    let mut out = Vec::with_capacity(runs.len() + spans.len() * 2);
    let mut start = 0usize;
    for run in runs {
        let end = start + run.len;
        if run.color != default_fg {
            out.push(run);
            start = end;
            continue;
        }
        let mut at = start;
        for sp in spans.iter().filter(|sp| sp.start < end && sp.end > start) {
            let (s0, s1) = (sp.start.max(start), sp.end.min(end));
            if s0 > at {
                out.push(TextRun {
                    len: s0 - at,
                    ..run.clone()
                });
            }
            out.push(TextRun {
                len: s1 - s0,
                color: colour(sp.role),
                ..run.clone()
            });
            at = s1;
        }
        if end > at {
            out.push(TextRun {
                len: end - at,
                ..run
            });
        }
        start = end;
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn paint_grid(
    snap: &Snapshot,
    palette: &Palette,
    roles: myxterm_highlight::RoleColours,
    bounds: Bounds<Pixels>,
    pad: (Pixels, Pixels),
    mono: gpui::Font,
    font_size: Pixels,
    cell_w: Pixels,
    line_h: Pixels,
    focused: bool,
    window: &mut Window,
    cx: &mut App,
) {
    let origin = point(bounds.origin.x + pad.0, bounds.origin.y + pad.1);
    let selection_bg = lit(palette.selection);
    // Full-screen apps (vim, htop) draw their own colours: no highlighting there (TERM-015 acceptance 3).
    let highlight = HIGHLIGHT.load(std::sync::atomic::Ordering::Relaxed) && !snap.alt_screen;
    let rich = HIGHLIGHT_RICH.load(std::sync::atomic::Ordering::Relaxed);
    let rules = highlight.then(|| highlighter(rich));
    let mut spans = Vec::new();
    let default_fg = lit(palette.foreground);
    let link_colour = lit(palette.link);
    for (row, line) in snap.lines.iter().enumerate() {
        if line.text.is_empty() {
            continue;
        }
        let y = origin.y + line_h * row as f32;
        // TERM-010: a failed command's prompt row gets a small rounded square in the left padding (a shape, not only a
        // colour, and not a bar, so it can't be read as an environment band, UI_SPEC §5). Success shows nothing.
        if line.mark.prompt && line.mark.exit.is_some_and(|e| e.failed()) {
            let d = (pad.0 * 0.55).max(px(3.0)).min(px(6.0));
            let x = bounds.origin.x + (pad.0 - d) * 0.5;
            let cy = y + (line_h - d) * 0.5;
            window.paint_quad(
                fill(
                    Bounds::new(point(x, cy), gsize(d, d)),
                    lit(palette.mark_error),
                )
                .corner_radii(d * 0.2),
            );
        }
        // Backgrounds and selection: walk runs in cell units (wide characters take two cells).
        let mut col = 0usize;
        let mut byte = 0usize;
        let mut runs = Vec::with_capacity(line.runs.len());
        for run in &line.runs {
            let text = &line.text[byte..byte + run.len];
            let cells: usize = text
                .chars()
                .map(|ch| UnicodeWidthChar::width(ch).unwrap_or(1).max(1))
                .sum::<usize>()
                - text
                    .chars()
                    .filter(|ch| UnicodeWidthChar::width(*ch) == Some(0))
                    .count();
            let bg = if run.selected {
                Some(selection_bg)
            } else {
                run.bg.map(lit)
            };
            if let Some(bg) = bg {
                let x = origin.x + cell_w * col as f32;
                window.paint_quad(fill(
                    Bounds::new(point(x, y), gsize(cell_w * cells as f32, line_h)),
                    bg,
                ));
            }
            let mut f = mono.clone();
            if run.bold {
                f.weight = FontWeight::BOLD;
            }
            if run.italic {
                f.style = FontStyle::Italic;
            }
            runs.push(TextRun {
                len: run.len,
                font: f,
                color: lit(run.fg),
                background_color: None,
                // An OSC 8 link is underlined in the link colour while it's hovered or keyboard-focused (TERM-008).
                underline: (run.underline || run.link_hover).then(|| UnderlineStyle {
                    thickness: px(1.0),
                    color: Some(if run.link_hover {
                        link_colour
                    } else {
                        lit(run.fg)
                    }),
                    wavy: false,
                }),
                strikethrough: None,
            });
            col += cells;
            byte += run.len;
        }
        if let Some(rules) = &rules {
            rules.spans(&line.text, &mut spans);
            // A role the scheme can't show readably keeps the default colour (contrast guard).
            runs = apply_highlight(runs, &spans, default_fg, |role| {
                roles.get(role).map(lit).unwrap_or(default_fg)
            });
        }
        paint_text(
            &line.text, &runs, origin.x, y, cell_w, line_h, font_size, window, cx,
        );
    }

    // Cursor: filled block when focused (character redrawn in the "on fill" colour), hollow when not.
    if let Some(cur) = snap
        .cursor
        .filter(|c| c.visible && (snap.copy_mode || snap.display_offset == 0))
    {
        let x = origin.x + cell_w * f32::from(cur.col);
        let y = origin.y + line_h * f32::from(cur.row);
        let rect = Bounds::new(point(x, y), gsize(cell_w, line_h));
        if focused {
            window.paint_quad(fill(rect, lit(palette.cursor)));
            if let Some(ch) = char_at_cell(snap, cur.row, cur.col).filter(|ch| !ch.is_whitespace())
            {
                let run = TextRun {
                    len: ch.len_utf8(),
                    font: mono,
                    color: lit(palette.cursor_text),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                let shaped = window.text_system().shape_line(
                    SharedString::from(ch.to_string()),
                    font_size,
                    &[run],
                    Some(cell_w),
                );
                let _ = shaped.paint(point(x, y), line_h, TextAlign::Left, None, window, cx);
            }
        } else {
            window.paint_quad(gpui::outline(
                rect,
                lit(palette.cursor),
                gpui::BorderStyle::Solid,
            ));
        }
    }
}

fn char_at_cell(snap: &Snapshot, row: u16, col: u16) -> Option<char> {
    let line = snap.lines.get(usize::from(row))?;
    let mut c = 0usize;
    for ch in line.text.chars() {
        let w = UnicodeWidthChar::width(ch).unwrap_or(1);
        if w == 0 {
            continue;
        }
        if c == usize::from(col) {
            return Some(ch);
        }
        c += w;
        if c > usize::from(col) {
            return None;
        }
    }
    None
}

/// Draws IME pre-edit text over the cursor, underlined, on the raised surface colour.
#[allow(clippy::too_many_arguments)]
fn paint_marked(
    snap: &Snapshot,
    palette: &Palette,
    bounds: Bounds<Pixels>,
    pad: (Pixels, Pixels),
    mono: gpui::Font,
    font_size: Pixels,
    cell_w: Pixels,
    line_h: Pixels,
    text: &str,
    window: &mut Window,
    cx: &mut App,
) {
    let Some(cur) = snap.cursor else { return };
    let x = bounds.origin.x + pad.0 + cell_w * f32::from(cur.col);
    let y = bounds.origin.y + pad.1 + line_h * f32::from(cur.row);
    let cells: usize = text
        .chars()
        .map(|ch| UnicodeWidthChar::width(ch).unwrap_or(1))
        .sum();
    window.paint_quad(fill(
        Bounds::new(point(x, y), gsize(cell_w * cells.max(1) as f32, line_h)),
        lit(palette.preedit_bg),
    ));
    let run = TextRun {
        len: text.len(),
        font: mono,
        color: lit(palette.foreground),
        background_color: None,
        underline: Some(UnderlineStyle {
            thickness: px(1.0),
            color: Some(lit(palette.cursor)),
            wavy: false,
        }),
        strikethrough: None,
    };
    let shaped = window.text_system().shape_line(
        SharedString::from(text.to_string()),
        font_size,
        &[run],
        None,
    );
    let _ = shaped.paint(point(x, y), line_h, TextAlign::Left, None, window, cx);
}

fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

/// OS text input (insertText / IME composition). Committed text is written to the PTY; pre-edit text is only drawn.
impl EntityInputHandler for TerminalView {
    fn text_for_range(
        &mut self,
        range: std::ops::Range<usize>,
        adjusted_range: &mut Option<std::ops::Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let marked = self.marked.clone().unwrap_or_default();
        let units: Vec<u16> = marked.encode_utf16().collect();
        let end = range.end.min(units.len());
        let start = range.start.min(end);
        adjusted_range.replace(start..end);
        Some(String::from_utf16_lossy(&units[start..end]))
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let len = self.marked.as_deref().map_or(0, utf16_len);
        Some(UTF16Selection {
            range: len..len,
            reversed: false,
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<std::ops::Range<usize>> {
        self.marked.as_deref().map(|m| 0..utf16_len(m))
    }

    fn unmark_text(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.marked = None;
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        _range: Option<std::ops::Range<usize>>,
        text: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.marked = None;
        if crate::held_key::rests(cx) {
            return;
        }
        if self.exited {
            // Plain letters can reach an ended pane only as committed text: route them to the reconnect bar,
            // unless key_down already handled this keystroke.
            if !std::mem::take(&mut self.bar_key_taken) {
                let t = text.trim();
                if t.chars().count() == 1 {
                    let lower = t.to_ascii_lowercase();
                    self.bar_press_key(&lower, lower != t, false, cx);
                }
            }
            cx.notify();
            return;
        }
        if text.is_empty()
            || self.pending_paste.is_some()
            || self.upload_asks()
            || self.link_card.is_some()
            || self.link_focus.is_some()
            || self.copy_mode_holds(cx)
        {
            cx.notify();
            return;
        }
        // Committed text from the keyboard / IME / dictation. Newlines become CR like a typed Enter.
        let bytes = text.replace("\r\n", "\r").replace('\n', "\r").into_bytes();
        self.session.scroll_to_bottom();
        self.session.selection_clear();
        self.typed(bytes, cx);
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _range: Option<std::ops::Range<usize>>,
        new_text: &str,
        _new_selected_range: Option<std::ops::Range<usize>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Composing is typing, too.
        if crate::held_key::rests(cx) {
            return;
        }
        self.left_at = None;
        self.marked = (!new_text.is_empty()).then(|| new_text.to_string());
        self.session.follow_cursor();
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        _range_utf16: std::ops::Range<usize>,
        element_bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        // Where the IME candidate window should appear: just at the cursor cell.
        let (col, row) = self.last_cursor.unwrap_or((0, 0));
        let (cw, lh) = self.cell;
        Some(Bounds::new(
            point(
                element_bounds.origin.x + self.pad.0 + cw * f32::from(col),
                element_bounds.origin.y + self.pad.1 + lh * f32::from(row),
            ),
            gsize(cw, lh),
        ))
    }

    fn character_index_for_point(
        &mut self,
        _point: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }

    fn accepts_text_input(&self, _window: &mut Window, _cx: &mut Context<Self>) -> bool {
        // In copy mode letters are commands: an input method would hold them back.
        !self.exited && !self.session.copy_mode()
    }
}

/// Clips styled runs to the byte range `start..end` of the line.
fn runs_for(runs: &[TextRun], start: usize, end: usize) -> Vec<TextRun> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    for r in runs {
        let (a, b) = (pos, pos + r.len);
        pos = b;
        let (s, e) = (a.max(start), b.min(end));
        if s < e {
            let mut clipped = r.clone();
            clipped.len = e - s;
            out.push(clipped);
        }
    }
    out
}

/// Paints one line on the cell grid. ASCII lines are shaped once with every glyph forced to one cell (fast path);
/// lines with wide characters are split so each wide glyph is centred in its two cells and never squeezes its neighbours.
#[allow(clippy::too_many_arguments)]
fn paint_text(
    text: &str,
    runs: &[TextRun],
    x0: Pixels,
    y: Pixels,
    cell_w: Pixels,
    line_h: Pixels,
    font_size: Pixels,
    window: &mut Window,
    cx: &mut App,
) {
    let paint = |start: usize,
                 end: usize,
                 col: usize,
                 force: Option<Pixels>,
                 center_cells: usize,
                 window: &mut Window,
                 cx: &mut App| {
        if start >= end {
            return;
        }
        let shaped = window.text_system().shape_line(
            SharedString::from(text[start..end].to_string()),
            font_size,
            &runs_for(runs, start, end),
            force,
        );
        let mut x = x0 + cell_w * col as f32;
        if center_cells > 0 {
            let slot = cell_w * center_cells as f32;
            if shaped.width < slot {
                // Centred, but still on a device pixel (issue #277).
                let scale = window.scale_factor();
                x = px(snap(f32::from(x + (slot - shaped.width) / 2.0), scale));
            }
        }
        let _ = shaped.paint(point(x, y), line_h, TextAlign::Left, None, window, cx);
    };
    if text.is_ascii() {
        paint(0, text.len(), 0, Some(cell_w), 0, window, cx);
        return;
    }
    let (mut col, mut seg_start, mut seg_col) = (0usize, 0usize, 0usize);
    let mut chars = text.char_indices().peekable();
    while let Some((i, ch)) = chars.next() {
        match UnicodeWidthChar::width(ch).unwrap_or(1) {
            0 => {}
            2 => {
                paint(seg_start, i, seg_col, Some(cell_w), 0, window, cx);
                // Keep combining marks / variation selectors with their base glyph.
                let mut end = i + ch.len_utf8();
                while let Some(&(j, next)) = chars.peek() {
                    if UnicodeWidthChar::width(next) == Some(0) {
                        end = j + next.len_utf8();
                        chars.next();
                    } else {
                        break;
                    }
                }
                paint(i, end, col, None, 2, window, cx);
                col += 2;
                seg_start = end;
                seg_col = col;
            }
            _ => col += 1,
        }
    }
    paint(seg_start, text.len(), seg_col, Some(cell_w), 0, window, cx);
}

/// Side of a strip pane button (APP_REVIEW_R1 #5: 20–24 px targets).
const PANE_BUTTON: f32 = 20.0;

/// A strip note's text size and line height: two lines of it fit the strip's height (BUG-087), so a note that wraps never
/// makes the strip, or the terminal under it, change size.
const NOTE_TEXT: f32 = crate::strip_fit::NOTE_TEXT;
const NOTE_LINES: usize = 2;
const NOTE_LINE: f32 = size::IDENTITY_STRIP / NOTE_LINES as f32;

/// How much faster than a note's text the strip's engine detail shrinks (flex-shrink weight): it is gone before the
/// note loses a character (BUG-084).
const STRIP_DETAIL_SHRINK: f32 = 1000.0;
/// The session's name in a split: after the engine detail, long before a note.
const STRIP_NAME_SHRINK: f32 = 100.0;
/// Once the host text is cut (B45): the shell or host shrinks well before an ADMIN shell's account (weight 1) and
/// after the engine detail.
const STRIP_HOST_SHRINK: f32 = 30.0;

/// The host text, or the account an ADMIN shell runs as, on the identity strip: whole (`shrink` = `None`), or cut with
/// an ellipsis, giving way in proportion to `shrink` (B45).
fn strip_text(
    id: &'static str,
    text: String,
    shrink: Option<f32>,
    focused: bool,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .debug_selector(move || id.into())
        .whitespace_nowrap()
        .font_family(theme::MONO_FONT)
        .text_color(c(if focused {
            color::TEXT
        } else {
            color::TEXT_TERTIARY
        }))
        .map(|d| match shrink {
            None => d.flex_none(),
            Some(s) => {
                let mut d = d.min_w_0().overflow_hidden().text_ellipsis();
                d.style().flex_shrink = Some(s);
                d
            }
        })
        // Each part for itself: together they would be copied as one line for each.
        .child(crate::select_text::select_text(id, 0, text))
}

/// "as {user}" after an ADMIN shell's text on its strip, with the separator.
pub(crate) fn admin_account(user: &str) -> String {
    format!(
        "  ·  {}",
        myxterm_l10n::tr!(ctx = "identity strip", "as {user}", user = user)
    )
}

/// The strip's legacy-algorithm plate and its tooltip (#346 M5.6): shown whenever the session allows legacy
/// algorithms, or the built-in engine reports one in use. "LEGACY IN USE" when the built-in engine negotiated one,
/// "LEGACY ALLOWED" otherwise (system OpenSSH doesn't tell which were negotiated).
fn legacy_mark(
    allowed: &myxterm_sessions::SshLegacy,
    used: Option<&[String]>,
    builtin: bool,
) -> Option<(&'static str, String)> {
    let used = used.unwrap_or_default();
    let names = crate::connect::legacy_algorithms(allowed)
        .allowed()
        .join(", ");
    if !used.is_empty() {
        return Some((
            "LEGACY IN USE", // l10n: not-ui a plate: English in every language
            myxterm_l10n::tr!(
                safety,
                "Weaker, legacy algorithms are in use on this connection: {names}. Allowed for this session in Edit session > Advanced SSH.",
                names = used.join(", ")
            ),
        ));
    }
    if allowed.is_off() {
        return None;
    }
    Some((
        "LEGACY ALLOWED", // l10n: not-ui a plate: English in every language
        if builtin {
            myxterm_l10n::tr!(
                safety,
                "Legacy algorithms allowed for this session: {names}. None was needed on this connection so far.",
                names = names
            )
        } else {
            myxterm_l10n::tr!(
                safety,
                "Legacy algorithms allowed for this session: {names}. System OpenSSH doesn't report which ones it negotiated.",
                names = names
            )
        },
    ))
}

/// What the identity strip leads with, and its band (PREMIUM_R3 T1, T3).
#[derive(Debug, PartialEq)]
pub(crate) struct StripSpec {
    /// The environment plate, filled, first on the strip (remote panes of a classified session).
    pub env: Option<String>,
    pub band: StripBand,
}

#[derive(Debug, PartialEq)]
pub(crate) enum StripBand {
    /// The environment's band (colour and pattern, `workspace::band`).
    Env,
    Plain(u32),
}

pub(crate) fn strip_spec(identity: &Identity, environment: Option<&str>) -> StripSpec {
    let classified = environment.filter(|e| crate::workspace::env_style(Some(e)).is_some());
    match identity {
        // A local shell is never PROD: quiet band (R3 T3), no environment plate.
        Identity::Local { .. } => StripBand::Plain(color::BORDER).into_spec(None),
        // Telnet is unencrypted first; a classified Telnet session still shows its environment plate.
        Identity::Telnet { .. } | Identity::Rlogin(_) => StripSpec {
            env: classified.map(str::to_string),
            band: if classified.is_some() {
                StripBand::Env
            } else {
                StripBand::Plain(color::WARN)
            },
        },
        _ => match classified {
            Some(e) => StripBand::Env.into_spec(Some(e.to_string())),
            None => StripBand::Plain(color::SEPARATOR_STRONG).into_spec(None),
        },
    }
}

/// The same rule for a remote pane that isn't a terminal (an RDP tab): `(environment plate, plain band colour)`;
/// a `None` band colour means the environment's own band.
pub(crate) fn strip_spec_remote(environment: Option<&str>) -> (Option<String>, Option<u32>) {
    let classified = environment.filter(|e| crate::workspace::env_style(Some(e)).is_some());
    match classified {
        Some(e) => (Some(e.to_string()), None),
        None => (None, Some(color::SEPARATOR_STRONG)),
    }
}

impl StripBand {
    fn into_spec(self, env: Option<String>) -> StripSpec {
        StripSpec { env, band: self }
    }
}

/// The text without spaces, quotes or angle brackets under display column `col` of a terminal line.
fn word_at(text: &str, col: usize) -> Option<&str> {
    // Display column → byte offset (wide characters take two columns).
    let mut c = 0usize;
    let mut at = None;
    for (i, ch) in text.char_indices() {
        let w = UnicodeWidthChar::width(ch).unwrap_or(0);
        if col >= c && col < c + w.max(1) {
            at = Some(i);
            break;
        }
        c += w;
    }
    let at = at?;
    let is_sep = |ch: char| ch.is_whitespace() || matches!(ch, '"' | '\'' | '<' | '>' | '`' | '|');
    if text[at..].starts_with(is_sep) {
        return None;
    }
    let start = text[..at].rfind(is_sep).map_or(0, |i| {
        i + text[i..].chars().next().map_or(1, char::len_utf8)
    });
    let end = text[at..].find(is_sep).map_or(text.len(), |i| at + i);
    text.get(start..end)
}

/// The web address under display column `col` of a terminal line, if any: `http://` or `https://` only (never
/// `file:`, `javascript:` or custom schemes), surrounding brackets, quotes and trailing punctuation trimmed, no
/// control characters, at most 2048 characters (TERM-107).
fn url_at(text: &str, col: usize) -> Option<String> {
    let mut word = word_at(text, col)?;
    word = word.trim_start_matches(['(', '[', '{']);
    // Trailing punctuation, and a closing bracket that has no opening one inside the address.
    loop {
        let trimmed = word.trim_end_matches(['.', ',', ';', ':', '!', '?']);
        let unbalanced = |open: char, close: char| {
            trimmed.ends_with(close)
                && trimmed.matches(open).count() < trimmed.matches(close).count()
        };
        let next = if unbalanced('(', ')') || unbalanced('[', ']') || unbalanced('{', '}') {
            &trimmed[..trimmed.len() - 1]
        } else {
            trimmed
        };
        if next.len() == word.len() {
            break;
        }
        word = next;
    }
    let lower = word.to_ascii_lowercase();
    let scheme_ok = lower.starts_with("https://") || lower.starts_with("http://");
    let rest = word.split_once("://").map_or("", |(_, r)| r);
    if !scheme_ok || rest.is_empty() || word.len() > 2048 || word.chars().any(char::is_control) {
        return None;
    }
    Some(word.to_string())
}

/// The host address under display column `col`, as Quick connect takes it (TERM-107): an IPv4 or IPv6 address, with a
/// port if there is one, or `name.domain:port`. Never a user name, and never an address that means another machine
/// here than there (loopback, any, broadcast, link-local IPv6). It only fills in a field: the caller connects nothing.
fn host_at(text: &str, col: usize) -> Option<String> {
    use std::net::{Ipv4Addr, Ipv6Addr};
    let word = word_at(text, col)?;
    // `src=10.0.0.1,dst=10.0.0.2`: the part that was clicked is not known by column here, so only one address may be
    // in the word.
    let is_part = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':' | '[' | ']');
    let mut found = word.split(|c| !is_part(c)).filter_map(|part| {
        let part = part.trim_matches(['.', '-']).trim_end_matches(':');
        let ok4 = |a: &Ipv4Addr| {
            !(a.is_loopback() || a.is_broadcast() || a.is_multicast() || a.octets()[0] == 0)
                && a.octets()[0] != 255
        };
        let ok6 = |a: &Ipv6Addr| {
            !(a.is_loopback()
                || a.is_unspecified()
                || a.is_multicast()
                || a.is_unicast_link_local())
        };
        let port = |p: &str| p.parse::<u16>().ok().filter(|p| *p > 0);
        if let Some(rest) = part.strip_prefix('[') {
            let (a, after) = rest.split_once(']')?;
            let a = a.parse().ok().filter(ok6)?;
            return match after.strip_prefix(':') {
                Some(p) => Some(format!("[{a}]:{}", port(p)?)),
                None => after.is_empty().then(|| a.to_string()),
            };
        }
        let part = part.trim_end_matches(']');
        if let Ok(a) = part.parse::<Ipv6Addr>() {
            return ok6(&a).then(|| a.to_string());
        }
        let (host, p) = match part.split_once(':') {
            Some((h, p)) => (h, Some(port(p)?)),
            None => (part, None),
        };
        if let Ok(a) = host.parse::<Ipv4Addr>() {
            return ok4(&a).then(|| p.map_or(a.to_string(), |p| format!("{a}:{p}")));
        }
        // A name needs its port: `backup.log` looks like one too. Its last label is never a number (`1.2.3:4`).
        let label = |l: &str| {
            !l.is_empty()
                && l.len() <= 63
                && !l.starts_with('-')
                && !l.ends_with('-')
                && !l.contains(['[', ']'])
        };
        let last = host.rsplit_once('.')?.1;
        (host.len() <= 253
            && host.split('.').all(label)
            && last.len() >= 2
            && last.chars().all(|c| c.is_ascii_alphabetic()))
        .then(|| p.map(|p| format!("{host}:{p}")))
        .flatten()
    });
    let one = found.next()?;
    found.next().is_none().then_some(one)
}

/// Whether a remote program's clipboard write (OSC 52) may reach the OS clipboard: only when it arrived within 3 s
/// after your own typing in that pane (not before it), and at most 1 MB.
fn osc52_allowed(
    typed_at: Option<std::time::Instant>,
    requested_at: std::time::Instant,
    len: usize,
) -> bool {
    typed_at
        .and_then(|t| requested_at.checked_duration_since(t))
        .is_some_and(|d| d <= std::time::Duration::from_secs(3))
        && len <= 1 << 20
}

/// A session's notice inbox and the callback that fills it from the session's I/O thread.
fn notice_inbox() -> (
    std::sync::Arc<NoticeInbox>,
    impl Fn(Notice) + Send + Sync + 'static,
) {
    let inbox = std::sync::Arc::new(NoticeInbox::default());
    let post = inbox.clone();
    (inbox, move |n| post.post(n))
}

/// Starts `cmd` on a PTY.
///
/// A test gets the real program only after `allow_parking()`: the PTY's reader thread wakes the view's task as soon as the
/// program says something, and GPUI's scheduler fails a test without it for activity on another thread, so whether such a
/// test passed hung on how fast the shell started. Without it the pane is the same over a stream that stays silent.
fn start_program(
    cmd: &Command,
    size: Size,
    prelude: &[u8],
    notify: impl Fn(Notice) + Send + Sync + 'static,
    cx: &App,
) -> std::io::Result<Session> {
    #[cfg(test)]
    if !crate::edition::STORE && !scrollbar_tests::real_threads(cx) {
        let (silent, _, _) = scrollbar_tests::test_stream();
        return Session::spawn_stream_seeded(silent, size, prelude, notify);
    }
    let _ = cx;
    Session::spawn_seeded(cmd, size, prelude, notify)
}

/// The pane title after the program set `reported` (empty or blank = back to the default): `None` when that is the
/// title the pane already has.
fn next_title(current: &str, reported: String, default: impl FnOnce() -> String) -> Option<String> {
    let title = if reported.trim().is_empty() {
        default()
    } else {
        reported
    };
    (title != current).then_some(title)
}

/// The file a save writes and its format: the chosen name's extension says it, else the one of `asked` is added. When
/// it had to be added and a file with that new name exists, a number is added instead of replacing it: the save dialog
/// only confirmed replacing the name it showed.
fn saved_name(
    chosen: std::path::PathBuf,
    asked: myxterm_terminal::export::Format,
) -> (std::path::PathBuf, myxterm_terminal::export::Format) {
    let named = chosen
        .extension()
        .and_then(|e| e.to_str())
        .and_then(myxterm_terminal::export::Format::of_extension);
    if let Some(format) = named {
        return (chosen, format);
    }
    let ext = asked.extensions()[0];
    let base = chosen
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "output".into());
    let mut p = chosen.with_file_name(format!("{base}.{ext}"));
    let mut n = 1;
    while std::fs::symlink_metadata(&p).is_ok() && n < 1000 {
        p = chosen.with_file_name(format!("{base}-{n}.{ext}"));
        n += 1;
    }
    (p, asked)
}

#[cfg(all(test, target_os = "macos"))]
impl TerminalView {
    /// A pane without a connection as it is once signed in to a host whose key was known.
    pub(crate) fn signed_in_for_picture(&mut self) {
        self.trust_for_test = Some(crate::strip_trust::Trust::Verified);
    }
}

#[cfg(test)]
mod tests {
    /// TERM-126: a pane's zoom is an offset from the Settings size, kept so base + zoom stays within 8–32; reset is 0.
    #[test]
    fn pane_zoom_is_an_offset_from_the_settings_size_within_range() {
        use super::zoomed;
        assert_eq!(zoomed(13.0, 0.0, 1.0), 1.0);
        assert_eq!(zoomed(13.0, 2.0, -1.0), 1.0);
        assert_eq!(zoomed(13.0, 5.0, 0.0), 0.0, "reset goes back to the base");
        assert_eq!(zoomed(31.0, 0.0, 1.0), 1.0);
        assert_eq!(zoomed(32.0, 0.0, 1.0), 0.0, "never past 32");
        assert_eq!(zoomed(8.0, 0.0, -1.0), 0.0, "never under 8");
        // A larger base later (Settings) keeps the pane's offset; the sum is clamped when drawn.
        assert_eq!(crate::theme::TerminalLook::clamp_size(30.0 + 4.0), 32.0);
    }

    /// Issue #277: the cell width lands on whole device pixels at 100, 125, 150 and 200 % (JetBrains Mono 13 px
    /// advances 7.8 px: 8 device px at 100 %, 10 at 125 %, 12 at 150 %), so every column starts on a pixel.
    #[test]
    fn cell_width_is_whole_device_pixels_at_every_scale() {
        use super::cell_width;
        assert_eq!(cell_width(7.8, 1.0), 8.0);
        assert_eq!(cell_width(7.8, 1.25), 8.0, "9.75 device px -> 10");
        assert_eq!(cell_width(7.8, 1.5), 8.0, "11.7 device px -> 12");
        assert_eq!(cell_width(7.2, 1.0), 7.0);
        assert_eq!(cell_width(7.2, 1.25) * 1.25, 9.0);
        assert_eq!(cell_width(7.2, 1.5) * 1.5, 11.0);
        assert_eq!(cell_width(0.3, 1.0), 1.0, "never zero");
        assert_eq!(cell_width(f32::NAN, 1.0), 8.0);
        assert_eq!(cell_width(7.8, 0.0), 8.0, "a zero scale counts as 100 %");
        for scale in [1.0f32, 1.25, 1.5, 1.75, 2.0] {
            for tenth in 40..=200 {
                let advance = tenth as f32 / 10.0;
                let w = cell_width(advance, scale);
                // Column 200 still starts on a device pixel: no drift across a wide grid.
                let edge = w * 200.0 * scale;
                assert!(
                    (edge - edge.round()).abs() < 1e-2,
                    "{advance} at {scale}: {w}"
                );
                assert!(
                    (w - advance).abs() <= 0.5 / scale + 1e-4,
                    "{advance} at {scale}: {w}"
                );
            }
        }
    }

    /// Issue #347 (design review required test 7): with an interface size the window's scale factor is the product
    /// S x U (display scale times interface size), which takes values no display has (1.1, 1.375, 2.75, up to 4).
    /// Every column edge and the grid origin still land on a whole device pixel, and a cell is at least one.
    #[test]
    fn the_grid_stays_on_device_pixels_at_interface_sizes() {
        use super::{aligned_pad, cell_width, padding};
        let mut products = vec![0.8f32, 0.9, 1.1, 1.375, 1.875, 2.75];
        for s in [1.0f32, 1.25, 1.5, 1.75, 2.0] {
            for u in myxterm_ui_scale::STEPS {
                products.push(s * f32::from(u) / 100.0);
            }
        }
        for scale in products {
            for tenth in 40..=200 {
                let advance = tenth as f32 / 10.0;
                let w = cell_width(advance, scale);
                assert!(w * scale >= 1.0 - 1e-4, "{advance} at {scale}");
                for col in [1.0f32, 80.0, 200.0, 400.0] {
                    let edge = w * col * scale;
                    assert!(
                        (edge - edge.round()).abs() < 2e-2,
                        "column {col}, {advance} at {scale}: {w}"
                    );
                }
            }
            let (pad_x, pad_y) = padding(scale);
            for quarter in (0..4000).step_by(3) {
                let origin = quarter as f32 / 4.0;
                for pad in [pad_x, pad_y] {
                    let aligned = aligned_pad(origin, pad, scale);
                    let edge = (origin + aligned) * scale;
                    assert!(
                        (edge - edge.round()).abs() < 1e-2,
                        "{origin} at {scale}: {aligned}"
                    );
                    assert!(aligned >= pad - 1e-4, "{origin} at {scale}");
                }
            }
        }
    }

    /// Issue #277: the grid's first cell starts on a device pixel wherever the layout put the pane (whole logical px
    /// fall between device pixels at 125 % and 150 %), with at least the plain padding and less than a pixel more.
    #[test]
    fn the_grid_origin_is_on_a_device_pixel_at_every_scale() {
        use super::{aligned_pad, padding};
        assert_eq!(aligned_pad(0.0, 8.0, 1.0), 8.0);
        assert_eq!(aligned_pad(101.0, 8.0, 1.0), 8.0);
        // 101 + 8 = 109 logical = 136.25 device px at 125 %: the grid starts at 137 (109.6 logical).
        assert!((aligned_pad(101.0, 8.0, 1.25) - 8.6).abs() < 1e-4);
        for scale in [1.0f32, 1.25, 1.5, 1.75, 2.0] {
            let (pad_x, pad_y) = padding(scale);
            for quarter in 0..4000 {
                let origin = quarter as f32 / 4.0;
                for pad in [pad_x, pad_y] {
                    let aligned = aligned_pad(origin, pad, scale);
                    let edge = (origin + aligned) * scale;
                    assert!(
                        (edge - edge.round()).abs() < 1e-2,
                        "{origin} at {scale}: {aligned}"
                    );
                    assert!(aligned >= pad - 1e-4, "{origin} at {scale}: {aligned}");
                    assert!(
                        aligned < pad + 1.0 / scale + 1e-4,
                        "{origin} at {scale}: {aligned}"
                    );
                }
            }
        }
    }

    /// Issue #278: a mouse notch is one zoom step on every platform; high-resolution wheels and trackpads add up
    /// to one; a turn back starts over; garbage from the platform does nothing.
    #[test]
    fn wheel_zoom_steps_add_up_to_one_per_notch() {
        use super::{ZOOM_PX_PER_STEP, take_zoom_steps, wheel_zoom_steps};
        use gpui::{ScrollDelta, point, px};
        let lines = |y: f32| ScrollDelta::Lines(point(0.0, y));
        // Windows and Linux: one notch is 3 lines, one step, never more.
        let notch = Some(3.0);
        assert_eq!(wheel_zoom_steps(&lines(3.0), notch), 1.0);
        assert_eq!(wheel_zoom_steps(&lines(-3.0), notch), -1.0);
        assert_eq!(
            wheel_zoom_steps(&lines(9.0), notch),
            1.0,
            "a page-scroll notch"
        );
        assert_eq!(wheel_zoom_steps(&lines(f32::NAN), notch), 0.0);
        assert_eq!(
            wheel_zoom_steps(&ScrollDelta::Lines(point(3.0, 0.0)), notch),
            0.0
        );
        // macOS: AppKit's accelerated line deltas, a tenth of a line or several, are one step per event.
        assert_eq!(wheel_zoom_steps(&lines(0.1), None), 1.0);
        assert_eq!(wheel_zoom_steps(&lines(-4.5), None), -1.0);
        assert_eq!(wheel_zoom_steps(&lines(0.0), None), 0.0);
        assert_eq!(wheel_zoom_steps(&lines(f32::NAN), None), 0.0);
        let pixels = |y: f32| ScrollDelta::Pixels(point(px(0.0), px(y)));
        assert_eq!(wheel_zoom_steps(&pixels(ZOOM_PX_PER_STEP), None), 1.0);
        assert_eq!(wheel_zoom_steps(&pixels(ZOOM_PX_PER_STEP), notch), 1.0);

        let mut acc = 0.0;
        assert_eq!(take_zoom_steps(&mut acc, 1.0), 1.0);
        assert_eq!(acc, 0.0);
        // A high-resolution wheel: three thirds of a notch are one step.
        let third = wheel_zoom_steps(&lines(1.0), notch);
        assert_eq!(take_zoom_steps(&mut acc, third), 0.0);
        assert_eq!(take_zoom_steps(&mut acc, third), 0.0);
        assert_eq!(take_zoom_steps(&mut acc, third), 1.0);
        assert_eq!(acc, 0.0);
        // A trackpad: small pixel deltas add up.
        let mut taken = 0.0;
        for _ in 0..12 {
            taken += take_zoom_steps(&mut acc, wheel_zoom_steps(&pixels(8.0), None));
        }
        assert_eq!(taken, 2.0, "96 px is two steps");
        // Half a notch up, then a notch down: one step down, not zero.
        let mut acc = 0.0;
        assert_eq!(take_zoom_steps(&mut acc, 0.5), 0.0);
        assert_eq!(take_zoom_steps(&mut acc, -1.0), -1.0);
        assert_eq!(take_zoom_steps(&mut acc, 0.0), 0.0);
    }

    /// The row height covers the face's ascent + descent (a chosen font may be taller than 1.2 lines) and lands on
    /// device pixels at 100, 125, 150 and 200 %.
    #[test]
    fn row_height_fits_the_face_and_is_pixel_aligned() {
        use super::line_height;
        assert_eq!(line_height(13.0, 15.0, 1.0), 16.0, "1.2 lines");
        assert_eq!(line_height(13.0, 17.3, 1.0), 18.0, "a taller face");
        assert_eq!(line_height(13.0, f32::NAN, 1.0), 16.0);
        for scale in [1.0f32, 1.25, 1.5, 2.0] {
            for size in 8..=32 {
                let h = line_height(size as f32, size as f32 * 1.3, scale);
                let device = h * scale;
                assert!(
                    (device - device.round()).abs() < 1e-3,
                    "{size} at {scale}: {h}"
                );
                assert!(
                    h + 0.5 / scale >= (size as f32 * 1.3).ceil(),
                    "{size} at {scale}: {h}"
                );
            }
        }
    }

    #[test]
    fn web_addresses_under_the_pointer_are_found_and_nothing_else_opens() {
        use super::url_at;
        let line =
            "see https://myxterm.org/news/rdp-in-a-tab. and (http://example.test/a_(b)) done";
        assert_eq!(
            url_at(line, 6).as_deref(),
            Some("https://myxterm.org/news/rdp-in-a-tab")
        );
        assert_eq!(
            url_at(line, 50).as_deref(),
            Some("http://example.test/a_(b)")
        );
        assert_eq!(url_at(line, 1), None, "plain word");
        for bad in [
            "javascript:alert(1)",
            "file:///etc/passwd",
            "ssh://host",
            "https://",
            "ftp://x.test",
        ] {
            assert_eq!(url_at(bad, 2), None, "{bad}");
        }
        // Wide characters before the address shift columns by two each.
        let wide = "日本 https://a.test/x";
        assert_eq!(url_at(wide, 6).as_deref(), Some("https://a.test/x"));
        assert_eq!(
            url_at("<https://a.test/q?x=1&y=2>", 3).as_deref(),
            Some("https://a.test/q?x=1&y=2")
        );
    }

    /// TERM-107: what a Cmd/Ctrl-click may put into the connection box.
    #[test]
    fn host_addresses_under_the_pointer() {
        use super::host_at;
        for (text, want) in [
            ("inet 192.0.2.7/24 brd", Some("192.0.2.7")),
            ("from 192.0.2.7:2222,", Some("192.0.2.7:2222")),
            ("to   (192.0.2.7).", Some("192.0.2.7")),
            ("at   dst=192.0.2.7;", Some("192.0.2.7")),
            ("at   root@192.0.2.7:", Some("192.0.2.7")),
            ("via  sw1.lab.example:2022", Some("sw1.lab.example:2022")),
            ("inet6 2001:db8::7/64", Some("2001:db8::7")),
            ("at   [2001:db8::7]:22", Some("[2001:db8::7]:22")),
            // The other machine's own, or no machine's.
            ("inet 127.0.0.1/8", None),
            ("mask 255.255.255.0", None),
            ("at   0.0.0.0:22", None),
            ("inet6 ::1/128", None),
            ("inet6 fe80::1/64", None),
            // Not addresses.
            ("at   06:43:58", None),
            ("mac  52:54:00:12:34:56", None),
            ("see  backup.log", None),
            ("see  main.rs:1023", Some("main.rs:1023")),
            ("ver  1.2.3:4", None),
            ("at   192.0.2.7:99999", None),
            ("at   192.0.2.7:0", None),
            ("at   -oProxy.example:22", Some("oProxy.example:22")),
            ("a=192.0.2.7,b=192.0.2.8", None),
        ] {
            assert_eq!(host_at(text, 7).as_deref(), want, "{text}");
            // Whatever is found is what Quick connect takes, and nothing more than a host and a port.
            if let Some(w) = want {
                let t = crate::connect::parse(w).expect(w);
                assert!(t.user.is_none() && t.jump.is_none(), "{w}");
            }
        }
        assert_eq!(host_at("inet 192.0.2.7", 4), None, "on the space");
        assert_eq!(host_at("", 0), None);
    }

    #[test]
    fn remote_clipboard_writes_need_recent_typing_and_a_size_cap() {
        use super::osc52_allowed;
        use std::time::{Duration, Instant};
        let typed = Instant::now();
        let after = |ms| typed + Duration::from_millis(ms);
        assert!(
            osc52_allowed(Some(typed), after(200), 10),
            "a yank right after a keystroke"
        );
        assert!(
            !osc52_allowed(None, after(200), 10),
            "nothing typed in this pane"
        );
        assert!(
            !osc52_allowed(Some(typed), after(30_000), 10),
            "a program writing on its own"
        );
        assert!(
            !osc52_allowed(Some(after(200)), typed, 10),
            "a request that was waiting before you typed"
        );
        assert!(
            !osc52_allowed(Some(typed), after(200), (1 << 20) + 1),
            "over 1 MB"
        );
    }

    /// Listeners (the window chrome) hear about a title only when it changed.
    #[test]
    fn a_repeated_title_is_not_a_change() {
        use super::next_title;
        let default = || "local shell".to_string();
        assert_eq!(
            next_title("local shell", "vim notes".into(), default).as_deref(),
            Some("vim notes")
        );
        assert_eq!(next_title("vim notes", "vim notes".into(), default), None);
        assert_eq!(
            next_title("vim notes", "  ".into(), default).as_deref(),
            Some("local shell"),
            "a blank title is the default one"
        );
        assert_eq!(next_title("local shell", String::new(), default), None);
    }

    /// Discussion #90 (TERM-124): the selection is copied on release only with the setting on, and only when a
    /// mouse selection was in progress.
    #[test]
    fn copy_on_select_copies_only_when_turned_on_and_selecting() {
        assert!(copy_on_release(true, true));
        assert!(!copy_on_release(true, false), "off by default: ⌘C copies");
        assert!(
            !copy_on_release(false, true),
            "a button release with no selection in progress"
        );
    }

    /// UI_SPEC §5: a mouse button pastes only when Settings gives it that job, and never in a PROD pane.
    /// TERM-102: reports go to the program only when it asked for the mouse, the view is live and nothing of the
    /// pane's own waits for the user.
    #[test]
    fn mouse_reports_need_tracking_a_live_view_and_no_card() {
        let on = MouseMode {
            tracking: mouse::Tracking::Drag,
            ..MouseMode::default()
        };
        assert!(mouse_to_program(&on, false));
        assert!(
            !mouse_to_program(&on, true),
            "a card or the link focus is up"
        );
        assert!(
            !mouse_to_program(&MouseMode::default(), false),
            "no tracking"
        );
        let back = MouseMode {
            display_offset: 3,
            ..on
        };
        assert!(!mouse_to_program(&back, false), "scrolled back");
        let mods = Modifiers {
            alt: true,
            control: true,
            platform: true,
            ..Modifiers::none()
        };
        assert_eq!(
            mouse_mods(&mods),
            mouse::Mods {
                shift: false,
                meta: true,
                ctrl: true
            }
        );
    }

    #[test]
    fn mouse_paste_follows_the_setting_and_is_refused_in_prod() {
        use crate::app_settings::MousePaste::*;
        for prod in [false, true] {
            for right in [false, true] {
                for selected in [false, true] {
                    assert_eq!(click_paste(Off, right, prod, selected), ClickPaste::Ignore);
                }
            }
        }
        // A selection changes nothing for the paste-only choices.
        for selected in [false, true] {
            let click = |setting, right, prod| click_paste(setting, right, prod, selected);
            assert_eq!(click(RightClick, true, false), ClickPaste::Paste);
            assert_eq!(click(RightClick, false, false), ClickPaste::Ignore);
            assert_eq!(click(MiddleClick, false, false), ClickPaste::Paste);
            assert_eq!(click(MiddleClick, true, false), ClickPaste::Ignore);
            assert_eq!(click(Both, true, false), ClickPaste::Paste);
            assert_eq!(click(Both, false, false), ClickPaste::Paste);
            // PROD: the button that would paste says why it doesn't; the other stays silent.
            assert_eq!(click(RightClick, true, true), ClickPaste::RefusedProd);
            assert_eq!(click(Both, false, true), ClickPaste::RefusedProd);
            assert_eq!(click(RightClick, false, true), ClickPaste::Ignore);
        }
    }

    /// Issue #360 T3: an ADMIN pane's mouse paste follows the user's setting for every choice, exactly as a plain
    /// pane's; PROD (ADMIN or not) refuses wherever a button would paste.
    #[test]
    fn admin_mouse_paste_follows_the_setting() {
        use crate::admin::mouse_paste_refused;
        use crate::app_settings::MousePaste;
        for setting in MousePaste::ALL {
            for right in [false, true] {
                for selected in [false, true] {
                    let plain = click_paste(setting, right, false, selected);
                    let admin = click_paste(
                        setting,
                        right,
                        mouse_paste_refused(false, true, false),
                        selected,
                    );
                    assert_eq!(
                        admin, plain,
                        "{setting:?} right={right} selected={selected}"
                    );
                    let prod = click_paste(
                        setting,
                        right,
                        mouse_paste_refused(true, true, false),
                        selected,
                    );
                    if plain == ClickPaste::Paste {
                        assert_eq!(prod, ClickPaste::RefusedProd, "{setting:?}");
                    }
                }
            }
        }
    }

    /// Issue #360 M2: every mouse paste goes through `paste_text` with the clipboard read once (the text checked is
    /// the text shown and sent), and the refusal is decided by the one predicate.
    #[test]
    fn a_mouse_paste_reads_the_clipboard_once_and_takes_the_guarded_path() {
        let src = include_str!("terminal_view.rs");
        let code = src.split("#[cfg(test)]\nmod tests").next().expect("code");
        let body = code
            .split("fn mouse_paste(&mut self")
            .nth(1)
            .and_then(|b| b.split("\n    fn ").next())
            .expect("fn mouse_paste");
        assert_eq!(body.matches("read_from_clipboard").count(), 1);
        assert_eq!(body.matches("self.paste_from(").count(), 1);
        assert!(body.contains("let prod = self.link.prod();"));
        assert_eq!(
            body.matches("crate::admin::mouse_paste_refused(").count(),
            1
        );
        assert!(body.contains("right && right_paste_in_prod()"));
        assert!(
            !body.contains("self.session.paste("),
            "a paste around the guard"
        );
    }

    /// Issue #344 (Fable M7): "Right: copy or paste" copies a selection in every pane, PROD too; with none (an empty
    /// one counts as none: the caller passes `selected` only for text) it pastes, refused in PROD as before. The
    /// middle button does nothing with this choice.
    #[test]
    fn right_copy_paste_copies_a_selection_and_pastes_without_one() {
        use crate::app_settings::MousePaste::RightCopyPaste;
        for prod in [false, true] {
            assert_eq!(
                click_paste(RightCopyPaste, true, prod, true),
                ClickPaste::Copy,
                "prod {prod}"
            );
            for selected in [false, true] {
                assert_eq!(
                    click_paste(RightCopyPaste, false, prod, selected),
                    ClickPaste::Ignore
                );
            }
        }
        assert_eq!(
            click_paste(RightCopyPaste, true, false, false),
            ClickPaste::Paste
        );
        assert_eq!(
            click_paste(RightCopyPaste, true, true, false),
            ClickPaste::RefusedProd
        );
    }

    /// REG-126 (BUG-072): a pane that is already open follows its saved session into PROD and out of it, and every
    /// guard of the pane answers from that one current state: the paste card, right-click paste, and the reconnect
    /// bar's second press. Covers both ways a session becomes PROD: an edit of the session, and its custom label
    /// being marked production-like.
    #[test]
    fn an_open_pane_follows_its_session_into_and_out_of_prod() {
        use super::{ClickPaste, click_paste};
        use crate::app_settings::MousePaste::RightClick;
        use crate::reconnect::{Ask, Link, Press};
        use crate::workspace::Safety;
        use myxterm_sessions::Entry;
        use myxterm_sessions::env_labels::{self, EnvColour, EnvLabel, EnvLabels};

        // What the pane does with one line ending in Enter, a right click and a press of Reconnect, all read from
        // the pane's link, as `paste_text`, `send_paste`, `mouse_paste` and the bar do.
        fn guards(link: &mut Link) -> (bool, ClickPaste, Press) {
            link.dropped(Some("connection lost".into()));
            // Each look starts unarmed (Esc), so a second press is never mistaken for the first.
            let _ = link.key("escape");
            let asks =
                crate::paste_guard::check("systemctl restart nginx\n").needs_confirm(link.prod());
            let click = click_paste(RightClick, true, link.prod(), false);
            (asks, click, link.press(Ask::Reconnect))
        }
        // What the workspace does for every open pane when sessions or labels change (`rebind_open`).
        fn resync(bound: &mut Safety, link: &mut Link, entry: Option<&Entry>) -> bool {
            match bound.now(entry) {
                Some(next) => {
                    link.set_prod(next.prod);
                    *bound = next;
                    true
                }
                None => false,
            }
        }
        const OPEN: (bool, ClickPaste, Press) =
            (false, ClickPaste::Paste, Press::Run(Ask::Reconnect));
        const GUARDED: (bool, ClickPaste, Press) =
            (true, ClickPaste::RefusedProd, Press::Armed(Ask::Reconnect));

        let _labels = crate::workspace::labels_test_lock();
        let mut entry = Entry {
            id: "s-1".into(),
            name: "core-sw".into(),
            host: "core-sw.example".into(),
            environment: Some("lab".into()),
            ..Entry::default()
        };
        // The pane opens on a lab session.
        let mut bound = Safety::of(&entry);
        let mut link = Link::default();
        link.bind(Some(entry.id.clone()), bound.prod);
        assert_eq!(guards(&mut link), OPEN);
        assert!(
            !resync(&mut bound, &mut link, Some(&entry)),
            "nothing changed"
        );

        // The session is edited to PROD while the pane is open: every guard is on from the next action.
        entry.environment = Some("Production".into());
        assert!(resync(&mut bound, &mut link, Some(&entry)));
        assert_eq!(
            bound.env.as_deref(),
            Some("Production"),
            "the strip shows it"
        );
        assert_eq!(guards(&mut link), GUARDED);
        assert_eq!(
            link.key("enter"),
            Press::Ignored,
            "Enter is no choice on PROD"
        );
        assert_eq!(link.press(Ask::Reconnect), Press::Run(Ask::Reconnect));

        // Edited back: the pane stops guarding, and a press that was armed under the old rule is dropped.
        assert_eq!(link.press(Ask::Duplicate), Press::Armed(Ask::Duplicate));
        entry.environment = Some("lab".into());
        assert!(resync(&mut bound, &mut link, Some(&entry)));
        assert_eq!(link.armed(), None);
        assert_eq!(guards(&mut link), OPEN);

        // A custom label: not PROD until the label is marked production-like. The session itself didn't change.
        let name = "Zz Rebind Label";
        let label = |production_like| {
            EnvLabels::new(vec![EnvLabel {
                name: name.into(),
                colour: EnvColour::Orange,
                production_like,
            }])
            .expect("labels")
        };
        entry.environment = Some(name.into());
        env_labels::install(label(false));
        assert!(resync(&mut bound, &mut link, Some(&entry)));
        assert_eq!(guards(&mut link), OPEN);
        env_labels::install(label(true));
        assert!(resync(&mut bound, &mut link, Some(&entry)));
        assert_eq!(guards(&mut link), GUARDED);

        // The saved session can't be found (deleted, sessions unavailable): the pane keeps its guards...
        assert!(!resync(&mut bound, &mut link, None));
        assert_eq!(guards(&mut link), GUARDED);
        // ...and gets them if the label it carries becomes production-like only now.
        env_labels::install(label(false));
        assert!(resync(&mut bound, &mut link, Some(&entry)));
        assert_eq!(guards(&mut link), OPEN);
        env_labels::install(label(true));
        assert!(resync(&mut bound, &mut link, None));
        assert_eq!(guards(&mut link), GUARDED);
        // A missing record never removes a guard, even when the label is no longer production-like.
        env_labels::install(EnvLabels::default());
        assert!(!resync(&mut bound, &mut link, None));
        assert_eq!(guards(&mut link), GUARDED);
    }

    /// REG-126: the pane has one PROD state. Nothing in the pane decides PROD from its own copy of the environment
    /// (the right-click paste did, so it could disagree with the paste card), and `rebind_safety` is the one place
    /// that changes it after the pane opened.
    #[test]
    fn every_guard_of_the_pane_reads_the_link() {
        let src = include_str!("terminal_view.rs");
        let code = src.split("#[cfg(test)]\nmod tests").next().unwrap_or(src);
        assert_eq!(
            code.matches("is_prod_env").count(),
            0,
            "a guard decides PROD by itself instead of reading self.link.prod()"
        );
        let body = |name: &str| -> &str {
            let start = code
                .find(&format!("fn {name}("))
                .unwrap_or_else(|| panic!("fn {name}"));
            &code[start..start + code[start..].find("\n    }\n").expect("end")]
        };
        for guard in [
            "mouse_paste",
            "paste_from",
            "send_paste",
            "send_saved_password",
        ] {
            assert!(body(guard).contains("self.link.prod()"), "{guard}");
        }
        let rebind = body("rebind_safety");
        assert!(rebind.contains("self.link.set_prod(prod);"));
        assert!(rebind.contains("self.saved_password = None;"));
        assert_eq!(code.matches("self.link.set_prod(").count(), 1);
    }

    /// The mouse paste and the Paste action share one path, so the paste guard (TERM-009) covers both: the mouse
    /// handler never writes to the session itself.
    #[test]
    fn mouse_paste_goes_through_the_guarded_paste_path() {
        let src = include_str!("terminal_view.rs");
        let code = src.split("#[cfg(test)]\nmod tests").next().unwrap_or(src);
        let start = code.find("fn mouse_paste(").expect("mouse_paste");
        let body = &code[start..start + code[start..].find("\n    }\n").expect("end")];
        assert!(body.contains("self.paste_from("));
        assert!(!body.contains("self.session.paste(") && !body.contains("self.pasted("));
        assert!(!body.contains("self.session.write("));
        // PROD is refused before the clipboard is read.
        let refused = body
            .find("ClickPaste::RefusedProd =>")
            .expect("refusal arm");
        let read = body.find("read_from_clipboard").expect("clipboard read");
        assert!(refused < read);
        assert_eq!(body.matches("read_from_clipboard").count(), 1);
        // The right-click copy (issue #344) only writes the clipboard: it neither reads it nor sends anything.
        let copy = body.find("ClickPaste::Copy =>").expect("copy arm");
        assert!(copy < refused);
        let arm = &body[copy..refused];
        assert!(arm.contains("write_to_clipboard") && arm.contains("selection_clear()"));
        assert!(!arm.contains("paste_text") && !arm.contains("read_from_clipboard"));
    }

    /// The paint code draws palette and server colours with `lit`, never with the role resolver `c`
    /// (theme::literal_colours_ignore_roles explains the high-contrast bug this prevents).
    #[test]
    fn terminal_colours_never_go_through_the_role_resolver() {
        let src = include_str!("terminal_view.rs");
        let code = src.split("#[cfg(test)]\nmod tests").next().unwrap_or(src);
        for bad in ["c(palette.", "c(run.", "map(c)"] {
            let hits: Vec<usize> = code
                .lines()
                .enumerate()
                .filter(|(_, l)| l.contains(bad) && !l.contains(&format!("lit({})", &bad[2..])))
                .map(|(i, _)| i + 1)
                .collect();
            assert!(hits.is_empty(), "{bad} on lines {hits:?}: use theme::lit");
        }
    }

    use super::*;

    /// VAULT_R1 §5: Telnet and serial never send a saved password by themselves (no prompt matching). The only
    /// callers of `send_saved_password` are the action binding (a key press) and the strip button (a click); the
    /// output path (`handle`) never releases a credential.
    #[test]
    fn telnet_never_sends_the_saved_password_by_itself() {
        let src = include_str!("terminal_view.rs");
        let code = src.split("#[cfg(test)]\nmod tests").next().unwrap_or(src);
        let calls: Vec<&str> = code
            .match_indices("send_saved_password")
            .map(|(at, _)| {
                let line_start = code[..at].rfind('\n').map_or(0, |i| i + 1);
                let line_end = code[at..].find('\n').map_or(code.len(), |i| at + i);
                code[line_start..line_end].trim()
            })
            .collect();
        assert_eq!(
            calls,
            vec![
                "fn send_saved_password(",
                "this.send_saved_password(&SendSavedPassword, window, cx);",
                ".on_action(cx.listener(Self::send_saved_password))",
            ],
            "every use of send_saved_password"
        );
        assert_eq!(
            code.matches("release_to(").count(),
            1,
            "one release, in send_saved_password"
        );
        let handle = code
            .split("fn handle(")
            .nth(1)
            .and_then(|rest| rest.split("\n    fn ").next())
            .expect("the output handler");
        assert!(!handle.contains("saved_password") && !handle.contains("release"));
    }

    /// PR #50 live test: X11 notes are pane notes in a bar above the terminal, kept bounded and not repeated.
    #[test]
    fn pane_notes_are_bounded_and_not_repeated() {
        let note = |t: &str| Note {
            level: NoteLevel::Info,
            text: t.into(),
            action: None,
        };
        let mut v = Vec::new();
        push_note(&mut v, xquartz_note());
        push_note(&mut v, xquartz_note());
        assert_eq!(v.len(), 1, "the same note once");
        for i in 0..MAX_NOTES {
            push_note(&mut v, note(&format!("n{i}")));
        }
        assert_eq!(v.len(), MAX_NOTES);
        assert_eq!(v[0].text, "n0", "the oldest went first");
        assert_eq!(xquartz_note().action, Some(NoteAction::StartXQuartz));
        let ok = started_note(Ok(()));
        assert!(ok.action.is_none() && ok.text.contains("Reconnect"));
        let err = started_note(Err(std::io::Error::other("nope")));
        assert!(err.level == NoteLevel::Warn && err.text.contains("nope"));
    }

    /// The bar sits between the identity strip and the terminal: never inside the terminal's box (an overlay there
    /// covered the first lines, and its × didn't take clicks).
    #[test]
    fn notes_render_outside_the_terminal_box() {
        let src = include_str!("terminal_view.rs");
        let code = src.split("#[cfg(test)]\nmod tests").next().unwrap_or(src);
        let strip = code
            .find(".child(self.identity_strip(focused, window, cx))")
            .expect("strip");
        let bar = code.find(".when_some(self.notes_bar(cx)").expect("bar");
        let term = code.find(".id(\"terminal\")").expect("terminal");
        assert!(strip < bar && bar < term);
    }

    #[test]
    fn highlight_recolours_only_default_text_and_keeps_byte_ranges() {
        use myxterm_highlight::{Role, Span};
        let font = gpui::font("JetBrains Mono");
        let fg = c(0xDDDDDD);
        let server = c(0x00AAFF);
        let run = |len: usize, color| TextRun {
            len,
            font: font.clone(),
            color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        // "backup failed: ls-blue" = 14 default bytes + 8 server-coloured bytes.
        let runs = vec![run(14, fg), run(8, server)];
        let spans = [
            Span {
                start: 7,
                end: 13,
                role: Role::Error,
            },
            Span {
                start: 15,
                end: 20,
                role: Role::Success,
            },
        ];
        let red = c(0xFF0000);
        let out = apply_highlight(runs, &spans, fg, |_| red);
        let lens: Vec<usize> = out.iter().map(|r| r.len).collect();
        assert_eq!(lens, [7, 6, 1, 8], "split at the span, rest untouched");
        assert_eq!(
            lens.iter().sum::<usize>(),
            22,
            "byte ranges cover the text exactly"
        );
        assert_eq!(out[1].color, red);
        assert_eq!(
            out[3].color, server,
            "a colour the server chose always wins"
        );
        assert_eq!(out[0].color, fg);
    }

    #[test]
    fn remote_panes_lead_with_their_environment_and_local_stays_quiet() {
        let ssh = Identity::Ssh(crate::connect::SshTarget {
            host: "192.0.2.5".into(),
            ..Default::default()
        });
        let prod = strip_spec(&ssh, Some("prod"));
        assert_eq!(
            prod.env.as_deref(),
            Some("prod"),
            "a PROD pane must carry the PROD plate"
        );
        assert_eq!(prod.band, StripBand::Env);
        let plain = strip_spec(&ssh, None);
        assert_eq!(
            plain,
            StripBand::Plain(color::SEPARATOR_STRONG).into_spec(None)
        );
        let local = strip_spec(
            &Identity::Local {
                shell: "zsh".into(),
            },
            Some("prod"),
        );
        assert_eq!(
            local.env, None,
            "a local shell is never marked as a remote environment"
        );
        assert_eq!(local.band, StripBand::Plain(color::BORDER));
        let telnet = Identity::Telnet {
            host: "192.0.2.11".into(),
            port: 23,
            via: None,
        };
        assert_eq!(
            strip_spec(&telnet, None).band,
            StripBand::Plain(color::WARN)
        );
        assert_eq!(strip_spec(&telnet, Some("lab")).env.as_deref(), Some("lab"));
    }

    #[test]
    fn default_scheme_sits_on_the_terminal_plane() {
        assert_eq!(Palette::default().background, color::TERMINAL);
    }

    #[test]
    fn grid_fits_inside_the_padding() {
        // 8 px each side, 6 px top and bottom at 1x.
        assert_eq!(
            grid_dims(16.0 + 80.0 * 8.0, 12.0 + 24.0 * 16.0, 8.0, 16.0, 1.0),
            (80, 24)
        );
        // One pixel short of a column or row loses it.
        assert_eq!(
            grid_dims(15.0 + 80.0 * 8.0, 11.0 + 24.0 * 16.0, 8.0, 16.0, 1.0),
            (79, 23)
        );
        // Fractional advance (Menlo 13 px ≈ 7.83 px) still gives the expected count.
        assert_eq!(
            grid_dims(16.0 + 100.0 * 7.83, 12.0 + 30.0 * 16.0, 7.83, 16.0, 2.0),
            (100, 30)
        );
        // Never below the minimum, whatever the pane size.
        assert_eq!(grid_dims(0.0, 0.0, 8.0, 16.0, 1.0), (2, 1));
        assert_eq!(grid_dims(-5.0, 3.0, 0.0, 0.0, 1.0), (2, 1));
    }

    #[test]
    fn padding_and_rows_land_on_device_pixels_at_common_scales() {
        for scale in [1.0_f32, 1.25, 1.5, 1.75, 2.0, 3.0] {
            let (x, y) = padding(scale);
            for v in [x, y, snap(16.0, scale), snap(15.0, scale)] {
                let device = v * scale;
                assert!((device - device.round()).abs() < 1e-4, "{v} at {scale}");
            }
            // Snapping moves the padding by at most half a device pixel.
            let half = 0.5 / scale + 1e-4;
            assert!(
                (x - PAD_X).abs() <= half && (y - PAD_Y).abs() <= half,
                "{x},{y} at {scale}"
            );
            let (cols, rows) = grid_dims(1000.0, 700.0, 7.83, snap(16.0, scale), scale);
            assert!(cols >= 125 && rows >= 42, "{cols}x{rows} at {scale}");
        }
    }

    #[test]
    fn grid_size_has_no_overlay_input() {
        // The find bar is an absolutely positioned child of the pane: the only inputs to the grid are the pane's
        // bounds, the cell size and the scale. The same pane gives the same grid, bar or no bar.
        let pane = (900.0, 600.0);
        let without = grid_dims(pane.0, pane.1, 7.83, 16.0, 2.0);
        let with_bar = grid_dims(pane.0, pane.1, 7.83, 16.0, 2.0);
        assert_eq!(without, with_bar);
    }

    #[test]
    fn clipboard_chords_on_windows_and_linux() {
        let off_mac = |k, ctrl, shift| clip_chord(k, ctrl, shift, false, false);
        assert_eq!(off_mac("c", true, true), Some(ClipChord::Copy));
        assert_eq!(off_mac("C", true, true), Some(ClipChord::Copy));
        assert_eq!(off_mac("insert", true, false), Some(ClipChord::Copy));
        assert_eq!(off_mac("v", true, true), Some(ClipChord::Paste));
        assert_eq!(off_mac("insert", false, true), Some(ClipChord::Paste));
        // Plain Ctrl+C / Ctrl+V belong to the shell (SIGINT, literal-next).
        assert_eq!(off_mac("c", true, false), None);
        assert_eq!(off_mac("v", true, false), None);
        assert_eq!(
            clip_chord("c", true, true, true, false),
            None,
            "Ctrl+Alt+Shift+C goes to the PTY"
        );
        // macOS uses the ⌘C / ⌘V key bindings instead.
        assert_eq!(clip_chord("c", true, true, false, true), None);
    }

    /// BUG-067: in key_down's order (clipboard chord, then `keys::route`), Windows AltGr+C / AltGr+V (Polish ć, and
    /// AltGr+Shift+C Ć) are typed, never copy or paste, and Ctrl+Shift+C / Ctrl+Shift+V still are.
    #[test]
    fn altgr_letters_are_text_and_ctrl_shift_c_still_copies() {
        let decide = |key: &str, ch: Option<&str>, ctrl, shift, alt| {
            clip_chord(key, ctrl, shift, alt, false)
                .map(Ok)
                .unwrap_or_else(|| {
                    Err(keys::route(
                        key,
                        ch,
                        Mods { ctrl, alt, shift },
                        false,
                        false,
                        true,
                    ))
                })
        };
        assert_eq!(decide("c", None, true, true, false), Ok(ClipChord::Copy));
        assert_eq!(decide("v", None, true, true, false), Ok(ClipChord::Paste));
        assert_eq!(
            decide("c", Some("ć"), true, false, true),
            Err(keys::Route::Text)
        );
        assert_eq!(
            decide("c", Some("Ć"), true, true, true),
            Err(keys::Route::Text)
        );
    }

    /// TERM-014 save output: an added extension never replaces a file the dialog didn't confirm.
    #[test]
    fn a_saved_name_gets_its_extension_without_replacing_anything() {
        let dir = std::env::temp_dir().join(format!("myxterm-saved-name-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("dir");
        use myxterm_terminal::export::Format::{Ansi, Html, Text};
        std::fs::write(dir.join("b.txt"), b"keep").expect("w");
        for (name, asked, want) in [
            ("a.txt", Text, ("a.txt", Text)),
            ("a.LOG", Text, ("a.LOG", Text)),
            ("a.htm", Html, ("a.htm", Html)),
            ("a", Html, ("a.html", Html)),
            ("b", Text, ("b-1.txt", Text)),
            ("c.sh", Text, ("c.sh.txt", Text)),
            // What the name says wins.
            ("a.ansi", Text, ("a.ansi", Ansi)),
            ("a.html", Text, ("a.html", Html)),
            ("a.v2", Ansi, ("a.v2.ansi", Ansi)),
        ] {
            let got = saved_name(dir.join(name), asked);
            assert_eq!(got, (dir.join(want.0), want.1), "{name}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// Pane buttons and split resize (APP_REVIEW_R1 #4 #5).
#[cfg(test)]
mod pane_tests {
    use super::*;

    /// #346 M5.6: the strip shows LEGACY whenever the session allows legacy algorithms, and IN USE with the names when
    /// the built-in engine negotiated one. Nothing for a session without them; the plate is counted in the width.
    #[test]
    fn the_strip_marks_legacy_algorithms_allowed_and_in_use() {
        let off = myxterm_sessions::SshLegacy::default();
        assert_eq!(legacy_mark(&off, Some(&[]), true), None);
        assert_eq!(legacy_mark(&off, None, false), None);
        let on = myxterm_sessions::SshLegacy {
            hmac_sha1: true,
            ..off
        };
        let (label, tip) = legacy_mark(&on, None, false).expect("allowed");
        assert_eq!(label, "LEGACY ALLOWED");
        assert!(
            tip.contains("hmac-sha1") && tip.contains("OpenSSH"),
            "{tip}"
        );
        let used = vec!["MAC hmac-sha1".to_string()];
        let (label, tip) = legacy_mark(&on, Some(&used), true).expect("in use");
        assert_eq!(label, "LEGACY IN USE");
        assert!(tip.contains("MAC hmac-sha1"), "{tip}");
        // Room is kept for it: it never ends under the pane buttons.
        let base = crate::strip_fit::Parts {
            text: "admin@fw-edge-01.lab",
            kind: Some("SSH"),
            ..Default::default()
        };
        let m = &mut crate::strip_fit::tests::Fixed;
        assert!(
            crate::strip_fit::measure(
                m,
                &crate::strip_fit::Parts {
                    legacy: Some(label),
                    ..base.clone()
                }
            )
            .base
                > crate::strip_fit::measure(m, &base).base + 80.0
        );
        // Drawn as its own plate, after the text and before the notes (never inside the detail that gives way).
        let src = include_str!("terminal_view.rs");
        let strip = &src[src.find("fn identity_strip").unwrap()
            ..src.find("fn strip_button").unwrap_or(src.len())];
        let at = strip.find("\"strip-legacy\"").expect("legacy plate");
        assert!(at > strip.find("\"strip-detail\"").unwrap());
        assert!(at < strip.find(".when_some(note,").unwrap());
    }

    /// Issue #335 M6.4: the LAN plate is its own plate with room reserved, drawn beside LEGACY (never inside the
    /// detail that gives way, never behind a setting), from the live listeners or the system-ssh request.
    #[test]
    fn the_strip_marks_network_listeners() {
        let base = crate::strip_fit::Parts {
            text: "admin@fw-edge-01.lab",
            kind: Some("SSH"),
            ..Default::default()
        };
        let m = &mut crate::strip_fit::tests::Fixed;
        assert!(
            crate::strip_fit::measure(
                m,
                &crate::strip_fit::Parts {
                    lan: Some("LAN"),
                    ..base.clone()
                }
            )
            .base
                > crate::strip_fit::measure(m, &base).base + 30.0
        );
        let src = include_str!("terminal_view.rs");
        let strip = &src[src.find("fn identity_strip").unwrap()
            ..src.find("fn strip_button").unwrap_or(src.len())];
        let at = strip.find("\"strip-lan\"").expect("LAN plate");
        assert!(at > strip.find("\"strip-legacy\"").unwrap());
        assert!(at < strip.find(".when_some(note,").unwrap());
        let mark = &src[src.find("fn lan_mark(&self").unwrap()..];
        let mark = &mark[..mark.find("pub fn add_note").unwrap()];
        assert!(mark.contains("s.lan()") && mark.contains("listens_on_network()"));
        assert!(!mark.contains("settings"), "not hideable");
    }

    /// APP_REVIEW_R1 #5: in a narrow pane the split and close buttons go first; the identity text always stays.
    #[test]
    fn pane_buttons_collapse_before_the_identity_text() {
        use crate::strip_fit::{Parts, fit, measure, tests::Fixed};
        // "admin@fw-edge-01", PROD.
        let prod_ssh = Parts {
            env: Some("PROD"),
            text: "admin@fw-edge-01",
            kind: Some("SSH"),
            ..Parts::default()
        };
        let w = measure(&mut Fixed, &prod_ssh);
        assert!(w.base > 16.0 * 7.0, "the text is counted");
        assert!(fit(1200.0, &w).buttons);
        assert!(!fit(w.base + 20.0, &w).buttons);
        assert!(fit(w.base + crate::strip_fit::PANE_BUTTONS, &w).buttons);
        // A failed log with its buttons takes more room: the pane buttons yield to it.
        let failed = measure(
            &mut Fixed,
            &Parts {
                log: Some((true, false)),
                ..prod_ssh.clone()
            },
        );
        assert!(failed.log > 100.0);
        assert!(!fit(w.base + 100.0, &failed).buttons);
        // So does the telnet / serial "Send saved password" button.
        let saved = measure(
            &mut Fixed,
            &Parts {
                saved: Some(("ops-admin", "Ctrl+Shift+F8")),
                ..prod_ssh
            },
        );
        assert!(saved.saved > 200.0);
        // Buttons are 20–24 px targets.
        assert!((20.0..=24.0).contains(&PANE_BUTTON));
    }

    /// The strip's pane buttons emit pane actions; the workspace runs them through the split and close paths.
    #[test]
    fn strip_buttons_are_pane_actions_with_tooltips() {
        let src = include_str!("terminal_view.rs");
        let src = src.split("#[cfg(test)]\nmod tests").next().unwrap_or(src);
        for (id, action, tip) in [
            ("pane-split-r", "PaneAction::SplitRight", "\"Split right\""),
            ("pane-split-d", "PaneAction::SplitDown", "\"Split down\""),
            ("pane-close", "PaneAction::Close", "\"Close pane\""),
        ] {
            let at = src.find(id).unwrap_or_else(|| panic!("{id} is drawn"));
            let rest = &src[at..at + 900.min(src.len() - at)];
            assert!(rest.contains(tip), "{id} has its tooltip");
            assert!(rest.contains(action), "{id} emits {action}");
        }
    }

    /// A split divider drag holds the grid (one window change per drag), and the column estimate for the 80-column
    /// note uses the same fit as the real layout.
    #[test]
    fn a_held_resize_skips_the_grid_fit() {
        let src = include_str!("terminal_view.rs");
        let src = src.split("#[cfg(test)]\nmod tests").next().unwrap_or(src);
        assert!(src.contains(
            "if new == self.session.size() || self.resize_held {\n            return None;"
        ));
        let at = src.find("pub fn cols_at(").expect("cols_at");
        let body = &src[at..at + 600];
        assert!(
            body.contains("self.fit_pad.0") && body.contains("+ 1e-3).floor().clamp(2.0, 1000.0)")
        );
        let fit = src.find("fn grid_dims(").expect("grid_dims");
        assert!(src[fit..fit + 600].contains("+ 1e-3).floor().clamp(2.0, 1000.0)"));
    }
}

/// The pane as it is drawn: a real terminal view over an idle stream in GPUI's test window.
#[cfg(test)]
mod strip_ui_tests {
    use super::*;
    use gpui::{Bounds, Modifiers, Pixels, TestAppContext, VisualTestContext, point, size};

    /// The remote end of the test stream: nothing arrives until the test ends.
    struct Idle(std::sync::Mutex<Option<std::io::PipeWriter>>);
    impl myxterm_terminal::StreamControl for Idle {
        fn close(&self) {
            self.0.lock().map(|mut w| w.take()).ok();
        }
    }

    /// The window: a fixed-width column on the left (sidebar plus Files dock, as on a 1280 px screen) and the pane.
    /// The window as the workspace lays it out: the sidebar on the left, the pane, and the Files dock on the right
    /// (`files_auto::dock_width`), each a fixed column.
    struct Host {
        term: Entity<TerminalView>,
        left: f32,
        right: f32,
    }
    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .flex()
                .child(div().w(px(self.left)).flex_none())
                .child(div().flex_1().min_w_0().child(self.term.clone()))
                .child(
                    div()
                        .debug_selector(|| "files-dock".into())
                        .w(px(self.right))
                        .h_full()
                        .flex_none(),
                )
        }
    }

    /// A PROD SSH pane to `who` in a window `width` px wide with the sidebar and the Files dock open.
    fn prod_ssh_pane<'a>(
        cx: &'a mut TestAppContext,
        who: &str,
        width: f32,
    ) -> (Entity<TerminalView>, &'a mut VisualTestContext) {
        // The workspace's columns at this width: sidebar 30 % up to 260 px, Files dock 45 % up to 380 px.
        let left = (width * 0.3).clamp(200.0, 260.0);
        let right = crate::files_auto::dock_width(width, None);
        prod_ssh_pane_in(cx, who, width, left, right)
    }

    /// The same with the columns beside the pane given (a pane of any width, the splits' minimum included).
    fn prod_ssh_pane_in<'a>(
        cx: &'a mut TestAppContext,
        who: &str,
        width: f32,
        left: f32,
        right: f32,
    ) -> (Entity<TerminalView>, &'a mut VisualTestContext) {
        let (r, w) = std::io::pipe().expect("pipe");
        let control: std::sync::Arc<dyn myxterm_terminal::StreamControl> =
            std::sync::Arc::new(Idle(std::sync::Mutex::new(Some(w))));
        let spec = StreamSpec {
            connecting: None,
            connect: Box::new(move || {
                Ok(myxterm_terminal::Stream {
                    reader: Box::new(r),
                    writer: Box::new(std::io::sink()),
                    control,
                    banner: None,
                })
            }),
        };
        // "ops@web-1 › nginx": in a container of that host.
        let (who, container) = who.split_once(" \u{203a} ").unwrap_or((who, ""));
        let mut target = crate::connect::parse(who).expect("target");
        target.container = (!container.is_empty()).then(|| {
            Box::new(myxterm_containers::Place {
                inside: myxterm_containers::Inside::Engine(
                    myxterm_containers::Engine::Podman,
                    myxterm_containers::Id::new(&"3f".repeat(32)).expect("an ID"),
                ),
                name: container.into(),
                what: myxterm_containers::What::Shell,
            })
        });
        let (host, cx) = cx.add_window_view(|_, cx| {
            let term = TerminalView::open_stream(spec, Identity::Ssh(target), cx).expect("view");
            term.update(cx, |t, cx| {
                t.rebind_safety(true, Some("PROD".into()), cx);
                // Signed in, the host's key known: the usual strip.
                t.trust_for_test = Some(crate::strip_trust::Trust::Verified);
            });
            Host { term, left, right }
        });
        cx.simulate_resize(size(px(width), px(720.0)));
        cx.run_until_parked();
        let term = host.read_with(cx, |h, _| h.term.clone());
        (term, cx)
    }

    fn inside(inner: Bounds<Pixels>, outer: Bounds<Pixels>) -> bool {
        inner.left() >= outer.left()
            && inner.right() <= outer.right()
            && inner.top() >= outer.top()
            && inner.bottom() <= outer.bottom()
    }

    /// The strip as drawn now with the PROD note: the note, and who and where, inside the strip, the strip its usual
    /// height and left of the Files dock, nothing overlapping, and nothing of the note cut at the width it is drawn
    /// (BUG-087): the whole note on at most the two lines the strip holds, or its short form on one line and the key
    /// on the next. Returns the note's drawn height.
    fn check_strip(cx: &mut VisualTestContext, what: &str, mac: bool) -> Pixels {
        // Any input draws the window first: then the bounds are this frame's.
        cx.simulate_mouse_move(point(px(400.0), px(301.0)), None, Modifiers::none());
        let strip = cx.debug_bounds("strip-row").expect("strip");
        let dock = cx.debug_bounds("files-dock").expect("dock");
        let note = cx.debug_bounds("strip-note").expect("the note is drawn");
        let text = cx.debug_bounds("strip-text").expect("who and where");
        assert!(
            strip.right() <= dock.left(),
            "{what}: strip {strip:?} dock {dock:?}"
        );
        assert_eq!(
            strip.size.height,
            px(crate::theme::size::IDENTITY_STRIP),
            "{what}: the strip keeps its height"
        );
        assert!(inside(note, strip), "{what}: note {note:?} strip {strip:?}");
        assert!(inside(text, strip), "{what}: text {text:?} strip {strip:?}");
        assert!(note.left() >= text.right(), "{what}: nothing overlaps");
        // The text shaped as the strip shapes it, wrapped at `width` (less a pixel, for layout rounding): how many
        // lines it takes and its width on one line.
        let shape = |cx: &mut VisualTestContext, shown: &str, width: Option<Pixels>| {
            cx.update(|window, _| {
                let run = gpui::TextRun {
                    len: shown.len(),
                    font: window.text_style().font(),
                    color: gpui::Hsla::default(),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                let shaped = window
                    .text_system()
                    .shape_text(
                        shown.to_string().into(),
                        px(NOTE_TEXT),
                        &[run],
                        width.map(|w| w - px(1.0)),
                        None,
                    )
                    .expect("shaped");
                let lines = shaped
                    .iter()
                    .map(|l| l.wrap_boundaries().len() + 1)
                    .sum::<usize>();
                (lines, shaped[0].unwrapped_layout.width)
            })
        };
        let n = prod_paste_note(mac);
        match cx.debug_bounds("strip-note-key") {
            // The short form: its text whole on the first line, the key whole on the second.
            Some(key) => {
                let short = cx.debug_bounds("strip-note-short").expect("short form");
                assert!(inside(key, note), "{what}: key {key:?} note {note:?}");
                assert!(key.top() >= short.bottom(), "{what}: the key is under it");
                // Drawn on one line each, as wide as the text: nothing cut.
                let text = n.short.clone().expect("a short form");
                let (_, natural) = shape(cx, &text, None);
                assert!(short.size.width >= natural.floor(), "{what}: {text} whole");
                let (_, natural) = shape(cx, n.parts().1, None);
                assert!(key.size.width >= natural.floor(), "{what}: key whole");
            }
            // The whole note, on at most the two lines the strip holds.
            None => {
                let (needs, _) = shape(cx, &n.display(), Some(note.size.width));
                assert!(
                    needs <= NOTE_LINES,
                    "{what}: the note needs {needs} lines at {:?}",
                    note.size.width
                );
            }
        }
        note.size.height
    }

    /// REG-135 (BUG-081), B14, and REG-139 (BUG-084), B15: right- or middle-click in a PROD pane pastes nothing and
    /// says why in the identity strip. B14: the note ran past the pane's edge, under the Files dock. That fix was
    /// tested in a 640 px pane with a short host and passed, but B15 QA, with the Files dock open (a pane of about
    /// 67 columns), saw the note cut after "Ctrl+Shift" on Windows and without the final "V" on macOS: the note never
    /// gave way, so its end went past the strip. Now the strip's engine detail goes first, then the note's text
    /// (with an ellipsis); the note's end, the key to use, and who and where are never cut.
    /// TERM-126 (review M3): a font or base-size change from Settings holds the grid briefly, then the pane resizes
    /// once to the new cell size; a colour-scheme change never resizes.
    #[gpui::test]
    fn a_settings_font_change_resizes_the_pane_once_after_a_short_hold(cx: &mut TestAppContext) {
        let (term, cx) = prod_ssh_pane(cx, "ops@core1.example.test", 1280.0);
        let draw = |cx: &mut VisualTestContext| {
            cx.simulate_mouse_move(point(px(400.0), px(301.0)), None, Modifiers::none());
        };
        let grid = |cx: &mut VisualTestContext| term.read_with(cx, |t, _| t.session.size());
        draw(cx);
        let before = grid(cx);
        assert!(before.cols > 20 && before.rows > 5, "{before:?}");
        // A scheme only: same metrics, no hold, no resize.
        cx.update(|_, cx| {
            let mut look = crate::theme::terminal_look(cx).clone();
            look.scheme = Some(myxterm_terminal::Scheme::Sand);
            cx.set_global(look);
            cx.refresh_windows();
        });
        draw(cx);
        assert_eq!(grid(cx), before);
        assert!(term.read_with(cx, |t, _| t.metrics_hold.is_none()));
        // A larger base size: held at first.
        cx.update(|_, cx| {
            let mut look = crate::theme::terminal_look(cx).clone();
            look.size = 20.0;
            look.generation = look.generation.wrapping_add(1);
            cx.set_global(look);
            cx.refresh_windows();
        });
        draw(cx);
        assert_eq!(grid(cx), before, "held while the change settles");
        cx.executor().advance_clock(METRICS_HOLD * 2);
        cx.run_until_parked();
        draw(cx);
        let after = grid(cx);
        assert!(
            after.cols < before.cols && after.rows < before.rows,
            "{before:?} -> {after:?}"
        );
        assert!(term.read_with(cx, |t, _| t.metrics_hold.is_none()));
    }

    #[gpui::test]
    fn the_prod_mouse_paste_note_is_inside_a_narrow_pane(cx: &mut TestAppContext) {
        set_mouse_paste(crate::app_settings::MousePaste::Both);
        let (term, cx) = prod_ssh_pane(cx, "ops@127.0.0.1", 1280.0);
        for button in [MouseButton::Right, MouseButton::Middle] {
            let at = point(px(400.0), px(300.0));
            cx.simulate_mouse_move(at, None, Modifiers::none());
            cx.simulate_mouse_down(at, button, Modifiers::none());
            cx.simulate_mouse_up(at, button, Modifiers::none());
            cx.run_until_parked();
            let note = term.read_with(cx, |t, _| t.break_note.clone());
            assert_eq!(
                note,
                Some(prod_paste_note(cfg!(target_os = "macos"))),
                "{button:?}"
            );
            check_strip(cx, &format!("{button:?}"), cfg!(target_os = "macos"));
        }
    }

    /// CONTAINERS_R1 M2: a pane in a container leads with the engine's plate at every width, down to the splits'
    /// minimum (160 px, which is 240 px on screen at 150 %), and the container's name keeps its first characters.
    #[gpui::test]
    fn a_container_pane_never_looks_like_its_hosts(cx: &mut TestAppContext) {
        let long = "administrator@fw-edge-01.dc2.example.net \u{203a} billing-worker-production-7";
        for (pane, who) in [
            (crate::splits::MIN_W, "ops@web-1 \u{203a} nginx"),
            (crate::splits::MIN_W, long),
            (300.0, long),
            (420.0, long),
            (1400.0, long),
        ] {
            let (term, cx) = prod_ssh_pane_in(cx, who, pane + 580.0, 200.0, 380.0);
            term.update(cx, |_, cx| cx.notify());
            for _ in 0..2 {
                cx.run_until_parked();
                cx.simulate_mouse_move(point(px(220.0), px(301.0)), None, Modifiers::none());
            }
            let what = format!("{pane} px, {who}");
            let strip = cx.debug_bounds("strip-row").expect("strip");
            let plate = cx.debug_bounds("strip-container").expect("the plate");
            assert!(inside(plate, strip), "{what}: {plate:?} in {strip:?}");
            let (host, name) = (
                cx.debug_bounds("strip-text").expect("host"),
                cx.debug_bounds("strip-account")
                    .expect("the container's name"),
            );
            assert!(plate.right() <= host.left() && host.right() <= name.left() + px(1.0));
            // "  ›  " and eight characters, whatever else the strip holds.
            let least = px(if who == long { 13.0 } else { 10.0 } * 6.5);
            assert!(name.size.width >= least, "{what}: {name:?}");
            if pane >= 300.0 {
                assert!(name.right() <= strip.right(), "{what}: {name:?}");
            }
        }
        // Its host's own pane has no such plate.
        let (_term, cx) = prod_ssh_pane_in(cx, "ops@web-1", 740.0, 200.0, 380.0);
        assert!(cx.debug_bounds("strip-container").is_none());
    }

    /// B45 (QA, Windows 10 at 1024 × 768 and 150 % interface size): a host too long for a narrow pane is cut with an
    /// ellipsis, last of all, and never pushes anything after it (the connection kind, the PROD note's key) out of the
    /// strip; a host that fits is drawn whole.
    #[gpui::test]
    fn a_long_host_is_cut_and_nothing_after_it_leaves_the_strip(cx: &mut TestAppContext) {
        let long = "administrator@fw-edge-01.dc2.long-site-name.example.net";
        let shaped = |cx: &mut VisualTestContext, t: &str| {
            cx.update(|window, _| {
                let run = gpui::TextRun {
                    len: t.len(),
                    font: gpui::font(theme::MONO_FONT),
                    color: gpui::Hsla::default(),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                window
                    .text_system()
                    .shape_line(t.to_string().into(), px(size::UI_SECONDARY), &[run], None)
                    .width
            })
        };
        // 1024 px at 150 %: about 683 px of logical window, which with the sidebar and the Files dock open leaves
        // the pane 171 px; and a split down to its 160 px minimum (splits.rs) and 200 px (B45 review M5).
        let split = |pane: f32| (1024.0, 1024.0 - 380.0 - pane, 380.0);
        for ((width, left, right), who, cut) in [
            ((683.0, 204.9, 307.35), long, true),
            (split(crate::splits::MIN_W), long, true),
            (split(200.0), long, true),
            ((1024.0, 260.0, 380.0), long, true),
            ((1024.0, 260.0, 380.0), "ops@127.0.0.1", false),
            ((2400.0, 260.0, 380.0), long, false),
        ] {
            let (term, cx) = prod_ssh_pane_in(cx, who, width, left, right);
            term.update(cx, |t, cx| {
                t.break_note = Some(prod_paste_note(false));
                cx.notify();
            });
            for _ in 0..2 {
                cx.run_until_parked();
                cx.simulate_mouse_move(point(px(left + 20.0), px(301.0)), None, Modifiers::none());
            }
            let pane = width - left - right;
            let what = format!("{pane} px pane, {who}");
            let strip = cx.debug_bounds("strip-row").expect("strip");
            // The host's own bounds (B45 review M4): "user@" and "via" are other elements.
            let host = cx.debug_bounds("strip-text").expect("the host");
            let (user, name) = who.split_once('@').expect("user@host");
            assert!(inside(host, strip), "{what}: host {host:?} strip {strip:?}");
            if let Some(kind) = cx.debug_bounds("strip-kind") {
                assert!(inside(kind, strip), "{what}: kind {kind:?} strip {strip:?}");
                assert!(kind.left() >= host.right(), "{what}: nothing overlaps");
            }
            let natural = shaped(cx, name);
            assert_eq!(
                host.size.width < natural.floor(),
                cut,
                "{what}: drawn {:?} of {natural:?}",
                host.size.width
            );
            // The user goes before the host is cut; the host keeps at least its first label and the ellipsis.
            assert_eq!(
                cx.debug_bounds("strip-user").is_some(),
                !cut,
                "{what}: {user}@"
            );
            if cut {
                let first = name.split('.').next().expect("label");
                let floor = shaped(cx, &format!("{first}\u{2026}"));
                assert!(
                    host.size.width >= floor - px(1.0),
                    "{what}: the host keeps {:?} of its floor {floor:?}",
                    host.size.width
                );
            }
            if let Some(key) = cx.debug_bounds("strip-note-key") {
                assert!(inside(key, strip), "{what}: key {key:?} strip {strip:?}");
                assert!(key.left() >= host.right(), "{what}: the key after the host");
            }
            assert!(cx.debug_bounds("strip-trust").is_none(), "{what}: verified");
            // TAB_LOOK_R1 M1: system ssh, with and without the note: "reported" whole after the host, or a mark in the
            // strip in its place; never nothing. (The splits' 160 px minimum clips the strip's right end.)
            for note in [true, false] {
                term.update(cx, |t, cx| {
                    t.trust_for_test = Some(crate::strip_trust::Trust::SystemSsh);
                    t.break_note = note.then(|| prod_paste_note(false));
                    cx.notify();
                });
                cx.run_until_parked();
                cx.simulate_mouse_move(point(px(left + 21.0), px(301.0)), None, Modifiers::none());
                let host = cx.debug_bounds("strip-text").expect("the host");
                let word = shaped(cx, "  \u{b7}  reported");
                let mark = cx
                    .debug_bounds("strip-trust-mark")
                    .or(cx.debug_bounds("strip-note-mark"));
                match cx.debug_bounds("strip-trust") {
                    Some(t) => {
                        assert!(t.size.width >= word.floor(), "{what}: the word whole");
                        assert!(
                            t.left() >= host.right() && inside(t, strip),
                            "{what}: {t:?}"
                        );
                    }
                    None => {
                        let m = mark.expect("a mark");
                        assert!(pane < 165.0 || inside(m, strip), "{what}: {m:?} {strip:?}");
                    }
                }
            }
        }
    }

    /// REG-139 (BUG-084) and REG-142 (BUG-087): the real layout (sidebar, pane, Files dock) at QA's width and
    /// narrower, both platforms' key texts, a short and a long host. B16 QA (about 67 columns, Files dock open) still
    /// saw the note's text cut ("Mouse paste is off in PR… use Ctrl+Shift+V"): now it wraps onto a second line
    /// inside the strip, whole; narrower (a long host at QA's width, or 1024 px) it takes its short form over the key,
    /// both whole. The strip and the terminal keep their size when it shows.
    #[gpui::test]
    fn the_prod_note_keeps_its_key_with_the_files_dock_open(cx: &mut TestAppContext) {
        // In a wide pane the note is one line.
        let (term, wide) = prod_ssh_pane(cx, "ops@127.0.0.1", 2400.0);
        for mac in [false, true] {
            term.update(wide, |t, cx| {
                t.break_note = Some(prod_paste_note(mac));
                cx.notify();
            });
            wide.run_until_parked();
            let height = check_strip(wide, &format!("wide, mac {mac}"), mac);
            assert_eq!(height, px(NOTE_LINE), "wide, mac {mac}: one line");
        }
        // QA's pane was about 67 columns with the Files dock open: a window about 1180 px wide. Narrower still, a
        // short host. (Who and where is never cut, so a pane too narrow for it and two lines of note can't show
        // both.)
        // `short` per platform (Windows/Linux, macOS): measured widths (APP-111 review M6) keep the whole note where
        // two lines of it fit, and macOS's key ("use ⌘V") is shorter than "use Ctrl+Shift+V".
        for (width, who, short) in [
            (1180.0, "ops@127.0.0.1", [false, false]),
            // (The strip has no engine words and no "SSH" since TAB_LOOK_R1: the whole note fits here now.)
            (1180.0, "admin@fw-edge-01.dc2.example.net", [false, false]),
            (1024.0, "ops@127.0.0.1", [true, false]),
        ] {
            let (term, cx) = prod_ssh_pane(cx, who, width);
            let grid = term.read_with(cx, |t, _| t.grid_size());
            assert!(grid.0 <= 70, "{width}: {} columns", grid.0);
            for mac in [false, true] {
                term.update(cx, |t, cx| {
                    t.break_note = Some(prod_paste_note(mac));
                    cx.notify();
                });
                cx.run_until_parked();
                let what = format!("{width} px, {who}, mac {mac}");
                check_strip(cx, &what, mac);
                assert_eq!(
                    cx.debug_bounds("strip-note-short").is_some(),
                    short[usize::from(mac)],
                    "{what}: the short form"
                );
                assert_eq!(
                    term.read_with(cx, |t, _| t.grid_size()),
                    grid,
                    "{what}: the terminal keeps its size"
                );
            }
        }
    }

    /// REG-206 (BUG-147, QA at 150 % interface size): the reconnect bar under an exited pane keeps its buttons inside
    /// the pane at every width down to the splits' minimum: they wrap onto their own lines, whole, instead of running
    /// past the pane's edge. A wide pane keeps the bar on one 28 px line.
    #[gpui::test]
    fn the_reconnect_bar_keeps_its_buttons_inside_a_narrow_pane(cx: &mut TestAppContext) {
        // 1024 px at 150 %: about 683 px of logical window; and the splits' 160 px minimum (splits.rs).
        let split = |pane: f32| (1024.0, 1024.0 - 380.0 - pane, 380.0);
        for (width, left, right) in [
            (2400.0, 260.0, 380.0),
            (683.0, 204.9, 307.35),
            split(240.0),
            split(crate::splits::MIN_W),
        ] {
            let (term, cx) =
                prod_ssh_pane_in(cx, "ops@fw-edge-01.dc2.example.net", width, left, right);
            term.update(cx, |t, cx| t.drop_for_test(cx));
            for _ in 0..2 {
                cx.run_until_parked();
                cx.simulate_mouse_move(point(px(left + 20.0), px(301.0)), None, Modifiers::none());
            }
            let pane = Bounds::new(
                point(px(left), px(0.0)),
                size(px(width - left - right), px(720.0)),
            );
            let what = format!("{} px pane", width - left - right);
            let bar = cx.debug_bounds("reconnect-bar").expect("the bar is drawn");
            assert!(inside(bar, pane), "{what}: bar {bar:?} pane {pane:?}");
            let mut buttons = Vec::new();
            for id in ["rc-reconnect", "rc-duplicate", "rc-close"] {
                let b = cx.debug_bounds(id).expect("the button is drawn");
                assert!(inside(b, bar), "{what}: {id} {b:?} bar {bar:?}");
                buttons.push(b);
            }
            for (i, a) in buttons.iter().enumerate() {
                for b in &buttons[i + 1..] {
                    assert!(!a.intersects(b), "{what}: buttons overlap: {a:?} {b:?}");
                }
            }
            if width - left - right >= 1000.0 {
                assert_eq!(bar.size.height, px(28.0), "{what}: one line");
            }
        }
    }

    /// HOST_KEY_REPLACE_R1 test 19 (S4): the bar's sentence about a changed key of a system-OpenSSH session is drawn
    /// inside the bar, below its buttons, at every width, and only when asked for (openssh_changed.rs decides).
    #[gpui::test]
    fn the_changed_key_sentence_stays_inside_the_bar(cx: &mut TestAppContext) {
        for right in [380.0, 580.0] {
            let (width, left) = (1024.0, 260.0);
            let (term, cx) = prod_ssh_pane_in(cx, "ops@db1.lab.example", width, left, right);
            term.update(cx, |t, cx| t.drop_for_test(cx));
            for shown in [false, true] {
                term.update(cx, |t, cx| {
                    t.openssh_changed = shown;
                    cx.notify();
                });
                for _ in 0..2 {
                    cx.run_until_parked();
                    cx.simulate_mouse_move(
                        point(px(left + 20.0), px(301.0)),
                        None,
                        Modifiers::none(),
                    );
                }
                let line = cx.debug_bounds("rc-changed-key");
                assert_eq!(line.is_some(), shown);
                let Some(line) = line else { continue };
                let bar = cx.debug_bounds("reconnect-bar").expect("bar");
                assert!(inside(line, bar), "{line:?} in {bar:?}");
                for id in ["rc-reconnect", "rc-duplicate", "rc-close"] {
                    let b = cx.debug_bounds(id).expect("button");
                    assert!(inside(b, bar) && !b.intersects(&line), "{id}");
                }
            }
        }
    }

    /// B45 review S2 and S1: in a 200 px split a refused PROD paste has no room for even the note's key beside a long
    /// host at its floor; a mark stays in its place inside the strip (the whole note on hover), so the refusal is
    /// never silent. (At the splits' 160 px minimum the strip itself clips its right end, the mark with it.) The
    /// palette's "Show who and where" says the whole identity the strip cuts.
    #[gpui::test]
    fn a_note_without_room_leaves_a_mark_and_the_identity_is_one_command_away(
        cx: &mut TestAppContext,
    ) {
        let who = "administrator@fw-edge-01.dc2.long-site-name.example.net";
        let (width, right) = (1024.0, 380.0);
        let left = width - right - 200.0;
        let (term, cx) = prod_ssh_pane_in(cx, who, width, left, right);
        term.update(cx, |t, cx| {
            t.break_note = Some(prod_paste_note(false));
            cx.notify();
        });
        for _ in 0..2 {
            cx.run_until_parked();
            cx.simulate_mouse_move(point(px(left + 20.0), px(301.0)), None, Modifiers::none());
        }
        let strip = cx.debug_bounds("strip-row").expect("strip");
        assert!(
            cx.debug_bounds("strip-note").is_none(),
            "no room for the note's words"
        );
        let mark = cx
            .debug_bounds("strip-note-mark")
            .expect("the mark is drawn");
        assert!(inside(mark, strip), "mark {mark:?} strip {strip:?}");
        let host = cx.debug_bounds("strip-text").expect("the host");
        assert!(mark.left() >= host.right(), "nothing overlaps");
        let words = term.read_with(cx, |t, cx| t.identity_words(cx));
        assert_eq!(words, format!("PROD  {who}  ·  SSH  ·  host key verified"));
    }

    /// BUG-087: the PROD note takes its short form only when two lines of what the strip leaves it are too few.
    #[test]
    fn the_prod_note_is_shortened_only_when_two_lines_are_too_few() {
        use crate::strip_fit::{NoteForm, NoteText, Parts, fit, measure, tests::Fixed};
        let n = prod_paste_note(false);
        let long = n.display();
        let prod_ssh = |host: &'static str| Parts {
            env: Some("PROD"),
            text: host,
            kind: Some("SSH"),
            ..Parts::default()
        };
        let with_note = |p: Parts<'static>, long: &str| {
            measure(
                &mut Fixed,
                &Parts {
                    note: Some(NoteText {
                        long,
                        short: n.short.as_deref(),
                        key: n.parts().1,
                    }),
                    ..p
                },
            )
        };
        let short_host = with_note(prod_ssh("ops@127.0.0.1"), &long);
        let long_host = with_note(prod_ssh("admin@fw-edge-01.dc2.example.net"), &long);
        // A pane of about 540 px with a short host: two lines; a long host there, or a 384 px pane: short form.
        assert_eq!(fit(540.0, &short_host).note, NoteForm::Long);
        assert_eq!(fit(540.0, &long_host).note, NoteForm::Short);
        assert_eq!(fit(384.0, &short_host).note, NoteForm::Short);
        // The pane buttons go before the note shortens.
        let edge = (300..900)
            .map(|w| w as f32)
            .find(|w| fit(*w, &short_host).note == NoteForm::Long)
            .expect("fits somewhere");
        assert!(!fit(edge, &short_host).buttons);
    }

    /// The part of the note that is never cut is the key, with "use".
    #[test]
    fn the_prod_note_keeps_the_key() {
        assert_eq!(
            prod_paste_note(false).parts(),
            ("Mouse paste is off in PROD sessions: ", "use Ctrl+Shift+V")
        );
        assert_eq!(
            prod_paste_note(true).parts(),
            ("Mouse paste is off in PROD sessions: ", "use ⌘V")
        );
        assert_eq!(
            StripNote::new("BREAK sent", false).parts(),
            ("BREAK sent", "")
        );
        // Drawn with no break opportunity inside the key part (BUG-087).
        assert_eq!(
            prod_paste_note(false).display(),
            "Mouse paste is off in PROD sessions: use\u{a0}Ctrl+Shift+V"
        );
        assert_eq!(StripNote::new("BREAK sent", false).display(), "BREAK sent");
    }

    /// The host on the strip can be marked and copied, alone: not in one with what is beside it.
    #[gpui::test]
    fn the_host_can_be_selected_and_copied(cx: &mut TestAppContext) {
        cx.update(crate::select_text::init);
        let (_, cx) = prod_ssh_pane(cx, "admin@fw-edge-01.lab", 1600.0);
        let host = "fw-edge-01.lab";
        assert_eq!(crate::select_text::testing::mark_and_copy(host, cx), host);
    }
}

/// Keys typed while a built-in-engine pane connects (BUG-083): a real terminal view over a stream that records what
/// reaches the remote shell, and a sign-in pane driven as the engine's broker drives it.
#[cfg(test)]
mod type_ahead_tests {
    use super::*;
    use gpui::{TestAppContext, VisualTestContext};
    use myxterm_ssh::{HopLabel, HostKey, Prompt, PromptKind};
    use myxterm_sshterm::{Ask, Card, Connected, Failure, RememberOffer, Request};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    /// What the remote shell received.
    #[derive(Clone, Default)]
    pub(super) struct Wire(Arc<Mutex<Vec<u8>>>);
    impl std::io::Write for Wire {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().expect("wire").extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    impl Wire {
        pub(super) fn text(&self) -> String {
            String::from_utf8_lossy(&self.0.lock().expect("wire")).into_owned()
        }
    }

    struct Idle(Mutex<Option<std::io::PipeWriter>>);
    impl myxterm_terminal::StreamControl for Idle {
        fn close(&self) {
            self.0.lock().map(|mut w| w.take()).ok();
        }
    }

    struct Host {
        term: Entity<TerminalView>,
    }
    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(self.term.clone())
        }
    }

    const KEY: &str =
        "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIIM8/1OxuVJfoJwfOegTJmVYKog1p11Ojnp0PmCJDhdF";

    fn ask(kind: PromptKind) -> Ask {
        let key = HostKey::from_openssh(KEY).expect("test key");
        Ask::Ssh(Box::new(Prompt {
            hop: HopLabel {
                index: 0,
                count: 1,
                host: "127.0.0.1".into(),
                port: 22,
                user: "ops".into(),
            },
            kind,
            attempt: 1,
            host_key: key,
            host_key_status: None,
            host_key_first_use: false,
            after_partial_success: false,
        }))
    }

    /// A focused built-in-engine pane whose stream is open at once; the sign-in pane says when the shell is.
    pub(super) fn pane(
        cx: &mut TestAppContext,
    ) -> (
        Entity<TerminalView>,
        Wire,
        tokio::sync::mpsc::Sender<Request>,
        &mut VisualTestContext,
    ) {
        let wire = Wire::default();
        let (r, w) = std::io::pipe().expect("pipe");
        let control: Arc<dyn myxterm_terminal::StreamControl> = Arc::new(Idle(Mutex::new(Some(w))));
        let writer = wire.clone();
        let spec = StreamSpec {
            connecting: None,
            connect: Box::new(move || {
                Ok(myxterm_terminal::Stream {
                    reader: Box::new(r),
                    writer: Box::new(writer),
                    control,
                    banner: None,
                })
            }),
        };
        let (tx, rx) = tokio::sync::mpsc::channel(8);
        let target = crate::connect::parse("ops@127.0.0.1").expect("target");
        let (host, cx) = cx.add_window_view(|window, cx| {
            let term = TerminalView::open_engine(spec, Identity::Ssh(target), rx, false, cx)
                .expect("view");
            window.focus(&term.focus_handle(cx), cx);
            Host { term }
        });
        cx.run_until_parked();
        let term = host.read_with(cx, |h, _| h.term.clone());
        (term, wire, tx, cx)
    }

    /// The session's writer thread is a real thread: give it time (to write, or to show nothing comes).
    pub(super) fn settle(cx: &mut VisualTestContext) {
        for _ in 0..20 {
            std::thread::sleep(Duration::from_millis(10));
            cx.run_until_parked();
        }
    }

    pub(super) fn connected() -> Request {
        Request::Connected(Connected { hops: Vec::new() })
    }

    fn notes(term: &Entity<TerminalView>, cx: &mut VisualTestContext) -> Vec<String> {
        term.read_with(cx, |t, _| t.notes.iter().map(|n| n.text.clone()).collect())
    }

    /// Types into the pane as the keyboard does (committed text, then Return as a key).
    fn type_line(term: &Entity<TerminalView>, cx: &mut VisualTestContext, text: &str, enter: bool) {
        term.update(cx, |t, cx| {
            t.typed(text.as_bytes().to_vec(), cx);
            if enter {
                t.typed(b"\r".to_vec(), cx);
            }
        });
    }

    /// Issue #342: the name stands beside who and where, never instead of it, and gives way first.
    #[gpui::test]
    fn a_split_panes_strip_names_its_session(cx: &mut TestAppContext) {
        let (term, _wire, _tx, cx) = pane(cx);
        let at = |what: &'static str, cx: &mut VisualTestContext| {
            cx.run_until_parked();
            cx.debug_bounds(what)
        };
        cx.simulate_resize(gpui::size(px(900.0), px(400.0)));
        let host = at("strip-text", cx).expect("the host");
        assert!(at("strip-name", cx).is_none());
        term.update(cx, |t, cx| {
            t.set_split_name(Some("core-switch-7".into()), cx)
        });
        let name = at("strip-name", cx).expect("the name");
        assert_eq!(
            at("strip-text", cx),
            Some(host),
            "the host stays where it was"
        );
        assert!(
            name.left() >= host.right() - px(8.0),
            "{name:?} after {host:?}"
        );
        // A long name is cut inside the strip and moves nothing.
        term.update(cx, |t, cx| t.set_split_name(Some("x".repeat(300)), cx));
        let long = at("strip-name", cx).expect("the name");
        assert!(long.right() <= px(900.0), "{long:?}");
        assert_eq!(at("strip-text", cx), Some(host));
        // In no width does the name cost the host anything.
        for w in [400.0, 240.0, 160.0, 120.0, 90.0] {
            cx.simulate_resize(gpui::size(px(w), px(400.0)));
            term.update(cx, |t, cx| t.set_split_name(None, cx));
            let alone = at("strip-text", cx);
            term.update(cx, |t, cx| t.set_split_name(Some("x".repeat(300)), cx));
            assert_eq!(at("strip-text", cx), alone, "{w}");
        }
    }

    /// TAB_LOOK_R1 M1: "connecting", then nothing for a host whose key was known, "new host key" for one accepted at
    /// this connect, and after the end the plate alone, without engine words. "verified" is said on hover and by "Show
    /// who and where".
    #[gpui::test]
    fn silence_on_the_strip_means_a_known_host_key(cx: &mut TestAppContext) {
        let hop = |known, held: bool| {
            let Ask::Ssh(p) = ask(PromptKind::Password) else {
                panic!("ssh")
            };
            Request::Connected(Connected {
                hops: vec![myxterm_sshterm::HopSummary {
                    label: p.hop,
                    algorithm: "ssh-ed25519".into(),
                    fingerprint: "SHA256:x".into(),
                    known,
                    certificate_hold: held.then(|| "the name matches a pattern".to_string()),
                    method: "publickey",
                    legacy: Vec::new(),
                }],
            })
        };
        let drawn = |cx: &mut VisualTestContext| {
            cx.simulate_mouse_move(
                gpui::point(px(40.0), px(301.0)),
                None,
                gpui::Modifiers::none(),
            );
            ["strip-trust", "strip-detail"].map(|s| cx.debug_bounds(s).is_some())
        };
        use crate::strip_trust::Trust;
        for (known, held, trust, parts) in [
            (true, false, Trust::Verified, [false, false]),
            (false, false, Trust::NewKey, [true, true]),
            // SSH-006: only the certificate vouches, so the strip isn't silent.
            (true, true, Trust::CertificateOnly, [true, true]),
        ] {
            let (term, _wire, tx, cx) = pane(cx);
            term.update(cx, |t, cx| {
                let Identity::Ssh(target) = &mut t.identity else {
                    panic!("ssh")
                };
                target.options.engine = Some(myxterm_sessions::Engine::Builtin);
                cx.notify();
            });
            assert_eq!(drawn(cx), [true, false], "connecting");
            tx.try_send(hop(known, held)).expect("queue");
            settle(cx);
            assert_eq!(term.read_with(cx, |t, cx| t.trust(cx)), trust);
            assert_eq!(drawn(cx), parts, "{trust:?}");
            let (hover, words) =
                term.read_with(cx, |t, cx| (t.who_and_how(cx), t.identity_words(cx)));
            assert!(hover.starts_with("ops@127.0.0.1"), "{hover}");
            for s in [&hover, &words] {
                assert!(s.contains(&trust.sentence()), "{s}");
                assert_eq!(s.contains("verified"), known && !held, "{s}");
            }
            term.update(cx, |t, cx| t.exit_for_test(cx));
            assert_eq!(drawn(cx), [false, false], "ended: only the plate");
        }
    }

    /// REG-138 (BUG-083), B15: double-click a session that signs in with a key, type `echo qa157` Return at once.
    /// The shell got `ho qa157`: everything typed before the engine reported the open shell was dropped. Now it is
    /// kept and sent, in order and once, when the shell is open; what is typed afterwards follows it.
    #[gpui::test]
    fn keys_typed_while_connecting_arrive_once_the_shell_is_open(cx: &mut TestAppContext) {
        let (term, wire, tx, cx) = pane(cx);
        cx.simulate_keystrokes("e c h o space q a 1 5 7 enter");
        settle(cx);
        assert_eq!(
            wire.text(),
            "",
            "nothing reaches the server before the shell is open"
        );
        let held = term.read_with(cx, |t, _| t.type_ahead.buf.clone());
        tx.try_send(connected()).expect("queue");
        settle(cx);
        assert_eq!(wire.text(), String::from_utf8_lossy(&held));
        assert!(
            wire.text().ends_with('\r') && !held.is_empty(),
            "the keys typed while connecting: {:?}",
            wire.text()
        );
        let before = wire.text();
        type_line(&term, cx, "ls", false);
        settle(cx);
        assert_eq!(
            wire.text(),
            format!("{before}ls"),
            "later keys follow, nothing twice"
        );
        assert!(notes(&term, cx).is_empty());
    }

    /// SFTP-101 (R2 N2): from the press of "Open files as root" until it runs or has stopped, nothing typed or pasted
    /// into the terminal reaches the shell, also while no card is up: before the first one, and while sudo waits after
    /// a wrong password. The pane is out of multi-input for that time, and says why once.
    #[gpui::test]
    fn a_password_typed_between_sudos_questions_never_reaches_the_shell(cx: &mut TestAppContext) {
        let (term, wire, tx, cx) = pane(cx);
        tx.try_send(connected()).expect("queue");
        settle(cx);
        type_line(&term, cx, "a", false);
        let asked = myxterm_files::root::SudoAsked::default();
        let asking = asked.start();
        term.update(cx, |t, cx| t.set_sudo_asked(asked.clone(), cx));
        for _ in 0..2 {
            type_line(&term, cx, "hunter2", true);
            term.update(cx, |t, cx| t.pasted("hunter2", false, false, cx));
            // Something else about it changed; it still asks.
            term.update(cx, |t, cx| t.set_sudo_asked(asked.clone(), cx));
        }
        settle(cx);
        assert_eq!(wire.text(), "a");
        assert!(!term.read_with(cx, |t, cx| t.can_take_input(cx)));
        let said = notes(&term, cx);
        assert_eq!(said.len(), 1, "{said:?}");
        assert!(said[0].contains("sudo"), "{said:?}");

        // sudo gave up in the middle of a word: its rest and the Enter are held back too (check P3).
        drop(asking);
        type_line(&term, cx, "ter2", true);
        term.update(cx, |t, cx| t.set_sudo_asked(Default::default(), cx));
        type_line(&term, cx, "hunter2", true);
        settle(cx);
        assert_eq!(wire.text(), "a");
        let said = notes(&term, cx);
        assert_eq!(said.len(), 2, "{said:?}");
        assert!(said[1].contains("right after"), "{said:?}");

        std::thread::sleep(myxterm_files::root::TYPING_PAUSE);
        assert!(term.read_with(cx, |t, cx| t.can_take_input(cx)));
        type_line(&term, cx, "b", false);
        settle(cx);
        assert_eq!(wire.text(), "ab", "and nothing of it comes later");
    }

    /// BUG-226 (Fable FEWER_STEPS_R1, P3 M1): the link drops while `sudo systemctl restart app` is being typed. No
    /// letter of it, and not its Enter or a Tab, may reach the reconnect bar, on PROD or not; after a second of quiet
    /// R works, and on PROD the second R needs no pause.
    #[gpui::test]
    fn the_rest_of_a_typed_line_never_reconnects(cx: &mut TestAppContext) {
        use crate::reconnect::Ask::Reconnect;
        let (term, _wire, tx, cx) = pane(cx);
        tx.try_send(connected()).expect("queue");
        settle(cx);
        let link = |cx: &mut VisualTestContext| {
            term.read_with(cx, |t, _| (t.link.attempts(), t.link.armed()))
        };
        for prod in [false, true] {
            term.update(cx, |t, _| t.link.bind(None, prod));
            cx.simulate_keystrokes("s u d o space");
            term.update(cx, |t, cx| t.drop_for_test(cx));
            cx.run_until_parked();
            cx.simulate_keystrokes("r e s t a r t tab space r r n enter");
            assert_eq!(link(cx), (0, None), "prod {prod}");
            assert!(term.read_with(cx, |t, _| t.bar_guard.refused()));
            let on_bar = term.update_in(cx, |t, window, _| {
                t.bar_handles().iter().any(|h| h.is_focused(window))
            });
            assert!(!on_bar, "the line's Tab isn't a step to the buttons");
            // The bar hasn't been on screen for a second: even a single R is taken for typing.
            term.update(cx, |t, cx| {
                t.bar_guard = Default::default();
                cx.notify();
            });
            cx.run_until_parked();
            cx.simulate_keystrokes("r");
            assert_eq!(link(cx), (0, None), "prod {prod}");
        }
        // PROD: R, another letter, R is a word; R twice is the answer.
        term.update(cx, |t, _| t.age_bar_for_test());
        cx.simulate_keystrokes("r");
        assert_eq!(link(cx), (0, Some(Reconnect)));
        cx.simulate_keystrokes("m r");
        assert_eq!(link(cx), (0, None));
        term.update(cx, |t, _| t.age_bar_for_test());
        cx.simulate_keystrokes("r r");
        assert_eq!(link(cx), (1, None));
    }

    /// A letter typed while a button of the bar has the keyboard takes it back to the terminal, so the Enter that ends
    /// the line presses nothing.
    #[gpui::test]
    fn typing_leaves_the_bars_buttons(cx: &mut TestAppContext) {
        let (term, _wire, tx, cx) = pane(cx);
        tx.try_send(connected()).expect("queue");
        settle(cx);
        term.update(cx, |t, cx| t.drop_for_test(cx));
        cx.run_until_parked();
        term.update(cx, |t, _| t.age_bar_for_test());
        cx.simulate_keystrokes("tab");
        let on_bar = |cx: &mut VisualTestContext| {
            term.update_in(cx, |t, window, _| {
                t.bar_handles().iter().any(|h| h.is_focused(window))
            })
        };
        assert!(on_bar(cx), "a Tab after a pause reaches the buttons");
        cx.simulate_keystrokes("l s");
        assert!(!on_bar(cx));
        cx.simulate_keystrokes("enter");
        assert_eq!(term.read_with(cx, |t, _| t.link.attempts()), 0);
    }

    /// P3 M2: what is typed while a PROD pane reconnects is dropped and said, never kept for the new shell.
    #[gpui::test]
    fn a_reconnecting_prod_pane_keeps_no_keys(cx: &mut TestAppContext) {
        let (term, wire, tx, cx) = pane(cx);
        term.update(cx, |t, cx| {
            t.link.bind(None, true);
            t.link.dropped(None);
            t.link.begin();
            t.link.started();
            cx.notify();
        });
        type_line(&term, cx, "tart app", true);
        assert!(term.read_with(cx, |t, _| t.type_ahead.is_empty()));
        assert_eq!(notes(&term, cx), [prod_reconnect_type_ahead()]);
        tx.try_send(connected()).expect("queue");
        settle(cx);
        assert_eq!(wire.text(), "");
        // The rest of that line is no command of its own; after a pause, or a click, typing goes on.
        term.update(cx, |t, _| t.still_typing_for_test());
        type_line(&term, cx, "rm x", true);
        settle(cx);
        assert_eq!(wire.text(), "");
        term.update(cx, |t, _| {
            t.cut = t.cut.map(|c| c - 2 * crate::auth_card::TYPE_AHEAD_GRACE);
        });
        type_line(&term, cx, "ls", true);
        settle(cx);
        assert_eq!(wire.text(), "ls\r");
    }

    /// The same through the pane's own typing path, with the whole line (QA's `echo qa157`).
    #[gpui::test]
    fn a_whole_line_typed_while_connecting_is_sent_whole(cx: &mut TestAppContext) {
        let (term, wire, tx, cx) = pane(cx);
        type_line(&term, cx, "e", false);
        type_line(&term, cx, "cho qa157", true);
        settle(cx);
        assert_eq!(wire.text(), "");
        tx.try_send(connected()).expect("queue");
        settle(cx);
        assert_eq!(wire.text(), "echo qa157\r");
    }

    /// HOST_KEY_REPLACE_R1 test 16: neither the stop nor its confirm step resizes the terminal under the card.
    #[gpui::test]
    fn the_changed_key_card_never_resizes_the_terminal(cx: &mut TestAppContext) {
        const NEW: &str =
            "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl";
        let dir = crate::host_key_rule::TestDir::new();
        let file = dir.known_hosts(&format!("resize.lab.example {KEY}\n"));
        let (term, _wire, tx, cx) = pane(cx);
        settle(cx);
        let before = term.read_with(cx, |t, _| t.grid_size());
        let new = HostKey::from_openssh(NEW).expect("key");
        tx.try_send(Request::Failed(Failure::HostKey {
            hop: HopLabel {
                index: 0,
                count: 1,
                host: "resize.lab.example".into(),
                port: 22,
                user: "ops".into(),
            },
            stop: myxterm_sshterm::HardStop::Changed {
                expected: HostKey::from_openssh(KEY).expect("key").fingerprint(),
                algorithm: "ssh-ed25519".into(),
                got: new.fingerprint(),
                line: 1,
                presented: Some(Box::new(new)),
                certificate: None,
                files: vec![file],
            },
        }))
        .expect("queue");
        settle(cx);
        cx.simulate_mouse_move(point(px(1.0), px(1.0)), None, Modifiers::none());
        assert_eq!(term.read_with(cx, |t, _| t.grid_size()), before);
        cx.executor().advance_clock(Duration::from_millis(600));
        let at = cx.debug_bounds("hk-replace").expect("button").center();
        cx.simulate_click(at, Modifiers::none());
        settle(cx);
        cx.simulate_mouse_move(point(px(1.0), px(1.0)), None, Modifiers::none());
        assert!(cx.debug_bounds("hk-confirm").is_some(), "the confirm step");
        assert_eq!(term.read_with(cx, |t, _| t.grid_size()), before);
    }

    /// HOST_KEY_REPLACE_R1 M7, S1: "Replace key and connect" asks for the reconnect itself, on PROD too, without the
    /// bar's second press; the strip says so for the connection that follows it, and only for that one.
    #[gpui::test]
    fn replacing_a_key_reconnects_and_the_strip_says_so_for_that_connection(
        cx: &mut TestAppContext,
    ) {
        let (term, _wire, tx, cx) = pane(cx);
        term.update(cx, |t, cx| t.rebind_safety(true, Some("PROD".into()), cx));
        let asked = std::rc::Rc::new(std::cell::Cell::new(0));
        let n = asked.clone();
        let _sub = cx.update(|_, cx| {
            cx.subscribe(&term, move |_, ev: &TerminalEvent, _| {
                if matches!(ev, TerminalEvent::ReconnectRequested(_)) {
                    n.set(n.get() + 1);
                }
            })
        });
        let auth = term.read_with(cx, |t, _| t.auth.clone().expect("sign-in pane"));
        auth.update(cx, |_, cx| {
            cx.emit(crate::auth_card::AuthEvent::KeyReplaced)
        });
        cx.run_until_parked();
        assert_eq!(asked.get(), 1);
        let note = |cx: &mut VisualTestContext| {
            term.read_with(cx, |t, _| t.key_replaced_note().map(|n| n.text))
        };
        assert_eq!(note(cx), None, "not before that connection is up");
        // A second report can't ask twice while the first is under way.
        auth.update(cx, |_, cx| {
            cx.emit(crate::auth_card::AuthEvent::KeyReplaced)
        });
        cx.run_until_parked();
        assert_eq!(asked.get(), 1);
        tx.try_send(connected()).expect("queue");
        settle(cx);
        let text = note(cx).expect("the note");
        assert!(text.starts_with("host key replaced "), "{text}");
        assert_eq!(text.len(), "host key replaced 14:02".len());
        // The connection after it says nothing.
        term.update(cx, |t, _| {
            t.key_replaced = t.key_replaced.take().filter(|(_, up)| !up)
        });
        assert_eq!(note(cx), None);
    }

    /// Kept type-ahead is bounded: past 4 KiB keys are counted, not kept, and the pane says so.
    #[test]
    fn type_ahead_is_bounded() {
        let mut t = TypeAhead::default();
        for _ in 0..TypeAhead::MAX {
            t.hold(b"a");
        }
        t.hold(b"b");
        t.hold(b"\x1b[A");
        let (kept, over) = t.take();
        assert_eq!(kept.len(), TypeAhead::MAX);
        assert!(kept.iter().all(|b| *b == b'a'));
        assert_eq!(over, 2, "a character and an arrow key");
        assert!(t.is_empty());
        t.hold("é".as_bytes());
        assert_eq!(t.discard(), 1);
        assert!(t.is_empty());
    }

    /// FEWER_STEPS_R1 P4 in a whole pane, with the question as the engine asks it: a second after the card came up in
    /// an untouched pane, Enter trusts and saves. With a key pressed while connecting it never does.
    #[gpui::test]
    fn enter_trusts_a_first_key_in_an_untouched_pane(cx: &mut TestAppContext) {
        for touched in [false, true] {
            cx.update(|cx| cx.set_global(crate::host_key_rule::HostKeyRule::new(Some(&[]), false)));
            let (term, wire, tx, cx) = pane(cx);
            cx.update(|window, _| window.activate_window());
            cx.run_until_parked();
            if touched {
                cx.simulate_keystrokes("enter");
            }
            let (card, mut reply) = Card::for_test(
                ask(PromptKind::HostKey {
                    algorithm: "ssh-ed25519".into(),
                    fingerprint: "SHA256:test".into(),
                    authority: None,
                }),
                None,
                RememberOffer::None,
            );
            tx.try_send(Request::Card(card)).expect("queue");
            settle(cx);
            cx.executor().advance_clock(Duration::from_millis(1_100));
            cx.run_until_parked();
            let why = cx.debug_bounds("auth-key-pressed").is_some();
            assert_eq!(why, touched, "the card says why Enter does nothing");
            cx.simulate_keystrokes("enter");
            cx.run_until_parked();
            let trusted = matches!(reply.try_recv(), Ok(myxterm_sshterm::Reply::TrustAndSave));
            assert_eq!(trusted, !touched, "touched: {touched}");
            settle(cx);
            assert_eq!(wire.text(), "");
            drop(term);
        }
    }

    /// A sign-in card is inside the terminal, but Ctrl+C there has no program to go to: it copies the marked fingerprint,
    /// on PROD, too.
    #[gpui::test]
    fn ctrl_c_copies_from_a_card_on_prod(cx: &mut TestAppContext) {
        cx.update(crate::select_text::init);
        let (term, wire, tx, cx) = pane(cx);
        cx.update(|window, _| window.activate_window());
        term.update(cx, |t, cx| t.rebind_safety(true, Some("PROD".into()), cx));
        let (card, _reply) = Card::for_test(
            ask(PromptKind::HostKey {
                algorithm: "ssh-ed25519".into(),
                fingerprint: "SHA256:test".into(),
                authority: None,
            }),
            None,
            RememberOffer::None,
        );
        tx.try_send(Request::Card(card)).expect("queue");
        settle(cx);
        let auth = term.read_with(cx, |t, _| t.auth.clone().expect("sign-in pane"));
        cx.update(|window, cx| {
            let target = auth.read(cx).focus_target(cx).expect("the card is up");
            window.focus(&target, cx);
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let around = window.context_stack();
            let inside = |c: &gpui::KeyContext| c.contains(crate::select_text::PROD_TERMINAL);
            assert!(around.iter().any(inside), "a PROD terminal around it");
            crate::select_text::select_for_test("SHA256:test", window, cx)
        });
        cx.simulate_keystrokes(crate::platform::key("cmd-c", "ctrl-c"));
        cx.run_until_parked();
        let copied = cx.update(|_, cx| cx.read_from_clipboard().and_then(|i| i.text()));
        assert_eq!(copied.as_deref(), Some("SHA256:test"));
        assert_eq!(wire.text(), "");
    }

    /// REG-138 (BUG-083), the safety half (UI_SPEC §5, BUG-066): if any card comes up while connecting, what was
    /// typed before it is dropped for good: it reaches neither the card nor, after the sign-in, the shell. Keys typed
    /// into the terminal while the card is up don't either. The pane says how many characters were not sent.
    #[gpui::test]
    fn keys_typed_around_a_card_never_reach_the_card_or_the_shell(cx: &mut TestAppContext) {
        for kind in [
            PromptKind::Password,
            PromptKind::HostKey {
                algorithm: "ssh-ed25519".into(),
                fingerprint: "SHA256:test".into(),
                authority: None,
            },
        ] {
            let host_key = matches!(kind, PromptKind::HostKey { .. });
            let (term, wire, tx, cx) = pane(cx);
            type_line(&term, cx, "hunter2", true);
            let (card, reply) = Card::for_test(ask(kind), None, RememberOffer::None);
            tx.try_send(Request::Card(card)).expect("queue");
            settle(cx);
            let auth = term.read_with(cx, |t, _| t.auth.clone().expect("sign-in pane"));
            assert!(
                auth.read_with(cx, |a, _| a.needs_attention()),
                "the card is up"
            );
            // Typed into the terminal while the card waits.
            type_line(&term, cx, "yes", true);
            settle(cx);
            // Nothing typed reached the card: its fields are empty and it has no answer.
            let typed_into_card = auth.read_with(cx, |a, cx| a.card_has_text(cx));
            assert_eq!(typed_into_card, Some(false), "host key card: {host_key}");
            // The card goes (its answer is the card's own business), and the shell opens.
            drop(reply);
            tx.try_send(connected()).expect("queue");
            settle(cx);
            assert_eq!(
                wire.text(),
                "",
                "nothing typed around the card reaches the shell"
            );
            let n = notes(&term, cx);
            assert!(
                n.iter()
                    .any(|t| t.starts_with("8 typed characters were not sent")),
                "{n:?}"
            );
            // Once the shell is open, typing works as usual.
            type_line(&term, cx, "ls", false);
            settle(cx);
            assert_eq!(wire.text(), "ls");
        }
    }

    /// The card of a failed connection offers "Edit session…" for a saved session only.
    #[gpui::test]
    fn a_failure_card_offers_to_edit_a_saved_session(cx: &mut TestAppContext) {
        let (term, _wire, tx, cx) = pane(cx);
        let asked = std::rc::Rc::new(std::cell::Cell::new(0));
        let seen = asked.clone();
        let _sub = cx.update(|_, cx| {
            cx.subscribe(&term, move |_, ev: &TerminalEvent, _| {
                if matches!(ev, TerminalEvent::EditSession) {
                    seen.set(seen.get() + 1);
                }
            })
        });
        tx.try_send(Request::Failed(Failure::Other {
            message: "connection refused".into(),
            kind: myxterm_ssh::ErrorKind::Network,
            unreachable: true,
            agent_waiting: false,
        }))
        .expect("queue");
        settle(cx);
        assert!(cx.debug_bounds("auth-card").is_some());
        assert!(cx.debug_bounds("failure-edit").is_none(), "a typed host");
        term.update(cx, |t, cx| {
            t.set_saved(true, cx);
            cx.notify();
        });
        settle(cx);
        let b = cx.debug_bounds("failure-edit").expect("the button");
        cx.simulate_click(b.center(), Modifiers::none());
        assert_eq!(asked.get(), 1);
    }

    /// A failed attempt (connection refused, host key refused) drops what was typed; nothing is sent later.
    #[gpui::test]
    fn a_failed_attempt_drops_type_ahead(cx: &mut TestAppContext) {
        let (term, wire, tx, cx) = pane(cx);
        type_line(&term, cx, "uptime", false);
        tx.try_send(Request::Failed(Failure::Other {
            message: "connection refused".into(),
            kind: myxterm_ssh::ErrorKind::Network,
            unreachable: true,
            agent_waiting: false,
        }))
        .expect("queue");
        settle(cx);
        tx.try_send(connected()).expect("queue");
        settle(cx);
        assert_eq!(wire.text(), "");
        let n = notes(&term, cx);
        assert!(
            n.iter()
                .any(|t| t.starts_with("6 typed characters were not sent")),
            "{n:?}"
        );
    }

    fn sudo_target() -> crate::connect::SshTarget {
        let mut t = crate::connect::parse("ops@127.0.0.1").expect("target");
        t.options.remote_command = Some("sudo -i".into());
        t
    }

    /// BUILTIN_REMOTE_CMD_R1 M1: with a remote command, the first reader is that command (for `sudo -i`, a password
    /// prompt), so keys typed while connecting are never sent, even without a card.
    #[gpui::test]
    fn a_remote_command_never_gets_type_ahead(cx: &mut TestAppContext) {
        let (term, wire, tx, cx) = pane(cx);
        term.update(cx, |t, _| t.identity = Identity::Ssh(sudo_target()));
        type_line(&term, cx, "hunter2", true);
        settle(cx);
        tx.try_send(connected()).expect("queue");
        settle(cx);
        assert_eq!(wire.text(), "", "nothing typed early reaches the command");
        assert!(term.read_with(cx, |t, _| t.type_ahead.is_empty()));
        let n = notes(&term, cx);
        assert_eq!(
            n.iter()
                .filter(|t| **t == remote_command_type_ahead())
                .count(),
            1,
            "said once: {n:?}"
        );
        // Once open, and after a pause (BUG-279), typing goes to the command as usual.
        std::thread::sleep(crate::auth_card::TYPE_AHEAD_GRACE);
        type_line(&term, cx, "x", false);
        settle(cx);
        assert_eq!(wire.text(), "x");
    }

    /// BUILTIN_REMOTE_CMD_R1 M2: the pane names the command that runs instead of the login shell, and the note is a
    /// warning while the pane is PROD.
    #[test]
    fn the_pane_names_the_remote_command() {
        let id = Identity::Ssh(sudo_target());
        let n = initial_notes(&id);
        let note = n
            .iter()
            .find(|n| n.text.contains("instead of the login shell: sudo -i"))
            .expect("named");
        assert_eq!(note.level, NoteLevel::Info);
        assert_eq!(
            remote_command_note(&id, true).expect("note").level,
            NoteLevel::Warn
        );
        let plain = Identity::Ssh(crate::connect::parse("ops@127.0.0.1").expect("target"));
        assert!(remote_command_note(&plain, true).is_none());
        let mut blank = sudo_target();
        blank.options.remote_command = Some("  ".into());
        assert!(remote_command_note(&Identity::Ssh(blank), false).is_none());
        let mut long = sudo_target();
        long.options.remote_command = Some("y".repeat(300));
        let text = remote_command_note(&Identity::Ssh(long), false)
            .expect("note")
            .text;
        assert!(
            text.ends_with('…') && text.matches('y').count() == 120,
            "{text}"
        );
    }

    #[gpui::test]
    fn the_command_note_follows_prod(cx: &mut TestAppContext) {
        let (term, _wire, _tx, cx) = pane(cx);
        term.update(cx, |t, cx| {
            t.identity = Identity::Ssh(sudo_target());
            t.notes = initial_notes(&t.identity);
            t.bind_session(Some("s1".into()), true, None);
            let level = |t: &TerminalView| {
                t.notes
                    .iter()
                    .find(|n| n.text.contains("remote command"))
                    .map(|n| n.level)
            };
            assert_eq!(level(t), Some(NoteLevel::Warn));
            t.rebind_safety(false, None, cx);
            assert_eq!(level(t), Some(NoteLevel::Info));
        });
    }
}

/// Issue #175: the overlay scrollbar and Shift+PgUp / Shift+PgDn over the scrollback.
#[cfg(test)]
mod scrollbar_tests {
    use super::*;
    use gpui::{Modifiers, TestAppContext, VisualTestContext, point};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    #[test]
    fn no_scrollback_no_thumb() {
        assert_eq!(thumb_geometry(0, 30, 0, 600.0, SB_MIN_THUMB), None);
        assert!(!scrollbar_shown(false, 0, 0, &Scrollbar::default()));
    }

    #[test]
    fn thumb_is_the_visible_share_and_moves_with_the_offset() {
        // 30 rows over 90 lines of history: the thumb is a quarter of the track.
        let (top, h) = thumb_geometry(90, 30, 0, 600.0, SB_MIN_THUMB).expect("thumb");
        assert!((h - 150.0).abs() < 0.01, "{h}");
        assert!((top - 450.0).abs() < 0.01, "live: at the bottom ({top})");
        let (top, _) = thumb_geometry(90, 30, 90, 600.0, SB_MIN_THUMB).expect("thumb");
        assert!(top.abs() < 0.01, "oldest: at the top ({top})");
        let (top, _) = thumb_geometry(90, 30, 45, 600.0, SB_MIN_THUMB).expect("thumb");
        assert!((top - 225.0).abs() < 0.01, "half way ({top})");
    }

    #[test]
    fn a_full_scrollback_keeps_a_grabbable_thumb() {
        // 10 000 lines of history: the share would be under 2 px; the thumb keeps its minimum and stays in the track.
        for offset in [0, 5_000, 10_000, 99_999] {
            let (top, h) = thumb_geometry(10_000, 30, offset, 600.0, SB_MIN_THUMB).expect("thumb");
            assert_eq!(h, SB_MIN_THUMB);
            assert!(top >= 0.0 && top + h <= 600.0 + 0.01, "{offset}: {top}");
        }
        // A track shorter than the minimum: the thumb fills it.
        let (top, h) = thumb_geometry(100, 30, 0, 10.0, SB_MIN_THUMB).expect("thumb");
        assert_eq!((top, h), (0.0, 10.0));
    }

    #[test]
    fn dragging_the_thumb_maps_to_an_offset_and_clamps() {
        let (history, track) = (90, 600.0);
        let (_, h) = thumb_geometry(history, 30, 0, track, SB_MIN_THUMB).expect("thumb");
        assert_eq!(
            offset_for_thumb_top(history, 0.0, track, h),
            90,
            "top = oldest"
        );
        assert_eq!(
            offset_for_thumb_top(history, track - h, track, h),
            0,
            "bottom = live"
        );
        assert_eq!(offset_for_thumb_top(history, 225.0, track, h), 45);
        assert_eq!(
            offset_for_thumb_top(history, -500.0, track, h),
            90,
            "above the track"
        );
        assert_eq!(
            offset_for_thumb_top(history, 5_000.0, track, h),
            0,
            "below the track"
        );
        // The inverse of the geometry, for every offset.
        for offset in 0..=history {
            let (top, h) = thumb_geometry(history, 30, offset, track, SB_MIN_THUMB).expect("thumb");
            assert_eq!(offset_for_thumb_top(history, top, track, h), offset);
        }
        assert_eq!(offset_for_thumb_top(0, 10.0, track, h), 0);
        assert_eq!(offset_for_thumb_top(90, 0.0, 20.0, 24.0), 0, "no travel");
    }

    #[test]
    fn shown_only_on_the_primary_screen_and_while_relevant() {
        let idle = Scrollbar::default();
        assert!(
            !scrollbar_shown(false, 100, 0, &idle),
            "live and idle: hidden"
        );
        assert!(
            scrollbar_shown(false, 100, 5, &idle),
            "scrolled back: shown"
        );
        assert!(
            !scrollbar_shown(true, 100, 5, &idle),
            "never on the alt screen"
        );
        let hover = Scrollbar {
            hover: true,
            ..Default::default()
        };
        assert!(scrollbar_shown(false, 100, 0, &hover));
        let recent = Scrollbar {
            until: Some(std::time::Instant::now()),
            ..Default::default()
        };
        assert!(scrollbar_shown(false, 100, 0, &recent));
        assert!(!scrollbar_shown(true, 100, 0, &recent));
    }

    #[test]
    fn shift_page_keys_scroll_only_on_the_primary_screen() {
        let shift = Mods {
            shift: true,
            ..Default::default()
        };
        // Shift+Up / Shift+Down: a line, if chosen, and never on the alternate screen.
        for (on, up, down) in [
            (false, None, None),
            (true, Some(1), Some(-1)),
            (false, None, None),
        ] {
            set_shift_arrows(on);
            assert_eq!(scroll_key("up", shift, false, false, 30), up);
            assert_eq!(scroll_key("down", shift, false, false, 30), down);
            assert_eq!(scroll_key("up", shift, false, true, 30), None);
            assert_eq!(scroll_key("up", Mods::default(), false, false, 30), None);
        }
        assert_eq!(scroll_key("pageup", shift, false, false, 30), Some(30));
        assert_eq!(scroll_key("pagedown", shift, false, false, 30), Some(-30));
        assert_eq!(
            scroll_key("pageup", shift, false, true, 30),
            None,
            "alt screen"
        );
        assert_eq!(
            scroll_key("pageup", Mods::default(), false, false, 30),
            None
        );
        let ctrl_shift = Mods {
            ctrl: true,
            ..shift
        };
        assert_eq!(
            scroll_key("pageup", ctrl_shift, false, false, 30),
            None,
            "Ctrl+Shift+PgUp is the prompt jump"
        );
        assert_eq!(
            scroll_key("pageup", shift, true, false, 30),
            None,
            "⌘ chords"
        );
        for key in ["home", "end", "up", "a"] {
            assert_eq!(scroll_key(key, shift, false, false, 30), None, "{key}");
        }
    }

    /// What the remote end received.
    #[derive(Clone, Default)]
    pub(super) struct Wire(pub(super) Arc<Mutex<Vec<u8>>>);
    impl std::io::Write for Wire {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().expect("wire").extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    struct Host {
        term: Entity<TerminalView>,
    }
    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(self.term.clone())
        }
    }

    /// Keeps the remote end of the test stream open: nothing arrives from it.
    struct Idle(Mutex<Option<std::io::PipeWriter>>);
    impl myxterm_terminal::StreamControl for Idle {
        fn close(&self) {
            self.0.lock().map(|mut w| w.take()).ok();
        }
    }

    /// A focused stream pane showing `output` (seeded before the stream starts, so no reader thread runs into the
    /// test scheduler); what the pane sends lands in the wire.
    pub(super) fn pane<'a>(
        cx: &'a mut TestAppContext,
        output: &[u8],
    ) -> (Entity<TerminalView>, Wire, &'a mut VisualTestContext) {
        let (term, wire, _feed, cx) = pane_fed(cx, output);
        (term, wire, cx)
    }

    /// A test gets a program's process only when it allowed other threads (see `start_program`).
    #[cfg(all(unix, not(feature = "mac-app-store")))]
    #[gpui::test]
    fn a_real_program_needs_allow_parking(cx: &mut TestAppContext) {
        let open = |cx: &mut TestAppContext| {
            let cmd = myxterm_terminal::Command {
                program: Some("/bin/cat".into()),
                ..Default::default()
            };
            let shell = Identity::Local {
                shell: "cat".into(),
            };
            let pane = cx.update(|cx| TerminalView::open(cmd, shell, cx));
            pane.expect("a pane")
                .read_with(cx, |t, _| t.local_shell_pid())
        };
        assert_eq!(open(cx), None);
        cx.executor().allow_parking();
        assert!(open(cx).is_some());
    }

    /// Whether the test said that threads outside GPUI's scheduler work in it (`allow_parking`).
    pub(super) fn real_threads(cx: &gpui::App) -> bool {
        let executor = cx.background_executor();
        (executor.dispatcher().as_test()).is_none_or(|t| t.scheduler().parking_allowed())
    }

    /// A test stream: what the pane sends lands in the wire; what is written to the returned pipe end arrives as
    /// output after `output` (the reader is a real thread: [`settle`]).
    pub(super) fn test_stream() -> (StreamSpec, Wire, std::io::PipeWriter) {
        let wire = Wire::default();
        let (r, w) = std::io::pipe().expect("pipe");
        let feed = w.try_clone().expect("pipe clone");
        let control: Arc<dyn myxterm_terminal::StreamControl> = Arc::new(Idle(Mutex::new(Some(w))));
        let writer = wire.clone();
        let spec = StreamSpec {
            connecting: None,
            connect: Box::new(move || {
                Ok(myxterm_terminal::Stream {
                    reader: Box::new(r),
                    writer: Box::new(writer),
                    control,
                    banner: None,
                })
            }),
        };
        (spec, wire, feed)
    }

    /// [`pane`], plus the pipe end that feeds the pane more output.
    pub(super) fn pane_fed<'a>(
        cx: &'a mut TestAppContext,
        output: &[u8],
    ) -> (
        Entity<TerminalView>,
        Wire,
        std::io::PipeWriter,
        &'a mut VisualTestContext,
    ) {
        let (spec, wire, feed) = test_stream();
        let (host, cx) = cx.add_window_view(|window, cx| {
            let term = TerminalView::open_stream_seeded(
                spec,
                Identity::Telnet {
                    host: "127.0.0.1".into(),
                    port: 23,
                    via: None,
                },
                output,
                cx,
            )
            .expect("view");
            window.focus(&term.focus_handle(cx), cx);
            Host { term }
        });
        cx.simulate_resize(gpui::size(px(800.0), px(600.0)));
        // The window is in front, as the user's is (mouse reports need an active window).
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        let term = host.read_with(cx, |h, _| h.term.clone());
        (term, wire, feed, cx)
    }

    /// The session's reader and writer are real threads: give them time.
    pub(super) fn settle(cx: &mut VisualTestContext) {
        for _ in 0..20 {
            std::thread::sleep(Duration::from_millis(10));
            cx.run_until_parked();
        }
    }

    /// CONTAINERS_R1 M5: a folder that a shell in a container reports is not the host's, also when the container has the
    /// host's name; the pane keeps none, so Files can't follow it. The host's own shell is followed.
    #[gpui::test]
    fn a_folder_inside_a_container_is_not_the_hosts(cx: &mut TestAppContext) {
        for inside in [false, true] {
            let mut target = crate::connect::parse("ops@web-1").expect("target");
            target.container = inside.then(|| {
                Box::new(myxterm_containers::Place {
                    inside: myxterm_containers::Inside::Engine(
                        myxterm_containers::Engine::Docker,
                        myxterm_containers::Id::new(&"3f".repeat(32)).expect("an ID"),
                    ),
                    name: "nginx".into(),
                    what: myxterm_containers::What::Shell,
                })
            });
            let (spec, _wire, _feed) = test_stream();
            let (host, cx) = cx.add_window_view(|_, cx| Host {
                term: TerminalView::open_stream(spec, Identity::Ssh(target), cx).expect("view"),
            });
            let term = host.read_with(cx, |h, _| h.term.clone());
            term.update(cx, |t, cx| {
                let wd = myxterm_terminal::parse_osc7(b"file://web-1/etc").expect("a folder");
                t.folder_reported(wd, cx);
            });
            let cwd = term.read_with(cx, |t, _| t.cwd().map(|d| d.path.clone()));
            assert_eq!(cwd.as_deref(), (!inside).then_some("/etc"));
            let note = term.read_with(cx, |t, _| t.notes.first().map(|n| n.text.clone()));
            assert_eq!(note.is_some(), inside);
            assert!(
                !note.unwrap_or_default().contains("3f3f"),
                "not its raw command"
            );
        }
    }

    fn position(term: &Entity<TerminalView>, cx: &mut VisualTestContext) -> (usize, usize) {
        term.read_with(cx, |t, _| t.session.scroll_position())
    }

    pub(super) fn lines(n: usize) -> Vec<u8> {
        (1..=n)
            .map(|i| format!("{i}\r\n"))
            .collect::<String>()
            .into_bytes()
    }

    /// Shift+PgUp / Shift+PgDn page the view on the primary screen and send nothing to the remote; typing still
    /// returns the view to the bottom.
    #[gpui::test]
    fn shift_page_up_scrolls_the_primary_screen(cx: &mut TestAppContext) {
        let (term, wire, cx) = pane(cx, &lines(500));
        let rows = term.read_with(cx, |t, _| usize::from(t.session.size().rows));
        let (offset, history) = position(&term, cx);
        assert_eq!(offset, 0);
        assert!(history > rows, "history {history}");
        cx.simulate_keystrokes("shift-pageup");
        settle(cx);
        assert_eq!(position(&term, cx).0, rows, "one page back");
        cx.simulate_keystrokes("shift-pageup");
        settle(cx);
        assert_eq!(position(&term, cx).0, 2 * rows);
        cx.simulate_keystrokes("shift-pagedown");
        settle(cx);
        assert_eq!(position(&term, cx).0, rows);
        assert!(wire.0.lock().expect("wire").is_empty(), "nothing sent");
        // The bar shows while scrolled back.
        let shown = term.read_with(cx, |t, _| {
            let (o, h) = t.session.scroll_position();
            scrollbar_shown(t.session.alt_screen(), h, o, &t.sb)
        });
        assert!(shown);
        // Typing returns to the live bottom, as before.
        cx.simulate_keystrokes("enter");
        settle(cx);
        assert_eq!(position(&term, cx).0, 0, "input goes back to the bottom");
        assert_eq!(
            String::from_utf8_lossy(&wire.0.lock().expect("wire")),
            "\r",
            "only the Enter"
        );
    }

    /// The alternate screen (vim, less, htop): Shift+PgUp reaches the program unchanged (xterm's ESC [5;2~), the
    /// view stays put and no scrollbar is drawn.
    #[gpui::test]
    fn shift_page_up_passes_through_on_the_alt_screen(cx: &mut TestAppContext) {
        let mut out = lines(500);
        out.extend_from_slice(b"\x1b[?1049h");
        let (term, wire, cx) = pane(cx, &out);
        assert!(term.read_with(cx, |t, _| t.session.alt_screen()));
        cx.simulate_keystrokes("shift-pageup");
        settle(cx);
        assert_eq!(position(&term, cx).0, 0, "the view stays");
        assert_eq!(
            String::from_utf8_lossy(&wire.0.lock().expect("wire")),
            "\x1b[5;2~",
            "the program gets the key"
        );
        let shown = term.read_with(cx, |t, _| {
            let (o, h) = t.session.scroll_position();
            scrollbar_shown(t.session.alt_screen(), h, o, &t.sb)
        });
        assert!(!shown, "no scrollbar over vim or htop");
    }

    /// QA W-S-1: a fresh Windows tab (ConPTY's start-up frame: ED 2 on a blank screen, then the prompt) showed a
    /// full-height thumb at the right edge. No history, no scrollbar, also after the pane resizes.
    #[gpui::test]
    fn a_fresh_tab_has_no_scrollbar(cx: &mut TestAppContext) {
        let start =
            b"\x1b[?9001h\x1b[?1004h\x1b[?25l\x1b[2J\x1b[m\x1b[HPS C:\\Users\\qa> \x1b[?25h";
        let (term, _wire, cx) = pane(cx, start);
        let b = term.read_with(cx, |t, _| t.bounds.expect("laid out"));
        cx.simulate_mouse_move(
            point(b.right() - px(4.0), b.center().y),
            None,
            Modifiers::none(),
        );
        settle(cx);
        let shown = |term: &Entity<TerminalView>, cx: &mut VisualTestContext| {
            term.read_with(cx, |t, _| {
                let (o, h) = t.session.scroll_position();
                (h, scrollbar_shown(t.session.alt_screen(), h, o, &t.sb))
            })
        };
        assert_eq!(shown(&term, cx), (0, false), "pointer at the edge");
        cx.simulate_resize(gpui::size(px(640.0), px(300.0)));
        settle(cx);
        assert_eq!(shown(&term, cx), (0, false), "after a shrink");
    }

    /// QA (build 6704788): press on the thumb, move in steps, release. Every step up scrolls back, every step down
    /// forward, the thumb follows the pointer, and the release ends the drag (a later move scrolls nothing).
    #[gpui::test]
    fn dragging_the_thumb_in_steps_scrolls_both_ways(cx: &mut TestAppContext) {
        let (term, _wire, cx) = pane(cx, &lines(500));
        let (b, rows) = term.read_with(cx, |t, _| {
            (t.bounds.expect("laid out"), t.session.size().rows)
        });
        let x = b.right() - px(4.0);
        cx.simulate_mouse_move(point(x, b.center().y), None, Modifiers::none());
        settle(cx);
        let (offset, history) = position(&term, cx);
        assert_eq!(offset, 0);
        let (top, track) = term.read_with(cx, |t, _| t.sb_track().expect("track"));
        let (t_top, h) = thumb_geometry(history, rows, offset, track, SB_MIN_THUMB).expect("thumb");
        let mut y = top + t_top + h / 2.0;
        cx.simulate_mouse_down(point(x, px(y)), MouseButton::Left, Modifiers::none());
        assert!(
            term.read_with(cx, |t, _| t.sb.drag.is_some()),
            "the press grabs the thumb"
        );
        let mut last = 0;
        for step in 0..5 {
            y -= 20.0;
            cx.simulate_mouse_move(point(x, px(y)), MouseButton::Left, Modifiers::none());
            let now = position(&term, cx).0;
            assert!(now > last, "step {step} up: {last} -> {now}");
            last = now;
        }
        for step in 0..3 {
            y += 20.0;
            cx.simulate_mouse_move(point(x, px(y)), MouseButton::Left, Modifiers::none());
            let now = position(&term, cx).0;
            assert!(now < last, "step {step} down: {last} -> {now}");
            last = now;
        }
        cx.simulate_mouse_up(point(x, px(y)), MouseButton::Left, Modifiers::none());
        assert!(term.read_with(cx, |t, _| t.sb.drag.is_none()), "released");
        cx.simulate_mouse_move(point(x, px(y - 100.0)), None, Modifiers::none());
        assert_eq!(position(&term, cx).0, last, "no drag after the release");
    }

    /// QA (build 6704788): a held drag where the pointer moves are reported without the button (macOS posts
    /// `mouseMoved`, not `mouseDragged`, for input injected that way; remote-input paths can do the same). The thumb
    /// must still follow until the button is released; the release still ends it.
    #[gpui::test]
    fn the_thumb_follows_moves_that_do_not_report_the_button(cx: &mut TestAppContext) {
        let (term, _wire, cx) = pane(cx, &lines(500));
        let (b, rows) = term.read_with(cx, |t, _| {
            (t.bounds.expect("laid out"), t.session.size().rows)
        });
        let x = b.right() - px(4.0);
        cx.simulate_mouse_move(point(x, b.center().y), None, Modifiers::none());
        let (offset, history) = position(&term, cx);
        let (top, track) = term.read_with(cx, |t, _| t.sb_track().expect("track"));
        let (t_top, h) = thumb_geometry(history, rows, offset, track, SB_MIN_THUMB).expect("thumb");
        let mut y = top + t_top + h / 2.0;
        cx.simulate_mouse_down(point(x, px(y)), MouseButton::Left, Modifiers::none());
        let mut last = 0;
        for step in 0..4 {
            y -= 25.0;
            cx.simulate_mouse_move(point(x, px(y)), None, Modifiers::none());
            let now = position(&term, cx).0;
            assert!(now > last, "step {step} up: {last} -> {now}");
            last = now;
        }
        y += 25.0;
        cx.simulate_mouse_move(point(x, px(y)), None, Modifiers::none());
        let now = position(&term, cx).0;
        assert!(now < last, "down: {last} -> {now}");
        last = now;
        cx.simulate_mouse_up(point(x, px(y)), MouseButton::Left, Modifiers::none());
        assert!(term.read_with(cx, |t, _| t.sb.drag.is_none()), "released");
        cx.simulate_mouse_move(point(x, px(y - 100.0)), None, Modifiers::none());
        assert_eq!(position(&term, cx).0, last, "no drag after the release");
    }

    /// Dragging the thumb to the top of the track shows the oldest line; a click on the track pages toward it; the
    /// grid keeps its columns and rows while the bar shows and widens.
    #[gpui::test]
    fn the_thumb_drags_and_the_track_pages(cx: &mut TestAppContext) {
        let (term, _wire, cx) = pane(cx, &lines(500));
        let (b, grid, rows) = term.read_with(cx, |t, _| {
            let s = t.session.size();
            (t.bounds.expect("laid out"), (s.cols, s.rows), s.rows)
        });
        let x = b.right() - px(4.0);
        // Pointer near the edge: the bar shows (and nothing about the grid changes).
        cx.simulate_mouse_move(point(x, b.center().y), None, Modifiers::none());
        settle(cx);
        assert!(term.read_with(cx, |t, _| t.sb.hover));
        // A click on the track above the thumb (live: the thumb is at the bottom) pages back.
        cx.simulate_click(point(x, b.top() + px(10.0)), Modifiers::none());
        settle(cx);
        assert_eq!(position(&term, cx).0, usize::from(rows));
        // Drag the thumb to the very top: the oldest line.
        let (offset, history) = position(&term, cx);
        let (top, track) = term.read_with(cx, |t, _| t.sb_track().expect("track"));
        let (t_top, h) = thumb_geometry(history, rows, offset, track, SB_MIN_THUMB).expect("thumb");
        let grab = point(x, px(top + t_top + h / 2.0));
        cx.simulate_mouse_down(grab, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(
            point(x, b.top() - px(200.0)),
            MouseButton::Left,
            Modifiers::none(),
        );
        cx.simulate_mouse_up(
            point(x, b.top() - px(200.0)),
            MouseButton::Left,
            Modifiers::none(),
        );
        settle(cx);
        assert_eq!(position(&term, cx).0, history, "dragged to the top");
        assert!(term.read_with(cx, |t, _| t.sb.drag.is_none()), "released");
        assert!(
            term.read_with(cx, |t, _| t.session.selection_text().is_none()),
            "the bar's press starts no selection"
        );
        // Back to the bottom by dragging down past the track.
        let (offset, history) = position(&term, cx);
        let (t_top, h) = thumb_geometry(history, rows, offset, track, SB_MIN_THUMB).expect("thumb");
        cx.simulate_mouse_down(
            point(x, px(top + t_top + h / 2.0)),
            MouseButton::Left,
            Modifiers::none(),
        );
        cx.simulate_mouse_move(
            point(x, b.bottom() + px(200.0)),
            MouseButton::Left,
            Modifiers::none(),
        );
        cx.simulate_mouse_up(
            point(x, b.bottom() + px(200.0)),
            MouseButton::Left,
            Modifiers::none(),
        );
        settle(cx);
        assert_eq!(position(&term, cx).0, 0);
        let after = term.read_with(cx, |t, _| {
            let s = t.session.size();
            (s.cols, s.rows)
        });
        assert_eq!(after, grid, "the overlay never resizes the terminal");
    }
}

/// Mouse reporting in a real pane (TERM-102, issue #220, REG-156): what mc, htop, vim and tmux receive, and what
/// Shift keeps local (REG-041).
#[cfg(test)]
mod mouse_report_tests {
    use super::scrollbar_tests::{Wire, lines, pane, pane_fed, settle, test_stream};
    use super::*;
    use gpui::{Modifiers, ScrollDelta, TestAppContext, VisualTestContext, point};

    /// The centre of grid cell (col, row), 0-based, in window px.
    pub(super) fn at(
        term: &Entity<TerminalView>,
        cx: &mut VisualTestContext,
        col: f32,
        row: f32,
    ) -> Point<Pixels> {
        at_x(term, cx, col + 0.5, row)
    }

    /// A point `x` cell widths from the grid's left edge (2.25: the left half of the third cell), in the middle of
    /// `row`, in window px. A selection end takes a cell in or leaves it out by the half it is on (issue #365).
    pub(super) fn at_x(
        term: &Entity<TerminalView>,
        cx: &mut VisualTestContext,
        x: f32,
        row: f32,
    ) -> Point<Pixels> {
        term.read_with(cx, |t, _| {
            let b = t.bounds.expect("laid out");
            point(
                b.origin.x + t.pad.0 + t.cell.0 * x,
                b.origin.y + t.pad.1 + t.cell.1 * (row + 0.5),
            )
        })
    }

    /// A left-button drag from `from` to `to` with `mods`; the selected text after it.
    fn drag(
        term: &Entity<TerminalView>,
        cx: &mut VisualTestContext,
        from: Point<Pixels>,
        to: Point<Pixels>,
        mods: Modifiers,
    ) -> Option<String> {
        cx.simulate_mouse_move(from, None, mods);
        cx.simulate_mouse_down(from, MouseButton::Left, mods);
        cx.simulate_mouse_move(to, MouseButton::Left, mods);
        cx.simulate_mouse_up(to, MouseButton::Left, mods);
        settle(cx);
        term.read_with(cx, |t, _| t.session.selection_text())
    }

    /// Issue #365: dragging upward keeps the first character of the top line (the press and the pointer each use
    /// the half of the cell they are on); downward, a single cell, past the line's end and a block (Alt) too.
    #[gpui::test]
    fn a_selection_dragged_upward_keeps_the_first_character(cx: &mut TestAppContext) {
        let (term, wire, cx) = pane(cx, b"hello world\r\nsecond line");
        let none = Modifiers::none();
        // Up within the top line, from the right half of the 'o' to the left half of the 'h'.
        let (from, to) = (at_x(&term, cx, 4.75, 0.0), at_x(&term, cx, 0.25, 0.0));
        assert_eq!(drag(&term, cx, from, to, none).as_deref(), Some("hello"));
        // Up across lines.
        let (from, to) = (at_x(&term, cx, 3.25, 1.0), at_x(&term, cx, 0.25, 0.0));
        assert_eq!(
            drag(&term, cx, from, to, none).as_deref(),
            Some("hello world\nsec")
        );
        // Down, as before.
        let (from, to) = (at_x(&term, cx, 0.25, 0.0), at_x(&term, cx, 2.75, 1.0));
        assert_eq!(
            drag(&term, cx, from, to, none).as_deref(),
            Some("hello world\nsec")
        );
        // One cell: across its middle it is in, within one half nothing is.
        let (from, to) = (at_x(&term, cx, 0.25, 0.0), at_x(&term, cx, 0.75, 0.0));
        assert_eq!(drag(&term, cx, from, to, none).as_deref(), Some("h"));
        let (from, to) = (at_x(&term, cx, 0.75, 0.0), at_x(&term, cx, 0.25, 0.0));
        assert_eq!(drag(&term, cx, from, to, none).as_deref(), Some("h"));
        let (from, to) = (at_x(&term, cx, 0.1, 0.0), at_x(&term, cx, 0.4, 0.0));
        assert_eq!(drag(&term, cx, from, to, none), None);
        // Past the right edge of the grid: the rest of the line.
        let b = term.read_with(cx, |t, _| t.bounds.expect("laid out"));
        let from = at_x(&term, cx, 6.25, 0.0);
        let to = point(b.right() + px(50.0), from.y);
        assert_eq!(drag(&term, cx, from, to, none).as_deref(), Some("world"));
        // A block (Alt-drag) up and to the left keeps its top-left cell.
        let alt = Modifiers {
            alt: true,
            ..Modifiers::none()
        };
        let (from, to) = (at_x(&term, cx, 2.75, 1.0), at_x(&term, cx, 0.25, 0.0));
        assert_eq!(drag(&term, cx, from, to, alt).as_deref(), Some("hel\nsec"));
        assert_eq!(sent(&wire), "", "nothing reached the program");
    }

    fn sent(wire: &Wire) -> String {
        String::from_utf8_lossy(&std::mem::take(&mut *wire.0.lock().expect("wire"))).into_owned()
    }

    fn shift() -> Modifiers {
        Modifiers {
            shift: true,
            ..Modifiers::none()
        }
    }

    fn wheel(cx: &mut VisualTestContext, pos: Point<Pixels>, lines: f32, modifiers: Modifiers) {
        cx.simulate_event(ScrollEvent {
            position: pos,
            delta: ScrollDelta::Lines(point(0.0, lines)),
            modifiers,
            ..Default::default()
        });
    }

    fn scrolled(term: &Entity<TerminalView>, cx: &mut VisualTestContext) -> usize {
        term.read_with(cx, |t, _| t.session.scroll_position().0)
    }

    fn tick(cx: &mut VisualTestContext, n: usize) {
        for _ in 0..n {
            cx.executor().advance_clock(AUTOSCROLL_TICK);
            cx.run_until_parked();
        }
    }

    /// REG-188 (BUG-131, issue #275): the autoscroll step is 0 over the grid, one line just past either edge, one
    /// more for every two rows farther, never more than AUTOSCROLL_MAX_LINES; up is positive (into the scrollback).
    #[test]
    fn autoscroll_steps_grow_with_the_distance_past_the_edge() {
        let (grid_h, cell) = (24.0 * 16.0, 16.0);
        assert_eq!(autoscroll_lines(0.0, grid_h, cell), 0);
        assert_eq!(autoscroll_lines(grid_h / 2.0, grid_h, cell), 0);
        assert_eq!(autoscroll_lines(grid_h, grid_h, cell), 0);
        assert_eq!(autoscroll_lines(-1.0, grid_h, cell), 1);
        assert_eq!(autoscroll_lines(-31.0, grid_h, cell), 1);
        assert_eq!(autoscroll_lines(-33.0, grid_h, cell), 2);
        assert_eq!(autoscroll_lines(-6.5 * cell, grid_h, cell), 4);
        assert_eq!(autoscroll_lines(grid_h + 1.0, grid_h, cell), -1);
        assert_eq!(autoscroll_lines(grid_h + 6.5 * cell, grid_h, cell), -4);
        assert_eq!(
            autoscroll_lines(-10_000.0, grid_h, cell),
            AUTOSCROLL_MAX_LINES
        );
        assert_eq!(
            autoscroll_lines(grid_h + 10_000.0, grid_h, cell),
            -AUTOSCROLL_MAX_LINES
        );
        assert_eq!(autoscroll_lines(f32::NEG_INFINITY, grid_h, cell), 0);
        assert_eq!(autoscroll_lines(-5.0, grid_h, 0.0), 0);
    }

    /// REG-188 (BUG-131, issue #275): a selection dragged above the grid (over the strip, then outside the window)
    /// scrolls the view into the scrollback once per tick and extends past one screen; back over the grid it stops,
    /// and the release ends the timer. Nothing reaches the program.
    #[gpui::test]
    fn a_selection_dragged_above_the_grid_scrolls_into_the_scrollback(cx: &mut TestAppContext) {
        let (term, wire, cx) = pane(cx, &lines(200));
        settle(cx);
        let rows = term.read_with(cx, |t, _| t.grid_size().1);
        let (top, cell_h) = term.read_with(cx, |t, _| {
            (t.bounds.expect("laid out").origin.y + t.pad.1, t.cell.1)
        });
        let p = at(&term, cx, 1.0, f32::from(rows) - 2.0);
        cx.simulate_mouse_move(p, None, Modifiers::none());
        cx.simulate_mouse_down(p, MouseButton::Left, Modifiers::none());
        assert!(
            term.read_with(cx, |t, _| t.autoscroll.is_none()),
            "over the grid: no timer"
        );
        cx.simulate_mouse_move(
            point(p.x, top - px(1.0)),
            MouseButton::Left,
            Modifiers::none(),
        );
        assert!(
            term.read_with(cx, |t, _| t.autoscroll.is_some()),
            "past the top edge: the timer runs"
        );
        assert_eq!(
            scrolled(&term, cx),
            0,
            "nothing scrolls before the first tick"
        );
        tick(cx, 4);
        assert_eq!(
            scrolled(&term, cx),
            4,
            "one line per tick just past the edge"
        );
        // Farther away (outside the window): bigger steps.
        cx.simulate_mouse_move(
            point(p.x, top - cell_h * 6.5),
            MouseButton::Left,
            Modifiers::none(),
        );
        tick(cx, 2);
        assert_eq!(
            scrolled(&term, cx),
            12,
            "four lines per tick 6.5 rows past the edge"
        );
        let text = term
            .read_with(cx, |t, _| t.session.selection_text())
            .expect("a selection");
        assert!(
            text.lines().count() > usize::from(rows),
            "the selection reaches past one screen: {} lines",
            text.lines().count()
        );
        let first_visible = term.read_with(cx, |t, _| {
            t.session.snapshot(&t.palette).lines[0]
                .text
                .trim_end()
                .to_owned()
        });
        // It starts on the top visible row (at the pointer's column: an upward drag begins after that cell).
        let first = text.lines().next().map(str::trim_end).unwrap_or_default();
        assert!(
            !first.is_empty() && first_visible.ends_with(first),
            "{first:?} is on the top row {first_visible:?}"
        );
        // Back over the grid: the next tick scrolls nothing and ends the timer.
        let inside = at(&term, cx, 1.0, 3.0);
        cx.simulate_mouse_move(inside, MouseButton::Left, Modifiers::none());
        tick(cx, 3);
        assert_eq!(scrolled(&term, cx), 12);
        assert!(
            term.read_with(cx, |t, _| t.autoscroll.is_none()),
            "back inside: timer ended"
        );
        // Out again, then released: the release ends the timer at once.
        cx.simulate_mouse_move(
            point(p.x, top - px(1.0)),
            MouseButton::Left,
            Modifiers::none(),
        );
        assert!(term.read_with(cx, |t, _| t.autoscroll.is_some()));
        cx.simulate_mouse_up(
            point(p.x, top - px(1.0)),
            MouseButton::Left,
            Modifiers::none(),
        );
        assert!(term.read_with(cx, |t, _| t.autoscroll.is_none() && !t.is_selecting()));
        let at_release = scrolled(&term, cx);
        tick(cx, 3);
        assert_eq!(
            scrolled(&term, cx),
            at_release,
            "nothing scrolls after the release"
        );
        assert_eq!(sent(&wire), "", "nothing reached the program");
    }

    /// REG-188 (BUG-131, issue #275): scrolled back, a selection dragged below the grid scrolls toward the live
    /// bottom; losing focus mid-drag stops the timer.
    #[gpui::test]
    fn a_selection_dragged_below_the_grid_scrolls_down_and_stops_on_blur(cx: &mut TestAppContext) {
        let (term, _wire, cx) = pane(cx, &lines(200));
        settle(cx);
        let p = at(&term, cx, 1.0, 1.0);
        wheel(cx, p, 30.0, Modifiers::none());
        assert_eq!(scrolled(&term, cx), 30);
        let rows = term.read_with(cx, |t, _| t.grid_size().1);
        let bottom = term.read_with(cx, |t, _| {
            t.bounds.expect("laid out").origin.y + t.pad.1 + t.cell.1 * f32::from(rows)
        });
        cx.simulate_mouse_move(p, None, Modifiers::none());
        cx.simulate_mouse_down(p, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(
            point(p.x, bottom + px(1.0)),
            MouseButton::Left,
            Modifiers::none(),
        );
        tick(cx, 5);
        assert_eq!(
            scrolled(&term, cx),
            25,
            "one line per tick toward the live bottom"
        );
        cx.update(|window, cx| window.blur(cx));
        cx.run_until_parked();
        assert!(
            term.read_with(cx, |t, _| t.autoscroll.is_none()),
            "blur ends the timer"
        );
        tick(cx, 5);
        assert_eq!(scrolled(&term, cx), 25, "nothing scrolls after blur");
    }

    /// REG-189 (BUG-131, issue #275): Shift+click extends the selection there is (also one started by a plain
    /// click and scrolled away from), while a program has the mouse: Shift keeps the mouse local, nothing is sent.
    #[gpui::test]
    fn shift_click_extends_the_selection(cx: &mut TestAppContext) {
        let mut out = lines(200);
        out.extend_from_slice(b"\x1b[?1002h\x1b[?1006h");
        let (term, wire, cx) = pane(cx, &out);
        settle(cx);
        let rows = term.read_with(cx, |t, _| t.grid_size().1);
        // The left half of the first cell: the selection starts at the line's first character (issue #365).
        let p = at_x(&term, cx, 0.25, 0.0);
        // Scrolled back 50 lines (Shift+wheel: the program has the mouse), click the first visible line.
        wheel(cx, p, 50.0, shift());
        let first = term.read_with(cx, |t, _| {
            t.session.snapshot(&t.palette).lines[0]
                .text
                .trim_end()
                .to_owned()
        });
        cx.simulate_mouse_move(p, None, shift());
        cx.simulate_mouse_down(p, MouseButton::Left, shift());
        cx.simulate_mouse_up(p, MouseButton::Left, shift());
        assert!(term.read_with(cx, |t, _| t.session.has_selection()));
        // Back down to the live bottom, then Shift+click the last row's line.
        wheel(cx, p, -50.0, shift());
        assert_eq!(scrolled(&term, cx), 0);
        let q = at(&term, cx, 2.0, f32::from(rows) - 2.0);
        cx.simulate_mouse_move(q, None, shift());
        cx.simulate_mouse_down(q, MouseButton::Left, shift());
        cx.simulate_mouse_up(q, MouseButton::Left, shift());
        settle(cx);
        let text = term
            .read_with(cx, |t, _| t.session.selection_text())
            .expect("extended");
        assert_eq!(text.lines().next().map(str::trim_end), Some(first.as_str()));
        assert!(
            text.lines().count() > usize::from(rows) + 40,
            "{} lines",
            text.lines().count()
        );
        assert_eq!(sent(&wire), "", "nothing reached the program");
        // Shift with a double-click still selects a word instead of extending.
        cx.simulate_event(MouseDownEvent {
            position: q,
            button: MouseButton::Left,
            modifiers: shift(),
            click_count: 2,
            first_mouse: false,
        });
        cx.simulate_mouse_up(q, MouseButton::Left, shift());
        let word = term.read_with(cx, |t, _| t.session.selection_text());
        assert!(
            word.as_deref().is_some_and(|w| w.lines().count() == 1),
            "a double-click selects a word: {word:?}"
        );
    }

    /// mc over SSH (issue #220): 1002 + 1006 on the alternate screen. A click, a drag across cells and the release
    /// arrive as SGR reports, 1-based; the click starts no local selection; the wheel sends 64/65 per line.
    #[gpui::test]
    fn mc_gets_sgr_clicks_drags_and_the_wheel(cx: &mut TestAppContext) {
        let (term, wire, cx) = pane(cx, b"\x1b[?1049h\x1b[?1000h\x1b[?1002h\x1b[?1006h");
        let p = at(&term, cx, 4.0, 2.0);
        cx.simulate_mouse_move(p, None, Modifiers::none());
        cx.simulate_mouse_down(p, MouseButton::Left, Modifiers::none());
        // Within the same cell: no motion report.
        cx.simulate_mouse_move(
            p + point(px(1.0), px(1.0)),
            MouseButton::Left,
            Modifiers::none(),
        );
        let q = at(&term, cx, 6.0, 2.0);
        cx.simulate_mouse_move(q, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(q, MouseButton::Left, Modifiers::none());
        settle(cx);
        assert_eq!(sent(&wire), "\x1b[<0;5;3M\x1b[<32;7;3M\x1b[<0;7;3m");
        assert!(
            !term.read_with(cx, |t, _| t.is_selecting()),
            "no local selection"
        );
        assert_eq!(term.read_with(cx, |t, _| t.session.selection_text()), None);
        wheel(cx, q, 2.0, Modifiers::none());
        wheel(cx, q, -1.0, Modifiers::none());
        settle(cx);
        assert_eq!(sent(&wire), "\x1b[<64;7;3M\x1b[<64;7;3M\x1b[<65;7;3M");
        // Alt/Option and Control reach the program as Meta (8) and Control (16).
        let alt = Modifiers {
            alt: true,
            ..Modifiers::none()
        };
        cx.simulate_mouse_down(p, MouseButton::Left, alt);
        cx.simulate_mouse_up(p, MouseButton::Left, alt);
        settle(cx);
        assert_eq!(sent(&wire), "\x1b[<8;5;3M\x1b[<8;5;3m");
    }

    /// Issue #391: a right click opens the pane's menu only when the right button is free: "Paste with the mouse"
    /// gives it nothing and no program asked for the mouse. A paste or copy setting and a program keep it.
    #[gpui::test]
    fn a_right_click_asks_for_the_menu_only_when_the_button_is_free(cx: &mut TestAppContext) {
        use crate::app_settings::MousePaste;
        let menus = |term: &Entity<TerminalView>, cx: &mut gpui::VisualTestContext| {
            let got = std::rc::Rc::new(std::cell::Cell::new(0usize));
            let sink = got.clone();
            cx.update(|_, cx| {
                cx.subscribe(term, move |_, ev: &TerminalEvent, _| {
                    if matches!(ev, TerminalEvent::ContextMenu { .. }) {
                        sink.set(sink.get() + 1);
                    }
                })
                .detach()
            });
            got
        };
        let (term, wire, cx) = pane(cx, b"");
        let got = menus(&term, cx);
        let p = at(&term, cx, 1.0, 1.0);
        for (choice, opens) in [
            (MousePaste::Off, true),
            (MousePaste::MiddleClick, true),
            (MousePaste::RightClick, false),
            (MousePaste::Both, false),
            (MousePaste::RightCopyPaste, false),
        ] {
            let _setting = MousePasteInTest::set(choice);
            let before = got.get();
            cx.simulate_mouse_down(p, MouseButton::Right, Modifiers::none());
            cx.simulate_mouse_up(p, MouseButton::Right, Modifiers::none());
            settle(cx);
            assert_eq!(got.get() - before, usize::from(opens), "{choice:?}");
        }
        // A program with the mouse gets the button, and no menu opens.
        let (term, wire2, cx) = pane(cx, b"\x1b[?1000h\x1b[?1006h");
        let got = menus(&term, cx);
        let _setting = MousePasteInTest::set(MousePaste::Off);
        let p = at(&term, cx, 0.0, 0.0);
        cx.simulate_mouse_down(p, MouseButton::Right, Modifiers::none());
        cx.simulate_mouse_up(p, MouseButton::Right, Modifiers::none());
        settle(cx);
        assert_eq!(got.get(), 0);
        assert_eq!(sent(&wire2), "\x1b[<2;1;1M\x1b[<2;1;1m");
        let _ = wire;
    }

    /// Issue #391: the pointer over terminal text.
    #[test]
    fn the_pointer_is_text_unless_a_link_a_program_or_the_setting_says_otherwise() {
        use gpui::CursorStyle;
        assert_eq!(pointer_style(false, false, true), CursorStyle::IBeam);
        assert_eq!(pointer_style(false, false, false), CursorStyle::Arrow);
        assert_eq!(pointer_style(false, true, true), CursorStyle::Arrow);
        assert_eq!(pointer_style(true, true, true), CursorStyle::PointingHand);
        assert_eq!(pointer_style(true, false, false), CursorStyle::PointingHand);
    }

    /// TERM-152: a middle click pastes the primary selection only where nobody gave that button the clipboard.
    #[test]
    fn the_middle_click_belongs_to_the_clipboard_or_the_selection() {
        use crate::app_settings::MousePaste::*;
        for s in [Off, RightClick, RightCopyPaste] {
            assert!(middle_is_primary(s, true) && !middle_is_primary(s, false));
        }
        assert!(!middle_is_primary(MiddleClick, true) && !middle_is_primary(Both, true));
    }

    /// What was selected comes back through the paste guard; the clipboard is neither read nor changed.
    #[cfg(target_os = "linux")]
    #[gpui::test]
    fn a_selection_is_pasted_with_the_middle_button(cx: &mut TestAppContext) {
        let (term, wire, cx) = pane(cx, b"uptime now\r\n");
        cx.update(|_, cx| cx.write_to_clipboard(ClipboardItem::new_string("clip".into())));
        let (from, to) = (at(&term, cx, 0.0, 0.0), at(&term, cx, 6.0, 0.0));
        let none = Modifiers::none();
        cx.simulate_mouse_move(from, None, none);
        cx.simulate_mouse_down(from, MouseButton::Left, none);
        cx.simulate_mouse_move(to, MouseButton::Left, none);
        cx.simulate_mouse_up(to, MouseButton::Left, none);
        let selected = term
            .read_with(cx, |t, _| t.session.selection_text())
            .expect("selected");
        cx.simulate_mouse_down(to, MouseButton::Middle, none);
        cx.simulate_mouse_up(to, MouseButton::Middle, none);
        settle(cx);
        assert_eq!(sent(&wire), selected);
        let clip = cx.update(|_, cx| cx.read_from_clipboard().and_then(|i| i.text()));
        assert_eq!(clip.as_deref(), Some("clip"));
        // Several lines wait for Enter as any paste does.
        cx.update(|_, cx| cx.write_to_primary(ClipboardItem::new_string("a\nb\n".into())));
        cx.simulate_mouse_down(to, MouseButton::Middle, none);
        cx.simulate_mouse_up(to, MouseButton::Middle, none);
        settle(cx);
        assert_eq!(sent(&wire), "");
        assert!(
            term.read_with(cx, |t, _| t.pending_paste_for_test())
                .is_some()
        );
    }

    /// Right and middle buttons go to the program while it has the mouse (mc's menus, tmux), whatever the
    /// "Paste with the mouse" setting; released outside the pane, the release is still reported (at the edge).
    #[gpui::test]
    fn right_and_middle_go_to_the_program(cx: &mut TestAppContext) {
        let (term, wire, cx) = pane(cx, b"\x1b[?1049h\x1b[?1000h\x1b[?1006h");
        let p = at(&term, cx, 0.0, 0.0);
        cx.simulate_mouse_move(p, None, Modifiers::none());
        cx.simulate_mouse_down(p, MouseButton::Right, Modifiers::none());
        cx.simulate_mouse_up(p, MouseButton::Right, Modifiers::none());
        cx.simulate_mouse_down(p, MouseButton::Middle, Modifiers::none());
        cx.simulate_mouse_up(p, MouseButton::Middle, Modifiers::none());
        settle(cx);
        assert_eq!(
            sent(&wire),
            "\x1b[<2;1;1M\x1b[<2;1;1m\x1b[<1;1;1M\x1b[<1;1;1m"
        );
        // 1000 reports no motion; a release far outside lands on the grid's last cell.
        let (cols, rows) = term.read_with(cx, |t, _| t.grid_size());
        let b = term.read_with(cx, |t, _| t.bounds.expect("laid out"));
        cx.simulate_mouse_down(p, MouseButton::Left, Modifiers::none());
        let mid = at(&term, cx, 3.0, 3.0);
        cx.simulate_mouse_move(mid, MouseButton::Left, Modifiers::none());
        let out = point(b.right() + px(300.0), b.bottom() + px(300.0));
        cx.simulate_mouse_up(out, MouseButton::Left, Modifiers::none());
        settle(cx);
        assert_eq!(sent(&wire), format!("\x1b[<0;1;1M\x1b[<0;{cols};{rows}m"));
    }

    /// REG-041: with tracking on, Shift keeps the mouse local: Shift+drag selects and sends nothing, Shift+wheel
    /// scrolls the local scrollback and sends nothing.
    #[gpui::test]
    fn shift_keeps_selection_and_scrollback_local(cx: &mut TestAppContext) {
        // A program on the primary screen that asked for the mouse, with scrollback above it.
        let mut out = lines(200);
        out.extend_from_slice(b"\x1b[?1002h\x1b[?1006h");
        let (term, wire, cx) = pane(cx, &out);
        let p = at(&term, cx, 0.0, 1.0);
        let q = at(&term, cx, 5.0, 3.0);
        cx.simulate_mouse_move(p, None, shift());
        cx.simulate_mouse_down(p, MouseButton::Left, shift());
        assert!(
            term.read_with(cx, |t, _| t.is_selecting()),
            "Shift+press selects"
        );
        cx.simulate_mouse_move(q, MouseButton::Left, shift());
        cx.simulate_mouse_up(q, MouseButton::Left, shift());
        settle(cx);
        assert!(
            term.read_with(cx, |t, _| t.session.selection_text())
                .is_some()
        );
        wheel(cx, q, 3.0, shift());
        settle(cx);
        assert_eq!(term.read_with(cx, |t, _| t.session.scroll_position().0), 3);
        assert_eq!(sent(&wire), "", "nothing reached the program");
        // Scrolled back, the mouse is local without Shift too: the wheel scrolls back to the live bottom...
        wheel(cx, q, -3.0, Modifiers::none());
        settle(cx);
        assert_eq!(term.read_with(cx, |t, _| t.session.scroll_position().0), 0);
        assert_eq!(sent(&wire), "");
        // ...where the program has the mouse again.
        wheel(cx, q, -1.0, Modifiers::none());
        settle(cx);
        assert_eq!(sent(&wire), "\x1b[<65;6;4M");
    }

    /// The default encoding (1000 without 1006): `CSI M` and three bytes, release as button 3; 1003 reports a move
    /// with no button (35) once per cell.
    #[gpui::test]
    fn default_encoding_and_any_motion(cx: &mut TestAppContext) {
        let (term, wire, cx) = pane(cx, b"\x1b[?1049h\x1b[?1003h");
        let p = at(&term, cx, 1.0, 0.0);
        cx.simulate_mouse_move(p, None, Modifiers::none());
        cx.simulate_mouse_move(p + point(px(1.0), px(0.0)), None, Modifiers::none());
        cx.simulate_mouse_down(p, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(p, MouseButton::Left, Modifiers::none());
        settle(cx);
        // 32+35 = 'C', col 2 → 34 = '"', row 1 → '!'; press 32+0 = ' '; release 32+3 = '#'.
        assert_eq!(sent(&wire), "\x1b[MC\"!\x1b[M \"!\x1b[M#\"!");
    }

    /// The wheel on the alternate screen without tracking (less, man): cursor keys while 1007 is on (SS3 form under
    /// DECCKM), nothing once the program turns 1007 off.
    #[gpui::test]
    fn alternate_scroll_sends_cursor_keys_while_1007_is_on(cx: &mut TestAppContext) {
        let (term, wire, cx) = pane(cx, b"\x1b[?1049h");
        let p = at(&term, cx, 2.0, 2.0);
        cx.simulate_mouse_move(p, None, Modifiers::none());
        wheel(cx, p, 2.0, Modifiers::none());
        wheel(cx, p, -1.0, Modifiers::none());
        settle(cx);
        assert_eq!(sent(&wire), "\x1b[A\x1b[A\x1b[B");
        let (term, wire, cx) = pane(cx, b"\x1b[?1049h\x1b[?1h");
        let p = at(&term, cx, 2.0, 2.0);
        cx.simulate_mouse_move(p, None, Modifiers::none());
        wheel(cx, p, 1.0, Modifiers::none());
        settle(cx);
        assert_eq!(sent(&wire), "\x1bOA");
        let (term, wire, cx) = pane(cx, b"\x1b[?1049h\x1b[?1007l");
        let p = at(&term, cx, 2.0, 2.0);
        cx.simulate_mouse_move(p, None, Modifiers::none());
        wheel(cx, p, 1.0, Modifiers::none());
        settle(cx);
        assert_eq!(sent(&wire), "");
    }

    /// No program asked for the mouse: everything stays as before (selection, no bytes sent).
    #[gpui::test]
    fn without_tracking_the_mouse_selects_as_before(cx: &mut TestAppContext) {
        let (term, wire, cx) = pane(cx, b"hello world");
        // From the left half of the first cell to the right half of the fifth (issue #365: the halves count).
        let p = at_x(&term, cx, 0.25, 0.0);
        let q = at_x(&term, cx, 4.75, 0.0);
        cx.simulate_mouse_move(p, None, Modifiers::none());
        cx.simulate_mouse_down(p, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(q, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(q, MouseButton::Left, Modifiers::none());
        settle(cx);
        assert_eq!(
            term.read_with(cx, |t, _| t.session.selection_text())
                .as_deref(),
            Some("hello")
        );
        assert_eq!(sent(&wire), "");
    }

    /// PROD (UI_SPEC §5): a right click the program asked for is its own input, not a paste, so it is reported;
    /// Shift+right-click is the local paste button and stays refused with the usual note, sending nothing.
    #[gpui::test]
    fn prod_keeps_mouse_paste_off(cx: &mut TestAppContext) {
        set_mouse_paste(crate::app_settings::MousePaste::Both);
        let (term, wire, cx) = pane(cx, b"\x1b[?1049h\x1b[?1000h\x1b[?1006h");
        term.update(cx, |t, cx| t.rebind_safety(true, Some("PROD".into()), cx));
        let p = at(&term, cx, 0.0, 0.0);
        cx.simulate_mouse_move(p, None, shift());
        cx.simulate_mouse_down(p, MouseButton::Right, shift());
        cx.simulate_mouse_up(p, MouseButton::Right, shift());
        settle(cx);
        assert_eq!(sent(&wire), "", "no paste, no report");
        assert_eq!(
            term.read_with(cx, |t, _| t.break_note.clone()),
            Some(prod_paste_note(cfg!(target_os = "macos")))
        );
        cx.simulate_mouse_down(p, MouseButton::Right, Modifiers::none());
        cx.simulate_mouse_up(p, MouseButton::Right, Modifiers::none());
        settle(cx);
        assert_eq!(sent(&wire), "\x1b[<2;1;1M\x1b[<2;1;1m");
    }
    /// Issue #344: with "Right: copy or paste", a program that asked for the mouse (mc, tmux) still gets the right
    /// button: nothing is copied or pasted, and the selection stays.
    #[gpui::test]
    fn right_copy_paste_leaves_the_button_to_a_program_that_asked(cx: &mut TestAppContext) {
        let _setting = MousePasteInTest::set(crate::app_settings::MousePaste::RightCopyPaste);
        let (term, wire, cx) = pane(cx, b"hello world\r\n\x1b[?1000h\x1b[?1006h");
        cx.update(|_, cx| cx.write_to_clipboard(ClipboardItem::new_string("kept".into())));
        term.update(cx, |t, _| {
            t.session
                .selection_start(0, 0, CellSide::Left, SelectKind::Simple);
            t.session.selection_update(4, 0, CellSide::Right);
        });
        let p = at(&term, cx, 0.0, 1.0);
        cx.simulate_mouse_move(p, None, Modifiers::none());
        cx.simulate_mouse_down(p, MouseButton::Right, Modifiers::none());
        cx.simulate_mouse_up(p, MouseButton::Right, Modifiers::none());
        settle(cx);
        assert_eq!(sent(&wire), "\x1b[<2;1;2M\x1b[<2;1;2m");
        assert_eq!(
            cx.update(|_, cx| cx.read_from_clipboard().and_then(|i| i.text()))
                .as_deref(),
            Some("kept")
        );
        assert_eq!(
            term.read_with(cx, |t, _| t.session.selection_text())
                .as_deref(),
            Some("hello")
        );
    }

    /// Two panes side by side in one window, A focused; what each sends lands in its own wire.
    struct Two {
        a: Entity<TerminalView>,
        b: Entity<TerminalView>,
    }
    impl Render for Two {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .flex()
                .child(div().flex_1().min_w_0().h_full().child(self.a.clone()))
                .child(div().flex_1().min_w_0().h_full().child(self.b.clone()))
        }
    }

    #[allow(clippy::type_complexity)]
    fn two_panes<'a>(
        cx: &'a mut TestAppContext,
        out_a: &[u8],
        out_b: &[u8],
    ) -> (
        Entity<TerminalView>,
        Wire,
        Entity<TerminalView>,
        Wire,
        &'a mut VisualTestContext,
    ) {
        let (spec_a, wire_a, _) = test_stream();
        let (spec_b, wire_b, _) = test_stream();
        let id = || Identity::Telnet {
            host: "127.0.0.1".into(),
            port: 23,
            via: None,
        };
        let (host, cx) = cx.add_window_view(|window, cx| {
            let a = TerminalView::open_stream_seeded(spec_a, id(), out_a, cx).expect("a");
            let b = TerminalView::open_stream_seeded(spec_b, id(), out_b, cx).expect("b");
            window.focus(&a.focus_handle(cx), cx);
            Two { a, b }
        });
        cx.simulate_resize(gpui::size(px(1200.0), px(600.0)));
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        let (a, b) = host.read_with(cx, |h, _| (h.a.clone(), h.b.clone()));
        (a, wire_a, b, wire_b, cx)
    }

    fn focused(term: &Entity<TerminalView>, cx: &mut VisualTestContext) -> bool {
        cx.update(|window, cx| term.read(cx).focus.is_focused(window))
    }

    const TRACK: &[u8] = b"\x1b[?1049h\x1b[?1002h\x1b[?1006h";

    /// Review F1: a right press reported to the program in an unfocused pane focuses that pane first, so the next
    /// key goes to the same host as the click. Review F4: outside PROD, the focusing click itself is reported.
    #[gpui::test]
    fn a_reported_right_click_focuses_its_pane_and_keys_follow(cx: &mut TestAppContext) {
        let (a, wire_a, b, wire_b, cx) = two_panes(cx, b"", TRACK);
        assert!(focused(&a, cx));
        let p = at(&b, cx, 0.0, 0.0);
        cx.simulate_mouse_move(p, None, Modifiers::none());
        cx.simulate_mouse_down(p, MouseButton::Right, Modifiers::none());
        cx.simulate_mouse_up(p, MouseButton::Right, Modifiers::none());
        settle(cx);
        assert!(focused(&b, cx), "the right press focused its pane");
        assert_eq!(sent(&wire_b), "\x1b[<2;1;1M\x1b[<2;1;1m");
        cx.simulate_keystrokes("x");
        settle(cx);
        assert_eq!(sent(&wire_b), "x", "the key goes where the click went");
        assert_eq!(sent(&wire_a), "");
    }

    /// Review F4 decision: the click that moves focus into a PROD pane only focuses it; its drag and release are
    /// swallowed (no report, no selection). The next click is reported.
    #[gpui::test]
    fn the_click_that_focuses_a_prod_pane_only_focuses(cx: &mut TestAppContext) {
        let (a, wire_a, b, wire_b, cx) = two_panes(cx, b"", TRACK);
        b.update(cx, |t, cx| t.rebind_safety(true, Some("PROD".into()), cx));
        let p = at(&b, cx, 2.0, 1.0);
        let q = at(&b, cx, 5.0, 1.0);
        cx.simulate_mouse_move(p, None, Modifiers::none());
        cx.simulate_mouse_down(p, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(q, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(q, MouseButton::Left, Modifiers::none());
        settle(cx);
        assert!(focused(&b, cx));
        assert!(!focused(&a, cx));
        assert_eq!(
            sent(&wire_b),
            "",
            "the focusing click is not reported in PROD"
        );
        assert!(!b.read_with(cx, |t, _| t.is_selecting()));
        assert_eq!(b.read_with(cx, |t, _| t.session.selection_text()), None);
        cx.simulate_mouse_down(p, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(p, MouseButton::Left, Modifiers::none());
        settle(cx);
        assert_eq!(sent(&wire_b), "\x1b[<0;3;2M\x1b[<0;3;2m");
        // A right click into the unfocused PROD pane is swallowed the same way.
        let fh = a.read_with(cx, |t, _| t.focus.clone());
        cx.update(|window, cx| window.focus(&fh, cx));
        cx.simulate_mouse_down(p, MouseButton::Right, Modifiers::none());
        cx.simulate_mouse_up(p, MouseButton::Right, Modifiers::none());
        settle(cx);
        assert!(focused(&b, cx));
        assert_eq!(sent(&wire_b), "");
        assert_eq!(sent(&wire_a), "");
    }

    /// Review F2: a held press whose release this pane won't see (focus went to another pane, as on a tab switch)
    /// ends with its release at the last cell; later moves are never taken for a drag.
    #[gpui::test]
    fn a_held_press_ends_with_its_release_on_blur(cx: &mut TestAppContext) {
        let (a, wire_a, b, _wire_b, cx) = two_panes(cx, TRACK, b"");
        let p = at(&a, cx, 2.0, 1.0);
        cx.simulate_mouse_move(p, None, Modifiers::none());
        cx.simulate_mouse_down(p, MouseButton::Left, Modifiers::none());
        settle(cx);
        assert_eq!(sent(&wire_a), "\x1b[<0;3;2M");
        let fh = b.read_with(cx, |t, _| t.focus.clone());
        cx.update(|window, cx| window.focus(&fh, cx));
        settle(cx);
        assert_eq!(
            sent(&wire_a),
            "\x1b[<0;3;2m",
            "the release goes out on blur"
        );
        // The button "still down" (its release lost): moves over A report nothing.
        let pt = at(&a, cx, 6.0, 3.0);

        cx.simulate_mouse_move(pt, MouseButton::Left, Modifiers::none());
        let pt = at(&a, cx, 7.0, 3.0);

        cx.simulate_mouse_move(pt, None, Modifiers::none());
        let pt = at(&a, cx, 7.0, 3.0);

        cx.simulate_mouse_up(pt, MouseButton::Left, Modifiers::none());
        settle(cx);
        assert_eq!(sent(&wire_a), "");
    }

    /// Review F2 and F3: the window going to the background ends a held press with its release, and a window in
    /// the background reports no motion (1003) and no wheel.
    #[gpui::test]
    fn the_window_going_to_the_background_ends_a_press(cx: &mut TestAppContext) {
        let (term, wire, cx) = pane(cx, b"\x1b[?1049h\x1b[?1003h\x1b[?1006h");
        let p = at(&term, cx, 2.0, 1.0);
        cx.simulate_mouse_move(p, None, Modifiers::none());
        cx.simulate_mouse_down(p, MouseButton::Left, Modifiers::none());
        settle(cx);
        assert_eq!(sent(&wire), "\x1b[<35;3;2M\x1b[<0;3;2M");
        cx.deactivate_window();
        settle(cx);
        assert_eq!(sent(&wire), "\x1b[<0;3;2m");
        let pt = at(&term, cx, 6.0, 3.0);

        cx.simulate_mouse_move(pt, None, Modifiers::none());
        let pt = at(&term, cx, 6.0, 3.0);

        wheel(cx, pt, 1.0, Modifiers::none());
        settle(cx);
        assert_eq!(sent(&wire), "", "nothing from a window in the background");
    }

    /// Review F2: the program turning tracking off mid-drag ends the drag; nothing more is reported.
    #[gpui::test]
    fn a_drag_ends_when_the_program_stops_tracking(cx: &mut TestAppContext) {
        let (term, wire, mut feed, cx) = pane_fed(cx, TRACK);
        let p = at(&term, cx, 2.0, 1.0);
        cx.simulate_mouse_move(p, None, Modifiers::none());
        cx.simulate_mouse_down(p, MouseButton::Left, Modifiers::none());
        settle(cx);
        assert_eq!(sent(&wire), "\x1b[<0;3;2M");
        // The reader thread delivers this output: not deterministic for the scheduler, so allowed here.
        cx.executor().allow_parking();
        std::io::Write::write_all(&mut feed, b"\x1b[?1002l").expect("feed");
        settle(cx);
        assert!(!term.read_with(cx, |t, _| t.session.mouse_mode().reporting()));
        let q = at(&term, cx, 6.0, 1.0);
        cx.simulate_mouse_move(q, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(q, MouseButton::Left, Modifiers::none());
        settle(cx);
        assert_eq!(sent(&wire), "");
        assert_eq!(term.read_with(cx, |t, _| t.mouse_held), None);
    }

    /// Review F3: an unfocused pane reports no motion (1003) and no wheel; clicking it first makes it the pane.
    #[gpui::test]
    fn an_unfocused_pane_reports_no_motion_or_wheel(cx: &mut TestAppContext) {
        let (_a, wire_a, b, wire_b, cx) = two_panes(cx, b"", b"\x1b[?1049h\x1b[?1003h\x1b[?1006h");
        let p = at(&b, cx, 1.0, 1.0);
        cx.simulate_mouse_move(p, None, Modifiers::none());
        let pt = at(&b, cx, 2.0, 1.0);

        cx.simulate_mouse_move(pt, None, Modifiers::none());
        wheel(cx, p, 2.0, Modifiers::none());
        settle(cx);
        assert_eq!(
            sent(&wire_b),
            "",
            "nothing from the pane the user is not in"
        );
        cx.simulate_mouse_down(p, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(p, MouseButton::Left, Modifiers::none());
        let pt = at(&b, cx, 4.0, 1.0);

        cx.simulate_mouse_move(pt, None, Modifiers::none());
        wheel(cx, p, 1.0, Modifiers::none());
        settle(cx);
        assert_eq!(
            sent(&wire_b),
            "\x1b[<0;2;2M\x1b[<0;2;2m\x1b[<35;5;2M\x1b[<64;2;2M"
        );
        assert_eq!(sent(&wire_a), "");
    }

    /// Review F5: with the input lock set, or while a transfer owns the wire, the mouse stays local: a drag selects
    /// without Shift and nothing is taken for the program.
    #[gpui::test]
    fn the_input_lock_and_a_transfer_keep_the_mouse_local(cx: &mut TestAppContext) {
        for transfer in [false, true] {
            let mut out = b"hello world\r\n".to_vec();
            out.extend_from_slice(b"\x1b[?1002h\x1b[?1006h");
            let (term, wire, cx) = pane(cx, &out);
            term.update(cx, |t, _| {
                if transfer {
                    t.session.raw_writer().own_wire(true);
                } else {
                    t.session
                        .input_lock()
                        .store(true, std::sync::atomic::Ordering::SeqCst);
                }
            });
            let p = at_x(&term, cx, 0.25, 0.0);
            let q = at_x(&term, cx, 4.75, 0.0);
            cx.simulate_mouse_move(p, None, Modifiers::none());
            cx.simulate_mouse_down(p, MouseButton::Left, Modifiers::none());
            cx.simulate_mouse_move(q, MouseButton::Left, Modifiers::none());
            cx.simulate_mouse_up(q, MouseButton::Left, Modifiers::none());
            settle(cx);
            assert_eq!(
                term.read_with(cx, |t, _| t.session.selection_text())
                    .as_deref(),
                Some("hello"),
                "transfer {transfer}"
            );
            assert_eq!(term.read_with(cx, |t, _| t.mouse_held), None);
            assert_eq!(sent(&wire), "", "transfer {transfer}");
        }
    }

    fn press_release_wheel(cx: &mut VisualTestContext, p: Point<Pixels>) {
        cx.simulate_mouse_move(p, None, Modifiers::none());
        cx.simulate_mouse_down(p, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(p, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_down(p, MouseButton::Right, Modifiers::none());
        cx.simulate_mouse_up(p, MouseButton::Right, Modifiers::none());
        wheel(cx, p, 1.0, Modifiers::none());
        settle(cx);
    }

    /// Issue #226: the paste card shows the text it is about to send, in a scrolling box of bounded height, and the
    /// terminal keeps its size (an overlay never resizes it). A 500-line paste draws no taller a card than a short one
    /// and sends nothing before Enter.
    #[gpui::test]
    fn the_paste_card_previews_the_text_in_a_bounded_box(cx: &mut TestAppContext) {
        let (term, wire, cx) = pane(cx, b"");
        let grid = term.read_with(cx, |t, _| t.grid_size());
        let text: String = (1..=500).map(|i| format!("echo line {i}\n")).collect();
        term.update(cx, |t, cx| t.paste_text(Some(text), cx));
        settle(cx);
        let card = cx.debug_bounds("pane-card").expect("paste card drawn");
        let preview = cx
            .debug_bounds("paste-preview")
            .expect("the preview is on the card");
        assert!(card.contains(&preview.center()), "{card:?} {preview:?}");
        assert!(
            preview.size.height <= px(202.0),
            "bounded: {:?}",
            preview.size
        );
        assert_eq!(term.read_with(cx, |t, _| t.grid_size()), grid, "no resize");
        let shown = term.read_with(cx, |t, _| {
            t.pending_paste
                .as_ref()
                .map(|p| (p.preview.lines.len(), p.preview.more_lines))
        });
        assert_eq!(
            shown,
            Some((
                crate::paste_guard::PREVIEW_LINES,
                500 - crate::paste_guard::PREVIEW_LINES
            ))
        );
        assert_eq!(sent(&wire), "", "nothing before Enter");
        cx.simulate_keystrokes("escape");
        settle(cx);
        assert!(
            cx.debug_bounds("paste-preview").is_none(),
            "gone with the card"
        );
        assert_eq!(sent(&wire), "", "and nothing after Esc");
    }

    /// Review F6: a press, a right press and a wheel turn on an overlay drawn over the grid are never reported to
    /// the program under it: the find bar, the link plate (which can cover the link it describes) and the paste
    /// card. (The link card shares the paste card's element; the sign-in card and ZMODEM card occlude too.)
    #[gpui::test]
    fn overlays_over_the_grid_are_never_reported(cx: &mut TestAppContext) {
        // The find bar.
        let (term, wire, cx) = pane(cx, TRACK);
        cx.dispatch_action(Find);
        settle(cx);
        let bar = cx.debug_bounds("find-bar").expect("find bar drawn");
        press_release_wheel(cx, bar.center());
        assert_eq!(sent(&wire), "", "find bar");
        drop(term);

        // The paste card (the same element as the link card): the pane is busy, and the card occludes.
        let (term, wire, cx) = pane(cx, TRACK);
        term.update(cx, |t, cx| t.paste_text(Some("one\ntwo".into()), cx));
        settle(cx);
        let card = cx.debug_bounds("pane-card").expect("paste card drawn");
        press_release_wheel(cx, card.center());
        assert_eq!(sent(&wire), "", "paste card");
        drop(term);

        // The link plate over a link on the bottom row, with the pointer on both. The link comes through the live
        // stream (its target goes through the link table; seeded output bypasses it), so the reader thread runs.
        let (term, wire, mut feed, cx) = pane_fed(cx, b"\x1b[?1002h\x1b[?1006h");
        cx.executor().allow_parking();
        std::io::Write::write_all(
            &mut feed,
            b"\x1b[999;1H\x1b]8;;https://example.com/\x07example-link-text\x1b]8;;\x07",
        )
        .expect("feed");
        settle(cx);
        let rows = term.read_with(cx, |t, _| t.grid_size().1);
        let p = at(&term, cx, 3.0, f32::from(rows - 1));
        cx.simulate_mouse_move(p, None, Modifiers::none());
        cx.simulate_mouse_move(p + point(px(1.0), px(0.0)), None, Modifiers::none());
        settle(cx);
        assert!(
            term.read_with(cx, |t, _| t.hover_link.is_some()),
            "the link is hovered"
        );
        let plate = cx.debug_bounds("link-plate").expect("plate drawn");
        assert!(
            plate.contains(&p),
            "the plate covers the pointer: {plate:?} {p:?}"
        );
        press_release_wheel(cx, p);
        assert_eq!(sent(&wire), "", "link plate");
    }

    /// A program's own output through the live stream (the reader thread runs), then the terminal's replies to its
    /// queries are dropped, so only what the mouse sends is on the wire afterwards. The feed stays open: closing it
    /// ends the session.
    fn run_program<'a>(
        cx: &'a mut TestAppContext,
        chunks: &[&[u8]],
    ) -> (
        Entity<TerminalView>,
        Wire,
        std::io::PipeWriter,
        &'a mut VisualTestContext,
    ) {
        let (term, wire, mut feed, cx) = pane_fed(cx, b"$ ");
        cx.executor().allow_parking();
        for chunk in chunks {
            std::io::Write::write_all(&mut feed, chunk).expect("feed");
        }
        settle(cx);
        sent(&wire);
        (term, wire, feed, cx)
    }

    /// tmux 3.4 attaching: smcup, its queries, every mouse mode off, focus events.
    const TMUX_ATTACH: &[u8] = b"\x1b[?1049h\x1b[22;0;0t\x1b[H\x1b[2J\x1b[?1h\x1b=\x1b[?12l\x1b[?25h\
\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1006l\x1b[?1005l\x1b[?2004h\x1b[>c\x1b[>q\x1b[?2026$p\x1b[c\x1b[18t\
\x1b[14t\x1b]10;?\x1b\\\x1b]11;?\x1b\\\x1b[?1004h";
    /// `set -g mouse on` (tty_update_mode), inside a synchronized update.
    const TMUX_MOUSE_ON: &[u8] =
        b"\x1b[?2026h\x1b[?1006l\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1006h\x1b[?1000h\x1b[?1002h\x1b[?2026l";

    /// QA B27 W-11 / L-5: tmux with `mouse on` and a pane with 300 lines of output. tmux's own bytes (3.4, and with
    /// 3.6's colour-scheme request) leave 1000 + 1002 and SGR on; a click and then the wheel over the pane reach
    /// tmux as `ESC [ < 64 ; x ; y M` (up: tmux's WheelUpPane enters copy mode) and 65 (down), one per line, with
    /// no modifier bits (tmux binds only the plain WheelUpPane by default).
    #[gpui::test]
    fn tmux_with_mouse_on_gets_the_wheel(cx: &mut TestAppContext) {
        for scheme in [&b""[..], &b"\x1b[?2031h\x1b[?996n"[..]] {
            let mut out = b"\x1b[1;23r\x1b[23;1H".to_vec();
            out.extend_from_slice(&lines(300));
            out.extend_from_slice(b"\x1b[r");
            let (term, wire, _feed, cx) =
                run_program(cx, &[TMUX_ATTACH, scheme, TMUX_MOUSE_ON, &out]);
            let m = term.read_with(cx, |t, _| t.session.mouse_mode());
            assert_eq!(
                (m.tracking, m.encoding, m.alt_screen, m.display_offset),
                (mouse::Tracking::Drag, mouse::Encoding::Sgr, true, 0)
            );
            let p = at(&term, cx, 4.0, 2.0);
            cx.simulate_mouse_move(p, None, Modifiers::none());
            cx.simulate_mouse_down(p, MouseButton::Left, Modifiers::none());
            cx.simulate_mouse_up(p, MouseButton::Left, Modifiers::none());
            wheel(cx, p, 3.0, Modifiers::none());
            settle(cx);
            assert_eq!(
                sent(&wire),
                "\x1b[<0;5;3M\x1b[<0;5;3m\x1b[<64;5;3M\x1b[<64;5;3M\x1b[<64;5;3M"
            );
            // The wheel alone over another cell, in small steps (a precise wheel): one report per whole line.
            let q = at(&term, cx, 10.0, 5.0);
            cx.simulate_mouse_move(q, None, Modifiers::none());
            for _ in 0..3 {
                wheel(cx, q, -0.4, Modifiers::none());
            }
            settle(cx);
            assert_eq!(sent(&wire), "\x1b[<65;11;6M");
        }
    }

    /// QA B27 W-8 / L-5: mc 4.8.33's own startup bytes (smcup toggled, `CSI ? 1001 s`, 1002, 1006, bracketed paste)
    /// leave button tracking and SGR on; the wheel over a panel reaches mc as 64/65 reports. (mc moves only the
    /// active panel, and ignores a wheel report that carries a modifier bit.)
    #[gpui::test]
    fn mc_startup_bytes_get_the_wheel(cx: &mut TestAppContext) {
        let mc: &[u8] = b"\x1b[?1049h\x1b[?1049l\x1b[?1001s\x1b[?1002h\x1b[?1006h\x1b[?2004h\x1b[?1049h\x1b[?1h\
\x1b=\x1b[H\x1b[2Jpanels";
        let (term, wire, _feed, cx) = run_program(cx, &[mc]);
        let m = term.read_with(cx, |t, _| t.session.mouse_mode());
        assert_eq!(
            (m.tracking, m.encoding, m.alt_screen),
            (mouse::Tracking::Drag, mouse::Encoding::Sgr, true)
        );
        let p = at(&term, cx, 9.0, 7.0);
        cx.simulate_mouse_move(p, None, Modifiers::none());
        wheel(cx, p, -2.0, Modifiers::none());
        wheel(cx, p, 1.0, Modifiers::none());
        settle(cx);
        assert_eq!(sent(&wire), "\x1b[<65;10;8M\x1b[<65;10;8M\x1b[<64;10;8M");
    }

    /// Windows, X11 and macOS mice turn Shift+wheel into a horizontal turn (GPUI hands over x, not y). Shift+wheel
    /// is the user's way to the local scrollback over mc or tmux (REG-041), so that turn still scrolls it, and
    /// nothing reaches the program. Without Shift a horizontal turn scrolls nothing.
    #[gpui::test]
    fn shift_wheel_turned_horizontal_still_scrolls_the_scrollback(cx: &mut TestAppContext) {
        let mut out = lines(200);
        out.extend_from_slice(b"\x1b[?1002h\x1b[?1006h");
        let (term, wire, cx) = pane(cx, &out);
        let p = at(&term, cx, 5.0, 3.0);
        cx.simulate_mouse_move(p, None, shift());
        let sideways = |cx: &mut VisualTestContext, modifiers| {
            cx.simulate_event(ScrollEvent {
                position: p,
                delta: ScrollDelta::Lines(point(3.0, 0.0)),
                modifiers,
                ..Default::default()
            });
            settle(cx);
        };
        sideways(cx, shift());
        assert_eq!(term.read_with(cx, |t, _| t.session.scroll_position().0), 3);
        assert_eq!(sent(&wire), "", "nothing reached the program");
        sideways(cx, Modifiers::none());
        assert_eq!(term.read_with(cx, |t, _| t.session.scroll_position().0), 3);
        assert_eq!(sent(&wire), "");
    }

    /// Issue #278: Ctrl + wheel zooms the pane under the pointer, one step per notch, with the keyboard zoom's step,
    /// range and reset, and sends nothing to a program that asked for the mouse (mc here); a trackpad adds up.
    #[gpui::test]
    fn ctrl_wheel_zooms_the_pane_and_reaches_no_program(cx: &mut TestAppContext) {
        let (term, wire, cx) = pane(cx, TRACK);
        let p = at(&term, cx, 3.0, 2.0);
        let ctrl = Modifiers {
            control: true,
            ..Modifiers::none()
        };
        cx.simulate_mouse_move(p, None, ctrl);
        let zoom = |cx: &mut VisualTestContext| term.read_with(cx, |t, _| t.zoom);
        let cell = |cx: &mut VisualTestContext| term.read_with(cx, |t, _| t.cell);
        // One notch as this platform reports it (macOS: any line delta).
        let notch = WHEEL_LINES_PER_NOTCH.unwrap_or(1.0);
        let before = cell(cx);
        wheel(cx, p, notch, ctrl);
        settle(cx);
        assert_eq!(zoom(cx), 1.0, "one notch, one step");
        assert_eq!(sent(&wire), "", "the program gets no wheel report");
        // Drawn larger: the row follows the font size at any scale (the width can round to the same pixels).
        cx.simulate_mouse_move(p, None, ctrl);
        let after = cell(cx);
        assert!(
            after.0 >= before.0 && after.1 > before.1,
            "{before:?} -> {after:?}"
        );
        if let Some(per) = WHEEL_LINES_PER_NOTCH {
            // A high-resolution wheel: thirds of a notch add up to one step.
            for _ in 0..3 {
                wheel(cx, p, per / 3.0, ctrl);
            }
        } else {
            wheel(cx, p, 0.1, ctrl);
        }
        settle(cx);
        assert_eq!(zoom(cx), 2.0);
        // A trackpad's pixels add up too.
        for _ in 0..3 {
            cx.simulate_event(ScrollEvent {
                position: p,
                delta: ScrollDelta::Pixels(point(px(0.0), px(-ZOOM_PX_PER_STEP / 3.0))),
                modifiers: ctrl,
                ..Default::default()
            });
        }
        settle(cx);
        assert_eq!(zoom(cx), 1.0);
        // The keyboard zoom's range: far past the largest size stops there, like Ctrl+=.
        for _ in 0..100 {
            wheel(cx, p, notch, ctrl);
        }
        settle(cx);
        let base = term.update(cx, |_, cx| crate::theme::terminal_look(cx).size);
        assert_eq!(
            crate::theme::TerminalLook::clamp_size(base + zoom(cx)),
            crate::theme::TerminalLook::clamp_size(f32::MAX),
            "stops at the largest size"
        );
        // Ctrl+0 (the same zoom path) brings it back; the wheel without Ctrl still goes to the program.
        term.update(cx, |t, cx| t.zoom(0.0, cx));
        assert_eq!(zoom(cx), 0.0);
        cx.simulate_mouse_move(p, None, Modifiers::none());
        wheel(cx, p, 1.0, Modifiers::none());
        settle(cx);
        assert_eq!(zoom(cx), 0.0);
        assert!(
            sent(&wire).starts_with("\x1b[<64;"),
            "the plain wheel still reports"
        );
    }

    /// A platform delta that is not a finite number (an X11 smooth-scroll axis with a zero increment divides by
    /// zero) is dropped: it must not poison the wheel accumulator, after which every turn would send nothing.
    #[gpui::test]
    fn a_wheel_delta_that_is_not_a_number_is_dropped(cx: &mut TestAppContext) {
        let (term, wire, cx) = pane(cx, TRACK);
        let p = at(&term, cx, 1.0, 1.0);
        cx.simulate_mouse_move(p, None, Modifiers::none());
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            wheel(cx, p, bad, Modifiers::none());
        }
        settle(cx);
        assert_eq!(sent(&wire), "");
        wheel(cx, p, 1.0, Modifiers::none());
        settle(cx);
        assert_eq!(sent(&wire), "\x1b[<64;2;2M");
    }
}

/// Issue #201: "Ctrl+PgUp / Ctrl+PgDn switch tabs" (Windows and Linux keymap).
#[cfg(test)]
mod ctrl_page_tests {
    use super::scrollbar_tests::{Wire, settle, test_stream};
    use super::*;
    use gpui::{TestAppContext, VisualTestContext};

    /// A terminal inside a host that counts the tab actions, as the workspace handles them.
    struct TabHost {
        term: Entity<TerminalView>,
        prev: usize,
        next: usize,
        third: usize,
    }
    impl Render for TabHost {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .key_context("Workspace")
                .on_action(cx.listener(|h, _: &crate::PrevTab, _, _| h.prev += 1))
                .on_action(cx.listener(|h, _: &crate::NextTab, _, _| h.next += 1))
                .on_action(cx.listener(|h, _: &crate::SelectTab3, _, _| h.third += 1))
                .child(self.term.clone())
        }
    }

    fn host(cx: &mut TestAppContext) -> (Entity<TabHost>, Wire, &mut VisualTestContext) {
        cx.update(|cx| cx.bind_keys(crate::key_bindings_for(false)));
        let (spec, wire, _feed) = test_stream();
        let (host, cx) = cx.add_window_view(|window, cx| {
            let term = TerminalView::open_stream_seeded(
                spec,
                Identity::Telnet {
                    host: "127.0.0.1".into(),
                    port: 23,
                    via: None,
                },
                b"",
                cx,
            )
            .expect("view");
            window.focus(&term.focus_handle(cx), cx);
            TabHost {
                term,
                prev: 0,
                next: 0,
                third: 0,
            }
        });
        cx.simulate_resize(gpui::size(px(800.0), px(600.0)));
        cx.run_until_parked();
        (host, wire, cx)
    }

    fn take(wire: &Wire) -> String {
        String::from_utf8_lossy(&std::mem::take(&mut *wire.0.lock().expect("wire"))).into_owned()
    }

    /// On (the default): Ctrl+PgUp / Ctrl+PgDn switch tabs and send nothing. Off: the program gets ESC [5;5~ /
    /// ESC [6;5~ and no tab moves, while Ctrl+Tab / Ctrl+Shift+Tab still switch tabs.
    #[gpui::test]
    fn ctrl_page_keys_switch_tabs_or_reach_the_program(cx: &mut TestAppContext) {
        let (host, wire, cx) = host(cx);
        set_ctrl_page_tabs(true);
        cx.update(|window, _| window.refresh());
        cx.simulate_keystrokes("ctrl-pageup ctrl-pagedown");
        settle(cx);
        assert_eq!(host.read_with(cx, |h, _| (h.prev, h.next)), (1, 1));
        assert_eq!(take(&wire), "", "the tab keys send nothing");

        set_ctrl_page_tabs(false);
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        cx.simulate_keystrokes("ctrl-pageup ctrl-pagedown");
        settle(cx);
        let off = (host.read_with(cx, |h, _| (h.prev, h.next)), take(&wire));
        cx.simulate_keystrokes("ctrl-shift-tab ctrl-tab");
        settle(cx);
        let tab_keys = host.read_with(cx, |h, _| (h.prev, h.next));
        set_ctrl_page_tabs(true);
        assert_eq!(off.0, (1, 1), "no tab moved");
        assert_eq!(off.1, "\x1b[5;5~\x1b[6;5~", "the program got the keys");
        assert_eq!(
            tab_keys,
            (2, 2),
            "Ctrl+Tab / Ctrl+Shift+Tab still switch tabs"
        );
    }

    /// Issue #463: on (the default) Alt+3 goes to the third tab and sends nothing; off, the program gets ESC 3 and no
    /// tab moves.
    #[gpui::test]
    fn alt_digits_switch_tabs_or_reach_the_program(cx: &mut TestAppContext) {
        let (host, wire, cx) = host(cx);
        let (meta, tabs) = (option_as_meta(), alt_digit_tabs());
        set_option_as_meta(OptionAsMeta::Both);
        set_alt_digit_tabs(true);
        cx.update(|window, _| window.refresh());
        cx.simulate_keystrokes("alt-3");
        settle(cx);
        let on = (host.read_with(cx, |h, _| h.third), take(&wire));

        set_alt_digit_tabs(false);
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        cx.simulate_keystrokes("alt-3");
        settle(cx);
        let off = (host.read_with(cx, |h, _| h.third), take(&wire));
        set_option_as_meta(meta);
        set_alt_digit_tabs(tabs);
        assert_eq!(on, (1, String::new()));
        assert_eq!(off, (1, "\x1b3".to_string()));
    }

    #[test]
    fn the_flag_joins_the_terminal_context_only_when_turned_off() {
        let on = terminal_key_context(true, true, false, false, false);
        let off = terminal_key_context(false, true, false, false, false);
        assert!(on.contains("Terminal") && !on.contains(CTRL_PAGE_TO_PROGRAM));
        assert!(off.contains("Terminal") && off.contains(CTRL_PAGE_TO_PROGRAM));
        assert!(!off.contains(ALT_DIGITS_TO_PROGRAM));
        assert!(
            terminal_key_context(true, false, false, false, false).contains(ALT_DIGITS_TO_PROGRAM)
        );
    }
}

/// TERM-125 (issue #202): what the command history may record from a pane, and the sheet putting one back.
#[cfg(test)]
mod command_history_tests {
    use super::type_ahead_tests::{connected, pane, settle};
    use super::*;
    use gpui::TestAppContext;

    /// Review CMD_HISTORY_R1 B3: every write that bypasses `typed()` / `pasted()` marks the line unsure first, so a
    /// new raw write without it fails here.
    #[test]
    fn every_raw_write_poisons_the_line_buffer() {
        let src = include_str!("terminal_view.rs");
        let code = src.split("#[cfg(test)]\nmod ").next().unwrap_or(src);
        let lines: Vec<&str> = code.lines().collect();
        let mut fn_name = "";
        let mut seen = 0;
        for (i, l) in lines.iter().enumerate() {
            let t = l.trim_start();
            if let Some(rest) = ["fn ", "pub fn ", "pub(crate) fn ", "pub(super) fn "]
                .iter()
                .find_map(|p| t.strip_prefix(p))
            {
                fn_name = rest.split(['(', '<']).next().unwrap_or("");
            }
            // `paste_now` is every paste's way to the session (TERM-104).
            let raw = ["session.write(", "session.write_secret(", "self.paste_now("];
            if !raw.iter().any(|w| t.contains(w)) {
                continue;
            }
            seen += 1;
            if matches!(fn_name, "typed" | "pasted") {
                continue;
            }
            let before = lines[i.saturating_sub(3)..i].join("\n");
            assert!(
                before.contains("line_buf.poison()"),
                "line {}: a raw write in fn {fn_name} without line_buf.poison()",
                i + 1
            );
        }
        assert!(seen >= 10, "the scan found the writes ({seen})");
    }

    /// Typed keys reach the line buffer; a line the terminal never showed (no echo) is not recorded.
    #[gpui::test]
    fn a_line_without_its_echo_is_not_recorded(cx: &mut TestAppContext) {
        let (term, wire, tx, cx) = pane(cx);
        tx.try_send(connected()).expect("queue");
        settle(cx);
        let got = std::rc::Rc::new(std::cell::RefCell::new(Vec::<String>::new()));
        let sink = got.clone();
        cx.update(|_, cx| {
            cx.subscribe(&term, move |_, ev: &TerminalEvent, _| {
                if let TerminalEvent::Command { text, .. } = ev {
                    sink.borrow_mut().push(text.clone());
                }
            })
            .detach()
        });
        term.update(cx, |t, cx| t.typed(b"hunter2".to_vec(), cx));
        term.read_with(cx, |t, _| {
            assert!(t.session.cursor_point().is_some(), "the main screen");
        });
        term.update(cx, |t, cx| t.typed(b"\r".to_vec(), cx));
        settle(cx);
        assert_eq!(wire.text(), "hunter2\r");
        assert!(got.borrow().is_empty(), "{:?}", got.borrow());
    }

    /// The sheet: the filter narrows the list, Enter puts the command into the pane it was opened from, without
    /// Enter; a closed pane gets nothing and says so.
    #[gpui::test]
    fn the_sheet_inserts_the_chosen_command_without_running_it(cx: &mut TestAppContext) {
        let (term, wire, tx, cx) = pane(cx);
        tx.try_send(connected()).expect("queue");
        settle(cx);
        cx.update(|_, cx| {
            cx.bind_keys(crate::text_input::key_bindings());
            for t in ["ls -la", "git status", "uptime"] {
                crate::cmd_history::record(t, "s1".into(), "web1".into(), false, None, cx);
            }
            crate::cmd_history::record("whoami", "s2".into(), "db".into(), true, None, cx);
        });
        let target = term.downgrade();
        let sheet = cx.update(|window, cx| {
            cx.new(|cx| {
                crate::cmd_history::HistorySheet::new(target, "s1".into(), false, window, cx)
            })
        });
        let closed = std::rc::Rc::new(std::cell::Cell::new(false));
        let c2 = closed.clone();
        cx.update(|_, cx| {
            cx.subscribe(&sheet, move |_, _: &crate::cmd_history::SheetEvent, _| {
                c2.set(true)
            })
            .detach()
        });
        cx.update(|window, cx| {
            window.replace_root(cx, |_, _| SheetHost(term.clone(), sheet.clone()));
        });
        cx.run_until_parked();
        cx.simulate_input("GIT");
        cx.run_until_parked();
        cx.simulate_keystrokes("enter");
        settle(cx);
        assert_eq!(wire.text(), "git status", "inserted, not run");
        assert!(closed.get());
    }

    /// UI_BATCH_0.1.6_R1 M1: the Enter that chose a command, still held, neither runs it nor answers the paste card.
    #[gpui::test]
    fn a_held_enter_never_runs_what_it_put_in(cx: &mut TestAppContext) {
        let (term, wire, tx, cx) = pane(cx);
        tx.try_send(connected()).expect("queue");
        settle(cx);
        cx.update(|window, cx| window.focus(&term.focus_handle(cx), cx));
        let enter = |held: bool, cx: &mut gpui::VisualTestContext| {
            cx.simulate_event(gpui::KeyDownEvent {
                keystroke: gpui::Keystroke::parse("enter").expect("key"),
                is_held: held,
                prefer_character_input: false,
            });
            settle(cx);
        };
        term.update(cx, |t, cx| {
            t.insert_command("uptime", cx).expect("inserted")
        });
        settle(cx);
        enter(true, cx);
        enter(true, cx);
        assert_eq!(wire.text(), "uptime", "still not run");
        enter(false, cx);
        assert_eq!(wire.text(), "uptime\r", "a fresh Enter runs it");
        term.update(cx, |t, cx| t.insert_command("a\nb", cx).expect("asked"));
        settle(cx);
        enter(true, cx);
        assert!(
            term.read_with(cx, |t, _| t.pending_paste.is_some()),
            "the card stays"
        );
        assert_eq!(wire.text(), "uptime\r");
        // A card from anywhere else: a held Enter isn't an answer either.
        term.update(cx, |t, _| t.held_key = Default::default());
        enter(true, cx);
        assert!(term.read_with(cx, |t, _| t.pending_paste.is_some()));
        enter(false, cx);
        assert!(term.read_with(cx, |t, _| t.pending_paste.is_none()));
    }

    /// A pane that has ended takes nothing from the sheet.
    #[gpui::test]
    fn an_ended_pane_takes_nothing(cx: &mut TestAppContext) {
        let (term, wire, tx, cx) = pane(cx);
        tx.try_send(connected()).expect("queue");
        settle(cx);
        let r = term.update(cx, |t, cx| {
            t.exited = true;
            t.insert_command("ls", cx)
        });
        assert!(r.is_err());
        assert_eq!(wire.text(), "");
    }

    /// The pane with the sheet over it, as the workspace draws them.
    struct SheetHost(
        Entity<TerminalView>,
        Entity<crate::cmd_history::HistorySheet>,
    );
    impl Render for SheetHost {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .child(self.0.clone())
                .child(self.1.clone())
        }
    }
}

#[cfg(test)]
mod ctrl_clip_tests {
    use super::mouse_report_tests::{at, at_x};
    use super::scrollbar_tests::{Wire, settle, test_stream};
    use super::*;
    use gpui::{Modifiers, TestAppContext, VisualTestContext};

    const OFF: ClipSettings = ClipSettings {
        copies: false,
        pastes: false,
    };
    const ON: ClipSettings = ClipSettings {
        copies: true,
        pastes: true,
    };

    /// The four Ctrl+C cases (with and without a selection, PROD or not) and the Ctrl+V ones: only the settings, never
    /// macOS, and never a chord with Shift or Alt (Ctrl+Shift+C / V stay the clipboard keys, Ctrl+Alt is AltGr).
    #[test]
    fn ctrl_c_and_ctrl_v_follow_the_settings_the_selection_and_prod() {
        use CtrlClip::*;
        let pc =
            |key, on, selected, prod| ctrl_clip(key, true, false, false, false, on, selected, prod);
        // Off (the default): the keys go to the program, selection or not.
        for selected in [false, true] {
            for prod in [false, true] {
                assert_eq!(pc("c", OFF, selected, prod), None);
                assert_eq!(pc("v", OFF, selected, prod), None);
            }
        }
        // On, Ctrl+C.
        assert_eq!(
            pc("c", ON, true, false),
            Some(Copy),
            "selection, not PROD: copy"
        );
        assert_eq!(pc("c", ON, false, false), None, "no selection: ^C");
        assert_eq!(
            pc("c", ON, true, true),
            Some(ProdCopy),
            "PROD: ^C, with a note"
        );
        assert_eq!(pc("c", ON, false, true), None, "PROD, no selection: ^C");
        assert_eq!(pc("C", ON, true, false), Some(Copy), "Caps Lock");
        // On, Ctrl+V.
        assert_eq!(pc("v", ON, false, false), Some(Paste));
        assert_eq!(pc("v", ON, true, false), Some(Paste));
        assert_eq!(pc("v", ON, false, true), Some(ProdPaste));
        // Each setting on its own.
        let copies = ClipSettings {
            copies: true,
            pastes: false,
        };
        assert_eq!(pc("c", copies, true, false), Some(Copy));
        assert_eq!(pc("v", copies, false, false), None);
        // Other chords and macOS: untouched.
        for (shift, alt) in [(true, false), (false, true)] {
            assert_eq!(
                ctrl_clip("c", true, shift, alt, false, ON, true, false),
                None
            );
            assert_eq!(
                ctrl_clip("v", true, shift, alt, false, ON, true, false),
                None
            );
        }
        assert_eq!(
            ctrl_clip("c", false, false, false, false, ON, true, false),
            None
        );
        assert_eq!(
            ctrl_clip("c", true, false, false, true, ON, true, false),
            None
        );
        assert_eq!(
            ctrl_clip("v", true, false, false, true, ON, false, false),
            None
        );
        assert_eq!(pc("x", ON, true, false), None);
    }

    #[test]
    fn the_prod_note_keeps_the_key() {
        for paste in [false, true] {
            let n = prod_ctrl_note(paste);
            let key = if paste {
                "Ctrl+Shift+V"
            } else {
                "Ctrl+Shift+C"
            };
            assert_eq!(n.parts().1, format!("use {key}"), "{}", n.text);
            assert!(n.text.contains("only outside PROD"), "{}", n.text);
        }
    }

    /// Both settings on and the Windows / Linux keys for one test; everything back to the defaults afterwards, also when
    /// the test fails.
    /// The settings are app-wide: one test at a time holds them.
    struct PcKeys(#[allow(dead_code)] std::sync::MutexGuard<'static, ()>);
    static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());
    impl PcKeys {
        fn on(copies: bool, pastes: bool) -> PcKeys {
            let held = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
            PC_KEYS_IN_TEST.with(|c| c.set(true));
            set_ctrl_c_copies(copies);
            set_ctrl_v_pastes(pastes);
            PcKeys(held)
        }
    }
    impl Drop for PcKeys {
        fn drop(&mut self) {
            PC_KEYS_IN_TEST.with(|c| c.set(false));
            set_ctrl_c_copies(false);
            set_ctrl_v_pastes(false);
        }
    }

    struct Host(Entity<TerminalView>);
    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(self.0.clone())
        }
    }

    fn pane(cx: &mut TestAppContext) -> (Entity<TerminalView>, Wire, &mut VisualTestContext) {
        cx.update(|cx| cx.bind_keys(crate::key_bindings_for(false)));
        let (spec, wire, _feed) = test_stream();
        let (host, cx) = cx.add_window_view(|window, cx| {
            let term = TerminalView::open_stream_seeded(
                spec,
                Identity::Telnet {
                    host: "127.0.0.1".into(),
                    port: 23,
                    via: None,
                },
                b"hello world\r\n",
                cx,
            )
            .expect("view");
            window.focus(&term.focus_handle(cx), cx);
            Host(term)
        });
        cx.simulate_resize(gpui::size(px(800.0), px(600.0)));
        cx.run_until_parked();
        let term = host.read_with(cx, |h, _| h.0.clone());
        (term, wire, cx)
    }

    fn take(wire: &Wire) -> String {
        String::from_utf8_lossy(&std::mem::take(&mut *wire.0.lock().expect("wire"))).into_owned()
    }

    /// Selects the first word on screen and returns its text.
    fn select(term: &Entity<TerminalView>, cx: &mut VisualTestContext) -> String {
        term.update(cx, |t, _| {
            t.session
                .selection_start(0, 0, CellSide::Left, SelectKind::Simple);
            t.session.selection_update(3, 0, CellSide::Right);
            t.session.selection_text().expect("selected text")
        })
    }

    fn clipboard(cx: &mut VisualTestContext) -> Option<String> {
        cx.update(|_, cx| cx.read_from_clipboard().and_then(|i| i.text()))
    }

    fn set_clipboard(cx: &mut VisualTestContext, text: &str) {
        cx.update(|_, cx| cx.write_to_clipboard(ClipboardItem::new_string(text.into())));
    }

    fn selected(term: &Entity<TerminalView>, cx: &mut VisualTestContext) -> bool {
        term.read_with(cx, |t, _| t.session.has_selection())
    }

    fn note(term: &Entity<TerminalView>, cx: &mut VisualTestContext) -> Option<StripNote> {
        term.read_with(cx, |t, _| t.break_note.clone())
    }

    /// Issue #302: with the setting on, Ctrl+C with a selection copies it, clears it and sends nothing, so the second
    /// Ctrl+C interrupts. Off: Ctrl+C is ^C even with a selection, and the clipboard is left alone.
    #[gpui::test]
    fn ctrl_c_copies_the_selection_and_the_second_press_interrupts(cx: &mut TestAppContext) {
        let (term, wire, cx) = pane(cx);
        let _keys = PcKeys::on(true, false);
        settle(cx);
        take(&wire);
        let text = select(&term, cx);
        cx.simulate_keystrokes("ctrl-c");
        settle(cx);
        assert_eq!(clipboard(cx).as_deref(), Some(text.as_str()), "copied");
        assert_eq!(take(&wire), "", "nothing sent");
        assert!(!selected(&term, cx), "the selection is cleared");
        cx.simulate_keystrokes("ctrl-c");
        settle(cx);
        assert_eq!(take(&wire), "\x03", "the second press interrupts");

        set_ctrl_c_copies(false);
        set_clipboard(cx, "kept");
        select(&term, cx);
        cx.simulate_keystrokes("ctrl-c");
        settle(cx);
        assert_eq!(take(&wire), "\x03", "off: ^C");
        assert_eq!(
            clipboard(cx).as_deref(),
            Some("kept"),
            "off: nothing copied"
        );
    }

    /// Telnet doesn't say how it ended, only why, and hangs up after a wrong password, too. System OpenSSH reports its own
    /// failures with 255, Mosh with anything but 0.
    #[gpui::test]
    fn what_counts_as_an_end_by_the_user(cx: &mut TestAppContext) {
        use myxterm_sessions::Engine;
        use myxterm_terminal::CLOSED_BY_REMOTE as CLOSED;
        use myxterm_terminal::end::EndKind::{self, *};
        let telnet = || Identity::Telnet {
            host: "127.0.0.1".into(),
            port: 23,
            via: None,
        };
        let ssh = |engine| {
            let mut target = SshTarget {
                host: "127.0.0.1".into(),
                ..Default::default()
            };
            target.options.engine = Some(engine);
            Identity::Ssh(target)
        };
        let mosh = || Identity::Mosh {
            label: "ops@127.0.0.1".into(),
            run: crate::mosh_tab::MoshRun::System(Command::default()),
        };
        let mut ended = |id: Identity, output: &[u8], typed: &str, kind: EndKind, reason: &str| {
            let (spec, _wire, _feed) = test_stream();
            let (host, cx) = cx.add_window_view(|_, cx| {
                Host(TerminalView::open_stream_seeded(spec, id, output, cx).expect("view"))
            });
            cx.run_until_parked();
            let term = host.read_with(cx, |h, _| h.0.clone());
            term.update(cx, |t, cx| {
                for key in typed.bytes() {
                    t.typed(vec![key], cx);
                }
                t.end_for_test(kind, reason, cx);
                t.left_by_user().is_some()
            })
        };
        const CTRL_D: &str = "\u{4}";
        assert!(ended(telnet(), b"", CTRL_D, Unknown, CLOSED));
        let reset = "Connection reset by peer";
        assert!(!ended(telnet(), b"", CTRL_D, Unknown, reset));
        // Only a word that leaves: not `su -` with a wrong password, not `reload` on a switch, no answer to a question.
        // It counts by its keys, because the echo can be late, or by the screen, if it came from the history.
        for (typed, left) in [
            ("exit\r", true),
            ("logout\r", true),
            ("exit 3\r", true),
            ("exit\rshow version\r", false),
            // The end comes in the middle of the next line.
            ("exit\rsh", false),
            ("\u{4}y", false),
            ("su -\rsecret\r", false),
            ("reload\ry", false),
            ("exits\r", false),
            ("\r", false),
        ] {
            let is = ended(telnet(), b"", typed, Unknown, CLOSED);
            assert_eq!(is, left, "{typed:?}");
        }
        assert!(ended(telnet(), b"sw> exit", "\x1b[A\r", Unknown, CLOSED));
        let done = "exit code 0";
        assert!(ended(ssh(Engine::Builtin), b"", "exit\r", Exited, done));
        assert!(
            !ended(ssh(Engine::Builtin), b"", "", Exited, done),
            "a timeout"
        );
        let vim: &[u8] = b"\x1b[?1049h";
        assert!(!ended(ssh(Engine::Builtin), vim, CTRL_D, Exited, done));
        // Composing text with an input method is typing, too.
        let composes = |cx: &mut TestAppContext| {
            let (spec, _wire, _feed) = test_stream();
            let (host, cx) = cx.add_window_view(|_, cx| {
                Host(TerminalView::open_stream_seeded(spec, telnet(), b"", cx).expect("view"))
            });
            cx.run_until_parked();
            let term = host.read_with(cx, |h, _| h.0.clone());
            term.update_in(cx, |t, window, cx| {
                t.typed(b"exit\r".to_vec(), cx);
                gpui::EntityInputHandler::replace_and_mark_text_in_range(
                    t, None, "k", None, window, cx,
                );
                t.end_for_test(Unknown, CLOSED, cx);
                t.left_by_user().is_some()
            })
        };
        let mut hangs_up = |why| ended(ssh(Engine::Builtin), b"", "exit\r", ClosedByPeer, why);
        assert!(hangs_up(CLOSED));
        assert!(!hangs_up("The system is going down for reboot NOW!"));
        for (id, status, left) in [
            // The App Store edition has the built-in engine only, whatever is saved.
            (ssh(Engine::System), "exit code 255", crate::edition::STORE),
            (ssh(Engine::System), "exit code 1", true),
            (ssh(Engine::Builtin), "exit code 255", true),
            (mosh(), "exit code 0", true),
            (mosh(), "exit code 10", false),
        ] {
            let is = ended(id, b"", CTRL_D, Exited, status);
            assert_eq!(is, left, "{status}");
        }
        assert!(!composes(cx));
    }

    /// UI_SPEC §5: in a PROD pane Ctrl+C is always ^C. The selection stays and a note names Ctrl+Shift+C; without a
    /// selection there is no note.
    #[gpui::test]
    fn ctrl_c_always_interrupts_in_prod(cx: &mut TestAppContext) {
        let (term, wire, cx) = pane(cx);
        let _keys = PcKeys::on(true, true);
        term.update(cx, |t, _| t.link.set_prod(true));
        settle(cx);
        take(&wire);
        set_clipboard(cx, "kept");
        select(&term, cx);
        cx.simulate_keystrokes("ctrl-c");
        settle(cx);
        assert_eq!(take(&wire), "\x03");
        assert!(selected(&term, cx), "the selection stays");
        assert_eq!(clipboard(cx).as_deref(), Some("kept"), "nothing copied");
        assert_eq!(note(&term, cx), Some(prod_ctrl_note(false)));

        term.update(cx, |t, _| {
            t.session.selection_clear();
            t.break_note = None;
        });
        cx.simulate_keystrokes("ctrl-c");
        settle(cx);
        assert_eq!(take(&wire), "\x03");
        assert_eq!(note(&term, cx), None, "no selection: no note");
    }

    /// The same with a text of the app selected, here the pane's note: ^C in a PROD pane, elsewhere it is copied, also
    /// once the program of a PROD pane has ended.
    #[gpui::test]
    fn ctrl_c_interrupts_in_prod_whatever_text_is_selected(cx: &mut TestAppContext) {
        cx.update(crate::select_text::init);
        let (term, wire, cx) = pane(cx);
        for (prod, ended) in [(false, false), (true, false), (true, true)] {
            term.update(cx, |t, cx| {
                t.link.set_prod(prod);
                t.exited = ended;
                t.notes.clear();
                t.add_note(NoteLevel::Info, "The key of db-1 is new".into(), cx);
            });
            settle(cx);
            take(&wire);
            set_clipboard(cx, "kept");
            cx.update(|window, cx| {
                crate::select_text::select_for_test("The key of db-1 is new", window, cx)
            });
            cx.simulate_keystrokes(crate::platform::key("cmd-c", "ctrl-c"));
            settle(cx);
            let program = prod && !ended && !cfg!(target_os = "macos");
            assert_eq!(take(&wire), if program { "\x03" } else { "" }, "{prod}");
            let now = clipboard(cx).expect("text");
            assert_eq!(now == "kept", program, "{prod} {ended}: {now}");
            cx.update(|_, cx| crate::select_text::key_up(cx));
            // With Shift it copies in both.
            cx.simulate_keystrokes(crate::platform::key("cmd-c", "ctrl-shift-c"));
            cx.update(|_, cx| crate::select_text::key_up(cx));
            assert_eq!(clipboard(cx).as_deref(), Some("The key of db-1 is new"));
        }
    }

    /// In a pane so low that the card around the lines scrolls as well, the line with the caret is in sight after every
    /// step that makes, fills or removes lines (BUG-261).
    #[gpui::test]
    fn the_line_being_written_is_in_sight_in_a_very_low_pane(cx: &mut TestAppContext) {
        let (term, _wire, cx) = pane(cx);
        cx.update(|_, cx| crate::text_input::bind_keys(cx));
        settle(cx);
        cx.simulate_resize(gpui::size(px(320.0), px(130.0)));
        cx.run_until_parked();
        let in_sight = |what: &str, cx: &mut VisualTestContext| {
            cx.run_until_parked();
            let card = cx.debug_bounds("pane-card").expect("drawn");
            assert!(card.bottom() <= px(130.0), "{what}: {card:?}");
            let row = cx.update(|w, cx| {
                let t = term.read(cx);
                let e = (t.pending_paste.as_ref()).and_then(|p| p.edit.as_ref())?;
                let r = (e.rows.iter()).find(|r| r.focus_handle(cx).is_focused(w))?;
                r.read(cx).bounds_for_test()
            });
            let row = row.expect("a line with the caret");
            assert!(
                row.top() >= card.top() && row.bottom() <= card.bottom(),
                "{what}: {row:?} in {card:?}"
            );
        };
        term.update_in(cx, |t, w, cx| t.compose(w, cx))
            .expect("opens");
        in_sight("open", cx);
        cx.write_to_clipboard(gpui::ClipboardItem::new_string("1\n2\n3\n4\n5".into()));
        cx.simulate_keystrokes(if crate::platform::IS_MAC {
            "cmd-v"
        } else {
            "ctrl-v"
        });
        in_sight("five lines pasted", cx);
        for i in 0..3 {
            cx.simulate_keystrokes("enter");
            in_sight(&format!("Enter {i}"), cx);
        }
        for i in 0..3 {
            cx.simulate_keystrokes("backspace");
            in_sight(&format!("Backspace {i}"), cx);
        }
        cx.simulate_keystrokes("escape");
        term.update_in(cx, |t, w, cx| t.compose(w, cx))
            .expect("opens");
        in_sight("open again", cx);
    }

    /// AUTO-102: several lines are written first and sent together, the last one without its Enter. Esc keeps the text
    /// for the next time; a clipboard of several lines makes several rows; on PROD the card says so.
    #[gpui::test]
    fn several_lines_are_written_first_and_sent_together(cx: &mut TestAppContext) {
        let (term, wire, cx) = pane(cx);
        cx.update(|_, cx| crate::text_input::bind_keys(cx));
        settle(cx);
        take(&wire);
        let send = if crate::platform::IS_MAC {
            "cmd-enter"
        } else {
            "ctrl-enter"
        };
        let rows = |term: &Entity<TerminalView>, cx: &mut VisualTestContext| -> Vec<String> {
            term.read_with(cx, |t, cx| {
                (t.pending_paste.as_ref())
                    .and_then(|p| p.edit.as_ref())
                    .map_or(Vec::new(), |e| {
                        e.rows.iter().map(|r| r.read(cx).text()).collect()
                    })
            })
        };
        let open = |cx: &mut VisualTestContext| {
            term.update_in(cx, |t, w, cx| t.compose(w, cx))
                .expect("opens");
            settle(cx);
        };
        open(cx);
        cx.simulate_input("conf t");
        cx.simulate_keystrokes("enter");
        cx.simulate_input("no shut");
        settle(cx);
        assert_eq!(take(&wire), "", "nothing goes out while writing");
        assert_eq!(rows(&term, cx), ["conf t", "no shut"]);
        cx.simulate_keystrokes("escape");
        assert!(term.read_with(cx, |t, _| t.pending_paste.is_none()));
        cx.update(|w, cx| assert!(term.focus_handle(cx).is_focused(w)));

        open(cx);
        assert_eq!(rows(&term, cx), ["conf t", "no shut"], "kept");
        cx.simulate_resize(gpui::size(px(320.0), px(500.0)));
        cx.run_until_parked();
        let card = cx.debug_bounds("pane-card").expect("drawn");
        assert!(
            card.left() >= px(0.0) && card.right() <= px(320.0),
            "inside a narrow pane: {card:?}"
        );
        // A pane of a few rows: the card ends in it, and the row with the caret is in view.
        cx.simulate_resize(gpui::size(px(320.0), px(190.0)));
        cx.run_until_parked();
        cx.update(|w, _| w.refresh());
        cx.run_until_parked();
        let card = cx.debug_bounds("pane-card").expect("drawn");
        assert!(card.bottom() <= px(190.0), "inside a low pane: {card:?}");
        let row = term.read_with(cx, |t, cx| {
            let e = (t.pending_paste.as_ref()).and_then(|p| p.edit.as_ref());
            e.and_then(|e| e.rows.last().map(|r| r.read(cx).bounds_for_test()))
        });
        let row = row.flatten().expect("drawn");
        assert!(
            row.top() >= card.top() && row.bottom() <= card.bottom(),
            "{row:?} in {card:?}"
        );
        cx.simulate_keystrokes("enter");
        assert_eq!(rows(&term, cx).len(), 3);
        cx.simulate_keystrokes("backspace");
        assert_eq!(rows(&term, cx).len(), 2, "an empty line goes away");
        cx.simulate_keystrokes("enter");
        cx.write_to_clipboard(gpui::ClipboardItem::new_string("exit\nwr mem\n".into()));
        let paste = if crate::platform::IS_MAC {
            "cmd-v"
        } else {
            "ctrl-v"
        };
        cx.simulate_keystrokes(paste);
        assert_eq!(rows(&term, cx), ["conf t", "no shut", "exit", "wr mem"]);
        cx.simulate_keystrokes(send);
        settle(cx);
        let sent = take(&wire).replace('\n', "\r");
        assert!(sent.contains("conf t\rno shut\rexit\rwr mem"), "{sent:?}");
        assert!(!sent.contains("wr mem\r"), "the last one waits: {sent:?}");
        open(cx);
        assert_eq!(rows(&term, cx), [""], "sent: the next one starts empty");

        // Enter and a clipboard of several lines cut the line where the caret is.
        cx.simulate_input("abcd");
        cx.simulate_keystrokes("left left enter");
        cx.simulate_input("X");
        assert_eq!(rows(&term, cx), ["ab", "Xcd"]);
        cx.write_to_clipboard(gpui::ClipboardItem::new_string("1\n2".into()));
        cx.simulate_keystrokes(paste);
        cx.simulate_input("Y");
        assert_eq!(rows(&term, cx), ["ab", "X1", "2Ycd"]);
        cx.simulate_keystrokes(send);
        settle(cx);
        take(&wire);
        open(cx);

        // A hidden character is not sent on the first press: the card shows it and asks.
        cx.simulate_input("rm x\u{200b}");
        cx.simulate_keystrokes(send);
        settle(cx);
        assert_eq!(take(&wire), "");
        assert!(term.read_with(cx, |t, _| {
            (t.pending_paste.as_ref()).is_some_and(|p| p.check.hidden > 0 && !p.compose)
        }));
    }

    /// Issue #302: E on the paste card turns its lines into fields; Ctrl+Enter (⌘Enter) pastes what the card shows,
    /// edits included; a removed line is left out; Esc in the fields goes back to the unedited card, and Enter
    /// there pastes the original.
    #[gpui::test]
    fn the_paste_card_lets_the_lines_be_edited_first(cx: &mut TestAppContext) {
        let (term, wire, cx) = pane(cx);
        settle(cx);
        take(&wire);
        term.update(cx, |t, cx| {
            t.paste_text(Some("echo one\necho two\necho three\n".into()), cx)
        });
        settle(cx);
        assert_eq!(take(&wire), "", "waits on the card");
        cx.simulate_keystrokes("e");
        settle(cx);
        let rows = term.read_with(cx, |t, _| {
            t.pending_paste
                .as_ref()
                .and_then(|p| p.edit.as_ref())
                .map(|e| e.rows.clone())
                .expect("editing")
        });
        assert_eq!(rows.len(), 3);
        cx.update(|w, cx| {
            assert!(
                rows[0].focus_handle(cx).is_focused(w),
                "line 1 has the keyboard"
            )
        });
        cx.simulate_keystrokes("down");
        cx.update(|w, cx| assert!(rows[1].focus_handle(cx).is_focused(w), "Down: line 2"));
        rows[1].update(cx, |r, cx| r.set_text("echo TWO", cx));
        term.update_in(cx, |t, window, cx| t.remove_paste_row(2, window, cx));
        let submit = if crate::platform::IS_MAC {
            "cmd-enter"
        } else {
            "ctrl-enter"
        };
        cx.simulate_keystrokes(submit);
        settle(cx);
        let sent = take(&wire);
        assert!(
            sent.contains("echo one") && sent.contains("echo TWO"),
            "{sent:?}"
        );
        assert!(
            !sent.contains("echo two") && !sent.contains("three"),
            "{sent:?}"
        );
        assert!(term.read_with(cx, |t, _| t.pending_paste.is_none()));
        cx.update(|w, cx| {
            assert!(
                term.focus_handle(cx).is_focused(w),
                "the keyboard is back on the terminal"
            )
        });

        // M1: the keyboard on the terminal itself while editing: Enter sends nothing and goes back to the lines.
        term.update(cx, |t, cx| t.paste_text(Some("ls\npwd".into()), cx));
        settle(cx);
        cx.simulate_keystrokes("e");
        settle(cx);
        cx.update(|w, cx| {
            let h = term.read(cx).focus.clone();
            w.focus(&h, cx)
        });
        cx.simulate_keystrokes("enter");
        settle(cx);
        assert_eq!(
            take(&wire),
            "",
            "Enter on the grid while editing sends nothing"
        );
        let first = term.read_with(cx, |t, _| {
            t.pending_paste
                .as_ref()
                .and_then(|p| p.edit.as_ref())
                .map(|e| e.rows[0].clone())
                .expect("still editing")
        });
        cx.update(|w, cx| assert!(first.focus_handle(cx).is_focused(w), "back on line 1"));
        // M4: another paste while the card is open is refused, not sent and not replacing the card.
        term.update(cx, |t, cx| t.paste_text(Some("whoami".into()), cx));
        settle(cx);
        assert_eq!(take(&wire), "", "no paste past the open card");
        // M2: a hidden character typed or pasted into a line goes back to the marked card; nothing is sent.
        first.update(cx, |r, cx| r.set_text("ls\u{200B}", cx));
        cx.simulate_keystrokes(submit);
        settle(cx);
        assert_eq!(take(&wire), "", "re-checked: not sent");
        assert!(term.read_with(cx, |t, _| {
            t.pending_paste
                .as_ref()
                .is_some_and(|p| p.edit.is_none() && p.check.hidden == 1)
        }));
        cx.simulate_keystrokes("escape");
        settle(cx);

        // Esc in the fields: back to the card, edits dropped; Enter then pastes the original.
        term.update(cx, |t, cx| t.paste_text(Some("a1\nb2".into()), cx));
        settle(cx);
        cx.simulate_keystrokes("e");
        settle(cx);
        let rows = term.read_with(cx, |t, _| {
            t.pending_paste
                .as_ref()
                .and_then(|p| p.edit.as_ref())
                .map(|e| e.rows.clone())
                .expect("editing")
        });
        rows[0].update(cx, |r, cx| r.set_text("zz", cx));
        cx.simulate_keystrokes("escape");
        settle(cx);
        assert!(term.read_with(cx, |t, _| {
            t.pending_paste.as_ref().is_some_and(|p| p.edit.is_none())
        }));
        cx.simulate_keystrokes("enter");
        settle(cx);
        let sent = take(&wire);
        assert!(
            sent.contains("a1") && sent.contains("b2") && !sent.contains("zz"),
            "{sent:?}"
        );

        // A paste with a tab (or any hidden character) has no E: E does nothing.
        term.update(cx, |t, cx| t.paste_text(Some("a\tb\nc".into()), cx));
        settle(cx);
        cx.simulate_keystrokes("e");
        settle(cx);
        assert!(term.read_with(cx, |t, _| {
            t.pending_paste.as_ref().is_some_and(|p| p.edit.is_none())
        }));
        cx.simulate_keystrokes("escape");
    }

    /// "Ctrl+V pastes": on, through the paste path; off, ^V for vim and the shell; PROD, ^V and a note.
    #[gpui::test]
    fn ctrl_v_pastes_only_when_turned_on_and_never_in_prod(cx: &mut TestAppContext) {
        let (term, wire, cx) = pane(cx);
        let _keys = PcKeys::on(false, false);
        settle(cx);
        take(&wire);
        set_clipboard(cx, "echo hi");
        cx.simulate_keystrokes("ctrl-v");
        settle(cx);
        assert_eq!(take(&wire), "\x16", "off: ^V");

        set_ctrl_v_pastes(true);
        cx.simulate_keystrokes("ctrl-v");
        settle(cx);
        assert_eq!(take(&wire), "echo hi", "on: pasted");

        set_clipboard(cx, "one\ntwo");
        cx.simulate_keystrokes("ctrl-v");
        settle(cx);
        assert_eq!(take(&wire), "", "several lines wait for Enter");
        assert!(term.read_with(cx, |t, _| t.pending_paste.is_some()));
        cx.simulate_keystrokes("escape");
        settle(cx);

        term.update(cx, |t, _| t.link.set_prod(true));
        set_clipboard(cx, "echo hi");
        cx.simulate_keystrokes("ctrl-v");
        settle(cx);
        assert_eq!(take(&wire), "\x16", "PROD: ^V");
        assert_eq!(note(&term, cx), Some(prod_ctrl_note(true)));
    }

    /// Ctrl+Shift+C and Ctrl+Shift+V do what they always did with both settings on: copy (the selection stays) and
    /// paste.
    #[gpui::test]
    fn ctrl_shift_c_and_v_are_unchanged(cx: &mut TestAppContext) {
        let (term, wire, cx) = pane(cx);
        let _keys = PcKeys::on(true, true);
        settle(cx);
        take(&wire);
        let text = select(&term, cx);
        cx.simulate_keystrokes("ctrl-shift-c");
        settle(cx);
        assert_eq!(clipboard(cx).as_deref(), Some(text.as_str()));
        assert_eq!(take(&wire), "");
        assert!(selected(&term, cx), "Ctrl+Shift+C keeps the selection");
        set_clipboard(cx, "echo hi");
        cx.simulate_keystrokes("ctrl-shift-v");
        settle(cx);
        assert_eq!(take(&wire), "echo hi");
    }

    /// A right click at grid cell (col, row).
    fn right_click(term: &Entity<TerminalView>, cx: &mut VisualTestContext, col: f32, row: f32) {
        let p = at(term, cx, col, row);
        cx.simulate_mouse_move(p, None, Modifiers::none());
        cx.simulate_mouse_down(p, MouseButton::Right, Modifiers::none());
        cx.simulate_mouse_up(p, MouseButton::Right, Modifiers::none());
        settle(cx);
    }

    /// Issue #344, "Right: copy or paste" (Windows Terminal): selecting leaves the clipboard alone; a right click on
    /// the selection copies it, clears it and sends nothing; the next right click (no selection) pastes it.
    #[gpui::test]
    fn right_click_copies_the_selection_then_pastes(cx: &mut TestAppContext) {
        let (term, wire, cx) = pane(cx);
        let _setting = MousePasteInTest::set(crate::app_settings::MousePaste::RightCopyPaste);
        settle(cx);
        take(&wire);
        set_clipboard(cx, "kept");
        // A mouse selection of "hello": the clipboard is untouched (Copy on select is off).
        let (from, to) = (at_x(&term, cx, 0.25, 0.0), at_x(&term, cx, 4.75, 0.0));
        cx.simulate_mouse_move(from, None, Modifiers::none());
        cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
        settle(cx);
        assert_eq!(
            term.read_with(cx, |t, _| t.session.selection_text())
                .as_deref(),
            Some("hello")
        );
        assert_eq!(
            clipboard(cx).as_deref(),
            Some("kept"),
            "selecting copies nothing"
        );
        right_click(&term, cx, 8.0, 0.0);
        assert_eq!(clipboard(cx).as_deref(), Some("hello"), "copied");
        assert!(!selected(&term, cx), "the selection is cleared");
        assert_eq!(take(&wire), "", "a copy sends nothing");
        right_click(&term, cx, 8.0, 0.0);
        assert_eq!(take(&wire), "hello", "no selection: pasted");
        assert_eq!(clipboard(cx).as_deref(), Some("hello"));
        // The middle button has no job with this choice, but Linux' own: what was selected last (TERM-152).
        let p = at(&term, cx, 2.0, 0.0);
        cx.simulate_mouse_down(p, MouseButton::Middle, Modifiers::none());
        cx.simulate_mouse_up(p, MouseButton::Middle, Modifiers::none());
        settle(cx);
        let selected_last = if primary_selection() { "hello" } else { "" };
        assert_eq!(take(&wire), selected_last);
        assert_eq!(note(&term, cx), None);
    }

    /// Fable M3.10: a plain click leaves an empty selection behind (a press that has not moved); a right click then
    /// pastes, and never copies an empty string over the clipboard.
    #[gpui::test]
    fn right_click_after_a_plain_click_pastes(cx: &mut TestAppContext) {
        let (term, wire, cx) = pane(cx);
        let _setting = MousePasteInTest::set(crate::app_settings::MousePaste::RightCopyPaste);
        settle(cx);
        take(&wire);
        set_clipboard(cx, "echo hi");
        let p = at(&term, cx, 3.0, 0.0);
        cx.simulate_mouse_move(p, None, Modifiers::none());
        cx.simulate_mouse_down(p, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(p, MouseButton::Left, Modifiers::none());
        settle(cx);
        assert!(selected(&term, cx), "an empty selection");
        right_click(&term, cx, 3.0, 0.0);
        assert_eq!(take(&wire), "echo hi");
        assert_eq!(clipboard(cx).as_deref(), Some("echo hi"));
    }

    /// The right-click paste is the normal paste: several lines wait for Enter on the paste card.
    #[gpui::test]
    fn right_click_paste_keeps_the_paste_guard(cx: &mut TestAppContext) {
        let (term, wire, cx) = pane(cx);
        let _setting = MousePasteInTest::set(crate::app_settings::MousePaste::RightCopyPaste);
        settle(cx);
        take(&wire);
        set_clipboard(cx, "one\ntwo");
        right_click(&term, cx, 3.0, 0.0);
        assert_eq!(take(&wire), "", "several lines wait for Enter");
        assert!(term.read_with(cx, |t, _| t.pending_paste.is_some()));
    }

    /// Fable M7, UI_SPEC §5: in a PROD pane the right click still copies a selection (and clears it), but with none
    /// it pastes nothing and shows today's note; no new confirm path.
    #[gpui::test]
    fn right_click_in_prod_copies_but_never_pastes(cx: &mut TestAppContext) {
        let (term, wire, cx) = pane(cx);
        let _setting = MousePasteInTest::set(crate::app_settings::MousePaste::RightCopyPaste);
        term.update(cx, |t, _| t.link.set_prod(true));
        settle(cx);
        take(&wire);
        set_clipboard(cx, "kept");
        let text = select(&term, cx);
        right_click(&term, cx, 8.0, 0.0);
        assert_eq!(clipboard(cx).as_deref(), Some(text.as_str()), "copied");
        assert!(!selected(&term, cx), "the selection is cleared");
        assert_eq!(note(&term, cx), None);
        assert_eq!(take(&wire), "");
        set_clipboard(cx, "echo hi");
        right_click(&term, cx, 8.0, 0.0);
        assert_eq!(take(&wire), "", "PROD: no paste");
        assert!(
            term.read_with(cx, |t, _| t.pending_paste.is_none()),
            "no card"
        );
        assert_eq!(
            note(&term, cx),
            Some(prod_paste_note(cfg!(target_os = "macos")))
        );
        assert_eq!(clipboard(cx).as_deref(), Some("echo hi"));
    }

    /// Issue #467, review M2: while multi-input is on, a mouse paste is shown first in the PROD pane it was clicked in
    /// and in every PROD pane it is sent to, whatever the text; a keyboard paste of one line isn't.
    #[gpui::test]
    fn a_mouse_paste_in_a_group_waits_in_every_prod_pane(cx: &mut TestAppContext) {
        let (term, wire, cx) = pane(cx);
        let _setting = MousePasteInTest::set(crate::app_settings::MousePaste::RightClick);
        let _allowed = RightPasteInProdInTest::set(true);
        cx.update(|window, _| window.activate_window());
        term.update(cx, |t, cx| {
            t.link.set_prod(true);
            t.set_member(true, cx);
        });
        settle(cx);
        cx.executor().advance_clock(SAME_GESTURE);
        take(&wire);
        set_clipboard(cx, "echo hi");
        let card = |cx: &mut VisualTestContext| {
            term.update(cx, |t, _| t.pending_paste.take())
                .map(|p| (p.mirrored, p.mouse))
        };
        right_click(&term, cx, 8.0, 0.0);
        assert_eq!(take(&wire), "", "the pane that was clicked");
        assert_eq!(card(cx), Some((false, true)));
        term.update(cx, |t, cx| t.send_paste("echo hi", true, cx));
        settle(cx);
        assert_eq!(take(&wire), "", "a pane it is sent to");
        assert_eq!(card(cx), Some((true, true)));
        term.update(cx, |t, cx| t.send_paste("echo hi", false, cx));
        settle(cx);
        assert_eq!(take(&wire), "echo hi", "pasted with the keyboard elsewhere");
        assert_eq!(card(cx), None);
        // Alone, the right click pastes one line at once.
        term.update(cx, |t, cx| t.set_member(false, cx));
        right_click(&term, cx, 8.0, 0.0);
        assert_eq!(take(&wire), "echo hi");
    }

    /// Issue #467: with "Allow right-click paste in PROD tabs" on, a right click pastes one line in a PROD pane; a line
    /// break waits on the card; the click that brings the pane forward pastes nothing; the middle button stays off.
    #[gpui::test]
    fn right_click_pastes_in_prod_only_when_allowed(cx: &mut TestAppContext) {
        let (term, wire, cx) = pane(cx);
        let _setting = MousePasteInTest::set(crate::app_settings::MousePaste::RightClick);
        let _allowed = RightPasteInProdInTest::set(true);
        term.update(cx, |t, _| t.link.set_prod(true));
        settle(cx);
        take(&wire);
        set_clipboard(cx, "echo hi");
        // Forward first: the terminal has no keyboard.
        cx.update(|window, cx| {
            window.activate_window();
            window.blur(cx);
        });
        settle(cx);
        right_click(&term, cx, 8.0, 0.0);
        assert_eq!(take(&wire), "", "this click only brings the pane forward");
        right_click(&term, cx, 8.0, 0.0);
        assert_eq!(take(&wire), "echo hi");
        let said = note(&term, cx).expect("the first one of a run says that this is on");
        assert!(said.text.contains("allowed in PROD"), "{said:?}");
        term.update(cx, |t, _| t.break_note = None);
        // The second press of a double click.
        let p = at(&term, cx, 8.0, 0.0);
        cx.simulate_event(MouseDownEvent {
            position: p,
            modifiers: Modifiers::none(),
            button: MouseButton::Right,
            click_count: 2,
            first_mouse: false,
        });
        cx.simulate_mouse_up(p, MouseButton::Right, Modifiers::none());
        settle(cx);
        assert_eq!(take(&wire), "", "a double click pastes once");
        // Coming back from another program: the terminal kept its keyboard focus, and the window is reported active
        // before the press that raised it.
        cx.deactivate_window();
        settle(cx);
        cx.update(|window, _| window.activate_window());
        settle(cx);
        right_click(&term, cx, 8.0, 0.0);
        assert_eq!(take(&wire), "", "this click only raises the window");
        right_click(&term, cx, 8.0, 0.0);
        assert_eq!(take(&wire), "echo hi");
        assert_eq!(note(&term, cx), None, "said once");
        // "Right: copy or paste": the click right after the copy is part of it.
        {
            let _copy = MousePasteInTest::set(crate::app_settings::MousePaste::RightCopyPaste);
            let text = select(&term, cx);
            right_click(&term, cx, 8.0, 0.0);
            assert_eq!(clipboard(cx).as_deref(), Some(text.as_str()));
            right_click(&term, cx, 8.0, 0.0);
            assert_eq!(take(&wire), "", "copied a moment ago");
            right_click(&term, cx, 8.0, 0.0);
            assert_eq!(take(&wire), text);
        }
        let _setting = MousePasteInTest::set(crate::app_settings::MousePaste::RightClick);
        for text in ["one\ntwo", "one\n", "a\u{200b}b"] {
            set_clipboard(cx, text);
            right_click(&term, cx, 8.0, 0.0);
            assert_eq!(take(&wire), "", "{text:?} is shown first");
            assert!(term.read_with(cx, |t, _| t.pending_paste.is_some()));
            term.update(cx, |t, _| t.pending_paste = None);
            settle(cx);
        }
        set_clipboard(cx, "echo hi");
        let _both = MousePasteInTest::set(crate::app_settings::MousePaste::Both);
        let p = at(&term, cx, 2.0, 0.0);
        cx.simulate_mouse_down(p, MouseButton::Middle, Modifiers::none());
        cx.simulate_mouse_up(p, MouseButton::Middle, Modifiers::none());
        settle(cx);
        assert_eq!(take(&wire), "", "the wheel's button never pastes in PROD");
        assert_eq!(
            note(&term, cx),
            Some(prod_middle_note(cfg!(target_os = "macos")))
        );
    }
}

/// Issue #330: the pane's background takes its environment's wash only while Settings asks for it, follows the
/// session's "None", the scope and label edits without a rebind, and "Save output" uses the plain palette.
#[cfg(test)]
mod tint_tests {
    use super::scrollbar_tests::{pane_fed, settle};
    use crate::env_tint::TintScope;
    use gpui::{TestAppContext, VisualTestContext};
    use myxterm_sessions::env_labels::{self, EnvColour, EnvLabel, EnvLabels};
    use myxterm_terminal::Scheme;

    fn set_scope(cx: &mut VisualTestContext, tint: TintScope) {
        cx.update(|window, cx| {
            cx.set_global(crate::theme::TerminalLook {
                scheme: Some(Scheme::Night),
                tint,
                ..crate::theme::TerminalLook::default()
            });
            window.refresh();
        });
    }

    /// APP-123: the picture is behind ordinary panes only: never production's (whatever the tint setting), a tinted one
    /// or one with its own colour.
    #[gpui::test]
    fn a_picture_is_never_behind_production(cx: &mut TestAppContext) {
        let _labels = crate::workspace::labels_test_lock();
        cx.executor().allow_parking();
        let (term, _wire, _feed, cx) = pane_fed(cx, b"");
        if !crate::env_tint::allowed(crate::theme::theme(), false) {
            return;
        }
        let file = std::env::temp_dir().join(format!("myxterm-ground-{}.bmp", std::process::id()));
        // A 1 by 1 pixel BMP, white.
        let mut bmp = b"BM".to_vec();
        for n in [
            58u32,
            0,
            54,
            40,
            1,
            1,
            0x0018_0001,
            0,
            4,
            0,
            0,
            0,
            0,
            0x00FF_FFFF,
        ] {
            bmp.extend(n.to_le_bytes());
        }
        std::fs::write(&file, bmp).expect("write");
        set_scope(cx, TintScope::Off);
        let choice = crate::term_picture::Choice {
            file: file.display().to_string(),
            ..Default::default()
        };
        cx.update(|_, cx| crate::term_picture::set(choice, cx));
        settle(cx);
        cx.update(|_, cx| {
            assert_eq!(crate::term_picture::problem(cx), None);
            assert!(crate::term_picture::is_ready(cx));
        });
        let shown = |cx: &mut VisualTestContext| {
            let plain = term.read_with(cx, |t, _| t.plain_ground);
            cx.update(|_, cx| crate::term_picture::for_pane(plain, None, cx).is_some())
        };
        assert!(shown(cx), "a session without an environment");
        let bind = |env: &str, cx: &mut VisualTestContext| {
            term.update(cx, |t, cx| {
                t.bind_session(Some("s1".into()), true, Some(env.into()));
                cx.notify();
            });
            settle(cx);
        };
        bind("prod", cx);
        assert!(!shown(cx), "production, with the tint off");
        bind("lab", cx);
        assert!(shown(cx));
        // BUG-252: a saved local shell marked so, too.
        let shell = crate::terminal_view::Identity::Local { shell: "sh".into() };
        let was = term.update(cx, |t, _| std::mem::replace(&mut t.identity, shell));
        bind("prod", cx);
        assert!(!shown(cx), "a local session marked production");
        term.update(cx, |t, _| t.identity = was);
        bind("lab", cx);
        assert!(shown(cx));
        set_scope(cx, TintScope::All);
        settle(cx);
        assert!(!shown(cx), "the environment's tint is what shows");
        set_scope(cx, TintScope::Off);
        let own = crate::env_tint::SessionColours {
            background: Some(0x3366FF),
            ..Default::default()
        };
        term.update(cx, |t, cx| t.set_colours(own, cx));
        settle(cx);
        assert!(!shown(cx), "the session's own colour");
        cx.update(|_, cx| crate::term_picture::set(Default::default(), cx));
        settle(cx);
        cx.update(|_, cx| assert!(!crate::term_picture::is_ready(cx)));
        let _ = std::fs::remove_file(file);
    }

    #[gpui::test]
    fn the_background_follows_scope_session_and_labels(cx: &mut TestAppContext) {
        let _labels = crate::workspace::labels_test_lock();
        cx.executor().allow_parking();
        let (term, _wire, _feed, cx) = pane_fed(cx, b"");
        // Tinting never happens in high contrast; another test may have set the theme, so expect what it allows.
        let can = crate::env_tint::allowed(crate::theme::theme(), false);
        let plain = Scheme::Night.palette();
        set_scope(cx, TintScope::Off);
        term.update(cx, |t, cx| {
            t.bind_session(Some("s1".into()), true, Some("prod".into()));
            cx.notify();
        });
        settle(cx);
        let state = |cx: &mut VisualTestContext| {
            term.read_with(cx, |t, _| {
                (
                    t.tint_percent(),
                    t.palette.background,
                    t.palette_plain.clone(),
                )
            })
        };
        assert_eq!(state(cx).0, 0, "off by default");
        assert_eq!(state(cx).1, plain.background);
        set_scope(cx, TintScope::All);
        settle(cx);
        let (pct, bg, kept) = state(cx);
        if can {
            assert_eq!(pct, 10, "the PROD wash on Night");
            assert_ne!(bg, plain.background);
        }
        assert_eq!(kept, plain, "Save output keeps the untinted palette");
        let none = crate::env_tint::SessionColours {
            tint_off: true,
            ..Default::default()
        };
        // The highlight colours were resolved for the palette in use.
        let roles = term.read_with(cx, |t, _| t.roles);
        assert_eq!(
            roles,
            myxterm_highlight::RoleColours::resolve(&plain.ansi, plain.foreground, bg)
        );
        term.update(cx, |t, cx| t.set_colours(none, cx));
        settle(cx);
        assert_eq!(state(cx).0, 0, "the session's None");
        // Issue #442: the session's own colours, with the scope off as well; never in the saved output's palette.
        let own = crate::env_tint::SessionColours {
            background: Some(0x3366FF),
            cursor: Some(0x00FF00),
            ..Default::default()
        };
        term.update(cx, |t, cx| {
            t.rebind_safety(false, None, cx);
            t.set_colours(own, cx);
        });
        set_scope(cx, TintScope::Off);
        settle(cx);
        let (pct, bg, kept) = state(cx);
        if can {
            assert!(pct > 0 && bg != plain.background);
            assert_eq!(term.read_with(cx, |t, _| t.palette.cursor), 0x00FF00);
        }
        assert_eq!(kept, plain);
        set_scope(cx, TintScope::All);
        term.update(cx, |t, cx| t.rebind_safety(true, Some("prod".into()), cx));
        settle(cx);
        if can {
            assert_eq!(state(cx).0, 10, "PROD's own wash wins");
        }
        term.update(cx, |t, cx| t.set_colours(Default::default(), cx));
        // Production only: a LAB pane stays plain, then takes teal under All.
        term.update(cx, |t, cx| t.rebind_safety(false, Some("lab".into()), cx));
        set_scope(cx, TintScope::Production);
        settle(cx);
        assert_eq!(state(cx).0, 0);
        set_scope(cx, TintScope::All);
        settle(cx);
        assert_eq!(state(cx).0, if can { 7 } else { 0 });
        // A label edited while the pane is open: the pane follows without a rebind (labels generation).
        let label = |colour, production_like| {
            EnvLabels::new(vec![EnvLabel {
                name: "qa-tint".into(),
                colour,
                production_like,
            }])
            .expect("label")
        };
        env_labels::install(label(EnvColour::Blue, false));
        term.update(cx, |t, cx| {
            t.rebind_safety(false, Some("qa-tint".into()), cx)
        });
        settle(cx);
        let blue = state(cx).1;
        env_labels::install(label(EnvColour::Green, false));
        term.update(cx, |_, cx| cx.notify());
        settle(cx);
        if can {
            assert_ne!(state(cx).1, blue, "the new colour without a rebind");
        }
        env_labels::install(EnvLabels::default());
        set_scope(cx, TintScope::Off);
    }

    /// A local shell is never tinted, whatever its environment says.
    #[gpui::test]
    fn a_local_pane_is_never_tinted(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let (term, _wire, _feed, cx) = pane_fed(cx, b"");
        term.update(cx, |t, _| {
            t.identity = super::Identity::Local { shell: "sh".into() };
        });
        set_scope(cx, TintScope::All);
        term.update(cx, |t, cx| {
            t.bind_session(Some("s1".into()), true, Some("prod".into()));
            cx.notify();
        });
        settle(cx);
        assert_eq!(term.read_with(cx, |t, _| t.tint_percent()), 0);
        set_scope(cx, TintScope::Off);
    }
}

/// Line times (TERM-123) in a real pane.
#[cfg(test)]
mod line_time_tests {
    use super::scrollbar_tests::{pane_fed, settle};
    use super::*;
    use gpui::TestAppContext;
    use std::io::Write as _;

    #[gpui::test]
    fn times_show_only_after_they_are_turned_on_and_never_resize_the_grid(cx: &mut TestAppContext) {
        let (term, _wire, mut feed, cx) = pane_fed(cx, b"before\r\n");
        settle(cx);
        // The reader thread delivers the output: not deterministic for the scheduler, so allowed here.
        cx.executor().allow_parking();
        let grid = term.read_with(cx, |t, _| t.session.size());
        term.update_in(cx, |t, window, cx| {
            t.toggle_line_times(&ToggleLineTimes, window, cx)
        });
        feed.write_all(b"after\r\n").expect("feed");
        settle(cx);
        let shown = |term: &Entity<TerminalView>, cx: &mut gpui::VisualTestContext| {
            term.read_with(cx, |t, _| {
                let snap = t.session.snapshot(&t.palette);
                crate::line_times::places(&snap, 12)
                    .into_iter()
                    .map(|(row, _)| snap.lines[row].text.trim_end().to_string())
                    .collect::<Vec<_>>()
            })
        };
        assert_eq!(shown(&term, cx), ["after"]);
        assert_eq!(term.read_with(cx, |t, _| t.session.size()), grid);

        // Copied: the line with its time, the older one marked as not known.
        term.update_in(cx, |t, window, cx| {
            t.session
                .selection_start(0, 0, CellSide::Left, SelectKind::Simple);
            t.session.selection_update(4, 1, CellSide::Right);
            t.copy_with_times(&CopyWithTimes, window, cx);
        });
        let copied = cx
            .read_from_clipboard()
            .and_then(|c| c.text())
            .expect("copied");
        let lines: Vec<_> = copied.lines().collect();
        assert_eq!(lines[0], "- before");
        assert!(
            lines[1].starts_with("20") && lines[1].ends_with(" after"),
            "{copied}"
        );
        assert!(!copied.chars().any(myxterm_terminal::marks::is_sentinel));
        assert_eq!(
            term.read_with(cx, |t, _| t.session.selection_text())
                .as_deref(),
            Some("before\nafter"),
            "a plain copy has no times"
        );

        term.update_in(cx, |t, window, cx| {
            t.toggle_line_times(&ToggleLineTimes, window, cx)
        });
        settle(cx);
        assert!(shown(&term, cx).is_empty());
    }
}

#[cfg(test)]
mod close_key_tests {
    use super::closes_the_window;

    #[test]
    fn alt_f4_is_the_systems_on_windows_only() {
        let k = |s| gpui::Keystroke::parse(s).expect(s);
        assert!(closes_the_window(&k("alt-f4"), true));
        assert!(!closes_the_window(&k("alt-f4"), false));
        for other in [
            "f4",
            "ctrl-f4",
            "shift-f4",
            "alt-shift-f4",
            "ctrl-alt-f4",
            "alt-f3",
        ] {
            assert!(!closes_the_window(&k(other), true), "{other}");
        }
    }
}
