//! A recording played in a tab (REC-001), in the terminal's own grid, font and colours. There is no session behind it:
//! nothing typed goes anywhere, and what is in the recording can do nothing but draw (`Session::replay`): no answers to
//! its queries, no clipboard, no title, no bell, no links. The file is read by the player's thread as it goes.

use super::{lit, paint_grid, paint_scrollbar};
use crate::assets::icon;
use crate::files_panel::{combo, tip};
use crate::recordings_view::{clock, problem_text};
use crate::theme::{self, c, color, size};
use crate::workspace::{focusable, focusable_flat, plate};
use futures::StreamExt;
use gpui::{
    AnyElement, App, Bounds, ClipboardItem, Context, FocusHandle, Focusable, KeyDownEvent,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point, Role, ScrollEvent,
    Task, Window, canvas, div, fill, point, prelude::*, px, relative, size as gsize,
};
use myxterm_l10n::tr;
use myxterm_recording::{IDLE_LIMIT, Player, SPEEDS, Screen, State};
use myxterm_terminal::{CellSide, Notice, ReplayScreen, SelectKind, Session};
use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// One press of an arrow key.
const STEP: Duration = Duration::from_secs(5);
/// The clock and the bar move this often while it plays in a tab that is shown.
const TICK: Duration = Duration::from_millis(200);
/// The smallest text a wide recording shrinks to; what still doesn't fit is cut at the right and the bottom.
const FONT_MIN: f32 = 4.0;
/// Kept free around the grid.
const PAD: f32 = 8.0;
const KNOB: f32 = 12.0;

/// The player's side of the terminal.
struct Drawn(ReplayScreen);

impl Screen for Drawn {
    fn reset(&mut self, cols: u16, rows: u16) {
        self.0.reset(cols, rows);
    }
    fn resize(&mut self, cols: u16, rows: u16) {
        self.0.resize(cols, rows);
    }
    fn output(&mut self, bytes: &[u8]) {
        self.0.output(bytes);
    }
    fn show(&mut self) {
        self.0.show();
    }
}

/// Where the grid was drawn last, for the mouse.
#[derive(Clone, Copy)]
struct Placed {
    origin: Point<Pixels>,
    cell: (Pixels, Pixels),
    /// Columns and rows.
    grid: (u16, u16),
}

pub(crate) struct ReplayView {
    path: PathBuf,
    name: String,
    session: Session,
    /// `Err`: its thread couldn't be started.
    player: Result<Player, String>,
    placed: Option<Placed>,
    /// The drawn rows with text from right to left (TERM-150).
    from_right: Vec<(u16, myxterm_terminal::bidi::Columns)>,
    selecting: bool,
    scroll_acc: f32,
    /// The bar's place on the screen, and where its knob is held (0 to 1).
    bar: Rc<Cell<Option<Bounds<Pixels>>>>,
    held: Option<f32>,
    tick: Option<Task<()>>,
    focus: FocusHandle,
    _changes: Task<()>,
}

