//! The administrator window's terminal view: the smallest honest terminal for 0.1.4 (issue #360).
//!
//! The app's own terminal view (`apps/desktop/src/terminal_view.rs`) lives in the desktop crate, which links saved
//! sessions, the vault, SSH, RDP, tunnels and the updater, so it can't be reused here without dragging all of that
//! into an administrator process. This view uses the same terminal core (`myxterm-terminal`: ConPTY and the VT
//! engine) and the same key encoder (`myxterm_terminal::keys`), and draws the grid itself. What it has: text with
//! colours and bold/italic/underline, wide characters, the cursor, IME and dead keys through the OS input system,
//! resize, wheel scrollback, mouse selection with copy, and paste under the strict rule. What it leaves out on
//! purpose: settings, themes, fonts other than the bundled one, links, search, logging, multi-input, snippets, mouse
//! reporting to programs, the shell's own window title, and any clipboard write a program asks for (OSC 52).
//!
//! The marking (ADR-0015, review section 6): "ADMIN" in the window title, a dash-dot frame on all four edges (the
//! app's ADMIN band pattern, so it is told by shape and text, not colour), and a strip with the ADMIN plate, the shell
//! and the account it runs as. None of it can be hidden.

use crate::paste::{Check, confirm_text, more_text, preview};
use gpui::{
    App, Bounds, ClipboardItem, Context, ElementInputHandler, EntityInputHandler, FocusHandle,
    FontStyle, FontWeight, Hsla, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, Pixels, Point, ScrollEvent, SharedString, Task, TextAlign, TextRun,
    UTF16Selection, UnderlineStyle, Window, WindowAppearance, canvas, div, fill, point, prelude::*,
    px, rgb, size as gsize,
};
use myxterm_terminal::keys::{self, Mods, Route};
use myxterm_terminal::{
    CellSide, Command, Notice, NoticeInbox, NoticeSet, Palette, SelectKind, Session, Size, Snapshot,
};
use std::sync::Arc;
use unicode_width::UnicodeWidthChar;

/// The bundled terminal font (the app's), so nothing is loaded from a user font folder by name.
pub const FONT_FAMILY: &str = "JetBrains Mono";
const FONT_SIZE: f32 = 13.0;
const LINE_HEIGHT: f32 = 1.2;
const PAD_X: f32 = 8.0;
const PAD_Y: f32 = 6.0;
/// The frame band's thickness and its dash-dot pattern ((on, off) px), the app's ADMIN band.
const BAND: f32 = 3.0;
const BAND_PATTERN: [(f32, f32); 2] = [(9.0, 3.0), (3.0, 3.0)];
const STRIP_H: f32 = 26.0;
/// At most this many lines per wheel event.
const WHEEL_MAX_LINES: usize = 50;

/// The bundled font files.
pub fn fonts() -> Vec<std::borrow::Cow<'static, [u8]>> {
    vec![
        std::borrow::Cow::Borrowed(
            include_bytes!("../../../apps/desktop/assets/fonts/JetBrainsMono-Regular.ttf")
                .as_slice(),
        ),
        std::borrow::Cow::Borrowed(
            include_bytes!("../../../apps/desktop/assets/fonts/JetBrainsMono-Bold.ttf").as_slice(),
        ),
    ]
}

/// What the window says about itself.
#[derive(Clone, Debug)]
pub struct Labels {
    /// The window title (ADMIN, the shell, the account).
    pub title: String,
    /// The strip's text after the ADMIN plate.
    pub strip: String,
    /// The strip's text once the shell ended.
    pub ended: String,
    /// Windows high-contrast mode, read once at start: the high-contrast palette instead of light or dark.
    pub high_contrast: bool,
}

