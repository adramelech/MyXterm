//! The windows of a remote server's graphical programs in a tab (SSH-018, macOS, experimental: only with the feature
//! `mac-x-server`). The picture, the keys and the mouse go as in the VNC tab (`remote_view`, `myxterm_vnc::input`); what is
//! behind them is `myxterm_x_view`, our own connection to the caged X server of one SSH connection.
//!
//! The tab opens by itself in the background with the first remote window, because that is what the person started in the
//! terminal; the keyboard stays where it is. It takes the keyboard on a click, as every remote desktop does.

use crate::page_scroll::PageScroll;
use crate::paste_guard::{self, PasteCheck, Preview};
use crate::remote_view::capture::{RELEASE_CHORD, is_release_chord, mods, os_reserved};
use crate::remote_view::chrome::{card_frame, note, over_pane, strip_button};
use crate::remote_view::tiles::{self, Tile};
use crate::theme::{self, c, color, size};
use crate::workspace::{env_plate, plate};
use futures::StreamExt as _;
use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use gpui::{
    App, Bounds, ClipboardItem, Context, ElementInputHandler, EntityInputHandler, EventEmitter,
    FocusHandle, Focusable, KeyDownEvent, KeyUpEvent, Keystroke, ModifiersChangedEvent,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, RenderImage, ScrollDelta,
    ScrollEvent, Subscription, Task, UTF16Selection, Window, canvas, div, prelude::*, px,
    size as gsize,
};
use myxterm_l10n::tr;
use myxterm_remote_display::framebuffer::Rect;
use myxterm_vnc::input::{Keyboard, Mouse, button as mouse_button, is_text_key};
use myxterm_vnc::proto::Command;
use myxterm_x_launch::mac::Viewer;
use myxterm_x_server::{Cookie, Mode};
use myxterm_x_view::{Notice, View, WindowInfo};
use std::cell::Cell;
use std::io;
use std::os::unix::net::UnixStream;
use std::rc::Rc;
use std::sync::{Arc, Mutex, PoisonError};

/// What a new server is started with; the tab's own size follows when it is drawn.
const FIRST_SIZE: (u16, u16) = (1024, 768);

/// Fetches the marked text of the remote programs: a new connection that counts as one of them, and the cookie for it.
type Clip = (
    Box<dyn Fn() -> io::Result<UnixStream> + Send + Sync>,
    Cookie,
);

/// A server that has just been started, for a new tab.
pub struct Opened {
    view: View,
    notices: UnboundedReceiver<Notice>,
    host: String,
    prod: bool,
    full: bool,
    clip: Clip,
}

impl Opened {
    /// Waits until there is something to look at. A sign-in alone can start the server: some systems run a program there
    /// that connects and never has a window (`dbus-launch` on Rocky Linux). `None`: the server ended before that.
    pub async fn first_window(mut self) -> Option<Opened> {
        self.view.set_shown(false);
        while !self.view.used() {
            if self.notices.next().await? == Notice::Ended {
                return None;
            }
        }
        Some(self)
    }
}

/// What a tab knows of its server from the start.
struct Tab {
    host: String,
    prod: bool,
    full: bool,
    clip: Clip,
}

/// Where new servers go: the workspace, once it runs.
static TABS: Mutex<Option<UnboundedSender<Opened>>> = Mutex::new(None);

/// The workspace's end. Only one workspace takes them.
pub fn opened() -> UnboundedReceiver<Opened> {
    let (to, from) = unbounded();
    *TABS.lock().unwrap_or_else(PoisonError::into_inner) = Some(to);
    from
}

/// Becomes the window manager of a new server and sends it to a new tab. Runs on the launcher's thread.
pub fn show(v: Viewer) -> Result<(), String> {
    let (tell, notices) = unbounded();
    let look = v.look;
    let tell = Box::new(move |n| {
        look();
        drop(tell.unbounded_send(n));
    });
    let view = View::open(v.stream, &v.cookie, FIRST_SIZE, tell)
        .map_err(|e| format!("MyXterm's X server can't be used: {e}."))?;
    let opened = Opened {
        view,
        notices,
        host: v.mark.host().to_string(),
        prod: v.mark.prod(),
        full: v.mode == Mode::Full,
        clip: (v.door, v.programs),
    };
    let to = TABS.lock().unwrap_or_else(PoisonError::into_inner);
    to.as_ref()
        .and_then(|to| to.unbounded_send(opened).ok())
        .ok_or_else(|| "MyXterm has no window for the remote programs.".to_string())
}

