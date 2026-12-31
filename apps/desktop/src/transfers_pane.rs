//! The height of the transfers under a list of files, in the Files panel and in the Commander (SFTP-114): a strip on the
//! line above them, the one of the side panels (side_handle.rs) lying down. Dragged, it sets the height of the rows, a
//! double click takes that back.
//!
//! Until somebody drags it, the list is as high as its rows, up to [`Place::most_by_itself`]. In a low window it gives
//! way before the files do. The height is the user's, one for the Files panels and one for the Commanders; the workspace
//! writes them to the settings. The mouse on the strip never takes the keyboard.
//!
//! Dragged to where less than half of the least height would be left, or by a click on the arrow at the strip's left end,
//! the list is folded to its title row, which then says what waits and what went wrong. The height stays for the next time.

use crate::assets::icon;
use crate::file_conn::{FileConn, Outcome, TransferModel};
use crate::files_panel::{FOOTER_H, tip};
use crate::theme::{c, color, size};
use crate::workspace::side_handle::{self, Seen, UNSTEADY, W};
use gpui::{
    AnyElement, App, Context, CursorStyle, DragMoveEvent, Entity, EntityId, FontWeight, Global,
    MouseButton, MouseDownEvent, MouseUpEvent, Pixels, Point, ScrollHandle, Stateful, Window,
    canvas, div, prelude::*, px,
};
use myxterm_files::Turn;
use myxterm_l10n::{tr, trn};
use std::cell::Cell;
use std::rc::Rc;

/// A running transfer's row; two of them stay in sight, with the room below the last.
pub(crate) const ROW: f32 = 34.0;
/// The row of one that ended.
pub(crate) const DONE_ROW: f32 = 22.0;
pub(crate) const LEAST: f32 = 2.0 * ROW + 4.0;
/// "Taller / Shorter transfer list".
pub(crate) const STEP: f32 = 40.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Place {
    Dock,
    Commander,
}

impl Place {
    /// The height of many rows until the user sets one.
    fn most_by_itself(self) -> f32 {
        match self {
            Place::Dock => 150.0,
            Place::Commander => 140.0,
        }
    }

    /// What stays for the files above: four rows, in the Commander with the lines over its lists.
    pub(crate) fn files(self) -> f32 {
        let rows = 4.0 * crate::file_list::ROW_H + 2.0;
        match self {
            Place::Dock => rows,
            Place::Commander => rows + 90.0,
        }
    }
}

/// What the user chose for one [`Place`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Kept {
    /// Of the rows; `None`: as high as they need.
    pub height: Option<f32>,
    /// Only the title row is there.
    pub folded: bool,
}

#[derive(Default)]
struct Sizes([Kept; 2]);

impl Global for Sizes {}

pub(crate) fn all(cx: &App) -> [Kept; 2] {
    cx.try_global::<Sizes>()
        .map_or_else(Default::default, |s| s.0)
}

pub(crate) fn keep_all(sizes: [Kept; 2], cx: &mut App) {
    if all(cx) != sizes {
        cx.set_global(Sizes(sizes));
    }
}

pub(crate) fn kept(place: Place, cx: &App) -> Kept {
    all(cx)[place as usize]
}

pub(crate) fn keep(place: Place, to: Kept, cx: &mut App) {
    let mut sizes = all(cx);
    sizes[place as usize] = to;
    keep_all(sizes, cx);
}

/// The rows were folded or unfolded by a press: something else is under the pointer now, and the second press of a double
/// click is for nothing.
#[derive(Default)]
struct Moved(bool);

impl Global for Moved {}

/// Whether that happened since it was asked last.
pub(crate) fn take_moved(cx: &mut App) -> bool {
    cx.has_global::<Moved>() && std::mem::take(&mut cx.global_mut::<Moved>().0)
}

/// `f` runs whenever the user chose another height or fold.
pub(crate) fn on_change<T: 'static>(
    cx: &mut Context<T>,
    f: impl FnMut(&mut T, &mut Context<T>) + 'static,
) -> gpui::Subscription {
    cx.observe_global::<Sizes>(f)
}

/// What a drag of a strip carries: whose it is.
struct HandleDrag(EntityId);

struct NoPreview;

