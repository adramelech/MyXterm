//! The drop-down terminal (TERM-101): a key that works in every program shows a terminal at the top of the screen, the
//! same key hides it. Off by default; what the systems allow is in `myxterm-quick-terminal`.
//!
//! Its window is a detached window like any other (tab_window.rs): a strip of the hub, with tabs, identity strips, PROD
//! guards and the close and quit questions. New here is only that it can be off the screen with its tabs running:
//!
//! - macOS and Windows hide the window itself. It keeps its content and, not being on the screen, gets no frames.
//! - Elsewhere the window is closed and its strip stays, without a window, until the next press opens one for it.
//!
//! While it is hidden its tabs count as background tabs ([`Workspace::is_shown`]) and nothing floats in it: a menu,
//! palette or question there goes, as if cancelled.
//!
//! Every call that moves a window or gives it the keyboard runs from a task, outside any update: the system calls back
//! into GPUI at once.

use super::strips::{MAIN_STRIP, Strip, WinId};
use super::*;
use gpui::{AnyWindowHandle, AsyncApp, Bounds, Pixels, WindowBounds, WindowKind, WindowOptions};
use myxterm_quick_terminal::{
    Chord, Fault, HEIGHTS, Handle, OnPress, Rect, Step, Support, Unfit, WIDTHS, drop_rect, press,
    share_of, unfit,
};
use std::any::Any;
use std::rc::Rc;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// The setting's id (settings_page.rs): a policy that locks it turns it off, never on.
pub(crate) const SETTING: &str = "drop_terminal";
/// The switch that does what the key does, for desktops that keep keys to themselves (cli.rs).
pub(crate) const SWITCH: &str = "--drop-terminal";
/// The least size, in points at an interface size of 100 %.
const MIN: (f64, f64) = (480.0, 200.0);
/// Under X11 the key itself takes the keyboard from the window for a moment (a grab counts as losing the focus), and that
/// may be told before the press is. A window that had the keyboard this short a time ago was in front.
const KEY_TOOK_IT: Duration = Duration::from_millis(400);

/// What only the operating system can do. Tests have one of their own, so none ever takes a key or shows a window.
pub(super) trait Desk {
    fn support(&self) -> Support;
    /// The key is held while the returned value lives.
    fn register(&self, key: &Chord, on_press: OnPress) -> Result<Box<dyn Any>, Fault>;
    /// Whether a window can be hidden and shown again here.
    fn hides(&self) -> bool;
    fn pointer_area(&self) -> Option<Rect>;
    /// Whether the window is on the screen; `None` if this desk can't tell.
    fn visible(&self, window: AnyWindowHandle, cx: &mut App) -> Option<bool>;
    fn show(&self, window: AnyWindowHandle, at: Option<Rect>, cx: &mut AsyncApp);
    fn hide(&self, window: AnyWindowHandle, cx: &mut AsyncApp);
}

#[cfg_attr(test, allow(dead_code))] // tests have a desk of their own
struct Here;

impl Desk for Here {
    fn support(&self) -> Support {
        myxterm_quick_terminal::support()
    }

    fn register(&self, key: &Chord, on_press: OnPress) -> Result<Box<dyn Any>, Fault> {
        myxterm_quick_terminal::register(key, on_press).map(|k| Box::new(k) as Box<dyn Any>)
    }

    fn hides(&self) -> bool {
        myxterm_quick_terminal::HIDES
    }

    fn pointer_area(&self) -> Option<Rect> {
        myxterm_quick_terminal::pointer_area()
    }

    fn visible(&self, window: AnyWindowHandle, cx: &mut App) -> Option<bool> {
        let h = window.update(cx, |_, w, _| Handle::of(w)).ok()??;
        Some(myxterm_quick_terminal::visible(h))
    }

    fn show(&self, window: AnyWindowHandle, at: Option<Rect>, cx: &mut AsyncApp) {
        let h = window.update(cx, |_, w, _| Handle::of(w)).ok().flatten();
        match (h, at) {
            (Some(h), Some(at)) => {
                myxterm_quick_terminal::show(h, at);
                if !myxterm_quick_terminal::HIDES {
                    // There `show` only moves the window.
                    let _ = window.update(cx, |_, w, _| w.activate_window());
                }
            }
            _ => {
                let _ = window.update(cx, |_, w, _| w.activate_window());
            }
        }
    }