/// A paste that waits for Enter on its card.
struct Asked {
    text: String,
    check: PasteCheck,
    preview: Preview,
    /// The window that was in front. Another one in front by then gets nothing.
    front: Option<u32>,
}

pub struct XView {
    /// `None`: the server is gone.
    view: Option<View>,
    host: String,
    prod: bool,
    full: bool,
    windows: Vec<WindowInfo>,
    focus: FocusHandle,
    keyboard: Keyboard,
    mouse: Mouse,
    captured: bool,
    visible: bool,
    remote: (u16, u16),
    tiles: Vec<Tile>,
    retired: Vec<Arc<RenderImage>>,
    uploaded: tiles::Uploaded,
    bounds: Rc<Cell<Bounds<Pixels>>>,
    device: Rc<Cell<f32>>,
    /// An input-method composition in progress.
    marked: Option<String>,
    clip: Arc<Clip>,
    /// The marked text is being fetched. One at a time.
    copying: bool,
    asked: Option<Asked>,
    asked_scroll: PageScroll,
    /// What came of the last copy or paste, until the next key or click.
    said: Option<&'static str>,
    #[cfg(test)]
    pasted: Vec<String>,
    _notices: Task<()>,
    _subs: Vec<Subscription>,
}

pub enum XViewEvent {
    Close,
}

impl EventEmitter<XViewEvent> for XView {}

impl Focusable for XView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl XView {
    pub fn new(o: Opened, window: &mut Window, cx: &mut Context<Self>) -> XView {
        o.view.set_shown(false);
        let windows = o.view.windows();
        let tab = Tab {
            host: o.host,
            prod: o.prod,
            full: o.full,
            clip: o.clip,
        };
        XView::with(Some(o.view), windows, o.notices, tab, window, cx)
    }

