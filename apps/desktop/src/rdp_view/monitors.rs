//! One RDP desktop on several monitors (PROTO-105, docs/design/RDP_MONITORS.md): a full-screen window per monitor, each
//! with the tab's identity strip and its part of the one picture. The tab stays the owner of everything; the windows
//! only draw it and pass input on.
//!
//! The windows come first and are measured, then the remote is asked for monitors of exactly these sizes. Whatever goes
//! wrong ends the same way: the windows close and the desktop is in its tab again. The connection never ends by it.
//!
//! **Full screen on one monitor** (issue #561) is the same with one window, on macOS in a Space of its own. The remote
//! keeps one monitor and only gets another size, so it works with every server and on every system. The strip gives way
//! there while a desktop that isn't PROD has the keyboard ([`RdpView::strip_rests`]).

use super::*;
use gpui::{AnyWindowHandle, DisplayId, Entity, WeakEntity, WindowBounds, WindowId, WindowOptions};
use myxterm_rdp::monitors::{Area, Layout, Local, Refused};
use myxterm_sessions::RdpMonitors;

/// A server that takes several monitors sends the new desktop within this time.
const ANSWER: Duration = Duration::from_secs(10);

/// What stays of a full-screen desktop's strip while it rests: a line in the environment's colour.
const EDGE: f32 = 3.0;
/// The strip comes back when the pointer reaches the screen's upper edge, and stays until the pointer is this far below:
/// on macOS the menu bar and the title bar come out over it first.
const STRIP_AWAY: f32 = 110.0;

/// A monitor of this computer.
#[derive(Clone, Debug)]
pub struct Display {
    pub id: DisplayId,
    /// What a session names it by: the same after a restart, on this computer.
    pub key: String,
    pub area: Area,
    pub primary: bool,
    /// GPUI's own bounds of it, for opening a window there.
    bounds: Bounds<Pixels>,
}

/// The monitors connected now, from left to right; empty where the system doesn't say where they are (Linux).
pub fn displays(cx: &App) -> Vec<Display> {
    let primary = cx.primary_display().map(|d| d.id());
    let mut all: Vec<Display> = (cx.displays().iter())
        .filter_map(|d| {
            let area = place(d.id())?;
            Some(Display {
                id: d.id(),
                key: d.uuid().ok()?.to_string(),
                area,
                primary: Some(d.id()) == primary,
                bounds: d.bounds(),
            })
        })
        .collect();
    all.sort_by(|a, b| (a.area.x.total_cmp(&b.area.x)).then(a.area.y.total_cmp(&b.area.y)));
    all
}

#[cfg(not(test))]
fn place(id: DisplayId) -> Option<Area> {
    let p = myxterm_displays::place(id.into())?;
    Some(Area {
        x: p.x as f32,
        y: p.y as f32,
        w: p.w as f32,
        h: p.h as f32,
    })
}

#[cfg(test)]
thread_local! {
    /// Tests: where the test platform's monitors stand. It says 0,0 for all of them, as macOS does.
    pub(super) static PLACES: std::cell::RefCell<std::collections::HashMap<u64, Area>> = Default::default();
}

#[cfg(test)]
fn place(id: DisplayId) -> Option<Area> {
    PLACES.with(|p| p.borrow().get(&id.into()).copied())
}

/// Two monitors of 1920x1080, side by side; [`monitors_for_test`] with more.
#[cfg(test)]
pub(crate) fn two_monitors_for_test(cx: &mut gpui::TestAppContext) {
    monitors_for_test(2, cx);
}

#[cfg(test)]
fn monitors_for_test(n: u64, cx: &mut gpui::TestAppContext) {
    let area = |i| Area {
        x: i as f32 * 1920.0,
        y: 0.0,
        w: 1920.0,
        h: 1080.0,
    };
    PLACES.with(|p| *p.borrow_mut() = (0..n).map(|i| (i + 1, area(i))).collect());
    for id in 2..=n {
        cx.simulate_display_added(DisplayId::new(id), None);
    }
}

/// A monitor's window.
struct Shown {
    window: AnyWindowHandle,
    display: Display,
    /// Set when it is drawn: the picture's place in the window, the window's size, device pixels and units of
    /// [`Display::area`] per layout px.
    seen: Rc<Cell<Seen>>,
}