impl Focusable for ReplayView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl ReplayView {
    pub(crate) fn new(path: PathBuf, cx: &mut Context<Self>) -> ReplayView {
        // One word for everything new: the screen and the player's state are read when a frame is drawn.
        let (tx, mut rx) = futures::channel::mpsc::unbounded::<()>();
        let told = Arc::new(AtomicBool::new(false));
        let tell = {
            let told = told.clone();
            move || {
                if !told.swap(true, Ordering::AcqRel) {
                    let _ = tx.unbounded_send(());
                }
            }
        };
        let drawn = tell.clone();
        // Every other notice (a title, a bell, a message for the user) is the recording's and stays there.
        let (session, screen) = Session::replay(move |n| {
            if n == Notice::Damage {
                drawn();
            }
        });
        let player = Player::open(path.clone(), Box::new(Drawn(screen)), tell)
            .map_err(|e| tr!("The recording can't be played: {e}.", e = e));
        let changes = cx.spawn(async move |this, cx| {
            while rx.next().await.is_some() {
                told.store(false, Ordering::Release);
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        });
        let name = path.file_stem().unwrap_or_default().to_string_lossy();
        ReplayView {
            name: crate::file_list::display_name(&name).into_owned(),
            path,
            session,
            player,
            placed: None,
            from_right: Vec::new(),
            selecting: false,
            scroll_acc: 0.0,
            bar: Rc::default(),
            held: None,
            tick: None,
            focus: cx.focus_handle(),
            _changes: changes,
        }
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    #[cfg(test)]
    pub(crate) fn text_for_test(&self) -> String {
        let look = myxterm_terminal::Palette::default();
        let lines = self.session.snapshot(&look).lines;
        lines
            .iter()
            .map(|l| l.text.trim_end())
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// The grid's corner and the size of a cell.
    #[cfg(test)]
    pub(crate) fn placed_for_test(&self) -> (Point<Pixels>, (Pixels, Pixels)) {
        let p = self.placed.expect("drawn");
        (p.origin, p.cell)
    }

    #[cfg(test)]
    pub(crate) fn marked_for_test(&self) -> Option<String> {
        self.session.selection_text()
    }

    #[cfg(test)]
    pub(crate) fn playing_for_test(&self) -> bool {
        self.state().expect("a player").playing
    }

    fn state(&self) -> Option<State> {
        self.player.as_ref().ok().map(Player::state)
    }

    /// The recording's own name for itself, or its file's.
    fn label(&self, st: Option<&State>) -> String {
        (st.and_then(|s| s.header.as_ref()))
            .and_then(|h| h.title.clone())
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| self.name.clone())
    }

    /// The tab says that it is a recording, so it is never taken for the session of that name.
    pub(crate) fn title(&self) -> String {
        tr!(
            ctx = "tab title",
            "Recording: {name}",
            name = self.label(self.state().as_ref())
        )
    }

    fn toggle(&mut self, cx: &mut Context<Self>) {
        if let Ok(p) = &self.player {
            match p.state().playing {
                true => p.pause(),
                false => p.play(),
            }
            cx.notify();
        }
    }

    pub(crate) fn seek(&mut self, to: Duration, cx: &mut Context<Self>) {
        if let Ok(p) = &self.player {
            let to = p.state().length.map_or(to, |l| to.min(l));
            self.session.selection_clear();
            self.session.scroll_to_bottom();
            p.seek(to);
            cx.notify();
        }
    }

    fn step(&mut self, back: bool, cx: &mut Context<Self>) {
        let Some(st) = self.state() else { return };
        let at = st.place();
        let to = if back {
            at.saturating_sub(STEP)
        } else {
            at + STEP
        };
        self.seek(to, cx);
    }

    fn set_speed(&mut self, speed: f64, cx: &mut Context<Self>) {
        if let Ok(p) = &self.player {
            p.set_speed(speed);
            cx.notify();
        }
    }

    fn copy(&mut self, _: &crate::Copy, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = self.session.selection_text() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    fn on_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // A button of the bar has the keyboard: Space is its own.
        if !self.focus.is_focused(window) {
            return;
        }
        let page = self
            .placed
            .map_or(1, |p| i32::from(p.grid.1.saturating_sub(1).max(1)));
        let speed = |by: isize, st: &State| {
            let i = (SPEEDS.iter().position(|s| *s >= st.speed)).unwrap_or(SPEEDS.len() - 1);
            SPEEDS[i.saturating_add_signed(by).min(SPEEDS.len() - 1)]
        };
        match combo(&ev.keystroke).as_str() {
            "space" if !ev.is_held => self.toggle(cx),
            "left" => self.step(true, cx),
            "right" => self.step(false, cx),
            "home" => self.seek(Duration::ZERO, cx),
            "end" => {
                if let Some(l) = self.state().and_then(|s| s.length) {
                    self.seek(l, cx);
                }
            }
            key @ ("up" | "down") => {
                if let Some(st) = self.state() {
                    let by = if key == "up" { 1 } else { -1 };
                    self.set_speed(speed(by, &st), cx);
                }
            }
            "pageup" | "shift-pageup" => self.scroll(page, cx),
            "pagedown" | "shift-pagedown" => self.scroll(-page, cx),
            "ctrl-c" if self.session.has_selection() => self.copy(&crate::Copy, window, cx),
            "escape" if self.session.has_selection() => {
                self.session.selection_clear();
                cx.notify();
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    fn scroll(&mut self, lines: i32, cx: &mut Context<Self>) {
        self.session.scroll(lines);
        cx.notify();
    }

    fn wheel(&mut self, ev: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(p) = self.placed else { return };
        let step = f32::from(ev.delta.pixel_delta(p.cell.1).y) / f32::from(p.cell.1);
        if !step.is_finite() {
            return;
        }
        self.scroll_acc += step.clamp(-200.0, 200.0);
        let lines = self.scroll_acc.trunc();
        self.scroll_acc -= lines;
        if lines != 0.0 {
            self.scroll(lines as i32, cx);
        }
    }

    fn cell_at(&self, pos: Point<Pixels>) -> Option<(u16, u16, CellSide)> {
        let p = self.placed?;
        let size = p.grid;
        let x = (f32::from(pos.x - p.origin.x) / f32::from(p.cell.0)).max(0.0);
        let y = (f32::from(pos.y - p.origin.y) / f32::from(p.cell.1)).max(0.0);
        let last = size.0.saturating_sub(1);
        let side = match x as u16 {
            col if col > last => CellSide::Right,
            _ => CellSide::at(x.fract()),
        };
        let (col, row) = (
            (x as u16).min(last),
            (y as u16).min(size.1.saturating_sub(1)),
        );
        let columns = self.from_right.iter().find(|(r, _)| *r == row);
        Some(crate::terminal_view::program_cell(
            columns.map(|c| &c.1),
            col,
            row,
            side,
        ))
    }

    fn mouse_down(&mut self, ev: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        let Some((col, row, side)) = self.cell_at(ev.position) else {
            return;
        };
        if ev.click_count == 1 && ev.modifiers.shift && self.session.has_selection() {
            self.session.selection_update(col, row, side);
        } else {
            let kind = match ev.click_count {
                2 => SelectKind::Word,
                n if n >= 3 => SelectKind::Line,
                _ if ev.modifiers.alt => SelectKind::Block,
                _ => SelectKind::Simple,
            };
            self.session.selection_start(col, row, side, kind);
        }
        self.selecting = true;
        cx.notify();
    }

    fn share_at(&self, x: Pixels) -> Option<f32> {
        let b = self.bar.get()?;
        let room = f32::from(b.size.width) - KNOB;
        let at = f32::from(x - b.origin.x) - KNOB / 2.0;
        (room > 0.0).then(|| (at / room).clamp(0.0, 1.0))
    }

    fn mouse_move(&mut self, ev: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        // A release that was missed (outside the window) ends both.
        if ev.pressed_button != Some(MouseButton::Left) {
            if self.held.take().is_some() | std::mem::take(&mut self.selecting) {
                cx.notify();
            }
            return;
        }
        if self.held.is_some() {
            self.held = self.share_at(ev.position.x);
            cx.notify();
        } else if self.selecting
            && let Some((col, row, side)) = self.cell_at(ev.position)
        {
            self.session.selection_update(col, row, side);
            cx.notify();
        }
    }

    fn mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.selecting = false;
        if let Some(share) = self.held.take()
            && let Some(length) = self.state().and_then(|s| s.length)
        {
            self.seek(length.mul_f64(f64::from(share)), cx);
        }
    }

    /// While it plays and is drawn: one frame a moment later for the clock. Nothing runs when it is paused or hidden.
    fn tick(&mut self, playing: bool, cx: &mut Context<Self>) {
        if !playing {
            self.tick = None;
        } else if self.tick.is_none() {
            self.tick = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(TICK).await;
                let _ = this.update(cx, |v, cx| {
                    v.tick = None;
                    cx.notify();
                });
            }));
        }
    }

    fn strip(&self, st: Option<&State>) -> impl IntoElement + use<> {
        let header = st.and_then(|s| s.header.as_ref());
        let mut facts = Vec::new();
        if let Some(h) = header {
            if let Some(t) = h.started.and_then(|t| jiff::Timestamp::from_second(t).ok()) {
                let when = t.to_zoned_datetime(jiff::tz::TimeZone::system());
                facts.push(tr!(
                    "recorded {when}",
                    when = when.strftime("%Y-%m-%d %H:%M")
                ));
            }
            facts.push(format!("{}\u{d7}{}", h.cols, h.rows));
        }
        div()
            .flex_none()
            .h(px(size::IDENTITY_STRIP))
            .px_2()
            .flex()
            .items_center()
            .gap_2()
            .bg(c(color::RAISED))
            .border_b_1()
            .border_color(c(color::SEPARATOR))
            .text_size(px(size::UI_SECONDARY))
            .text_color(c(color::TEXT_SECONDARY))
            .child(
                plate("RECORDING".into(), color::WARN, true) // l10n: not-ui a plate: English in every language
                    .debug_selector(|| "replay-plate".into()),
            )
            .child(
                // The name is the last to be cut.
                div()
                    .flex_none()
                    .max_w(relative(0.5))
                    .truncate()
                    .font_family(theme::MONO_FONT)
                    .text_color(c(color::TEXT))
                    .child(self.label(st)),
            )
            .child(div().min_w_0().truncate().child(facts.join(" \u{b7} ")))
            .child(div().flex_1())
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .child(tr!("only a recording: nothing here is connected")),
            )
    }

