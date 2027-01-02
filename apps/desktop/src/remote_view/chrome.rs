//! Card and strip chrome shared by the remote-desktop tabs: the card frame (PROD border and plate), small notes,
//! strip buttons and the dismissable notice row. No protocol words.

use crate::theme::{self, c, color, size};
use gpui::{
    App, ClickEvent, FontWeight, MouseButton, MouseDownEvent, Role, Window, div, prelude::*, px,
};

/// Only the left button presses a button of a card. GPUI gives what can have the keyboard the keyboard with every button,
/// and then Enter presses it. For a card's `capture_any_mouse_down`; fields and texts open their menus all the same.
pub fn left_only(ev: &MouseDownEvent, window: &mut Window) {
    if ev.button != MouseButton::Left {
        window.prevent_default();
    }
}

/// A card drawn in place of the remote image: a title row (with the PROD plate for PROD sessions) and `body`.
pub fn card_frame(prod: bool, title: String, body: gpui::Div) -> gpui::Div {
    div()
        .w(px(460.0))
        .max_w_full()
        .p_4()
        .flex()
        .flex_col()
        .gap_3()
        .rounded(px(size::R_LG))
        .bg(c(color::SURFACE))
        .border_1()
        .border_color(c(if prod { color::PROD } else { color::BORDER }))
        .shadow(theme::elevation(2))
        .text_size(px(size::UI_TEXT))
        .text_color(c(color::TEXT))
        .capture_any_mouse_down(|ev, window, _| left_only(ev, window))
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .when(prod, |d| {
                    d.child(
                        div()
                            .debug_selector(|| "card-prod-plate".into())
                            .child(crate::workspace::plate("PROD".into(), color::PROD, true)),
                    )
                })
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_size(px(14.0))
                        .child(title),
                ),
        )
        .child(body)
}

/// How long a desktop's name stands out after it took the keyboard.
pub const STANDS_OUT: std::time::Duration = std::time::Duration::from_secs(3);

/// The name of the computer in a desktop's strip. `stands_out`: on a fill of the environment's colour (without one: the
/// accent); the room for it is always there, so nothing moves.
pub fn who(stands_out: bool, env: Option<&str>, focused: bool) -> gpui::Div {
    let name = div()
        .px_1()
        .rounded(px(size::R_SM))
        .font_family(theme::MONO_FONT);
    if stands_out {
        let fill = crate::workspace::env_style(env).map_or(color::ACCENT, |(col, _)| col);
        return name
            .debug_selector(|| "stands-out".into())
            .bg(c(fill))
            .text_color(c(color::ON_FILL));
    }
    name.text_color(c(if focused {
        color::TEXT
    } else {
        color::TEXT_TERTIARY
    }))
}

/// `card` over the pane: in the middle, or, when it is higher than the pane, scrolled with a bar. Tab to a control out of
/// sight scrolls to it.
pub fn over_pane(scroll: &crate::page_scroll::PageScroll, card: gpui::Div) -> gpui::Div {
    let page = div()
        .id("remote-card-scroll")
        .size_full()
        .overflow_y_scroll()
        .child(
            div()
                .w_full()
                .min_h_full()
                .flex()
                .items_center()
                .justify_center()
                .p_4()
                .child(card),
        );
    div().absolute().inset_0().child(scroll.wrap(page))
}

/// A line of secondary text in colour `col`.
pub fn note(text: impl Into<gpui::SharedString>, col: u32) -> gpui::Div {
    let text: gpui::SharedString = text.into();
    div()
        .text_size(px(size::UI_SECONDARY))
        .text_color(c(col))
        // Each note of a card is a text of its own; its name is what it says.
        .child(crate::select_text::select_text(
            format!("note-{text}"),
            0,
            text,
        ))
}

/// A small bordered button for the identity strip.
pub fn strip_button(
    id: &'static str,
    label: impl Into<gpui::SharedString>,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .h(px(18.0))
        .px_2()
        .flex_none()
        .flex()
        .items_center()
        .rounded(px(size::R_SM))
        .cursor_pointer()
        .border_1()
        .border_color(c(color::BORDER))
        .hover(|s| s.bg(c(color::HOVER)))
        .text_size(px(11.0))
        .text_color(c(color::TEXT))
        .child(label.into())
}

/// A notice under the strip (an alert when `error`), with Dismiss calling `on_dismiss`. `id` names the row; its
/// button is `<id>-dismiss`.
pub fn notice_row(
    id: &'static str,
    dismiss_id: &'static str,
    text: String,
    error: bool,
    on_dismiss: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> gpui::AnyElement {
    div()
        .id(id)
        .role(if error { Role::Alert } else { Role::Status })
        .aria_label(text.clone())
        .flex_none()
        .min_h(px(24.0))
        .px_2()
        .py_1()
        .flex()
        .items_center()
        .gap_2()
        .bg(c(color::APP))
        .border_b_1()
        .border_color(c(color::BORDER))
        .text_size(px(size::UI_SECONDARY))
        .child(crate::assets::icon(
            if error { "warning" } else { "check" },
            12.0,
            if error { color::ERROR } else { color::OK },
        ))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_color(c(if error { color::ERROR } else { color::TEXT }))
                .child(text),
        )
        .child(strip_button(dismiss_id, "Dismiss").on_click(on_dismiss))
        .into_any_element()
}