#[derive(Clone, Copy, Default, PartialEq)]
struct Seen {
    picture: Bounds<Pixels>,
    window: gpui::Size<Pixels>,
    device: f32,
    unit: f32,
}

impl Shown {
    /// A point of the window on this computer's desktop. A full-screen window ends where its monitor does; on a display
    /// with a notch it begins lower.
    fn on_desk(&self, at: gpui::Point<Pixels>) -> (f32, f32) {
        let (s, a) = (self.seen.get(), self.display.area);
        let top = a.y + a.h - f32::from(s.window.height) * s.unit;
        (
            a.x + f32::from(at.x) * s.unit,
            top + f32::from(at.y) * s.unit,
        )
    }

    fn picture(&self) -> Area {
        let s = self.seen.get();
        let (x, y) = self.on_desk(s.picture.origin);
        Area {
            x,
            y,
            w: f32::from(s.picture.size.width) * s.unit,
            h: f32::from(s.picture.size.height) * s.unit,
        }
    }
}

/// The monitors of one RDP tab.
#[derive(Default)]
pub(super) struct Monitors {
    /// What the session says ([`myxterm_sessions::DesktopOptions::monitors`]).
    pub(super) own: Option<RdpMonitors>,
    /// How many monitors are connected.
    pub(super) count: usize,
    opening: bool,
    /// Full screen on one monitor (issue #561), not a desktop of several.
    one: bool,
    /// The pointer called the strip out ([`STRIP_AWAY`]).
    strip_out: bool,
    shown: Vec<Shown>,
    /// What the remote was asked for.
    layout: Option<Layout>,
    /// Waits for the remote's answer.
    answer: Option<Task<()>>,
    /// The window that has the keyboard.
    pub(super) keys: Option<WindowId>,
}

impl Monitors {
    pub(super) fn new(own: Option<RdpMonitors>, cx: &App) -> Monitors {
        Monitors {
            own,
            count: displays(cx).len(),
            ..Monitors::default()
        }
    }

    /// The desktop is on monitors, not in its tab.
    pub(super) fn on(&self) -> bool {
        !self.shown.is_empty()
    }

    /// Full screen on one monitor: where its picture is, and device pixels per layout px.
    fn single(&self) -> Option<(Bounds<Pixels>, f32)> {
        let seen = self.shown.first().filter(|_| self.one)?.seen.get();
        Some((seen.picture, seen.device))
    }

    /// The desktop is on several monitors.
    pub(super) fn several(&self) -> bool {
        self.on() && !self.one
    }

    fn at(&self, window: &Window) -> Option<usize> {
        let id = window.window_handle().window_id();
        (self.shown.iter()).position(|s| s.window.window_id() == id)
    }

    fn pictures(&self) -> Vec<Area> {
        self.shown.iter().map(Shown::picture).collect()
    }
}

/// The monitors a session asks for that are connected.
fn chosen(own: &RdpMonitors, all: Vec<Display>) -> Vec<Display> {
    match own {
        RdpMonitors::All | RdpMonitors::One => all,
        RdpMonitors::These(keys) => all.into_iter().filter(|d| keys.contains(&d.key)).collect(),
    }
}

/// The root of a monitor's window.
struct MonitorWindow {
    rdp: WeakEntity<RdpView>,
    _subs: Vec<Subscription>,
}

impl MonitorWindow {
    fn new(rdp: &Entity<RdpView>, window: &mut Window, cx: &mut Context<Self>) -> MonitorWindow {
        crate::platform::match_title_bar(window, theme::theme().is_dark());
        let focus = rdp.read(cx).focus.clone();
        window.focus(&focus, cx);
        let blur = rdp.update(cx, |_, cx| cx.on_blur(&focus, window, RdpView::blurred));
        let active = rdp.update(cx, |_, cx| {
            cx.observe_window_activation(window, RdpView::window_active)
        });
        let here = window.window_handle().window_id();
        let weak = rdp.downgrade();
        window.on_window_should_close(cx, move |_, cx| {
            // The system closes this one.
            let _ = weak.update(cx, |v, cx| {
                v.monitors.shown.retain(|s| s.window.window_id() != here);
                v.leave_monitors(None, cx);
            });
            true
        });
        let weak = rdp.downgrade();
        cx.on_release(move |_, cx| {
            let _ = weak.update(cx, |v, cx| {
                if v.monitors
                    .shown
                    .iter()
                    .any(|s| s.window.window_id() == here)
                {
                    v.leave_monitors(None, cx);
                }
            });
        })
        .detach();
        MonitorWindow {
            rdp: rdp.downgrade(),
            _subs: vec![
                blur,
                active,
                cx.observe(rdp, |_, _, cx| cx.notify()),
                cx.observe_release_in(rdp, window, |_, _, window, _| window.remove_window()),
            ],
        }
    }
}