    fn slider(&self, st: &State, cx: &mut Context<Self>) -> AnyElement {
        let at = st.place();
        let share = self.held.or_else(|| {
            let l = st.length.filter(|l| !l.is_zero())?;
            Some((at.as_secs_f64() / l.as_secs_f64()).clamp(0.0, 1.0) as f32)
        });
        let known = st.length.is_some_and(|l| !l.is_zero());
        let place = self.bar.clone();
        let line = |w: f32, col: u32| {
            div()
                .absolute()
                .left_0()
                .top(px(10.0))
                .h(px(4.0))
                .w(relative(w))
                .rounded_full()
                .bg(c(col))
        };
        let share = share.unwrap_or(0.0);
        div()
            .id("replay-bar")
            .debug_selector(|| "replay-bar".into())
            .role(Role::Slider)
            .aria_label(tr!("Place in the recording"))
            .aria_description(clock(at))
            .relative()
            .flex_1()
            .min_w(px(120.0))
            .h(px(24.0))
            .child(
                canvas(move |b, _, _| place.set(Some(b)), |_, (), _, _| {})
                    .absolute()
                    .size_full(),
            )
            .child(line(1.0, color::CONTROL_BORDER))
            .when(known, |d| {
                d.cursor_pointer()
                    .child(line(share, color::ACCENT))
                    .child(
                        // The knob's own width is kept free at the right end, so it never leaves the bar.
                        div().absolute().inset_0().pr(px(KNOB)).child(
                            div().relative().size_full().child(
                                div()
                                    .absolute()
                                    .top(px(6.0))
                                    .left(relative(share))
                                    .size(px(KNOB))
                                    .rounded_full()
                                    .bg(c(color::ACCENT)),
                            ),
                        ),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|v, ev: &MouseDownEvent, window, cx| {
                            window.focus(&v.focus, cx);
                            v.held = v.share_at(ev.position.x);
                            cx.stop_propagation();
                            cx.notify();
                        }),
                    )
            })
            .into_any_element()
    }

    fn controls(&self, st: &State, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (glyph, label) = match (st.playing, st.ended) {
            (true, _) => ("pause", tr!(ctx = "recording", "Pause")),
            (false, true) => ("refresh", tr!(ctx = "recording", "Play again")),
            (false, false) => ("play", tr!(ctx = "recording", "Play")),
        };
        let at = match (self.held, st.length) {
            (Some(s), Some(l)) => l.mul_f64(f64::from(s)),
            _ => st.place(),
        };
        let time = match st.length {
            Some(l) => format!("{} / {}", clock(at.min(l)), clock(l)),
            None => clock(at),
        };
        let chip = |on: bool| {
            move |d: gpui::Stateful<gpui::Div>| {
                focusable_flat(d)
                    .role(Role::Button)
                    .aria_toggled(if on {
                        gpui::Toggled::True
                    } else {
                        gpui::Toggled::False
                    })
                    .px(px(6.0))
                    .h(px(24.0))
                    .flex_none()
                    .flex()
                    .items_center()
                    .rounded(px(size::R_SM))
                    .cursor_pointer()
                    .text_color(c(if on {
                        color::TEXT
                    } else {
                        color::TEXT_SECONDARY
                    }))
                    .when(on, |d| {
                        d.bg(c(color::SELECTED))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                    })
                    .hover(|d| d.bg(c(color::HOVER)))
            }
        };
        let skip = st.skip_idle;
        div()
            .flex_none()
            .px_2()
            .py_1()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .bg(c(color::RAISED))
            .border_t_1()
            .border_color(c(color::SEPARATOR))
            .text_size(px(size::UI_SECONDARY))
            .child(
                focusable(div().id("replay-play"))
                    .debug_selector(|| "replay-play".into())
                    .role(Role::Button)
                    .aria_label(label)
                    .size(px(28.0))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(size::R_MD))
                    .cursor_pointer()
                    .bg(c(color::ACCENT_FILL))
                    .tooltip(tip(label, &["Space"]))
                    .on_click(cx.listener(|v, _, _, cx| v.toggle(cx)))
                    .child(icon(glyph, 16.0, color::ON_ACCENT)),
            )
            .child(self.slider(st, cx))
            .child(
                div()
                    .flex_none()
                    .font_family(theme::MONO_FONT)
                    .text_color(c(color::TEXT_SECONDARY))
                    .child(time),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .children(SPEEDS.iter().enumerate().map(|(i, s)| {
                        let label = format!("{s}\u{d7}");
                        chip(st.speed == *s)(div().id(("replay-speed", i)))
                            .debug_selector(move || format!("replay-speed-{i}"))
                            .aria_label(tr!("Speed {speed}", speed = label))
                            .on_click(cx.listener(move |v, _, _, cx| v.set_speed(*s, cx)))
                            .child(label)
                    })),
            )
            .child(
                chip(skip)(div().id("replay-idle"))
                    .debug_selector(|| "replay-idle".into())
                    .tooltip(tip(
                        tr!(
                            "No pause is longer than {n} seconds",
                            n = IDLE_LIMIT.as_secs()
                        ),
                        &[],
                    ))
                    .on_click(cx.listener(move |v, _, _, cx| {
                        if let Ok(p) = &v.player {
                            p.skip_idle(!skip);
                            cx.notify();
                        }
                    }))
                    .child(tr!("Skip pauses")),
            )
            .child(
                chip(false)(div().id("replay-copy"))
                    .debug_selector(|| "replay-copy".into())
                    .when(!self.session.has_selection(), |d| d.opacity(0.5))
                    .tooltip(tip(tr!("Copies the text you selected"), &[]))
                    .on_click(cx.listener(|v, _, w, cx| v.copy(&crate::Copy, w, cx)))
                    .child(tr!(ctx = "recording", "Copy")),
            )
    }

    fn grid(&mut self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let look = theme::terminal_look(cx);
        let palette = look.palette_for(theme::theme());
        let roles = myxterm_highlight::RoleColours::resolve(
            &palette.ansi,
            palette.foreground,
            palette.background,
        );
        let (font, wish) = (look.font.clone(), look.size);
        let mut snapshot = self.session.snapshot(&palette);
        self.from_right = crate::terminal_view::arrange(&mut snapshot);
        let focused = self.focus.is_focused(window);
        let entity = cx.entity();
        canvas(
            move |bounds, window, cx| {
                let g = Face::fitting(bounds, (snapshot.cols, snapshot.rows), &font, wish, window);
                entity.update(cx, |v, _| {
                    v.placed = Some(Placed {
                        origin: g.grid.origin,
                        cell: g.cell,
                        grid: (snapshot.cols, snapshot.rows),
                    })
                });
                (g, snapshot, font)
            },
            move |bounds, (g, snapshot, font), window, cx| {
                window.paint_quad(fill(g.grid, lit(palette.background)));
                window.with_content_mask(Some(gpui::ContentMask { bounds }), |window| {
                    paint_grid(
                        &snapshot,
                        &palette,
                        roles,
                        Default::default(),
                        g.grid,
                        (px(0.0), px(0.0)),
                        font,
                        g.font_size,
                        g.cell.0,
                        g.cell.1,
                        focused,
                        window,
                        cx,
                    );
                    if snapshot.history > 0 {
                        paint_scrollbar(&snapshot, &palette, bounds, false, window);
                    }
                });
            },
        )
        .size_full()
    }
}