impl gpui::Render for NoPreview {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        gpui::Empty
    }
}

/// The transfers of one view.
pub(crate) struct Pane {
    place: Place,
    pub scroll: ScrollHandle,
    /// Where the strip was pressed, and how high the rows were then.
    press: Option<(Point<Pixels>, f32)>,
    /// It was the arrow, and the mouse hasn't gone far since.
    on_arrow: bool,
    /// While the strip is dragged: what is drawn, and what holds once the button comes up.
    drag: Option<Kept>,
    /// The rows went away: if they had the keyboard, it goes back.
    closed: bool,
    /// The user uploaded files from here: a question about them is shown, also when the list is folded.
    pub uploaded: bool,
    /// The heights of the files above and of the rows when they were drawn last.
    above: Rc<Cell<f32>>,
    shown: Rc<Cell<f32>>,
}

/// A view with transfers under its files.
pub(crate) trait Host: Sized + 'static {
    fn pane(&self) -> &Pane;
    fn pane_mut(&mut self) -> &mut Pane;
    /// Where the keyboard goes when the rows that had it are gone.
    fn keyboard_back(&mut self, window: &mut Window, cx: &mut Context<Self>);
}

impl Pane {
    pub(crate) fn new(place: Place) -> Pane {
        Pane {
            place,
            scroll: ScrollHandle::new(),
            press: None,
            on_arrow: false,
            drag: None,
            closed: false,
            uploaded: false,
            above: Default::default(),
            shown: Default::default(),
        }
    }

    /// Lies over the files above and measures them.
    pub(crate) fn measure_files(&self) -> impl IntoElement + use<> {
        measure(self.above.clone())
    }

    /// Whether the rows have a height that the user gave them, or is giving them.
    pub(crate) fn sized(&self, cx: &App) -> bool {
        self.drawn(cx).height.is_some()
    }

    /// `h`, but at least two transfers, and at most what leaves the files their rows.
    fn fits(&self, h: f32) -> f32 {
        let most = self.above.get() + self.shown.get() - self.place.files();
        h.clamp(LEAST, most.max(LEAST)).round()
    }

    fn drawn(&self, cx: &App) -> Kept {
        self.drag.unwrap_or_else(|| kept(self.place, cx))
    }

    /// Only the title row is there.
    pub(crate) fn folded(&self, cx: &App) -> bool {
        self.drawn(cx).folded
    }

    fn drag_to(&mut self, h: f32, cx: &App) {
        let folded = h < LEAST / 2.0;
        let height = match folded {
            true => kept(self.place, cx).height,
            false => Some(self.fits(h)),
        };
        self.drag = Some(Kept { height, folded });
    }

    fn settle(&mut self, cx: &mut App) {
        if let Some(to) = self.drag.take() {
            self.closed |= to.folded;
            keep(self.place, to, cx);
        }
    }

    fn fold(&mut self, folded: bool, cx: &mut App) {
        self.closed |= folded;
        let now = kept(self.place, cx);
        keep(self.place, Kept { folded, ..now }, cx);
    }
}

