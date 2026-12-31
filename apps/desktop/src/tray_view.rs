//! The icon in the menu bar, the notification area or the panel (APP-107): show and hide MyXterm, lock it, quit. Off by
//! default; what the systems have is in `myxterm-tray`.
//!
//! - macOS hides the program, as Command+H does.
//! - Windows takes the windows off the screen and the taskbar. Their tabs count as background tabs meanwhile, and
//!   nothing is drawn.
//! - Linux minimizes them: under Wayland a program can't hide its windows, so they stay in the taskbar.
//!
//! No hidden program without an icon: hiding needs one that the system shows, and when it goes (the panel ended, the
//! setting is turned off) the windows are back at once, without taking the keyboard.
//!
//! As in drop_terminal.rs, every call that hides or shows a window runs from a task, outside any update.

use super::strips::WinId;
use super::*;
use gpui::{AnyWindowHandle, AsyncApp};
use myxterm_tray::{Handle, Icon, Look, OnTold, Row, Step, Told, pressed};
use std::any::Any;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

/// The setting's id (settings_page.rs).
pub(super) const SETTING: &str = "tray_icon";

/// How windows go away here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Way {
    /// The whole program (macOS), which also remembers that it is hidden.
    Program,
    /// Each window (Windows).
    Windows,
    /// Each window is minimized (Linux).
    Minimize,
}

/// What only the operating system can do. Tests have one of their own.
pub(super) trait Desk {
    /// The icon stays while the returned value lives.
    fn put(&self, look: Look, on: OnTold) -> Result<Box<dyn Any>, String>;
    fn way(&self) -> Way;
    fn hide(&self, window: AnyWindowHandle, cx: &mut AsyncApp);
    fn show(&self, window: AnyWindowHandle, front: bool, cx: &mut AsyncApp);
    fn hide_program(&self, cx: &mut AsyncApp);
    fn show_program(&self, cx: &mut AsyncApp);
}

#[cfg_attr(test, allow(dead_code))] // tests have a desk of their own
struct Here;

impl Desk for Here {
    fn put(&self, look: Look, on: OnTold) -> Result<Box<dyn Any>, String> {
        Icon::put(look, on).map(|i| Box::new(i) as Box<dyn Any>)
    }

    fn way(&self) -> Way {
        if crate::platform::IS_MAC {
            Way::Program
        } else if myxterm_tray::HIDES_WINDOWS {
            Way::Windows
        } else {
            Way::Minimize
        }
    }

    fn hide(&self, window: AnyWindowHandle, cx: &mut AsyncApp) {
        if self.way() == Way::Minimize {
            let _ = window.update(cx, |_, w, _| w.minimize_window());
        } else if let Ok(Some(h)) = window.update(cx, |_, w, _| Handle::of(w)) {
            myxterm_tray::hide(h);
        }
    }

    fn show(&self, window: AnyWindowHandle, front: bool, cx: &mut AsyncApp) {
        if self.way() == Way::Windows
            && let Ok(Some(h)) = window.update(cx, |_, w, _| Handle::of(w))
        {
            myxterm_tray::show(h, front);
        } else if front {
            let _ = window.update(cx, |_, w, _| w.activate_window());
        }
    }

    fn hide_program(&self, cx: &mut AsyncApp) {
        cx.update(|cx| cx.hide());
    }

    fn show_program(&self, cx: &mut AsyncApp) {
        myxterm_tray::show_program();
        cx.update(|cx| cx.activate(true));
    }
}

pub(super) struct Tray {
    pub(super) on: bool,
    desk: Rc<dyn Desk>,
    icon: Option<Box<dyn Any>>,
    told: Option<gpui::Task<()>>,
    /// The system shows the icon.
    here: bool,
    /// It said that it doesn't.
    refused: bool,
    /// The windows were taken off the screen here, so nobody can see them. Only with [`Way::Windows`]: the other systems
    /// know it themselves.
    hidden: bool,
    /// The window that has or last had the keyboard: it is in front again when the windows come back.
    last: WinId,
    /// It has the keyboard.
    front: bool,
    /// When it lost it.
    lost: Option<Instant>,
}

impl Tray {
    pub(super) fn new(on: bool) -> Self {
        Self {
            on,
            #[cfg(not(test))]
            desk: Rc::new(Here),
            #[cfg(test)]
            desk: Rc::new(tests::NoDesk),
            icon: None,
            told: None,
            here: false,
            refused: false,
            hidden: false,
            last: WinId::MAIN,
            front: false,
            lost: None,
        }
    }
}