/// Text goes to the tab. The window's last frame keeps its input handler: one that held the tab would keep a closed
/// tab alive.
impl EntityInputHandler for MonitorWindow {
    fn text_for_range(
        &mut self,
        range: std::ops::Range<usize>,
        adjusted: &mut Option<std::ops::Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<String> {
        let rdp = self.rdp.upgrade()?;
        rdp.update(cx, |v, cx| v.text_for_range(range, adjusted, window, cx))
    }

    fn selected_text_range(
        &mut self,
        ignore_disabled: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let rdp = self.rdp.upgrade()?;
        rdp.update(cx, |v, cx| {
            v.selected_text_range(ignore_disabled, window, cx)
        })
    }

    fn marked_text_range(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<std::ops::Range<usize>> {
        let rdp = self.rdp.upgrade()?;
        rdp.update(cx, |v, cx| v.marked_text_range(window, cx))
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let _ = (self.rdp).update(cx, |v, cx| v.unmark_text(window, cx));
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<std::ops::Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let _ = (self.rdp).update(cx, |v, cx| v.replace_text_in_range(range, text, window, cx));
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<std::ops::Range<usize>>,
        text: &str,
        selected: Option<std::ops::Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let _ = (self.rdp).update(cx, |v, cx| {
            v.replace_and_mark_text_in_range(range, text, selected, window, cx);
        });
    }

    fn bounds_for_range(
        &mut self,
        range: std::ops::Range<usize>,
        element: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let rdp = self.rdp.upgrade()?;
        rdp.update(cx, |v, cx| v.bounds_for_range(range, element, window, cx))
    }

    fn character_index_for_point(
        &mut self,
        _: gpui::Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }

    fn accepts_text_input(&self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        (self.rdp.upgrade())
            .is_some_and(|rdp| rdp.update(cx, |v, cx| v.accepts_text_input(window, cx)))
    }
}

impl Render for MonitorWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let me = cx.entity();
        let body = (self.rdp).update(cx, |v, cx| v.monitor(me, window, cx));
        div()
            .size_full()
            .bg(c(color::TERMINAL))
            .children(body.ok().flatten())
            .child(crate::held_key::click_ends_rest())
    }
}

impl RdpView {
    /// The desktop is drawn somewhere: in its tab, or on monitors while another tab is in front.
    pub(super) fn on_screen(&self) -> bool {
        self.visible || self.monitors.on()
    }

    /// Windows on monitors: they close with the tab.
    pub(crate) fn monitor_windows(&self) -> usize {
        self.monitors.shown.len()
    }

    pub(super) fn watch_displays(cx: &mut Context<Self>) -> Subscription {
        let weak = cx.weak_entity();
        cx.observe_displays(move |_, cx| {
            let _ = weak.update(cx, |v, cx| v.displays_changed(cx));
        })
    }

    /// After Connected: the monitors the session asks for, if its tab is what the person looks at. Otherwise nothing
    /// opens over what they do now; the strip's button is there.
    pub(super) fn monitors_at_start(&mut self, cx: &mut Context<Self>) {
        if self.monitors.on() {
            // The server handed the session over: the new one gets the same monitors.
            self.monitors.layout = None;
            self.monitors.answer = None;
            return;
        }
        let Some(own) = &self.monitors.own else {
            return;
        };
        let one = *own == RdpMonitors::One;
        if !self.visible {
            return;
        }
        let home = self.home;
        cx.spawn(async move |this, cx| {
            if cx.update(|cx| in_front(home, cx)) {
                let _ = this.update(cx, |v, cx| match v.visible {
                    true if one => v.full_screen_on_one(cx),
                    true => v.use_monitors(cx),
                    false => {}
                });
            }
        })
        .detach();
    }