/// Starts `command` on a new PTY, then opens the window and runs until it is closed. A shell that can't start is an
/// error before any window opens.
pub fn run(labels: Labels, command: Command) -> std::io::Result<()> {
    let inbox = Arc::new(NoticeInbox::default());
    let post = inbox.clone();
    let size = Size {
        cols: 100,
        rows: 30,
        cell_width: 8,
        cell_height: 16,
    };
    let session = Session::spawn(&command, size, move |n: Notice| post.post(n))?;
    let mut start = Some((session, inbox));
    gpui::Application::with_platform(gpui_platform::current_platform(false)).run(
        move |cx: &mut App| {
            if let Err(e) = cx.text_system().add_fonts(fonts()) {
                eprintln!("myxterm-admin-shell: the bundled font did not load: {e}");
            }
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();
            let bounds = Bounds::centered(None, gsize(px(900.0), px(560.0)), cx);
            let options = gpui::WindowOptions {
                window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                titlebar: Some(gpui::TitlebarOptions {
                    title: Some(labels.title.clone().into()),
                    ..Default::default()
                }),
                focus: true,
                ..Default::default()
            };
            let Some((session, inbox)) = start.take() else {
                return;
            };
            let opened = cx.open_window(options, |window, cx| {
                let view = cx.new(|cx| AdminView::new(labels.clone(), session, inbox, window, cx));
                let focus = view.read(cx).focus.clone();
                window.focus(&focus, cx);
                view
            });
            if let Err(e) = opened {
                eprintln!("myxterm-admin-shell: no window: {e}");
                cx.quit();
            }
            cx.activate(true);
        },
    );
    Ok(())
}

/// The colours of the window's chrome (not the terminal's palette).
struct Chrome {
    /// The band, the plate's fill and the strip's text: the strongest neutral.
    strong: Hsla,
    strip_bg: Hsla,
    /// Text on the plate.
    plate_text: Hsla,
}

impl Chrome {
    fn new(p: &Palette) -> Chrome {
        Chrome {
            strong: lit(p.foreground),
            strip_bg: lit(p.background),
            plate_text: lit(p.background),
        }
    }
}

/// The palette: high contrast when Windows is in high-contrast mode, else the window's light or dark appearance.
fn palette_for(high_contrast: bool, appearance: WindowAppearance) -> Palette {
    if high_contrast {
        return Palette::high_contrast();
    }
    match appearance {
        WindowAppearance::Light | WindowAppearance::VibrantLight => Palette::light(),
        WindowAppearance::Dark | WindowAppearance::VibrantDark => Palette::dark(),
    }
}

fn lit(v: u32) -> Hsla {
    Hsla::from(rgb(v))
}

/// Rounds a logical length to whole device pixels.
fn snap(v: f32, scale: f32) -> f32 {
    let scale = if scale > 0.0 { scale } else { 1.0 };
    (v * scale).round() / scale
}

/// A cell's width on whole device pixels (the app's rule, issue #277).
fn cell_width(advance: f32, scale: f32) -> f32 {
    let scale = if scale > 0.0 { scale } else { 1.0 };
    let advance = if advance.is_finite() && advance > 0.0 {
        advance
    } else {
        8.0
    };
    (advance * scale).round().max(1.0) / scale
}

/// The grid that fits `w` × `h` logical px of terminal area.
pub fn grid_for(w: f32, h: f32, cell_w: f32, line_h: f32) -> (u16, u16) {
    let cols = ((w - 2.0 * PAD_X) / cell_w).floor();
    let rows = ((h - 2.0 * PAD_Y) / line_h).floor();
    let clamp = |v: f32, min: f32| {
        if v.is_finite() {
            v.clamp(min, 1000.0) as u16
        } else {
            min as u16
        }
    };
    (clamp(cols, 2.0), clamp(rows, 1.0))
}

