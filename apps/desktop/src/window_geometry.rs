//! The main window's size, position and maximized / full-screen state across runs (issue #212, BUG-102).
//!
//! - Kept in `window.toml` in the data folder (`myxterm-paths`, so portable copies keep it beside the program and the
//!   Store build in its own folder). View state only: no hosts, no secrets. Demo mode and `MYXTERM_WINDOW` (layout
//!   checks) neither read nor write it.
//! - Written about a second after the window stops moving or resizing (each change restarts the wait; nothing runs
//!   while the window is still), off the UI thread, and once more at quit if a change is still waiting.
//! - The bounds saved are the window's normal ("restore") bounds; a maximized or full-screen window is saved as that
//!   state plus the bounds it returns to. A minimized window is never saved: it reopens as it was before.
//! - At start the saved bounds are checked against the displays connected now: a display that is gone, or a window
//!   whose title bar would be out of reach, opens centred on the primary display; a window larger than its display is
//!   shrunk to fit. A damaged or unreadable file means the default window, never an error.
//! - Without a record the window opens centred on the primary display at 1180x760, or at 90 % of the room there if
//!   that is smaller (issue #221: on a 1366x768 screen at 125 % the old size filled the screen and the Windows title
//!   bar ended up above its top edge, so the window could not be moved, resized or closed). On Windows the title bar
//!   and frame lie outside the bounds GPUI reports, so room is kept for them ([`Chrome`]); Linux gets the same room.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::time::Duration;

/// The window opens at this size without a saved one (or `MYXTERM_WINDOW`).
pub const DEFAULT_SIZE: (f32, f32) = (1180.0, 760.0);
/// The window's minimum size (`WindowOptions::window_min_size`); a saved size below it is not ours.
pub const MIN_SIZE: (f32, f32) = (480.0, 300.0);
const MAX_SIDE: f32 = 10_000.0;
/// Coordinates further out than this are damage, not a monitor arrangement.
const MAX_COORD: f32 = 100_000.0;
/// So much of the window's top edge must lie on a display for the window to be reachable there (dragged back by
/// its title bar); less and the window opens centred on the primary display instead.
const REACH_W: f32 = 120.0;
const REACH_H: f32 = 40.0;
/// A window may sit this far above the area it is checked against (rounding, a title bar a little shorter than
/// [`Chrome::OS_TITLE_BAR`]) and still count as reachable.
const REACH_SLACK: f32 = 8.0;
/// Quiet time after the last move or resize before the file is written.
const WRITE_DELAY: Duration = Duration::from_millis(1000);
const FILE: &str = "window.toml";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum Mode {
    #[default]
    Normal,
    Maximized,
    Fullscreen,
}

/// A rectangle in logical pixels, in the platform's window coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    fn right(&self) -> f32 {
        self.x + self.w
    }
    fn bottom(&self) -> f32 {
        self.y + self.h
    }
}

/// What `window.toml` holds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Saved {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    #[serde(default)]
    pub mode: Mode,
    /// The display the window was on (the platform's stable display id), if it reported one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display: Option<String>,
}

impl Saved {
    fn rect(&self) -> Rect {
        Rect {
            x: self.x,
            y: self.y,
            w: self.width,
            h: self.height,
        }
    }

    fn valid(&self) -> bool {
        valid_rect(self.rect())
    }
}

fn valid_rect(r: Rect) -> bool {
    [r.x, r.y, r.w, r.h].iter().all(|v| v.is_finite())
        && r.x.abs() <= MAX_COORD
        && r.y.abs() <= MAX_COORD
        && (MIN_SIZE.0..=MAX_SIDE).contains(&r.w)
        && (MIN_SIZE.1..=MAX_SIDE).contains(&r.h)
}

/// `window.toml` as text. `None` (the default window) for anything that isn't a whole, sane record.
pub fn parse(text: &str) -> Option<Saved> {
    toml::from_str::<Saved>(text).ok().filter(Saved::valid)
}

pub fn to_text(s: &Saved) -> String {
    format!(
        "# MyXterm window size and position (rewritten when the window moves)\n\n{}",
        toml::to_string(s).unwrap_or_default()
    )
}

/// A connected display: its stable id (if the platform has one) and the area windows may use (the work area: no
/// menu bar, Dock or taskbar, where the platform reports it).
#[derive(Debug, Clone, PartialEq)]
pub struct Screen {
    pub id: Option<String>,
    pub visible: Rect,
}

/// What the OS draws around the bounds GPUI reports and takes: on Windows the bounds are the client area and the
/// title bar and frame lie outside them (Linux with server-side decorations is treated the same: a little extra room
/// is harmless); on macOS the bounds are the whole window.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Chrome {
    pub top: f32,
    pub side: f32,
    pub bottom: f32,
}

impl Chrome {
    pub const NONE: Chrome = Chrome {
        top: 0.0,
        side: 0.0,
        bottom: 0.0,
    };
    /// A title bar of about 31 logical px plus the resize frame (Windows 10/11; GNOME and KDE title bars are in the
    /// same range). Generous on purpose: a few px lower is harmless, a title bar above the screen is not (#221).
    pub const OS_TITLE_BAR: Chrome = Chrome {
        top: 32.0,
        side: 8.0,
        bottom: 8.0,
    };

    /// This build's platform.
    pub fn platform() -> Chrome {
        if cfg!(target_os = "macos") {
            Chrome::NONE
        } else {
            Chrome::OS_TITLE_BAR
        }
    }
}

/// Where the window opens.
#[derive(Debug, Clone, PartialEq)]
pub struct Placement {
    /// Index into the screens given to [`place`]; `None` only when there are none.
    pub screen: Option<usize>,
    /// The normal bounds (for a maximized or full-screen window: the ones it returns to).
    pub bounds: Rect,
    pub mode: Mode,
}

/// The part of `area` the window's own bounds may cover, so its title bar and frame stay on the display.
fn inner(area: Rect, chrome: Chrome) -> Rect {
    Rect {
        x: area.x + chrome.side,
        y: area.y + chrome.top,
        w: (area.w - 2.0 * chrome.side).max(1.0),
        h: (area.h - chrome.top - chrome.bottom).max(1.0),
    }
}

/// `size` shrunk to fit `area`, centred in it.
fn centred(size: (f32, f32), area: Rect) -> Rect {
    let (w, h) = (size.0.min(area.w), size.1.min(area.h));
    Rect {
        x: area.x + (area.w - w) / 2.0,
        y: area.y + (area.h - h) / 2.0,
        w,
        h,
    }
}

/// The first-start size on a display with this usable area (issue #221): [`DEFAULT_SIZE`], but at most 90 % of the
/// area so the window is visibly a window with its title bar on screen, never below [`MIN_SIZE`] unless the area
/// itself is smaller.
pub fn default_size(area: Rect) -> (f32, f32) {
    let side = |default: f32, min: f32, room: f32| default.min(room * 0.9).max(min).min(room);
    (
        side(DEFAULT_SIZE.0, MIN_SIZE.0, area.w),
        side(DEFAULT_SIZE.1, MIN_SIZE.1, area.h),
    )
}

/// Whether the window's top edge (its title bar) is on `area` far enough to grab it.
fn reachable(r: Rect, area: Rect) -> bool {
    let overlap = r.right().min(area.right()) - r.x.max(area.x);
    overlap >= REACH_W.min(r.w) && r.y >= area.y - REACH_SLACK && r.y <= area.bottom() - REACH_H
}

/// `r` shrunk to fit `area` and moved just enough to lie inside it.
fn fit(r: Rect, area: Rect) -> Rect {
    let (w, h) = (r.w.min(area.w), r.h.min(area.h));
    Rect {
        x: r.x.clamp(area.x, area.right() - w),
        y: r.y.clamp(area.y, area.bottom() - h),
        w,
        h,
    }
}