fn measure(to: Rc<Cell<f32>>) -> impl IntoElement {
    canvas(
        move |b, _, _| to.set(f32::from(b.size.height)),
        |_, _, _, _| {},
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

/// "Taller / Shorter transfer list": from what is seen, not from what was chosen for a higher window. A folded one is
/// shown first, at its last height.
pub(crate) fn step<V: Host>(v: &mut V, by: f32, cx: &mut Context<V>) {
    if v.pane().folded(cx) {
        return toggle(v, cx);
    }
    let p = v.pane();
    // A list of one row is lower than the least height: "Shorter" would make it taller.
    if by < 0.0 && p.shown.get() <= LEAST {
        return;
    }
    let to = Kept {
        height: Some(p.fits(p.shown.get() + by)),
        folded: false,
    };
    keep(p.place, to, cx);
}

/// "Fold or unfold transfers", and the arrow.
pub(crate) fn toggle<V: Host>(v: &mut V, cx: &mut Context<V>) {
    let to = !kept(v.pane().place, cx).folded;
    v.pane_mut().fold(to, cx);
    cx.notify();
}

pub(crate) fn unfold<V: Host>(v: &mut V, cx: &mut Context<V>) {
    if v.pane().folded(cx) {
        toggle(v, cx);
    }
}

fn arrow_clicked<V: Host>(v: &mut V, cx: &mut Context<V>) {
    v.pane_mut().on_arrow = false;
    toggle(v, cx);
    cx.default_global::<Moved>().0 = true;
}

fn let_go<V: Host>(v: &mut V, cx: &mut Context<V>) {
    v.pane_mut().press = None;
    // GPUI calls it a drag after two pixels, and then there is no click.
    if std::mem::take(&mut v.pane_mut().on_arrow) && cx.has_active_drag() {
        arrow_clicked(v, cx);
    }
    if v.pane().drag.is_some() {
        v.pane_mut().settle(cx);
        cx.notify();
    }
}

/// Before every draw of the view: a drag whose end nobody saw is over, the keyboard leaves rows that are gone, and a
/// question (`asks`) about files that were uploaded from here is shown.
pub(crate) fn sync<V: Host>(v: &mut V, asks: bool, window: &mut Window, cx: &mut Context<V>) {
    if v.pane().drag.is_some() && !cx.has_active_drag() {
        cx.defer_in(window, |v, _, cx| let_go(v, cx));
    }
    if asks && std::mem::take(&mut v.pane_mut().uploaded) && v.pane().folded(cx) {
        cx.defer_in(window, |v, _, cx| unfold(v, cx));
    }
    if std::mem::take(&mut v.pane_mut().closed) {
        // After this frame, which no longer has them.
        cx.defer_in(window, |v, window, cx| {
            if window.focused(cx).is_some_and(|h| !h.is_rendered(window)) {
                v.keyboard_back(window, cx);
            }
        });
    }
}

/// What the title row says while the rows are folded: a question that waits, what went wrong, what changed while it was
/// copied, and what is unfinished (`left`), which may cost money on the server.
pub(crate) fn unseen<V: Host>(
    asks: usize,
    tm: &TransferModel,
    left: usize,
    cx: &mut Context<V>,
) -> Vec<AnyElement> {
    let bad = (tm.history.iter())
        .filter(|f| {
            f.lost
                || matches!(
                    f.outcome,
                    Outcome::Failed(_) | Outcome::Unknown { .. } | Outcome::Rename(..)
                )
        })
        .count();
    let changed = (tm.history.iter()).filter(|f| f.changed.is_some()).count();
    let mut out = Vec::new();
    let mut say = |id: &'static str, glyph, text: String, colour, cx: &mut Context<V>| {
        out.push(
            div()
                .id(id)
                .debug_selector(move || id.into())
                .flex_none()
                .flex()
                .items_center()
                .gap(px(3.0))
                .cursor_pointer()
                .text_color(c(colour))
                .tooltip(tip(tr!("Unfold the transfers"), &[]))
                // From the list the keyboard goes on to the question that shows then.
                .on_any_mouse_down(|_, window, _| window.prevent_default())
                .on_click(cx.listener(|v, _, _, cx| {
                    unfold(v, cx);
                    // The question is under the pointer now, and nobody has read it.
                    cx.default_global::<Moved>().0 = true;
                }))
                .child(crate::assets::icon(glyph, 12.0, colour))
                .child(text)
                .into_any_element(),
        );
    };
    if asks > 0 {
        let text = trn!(
            ctx = "transfers header",
            n = asks,
            one = "{n} QUESTION",
            other = "{n} QUESTIONS"
        );
        say("transfers-asks", "warning", text, color::WARN, cx);
    }
    if bad > 0 {
        let text = tr!(ctx = "transfers header", "{n} FAILED", n = bad);
        say("transfers-failed", "status-error", text, color::ERROR, cx);
    }
    if changed > 0 {
        let text = tr!(ctx = "transfers header", "{n} CHANGED", n = changed);
        say("transfers-changed", "warning", text, color::WARN, cx);
    }
    if left > 0 {
        let text = tr!(ctx = "transfers header", "{n} UNFINISHED", n = left);
        say("transfers-left", "warning", text, color::WARN, cx);
    }
    out
}

/// The strip and what comes below it: the caller adds the title row, [`list`] and, last, the [`arrow`]. `least`: what its
/// rows need, as far as they stay in a low window.
pub(crate) fn block<V: Host>(v: &V, least: f32, cx: &mut Context<V>) -> gpui::Div {
    let folded = v.pane().folded(cx);
    if folded {
        v.pane().shown.set(0.0);
    }
    let least = if folded { 0.0 } else { least };
    // Before the files (1000) and the toolbar over them.
    shrinks(div(), if folded { 0.0 } else { 1.0e6 })
        .relative()
        .debug_selector(|| "transfers-pane".into())
        .w_full()
        .flex()
        .flex_col()
        .min_h(px(W + FOOTER_H + least))
        .bg(c(color::SURFACE))
        .child(handle(cx))
        .on_drag_move(cx.listener(|v, ev: &DragMoveEvent<HandleDrag>, _, cx| {
            let Some((from, was)) = v.pane().press.filter(|_| ev.drag(cx).0 == cx.entity_id())
            else {
                return;
            };
            let by = ev.event.position - from;
            if v.pane().on_arrow && by.magnitude() <= UNSTEADY {
                return;
            }
            v.pane_mut().on_arrow = false;
            let before = v.pane().drag;
            v.pane_mut().drag_to(was - f32::from(by.y), cx);
            if v.pane().drag != before {
                cx.notify();
            }
        }))
        .capture_any_mouse_up(cx.listener(|v, _: &MouseUpEvent, _, cx| let_go(v, cx)))
        .on_mouse_up_out(
            MouseButton::Left,
            cx.listener(|v, _: &MouseUpEvent, _, cx| let_go(v, cx)),
        )
}

/// The arrow on the strip. Its target reaches over the word at the start of the title row, so it is drawn after that; the
/// links at the end of the row, which take the mouse, may come as far as the middle.
pub(crate) fn arrow<V: Host>(v: &V, cx: &mut Context<V>) -> impl IntoElement + use<V> {
    let folded = v.pane().folded(cx);
    let (what, chevron) = match folded {
        true => (tr!("Unfold the transfers"), "chevron-up"),
        false => (tr!("Fold the transfers"), "chevron-down"),
    };
    let size = gpui::size(px(side_handle::TARGET), px(side_handle::TARGET));
    side_handle::arrow("transfers-arrow", what, chevron, Seen::Top, size)
        .debug_selector(|| "transfers-arrow".into())
        .top_0()
        .left(px(10.0))
        .on_any_mouse_down(cx.listener(|v, ev: &MouseDownEvent, window, _| {
            window.prevent_default();
            let shown = v.pane().shown.get();
            let p = v.pane_mut();
            p.on_arrow = ev.button == MouseButton::Left;
            p.press = p.on_arrow.then_some((ev.position, shown));
        }))
        .on_drag(HandleDrag(cx.entity_id()), |_, _, _, cx| {
            cx.new(|_| NoPreview)
        })
        .on_click(cx.listener(|v, _, _, cx| arrow_clicked(v, cx)))
        .tooltip(tip(what, crate::keybinds::short_caps("a-transfers-fold")))
}

/// The title row: the caller adds what is at its end. `more`: what runs besides the transfers.
pub(crate) fn title(p: &Pane, tm: &TransferModel, more: usize, cx: &App) -> gpui::Div {
    let active = tm.active.len() + more;
    div()
        .debug_selector(|| "transfers-title".into())
        // Folded it has more to say, in two lines if need be: Pause stays in reach.
        .map(|d| match p.folded(cx) {
            true => d.min_h(px(FOOTER_H)).flex_wrap(),
            false => d.h(px(FOOTER_H)),
        })
        .flex_none()
        .px(px(10.0))
        .flex()
        .items_center()
        .gap(px(6.0))
        .text_size(px(10.0))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(c(color::TEXT_TERTIARY))
        .child(tr!(ctx = "transfers header", "TRANSFERS"))
        .when(active > 0 && !tm.paused, |d| {
            d.child(
                div()
                    .debug_selector(|| "transfers-active".into())
                    .child(tr!("{n} ACTIVE", n = active)),
            )
        })
        .children(crate::downloads::speed_limit_text().map(|rate| {
            div()
                .debug_selector(|| "transfers-limit".into())
                // It gives way to Pause.
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .font_weight(FontWeight::NORMAL)
                .child(tr!(ctx = "transfers header", "at most {rate}", rate = rate))
        }))
}

/// What a waiting transfer has at the end of its row while others wait too: to be the next one, one place up, one down.
pub(crate) fn turns(
    fc: &Entity<FileConn>,
    tm: &TransferModel,
    id: u64,
) -> Option<impl IntoElement + use<>> {
    let (at, len) = tm.turn(id).filter(|(_, len)| *len > 1)?;
    let (up, down) = (at > 0, at + 1 < len);
    let all = [
        (
            "transfer-next",
            "to-top",
            tr!("Copy this one next"),
            Turn::First,
            up,
        ),
        (
            "transfer-up",
            "chevron-up",
            tr!("One place up"),
            Turn::Earlier,
            up,
        ),
        (
            "transfer-down",
            "chevron-down",
            tr!("One place down"),
            Turn::Later,
            down,
        ),
    ];
    let buttons = all.map(|(name, sign, says, to, on)| {
        let fc = fc.clone();
        div()
            .id((name, id as usize))
            .debug_selector(move || format!("{name}-{id}"))
            .size(px(20.0))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(size::R_SM))
            // Where it can't go further its place stays, so that the others don't move under the mouse.
            .when(on, |d| {
                d.cursor_pointer()
                    .hover(|s| s.bg(c(color::HOVER)))
                    .tooltip(tip(says, &[]))
                    .on_click(move |_, _, cx| fc.update(cx, |c, cx| c.move_waiting(id, to, cx)))
                    .child(icon(sign, 12.0, color::TEXT_SECONDARY))
            })
    });
    Some(div().flex_none().flex().children(buttons))
}