/// The grid at the recorded size: the text as large as in a terminal, or smaller so that all of it fits.
struct Face {
    grid: Bounds<Pixels>,
    font_size: Pixels,
    cell: (Pixels, Pixels),
}

impl Face {
    fn fitting(
        room: Bounds<Pixels>,
        (cols, rows): (u16, u16),
        font: &gpui::Font,
        wish: f32,
        window: &Window,
    ) -> Face {
        let scale = window.scale_factor();
        let text = window.text_system();
        let id = text.resolve_font(font);
        let cell = |size: f32| {
            let advance = (text.advance(id, px(size), 'm')).map_or(8.0, |s| f32::from(s.width));
            let glyph =
                f32::from(text.ascent(id, px(size))) + f32::from(text.descent(id, px(size))).abs();
            (
                super::cell_width(advance, scale),
                super::line_height(size, glyph, scale),
            )
        };
        let (w, h) = (
            (f32::from(room.size.width) - 2.0 * PAD).max(1.0),
            (f32::from(room.size.height) - 2.0 * PAD).max(1.0),
        );
        let (cols, rows) = (f32::from(cols), f32::from(rows));
        let mut size = wish.max(FONT_MIN);
        loop {
            let (cw, ch) = cell(size);
            if size <= FONT_MIN || (cw * cols <= w && ch * rows <= h) {
                let (gw, gh) = (cw * cols, ch * rows);
                let at = |start: f32, room: f32, need: f32| {
                    let free = ((room - need) / 2.0).max(PAD);
                    px(start + super::aligned_pad(start, free, scale))
                };
                let origin = point(
                    at(f32::from(room.origin.x), f32::from(room.size.width), gw),
                    at(f32::from(room.origin.y), f32::from(room.size.height), gh),
                );
                return Face {
                    grid: Bounds::new(origin, gsize(px(gw), px(gh))),
                    font_size: px(size),
                    cell: (px(cw), px(ch)),
                };
            }
            // About right at once, then by half pixels: cells are whole device pixels, so it isn't quite linear.
            let guess = size * (w / (cw * cols)).min(h / (ch * rows));
            size = guess.min(size - 0.5).max(FONT_MIN);
        }
    }
}

