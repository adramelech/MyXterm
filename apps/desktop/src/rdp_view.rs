//! RDP in a tab (PROTO-003): the built-in RDP client, the default wherever the RDP engine is installed (Settings >
//! RDP client).
//!
//! The protocol runs in a `myxterm-rdp-engine` helper process per tab (RDP_EMBED_R1 B1); this view supervises it
//! through `myxterm_rdp::Client`, draws its framebuffer and forwards input.
//!
//! - **Cards before pixels** (Q3.10): sign-in, certificate trust, changed certificate, connecting and ended states
//!   are drawn by MyXterm in place of the remote image, never over a live one. Credentials are asked only in the
//!   pre-connect card: typed into a [`SecureInput`] or released from the vault, moved into the helper's request and
//!   wiped here. Nothing is written anywhere else.
//! - **Identity strip** above the desktop, outside the remote's pixels (UI_SPEC §5): environment plate, host,
//!   security (NLA / TLS only), keyboard state, and the band. PROD: Connect needs a second press; closing asks.
//!   In full screen on one monitor (issue #561) it lies over the picture and rests as a coloured line while a desktop
//!   that isn't PROD has the keyboard (`monitors.rs`).
//! - **Keyboard** (Q4): *released* until a click in the desktop or Enter; *captured* then: every key goes to the
//!   remote (an app-level keystroke interceptor runs before the keymap) except the release chord
//!   ([`RELEASE_CHORD`]) and the OS's own (⌘Q, ⌘Tab, ⌘H, ⌘M on macOS). Focus loss releases every key. Text keys
//!   are left to the OS text-input system and what it commits is sent as Unicode (the pane is an
//!   [`EntityInputHandler`]), so synthetic typing, IME, dead keys, dictation and the character viewer type the
//!   right characters; key-ups recover a named key's press the platform dropped (`myxterm_rdp::input`).
//! - **Drawing**: the framebuffer is cut into 254 px tiles; only damaged tiles are re-uploaded, at most once per
//!   rendered frame, nothing while the tab is hidden (the helper is told to stop sending and the server to suppress
//!   output). Unpatched GPUI has no sub-rect texture update (B3), so each damaged tile is a new image: allocation and
//!   upload per damaged tile, not zero (P-7 is not met yet).
//! - **Resize**: a settled pane size (debounced) asks the server over Display Control; servers without it are scaled
//!   to fit, aspect kept.

mod folders;
mod from_folder;
mod gateway;
mod keys;
mod monitors;
pub(crate) use monitors::monitor_titles;
mod ssh;
#[cfg(test)]
pub(crate) use monitors::two_monitors_for_test;
pub use monitors::{Display, displays};

use crate::app_settings::{RdpSharp, RdpSystemKeys};
use crate::rdp_files::{Download, Next, Offer, OfferedFile, Sending};
use crate::same_login::SameLogin;
use crate::secure_input::SecureInput;
use crate::text_input::TextInput;
use crate::theme::{self, c, color, size};
use crate::workspace::keeps_prod;
use gpui::{
    App, Bounds, ClickEvent, Context, CursorStyle, ElementInputHandler, Entity, EntityInputHandler,
    EventEmitter, FocusHandle, Focusable, KeyDownEvent, KeyUpEvent, KeyboardButton, Keystroke,
    ModifiersChangedEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels,
    RenderImage, Role, ScrollDelta, ScrollEvent, Subscription, Task, Toggled, UTF16Selection,
    Window, canvas, div, prelude::*, px, size as gsize,
};
use myxterm_l10n::{tr, trn};
use myxterm_rdp::client::{Flush, Outbox, TrySend};
use myxterm_rdp::host_security::{HostSecurity, TlsGate};
use myxterm_rdp::input::{Keyboard, Mods, Wheel, is_text_key};
use myxterm_rdp::proto::{
    ClipboardMode, Command, ConnectRequest, Event, NlaPolicy, RemoteFile, SecretText, SoundMode,
    SoundState, Stage, clipboard_text_fits,
};
use myxterm_rdp::{Client, Rect, Update};
use myxterm_sessions::{Entry, RDP_PORT};
use myxterm_tlstrust::{CertInfo, CertPin, fingerprint_hex};
use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use zeroize::Zeroizing;

use crate::reconnect::KeyGuard;
pub use crate::remote_view::capture::RELEASE_CHORD;
use crate::remote_view::capture::{
    clipboard_chord, is_release_chord, mods, os_reserved, plain_tab,
};
use crate::remote_view::chrome::{self, strip_button};
#[cfg(test)]
use crate::remote_view::tiles::tile_image;
use crate::remote_view::tiles::{self, Tile};
pub(crate) use gateway::assign_gateway_credential;
use gateway::{Gateway, GatewayShape, Whose};

/// The local cursor for the remote pointer's shape. The UI toolkit has no hidden cursor and no move cursor: both
/// show the arrow (the remote still draws nothing for a hidden pointer).
fn cursor_for(shape: myxterm_rdp::proto::PointerShape) -> CursorStyle {
    use myxterm_rdp::proto::PointerShape as P;
    match shape {
        P::Arrow | P::Move | P::Hidden => CursorStyle::Arrow,
        P::Text => CursorStyle::IBeam,
        P::Hand => CursorStyle::PointingHand,
        P::ResizeLeftRight => CursorStyle::ResizeLeftRight,
        P::ResizeUpDown => CursorStyle::ResizeUpDown,
        P::ResizeNwSe => CursorStyle::ResizeUpLeftDownRight,
        P::ResizeNeSw => CursorStyle::ResizeUpRightDownLeft,
    }
}

const RESIZE_DEBOUNCE: Duration = Duration::from_millis(300);
/// Desktop size before the pane has been measured.
const DEFAULT_SIZE: (u16, u16) = (1280, 800);

/// The remote desktop's size for a pane of `w` x `h` layout px (issue #347), `u` pixels to one layout px, made valid as
/// the helper will ([`myxterm_rdp::proto::valid_size`]). Review M3: the layout size came from a division by `u`, so it is
/// turned back with [`myxterm_ui_scale::os_px_floor`], never a plain `floor` (one pixel short, and the whole image
/// resampled). A pane below 50 layout px (not laid out yet) asks for the default size.
fn pane_pixels(w: f32, h: f32, u: f32) -> (u16, u16) {
    if w < 50.0 || h < 50.0 {
        return DEFAULT_SIZE;
    }
    let side = |v: f32| myxterm_ui_scale::os_px_floor(v, u).min(8192.0) as u16;
    myxterm_rdp::proto::valid_size(side(w), side(h))
}

/// The desktop to ask for: width, height and the scale the remote draws at, in percent (issue #354). `u` is the
/// interface size, `device` the window's device pixels per layout px (the OS display scale times `u`).
///
/// Sharp: the pane's own device pixels, one remote pixel each, and the OS display scale goes to the remote, which draws
/// text and windows at that scale, as Microsoft's client does. MyXterm's interface size stays its own. Otherwise: the
/// pane's OS pixels at 100 %, stretched here (servers that ignore the scale would show tiny text). Automatic is sharp
/// where the stretching blurs, at 125 %, 150 % or 175 %; at 200 % every pixel is doubled cleanly, and four times the
/// pixels cost time and memory nobody measured yet (review RDP_SCALED_DPI_354_R1 F2).
fn desktop_for(w: f32, h: f32, u: f32, device: f32, sharp: RdpSharp) -> (u16, u16, u16) {
    let os = device / u;
    let sharp = match sharp {
        RdpSharp::Always => true,
        RdpSharp::Never => false,
        RdpSharp::Auto => (os - os.round()).abs() > 0.01,
    };
    if !sharp || !os.is_finite() || os <= 1.0 {
        let (w, h) = pane_pixels(w, h, u);
        return (w, h, 100);
    }
    let (w, h) = pane_pixels(w, h, device);
    (w, h, (os * 100.0).round().clamp(100.0, 500.0) as u16)
}

/// Settings > Remote desktop > "Remember RDP passwords" (issue #539), for sign-in cards from now on.
static REMEMBER: AtomicBool = AtomicBool::new(false);

pub fn set_remember(on: bool) {
    REMEMBER.store(on, Ordering::Relaxed);
}

/// Settings > Remote desktop > "Sharp RDP picture on scaled displays" (issue #354), for sessions connected from now on:
/// the place in [`RdpSharp::ALL`].
static SHARP: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

pub fn set_sharp(choice: RdpSharp) {
    SHARP.store(choice as u8, Ordering::Relaxed);
}

/// What a session connects with: its own answer first, else the app setting.
fn sharp_for(own: Option<bool>) -> RdpSharp {
    match own {
        Some(true) => RdpSharp::Always,
        Some(false) => RdpSharp::Never,
        None => sharp(),
    }
}

fn sharp() -> RdpSharp {
    RdpSharp::ALL
        .get(usize::from(SHARP.load(Ordering::Relaxed)))
        .copied()
        .unwrap_or_default()
}

/// A key the Windows-key hook took: which grab's, and when.
struct WinKey {
    grab: u64,
    key: myxterm_win_key::Key,
    at: Instant,
}

/// What the hook took and the view has not sent yet, in order.
#[derive(Default)]
struct WinKeys {
    keys: Vec<WinKey>,
    /// More came than [`WIN_KEYS_MAX`]: all before `keys` was dropped.
    lost: bool,
}

impl WinKeys {
    fn push(&mut self, key: WinKey) {
        if self.keys.len() >= WIN_KEYS_MAX {
            self.keys.clear();
            self.lost = true;
        }
        self.keys.push(key);
    }
}

/// Keys the hook may have waiting for the UI at most, and for how long.
const WIN_KEYS_MAX: usize = 64;
const WIN_KEY_STALE: Duration = Duration::from_secs(1);

/// Settings > Remote desktop > "Windows key, Alt+Tab" (issue #462), read when a desktop takes the keyboard: the place in
/// [`RdpSystemKeys::ALL`].
static SYSTEM_KEYS: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
/// The person was told once that Alt+Tab goes to the remote (Microsoft's client keeps it here unless in full screen).
static SYSTEM_KEYS_NOTE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn set_system_keys_note(shown: bool) {
    SYSTEM_KEYS_NOTE.store(shown, Ordering::Relaxed);
}

pub fn system_keys_note() -> bool {
    SYSTEM_KEYS_NOTE.load(Ordering::Relaxed)
}

/// Without a key or pointer event for so long, a grab that would keep this computer from locking is let go of.
const GRAB_IDLE: Duration = Duration::from_secs(30);

/// This computer's lock shortcut where a grab keeps it from the desktop: Super+L, and Ctrl+Alt+L of KDE, Xfce and Cinnamon.
/// It locks here, never there (review REMOTE_DESKTOPS_CODE_R1 M4). On Windows the hook does it.
fn is_lock_shortcut(k: &Keystroke) -> bool {
    let m = &k.modifiers;
    k.key == "l" && !m.shift && (m.platform != (m.control && m.alt)) && (m.control == m.alt)
}

pub fn set_system_keys(choice: RdpSystemKeys) {
    SYSTEM_KEYS.store(choice as u8, Ordering::Relaxed);
}

fn system_keys() -> RdpSystemKeys {
    RdpSystemKeys::ALL
        .get(usize::from(SYSTEM_KEYS.load(Ordering::Relaxed)))
        .copied()
        .unwrap_or_default()
}

/// Settings > Remote desktop > "Clipboard in RDP and VNC tabs" (RDP_CLIPBOARD.md §6). Off: the channel isn't even registered.
static CLIPBOARD_ALLOWED: AtomicBool = AtomicBool::new(true);

/// Applies the clipboard setting to RDP tabs connected from now on.
pub fn set_clipboard_allowed(on: bool) {
    CLIPBOARD_ALLOWED.store(on, Ordering::Relaxed);
}

/// Settings allow remote desktops to share the clipboard.
pub(crate) fn clipboard_allowed() -> bool {
    CLIPBOARD_ALLOWED.load(Ordering::Relaxed)
}

/// Remote text reaches the local clipboard only this soon after the user's last input in that pane
/// (RDP_CLIPBOARD_R1 Q1): a remote that copies on its own can't swap the clipboard behind the user's back.
const REMOTE_COPY_WINDOW: Duration = Duration::from_secs(3);

/// A second paste press confirming a multi-line paste into a PROD host must come this soon (RDP_CLIPBOARD_R1 B7).
pub(crate) const PROD_CONFIRM_WINDOW: Duration = Duration::from_secs(5);

/// What remote text may do on arrival.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum RemoteCopy {
    /// Straight to the OS clipboard.
    Write,
    /// Kept in the pane; "Copy remote text" in the strip puts it on the clipboard.
    Hold,
}

pub(crate) fn remote_copy(captured: bool, since_input: Option<Duration>) -> RemoteCopy {
    match since_input {
        Some(d) if captured && d <= REMOTE_COPY_WINDOW => RemoteCopy::Write,
        _ => RemoteCopy::Hold,
    }
}

/// File paths on the OS clipboard (files copied in Finder or Explorer), if any. Copies that came from a remote
/// (the staging folder) don't count: they are never offered back (RDP_CLIPBOARD_R1 B6, for files).
fn clipboard_paths(cx: &mut gpui::App) -> Option<Vec<PathBuf>> {
    cx.read_from_clipboard()?
        .entries()
        .iter()
        .find_map(|e| match e {
            gpui::ClipboardEntry::ExternalPaths(p) => {
                let own: Vec<PathBuf> = p
                    .paths()
                    .iter()
                    .filter(|p| !crate::rdp_files::is_staged(p))
                    .cloned()
                    .collect();
                (!own.is_empty()).then_some(own)
            }
            _ => None,
        })
}

/// How soon after a copy gesture the remote's file list must arrive to come to the clipboard by itself.
const COPY_GESTURE_WINDOW: Duration = Duration::from_secs(2);

/// Copy or cut in the remote (after [`clipboard_chord`]): Ctrl+C, Ctrl+X, Ctrl+Insert.
fn is_copy(key: &str, m: Mods) -> bool {
    m.control && !m.alt && !m.platform && matches!(key, "c" | "x" | "insert")
}

/// A text with a fingerprint at its end: a line ends only after four bytes, never inside one.
pub(crate) fn fingerprint_text(text: &str) -> gpui::Div {
    let parts: Vec<&str> = text.split_inclusive(':').collect();
    let (before, bytes) = parts.split_at(parts.len() % 4);
    div()
        .flex()
        .flex_wrap()
        .children((!before.is_empty()).then(|| div().child(before.concat())))
        .children(bytes.chunks(4).map(|b| div().child(b.concat())))
}

/// A fingerprint of the OS clipboard (text and file paths), to tell whether it changed.
fn clip_fingerprint(cx: &mut gpui::App) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    if let Some(item) = cx.read_from_clipboard() {
        for e in item.entries() {
            match e {
                gpui::ClipboardEntry::String(t) => t.text().hash(&mut h),
                gpui::ClipboardEntry::ExternalPaths(p) => p.paths().hash(&mut h),
                gpui::ClipboardEntry::Image(i) => i.bytes().hash(&mut h),
            }
        }
    }
    h.finish()
}

/// "3.2 GB", "740 MB" for notices.
fn human_size(bytes: u64) -> String {
    const GB: u64 = 1 << 30;
    const MB: u64 = 1 << 20;
    if bytes >= GB {
        format!("{:.1} GB", bytes as f64 / GB as f64)
    } else {
        format!("{} MB", bytes.div_ceil(MB))
    }
}

/// "Skipped: a (why), b (why)…" for the strip notice.
fn skipped_text(skipped: &[(String, &'static str)]) -> String {
    if skipped.is_empty() {
        return String::new();
    }
    let shown: Vec<String> = skipped
        .iter()
        .take(3)
        .map(|(n, why)| format!("{n} ({why})"))
        .collect();
    let more = skipped.len().saturating_sub(3);
    if more > 0 {
        tr!(
            "Skipped: {list} and {more} more.",
            list = shown.join(", "),
            more = more
        )
    } else {
        tr!("Skipped: {list}.", list = shown.join(", "))
    }
}

/// The clipboard holds what a password manager copied: it goes to a remote desktop only when it is pasted (review
/// REMOTE_DESKTOPS_CODE_R1 S4).
#[cfg(not(test))]
pub(crate) fn clipboard_is_secret() -> bool {
    myxterm_secret_seen::marked()
}

#[cfg(test)]
thread_local!(static SECRET: std::cell::Cell<bool> = const { std::cell::Cell::new(false) });

/// Tests have a clipboard of their own, never the person's.
#[cfg(test)]
pub(crate) fn clipboard_is_secret() -> bool {
    SECRET.get()
}

#[cfg(test)]
pub(crate) fn mark_clipboard_secret(on: bool) {
    SECRET.set(on);
}

pub(crate) fn text_hash(s: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    s.hash(&mut h);
    h.finish()
}

/// Paste in the remote: Ctrl+V (after [`clipboard_chord`]) or Shift+Insert.
fn is_paste(key: &str, m: Mods) -> bool {
    (key == "v" && m.control && !m.alt && !m.platform)
        || (key == "insert" && m.shift && !m.control && !m.alt && !m.platform)
}

/// On the sign-in card when an NLA server asked for a password and none was typed (BUG-054).
pub(crate) fn nla_needs_credentials() -> &'static str {
    tr!(
        "This server signs in with Network Level Authentication (NLA): type the user name and password, then press Connect. Nothing was sent."
    )
}

/// Said when a server refused an account without a password (issue #471).
fn blank_refused() -> &'static str {
    tr!(
        "MyXterm sent a blank password, because \u{201c}This account has no password\u{201d} is ticked. Windows usually refuses one over the network unless its policy \u{201c}Limit local account use of blank passwords to console logon only\u{201d} is off."
    )
}

/// Said instead of "wrong user name or password" when the password was blank on purpose.
fn blank_wrong() -> &'static str {
    tr!(
        "The server didn't take a blank password for this user name. The account may have a password, or the name is wrong. Reconnect and type them."
    )
}

/// [`nla_needs_credentials`] for an account without a password: only the user name is missing.
fn nla_needs_user() -> &'static str {
    tr!(
        "This server signs in with Network Level Authentication (NLA): type the user name, then press Connect. Nothing was sent."
    )
}

/// The sign-in card's Tab stops, in screen order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CardStop {
    /// "Use it" and "Never for this session" of the folder's login (SESS-002).
    FolderUse,
    FolderNever,
    /// The Remote Desktop Gateway's fields, as the computer's below.
    GatewayUser,
    GatewayCredential,
    GatewayPassword,
    GatewayRemember,
    User,
    /// "Use the saved credential …" (sessions with a credential).
    UseCredential,
    Password,
    /// "This account has no password".
    Blank,
    /// "Remember this password …".
    Remember,
    Connect,
    SystemClient,
}

/// What the sign-in card shows, as far as Tab is concerned.
#[derive(Clone, Copy, Debug)]
pub(crate) struct CardShape {
    /// The question about the folder's login shows.
    pub folder: bool,
    /// A gateway with its own user name and password.
    pub gateway: Option<GatewayShape>,
    /// The session has a saved credential (its checkbox shows).
    pub credential: bool,
    /// The password field shows (not the saved-credential hint in its place).
    pub password: bool,
    /// "This account has no password" shows.
    pub blank: bool,
    /// "Remember this password" shows.
    pub remember: bool,
    /// Connect shows.
    pub connect: bool,
}

/// Every control of the card, top to bottom then left to right (BUG-053, BUG-082).
pub(crate) fn card_stops(s: CardShape) -> Vec<CardStop> {
    let mut v = Vec::new();
    if s.folder {
        v.extend([CardStop::FolderUse, CardStop::FolderNever]);
    }
    if let Some(g) = s.gateway {
        v.push(CardStop::GatewayUser);
        if g.credential {
            v.push(CardStop::GatewayCredential);
        }
        if g.password {
            v.push(CardStop::GatewayPassword);
        }
        if g.remember {
            v.push(CardStop::GatewayRemember);
        }
    }
    v.push(CardStop::User);
    if s.credential {
        v.push(CardStop::UseCredential);
    }
    if s.password {
        v.push(CardStop::Password);
    }
    if s.blank {
        v.push(CardStop::Blank);
    }
    if s.remember {
        v.push(CardStop::Remember);
    }
    if s.connect {
        v.push(CardStop::Connect);
    }
    if !crate::edition::STORE {
        v.push(CardStop::SystemClient);
    }
    v
}

/// Where Tab (`back` false) or Shift+Tab goes on the sign-in card from `from` (the focused stop, if any): the next or
/// previous stop, wrapping inside the card. From outside the stops (the pane itself) Tab starts at the first stop and
/// Shift+Tab at the last.
pub(crate) fn card_tab(stops: &[CardStop], from: Option<CardStop>, back: bool) -> Option<CardStop> {
    let at = from.and_then(|f| stops.iter().position(|s| *s == f));
    crate::session_editor::step(stops.len(), at, !back).map(|i| stops[i])
}

/// Whether a keep-alive wake sends its nudge (issue #288): only while connected, idle for the whole interval, and
/// never in the middle of a drag.
pub(crate) fn keep_alive_due(connected: bool, button_held: bool, idle: bool) -> bool {
    connected && !button_held && idle
}

/// The keep-alive nudge (issue #288): the pointer one pixel aside and back to where it was (the desktop's centre if
/// it never moved). Pointer moves only: never a key, never a click.
fn keep_alive_nudge(pointer: Option<(u16, u16)>, remote: (u16, u16)) -> [Command; 2] {
    let (w, h) = (remote.0.max(2), remote.1.max(1));
    let (x, y) = pointer.unwrap_or((w / 2, h / 2));
    let (x, y) = (x.min(w - 1), y.min(h - 1));
    let aside = if x + 1 < w { x + 1 } else { x - 1 };
    [
        Command::MouseMove { x: aside, y },
        Command::MouseMove { x, y },
    ]
}

fn button_index(b: MouseButton) -> Option<u8> {
    Some(match b {
        MouseButton::Left => 0,
        MouseButton::Middle => 1,
        MouseButton::Right => 2,
        MouseButton::Navigate(gpui::NavigationDirection::Back) => 3,
        MouseButton::Navigate(gpui::NavigationDirection::Forward) => 4,
    })
}

/// `DOMAIN\user` → (`DOMAIN`, `user`); anything else (`user`, `user@domain`) is the user name as typed.
pub fn split_domain(user: &str) -> (String, String) {
    match user.split_once('\\') {
        Some((d, u)) if !d.is_empty() && !u.is_empty() => (d.to_string(), u.to_string()),
        _ => (String::new(), user.to_string()),
    }
}

/// (domain, name) of `CORP\ann`, `ann@corp.example` or `ann`, in small letters.
fn account(user: &str) -> (String, String) {
    let (domain, name) = split_domain(&user.trim().to_lowercase());
    match name.split_once('@') {
        Some((name, domain)) => (domain.to_string(), name.to_string()),
        None => (domain, name),
    }
}

/// Whether two ways to write a user name can mean one account. A name without a domain fits any, and `CORP` is usually
/// the first part of `corp.example`.
fn same_user(a: &str, b: &str) -> bool {
    let ((domain_a, a), (domain_b, b)) = (account(a), account(b));
    let short = |domain: &str| domain.split('.').next().unwrap_or_default().to_string();
    let any = domain_a.is_empty() || domain_b.is_empty();
    a == b && (any || short(&domain_a) == short(&domain_b))
}

/// Whose saved credential it is when that isn't `user`, who signs in: the user in its record (`of`), or else the
/// session's (`own`). The session's own name fits however it is written, because it was saved with the credential.
fn other_user(of: &Option<String>, own: &Option<String>, user: &str) -> Option<String> {
    let own = own.as_deref().map(str::trim);
    let of = of.as_deref().or(own)?;
    let fits = own.is_some_and(|o| o.eq_ignore_ascii_case(user)) || same_user(of, user);
    (!fits).then(|| of.to_string())
}

fn other_user_text(label: &str, of: &str, user: &str) -> String {
    tr!(
        "The saved credential \u{201c}{label}\u{201d} is for user {of}, so it isn't used or replaced for {user}. Type the password.",
        label = label,
        of = of,
        user = user
    )
}

/// How long a PROD first press stays armed.
pub(crate) const PROD_ARM: std::time::Duration = std::time::Duration::from_secs(10);

/// A PROD connect needs a second press within [`PROD_ARM`] of the first.
pub(crate) fn prod_confirmed(armed: Option<std::time::Instant>, now: std::time::Instant) -> bool {
    armed.is_some_and(|t| now.saturating_duration_since(t) < PROD_ARM)
}

/// Where RDP certificate pins live: next to the sessions file. Not secrets.
pub(crate) fn pins_path() -> Option<std::path::PathBuf> {
    // A test with credentials in memory that needs pins says so; its profile is a throw-away one.
    let test = cfg!(test) && std::env::var_os("MYXTERM_TEST_PINS").is_some();
    if std::env::var_os("MYXTERM_DEMO").is_some() && !test {
        return None;
    }
    myxterm_sessions::data_dir().map(|d| d.join("cert_pins.txt"))
}

/// The per-host record of NLA / accepted TLS, next to the pins (RDP_TLS_GFX_R1 A-1). None in demo mode.
fn host_security_path() -> Option<std::path::PathBuf> {
    if std::env::var_os("MYXTERM_DEMO").is_some() {
        return None;
    }
    // A test outside a throw-away profile never reads or writes the person's own.
    #[cfg(test)]
    if std::env::var_os("MYXTERM_TEST_PROFILE").is_none() {
        let dir = std::env::temp_dir().join(format!("myxterm-rdp-seen-{}", std::process::id()));
        return std::fs::create_dir_all(&dir)
            .ok()
            .map(|()| dir.join("rdp_security.txt"));
    }
    myxterm_sessions::data_dir().map(|d| d.join("rdp_security.txt"))
}

fn host_security() -> Option<HostSecurity> {
    HostSecurity::open(&host_security_path()?).ok()
}

/// The session's "Require NLA" setting as the engine's policy.
pub(crate) fn nla_policy(e: &Entry) -> NlaPolicy {
    match e.desktop.nla {
        myxterm_sessions::RdpNla::Require => NlaPolicy::Require,
        myxterm_sessions::RdpNla::Prefer => NlaPolicy::Prefer,
    }
}

/// The certificate pinned in `scope` for `host:port` in the pin file at `path`: `Ok(None)` only when the file says nothing is
/// pinned (or doesn't exist yet: first use). A file that can't be read, or a line that may have been this host's pin
/// and can't be read, is an error with the card's text, never "no pin" (BUG-068: that turned every pinned host into
/// "whatever the system trusts" and a changed certificate into a first-use prompt).
pub(crate) fn pin_in_scope(
    path: &std::path::Path,
    scope: &str,
    host: &str,
    port: u16,
) -> Result<Option<[u8; 32]>, String> {
    use myxterm_tlstrust::pins::{Lookup, PinStore};
    let store =
        PinStore::open(path).map_err(|e| pins_unreadable_text(path, &e.to_string(), host, port))?;
    match store.lookup(scope, host, port) {
        Lookup::Pinned(p) => Ok(Some(p.0)),
        Lookup::Unpinned => Ok(None),
        Lookup::Damaged { line } => Err(pin_damaged_text(path, line, host, port)),
    }
}

/// The whole pin file can't be read.
pub(crate) fn pins_unreadable_text(
    file: &std::path::Path,
    e: &str,
    host: &str,
    port: u16,
) -> String {
    tr!(
        safety,
        "MyXterm can't read its list of trusted certificates ({file}): {e}. Without it the certificate of {host}:{port} can't be checked, so nothing was sent. Repair the file, or remove it to start over (every server will ask to be trusted again), then press Connect.",
        file = file.display(),
        e = e,
        host = host,
        port = port
    )
}

/// A line of the pin file that may have been this server's can't be read.
pub(crate) fn pin_damaged_text(
    file: &std::path::Path,
    line: usize,
    host: &str,
    port: u16,
) -> String {
    tr!(
        safety,
        "Line {line} of MyXterm's list of trusted certificates ({file}) can't be read, so MyXterm can't tell which certificate you trusted for {host}:{port}. Nothing was sent. Correct or remove that line, then press Connect.",
        line = line,
        file = file.display(),
        host = host,
        port = port
    )
}

/// See [`pin_in_scope`]. Demo mode and a machine without a data folder have no pin file: the system's trust only.
fn stored_pin(scope: &str, host: &str, port: u16) -> Result<Option<[u8; 32]>, String> {
    match pins_path() {
        Some(p) => pin_in_scope(&p, scope, host, port),
        None => Ok(None),
    }
}

/// How a user's Disconnect ends the helper.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Hangup {
    /// No helper is running.
    Nothing,
    /// Still connecting: kill the helper and show the ended card now.
    Abandon,
    /// Input was still waiting behind a full queue (a paste being typed): the helper is behind by more than the
    /// app can take back, so it is killed at once instead of being asked.
    Kill,
    /// Ask the helper to say goodbye to the server ([`Client::disconnect`]: the queue is wiped, nothing more is
    /// typed, and the helper is killed if it doesn't take the request or doesn't go).
    Clean,
}

/// BUG-070: Disconnect must never wait behind input. `waiting`: frames in the pane's outbox when the user asked.
pub(crate) fn hangup_for(connected: bool, has_client: bool, waiting: usize) -> Hangup {
    match (has_client, connected) {
        (false, _) => Hangup::Nothing,
        (true, false) => Hangup::Abandon,
        (true, true) if waiting > 0 => Hangup::Kill,
        (true, true) => Hangup::Clean,
    }
}

pub enum RdpEvent {
    /// The note about the system's keys was shown and is remembered.
    SystemKeysNote,
    /// The user asked for the system client instead (fallback, RDP_EMBED_R1 Q6).
    OpenInSystemClient(Box<Entry>),
    /// "Remember this password" after a successful NLA sign-in: the credential is already in the OS keychain;
    /// the workspace assigns it to the saved session (one write of the sessions file, which never holds a secret).
    AssignCredential {
        session: String,
        /// Where that session led when this tab was made ([`crate::place::of`]).
        made_for: String,
        credential: String,
        label: String,
        /// The password is the one of this gateway (`host:port`), not the computer's.
        gateway: Option<String>,
    },
    /// The question about the folder's login was answered (SESS-002): used here, or never for this session.
    FolderLogin {
        offer: Box<myxterm_sessions::Offer>,
        use_it: bool,
    },
}

/// What "Remember this password" does with the typed password it holds, for one update from the helper.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum RememberStep {
    /// NLA sign-in succeeded (certificate verified, CredSSP accepted, connection finalized): store it now.
    Store,
    /// The outcome is known and it isn't a successful NLA sign-in: wipe it, store nothing.
    Discard,
    /// Still connecting.
    Wait,
}

pub(crate) fn remember_step(u: &Update) -> RememberStep {
    match u {
        Update::Event(Event::Connected { nla: true, .. }) => RememberStep::Store,
        Update::Event(Event::Connected { nla: false, .. })
        | Update::Event(Event::Failed { .. })
        | Update::Event(Event::Closed { .. })
        | Update::Event(Event::CertUntrusted(_))
        | Update::Event(Event::CertChanged { .. })
        | Update::Exited(_) => RememberStep::Discard,
        Update::Event(_) => RememberStep::Wait,
    }
}

/// The label of a remembered RDP password: "RDP <session>", without doubling a name that already starts with "RDP"
/// (BUG-055, owner, RC5: an unnamed session "RDP 203.0.113.5" saved "RDP RDP 203.0.113.5").
pub(crate) fn credential_label(session_name: &str) -> String {
    let name = session_name.trim();
    let named_rdp = name.get(..3).is_some_and(|p| p.eq_ignore_ascii_case("rdp"))
        && name[3..]
            .chars()
            .next()
            .is_none_or(|c| !c.is_alphanumeric());
    if named_rdp {
        name.to_string()
    } else {
        format!("RDP {name}")
    }
}

/// Creates the named credential for a remembered RDP password: label "RDP <session>", the typed user name, the
/// secret in the store's keychain only, scoped to exactly the session's host. Returns (id, label).
pub(crate) fn save_rdp_credential<S: myxterm_vault::SecretStore>(
    store: &mut myxterm_vault::CredentialStore<S>,
    session_name: &str,
    host: &str,
    username: &str,
    password: &str,
) -> Result<(String, String), String> {
    let label = credential_label(session_name);
    save_credential(store, &label, vec![host.to_string()], username, password)
}

/// A password credential for exactly `hosts`. Returns (id, label).
fn save_credential<S: myxterm_vault::SecretStore>(
    store: &mut myxterm_vault::CredentialStore<S>,
    label: &str,
    hosts: Vec<String>,
    username: &str,
    password: &str,
) -> Result<(String, String), String> {
    let label: String = label.chars().filter(|c| !c.is_control()).take(80).collect();
    let mut cred = myxterm_vault::Credential::new(&label, myxterm_vault::Kind::Password);
    cred.username = (!username.is_empty()).then(|| username.to_string());
    cred.hosts = hosts;
    let secret = myxterm_vault::Secret::from_slice(password.as_bytes());
    let id = store.add(cred, &secret).map_err(|e| e.to_string())?;
    Ok((id, label))
}

/// The pane message after a "Remember this password" write: (text, is an error). Shown in the pane, never a dialog.
pub(crate) fn remember_notice(
    saved: &Result<(String, String), String>,
    connected: bool,
) -> (String, bool) {
    match saved {
        Ok((_, label)) => (tr!("Saved as credential “{label}”", label = label), false),
        Err(e) => {
            let reason = e.trim().trim_end_matches('.');
            let reason = if reason.is_empty() {
                tr!("unknown error")
            } else {
                reason
            };
            let text = if connected {
                tr!(
                    "Couldn't save the password: {reason}; you're connected anyway",
                    reason = reason
                )
            } else {
                tr!("Couldn't save the password: {reason}", reason = reason)
            };
            (text, true)
        }
    }
}

/// A real checkbox (DES-007 §5.7, as in the session editor): a Tab stop with the focus ring, a 16 px box (on =
/// accent fill + check, off = inset + 3:1 border), Space or a click toggles, exposed as a checkbox with its state.
/// Enter is left to the card (it connects).
/// Shown in place of the password field while the saved credential is ticked (owner review 2026-11-30).
pub(crate) fn saved_password_hint() -> &'static str {
    tr!("Saved credential in use — click to type a password instead")
}

pub(crate) fn checkbox<V: 'static>(
    id: &'static str,
    focus: &FocusHandle,
    on: bool,
    text: String,
    toggle: impl Fn(&mut V, &mut Context<V>) + 'static,
    cx: &mut Context<V>,
) -> gpui::AnyElement {
    crate::workspace::focusable_flat(div().id(id))
        .debug_selector(move || id.into())
        .track_focus(focus)
        .role(Role::CheckBox)
        .aria_label(text.clone())
        .aria_toggled(if on { Toggled::True } else { Toggled::False })
        .flex()
        .items_center()
        .gap_2()
        .min_h(px(24.0))
        .px_1()
        .rounded(px(size::R_SM))
        .cursor_pointer()
        .on_click(cx.listener(move |this, ev: &ClickEvent, _, cx| {
            if let ClickEvent::Keyboard(k) = ev
                && k.button == KeyboardButton::Enter
            {
                return;
            }
            toggle(this, cx);
            cx.notify();
        }))
        .child(
            div()
                .size(px(16.0))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(size::R_SM))
                .when(!on, |d| {
                    d.bg(c(color::APP))
                        .border_1()
                        .border_color(c(color::CONTROL_BORDER))
                })
                .when(on, |d| {
                    d.bg(c(color::ACCENT_FILL)).child(crate::assets::icon(
                        "check",
                        12.0,
                        color::ON_ACCENT,
                    ))
                }),
        )
        .child(
            // Wraps inside the card (a flex item is as wide as its text unless it may shrink: Segoe UI is wider).
            div()
                .flex_1()
                .min_w_0()
                .text_size(px(size::UI_SECONDARY))
                .text_color(c(color::TEXT))
                .child(text),
        )
        .into_any_element()
}

/// Where a connection's password comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Source {
    /// The card's password field (read only when the helper asks).
    Typed,
    /// The session's named credential, released from the keychain (only when the helper asks, off the UI thread).
    Credential,
    /// "This account has no password" (issue #471): an empty password, because the user said so.
    Blank,
}

/// Decides when a connection's password may be read (security review finding on the first slice): only when the
/// helper reports a verified certificate (`Event::NeedPassword`), at most once per connection, and never again
/// after the server rejected the credentials (no automatic retry with the same secret: the user is asked).
///
/// Every gate has its own generation (one per connection attempt) and remembers the helper's nonce, so a slow
/// keychain read that finishes after a cancel or a reconnect is recognised as stale and dropped
/// ([`PasswordGate::is_current`]).
pub(crate) struct PasswordGate {
    source: Source,
    supplied: bool,
    rejected: bool,
    generation: u64,
    nonce: Option<u64>,
}

impl PasswordGate {
    pub(crate) fn new(source: Source) -> PasswordGate {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        PasswordGate {
            source,
            supplied: false,
            rejected: false,
            generation: NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            nonce: None,
        }
    }

    pub(crate) fn source(&self) -> Source {
        self.source
    }

    pub(crate) fn generation(&self) -> u64 {
        self.generation
    }

    /// Whether a password read for (`generation`, `nonce`) may still be sent: same connection attempt, the helper's
    /// current request, no rejection since.
    pub(crate) fn is_current(&self, generation: u64, nonce: u64) -> bool {
        self.generation == generation && self.nonce == Some(nonce) && !self.rejected
    }

    /// One helper update: `Some((source, nonce, nla))` exactly when the password may be read now (for NLA, or, after
    /// the TLS consent, for the Client Info PDU).
    pub(crate) fn on(&mut self, u: &Update) -> Option<(Source, u64, bool)> {
        match u {
            Update::Event(Event::NeedPassword { nonce, nla })
                if !self.supplied && !self.rejected =>
            {
                self.supplied = true;
                self.nonce = Some(*nonce);
                Some((self.source, *nonce, *nla))
            }
            // Not a refused handover: that used one-time credentials, not this password (BUG-221).
            Update::Event(Event::Failed {
                kind: myxterm_rdp::FailKind::Authentication,
                phase,
                ..
            }) if !matches!(
                phase,
                // Nor a gateway's: the computer has not seen the password.
                myxterm_rdp::FailPhase::Redirection | myxterm_rdp::FailPhase::Gateway
            ) =>
            {
                self.rejected = true;
                None
            }
            _ => None,
        }
    }

    /// The server refused this connection's credentials.
    pub(crate) fn rejected(&self) -> bool {
        self.rejected
    }
}

/// The typed password held for "Remember this password" until the sign-in outcome is known (zeroized on drop).
pub(crate) struct PendingRemember {
    pub(crate) username: String,
    pub(crate) password: Zeroizing<String>,
    /// "Update the saved password": the session's own credential (id, label) whose refused secret this replaces in
    /// place. `None`: "Remember" (a new credential).
    pub(crate) update: Option<(String, String)>,
    /// "Same user": the gateway that took this password too, so the new credential is for both.
    pub(crate) gateway: Option<String>,
}

/// Stores a held password after a successful NLA sign-in: "Update the saved password" replaces the secret of the same
/// credential (same id, so every session using it gets it; nothing new is created), "Remember" creates the named
/// credential. Returns (id, label).
pub(crate) fn save_held<S: myxterm_vault::SecretStore>(
    store: &mut myxterm_vault::CredentialStore<S>,
    session_name: &str,
    host: &str,
    p: &PendingRemember,
) -> Result<(String, String), String> {
    match &p.update {
        Some((id, _)) => {
            let secret = myxterm_vault::Secret::from_slice(p.password.as_bytes());
            myxterm_vault::remember::replace_password(store, id, &secret)
                .map(|label| (id.clone(), label))
                .map_err(|e| e.to_string())
        }
        None => match &p.gateway {
            None => save_rdp_credential(store, session_name, host, &p.username, &p.password),
            Some(g) => save_credential(
                store,
                &credential_label(session_name),
                vec![host.to_string(), g.clone()],
                &p.username,
                &p.password,
            ),
        },
    }
}

/// Applies one helper update to a held password: on success `save` gets it (exactly once); on any other outcome it
/// is wiped and nothing is saved; while connecting it stays held.
pub(crate) fn settle<R>(
    pending: &mut Option<PendingRemember>,
    u: &Update,
    save: impl FnOnce(PendingRemember) -> R,
) -> Option<R> {
    match remember_step(u) {
        RememberStep::Wait => None,
        RememberStep::Discard => {
            *pending = None;
            None
        }
        RememberStep::Store => pending.take().map(save),
    }
}

enum Phase {
    /// Before connecting: credentials, Connect, Open in system client.
    Card,
    /// The server selected TLS without NLA and this host isn't accepted for that yet (RDP_TLS_GFX_R1 A-1/A-2): the
    /// helper waits with the verified certificate; nothing secret has been read.
    TlsConsent {
        source: Source,
        nonce: u64,
        /// This host signed in with NLA before (or has a remembered credential): stronger words.
        downgrade: bool,
    },
    Connecting(Stage),
    /// Shared folders nobody agreed to here yet (PROTO-107): nothing is started or dialled. No default button.
    Share(Box<folders::Dial>),
    /// The gateway's message, to be accepted before it lets anybody through. No default button.
    GatewayConsent {
        nonce: u64,
        message: gateway::Message,
    },
    /// First use: the certificate isn't trusted by the OS. No default button.
    Trust(Box<CertInfo>, Whose),
    /// The pinned certificate changed: hard stop.
    Changed {
        card: Entity<crate::cert_replace::CertReplace>,
        _events: gpui::Subscription,
    },
    Connected,
    Ended {
        text: String,
        error: bool,
        /// A plain-language line shown above `text` (then collapsed under "Details"), e.g. wrong credentials.
        summary: Option<String>,
    },
}

/// Focus handles of the sign-in card's checkboxes and buttons.
struct CardFocus {
    use_credential: FocusHandle,
    blank: FocusHandle,
    remember: FocusHandle,
    connect: FocusHandle,
    system: FocusHandle,
}

/// The strip's sound mark (PROTO-107).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SoundMark {
    /// With what the tooltip says.
    On(&'static str),
    Muted,
    /// Sound is asked for and there is none, and why.
    None(&'static str),
}

fn update_default(prod: bool, sessions: usize) -> bool {
    use myxterm_vault::remember::{update_ticked, update_ticked_for};
    update_ticked_for(update_ticked(prod), sessions)
}

/// The first press of a multi-line paste into a PROD host: it asks, and the same text pasted again answers.
pub(crate) struct ProdPaste {
    pub(crate) text: u64,
    pub(crate) at: Instant,
    pub(crate) again: crate::held_key::Again,
}

pub struct RdpView {
    /// The SSH session on the way, if the session goes through one (PROTO-113).
    ssh: ssh::Ssh,
    entry: Entry,
    /// The endpoint this tab was opened for (the session as it was then).
    endpoint: Endpoint,
    host: String,
    port: u16,
    prod: bool,
    /// PROD: when the first Connect press armed; a second within [`PROD_ARM`] connects (UI_SPEC §5).
    armed: Option<std::time::Instant>,
    /// The session's "Require NLA" setting.
    policy: NlaPolicy,
    /// The session's "legacy bitmap graphics" setting, and a one-time "Reconnect with legacy graphics".
    legacy_graphics: bool,
    legacy_once: bool,
    /// The session's "Play sound from the remote computer" (PROTO-107), what the helper last said about it, and the
    /// tab's own mute: kept over a reconnect and a handover, never saved.
    play_sound: bool,
    sound: SoundState,
    muted: bool,
    /// The helper's queue was full when mute was pressed: sent before anything that waits in the outbox.
    mute_unsent: bool,
    /// Folders of this computer the remote computer sees (PROTO-107), and the task that opens them (dropped, so
    /// cancelled, with its connection attempt).
    shares: crate::rdp_shares::Shares,
    folders_task: Option<Task<()>>,
    /// The session's Remote Desktop Gateway (PROTO-106).
    gateway: Gateway,
    /// The ended card offers "Reconnect with legacy graphics".
    ended_legacy_offer: bool,
    user: gpui::Entity<TextInput>,
    password: gpui::Entity<SecureInput>,
    /// The session's saved credential (label, its user name), used instead of the typed password when ticked.
    /// Read through [`Self::login`].
    credential: Named,
    /// Whether the session still leads here and names `credential`.
    still: myxterm_sshterm::broker::Still,
    /// `credential` is another session's for this computer and account (issue #539), offered by name.
    same: Option<SameLogin>,
    /// "Always sign in to this session with it" is ticked.
    always: bool,
    /// This connection signs in with it, and it becomes this session's own if the server takes it.
    pending_assign: bool,
    /// What `still` said, while the sign-in card is being drawn: it reads the sessions file, and drawing asks about ten
    /// times. `None` at every other moment, so whatever sends a password asks anew.
    drawing: std::cell::Cell<Option<bool>>,
    /// The session as it was edited since this attempt began ([`RdpView::set_entry`]).
    edited: Option<Box<Entry>>,
    /// What signed it in when it was looked at last, with what its folder gives (SESS-002).
    signs: myxterm_sessions::Resolved,
    /// The question about it on the card.
    folder: from_folder::FromFolder,
    /// It was imported, and no server has accepted it yet (read when the tab opens).
    credential_unproven: bool,
    /// It was never used on the way this session takes (a gateway): offered, not ticked.
    credential_new_place: bool,
    use_credential: bool,
    /// "This account has no password" is ticked (see [`Self::signs_in_blank`]).
    blank: bool,
    /// The session is in the sessions file (an imported, unsaved one can't keep a credential).
    saved: bool,
    /// "Remember this password in the keychain" (off by default; typed passwords on NLA sessions only).
    remember: bool,
    /// The person ticked or unticked it: the setting no longer does.
    remember_answered: bool,
    remember_task: Option<Task<()>>,
    /// "Update the saved password": shown instead of Remember while the saved credential is marked refused (the
    /// password was changed on the server). Ticked by default, except on PROD.
    update_saved: bool,
    /// Saved sessions that use the session's credential (said on the card when more than one).
    credential_users: usize,
    pending_remember: Option<PendingRemember>,
    /// When this connection's password may be read (see [`PasswordGate`]).
    gate: PasswordGate,
    /// The user name this connection signs in with (for a remembered credential).
    connect_user: String,
    /// A keychain read running off the UI thread (dropped, so cancelled, with its connection attempt).
    vault_task: Option<Task<()>>,
    /// A "Remember" keychain write (outlives the connection that triggered it).
    save_task: Option<Task<()>>,
    /// The order check for the current connection's helper events (M5).
    sequence: Option<myxterm_rdp::Sequence>,
    phase: Phase,
    card_error: Option<String>,
    /// The sign-in card came back (an NLA server and nothing typed, or Reconnect): the next frame puts the cursor in
    /// the field to type next (the event that brings the card back has no window to focus with).
    focus_field: bool,
    /// The changed-certificate card is gone: the pane takes the keyboard if that card had it.
    focus_from: Option<FocusHandle>,
    /// When the new certificate was trusted: a press right after it is still that answer, not Connect.
    pressed_through: Option<Instant>,
    /// The card's place in a pane that is lower than the card.
    card_scroll: crate::page_scroll::PageScroll,
    client: Option<Client>,
    nla: bool,
    /// Server handovers followed on this connection (GNOME remote login).
    handovers: u8,
    focus: FocusHandle,
    /// The sign-in card's controls that aren't text fields, as Tab stops (see [`card_stops`]).
    card_focus: CardFocus,
    captured: bool,
    /// Enter did it and has not come up yet.
    captured_by: Option<crate::held_key::Again>,
    keyboard: Keyboard,
    /// The helper's clipboard channel is up.
    clip_ready: bool,
    /// The local text last advertised (hash): not re-advertised on every focus.
    clip_offered: Option<u64>,
    /// The text this pane last put on the OS clipboard from the remote (hash): never offered back (R1 B6).
    remote_echo: Option<u64>,
    /// When input last went to the remote from this pane.
    last_input: Option<Instant>,
    /// Keep-alive (issue #288): the session's interval, when any input (a pointer move included) last went to the
    /// remote, where the remote pointer is, the timer (only while one is set and the tab is connected) and how many
    /// nudges were sent.
    keep_alive: Option<u16>,
    last_sent: Option<Instant>,
    last_pointer: Option<(u16, u16)>,
    keep_alive_task: Option<Task<()>>,
    keep_alive_nudges: u32,
    /// Remote text held because it arrived without recent input (see [`RemoteCopy::Hold`]).
    remote_held: Option<Zeroizing<String>>,
    /// A multi-line paste into a PROD host waiting for its confirming second press: (text hash, asked at).
    prod_paste: Option<ProdPaste>,
    /// The session may move files (Text and files): never for PROD hosts (RDP_CLIPBOARD_R1 B7).
    clip_files: bool,
    /// Files the remote copied, not saved: (list id, entries). Nothing downloads until "Save".
    remote_files: Option<(u32, Vec<RemoteFile>)>,
    /// The save in progress, between pieces (it is with a background task while a piece is written).
    download: Option<Download>,
    /// A save is running: (bytes done, bytes total) for the strip.
    saving: Option<(u64, u64)>,
    /// Length of the piece asked for.
    dl_asked: u32,
    /// Cancel asked while a piece was being written.
    dl_cancel: bool,
    /// The save in progress is a copy for the local clipboard (into the staging folder), not a Save into a folder.
    dl_clipboard: bool,
    /// The clipboard as it was when that copy started (fingerprint): the staged files go on it only if it is
    /// unchanged by then (RDP_CLIPBOARD_R2 B3).
    dl_clip_snapshot: Option<u64>,
    /// Files staged for the clipboard but held because the clipboard changed meanwhile.
    staged_ready: Option<Vec<PathBuf>>,
    /// When a copy gesture (Ctrl/⌘+C or X, Ctrl+Insert, a click) last went to the remote: files the remote copies
    /// reach the clipboard only right after one (RDP_CLIPBOARD_R2 B1).
    copy_gesture: Option<Instant>,
    /// Local files on the remote clipboard.
    offer: Option<Offer>,
    offers: u32,
    /// The strip notice is the "files on the remote clipboard" note (cleared when the offer ends).
    offer_notice: Option<String>,
    /// Server file requests being read now.
    serving: usize,
    /// Focus left the pane while the remote was reading the offer: it is withdrawn once that copy ends (finished,
    /// failed or stalled), not in the middle of it (RC1: a large copy cut off by leaving the pane, silently).
    withdraw_after_copy: bool,
    /// Says so when a started copy to the remote gets no request for [`crate::rdp_files::SEND_STALL`]; replaced on
    /// every piece, dropped when the copy ends (only armed while a copy is under way: no idle timer).
    send_watch: Option<Task<()>>,
    /// An input-method composition in progress (pre-edit text; nothing of it is sent until committed).
    marked: Option<String>,
    /// A message for this pane outside the remote's pixels ("Remember" saved / failed), until dismissed or the
    /// next Connect: (text, is an error).
    notice: Option<(String, bool)>,
    /// Input waiting for room in the helper's queue (see [`Self::send`]).
    outbox: Outbox,
    drain: futures::channel::mpsc::UnboundedSender<()>,
    /// The ended card's raw error is expanded ("Details").
    details_open: bool,
    /// The ended card leads with "Open in system client" (the server needs something the tab can't do).
    ended_system_first: bool,
    wheel: Wheel,
    buttons: u8,
    remote: (u16, u16),
    /// What [`Self::send`] was asked to send (tests: there is no helper).
    #[cfg(test)]
    sent_for_test: Vec<String>,
    /// Tests: takes the helper's place for [`Self::hand_over`].
    #[cfg(test)]
    handed_for_test: Option<Vec<String>>,
    uploaded: tiles::Uploaded,
    /// Keeps what was typed for the desktop away from the ended card's keys.
    ended_guard: KeyGuard,
    tiles: Vec<Tile>,
    retired: Vec<Arc<RenderImage>>,
    bounds: Rc<Cell<Bounds<Pixels>>>,
    /// Takes the Windows key while the desktop has the keyboard (issue #462, Windows only).
    win_grab: Option<myxterm_win_key::Grab>,
    /// One that waits for its window to come back ([`myxterm_win_key::Grab::rests`]).
    win_rests: Option<myxterm_win_key::Grab>,
    /// Whether the desktop was in full screen when the grab was started or left out.
    win_full: bool,
    /// Lets go of a grab that bars this computer's lock ([`GRAB_IDLE`]).
    grab_idle: Option<Task<()>>,
    /// The last key or pointer event in the pane, for [`Self::grab_idle`].
    grab_used: Instant,
    /// The grab ended by that; the next event takes it again.
    grab_dozes: bool,
    /// The name stands out in the strip ([`Self::emphasise`]).
    stands_out: Option<Task<()>>,
    win_keys: Arc<Mutex<WinKeys>>,
    /// Wakes the view for `win_keys`.
    win_wake: futures::channel::mpsc::Sender<()>,
    /// Numbers the grabs: a key of an earlier one that arrives late is dropped.
    win_grab_no: u64,
    _win_keys_task: Task<()>,
    /// The window's device pixels per layout px when the pane was last laid out (0 before that).
    device: Rc<Cell<f32>>,
    /// The session's own answer, or [`SHARP`], when it connected.
    sharp: RdpSharp,
    sharp_own: Option<bool>,
    /// Whose keyboard layout counts (issue #544).
    keys: keys::Keys,
    /// Width, height and scale last asked for ([`desktop_for`]).
    requested: (u16, u16, u16),
    resize_task: Option<Task<()>>,
    resize_unavailable: bool,
    /// Its server has only the cipher of old Windows servers (BUG-323).
    old_cipher: bool,
    /// The cursor shown over the remote desktop: the remote pointer's shape as the helper named it (issue #324).
    pointer: CursorStyle,
    visible: bool,
    wake: futures::channel::mpsc::UnboundedSender<()>,
    _wake_task: Task<()>,
    _drain_task: Task<()>,
    /// The window of the tab.
    home: gpui::AnyWindowHandle,
    /// The desktop on several monitors (PROTO-105).
    monitors: monitors::Monitors,
    _subs: Vec<Subscription>,
}

impl EventEmitter<RdpEvent> for RdpView {}

impl Focusable for RdpView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// What an RDP tab connects to: host (case and IPv6 brackets ignored), port and user name (case ignored). Two
/// saved sessions on one host differ here, so a tab is found again only for its own endpoint, never by host alone
/// (RC1: two sessions on one host with different ports).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Endpoint {
    pub host: String,
    pub port: u16,
    pub user: String,
    /// The gateway on the way, and whether it gets the computer's password too.
    pub gateway: Option<(String, bool)>,
    /// The SSH session on the way, by id.
    pub tunnel: Option<String>,
}

impl Endpoint {
    pub fn of(entry: &Entry) -> Endpoint {
        Endpoint {
            host: entry
                .host
                .trim()
                .trim_start_matches('[')
                .trim_end_matches(']')
                .to_ascii_lowercase(),
            port: entry.port.unwrap_or(RDP_PORT),
            user: entry.user.as_deref().unwrap_or("").trim().to_lowercase(),
            gateway: (entry.desktop.gateway.as_ref()).map(|g| (g.address(), g.same_user)),
            tunnel: entry.desktop.tunnel_via.clone(),
        }
    }
}

/// The open RDP tab that already shows saved session `id` at `want`, given each tab's (session id, endpoint): the
/// session id and the whole endpoint must match. A tab of another session on the same host, or of this session
/// opened before its host, port or user was edited, is never it.
pub fn find_tab<'a>(
    tabs: impl IntoIterator<Item = (Option<&'a str>, &'a Endpoint)>,
    id: &str,
    want: &Endpoint,
) -> Option<usize> {
    if id.is_empty() {
        return None;
    }
    tabs.into_iter()
        .position(|(session, at)| session == Some(id) && at == want)
}

/// An RDP tab's title: the session name, with `:port` added while another open RDP tab is on the same host at a
/// different port, so the two can be told apart in the tab strip.
pub fn tab_title<'a>(
    name: &str,
    me: &Endpoint,
    others: impl IntoIterator<Item = &'a Endpoint>,
) -> String {
    if others
        .into_iter()
        .any(|o| o.host == me.host && o.port != me.port)
    {
        format!("{name} :{}", me.port)
    } else {
        name.to_string()
    }
}

/// A session's credential: its id, its label, and the user name it holds.
type Named = Option<(String, String, Option<String>)>;

/// How the sign-in card starts for a session: the credential it names, and what is ticked.
struct Login {
    credential: Named,
    use_credential: bool,
    unproven: bool,
    new_place: bool,
    users: usize,
    blank: bool,
    update_saved: bool,
    /// `credential` is another session's (issue #539): named, not ticked.
    same: Option<SameLogin>,
}

/// Whether `entry` still leads to the same computer and names `credential`, asked anew at every use.
fn still_of(entry: &Entry, credential: &Named) -> myxterm_sshterm::broker::Still {
    (credential.as_ref()).map_or_else(Default::default, |c| crate::place::still(entry, &c.0))
}

impl Login {
    fn of(entry: &Entry, saved: bool, prod: bool) -> Login {
        let credential = crate::ssh_tab::credential_label(entry);
        // Not for a session with a login that can't be used, nor while its folder's waits for an answer.
        let asks = || {
            saved
                && !entry.has_no_password()
                && crate::place::signs(entry).credential.is_none()
                && crate::place::offered(entry).is_none()
        };
        if credential.is_none()
            && asks()
            && let Some(same) = crate::same_login::find(entry, entry.user.as_deref())
            // As with SSH: a computer nobody trusted yet isn't known to be the other session's.
            && gateway::computer_pinned(entry)
        {
            return Login {
                use_credential: false,
                new_place: false,
                unproven: same.unproven,
                users: crate::vault_io::sessions_using(&same.twin.credential),
                blank: false,
                update_saved: false,
                credential: Some((
                    same.twin.credential.clone(),
                    same.label.clone(),
                    Some(same.user.clone()),
                )),
                same: Some(same),
            };
        }
        // Refused earlier in this run (the password was changed on the server): the card asks for the new one.
        let refused = (credential.as_ref()).is_some_and(|c| crate::ssh_tab::is_rejected(&c.0));
        let users = (credential.as_ref()).map_or(0, |c| crate::vault_io::sessions_using(&c.0));
        // The same name behind another gateway may be another computer, and so may the one that was behind an SSH server
        // when the session was edited while no tab was open (review REMOTE_DESKTOPS_CODE_R2).
        let new_place = credential.is_some()
            && (gateway::new_place(entry) || ssh::known_behind_ssh_only(entry));
        Login {
            use_credential: credential.is_some() && !refused && !new_place,
            new_place,
            unproven: (credential.as_ref())
                .is_some_and(|c| crate::credentials_view::is_unproven(&c.0)),
            users,
            // Only for a session of this user's own list: in someone else's file nobody here said it.
            blank: saved && entry.has_no_password(),
            update_saved: refused && update_default(prod, users),
            credential,
            same: None,
        }
    }

    /// Whether the login may still go out, asked anew at every use.
    fn still(&self, entry: &Entry) -> myxterm_sshterm::broker::Still {
        match &self.same {
            Some(same) => same.still(entry),
            None => still_of(entry, &self.credential),
        }
    }

    /// Who signs in, for the user's field: another session's account isn't filled in before its login is chosen.
    fn user(&self, entry: &Entry) -> String {
        let own = self.credential.as_ref().filter(|_| self.same.is_none());
        (entry.user.clone())
            .or_else(|| own.and_then(|c| c.2.clone()))
            .unwrap_or_default()
    }
}

impl RdpView {
    pub fn new(entry: &Entry, saved: bool, window: &mut Window, cx: &mut Context<Self>) -> RdpView {
        let host = entry.host.trim().to_string();
        let port = entry.port.unwrap_or(RDP_PORT);
        let prod = entry
            .environment
            .as_deref()
            .is_some_and(myxterm_sessions::is_prod_env);
        let login = Login::of(entry, saved, prod);
        let user_value = login.user(entry);
        let user = cx.new(|cx| {
            TextInput::new(
                tr!("User name (DOMAIN\\user or user@domain)"),
                &user_value,
                cx,
            )
        });
        let password = cx.new(|cx| SecureInput::new(tr!(ctx = "sign-in card", "Password"), cx));
        let focus = cx.focus_handle();
        let (tx, mut rx) = futures::channel::mpsc::unbounded::<()>();
        let wake_task = cx.spawn(async move |this, cx| {
            use futures::StreamExt;
            while rx.next().await.is_some() {
                if this.update(cx, |v, cx| v.pump(cx)).is_err() {
                    break;
                }
            }
        });
        let (win_wake, mut win_rx) = futures::channel::mpsc::channel::<()>(1);
        let win_keys_task = cx.spawn(async move |this, cx| {
            use futures::StreamExt;
            while win_rx.next().await.is_some() {
                if this.update(cx, |v, _| v.send_win_keys()).is_err() {
                    break;
                }
            }
        });
        // Drains the input outbox while the helper's queue is full; waits on the channel otherwise (no polling).
        let (drain_tx, mut drain_rx) = futures::channel::mpsc::unbounded::<()>();
        let drain_task = cx.spawn(async move |this, cx| {
            use futures::StreamExt;
            while drain_rx.next().await.is_some() {
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(4))
                        .await;
                    match this.update(cx, |v, _| v.flush_outbox()) {
                        Ok(true) => {}
                        Ok(false) => break,
                        Err(_) => return,
                    }
                }
                while drain_rx.try_recv().is_ok() {}
            }
        });
        let weak = cx.weak_entity();
        let intercept = cx.intercept_keystrokes(move |ev, window, cx| {
            // Behind the lock no key is for the computer; a Ctrl+C that copied a selected text, or a key for its menu.
            if crate::workspace::app_lock::locked() || window.default_prevented() {
                return;
            }
            let took = weak
                .update(cx, |v, cx| v.intercept(&ev.keystroke, window, cx))
                .unwrap_or(false);
            if took {
                cx.stop_propagation();
            }
        });
        let blur = cx.on_blur(&focus, window, Self::blurred);
        let active = cx.observe_window_activation(window, Self::window_active);
        // Opening the tab, switching to it or clicking the pane focuses the view itself; while the sign-in card is
        // up, hand that focus to the field the user types next, so typing never goes nowhere (lab finding).
        let to_field = cx.on_focus(&focus, window, |this, window, cx| {
            this.focus_card_field(window, cx)
        });
        let gateway = Gateway::new(entry, cx);
        let signs = crate::place::signs(entry);
        let mut view = RdpView {
            folder: from_folder::FromFolder::new(entry, &signs, cx),
            gateway,
            ssh: ssh::Ssh::default(),
            endpoint: Endpoint::of(entry),
            entry: entry.clone(),
            host,
            port,
            prod,
            armed: None,
            policy: nla_policy(entry),
            legacy_graphics: entry.desktop.legacy_graphics,
            legacy_once: false,
            play_sound: entry.desktop.play_sound,
            sound: SoundState::Off,
            muted: false,
            mute_unsent: false,
            shares: crate::rdp_shares::Shares::new(&entry.desktop.shared_folders),
            folders_task: None,
            ended_legacy_offer: false,
            user,
            password,
            use_credential: login.use_credential,
            credential_unproven: login.unproven,
            credential_new_place: login.new_place,
            blank: login.blank,
            saved,
            remember: false,
            remember_answered: false,
            remember_task: None,
            update_saved: login.update_saved,
            credential_users: login.users,
            pending_remember: None,
            gate: PasswordGate::new(Source::Typed),
            connect_user: String::new(),
            vault_task: None,
            save_task: None,
            sequence: None,
            still: login.still(entry),
            same: login.same,
            always: false,
            pending_assign: false,
            drawing: std::cell::Cell::new(None),
            credential: login.credential,
            signs,
            edited: None,
            phase: Phase::Card,
            card_error: None,
            focus_field: false,
            focus_from: None,
            pressed_through: None,
            card_scroll: crate::page_scroll::PageScroll::new(),
            client: None,
            nla: false,
            handovers: 0,
            focus,
            card_focus: CardFocus {
                use_credential: cx.focus_handle().tab_stop(true),
                blank: cx.focus_handle().tab_stop(true),
                remember: cx.focus_handle().tab_stop(true),
                connect: cx.focus_handle().tab_stop(true),
                system: cx.focus_handle().tab_stop(true),
            },
            captured: false,
            captured_by: None,
            keyboard: Keyboard::new(),
            clip_ready: false,
            clip_offered: None,
            remote_echo: None,
            last_input: None,
            keep_alive: entry.desktop.keep_alive(),
            last_sent: None,
            last_pointer: None,
            keep_alive_task: None,
            keep_alive_nudges: 0,
            remote_held: None,
            prod_paste: None,
            clip_files: false,
            remote_files: None,
            download: None,
            saving: None,
            dl_asked: 0,
            dl_cancel: false,
            dl_clipboard: false,
            dl_clip_snapshot: None,
            staged_ready: None,
            copy_gesture: None,
            offer: None,
            offers: 0,
            offer_notice: None,
            serving: 0,
            withdraw_after_copy: false,
            send_watch: None,
            marked: None,
            notice: None,
            outbox: Outbox::default(),
            drain: drain_tx,
            details_open: false,
            ended_system_first: false,
            wheel: Wheel::default(),
            buttons: 0,
            #[cfg(test)]
            sent_for_test: Vec::new(),
            #[cfg(test)]
            handed_for_test: None,
            remote: (0, 0),
            uploaded: tiles::Uploaded::default(),
            ended_guard: KeyGuard::default(),
            tiles: Vec::new(),
            retired: Vec::new(),
            bounds: Rc::new(Cell::new(Bounds::default())),
            win_grab: None,
            win_rests: None,
            win_full: false,
            grab_idle: None,
            grab_used: Instant::now(),
            grab_dozes: false,
            stands_out: None,
            win_keys: Arc::default(),
            win_wake,
            win_grab_no: 0,
            _win_keys_task: win_keys_task,
            device: Rc::new(Cell::new(0.0)),
            sharp: RdpSharp::Auto,
            sharp_own: entry.desktop.sharp_picture,
            keys: keys::Keys::new(entry.desktop.keyboard),
            requested: (0, 0, 100),
            resize_task: None,
            resize_unavailable: false,
            old_cipher: false,
            pointer: CursorStyle::Arrow,
            visible: true,
            wake: tx,
            _wake_task: wake_task,
            _drain_task: drain_task,
            home: window.window_handle(),
            monitors: monitors::Monitors::new(entry.desktop.monitors.clone(), cx),
            _subs: vec![
                intercept,
                blur,
                active,
                to_field,
                Self::watch_displays(cx),
                // It uses GPUI's connection to the display, which ends soon after.
                cx.on_app_quit(|v, _| {
                    v.win_grab = None;
                    async {}
                }),
            ],
        };
        view.preset_remember(cx);
        view.read_folder_login(cx);
        view
    }

    pub fn title(&self) -> String {
        self.entry.name.clone()
    }

    pub fn endpoint(&self) -> &Endpoint {
        &self.endpoint
    }

    /// The host this tab connects to (tab menu "Copy host address").
    pub fn host(&self) -> &str {
        &self.host
    }

    pub fn environment(&self) -> Option<String> {
        self.entry.environment.clone()
    }

    pub fn is_prod(&self) -> bool {
        self.prod
    }

    /// The saved session's environment as it is now (BUG-072): the strip, the Connect second press and the PROD
    /// clipboard rules follow a session edited, or a label changed, while the tab is open. An armed Connect is
    /// dropped when the rule changes.
    pub fn set_environment(&mut self, environment: Option<String>, cx: &mut Context<Self>) {
        let prod = myxterm_sessions::is_prod_tag(environment.as_deref());
        if self.prod == prod && self.entry.environment == environment {
            return;
        }
        if self.prod != prod {
            self.disarm();
        }
        let was = std::mem::replace(&mut self.prod, prod);
        self.entry.environment = environment;
        if was != prod {
            self.preset_remember(cx);
        }
        cx.notify();
    }

    /// The saved session was edited. The name and the environment follow at once; all else from the next attempt on,
    /// so the settings of a running connection are the ones it was made with. Neither does the environment of a session
    /// that leads elsewhere take PROD off a running one ([`keeps_prod`]).
    pub fn set_entry(&mut self, entry: &Entry, cx: &mut Context<Self>) {
        if !keeps_prod(self.prod, || {
            self.leads_there(Some(entry)) && !self.ssh.moves()
        }) {
            self.set_environment(entry.environment.clone(), cx);
        }
        if self.entry.name != entry.name {
            self.entry.name = entry.name.clone();
            cx.notify();
        }
        // The host, port and login of another protocol are not this tab's.
        if entry.kind == self.entry.kind {
            // What its folder gives is part of how it signs in (SESS-002).
            let changed = self.entry != *entry || self.signs != crate::place::signs(entry);
            self.edited = changed.then(|| Box::new(entry.clone()));
        } else {
            self.edited = None;
        }
        self.settle_edit(cx);
    }

    /// Closes the monitors' windows of an ended connection, and takes over an edited session while nothing runs and no question waits for an answer.
    fn settle_edit(&mut self, cx: &mut Context<Self>) {
        self.settle_monitors(cx);
        if self.client.is_some() || !matches!(self.phase, Phase::Card | Phase::Ended { .. }) {
            return;
        }
        if self.ssh.settle() {
            // The way leads through another server now: as for another computer.
            self.password.update(cx, |p, cx| p.clear(cx));
            self.card_error = None;
            self.disarm();
            self.settle_place();
            cx.notify();
        }
        let Some(entry) = self.edited.take() else {
            return;
        };
        self.set_environment(entry.environment.clone(), cx);
        let endpoint = Endpoint::of(&entry);
        let moved = endpoint != self.endpoint;
        if moved {
            // What was typed for one computer or person is never sent to another.
            self.password.update(cx, |p, cx| p.clear(cx));
            self.card_error = None;
            self.disarm();
        }
        self.endpoint = endpoint;
        self.host = entry.host.trim().to_string();
        self.port = entry.port.unwrap_or(RDP_PORT);
        self.policy = nla_policy(&entry);
        self.legacy_graphics = entry.desktop.legacy_graphics;
        self.play_sound = entry.desktop.play_sound;
        self.keep_alive = entry.desktop.keep_alive();
        self.sharp_own = entry.desktop.sharp_picture;
        self.keys.own = entry.desktop.keyboard;
        self.monitors.own = entry.desktop.monitors.clone();
        if self.entry.desktop.shared_folders != entry.desktop.shared_folders {
            self.shares = crate::rdp_shares::Shares::new(&entry.desktop.shared_folders);
        }
        let login = Login::of(&entry, self.saved, self.prod);
        let id = |c: &Named| c.as_ref().map(|c| c.0.clone());
        // Another session's login is chosen for one place and from one session: with another of either the question is a
        // new one, also when it is the same record that was this session's own until now.
        let twin = |s: &Option<SameLogin>| s.as_ref().map(|s| s.twin.clone());
        let asked_anew = twin(&self.same) != twin(&login.same) || (moved && login.same.is_some());
        let other = id(&self.credential) != id(&login.credential)
            || self.entry.desktop.gateway != entry.desktop.gateway
            || asked_anew;
        if other || self.entry.user != entry.user {
            let user = login.user(&entry);
            self.user.update(cx, |u, cx| u.set_text(&user, cx));
        }
        if other || self.entry.has_no_password() != entry.has_no_password() {
            self.use_credential = login.use_credential;
            self.update_saved = login.update_saved;
            self.blank = login.blank;
            self.remember_answered = false;
        }
        self.credential_unproven = login.unproven;
        self.credential_new_place = login.new_place;
        self.gateway.set(&entry, cx);
        self.credential_users = login.users;
        self.still = login.still(&entry);
        self.credential = login.credential;
        self.same = login.same;
        self.always &= self.same.is_some() && !asked_anew;
        self.signs = crate::place::signs(&entry);
        self.folder.set(&entry, &self.signs, cx);
        self.entry = *entry;
        self.settle_place();
        self.read_folder_login(cx);
        self.preset_remember(cx);
        cx.notify();
    }

    /// `host:port (RDP)`, for the close sheet.
    pub fn close_label(&self) -> String {
        format!("{} (RDP)", self.address())
    }

    /// For the list of last connections (SESS-112).
    pub(crate) fn link_now(&self) -> crate::workspace::last_view::LinkNow {
        use crate::workspace::last_view::LinkNow;
        match self.phase {
            Phase::Connected => LinkNow::Up,
            Phase::Ended { error: true, .. } => LinkNow::Broken,
            _ => LinkNow::Quiet,
        }
    }

    /// A connection is up or being set up (the close guard asks first).
    pub fn is_live(&self) -> bool {
        matches!(self.phase, Phase::Connected | Phase::Connecting(_))
    }

    /// `host:port`, after the gateway on the way there if there is one.
    fn address(&self) -> String {
        self.address_as("")
    }

    fn address_as(&self, user: &str) -> String {
        let way = (self.ssh.shown())
            .or_else(|| self.gw().map(|g| g.shown().to_string()))
            .map(|w| format!("{w} \u{203a} "))
            .unwrap_or_default();
        let at = if user.is_empty() { "" } else { "@" };
        if self.host.contains(':') {
            format!("{way}{user}{at}[{}]:{}", self.host, self.port)
        } else {
            format!("{way}{user}{at}{}:{}", self.host, self.port)
        }
    }

    /// The tab became visible or hidden. Hidden: the helper stops sending frames (and asks the server to suppress
    /// output), the GPU tiles are released, the keyboard is let go.
    pub fn set_visible(&mut self, v: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.visible == v {
            return;
        }
        self.visible = v;
        if self.monitors.on() {
            // On monitors the desktop stays drawn whichever tab is in front.
            cx.notify();
            return;
        }
        if let Some(cl) = &self.client {
            cl.send(&Command::Visible(v));
            if v {
                cl.with_framebuffer(|fb| fb.damage_all());
            }
        }
        if !v {
            self.release_keyboard(cx);
            for t in self.tiles.drain(..) {
                let _ = window.drop_image(t.image);
            }
            for img in self.retired.drain(..) {
                let _ = window.drop_image(img);
            }
        }
        cx.notify();
    }

    /// Input to the helper, in order, never dropped while the helper's queue is full: the rest waits in the
    /// outbox and the drain task retries until it is empty (it runs only while there is a backlog).
    fn send(&mut self, cmds: &[Command]) {
        if cmds.is_empty() {
            return;
        }
        #[cfg(test)]
        self.sent_for_test
            .extend(cmds.iter().map(|c| format!("{c:?}")));
        self.last_sent = Some(Instant::now());
        for c in cmds {
            if let Command::MouseMove { x, y } = c {
                self.last_pointer = Some((*x, *y));
            }
        }
        if self.client.is_none() {
            return;
        }
        if !self
            .outbox
            .push_batch(cmds.iter().map(Command::encode).collect())
        {
            // A release may have been among them: everything goes up, and what is still held comes with the next key.
            let reset = self.keyboard.release_all();
            self.outbox
                .push_reset(reset.iter().map(Command::encode).collect());
            self.notice = Some((
                tr!("Input faster than the connection accepts: some keys were not sent.")
                    .to_string(),
                true,
            ));
        }
        if self.flush_outbox() {
            let _ = self.drain.unbounded_send(());
        }
    }

    /// Keep-alive (issue #288): starts the session's timer once the desktop is up. It wakes once per interval, so an
    /// idle tab costs one wake-up every few minutes, only for a session that asked for it.
    fn start_keep_alive(&mut self, cx: &mut Context<Self>) {
        let Some(mins) = self.keep_alive_now() else {
            return;
        };
        if self.keep_alive_task.is_some() {
            return;
        }
        let every = std::time::Duration::from_secs(u64::from(mins) * 60);
        self.keep_alive_task = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(every).await;
                if this
                    .update(cx, |v, cx| v.keep_alive_tick(every, cx))
                    .is_err()
                {
                    return;
                }
            }
        }));
    }

    /// One keep-alive wake: a nudge when the desktop is up, no button is held and nothing went to the remote for a
    /// whole interval (the user's own input keeps it awake by itself). Hidden tabs too: a remote that locks while
    /// you look at another tab is what this is for.
    fn keep_alive_tick(&mut self, every: std::time::Duration, cx: &mut Context<Self>) {
        let connected = matches!(self.phase, Phase::Connected);
        let idle = self.last_sent.is_none_or(|t| t.elapsed() >= every);
        if !keep_alive_due(connected, self.buttons != 0, idle) {
            return;
        }
        let cmds = keep_alive_nudge(self.last_pointer, self.remote);
        self.send(&cmds);
        self.keep_alive_nudges += 1;
        cx.notify();
    }

    /// Offers the backlog to the helper. True while some of it still waits.
    fn flush_outbox(&mut self) -> bool {
        let Some(cl) = &self.client else {
            self.outbox.clear();
            self.mute_unsent = false;
            self.shares.stop_unsent = false;
            return false;
        };
        if self.shares.stop_unsent {
            match cl.try_send_frame(Command::StopFolders.encode()) {
                TrySend::Sent | TrySend::Gone => self.shares.stop_unsent = false,
                TrySend::Full(_) => return true,
            }
        }
        if self.mute_unsent {
            match cl.try_send_frame(Command::Mute(self.muted).encode()) {
                TrySend::Sent | TrySend::Gone => self.mute_unsent = false,
                TrySend::Full(_) => return true,
            }
        }
        match self.outbox.flush(|f| cl.try_send_frame(f)) {
            Flush::Blocked => true,
            Flush::Empty | Flush::Gone => false,
        }
    }

    /// The tab menu's Mute row: `None` while there is no desktop with sound.
    pub(crate) fn muted(&self) -> Option<bool> {
        (self.play_sound && matches!(self.phase, Phase::Connected)).then_some(self.muted)
    }

    /// Mute and Unmute (strip, tab menu): this tab only, at once. It goes around the input backlog, so a long paste
    /// doesn't hold it up, and it isn't input: the keep-alive's idle time runs on.
    pub(crate) fn toggle_mute(&mut self, cx: &mut Context<Self>) {
        if self.muted().is_none() {
            return;
        }
        self.muted = !self.muted;
        #[cfg(test)]
        self.sent_for_test
            .push(format!("{:?}", Command::Mute(self.muted)));
        self.mute_unsent = true;
        if self.flush_outbox() {
            let _ = self.drain.unbounded_send(());
        }
        cx.notify();
    }

    /// The strip's sound mark; `None` without sound.
    fn sound_mark(&self) -> Option<SoundMark> {
        let muted = self.muted()?;
        Some(match self.sound {
            SoundState::NoFormat => SoundMark::None(tr!(
                "The remote computer offers no sound that MyXterm plays (uncompressed 16-bit sound at 48, 44.1 or 22.05 kHz). The desktop works as usual."
            )),
            SoundState::NoDevice if cfg!(target_os = "linux") => SoundMark::None(tr!(
                "No sound output was found on this computer. MyXterm needs the ALSA library (libasound.so.2) and an output device; it tries again while the remote computer plays sound."
            )),
            SoundState::NoDevice => SoundMark::None(tr!(
                "No sound output was found on this computer. MyXterm tries again while the remote computer plays sound."
            )),
            SoundState::Stopped => SoundMark::None(tr!(
                "Sound stopped after an error in the sound channel. Reconnect to try again."
            )),
            SoundState::Off | SoundState::Ready if muted => SoundMark::Muted,
            SoundState::Off => SoundMark::On(tr!(
                "Sound is on, but the remote computer has no sound channel open right now."
            )),
            SoundState::Ready => SoundMark::On(tr!(
                "Sound from the remote computer plays here, also while another tab is in front. Mute is for this tab only."
            )),
        })
    }

    /// `window` lost the pane's focus, or went behind another one.
    fn blurred(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.owns_keys(window) {
            self.release_keyboard(cx);
        }
    }

    /// MyXterm was locked (APP-110): this computer has its keys back at once, not only when a window draws the card. On
    /// X11 a held grab would keep the system's own question from getting the password.
    pub(crate) fn let_go_for_lock(&mut self, cx: &mut Context<Self>) {
        self.win_rests = None;
        self.release_keyboard(cx);
    }

    fn release_keyboard(&mut self, cx: &mut Context<Self>) {
        // Focus left the pane: a PROD first press doesn't stay armed (UI_SPEC §5), and nothing still says it does.
        self.disarm();
        // Files offered to the remote don't stay there once you leave the tab, unless it is reading them (R1 B5):
        // then they go when that copy ends.
        let copying =
            self.serving > 0 || self.offer.as_ref().is_some_and(|o| o.sending.in_progress());
        if copying {
            self.withdraw_after_copy = true;
        } else {
            self.withdraw_offer();
        }
        // A composition in progress is abandoned with the keyboard.
        self.marked = None;
        let out = self.keyboard.release_all();
        if matches!(self.phase, Phase::Connected) {
            self.send(&out);
        }
        if self.buttons != 0 {
            self.buttons = 0;
        }
        if self.captured {
            self.captured = false;
            cx.notify();
        }
        self.win_grab = None;
        self.grab_idle = None;
        self.grab_dozes = false;
        self.watch_keys(false);
    }

    /// The Enter that gave this desktop the keyboard is still down: its repeats are not typed there.
    fn capture_key_repeats(&mut self, k: &Keystroke) -> bool {
        let repeats = k.key == "enter"
            && (self.captured_by.as_mut()).is_some_and(|a| !a.pressed(Instant::now()));
        if !repeats {
            self.captured_by = None;
        }
        repeats
    }

    /// The keystroke interceptor: returns true when the keystroke went to the remote (the keymap never sees it).
    fn intercept(&mut self, k: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.captured
            || !matches!(self.phase, Phase::Connected)
            || !self.focus.is_focused(window)
        {
            return false;
        }
        if self.marked.is_some() {
            return false; // An IME composition is in progress: every key belongs to the input method.
        }
        if k.is_modifier_key() {
            // GPUI's own keystroke for a modifier that was pressed and released alone. Taken as a key it kept the change of
            // modifiers itself, the release, from this pane (BUG-329).
            self.modifiers_now(&k.modifiers, window);
            return true;
        }
        if self.capture_key_repeats(k) {
            return true;
        }
        self.worked_here(window, cx);
        self.send_win_keys();
        self.ended_guard.typed(Instant::now());
        self.keyboard.note_down(&k.key);
        if cfg!(target_os = "linux")
            && self.win_grab.as_ref().is_some_and(|g| g.active())
            && is_lock_shortcut(k)
        {
            self.lock_here(cx);
            return true;
        }
        if is_release_chord(k) {
            self.release_keyboard(cx);
            return true;
        }
        if os_reserved(k) {
            let out = self.keyboard.kept_here();
            self.send(&out);
            return false;
        }
        // Text goes through the OS text-input system: it knows the real characters, GPUI's keystroke may not
        // (macOS reads a synthetic key event's key code 0 as "a"). The committed text arrives in
        // `replace_text_in_range`. No keymap binding matches an unmodified printable key in this pane.
        // Ctrl, Shift or Alt pressed while the hook had the Windows key: the platform doesn't report them.
        let held = self.keyboard.with_raw(mods(&k.modifiers));
        let held = Mods {
            platform: k.modifiers.platform,
            ..held
        };
        if self.send_by_key(k, held, window, cx) {
            return true;
        }
        if is_text_key(&k.key, k.key_char.as_deref(), held) {
            return false;
        }
        let m = clipboard_chord(&k.key, held, cfg!(target_os = "macos"));
        if is_paste(&k.key, m) && !self.before_paste(cx) {
            return true; // a PROD multi-line paste waits for its confirming second press
        }
        if is_copy(&k.key, m) {
            self.copy_gesture = Some(Instant::now());
        }
        let out = self.keyboard.key_down(&k.key, k.key_char.as_deref(), m);
        self.last_input = Some(Instant::now());
        self.send(&out);
        true
    }

    /// Advertises the local text clipboard to the remote (content only on request: [`Event::NeedText`]).
    /// `explicit`: the user pressed paste in this pane. Never for text this pane copied from the remote (R1 B6), never
    /// implicitly for a PROD host (R1 B7).
    fn offer_clipboard(&mut self, explicit: bool, cx: &mut Context<Self>) {
        if !self.clip_ready || (self.prod && !explicit) {
            return;
        }
        let Some(text) = cx.read_from_clipboard().and_then(|i| i.text()) else {
            return;
        };
        let h = text_hash(&text);
        if Some(h) == self.remote_echo || (!explicit && Some(h) == self.clip_offered) {
            return;
        }
        if !explicit && clipboard_is_secret() {
            // The remote may ask for nothing until this is pasted.
            self.clip_offered = None;
            return;
        }
        if !clipboard_text_fits(&text) {
            if explicit {
                self.notice = Some((
                    tr!("The clipboard holds more than 1 MB of text: it wasn't offered to the remote.")
                        .into(),
                    true,
                ));
            }
            return;
        }
        self.clip_offered = Some(h);
        self.send(&[Command::ClipboardAvailable]);
    }

    /// The saved password was refused: how its "Update" box starts, with the sessions that use it counted now.
    fn offer_update(&mut self) {
        self.credential_users =
            (self.credential.as_ref()).map_or(0, |c| crate::vault_io::sessions_using(&c.0));
        // Another session's password is replaced only by the person's own tick.
        self.update_saved = self.same.is_none() && update_default(self.prod, self.credential_users);
    }

    fn paste_keys_released(&mut self) {
        if let Some(p) = &mut self.prod_paste {
            p.again.released();
        }
    }

    /// Runs before a paste chord goes to the remote. False: hold it back (PROD multi-line paste, first press).
    fn before_paste(&mut self, cx: &mut Context<Self>) -> bool {
        // Files copied in Finder / Explorer: pasting them is the explicit act that offers them (R1 B5).
        if self.clip_files
            && self.clip_ready
            && let Some(paths) = clipboard_paths(cx)
        {
            self.offer_paths(paths, cx);
            return true;
        }
        if self.prod && self.clip_ready {
            let text = cx.read_from_clipboard().and_then(|i| i.text());
            if let Some(t) = text.filter(|t| t.trim_end().contains('\n')) {
                let text = text_hash(&t);
                let now = Instant::now();
                let asked = (self.prod_paste.as_mut())
                    .filter(|p| p.text == text && p.at.elapsed() <= PROD_CONFIRM_WINDOW);
                // The paste keys still down from the press that asked are no answer (BUG-241).
                let answered = asked.map(|p| p.again.pressed(now));
                if answered == Some(false) {
                    return false;
                }
                if answered.is_none() {
                    let lines = t.trim_end().lines().count();
                    self.prod_paste = Some(ProdPaste {
                        text,
                        at: now,
                        again: crate::held_key::Again::new(now),
                    });
                    self.notice = Some((
                        trn!(
                            safety,
                            n = lines,
                            one = "PROD host: press paste again within 5 s to paste {n} line into {host}.",
                            other = "PROD host: press paste again within 5 s to paste {n} lines into {host}.",
                            host = self.host
                        ),
                        true,
                    ));
                    cx.notify();
                    return false;
                }
                self.prod_paste = None;
                self.notice = None;
            }
        }
        self.offer_clipboard(true, cx);
        true
    }

    /// The server asks for the advertised text: sent only while this pane still has the keyboard, and only the very text it
    /// was told about: what another program puts on the clipboard later isn't for it (review REMOTE_DESKTOPS_CODE_R1 S3).
    /// For a PROD host that is what went through [`Self::before_paste`]: a Paste from the remote's own menu never brings
    /// text nobody confirmed (UI_SPEC §5, review RDP_WIN_KEY_462_R1 B1).
    fn answer_need_text(&mut self, id: u32, cx: &mut Context<Self>) {
        let text = if self.captured {
            cx.read_from_clipboard().and_then(|i| i.text()).filter(|t| {
                let h = Some(text_hash(t));
                clipboard_text_fits(t) && h != self.remote_echo && h == self.clip_offered
            })
        } else {
            None
        };
        self.send(&[Command::ClipboardText { id, text }]);
    }

    fn remote_text(&mut self, text: String, cx: &mut Context<Self>) {
        let since = self.last_input.map(|t| t.elapsed());
        match remote_copy(self.captured, since) {
            RemoteCopy::Write => self.copy_remote(text, cx),
            RemoteCopy::Hold => {
                self.remote_held = Some(Zeroizing::new(text));
            }
        }
    }

    /// Asks for a folder, then saves the remote's copied files there.
    fn save_remote_files(&mut self, cx: &mut Context<Self>) {
        let Some((list, files)) = self.remote_files.clone() else {
            return;
        };
        if self.saving.is_some() {
            return;
        }
        let rx = crate::grants::pick(
            gpui::PathPromptOptions {
                files: false,
                directories: true,
                multiple: false,
                prompt: Some(tr!(ctx = "folder dialog", "Save here").into()),
            },
            cx,
        );
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(mut paths))) = rx.await else {
                return;
            };
            let Some(dir) = paths.pop() else {
                return;
            };
            let _ = this.update(cx, |v, cx| v.start_download(list, &files, dir, cx));
        })
        .detach();
    }

    /// Downloads the remote's copied files into a private staging folder and puts them on the local clipboard, so
    /// ⌘V / Ctrl+V in Finder or Explorer pastes them. Bounded by [`crate::rdp_files::AUTO_COPY_MAX_BYTES`].
    fn copy_remote_files(
        &mut self,
        list: u32,
        files: &[RemoteFile],
        clicked: bool,
        cx: &mut Context<Self>,
    ) {
        if self.saving.is_some() {
            return;
        }
        let plan = crate::rdp_files::plan(files);
        // The true total (the sizes are the remote's words; a wrapped sum passed every limit, BUG-069).
        let total = crate::rdp_files::total_size(&plan.files);
        if plan.files.is_empty() {
            if clicked {
                self.notice = Some((
                    tr!(
                        "Nothing to copy. {skipped}",
                        skipped = skipped_text(&plan.skipped)
                    ),
                    true,
                ));
                cx.notify();
            }
            return;
        }
        let gate = crate::rdp_files::clipboard_copy(&plan.files, clicked);
        if gate == crate::rdp_files::ClipboardCopy::NeedsClick {
            self.notice = Some((
                trn!(
                    n = plan.files.len(),
                    one = "The remote copied {n} file ({size}): click “Copy to clipboard” or “Save remote files…”.",
                    other = "The remote copied {n} files ({size}): click “Copy to clipboard” or “Save remote files…”.",
                    size = human_size(total)
                ),
                false,
            ));
            cx.notify();
            return;
        }
        if gate == crate::rdp_files::ClipboardCopy::TooLarge {
            self.notice = Some((
                tr!(
                    "{size} is too much for the clipboard: use “Save remote files…”.",
                    size = human_size(total)
                ),
                true,
            ));
            cx.notify();
            return;
        }
        self.saving = Some((0, total));
        self.dl_clipboard = true;
        self.dl_clip_snapshot = Some(clip_fingerprint(cx));
        self.dl_cancel = false;
        let task = cx.background_spawn(async move { crate::rdp_files::new_staging_dir() });
        cx.spawn(async move |this, cx| {
            let dir = task.await;
            let _ = this.update(cx, |v, cx| match dir {
                Ok(dir) if v.remote_files.as_ref().map(|r| r.0) == Some(list) && !v.dl_cancel => {
                    // The gate held the named sizes to the limit; the download holds the bytes that arrive to it.
                    let d = Download::new(list, dir, plan)
                        .limited(crate::rdp_files::CLICK_COPY_MAX_BYTES);
                    v.download_advance(d, None, cx);
                }
                Ok(_) => {
                    v.saving = None;
                    v.dl_clipboard = false;
                    cx.notify();
                }
                Err(e) => {
                    v.saving = None;
                    v.dl_clipboard = false;
                    v.notice = Some((tr!("Couldn't copy the files: {why}.", why = e), true));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn start_download(
        &mut self,
        list: u32,
        files: &[RemoteFile],
        dir: PathBuf,
        cx: &mut Context<Self>,
    ) {
        if self.remote_files.as_ref().map(|r| r.0) != Some(list) || self.saving.is_some() {
            self.notice = Some((
                tr!("The remote's clipboard changed: copy the files there again.").into(),
                true,
            ));
            cx.notify();
            return;
        }
        let plan = crate::rdp_files::plan(files);
        if plan.files.is_empty() {
            self.notice = Some((
                tr!(
                    "Nothing to save. {skipped}",
                    skipped = skipped_text(&plan.skipped)
                ),
                true,
            ));
            cx.notify();
            return;
        }
        let d = Download::new(list, dir, plan);
        self.saving = Some((0, d.total));
        self.dl_clipboard = false;
        self.dl_cancel = false;
        self.download_advance(d, None, cx);
    }

    /// One write (or failure) and the next piece, on a background task; then the next piece is asked for.
    fn download_advance(
        &mut self,
        mut d: Download,
        input: Option<Option<Vec<u8>>>,
        cx: &mut Context<Self>,
    ) {
        let asked = self.dl_asked;
        let task = cx.background_spawn(async move {
            match input {
                Some(Some(data)) => d.write(&data, asked),
                Some(None) => d.chunk_failed(),
                None => {}
            }
            let next = d.next();
            (d, next)
        });
        cx.spawn(async move |this, cx| {
            let (d, next) = task.await;
            let _ = this.update(cx, |v, cx| v.download_continue(d, next, cx));
        })
        .detach();
    }

    /// A piece arrived (or failed) for the save in progress; anything else is ignored.
    fn download_step(&mut self, data: Option<Vec<u8>>, cx: &mut Context<Self>) {
        if let Some(d) = self.download.take() {
            self.download_advance(d, Some(data), cx);
        }
    }

    fn download_continue(&mut self, mut d: Download, next: Next, cx: &mut Context<Self>) {
        if self.dl_cancel || self.client.is_none() {
            d.cancel();
            return self.finish_download(d, true, cx);
        }
        self.saving = Some((d.done, d.total));
        match next {
            Next::Fetch(index, offset, len) => {
                self.dl_asked = len;
                let list = d.list;
                self.download = Some(d);
                self.send(&[Command::FetchChunk {
                    list,
                    index,
                    offset,
                    len,
                }]);
            }
            Next::Finished => self.finish_download(d, false, cx),
        }
        cx.notify();
    }

    /// Puts files held by [`Self::finish_download`] (clipboard changed meanwhile) on the clipboard, on your click.
    fn put_staged(&mut self, cx: &mut Context<Self>) {
        let Some(paths) = self.staged_ready.take() else {
            return;
        };
        let task =
            cx.background_spawn(async move { crate::rdp_files::put_files_on_clipboard(&paths) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |v, cx| {
                v.notice = Some(match result {
                    Ok(()) => (tr!("Files on your clipboard.").into(), false),
                    Err(e) => (
                        tr!("Couldn't put the files on the clipboard: {e}.", e = e),
                        true,
                    ),
                });
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn cancel_download(&mut self, cx: &mut Context<Self>) {
        match self.download.take() {
            Some(mut d) => {
                d.cancel();
                self.finish_download(d, true, cx);
            }
            None if self.saving.is_some() => self.dl_cancel = true,
            None => {}
        }
    }

    fn finish_download(&mut self, d: Download, stopped: bool, cx: &mut Context<Self>) {
        self.saving = None;
        self.download = None;
        let for_clipboard = std::mem::take(&mut self.dl_clipboard);
        let snapshot = self.dl_clip_snapshot.take();
        if for_clipboard && (stopped || !d.failed.is_empty() || d.saved.is_empty()) {
            // Nothing half-copied stays behind (R2 B5).
            let dir = d.dir.clone();
            let failed: Vec<String> = d
                .failed
                .iter()
                .take(3)
                .map(|(f, why)| format!("{f} ({why})"))
                .collect();
            drop(d);
            cx.background_spawn(async move { crate::rdp_files::remove_staged(&dir) })
                .detach();
            self.notice = Some((
                if stopped {
                    tr!("Copy stopped.").to_string()
                } else {
                    tr!("Couldn't copy the files: {why}.", why = failed.join(", "))
                },
                !stopped,
            ));
            cx.notify();
            return;
        }
        if for_clipboard && snapshot != Some(clip_fingerprint(cx)) {
            // You copied something else meanwhile: that stays on your clipboard (R2 B3).
            let n = d.saved.len();
            self.staged_ready = Some(d.saved.clone());
            self.notice = Some((
                trn!(
                    n = n,
                    one = "{n} file from the remote is ready, but your clipboard changed meanwhile, so it was left alone.",
                    other = "{n} files from the remote are ready, but your clipboard changed meanwhile, so it was left alone."
                ),
                false,
            ));
            cx.notify();
            return;
        }
        if for_clipboard {
            let paths = d.saved.clone();
            let n = paths.len();
            let skipped = skipped_text(&d.skipped);
            let task = cx
                .background_spawn(async move { crate::rdp_files::put_files_on_clipboard(&paths) });
            cx.spawn(async move |this, cx| {
                let result = task.await;
                let _ = this.update(cx, |v, cx| {
                    v.notice = Some(match result {
                        Ok(()) => (
                            if cfg!(target_os = "macos") {
                                trn!(
                                    n = n,
                                    one = "{n} file on your clipboard: paste it in Finder ({keys}). {skipped}",
                                    other = "{n} files on your clipboard: paste them in Finder ({keys}). {skipped}",
                                    keys = "\u{2318}V", // l10n: not-ui key caps
                                    skipped = skipped
                                )
                            } else {
                                trn!(
                                    n = n,
                                    one = "{n} file on your clipboard: paste it in a folder ({keys}). {skipped}",
                                    other = "{n} files on your clipboard: paste them in a folder ({keys}). {skipped}",
                                    keys = "Ctrl+V", // l10n: not-ui key caps
                                    skipped = skipped
                                )
                            }
                            .trim_end()
                            .to_string(),
                            !skipped.is_empty(),
                        ),
                        Err(e) => (
                            tr!(
                                "Couldn't put the files on the clipboard: {e}. Use “Save remote files…”.",
                                e = e
                            ),
                            true,
                        ),
                    });
                    cx.notify();
                });
            })
            .detach();
            return;
        }
        let n = d.saved.len();
        let mut text = if stopped {
            trn!(
                n = n,
                one = "Stopped. Saved {n} file to {dir}.",
                other = "Stopped. Saved {n} files to {dir}.",
                dir = d.dir.display()
            )
        } else {
            trn!(
                n = n,
                one = "Saved {n} file to {dir}.",
                other = "Saved {n} files to {dir}.",
                dir = d.dir.display()
            )
        };
        if !d.failed.is_empty() {
            let list: Vec<String> = d
                .failed
                .iter()
                .take(3)
                .map(|(f, why)| format!("{f} ({why})"))
                .collect();
            text.push(' ');
            text.push_str(&tr!("Not saved: {list}.", list = list.join(", ")));
        }
        if !d.skipped.is_empty() {
            text.push(' ');
            text.push_str(&skipped_text(&d.skipped));
        }
        let problem = stopped || !d.failed.is_empty() || !d.skipped.is_empty();
        self.notice = Some((text, problem));
        cx.notify();
    }

    fn send_files_dialog(&mut self, cx: &mut Context<Self>) {
        let rx = crate::system_dialog::open_paths(
            gpui::PathPromptOptions {
                files: true,
                directories: false,
                multiple: true,
                prompt: Some(tr!(ctx = "file dialog", "Copy to remote").into()),
            },
            cx,
        );
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let _ = this.update(cx, |v, cx| v.offer_paths(paths, cx));
        })
        .detach();
    }

    /// Puts local files on the remote clipboard (an explicit act: Send files, drop, or paste with files copied).
    fn offer_paths(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        if !self.clip_files || !self.clip_ready || !matches!(self.phase, Phase::Connected) {
            self.notice = Some((
                if self.prod {
                    tr!(safety, "Files aren't copied to PROD hosts.").into()
                } else {
                    tr!(
                        "This session can't take files (the clipboard is off or the server doesn't support it)."
                    )
                    .into()
                },
                true,
            ));
            cx.notify();
            return;
        }
        let (files, skipped) = crate::rdp_files::open_for_offer(&paths);
        self.place_offer(files, skipped, cx);
    }

    fn place_offer(
        &mut self,
        files: Vec<OfferedFile>,
        skipped: Vec<(String, &'static str)>,
        cx: &mut Context<Self>,
    ) {
        if files.is_empty() {
            self.notice = Some((
                tr!(
                    "Nothing to copy. {skipped}",
                    skipped = skipped_text(&skipped)
                ),
                true,
            ));
            cx.notify();
            return;
        }
        self.offers = self.offers.wrapping_add(1);
        self.withdraw_after_copy = false;
        self.send_watch = None;
        let sending = Sending::new(&files);
        let offer = Offer {
            generation: self.offers,
            files,
            since: Instant::now(),
            sending,
        };
        self.send(&[Command::OfferFiles {
            generation: offer.generation,
            files: offer.listing(),
        }]);
        let n = offer.files.len();
        self.offer = Some(offer);
        let mut text = trn!(
            n = n,
            one = "{n} file on the remote clipboard: paste it into a remote folder (Ctrl+V).",
            other = "{n} files on the remote clipboard: paste them into a remote folder (Ctrl+V)."
        );
        if !skipped.is_empty() {
            text.push(' ');
            text.push_str(&skipped_text(&skipped));
        }
        self.offer_notice = Some(text.clone());
        self.notice = Some((text, !skipped.is_empty()));
        cx.notify();
    }

    /// Takes the files off the remote clipboard.
    fn withdraw_offer(&mut self) {
        self.withdraw_after_copy = false;
        self.send_watch = None;
        if self.offer.take().is_some() {
            self.send(&[Command::WithdrawFiles]);
        }
        self.clear_offer_notice();
    }

    /// The remote copied something: it owns the clipboard now, so our offer is gone (the helper dropped it too).
    fn remote_took_clipboard(&mut self) {
        self.offer = None;
        self.clear_offer_notice();
    }

    fn clear_offer_notice(&mut self) {
        if let Some(text) = self.offer_notice.take()
            && self.notice.as_ref().is_some_and(|(t, _)| *t == text)
        {
            self.notice = None;
        }
    }

    /// The server reads an offered file: checked against the offer, read on a background task (R1 B11). Each piece
    /// sent moves the progress notice; a piece that can't be read is a specific error, never silence.
    fn serve_chunk(
        &mut self,
        generation: u32,
        stream: u32,
        index: u32,
        offset: u64,
        len: u32,
        cx: &mut Context<Self>,
    ) {
        let expired = self
            .offer
            .as_ref()
            .is_some_and(|o| o.since.elapsed() > crate::rdp_files::OFFER_LIFETIME);
        let name = self
            .offer
            .as_ref()
            .filter(|o| o.generation == generation)
            .map(|o| o.sending.name(index).to_string());
        if expired {
            self.withdraw_offer();
        }
        let reader = self
            .offer
            .as_ref()
            .and_then(|o| o.reader(generation, index, offset, len));
        let Some(r) = reader else {
            self.send(&[Command::FileChunk { stream, data: None }]);
            if let Some(name) = name {
                self.send_failed(crate::rdp_files::read_failed_text(&name, expired), cx);
            }
            return;
        };
        self.serving += 1;
        let task = cx.background_spawn(async move { r.read() });
        cx.spawn(async move |this, cx| {
            let data = task.await;
            let _ = this.update(cx, |v, cx| {
                v.serving = v.serving.saturating_sub(1);
                let ok = data.is_some();
                v.send(&[Command::FileChunk { stream, data }]);
                if ok {
                    v.sent_piece(generation, index, offset, len, cx);
                } else if let Some(name) = name {
                    v.send_failed(crate::rdp_files::read_failed_text(&name, false), cx);
                }
            });
        })
        .detach();
    }

    /// A piece of offered file `index` went to the remote: progress, the stall watch, and a deferred withdrawal
    /// once the copy is done.
    fn sent_piece(
        &mut self,
        generation: u32,
        index: u32,
        offset: u64,
        len: u32,
        cx: &mut Context<Self>,
    ) {
        let Some(o) = self.offer.as_mut().filter(|o| o.generation == generation) else {
            return;
        };
        o.sending.served(index, offset, len);
        let copying = o.sending.in_progress();
        if let Some(text) = o.sending.text() {
            self.offer_notice = Some(text.clone());
            self.notice = Some((text, false));
        }
        if copying {
            let at = o.sending.totals();
            self.send_watch = Some(cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(crate::rdp_files::SEND_STALL)
                    .await;
                let _ = this.update(cx, |v, cx| {
                    let stalled = v.offer.as_ref().filter(|o| {
                        o.generation == generation
                            && o.sending.in_progress()
                            && o.sending.totals() == at
                    });
                    if let Some(o) = stalled {
                        let text = o.sending.stalled_text();
                        v.send_failed(text, cx);
                    }
                });
            }));
        } else {
            self.send_watch = None;
            if self.withdraw_after_copy && self.serving == 0 {
                // Withdrawing clears the offer's own notice; the "Copied" line stays as a plain notice.
                let done = self.notice.clone();
                self.withdraw_offer();
                self.notice = done;
            }
        }
        cx.notify();
    }

    /// A copy to the remote failed: says why (an error notice that outlives the offer), stops the stall watch, and
    /// carries out a withdrawal that waited for the copy.
    fn send_failed(&mut self, text: String, cx: &mut Context<Self>) {
        self.send_watch = None;
        if self.withdraw_after_copy {
            self.withdraw_offer();
        }
        self.offer_notice = None;
        self.notice = Some((text, true));
        cx.notify();
    }

    /// The helper refused the server a piece of an offered file (see [`Event::ServeRefused`]).
    fn serve_refused(
        &mut self,
        generation: u32,
        index: u32,
        why: myxterm_rdp::proto::ServeRefusal,
        cx: &mut Context<Self>,
    ) {
        let name = self
            .offer
            .as_ref()
            .filter(|o| o.generation == generation)
            .map(|o| o.sending.name(index).to_string());
        self.send_failed(crate::rdp_files::refusal_text(why, name.as_deref()), cx);
    }

    fn copy_remote(&mut self, text: String, cx: &mut Context<Self>) {
        self.remote_echo = Some(text_hash(&text));
        self.clip_offered = None;
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
    }

    fn capture(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        if !self.may_capture(window) {
            return;
        }
        let here = Some(window.window_handle().window_id());
        let moved = std::mem::replace(&mut self.monitors.keys, here) != here;
        if moved && self.captured {
            // Another monitor's window has the keyboard now; what is held stays held.
            self.grab_win_key(window, cx);
            self.emphasise(cx);
            return;
        }
        if matches!(self.phase, Phase::Connected) && !self.captured {
            self.captured = true;
            self.withdraw_after_copy = false;
            self.keyboard.begin_capture();
            if cfg!(target_os = "macos") && window.modifiers().platform {
                let _ = self.keyboard.kept_here(); // Cmd+Tab brought you here: that Cmd isn't the remote's.
            }
            self.watch_keys(true);
            self.before_keys(window);
            // The remote starts from what is held now (BUG-118).
            let out = self.keyboard.modifiers_changed(mods(&window.modifiers()));
            self.send(&out);
            self.grab_win_key(window, cx);
            self.offer_clipboard(false, cx);
            self.emphasise(cx);
        }
    }

    /// From now on the Windows key, Alt+Tab and the system's other shortcuts reach the desktop instead of this computer,
    /// while this window is in front and until the desktop lets go of the keyboard.
    fn grab_win_key(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.win_rests = None;
        self.grab_idle = None;
        if self.win_grab.take().is_some() && self.keyboard.holds_raw() {
            // The next grab doesn't know that this Windows key is down and would miss its release.
            let out = self.keyboard.release_all();
            self.send(&out);
        }
        self.win_full = self.full_screen(window);
        if crate::workspace::app_lock::locked() || !system_keys().takes(self.win_full) {
            return;
        }
        self.win_grab_no += 1;
        let grab = self.win_grab_no;
        let (keys, mut wake) = (self.win_keys.clone(), self.win_wake.clone());
        self.win_grab = myxterm_win_key::Grab::start(window, move |key| {
            let at = Instant::now();
            if let Ok(mut keys) = keys.lock() {
                keys.push(WinKey { grab, key, at });
            }
            // Full: the view is awake already and takes everything.
            let _ = wake.try_send(());
        });
        if let Some(g) = &self.win_grab {
            if g.bars_lock() {
                self.watch_grab(cx);
            }
            self.tell_system_keys(cx);
        }
    }

    /// Once per install, when the system's keys first go to a desktop.
    fn tell_system_keys(&mut self, cx: &mut Context<Self>) {
        if SYSTEM_KEYS_NOTE.swap(true, Ordering::Relaxed) || self.notice.is_some() {
            return;
        }
        self.notice = Some((
            tr!(
                "Alt+Tab now switches windows on the remote computer. {keys} gives the keyboard back. Settings > Remote desktop changes this.",
                keys = RELEASE_CHORD
            ),
            false,
        ));
        cx.emit(RdpEvent::SystemKeysNote);
        cx.notify();
    }

    /// X11: a held grab keeps the screen locker out, so it ends when nobody works here. One timer at a time, none once the
    /// grab is gone; the next key or pointer event takes it again ([`Self::worked_here`]).
    fn watch_grab(&mut self, cx: &mut Context<Self>) {
        self.grab_used = Instant::now();
        self.grab_idle = Some(cx.spawn(async move |this, cx| {
            let mut wait = GRAB_IDLE;
            loop {
                cx.background_executor().timer(wait).await;
                let left = this.update(cx, |v, cx| {
                    let left = GRAB_IDLE.saturating_sub(v.grab_used.elapsed());
                    if left.is_zero() {
                        v.win_grab = None;
                        v.grab_dozes = true;
                        cx.notify();
                    }
                    left
                });
                match left {
                    Ok(left) if !left.is_zero() => wait = left,
                    _ => return,
                }
            }
        }));
    }

    /// A key or pointer event in the pane.
    fn worked_here(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.grab_used = Instant::now();
        if std::mem::take(&mut self.grab_dozes) && self.captured && self.owns_keys(window) {
            self.grab_win_key(window, cx);
        }
    }

    /// This computer's lock shortcut reached the grab instead of the desktop.
    fn lock_here(&mut self, cx: &mut Context<Self>) {
        // The remote must not take the Super key's release for a lone press.
        let out = self.keyboard.kept_here();
        self.send(&out);
        self.release_keyboard(cx);
        #[cfg(target_os = "linux")]
        cx.spawn(async move |this, cx| {
            let done = cx
                .background_spawn(async { myxterm_win_key::lock_here() })
                .await;
            let _ = this.update(cx, |v, cx| {
                v.notice = Some(match done {
                    Ok(()) => (
                        tr!("MyXterm let go of the keyboard and asked this computer to lock. If it isn't locked, press the shortcut again.").to_string(),
                        false,
                    ),
                    Err(e) => (
                        tr!(
                            "This computer couldn't be locked ({e}). MyXterm let go of the keyboard: press the shortcut again.",
                            e = e
                        ),
                        true,
                    ),
                });
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// For three seconds after a desktop took the keyboard its name stands out in the strip: with two desktops in full
    /// screen the keyboard may come back by itself, to the other one (review REMOTE_DESKTOPS_CODE_R1 M5).
    fn emphasise(&mut self, cx: &mut Context<Self>) {
        self.stands_out = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(chrome::STANDS_OUT).await;
            let _ = this.update(cx, |v, cx| {
                v.stands_out = None;
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn full_screen(&self, window: &Window) -> bool {
        window.is_fullscreen() || self.monitors.several()
    }

    /// The window went into or out of full screen while the desktop has the keyboard ([`RdpSystemKeys::FullScreen`]).
    fn follow_full_screen(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.captured && self.owns_keys(window) && self.full_screen(window) != self.win_full {
            self.grab_win_key(window, cx);
        }
    }

    /// The window came to the front or went behind another one, told before anything is drawn: a covered window may draw
    /// nothing for a long time, and until then the remote would hold what was down (Command of Command+Tab).
    fn window_active(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.win_rests = None;
        if window.is_window_active() || !self.captured || !self.owns_keys(window) {
            return;
        }
        let rests = self.win_grab.take().filter(|g| g.rests());
        self.blurred(window, cx);
        self.win_rests = rests;
    }

    /// Sends what the hook took. Also called before anything that reaches the view the normal way: those events and the
    /// hook's have no common order, and text typed after Win+R belongs into the Run box, not into the window before it.
    fn send_win_keys(&mut self) {
        let Ok(WinKeys { keys, lost }) = self.win_keys.lock().map(|mut q| std::mem::take(&mut *q))
        else {
            return;
        };
        if let Some(g) = &self.win_grab {
            g.taken();
        }
        let live = self.captured && matches!(self.phase, Phase::Connected);
        let mut stale = lost && live;
        for WinKey { grab, key, at } in keys {
            if grab != self.win_grab_no || !live {
                continue;
            }
            // MyXterm stood still meanwhile: a chord is never replayed late (Win+R and what is typed next, seconds
            // after). The rest of it does nothing without its Windows key ([`Keyboard::raw`]).
            if at.elapsed() > WIN_KEY_STALE {
                stale = true;
                continue;
            }
            if std::mem::take(&mut stale) {
                let out = self.keyboard.release_all();
                self.send(&out);
            }
            let out = match key.with {
                // Press and release at once: this one's release does nothing any more.
                Some(held) => self.keyboard.system(
                    key.scancode,
                    Mods {
                        control: held.control,
                        alt: held.alt,
                        shift: held.shift,
                        platform: false,
                    },
                ),
                None => self.keyboard.raw(key.scancode, key.down, key.quiet),
            };
            self.send(&out);
        }
        if stale {
            let out = self.keyboard.release_all();
            self.send(&out);
        }
    }

    /// The remote desktop to ask for in this pane at interface size `u` ([`desktop_for`]).
    fn pane_desktop(&self, u: f32) -> (u16, u16, u16) {
        let b = self.bounds.get();
        let (w, h) = (f32::from(b.size.width), f32::from(b.size.height));
        desktop_for(w, h, u, self.device.get(), self.sharp)
    }

    /// Connect pressed (or Reconnect).
    /// Connect by a key or a click of the user.
    fn press_connect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let now = cx.background_executor().now();
        if self
            .pressed_through
            .is_some_and(|t| now.saturating_duration_since(t) < crate::auth_card::TYPE_AHEAD_GRACE)
        {
            // Pressed again and again: each press is still the same answer.
            self.pressed_through = Some(now);
            return;
        }
        self.pressed_through = None;
        self.connect(window, cx);
    }

    fn connect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.card_error = None;
        self.notice = None;
        self.ended_system_first = false;
        self.pending_remember = None;
        self.pending_assign = false;
        self.vault_task = None;
        // An edit that waited: the card shows where the session leads now, and Connect is pressed for that.
        let was = (self.endpoint.clone(), self.ssh.key());
        self.settle_edit(cx);
        if (&self.endpoint, self.ssh.key()) != (&was.0, was.1) {
            self.phase = Phase::Card;
            cx.notify();
            return;
        }
        // Before anything is started or dialled: a pin file that can't be read stops here (BUG-068).
        let (pin, gateway_pin) = match self.stored_pins() {
            Ok(pins) => pins,
            Err(e) => {
                self.armed = None;
                self.card_error = Some(e);
                cx.notify();
                return;
            }
        };
        // The trusted certificate was forgotten while the card was open: as if it had never been trusted.
        if pin.is_none() && self.same.is_some() {
            let ticked = self.use_credential;
            self.withdraw_same();
            if ticked {
                self.focus_field = true;
                cx.notify();
                return;
            }
        }
        // Another session's login goes to a PROD computer only after a yes of its own, whatever this session says.
        let prod = self.prod
            || self.use_credential
                && self.same.as_ref().is_some_and(|s| s.prod)
                && self.login().is_some();
        if prod && !prod_confirmed(self.armed, std::time::Instant::now()) {
            self.armed = Some(std::time::Instant::now());
            let mut text = tr!(
                safety,
                "PROD: press Connect again within {secs} s to connect to {address}.",
                secs = PROD_ARM.as_secs(),
                address = self.address()
            );
            if self.offers_always()
                && self.always
                && let Some((_, label, _)) = self.login()
            {
                text = format!("{text} {}", crate::same_login::becomes_own_text(label));
            }
            self.card_error = Some(text);
            cx.notify();
            return;
        }
        self.armed = None;
        if let Err(e) = self.choose_way() {
            self.card_error = Some(e);
            cx.notify();
            return;
        }
        let engine = myxterm_rdp::engine_path();
        #[cfg(test)]
        let engine = self.ssh.engine_for_test.clone().or(engine);
        let Some(engine) = engine else {
            self.phase = Phase::Ended {
                text: tr!(
                    "The RDP engine ({engine}) isn't installed next to MyXterm. Use Open in system client.",
                    engine = myxterm_rdp::ENGINE_NAME
                ),
                error: true,
                summary: None,
            };
            cx.notify();
            return;
        };
        let typed_user = self.user.read(cx).text().trim().to_string();
        let policy = self.policy;
        // Nothing secret is read here: the typed password stays in its field and the keychain is not touched
        // until the helper reports a verified certificate (`Event::NeedPassword`, see `password_requested`).
        // A credential refused by a server in this run (maybe in another tab) is never released: type the new one.
        if self.use_credential && self.refused_credential().is_some() {
            self.use_credential = false;
            self.offer_update();
            // The card now says it was refused and shows the password field.
            self.focus_field = true;
            cx.notify();
            return;
        }
        let use_credential = self.use_credential && self.login().is_some();
        // An input method still composing, or typed text the field dropped: what it holds isn't what was typed, so
        // nothing is sent (BUG-088, PR #174 review F2).
        if !use_credential
            && !self.signs_in_blank()
            && let Some(why) = self.password.read(cx).input_problem()
        {
            self.card_error = Some(crate::secure_input::problem_text(why).into());
            cx.notify();
            return;
        }
        let user = match (self.login(), use_credential) {
            (Some((_, _, Some(cred_user))), true) if typed_user.is_empty() => cred_user.clone(),
            _ => typed_user,
        };
        // NLA required: credentials are needed up front. Otherwise the server may pick TLS and show its own
        // sign-in screen, so an empty card is fine (an NLA server is answered with a card, see
        // `password_requested`).
        if policy == NlaPolicy::Require {
            let have_secret = if use_credential {
                self.login().is_some()
            } else {
                !self.password.read(cx).is_empty()
            };
            if user.is_empty() || !(have_secret || self.signs_in_blank()) {
                self.card_error = Some(if self.signs_in_blank() {
                    tr!("Type the user name.").into()
                } else {
                    tr!("Type the user name and password.").into()
                });
                cx.notify();
                return;
            }
        }
        if use_credential
            && let Some((_, label, of)) = self.login().cloned()
            && let Some(of) = self.other_user(of.as_deref(), &user)
        {
            self.use_credential = false;
            self.back_to_card(Some(other_user_text(&label, &of, &user)), cx);
            return;
        }
        let gateway = match self.gateway_request(&user, gateway_pin, cx) {
            Ok(g) => g,
            Err(e) => {
                self.card_error = Some(e);
                self.focus_field = true;
                cx.notify();
                return;
            }
        };
        self.gate = PasswordGate::new(self.source());
        self.pending_assign = use_credential && self.offers_always() && self.always;
        self.connect_user = user.clone();
        let (domain, username) = split_domain(&user);
        self.sharp = sharp_for(self.sharp_own);
        self.requested = self.pane_desktop(myxterm_ui_scale::current(cx));
        let (width, height, scale) = self.requested;
        self.sound = SoundState::Off;
        self.old_cipher = false;
        self.mute_unsent = false;
        let legacy_graphics = self.legacy_graphics || std::mem::take(&mut self.legacy_once);
        // Through SSH the helper gets no address at all, only the name its certificate must carry.
        let relayed = self.ssh.on();
        let request = ConnectRequest {
            relayed,
            // With a gateway nothing here ever dials the computer itself.
            address_host: match &gateway {
                _ if relayed => String::new(),
                Some(g) => g.host.clone(),
                None => self.host.clone(),
            },
            address_port: match &gateway {
                _ if relayed => 0,
                Some(g) => g.port,
                None => self.port,
            },
            server_name: self.host.clone(),
            width,
            height,
            scale,
            policy,
            pin,
            username,
            domain,
            legacy_graphics,
            clipboard: if !clipboard_allowed() {
                ClipboardMode::Off
            } else if self.prod {
                ClipboardMode::Text
            } else {
                ClipboardMode::TextAndFiles
            },
            sound: self.sound_mode(),
            keyboard_layout: self.keys.connect(cx),
            folders: Vec::new(),
            gateway,
        };
        self.keyboard.by_key(self.keys.by_key());
        self.clip_files = request.clipboard == ClipboardMode::TextAndFiles;
        self.remote_files = None;
        self.offer = None;
        self.clip_ready = false;
        self.clip_offered = None;
        self.remote_held = None;
        window.focus(&self.focus, cx);
        self.open_folders(engine, request, cx);
        cx.notify();
    }

    /// What the helper is asked for: a reconnect keeps the tab's mute.
    fn sound_mode(&self) -> SoundMode {
        match (self.play_sound, self.muted) {
            (false, _) => SoundMode::Off,
            (true, false) => SoundMode::On,
            (true, true) => SoundMode::Muted,
        }
    }

    /// Whether the card offers "Remember this password": a saved session, NLA, typed password.
    /// While the card is shown: the password field when a user name is filled in and a typed password is needed,
    /// else the user name field. With a saved credential ticked nothing needs typing, so focus stays on the
    /// view and Enter connects.
    fn focus_card_field(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !matches!(self.phase, Phase::Card) {
            return;
        }
        let saved = self.use_credential && self.login().is_some() || self.signs_in_blank();
        if let Some(h) = self.gateway_next_field(cx) {
            window.focus(&h, cx);
        } else if self.user.read(cx).text().trim().is_empty() {
            let h = self.user.read(cx).focus_handle(cx);
            window.focus(&h, cx);
        } else if !saved {
            let h = self.password.read(cx).focus_handle(cx);
            window.focus(&h, cx);
        }
    }

    /// What the sign-in card shows, as far as Tab is concerned.
    fn card_shape(&self) -> CardShape {
        CardShape {
            folder: self.folder.asks(),
            gateway: self.gateway_shape(),
            credential: self.login().is_some(),
            // With the saved credential ticked the password's place is the hint, not a field.
            password: !(self.use_credential && self.login().is_some()) && !self.signs_in_blank(),
            blank: self.offers_blank(),
            remember: self.refused_credential().is_some()
                || self.can_remember()
                || self.offers_always(),
            connect: true,
        }
    }

    fn card_handle(&self, stop: CardStop, cx: &App) -> FocusHandle {
        match stop {
            CardStop::FolderUse => self.folder.use_it.clone(),
            CardStop::FolderNever => self.folder.never.clone(),
            CardStop::GatewayUser => self.gateway.user.read(cx).focus_handle(cx),
            CardStop::GatewayCredential => self.gateway.credential_focus.clone(),
            CardStop::GatewayPassword => self.gateway.password.read(cx).focus_handle(cx),
            CardStop::GatewayRemember => self.gateway.remember_focus.clone(),
            CardStop::User => self.user.read(cx).focus_handle(cx),
            CardStop::UseCredential => self.card_focus.use_credential.clone(),
            CardStop::Password => self.password.read(cx).focus_handle(cx),
            CardStop::Blank => self.card_focus.blank.clone(),
            CardStop::Remember => self.card_focus.remember.clone(),
            CardStop::Connect => self.card_focus.connect.clone(),
            CardStop::SystemClient => self.card_focus.system.clone(),
        }
    }

    /// The card's stop that has the keyboard, if any.
    fn focused_card_stop(&self, window: &Window, cx: &App) -> Option<CardStop> {
        card_stops(self.card_shape())
            .into_iter()
            .find(|s| self.card_handle(*s, cx).is_focused(window))
    }

    /// Tab / Shift+Tab on the sign-in card: the next or previous control, wrapping inside the card (see
    /// [`card_tab`]). Wherever the keyboard is on the card (a field, a checkbox, a button or the pane), Tab stays on it.
    fn tab_card(&mut self, back: bool, window: &mut Window, cx: &mut Context<Self>) {
        let stops = card_stops(self.card_shape());
        let from = self.focused_card_stop(window, cx);
        if let Some(to) = card_tab(&stops, from, back) {
            let h = self.card_handle(to, cx);
            window.focus(&h, cx);
        }
        cx.notify();
    }

    /// The workspace's Tab action (FocusNextControl / FocusPrevControl, bound wherever the keyboard is not in a text
    /// field): on the sign-in card it moves within the card; elsewhere it goes on to the workspace.
    fn tab_action(&mut self, back: bool, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.phase, Phase::Card) {
            self.tab_card(back, window, cx);
        } else if let Phase::Changed { card, .. } = &self.phase {
            card.clone().update(cx, |c, cx| c.tab(back, window, cx));
        } else {
            cx.propagate();
        }
    }

    /// Tab in the card's text fields (where the workspace's Tab action is not bound), seen before the field: nothing
    /// inside the card can keep it.
    fn card_key_capture(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if let Phase::Changed { card, .. } = &self.phase {
            return card.clone().update(cx, |c, cx| c.key(ev, window, cx));
        }
        let k = &ev.keystroke;
        if matches!(self.phase, Phase::Card) && k.key == "tab" && plain_tab(&k.modifiers) {
            self.tab_card(k.modifiers.shift, window, cx);
            cx.stop_propagation();
        }
    }

    /// Tests: the desktop as if connected at `w` x `h` (no helper: [`Self::send`] only records).
    #[cfg(test)]
    pub(crate) fn take_sent_for_test(&mut self) -> Vec<String> {
        std::mem::take(&mut self.sent_for_test)
    }

    /// Whether the box is on the card, and ticked.
    #[cfg(test)]
    pub(crate) fn remember_for_test(&self) -> (bool, bool) {
        (self.can_remember(), self.remember)
    }

    #[cfg(test)]
    pub(crate) fn connected_for_test(&mut self, w: u16, h: u16) {
        self.phase = Phase::Connected;
        self.remote = (w, h);
    }

    #[cfg(all(test, target_os = "macos"))]
    pub(crate) fn old_cipher_for_picture(&mut self) {
        self.old_cipher = true;
    }

    #[cfg(test)]
    pub(crate) fn has_keyboard_for_test(
        &mut self,
        take: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if take {
            self.capture(window, cx);
        }
        self.captured
    }

    #[cfg(test)]
    pub(crate) fn add_tile_for_test(&mut self, fb: &myxterm_rdp::Framebuffer, rect: Rect) {
        let image = tile_image(fb, rect).expect("tile");
        self.tiles.push(Tile { rect, image });
    }

    #[cfg(test)]
    pub(crate) fn card_focus_for_test(&self, window: &Window, cx: &App) -> Option<CardStop> {
        self.focused_card_stop(window, cx)
    }

    /// The box as the setting has it (issue #539), unless the person has answered it: never ticked for PROD, and only
    /// where the password can be stored, which is found out on another thread.
    fn preset_remember(&mut self, cx: &mut Context<Self>) {
        if self.remember_answered {
            return;
        }
        self.remember = false;
        self.remember_task = None;
        if !REMEMBER.load(Ordering::Relaxed) || !self.saved || self.prod {
            return;
        }
        let can = cx
            .background_executor()
            .spawn(async { crate::credentials_view::can_store() });
        self.remember_task = Some(cx.spawn(async move |this, cx| {
            let can = can.await;
            let _ = this.update(cx, |v, cx| {
                if can && !v.remember_answered && !v.prod && matches!(v.phase, Phase::Card) {
                    v.remember = true;
                    cx.notify();
                }
            });
        }));
    }

    /// "Remember this password" is stored only after an NLA success; on the TLS path it is dropped with a notice.
    /// Never while the saved credential is refused: then the card offers to update that one (no second credential).
    fn can_remember(&self) -> bool {
        self.saved
            && !(self.use_credential && self.login().is_some())
            && self.refused_credential().is_none()
            && !self.signs_in_blank()
    }

    /// Whether the card offers to give this session the login of the other one that is ticked.
    fn offers_always(&self) -> bool {
        self.saved
            && self.same.is_some()
            && self.use_credential
            && self.login().is_some()
            && self.refused_credential().is_none()
    }

    /// Whether the card shows "This account has no password": not while a saved credential signs in or is refused.
    fn offers_blank(&self) -> bool {
        !(self.use_credential && self.login().is_some()) && self.refused_credential().is_none()
    }

    /// The user said the account has no password. An empty field alone never means that (issue #471).
    fn signs_in_blank(&self) -> bool {
        self.blank && self.offers_blank()
    }

    /// Where the next connection's password comes from, as the card shows it now.
    fn source(&self) -> Source {
        if self.use_credential && self.login().is_some() {
            Source::Credential
        } else if self.signs_in_blank() {
            Source::Blank
        } else {
            Source::Typed
        }
    }

    /// What signs in was changed: a first press of Connect on PROD confirmed something else, so it no longer counts.
    fn disarm(&mut self) {
        if self.armed.take().is_some() {
            self.card_error = None;
        }
    }

    /// The saved credential, as long as the session leads to this computer and names it. The session may have been edited
    /// since the tab was opened, and "Change password" keeps the credential's id (GHSA-46cm-f6wh-mw2h).
    fn login(&self) -> Option<&(String, String, Option<String>)> {
        self.credential
            .as_ref()
            .filter(|_| self.drawing.get().unwrap_or_else(|| self.still.holds()))
    }

    /// The server takes the login that is ticked: what the tab does then, without a server.
    #[cfg(test)]
    pub(crate) fn accepted_for_test(&mut self, cx: &mut Context<Self>) {
        self.pending_assign = self.offers_always() && self.always;
        let connected = Event::Connected {
            width: 800,
            height: 600,
            nla: true,
        };
        self.settle_always(&Update::Event(connected), cx);
    }

    #[cfg(all(test, target_os = "macos"))]
    pub(crate) fn tick_saved_for_test(&mut self) {
        self.use_credential = true;
    }

    /// Connect waits for its second press.
    #[cfg(test)]
    pub(crate) fn asks_again_for_test(&self) -> bool {
        self.armed.is_some()
    }

    #[cfg(test)]
    pub(crate) fn card_error_for_test(&self) -> Option<String> {
        self.card_error.clone()
    }

    /// The computer showed a certificate nobody trusted yet, and the person trusts it.
    #[cfg(test)]
    pub(crate) fn trust_for_test(&mut self, cx: &mut Context<Self>) {
        let cert = CertInfo {
            subject: String::new(),
            issuer: String::new(),
            sans: Vec::new(),
            not_before: None,
            not_after: None,
            sha256: [7; 32],
            error: String::new(),
        };
        self.phase = Phase::Trust(Box::new(cert), Whose::Computer);
        self.trust(cx);
    }

    /// The computer showed another certificate than the trusted one; the card that asks about it.
    #[cfg(test)]
    pub(crate) fn certificate_changed_for_test(
        &mut self,
        pinned: [u8; 32],
        new: [u8; 32],
        cx: &mut Context<Self>,
    ) -> Entity<crate::cert_replace::CertReplace> {
        let presented = CertInfo {
            subject: String::new(),
            issuer: String::new(),
            sans: Vec::new(),
            not_before: None,
            not_after: None,
            sha256: new,
            error: String::new(),
        };
        self.certificate_changed(Whose::Computer, pinned, Box::new(presented), cx);
        match &self.phase {
            Phase::Changed { card, .. } => card.clone(),
            _ => panic!("the changed-certificate card"),
        }
    }

    #[cfg(test)]
    pub(crate) fn always_for_test(&self) -> bool {
        self.always
    }

    /// The login the next Connect uses.
    #[cfg(test)]
    pub(crate) fn login_id_for_test(&self) -> Option<String> {
        self.login()
            .filter(|_| self.use_credential)
            .map(|c| c.0.clone())
    }

    /// Whether `now`, the tab's saved session, still leads to this computer.
    pub(crate) fn leads_there(&self, now: Option<&Entry>) -> bool {
        now.is_some_and(|e| crate::place::of(e) == crate::place::of(&self.entry))
    }

    /// [`other_user`] for this tab's session.
    fn other_user(&self, of: Option<&str>, user: &str) -> Option<String> {
        other_user(&of.map(str::to_string), &self.entry.user, user)
    }

    /// The session's saved credential while a server refused it in this run (id, label, its user name).
    fn refused_credential(&self) -> Option<&(String, String, Option<String>)> {
        self.login().filter(|c| crate::ssh_tab::is_rejected(&c.0))
    }

    /// "Update the saved password" is ticked for the refused saved credential: (id, label).
    fn updating(&self) -> Option<(String, String)> {
        self.refused_credential()
            .filter(|_| self.update_saved)
            .map(|(id, label, _)| (id.clone(), label.clone()))
    }

    /// The helper verified the certificate and asks for the password (`nla`: for CredSSP, else for the Client Info
    /// PDU). NLA: read it now and send it. TLS without NLA: only for a host the user accepted that for; otherwise
    /// ask first (consent or downgrade card), nothing read until then.
    fn password_requested(
        &mut self,
        source: Source,
        nonce: u64,
        nla: bool,
        cx: &mut Context<Self>,
    ) {
        if source == Source::Typed
            && let Some(why) = self.password.read(cx).input_problem()
        {
            return self.back_to_card(Some(crate::secure_input::problem_text(why).into()), cx);
        }
        if nla {
            let nothing_typed = source == Source::Typed && self.password.read(cx).is_empty();
            if nothing_typed || self.connect_user.is_empty() {
                // BUG-054 (owner, RC5): this ended the attempt on a card with no fields, so the password couldn't be
                // typed until Reconnect. Stay on the sign-in card with the fields, say why, and focus the field.
                let why = match source {
                    Source::Blank => nla_needs_user(),
                    _ => nla_needs_credentials(),
                };
                return self.back_to_card(Some(why.into()), cx);
            }
            return self.supply_password(source, nonce, true, cx);
        }
        // The Sequence refused `nla: false` already if the session requires NLA.
        use myxterm_rdp::host_security::Seen;
        let seen = host_security().map_or(Seen::None, |h| {
            match h.get(&self.record_host(), self.port) {
                // Through a gateway for the first time: a computer of this name that used NLA without one is a reason
                // for the stronger question.
                Seen::None if h.get(&self.host, self.port) == Seen::Nla => Seen::Nla,
                seen => seen,
            }
        });
        match myxterm_rdp::host_security::tls_gate(
            seen,
            self.login().is_some() && !self.credential_new_place,
        ) {
            TlsGate::Proceed => self.supply_tls(source, nonce, cx),
            gate => {
                self.phase = Phase::TlsConsent {
                    source,
                    nonce,
                    downgrade: gate == TlsGate::Downgrade,
                };
                cx.notify();
            }
        }
    }

    /// TLS without NLA, accepted for this host: the password (typed or saved) or, with none, an empty answer (the
    /// server's own sign-in screen).
    fn supply_tls(&mut self, source: Source, nonce: u64, cx: &mut Context<Self>) {
        if self.remember && self.can_remember() {
            self.notice = Some((
                tr!(
                    safety,
                    "Not remembered: without NLA MyXterm can't tell whether the password was right."
                )
                .into(),
                false,
            ));
        } else if source == Source::Typed && self.updating().is_some() {
            self.notice = Some((
                tr!(
                    safety,
                    "The saved password wasn't updated: without NLA MyXterm can't tell whether the new one was right."
                )
                .into(),
                false,
            ));
        }
        let nothing_typed = source == Source::Typed && self.password.read(cx).is_empty();
        if nothing_typed || source == Source::Blank {
            return self.send_password(nonce, Zeroizing::new(String::new()), cx);
        }
        self.supply_password(source, nonce, false, cx);
    }

    /// The consent / downgrade card's answer. `send`: sign in with the password (else the server's screen).
    fn accept_tls(&mut self, send: bool, cx: &mut Context<Self>) {
        let Phase::TlsConsent { source, nonce, .. } = self.phase else {
            return;
        };
        // The record means "this host may get the password over TLS" (RDP_LAND_R1 L-1): only signing in with the
        // password writes it. The server's own sign-in screen is for this connection only, and the card shows again
        // next time (on a downgrade card the host stays `nla`).
        if send && let Some(path) = host_security_path() {
            let saved = HostSecurity::open(&path)
                .and_then(|mut h| h.accept_tls(&self.record_host(), self.port));
            if let Err(e) = saved {
                self.notice = Some((
                    tr!("Couldn't save the choice for this host: {e}", e = e),
                    true,
                ));
            }
        }
        self.phase = Phase::Connecting(Stage::Negotiating);
        if send {
            self.supply_tls(source, nonce, cx);
        } else {
            self.send_password(nonce, Zeroizing::new(String::new()), cx);
        }
        cx.notify();
    }

    /// The helper verified the certificate and asks for the password: read it now (and only now) and send it.
    /// `remember`: a typed password may be held for "Remember this password" (NLA only).
    fn supply_password(
        &mut self,
        source: Source,
        nonce: u64,
        remember: bool,
        cx: &mut Context<Self>,
    ) {
        match source {
            Source::Typed => {
                let secret = self.password.update(cx, |p, cx| p.take_secret(cx));
                let password = Zeroizing::new(secret.expose().to_string());
                drop(secret);
                if password.len() > myxterm_rdp::proto::MAX_PASSWORD {
                    return self.vault_failed(
                        tr!(
                            "The password is longer than {max} bytes, which MyXterm doesn't send (it would be cut). Nothing was sent.",
                            max = myxterm_rdp::proto::MAX_PASSWORD
                        ),
                        cx,
                    );
                }
                let update = self.updating();
                if remember
                    && update.is_some()
                    && let Some((_, label, of)) = self.login().cloned()
                    && let Some(of) = self.other_user(of.as_deref(), &self.connect_user)
                {
                    self.notice = Some((other_user_text(&label, &of, &self.connect_user), false));
                } else if remember
                    && !password.is_empty()
                    && (update.is_some() || (self.can_remember() && self.remember))
                {
                    // Kept only until the outcome is known; stored after a successful NLA sign-in, wiped otherwise.
                    self.pending_remember = Some(PendingRemember {
                        username: self.connect_user.clone(),
                        password: password.clone(),
                        update,
                        gateway: (self.gw())
                            .filter(|g| g.same_user)
                            .map(|g| g.host.trim().to_string()),
                    });
                }
                self.send_password(nonce, password, cx);
            }
            Source::Blank => self.send_password(nonce, Zeroizing::new(String::new()), cx),
            Source::Credential => {
                let Some((id, _, of)) = self.login().cloned() else {
                    return self.vault_failed(tr!("the saved credential is gone").into(), cx);
                };
                let host = self.host.clone();
                let prod = self.prod;
                let generation = self.gate.generation();
                let still = self.still.clone();
                let exact_scope = self.same.is_some();
                // The record says whose it is; the tab may have been opened before that could be read.
                // Another session's record is looked at again in any case.
                let known = of.is_some() && self.same.is_none();
                let user = self.connect_user.clone();
                let own = self.entry.user.clone();
                // The keychain may block (or ask the user): never on the UI thread. NLA is encrypted; a PROD session
                // never gets an any-host credential.
                let read = cx.background_executor().spawn(async move {
                    crate::ssh_tab::release_to(
                        &id,
                        &still,
                        &myxterm_vault::Destination {
                            user: None,
                            host: &host,
                            encrypted: true,
                            prod,
                            exact_scope,
                            // Connect on the card that names the credential, each time (never by itself).
                            confirmed: true,
                            in_band: false,
                        },
                    )
                    .and_then(|rel| {
                        if !known && let Some(of) = other_user(&rel.username, &own, &user) {
                            return Err(tr!("it is for user {user}", user = of));
                        }
                        String::from_utf8(rel.secret.expose().to_vec())
                            .map(Zeroizing::new)
                            .map_err(|_| tr!("the saved password isn't valid text").to_string())
                    })
                });
                self.vault_task = Some(cx.spawn(async move |this, cx| {
                    let result = read.await;
                    let _ =
                        this.update(cx, |v, cx| {
                            // A read for an earlier attempt (cancelled, reconnected) is wiped, never sent.
                            if !v.gate.is_current(generation, nonce) {
                                return;
                            }
                            match result {
                            Ok(password) if password.len() > myxterm_rdp::proto::MAX_PASSWORD => v
                                .vault_failed(
                                    tr!("The saved password is too long to send. Nothing was sent.")
                                        .into(),
                                    cx,
                                ),
                            Ok(password) => v.send_password(nonce, password, cx),
                            Err(e) => v.vault_failed(
                                tr!("The saved credential can't be used: {e}", e = e),
                                cx,
                            ),
                        }
                        });
                }));
            }
        }
    }

    /// The connection attempt or the session failed: the ended card, and what it says about the credentials used.
    fn failed(
        &mut self,
        kind: myxterm_rdp::FailKind,
        phase: myxterm_rdp::FailPhase,
        message: &str,
    ) {
        let card = myxterm_rdp::failure_card(
            kind,
            phase,
            message,
            myxterm_rdp::CardContext {
                policy: self.policy,
                legacy_graphics: self.legacy_graphics,
            },
        );
        let mut text = card.details;
        let mut summary = Some(card.summary);
        if let Some(note) = self.gateway_refused(kind, phase) {
            let s = summary.get_or_insert_default();
            s.push(' ');
            s.push_str(&note);
        }
        // A rejected stored secret is never sent again by itself: it is marked rejected (the vault
        // refuses to release it until it is updated in Credentials) and the card asks for a password.
        if self.gate.rejected()
            && self.gate.source() == Source::Credential
            && let Some((id, label, _)) = self.login().cloned()
        {
            crate::ssh_tab::mark_rejected(&id);
            self.use_credential = false;
            let note = tr!(
                "The server rejected the saved credential “{label}”: it won't be used again until it is updated. Reconnect and type the new password: the card offers to update the saved one.",
                label = label
            );
            self.offer_update();
            // Guidance stays visible: with the plain line, outside the collapsed details.
            match &mut summary {
                Some(s) => {
                    s.push(' ');
                    s.push_str(&note)
                }
                None => {
                    text.push(' ');
                    text.push_str(&note)
                }
            }
        }
        // Only when the blank password was what the server refused, inside NLA.
        if self.gate.rejected()
            && self.gate.source() == Source::Blank
            && phase == myxterm_rdp::FailPhase::CredSsp
        {
            if myxterm_rdp::wrong_credentials(message) {
                // Instead of "Check the keyboard layout and Caps Lock": nothing was typed. The next
                // attempt starts with the password field, not with the same refused sign-in.
                summary = Some(blank_wrong().into());
                self.blank = false;
            } else {
                let s = summary.get_or_insert_default();
                s.push(' ');
                s.push_str(blank_refused());
            }
        }
        self.details_open = false;
        self.ended_system_first = card.system_client_first;
        self.ended_legacy_offer = card.offer_legacy_graphics;
        self.phase = Phase::Ended {
            text,
            error: true,
            summary,
        }
    }

    /// The answer to the helper. It says whether an empty password was meant ([`Source::Blank`]).
    fn password_answer(&self, nonce: u64, password: Zeroizing<String>) -> Command {
        Command::Password {
            nonce,
            secret: SecretText(password),
            blank: self.gate.source() == Source::Blank,
        }
    }

    /// Hands the password to the helper. A full or closed queue is an error, not a silent 120 s wait.
    fn send_password(&mut self, nonce: u64, password: Zeroizing<String>, cx: &mut Context<Self>) {
        let answer = self.password_answer(nonce, password);
        if !self.hand_over(&answer) {
            self.vault_failed(
                tr!("Couldn't hand the password to the RDP engine.").into(),
                cx,
            );
        }
    }

    /// An answer to the helper's question, now or never.
    fn hand_over(&mut self, answer: &Command) -> bool {
        #[cfg(test)]
        if let Some(to) = &mut self.handed_for_test {
            to.push(match answer {
                Command::GatewayPassword { secret, .. } => format!("gateway: {}", *secret.0),
                Command::Password { secret, .. } => format!("computer: {}", *secret.0),
                c => format!("{c:?}"),
            });
            return true;
        }
        self.client.as_ref().is_some_and(|cl| cl.send(answer))
    }

    /// Ends the attempt: the helper is killed, a pending keychain read dropped, the gate replaced (stale reads lose).
    fn vault_failed(&mut self, text: String, cx: &mut Context<Self>) {
        self.end_attempt();
        self.wipe_gateway_typed(true, cx);
        self.phase = Phase::Ended {
            text,
            error: true,
            summary: None,
        };
        // An edit may be why it failed ("the session changed meanwhile"): Reconnect goes where the session leads now.
        self.settle_edit(cx);
        cx.notify();
    }

    /// Ends the attempt and shows the sign-in card again (fields kept, nothing sent), with `error` on it, and puts
    /// the cursor in the field to type next.
    fn back_to_card(&mut self, error: Option<String>, cx: &mut Context<Self>) {
        self.end_attempt();
        self.phase = Phase::Card;
        self.card_error = error;
        self.focus_field = true;
        self.settle_edit(cx);
        cx.notify();
    }

    fn end_attempt(&mut self) {
        self.ssh.end();
        if let Some(cl) = self.client.take() {
            cl.kill();
        }
        self.forget_picture();
        self.outbox.clear();
        self.vault_task = None;
        self.folders_task = None;
        self.shares.end();
        self.gateway.end();
        self.sequence = None;
        self.gate = PasswordGate::new(self.gate.source());
    }

    /// The next connection draws nothing of this one's picture ([`tiles::forget`]).
    fn forget_picture(&mut self) {
        tiles::forget(&mut self.tiles, &mut self.retired, &mut self.uploaded);
    }

    /// The server took another session's login, or not: with "Always" ticked it becomes this session's own.
    fn settle_always(&mut self, u: &Update, cx: &mut Context<Self>) {
        if !self.pending_assign || matches!(remember_step(u), RememberStep::Wait) {
            return;
        }
        self.pending_assign = false;
        if matches!(remember_step(u), RememberStep::Store)
            && let Some((id, label, _)) = self.login().cloned()
        {
            cx.emit(RdpEvent::AssignCredential {
                session: self.entry.id.clone(),
                made_for: crate::place::of(&self.entry),
                credential: id,
                label,
                gateway: None,
            });
        }
    }

    /// The sign-in outcome for a held password: store it (success) or wipe it (anything else).
    fn settle_remember(&mut self, u: &Update, cx: &mut Context<Self>) {
        if self.pending_remember.is_none() {
            return;
        }
        let Some(p) = settle(&mut self.pending_remember, u, |p| p) else {
            return;
        };
        let (name, host) = (self.entry.name.clone(), self.host.clone());
        let updating = p.update.is_some();
        let still = self.still.clone();
        let own = self.entry.user.clone();
        // The tab may follow an edited session to another computer before the password is stored.
        let made_for = crate::place::of(&self.entry);
        let write = cx.background_executor().spawn(async move {
            // Off the UI thread, serialized with every other credential write (BUG-019).
            let _one_at_a_time = crate::vault_io::write_lock();
            let changed = updating && !still.holds();
            let saved = if changed {
                Err(tr!("the session changed meanwhile").to_owned())
            } else {
                crate::credentials_view::open_store()
            };
            let saved = saved.and_then(|mut store| {
                // The record may name a user this tab didn't know of when it opened.
                if let Some((id, label)) = &p.update {
                    let of = store.details(id).map_err(|e| e.to_string())?.username;
                    if let Some(of) = other_user(&of, &own, &p.username) {
                        return Err(other_user_text(label, &of, &p.username));
                    }
                }
                save_held(&mut store, &name, &host, &p)
            });
            if updating && let Ok((id, _)) = &saved {
                // The new secret may be released again (every session using it).
                crate::ssh_tab::clear_rejected(id);
            }
            (saved, p.username.clone())
        });
        self.save_task = Some(cx.spawn(async move |this, cx| {
            let (saved, username) = write.await;
            let _ = this.update(cx, |v, cx| {
                if updating {
                    v.notice = Some(myxterm_vault::remember::update_notice(
                        &saved,
                        crate::credentials_view::store_name(),
                    ));
                    let id = saved.as_ref().ok().map(|s| &s.0);
                    if id.is_some() && id == v.credential.as_ref().map(|c| &c.0) {
                        // Same credential, now usable again: the next connect releases it.
                        v.use_credential = true;
                        v.update_saved = false;
                    }
                    cx.notify();
                    return;
                }
                let connected = matches!(v.phase, Phase::Connected);
                v.notice = Some(remember_notice(&saved, connected));
                // Never retried by itself: a failure is shown and the password is already wiped.
                if let Ok((id, label)) = saved {
                    if crate::place::of(&v.entry) == made_for {
                        v.credential = Some((id.clone(), label.clone(), Some(username)));
                        v.still = still_of(&v.entry, &v.credential);
                        v.same = None;
                        v.credential_unproven = false;
                        v.credential_new_place = false;
                        v.use_credential = true;
                        v.remember = false;
                    }
                    cx.emit(RdpEvent::AssignCredential {
                        session: v.entry.id.clone(),
                        made_for,
                        credential: id,
                        label,
                        gateway: None,
                    });
                }
                cx.notify();
            });
        }));
    }

    /// Cancel or Back on a certificate's card: the sign-in card, for the computer the session leads to now.
    /// Another session's login isn't offered any more: which computer this is was a question just now, and the tick was
    /// given before the answer. It is offered again, unticked, when the session is opened or edited next.
    fn withdraw_same(&mut self) {
        if self.same.take().is_none() {
            return;
        }
        self.credential = None;
        self.still = Default::default();
        (self.use_credential, self.always, self.pending_assign) = (false, false, false);
        (self.credential_unproven, self.credential_users) = (false, 0);
        self.disarm();
    }

    fn leave_certificate(&mut self, cx: &mut Context<Self>) {
        self.phase = Phase::Card;
        self.settle_edit(cx);
        cx.notify();
    }

    fn cancel(&mut self, cx: &mut Context<Self>) {
        self.pending_remember = None;
        self.end_attempt();
        self.phase = Phase::Card;
        self.wipe_gateway_typed(true, cx);
        self.settle_edit(cx);
        cx.notify();
    }

    /// Strip button and tab menu Reconnect (issue #475): lets go of the desktop and shows the sign-in card at once, so
    /// a password can be pasted there (a locked Windows takes no paste). The remote keeps the session and its programs,
    /// as after Disconnect. Nothing is sent until Connect is pressed; PROD arms there as always.
    ///
    /// On a tab whose connection ended it is the ended card's button: R and Enter there, the tab's menu, "Reconnect this
    /// tab". On the sign-in card it does nothing.
    pub(crate) fn reconnect(&mut self, cx: &mut Context<Self>) {
        if self.has_ended() {
            self.back_to_card(None, cx);
            return;
        }
        if !self.is_live() {
            return;
        }
        self.outbox.clear();
        self.release_keyboard(cx);
        self.pending_remember = None;
        self.captured = false;
        self.prod_paste = None;
        self.forget_clipboard();
        self.saving = None;
        self.back_to_card(None, cx);
    }

    /// Ends the connection (strip button, tab menu Disconnect); the ended card offers Reconnect.
    ///
    /// Disconnect wins over anything still waiting to be typed (BUG-070): the outbox is dropped before anything
    /// else, and the helper is told in a way that can't queue behind a paste (see [`hangup_for`]).
    pub(crate) fn disconnect(&mut self, cx: &mut Context<Self>) {
        let waiting = self.outbox.len();
        self.outbox.clear();
        self.release_keyboard(cx);
        match hangup_for(
            matches!(self.phase, Phase::Connected),
            // Without a helper while the shared folders are opened.
            self.client.is_some() || matches!(self.phase, Phase::Connecting(_)),
            waiting,
        ) {
            Hangup::Nothing => {}
            Hangup::Abandon => {
                // Still connecting (TCP, TLS, CredSSP, capabilities, a handover, or a card waiting for an answer):
                // the helper reads commands only at a few points of the connection sequence, so a Disconnect would
                // be heard after the sign-in finished. Stop now, as the card's Cancel does (RDP_LAND_R1 L-2).
                self.pending_remember = None;
                self.end_attempt();
                self.phase = Phase::Ended {
                    text: tr!(ctx = "remote desktop", "Disconnected.").into(),
                    error: false,
                    summary: None,
                };
                self.wipe_gateway_typed(true, cx);
                self.settle_edit(cx);
                cx.notify();
            }
            Hangup::Kill => {
                // The helper reports its exit as a clean one after this ("Disconnected.").
                if let Some(cl) = &self.client {
                    cl.kill();
                }
            }
            Hangup::Clean => {
                if let Some(cl) = &self.client {
                    cl.disconnect();
                }
            }
        }
        // Nothing queued while letting go of the keyboard stays behind for a later connection.
        self.outbox.clear();
    }

    fn trust(&mut self, cx: &mut Context<Self>) {
        let Phase::Trust(info, whose) = &self.phase else {
            return;
        };
        let (pin, address) = (CertPin(info.sha256), self.cert_address(*whose));
        let (scope, host, port) = self.pin_place(*whose);
        // First-use trust only: an existing pin is never replaced from this card (a changed certificate stays a
        // hard stop, see the changed-certificate card).
        let saved = pins_path()
            .ok_or_else(|| tr!(ctx = "data folder", "no data folder").to_string())
            .and_then(|p| {
                myxterm_tlstrust::pins::PinStore::open(&p)
                    .and_then(|mut s| s.insert_new(&scope, &host, port, pin))
                    .map_err(|e| e.to_string())
            });
        self.phase = Phase::Card;
        self.settle_edit(cx);
        self.withdraw_same();
        match saved {
            Ok(false) => {
                self.card_error = Some(tr!(
                    safety,
                    "A certificate is already trusted for {address}. MyXterm doesn't replace it from here: connect again, and if the certificate changed, follow the changed-certificate card.",
                    address = address
                ));
            }
            Ok(true) => {
                // Connecting again is the user's next, explicit step. No password was read or sent: the typed one
                // is still in its field, a saved credential was not touched.
                self.card_error = Some(
                    tr!(
                        safety,
                        "Certificate trusted for this host and port. Press Connect."
                    )
                    .into(),
                );
            }
            Err(e) => {
                self.card_error = Some(tr!(
                    safety,
                    "Couldn't save the trusted certificate: {e}",
                    e = e
                ))
            }
        }
        cx.notify();
    }

    /// The certificate isn't the trusted one: a stop, and the user's way to trust the new one (CERT_REPLACE.md).
    fn certificate_changed(
        &mut self,
        whose: Whose,
        pinned: [u8; 32],
        presented: Box<CertInfo>,
        cx: &mut Context<Self>,
    ) {
        use crate::cert_replace::{CertReplace, CertReplaceEvent, Changed};
        let (scope, host, port) = self.pin_place(whose);
        let address = self.cert_address(whose);
        let (named, behind) = (
            address.clone(),
            whose == Whose::Computer && self.gw().is_some(),
        );
        let self_made = presented.subject == presented.issuer;
        let trusted = address.clone();
        let what = Changed {
            scope,
            host,
            port,
            file: pins_path(),
            address,
            pinned,
            presented,
            prod: self.prod,
            lead: Box::new(move || {
                if behind {
                    tr!(
                        safety,
                        "The certificate of {address} is not the one you trusted. MyXterm stopped: your password wasn't sent to it.",
                        address = named
                    )
                } else {
                    tr!(
                        safety,
                        "The certificate of {address} is not the one you trusted. MyXterm stopped before sending anything.",
                        address = named
                    )
                }
            }),
            windows: whose == Whose::Computer && self_made,
        };
        let card = cx.new(|cx| CertReplace::new(what, cx));
        let events = cx.subscribe(&card, move |this, card, ev, cx| {
            this.leave_certificate(cx);
            if matches!(ev, CertReplaceEvent::Replaced) {
                this.withdraw_same();
                // As after the first trust: connecting is the user's next, explicit step, and not the second half of
                // the press that replaced it.
                this.card_error = Some(tr!(
                    safety,
                    "The new certificate of {address} is trusted now. Press Connect.",
                    address = trusted.as_str()
                ));
                this.pressed_through = Some(cx.background_executor().now());
            }
            this.focus_from = Some(card.focus_handle(cx));
        });
        self.phase = Phase::Changed {
            card,
            _events: events,
        };
    }

    #[cfg(all(test, target_os = "macos"))]
    pub(crate) fn certificate_changed_for_picture(
        &mut self,
        confirm: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let presented = Box::new(CertInfo {
            subject: "CN=win-app-01.lab.example".into(),
            issuer: "CN=win-app-01.lab.example".into(),
            sans: Vec::new(),
            not_before: Some(1_797_739_860),
            not_after: Some(1_813_551_060),
            sha256: std::array::from_fn(|i| (i as u8).wrapping_mul(37).wrapping_add(9)),
            error: "unknown issuer".into(),
        });
        let pinned = std::array::from_fn(|i| (i as u8).wrapping_mul(91).wrapping_add(200));
        self.certificate_changed(Whose::Computer, pinned, presented, cx);
        if let (true, Phase::Changed { card, .. }) = (confirm, &self.phase) {
            card.clone().update(cx, |c, cx| c.ask(window, cx));
        }
    }

    /// Everything the helper sent since the last wake-up.
    fn pump(&mut self, cx: &mut Context<Self>) {
        if self.ssh_ended(cx) {
            return;
        }
        let Some(cl) = &self.client else { return };
        let mut updates = Vec::new();
        cl.poll(&mut updates);
        self.took(updates, cx);
    }

    fn took(&mut self, updates: Vec<Update>, cx: &mut Context<Self>) {
        for u in updates {
            // The helper is untrusted: an event out of order ends the connection (M5).
            if let (Update::Event(ev), Some(seq)) = (&u, self.sequence.as_mut())
                && let Err(e) = seq.check(ev)
            {
                self.pending_remember = None;
                self.vault_failed(
                    tr!(
                        ctx = "protocol error",
                        "{e}. The connection was closed.",
                        e = e
                    ),
                    cx,
                );
                return;
            }
            if let Update::Event(Event::NeedGatewayPassword { nonce }) = &u {
                self.gateway_password_requested(*nonce, cx);
            }
            if let Some((source, nonce, nla)) = self.gate.on(&u) {
                self.password_requested(source, nonce, nla, cx);
            }
            self.settle_remember(&u, cx);
            if ssh::says_the_end(&u) {
                self.ssh.ending();
            }
            self.settle_always(&u, cx);
            if matches!(u, Update::Event(Event::Connected { nla: true, .. }))
                && self.gate.source() == Source::Credential
                && let Some((id, _, _)) = self.login().cloned()
            {
                // Only NLA says that the password was right.
                self.credential_unproven = false;
                cx.background_executor()
                    .spawn(async move { crate::ssh_tab::credential_accepted(&id) })
                    .detach();
            }
            match u {
                Update::Event(Event::Stage(Stage::Redirecting)) => {
                    // The server hands the session over: nothing typed for the old desktop goes anywhere, the picture
                    // is cleared, and the keyboard is let go until the new desktop is up.
                    self.release_keyboard(cx);
                    self.outbox.clear();
                    if let Some(cl) = &self.client {
                        cl.with_framebuffer(|fb| fb.damage_all());
                    }
                    // The new desktop gets a fresh clipboard channel: nothing the old one announced or was offered
                    // carries over, and a download from it stops (RDP_LAND_R1 C-3). ClipboardReady offers again.
                    self.forget_clipboard();
                    self.phase = Phase::Connecting(Stage::Redirecting);
                }
                Update::Event(Event::Stage(s)) => self.phase = Phase::Connecting(s),
                Update::Event(Event::Redirected { width, height }) => {
                    self.handovers += 1;
                    self.phase = Phase::Connected;
                    self.remote = (width, height);
                    self.start_keep_alive(cx);
                    self.resize_unavailable = false;
                    self.pointer = CursorStyle::Arrow;
                    if !self.on_screen() {
                        self.send(&[Command::Visible(false)]);
                    }
                    self.monitors_at_start(cx);
                    self.schedule_resize(cx);
                }
                Update::Event(Event::Connected { width, height, nla }) => {
                    // An NLA sign-in completed: a later fall to TLS on this host is a downgrade (A-1).
                    if nla
                        && let Some(path) = host_security_path()
                        && let Err(e) = HostSecurity::open(&path)
                            .and_then(|mut h| h.record_nla(&self.record_host(), self.port))
                    {
                        self.notice = Some((
                            tr!("Couldn't record that this host uses NLA: {e}", e = e),
                            true,
                        ));
                    }
                    self.phase = Phase::Connected;
                    self.remote = (width, height);
                    self.nla = nla;
                    self.credential_new_place = false;
                    self.start_keep_alive(cx);
                    self.handovers = 0;
                    self.remember_agreement(cx);
                    if !self.on_screen() {
                        self.send(&[Command::Visible(false)]);
                    }
                    self.monitors_at_start(cx);
                    // The pane may have changed size while signing in.
                    self.schedule_resize(cx);
                }
                Update::Event(Event::DesktopSize { width, height }) => {
                    self.remote = (width, height)
                }
                Update::Event(Event::CertUntrusted(info)) => {
                    self.phase = Phase::Trust(info, Whose::Computer)
                }
                Update::Event(Event::GatewayCertUntrusted(info)) => {
                    self.phase = Phase::Trust(info, Whose::Gateway)
                }
                Update::Event(Event::CertChanged { pinned, presented }) => {
                    self.certificate_changed(Whose::Computer, pinned, presented, cx)
                }
                Update::Event(Event::GatewayCertChanged { pinned, presented }) => {
                    self.certificate_changed(Whose::Gateway, pinned, presented, cx)
                }
                Update::Event(Event::GatewayConsent { nonce, text }) => {
                    self.show_gateway_message(nonce, &text)
                }
                Update::Event(Event::GatewayLimits(l)) => self.gateway_open(l, cx),
                Update::Event(Event::Failed {
                    kind,
                    phase,
                    message,
                }) => self.failed(kind, phase, &message),
                Update::Event(Event::Closed { reason }) => {
                    self.phase = Phase::Ended {
                        text: if reason.is_empty() {
                            tr!(ctx = "remote desktop", "Disconnected.").into()
                        } else {
                            tr!("Disconnected: {reason}.", reason = reason)
                        },
                        error: false,
                        summary: None,
                    }
                }
                Update::Event(Event::OldCipher) => self.old_cipher = true,
                Update::Event(Event::ResizeUnavailable) => self.resize_unavailable = true,
                Update::Event(Event::MonitorsUnavailable) => self.monitors_refused(cx),
                Update::Event(Event::Sound(s)) => self.sound = s,
                Update::Event(Event::Folders(s)) => self.folders_event(s),
                Update::Event(Event::Pointer(shape)) => self.pointer = cursor_for(shape),
                Update::Event(Event::ClipboardReady) => {
                    self.clip_ready = true;
                    if self.captured {
                        self.offer_clipboard(false, cx);
                    }
                }
                Update::Event(Event::NeedText { id }) => self.answer_need_text(id, cx),
                Update::Event(Event::RemoteText(t)) => {
                    self.remote_took_clipboard();
                    self.remote_text(t, cx)
                }
                Update::Event(Event::RemoteFiles { list, files }) => {
                    self.remote_took_clipboard();
                    if self.clip_files {
                        // Right after your own copy gesture in this tab (one list per gesture), small copies come to
                        // your clipboard; otherwise they wait for "Copy to clipboard" / "Save remote files…".
                        let yours = self.captured
                            && self
                                .copy_gesture
                                .take()
                                .is_some_and(|t| t.elapsed() <= COPY_GESTURE_WINDOW);
                        self.remote_files = Some((list, files.clone()));
                        self.staged_ready = None;
                        if yours {
                            self.copy_remote_files(list, &files, false, cx);
                        }
                    }
                }
                Update::Event(Event::RemoteFilesRefused { count }) => {
                    self.notice = Some((
                        tr!(
                            "The remote copied {count} files, more than MyXterm takes at once (4000): nothing was transferred.",
                            count = count
                        ),
                        true,
                    ));
                }
                Update::Event(Event::RemoteChunk { data }) => self.download_step(Some(data), cx),
                Update::Event(Event::ChunkFailed) => self.download_step(None, cx),
                Update::Event(Event::NeedChunk {
                    generation,
                    stream,
                    index,
                    offset,
                    len,
                }) => self.serve_chunk(generation, stream, index, offset, len, cx),
                Update::Event(Event::ServeRefused {
                    generation,
                    index,
                    why,
                }) => self.serve_refused(generation, index, why, cx),
                Update::Event(Event::RemoteTextTooLarge) => {
                    self.notice = Some((
                        tr!("The remote copied more than 1 MB of text: it wasn't transferred.")
                            .into(),
                        true,
                    ));
                }
                Update::Event(_) => {}
                Update::Exited(why) => {
                    if self.is_live() {
                        self.phase = Phase::Ended {
                            text: why.clone().unwrap_or_else(|| {
                                tr!(ctx = "remote desktop", "Disconnected.").into()
                            }),
                            error: why.is_some(),
                            summary: None,
                        };
                    }
                    self.client = None;
                    self.ssh.end();
                    self.forget_picture();
                    self.shares.end();
                    self.captured = false;
                    self.win_grab = None;
                    self.grab_idle = None;
                    self.grab_dozes = false;
                    self.watch_keys(false);
                    self.keyboard = Keyboard::new();
                    self.prod_paste = None;
                    self.forget_clipboard();
                    self.saving = None;
                    // A keychain read still running belongs to this finished attempt: drop it.
                    self.vault_task = None;
                    self.gateway.end();
                    self.sequence = None;
                    self.gate = PasswordGate::new(self.gate.source());
                }
            }
        }
        self.wipe_gateway_typed(false, cx);
        self.settle_edit(cx);
        cx.notify();
    }

    /// Clipboard state that belongs to one remote desktop's clipboard channel (the helper ended, or handed over).
    fn forget_clipboard(&mut self) {
        self.clip_ready = false;
        self.copy_gesture = None;
        self.clip_offered = None;
        self.remote_held = None;
        self.remote_files = None;
        self.offer = None;
        self.staged_ready = None;
        if let Some(mut d) = self.download.take() {
            d.cancel();
        }
    }

    fn pane_resized(&mut self, cx: &mut Context<Self>) {
        self.schedule_resize(cx);
    }

    /// Debounced: overlays and transient layout changes never resize the remote, only a settled pane size.
    fn schedule_resize(&mut self, cx: &mut Context<Self>) {
        let one = !self.monitors.on();
        if !matches!(self.phase, Phase::Connected) || (one && self.resize_unavailable) {
            return;
        }
        self.resize_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(RESIZE_DEBOUNCE).await;
            let _ = this.update(cx, |v, cx| {
                if v.monitors.on() {
                    if matches!(v.phase, Phase::Connected) {
                        v.ask_monitors(cx);
                    }
                    return;
                }
                let want = v.pane_desktop(myxterm_ui_scale::current(cx));
                v.ask_size(want);
            });
        }));
    }

    fn ask_size(&mut self, want: (u16, u16, u16)) {
        if self.requested != want && matches!(self.phase, Phase::Connected) {
            self.requested = want;
            self.send(&[Command::Resize {
                width: want.0,
                height: want.1,
                scale: want.2,
            }]);
        }
    }

    /// The tiles as the remote's picture is now, whichever window asks first.
    fn fresh_picture(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for img in self.retired.drain(..) {
            cx.drop_image(img, Some(&mut *window));
        }
        if matches!(self.phase, Phase::Connected) && self.on_screen() {
            self.upload();
        }
    }

    /// Re-uploads the damaged tiles (all of them after a size change). Called from render, so at most once per
    /// rendered frame however many updates arrived.
    fn upload(&mut self) {
        let exact = if self.monitors.on() {
            self.monitors_exact()
        } else {
            tiles::place(self.bounds.get(), self.remote, self.device.get()).exact
        };
        let Some(cl) = &self.client else { return };
        let tiles = &mut self.tiles;
        let retired = &mut self.retired;
        let uploaded = &mut self.uploaded;
        cl.with_framebuffer(|fb| tiles::upload(fb, tiles, retired, uploaded, exact));
    }

    fn remote_point(&self, pos: gpui::Point<Pixels>, window: &Window) -> Option<(u16, u16)> {
        if self.monitors.on() {
            return self.monitor_point(pos, window);
        }
        if !matches!(self.phase, Phase::Connected) || self.remote.0 == 0 {
            return None;
        }
        Some(tiles::place(self.bounds.get(), self.remote, self.device.get()).to_remote(pos))
    }

    /// Before a mouse or wheel event goes to the remote: it holds exactly the modifiers the event reports, so a
    /// click or wheel turn never carries one nobody holds (BUG-118: Shift a synthesized character pressed) and
    /// Shift+click or Ctrl+drag work. Only while the pane has the keyboard: otherwise the remote holds none.
    fn pointer_modifiers(&mut self, m: &gpui::Modifiers) {
        self.send_win_keys();
        if self.captured && matches!(self.phase, Phase::Connected) {
            let out = self.keyboard.pointer(mods(m));
            self.send(&out);
        }
    }

    fn mouse_down(&mut self, ev: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // Over a card, a click on its background must not take the keyboard from the card's field (owner review
        // 2026-11-30: clicking a sign-in field seemed to do nothing). The desktop itself takes it on any click.
        if matches!(self.phase, Phase::Connected) || !self.focus.contains_focused(window, cx) {
            // Another button than the left one on a card ([`chrome::left_only`]): only to a field that waits for
            // something. On the view itself Enter would connect.
            if !matches!(self.phase, Phase::Connected) && window.default_prevented() {
                self.focus_card_field(window, cx);
            } else {
                window.focus(&self.focus, cx);
            }
        }
        let Some((x, y)) = self.remote_point(ev.position, window) else {
            return;
        };
        // The first click takes the keyboard; it is also delivered (as in every remote desktop client).
        self.capture(window, cx);
        self.last_input = Some(Instant::now());
        // A click can be a context-menu Copy.
        self.copy_gesture = Some(Instant::now());
        if let Some(b) = button_index(ev.button) {
            self.buttons |= 1 << b;
            self.pointer_modifiers(&ev.modifiers);
            self.send(&[
                Command::MouseMove { x, y },
                Command::MouseButton {
                    button: b,
                    down: true,
                },
            ]);
        }
        cx.stop_propagation();
    }

    fn mouse_up(&mut self, ev: &MouseUpEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(b) = button_index(ev.button) else {
            return;
        };
        if self.buttons & (1 << b) == 0 {
            return;
        }
        self.buttons &= !(1 << b);
        self.pointer_modifiers(&ev.modifiers);
        let mut cmds = Vec::with_capacity(2);
        if let Some((x, y)) = self.remote_point(ev.position, window) {
            cmds.push(Command::MouseMove { x, y });
        }
        cmds.push(Command::MouseButton {
            button: b,
            down: false,
        });
        self.send(&cmds);
        cx.stop_propagation();
    }

    fn mouse_move(&mut self, ev: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.worked_here(window, cx);
        let Some((x, y)) = self.remote_point(ev.position, window) else {
            return;
        };
        // A release we never saw (it happened outside the pane): let go on the remote too.
        if self.buttons != 0 && ev.pressed_button.is_none() {
            let held = self.buttons;
            self.buttons = 0;
            for b in 0..5u8 {
                if held & (1 << b) != 0 {
                    self.send(&[Command::MouseButton {
                        button: b,
                        down: false,
                    }]);
                }
            }
        }
        self.pointer_modifiers(&ev.modifiers);
        self.send(&[Command::MouseMove { x, y }]);
    }

    fn scroll(&mut self, ev: &ScrollEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.worked_here(window, cx);
        if self.remote_point(ev.position, window).is_none() {
            return;
        }
        self.pointer_modifiers(&ev.modifiers);
        let out = match ev.delta {
            ScrollDelta::Pixels(p) => self.wheel.scroll(f32::from(p.x), f32::from(p.y), false),
            ScrollDelta::Lines(p) => self.wheel.scroll(p.x, p.y, true),
        };
        self.send(&out);
        cx.stop_propagation();
    }

    /// The connection ended and its card offers Reconnect.
    pub(crate) fn has_ended(&self) -> bool {
        matches!(self.phase, Phase::Ended { .. })
    }

    /// Issue #475: R on the ended card is its Reconnect, and so is Enter unless the host is PROD (no keyboard default
    /// there) or a button has the keyboard (Enter presses that one). The rest of a line typed for the desktop and a key
    /// that is still down don't count ([`KeyGuard`]). It leads to the sign-in card: nothing is sent before Connect.
    fn ended_key(&mut self, ev: &KeyDownEvent, window: &Window, cx: &mut Context<Self>) -> bool {
        let now = Instant::now();
        let key = ev.keystroke.key.as_str();
        let ours = !ev.keystroke.modifiers.modified()
            && (key == "r" || (key == "enter" && !self.prod && self.focus.is_focused(window)));
        let held = crate::held_key::held(ev, cx);
        let admitted = ours && !held && self.ended_guard.admits(now, false);
        self.ended_guard.typed(now);
        if admitted {
            self.back_to_card(None, cx);
        }
        cx.notify();
        ours
    }

    fn key_down(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = ev.keystroke.key.as_str();
        match &self.phase {
            Phase::Ended { .. } => {
                if self.ended_key(ev, window, cx) {
                    cx.stop_propagation();
                }
            }
            Phase::Connected if !self.captured && key == "enter" => {
                self.capture(window, cx);
                self.captured_by = Some(crate::held_key::Again::new(Instant::now()));
                cx.stop_propagation();
            }
            // Enter connects from the fields and checkboxes; a focused button presses itself on Enter (one press:
            // on a PROD host Connect needs two, never one Enter seen twice).
            // An Enter still held from opening the session is no answer to the card.
            Phase::Card if key == "enter" && crate::held_key::held(ev, cx) => cx.stop_propagation(),
            Phase::Card
                if key == "enter"
                    && !matches!(
                        self.focused_card_stop(window, cx),
                        Some(CardStop::Connect | CardStop::SystemClient)
                    ) =>
            {
                self.press_connect(window, cx);
                cx.stop_propagation();
            }
            Phase::Connecting(_) | Phase::Share(_) | Phase::GatewayConsent { .. }
                if key == "escape" =>
            {
                self.cancel(cx);
                cx.stop_propagation();
            }
            _ => {}
        }
    }

    fn key_up(&mut self, ev: &KeyUpEvent, window: &mut Window, _: &mut Context<Self>) {
        self.paste_keys_released();
        self.captured_by = None;
        self.send_win_keys();
        if !self.captured
            || self.marked.is_some()
            || !matches!(self.phase, Phase::Connected)
            || !self.focus.is_focused(window)
        {
            return;
        }
        let out = self
            .keyboard
            .key_up(&ev.keystroke.key, mods(&ev.keystroke.modifiers));
        self.send(&out);
    }

    /// Whether committed text goes to the remote now.
    /// "Type the clipboard" may send keys here now.
    pub(crate) fn can_type(&self) -> bool {
        matches!(self.phase, Phase::Connected)
    }

    /// One character as key presses, whoever has the keyboard. False: not sent.
    pub(crate) fn type_char(&mut self, ch: char) -> bool {
        let ok = self.can_type();
        if ok {
            let out = self.keyboard.typed(ch);
            self.send(&out);
        }
        ok
    }

    fn takes_text(&self) -> bool {
        self.captured && matches!(self.phase, Phase::Connected)
    }

    fn modifiers_changed(
        &mut self,
        ev: &ModifiersChangedEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.worked_here(window, cx);
        self.modifiers_now(&ev.modifiers, window);
    }

    fn modifiers_now(&mut self, m: &gpui::Modifiers, window: &Window) {
        self.paste_keys_released();
        self.send_win_keys();
        if self.captured && matches!(self.phase, Phase::Connected) {
            self.before_keys(window);
            let out = self.keyboard.modifiers_changed(mods(m));
            self.send(&out);
        }
    }
}

fn stage_text(s: Stage) -> &'static str {
    match s {
        Stage::Connecting => tr!(ctx = "connect stage", "Connecting…"),
        Stage::Gateway => tr!("Connecting to the Remote Desktop Gateway…"),
        Stage::Tls => tr!("Checking the server's certificate…"),
        Stage::Authenticating => tr!("Signing in (Network Level Authentication)…"),
        Stage::Negotiating => tr!("Setting up the desktop…"),
        Stage::Redirecting => {
            tr!("The server is handing the session over (same computer, one-time sign-in)…")
        }
    }
}

fn when(ts: Option<i64>) -> String {
    match ts.and_then(|t| jiff::Timestamp::from_second(t).ok()) {
        Some(t) => t.strftime("%Y-%m-%d").to_string(),
        None => "?".into(),
    }
}

impl RdpView {
    /// The box the remote's picture is in, with its input.
    fn desktop(&self, connected: bool, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        div()
            .id("rdp-desktop")
            .flex_1()
            .min_h_0()
            .relative()
            .overflow_hidden()
            .bg(c(if connected { 0x000000 } else { color::TERMINAL }))
            .track_focus(&self.focus)
            .key_context("RemoteDesktop")
            .on_drop(cx.listener(|this, paths: &gpui::ExternalPaths, _, cx| {
                let paths = crate::drag_out::from_elsewhere(paths.paths().to_vec());
                if !paths.is_empty() {
                    this.offer_paths(paths, cx);
                }
            }))
            .capture_key_down(cx.listener(Self::card_key_capture))
            .on_key_down(cx.listener(Self::key_down))
            .on_key_up(cx.listener(Self::key_up))
            // On a checkbox, a button or the pane itself Tab arrives as the workspace's FocusNextControl /
            // FocusPrevControl, which would walk the whole window: the sign-in card keeps its own order.
            .on_action(
                cx.listener(|this, _: &crate::FocusNextControl, window, cx| {
                    this.tab_action(false, window, cx)
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::FocusPrevControl, window, cx| {
                    this.tab_action(true, window, cx)
                }),
            )
            .on_modifiers_changed(cx.listener(Self::modifiers_changed))
            .on_any_mouse_down(cx.listener(Self::mouse_down))
            .capture_any_mouse_up(cx.listener(Self::mouse_up))
            .on_mouse_move(cx.listener(Self::mouse_move))
            .on_scroll(cx.listener(Self::scroll))
            .when(connected, |d| d.cursor(self.pointer))
    }

    /// `flat`: in a full-screen window, which draws the message line itself; every pixel there is the desktop's.
    fn strip(&self, focused: bool, flat: bool, cx: &mut Context<Self>) -> gpui::Div {
        let env = self.entry.environment.as_deref();
        let spec = crate::terminal_view::strip_spec_remote(env);
        let user = self.user.read(cx).text();
        let label = if user.trim().is_empty() {
            self.address()
        } else {
            self.address_as(user.trim())
        };
        // Connected: what the connection did (cross-checked by the Sequence), for the whole life of the tab.
        let (sec_text, sec_col, sec_warn) = match (&self.phase, self.policy) {
            (Phase::Connected, _) if self.nla && self.handovers > 0 => {
                (tr!("NLA · handed over"), color::OK, false)
            }
            // l10n: not-ui protocol name
            (Phase::Connected, _) if self.nla => ("NLA", color::OK, false),
            (Phase::Connected, _) => (tr!(safety, "TLS · no NLA"), color::WARN, true),
            (_, NlaPolicy::Require) => (tr!("NLA required"), color::TEXT_TERTIARY, false),
            (_, NlaPolicy::Prefer) => (tr!("NLA preferred"), color::TEXT_TERTIARY, false),
        };
        let connected = matches!(self.phase, Phase::Connected);
        let kb = if !connected {
            None
        } else if self.captured && self.win_grab.as_ref().is_some_and(|g| g.active()) {
            Some(tr!(
                "keyboard, Windows key and Alt+Tab captured · {chord} releases",
                chord = RELEASE_CHORD
            ))
        } else if self.captured {
            Some(tr!(
                "keyboard captured · {chord} releases",
                chord = RELEASE_CHORD
            ))
        } else {
            Some(tr!("click or press Enter to control").to_string())
        };
        div()
            .flex()
            .flex_col()
            .flex_none()
            .debug_selector(|| "rdp-strip".into())
            .child(
                div()
                    .h(px(if flat { size::IDENTITY_STRIP_FLAT } else { size::IDENTITY_STRIP }))
                    .px_2()
                    .flex()
                    .items_center()
                    .gap_2()
                    .bg(c(if focused { color::RAISED } else { color::APP }))
                    .text_size(px(size::UI_SECONDARY))
                    .text_color(c(color::TEXT_SECONDARY))
                    .when_some(spec.0.clone(), |d, env| {
                        d.child(crate::workspace::env_plate(&env, true))
                    })
                    .child(
                        chrome::who(self.stands_out.is_some(), env, focused)
                            .flex_none()
                            .child(label),
                    )
                    .child(
                        // Gives way with the hint, on one line.
                        div()
                            .flex_shrink(1.0)
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.0))
                            .text_color(c(color::TEXT_TERTIARY))
                            .child("RDP · built-in"),
                    )
                    .child(crate::workspace::plate(sec_text.into(), sec_col, sec_warn))
                    .when(self.old_cipher && connected, |d| {
                        d.child(
                            crate::workspace::plate(
                                tr!("Old cipher").into(),
                                color::TEXT_TERTIARY,
                                false,
                            )
                            .id("rdp-old-cipher")
                            .debug_selector(|| "rdp-old-cipher".into())
                            .tooltip(crate::files_panel::tip(
                                tr!(
                                    "The server has no newer cipher than TLS_ECDHE_RSA_WITH_AES_128_CBC_SHA256, as Windows Server 2012 R2. Its certificate was checked as always. A newer Windows on the server ends this."
                                ),
                                &[],
                            )),
                        )
                    })
                    // Issue #288: a session that keeps its remote awake says so, always (on PROD too, in the
                    // warning colour: it was set on purpose there, and stays visible).
                    .when_some(self.keep_alive_now(), |d, m| {
                        d.child(
                            crate::workspace::plate(
                                tr!("keep-alive · {m} min", m = m),
                                if self.prod { color::WARN } else { color::TEXT_TERTIARY },
                                false,
                            )
                            .id("rdp-keep-alive")
                            .tooltip(crate::files_panel::tip(
                                tr!(
                                    "Every {m} min without input, the remote pointer moves one pixel and back, so the remote session doesn't lock or log off. No keys are sent. Edit the session to turn it off.",
                                    m = m
                                ),
                                &[],
                            )),
                        )
                    })
                    // PROTO-107: a redirect that is on is always shown.
                    .when_some(self.sound_mark(), |d, mark| {
                        let (label, why) = match mark {
                            SoundMark::None(why) => {
                                return d.child(
                                    crate::workspace::plate(
                                        tr!("No sound").into(),
                                        color::TEXT_TERTIARY,
                                        false,
                                    )
                                    .id("rdp-no-sound")
                                    .debug_selector(|| "rdp-no-sound".into())
                                    .tooltip(crate::files_panel::tip(why, &[])),
                                );
                            }
                            SoundMark::On(why) => (tr!("Sound on · Mute"), why),
                            SoundMark::Muted => (
                                tr!("Muted · Unmute"),
                                tr!("Sound from the remote computer is muted in this tab."),
                            ),
                        };
                        d.child(
                            strip_button("rdp-mute", label)
                                .debug_selector(|| "rdp-mute".into())
                                .tooltip(crate::files_panel::tip(why, &[]))
                                .on_click(cx.listener(|this, _, _, cx| this.toggle_mute(cx))),
                        )
                    })
                    .children(self.shares_mark(cx))
                    .children(self.gateway_marks())
                    .children(self.monitors_buttons(cx))
                    .when(self.resize_unavailable && connected, |d| {
                        d.child(
                            div()
                                .text_color(c(color::TEXT_TERTIARY))
                                .child(tr!(
                                    "{w}×{h} scaled",
                                    w = self.remote.0,
                                    h = self.remote.1
                                )),
                        )
                    })
                    .child(div().flex_1())
                    .when_some(kb, |d, t| {
                        // The hint gives way first: the buttons after it stay in the strip.
                        d.child(
                            div()
                                .flex_shrink(1.0)
                                .min_w_0()
                                .truncate()
                                .text_color(c(if self.captured {
                                    color::ACCENT
                                } else {
                                    color::TEXT_TERTIARY
                                }))
                                .child(t),
                        )
                    })
                                        .when(connected && self.clip_files && self.clip_ready, |d| {
                        d.child(
                            strip_button("rdp-send-files", tr!("Send files…"))
                                .tooltip(crate::files_panel::tip(
                                    tr!("Puts files on the remote clipboard; then paste them into a remote folder with Ctrl+V. You can also drop files on the desktop, or copy them in Finder and paste here. They are taken off again when you leave this tab."),
                                    &[],
                                ))
                                .on_click(cx.listener(|this, _, _, cx| this.send_files_dialog(cx))),
                        )
                    })
                    .when_some(self.saving, |d, (done, total)| {
                        let pct = (done * 100).checked_div(total).unwrap_or(100).min(100);
                        let label = if self.dl_clipboard {
                            tr!("Copying {pct} % · Cancel", pct = pct)
                        } else {
                            tr!("Saving {pct} % · Cancel", pct = pct)
                        };
                        d.child(
                            strip_button("rdp-cancel-save", label)
                                .on_click(cx.listener(|this, _, _, cx| this.cancel_download(cx))),
                        )
                    })
                    .when_some(
                        self.staged_ready
                            .as_ref()
                            .filter(|_| connected && self.saving.is_none())
                            .map(|p| p.len()),
                        |d, n| {
                            d.child(
                                strip_button(
                                    "rdp-put-staged",
                                    trn!(
                                        n = n,
                                        one = "Put {n} file on clipboard",
                                        other = "Put {n} files on clipboard"
                                    ),
                                )
                                .on_click(cx.listener(|this, _, _, cx| this.put_staged(cx))),
                            )
                        },
                    )
                    .when(
                        connected
                            && self.saving.is_none()
                            && self.staged_ready.is_none()
                            && self.remote_files.is_some(),
                        |d| {
                            d.child(
                                strip_button("rdp-copy-files", tr!("Copy to clipboard"))
                                    .tooltip(crate::files_panel::tip(
                                        tr!("Copies the remote's files to your clipboard (up to 2 GB), ready to paste in Finder or Explorer."),
                                        &[],
                                    ))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if let Some((list, files)) = this.remote_files.clone() {
                                            this.copy_remote_files(list, &files, true, cx);
                                        }
                                    })),
                            )
                        },
                    )
                    .when_some(
                        self.remote_files
                            .as_ref()
                            .filter(|_| connected && self.saving.is_none())
                            .map(|(_, f)| f.len()),
                        |d, n| {
                            d.child(
                                strip_button(
                                    "rdp-save-files",
                                    trn!(
                                        n = n,
                                        one = "Save {n} remote file…",
                                        other = "Save {n} remote files…"
                                    ),
                                )
                                .tooltip(crate::files_panel::tip(
                                    tr!("The remote copied files. Choose a folder to save them; nothing is downloaded until you do. Existing files are never replaced."),
                                    &[],
                                ))
                                .on_click(cx.listener(|this, _, _, cx| this.save_remote_files(cx))),
                            )
                        },
                    )
                    .when(connected && self.remote_held.is_some(), |d| {
                        d.child(
                            strip_button("rdp-copy-remote", tr!("Copy remote text"))
                                .tooltip(crate::files_panel::tip(
                                    tr!("The remote copied text while you weren't working in this pane, so it wasn't put on your clipboard. Click to copy it."),
                                    &[],
                                ))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(t) = this.remote_held.take() {
                                        this.copy_remote(t.to_string(), cx);
                                        cx.notify();
                                    }
                                })),
                        )
                    })
                    .when(connected, |d| {
                        d.child(
                            strip_button("rdp-cad", "Ctrl+Alt+Del")
                                .tooltip(crate::files_panel::tip(
                                    tr!("Sends Ctrl+Alt+Del to the remote computer. Clicking also releases the keyboard: click the desktop or press Enter to control it again."),
                                    &[],
                                ))
                                .on_click(cx.listener(
                                |this, _, window, cx| {
                                    let out = this.keyboard.ctrl_alt_del();
                                    this.send(&out);
                                    window.focus(&this.focus, cx);
                                },
                            )),
                        )
                        .child(
                            strip_button("rdp-reconnect-live", tr!(ctx = "remote desktop", "Reconnect"))
                                .tooltip(crate::files_panel::tip(
                                    tr!("Leaves the remote desktop and shows the sign-in card, where you can paste a password. Programs on the remote computer keep running."),
                                    &[],
                                ))
                                .on_click(cx.listener(|this, _, _, cx| this.reconnect(cx))),
                        )
                        .child(
                            strip_button("rdp-disconnect", tr!(ctx = "remote desktop", "Disconnect"))
                                .debug_selector(|| "rdp-disconnect".into())
                                .on_click(cx.listener(|this, _, _, cx| this.disconnect(cx))),
                        )
                    }),
            )
            .child(match spec.1 {
                Some(col) => div()
                    .h(px(size::BAND))
                    .flex_none()
                    .bg(c(col))
                    .into_any_element(),
                None => crate::workspace::band(self.entry.environment.as_deref(), false)
                    .unwrap_or_else(|| div().h(px(size::BAND)).into_any_element()),
            })
            .when_some(self.notice.clone().filter(|_| !flat), |d, (text, error)| {
                d.child(self.notice_row(text, error, cx))
            })
    }

    /// The pane's message line, under the strip and outside the remote's pixels (never a dialog, never moves
    /// focus). Announced as an alert (error) or a status.
    fn notice_row(&self, text: String, error: bool, cx: &mut Context<Self>) -> gpui::AnyElement {
        chrome::notice_row(
            "rdp-notice",
            "rdp-notice-dismiss",
            text,
            error,
            cx.listener(|this, _, _, cx| {
                this.notice = None;
                cx.notify();
            }),
        )
    }

    fn card_frame(&self, title: String, body: gpui::Div) -> gpui::Div {
        chrome::card_frame(self.prod, title, body)
    }

    fn note(text: impl Into<gpui::SharedString>, col: u32) -> gpui::Div {
        chrome::note(text, col)
    }

    fn sign_in_card(&self, cx: &mut Context<Self>) -> gpui::Div {
        let mut body = div().flex().flex_col().gap_2();
        {
            body = body.children(self.folder_question(cx));
            body = body.children(self.gateway_fields(cx));
            body = body.child(self.user.clone());
            let refused = self.refused_credential().cloned();
            if let Some((_, _, cred_user)) = &refused {
                // The password was changed on the server: say so plainly, ask for the new one.
                let typed = self.user.read(cx).text();
                let who = cred_user.clone().unwrap_or(typed);
                body = body.child(Self::note(
                    myxterm_vault::remember::refused_text(&who),
                    color::WARN,
                ));
            }
            match self.login().filter(|_| refused.is_none()) {
                Some((_, label, _)) => {
                    let on = self.use_credential;
                    body = body.child(checkbox(
                        "rdp-use-cred",
                        &self.card_focus.use_credential,
                        on,
                        tr!("Use the saved credential “{label}”", label = label),
                        |this, _| {
                            this.use_credential = !this.use_credential;
                            this.disarm();
                        },
                        cx,
                    ));
                    if let Some(same) = &self.same {
                        body = body.child(
                            Self::note(same.says(), color::TEXT_SECONDARY)
                                .debug_selector(|| "rdp-same-login".into()),
                        );
                        if on && same.prod {
                            let text =
                                tr!(safety, "This computer is PROD: Connect asks once more.");
                            body = body.child(Self::note(text, color::WARN));
                        }
                    }
                    if self.credential_new_place {
                        let text = if self.ssh.on() {
                            tr!(
                                safety,
                                "MyXterm hasn't signed in to this computer through this SSH session yet, so the saved password isn't used unless you tick it."
                            )
                        } else if self.gw().is_none() {
                            tr!(
                                safety,
                                "MyXterm knows this computer through an SSH session only and hasn't signed in to it directly yet, so the saved password isn't used unless you tick it."
                            )
                        } else {
                            tr!(
                                safety,
                                "MyXterm hasn't signed in to this computer through this gateway yet, so the saved password isn't used unless you tick it."
                            )
                        };
                        body = body.child(Self::note(text, color::WARN));
                    }
                    if on && self.credential_unproven {
                        let text = crate::credentials_view::unproven_text();
                        body = body.child(Self::note(text, color::WARN));
                    }
                    if on {
                        // Owner review 2026-11-30: a greyed field with no hint read as broken. Say how to type a
                        // password instead, and make the field itself the way there: a click unticks and focuses it.
                        body = body.child(
                            div()
                                .id("rdp-password-saved")
                                .h(px(30.0))
                                .px(px(10.0))
                                .flex()
                                .items_center()
                                .rounded(px(size::R_MD))
                                .border_1()
                                .border_color(c(color::CONTROL_BORDER))
                                .bg(c(color::APP))
                                .cursor_pointer()
                                .text_size(px(size::UI_SECONDARY))
                                .text_color(c(color::TEXT_TERTIARY))
                                .hover(|s| s.border_color(c(color::TEXT_TERTIARY)))
                                .child(saved_password_hint())
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _, window, cx| {
                                        this.use_credential = false;
                                        this.disarm();
                                        let h = this.password.read(cx).focus_handle(cx);
                                        window.focus(&h, cx);
                                        cx.stop_propagation();
                                        cx.notify();
                                    }),
                                ),
                        );
                    } else if !self.signs_in_blank() {
                        body = body.child(self.password.clone());
                    }
                }
                None if self.signs_in_blank() => {}
                None => body = body.child(self.password.clone()),
            }
            if self.offers_blank() {
                body = body.child(checkbox(
                    "rdp-blank",
                    &self.card_focus.blank,
                    self.blank,
                    tr!("This account has no password").to_string(),
                    |this, cx| {
                        this.blank = !this.blank;
                        this.disarm();
                        // What was typed is dropped, not kept behind a field that is no longer shown.
                        this.password.update(cx, |p, cx| p.clear(cx));
                    },
                    cx,
                ));
            }
            if let Some((_, label, _)) = &refused {
                body = body.child(checkbox(
                    "rdp-update-saved",
                    // Shown in Remember's place, so it takes Remember's Tab stop.
                    &self.card_focus.remember,
                    self.update_saved,
                    tr!(
                        "Update the saved password “{label}” in the {store} (after a successful sign-in)",
                        label = label,
                        store = crate::credentials_view::store_name()
                    ),
                    |this, _| this.update_saved = !this.update_saved,
                    cx,
                ));
                if let Some(n) = myxterm_vault::remember::shared_text(self.credential_users) {
                    body = body.child(Self::note(
                        tr!(
                            "It is {n}: all of them sign in with the new password.",
                            n = n
                        ),
                        color::TEXT_SECONDARY,
                    ));
                }
            } else if self.offers_always() {
                body = body.child(checkbox(
                    "rdp-always",
                    // In Remember's place, so it takes Remember's Tab stop.
                    &self.card_focus.remember,
                    self.always,
                    tr!("Always sign in to this session with it (after a successful sign-in)")
                        .to_string(),
                    |this, _| {
                        this.always = !this.always;
                        // The second press is a yes to what the first one named.
                        this.disarm();
                    },
                    cx,
                ));
            } else if self.can_remember() {
                let on = self.remember;
                body = body.child(checkbox(
                    "rdp-remember",
                    &self.card_focus.remember,
                    on,
                    tr!(
                        "Remember this password in the {store} (after a successful sign-in)",
                        store = crate::credentials_view::store_name()
                    ),
                    |this, _| {
                        this.remember = !this.remember;
                        this.remember_answered = true;
                    },
                    cx,
                ));
            }
            let stored = if self.use_credential && self.login().is_some() {
                tr!(
                    "The saved credential's password is released from the keychain for this connection only."
                )
            } else if refused.is_some() && self.update_saved {
                tr!(
                    "It replaces the saved password only if the sign-in succeeds (with NLA), never in the sessions file."
                )
            } else if self.remember && self.can_remember() {
                tr!(
                    "It is stored in the keychain only if the sign-in succeeds, never in the sessions file."
                )
            } else {
                tr!("It is not stored.")
            };
            let same_user = self.gw().is_some_and(|g| g.same_user);
            let how = match self.policy {
                NlaPolicy::Require if self.signs_in_blank() => tr!(
                    "MyXterm signs in with a blank password, inside Network Level Authentication, after the certificate is verified."
                ),
                NlaPolicy::Prefer if self.signs_in_blank() => tr!(
                    "MyXterm signs in with a blank password, inside Network Level Authentication, after the certificate is verified; a server without NLA shows its own sign-in screen."
                ),
                NlaPolicy::Require => {
                    tr!(
                        "The password goes only to this computer, inside Network Level Authentication, after its certificate is verified."
                    )
                }
                NlaPolicy::Prefer => {
                    tr!(
                        "The password goes only to this computer after its certificate is verified, inside Network Level Authentication when the server offers it; a server without NLA gets it only after you agree for this host. Leave it empty to sign in on the server's own screen (servers without NLA)."
                    )
                }
            };
            if self.legacy_once {
                body = body.child(Self::note(
                    tr!("The next connection uses legacy bitmap graphics (this time only)."),
                    color::TEXT_SECONDARY,
                ));
            }
            let how = if same_user {
                // Where it goes is said above, with both places.
                stored.to_string()
            } else if self.signs_in_blank() {
                how.to_string()
            } else {
                format!("{how} {stored}")
            };
            body = body.child(Self::note(how, color::TEXT_TERTIARY));
            if self.prod {
                body = body.child(Self::note(
                    if self.signs_in_blank() {
                        tr!(
                            safety,
                            "PROD: MyXterm signs in to the production host {address} with a blank password.",
                            address = self.address()
                        )
                    } else {
                        tr!(
                            safety,
                            "PROD: the password is sent to the production host {address}.",
                            address = self.address()
                        )
                    },
                    color::PROD_TEXT,
                ));
            }
        }
        if let Some(e) = &self.card_error {
            body = body.child(Self::note(
                e.clone(),
                if self.armed.is_some() {
                    color::PROD_TEXT
                } else {
                    color::WARN
                },
            ));
        }
        body = body.child(
            div()
                .flex()
                .flex_wrap()
                .gap_2()
                .child(
                    crate::workspace::Workspace::button(
                        "rdp-connect",
                        "plug",
                        tr!(button, ctx = "card button", "Connect"),
                        true,
                    )
                    .track_focus(&self.card_focus.connect)
                    .debug_selector(|| "rdp-connect".into())
                    .on_click(cx.listener(|this, _, window, cx| this.press_connect(window, cx))),
                )
                .when(!crate::edition::STORE, |d| {
                    d.child(
                        self.system_client_button(tr!(button, "Open in system client"), false, cx)
                            .track_focus(&self.card_focus.system),
                    )
                }),
        );
        self.card_frame(
            tr!("Remote Desktop · {address}", address = self.address()),
            body,
        )
    }

    /// `label`: on the sign-in card a button of a safety surface, on the card of an ended session an ordinary one.
    fn system_client_button(
        &self,
        label: &'static str,
        primary: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        crate::workspace::Workspace::button("rdp-system", "", label, primary).on_click(cx.listener(
            |this, _, _, cx| cx.emit(RdpEvent::OpenInSystemClient(Box::new(this.entry.clone()))),
        ))
    }

    pub(crate) fn cert_lines(info: &CertInfo) -> gpui::Div {
        let row = |k: &'static str, v: String| {
            let text = match k {
                "SHA-256" => fingerprint_text(&v),
                _ => div().child(v),
            };
            div()
                .flex()
                .gap_2()
                .child(
                    div()
                        .w(px(84.0))
                        .flex_none()
                        .text_color(c(color::TEXT_TERTIARY))
                        .child(k),
                )
                .child(text.flex_1().min_w_0())
        };
        div()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .text_size(px(size::UI_SECONDARY))
            .child(row(
                tr!(ctx = "certificate", "Subject"),
                info.subject.clone(),
            ))
            .child(row(tr!(ctx = "certificate", "Issuer"), info.issuer.clone()))
            .child(row(
                tr!(ctx = "certificate", "Names"),
                if info.sans.is_empty() {
                    tr!("(none)").into()
                } else {
                    info.sans.join(", ")
                },
            ))
            .child(row(
                tr!(ctx = "certificate", "Valid"),
                tr!(
                    "{from} to {to}",
                    from = when(info.not_before),
                    to = when(info.not_after)
                ),
            ))
            .child(row(tr!(ctx = "certificate", "Why"), info.error.clone()))
            .child(row("SHA-256", fingerprint_hex(&info.sha256)).font_family(theme::MONO_FONT))
    }

    fn trust_card(&self, info: &CertInfo, whose: Whose, cx: &mut Context<Self>) -> gpui::Div {
        let address = self.cert_address(whose);
        let behind = whose == Whose::Computer && self.gw().is_some();
        let body = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(Self::note(
                if behind {
                    tr!(
                        safety,
                        "This computer doesn't trust the certificate {address} presented. Your password wasn't sent to it.",
                        address = address
                    )
                } else {
                    tr!(
                        safety,
                        "This computer doesn't trust the certificate {address} presented. Nothing was sent.",
                        address = address
                    )
                },
                color::TEXT_SECONDARY,
            ))
            .child(Self::cert_lines(info))
            .child(Self::note(
                match whose {
                    Whose::Computer => tr!(
                        safety,
                        "If you trust it, your password will be sent to this computer. Compare the fingerprint with the one its administrator sees (Remote Desktop certificate)."
                    ),
                    Whose::Gateway => tr!(
                        safety,
                        "If you trust it, your sign-in goes there, and whoever runs it can try to guess the password from it. A gateway normally has a public certificate, so doubt an unknown one more than a computer's. Compare the fingerprint with the one the gateway's administrator sees."
                    ),
                },
                color::WARN,
            ))
            // No default button: Enter does nothing here (UI_SPEC §5).
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        crate::workspace::Workspace::button(
                            "rdp-trust",
                            "",
                            tr!(safety, "Trust for this host and port"),
                            false,
                        )
                        .debug_selector(|| "rdp-trust".into())
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.trust(cx);
                            // The button is gone. Enter connects from here on.
                            window.focus(&this.focus, cx);
                        })),
                    )
                    .child(
                        crate::workspace::Workspace::button("rdp-trust-cancel", "", tr!(button, ctx = "card button", "Cancel"), false)
                            .on_click(cx.listener(|this, _, _, cx| this.leave_certificate(cx))),
                    ),
            );
        self.card_frame(
            match whose {
                Whose::Computer => tr!(safety, ctx = "card title", "Untrusted certificate"),
                Whose::Gateway => {
                    tr!(
                        safety,
                        ctx = "card title",
                        "Untrusted certificate of the gateway"
                    )
                }
            }
            .into(),
            body,
        )
    }

    /// TLS without NLA, first time for this host or after NLA was seen (RDP_TLS_GFX_R1 A-1/A-2). No default button.
    fn tls_consent_card(
        &self,
        source: Source,
        downgrade: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let has_secret = match source {
            Source::Credential => true,
            Source::Typed => !self.password.read(cx).is_empty(),
            Source::Blank => false,
        };
        let mut body = div().flex().flex_col().gap_2();
        if downgrade {
            body = body
                .child(Self::note(
                    tr!(
                        safety,
                        "{address} signed in with Network Level Authentication (NLA) before, and now asks for a sign-in without it (it selected TLS only). Nothing was sent.",
                        address = self.address()
                    ),
                    color::ERROR,
                ))
                .child(Self::note(
                    tr!(
                        safety,
                        "If nothing was changed on that server on purpose, something on the network may be interfering: cancel. Continue only if you know the server was reconfigured."
                    ),
                    color::WARN,
                ));
        } else {
            body = body
                .child(Self::note(
                    tr!(
                        safety,
                        "{address} signs in without Network Level Authentication (NLA): it selected TLS only (xrdp, for example, works this way). Its certificate was verified. Nothing was sent.",
                        address = self.address()
                    ),
                    color::TEXT_SECONDARY,
                ))
                .when(has_secret, |d| {
                    d.child(Self::note(
                        tr!(
                            safety,
                            "Without NLA the password is protected only by that certificate: whoever holds it receives the password. MyXterm asks once for this host and port."
                        ),
                        color::WARN,
                    ))
                });
        }
        if self.prod {
            body = body.child(Self::note(
                tr!(
                    safety,
                    "PROD: {address} is a production host.",
                    address = self.address()
                ),
                color::PROD_TEXT,
            ));
        }
        let go = if downgrade {
            tr!(safety, "Continue without NLA anyway")
        } else {
            tr!(safety, "Continue without NLA")
        };
        let mut buttons = div().flex().flex_wrap().gap_2();
        if has_secret {
            buttons = buttons
                .child(
                    crate::workspace::Workspace::button(
                        "rdp-tls-send",
                        "",
                        if downgrade {
                            tr!(safety, "Continue anyway: sign in with the password")
                        } else {
                            tr!(safety, "Sign in without NLA with the password")
                        },
                        false,
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.accept_tls(true, cx))),
                )
                .child(
                    crate::workspace::Workspace::button(
                        "rdp-tls-screen",
                        "",
                        tr!(safety, "Use the server's sign-in screen"),
                        false,
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.accept_tls(false, cx))),
                );
        } else {
            buttons = buttons.child(
                crate::workspace::Workspace::button("rdp-tls-screen", "", go, false)
                    .on_click(cx.listener(|this, _, _, cx| this.accept_tls(false, cx))),
            );
        }
        buttons = buttons.child(
            crate::workspace::Workspace::button(
                "rdp-tls-cancel",
                "",
                tr!(button, ctx = "card button", "Cancel"),
                false,
            )
            .on_click(cx.listener(|this, _, _, cx| this.cancel(cx))),
        );
        let title = if downgrade {
            tr!(safety, "This server used NLA before")
        } else {
            tr!(safety, "No Network Level Authentication")
        };
        self.card_frame(title.into(), body.child(buttons))
    }

    fn connecting_card(&self, s: Stage, cx: &mut Context<Self>) -> gpui::Div {
        let body = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(match self.ssh.opening() {
                Some(via) => Self::note(
                    tr!("Opening the SSH connection through “{via}”…", via = via),
                    color::TEXT_SECONDARY,
                ),
                None => Self::note(stage_text(s), color::TEXT_SECONDARY),
            })
            .child(
                crate::workspace::Workspace::button(
                    "rdp-cancel",
                    "",
                    tr!(ctx = "connecting card", "Cancel"),
                    false,
                )
                .on_click(cx.listener(|this, _, _, cx| this.cancel(cx))),
            );
        self.card_frame(
            tr!("Remote Desktop · {address}", address = self.address()),
            body,
        )
    }

    fn ended_card(
        &self,
        text: &str,
        error: bool,
        summary: Option<&str>,
        focused: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let col = if error {
            color::ERROR
        } else {
            color::TEXT_SECONDARY
        };
        let mut body = div().flex().flex_col().gap_2();
        body = match summary {
            None => body.child(Self::note(text.to_string(), col)),
            Some(s) => {
                let open = self.details_open;
                body.child(Self::note(s.to_string(), col))
                    .child(
                        crate::workspace::focusable_flat(div().id("rdp-details"))
                            .px(px(4.0))
                            .mx(px(-4.0))
                            .role(Role::Button)
                            .aria_label(if open {
                                tr!(ctx = "details toggle", "Hide details")
                            } else {
                                tr!(ctx = "details toggle", "Details")
                            })
                            .aria_expanded(open)
                            .flex()
                            .items_center()
                            .gap_1()
                            .w_full()
                            .rounded(px(size::R_SM))
                            .cursor_pointer()
                            .text_size(px(size::UI_SECONDARY))
                            .text_color(c(color::TEXT_SECONDARY))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.details_open = !this.details_open;
                                cx.notify();
                            }))
                            .child(if open {
                                tr!(ctx = "details toggle", "▾ Details")
                            } else {
                                tr!(ctx = "details toggle", "▸ Details")
                            }),
                    )
                    .when(open, |d| {
                        d.child(Self::note(text.to_string(), color::TEXT_TERTIARY))
                    })
            }
        };
        // A server that needs what the tab can't do (the graphics pipeline): the system client is the way forward.
        let system_first = self.ended_system_first;
        let reconnect = crate::workspace::Workspace::button(
            "rdp-reconnect",
            "refresh",
            tr!(ctx = "remote desktop", "Reconnect"),
            !system_first,
        )
        .on_click(cx.listener(|this, _, _, cx| {
            // Back to the card: credentials are asked again (none were kept).
            this.phase = Phase::Card;
            this.card_error = None;
            this.focus_field = true;
            cx.notify();
        }));
        let system = self.system_client_button(
            tr!(ctx = "remote desktop", "Open in system client"),
            system_first,
            cx,
        );
        let legacy = self.ended_legacy_offer.then(|| {
            crate::workspace::Workspace::button(
                "rdp-reconnect-legacy",
                "refresh",
                tr!("Reconnect with legacy graphics"),
                false,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                // An explicit, one-time choice; the session setting stays as it is.
                this.legacy_once = true;
                this.phase = Phase::Card;
                this.card_error = None;
                this.focus_field = true;
                cx.notify();
            }))
        });
        let body = body.child(
            if system_first {
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(system)
                    .child(reconnect)
            } else {
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(reconnect)
                    .child(system)
            }
            .children(legacy),
        );
        // Only while a key would come here.
        let keys = if self.ended_guard.refused() {
            crate::reconnect::keys_paused_text()
        } else {
            tr!(ctx = "remote desktop", "Press R to reconnect.")
        };
        let body = body.when(focused, |d| {
            d.child(Self::note(keys.to_string(), color::TEXT_TERTIARY))
        });
        self.card_frame(
            tr!("Remote Desktop · {address}", address = self.address()),
            body,
        )
    }
}

impl Render for RdpView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.focus_field) {
            self.focus_card_field(window, cx);
        }
        // The card that had the keyboard is gone. Enter connects from here on.
        if (self.focus_from.take()).is_some_and(|card| card.is_focused(window)) {
            window.focus(&self.focus, cx);
        }
        let connected = matches!(self.phase, Phase::Connected);
        let elsewhere = self.monitors.on();
        // The tab may have moved to another window.
        self.home = window.window_handle();
        self.follow_full_screen(window, cx);
        self.fresh_picture(window, cx);
        let focused = self.focus.contains_focused(window, cx);
        if !self.has_ended() {
            self.ended_guard.gone();
        } else if focused && window.is_window_active() {
            self.ended_guard.shown(Instant::now());
        }
        let tiles: Vec<(Rect, Arc<RenderImage>)> = if connected && !elsewhere {
            self.tiles
                .iter()
                .map(|t| (t.rect, t.image.clone()))
                .collect()
        } else {
            Vec::new()
        };
        let remote = self.remote;
        let bounds_cell = self.bounds.clone();
        let device_cell = self.device.clone();
        let weak = cx.weak_entity();
        let input_entity = cx.entity();
        let input_focus = self.focus.clone();
        let (uploaded, me) = (self.uploaded, cx.entity_id());
        let surface = canvas(
            move |bounds, window, cx| {
                let old = bounds_cell.replace(bounds);
                // Another display scale (the window moved to another screen) needs another desktop too (#354).
                let device = window.scale_factor();
                let moved = device_cell.replace(device) != device;
                if connected && !elsewhere && uploaded.outdated(bounds, remote, device) {
                    // Not now: while a frame is being drawn GPUI drops it.
                    cx.defer(move |cx| cx.notify(me));
                }
                if old.size != bounds.size || moved {
                    let weak = weak.clone();
                    cx.defer(move |cx| {
                        let _ = weak.update(cx, |v, cx| v.pane_resized(cx));
                    });
                }
            },
            move |bounds, _, window, cx| {
                // Committed text (typing, IME, dictation) reaches the pane only through the OS text-input system.
                myxterm_ui_scale::handle_input(
                    window,
                    &input_focus,
                    ElementInputHandler::new(bounds, input_entity),
                    cx,
                );
                tiles::paint(bounds, remote, tiles, window);
            },
        )
        .absolute()
        .size_full();

        let overlay = match &self.phase {
            Phase::Connected => elsewhere.then(|| self.on_monitors_card(cx)),
            Phase::Card => {
                self.drawing.set(Some(self.still.holds()));
                self.gateway.draw(true);
                let card = self.sign_in_card(cx);
                self.drawing.set(None);
                self.gateway.draw(false);
                Some(card)
            }
            Phase::Connecting(_) if self.ssh.asks(cx) => {
                (self.ssh.sign_in()).map(|s| div().max_w_full().child(s))
            }
            Phase::Connecting(s) => Some(self.connecting_card(*s, cx)),
            Phase::Share(dial) => Some(self.share_card(dial, cx)),
            Phase::Trust(info, whose) => Some(self.trust_card(info, *whose, cx)),
            Phase::GatewayConsent { message, .. } => Some(self.gateway_message_card(message, cx)),
            Phase::TlsConsent {
                source, downgrade, ..
            } => Some(self.tls_consent_card(*source, *downgrade, cx)),
            Phase::Changed { card, .. } => Some(div().child(card.clone())),
            Phase::Ended {
                text,
                error,
                summary,
            } => Some(self.ended_card(text, *error, summary.as_deref(), focused, cx)),
        };

        div()
            .size_full()
            .flex()
            .flex_col()
            .child(self.strip(focused, false, cx))
            .child(
                self.desktop(connected, cx)
                    .child(surface)
                    .when_some(overlay, |d, card| {
                        d.child(chrome::over_pane(&self.card_scroll, card))
                    }),
            )
    }
}

fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

/// OS text input while the keyboard is captured: committed text goes to the remote as Unicode; pre-edit text is
/// held (not drawn over the remote's pixels) until the input method commits it.
impl EntityInputHandler for RdpView {
    fn text_for_range(
        &mut self,
        range: std::ops::Range<usize>,
        adjusted_range: &mut Option<std::ops::Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let units: Vec<u16> = self
            .marked
            .as_deref()
            .unwrap_or("")
            .encode_utf16()
            .collect();
        let end = range.end.min(units.len());
        let start = range.start.min(end);
        adjusted_range.replace(start..end);
        Some(String::from_utf16_lossy(&units[start..end]))
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let len = self.marked.as_deref().map_or(0, utf16_len);
        Some(UTF16Selection {
            range: len..len,
            reversed: false,
        })
    }

    fn marked_text_range(
        &self,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<std::ops::Range<usize>> {
        self.marked.as_deref().map(|m| 0..utf16_len(m))
    }

    fn unmark_text(&mut self, _: &mut Window, _: &mut Context<Self>) {
        if self.marked.take().is_some() {
            self.keyboard.composition_changed();
        }
    }

    fn replace_text_in_range(
        &mut self,
        _: Option<std::ops::Range<usize>>,
        text: &str,
        window: &mut Window,
        _: &mut Context<Self>,
    ) {
        if self.marked.take().is_some() {
            // The commit's own key (Enter, Space...) went to the input method, not to the pane.
            self.keyboard.composition_changed();
        }
        if !self.takes_text() || !self.focus.is_focused(window) {
            return;
        }
        self.send_win_keys();
        let out = self.keyboard.text(text);
        if !out.is_empty() {
            self.last_input = Some(Instant::now());
        }
        self.send(&out);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<std::ops::Range<usize>>,
        new_text: &str,
        _: Option<std::ops::Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.takes_text() || self.dead_key(window, cx) {
            return;
        }
        self.keyboard.composition_changed();
        self.marked = (!new_text.is_empty()).then(|| new_text.to_string());
    }

    fn bounds_for_range(
        &mut self,
        _: std::ops::Range<usize>,
        element_bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        // The candidate window opens at the desktop's top-left corner (the remote caret is unknown).
        Some(Bounds::new(element_bounds.origin, gsize(px(1.0), px(20.0))))
    }

    fn character_index_for_point(
        &mut self,
        _: gpui::Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }

    fn accepts_text_input(&self, _: &mut Window, _: &mut Context<Self>) -> bool {
        // By key no input method makes the characters.
        self.takes_text() && !self.keys.by_key()
    }
}

#[cfg(test)]
mod pane_size_tests {
    use super::{DEFAULT_SIZE, RdpSharp, desktop_for, pane_pixels};

    /// Issue #354: on a scaled display the remote desktop has the pane's device pixels and is told the OS scale; the
    /// interface size is not part of that scale. Automatic leaves whole scales (Retina) as they were.
    #[test]
    fn a_scaled_display_gets_a_desktop_in_its_own_pixels_and_scale() {
        use RdpSharp::{Always, Auto, Never};
        let d = |w, h, u, device, sharp| desktop_for(w, h, u, device, sharp);
        for sharp in [Auto, Always] {
            assert_eq!(d(1000.0, 600.0, 1.0, 1.25, sharp), (1250, 750, 125));
            assert_eq!(d(1000.0, 600.0, 1.0, 1.0, sharp), (1000, 600, 100));
            // Interface size 150 % on a display at 125 %: 1.875 device px to a layout px.
            assert_eq!(d(800.0, 400.0, 1.5, 1.875, sharp), (1500, 750, 125));
            assert_eq!(d(800.0, 400.0, 1.5, 1.5, sharp), (1200, 600, 100));
            // Before the pane was laid out.
            assert_eq!(d(0.0, 0.0, 1.0, 0.0, sharp), (1280, 800, 100));
        }
        assert_eq!(d(1000.0, 600.0, 1.0, 1.25, Never), (1000, 600, 100));
        assert_eq!(d(1000.0, 600.0, 1.0, 2.0, Always), (2000, 1200, 200));
        assert_eq!(d(1000.0, 600.0, 1.0, 2.0, Auto), (1000, 600, 100));
        // Never above what the protocol takes, and never a width the helper would change.
        assert_eq!(d(5000.0, 2000.0, 1.0, 2.0, Always), (8192, 4000, 200));
        assert_eq!(d(1001.2, 600.0, 1.0, 1.25, Auto), (1250, 750, 125));
    }

    /// Issue #347, design review M3 / required test 3: a pane whose OS size is k px reports k / U layout px; the
    /// remote desktop is then asked for exactly k at every interface size and at the odd factors the review
    /// simulated (0.9, 1.1, 1.75), where a plain `floor` asks for k - 1 for a few percent of the sizes.
    #[test]
    fn the_remote_size_is_the_panes_os_size_at_every_interface_size() {
        let factors = [1.0f32, 1.1, 1.25, 1.5, 1.75, 2.0, 0.9, 1.375];
        for u in factors {
            for k in 101..=8000u32 {
                let layout = f32::from(myxterm_ui_scale::to_layout(gpui::px(k as f32), u));
                let want = myxterm_rdp::proto::valid_size(k as u16, k as u16);
                assert_eq!(pane_pixels(layout, layout, u), want, "{k} at {u}");
            }
        }
        // At 100 %: whole layout px, rounded down, the width even.
        assert_eq!(pane_pixels(1023.9, 700.2, 1.0), (1022, 700));
        assert_eq!(pane_pixels(49.0, 700.0, 1.25), DEFAULT_SIZE);
        // 812.5 layout px at 125 % is 1015.6 OS px: 1015, even 1014.
        assert_eq!(pane_pixels(812.5, 600.0, 1.25), (1014, 750));
    }
}

#[cfg(test)]
mod tests {
    use super::Command;
    use super::{
        RemoteCopy, clipboard_chord, is_paste, keep_alive_due, keep_alive_nudge, remote_copy,
    };
    use myxterm_rdp::input::Mods;
    use std::time::Duration;

    fn m(control: bool, alt: bool, shift: bool, platform: bool) -> Mods {
        Mods {
            control,
            alt,
            shift,
            platform,
        }
    }

    /// Issue #288: the nudge fires only while connected, idle and with no button held.
    #[test]
    fn keep_alive_waits_for_idle_and_never_interrupts_a_drag() {
        assert!(keep_alive_due(true, false, true));
        assert!(
            !keep_alive_due(false, false, true),
            "not before the desktop is up"
        );
        assert!(
            !keep_alive_due(true, true, true),
            "never in the middle of a drag"
        );
        assert!(
            !keep_alive_due(true, false, false),
            "the user's own input keeps it awake"
        );
    }

    /// Issue #288: one pixel aside and back to where the pointer was; the centre when it never moved; inward at the
    /// right edge; pointer moves only.
    #[test]
    fn the_keep_alive_nudge_moves_one_pixel_and_back() {
        let mv = |x, y| Command::MouseMove { x, y };
        assert_eq!(
            format!("{:?}", keep_alive_nudge(Some((100, 50)), (1280, 720))),
            format!("{:?}", [mv(101, 50), mv(100, 50)])
        );
        assert_eq!(
            format!("{:?}", keep_alive_nudge(None, (1280, 720))),
            format!("{:?}", [mv(641, 360), mv(640, 360)])
        );
        assert_eq!(
            format!("{:?}", keep_alive_nudge(Some((1279, 719)), (1280, 720))),
            format!("{:?}", [mv(1278, 719), mv(1279, 719)])
        );
        assert_eq!(
            format!("{:?}", keep_alive_nudge(Some((5000, 5000)), (1280, 720))),
            format!("{:?}", [mv(1278, 719), mv(1279, 719)]),
            "a stale pointer past a resized desktop is clamped"
        );
        assert_eq!(
            format!("{:?}", keep_alive_nudge(None, (0, 0))),
            format!("{:?}", [mv(0, 0), mv(1, 0)]),
            "a zero-sized desktop does not underflow"
        );
    }

    /// BUG-070: a Disconnect while a paste is still waiting to be typed kills the helper instead of queueing a
    /// request behind the paste; without a backlog the helper is asked (and watched by the client).
    #[test]
    fn disconnect_never_waits_behind_input() {
        use super::{Hangup, hangup_for};
        assert_eq!(hangup_for(true, true, 0), Hangup::Clean);
        assert_eq!(hangup_for(true, true, 1), Hangup::Kill);
        assert_eq!(hangup_for(true, true, 60_000), Hangup::Kill);
        // Still connecting: stopped at once, whatever waits.
        assert_eq!(hangup_for(false, true, 0), Hangup::Abandon);
        assert_eq!(hangup_for(false, true, 9), Hangup::Abandon);
        assert_eq!(hangup_for(true, false, 9), Hangup::Nothing);
        assert_eq!(hangup_for(false, false, 0), Hangup::Nothing);
        // The outbox is dropped before the keyboard is let go and before the helper is told.
        let src = include_str!("rdp_view.rs");
        let body = src
            .split("pub(crate) fn disconnect(&mut self, cx: &mut Context<Self>) {")
            .nth(1)
            .and_then(|s| s.split("\n    }\n").next())
            .expect("disconnect()");
        let clear = body
            .find("self.outbox.clear();")
            .expect("clears the outbox");
        assert!(clear < body.find("self.release_keyboard(cx);").unwrap());
        assert!(clear < body.find("cl.disconnect();").unwrap());
    }

    /// BUG-068: a pin file that can't be read, or a damaged line that may have been this host's pin, is an error
    /// for the card, never "nothing pinned"; a missing file is first use.
    #[test]
    fn an_unreadable_pin_file_is_never_no_pin() {
        let pin_in = |file: &std::path::Path, host: &str, port| {
            super::pin_in_scope(file, myxterm_rdp::PIN_SCOPE, host, port)
        };
        let dir = std::env::temp_dir().join(format!("myxterm-rdp-pins-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("cert_pins.txt");
        // First use: no file yet.
        assert_eq!(pin_in(&file, "192.0.2.10", 3389), Ok(None));
        let fp = myxterm_tlstrust::fingerprint_hex(&[7; 32]);
        std::fs::write(&file, format!("rdp 192.0.2.10:3389 {fp}\n")).unwrap();
        assert_eq!(pin_in(&file, "192.0.2.10", 3389), Ok(Some([7; 32])));
        assert_eq!(pin_in(&file, "192.0.2.11", 3389), Ok(None));
        // The host's line lost its last characters (a torn write, a bad edit).
        std::fs::write(
            &file,
            format!("rdp 192.0.2.10:3389 {}\n", &fp[..fp.len() - 3]),
        )
        .unwrap();
        let e = pin_in(&file, "192.0.2.10", 3389).unwrap_err();
        assert!(e.contains("Line 1") && e.contains("192.0.2.10:3389"), "{e}");
        assert!(e.contains("Nothing was sent"), "{e}");
        assert_eq!(pin_in(&file, "192.0.2.11", 3389), Ok(None));
        // Bytes that aren't text: nobody's pin can be told apart, pinned hosts are still held to their pin.
        let mut bytes = format!("rdp 192.0.2.10:3389 {fp}\n").into_bytes();
        bytes.extend_from_slice(b"\xff\xfe\x00garbage\n");
        std::fs::write(&file, bytes).unwrap();
        assert_eq!(pin_in(&file, "192.0.2.10", 3389), Ok(Some([7; 32])));
        assert!(pin_in(&file, "192.0.2.11", 3389).is_err());
        // The file itself can't be read (a folder in its place).
        std::fs::remove_file(&file).unwrap();
        std::fs::create_dir(&file).unwrap();
        let e = pin_in(&file, "192.0.2.10", 3389).unwrap_err();
        assert!(
            e.contains("can't read") && e.contains("nothing was sent"),
            "{e}"
        );
        std::fs::remove_dir_all(&dir).unwrap();
        // connect() asks before the PROD arm, the engine and anything else, and stops on an error.
        let src = include_str!("rdp_view.rs");
        let body = src
            .split("fn connect(&mut self, window: &mut Window, cx: &mut Context<Self>) {")
            .nth(1)
            .expect("connect()");
        let pin = body.find("self.stored_pins()").unwrap();
        assert!(pin < body.find("myxterm_rdp::engine_path()").unwrap());
        assert!(pin < body.find("self.open_folders(").unwrap());
        // The helper is started in one place, which reads the pin again (a question may have stood there).
        let dial = include_str!("rdp_view/folders.rs");
        let dial = &dial[dial.find("    pub(super) fn launch(").unwrap()..];
        let pin = dial.find("self.stored_pins()").unwrap();
        assert!(pin < dial.find("Client::spawn_relayed(").unwrap());
        assert!(pin < dial.find("Client::spawn_beside(").unwrap());
        assert!(pin < dial.find("Client::spawn(").unwrap());
    }

    fn rdp(id: &str, host: &str, port: Option<u16>, user: Option<&str>) -> myxterm_sessions::Entry {
        myxterm_sessions::Entry {
            id: id.into(),
            name: id.into(),
            kind: myxterm_sessions::Kind::Rdp,
            host: host.into(),
            port,
            user: user.map(Into::into),
            ..Default::default()
        }
    }

    /// RC1: two saved sessions on one host with different ports (xrdp on 3390, Windows on 3389). Opening either finds
    /// only its own tab; a tab is never found by host alone, and an edit of the port or user means a new tab.
    #[test]
    fn a_tab_is_found_by_session_and_whole_endpoint_never_by_host() {
        use super::{Endpoint, find_tab};
        let xrdp = rdp("s-xrdp", "lab.example", Some(3390), Some("me"));
        let win = rdp("s-win", "lab.example", None, Some("me"));
        let (ex, ew) = (Endpoint::of(&xrdp), Endpoint::of(&win));
        assert_ne!(ex, ew);
        assert_eq!(ew.port, 3389);
        let tabs = [(Some("s-xrdp"), &ex), (None, &ew)];
        assert_eq!(find_tab(tabs, "s-xrdp", &ex), Some(0));
        // Only the xrdp tab is open: the Windows session opens its own tab, it isn't sent to the xrdp one.
        assert_eq!(find_tab([(Some("s-xrdp"), &ex)], "s-win", &ew), None);
        // The tab without a saved session at the same endpoint isn't the saved one either.
        assert_eq!(find_tab(tabs, "s-win", &ew), None);
        let both = [(Some("s-xrdp"), &ex), (Some("s-win"), &ew)];
        assert_eq!(find_tab(both, "s-win", &ew), Some(1));
        assert_eq!(find_tab(both, "s-xrdp", &ex), Some(0));
        // The same session edited to another port or user: its old tab isn't reused.
        let moved = Endpoint::of(&rdp("s-xrdp", "lab.example", Some(3391), Some("me")));
        assert_eq!(find_tab(both, "s-xrdp", &moved), None);
        let other_user = Endpoint::of(&rdp("s-xrdp", "lab.example", Some(3390), Some("admin")));
        assert_eq!(find_tab(both, "s-xrdp", &other_user), None);
        // Host case, IPv6 brackets, spaces and user case don't make a different endpoint.
        assert_eq!(
            Endpoint::of(&rdp("a", " LAB.example ", Some(3390), Some("ME"))),
            ex
        );
        assert_eq!(
            Endpoint::of(&rdp("a", "[fd00::1]", None, None)),
            Endpoint::of(&rdp("a", "fd00::1", Some(3389), Some(" ")))
        );
        // Tab titles name the port only while another tab is on the same host at another port.
        assert_eq!(super::tab_title("Lab xrdp", &ex, [&ew]), "Lab xrdp :3390");
        assert_eq!(
            super::tab_title("Lab Windows", &ew, [&ex]),
            "Lab Windows :3389"
        );
        assert_eq!(super::tab_title("Lab xrdp", &ex, []), "Lab xrdp");
        let elsewhere = Endpoint::of(&rdp("b", "other.example", Some(3391), None));
        assert_eq!(super::tab_title("Lab xrdp", &ex, [&elsewhere]), "Lab xrdp");
        // An unsaved session (no id) never matches a tab.
        assert_eq!(find_tab([(Some(""), &ex)], "", &ex), None);
    }

    #[test]
    fn remote_text_reaches_the_clipboard_only_right_after_input_in_the_pane() {
        let recent = Some(Duration::from_millis(500));
        assert_eq!(remote_copy(true, recent), RemoteCopy::Write);
        assert_eq!(
            remote_copy(false, recent),
            RemoteCopy::Hold,
            "pane not focused"
        );
        assert_eq!(remote_copy(true, None), RemoteCopy::Hold, "no input yet");
        assert_eq!(
            remote_copy(true, Some(Duration::from_secs(10))),
            RemoteCopy::Hold,
            "a remote copying on its own"
        );
    }

    #[test]
    fn cmd_c_x_v_go_as_ctrl_on_macos_only() {
        let cmd = m(false, false, false, true);
        assert_eq!(
            clipboard_chord("v", cmd, true),
            m(true, false, false, false)
        );
        assert_eq!(
            clipboard_chord("c", cmd, true),
            m(true, false, false, false)
        );
        assert_eq!(
            clipboard_chord("x", m(false, false, true, true), true),
            m(true, false, true, false)
        );
        assert_eq!(
            clipboard_chord("v", cmd, false),
            cmd,
            "elsewhere Super+V stays"
        );
        assert_eq!(
            clipboard_chord("r", cmd, true),
            cmd,
            "other chords unchanged"
        );
        assert_eq!(
            clipboard_chord("v", m(false, true, false, true), true),
            m(false, true, false, true)
        );
    }

    #[test]
    fn copy_gestures_are_ctrl_c_x_and_ctrl_insert_only() {
        use super::is_copy;
        assert!(is_copy("c", m(true, false, false, false)));
        assert!(is_copy("x", m(true, false, false, false)));
        assert!(is_copy("insert", m(true, false, false, false)));
        assert!(!is_copy("c", m(false, false, false, false)), "typing c");
        assert!(!is_copy("v", m(true, false, false, false)), "paste");
        assert!(
            !is_copy("c", m(true, true, false, false)),
            "AltGr+C is a character"
        );
        assert!(
            !is_copy("c", m(false, false, false, true)),
            "Super+C (not mapped)"
        );
    }

    #[test]
    fn paste_is_ctrl_v_or_shift_insert() {
        assert!(is_paste("v", m(true, false, false, false)));
        assert!(
            is_paste("v", m(true, false, true, false)),
            "Ctrl+Shift+V (terminals)"
        );
        assert!(is_paste("insert", m(false, false, true, false)));
        assert!(!is_paste("v", m(false, false, false, false)));
        assert!(
            !is_paste("v", m(true, true, false, false)),
            "AltGr+V is a character"
        );
        assert!(
            !is_paste("v", m(false, false, false, true)),
            "Super+V is the remote's clipboard history"
        );
    }

    use super::*;

    /// BUG-055: the remembered credential's label doesn't repeat "RDP".
    #[test]
    fn credential_label_does_not_double_rdp() {
        assert_eq!(credential_label("RDP 203.0.113.5"), "RDP 203.0.113.5");
        assert_eq!(credential_label("rdp-jump"), "rdp-jump");
        assert_eq!(credential_label("RDP"), "RDP");
        assert_eq!(credential_label("win-jump"), "RDP win-jump");
        assert_eq!(credential_label("rdpgw01"), "RDP rdpgw01");
        assert_eq!(credential_label("  db host "), "RDP db host");
    }

    /// BUG-054: an NLA server with nothing typed brings back the sign-in card (with its fields) instead of an ended
    /// card without them, and the field to type next gets the cursor; Reconnect focuses it too.
    #[test]
    fn nla_without_a_password_keeps_the_sign_in_fields() {
        let src = include_str!("rdp_view.rs");
        let req = &src[src.find("fn password_requested(").unwrap()..];
        let req = &req[..req.find("\n    }\n").unwrap()];
        assert!(req.contains("_ => nla_needs_credentials(),"));
        assert!(req.contains("return self.back_to_card(Some(why.into()), cx);"));
        assert!(!req.contains("vault_failed"));
        let back = &src[src.find("fn back_to_card(").unwrap()..];
        let back = &back[..back.find("\n    }\n").unwrap()];
        assert!(back.contains("self.phase = Phase::Card;"));
        assert!(back.contains("self.focus_field = true;"));
        let render = &src[src.find("fn render(&mut self, window").unwrap()..];
        let render = &render[..render.find("\n    }\n").unwrap()];
        assert!(render.contains("if std::mem::take(&mut self.focus_field) {"));
        let ended = &src[src.find("\"rdp-reconnect\",").unwrap()..];
        let ended = &ended[..ended.find("let body = body.child(").unwrap()];
        assert_eq!(
            ended.matches("this.focus_field = true;").count(),
            2,
            "both Reconnect buttons"
        );
        assert!(nla_needs_credentials().contains("Nothing was sent."));
    }

    /// BUG-053, BUG-082: Tab and Shift+Tab walk every control of the sign-in card in screen order and wrap inside
    /// it; with the saved credential ticked there is no password field, and a tunnelled session has no Connect.
    #[test]
    fn tab_walks_the_sign_in_card_in_screen_order() {
        use CardStop::{Blank, Connect, Password, Remember, SystemClient, UseCredential, User};
        // The App Store edition opens no other client; the walk is the same without that last stop.
        let card_stops = |s: CardShape| {
            let mut v = card_stops(s);
            assert_eq!(v.contains(&SystemClient), !crate::edition::STORE);
            if crate::edition::STORE {
                v.push(SystemClient);
            }
            v
        };
        let plain = CardShape {
            folder: false,
            gateway: None,
            credential: false,
            password: true,
            blank: true,
            remember: true,
            connect: true,
        };
        let stops = card_stops(plain);
        assert_eq!(
            stops,
            [User, Password, Blank, Remember, Connect, SystemClient]
        );
        assert_eq!(card_tab(&stops, Some(User), false), Some(Password));
        assert_eq!(card_tab(&stops, Some(Password), false), Some(Blank));
        assert_eq!(card_tab(&stops, Some(Blank), false), Some(Remember));
        assert_eq!(card_tab(&stops, Some(Remember), false), Some(Connect));
        assert_eq!(card_tab(&stops, Some(Connect), false), Some(SystemClient));
        assert_eq!(card_tab(&stops, Some(SystemClient), false), Some(User));
        assert_eq!(card_tab(&stops, Some(User), true), Some(SystemClient));
        assert_eq!(card_tab(&stops, Some(Password), true), Some(User));
        // From the pane itself: Tab starts at the top, Shift+Tab at the bottom.
        assert_eq!(card_tab(&stops, None, false), Some(User));
        assert_eq!(card_tab(&stops, None, true), Some(SystemClient));
        let saved = card_stops(CardShape {
            folder: false,
            gateway: None,
            credential: true,
            password: false,
            blank: false,
            remember: false,
            connect: true,
        });
        assert_eq!(saved, [User, UseCredential, Connect, SystemClient]);
        let typed = card_stops(CardShape {
            folder: false,
            gateway: None,
            credential: true,
            password: true,
            blank: true,
            remember: true,
            connect: true,
        });
        assert_eq!(
            typed,
            [
                User,
                UseCredential,
                Password,
                Blank,
                Remember,
                Connect,
                SystemClient
            ]
        );
        let tunnelled = card_stops(CardShape {
            folder: false,
            gateway: None,
            credential: false,
            password: true,
            blank: false,
            remember: false,
            connect: false,
        });
        assert_eq!(tunnelled, [User, Password, SystemClient]);
        let g = |control, alt, platform| gpui::Modifiers {
            control,
            alt,
            platform,
            shift: true,
            ..Default::default()
        };
        assert!(plain_tab(&g(false, false, false)));
        assert!(!plain_tab(&g(true, false, false)));
        assert!(!plain_tab(&g(false, true, false)));
        assert!(!plain_tab(&g(false, false, true)));
    }

    /// Owner review 2026-11-30: with the saved credential ticked, the password's place says how to type one, and a
    /// click there unticks and focuses the field; a click on a card never takes the keyboard from its field.
    /// QA B27 (BUG-118): every mouse and wheel event brings the remote's modifiers to the event's own before it is
    /// sent, and a capture starts from what is held, so no click or wheel turn carries a modifier nobody holds.
    #[test]
    fn pointer_events_sync_the_remote_modifiers_first() {
        let src = include_str!("rdp_view.rs");
        let body = |name: &str| {
            let f = &src[src.find(&format!("fn {name}(")).unwrap()..];
            f[..f.find("\n    }\n").unwrap()].to_string()
        };
        for name in ["mouse_down", "mouse_up", "mouse_move", "scroll"] {
            let f = body(name);
            let sync = f
                .find("self.pointer_modifiers(&ev.modifiers);")
                .unwrap_or_else(|| panic!("{name} syncs modifiers"));
            let last_send = f.rfind("self.send(").unwrap();
            assert!(sync < last_send, "{name}: modifiers before the event");
        }
        let capture = body("capture");
        assert!(capture.contains("self.keyboard.modifiers_changed(mods(&window.modifiers()))"));
        let pointer = body("pointer_modifiers");
        assert!(pointer.contains("self.captured"));
    }

    #[test]
    fn saved_credential_explains_the_password_field_and_cards_keep_field_focus() {
        let src = include_str!("rdp_view.rs");
        let card = &src[src.find("fn sign_in_card(").unwrap()..];
        let card = &card[..card.find("\n    fn ").unwrap()];
        assert!(card.contains("saved_password_hint()"));
        assert!(card.contains("this.use_credential = false;"));
        assert!(saved_password_hint().contains("type a password"));
        let down = &src[src.find("fn mouse_down(").unwrap()..];
        let down = &down[..down.find("\n    }\n").unwrap()];
        assert!(down.contains(
            "matches!(self.phase, Phase::Connected) || !self.focus.contains_focused(window, cx)"
        ));
    }

    #[test]
    fn remember_reports_success_and_failure_in_the_pane() {
        let ok: Result<(String, String), String> = Ok(("id-1".into(), "RDP win-lab".into()));
        assert_eq!(
            remember_notice(&ok, true),
            (
                "Saved as credential \u{201c}RDP win-lab\u{201d}".to_string(),
                false
            )
        );
        // The owner's case: macOS "Keychain Not Found" (a redirected HOME). Visible, an error, still connected.
        let err: Result<(String, String), String> =
            Err("The specified keychain could not be found.".into());
        let (text, error) = remember_notice(&err, true);
        assert!(error);
        assert_eq!(
            text,
            "Couldn't save the password: The specified keychain could not be found; you're connected anyway"
        );
        // Already disconnected when the write failed: no claim about being connected.
        let (text, _) = remember_notice(&err, false);
        assert!(!text.contains("connected anyway"), "{text}");
        let (text, _) = remember_notice(&Err("  ".into()), true);
        assert!(text.contains("unknown error"), "{text}");
    }

    #[test]
    fn a_failed_remember_write_is_never_retried() {
        // The held password is consumed by the one write: nothing is left to retry with.
        let mut pending = held("hunter2");
        let connected = Update::Event(Event::Connected {
            nla: true,
            width: 1024,
            height: 768,
        });
        let mut writes = 0;
        let first = settle(&mut pending, &connected, |p| {
            writes += 1;
            p
        });
        assert!(first.is_some());
        assert!(pending.is_none());
        assert!(settle(&mut pending, &connected, |_| writes += 1).is_none());
        assert_eq!(writes, 1);
    }

    #[test]
    fn domains_split_only_on_backslash() {
        assert_eq!(split_domain("LAB\\alice"), ("LAB".into(), "alice".into()));
        assert_eq!(
            split_domain("alice@lab.example"),
            (String::new(), "alice@lab.example".into())
        );
        assert_eq!(split_domain("alice"), (String::new(), "alice".into()));
        assert_eq!(split_domain("\\alice"), (String::new(), "\\alice".into()));
    }

    #[test]
    fn release_chord_is_never_ctrl_alt() {
        let mut k = Keystroke::parse(if cfg!(target_os = "macos") {
            "cmd-;"
        } else {
            "ctrl-shift-space"
        })
        .unwrap();
        assert!(is_release_chord(&k));
        k.modifiers.alt = true;
        assert!(!is_release_chord(&k));
        assert!(!is_release_chord(
            &Keystroke::parse("ctrl-alt-space").unwrap()
        ));
    }

    fn held(pw: &str) -> Option<PendingRemember> {
        Some(PendingRemember {
            username: "LAB\\alice".into(),
            password: Zeroizing::new(pw.into()),
            update: None,
            gateway: None,
        })
    }

    /// "Update the saved password": after the NLA sign-in the refused credential gets the new secret in place: same
    /// id, no second credential, the sessions file untouched. A failed sign-in never reaches the store.
    #[test]
    fn an_update_replaces_the_refused_credential_in_place() {
        let dir = tmp("update");
        let secrets = std::sync::Arc::new(myxterm_vault::MemoryStore::new());
        let mut vault =
            myxterm_vault::CredentialStore::load(dir.join("credentials.toml"), secrets.clone())
                .unwrap();
        let (id, label) = save_rdp_credential(
            &mut vault,
            "win-lab",
            "win01.lab.example",
            "LAB\\alice",
            "old-pw",
        )
        .unwrap();
        vault.mark_rejected(&id);
        let p = PendingRemember {
            username: "LAB\\alice".into(),
            password: Zeroizing::new("new-pw-9".into()),
            update: Some((id.clone(), label.clone())),
            gateway: None,
        };
        // Failure outcomes wipe it before any store is touched.
        let mut pending = Some(p);
        let failed = Update::Event(Event::Failed {
            kind: myxterm_rdp::FailKind::Authentication,
            phase: myxterm_rdp::FailPhase::CredSsp,
            message: "logon failure".into(),
        });
        assert!(settle(&mut pending, &failed, |_| ()).is_none());
        assert!(pending.is_none());
        assert_eq!(vault.list().len(), 1);
        // Success: same id, new secret, rejected mark gone, still one credential.
        let p = PendingRemember {
            username: "LAB\\alice".into(),
            password: Zeroizing::new("new-pw-9".into()),
            update: Some((id.clone(), label.clone())),
            gateway: None,
        };
        let (same, l) = save_held(&mut vault, "win-lab", "win01.lab.example", &p).unwrap();
        assert_eq!((same.as_str(), l.as_str()), (id.as_str(), "RDP win-lab"));
        assert_eq!(vault.list().len(), 1, "no duplicate credential");
        assert!(!vault.is_rejected(&id));
        let rel = vault.release_for_host(&id, "win01.lab.example").unwrap();
        assert_eq!(rel.secret.expose(), b"new-pw-9");
        // A credential that is gone is an error, never a new one.
        let gone = PendingRemember {
            username: String::new(),
            password: Zeroizing::new("x".into()),
            update: Some(("c-gone".into(), "x".into())),
            gateway: None,
        };
        assert!(save_held(&mut vault, "win-lab", "win01.lab.example", &gone).is_err());
        assert_eq!(vault.list().len(), 1);
    }

    fn tmp(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!(
            "myxterm-rdp-remember-{}-{name}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn a_remembered_password_is_stored_only_after_a_successful_nla_sign_in() {
        use myxterm_tlstrust::CertInfo;
        let cert = CertInfo {
            subject: String::new(),
            issuer: String::new(),
            sans: vec![],
            not_before: None,
            not_after: None,
            sha256: [0; 32],
            error: String::new(),
        };
        let failures: Vec<Vec<Update>> = vec![
            vec![
                Update::Event(Event::Stage(Stage::Tls)),
                Update::Event(Event::CertUntrusted(Box::new(cert.clone()))),
            ],
            vec![Update::Event(Event::CertChanged {
                pinned: [1; 32],
                presented: Box::new(cert),
            })],
            vec![
                Update::Event(Event::Stage(Stage::Authenticating)),
                Update::Event(Event::Failed {
                    kind: myxterm_rdp::FailKind::Authentication,
                    phase: myxterm_rdp::FailPhase::CredSsp,
                    message: "logon failure".into(),
                }),
                // A late success must not store a password that was already wiped.
                Update::Event(Event::Connected {
                    width: 800,
                    height: 600,
                    nla: true,
                }),
            ],
            vec![Update::Exited(Some("crashed".into()))],
            vec![Update::Event(Event::Closed {
                reason: "bye".into(),
            })],
            // TLS-only: no NLA, so the server never verified the password.
            vec![Update::Event(Event::Connected {
                width: 800,
                height: 600,
                nla: false,
            })],
        ];
        for seq in failures {
            let mut pending = held("s3cret");
            let mut saves = 0;
            for u in &seq {
                settle(&mut pending, u, |_| saves += 1);
            }
            assert_eq!(saves, 0, "{seq:?}");
            assert!(
                pending.is_none(),
                "the held password is wiped once the outcome is known"
            );
        }
        // Success: saved exactly once, with the typed user and password; later updates do nothing.
        let mut pending = held("s3cret");
        let mut got = Vec::new();
        for u in [
            Update::Event(Event::Stage(Stage::Authenticating)),
            Update::Event(Event::Connected {
                width: 1024,
                height: 768,
                nla: true,
            }),
            Update::Event(Event::Closed {
                reason: String::new(),
            }),
        ] {
            if let Some(p) = settle(&mut pending, &u, |p| {
                (p.username.clone(), p.password.to_string())
            }) {
                got.push(p);
            }
        }
        assert_eq!(got, vec![("LAB\\alice".to_string(), "s3cret".to_string())]);
        assert!(pending.is_none());
    }
    #[test]
    fn one_account_has_several_names_and_another_users_login_isnt_used() {
        for (a, b) in [
            ("ann", "CORP\\Ann"),
            ("CORP\\ann", "ann@corp.example"),
            ("ann@corp.example", "ANN"),
        ] {
            assert!(same_user(a, b) && same_user(b, a), "{a} {b}");
        }
        for (a, b) in [("ann", "bob"), ("CORP\\ann", "LAB\\ann")] {
            assert!(!same_user(a, b), "{a} {b}");
        }
        let some = |s: &str| Some(s.to_string());
        assert_eq!(other_user(&some("ann"), &None, "bob"), some("ann"));
        assert_eq!(other_user(&None, &some("ann"), "bob"), some("ann"));
        assert_eq!(other_user(&None, &None, "bob"), None);
        // The session names a user and was saved with this login: one account, however it is written.
        assert_eq!(other_user(&some("a.smith"), &some("ann"), "Ann"), None);
    }

    #[test]
    fn a_remembered_password_goes_to_the_keychain_and_never_into_the_sessions_file() {
        let dir = tmp("vault");
        let secrets = std::sync::Arc::new(myxterm_vault::MemoryStore::new());
        let mut vault =
            myxterm_vault::CredentialStore::load(dir.join("credentials.toml"), secrets.clone())
                .unwrap();
        let mut sessions = myxterm_sessions::Store::load(dir.join("sessions.toml")).unwrap();
        let mut e = Entry {
            name: "win-lab".into(),
            host: "win01.lab.example".into(),
            kind: myxterm_sessions::Kind::Rdp,
            ..Entry::default()
        };
        e.desktop.embed = Some(true);
        let session = sessions.add(e).unwrap();

        let password = "Tr1cky-Pa55w0rd!";
        let (id, label) = save_rdp_credential(
            &mut vault,
            "win-lab",
            "win01.lab.example",
            "LAB\\alice",
            password,
        )
        .unwrap();
        assert_eq!(label, "RDP win-lab");
        use crate::workspace::assign_credential;
        // An account that had no password got one: the old tick goes with it (issue #471).
        let mut e = sessions.get(&session).cloned().unwrap();
        e.desktop.blank_password = true;
        sessions.update(e).unwrap();
        let made_for = crate::place::of(sessions.get(&session).unwrap());
        assign_credential(&mut sessions, &session, &made_for, &id).unwrap();
        let e = sessions.get(&session).unwrap();
        assert!(!e.desktop.blank_password && e.credential.is_some());

        let text = std::fs::read_to_string(dir.join("sessions.toml")).unwrap();
        assert!(!text.contains(password), "{text}");
        assert!(text.contains(&format!("credential = \"{id}\"")), "{text}");
        let index = std::fs::read_to_string(dir.join("credentials.toml")).unwrap();
        assert!(
            !index.contains(password),
            "the credential index holds no secret: {index}"
        );
        // The secret is in the (keychain) store, released only for the session's host.
        let rel = vault.release_for_host(&id, "win01.lab.example").unwrap();
        assert_eq!(rel.secret.expose(), password.as_bytes());
        assert_eq!(rel.username.as_deref(), Some("LAB\\alice"));
        assert!(vault.release_for_host(&id, "other.example").is_err());
        // The next connect finds it through the session.
        let reloaded = myxterm_sessions::Store::load(dir.join("sessions.toml")).unwrap();
        assert_eq!(
            reloaded.get(&session).and_then(|e| e.credential.clone()),
            Some(id)
        );
        // Assigning to a session that's gone is an error, not a new entry.
        assert!(assign_credential(&mut sessions, "s-missing", &made_for, "c").is_err());
        // Nor to a session that was changed to another machine behind the same address meanwhile.
        let mut e = sessions.get(&session).unwrap().clone();
        e.port = Some(3390);
        e.credential = None;
        sessions.update(e).unwrap();
        assert!(assign_credential(&mut sessions, &session, &made_for, "c").is_err());
        assert_eq!(sessions.get(&session).unwrap().credential, None);
    }

    #[test]
    fn no_password_or_keychain_read_before_the_certificate_decision() {
        use myxterm_tlstrust::CertInfo;
        let cert = || CertInfo {
            subject: String::new(),
            issuer: String::new(),
            sans: vec![],
            not_before: None,
            not_after: None,
            sha256: [0; 32],
            error: String::new(),
        };
        // Everything the helper can say before (or instead of) a verified certificate: nothing reads a secret.
        let before = [
            Update::Event(Event::Stage(Stage::Connecting)),
            Update::Event(Event::Stage(Stage::Tls)),
            Update::Event(Event::CertUntrusted(Box::new(cert()))),
            Update::Event(Event::CertChanged {
                pinned: [1; 32],
                presented: Box::new(cert()),
            }),
            Update::Event(Event::Failed {
                kind: myxterm_rdp::FailKind::NlaNotOffered,
                phase: myxterm_rdp::FailPhase::X224,
                message: String::new(),
            }),
            Update::Exited(None),
        ];
        for source in [Source::Typed, Source::Credential, Source::Blank] {
            let mut gate = PasswordGate::new(source);
            for u in &before {
                assert_eq!(gate.on(u), None, "{u:?}");
            }
            // Only the helper's request after the certificate is verified releases it, once.
            let mut gate = PasswordGate::new(source);
            assert_eq!(gate.on(&Update::Event(Event::Stage(Stage::Tls))), None);
            for nla in [true, false] {
                let mut gate = PasswordGate::new(source);
                assert_eq!(
                    gate.on(&Update::Event(Event::NeedPassword { nonce: 9, nla })),
                    Some((source, 9, nla))
                );
                assert_eq!(
                    gate.on(&Update::Event(Event::NeedPassword { nonce: 9, nla })),
                    None,
                    "once per connection"
                );
            }
        }
    }

    #[test]
    fn a_rejected_credential_is_never_retried_automatically() {
        let mut gate = PasswordGate::new(Source::Credential);
        assert_eq!(
            gate.on(&Update::Event(Event::NeedPassword {
                nonce: 1,
                nla: true
            })),
            Some((Source::Credential, 1, true))
        );
        assert_eq!(
            gate.on(&Update::Event(Event::Failed {
                kind: myxterm_rdp::FailKind::Authentication,
                phase: myxterm_rdp::FailPhase::CredSsp,
                message: "logon failure".into(),
            })),
            None
        );
        assert!(gate.rejected());
        // A helper that asks again on the same connection gets nothing: no second keychain read, no resend.
        assert_eq!(
            gate.on(&Update::Event(Event::NeedPassword {
                nonce: 2,
                nla: true
            })),
            None
        );
        // A keychain read still running for it is no longer current: it is dropped, not sent.
        assert!(!gate.is_current(gate.generation(), 1));
        // A rejection before anything was sent also blocks a later request.
        let mut gate = PasswordGate::new(Source::Typed);
        gate.on(&Update::Event(Event::Failed {
            kind: myxterm_rdp::FailKind::Authentication,
            phase: myxterm_rdp::FailPhase::CredSsp,
            message: String::new(),
        }));
        assert_eq!(
            gate.on(&Update::Event(Event::NeedPassword {
                nonce: 3,
                nla: true
            })),
            None
        );
    }

    #[test]
    fn a_stale_keychain_read_is_never_sent_to_a_new_attempt() {
        // Attempt 1 asks; its keychain read is slow.
        let mut first = PasswordGate::new(Source::Credential);
        let (_, nonce, _) = first
            .on(&Update::Event(Event::NeedPassword {
                nonce: 77,
                nla: true,
            }))
            .unwrap();
        let generation = first.generation();
        assert!(first.is_current(generation, nonce));
        // Cancel + Connect again: a new gate for attempt 2, still before its certificate check.
        let mut second = PasswordGate::new(Source::Credential);
        assert!(
            !second.is_current(generation, nonce),
            "attempt 1's read must not reach attempt 2"
        );
        // Even once attempt 2's helper asks (another nonce), the old read doesn't match.
        second.on(&Update::Event(Event::NeedPassword {
            nonce: 78,
            nla: false,
        }));
        assert!(!second.is_current(generation, nonce));
        assert!(!second.is_current(second.generation(), nonce));
        assert!(second.is_current(second.generation(), 78));
    }

    #[test]
    fn a_prod_first_press_expires() {
        let t0 = std::time::Instant::now();
        assert!(!prod_confirmed(None, t0));
        assert!(prod_confirmed(
            Some(t0),
            t0 + std::time::Duration::from_secs(3)
        ));
        assert!(!prod_confirmed(Some(t0), t0 + PROD_ARM));
        assert!(!prod_confirmed(
            Some(t0),
            t0 + std::time::Duration::from_secs(24 * 3600)
        ));
    }

    #[test]
    fn mouse_buttons_map_to_rdp_indices() {
        assert_eq!(button_index(MouseButton::Left), Some(0));
        assert_eq!(button_index(MouseButton::Middle), Some(1));
        assert_eq!(button_index(MouseButton::Right), Some(2));
        assert_eq!(
            button_index(MouseButton::Navigate(gpui::NavigationDirection::Forward)),
            Some(4)
        );
    }
}

/// The sign-in card driven through the real key dispatch: the app's keymap and a host with the workspace's key
/// context and its Tab actions, as in the window.
#[cfg(test)]
mod card_ui_tests {
    use super::*;
    use gpui::{Entity, TestAppContext, VisualTestContext};

    struct Host {
        rdp: Entity<RdpView>,
    }
    impl Render for Host {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .key_context("Workspace")
                .on_action(
                    cx.listener(|_, _: &crate::FocusNextControl, window, cx| window.focus_next(cx)),
                )
                .on_action(
                    cx.listener(|_, _: &crate::FocusPrevControl, window, cx| window.focus_prev(cx)),
                )
                .child(self.rdp.clone())
        }
    }

    fn card<'a>(
        cx: &'a mut TestAppContext,
        user: Option<&str>,
    ) -> (Entity<RdpView>, &'a mut VisualTestContext) {
        cx.update(|cx| {
            cx.bind_keys(crate::key_bindings());
            cx.bind_keys(crate::text_input::key_bindings());
        });
        let entry = myxterm_sessions::Entry {
            id: "s-lab".into(),
            name: "lab".into(),
            kind: myxterm_sessions::Kind::Rdp,
            host: "192.0.2.10".into(),
            user: user.map(Into::into),
            ..Default::default()
        };
        let (host, cx) = cx.add_window_view(|window, cx| Host {
            rdp: cx.new(|cx| RdpView::new(&entry, true, window, cx)),
        });
        cx.simulate_resize(gpui::size(px(1280.0), px(720.0)));
        let rdp = host.read_with(cx, |h, _| h.rdp.clone());
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        // Opening the tab focuses the view (Workspace::activate).
        cx.update(|window, cx| window.focus(&rdp.focus_handle(cx), cx));
        cx.run_until_parked();
        (rdp, cx)
    }

    fn focused(rdp: &Entity<RdpView>, cx: &mut VisualTestContext) -> Option<CardStop> {
        cx.update(|window, cx| rdp.read(cx).card_focus_for_test(window, cx))
    }

    fn press(cx: &mut VisualTestContext, keys: &str) {
        cx.simulate_keystrokes(keys);
        cx.run_until_parked();
    }

    /// The right and the middle button give no button the keyboard. Like a press beside the field they give it to the field,
    /// if it was outside the card.
    #[gpui::test]
    fn only_the_left_button_gives_a_button_the_keyboard(cx: &mut TestAppContext) {
        let (rdp, cx) = card(cx, Some("admin"));
        assert_eq!(focused(&rdp, cx), Some(CardStop::Password));
        let other = cx.update(|_, cx| cx.focus_handle());
        for outside in [false, true] {
            for (id, beside) in [
                ("rdp-connect", false),
                ("rdp-blank", false),
                ("rdp-connect", true),
            ] {
                for button in [MouseButton::Right, MouseButton::Middle] {
                    if outside {
                        cx.update(|window, cx| window.focus(&other, cx));
                        cx.run_until_parked();
                        assert_eq!(focused(&rdp, cx), None);
                    }
                    let b = cx.debug_bounds(id).expect(id);
                    let at = match beside {
                        // The card's edge below the buttons.
                        true => gpui::point(b.center().x, b.bottom() + px(6.0)),
                        false => b.center(),
                    };
                    cx.simulate_mouse_down(at, button, gpui::Modifiers::none());
                    cx.simulate_mouse_up(at, button, gpui::Modifiers::none());
                    cx.run_until_parked();
                    assert_eq!(
                        focused(&rdp, cx),
                        Some(CardStop::Password),
                        "{button:?} on {id}, beside: {beside}, from outside: {outside}"
                    );
                }
            }
        }
    }

    /// REG-137 (BUG-082): on the sign-in card Tab goes user name, password, Remember, Connect, Open in system client
    /// and back to the user name; Shift+Tab goes the other way. The keymap is the app's, so Tab on a checkbox or a
    /// button arrives as the workspace's FocusNextControl, as in the window.
    #[gpui::test]
    fn tab_and_shift_tab_cycle_the_sign_in_card(cx: &mut TestAppContext) {
        use CardStop::{Blank, Connect, Password, Remember, SystemClient, User};
        let (rdp, cx) = card(cx, None);
        assert_eq!(
            focused(&rdp, cx),
            Some(User),
            "the card starts on the user name"
        );
        press(cx, "a d m i n");
        // The App Store edition opens no other client.
        let here = |s: &CardStop| !(crate::edition::STORE && *s == SystemClient);
        for want in [
            Password,
            Blank,
            Remember,
            Connect,
            SystemClient,
            User,
            Password,
        ]
        .into_iter()
        .filter(here)
        {
            press(cx, "tab");
            assert_eq!(focused(&rdp, cx), Some(want), "Tab");
        }
        for want in [User, SystemClient, Connect, Remember, Blank, Password]
            .into_iter()
            .filter(here)
        {
            press(cx, "shift-tab");
            assert_eq!(focused(&rdp, cx), Some(want), "Shift+Tab");
        }
        // Tab moved the keyboard; it typed nothing into the fields.
        assert_eq!(
            cx.update(|_, cx| rdp.read(cx).user.read(cx).text()),
            "admin"
        );
        assert!(cx.update(|_, cx| rdp.read(cx).password.read(cx).is_empty()));
    }

    /// Issue #471: ticking "This account has no password" with the keyboard drops what was typed, takes the password
    /// field and Remember away and is what an empty password needs; an empty field alone goes back to the card.
    #[gpui::test]
    fn only_the_tick_signs_in_with_a_blank_password(cx: &mut TestAppContext) {
        let (rdp, cx) = card(cx, Some("lab"));
        press(cx, "x");
        assert!(!cx.update(|_, cx| rdp.read(cx).password.read(cx).is_empty()));
        assert!(!cx.update(|_, cx| rdp.read(cx).signs_in_blank()));
        press(cx, "tab");
        assert_eq!(focused(&rdp, cx), Some(CardStop::Blank));
        press(cx, "space");
        let keystroke = gpui::Keystroke::parse("space").expect("key");
        cx.simulate_event(KeyUpEvent { keystroke });
        cx.update(|_, cx| {
            let v = rdp.read(cx);
            assert!(v.signs_in_blank() && !v.can_remember());
            assert!(v.password.read(cx).is_empty(), "dropped");
            assert!(!v.card_shape().password);
        });
        // NLA with nothing typed: back to the card. With the tick it goes to the engine (none runs here, so the
        // attempt ends saying it couldn't be handed over).
        for (source, card) in [(Source::Typed, true), (Source::Blank, false)] {
            rdp.update(cx, |v, cx| {
                v.connect_user = "lab".into();
                v.phase = Phase::Connecting(Stage::Tls);
                v.password_requested(source, 7, true, cx);
                assert_eq!(matches!(v.phase, Phase::Card), card, "{source:?}");
            });
        }
        // Without a user name nothing is sent either, and only the name is asked for.
        rdp.update(cx, |v, cx| {
            v.connect_user = String::new();
            v.password_requested(Source::Blank, 7, true, cx);
            assert!(matches!(v.phase, Phase::Card));
            assert_eq!(v.card_error.as_deref(), Some(nla_needs_user()));
        });
        // The engine is told that the empty password was meant; it refuses one that wasn't.
        rdp.update(cx, |v, _| {
            for (blank, source) in [(true, Source::Blank), (false, Source::Typed)] {
                v.blank = blank;
                assert_eq!(v.source(), source);
                v.gate = PasswordGate::new(v.source());
                let Command::Password { blank: said, .. } =
                    v.password_answer(7, Zeroizing::new(String::new()))
                else {
                    panic!("a password answer");
                };
                assert_eq!(said, blank);
            }
        });
    }

    /// Issue #471: what a refused blank sign-in says depends on the refusal, and only a refusal inside NLA is about it.
    #[gpui::test]
    fn a_refused_blank_password_is_explained(cx: &mut TestAppContext) {
        use myxterm_rdp::{FailKind, FailPhase};
        let (rdp, cx) = card(cx, Some("lab"));
        let mut fail = |phase: FailPhase, message: &str| {
            rdp.update(cx, |v, _| {
                v.blank = true;
                v.gate = PasswordGate::new(Source::Blank);
                let ev = Update::Event(Event::Failed {
                    kind: FailKind::Authentication,
                    phase,
                    message: message.into(),
                });
                assert!(v.gate.on(&ev).is_none());
                v.failed(FailKind::Authentication, phase, message);
                let Phase::Ended { summary, .. } = &v.phase else {
                    panic!("ended");
                };
                (
                    summary.clone().unwrap_or_default(),
                    v.blank,
                    v.gate.rejected(),
                )
            })
        };
        let (said, still, _) = fail(FailPhase::CredSsp, "STATUS_LOGON_FAILURE [0xc000006d]");
        assert_eq!(said, blank_wrong());
        assert!(!still, "the next attempt asks for the password");
        let (said, still, _) = fail(
            FailPhase::CredSsp,
            "STATUS_ACCOUNT_RESTRICTION [0xc000006e]",
        );
        assert!(said.ends_with(blank_refused()) && still, "{said}");
        let (said, still, _) = fail(FailPhase::Capabilities, "access denied");
        assert!(!said.contains(blank_refused()) && still, "{said}");
        // A refused handover says nothing about the password that signed in (BUG-221).
        let (said, still, rejected) = fail(FailPhase::Redirection, "access denied");
        assert!(
            !said.contains(blank_refused()) && still && !rejected,
            "{said}"
        );
    }

    /// Issue #471: on PROD the second press confirms what the first one showed. Changing how to sign in starts over.
    #[gpui::test]
    fn changing_the_sign_in_disarms_a_prod_connect(cx: &mut TestAppContext) {
        let (rdp, cx) = card(cx, Some("lab"));
        rdp.update(cx, |v, _| {
            v.armed = Some(std::time::Instant::now());
            v.card_error = Some("press again".into());
        });
        press(cx, "tab");
        assert_eq!(focused(&rdp, cx), Some(CardStop::Blank));
        press(cx, "space");
        let keystroke = gpui::Keystroke::parse("space").expect("key");
        cx.simulate_event(KeyUpEvent { keystroke });
        cx.update(|_, cx| {
            let v = rdp.read(cx);
            assert!(v.signs_in_blank());
            assert_eq!((v.armed, v.card_error.as_deref()), (None, None));
        });
    }

    /// Issue #471: the tick comes from your own saved session only, and never beside a saved credential.
    #[gpui::test]
    fn the_tick_is_taken_from_a_saved_session_without_a_credential(cx: &mut TestAppContext) {
        let (_, cx) = card(cx, None);
        for (saved, credential, ticked) in [
            (true, None, true),
            (false, None, false),
            (true, Some("gone"), false),
        ] {
            let mut e = myxterm_sessions::entry("desk", "192.0.2.10", Some("lab"), None);
            e.kind = myxterm_sessions::Kind::Rdp;
            e.desktop.blank_password = true;
            e.credential = credential.map(Into::into);
            let v = cx.update(|window, cx| cx.new(|cx| RdpView::new(&e, saved, window, cx)));
            assert_eq!(cx.update(|_, cx| v.read(cx).blank), ticked);
        }
    }

    /// The platform's Tab (macOS reports a key character, a tab) from the user name field reaches the password field,
    /// whichever field the card started on; a click on the user name field first changes nothing.
    #[gpui::test]
    fn the_platforms_tab_moves_from_a_clicked_user_name_to_the_password(cx: &mut TestAppContext) {
        let (rdp, cx) = card(cx, Some("admin"));
        assert_eq!(
            focused(&rdp, cx),
            Some(CardStop::Password),
            "a filled-in user name starts on the password"
        );
        let at = cx
            .update(|_, cx| rdp.read(cx).user.read(cx).painted_bounds())
            .expect("the user name field is drawn")
            .center();
        cx.simulate_mouse_move(at, None, gpui::Modifiers::none());
        cx.simulate_mouse_down(at, MouseButton::Left, gpui::Modifiers::none());
        cx.simulate_mouse_up(at, MouseButton::Left, gpui::Modifiers::none());
        assert_eq!(focused(&rdp, cx), Some(CardStop::User));
        let tab = gpui::Keystroke {
            modifiers: gpui::Modifiers::none(),
            key: "tab".into(),
            key_char: Some("\t".into()),
        };
        cx.simulate_event(KeyDownEvent {
            keystroke: tab.clone(),
            is_held: false,
            prefer_character_input: false,
        });
        cx.simulate_event(KeyUpEvent { keystroke: tab });
        assert_eq!(focused(&rdp, cx), Some(CardStop::Password));
        assert_eq!(
            cx.update(|_, cx| rdp.read(cx).user.read(cx).text()),
            "admin"
        );
    }

    /// With the pane itself focused (a filled-in user name and the saved credential ticked leave the keyboard there),
    /// Tab enters the card at the top instead of leaving for the rest of the window.
    #[gpui::test]
    fn tab_from_the_pane_enters_the_card(cx: &mut TestAppContext) {
        let (rdp, cx) = card(cx, Some("admin"));
        // The pane's own focus hands the keyboard to a field on the next frame: Tab is pressed before that frame.
        cx.update(|window, cx| {
            let h = rdp.read(cx).focus.clone();
            window.focus(&h, cx);
            window.dispatch_action(Box::new(crate::FocusNextControl), cx);
        });
        cx.run_until_parked();
        assert_eq!(focused(&rdp, cx), Some(CardStop::User));
    }

    /// Enter on a focused button presses that button once; Enter in a field still connects (the PROD first press
    /// arms Connect; a second Enter is needed).
    #[test]
    fn enter_on_a_focused_button_is_the_buttons() {
        let src = include_str!("rdp_view.rs");
        let down = &src[src
            .find("fn key_down(&mut self, ev: &KeyDownEvent")
            .unwrap()..];
        let down = &down[..down.find("\n    }\n").unwrap()];
        assert!(down.contains("Some(CardStop::Connect | CardStop::SystemClient)"));
        assert!(!down.contains("\"tab\""), "Tab is the capture handler's");
        let render = &src[src.find("fn render(&mut self, window").unwrap()..];
        assert!(render.contains(".capture_key_down(cx.listener(Self::card_key_capture))"));
        assert!(render.contains("this.tab_action(false, window, cx)"));
        assert!(render.contains("this.tab_action(true, window, cx)"));
    }
}

/// What the view split moves into shared code (ADR-0014 point 3, VNC-UI-R4 B3): tiles, capture and release, pinned
/// here before the move so the move can't change them.
#[cfg(test)]
mod pane_tests {
    use super::*;
    use crate::remote_view::tiles::{stale, tiles_for};

    fn ks(key: &str, m: gpui::Modifiers) -> Keystroke {
        Keystroke {
            modifiers: m,
            key: key.into(),
            key_char: None,
        }
    }

    #[test]
    fn tiles_cover_the_desktop_exactly_in_rows() {
        assert!(tiles_for(0, 100).is_empty());
        assert_eq!(
            tiles_for(100, 50),
            vec![Rect {
                x: 0,
                y: 0,
                w: 100,
                h: 50
            }]
        );
        let t = tiles_for(600, 300);
        assert_eq!(t.len(), 6);
        assert_eq!(
            t[0],
            Rect {
                x: 0,
                y: 0,
                w: 254,
                h: 254
            }
        );
        assert_eq!(
            t[2],
            Rect {
                x: 508,
                y: 0,
                w: 92,
                h: 254
            }
        );
        assert_eq!(
            t[3],
            Rect {
                x: 0,
                y: 254,
                w: 254,
                h: 46
            }
        );
        assert_eq!(
            t[5],
            Rect {
                x: 508,
                y: 254,
                w: 92,
                h: 46
            }
        );
        let area: u32 = t.iter().map(|r| u32::from(r.w) * u32::from(r.h)).sum();
        assert_eq!(area, 600 * 300);
        assert_eq!(
            tiles_for(508, 254).len(),
            2,
            "an exact multiple has no sliver"
        );
    }

    #[test]
    fn only_the_damaged_tiles_are_stale() {
        let t = tiles_for(600, 300);
        let mut d = myxterm_rdp::Damage::default();
        assert!(stale(&t, &d).is_empty());
        d.add(Rect {
            x: 250,
            y: 10,
            w: 10,
            h: 10,
        });
        assert_eq!(
            stale(&t, &d),
            vec![0, 1],
            "a rect across a tile edge marks both"
        );
        d.add(Rect {
            x: 599,
            y: 299,
            w: 1,
            h: 1,
        });
        assert_eq!(stale(&t, &d), vec![0, 1, 5]);
        d.mark_full();
        assert_eq!(stale(&t, &d), (0..6).collect::<Vec<_>>());
    }

    #[test]
    fn a_tile_image_is_opaque_and_keeps_the_helpers_byte_order() {
        let mut fb = myxterm_rdp::Framebuffer::default();
        fb.resize(4, 2).unwrap();
        let px: Vec<u8> = [[1u8, 2, 3, 0], [4, 5, 6, 7]].concat();
        fb.write_rect(
            Rect {
                x: 1,
                y: 1,
                w: 2,
                h: 1,
            },
            &px,
        )
        .unwrap();
        let img = tile_image(
            &fb,
            Rect {
                x: 1,
                y: 1,
                w: 2,
                h: 1,
            },
        )
        .expect("image");
        // The middle row of three: the tile's two pixels between its border's (blank desktop here).
        let bytes = img.as_bytes(0).expect("frame").to_vec();
        assert_eq!(bytes.len(), 4 * 3 * 4);
        assert_eq!(bytes[4 * 4 + 4..][..8], [1, 2, 3, 255, 4, 5, 6, 255]);
        assert!(bytes.chunks(4).all(|p| p[3] == 255));
    }

    #[test]
    fn the_release_chord_and_the_os_chords() {
        let none = gpui::Modifiers::none();
        let cmd = gpui::Modifiers::command();
        let ctrl_shift = gpui::Modifiers {
            control: true,
            shift: true,
            ..Default::default()
        };
        if cfg!(target_os = "macos") {
            assert!(is_release_chord(&ks(";", cmd)));
            assert!(!is_release_chord(&ks(
                ";",
                gpui::Modifiers { alt: true, ..cmd }
            )));
            assert!(!is_release_chord(&ks("space", ctrl_shift)));
            for k in ["q", "tab", "h", "m", "`"] {
                assert!(os_reserved(&ks(k, cmd)), "{k}");
            }
            assert!(!os_reserved(&ks("c", cmd)));
            assert!(!os_reserved(&ks("q", none)));
        } else {
            assert!(is_release_chord(&ks("space", ctrl_shift)));
            assert!(!is_release_chord(&ks(
                "space",
                gpui::Modifiers {
                    alt: true,
                    ..ctrl_shift
                }
            )));
            assert!(!is_release_chord(&ks(";", cmd)));
            assert!(!os_reserved(&ks(
                "q",
                gpui::Modifiers {
                    platform: true,
                    ..none
                }
            )));
        }
        assert!(!is_release_chord(&ks("space", none)));
    }

    #[test]
    fn plain_tab_is_tab_or_shift_tab_only() {
        assert!(plain_tab(&gpui::Modifiers::none()));
        assert!(plain_tab(&gpui::Modifiers::shift()));
        assert!(!plain_tab(&gpui::Modifiers::control()));
        assert!(!plain_tab(&gpui::Modifiers::alt()));
        assert!(!plain_tab(&gpui::Modifiers {
            platform: true,
            ..Default::default()
        }));
    }
}

/// The connected pane driven through real events (no helper: what it would send is recorded).
#[cfg(test)]
mod pane_ui_tests {
    use super::*;
    use gpui::{Entity, TestAppContext, VisualTestContext};

    struct Host {
        rdp: Entity<RdpView>,
        other: FocusHandle,
    }
    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .key_context("Workspace")
                .child(div().track_focus(&self.other).h(px(10.0)))
                .child(self.rdp.clone())
        }
    }

    /// A connected 1280x720 desktop in a 1280x720 window, focused, not captured.
    pub(super) fn connected(
        cx: &mut TestAppContext,
    ) -> (Entity<RdpView>, FocusHandle, &mut VisualTestContext) {
        cx.update(|cx| {
            cx.bind_keys(crate::key_bindings());
            cx.bind_keys(crate::text_input::key_bindings());
        });
        let entry = myxterm_sessions::Entry {
            id: "s-lab".into(),
            name: "lab".into(),
            kind: myxterm_sessions::Kind::Rdp,
            host: "192.0.2.10".into(),
            ..Default::default()
        };
        let (host, cx) = cx.add_window_view(|window, cx| Host {
            rdp: cx.new(|cx| RdpView::new(&entry, true, window, cx)),
            other: cx.focus_handle(),
        });
        cx.simulate_resize(gpui::size(px(1280.0), px(720.0)));
        let (rdp, other) = host.read_with(cx, |h, _| (h.rdp.clone(), h.other.clone()));
        cx.update(|window, cx| {
            window.activate_window();
            rdp.update(cx, |v, _| v.connected_for_test(1280, 720));
            window.focus(&rdp.focus_handle(cx), cx);
        });
        cx.run_until_parked();
        (rdp, other, cx)
    }

    pub(super) fn sent(rdp: &Entity<RdpView>, cx: &mut VisualTestContext) -> Vec<String> {
        cx.update(|_, cx| rdp.update(cx, |v, _| std::mem::take(&mut v.sent_for_test)))
    }

    fn captured(rdp: &Entity<RdpView>, cx: &mut VisualTestContext) -> bool {
        cx.update(|_, cx| rdp.read(cx).captured)
    }

    fn click_desktop(rdp: &Entity<RdpView>, cx: &mut VisualTestContext) {
        let b = cx.update(|_, cx| rdp.read(cx).bounds.get());
        let at = b.center();
        cx.simulate_mouse_down(at, MouseButton::Left, gpui::Modifiers::none());
        cx.simulate_mouse_up(at, MouseButton::Left, gpui::Modifiers::none());
        cx.run_until_parked();
    }

    /// BUG-323: a session on the cipher of old Windows servers says so in its strip, for as long as it is connected.
    #[gpui::test]
    fn an_old_cipher_is_named(cx: &mut TestAppContext) {
        let (rdp, _, cx) = connected(cx);
        let named = |old: bool, phase: Phase, cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                rdp.update(cx, |v, cx| {
                    (v.old_cipher, v.phase) = (old, phase);
                    cx.notify();
                })
            });
            cx.run_until_parked();
            cx.debug_bounds("rdp-old-cipher").is_some()
        };
        assert!(!named(false, Phase::Connected, cx));
        assert!(named(true, Phase::Connected, cx));
        assert!(!named(true, Phase::Connecting(Stage::Redirecting), cx));
    }

    /// PROTO-107: the strip's mark follows what the helper says; a click mutes this tab at once, without waking the
    /// keep-alive or taking the keyboard; a session without sound shows and sends nothing.
    #[gpui::test]
    fn sound_has_a_mark_and_a_mute_button(cx: &mut TestAppContext) {
        let (rdp, _, cx) = connected(cx);
        let redraw = |f: fn(&mut RdpView), cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                rdp.update(cx, |v, cx| {
                    f(v);
                    cx.notify();
                })
            });
            cx.run_until_parked();
        };
        let mark = |cx: &mut VisualTestContext| cx.update(|_, cx| rdp.read(cx).sound_mark());
        assert_eq!(mark(cx), None);
        assert!(cx.debug_bounds("rdp-mute").is_none());
        cx.update(|_, cx| rdp.update(cx, |v, cx| v.toggle_mute(cx)));
        assert!(sent(&rdp, cx).is_empty(), "no sound, nothing to mute");
        assert_eq!(cx.update(|_, cx| rdp.read(cx).sound_mode()), SoundMode::Off);

        redraw(
            |v| {
                v.play_sound = true;
                v.last_sent = None;
            },
            cx,
        );
        assert!(matches!(mark(cx), Some(SoundMark::On(_))));
        redraw(|v| v.sound = SoundState::Ready, cx);
        assert!(matches!(mark(cx), Some(SoundMark::On(_))));
        let click = |cx: &mut VisualTestContext| {
            let at = cx.debug_bounds("rdp-mute").expect("the button").center();
            cx.simulate_click(at, gpui::Modifiers::none());
            cx.run_until_parked();
        };
        click(cx);
        assert_eq!(sent(&rdp, cx), ["Mute(true)"]);
        assert_eq!(mark(cx), Some(SoundMark::Muted));
        assert!(!captured(&rdp, cx));
        cx.update(|_, cx| {
            let v = rdp.read(cx);
            assert_eq!(v.muted(), Some(true));
            assert_eq!(v.last_sent, None, "mute is no input");
            assert_eq!(v.sound_mode(), SoundMode::Muted, "the next connection too");
        });
        // A handover, a reconnect: the mute stays; the ended or connecting tab has no mark.
        redraw(|v| v.phase = Phase::Connecting(Stage::Redirecting), cx);
        assert_eq!(mark(cx), None);
        redraw(|v| v.phase = Phase::Connected, cx);
        assert_eq!(mark(cx), Some(SoundMark::Muted));
        cx.update(|_, cx| rdp.update(cx, |v, cx| v.reconnect(cx)));
        assert_eq!(
            cx.update(|_, cx| rdp.read(cx).sound_mode()),
            SoundMode::Muted
        );
        redraw(|v| v.connected_for_test(1280, 720), cx);
        sent(&rdp, cx);
        click(cx);
        assert_eq!(sent(&rdp, cx), ["Mute(false)"]);

        // No format, no device, an error: a quiet plate, never a card; the tab menu can still mute.
        for s in [
            SoundState::NoFormat,
            SoundState::NoDevice,
            SoundState::Stopped,
        ] {
            cx.update(|_, cx| rdp.update(cx, |v, _| v.sound = s));
            redraw(|_| {}, cx);
            assert!(matches!(mark(cx), Some(SoundMark::None(_))), "{s:?}");
            assert!(cx.debug_bounds("rdp-no-sound").is_some());
            assert!(cx.debug_bounds("rdp-mute").is_none());
            cx.update(|_, cx| {
                let v = rdp.read(cx);
                assert!(matches!(v.phase, Phase::Connected) && v.notice.is_none());
                assert_eq!(v.muted(), Some(false));
            });
        }
    }

    /// UI_SPEC §5: after a confirmed paste into a PROD desktop the remote may ask again (a Paste from its own menu):
    /// it gets the text that was confirmed, never what the clipboard holds since.
    #[gpui::test]
    fn a_prod_desktop_gets_only_the_text_that_was_pasted(cx: &mut TestAppContext) {
        let (rdp, _, cx) = connected(cx);
        cx.update(|_, cx| {
            rdp.update(cx, |v, _| {
                v.prod = true;
                v.clip_ready = true;
            })
        });
        click_desktop(&rdp, cx);
        let set = |text: &str, cx: &mut VisualTestContext| {
            cx.update(|_, cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.into())))
        };
        let ask = |cx: &mut VisualTestContext| {
            sent(&rdp, cx);
            cx.update(|_, cx| rdp.update(cx, |v, cx| v.answer_need_text(7, cx)));
            sent(&rdp, cx).join(" ")
        };
        set("uptime", cx);
        assert!(ask(cx).contains("text: None"), "nothing was pasted yet");
        assert!(cx.update(|_, cx| rdp.update(cx, |v, cx| v.before_paste(cx))));
        assert!(ask(cx).contains("text: Some"), "the pasted line");
        set("one\ntwo\nthree", cx);
        assert!(
            ask(cx).contains("text: None"),
            "three lines nobody confirmed"
        );
        assert!(!cx.update(|_, cx| rdp.update(cx, |v, cx| v.before_paste(cx))));
        assert!(ask(cx).contains("text: None"), "the first press only asks");
        // BUG-241: the paste keys still down are no answer; after a release they are.
        for _ in 0..3 {
            assert!(!cx.update(|_, cx| rdp.update(cx, |v, cx| v.before_paste(cx))));
        }
        cx.simulate_event(KeyUpEvent {
            keystroke: Keystroke::parse("ctrl-v").expect("a key"),
        });
        assert!(cx.update(|_, cx| rdp.update(cx, |v, cx| v.before_paste(cx))));
        assert!(ask(cx).contains("text: Some"), "confirmed");
    }

    /// Review REMOTE_DESKTOPS_CODE_R1 S3, S4: the remote gets the text it was told about, not what another program put on
    /// the clipboard since; and a password manager's text only when it is pasted.
    #[gpui::test]
    fn a_desktop_gets_only_the_text_it_was_told_about(cx: &mut TestAppContext) {
        let (rdp, _, cx) = connected(cx);
        cx.update(|_, cx| rdp.update(cx, |v, _| v.clip_ready = true));
        let set = |text: &str, cx: &mut VisualTestContext| {
            cx.update(|_, cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.into())))
        };
        let ask = |cx: &mut VisualTestContext| {
            sent(&rdp, cx);
            cx.update(|_, cx| rdp.update(cx, |v, cx| v.answer_need_text(7, cx)));
            sent(&rdp, cx).join(" ")
        };
        let again = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| rdp.update(cx, |v, cx| v.release_keyboard(cx)));
            click_desktop(&rdp, cx);
        };
        set("first", cx);
        click_desktop(&rdp, cx);
        assert!(ask(cx).contains("text: Some"));
        set("from elsewhere", cx);
        assert!(ask(cx).contains("text: None"));
        again(cx);
        assert!(ask(cx).contains("text: Some"), "told about it now");
        set("generated-test", cx);
        mark_clipboard_secret(true);
        again(cx);
        assert!(ask(cx).contains("text: None"));
        assert!(cx.update(|_, cx| rdp.update(cx, |v, cx| v.before_paste(cx))));
        assert!(ask(cx).contains("text: Some"), "pasted");
        mark_clipboard_secret(false);
    }

    /// Review RDP_WIN_KEY_462_R1 B1: Win down, Ctrl down, Win up, V. The platform reports a plain v, the remote would see
    /// Ctrl+V: a PROD desktop asks for several lines first, as for any paste.
    #[gpui::test]
    fn a_paste_chord_begun_with_the_windows_key_is_still_a_paste(cx: &mut TestAppContext) {
        use myxterm_win_key::{Key, LWIN};
        let (rdp, _, cx) = connected(cx);
        cx.update(|_, cx| {
            rdp.update(cx, |v, _| {
                v.prod = true;
                v.clip_ready = true;
            });
            cx.write_to_clipboard(gpui::ClipboardItem::new_string("one\ntwo".into()));
        });
        click_desktop(&rdp, cx);
        cx.update(|_, cx| {
            rdp.update(cx, |v, _| {
                for (scancode, down) in [(LWIN, true), (0x1D, true), (LWIN, false)] {
                    v.win_keys.lock().unwrap().push(WinKey {
                        grab: v.win_grab_no,
                        key: Key {
                            scancode,
                            down,
                            quiet: false,
                            with: None,
                        },
                        at: Instant::now(),
                    });
                }
                v.send_win_keys();
            })
        });
        sent(&rdp, cx);
        cx.simulate_keystrokes("v");
        assert!(sent(&rdp, cx).is_empty(), "asks first");
        cx.simulate_keystrokes("v");
        assert!(sent(&rdp, cx).is_empty(), "the same press, held (BUG-241)");
        cx.simulate_event(KeyUpEvent {
            keystroke: Keystroke::parse("v").expect("a key"),
        });
        cx.simulate_keystrokes("v");
        let out = sent(&rdp, cx).join(" ");
        assert!(out.contains("scancode: 47"), "confirmed: {out}");
    }

    /// Issue #462: what the hook reports reaches the remote only while the desktop has the keyboard, and never from a
    /// grab that ended.
    #[gpui::test]
    fn the_windows_key_goes_to_a_captured_desktop_only(cx: &mut TestAppContext) {
        use myxterm_win_key::{Key, LWIN};
        let (rdp, _, cx) = connected(cx);
        let late = |rdp: &Entity<RdpView>, cx: &mut VisualTestContext, grab: u64, at: Instant| {
            cx.update(|_, cx| {
                rdp.update(cx, |v, _| {
                    for down in [true, false] {
                        v.win_keys.lock().unwrap().push(WinKey {
                            grab,
                            key: Key {
                                scancode: LWIN,
                                down,
                                quiet: false,
                                with: None,
                            },
                            at,
                        });
                    }
                    v.send_win_keys();
                })
            });
            sent(rdp, cx).iter().filter(|c| c.contains("57435")).count()
        };
        let press = |rdp: &Entity<RdpView>, cx: &mut VisualTestContext, grab: u64| {
            late(rdp, cx, grab, Instant::now())
        };
        sent(&rdp, cx);
        assert_eq!(press(&rdp, cx, 0), 0, "not captured");
        click_desktop(&rdp, cx);
        sent(&rdp, cx);
        let now = cx.update(|_, cx| rdp.read(cx).win_grab_no);
        assert_eq!(now, 1);
        assert_eq!(press(&rdp, cx, 1), 2, "down and up");
        assert_eq!(press(&rdp, cx, 0), 0, "an earlier grab's");
        if let Some(old) = Instant::now().checked_sub(Duration::from_secs(2)) {
            assert_eq!(late(&rdp, cx, 1, old), 0, "a chord from two seconds ago");
        }
        // More keys than the queue holds: the shortcut begun in the lost part is not finished with what is left.
        let queue = |cx: &mut VisualTestContext, keys: &[(u16, bool)]| {
            cx.update(|_, cx| {
                let v = rdp.read(cx);
                for &(scancode, down) in keys {
                    v.win_keys.lock().unwrap().push(WinKey {
                        grab: 1,
                        key: Key {
                            scancode,
                            down,
                            quiet: false,
                            with: None,
                        },
                        at: Instant::now(),
                    });
                }
            })
        };
        queue(cx, &[(LWIN, true)]);
        for _ in 0..WIN_KEYS_MAX {
            queue(cx, &[(0x13, true), (0x13, false)]);
        }
        cx.update(|_, cx| rdp.update(cx, |v, _| v.send_win_keys()));
        let out = sent(&rdp, cx).join(" ");
        assert!(!out.contains("down: true"), "{out}");
        assert_eq!(press(&rdp, cx, 1), 2, "and on it goes");
        // Win+R, then typing that reaches the view before its wake-up for the shortcut: the shortcut goes first.
        queue(
            cx,
            &[(LWIN, true), (0x13, true), (0x13, false), (LWIN, false)],
        );
        cx.simulate_input("c");
        let out = sent(&rdp, cx).join(" ");
        let (win, c) = (out.find("57435"), out.find("scancode: 46"));
        assert!(win.is_some() && win < c, "{out}");
        cx.update(|_, cx| rdp.update(cx, |v, cx| v.release_keyboard(cx)));
        assert!(cx.update(|_, cx| rdp.read(cx).win_grab.is_none()));
        assert_eq!(press(&rdp, cx, 1), 0, "let go");
    }

    /// Review REMOTE_DESKTOPS_CODE_R1 M4: this computer's lock shortcut is known in every form, and nothing else is.
    #[test]
    fn the_lock_shortcuts_of_the_desktops_are_known() {
        let is = |k: &'static str| is_lock_shortcut(&Keystroke::parse(k).expect("a key"));
        assert!(is("super-l") && is("ctrl-alt-l"));
        for k in [
            "l",
            "ctrl-l",
            "alt-l",
            "shift-l",
            "super-shift-l",
            "super-k",
        ] {
            assert!(!is(k), "{k}");
        }
        assert!(!is("ctrl-alt-super-l") && !is("super-ctrl-l"));
    }

    /// M4: a grab that would keep the screen locker out ends after 30 s without a key or pointer event here, not while
    /// somebody works, and no timer is left then. Locking sends no lone press of the Windows key to the remote.
    #[gpui::test]
    fn an_idle_grab_ends_and_comes_back_with_the_next_event(cx: &mut TestAppContext) {
        let (rdp, _, cx) = connected(cx);
        click_desktop(&rdp, cx);
        let dozes = |secs: u64, cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                rdp.update(cx, |v, _| v.grab_used -= Duration::from_secs(secs));
            });
            cx.executor()
                .advance_clock(GRAB_IDLE + Duration::from_secs(1));
            cx.run_until_parked();
            cx.update(|_, cx| rdp.read(cx).grab_dozes)
        };
        cx.update(|_, cx| rdp.update(cx, |v, cx| v.watch_grab(cx)));
        assert!(!dozes(10, cx), "worked 10 s ago");
        assert!(dozes(30, cx));
        cx.simulate_keystrokes("a");
        assert!(!cx.update(|_, cx| rdp.read(cx).grab_dozes));
        cx.simulate_modifiers_change(gpui::Modifiers {
            platform: true,
            ..Default::default()
        });
        sent(&rdp, cx);
        cx.update(|_, cx| rdp.update(cx, |v, cx| v.lock_here(cx)));
        let out = sent(&rdp, cx).join(" ");
        assert!(!cx.update(|_, cx| rdp.read(cx).captured));
        let (mask, win) = (out.find("down: true"), out.find("57435"));
        assert!(mask.is_some() && mask < win, "{out}");
    }

    /// The note about Alt+Tab comes once per install, and never over another message.
    #[gpui::test]
    fn the_note_about_the_systems_keys_comes_once(cx: &mut TestAppContext) {
        let (rdp, _, cx) = connected(cx);
        set_system_keys_note(false);
        let note = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                rdp.update(cx, |v, cx| {
                    v.notice = None;
                    v.tell_system_keys(cx);
                    v.notice.clone().map(|n| n.0)
                })
            })
        };
        assert!(note(cx).is_some_and(|t| t.contains(RELEASE_CHORD)));
        assert!(system_keys_note());
        assert_eq!(note(cx), None);
    }

    /// BUG-329: the release of a modifier that was tapped alone reached the remote only with the next key or mouse event: a
    /// tap on Alt opened no menu there, one on Shift stayed.
    #[gpui::test]
    fn a_modifier_tapped_alone_is_released_at_once(cx: &mut TestAppContext) {
        let (rdp, _, cx) = connected(cx);
        click_desktop(&rdp, cx);
        sent(&rdp, cx);
        for (m, code) in [
            (gpui::Modifiers::alt(), "scancode: 56"),
            (gpui::Modifiers::shift(), "scancode: 42"),
            (gpui::Modifiers::control(), "scancode: 29"),
        ] {
            cx.simulate_modifiers_change(m);
            cx.simulate_modifiers_change(gpui::Modifiers::none());
            let out = sent(&rdp, cx);
            assert_eq!(out.len(), 2, "{out:?}");
            assert!(out.iter().all(|c| c.contains(code)), "{out:?}");
            assert!(out[1].contains("down: false"), "{out:?}");
        }
    }

    /// Issue #462: Alt+Tab from the hook reaches the remote with its Alt, also when the hook's thread is ahead of the
    /// window's own Alt event, and Alt stays down there until it is released here.
    #[gpui::test]
    fn alt_tab_goes_to_the_remote_with_its_alt(cx: &mut TestAppContext) {
        use myxterm_win_key::{Held, Key};
        const TAB: &str = "scancode: 15";
        const ALT: &str = "scancode: 56";
        let (rdp, _, cx) = connected(cx);
        click_desktop(&rdp, cx);
        sent(&rdp, cx);
        let tab = |cx: &mut VisualTestContext, down: bool| {
            cx.update(|_, cx| {
                rdp.update(cx, |v, _| {
                    let with = down.then_some(Held {
                        alt: true,
                        ..Held::default()
                    });
                    v.win_keys.lock().unwrap().push(WinKey {
                        grab: v.win_grab_no,
                        key: Key {
                            scancode: 0x0F,
                            down,
                            quiet: false,
                            with,
                        },
                        at: Instant::now(),
                    });
                    v.send_win_keys();
                })
            });
            sent(&rdp, cx)
        };
        let out = tab(cx, true);
        assert_eq!(out.len(), 3, "{out:?}");
        assert!(out[0].contains(ALT) && out[0].contains("down: true"));
        assert!(out[1].contains(TAB) && out[1].contains("down: true"));
        assert!(out[2].contains(TAB) && out[2].contains("down: false"));
        assert!(tab(cx, false).iter().all(|c| c.contains("down: false")));
        cx.simulate_modifiers_change(gpui::Modifiers::alt());
        assert!(sent(&rdp, cx).is_empty(), "Alt is down already");
        assert_eq!(tab(cx, true).len(), 2, "the next window");
        cx.simulate_modifiers_change(gpui::Modifiers::none());
        let out = sent(&rdp, cx);
        assert_eq!(out.len(), 1, "{out:?}");
        assert!(out[0].contains(ALT) && out[0].contains("down: false"));
    }

    /// Issue #462, "a release may never get lost": a covered window may draw nothing, so what is held goes up when the
    /// window stops being the active one, not at its next frame.
    #[gpui::test]
    fn a_window_that_goes_behind_releases_at_once(cx: &mut TestAppContext) {
        let (rdp, _, cx) = connected(cx);
        click_desktop(&rdp, cx);
        cx.simulate_modifiers_change(gpui::Modifiers::alt());
        sent(&rdp, cx);
        cx.deactivate_window();
        assert!(!captured(&rdp, cx));
        let out = sent(&rdp, cx);
        assert!(
            out[0].contains("scancode: 56") && out[0].contains("down: false"),
            "{out:?}"
        );
        assert!(out.iter().any(|c| c.contains("ReleaseAll")));
    }

    /// Issue #475: Reconnect on a connected desktop shows the sign-in card at once, lets go of the keyboard and sends
    /// nothing; on the card itself it does nothing.
    #[gpui::test]
    fn reconnect_goes_straight_to_the_sign_in_card(cx: &mut TestAppContext) {
        let (rdp, _, cx) = connected(cx);
        click_desktop(&rdp, cx);
        assert!(captured(&rdp, cx));
        cx.update(|_, cx| rdp.update(cx, |v, cx| v.reconnect(cx)));
        cx.update(|_, cx| {
            let v = rdp.read(cx);
            assert!(matches!(v.phase, Phase::Card));
            assert!(!v.captured && v.outbox.is_empty() && v.client.is_none());
            assert!(v.card_error.is_none());
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            assert!(
                rdp.read(cx).card_focus_for_test(window, cx).is_some(),
                "the cursor is on the card"
            );
        });
        sent(&rdp, cx);
        cx.update(|_, cx| rdp.update(cx, |v, cx| v.reconnect(cx)));
        assert!(sent(&rdp, cx).is_empty());
    }

    fn ended(rdp: &Entity<RdpView>, cx: &mut VisualTestContext) {
        cx.update(|_, cx| {
            rdp.update(cx, |v, cx| {
                v.took(
                    vec![Update::Exited(Some("the network went away".into()))],
                    cx,
                )
            })
        });
        cx.run_until_parked();
        assert!(cx.update(|_, cx| rdp.read(cx).has_ended()));
    }

    fn on_card(rdp: &Entity<RdpView>, cx: &mut VisualTestContext) -> bool {
        cx.update(|_, cx| matches!(rdp.read(cx).phase, Phase::Card))
    }

    /// Issue #475: R and Enter on the ended card reconnect; what was still being typed for the desktop doesn't.
    #[gpui::test]
    fn a_key_on_the_ended_card_reconnects(cx: &mut TestAppContext) {
        let (rdp, _, cx) = connected(cx);
        for key in ["r", "enter"] {
            cx.update(|window, cx| {
                rdp.update(cx, |v, cx| {
                    v.connected_for_test(1280, 720);
                    window.focus(&v.focus, cx);
                    cx.notify();
                })
            });
            cx.run_until_parked();
            click_desktop(&rdp, cx);
            cx.simulate_keystrokes("a");
            ended(&rdp, cx);
            cx.simulate_keystrokes(key);
            cx.run_until_parked();
            assert!(!on_card(&rdp, cx), "{key}: the rest of a typed line");
            assert!(cx.update(|_, cx| rdp.read(cx).ended_guard.refused()));
            cx.update(|_, cx| rdp.update(cx, |v, _| v.ended_guard.age_for_test()));
            cx.simulate_keystrokes("x");
            assert!(!on_card(&rdp, cx));
            cx.update(|_, cx| rdp.update(cx, |v, _| v.ended_guard.age_for_test()));
            cx.simulate_keystrokes("ctrl-r");
            assert!(!on_card(&rdp, cx), "a chord is no answer");
            cx.update(|_, cx| rdp.update(cx, |v, _| v.ended_guard.age_for_test()));
            sent(&rdp, cx);
            cx.simulate_keystrokes(key);
            cx.run_until_parked();
            assert!(on_card(&rdp, cx), "{key}");
            assert!(sent(&rdp, cx).is_empty(), "nothing before Connect");
            assert!(cx.update(|_, cx| rdp.read(cx).client.is_none()));
        }
    }

    /// Issue #475: Enter is no answer for a PROD host; R leads to the card, where Connect still asks twice.
    #[gpui::test]
    fn enter_never_reconnects_a_prod_desktop(cx: &mut TestAppContext) {
        let (rdp, _, cx) = connected(cx);
        cx.update(|_, cx| rdp.update(cx, |v, _| v.prod = true));
        ended(&rdp, cx);
        for (key, there) in [("enter", false), ("r", true)] {
            cx.update(|_, cx| rdp.update(cx, |v, _| v.ended_guard.age_for_test()));
            cx.simulate_keystrokes(key);
            cx.run_until_parked();
            assert_eq!(on_card(&rdp, cx), there, "{key}");
        }
    }

    /// The tab's menu and "Reconnect this tab" do it, too.
    #[gpui::test]
    fn reconnect_works_on_an_ended_desktop(cx: &mut TestAppContext) {
        let (rdp, _, cx) = connected(cx);
        ended(&rdp, cx);
        cx.update(|_, cx| rdp.update(cx, |v, cx| v.reconnect(cx)));
        cx.run_until_parked();
        assert!(on_card(&rdp, cx));
        assert!(
            cx.update(|window, cx| rdp.read(cx).card_focus_for_test(window, cx))
                .is_some()
        );
    }

    /// BUG-328 (Dot, xrdp): the tab was resized, disconnected and connected again: the new desktop was drawn into the
    /// tiles of the old one, small at the top left. The new connection counts its sizes from the start.
    #[gpui::test]
    fn the_next_connection_draws_nothing_of_the_last_one(cx: &mut TestAppContext) {
        let (rdp, _, cx) = connected(cx);
        let desktop = |w, h| {
            let mut fb = myxterm_rdp::Framebuffer::default();
            fb.resize(w, h).unwrap();
            fb
        };
        for how in ["ended", "reconnect"] {
            cx.update(|_, cx| {
                rdp.update(cx, |v, cx| {
                    let draw = |v: &mut RdpView, mut fb: myxterm_rdp::Framebuffer| {
                        v.connected_for_test(fb.width(), fb.height());
                        tiles::upload(
                            &mut fb,
                            &mut v.tiles,
                            &mut v.retired,
                            &mut v.uploaded,
                            false,
                        );
                        let (w, h) = (v.tiles.iter()).fold((0, 0), |m, t| {
                            (m.0.max(t.rect.right()), m.1.max(t.rect.bottom()))
                        });
                        assert_eq!(
                            (w, h),
                            (u32::from(fb.width()), u32::from(fb.height())),
                            "{how}"
                        );
                    };
                    draw(v, desktop(640, 480));
                    let drawn = v.tiles.len();
                    if how == "ended" {
                        v.took(vec![Update::Exited(None)], cx);
                    } else {
                        v.reconnect(cx);
                    }
                    assert_eq!(v.retired.len(), drawn, "{how}: dropped from the atlas");
                    draw(v, desktop(1280, 720));
                    v.took(vec![Update::Exited(None)], cx);
                });
            });
            cx.run_until_parked();
            assert!(cx.update(|_, cx| rdp.read(cx).retired.is_empty()), "{how}");
        }
    }

    /// Dot, WIN-8E79FC2A A2: an edited session reached an open tab only as its name and environment, so Reconnect
    /// dialled the old settings. A running connection keeps what it was made with.
    #[gpui::test]
    fn reconnect_uses_the_edited_session(cx: &mut TestAppContext) {
        let (rdp, _, cx) = connected(cx);
        let mut e = cx.update(|_, cx| rdp.read(cx).entry.clone());
        let was = cx.update(|_, cx| rdp.read(cx).address());
        e.name = "renamed".into();
        e.host = "192.0.2.99".into();
        e.user = Some("other".into());
        e.desktop.play_sound = !e.desktop.play_sound;
        cx.update(|_, cx| {
            rdp.update(cx, |v, cx| {
                v.password.update(cx, |p, cx| p.set_for_test("typed", cx));
                v.set_entry(&e, cx);
                assert_eq!(v.title(), "renamed");
                assert_eq!(v.address(), was, "the live connection keeps its identity");
                assert_ne!(v.play_sound, e.desktop.play_sound);
                v.reconnect(cx);
                assert_eq!(v.address(), "192.0.2.99:3389");
                assert_eq!(v.play_sound, e.desktop.play_sound);
                assert_eq!(v.user.read(cx).text(), "other");
                assert!(
                    v.password.read(cx).is_empty(),
                    "typed for the other computer"
                );
                assert_eq!(*v.endpoint(), Endpoint::of(&e));
                // On the card an edit counts at once; an option alone keeps what was typed.
                v.password.update(cx, |p, cx| p.set_for_test("typed", cx));
                e.desktop.legacy_graphics = true;
                v.set_entry(&e, cx);
                assert!(v.legacy_graphics && !v.password.read(cx).is_empty());
            });
        });
    }

    /// BUG-315: a session edited to lead elsewhere took PROD off the tab that was still on the PROD computer. The new
    /// computer is asked for without it.
    #[gpui::test]
    fn a_session_that_leads_elsewhere_takes_no_prod_off_a_running_connection(
        cx: &mut TestAppContext,
    ) {
        let (rdp, _, cx) = connected(cx);
        let mut e = cx.update(|_, cx| rdp.read(cx).entry.clone());
        cx.update(|_, cx| {
            rdp.update(cx, |v, cx| {
                for (env, prod) in [("prod", true), ("lab", false), ("prod", true)] {
                    e.environment = Some(env.into());
                    v.set_entry(&e, cx);
                    assert_eq!(v.is_prod(), prod, "the same computer");
                }
                e.environment = Some("lab".into());
                e.host = "192.0.2.99".into();
                for _ in 0..2 {
                    v.set_entry(&e, cx);
                    assert!(v.is_prod());
                    assert_eq!(v.environment().as_deref(), Some("prod"));
                }
                v.reconnect(cx);
                assert_eq!(v.address(), "192.0.2.99:3389");
                assert!(!v.is_prod());
                assert_eq!(v.environment().as_deref(), Some("lab"));
            });
        });
    }

    /// Review GHSA-46cm R4, S1: after a refused release Reconnect showed the card of the old computer.
    #[gpui::test]
    fn an_attempt_that_an_edit_ended_reconnects_to_the_new_computer(cx: &mut TestAppContext) {
        let (rdp, _, cx) = connected(cx);
        let mut e = cx.update(|_, cx| rdp.read(cx).entry.clone());
        e.host = "192.0.2.99".into();
        cx.update(|_, cx| {
            rdp.update(cx, |v, cx| {
                v.set_entry(&e, cx);
                assert_ne!(v.address(), "192.0.2.99:3389");
                v.vault_failed("the session changed meanwhile".into(), cx);
                assert!(matches!(v.phase, Phase::Ended { error: true, .. }));
                assert_eq!(v.address(), "192.0.2.99:3389");
            });
        });
    }

    /// Review GHSA-46cm R5, S4: Cancel on a certificate's card showed the sign-in for the old computer.
    #[gpui::test]
    fn leaving_a_certificate_shows_the_computer_the_session_leads_to_now(cx: &mut TestAppContext) {
        let (rdp, _, cx) = connected(cx);
        let mut e = cx.update(|_, cx| rdp.read(cx).entry.clone());
        e.host = "192.0.2.99".into();
        cx.update(|_, cx| {
            rdp.update(cx, |v, cx| {
                v.password.update(cx, |p, cx| p.set_for_test("typed", cx));
                v.set_entry(&e, cx);
                v.end_attempt();
                assert_ne!(v.address(), "192.0.2.99:3389");
                v.leave_certificate(cx);
                assert!(matches!(v.phase, Phase::Card));
                assert_eq!(v.address(), "192.0.2.99:3389");
                assert!(v.password.read(cx).is_empty());
            });
        });
    }

    /// Review GHSA-46cm R5: Connect pressed while an edit waits shows the new computer and dials nothing.
    #[gpui::test]
    fn connect_is_for_the_computer_the_card_shows(cx: &mut TestAppContext) {
        let (rdp, _, cx) = connected(cx);
        let mut e = cx.update(|_, cx| rdp.read(cx).entry.clone());
        e.host = "192.0.2.99".into();
        cx.update(|window, cx| {
            rdp.update(cx, |v, cx| {
                v.set_entry(&e, cx);
                v.end_attempt();
                v.phase = Phase::Card;
                v.connect(window, cx);
                assert_eq!(v.address(), "192.0.2.99:3389");
                assert!(matches!(v.phase, Phase::Card) && v.client.is_none());
                assert!(v.card_error.is_none());
            });
        });
    }

    /// Review GHSA-46cm R4, S3: a session that became SSH gave the open tab its host and login, to be sent by RDP.
    #[gpui::test]
    fn a_session_of_another_protocol_leaves_the_tab_where_it_is(cx: &mut TestAppContext) {
        let (rdp, _, cx) = connected(cx);
        let mut e = cx.update(|_, cx| rdp.read(cx).entry.clone());
        let was = cx.update(|_, cx| (rdp.read(cx).address(), rdp.read(cx).endpoint().clone()));
        e.kind = myxterm_sessions::Kind::Ssh;
        e.name = "renamed".into();
        e.host = "192.0.2.99".into();
        e.credential = Some("ssh-login".into());
        cx.update(|_, cx| {
            rdp.update(cx, |v, cx| {
                v.set_entry(&e, cx);
                v.reconnect(cx);
                assert_eq!(v.title(), "renamed");
                assert_eq!((v.address(), v.endpoint().clone()), was);
                assert_ne!(v.entry.credential, e.credential);
            });
        });
    }

    /// Issue #354: the session's own answer wins over the app setting.
    #[test]
    fn a_session_decides_its_own_sharpness() {
        assert_eq!(super::sharp_for(Some(true)), RdpSharp::Always);
        assert_eq!(super::sharp_for(Some(false)), RdpSharp::Never);
        assert_eq!(super::sharp_for(None), super::sharp());
    }

    /// Issue #288: a session with keep-alive nudges an idle desktop once per wake, and leaves it alone right after
    /// the user's own input or while a button is held. Off by default: no session sets it unless asked.
    #[gpui::test]
    fn keep_alive_nudges_only_an_idle_desktop(cx: &mut TestAppContext) {
        let (rdp, _, cx) = connected(cx);
        let every = std::time::Duration::from_secs(240);
        let tick = |rdp: &Entity<RdpView>, cx: &mut VisualTestContext| {
            cx.update(|_, cx| rdp.update(cx, |v, cx| v.keep_alive_tick(every, cx)));
        };
        assert_eq!(
            cx.update(|_, cx| rdp.read(cx).keep_alive),
            None,
            "off by default"
        );
        sent(&rdp, cx);
        cx.update(|_, cx| rdp.update(cx, |v, _| v.last_sent = None));
        tick(&rdp, cx);
        let s = sent(&rdp, cx);
        assert_eq!(s.len(), 2, "{s:?}");
        assert!(
            s.iter().all(|c| c.starts_with("MouseMove")),
            "pointer moves only: {s:?}"
        );
        assert!(
            s[1].contains("x: 640") && s[1].contains("y: 360"),
            "back to the centre: {s:?}"
        );
        tick(&rdp, cx);
        assert!(
            sent(&rdp, cx).is_empty(),
            "the nudge itself counts as input for the next interval"
        );
        cx.update(|_, cx| {
            rdp.update(cx, |v, _| {
                v.last_sent = None;
                v.buttons = 1;
            })
        });
        tick(&rdp, cx);
        assert!(sent(&rdp, cx).is_empty(), "never during a drag");
        assert_eq!(cx.update(|_, cx| rdp.read(cx).keep_alive_nudges), 1);
    }

    #[gpui::test]
    fn the_first_click_captures_and_is_delivered(cx: &mut TestAppContext) {
        let (rdp, _, cx) = connected(cx);
        assert!(!captured(&rdp, cx));
        click_desktop(&rdp, cx);
        assert!(captured(&rdp, cx), "the click took the keyboard");
        let s = sent(&rdp, cx);
        assert!(s.iter().any(|c| c.starts_with("MouseMove")), "{s:?}");
        assert!(
            s.iter().any(|c| c.contains("MouseButton")
                && c.contains("button: 0")
                && c.contains("down: true")),
            "the capturing click is delivered: {s:?}"
        );
        assert!(
            s.iter()
                .any(|c| c.contains("MouseButton") && c.contains("down: false")),
            "{s:?}"
        );
    }

    /// BUG-241: the Enter that gives the desktop the keyboard, held a moment longer, isn't typed there.
    #[gpui::test]
    fn the_held_enter_that_captures_types_nothing(cx: &mut TestAppContext) {
        let (rdp, _, cx) = connected(cx);
        for marked in [true, false] {
            cx.update(|_, cx| rdp.update(cx, |v, cx| v.release_keyboard(cx)));
            sent(&rdp, cx);
            crate::held_key::hold("enter", marked, cx);
            assert!(cx.update(|_, cx| rdp.read(cx).captured));
            let s = sent(&rdp, cx);
            assert!(
                !s.iter().any(|c| c.contains("scancode: 28")),
                "{marked} {s:?}"
            );
            cx.simulate_keystrokes("enter");
            assert!(!sent(&rdp, cx).is_empty(), "a new press");
            cx.simulate_event(KeyUpEvent {
                keystroke: Keystroke::parse("enter").expect("key"),
            });
        }
    }

    #[gpui::test]
    fn captured_keys_go_to_the_remote_and_the_release_chord_does_not(cx: &mut TestAppContext) {
        let (rdp, _, cx) = connected(cx);
        click_desktop(&rdp, cx);
        sent(&rdp, cx);
        cx.simulate_keystrokes("enter");
        let s = sent(&rdp, cx);
        assert!(
            s.iter()
                .any(|c| c.contains("scancode: 28") && c.contains("down: true")),
            "{s:?}"
        );
        // Esc belongs to the remote (RDP_EMBED_R1 Q4), with the character Windows reports for it too.
        for key_char in [None, Some("\u{1b}".to_string())] {
            let keystroke = Keystroke {
                key_char,
                ..Keystroke::parse("escape").expect("key")
            };
            cx.simulate_event(KeyDownEvent {
                keystroke: keystroke.clone(),
                is_held: false,
                prefer_character_input: false,
            });
            cx.simulate_event(KeyUpEvent { keystroke });
            assert!(captured(&rdp, cx), "Esc keeps the keyboard");
            let s = sent(&rdp, cx);
            assert!(
                s.iter()
                    .any(|c| c.contains("scancode: 1,") && c.contains("down: true")),
                "{s:?}"
            );
        }
        let chord = if cfg!(target_os = "macos") {
            "cmd-;"
        } else {
            "ctrl-shift-space"
        };
        cx.simulate_keystrokes(chord);
        assert!(!captured(&rdp, cx), "the chord releases");
        let s = sent(&rdp, cx);
        assert!(
            s.iter()
                .all(|c| c.contains("down: false") || c.contains("ReleaseAll")),
            "only releases go out for the chord: {s:?}"
        );
        // Released: Enter captures again and is not sent.
        cx.simulate_keystrokes("enter");
        assert!(captured(&rdp, cx));
        assert!(sent(&rdp, cx).is_empty());
    }

    #[gpui::test]
    fn focus_leaving_the_pane_releases(cx: &mut TestAppContext) {
        let (rdp, other, cx) = connected(cx);
        click_desktop(&rdp, cx);
        sent(&rdp, cx);
        cx.update(|window, cx| window.focus(&other, cx));
        cx.run_until_parked();
        assert!(!captured(&rdp, cx));
        assert!(sent(&rdp, cx).iter().any(|c| c.contains("ReleaseAll")));
    }

    #[gpui::test]
    fn the_interceptor_takes_nothing_unless_captured_connected_and_not_composing(
        cx: &mut TestAppContext,
    ) {
        let (rdp, _, cx) = connected(cx);
        let enter = Keystroke {
            modifiers: gpui::Modifiers::none(),
            key: "enter".into(),
            key_char: None,
        };
        let take = |cx: &mut VisualTestContext| {
            let k = enter.clone();
            cx.update(|window, cx| rdp.update(cx, |v, cx| v.intercept(&k, window, cx)))
        };
        assert!(!take(cx), "not captured");
        click_desktop(&rdp, cx);
        assert!(take(cx), "captured and connected");
        cx.update(|_, cx| rdp.update(cx, |v, _| v.marked = Some("x".into())));
        assert!(!take(cx), "a composition owns the keys");
        cx.update(|_, cx| {
            rdp.update(cx, |v, _| {
                v.marked = None;
                v.phase = Phase::Connecting(Stage::Connecting);
            })
        });
        assert!(!take(cx), "not connected");
    }

    #[gpui::test]
    fn hiding_the_tab_drops_the_tiles_and_releases(cx: &mut TestAppContext) {
        let (rdp, _, cx) = connected(cx);
        click_desktop(&rdp, cx);
        let mut fb = myxterm_rdp::Framebuffer::default();
        fb.resize(256, 256).unwrap();
        cx.update(|_, cx| {
            rdp.update(cx, |v, _| {
                v.add_tile_for_test(
                    &fb,
                    Rect {
                        x: 0,
                        y: 0,
                        w: 256,
                        h: 256,
                    },
                )
            })
        });
        cx.update(|window, cx| rdp.update(cx, |v, cx| v.set_visible(false, window, cx)));
        cx.run_until_parked();
        assert!(!captured(&rdp, cx));
        assert!(cx.update(|_, cx| rdp.read(cx).tiles.is_empty()));
        assert!(sent(&rdp, cx).iter().any(|c| c.contains("ReleaseAll")));
    }
}

#[cfg(test)]
mod pointer_tests {
    use super::cursor_for;
    use gpui::CursorStyle;
    use myxterm_rdp::proto::PointerShape as P;

    /// Issue #324: the remote pointer's shape becomes the matching local cursor; shapes without one show the arrow.
    #[test]
    fn remote_pointer_shapes_map_to_local_cursors() {
        assert_eq!(cursor_for(P::Arrow), CursorStyle::Arrow);
        assert_eq!(cursor_for(P::Text), CursorStyle::IBeam);
        assert_eq!(cursor_for(P::Hand), CursorStyle::PointingHand);
        assert_eq!(cursor_for(P::ResizeLeftRight), CursorStyle::ResizeLeftRight);
        assert_eq!(cursor_for(P::ResizeUpDown), CursorStyle::ResizeUpDown);
        assert_eq!(
            cursor_for(P::ResizeNwSe),
            CursorStyle::ResizeUpLeftDownRight
        );
        assert_eq!(
            cursor_for(P::ResizeNeSw),
            CursorStyle::ResizeUpRightDownLeft
        );
        assert_eq!(cursor_for(P::Move), CursorStyle::Arrow);
        assert_eq!(cursor_for(P::Hidden), CursorStyle::Arrow);
    }
}