pub struct AdminView {
    session: Session,
    focus: FocusHandle,
    labels: Labels,
    /// The terminal palette for the window's appearance (light or dark), set each frame.
    palette: Palette,
    font: gpui::Font,
    /// The terminal area's bounds as last laid out, and its cell size.
    bounds: Option<Bounds<Pixels>>,
    cell: (Pixels, Pixels),
    /// Where the cursor was drawn last (the IME candidate window goes there).
    last_cursor: (u16, u16),
    /// IME pre-edit text, drawn over the cursor only.
    marked: Option<String>,
    /// A paste waiting for Enter (the strict rule): the exact text that was checked.
    pending_paste: Option<String>,
    exited: bool,
    selecting: bool,
    scroll_acc: f32,
    _io: Task<()>,
    _appearance: gpui::Subscription,
}

impl AdminView {
    fn new(
        labels: Labels,
        session: Session,
        inbox: Arc<NoticeInbox>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let io = cx.spawn(async move |this, cx| {
            loop {
                let got = inbox.recv().await;
                if this.update(cx, |view, cx| view.handle(got, cx)).is_err() {
                    break;
                }
            }
        });
        let appearance = cx.observe_window_appearance(window, |_, _, cx| cx.notify());
        AdminView {
            session,
            focus: cx.focus_handle(),
            palette: palette_for(labels.high_contrast, window.appearance()),
            labels,
            font: gpui::Font {
                features: gpui::FontFeatures::disable_ligatures(),
                ..gpui::font(FONT_FAMILY)
            },
            bounds: None,
            cell: (px(8.0), px(16.0)),
            last_cursor: (0, 0),
            marked: None,
            pending_paste: None,
            exited: false,
            selecting: false,
            scroll_acc: 0.0,
            _io: io,
            _appearance: appearance,
        }
    }

    /// One wake-up's notices. Titles, bells and clipboard requests from the shell are never acted on.
    fn handle(&mut self, got: NoticeSet, cx: &mut Context<Self>) {
        if got.contains(Notice::Exited) {
            self.exited = true;
            self.pending_paste = None;
            cx.notify();
        }
        if got.contains(Notice::Damage) {
            cx.notify();
        }
        if got.contains(Notice::Title) {
            let _ = self.session.take_title();
        }
        if got.contains(Notice::Bell) {
            let _ = self.session.take_bell();
        }
        if got.contains(Notice::Clipboard) {
            // OSC 52: never written to the clipboard from the administrator shell.
            let _ = self.session.take_clipboard_request();
        }
    }

    /// Fits the grid to `bounds`; resizes the PTY when the grid changed.
    fn fit(&mut self, bounds: Bounds<Pixels>, cell_w: Pixels, line_h: Pixels, scale: f32) {
        self.bounds = Some(bounds);
        self.cell = (cell_w, line_h);
        let (cols, rows) = grid_for(
            f32::from(bounds.size.width),
            f32::from(bounds.size.height),
            f32::from(cell_w),
            f32::from(line_h),
        );
        let cur = self.session.size();
        if (cur.cols, cur.rows) != (cols, rows) {
            self.session.resize(Size {
                cols,
                rows,
                cell_width: (f32::from(cell_w) * scale).round().clamp(1.0, 255.0) as u16,
                cell_height: (f32::from(line_h) * scale).round().clamp(1.0, 255.0) as u16,
            });
        }
    }

    fn write(&mut self, bytes: Vec<u8>, cx: &mut Context<Self>) {
        if self.exited || bytes.is_empty() {
            return;
        }
        self.session.scroll_to_bottom();
        self.session.selection_clear();
        self.session.write(bytes);
        cx.notify();
    }