impl Render for ReplayView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.session.take_damage();
        let st = self.state();
        self.tick(st.as_ref().is_some_and(|s| s.playing), cx);
        let look = theme::terminal_look(cx);
        let ground = look.palette_for(theme::theme()).background;
        let wrong = match (&self.player, &st) {
            (Err(e), _) => Some(e.clone()),
            (_, Some(s)) => s.problem.as_ref().map(problem_text),
            _ => None,
        };
        // Nothing of it could be shown.
        let nothing = st.as_ref().is_none_or(|s| s.header.is_none()) && wrong.is_some();
        div()
            .id("replay-tab")
            .key_context("Replay")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .on_action(cx.listener(Self::copy))
            .on_mouse_move(cx.listener(Self::mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::mouse_up))
            .size_full()
            .flex()
            .flex_col()
            .bg(c(color::SURFACE))
            .font_family(theme::UI_FONT)
            .text_size(px(size::UI_TEXT))
            .text_color(c(color::TEXT))
            .child(self.strip(st.as_ref()))
            .when_some(wrong, |d, text| {
                d.child(
                    div()
                        .flex_none()
                        .debug_selector(|| "replay-problem".into())
                        .px_2()
                        .py(px(5.0))
                        .flex()
                        .items_center()
                        .gap_2()
                        .bg(c(color::RAISED))
                        .border_b_1()
                        .border_color(c(color::SEPARATOR))
                        .text_size(px(size::UI_SECONDARY))
                        .text_color(c(color::TEXT_SECONDARY))
                        .child(icon("warning", 14.0, color::WARN))
                        .child(div().flex_1().min_w_0().child(text)),
                )
            })
            .child(
                div()
                    .id("replay-grid")
                    .debug_selector(|| "replay-grid".into())
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .bg(lit(ground))
                    .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
                    .on_scroll(cx.listener(Self::wheel))
                    .when(!nothing, |d| d.child(self.grid(window, cx))),
            )
            .when_some(st.filter(|_| !nothing), |d, st| {
                d.child(self.controls(&st, cx))
            })
    }
}