/// Where the window opens, given what was saved (or `MYXTERM_WINDOW`'s size as `requested`) and the displays
/// connected now. `chrome`: [`Chrome::platform`].
pub fn place(
    saved: Option<&Saved>,
    requested: Option<(f32, f32)>,
    screens: &[Screen],
    primary: Option<usize>,
    chrome: Chrome,
) -> Placement {
    let primary = primary
        .filter(|&i| i < screens.len())
        .or((!screens.is_empty()).then_some(0));
    // A display that reports no usable area can't size a window: the window keeps its size at 0,0 then.
    let area = |i: usize| {
        let v = screens[i].visible;
        (v.w.is_finite() && v.h.is_finite() && v.w >= 1.0 && v.h >= 1.0).then(|| inner(v, chrome))
    };
    let primary_area = primary.and_then(area);
    let on_primary = |size: (f32, f32), mode: Mode| Placement {
        screen: primary,
        bounds: match primary_area {
            Some(a) => centred(size, a),
            None => Rect {
                x: 0.0,
                y: 0.0,
                w: size.0,
                h: size.1,
            },
        },
        mode,
    };
    if let Some(size) = requested {
        return on_primary(size, Mode::Normal);
    }
    let Some(s) = saved.filter(|s| s.valid()) else {
        let size = primary_area.map_or(DEFAULT_SIZE, default_size);
        return on_primary(size, Mode::Normal);
    };
    let r = s.rect();
    // The display it was on, if that one is still connected; otherwise any display it is reachable on (the same
    // monitor can come back under another id).
    let same = s
        .display
        .as_ref()
        .and_then(|id| screens.iter().position(|sc| sc.id.as_ref() == Some(id)));
    let on = |i: usize| area(i).filter(|a| reachable(r, *a)).map(|a| (i, a));
    let target = match same {
        Some(i) => on(i),
        None => (0..screens.len()).find_map(on),
    };
    let mut p = match target {
        Some((i, a)) => Placement {
            screen: Some(i),
            bounds: fit(r, a),
            mode: s.mode,
        },
        None => on_primary((s.width, s.height), s.mode),
    };
    // BUG-125: a maximized or full-screen record whose bounds to return to fill the whole display is one written on
    // X11 before this fix (the maximized frame saved as the normal bounds; often at 0,0, so not reachable and placed
    // on the primary); Restore would give a window as big as the maximized one. It returns to the default size.
    if let Some(a) = p.screen.and_then(area) {
        if s.mode != Mode::Normal && same_size(p.bounds, a) {
            p.bounds = centred(default_size(a), a);
        }
        // BUG-127: macOS (no chrome: the bounds are the whole window). A normal record exactly the size of the
        // display's visible frame is a zoomed window saved before this fix (GPUI reported it as windowed at the
        // zoomed frame); opened at that size, AppKit had no other size for Zoom to return to. It opens zoomed and
        // returns to the default size. A larger window from a display that got smaller is shrunk as before.
        if chrome == Chrome::NONE && s.mode == Mode::Normal && same_size(r, a) {
            p.mode = Mode::Maximized;
            p.bounds = centred(default_size(a), a);
        }
    }
    p
}

/// The window's minimum size in OS px at interface size `u` (issue #347): the layout never gets less than
/// [`MIN_SIZE`] layout px. `WindowOptions::window_min_size` takes layout px and the platform decorator multiplies it
/// by `u` the same way. At 100 % exactly [`MIN_SIZE`].
pub fn min_size(u: f32) -> (f32, f32) {
    if u == 1.0 {
        MIN_SIZE
    } else {
        (MIN_SIZE.0 * u, MIN_SIZE.1 * u)
    }
}

/// The size a window of `area_size` may take on a display, its title bar and frame kept on it (OS px).
pub fn room(area_size: (f32, f32), chrome: Chrome) -> (f32, f32) {
    let r = inner(
        Rect {
            x: 0.0,
            y: 0.0,
            w: area_size.0,
            h: area_size.1,
        },
        chrome,
    );
    (r.w, r.h)
}

/// Design review M4: a window smaller than `min` grows to it, but never past `room` (the display) and never
/// smaller than it is. `None` when nothing changes. Any one unit, as long as all three are in it.
pub fn grown(now: (f32, f32), min: (f32, f32), room: Option<(f32, f32)>) -> Option<(f32, f32)> {
    let side = |now: f32, min: f32, room: Option<f32>| {
        let want = now.max(min);
        room.map_or(want, |r| want.min(r)).max(now)
    };
    let w = side(now.0, min.0, room.map(|r| r.0));
    let h = side(now.1, min.1, room.map(|r| r.1));
    (w > now.0 || h > now.1).then_some((w, h))
}

/// [`place`]'s answer with the window grown to `min` (OS px, [`min_size`]) where it is smaller, within its display,
/// and moved back onto it if growing pushed it off (review M4: a window saved at 100 % and restored at 200 %). At
/// 100 % this changes nothing: a saved or requested size is never below [`MIN_SIZE`], and one fitted to a smaller
/// display stays fitted.
pub fn at_least(
    mut p: Placement,
    min: (f32, f32),
    screens: &[Screen],
    chrome: Chrome,
) -> Placement {
    let area = p
        .screen
        .and_then(|i| screens.get(i))
        .map(|s| s.visible)
        .filter(|v| v.w.is_finite() && v.h.is_finite() && v.w >= 1.0 && v.h >= 1.0)
        .map(|v| inner(v, chrome));
    let b = p.bounds;
    if let Some((w, h)) = grown((b.w, b.h), min, area.map(|a| (a.w, a.h))) {
        let r = Rect { w, h, ..b };
        p.bounds = match area {
            Some(a) => fit(r, a),
            None => r,
        };
    }
    p
}

/// Where several windows open that were saved together (issue #342), as [`place`] and [`at_least`] put one: those that
/// would cover one of the others exactly, such as all that were on a display that is gone, go down and to the right.
/// `taken`: where the main window is.
pub fn place_all(
    saved: &[Option<Saved>],
    taken: Option<(f32, f32)>,
    screens: &[Screen],
    primary: Option<usize>,
    chrome: Chrome,
    min: (f32, f32),
) -> Vec<Placement> {
    const STEP: f32 = 32.0;
    let mut at: Vec<(f32, f32)> = taken.into_iter().collect();
    (saved.iter())
        .map(|s| {
            let p = place(s.as_ref(), None, screens, primary, chrome);
            let mut p = at_least(p, min, screens, chrome);
            let area = (p.screen.and_then(|i| screens.get(i))).map(|s| inner(s.visible, chrome));
            for _ in 0..saved.len() {
                let b = p.bounds;
                if !(at.iter()).any(|(x, y)| (x - b.x).abs() < 2.0 && (y - b.y).abs() < 2.0) {
                    break;
                }
                let moved = Rect {
                    x: b.x + STEP,
                    y: b.y + STEP,
                    ..b
                };
                p.bounds = area.map_or(moved, |a| fit(moved, a));
            }
            at.push((p.bounds.x, p.bounds.y));
            p
        })
        .collect()
}

/// The displays connected now, and which is the primary one.
pub fn screens(cx: &gpui::App) -> (Vec<Screen>, Option<usize>) {
    let displays = cx.displays();
    let primary = cx.primary_display().map(|d| d.id());
    let screens = (displays.iter())
        .map(|d| {
            let v = d.visible_bounds();
            Screen {
                id: d.uuid().ok().map(|u| u.to_string()),
                visible: Rect {
                    x: v.origin.x.as_f32(),
                    y: v.origin.y.as_f32(),
                    w: v.size.width.as_f32(),
                    h: v.size.height.as_f32(),
                },
            }
        })
        .collect();
    let primary = displays.iter().position(|d| Some(d.id()) == primary);
    (screens, primary)
}

