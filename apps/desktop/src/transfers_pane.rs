//! The height of the transfers under a list of files, in the Files panel and in the Commander (SFTP-114): a strip on the
//! line above them, the one of the side panels (side_handle.rs) lying down. Dragged, it sets the height of the rows, a
//! double click takes that back.
//!
//! Until somebody drags it, the list is as high as its rows, up to [`Place::most_by_itself`]. In a low window it gives
//! way before the files do. The height is the user's, one for the Files panels and one for the Commanders; the workspace
//! writes them to the settings. The mouse on the strip never takes the keyboard.

use crate::file_conn::TransferModel;
use crate::files_panel::{FOOTER_H, tip};
use crate::theme::{c, color};
use crate::workspace::side_handle::W;
use gpui::{
    App, Context, CursorStyle, DragMoveEvent, EntityId, FontWeight, Global, MouseButton,
    MouseDownEvent, MouseUpEvent, Pixels, ScrollHandle, Stateful, Window, canvas, div, prelude::*,
    px,
};
use myxterm_l10n::tr;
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

/// The height the user chose for the rows, by [`Place`]; `None`: as high as they need.
pub(crate) type Heights = [Option<f32>; 2];

#[derive(Default)]
struct Kept(Heights);

impl Global for Kept {}

pub(crate) fn all(cx: &App) -> Heights {
    cx.try_global::<Kept>().map_or([None; 2], |h| h.0)
}

pub(crate) fn keep_all(heights: Heights, cx: &mut App) {
    if all(cx) != heights {
        cx.set_global(Kept(heights));
    }
}

pub(crate) fn kept(place: Place, cx: &App) -> Option<f32> {
    all(cx)[place as usize]
}

pub(crate) fn keep(place: Place, to: Option<f32>, cx: &mut App) {
    let mut heights = all(cx);
    heights[place as usize] = to;
    keep_all(heights, cx);
}

/// `f` runs whenever the user chose another height.
pub(crate) fn on_change<T: 'static>(
    cx: &mut Context<T>,
    f: impl FnMut(&mut T, &mut Context<T>) + 'static,
) -> gpui::Subscription {
    cx.observe_global::<Kept>(f)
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
    press: Option<(Pixels, f32)>,
    /// While the strip is dragged: what is drawn, and what holds once the button comes up.
    drag: Option<f32>,
    /// The heights of the files above and of the rows when they were drawn last.
    above: Rc<Cell<f32>>,
    shown: Rc<Cell<f32>>,
}

/// A view with transfers under its files.
pub(crate) trait Host: Sized + 'static {
    fn pane(&self) -> &Pane;
    fn pane_mut(&mut self) -> &mut Pane;
}

impl Pane {
    pub(crate) fn new(place: Place) -> Pane {
        Pane {
            place,
            scroll: ScrollHandle::new(),
            press: None,
            drag: None,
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
        self.drag.is_some() || kept(self.place, cx).is_some()
    }

    /// `h`, but at least two transfers, and at most what leaves the files their rows.
    fn fits(&self, h: f32) -> f32 {
        let most = self.above.get() + self.shown.get() - self.place.files();
        h.clamp(LEAST, most.max(LEAST)).round()
    }

    fn settle(&mut self, cx: &mut App) {
        if let Some(to) = self.drag.take() {
            keep(self.place, Some(to), cx);
        }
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

/// "Taller / Shorter transfer list": from what is seen, not from what was chosen for a higher window.
pub(crate) fn step<V: Host>(v: &V, by: f32, cx: &mut Context<V>) {
    let p = v.pane();
    // A list of one row is lower than the least height: "Shorter" would make it taller.
    if by < 0.0 && p.shown.get() <= LEAST {
        return;
    }
    keep(p.place, Some(p.fits(p.shown.get() + by)), cx);
}

fn let_go<V: Host>(v: &mut V, cx: &mut Context<V>) {
    v.pane_mut().press = None;
    if v.pane().drag.is_some() {
        v.pane_mut().settle(cx);
        cx.notify();
    }
}

/// Before every draw of the view: a drag whose end nobody saw is over.
pub(crate) fn sync<V: Host>(v: &V, window: &Window, cx: &mut Context<V>) {
    if v.pane().drag.is_some() && !cx.has_active_drag() {
        cx.defer_in(window, |v, _, cx| let_go(v, cx));
    }
}

/// The strip and what comes below it: the caller adds the title row and [`list`]. `least`: what its rows need, as far as
/// they stay in a low window.
pub(crate) fn block<V: Host>(least: f32, cx: &mut Context<V>) -> gpui::Div {
    // Before the files (1000) and the toolbar over them.
    shrinks(div(), 1.0e6)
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
            let h = was + f32::from(from - ev.event.position.y);
            let to = Some(v.pane().fits(h));
            if v.pane().drag != to {
                v.pane_mut().drag = to;
                cx.notify();
            }
        }))
        .capture_any_mouse_up(cx.listener(|v, _: &MouseUpEvent, _, cx| let_go(v, cx)))
        .on_mouse_up_out(
            MouseButton::Left,
            cx.listener(|v, _: &MouseUpEvent, _, cx| let_go(v, cx)),
        )
}

/// The title row: the caller adds what is at its end.
pub(crate) fn title(tm: &TransferModel) -> gpui::Div {
    let active = tm.active.len();
    div()
        .h(px(FOOTER_H))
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
            d.child(tr!("{n} ACTIVE", n = active))
        })
}

/// `rows`, which scrolls and tracks [`Pane::scroll`], at its height.
pub(crate) fn list(p: &Pane, rows: Stateful<gpui::Div>, cx: &App) -> impl IntoElement + use<> {
    let outer = shrinks(div(), 1000.0)
        .w_full()
        .min_h_0()
        .flex()
        .flex_col()
        .child(measure(p.shown.clone()));
    let (outer, rows) = match p.drag.or_else(|| kept(p.place, cx)) {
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
            v.pane_mut().press = left.then_some((ev.position.y, shown));
            if left && ev.click_count == 2 {
                keep(v.pane().place, None, cx);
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