/// The app's icon as the panel wants it: 32 x 32, ARGB in network byte order.
#[cfg(target_os = "linux")]
fn picture() -> Option<(i32, i32, Vec<u8>)> {
    let i = image::load_from_memory(crate::assets::APP_ICON_PNG).ok()?;
    let i = i.thumbnail(32, 32).into_rgba8();
    let (w, h) = i.dimensions();
    let argb = (i.pixels())
        .flat_map(|p| [p[3], p[0], p[1], p[2]])
        .collect();
    Some((w.try_into().ok()?, h.try_into().ok()?, argb))
}

#[cfg(not(target_os = "linux"))]
fn picture() -> Option<(i32, i32, Vec<u8>)> {
    None
}

fn look(way: Way) -> Look {
    Look {
        show: tr!(ctx = "tray icon", "Show MyXterm").into(),
        hide: hide_text(way).into(),
        lock: Some(tr!(ctx = "tray icon", "Lock MyXterm").into()),
        quit: tr!(ctx = "tray icon", "Quit MyXterm").into(),
        tip: "MyXterm".into(), // l10n: not-ui the app's name
        picture: picture(),
    }
}

fn hide_text(way: Way) -> &'static str {
    match way {
        Way::Minimize => tr!(ctx = "tray icon", "Minimize MyXterm"),
        _ => tr!(ctx = "tray icon", "Hide MyXterm"),
    }
}

/// The palette's row.
pub(crate) fn hide_label() -> &'static str {
    hide_text(Here.way())
}

/// Why the palette's command is greyed.
pub(super) fn no_icon() -> &'static str {
    tr!(
        "Only with MyXterm\u{2019}s icon, so that you find it again: Settings, Workspaces turns it on"
    )
}

pub(crate) fn setting_label() -> &'static str {
    if crate::platform::IS_MAC {
        tr!("Icon in the menu bar")
    } else if cfg!(windows) {
        tr!("Icon in the notification area")
    } else {
        tr!("Icon in the panel")
    }
}

pub(crate) fn setting_help() -> &'static str {
    if crate::platform::IS_MAC {
        tr!(
            "Its menu shows and hides MyXterm, locks it and quits it. What runs in the tabs goes on while MyXterm is hidden."
        )
    } else if cfg!(windows) {
        tr!(
            "A click on it hides the windows, also from the taskbar, and brings them back; its menu also locks and quits MyXterm. What runs in the tabs goes on while the windows are hidden. Windows may put the icon behind the arrow beside the clock."
        )
    } else {
        tr!(
            "A click on it minimizes the windows and brings them back; its menu also locks and quits MyXterm. What runs in the tabs goes on meanwhile. Not every desktop shows such icons; GNOME needs an extension for them."
        )
    }
}

impl Workspace {
    /// Follows the setting: asks for the icon, or takes it away.
    pub(super) fn sync_tray(&mut self, cx: &mut Context<Self>) {
        cx.notify();
        if !self.tray.on || self.shut_down {
            self.tray_release();
            if self.tray.hidden {
                self.tray_show(false, cx);
            }
            return;
        }
        if self.tray.icon.is_some() {
            return;
        }
        let (tx, mut rx) = futures::channel::mpsc::unbounded::<Told>();
        let on: OnTold = Arc::new(move |t| {
            let _ = tx.unbounded_send(t);
        });
        let desk = self.tray.desk.clone();
        match desk.put(look(desk.way()), on) {
            Ok(icon) => {
                self.tray.icon = Some(icon);
                self.tray.told = Some(cx.spawn(async move |ws, cx| {
                    use futures::StreamExt as _;
                    while let Some(t) = rx.next().await {
                        if ws.update(cx, |ws, cx| ws.tray_told(t, cx)).is_err() {
                            break;
                        }
                    }
                }));
            }
            Err(e) => {
                eprintln!("myxterm: no icon: {e}"); // l10n: not-ui log text
                self.tray.refused = true;
            }
        }
    }

    /// The end of the run, or turned off.
    pub(super) fn tray_release(&mut self) {
        self.tray.icon = None;
        self.tray.told = None;
        self.tray.here = false;
        self.tray.refused = false;
    }

    fn tray_told(&mut self, told: Told, cx: &mut Context<Self>) {
        if self.shut_down || self.way_in(app_lock::WayIn::Tray, cx) != app_lock::Pass::Go {
            return;
        }
        match told {
            Told::Here(here) => {
                self.tray.here = here;
                self.tray.refused = !here;
                if !here && self.tray.hidden {
                    self.tray_show(false, cx);
                }
                cx.notify();
            }
            Told::Pressed => {
                let lost = self.tray.lost.map(|t| t.elapsed());
                match pressed(self.tray.hidden, self.tray.front, lost) {
                    Step::Show => self.tray_show(true, cx),
                    Step::Hide => self.tray_hide(cx),
                }
            }
            Told::Chosen(Row::Show) => self.tray_show(true, cx),
            Told::Chosen(Row::Hide) => self.tray_hide(cx),
            // In view: the card says that it is locked, or a banner why it isn't.
            Told::Chosen(Row::Lock) => {
                self.tray_show(true, cx);
                self.in_strip(WinId::MAIN, cx, |ws, window, cx| ws.lock_now(window, cx));
            }
            // The question about live sessions needs a window.
            Told::Chosen(Row::Quit) => {
                self.tray_show(true, cx);
                quit_guarded(cx);
            }
        }
    }