/// What a window is opened with for `p`, and the state to ask for once it is on screen ([`open_mode`]).
pub fn to_open(p: &Placement, cx: &gpui::App) -> (gpui::WindowBounds, Option<Mode>) {
    use gpui::{point, px, size};
    let b = gpui::Bounds::new(
        point(px(p.bounds.x), px(p.bounds.y)),
        size(px(p.bounds.w), px(p.bounds.h)),
    );
    let (mode, later) = open_mode(p.mode, cx.compositor_name() == "X11");
    let bounds = match mode {
        Mode::Normal => gpui::WindowBounds::Windowed(b),
        Mode::Maximized => gpui::WindowBounds::Maximized(b),
        Mode::Fullscreen => gpui::WindowBounds::Fullscreen(b),
    };
    (bounds, later)
}

/// What the platform reports for the window now.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Reported {
    Windowed(Rect),
    Maximized(Rect),
    Fullscreen(Rect),
}

/// The record for what the window reports now, given the last one. `None`: nothing to record (a minimized or
/// half-created window reports sizes that aren't a place to come back to).
pub fn record(prev: Option<&Saved>, now: Reported, display: Option<String>) -> Option<Saved> {
    let saved = |r: Rect, mode: Mode, display: Option<String>| Saved {
        x: r.x,
        y: r.y,
        width: r.w,
        height: r.h,
        mode,
        display,
    };
    match now {
        Reported::Windowed(r) => valid_rect(r).then(|| saved(r, Mode::Normal, display)),
        Reported::Maximized(r) | Reported::Fullscreen(r) => {
            let mode = if matches!(now, Reported::Maximized(_)) {
                Mode::Maximized
            } else {
                Mode::Fullscreen
            };
            // The bounds to return to: the last normal ones we saw (X11 reports the maximized size here, not the
            // restore size), else what the platform says.
            match prev.filter(|p| p.valid()) {
                Some(p) => Some(saved(p.rect(), mode, display.or_else(|| p.display.clone()))),
                None => valid_rect(r).then(|| saved(r, mode, display)),
            }
        }
    }
}

/// How many normal bounds the tracker remembers on X11 and macOS ([`restore_bounds`]).
const NORMALS: usize = 8;
/// Normal bounds held at least this long count as a place the window rested, not a step of an animation (macOS
/// animates Zoom through a series of sizes, each reported).
const SETTLED: Duration = Duration::from_millis(150);

/// Whether the platform reports the bounds a maximized window returns to (BUG-125, BUG-127).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    /// Windows (GetWindowPlacement) and Wayland: a maximized window reports the bounds it returns to.
    Reports,
    /// X11: a maximized window reports its maximized frame, and the size may come before the state.
    X11,
    /// macOS: a zoomed window reports itself windowed at its zoomed frame (GPUI's `window_bounds` never says
    /// Maximized there); full screen reports its restore bounds.
    MacOs,
}

impl Platform {
    pub fn current(compositor: &str) -> Platform {
        if compositor == "X11" {
            Platform::X11
        } else if cfg!(target_os = "macos") {
            Platform::MacOs
        } else {
            Platform::Reports
        }
    }
}

/// Two sizes within a couple of px of each other (a frame and a window that fills it).
fn same_size(a: Rect, b: Rect) -> bool {
    (a.w - b.w).abs() <= 2.0 && (a.h - b.h).abs() <= 2.0
}

/// X11 (BUG-125, QA B28): the bounds a window maximized (or full screen) into `frame` returns to, from the normal
/// bounds seen so far, oldest first. GPUI reports a ConfigureNotify as soon as it comes and the maximized state only
/// when the `_NET_WM_STATE` property changes; xfwm4 sends the new size first, so the moment before the window counts
/// as maximized it reports itself normal at the maximized size. That report is not a place to return to: the newest
/// normal bounds of another size are. macOS (BUG-127): the same, and Zoom animates through a series of sizes, each
/// reported; they are not a place to return to either. So: the bounds the window last rested at (held [`SETTLED`]
/// until the next report or `at`) if they are of another size; else the first of another size reported since then
/// (where a quick series began); else the newest of another size.
pub fn restore_bounds(normals: &[Normal], frame: Rect, at: std::time::Instant) -> Option<Rect> {
    let other = |r: &Rect| valid_rect(*r) && !same_size(*r, frame);
    let held = |i: usize| match normals.get(i + 1) {
        Some(_) => normals[i].held,
        None => at.saturating_duration_since(normals[i].at) >= SETTLED,
    };
    let rest = (0..normals.len()).rev().find(|&i| held(i));
    if let Some(i) = rest
        && other(&normals[i].r)
    {
        return Some(normals[i].r);
    }
    let since = rest.map_or(0, |i| i + 1);
    normals[since..]
        .iter()
        .map(|n| n.r)
        .find(other)
        .or_else(|| normals.iter().rev().map(|n| n.r).find(other))
}

/// Normal bounds the tracker saw ([`restore_bounds`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Normal {
    pub r: Rect,
    /// When they were reported.
    pub at: std::time::Instant,
    /// Held [`SETTLED`] or longer until the next report (false while they are the newest).
    pub held: bool,
}

/// Adds the bounds reported at `at`. Of a quick series (none held) only the first and the newest are kept, so a
/// long animation can't push the bounds the window rested at out of the [`NORMALS`] kept.
fn push_normal(normals: &mut Vec<Normal>, r: Rect, at: std::time::Instant) {
    if let Some(last) = normals.last_mut() {
        last.held = at.saturating_duration_since(last.at) >= SETTLED;
    }
    let n = normals.len();
    if n >= 2 && !normals[n - 1].held && !normals[n - 2].held {
        normals.pop();
    }
    if normals.len() == NORMALS {
        normals.remove(0);
    }
    normals.push(Normal { r, at, held: false });
}

/// Where `window.toml` lives; `None` = nothing is read or written in this run.
fn path() -> Option<PathBuf> {
    if std::env::var_os("MYXTERM_DEMO").is_some() || std::env::var_os("MYXTERM_WINDOW").is_some() {
        return None;
    }
    path_in(myxterm_paths::layout())
}

/// `window.toml` in `layout`'s config folder (a portable copy: `<exe dir>/data/config/window.toml`).
fn path_in(layout: &myxterm_paths::Layout) -> Option<PathBuf> {
    layout.config_dir().map(|d| d.join(FILE))
}

static LOADED: std::sync::OnceLock<Option<Saved>> = std::sync::OnceLock::new();

/// Reads `window.toml` once, before the window opens. Missing, unreadable or damaged: `None` (the default window).
pub fn load() -> Option<Saved> {
    LOADED.get_or_init(|| read_file(&path()?)).clone()
}

fn read_file(path: &std::path::Path) -> Option<Saved> {
    let bytes = myxterm_paths::store::read(path).ok()??;
    parse(std::str::from_utf8(&bytes).ok()?)
}

/// How the window is asked to open for a saved `mode`, and the state to ask for once it is on screen. X11 window
/// managers ignore a maximize or full-screen request for a window they don't manage yet, and GPUI sends that request
/// before it maps the window: there the window opens normal at its restore bounds and the state follows once it
/// shows (QA B27: a maximized window came back unmaximized on Xfce).
pub fn open_mode(mode: Mode, x11: bool) -> (Mode, Option<Mode>) {
    match mode {
        Mode::Normal => (Mode::Normal, None),
        m if x11 => (Mode::Normal, Some(m)),
        m => (m, None),
    }
}

/// The state [`open_mode`] left for later, handed from `main` to the window's [`Tracker`].
static DEFERRED: std::sync::Mutex<Option<Mode>> = std::sync::Mutex::new(None);

pub fn defer(mode: Option<Mode>) {
    if let Ok(mut d) = DEFERRED.lock() {
        *d = mode;
    }
}