    fn hide(&self, window: AnyWindowHandle, cx: &mut AsyncApp) {
        if let Ok(Some(h)) = window.update(cx, |_, w, _| Handle::of(w)) {
            myxterm_quick_terminal::hide(h);
        }
    }
}

/// The row in Settings waits for the next key.
struct Listening {
    window: AnyWindowHandle,
    /// Why the last key can't be it.
    said: Option<String>,
    _keys: Subscription,
}

pub(super) struct DropTerminal {
    pub(super) on: bool,
    /// As in the settings file; one that can't be read is told in the row.
    pub(super) key: String,
    pub(super) width: u8,
    pub(super) height: u8,
    desk: Rc<dyn Desk>,
    held: Option<Box<dyn Any>>,
    presses: Option<gpui::Task<()>>,
    /// Why the key does nothing.
    trouble: Option<String>,
    win: Option<WinId>,
    /// The window is on the screen, or on its way there.
    shown: bool,
    /// It has the keyboard.
    front: bool,
    /// When it last lost it.
    lost: Option<Instant>,
    listening: Option<Listening>,
    focus: Option<FocusHandle>,
}

impl DropTerminal {
    pub(super) fn new(s: &crate::app_settings::Settings) -> Self {
        Self {
            on: s.drop_terminal,
            key: s.drop_terminal_key.clone(),
            width: share_of(s.drop_terminal_width, &WIDTHS),
            height: share_of(s.drop_terminal_height, &HEIGHTS),
            #[cfg(not(test))]
            desk: Rc::new(Here),
            #[cfg(test)]
            desk: Rc::new(tests::NoDesk),
            held: None,
            presses: None,
            trouble: None,
            win: None,
            shown: false,
            front: false,
            lost: None,
            listening: None,
            focus: None,
        }
    }
}

/// "Ctrl+` types a character", for a key nobody should take from every program.
fn unfit_text(keys: &str, why: Unfit) -> String {
    match why {
        Unfit::Types => tr!(
            "{keys} types something in every program. Add Ctrl or Alt to it, or take a function key.",
            keys = keys
        ),
        Unfit::Program => tr!(
            "{keys} does something in most programs, and none of them would get it any more.",
            keys = keys
        ),
        Unfit::System => tr!("{keys} belongs to your system.", keys = keys),
        Unfit::AltGr => tr!(
            "{keys} types a character on many keyboards (Ctrl+Alt is AltGr there).",
            keys = keys
        ),
    }
}

fn fault_text(keys: &str, why: Fault) -> String {
    match why {
        Fault::Taken => tr!(
            "{keys} does nothing here: another program has it. Choose another key, or close that program and turn this off and on.",
            keys = keys
        ),
        Fault::System => tr!(
            "{keys} does nothing here: it is one of your system\u{2019}s own shortcuts. Choose another key.",
            keys = keys
        ),
        Fault::NoKey => tr!(
            "{keys} does nothing here: this keyboard has no such key. Choose another one.",
            keys = keys
        ),
        Fault::Other(e) => tr!(
            "{keys} does nothing here: the system refused it ({error}). Choose another key.",
            keys = keys,
            error = e
        ),
    }
}

/// Why `c` can't be the key: programs need it, or MyXterm has it for something else.
fn unusable(c: &Chord) -> Option<String> {
    let keys = keys_page::label_of(c);
    if let Some(why) = unfit(c, crate::platform::IS_MAC) {
        return Some(unfit_text(keys, why));
    }
    let map = crate::keybinds::current();
    let own = (crate::keybinds::here().iter()).find(|cmd| map.keys(cmd).contains(c))?;
    Some(tr!(
        "{keys} is already \u{201c}{command}\u{201d} in MyXterm.",
        keys = keys,
        command = crate::keybinds::name(own.id)
    ))
}

/// Why the palette's command is greyed.
pub(super) fn off_text() -> &'static str {
    if settings_page::Policy::current().lock_of(SETTING).is_some() {
        tr!("The drop-down terminal is turned off by a policy")
    } else {
        tr!("The drop-down terminal is off: Settings, Terminal turns it on")
    }
}