    fn with(
        view: Option<View>,
        windows: Vec<WindowInfo>,
        mut notices: UnboundedReceiver<Notice>,
        tab: Tab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> XView {
        let focus = cx.focus_handle();
        let task = cx.spawn(async move |this, cx| {
            while let Some(n) = notices.next().await {
                if this.update(cx, |v, cx| v.notice(n, cx)).is_err() {
                    return;
                }
            }
        });
        let weak = cx.weak_entity();
        let intercept = cx.intercept_keystrokes(move |ev, window, cx| {
            let took = weak
                .update(cx, |v, cx| v.intercept(&ev.keystroke, window, cx))
                .unwrap_or(false);
            if took {
                cx.stop_propagation();
            }
        });
        let blur = cx.on_blur(&focus, window, |this, _, cx| this.release(cx));
        XView {
            windows,
            view,
            host: tab.host,
            prod: tab.prod,
            full: tab.full,
            focus,
            keyboard: Keyboard::new(),
            mouse: Mouse::new(),
            captured: false,
            visible: false,
            remote: (0, 0),
            tiles: Vec::new(),
            retired: Vec::new(),
            uploaded: tiles::Uploaded::default(),
            bounds: Rc::default(),
            device: Rc::default(),
            marked: None,
            clip: Arc::new(tab.clip),
            copying: false,
            asked: None,
            asked_scroll: PageScroll::default(),
            said: None,
            #[cfg(test)]
            pasted: Vec::new(),
            _notices: task,
            _subs: vec![intercept, blur],
        }
    }

    pub fn title(&self) -> String {
        let front = self.windows.iter().find(|w| w.front);
        match front.filter(|w| !w.title.is_empty()) {
            Some(w) => format!("{} \u{00b7} {}", self.host, quoted(&w.title)),
            None => format!("{} \u{00b7} X11", self.host),
        }
    }

    /// For the lab: whether it is shown, whether it has the keyboard, how many windows, whether the card is up.
    #[cfg(test)]
    pub fn state(&self) -> (bool, bool, usize, bool) {
        let n = self.windows.len();
        (self.visible, self.captured, n, self.asked.is_some())
    }

    pub fn host(&self) -> String {
        self.host.clone()
    }

    pub fn environment(&self) -> Option<String> {
        self.prod.then(|| "PROD".to_string())
    }

    /// Programs are open here, so closing the tab closes them.
    pub fn is_live(&self) -> bool {
        self.view.is_some() && !self.windows.is_empty()
    }

    pub fn is_prod(&self) -> bool {
        self.prod
    }

    pub fn set_visible(&mut self, v: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.visible == v {
            return;
        }
        self.visible = v;
        if !v {
            self.release(cx);
            let gone = self.tiles.drain(..).map(|t| t.image);
            for img in gone.chain(self.retired.drain(..)) {
                let _ = window.drop_image(img);
            }
        }
        if let Some(view) = &self.view {
            view.set_shown(v);
            view.with_framebuffer(|fb| fb.damage_all());
        }
        cx.notify();
    }

    fn notice(&mut self, n: Notice, cx: &mut Context<Self>) {
        match n {
            Notice::Frame if !self.visible => return,
            Notice::Frame => {}
            Notice::Windows => {
                self.windows = self.view.as_ref().map(View::windows).unwrap_or_default();
            }
            Notice::Ended => {
                self.captured = false;
                self.view = None;
                self.windows.clear();
            }
        }
        cx.notify();
    }

    fn send(&self, commands: Vec<Command>) {
        if let Some(v) = &self.view {
            v.input(commands);
        }
    }

    fn release(&mut self, cx: &mut Context<Self>) {
        self.marked = None;
        if self.asked.take().is_some() {
            cx.notify();
        }
        let out = self.keyboard.release_all();
        self.mouse.release_all();
        self.send(out);
        if std::mem::take(&mut self.captured) {
            cx.notify();
        }
    }

    fn capture(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        if self.view.is_some() && !self.captured {
            self.captured = true;
            self.keyboard.begin_capture();
            cx.notify();
        }
    }

    fn front(&self) -> Option<u32> {
        self.windows.iter().find(|w| w.front).map(|w| w.id)
    }

    fn say(&mut self, what: &'static str, cx: &mut Context<Self>) {
        self.said = Some(what);
        cx.notify();
    }

    /// Cmd+V. The remote programs get the clipboard at this moment only, and on the terminal's terms: what would wait on a
    /// card there waits here.
    fn paste_pressed(&mut self, cx: &mut Context<Self>) {
        // Cmd is down on the remote side by now, and a held key would change what the paste key means there.
        let out = self.keyboard.release_all();
        self.send(out);
        let text = cx.read_from_clipboard().and_then(|i| i.text());
        let Some(text) = text.filter(|t| !t.is_empty()) else {
            return self.say(tr!("There is no text on the clipboard."), cx);
        };
        let check = paste_guard::check(&text);
        if !check.needs_confirm(self.prod) {
            return self.paste(text, cx);
        }
        self.asked = Some(Asked {
            check,
            preview: paste_guard::preview(&text),
            text,
            front: self.front(),
        });
        cx.notify();
    }

    fn paste(&mut self, text: String, cx: &mut Context<Self>) {
        #[cfg(test)]
        self.pasted.push(text.clone());
        if self.view.as_ref().is_some_and(|v| !v.paste(text)) {
            self.say(tr!("Not pasted: the text is longer than 1 MB, or the remote programs don't keep up."), cx);
        }
    }

    /// A key while the card is shown: nothing goes to the remote programs.
    fn answer(&mut self, key: &str, cx: &mut Context<Self>) {
        match key {
            "enter" => {
                let Some(a) = self.asked.take() else { return };
                if a.front == self.front() {
                    self.paste(a.text, cx);
                } else {
                    self.say(tr!("Not pasted: another window came to the front."), cx);
                }
            }
            "escape" => self.asked = None,
            _ => return,
        }
        cx.notify();
    }

    /// Cmd+C: the marked text of the remote programs, on a thread that may block (three seconds at most).
    fn copy_pressed(&mut self, cx: &mut Context<Self>) {
        let out = self.keyboard.release_all();
        self.send(out);
        if self.view.is_none() || std::mem::replace(&mut self.copying, true) {
            return;
        }
        let clip = self.clip.clone();
        let fetched = cx
            .background_executor()
            .spawn(async move { myxterm_x_view::copy((clip.0)()?, &clip.1) });
        cx.spawn(async move |this, cx| {
            let got = fetched.await;
            let _ = this.update(cx, |v, cx| {
                v.copying = false;
                // Whoever has left the tab may have copied something else by now.
                if !v.captured {
                    return;
                }
                match got {
                    Ok(Some(text)) => {
                        cx.write_to_clipboard(ClipboardItem::new_string(text));
                        v.say(tr!(ctx = "remote programs", "Copied."), cx);
                    }
                    Ok(None) => v.say(tr!("No text is marked in the remote windows."), cx),
                    Err(e) if e.kind() == io::ErrorKind::ConnectionRefused => v.say(
                        tr!("Not copied: too many remote programs are open. Close one."),
                        cx,
                    ),
                    Err(_) => v.say(
                        tr!("Not copied: the remote program didn't hand over its text."),
                        cx,
                    ),
                }
            });
        })
        .detach();
    }

    fn intercept(&mut self, k: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.asked.is_some() && self.focus.is_focused(window) {
            if os_reserved(k) {
                return false;
            }
            self.answer(&k.key, cx);
            return true;
        }
        if !self.captured || !self.focus.is_focused(window) || self.marked.is_some() {
            return false;
        }
        if self.said.take().is_some() {
            cx.notify();
        }
        self.keyboard.note_down(&k.key);
        if is_release_chord(k) {
            self.release(cx);
            return true;
        }
        let m = &k.modifiers;
        if m.platform && !m.control && !m.alt && !m.shift {
            match k.key.as_str() {
                "v" => {
                    self.paste_pressed(cx);
                    return true;
                }
                "c" => {
                    self.copy_pressed(cx);
                    return true;
                }
                _ => {}
            }
        }
        // Text goes through the OS text-input system (`replace_text_in_range`).
        if os_reserved(k) || is_text_key(&k.key, k.key_char.as_deref(), mods(&k.modifiers)) {
            return false;
        }
        let out = self
            .keyboard
            .key_down(&k.key, k.key_char.as_deref(), mods(&k.modifiers));
        self.send(out);
        true
    }

    fn key_down(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !self.captured && ev.keystroke.key == "enter" {
            self.capture(window, cx);
            cx.stop_propagation();
        }
    }

    /// Keys and the mouse go to the remote programs.
    fn typing(&self) -> bool {
        self.captured && self.asked.is_none()
    }

    fn key_up(&mut self, ev: &KeyUpEvent, window: &mut Window, _: &mut Context<Self>) {
        if self.typing() && self.marked.is_none() && self.focus.is_focused(window) {
            let k = &ev.keystroke;
            let out = self.keyboard.key_up(&k.key, mods(&k.modifiers));
            self.send(out);
        }
    }

    fn modifiers(&mut self, ev: &ModifiersChangedEvent, _: &mut Window, _: &mut Context<Self>) {
        if self.typing() {
            let out = self.keyboard.modifiers_changed(mods(&ev.modifiers));
            self.send(out);
        }
    }

    fn at(&self, pos: gpui::Point<Pixels>) -> (u16, u16) {
        tiles::place(self.bounds.get(), self.remote, self.device.get()).to_remote(pos)
    }

    fn mouse_down(&mut self, ev: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.asked.is_some() {
            return cx.stop_propagation();
        }
        self.said = None;
        // The first click takes the keyboard; it is also delivered.
        self.capture(window, cx);
        if let Some(b) = button(ev.button) {
            let (x, y) = self.at(ev.position);
            let c = self.mouse.button(b, true, x, y);
            self.send(vec![c]);
        }
        cx.stop_propagation();
    }

    fn mouse_up(&mut self, ev: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(b) = button(ev.button).filter(|_| self.typing()) {
            let (x, y) = self.at(ev.position);
            let c = self.mouse.button(b, false, x, y);
            self.send(vec![c]);
            cx.stop_propagation();
        }
    }

    fn mouse_move(&mut self, ev: &MouseMoveEvent, _: &mut Window, _: &mut Context<Self>) {
        if self.typing() {
            let (x, y) = self.at(ev.position);
            let c = self.mouse.moved(x, y);
            self.send(vec![c]);
        }
    }

    fn scroll(&mut self, ev: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.typing() {
            let out = match ev.delta {
                ScrollDelta::Pixels(p) => self.mouse.scroll(p.x.into(), p.y.into(), false),
                ScrollDelta::Lines(p) => self.mouse.scroll(p.x, p.y, true),
            };
            self.send(out);
            cx.stop_propagation();
        }
    }

    fn upload(&mut self) {
        let Some(v) = &self.view else { return };
        let exact = tiles::place(self.bounds.get(), self.remote, self.device.get()).exact;
        v.with_framebuffer(|fb| {
            self.remote = (fb.width(), fb.height());
            tiles::upload(
                fb,
                &mut self.tiles,
                &mut self.retired,
                &mut self.uploaded,
                exact,
            );
        });
    }

    /// The terminal's paste card, with the same words.
    fn card(&self) -> Option<gpui::Div> {
        let a = self.asked.as_ref()?;
        let card = crate::admin::paste_card(
            a.check.lines,
            a.check.breaks > 0,
            self.prod,
            false,
            crate::admin::PasteGroup::No,
            a.check.hidden,
            false,
        );
        let original = card
            .original
            .map(|o| crate::lang::original_block(Some(o.title), vec![o.body]));
        let body = div()
            .debug_selector(|| "x-paste".into())
            .flex()
            .flex_col()
            .gap_2()
            .child(card.text.body)
            .children(original)
            .child(paste_guard::preview_element(&a.preview))
            .child(note(card.text.hint, color::TEXT_TERTIARY));
        Some(over_pane(
            &self.asked_scroll,
            card_frame(self.prod, card.text.title, body),
        ))
    }

    fn strip(&self, focused: bool, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let hint = match (self.view.is_some(), self.captured) {
            (false, _) => String::new(),
            _ if self.said.is_some() => self.said.unwrap_or_default().to_string(),
            (_, true) => tr!(
                ctx = "short strip hint",
                "{chord} releases",
                chord = RELEASE_CHORD
            ),
            _ => tr!("click to control").to_string(),
        };
        let windows = self.windows.iter().enumerate().map(|(i, w)| {
            let id = w.id;
            div()
                .flex()
                .flex_none()
                .items_center()
                .child(
                    div()
                        .id(("x-window", i))
                        .debug_selector(move || format!("x-window-{i}"))
                        .max_w(px(180.0))
                        .px_2()
                        .truncate()
                        .cursor_pointer()
                        .rounded(px(size::R_SM))
                        // The remote program wrote it, so it never looks like words of ours.
                        .text_color(c(color::ENV_SLATE))
                        .when(w.front, |d| d.bg(c(color::HOVER)))
                        .hover(|s| s.bg(c(color::HOVER)))
                        .child(match w.title.is_empty() {
                            true => format!("{}", i + 1),
                            false => quoted(&w.title),
                        })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if let Some(v) = &this.view {
                                v.bring_to_front(id);
                            }
                            this.capture(window, cx);
                        })),
                )
                .child(
                    div()
                        .id(("x-window-close", i))
                        .aria_label(tr!(ctx = "remote desktop", "Close"))
                        .px_1()
                        .cursor_pointer()
                        .hover(|s| s.bg(c(color::HOVER)))
                        .child("\u{00d7}")
                        .on_click(cx.listener(move |this, _, _, _| {
                            if let Some(v) = &this.view {
                                v.close(id);
                            }
                        })),
                )
        });
        div()
            .h(px(size::IDENTITY_STRIP))
            .flex_none()
            .px_2()
            .flex()
            .items_center()
            .gap_2()
            .overflow_hidden()
            .bg(c(if focused { color::RAISED } else { color::APP }))
            .text_size(px(size::UI_SECONDARY))
            .text_color(c(color::TEXT_SECONDARY))
            .when_some(self.environment(), |d, env| d.child(env_plate(&env, true)))
            .child(
                div()
                    .flex_none()
                    .max_w(px(260.0))
                    .truncate()
                    .font_family(theme::MONO_FONT)
                    .text_color(c(if focused {
                        color::TEXT
                    } else {
                        color::TEXT_TERTIARY
                    }))
                    .child(self.host.clone()),
            )
            .child(plate(
                if self.full {
                    "X11 \u{00b7} FULL"
                } else {
                    "X11 \u{00b7} LIMITED"
                }
                .into(),
                if self.full {
                    color::WARN
                } else {
                    color::TEXT_TERTIARY
                },
                self.full,
            ))
            .children(windows)
            .child(div().flex_1())
            .child(div().flex_shrink(1.0).min_w_0().truncate().child(hint))
    }
}