fn write(path: &std::path::Path, s: &Saved) -> std::io::Result<()> {
    myxterm_paths::ensure_writable().map_err(std::io::Error::other)?;
    myxterm_paths::store::write_atomic(path, to_text(s).as_bytes(), false)
}

/// The main window's record while the app runs (owned by the workspace).
pub struct Tracker {
    path: Option<PathBuf>,
    /// The window as last reported (what the next write saves).
    current: Option<Saved>,
    /// What the file holds, as far as this run knows.
    written: Option<Saved>,
    /// The pending write (replaced by every change, so it fires once the window is still).
    task: Option<gpui::Task<()>>,
    /// Maximized / full screen to ask for once the window shows ([`open_mode`]).
    deferred: Option<Mode>,
    /// X11 and macOS: the normal bounds reported lately and when, oldest first ([`restore_bounds`]).
    normals: Vec<Normal>,
}

impl Tracker {
    pub fn new() -> Tracker {
        let path = path();
        let loaded = path.as_ref().and_then(|_| load());
        Tracker {
            path,
            current: loaded.clone(),
            written: loaded,
            task: None,
            deferred: DEFERRED.lock().ok().and_then(|mut d| d.take()),
            normals: Vec::new(),
        }
    }

    /// For a window beside the main one, whose place goes into the last session (issue #342): never writes a file.
    /// `deferred`: what [`open_mode`] left for later.
    pub fn beside(saved: Option<Saved>, deferred: Option<Mode>) -> Tracker {
        Tracker {
            path: None,
            current: saved,
            written: None,
            task: None,
            deferred,
            normals: Vec::new(),
        }
    }

    /// Where the window was last seen.
    pub fn now(&self) -> Option<&Saved> {
        self.current.as_ref()
    }

    /// The record for `now`, reported at `at`. On X11 (maximized or full screen) and macOS (zoomed) the window keeps
    /// the newest normal bounds it rested at that aren't its maximized frame ([`restore_bounds`]); when there are
    /// none, the default size centred in the frame. Elsewhere the platform's report is the record.
    fn next(
        &mut self,
        now: Reported,
        display: Option<String>,
        platform: Platform,
        at: std::time::Instant,
    ) -> Option<Saved> {
        let tracked = match now {
            Reported::Windowed(_) | Reported::Maximized(_) => platform != Platform::Reports,
            Reported::Fullscreen(_) => platform == Platform::X11,
        };
        if !tracked {
            return record(self.current.as_ref(), now, display);
        }
        match now {
            Reported::Windowed(r) => {
                if valid_rect(r) {
                    push_normal(&mut self.normals, r, at);
                }
                record(self.current.as_ref(), now, display)
            }
            Reported::Maximized(frame) | Reported::Fullscreen(frame) => {
                let restore = restore_bounds(&self.normals, frame, at)
                    .or_else(|| {
                        let saved = self.current.as_ref().filter(|s| s.valid())?.rect();
                        (!same_size(saved, frame)).then_some(saved)
                    })
                    .unwrap_or_else(|| centred(default_size(frame), frame));
                let prev = Saved {
                    x: restore.x,
                    y: restore.y,
                    width: restore.w,
                    height: restore.h,
                    mode: Mode::Normal,
                    display: self.current.as_ref().and_then(|s| s.display.clone()),
                };
                record(Some(&prev), now, display)
            }
        }
    }

    /// The window is on screen: asks once for the state [`open_mode`] left for this moment.
    pub fn shown(&mut self, window: &mut gpui::Window) {
        match self.deferred.take() {
            Some(Mode::Maximized) if !window.is_maximized() => window.zoom_window(),
            Some(Mode::Fullscreen) if !window.is_fullscreen() => window.toggle_fullscreen(),
            _ => {}
        }
    }