/// This program with [`SWITCH`], for the desktop's own shortcut.
fn command_line() -> String {
    let of = |p: std::path::PathBuf| p.to_str().map(str::to_owned);
    // An AppImage runs from a mount that is another one at the next start.
    let path = std::env::var("APPIMAGE")
        .ok()
        .filter(|p| !p.is_empty())
        .or_else(|| std::env::current_exe().ok().and_then(of));
    let path = path.unwrap_or_else(|| "myxterm".into()); // l10n: not-ui a command
    if path.contains(char::is_whitespace) {
        format!("\"{path}\" {SWITCH}") // l10n: not-ui a command
    } else {
        format!("{path} {SWITCH}") // l10n: not-ui a command
    }
}

impl Workspace {
    /// The setting as it holds: a policy lock keeps it off.
    pub(super) fn drop_on(&self) -> bool {
        // Settings brought from the website's edition may have it on; the App Store edition has no shell to drop down.
        !crate::edition::STORE
            && self.drop.on
            && settings_page::Policy::current().lock_of(SETTING).is_none()
    }

    /// The drop-down window's strip, while there is one.
    fn drop_strip(&self) -> Option<usize> {
        self.strip_ix(self.drop.win?)
    }

    pub(super) fn strip_is_drop(&self, s: usize) -> bool {
        s != MAIN_STRIP && self.drop_strip() == Some(s)
    }

    /// Whether strip `s` is the drop-down window's and off the screen.
    pub(super) fn strip_hidden(&self, s: usize) -> bool {
        !self.drop.shown && self.strip_is_drop(s)
    }

    /// Whether the user looks at tab `ti` in the drop-down window: on macOS it has the keyboard while MyXterm is not
    /// the program in front.
    pub(super) fn drop_in_front(&self, ti: usize) -> bool {
        self.drop_has_keyboard() && self.drop_strip() == Some(self.strip_of(ti))
    }

    /// Whether the drop-down window has the keyboard.
    pub(super) fn drop_has_keyboard(&self) -> bool {
        self.drop.front && self.drop_shown()
    }

    pub(super) fn drop_shown(&self) -> bool {
        self.drop.shown && self.drop_strip().is_some()
    }

    /// Follows the setting: takes the key, or gives it back. Turned off, the tabs go to the main window, so nothing runs
    /// where it can't be seen.
    pub(super) fn sync_drop(&mut self, cx: &mut Context<Self>) {
        // The old key first: it may be the new one.
        self.drop.held = None;
        self.drop.presses = None;
        self.drop.trouble = None;
        cx.notify();
        if !self.drop_on() {
            self.drop_to_main(cx);
            return;
        }
        // The key given back while the row listens is the one that can be pressed there.
        if self.shut_down
            || self.drop.listening.is_some()
            || self.drop.desk.support() != Support::Key
        {
            return;
        }
        let Some(key) = Chord::parse(&self.drop.key) else {
            self.drop.trouble =
                Some(tr!("The key in the settings file can\u{2019}t be read. Choose one.").into());
            return;
        };
        if let Some(why) = unusable(&key) {
            self.drop.trouble = Some(why);
            return;
        }
        // Room for one press that waits: what is pressed while the app is busy is not worth repeating.
        let (tx, mut rx) = futures::channel::mpsc::channel::<()>(0);
        let tx = Mutex::new(tx);
        let pressed = move || {
            if let Ok(mut tx) = tx.lock() {
                let _ = tx.try_send(());
            }
        };
        match self.drop.desk.register(&key, Box::new(pressed)) {
            Ok(held) => {
                self.drop.held = Some(held);
                self.drop.presses = Some(cx.spawn(async move |ws, cx| {
                    use futures::StreamExt as _;
                    while rx.next().await.is_some() {
                        if ws.update(cx, |ws, cx| ws.drop_pressed(cx)).is_err() {
                            break;
                        }
                    }
                }));
            }
            Err(e) => self.drop.trouble = Some(fault_text(keys_page::label_of(&key), e)),
        }
    }

    /// The end of the run: the key is the system's again.
    pub(super) fn drop_release(&mut self) {
        self.drop.held = None;
        self.drop.presses = None;
    }

    /// The palette's command and the command line's switch: what the key does, once no window is being updated.
    pub(super) fn drop_toggle(&mut self, cx: &mut Context<Self>) {
        if !self.drop_on() {
            self.info = Some(off_text().to_owned());
            cx.notify();
            return;
        }
        let ws = cx.weak_entity();
        App::defer(cx, move |cx| {
            let _ = ws.update(cx, |ws, cx| ws.drop_pressed(cx));
        });
    }