/// Text of a remote program.
fn quoted(title: &str) -> String {
    format!("\u{201c}{title}\u{201d}")
}

fn button(b: MouseButton) -> Option<u8> {
    match b {
        MouseButton::Left => Some(mouse_button::LEFT),
        MouseButton::Middle => Some(mouse_button::MIDDLE),
        MouseButton::Right => Some(mouse_button::RIGHT),
        MouseButton::Navigate(_) => None,
    }
}

impl Render for XView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        for img in self.retired.drain(..) {
            let _ = window.drop_image(img);
        }
        if self.visible {
            self.upload();
        }
        let live = self.view.is_some();
        let tiles: Vec<(Rect, Arc<RenderImage>)> = match live {
            true => (self.tiles.iter().map(|t| (t.rect, t.image.clone()))).collect(),
            false => Vec::new(),
        };
        let (remote, uploaded) = (self.remote, self.uploaded);
        let (bounds_cell, device_cell) = (self.bounds.clone(), self.device.clone());
        let me = cx.entity();
        let (sized, input, input_focus) = (me.clone(), me.clone(), self.focus.clone());
        let surface = canvas(
            move |bounds, window, cx| {
                bounds_cell.set(bounds);
                let device = window.scale_factor();
                device_cell.set(device);
                let side = |p: Pixels| f32::from(p).floor().clamp(0.0, f32::from(u16::MAX)) as u16;
                if let Some(v) = &sized.read(cx).view {
                    v.resize(side(bounds.size.width), side(bounds.size.height));
                }
                if uploaded.outdated(bounds, remote, device) {
                    cx.notify(sized.entity_id());
                }
            },
            move |bounds, _, window, cx| {
                myxterm_ui_scale::handle_input(
                    window,
                    &input_focus,
                    ElementInputHandler::new(bounds, input),
                    cx,
                );
                tiles::paint(bounds, remote, tiles, window);
            },
        )
        .absolute()
        .size_full();
        let text = match (live, self.windows.is_empty()) {
            (false, _) => Some(tr!(
                "The remote programs are closed, or the connection ended."
            )),
            (true, true) => Some(tr!(
                "No remote window is open. Start a program in the terminal."
            )),
            _ => None,
        };
        let focused = self.focus.contains_focused(window, cx);
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(self.strip(focused, cx))
            .child(
                div()
                    .id("x-desktop")
                    .debug_selector(|| "x-desktop".into())
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .overflow_hidden()
                    .bg(c(if text.is_some() {
                        color::TERMINAL
                    } else {
                        0x000000
                    }))
                    .track_focus(&self.focus)
                    .key_context("RemoteDesktop")
                    .aria_label(self.title())
                    .on_key_down(cx.listener(Self::key_down))
                    .on_key_up(cx.listener(Self::key_up))
                    .on_modifiers_changed(cx.listener(Self::modifiers))
                    .on_any_mouse_down(cx.listener(Self::mouse_down))
                    .capture_any_mouse_up(cx.listener(Self::mouse_up))
                    .on_mouse_move(cx.listener(Self::mouse_move))
                    .on_scroll(cx.listener(Self::scroll))
                    .when(live, |d| d.child(surface))
                    .when_some(text, |d, t| {
                        d.child(
                            div()
                                .absolute()
                                .inset_0()
                                .flex()
                                .flex_col()
                                .gap_2()
                                .items_center()
                                .justify_center()
                                .bg(c(color::TERMINAL))
                                .text_color(c(color::TEXT_SECONDARY))
                                .child(t)
                                .when(!live, |d| {
                                    d.child(
                                        strip_button(
                                            "x-close",
                                            tr!(ctx = "remote desktop", "Close"),
                                        )
                                        .on_click(
                                            cx.listener(|_, _, _, cx| cx.emit(XViewEvent::Close)),
                                        ),
                                    )
                                }),
                        )
                    })
                    .children(self.card()),
            )
    }
}