    /// Opens a window on each monitor.
    pub(super) fn use_monitors(&mut self, cx: &mut Context<Self>) {
        if self.monitors.on() || self.monitors.opening || !matches!(self.phase, Phase::Connected) {
            return;
        }
        let own = self.monitors.own.clone().unwrap_or(RdpMonitors::All);
        let all = displays(cx);
        let found = all.len();
        let take = chosen(&own, all);
        if take.len() < 2 {
            let text = if !myxterm_displays::SUPPORTED {
                tr!("Several monitors don't work on Linux yet: the desktop stays in this tab.")
            } else if found < 2 {
                tr!("Only one monitor is connected: the desktop stays in this tab.")
            } else {
                tr!(
                    "Fewer than two of the monitors chosen for this session are connected: the desktop stays in this tab."
                )
            };
            self.notice = Some((text.into(), false));
            cx.notify();
            return;
        }
        if take.len() > myxterm_rdp::monitors::MAX_MONITORS {
            let text = tr!(
                "An RDP desktop can be on {n} monitors at most. Choose fewer in Edit session.",
                n = myxterm_rdp::monitors::MAX_MONITORS
            );
            self.notice = Some((text, false));
            cx.notify();
            return;
        }
        self.monitors.opening = true;
        // The keyboard is taken again by a click, on whichever monitor.
        self.release_keyboard(cx);
        let me = cx.entity();
        // Opening a window draws it at once, and it draws this view.
        App::defer(cx, move |cx| open_all(me, take, false, cx));
    }

    /// Full screen on the monitor the tab is on (issue #561).
    pub(super) fn full_screen_on_one(&mut self, cx: &mut Context<Self>) {
        if self.monitors.on() || self.monitors.opening || !matches!(self.phase, Phase::Connected) {
            return;
        }
        self.monitors.opening = true;
        self.release_keyboard(cx);
        let (me, home) = (cx.entity(), self.home);
        App::defer(cx, move |cx| {
            let here = home.update(cx, |_, window, cx| window.display(cx));
            let here = here.ok().flatten().or_else(|| cx.primary_display());
            let take = here.map(|d| on_display(&*d, cx));
            open_all(me, take.into_iter().collect(), true, cx);
        });
    }

    /// The strip lies over the picture instead of above it: full screen on one monitor, and not on PROD, where it always
    /// has its own place.
    fn strip_floats(&self, window: &Window) -> bool {
        self.monitors.one && !self.prod && window.is_fullscreen()
    }

    /// Only the line at the edge is left of the strip: the desktop has the keyboard, so the strip was there when the
    /// person took it, and nothing in it wants an answer.
    fn strip_rests(&self, window: &Window) -> bool {
        self.strip_floats(window)
            && self.captured
            && !self.monitors.strip_out
            && self.notice.is_none()
            && self.saving.is_none()
    }

    /// The pointer moved in a full-screen window.
    fn strip_follows(&mut self, y: f32, cx: &mut Context<Self>) {
        let out = if self.monitors.strip_out {
            y < STRIP_AWAY
        } else {
            // Not in the middle of a drag along the edge.
            y < 1.0 && self.buttons == 0
        };
        if std::mem::replace(&mut self.monitors.strip_out, out) != out {
            cx.notify();
        }
    }

    /// Back to one window: all close, the desktop is in its tab. `why`: shown there as an error.
    pub(super) fn leave_monitors(&mut self, why: Option<String>, cx: &mut Context<Self>) {
        if self.monitors.on() {
            self.back_to_tab(why, cx);
        }
    }

    fn back_to_tab(&mut self, why: Option<String>, cx: &mut Context<Self>) {
        let shown = std::mem::take(&mut self.monitors.shown);
        self.monitors.layout = None;
        self.monitors.answer = None;
        self.monitors.keys = None;
        self.monitors.one = false;
        self.monitors.strip_out = false;
        self.release_keyboard(cx);
        close(shown.iter().map(|s| s.window).collect(), cx);
        if let Some(text) = why {
            self.notice = Some((text, true));
        }
        if matches!(self.phase, Phase::Connected) {
            if self.visible {
                self.requested = (0, 0, 100);
                self.schedule_resize(cx);
            } else {
                self.send(&[Command::Visible(false)]);
            }
        }
        cx.notify();
    }

