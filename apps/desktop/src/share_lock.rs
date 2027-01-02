//! What every window of MyXterm does while this computer's screen is shared (SRV-102; review `VNC_SERVER_R1`, M2, M9):
//!
//! - **While a guest has control MyXterm takes no input and starts nothing.** [`on`] is the one place that says so. The
//!   system switches our windows off (`myxterm-window-guard`); besides, no key gets past [`watch_keys`] and no click or
//!   drop past [`frame`], and no text of an input method into a field (it comes without a keystroke). Every way in that
//!   needs no window of ours asks here: the global key, a click on a system notification, another start of MyXterm, a
//!   call of an AI agent. A reconnect that is due waits.
//! - **A secret in view covers the whole shared picture.** A page that draws one calls [`secret`]; [`frame`] sees at the
//!   end of each frame whether some window has one.
//!
//! All of it lives on the UI thread. While nothing is shared it costs a look at a flag.

use crate::theme::{self, c, color, size};
use gpui::{AnyWindowHandle, App, Window, WindowId, canvas, div, prelude::*, px};
use myxterm_l10n::tr;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// Told when the first secret comes into view, and when the last one goes.
type Told = Rc<dyn Fn(bool, &mut App)>;
type Back = Rc<dyn Fn(&mut App)>;

thread_local! {
    /// Shared with other threads: see [`flag`].
    static ON: Arc<AtomicBool> = Arc::default();
    /// How often a guest got control in this run.
    static TIMES: Cell<u64> = const { Cell::new(0) };
    static BARS: RefCell<Vec<AnyWindowHandle>> = const { RefCell::new(Vec::new()) };
    /// `None`: nothing is shared.
    static TOLD: RefCell<Option<Told>> = const { RefCell::new(None) };
    /// Takes control back from a guest.
    static BACK: RefCell<Option<Back>> = const { RefCell::new(None) };
    /// The window that is being drawn has a secret in it.
    static HERE: Cell<bool> = const { Cell::new(false) };
    /// Windows with a secret in their last frame.
    static WITH: RefCell<Vec<WindowId>> = const { RefCell::new(Vec::new()) };
    /// Windows that were hidden before their first frame.
    static HIDDEN: RefCell<Vec<WindowId>> = const { RefCell::new(Vec::new()) };
}

/// A guest has control, or had it a moment ago: no input, and nothing new starts.
pub(crate) fn on() -> bool {
    ON.with(|o| o.load(Ordering::SeqCst))
}

/// For a question that is asked outside our windows (`system_dialog`), where a guest can answer it: whether no guest has
/// control, or had it since.
#[derive(Clone, Copy)]
pub(crate) struct Since(u64);

pub(crate) fn since() -> Since {
    Since(TIMES.get())
}

impl Since {
    pub(crate) fn nobody(self) -> bool {
        !on() && self.0 == TIMES.get()
    }
}

/// The answer to such a question was thrown away.
pub(crate) fn say_dropped(cx: &mut App) {
    let text = tr!(
        "A file dialog was open while a guest had control. What was chosen there was not used."
    );
    crate::share_screen::notify(text, cx);
}

/// The same for whoever doesn't live on this thread: the endpoint for AI agents refuses every call while it is `true`
/// (code review C3).
#[cfg_attr(not(feature = "agents"), allow(dead_code))]
pub(crate) fn flag() -> Arc<AtomicBool> {
    ON.with(Arc::clone)
}

/// Whether windows are told apart by neutral titles now: the taskbar and Alt+Tab show them.
pub(crate) fn sharing() -> bool {
    TOLD.with_borrow(Option::is_some)
}

pub(super) fn set(on: bool, cx: &mut App) {
    if ON.with(|o| o.swap(on, Ordering::SeqCst)) != on {
        TIMES.set(TIMES.get() + u64::from(on));
        redraw(cx);
    }
}

pub(super) fn set_bars(bars: Vec<AnyWindowHandle>) {
    BARS.set(bars);
}