/// Committed text goes to the remote program as keysyms; pre-edit text waits until the input method commits it.
impl EntityInputHandler for XView {
    fn text_for_range(
        &mut self,
        range: std::ops::Range<usize>,
        adjusted: &mut Option<std::ops::Range<usize>>,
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
        adjusted.replace(start..end);
        Some(String::from_utf16_lossy(&units[start..end]))
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let end = self
            .marked
            .as_deref()
            .map_or(0, |m| m.encode_utf16().count());
        Some(UTF16Selection {
            range: end..end,
            reversed: false,
        })
    }

    fn marked_text_range(
        &self,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<std::ops::Range<usize>> {
        self.marked.as_deref().map(|m| 0..m.encode_utf16().count())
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
            self.keyboard.composition_changed();
        }
        if self.typing() && self.focus.is_focused(window) {
            let out = self.keyboard.text(text);
            self.send(out);
        }
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<std::ops::Range<usize>>,
        text: &str,
        _: Option<std::ops::Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) {
        if self.typing() {
            self.keyboard.composition_changed();
            self.marked = (!text.is_empty()).then(|| text.to_string());
        }
    }

    fn bounds_for_range(
        &mut self,
        _: std::ops::Range<usize>,
        element: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        Some(Bounds::new(element.origin, gsize(px(1.0), px(20.0))))
    }

