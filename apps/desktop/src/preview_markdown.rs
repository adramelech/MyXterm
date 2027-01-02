//! Markdown as formatted text in the preview (SFTP-113). What a file says is read in `myxterm-preview`; here its blocks
//! are drawn, only those in sight. The file comes from a server: a link shows its address and opens nothing.

use super::PreviewView;
use crate::theme::{self, c, color, size};
use gpui::{
    AnyElement, Context, FontStyle, FontWeight, HighlightStyle, ListAlignment, ListOffset,
    ListState, MouseButton, MouseDownEvent, StrikethroughStyle, StyledText, UnderlineStyle, div,
    list, prelude::*, px,
};
use myxterm_preview::markdown::{Block, Kind, Span};

/// Text wider than this is hard to read.
const COLUMN: f32 = 760.0;
const DEPTH: f32 = 18.0;
/// So far beyond the edges blocks are laid out too.
const BEYOND: f32 = 300.0;

pub(super) fn list_state() -> ListState {
    ListState::new(0, ListAlignment::Top, px(BEYOND))
}

/// Brings block `at` into sight. Between here and one further away there may be blocks that
/// were never laid out and have no height yet, so the list goes to that one, not near it.
pub(super) fn reveal(blocks: &ListState, at: usize) {
    let view = blocks.viewport_bounds();
    match blocks.bounds_for_item(at) {
        Some(b) if b.top() >= view.top() && b.bottom() <= view.bottom() => {}
        Some(b)
            if b.top() >= view.top()
                && b.top() < view.bottom() + px(BEYOND)
                && b.size.height < view.size.height =>
        {
            blocks.scroll_to_reveal_item(at);
        }
        _ => blocks.scroll_to(ListOffset {
            item_ix: at,
            offset_in_item: px(0.0),
        }),
    }
}

pub(super) fn page(blocks: &ListState, down: bool) {
    let by = (blocks.viewport_bounds().size.height - px(40.0)).max(px(40.0));
    blocks.scroll_by(if down { by } else { -by });
}

fn text(line: &[Span]) -> StyledText {
    let mut whole = String::new();
    let mut marks = Vec::new();
    for s in line {
        let from = whole.len();
        whole.push_str(&s.text);
        let style = s.style;
        let col = if style.address {
            Some(color::TEXT_TERTIARY)
        } else if style.code || style.link {
            Some(color::ACCENT)
        } else {
            None
        };
        marks.push((
            from..whole.len(),
            HighlightStyle {
                color: col.map(c),
                font_weight: style.bold.then_some(FontWeight::SEMIBOLD),
                font_style: style.italic.then_some(FontStyle::Italic),
                underline: style.link.then(|| UnderlineStyle {
                    thickness: px(1.0),
                    ..UnderlineStyle::default()
                }),
                strikethrough: style.strike.then(|| StrikethroughStyle {
                    thickness: px(1.0),
                    ..StrikethroughStyle::default()
                }),
                ..HighlightStyle::default()
            },
        ));
    }
    StyledText::new(whole).with_highlights(marks)
}

fn drawn(b: &Block) -> AnyElement {
    let first = b.parts.first().map_or(&[][..], Vec::as_slice);
    match b.kind {
        Kind::Heading(level) => div()
            .pt(px(if level == 1 { 4.0 } else { 12.0 }))
            .pb_1()
            .text_size(px(match level {
                1 => 20.0,
                2 => 16.0,
                3 => 14.0,
                _ => size::UI_TEXT,
            }))
            .font_weight(FontWeight::SEMIBOLD)
            .child(text(first))
            .into_any_element(),
        Kind::Text => div()
            .py(px(if b.indent > 0 { 2.0 } else { 4.0 }))
            .child(text(first))
            .into_any_element(),
        Kind::Code { first: top, last } => div()
            .px_2()
            .when(top, |d| d.mt_1().pt_1().rounded_t(px(size::R_MD)))
            .when(last, |d| d.mb_1().pb_1().rounded_b(px(size::R_MD)))
            .bg(c(color::RAISED))
            .min_h(px(super::ROW_H))
            .font_family(theme::MONO_FONT)
            .text_size(px(size::UI_SECONDARY))
            .child(first.iter().map(|s| s.text.as_str()).collect::<String>())
            .into_any_element(),
        Kind::Row { head } => div()
            .flex()
            .gap_3()
            .py_1()
            .border_b_1()
            .border_color(c(color::SEPARATOR_STRONG))
            .when(head, |d| d.font_weight(FontWeight::SEMIBOLD))
            .children((b.parts.iter()).map(|p| div().flex_1().min_w_0().child(text(p))))
            .into_any_element(),
        Kind::Rule => div()
            .my_2()
            .h(px(1.0))
            .bg(c(color::SEPARATOR_STRONG))
            .into_any_element(),
    }
}

impl PreviewView {
    fn formatted_block(&self, i: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(b) = self.formatted().and_then(|m| m.blocks().get(i)) else {
            return div().into_any_element();
        };
        let picked = self.picked().is_some_and(|r| r.contains(&i));
        // The sign of an item stands in the last step of its depth.
        let steps = f32::from(b.indent.saturating_sub(1)) * DEPTH;
        div()
            .id(("preview-block", i))
            .w_full()
            .px_4()
            .when(i == 0, |d| d.pt_2())
            .when(picked, |d| d.bg(c(color::SELECTED)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |v, ev: &MouseDownEvent, window, cx| {
                    window.focus(&v.focus, cx);
                    v.move_to(i, ev.modifiers.shift, cx);
                }),
            )
            .child(
                div()
                    .w_full()
                    .max_w(px(COLUMN))
                    .flex()
                    .children((0..b.quote).map(|_| {
                        div()
                            .flex_none()
                            .w(px(12.0))
                            .border_l_2()
                            .border_color(c(color::SEPARATOR_STRONG))
                    }))
                    .when(b.indent > 0, |d| {
                        d.pl(px(steps)).child(
                            div()
                                .flex_none()
                                .min_w(px(DEPTH + 6.0))
                                .pr_1()
                                .py(px(2.0))
                                .text_color(c(color::TEXT_SECONDARY))
                                .children(b.marker.clone()),
                        )
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .when(b.quote > 0, |d| d.text_color(c(color::TEXT_SECONDARY)))
                            .child(drawn(b)),
                    ),
            )
            .into_any_element()
    }

    pub(super) fn formatted_body(&self, cx: &mut Context<Self>) -> AnyElement {
        list(
            self.blocks.clone(),
            cx.processor(|v: &mut Self, i: usize, _, cx| v.formatted_block(i, cx)),
        )
        .size_full()
        .into_any_element()
    }
}