    fn drop_pressed(&mut self, cx: &mut Context<Self>) {
        // Also not by a guest who presses the global key (SRV-102, review M2).
        if !self.drop_on() || self.shut_down || crate::share_lock::on() {
            return;
        }
        if self.way_in(app_lock::WayIn::DropKey, cx) != app_lock::Pass::Go {
            return;
        }
        let window = match self.drop_strip() {
            None => myxterm_quick_terminal::Window::None,
            Some(_) if !self.drop.shown => myxterm_quick_terminal::Window::Hidden,
            Some(s) => {
                let desk = self.drop.desk.clone();
                let seen = (self.strips[s].handle).and_then(|h| desk.visible(h, cx));
                if seen == Some(false) {
                    // Hidden with the whole program (Command+H).
                    myxterm_quick_terminal::Window::Hidden
                } else {
                    myxterm_quick_terminal::Window::Shown {
                        // Where a window can be hidden it also stays above the others.
                        front: desk.hides()
                            || self.drop.front
                            || self.drop.lost.is_some_and(|t| t.elapsed() < KEY_TOOK_IT)
                            || self.strips[s].handle.is_none(),
                    }
                }
            }
        };
        match press(window) {
            Step::Open => {
                let win = WinId(self.next_win);
                self.next_win += 1;
                self.strips.push(Strip::new(win, None));
                self.drop.win = Some(win);
                self.drop_show(cx);
            }
            Step::Show | Step::Raise => self.drop_show(cx),
            Step::Hide => self.drop_hide(cx),
        }
    }

    /// Shows the drop-down window on the screen with the pointer, or opens it.
    pub(super) fn drop_show(&mut self, cx: &mut Context<Self>) {
        let Some(s) = self.drop_strip() else {
            return;
        };
        self.drop.shown = true;
        cx.notify();
        if self.strips[s].handle.is_some() {
            self.drop_place(cx);
            return;
        }
        // Outside the hub's update: opening a window draws it at once.
        let hub = cx.entity();
        App::defer(cx, move |cx| open_window(hub, cx));
    }

    /// The window, where it belongs now, above the others and with the keyboard.
    fn drop_place(&self, cx: &mut Context<Self>) {
        let desk = self.drop.desk.clone();
        cx.spawn(async move |ws, cx| {
            let to = ws.update(cx, |ws, cx| {
                let h = ws.strips[ws.drop_strip()?].handle?;
                Some((h, ws.drop_frame(cx)))
            });
            if let Ok(Some((h, at))) = to {
                desk.show(h, at, cx);
            }
        })
        .detach();
    }

    /// Where the window goes, in the desk's units.
    fn drop_frame(&self, cx: &mut App) -> Option<Rect> {
        let area = self.drop.desk.pointer_area()?;
        let u = f64::from(myxterm_ui_scale::current(cx)) * self.desk_scale(cx);
        let min = (MIN.0 * u, MIN.1 * u);
        Some(drop_rect(area, self.drop.width, self.drop.height, min))
    }

    /// How many of the desk's units one point is: it counts in points on macOS and in pixels elsewhere.
    fn desk_scale(&self, cx: &mut App) -> f64 {
        if crate::platform::IS_MAC {
            return 1.0;
        }
        let u = myxterm_ui_scale::current(cx);
        (self.main)
            .update(cx, |_, w, _| w.scale_factor() / u)
            .map_or(1.0, f64::from)
    }

    /// Takes the drop-down window off the screen. Its tabs run on.
    pub(super) fn drop_hide(&mut self, cx: &mut Context<Self>) {
        let Some(s) = self.drop_strip() else {
            return;
        };
        self.drop.shown = false;
        self.drop.front = false;
        self.drop.lost = None;
        let win = self.strips[s].win;
        self.drop_floating_in(win);
        cx.notify();
        let Some(h) = self.strips[s].handle else {
            return;
        };
        let desk = self.drop.desk.clone();
        if desk.hides() {
            // What floated there may have had the keyboard; it is the shell's when the window comes back.
            self.in_strip(win, cx, |ws, window, cx| ws.refocus_active(window, cx));
            cx.spawn(async move |_, cx| desk.hide(h, cx)).detach();
            return;
        }
        for i in self.strip_range(s) {
            self.leave_tab(i, cx);
        }
        let strip = &mut self.strips[s];
        strip.handle = None;
        strip.focus = None;
        strip.seen_focus = None;
        App::defer(cx, move |cx| {
            let _ = h.update(cx, |_, w, _| w.remove_window());
        });
    }