    /// The connection ended, or a question is on the tab's card.
    pub(super) fn settle_monitors(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.phase, Phase::Connected | Phase::Connecting(_)) {
            self.leave_monitors(None, cx);
        }
    }

    fn displays_changed(&mut self, cx: &mut Context<Self>) {
        let now = displays(cx);
        self.monitors.count = now.len();
        cx.notify();
        if !self.monitors.on() {
            return;
        }
        if self.monitors.one {
            let here = self.monitors.shown[0].display.id;
            if !cx.displays().iter().any(|d| d.id() == here) {
                let why = tr!("A monitor was disconnected: the desktop is in one window again.");
                self.back_to_tab(Some(why.into()), cx);
            }
            return;
        }
        let mut gone = Vec::new();
        self.monitors.shown.retain_mut(|s| {
            match now.iter().find(|d| d.id == s.display.id) {
                Some(d) => s.display = d.clone(),
                None => gone.push(s.window),
            }
            !gone.contains(&s.window)
        });
        if self.monitors.shown.len() < 2 {
            // Also when all went at once (a dock).
            close(gone, cx);
            let why = tr!("A monitor was disconnected: the desktop is in one window again.");
            self.back_to_tab(Some(why.into()), cx);
            return;
        }
        // A window that goes with its monitor doesn't say that it lost the keyboard, and no other one may let go.
        if (self.monitors.keys).is_some_and(|k| gone.iter().any(|w| w.window_id() == k)) {
            self.monitors.keys = None;
            self.release_keyboard(cx);
        }
        close(gone, cx);
        self.schedule_resize(cx);
    }

    /// Asks the remote for the monitors as they are now (after the sizes settled).
    pub(super) fn ask_monitors(&mut self, cx: &mut Context<Self>) {
        let u = myxterm_ui_scale::current(cx);
        if let Some((picture, device)) = self.monitors.single() {
            let (w, h) = (
                f32::from(picture.size.width),
                f32::from(picture.size.height),
            );
            // Not drawn yet: that asks again. Without a new size from the server the picture is fitted, as in the tab.
            if w > 0.0 && !self.resize_unavailable {
                self.ask_size(desktop_for(w, h, u, device, self.sharp));
            }
            return;
        }
        let locals = |sharp| {
            let one = |s: &Shown| {
                let seen = s.seen.get();
                let (w, h) = (
                    f32::from(seen.picture.size.width),
                    f32::from(seen.picture.size.height),
                );
                let (w, h, scale) = desktop_for(w, h, u, seen.device, sharp);
                Local {
                    screen: s.display.area,
                    pixels: (w, h),
                    scale,
                    primary: s.display.primary,
                }
            };
            self.monitors.shown.iter().map(one).collect::<Vec<_>>()
        };
        if (self.monitors.shown.iter()).any(|s| f32::from(s.seen.get().picture.size.width) <= 0.0) {
            return; // Not drawn yet; that asks again.
        }
        let layout = match Layout::of(&locals(self.sharp)) {
            Err(Refused::TooLarge) => Layout::of(&locals(RdpSharp::Never)),
            l => l,
        };
        let Ok(layout) = layout else {
            let why = tr!(
                "These monitors together are larger than an RDP desktop can be here ({w}×{h}). Choose fewer in Edit session.",
                w = myxterm_rdp::proto::MAX_WIDTH,
                h = myxterm_rdp::proto::MAX_HEIGHT
            );
            return self.leave_monitors(Some(why), cx);
        };
        if self.monitors.layout.as_ref() == Some(&layout) {
            return;
        }
        self.send(&[Command::Monitors(layout.clone())]);
        self.monitors.layout = Some(layout);
        self.monitors.answer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(ANSWER).await;
            let _ = this.update(cx, |v, cx| {
                if v.monitors.layout.as_ref().map(Layout::size) != Some(v.remote) {
                    let why = tr!(
                        "The remote computer didn't change to several monitors within 10 seconds: the desktop is in one window again. If the connection is slow, press Use monitors once more."
                    );
                    v.leave_monitors(Some(why.into()), cx);
                }
            });
        }));
        cx.notify();
    }

    pub(super) fn monitors_refused(&mut self, cx: &mut Context<Self>) {
        let why = tr!(
            "This remote computer doesn't take several monitors: the desktop is in one window again. Windows 8.1 or Server 2012 R2 and later do."
        );
        self.leave_monitors(Some(why.into()), cx);
    }

    /// The remote draws for the monitors as they are.
    fn arranged(&self) -> Option<&Layout> {
        let l = self.monitors.layout.as_ref()?;
        (matches!(self.phase, Phase::Connected) && l.size() == self.remote).then_some(l)
    }

    /// The remote pixel under a point of `window`, one of the monitors'.
    pub(super) fn monitor_point(
        &self,
        pos: gpui::Point<Pixels>,
        window: &Window,
    ) -> Option<(u16, u16)> {
        if let Some((picture, device)) = self.monitors.single() {
            let live = matches!(self.phase, Phase::Connected) && self.remote.0 > 0;
            return live.then(|| tiles::place(picture, self.remote, device).to_remote(pos));
        }
        let layout = self.arranged()?;
        let (x, y) = self.monitors.shown[self.monitors.at(window)?].on_desk(pos);
        layout.remote_point(&self.monitors.pictures(), x, y)
    }

    /// Every window's picture is drawn pixel for pixel.
    pub(super) fn monitors_exact(&self) -> bool {
        if let Some((picture, device)) = self.monitors.single() {
            return tiles::place(picture, self.remote, device).exact;
        }
        let Some(layout) = self.arranged() else {
            return false;
        };
        self.monitors.shown.iter().enumerate().all(|(i, s)| {
            let (part, seen) = (layout.part(i), s.seen.get());
            tiles::place(seen.picture, (part.w, part.h), seen.device).exact
        })
    }

    /// The window holds the keyboard, or no other window of this desktop does.
    pub(super) fn owns_keys(&self, window: &Window) -> bool {
        !self.monitors.on() || self.monitors.keys == Some(window.window_handle().window_id())
    }

    /// The window may take the keyboard: the tab can't while the desktop is on monitors.
    pub(super) fn may_capture(&self, window: &Window) -> bool {
        !self.monitors.on() || self.monitors.at(window).is_some()
    }

    /// What one monitor's window shows.
    fn monitor(
        &mut self,
        root: Entity<MonitorWindow>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let i = self.monitors.at(window)?;
        self.fresh_picture(window, cx);
        let connected = matches!(self.phase, Phase::Connected);
        let focused = window.is_window_active() && self.focus.contains_focused(window, cx);
        let part = if self.monitors.one {
            let (w, h) = self.remote;
            (connected && w > 0).then_some(Rect { x: 0, y: 0, w, h })
        } else {
            self.arranged().map(|l| l.part(i))
        };
        let (floats, rests) = (self.strip_floats(window), self.strip_rests(window));
        let tiles: Vec<(Rect, Arc<RenderImage>)> = part.map_or(Vec::new(), |p| {
            (self.tiles.iter())
                .filter(|t| t.rect.intersects(&p))
                .map(|t| (t.rect, t.image.clone()))
                .collect()
        });
        let seen = self.monitors.shown[i].seen.clone();
        let (weak, drag) = (cx.weak_entity(), cx.weak_entity());
        let focus = self.focus.clone();
        let surface = gpui::canvas(
            move |bounds, window, cx| {
                let device = window.scale_factor();
                let now = Seen {
                    picture: bounds,
                    window: window.viewport_size(),
                    device,
                    // Points on macOS, pixels on Windows ([`myxterm_displays`]).
                    unit: if crate::platform::IS_MAC {
                        myxterm_ui_scale::current(cx)
                    } else {
                        device
                    },
                };
                if seen.replace(now) != now {
                    cx.defer(move |cx| {
                        let _ = weak.update(cx, |v, cx| {
                            v.schedule_resize(cx);
                            cx.notify();
                        });
                    });
                }
            },
            move |bounds, _, window, cx| {
                myxterm_ui_scale::handle_input(
                    window,
                    &focus,
                    ElementInputHandler::new(bounds, root),
                    cx,
                );
                // A drag that began here goes on over the other monitors: the system sends it to this window, and
                // elements hear only what is over them.
                window.on_mouse_event(move |ev: &MouseMoveEvent, phase, window, cx| {
                    if phase == gpui::DispatchPhase::Capture && !bounds.contains(&ev.position) {
                        let _ = drag.update(cx, |v, cx| {
                            if v.buttons != 0 {
                                v.mouse_move(ev, window, cx);
                            }
                        });
                    }
                });
                if let Some(part) = part {
                    tiles::paint_part(bounds, part, tiles, window);
                }
            },
        )
        .absolute()
        .size_full();
        let waits = part.is_none().then(|| match &self.phase {
            Phase::Connecting(s) => stage_text(*s),
            _ => tr!("Setting up the monitors…"),
        });
        let notice = self.notice.clone();
        let body = div()
            .size_full()
            .flex()
            .flex_col()
            .relative()
            .when(self.monitors.one, |d| {
                d.on_mouse_move(cx.listener(|v, ev: &MouseMoveEvent, _, cx| {
                    v.strip_follows(f32::from(ev.position.y), cx);
                }))
                .on_action(cx.listener(
                    |v, _: &crate::ToggleFullScreen, _, cx| {
                        v.leave_monitors(None, cx);
                    },
                ))
            })
            .when(!floats, |d| d.child(self.strip(focused, false, cx)))
            .child(
                self.desktop(connected, cx)
                    .child(surface)
                    .children(waits.map(|t| {
                        div()
                            .absolute()
                            .inset_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_color(c(color::TEXT_SECONDARY))
                            .child(t)
                    }))
                    // Over the picture: under the strip it would change the monitor's size on the remote.
                    .children(notice.map(|(text, error)| {
                        div()
                            .absolute()
                            .top(px(if floats { size::IDENTITY_STRIP } else { 0.0 }))
                            .left_0()
                            .right_0()
                            .child(self.notice_row(text, error, cx))
                    })),
            )
            .when(floats && !rests, |d| {
                d.child(
                    div()
                        .id("rdp-strip-over")
                        .debug_selector(|| "rdp-strip-over".into())
                        .absolute()
                        .top_0()
                        .left_0()
                        .right_0()
                        .occlude()
                        .child(self.strip(focused, false, cx)),
                )
            })
            .when(rests, |d| {
                let env = self.entry.environment.as_deref();
                let colour = crate::workspace::env_style(env).map_or(color::ACCENT, |(c, _)| c);
                d.child(
                    div()
                        .debug_selector(|| "rdp-edge".into())
                        .absolute()
                        .top_0()
                        .left_0()
                        .right_0()
                        .h(px(EDGE))
                        .bg(c(colour)),
                )
            });
        Some(body.into_any_element())
    }

    /// In the tab while the desktop is on monitors.
    pub(super) fn on_monitors_card(&self, cx: &mut Context<Self>) -> gpui::Div {
        let n = self.monitors.shown.len();
        let first = self
            .monitors
            .shown
            .iter()
            .map(|s| s.window)
            .collect::<Vec<_>>();
        let body = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(if self.monitors.one {
                tr!("This desktop is in full screen now.").to_string()
            } else {
                trn!(
                    n = n,
                    one = "This desktop is on {n} monitor now.",
                    other = "This desktop is on {n} monitors now."
                )
            })
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        strip_button(
                            "rdp-monitors-show",
                            if self.monitors.one {
                                tr!("Show it")
                            } else {
                                tr!("Show the monitor windows")
                            },
                        )
                        .debug_selector(|| "rdp-monitors-show".into())
                        .on_click(move |_, _, cx| {
                            let all = first.clone();
                            cx.defer(move |cx| {
                                for w in all.into_iter().rev() {
                                    let _ = w.update(cx, |_, w, _| w.activate_window());
                                }
                            });
                        }),
                    )
                    .child(
                        strip_button("rdp-monitors-back", tr!("Back to one window"))
                            .debug_selector(|| "rdp-monitors-back".into())
                            .on_click(cx.listener(|v, _, _, cx| v.leave_monitors(None, cx))),
                    ),
            );
        self.card_frame(
            tr!("Remote Desktop · {address}", address = self.address()),
            body,
        )
    }

    /// The strip's buttons: full screen and onto the monitors, or back.
    pub(super) fn monitors_buttons(&self, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
        if !matches!(self.phase, Phase::Connected) {
            return Vec::new();
        }
        if self.monitors.on() {
            return vec![
                strip_button("rdp-one-window", tr!("Back to one window"))
                    .debug_selector(|| "rdp-one-window".into())
                    .on_click(cx.listener(|v, _, _, cx| v.leave_monitors(None, cx)))
                    .into_any_element(),
            ];
        }
        // A sign, not words: the strip is full on a narrow PROD pane with a gateway.
        let one = strip_button("rdp-full-screen", "")
            .child(crate::assets::icon("maximize", 12.0, color::TEXT_SECONDARY))
            .role(gpui::Role::Button).aria_label(tr!(ctx = "view menu", "Full screen"))
            .debug_selector(|| "rdp-full-screen".into())
            .tooltip(crate::files_panel::tip(
                if crate::platform::IS_MAC {
                    tr!("Shows this desktop in full screen on this monitor, in a Space of its own: swipe to change between desktops.")
                } else {
                    tr!("Shows this desktop in full screen on this monitor.")
                },
                &[],
            ))
            .on_click(cx.listener(|v, _, _, cx| v.full_screen_on_one(cx)))
            .into_any_element();
        let several = (self.monitors.count > 1).then(|| {
            strip_button("rdp-use-monitors", tr!("Use monitors"))
                .debug_selector(|| "rdp-use-monitors".into())
                .tooltip(crate::files_panel::tip(
                    tr!("Shows this desktop on several monitors, full screen. Which ones: Edit session."),
                    &[],
                ))
                .on_click(cx.listener(|v, _, _, cx| v.use_monitors(cx)))
                .into_any_element()
        });
        std::iter::once(one).chain(several).collect()
    }
}