    fn copy(&mut self, cx: &mut Context<Self>) {
        if let Some(text) = self.session.selection_text().filter(|t| !t.is_empty()) {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    /// Reads the clipboard once; a paste the strict rule stops waits on the bar with that same text.
    fn paste(&mut self, cx: &mut Context<Self>) {
        if self.exited || self.pending_paste.is_some() {
            return;
        }
        let Some(text) = cx.read_from_clipboard().and_then(|c| c.text()) else {
            return;
        };
        if text.is_empty() {
            return;
        }
        if Check::of(&text).needs_confirm() {
            self.pending_paste = Some(text);
            cx.notify();
            return;
        }
        self.send_paste(&text, cx);
    }

    fn send_paste(&mut self, text: &str, cx: &mut Context<Self>) {
        self.session.scroll_to_bottom();
        self.session.selection_clear();
        self.session.paste(text);
        cx.notify();
    }

    fn answer_paste(&mut self, accept: bool, cx: &mut Context<Self>) {
        if let Some(text) = self.pending_paste.take()
            && accept
            && !self.exited
        {
            self.send_paste(&text, cx);
        }
        cx.notify();
    }

    fn key_down(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !self.focus.is_focused(window) {
            return;
        }
        let k = &ev.keystroke;
        let m = &k.modifiers;
        if m.platform {
            return;
        }
        if self.pending_paste.is_some() {
            match k.key.as_str() {
                "enter" => self.answer_paste(true, cx),
                "escape" => self.answer_paste(false, cx),
                _ => {}
            }
            // While the bar asks, no key reaches the shell (and no text either: see replace_text_in_range).
            cx.stop_propagation();
            return;
        }
        // Clipboard: Ctrl+Shift+C / Ctrl+Insert copy, Ctrl+Shift+V / Shift+Insert paste (as in the app on Windows).
        let copy = (m.control && m.shift && !m.alt && k.key == "c")
            || (m.control && !m.shift && !m.alt && k.key == "insert");
        let paste = (m.control && m.shift && !m.alt && k.key == "v")
            || (m.shift && !m.control && !m.alt && k.key == "insert");
        if copy || paste {
            if copy {
                self.copy(cx);
            } else {
                self.paste(cx);
            }
            cx.stop_propagation();
            return;
        }
        if self.exited {
            return;
        }
        let mods = Mods {
            ctrl: m.control,
            alt: m.alt,
            shift: m.shift,
        };
        // Plain text (and AltGr text on Windows) goes through the OS input system: replace_text_in_range.
        if let Route::Bytes(bytes) = keys::route(
            &k.key,
            k.key_char.as_deref(),
            mods,
            self.session.app_cursor(),
            true, // Alt is Meta here as in the app's terminals by default (issue #463)
            cfg!(windows),
        ) {
            self.write(bytes, cx);
            cx.stop_propagation();
        }
    }

    fn cell_at(&self, pos: Point<Pixels>) -> (u16, u16, CellSide) {
        let Some(b) = self.bounds else {
            return (0, 0, CellSide::Left);
        };
        let x = (f32::from(pos.x - b.origin.x - px(PAD_X)) / f32::from(self.cell.0)).max(0.0);
        let y = (f32::from(pos.y - b.origin.y - px(PAD_Y)) / f32::from(self.cell.1)).max(0.0);
        (
            x.min(f32::from(u16::MAX)) as u16,
            y.min(f32::from(u16::MAX)) as u16,
            CellSide::at(x.fract()),
        )
    }

    fn mouse_down(&mut self, ev: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        let (col, row, side) = self.cell_at(ev.position);
        let kind = match ev.click_count {
            2 => SelectKind::Word,
            n if n >= 3 => SelectKind::Line,
            _ => SelectKind::Simple,
        };
        self.session.selection_start(col, row, side, kind);
        self.selecting = true;
        cx.notify();
    }

    fn mouse_move(&mut self, ev: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.selecting && ev.pressed_button == Some(MouseButton::Left) {
            let (col, row, side) = self.cell_at(ev.position);
            self.session.selection_update(col, row, side);
            cx.notify();
        }
    }

    fn mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.selecting) && !self.session.has_selection() {
            self.session.selection_clear();
        }
        cx.notify();
    }

    /// The right button copies a selection; it never pastes in this window.
    fn right_down(&mut self, _: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        self.copy(cx);
    }