    fn character_index_for_point(
        &mut self,
        _: gpui::Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Entity, TestAppContext, VisualTestContext};

    fn window(id: u32, title: &str, front: bool) -> WindowInfo {
        WindowInfo {
            id,
            title: title.into(),
            front,
        }
    }

    /// A tab that has the keyboard, without a server behind it.
    fn tab(cx: &mut TestAppContext, prod: bool) -> (Entity<XView>, &mut VisualTestContext) {
        cx.update(crate::text_input::bind_keys);
        cx.add_window_view(|w, cx| {
            let tab = Tab {
                host: "web01".into(),
                prod,
                full: false,
                clip: (
                    Box::new(|| Err(io::ErrorKind::ConnectionRefused.into())),
                    Cookie::default(),
                ),
            };
            let windows = vec![window(1, "one", false), window(2, "two", true)];
            let mut v = XView::with(None, windows, unbounded().1, tab, w, cx);
            w.focus(&v.focus, cx);
            v.captured = true;
            v
        })
    }

    fn clipboard(cx: &mut VisualTestContext, text: &str) {
        cx.write_to_clipboard(ClipboardItem::new_string(text.into()));
    }

    fn state(v: &Entity<XView>, cx: &mut VisualTestContext) -> (bool, Vec<String>) {
        v.read_with(cx, |v, _| (v.asked.is_some(), v.pasted.clone()))
    }