    /// Turned off: the drop-down window's tabs go to the main window, behind the one in front there.
    fn drop_to_main(&mut self, cx: &mut Context<Self>) {
        let Some(s) = self.drop_strip() else {
            return;
        };
        let win = self.strips[s].win;
        let handle = self.strips[s].handle;
        self.drop.win = None;
        self.drop.shown = false;
        self.drop.front = false;
        self.strip_to_main(win, cx);
        if let Some(h) = handle {
            App::defer(cx, move |cx| {
                let _ = h.update(cx, |_, w, _| w.remove_window());
            });
        }
    }

    /// The new window of the drop-down strip: a shell in it, or the tabs it had.
    fn drop_opened(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(s) = self.drop_strip() else {
            return;
        };
        if self.strip_range(s).is_empty() {
            self.open_local(window, cx);
        } else {
            for i in self.strip_range(s) {
                self.enter_tab(i, window, cx);
            }
            self.activate(self.active_of(s), window, cx);
        }
        self.drop_place(cx);
        cx.notify();
    }

    fn drop_open_failed(&mut self, error: String, cx: &mut Context<Self>) {
        if let Some(s) = self.drop_strip() {
            if self.strip_range(s).is_empty() {
                self.strips.remove(s);
                self.drop.win = None;
            }
            self.drop.shown = false;
        }
        self.banner = Some(tr!(
            "Couldn\u{2019}t open the drop-down terminal ({error}).",
            error = error
        ));
        cx.notify();
    }

    /// The drop-down window got or lost the keyboard; nothing for another window.
    pub(super) fn drop_active(&mut self, win: WinId, active: bool) {
        if self.drop.win == Some(win) {
            if self.drop.front && !active {
                self.drop.lost = Some(Instant::now());
            }
            self.drop.front = active;
        }
    }

    /// Whether tab `i` only is a shell the drop-down window opened: it starts anew at the next press, so the last session
    /// doesn't bring it back as one more tab of the main window at every start.
    pub(super) fn drop_shell_only(&self, i: usize, cx: &App) -> bool {
        self.drop_strip().is_some_and(|s| s == self.strip_of(i))
            && match &self.tabs[i] {
                Tab::Terminal(t) => t.panes.iter().all(|p| {
                    p.session.is_none()
                        && matches!(p.view.read(cx).identity(), Identity::Local { .. })
                }),
                _ => false,
            }
    }

    // ---------------------------------------------------------------- Settings

    /// Whether `c` is the drop-down terminal's key, for the Keyboard page.
    pub(super) fn drop_has_key(&self, c: &Chord) -> bool {
        self.drop_on()
            && self.drop.desk.support() == Support::Key
            && Chord::parse(&self.drop.key).as_ref() == Some(c)
    }