/// `rows`, which scrolls and tracks [`Pane::scroll`], at its height.
pub(crate) fn list(p: &Pane, rows: Stateful<gpui::Div>, cx: &App) -> impl IntoElement + use<> {
    let outer = shrinks(div(), 1000.0)
        .w_full()
        .min_h_0()
        .flex()
        .flex_col()
        .child(measure(p.shown.clone()));
    let (outer, rows) = match p.drawn(cx).height {
        Some(h) => (outer.h(px(h.max(LEAST))), rows.flex_1().min_h_0()),
        None => (outer, rows.min_h_0().max_h(px(p.place.most_by_itself()))),
    };
    crate::page_scroll::tracked("transfers-list-bar", outer, &p.scroll, rows)
}

/// How soon `d` gives way where there isn't room for all.
pub(crate) fn shrinks<D: Styled>(mut d: D, by: f32) -> D {
    d.style().flex_shrink = Some(by);
    d
}

fn handle<V: Host>(cx: &mut Context<V>) -> impl IntoElement + use<V> {
    div()
        .id("transfers-handle")
        .debug_selector(|| "transfers-handle".into())
        .group("transfers-handle")
        .relative()
        .w_full()
        .h(px(W))
        .flex_none()
        .bg(c(color::APP))
        .cursor(CursorStyle::ResizeUpDown)
        .child(
            div()
                .absolute()
                .left_0()
                .right_0()
                .top(px(3.0))
                .h(px(1.0))
                .bg(c(color::SEPARATOR))
                .group_hover("transfers-handle", |s| s.bg(c(color::SEPARATOR_STRONG))),
        )
        .on_any_mouse_down(cx.listener(|v, ev: &MouseDownEvent, window, cx| {
            window.prevent_default();
            let left = ev.button == MouseButton::Left;
            let shown = v.pane().shown.get();
            v.pane_mut().press = left.then_some((ev.position, shown));
            v.pane_mut().on_arrow = false;
            // Folded there is no height to take back.
            if left && ev.click_count == 2 && !v.pane().folded(cx) {
                keep(v.pane().place, Kept::default(), cx);
            }
        }))
        .on_drag(HandleDrag(cx.entity_id()), |_, _, _, cx| {
            cx.new(|_| NoPreview)
        })
        .tooltip(tip(
            tr!("Drag to resize · double-click for the default height"),
            &[],
        ))
}