    #[gpui::test]
    fn several_lines_wait_for_enter_as_in_a_terminal(cx: &mut TestAppContext) {
        let (v, cx) = tab(cx, false);
        clipboard(cx, "one line");
        cx.simulate_keystrokes("cmd-v");
        assert_eq!(state(&v, cx), (false, vec!["one line".to_string()]));

        clipboard(cx, "a\nb");
        cx.simulate_keystrokes("cmd-v x");
        assert_eq!(state(&v, cx), (true, vec!["one line".to_string()]));
        cx.simulate_keystrokes("escape enter");
        assert_eq!(state(&v, cx), (false, vec!["one line".to_string()]));
        cx.simulate_keystrokes("cmd-v enter");
        let both = vec!["one line".to_string(), "a\nb".to_string()];
        assert_eq!(state(&v, cx), (false, both));
    }

    #[gpui::test]
    fn on_prod_one_line_break_is_enough_for_the_card(cx: &mut TestAppContext) {
        let (v, cx) = tab(cx, true);
        clipboard(cx, "reboot\n");
        cx.simulate_keystrokes("cmd-v");
        assert_eq!(state(&v, cx), (true, vec![]));
    }

    /// What was confirmed for one window doesn't go to one that a remote program puts in front of it meanwhile.
    #[gpui::test]
    fn a_confirmed_paste_never_goes_to_another_window(cx: &mut TestAppContext) {
        let (v, cx) = tab(cx, false);
        clipboard(cx, "a\nb");
        cx.simulate_keystrokes("cmd-v");
        v.update(cx, |v, _| {
            v.windows = vec![window(2, "two", false), window(3, "three", true)];
        });
        cx.simulate_keystrokes("enter");
        assert_eq!(state(&v, cx), (false, vec![]));
        assert!(v.read_with(cx, |v, _| v.said.is_some()), "and it is said");
    }

    /// The tab that lost the keyboard has no card that a later Enter could answer.
    #[gpui::test]
    fn the_card_goes_with_the_keyboard(cx: &mut TestAppContext) {
        let (v, cx) = tab(cx, false);
        clipboard(cx, "a\nb");
        cx.simulate_keystrokes("cmd-v");
        v.update(cx, |v, cx| v.release(cx));
        assert_eq!(state(&v, cx), (false, vec![]));
    }

    #[gpui::test]
    fn a_title_from_the_server_stands_in_quotes(cx: &mut TestAppContext) {
        let (v, cx) = tab(cx, true);
        let title = v.read_with(cx, |v, _| v.title());
        assert_eq!(title, "web01 \u{00b7} \u{201c}two\u{201d}");
    }
}