    fn drop_listen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if settings_page::Policy::current().lock_of(SETTING).is_some() {
            return;
        }
        let focus = (self.drop.focus)
            .get_or_insert_with(|| cx.focus_handle())
            .clone();
        window.focus(&focus, cx);
        let here = window.window_handle();
        let ws = cx.weak_entity();
        let keys = cx.intercept_keystrokes(move |ev, window, cx| {
            if window.window_handle() == here
                && ws
                    .update(cx, |ws, cx| ws.drop_heard(&ev.keystroke, window, cx))
                    .unwrap_or(false)
            {
                // Nothing else sees it: no command runs, nothing is typed or sent.
                cx.stop_propagation();
            }
        });
        self.drop.listening = Some(Listening {
            window: here,
            said: None,
            _keys: keys,
        });
        self.sync_drop(cx);
    }

    /// The row listens no more: the window lost the keyboard, a click went elsewhere, or a key was chosen.
    pub(super) fn drop_listen_stop(&mut self, cx: &mut Context<Self>) {
        if self.drop.listening.take().is_some() {
            self.sync_drop(cx);
        }
    }

    /// A key pressed while the row listens. Whether it was taken.
    fn drop_heard(
        &mut self,
        key: &gpui::Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let focused = (self.drop.focus.as_ref()).is_some_and(|f| f.is_focused(window));
        let Some(l) = &mut self.drop.listening else {
            return false;
        };
        if l.window != window.window_handle() || !focused {
            self.drop_listen_stop(cx);
            return false;
        }
        cx.notify();
        if keys_page::is_modifier(&key.key) {
            return true;
        }
        if key.key == "escape" && !key.modifiers.modified() {
            self.drop_listen_stop(cx);
            return true;
        }
        let Some(chord) = keys_page::chord_of(key) else {
            l.said = Some(tr!("That key can't be a shortcut.").into());
            return true;
        };
        if let Some(why) = unusable(&chord) {
            l.said = Some(why);
            return true;
        }
        self.drop.key = chord.to_string();
        self.save_settings();
        self.drop_listen_stop(cx);
        true
    }

    pub(super) fn drop_changed(&self, d: &crate::app_settings::Settings) -> bool {
        self.drop.on != d.drop_terminal
            || self.drop.key != d.drop_terminal_key
            || self.drop.width != d.drop_terminal_width
            || self.drop.height != d.drop_terminal_height
    }

    pub(super) fn drop_reset(&mut self, d: &crate::app_settings::Settings, cx: &mut Context<Self>) {
        self.drop.on = d.drop_terminal;
        self.drop.key.clone_from(&d.drop_terminal_key);
        self.drop.width = d.drop_terminal_width;
        self.drop.height = d.drop_terminal_height;
        self.drop.listening = None;
        self.sync_drop(cx);
    }

    /// The switch, the key and the size.
    pub(super) fn drop_control(&self, enabled: bool, cx: &mut Context<Self>) -> gpui::AnyElement {
        let support = self.drop.desk.support();
        let on = self.drop_on();
        let note = |id: &'static str, text: String, tone| {
            div()
                .debug_selector(move || id.into())
                .max_w(px(320.0))
                .text_size(px(size::CAPTION))
                .text_color(c(tone))
                .child(text)
        };
        let row = |label: &'static str| {
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_end()
                .gap_2()
                .child(
                    div()
                        .text_size(px(size::UI_SECONDARY))
                        .text_color(c(color::TEXT_SECONDARY))
                        .child(label),
                )
        };
        let shares = |all: &[u8]| -> Vec<gpui::SharedString> {
            all.iter()
                .map(|p| format!("{p} %").into()) // l10n: not-ui a number
                .collect()
        };
        let at = |all: &[u8], v: u8| all.iter().position(|p| *p == v).unwrap_or(0);
        let d = div().flex().flex_col().items_end().gap_2().child(
            self.switch(
                "set-drop-terminal",
                on,
                enabled && support != Support::Nothing,
                cx,
                |ws, _, cx| {
                    ws.drop.on = !ws.drop.on;
                    ws.save_settings();
                    ws.sync_drop(cx);
                },
            )
            .debug_selector(|| "set-drop-terminal".into()),
        );
        let d = match support {
            Support::Key => d.child(
                row(tr!(ctx = "drop-down terminal", "Key"))
                    .child(self.drop_key_control(enabled, cx)),
            ),
            Support::Wayland => {
                let command = command_line();
                let copied = command.clone();
                d.child(note(
                    "drop-wayland",
                    tr!("This desktop (Wayland) gives no program a key of its own. In the desktop\u{2019}s keyboard settings, add a shortcut that runs the command below. The desktop also decides where the window opens.").into(),
                    color::TEXT_SECONDARY,
                ))
                .child(
                    row("")
                        .child(
                            div()
                                .max_w(px(320.0))
                                .text_size(px(size::CAPTION))
                                .child(command),
                        )
                        .child(
                            Self::button("drop-copy", "copy", tr!(ctx = "drop-down terminal", "Copy command"), false)
                                .h(px(26.0))
                                .on_click(cx.listener(move |_, _, _, cx| {
                                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                        copied.clone(),
                                    ));
                                })),
                        ),
                )
            }
            Support::Nothing => d.child(note(
                "drop-nothing",
                tr!("Not on this system.").into(),
                color::TEXT_SECONDARY,
            )),
        };
        let said = self.drop.listening.as_ref().and_then(|l| l.said.clone());
        d.children(said.map(|t| note("drop-said", t, color::WARN)))
            .children(
                (self.drop.trouble.clone())
                    .filter(|_| on)
                    .map(|t| note("drop-trouble", t, color::ERROR)),
            )
            .child(
                row(tr!(ctx = "drop-down terminal", "Width")).child(self.segments_of(
                    "set-drop-width",
                    shares(&WIDTHS),
                    at(&WIDTHS, self.drop.width),
                    enabled,
                    cx,
                    |ws, i| ws.drop.width = WIDTHS[i],
                )),
            )
            .child(
                row(tr!(ctx = "drop-down terminal", "Height")).child(self.segments_of(
                    "set-drop-height",
                    shares(&HEIGHTS),
                    at(&HEIGHTS, self.drop.height),
                    enabled,
                    cx,
                    |ws, i| ws.drop.height = HEIGHTS[i],
                )),
            )
            .into_any_element()
    }

    /// The key with its Change button, or the field that listens.
    fn drop_key_control(&self, enabled: bool, cx: &mut Context<Self>) -> gpui::AnyElement {
        if self.drop.listening.is_some() {
            let d = div()
                .id("drop-field")
                .debug_selector(|| "drop-field".into())
                .role(gpui::Role::TextInput)
                .aria_label(tr!("Press the new shortcut. Esc cancels."))
                .h(px(28.0))
                .px_3()
                .flex()
                .items_center()
                .rounded(px(size::R_MD))
                .bg(c(color::RAISED))
                .shadow(theme::focus_ring_inside())
                .text_color(c(color::TEXT_SECONDARY))
                .on_mouse_down_out(cx.listener(|ws, _, _, cx| ws.drop_listen_stop(cx)))
                .child(tr!("Press the new shortcut. Esc cancels."));
            return match &self.drop.focus {
                Some(f) => d.track_focus(f),
                None => d,
            }
            .into_any_element();
        }
        div()
            .flex()
            .items_center()
            .gap_2()
            .children(Chord::parse(&self.drop.key).map(|k| shortcut_caps(keys_page::label_of(&k))))
            .child(
                Self::button(
                    "drop-change",
                    "",
                    tr!(ctx = "drop-down terminal", "Change key\u{2026}"),
                    false,
                )
                .debug_selector(|| "drop-change".into())
                .h(px(26.0))
                .when(!enabled, |d| d.opacity(0.45))
                .when(enabled, |d| {
                    d.on_click(cx.listener(|ws, _, window, cx| ws.drop_listen(window, cx)))
                }),
            )
            .into_any_element()
    }
}