    /// The window moved, resized, or changed state: remember it and write it once the window is still.
    /// `this` finds the tracker in the owning view (for the delayed write).
    pub fn changed<T: 'static>(
        &mut self,
        window: &gpui::Window,
        cx: &mut gpui::Context<T>,
        this: fn(&mut T) -> &mut Tracker,
    ) {
        if self.path.is_none() || !self.look(window, cx) {
            return;
        }
        if self.current == self.written {
            self.task = None;
            return;
        }
        self.task = Some(cx.spawn(async move |view, cx| {
            cx.background_executor().timer(WRITE_DELAY).await;
            // BUG-109: this task must not drop its own handle (`task = None`) here. Dropping a running task cancels
            // it at its next await, the write below: window.toml was never written by this delayed save. The
            // finished task stays in `task` until the next change replaces it.
            let job = view.update(cx, |v, _| this(v).pending()).ok().flatten();
            let Some((path, s)) = job else { return };
            let result = {
                let s = s.clone();
                cx.background_executor()
                    .spawn(async move { write(&path, &s) })
                    .await
            };
            match result {
                Ok(()) => {
                    let _ = view.update(cx, |v, _| this(v).written = Some(s));
                }
                Err(e) => eprintln!("myxterm: couldn't remember the window size: {e}"),
            }
        }));
    }

    /// Takes down where the window is now; false if there is nothing to take down.
    pub fn look(&mut self, window: &gpui::Window, cx: &gpui::App) -> bool {
        // Minimized, or covered by other windows (macOS reports both as not visible): not recorded now. The window
        // calls this again when it becomes visible, so a change made meanwhile is not lost.
        if !window.visibility().is_visible() {
            return false;
        }
        let rect = |b: gpui::Bounds<gpui::Pixels>| Rect {
            x: b.origin.x.as_f32(),
            y: b.origin.y.as_f32(),
            w: b.size.width.as_f32(),
            h: b.size.height.as_f32(),
        };
        let now = match window.window_bounds() {
            // BUG-127: GPUI's macOS `window_bounds` reports a zoomed window as windowed at its zoomed frame (it never
            // says Maximized there), while `is_maximized` sees the zoom. Recorded as what it is, maximized.
            gpui::WindowBounds::Windowed(b) if window.is_maximized() => {
                Reported::Maximized(rect(b))
            }
            gpui::WindowBounds::Windowed(b) => Reported::Windowed(rect(b)),
            gpui::WindowBounds::Maximized(b) => Reported::Maximized(rect(b)),
            gpui::WindowBounds::Fullscreen(b) => Reported::Fullscreen(rect(b)),
        };
        let display = window
            .display(cx)
            .and_then(|d| d.uuid().ok())
            .map(|u| u.to_string());
        let platform = Platform::current(cx.compositor_name());
        let Some(next) = self.next(now, display, platform, std::time::Instant::now()) else {
            return false;
        };
        self.current = Some(next);
        true
    }

    /// The path and record to write, if the file is behind.
    fn pending(&self) -> Option<(PathBuf, Saved)> {
        let s = self.current.clone()?;
        let path = self.path.clone()?;
        (self.written.as_ref() != Some(&s)).then_some((path, s))
    }

    /// At quit, and when the window closes: writes a change that is still waiting (a small file; the app is closing).
    pub fn flush(&mut self) {
        self.task = None;
        if let Some((path, s)) = self.pending() {
            match write(&path, &s) {
                Ok(()) => self.written = Some(s),
                Err(e) => eprintln!("myxterm: couldn't remember the window size: {e}"),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn near(a: (f32, f32), b: (f32, f32)) -> bool {
        (a.0 - b.0).abs() < 0.01 && (a.1 - b.1).abs() < 0.01
    }

    fn screen(id: &str, x: f32, y: f32, w: f32, h: f32) -> Screen {
        Screen {
            id: Some(id.into()),
            visible: Rect { x, y, w, h },
        }
    }

    fn saved(x: f32, y: f32, w: f32, h: f32, mode: Mode, display: Option<&str>) -> Saved {
        Saved {
            x,
            y,
            width: w,
            height: h,
            mode,
            display: display.map(str::to_string),
        }
    }

    /// Issue #342: windows saved together come back where they were; those whose display is gone don't cover each other.
    #[test]
    fn several_windows_come_back_beside_each_other() {
        let screens = [
            screen("a", 0.0, 0.0, 1920.0, 1080.0),
            screen("b", -1280.0, 0.0, 1280.0, 1024.0),
        ];
        let on = |x, y, d| Some(saved(x, y, 800.0, 600.0, Mode::Normal, Some(d)));
        let all = [
            on(-1200.0, 50.0, "b"),
            on(100.0, 100.0, "a"),
            on(5000.0, 100.0, "gone"),
            on(5000.0, 100.0, "gone"),
            None,
        ];
        let min = MIN_SIZE;
        let p = place_all(&all, None, &screens, Some(0), Chrome::NONE, min);
        assert_eq!(
            (p[0].bounds.x, p[0].bounds.y, p[0].screen),
            (-1200.0, 50.0, Some(1))
        );
        assert_eq!((p[1].bounds.x, p[1].bounds.y), (100.0, 100.0));
        assert_eq!((p[2].bounds.x, p[2].bounds.y), (560.0, 240.0));
        assert_eq!((p[3].bounds.x, p[3].bounds.y), (592.0, 272.0));
        for q in &p {
            let v = screens[q.screen.expect("a display")].visible;
            assert!(q.bounds.x >= v.x && q.bounds.right() <= v.right(), "{q:?}");
            assert!(
                q.bounds.y >= v.y && q.bounds.bottom() <= v.bottom(),
                "{q:?}"
            );
        }
        // Not on the main window either, and never past the display's edge, however many there are.
        let many = vec![on(5000.0, 0.0, "gone"); 30];
        let p = place_all(
            &many,
            Some((560.0, 240.0)),
            &screens,
            Some(0),
            Chrome::NONE,
            min,
        );
        assert_eq!(p[0].bounds.x, 592.0);
        assert!(p.iter().all(|q| q.bounds.bottom() <= 1080.0));
        assert_eq!(
            place_all(&many, None, &[], None, Chrome::NONE, min).len(),
            30
        );
    }

    #[test]
    fn the_file_round_trips_and_damage_means_the_default() {
        let s = saved(100.0, 80.0, 1400.0, 900.0, Mode::Maximized, Some("abc"));
        assert_eq!(parse(&to_text(&s)), Some(s));
        // Older or hand-written files without the optional keys.
        assert_eq!(
            parse("x = 1\ny = 2\nwidth = 800\nheight = 600\n"),
            Some(saved(1.0, 2.0, 800.0, 600.0, Mode::Normal, None))
        );
        for bad in [
            "",
            "not toml at all [",
            "x = 1\ny = 2\nwidth = 800\n",
            "x = 1\ny = 2\nwidth = 800\nheight = 600\nmode = \"minimized\"\n",
            "x = 1\ny = 2\nwidth = 10\nheight = 600\n",
            "x = 1\ny = 2\nwidth = 800\nheight = 1e9\n",
            "x = nan\ny = 2\nwidth = 800\nheight = 600\n",
            "x = inf\ny = 2\nwidth = 800\nheight = 600\n",
            "x = 1e9\ny = 2\nwidth = 800\nheight = 600\n",
            "x = \"left\"\ny = 2\nwidth = 800\nheight = 600\n",
        ] {
            assert_eq!(parse(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn no_saved_window_opens_centred_at_the_default_size() {
        let screens = [screen("a", 0.0, 25.0, 1920.0, 1055.0)];
        let p = place(None, None, &screens, Some(0), Chrome::NONE);
        assert_eq!(p.screen, Some(0));
        assert_eq!(p.mode, Mode::Normal);
        assert_eq!(
            p.bounds,
            Rect {
                x: 370.0,
                y: 172.5,
                w: 1180.0,
                h: 760.0
            }
        );
        // A small screen: the default shrinks to fit.
        let small = [screen("s", 0.0, 0.0, 1024.0, 600.0)];
        let p = place(None, None, &small, Some(0), Chrome::NONE);
        assert!(
            near((p.bounds.w, p.bounds.h), (921.6, 540.0)),
            "{:?}",
            p.bounds
        );
        // No display reported at all (headless): still a window, never a panic.
        let p = place(None, None, &[], None, Chrome::NONE);
        assert_eq!((p.screen, p.bounds.w), (None, 1180.0));
    }

    #[test]
    fn a_saved_window_comes_back_where_it_was() {
        let screens = [
            screen("left", 0.0, 0.0, 1920.0, 1040.0),
            screen("right", 1920.0, 0.0, 2560.0, 1400.0),
        ];
        let s = saved(2100.0, 50.0, 1600.0, 1000.0, Mode::Normal, Some("right"));
        let p = place(Some(&s), None, &screens, Some(0), Chrome::NONE);
        assert_eq!(p.screen, Some(1));
        assert_eq!(p.bounds, s.rect());
    }

    #[test]
    fn a_window_on_a_display_that_is_gone_opens_centred_on_the_primary() {
        let screens = [screen("laptop", 0.0, 25.0, 1512.0, 920.0)];
        // It was on an external monitor to the right; that one is unplugged.
        let s = saved(1700.0, 100.0, 1400.0, 800.0, Mode::Normal, Some("external"));
        let p = place(Some(&s), None, &screens, Some(0), Chrome::NONE);
        assert_eq!(p.screen, Some(0));
        assert_eq!(
            p.bounds,
            Rect {
                x: 56.0,
                y: 85.0,
                w: 1400.0,
                h: 800.0
            }
        );
        // The same monitor back under another id (global coordinates): found by where it is.
        let screens = [
            screen("laptop", 0.0, 0.0, 1512.0, 920.0),
            screen("ext-new-id", 1512.0, 0.0, 2560.0, 1400.0),
        ];
        let p = place(Some(&s), None, &screens, Some(0), Chrome::NONE);
        assert_eq!(p.screen, Some(1));
        assert_eq!(p.bounds, s.rect());
    }

    #[test]
    fn an_unreachable_window_opens_centred_on_the_primary() {
        let screens = [
            screen("a", 0.0, 25.0, 1920.0, 1055.0),
            screen("b", 1920.0, 0.0, 1920.0, 1080.0),
        ];
        for s in [
            // Far off every display.
            saved(-5000.0, -5000.0, 800.0, 600.0, Mode::Normal, Some("a")),
            // Title bar above the top of its display (only the bottom of the window shows).
            saved(200.0, -500.0, 800.0, 600.0, Mode::Normal, Some("a")),
            // Only a sliver on the left edge.
            saved(-780.0, 100.0, 800.0, 600.0, Mode::Normal, Some("a")),
            // Below the bottom edge.
            saved(200.0, 1060.0, 800.0, 600.0, Mode::Normal, None),
        ] {
            let p = place(Some(&s), None, &screens, Some(0), Chrome::NONE);
            assert_eq!(p.screen, Some(0), "{s:?}");
            assert_eq!(
                p.bounds,
                centred((800.0, 600.0), screens[0].visible),
                "{s:?}"
            );
        }
    }

    #[test]
    fn a_window_larger_than_its_display_is_shrunk_to_fit() {
        // The display got smaller (resolution or scaling changed): clamp and pull inside.
        let screens = [screen("a", 0.0, 25.0, 1440.0, 875.0)];
        let s = saved(300.0, 40.0, 2400.0, 1500.0, Mode::Normal, Some("a"));
        let p = place(Some(&s), None, &screens, Some(0), Chrome::NONE);
        assert_eq!(
            p.bounds,
            Rect {
                x: 0.0,
                y: 25.0,
                w: 1440.0,
                h: 875.0
            }
        );
        // Partly past the right edge but reachable: moved in, size kept.
        let s = saved(1000.0, 100.0, 800.0, 600.0, Mode::Normal, Some("a"));
        let p = place(Some(&s), None, &screens, Some(0), Chrome::NONE);
        assert_eq!(
            p.bounds,
            Rect {
                x: 640.0,
                y: 100.0,
                w: 800.0,
                h: 600.0
            }
        );
    }

    #[test]
    fn maximized_and_full_screen_come_back_with_their_restore_bounds() {
        let screens = [screen("a", 0.0, 0.0, 1920.0, 1040.0)];
        for mode in [Mode::Maximized, Mode::Fullscreen] {
            let s = saved(100.0, 100.0, 1000.0, 700.0, mode, Some("a"));
            let p = place(Some(&s), None, &screens, Some(0), Chrome::NONE);
            assert_eq!(p.mode, mode);
            assert_eq!(p.bounds, s.rect());
            // Its display is gone: still maximized / full screen, on the primary.
            let s = saved(100.0, 100.0, 1000.0, 700.0, mode, Some("gone"));
            let p = place(
                Some(&s),
                None,
                &[screen("b", 0.0, 0.0, 800.0, 600.0)],
                Some(0),
                Chrome::NONE,
            );
            assert_eq!((p.mode, p.screen), (mode, Some(0)));
        }
    }

    /// A tracker that reads and writes no file.
    fn tracker(current: Option<Saved>) -> Tracker {
        Tracker {
            path: None,
            current: current.clone(),
            written: current,
            task: None,
            deferred: None,
            normals: Vec::new(),
        }
    }

    fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect { x, y, w, h }
    }

    /// REG-181 (BUG-125, QA B28 on Xfce): a ~1220x860 window maximized, closed and opened again comes back maximized
    /// and returns to ~1220x860, not to a window as big as the maximized one. xfwm4 sends the maximized size
    /// (ConfigureNotify) before the maximized state (`_NET_WM_STATE`), so GPUI reports the window normal at the
    /// maximized size for a moment; before the fix that report became the bounds to return to.
    #[test]
    fn on_x11_a_maximized_window_returns_to_its_size_before_maximizing() {
        let normal = rect(70.0, 40.0, 1220.0, 860.0);
        let frame = rect(0.0, 0.0, 1355.0, 1000.0);
        let maximized = |r: Rect| saved(r.x, r.y, r.w, r.h, Mode::Maximized, None);

        // First run: opened at 1220x860, then maximized with the title bar's button.
        let mut t = tracker(None);
        let report = |t: &mut Tracker, now: Reported| {
            let next = t.next(now, None, Platform::X11, std::time::Instant::now());
            if let Some(n) = next.clone() {
                t.current = Some(n);
            }
            next
        };
        report(&mut t, Reported::Windowed(normal));
        let transient = report(&mut t, Reported::Windowed(frame)).unwrap();
        // What happened before the fix: the moment before the state came, the maximized frame counted as normal,
        // and the maximized record kept it.
        assert_eq!(
            record(Some(&transient), Reported::Maximized(frame), None),
            Some(maximized(frame))
        );
        let first = report(&mut t, Reported::Maximized(frame)).unwrap();
        assert_eq!(
            first,
            maximized(normal),
            "the bounds to return to are the size before maximizing"
        );

        // Second run: window.toml holds `first`. On X11 the window opens normal at those bounds, then is maximized.
        assert_eq!(
            open_mode(first.mode, true),
            (Mode::Normal, Some(Mode::Maximized))
        );
        let mut t = tracker(Some(first.clone()));
        report(&mut t, Reported::Windowed(normal));
        report(&mut t, Reported::Windowed(frame));
        assert_eq!(
            report(&mut t, Reported::Maximized(frame)),
            Some(first.clone())
        );
        // The state first, then the size: the same record once both have come.
        let mut t = tracker(Some(first.clone()));
        report(&mut t, Reported::Windowed(normal));
        report(&mut t, Reported::Maximized(normal));
        assert_eq!(
            report(&mut t, Reported::Maximized(frame)),
            Some(first.clone())
        );
        // Restored: normal at its size again.
        assert_eq!(
            report(&mut t, Reported::Windowed(normal)),
            Some(saved(70.0, 40.0, 1220.0, 860.0, Mode::Normal, None))
        );
        // Opened maximized with nothing else known (a record written before the fix): the default size, centred.
        let mut t = tracker(Some(maximized(frame)));
        report(&mut t, Reported::Windowed(frame));
        let r = report(&mut t, Reported::Maximized(frame)).unwrap().rect();
        assert_eq!((r.w, r.h), default_size(frame));
        assert!(r.w < frame.w && r.h < frame.h);
        // Windows and Wayland: unchanged, the platform's restore bounds or the last normal ones.
        let mut t = tracker(None);
        assert_eq!(
            t.next(
                Reported::Windowed(normal),
                None,
                Platform::Reports,
                std::time::Instant::now()
            )
            .map(|s| s.rect()),
            Some(normal)
        );
    }

    /// REG-183 (BUG-127, macOS hand test): a 900x600 window zoomed (Window > Zoom), quit and opened again comes back
    /// zoomed and returns to 900x600. GPUI's macOS `window_bounds` reports a zoomed window as windowed at its zoomed
    /// frame; before the fix that frame was saved as a normal window, which then opened at the zoomed size with no
    /// other size for Zoom to return to. Zoom animates: the sizes on the way are not a place to return to.
    #[test]
    fn on_macos_a_zoomed_window_returns_to_its_size_before_zooming() {
        use std::time::{Duration, Instant};
        let normal = rect(400.0, 300.0, 900.0, 600.0);
        let frame = rect(0.0, 25.0, 3420.0, 1390.0);
        let step = |i: f32| {
            rect(
                400.0 - 40.0 * i,
                300.0 - 25.0 * i,
                900.0 + 250.0 * i,
                600.0 + 79.0 * i,
            )
        };
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        let report = |t: &mut Tracker, now: Reported, ms: u64| {
            let next = t.next(now, None, Platform::MacOs, at(ms));
            if let Some(n) = next.clone() {
                t.current = Some(n);
            }
            next
        };

        // Before the fix: the zoomed frame, reported windowed, was recorded as a normal window that size.
        assert_eq!(
            record(None, Reported::Windowed(frame), None),
            Some(saved(0.0, 25.0, 3420.0, 1390.0, Mode::Normal, None))
        );

        // Resized to 900x600 and left there, then Window > Zoom: animated steps, then the zoomed frame (reported
        // windowed by GPUI, `is_maximized` true, so `changed` hands it on as maximized).
        let mut t = tracker(None);
        // Many steps (more than the bounds kept), as a 120 Hz display reports them.
        report(&mut t, Reported::Windowed(normal), 0);
        for i in 1..=40 {
            report(
                &mut t,
                Reported::Windowed(step(i as f32 / 5.0)),
                5_000 + 5 * i,
            );
        }
        let zoomed = report(&mut t, Reported::Maximized(frame), 5_220).unwrap();
        assert_eq!(
            zoomed,
            saved(400.0, 300.0, 900.0, 600.0, Mode::Maximized, None)
        );

        // Opened again: zoomed at 900x600 (AppKit zooms from there, so Zoom returns there), then zoomed again.
        let screens = [screen("a", 0.0, 25.0, 3420.0, 1390.0)];
        let p = place(Some(&zoomed), None, &screens, Some(0), Chrome::NONE);
        assert_eq!((p.mode, p.bounds), (Mode::Maximized, normal));
        assert_eq!(open_mode(p.mode, false), (Mode::Maximized, None));
        // Seen normal at 900x600 for a moment, then the zoom steps, or zoomed straight away: the same record.
        let mut t = tracker(Some(zoomed.clone()));
        report(&mut t, Reported::Windowed(normal), 0);
        for i in 1..=8 {
            report(&mut t, Reported::Windowed(step(i as f32)), 20 + 16 * i);
        }
        assert_eq!(
            report(&mut t, Reported::Maximized(frame), 170),
            Some(zoomed.clone())
        );
        let mut t = tracker(Some(zoomed.clone()));
        assert_eq!(
            report(&mut t, Reported::Maximized(frame), 0),
            Some(zoomed.clone())
        );
        // Zoom off: back to 900x600, normal.
        report(&mut t, Reported::Windowed(step(4.0)), 100);
        assert_eq!(
            report(&mut t, Reported::Windowed(normal), 200),
            Some(saved(400.0, 300.0, 900.0, 600.0, Mode::Normal, None))
        );

        // Full screen reports its restore bounds on macOS: kept as before.
        let mut t = tracker(Some(saved(400.0, 300.0, 900.0, 600.0, Mode::Normal, None)));
        let fs = report(&mut t, Reported::Fullscreen(normal), 0).unwrap();
        assert_eq!((fs.mode, fs.rect()), (Mode::Fullscreen, normal));

        // A record written before the fix (normal, the visible frame's size) opens zoomed with the default size to
        // return to; a window larger than a display that got smaller is still only shrunk.
        let old = saved(0.0, 25.0, 3420.0, 1390.0, Mode::Normal, Some("a"));
        let p = place(Some(&old), None, &screens, Some(0), Chrome::NONE);
        assert_eq!(p.mode, Mode::Maximized);
        assert_eq!(p.bounds, centred(default_size(frame), frame));
        let bigger = saved(0.0, 25.0, 4000.0, 1600.0, Mode::Normal, Some("a"));
        let p = place(Some(&bigger), None, &screens, Some(0), Chrome::NONE);
        assert_eq!((p.mode, p.bounds), (Mode::Normal, frame));
    }

    /// REG-181: a maximized record written on X11 before the fix (its bounds to return to fill the display) opens
    /// maximized and returns to the default size; a normal window that fills the display keeps its size.
    #[test]
    fn a_maximized_record_whose_restore_bounds_fill_the_display_returns_to_the_default_size() {
        let screens = [screen("a", 0.0, 0.0, 1366.0, 1040.0)];
        let chrome = Chrome::OS_TITLE_BAR;
        let area = inner(screens[0].visible, chrome);
        let big = saved(0.0, 0.0, 1355.0, 1000.0, Mode::Maximized, Some("a"));
        let p = place(Some(&big), None, &screens, Some(0), chrome);
        assert_eq!(p.mode, Mode::Maximized);
        assert_eq!(p.bounds, centred(default_size(area), area));
        let normal = saved(0.0, 0.0, 1355.0, 1000.0, Mode::Normal, Some("a"));
        let p = place(Some(&normal), None, &screens, Some(0), chrome);
        assert_eq!(p.bounds, fit(normal.rect(), area));
        // A real restore size is kept as it was.
        let ok = saved(70.0, 60.0, 1220.0, 860.0, Mode::Maximized, Some("a"));
        let p = place(Some(&ok), None, &screens, Some(0), chrome);
        assert_eq!(p.bounds, ok.rect());
    }

    #[test]
    fn recording_keeps_the_restore_bounds_and_never_a_minimized_window() {
        let normal = Rect {
            x: 100.0,
            y: 120.0,
            w: 1200.0,
            h: 800.0,
        };
        let first = record(None, Reported::Windowed(normal), Some("a".into())).unwrap();
        assert_eq!(
            first,
            saved(100.0, 120.0, 1200.0, 800.0, Mode::Normal, Some("a"))
        );
        // Maximized: X11 reports the maximized size; the bounds to return to are the last normal ones.
        let full = Rect {
            x: 0.0,
            y: 0.0,
            w: 1920.0,
            h: 1080.0,
        };
        let max = record(Some(&first), Reported::Maximized(full), Some("a".into())).unwrap();
        assert_eq!(
            max,
            saved(100.0, 120.0, 1200.0, 800.0, Mode::Maximized, Some("a"))
        );
        let fs = record(Some(&max), Reported::Fullscreen(full), None).unwrap();
        assert_eq!(fs.mode, Mode::Fullscreen);
        assert_eq!((fs.rect(), fs.display.as_deref()), (normal, Some("a")));
        // Nothing seen before (it opened maximized without a file): what the platform reports.
        let max = record(None, Reported::Maximized(full), None).unwrap();
        assert_eq!((max.mode, max.rect()), (Mode::Maximized, full));
        // A minimized or half-created window on some platforms reports a zero or tiny size: not recorded.
        let tiny = Rect {
            x: -32000.0,
            y: -32000.0,
            w: 160.0,
            h: 28.0,
        };
        assert_eq!(record(Some(&first), Reported::Windowed(tiny), None), None);
        let zero = Rect {
            x: 0.0,
            y: 0.0,
            w: 0.0,
            h: 0.0,
        };
        assert_eq!(record(None, Reported::Windowed(zero), None), None);
        // A Mode for "minimized" does not exist, so the file can't hold one (parse rejects it, above).
    }

    /// Issue #221: the first window must fit the primary display with its OS title bar on screen. 1366x768 at 125 %
    /// is 1092.8 x 614.4 logical px; the taskbar takes 32 of that (the work area GPUI reports on Windows).
    #[test]
    fn the_first_window_fits_small_and_scaled_displays_with_its_title_bar_on_screen() {
        let chrome = Chrome::OS_TITLE_BAR;
        let check = |area: Rect, size: (f32, f32)| {
            let screens = [Screen {
                id: None,
                visible: area,
            }];
            let p = place(None, None, &screens, Some(0), chrome);
            let b = p.bounds;
            assert!(near((b.w, b.h), size), "{b:?} on {area:?}, want {size:?}");
            // The title bar (above the client area) and the frame stay inside the work area.
            assert!(
                b.y - chrome.top >= area.y,
                "title bar above the screen: {b:?} on {area:?}"
            );
            assert!(b.x - chrome.side >= area.x && b.right() + chrome.side <= area.right() + 0.01);
            assert!(
                b.bottom() + chrome.bottom <= area.bottom() + 0.01,
                "{b:?} on {area:?}"
            );
            b
        };
        let laptop = Rect {
            x: 0.0,
            y: 0.0,
            w: 1092.8,
            h: 582.4,
        };
        // 90 % of the room left after the title bar and frame.
        let b = check(laptop, (1076.8 * 0.9, 542.4 * 0.9));
        assert!(b.w < DEFAULT_SIZE.0 && b.h < DEFAULT_SIZE.1);
        // 1280x720 at 100 % with a 40 px taskbar.
        check(
            Rect {
                x: 0.0,
                y: 0.0,
                w: 1280.0,
                h: 680.0,
            },
            (1264.0 * 0.9, 640.0 * 0.9),
        );
        // 4K at 150 %: plenty of room, the default size.
        check(
            Rect {
                x: 0.0,
                y: 0.0,
                w: 2560.0,
                h: 1400.0,
            },
            DEFAULT_SIZE,
        );
        // A display on the left of the primary (negative coordinates) is no different.
        check(
            Rect {
                x: -1366.0,
                y: 0.0,
                w: 1366.0,
                h: 728.0,
            },
            (1180.0, 688.0 * 0.9),
        );
        // A display smaller than the minimum window: the room there, never more.
        check(
            Rect {
                x: 0.0,
                y: 0.0,
                w: 400.0,
                h: 250.0,
            },
            (384.0, 210.0),
        );
        // Room between 90 % and the minimum: the minimum.
        assert_eq!(
            default_size(Rect {
                x: 0.0,
                y: 0.0,
                w: 500.0,
                h: 320.0
            }),
            MIN_SIZE
        );
        // MYXTERM_WINDOW asks for a size: kept where it fits, shrunk (not to 90 %) where it doesn't.
        let screens = [Screen {
            id: None,
            visible: laptop,
        }];
        let p = place(None, Some((800.0, 500.0)), &screens, Some(0), chrome);
        assert_eq!((p.bounds.w, p.bounds.h), (800.0, 500.0));
        let p = place(None, Some((1600.0, 900.0)), &screens, Some(0), chrome);
        assert!(
            near((p.bounds.w, p.bounds.h), (1076.8, 542.4)),
            "{:?}",
            p.bounds
        );
        // A saved window as large as the whole display comes back below the title bar.
        let s = saved(0.0, 0.0, 1092.8, 582.4, Mode::Normal, None);
        let p = place(Some(&s), None, &screens, Some(0), chrome);
        assert!(p.bounds.y >= chrome.top, "{:?}", p.bounds);
        assert!(
            near((p.bounds.w, p.bounds.h), (1076.8, 542.4)),
            "{:?}",
            p.bounds
        );
    }

    /// REG-165 (BUG-109, QA B27): a portable copy keeps `window.toml` in `data/config` beside the program, and what
    /// it writes there comes back at the next start: a 900x600 window where it was (not clamped away by the #221
    /// room for the title bar), and a maximized one maximized.
    #[test]
    #[cfg_attr(feature = "mac-app-store", ignore = "this edition is never portable")]
    fn a_portable_copy_writes_window_toml_beside_the_program_and_reads_it_back() {
        use myxterm_paths::{Layout, MARKER, Os, Probe};
        let root = std::env::temp_dir().join(format!("myxterm-wg-portable-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let bin = root.join("MyXterm");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(bin.join(MARKER), b"").unwrap();
        let exe = bin.join(if cfg!(windows) {
            "myxterm.exe"
        } else {
            "myxterm"
        });
        std::fs::write(&exe, b"").unwrap();
        let none = |_: &str| None;
        let layout = Layout::resolve(&Probe {
            os: Os::current(),
            exe: Some(exe),
            var: &none,
            package: None,
        });
        assert!(layout.is_portable(), "{layout:?}");
        let path = path_in(&layout).expect("a config folder");
        assert_eq!(path, bin.join("data").join("config").join(FILE));
        // Nothing saved yet: the default window.
        assert_eq!(read_file(&path), None);

        // Windows 11 at 100 %: a 1920x1080 display, the taskbar takes 40 px; the window was moved and resized.
        let screens = [screen("mon", 0.0, 0.0, 1920.0, 1040.0)];
        let chrome = Chrome::OS_TITLE_BAR;
        for s in [
            saved(300.0, 200.0, 900.0, 600.0, Mode::Normal, Some("mon")),
            // Dragged to the top edge: the client area starts just under the title bar.
            saved(40.0, 31.0, 900.0, 600.0, Mode::Normal, None),
            saved(300.0, 200.0, 900.0, 600.0, Mode::Maximized, Some("mon")),
        ] {
            write(&path, &s).unwrap();
            let back = read_file(&path).expect("window.toml read back");
            assert_eq!(back, s);
            let p = place(Some(&back), None, &screens, Some(0), chrome);
            assert_eq!(p.mode, s.mode, "{s:?}");
            assert_eq!((p.bounds.w, p.bounds.h), (900.0, 600.0), "{s:?}");
            assert!(
                (p.bounds.x - s.x).abs() <= 8.0 && (p.bounds.y - s.y).abs() <= 8.0,
                "{p:?}"
            );
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    /// REG-165 (BUG-109): X11 window managers ignore a maximize request for a window they don't manage yet, so on X11
    /// the window opens normal at its restore bounds and the state is asked for once it shows; elsewhere GPUI opens
    /// it in that state directly.
    #[test]
    fn on_x11_maximized_and_full_screen_wait_until_the_window_shows() {
        for x11 in [false, true] {
            assert_eq!(open_mode(Mode::Normal, x11), (Mode::Normal, None));
        }
        for m in [Mode::Maximized, Mode::Fullscreen] {
            assert_eq!(open_mode(m, false), (m, None));
            assert_eq!(open_mode(m, true), (Mode::Normal, Some(m)));
        }
    }

    /// Issue #347, design review M4 / required test 6: the minimum follows the interface size; a window saved at
    /// 100 % and restored at 200 % grows to the new minimum within its display and stays on it; a live change grows a
    /// window that is too small; at 100 % nothing changes.
    #[test]
    fn the_minimum_size_follows_the_interface_size() {
        assert_eq!(min_size(1.0), MIN_SIZE);
        assert_eq!(min_size(2.0), (960.0, 600.0));
        assert_eq!(min_size(1.25), (600.0, 375.0));
        let area = Rect {
            x: 0.0,
            y: 0.0,
            w: 1920.0,
            h: 1050.0,
        };
        let screens = [Screen {
            id: Some("a".into()),
            visible: area,
        }];
        let chrome = Chrome::OS_TITLE_BAR;
        // Saved small at 100 % near the bottom right corner, restored at 200 %: grown and moved back on screen.
        let small = saved(1300.0, 600.0, 500.0, 320.0, Mode::Normal, Some("a"));
        let p = place(Some(&small), None, &screens, Some(0), chrome);
        assert_eq!((p.bounds.w, p.bounds.h), (500.0, 320.0));
        let at_100 = at_least(p.clone(), min_size(1.0), &screens, chrome);
        assert_eq!(at_100, p, "nothing changes at 100 %");
        let q = at_least(p, min_size(2.0), &screens, chrome);
        assert_eq!((q.bounds.w, q.bounds.h), (960.0, 600.0));
        let a = inner(area, chrome);
        assert!(
            q.bounds.right() <= a.right() && q.bounds.bottom() <= a.bottom(),
            "{q:?}"
        );
        // A display too small for the new minimum: as large as it allows.
        let tiny = [Screen {
            id: Some("a".into()),
            visible: Rect {
                x: 0.0,
                y: 0.0,
                w: 800.0,
                h: 600.0,
            },
        }];
        let p = place(Some(&small), None, &tiny, Some(0), chrome);
        let q = at_least(p, min_size(2.0), &tiny, chrome);
        let room = room((800.0, 600.0), chrome);
        assert_eq!((q.bounds.w, q.bounds.h), room);
        // Large enough already: unchanged.
        let big = saved(10.0, 40.0, 1400.0, 900.0, Mode::Normal, Some("a"));
        let p = place(Some(&big), None, &screens, Some(0), chrome);
        assert_eq!(at_least(p.clone(), min_size(1.5), &screens, chrome), p);
        // Every saved size this build accepts is valid at 100 % (the shipped steps never go below it).
        assert!(parse(&to_text(&small)).is_some());

        // A live change (layout px): 600 x 400 OS px going from 100 % to 200 % is 300 x 200 layout px, below
        // the 480 x 300 minimum: it grows, within the display's room in layout px.
        assert_eq!(
            grown((300.0, 200.0), MIN_SIZE, Some((900.0, 500.0))),
            Some((480.0, 300.0))
        );
        assert_eq!(
            grown((300.0, 200.0), MIN_SIZE, Some((400.0, 250.0))),
            Some((400.0, 250.0))
        );
        assert_eq!(grown((300.0, 200.0), MIN_SIZE, None), Some((480.0, 300.0)));
        // Never shrinks, and nothing to do when it is large enough (or the display is smaller than the window).
        assert_eq!(grown((500.0, 320.0), MIN_SIZE, Some((900.0, 500.0))), None);
        assert_eq!(grown((300.0, 200.0), MIN_SIZE, Some((250.0, 150.0))), None);
        assert_eq!(
            grown((900.0, 200.0), MIN_SIZE, Some((600.0, 500.0))),
            Some((900.0, 300.0))
        );
    }
}