/// The person works in `window`. Its own state follows the system's activation messages; the application's "active
/// window" can still name one of ours while another program is in front.
fn in_front(window: AnyWindowHandle, cx: &mut App) -> bool {
    (window.update(cx, |_, window, _| window.is_window_active())).unwrap_or(false)
}

fn close(windows: Vec<AnyWindowHandle>, cx: &mut App) {
    if windows.is_empty() {
        return;
    }
    // One of them may be what called.
    cx.defer(move |cx| {
        for w in windows {
            let _ = w.update(cx, |_, window, _| window.remove_window());
        }
    });
}

/// A monitor for one window: where it stands among the others doesn't matter then, so Linux has it too.
fn on_display(d: &dyn gpui::PlatformDisplay, cx: &App) -> Display {
    if let Some(known) = displays(cx).into_iter().find(|k| k.id == d.id()) {
        return known;
    }
    let bounds = d.bounds();
    Display {
        id: d.id(),
        key: String::new(),
        area: Area {
            x: f32::from(bounds.origin.x),
            y: f32::from(bounds.origin.y),
            w: f32::from(bounds.size.width),
            h: f32::from(bounds.size.height),
        },
        primary: true,
        bounds,
    }
}

fn open_all(rdp: Entity<RdpView>, take: Vec<Display>, one: bool, cx: &mut App) {
    let title = rdp.read(cx).title();
    let mut shown: Vec<Shown> = Vec::with_capacity(take.len());
    let mut failed = None;
    for display in take {
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Fullscreen(display.bounds)),
            display_id: Some(display.id),
            titlebar: Some(gpui::TitlebarOptions {
                title: Some(title.clone().into()),
                appears_transparent: false,
                traffic_light_position: None,
            }),
            focus: one || display.primary,
            app_id: Some(crate::about::APP_ID.into()),
            ..Default::default()
        };
        let view = rdp.clone();
        match cx.open_window(options, move |window, cx| {
            cx.new(|cx| MonitorWindow::new(&view, window, cx))
        }) {
            Ok(w) => shown.push(Shown {
                window: w.into(),
                display,
                seen: Rc::default(),
            }),
            Err(e) => {
                failed = Some(e.to_string());
                break;
            }
        }
    }
    rdp.update(cx, |v, cx| {
        v.monitors.opening = false;
        // The connection can have ended meanwhile.
        if failed.is_none() && matches!(v.phase, Phase::Connected) {
            v.monitors.one = one && !shown.is_empty();
            v.monitors.shown = shown;
            if !v.visible {
                v.send(&[Command::Visible(true)]);
            }
        } else {
            close(shown.iter().map(|s| s.window).collect(), cx);
            if let Some(e) = failed {
                let text = tr!(
                    "Couldn't open a new window ({error}). The desktop stays in this tab.",
                    error = e
                );
                v.notice = Some((text, true));
            }
        }
        cx.notify();
    });
}

#[cfg(test)]
mod tests;