    fn scroll_wheel(&mut self, ev: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        let line_h = self.cell.1;
        let d = ev.delta.pixel_delta(line_h);
        let step = f32::from(d.y) / f32::from(line_h);
        if !step.is_finite() {
            return;
        }
        self.scroll_acc += step;
        let lines = self.scroll_acc.trunc();
        if lines == 0.0 {
            return;
        }
        self.scroll_acc -= lines;
        let n = (lines.abs() as usize).min(WHEEL_MAX_LINES) as i32;
        self.session.scroll(if lines > 0.0 { n } else { -n });
        cx.notify();
    }

    fn band(color: Hsla, vertical: bool) -> gpui::AnyElement {
        let mut d = if vertical {
            div().w(px(BAND)).h_full().flex_col()
        } else {
            div().h(px(BAND)).w_full()
        }
        .flex_none()
        .overflow_hidden()
        .flex();
        for i in 0..400 {
            let (on, off) = BAND_PATTERN[i % BAND_PATTERN.len()];
            let seg = if vertical {
                div().w_full().h(px(on)).mb(px(off))
            } else {
                div().h_full().w(px(on)).mr(px(off))
            };
            d = d.child(seg.flex_none().bg(color));
        }
        d.into_any_element()
    }
}

impl Render for AdminView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.palette = palette_for(self.labels.high_contrast, window.appearance());
        let palette = self.palette.clone();
        let chrome = Chrome::new(&palette);
        let font = self.font.clone();
        let font_size = px(FONT_SIZE);
        let scale = window.scale_factor();
        let font_id = window.text_system().resolve_font(&font);
        let advance = window
            .text_system()
            .advance(font_id, font_size, 'm')
            .map(|s| f32::from(s.width))
            .unwrap_or(8.0);
        let cell_w = px(cell_width(advance, scale));
        let glyph_h = f32::from(window.text_system().ascent(font_id, font_size))
            + f32::from(window.text_system().descent(font_id, font_size)).abs();
        let line_h = px(snap(
            (FONT_SIZE * LINE_HEIGHT).round().max(glyph_h.ceil()),
            scale,
        ));
        // Re-arms the output notice before the screen is read (the app's frame-damage rule).
        let _ = self.session.take_damage();
        let focused = self.focus.is_focused(window);
        let entity = cx.entity();
        let input_entity = cx.entity();
        let focus = self.focus.clone();
        let marked = self.marked.clone();
        let strip = if self.exited {
            self.labels.ended.clone()
        } else {
            self.labels.strip.clone()
        };
        // Review M3: the bar shows the text itself (escaped, capped), not only a count.
        let pending = self
            .pending_paste
            .as_deref()
            .map(|t| (confirm_text(t), preview(t)));

        let plate = div()
            .flex_none()
            .px(px(6.0))
            .rounded(px(2.0))
            .bg(chrome.strong)
            .text_color(chrome.plate_text)
            .font_weight(FontWeight::BOLD)
            .child(crate::start::TAG);
        let strip_row = div()
            .flex_none()
            .h(px(STRIP_H))
            .px(px(8.0))
            .flex()
            .items_center()
            .gap(px(8.0))
            .bg(chrome.strip_bg)
            .text_color(chrome.strong)
            .text_size(px(12.0))
            .child(plate)
            .child(
                div()
                    .flex_1()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .child(strip),
            );
        let mono = self.font.clone();
        let paste_bar = pending.map(|(text, shown)| {
            let more = more_text(shown.more);
            let body = div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(div().child(text))
                .children(shown.lines.into_iter().map(|line| {
                    div()
                        .font(mono.clone())
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .child(line)
                }))
                .children(more.map(|m| div().child(m)));
            div()
                .flex_none()
                .px(px(8.0))
                .py(px(4.0))
                .flex()
                .items_center()
                .gap(px(8.0))
                .bg(chrome.strip_bg)
                .text_color(chrome.strong)
                .text_size(px(12.0))
                .border_t_1()
                .border_color(chrome.strong)
                .child(body)
                .child(
                    div()
                        .id("paste-yes")
                        .px(px(8.0))
                        .border_1()
                        .border_color(chrome.strong)
                        .cursor_pointer()
                        .child("Paste")
                        .on_click(cx.listener(|this, _, _, cx| this.answer_paste(true, cx))),
                )
                .child(
                    div()
                        .id("paste-no")
                        .px(px(8.0))
                        .border_1()
                        .border_color(chrome.strong)
                        .cursor_pointer()
                        .child("Cancel")
                        .on_click(cx.listener(|this, _, _, cx| this.answer_paste(false, cx))),
                )
        });
        let terminal = div()
            .id("terminal")
            .flex_1()
            .relative()
            .overflow_hidden()
            .bg(lit(palette.background))
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key_down))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
            .on_mouse_move(cx.listener(Self::mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::mouse_up))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::right_down))
            .on_scroll(cx.listener(Self::scroll_wheel))
            .child(
                canvas(
                    move |bounds, _window, cx| {
                        entity.update(cx, |view, _| {
                            view.fit(bounds, cell_w, line_h, scale);
                            let snapshot = view.session.snapshot(&view.palette);
                            if let Some(c) = snapshot.cursor {
                                view.last_cursor = (c.col, c.row);
                            }
                            snapshot
                        })
                    },
                    move |bounds, snapshot, window, cx| {
                        window.handle_input(
                            &focus,
                            ElementInputHandler::new(bounds, input_entity),
                            cx,
                        );
                        paint_grid(
                            &snapshot, &palette, bounds, font, font_size, cell_w, line_h, focused,
                            window, cx,
                        );
                        if let Some(text) = marked.filter(|t| !t.is_empty()) {
                            paint_marked(
                                &snapshot, &palette, bounds, &text, cell_w, line_h, font_size,
                                window, cx,
                            );
                        }
                    },
                )
                .size_full(),
            );
        let band = |v| Self::band(chrome.strong, v);
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(chrome.strip_bg)
            .child(band(false))
            .child(
                div()
                    .flex_1()
                    .flex()
                    .min_h(px(0.0))
                    .child(band(true))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .flex()
                            .flex_col()
                            .child(strip_row)
                            .children(paste_bar)
                            .child(terminal),
                    )
                    .child(band(true)),
            )
            .child(band(false))
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_grid(
    snap: &Snapshot,
    palette: &Palette,
    bounds: Bounds<Pixels>,
    mono: gpui::Font,
    font_size: Pixels,
    cell_w: Pixels,
    line_h: Pixels,
    focused: bool,
    window: &mut Window,
    cx: &mut App,
) {
    let origin = point(bounds.origin.x + px(PAD_X), bounds.origin.y + px(PAD_Y));
    let selection_bg = lit(palette.selection);
    for (row, line) in snap.lines.iter().enumerate() {
        if line.text.is_empty() {
            continue;
        }
        let y = origin.y + line_h * row as f32;
        let mut col = 0usize;
        let mut byte = 0usize;
        let mut runs = Vec::with_capacity(line.runs.len());
        for run in &line.runs {
            let Some(text) = line.text.get(byte..byte + run.len) else {
                break;
            };
            let cells: usize = text
                .chars()
                .map(|ch| UnicodeWidthChar::width(ch).unwrap_or(1))
                .sum();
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
                underline: run.underline.then(|| UnderlineStyle {
                    thickness: px(1.0),
                    color: Some(lit(run.fg)),
                    wavy: false,
                }),
                strikethrough: None,
            });
            col += cells;
            byte += run.len;
        }
        paint_text(
            &line.text, &runs, origin.x, y, cell_w, line_h, font_size, window, cx,
        );
    }
    if let Some(cur) = snap
        .cursor
        .filter(|c| c.visible && snap.display_offset == 0)
    {
        let x = origin.x + cell_w * f32::from(cur.col);
        let y = origin.y + line_h * f32::from(cur.row);
        let rect = Bounds::new(point(x, y), gsize(cell_w, line_h));
        if focused {
            window.paint_quad(fill(rect, lit(palette.cursor)));
            if let Some(ch) = char_at_cell(snap, cur.row, cur.col).filter(|c| !c.is_whitespace()) {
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

#[allow(clippy::too_many_arguments)]
fn paint_marked(
    snap: &Snapshot,
    palette: &Palette,
    bounds: Bounds<Pixels>,
    text: &str,
    cell_w: Pixels,
    line_h: Pixels,
    font_size: Pixels,
    window: &mut Window,
    cx: &mut App,
) {
    let Some(cur) = snap.cursor else { return };
    let x = bounds.origin.x + px(PAD_X) + cell_w * f32::from(cur.col);
    let y = bounds.origin.y + px(PAD_Y) + line_h * f32::from(cur.row);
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
        font: gpui::font(FONT_FAMILY),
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

/// One line on the cell grid: ASCII shaped once with every glyph forced to one cell; wide characters centred in
/// their two cells (the app's approach).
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

fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

/// OS text input: committed text is written to the PTY; pre-edit text is only drawn. Nothing is typed while the paste
/// bar asks or after the shell ended.
impl EntityInputHandler for AdminView {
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
        if text.is_empty() || self.exited || self.pending_paste.is_some() {
            cx.notify();
            return;
        }
        // Newlines become CR like a typed Enter.
        let bytes = text.replace("\r\n", "\r").replace('\n', "\r").into_bytes();
        self.write(bytes, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _range: Option<std::ops::Range<usize>>,
        new_text: &str,
        _new_selected_range: Option<std::ops::Range<usize>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.marked = (!new_text.is_empty()).then(|| new_text.to_string());
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        _range_utf16: std::ops::Range<usize>,
        element_bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let (col, row) = self.last_cursor;
        let (cw, lh) = self.cell;
        Some(Bounds::new(
            point(
                element_bounds.origin.x + px(PAD_X) + cw * f32::from(col),
                element_bounds.origin.y + px(PAD_Y) + lh * f32::from(row),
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
        !self.exited && self.pending_paste.is_none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Dark, light and high contrast are all covered; high contrast wins over the appearance.
    #[test]
    fn the_palette_follows_high_contrast_then_the_appearance() {
        let hc = Palette::high_contrast();
        for a in [
            WindowAppearance::Light,
            WindowAppearance::VibrantLight,
            WindowAppearance::Dark,
            WindowAppearance::VibrantDark,
        ] {
            assert_eq!(palette_for(true, a).background, hc.background);
            assert_eq!(palette_for(true, a).foreground, hc.foreground);
        }
        assert_eq!(
            palette_for(false, WindowAppearance::Light).background,
            Palette::light().background
        );
        assert_eq!(
            palette_for(false, WindowAppearance::Dark).background,
            Palette::dark().background
        );
    }

    #[test]
    fn the_grid_fits_the_area_and_never_collapses() {
        assert_eq!(grid_for(816.0, 492.0, 8.0, 16.0), (100, 30));
        assert_eq!(grid_for(0.0, 0.0, 8.0, 16.0), (2, 1));
        assert_eq!(grid_for(f32::NAN, 100.0, 8.0, 16.0), (2, 5));
        assert_eq!(grid_for(1e9, 1e9, 8.0, 16.0), (1000, 1000));
    }

    #[test]
    fn cells_are_whole_device_pixels() {
        assert_eq!(cell_width(7.8, 1.0), 8.0);
        assert_eq!(cell_width(7.8, 1.5), 8.0);
        assert_eq!(cell_width(f32::NAN, 1.0), 8.0);
    }

    #[test]
    fn the_frame_pattern_is_the_apps_admin_band() {
        assert_eq!(BAND_PATTERN, [(9.0, 3.0), (3.0, 3.0)]);
    }
}