/// From here on secrets in view are told; `None`: sharing is over.
pub(super) fn tell(told: Option<Told>, cx: &mut App) {
    WITH.take();
    HIDDEN.take();
    TOLD.set(told);
    BACK.take();
    redraw(cx);
}

/// What takes control back when MyXterm is locked. After [`tell`], and gone with it.
pub(super) fn when_locked(back: Back) {
    BACK.set(Some(back));
}

/// MyXterm was locked (APP-110): looking goes on, control ends at once.
pub(crate) fn app_locked(cx: &mut App) {
    if let Some(back) = BACK.with_borrow(Clone::clone) {
        cx.defer(move |cx| back(cx));
    }
}

fn redraw(cx: &mut App) {
    // Titles follow, too.
    crate::workspace::titles_changed(cx);
    cx.refresh_windows();
}

/// Before every other listener for keys. Once, at start. The fields keep the keyboard, so nothing has to be given back
/// when control ends.
pub(crate) fn watch_keys(cx: &mut App) {
    myxterm_ui_scale::no_text_while(on);
    cx.intercept_keystrokes(|_, window, cx| {
        if on() && !BARS.with_borrow(|b| b.contains(&window.window_handle())) {
            cx.stop_propagation();
        }
    })
    .detach();
}

/// To be called while a page is drawn that shows a secret.
pub(crate) fn secret() {
    HERE.set(true);
}

/// First in the drawing of each window's root.
pub(crate) fn begin() {
    HERE.set(false);
}

/// The last child of each window's root: what lies over the window while a guest has control, and the look for secrets.
pub(crate) fn frame() -> Option<gpui::Div> {
    if !sharing() && !on() {
        return None;
    }
    let look = canvas(|_, window, cx| looked(window, cx), |_, _, _, _| {}).size_0();
    Some(div().absolute().inset_0().map(|d| match on() {
        false => d.size_0().child(look),
        true => d
            .debug_selector(|| "share-cover".into())
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .bg(gpui::rgba(0x0000_00c0))
            .child(look)
            .child(
                div()
                    .max_w(px(460.0))
                    .p_4()
                    .rounded(px(size::R_LG))
                    .bg(c(color::SURFACE))
                    .border_1()
                    .border_color(c(color::WARN))
                    .font_family(theme::UI_FONT)
                    .text_size(px(size::UI_TEXT))
                    .text_color(c(color::TEXT))
                    .child(tr!(safety, "A guest controls this computer. MyXterm takes no input until you press Take back in the bar at the top of the screen."))
                    .children(crate::share_bar::key_back().map(|k| div().pt_2().child(k))),
            ),
    }))
}

fn looked(window: &Window, cx: &mut App) {
    let (id, here) = (window.window_handle().window_id(), HERE.get());
    // In the first frame that is made while the screen is shared, before it is on the screen.
    if HIDDEN.with_borrow_mut(|h| {
        !h.contains(&id) && {
            h.push(id);
            true
        }
    }) {
        myxterm_window_guard::hide_new(crate::platform::window_number(window));
    }
    let (before, now) = WITH.with_borrow_mut(|w| {
        let before = !w.is_empty();
        w.retain(|o| *o != id);
        if here {
            w.push(id);
        }
        (before, !w.is_empty())
    });
    if before != now {
        say(now, cx);
    }
}

/// A window went away, and what it showed with it.
pub(crate) fn window_gone(open: &[AnyWindowHandle], cx: &mut App) {
    HIDDEN.with_borrow_mut(|h| h.retain(|id| open.iter().any(|o| o.window_id() == *id)));
    let last = WITH.with_borrow_mut(|w| {
        let before = !w.is_empty();
        w.retain(|id| open.iter().any(|o| o.window_id() == *id));
        before && w.is_empty()
    });
    if last {
        say(false, cx);
    }
}

fn say(secret: bool, cx: &mut App) {
    if let Some(told) = TOLD.with_borrow(Clone::clone) {
        // Not in the middle of a frame.
        cx.defer(move |cx| told(secret, cx));
    }
}