/// Opens the window of the drop-down strip, outside any hub update.
fn open_window(hub: Entity<Workspace>, cx: &mut App) {
    let Some((win, desk, at, scale)) = hub.update(cx, |ws, cx| {
        let s = ws.drop_strip().filter(|&s| ws.strips[s].handle.is_none())?;
        let at = ws.drop_frame(cx);
        Some((
            ws.strips[s].win,
            ws.drop.desk.clone(),
            at,
            ws.desk_scale(cx),
        ))
    }) else {
        return;
    };
    // The size matters here, so the shell starts at its final one; the place is set by `Desk::show` where it can be.
    let bounds = at.map(|r| {
        let p = |v: f64| px((v / scale) as f32);
        Bounds::<Pixels>::new(gpui::point(p(r.x), p(r.y)), gpui::size(p(r.w), p(r.h)))
    });
    let hides = desk.hides();
    // macOS: shown first in its place. Elsewhere GPUI keeps the place of a window that opens hidden and moves it there
    // later (Windows), or can't open one hidden at all.
    let show = !crate::platform::IS_MAC;
    let options = WindowOptions {
        window_bounds: bounds.map(WindowBounds::Windowed),
        titlebar: None,
        focus: show,
        show,
        kind: if hides {
            WindowKind::PopUp
        } else {
            WindowKind::Normal
        },
        is_movable: false,
        is_minimizable: false,
        window_decorations: (!crate::platform::IS_MAC).then_some(gpui::WindowDecorations::Client),
        app_id: Some(crate::about::APP_ID.into()),
        ..Default::default()
    };
    let h = hub.clone();
    let opened = cx.open_window(options, move |window, cx| {
        cx.new(|cx| tab_window::TabWindow::new(h, win, window, cx))
    });
    match opened {
        Ok(handle) => {
            let _ = handle.update(cx, |_, window, cx| {
                hub.update(cx, |ws, cx| ws.drop_opened(window, cx))
            });
        }
        Err(e) => hub.update(cx, |ws, cx| ws.drop_open_failed(e.to_string(), cx)),
    }
}

#[cfg(test)]
#[path = "drop_terminal_tests.rs"]
mod tests;