    /// Every window but the drop-down terminal's, which has its own key; the one that had the keyboard last.
    fn tray_windows(&self, cx: &App) -> Vec<AnyWindowHandle> {
        let drop = (self.strips.iter().enumerate())
            .find(|(s, _)| self.strip_is_drop(*s))
            .and_then(|(_, strip)| strip.handle);
        let last = (self.strip_ix(self.tray.last))
            .and_then(|s| self.strips[s].handle)
            .filter(|h| Some(*h) != drop)
            .unwrap_or(self.main);
        let mut all = cx.windows();
        all.retain(|h| Some(*h) != drop && *h != last);
        all.push(last);
        all
    }

    pub(super) fn tray_hide(&mut self, cx: &mut Context<Self>) {
        if self.tray.icon.is_none() || !self.tray.here {
            self.info = Some(no_icon().to_owned());
            cx.notify();
            return;
        }
        let desk = self.tray.desk.clone();
        let way = desk.way();
        if way == Way::Program {
            cx.spawn(async move |_, cx| desk.hide_program(cx)).detach();
            return;
        }
        if self.drop_shown() {
            self.drop_hide(cx);
        }
        self.tray.hidden = way == Way::Windows;
        self.tray.front = false;
        self.tray.lost = None;
        let all = self.tray_windows(cx);
        cx.notify();
        cx.spawn(async move |_, cx| {
            for w in all {
                desk.hide(w, cx);
            }
        })
        .detach();
    }

    /// Brings the windows back; `front`: the last one with the keyboard, because the user asked for it.
    pub(super) fn tray_show(&mut self, front: bool, cx: &mut Context<Self>) {
        self.tray.hidden = false;
        let desk = self.tray.desk.clone();
        let all = self.tray_windows(cx);
        cx.notify();
        cx.spawn(async move |_, cx| {
            if desk.way() == Way::Program {
                desk.show_program(cx);
            }
            let last = all.len().saturating_sub(1);
            for (i, w) in all.into_iter().enumerate() {
                desk.show(w, front && i == last, cx);
            }
        })
        .detach();
    }

    /// A window got or lost the keyboard.
    pub(super) fn tray_active(&mut self, win: WinId, active: bool) {
        if active {
            self.tray.last = win;
            self.tray.front = true;
            // Shown by something else, a click on a notification for example.
            self.tray.hidden = false;
        } else if self.tray.last == win && self.tray.front {
            self.tray.front = false;
            self.tray.lost = Some(Instant::now());
        }
    }

    pub(super) fn tray_hidden(&self) -> bool {
        self.tray.hidden
    }

    /// Why "Hide MyXterm" is greyed.
    pub(super) fn tray_blocked(&self) -> Option<&'static str> {
        (!self.tray.here).then(no_icon)
    }

    /// Whether the user can't see strip `s`: hidden with every window, or the drop-down terminal's while it is up.
    pub(super) fn strip_unseen(&self, s: usize) -> bool {
        self.strip_hidden(s) || (self.tray.hidden && !self.strip_is_drop(s))
    }

    pub(super) fn tray_control(&self, enabled: bool, cx: &mut Context<Self>) -> gpui::AnyElement {
        div()
            .flex()
            .flex_col()
            .items_end()
            .gap_2()
            .child(
                self.switch("set-tray-icon", self.tray.on, enabled, cx, |ws, _, cx| {
                    ws.tray.on = !ws.tray.on;
                    ws.save_settings();
                    ws.sync_tray(cx);
                })
                .debug_selector(|| "set-tray-icon".into()),
            )
            .when(self.tray.on && self.tray.refused, |d| {
                d.child(
                    div()
                        .debug_selector(|| "tray-refused".into())
                        .max_w(px(320.0))
                        .text_size(px(size::CAPTION))
                        .text_color(c(color::WARN))
                        .child(tr!("This desktop doesn\u{2019}t show the icon, so MyXterm stays in its windows.")),
                )
            })
            .into_any_element()
    }
}

#[cfg(test)]
#[path = "tray_tests.rs"]
mod tests;
