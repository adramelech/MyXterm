//! "This terminal…" (TERM-108): the text size, the font, the colours, the highlighting, the character set and watch only
//! of one running terminal, without a reconnect and without a change to the settings. A card over the terminal, whose size it never touches; every choice shows behind it at once.
//!
//! The choices belong to the pane, as its zoom does: they survive a reconnect and a move to another window, and end with
//! the tab. "Keep for the session" writes them into the saved session, which opens with them from then on.

use super::*;
use crate::list_picker::{ListPicker, PickItem, PickerEvent};
use crate::workspace::term_settings;
use myxterm_terminal::Scheme;
use myxterm_terminal::charset::Charset;

/// "As in Settings", "as saved".
const USUAL: &str = "usual"; // l10n: not-ui a row's id

/// Which highlighting a terminal has.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) enum Colouring {
    #[default]
    AsSet,
    Off,
    Standard,
    Rich,
}

impl Colouring {
    const OWN: [Colouring; 3] = [Colouring::Off, Colouring::Standard, Colouring::Rich];

    fn id(self) -> &'static str {
        // l10n: not-ui rows' ids
        match self {
            Colouring::AsSet => USUAL,
            Colouring::Off => "off",
            Colouring::Standard => "standard",
            Colouring::Rich => "rich",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Colouring::AsSet => as_in_settings(),
            Colouring::Off => myxterm_l10n::tr!(ctx = "highlighting", "Off"),
            Colouring::Standard => myxterm_l10n::tr!(ctx = "highlighting", "Standard"),
            Colouring::Rich => myxterm_l10n::tr!(ctx = "highlighting", "Rich"),
        }
    }

    /// `None`: nothing is highlighted. `Some(rich)` otherwise.
    pub(crate) fn resolve(self, on: bool, rich: bool) -> Option<bool> {
        match self {
            Colouring::AsSet => on.then_some(rich),
            Colouring::Off => None,
            Colouring::Standard => Some(false),
            Colouring::Rich => Some(true),
        }
    }
}

fn title() -> &'static str {
    myxterm_l10n::tr!(ctx = "a card's title", "This terminal")
}

fn done() -> &'static str {
    myxterm_l10n::tr!(button, ctx = "a card", "Done")
}

fn keep() -> &'static str {
    myxterm_l10n::tr!(button, ctx = "a card", "Keep for the session")
}

pub(crate) fn no_session() -> &'static str {
    myxterm_l10n::tr!("This terminal has no saved session.")
}

fn as_in_settings() -> &'static str {
    myxterm_l10n::tr!("As in Settings")
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Row {
    Font,
    Colours,
    Highlight,
    Charset,
}

/// What this pane has of its own; the rest is as in Settings and in its session.
#[derive(Default)]
pub(super) struct Look {
    pub(super) scheme: Option<Scheme>,
    /// The family, "" for the bundled one.
    pub(super) font: Option<SharedString>,
    pub(super) colouring: Colouring,
    pub(super) charset: Option<Charset>,
    card: Option<Card>,
    /// They went into the saved session, or why not. Until the next choice.
    kept: Option<Result<(), String>>,
}

struct Card {
    /// The stops of the Tab key, in the order on the card.
    stops: [FocusHandle; STOPS],
    list: Option<(Row, Entity<ListPicker>, gpui::Subscription)>,
    /// Looks for the installed fonts.
    scan: Option<Task<()>>,
}

const STOPS: usize = 10;
const SMALLER: usize = 0;
const LARGER: usize = 1;
const USUAL_SIZE: usize = 2;
const WATCH: usize = 7;
const KEEP: usize = 8;
const DONE: usize = 9;

impl Row {
    const ALL: [Row; 4] = [Row::Font, Row::Colours, Row::Highlight, Row::Charset];

    fn stop(self) -> usize {
        USUAL_SIZE + 1 + self as usize
    }

    fn button(self) -> &'static str {
        // l10n: not-ui element ids
        match self {
            Row::Font => "pane-look-font",
            Row::Colours => "pane-look-colours",
            Row::Highlight => "pane-look-highlight",
            Row::Charset => "pane-look-charset",
        }
    }

    fn name(self) -> &'static str {
        match self {
            Row::Font => myxterm_l10n::tr!(ctx = "list name", "Font"),
            Row::Colours => myxterm_l10n::tr!(ctx = "list name", "Colour scheme"),
            Row::Highlight => myxterm_l10n::tr!(ctx = "this terminal", "Highlighting"),
            Row::Charset => myxterm_l10n::tr!(ctx = "this terminal", "Character set"),
        }
    }
}

fn item(id: impl Into<SharedString>, label: impl Into<SharedString>) -> PickItem {
    PickItem {
        id: id.into(),
        label: label.into(),
        detail: None,
        swatch: None,
        font: None,
        icon: None,
        words: None,
    }
}

impl TerminalView {
    /// The font in effect here.
    pub(super) fn own_font(&self) -> Option<gpui::Font> {
        let f = self.look.font.as_ref()?;
        Some(crate::theme::terminal_font(
            Some(f.as_ref()).filter(|f| !f.is_empty()),
        ))
    }

    pub(super) fn open_look(
        &mut self,
        _: &ThisTerminal,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.look.card.is_some() {
            return self.close_look(window, cx);
        }
        let stops = std::array::from_fn(|_| cx.focus_handle());
        window.focus(&stops[LARGER], cx);
        self.look.kept = None;
        self.look.card = Some(Card {
            stops,
            list: None,
            scan: None,
        });
        cx.notify();
    }

    fn close_look(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.look.card = None;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn look_items(&self, row: Row, cx: &App) -> (Vec<PickItem>, SharedString) {
        let usual = || item(USUAL, as_in_settings());
        match row {
            Row::Font => {
                let mut v = vec![usual()];
                v.extend(term_settings::font_items(&[]));
                let now = self.look.font.clone().unwrap_or(USUAL.into());
                (v, now)
            }
            Row::Colours => {
                let mut v = vec![usual()];
                // Its first row is Settings' "Automatic".
                let rows = term_settings::scheme_items(crate::theme::theme());
                v.extend(rows.into_iter().skip(1));
                v[0].swatch = Some(term_settings::swatch(
                    crate::theme::terminal_look(cx).scheme_for(crate::theme::theme()),
                ));
                (v, self.look.scheme.map_or(USUAL, Scheme::id).into())
            }
            Row::Highlight => {
                let mut v = vec![usual()];
                v.extend(Colouring::OWN.map(|c| item(c.id(), c.label())));
                (v, self.look.colouring.id().into())
            }
            Row::Charset => {
                let v = Charset::all().map(|c| {
                    let mut i = item(
                        c.name(),
                        crate::session_editor::SessionEditor::charset_label(c),
                    );
                    i.words = Some(c.name().into());
                    i
                });
                (v.collect(), self.session.charset().name().into())
            }
        }
    }

    fn look_list(&mut self, row: Row, window: &mut Window, cx: &mut Context<Self>) {
        let (items, now) = self.look_items(row, cx);
        let search = matches!(row, Row::Font | Row::Charset);
        let list = cx.new(|cx| ListPicker::new(row.name(), items, now, search, cx));
        let sub = cx.subscribe_in(
            &list,
            window,
            move |this, _, ev: &PickerEvent, window, cx| {
                if let PickerEvent::Picked(id) = ev {
                    this.look_picked(row, id, cx);
                }
                if let Some(card) = &mut this.look.card {
                    card.list = None;
                    window.focus(&card.stops[row.stop()], cx);
                }
                cx.notify();
            },
        );
        window.focus(&list.read(cx).focus_handle(cx), cx);
        let Some(card) = &mut self.look.card else {
            return;
        };
        if row == Row::Font {
            list.update(cx, |p, cx| {
                let t = myxterm_l10n::tr!("Looking for fixed-width fonts\u{2026}");
                p.set_status(Some(t.into()), cx);
            });
            let ts = cx.text_system().clone();
            let found =
                (cx.background_executor()).spawn(async move { crate::term_fonts::scan(ts) });
            card.scan = Some(cx.spawn(async move |this, cx| {
                let found = found.await;
                let _ = this.update(cx, |v, cx| {
                    let list = v.look.card.as_ref().and_then(|c| c.list.as_ref());
                    if let Some((Row::Font, list, _)) = list {
                        list.update(cx, |p, cx| {
                            let mut items = vec![item(USUAL, as_in_settings())];
                            items.extend(term_settings::font_items(&found));
                            p.set_items(items, cx);
                            p.set_status(None, cx);
                        });
                    }
                });
            }));
        }
        card.list = Some((row, list, sub));
        cx.notify();
    }

    /// The saved session's own look, when it is a new one: at the start, after an edit, or kept from another pane.
    pub(super) fn look_of_session(
        &mut self,
        new: &myxterm_sessions::terminal::TerminalOptions,
        cx: &mut Context<Self>,
    ) {
        let old = &self.options;
        let (scheme, font) = (new.scheme != old.scheme, new.font != old.font);
        let (highlight, zoom) = (new.highlight != old.highlight, new.zoom != old.zoom);
        if new.charset != old.charset {
            self.look.charset = None;
        }
        if scheme {
            // An administrator's scheme counts in every terminal.
            self.look.scheme = (new.scheme.as_deref())
                .filter(|_| term_settings::scheme_locked().is_none())
                .and_then(Scheme::from_id);
        }
        if highlight {
            let own = |id: &str| Colouring::OWN.into_iter().find(|c| c.id() == id);
            self.look.colouring = new.highlight.as_deref().and_then(own).unwrap_or_default();
        }
        if font {
            self.look.font = new.font.clone().map(Into::into);
            self.font =
                (self.own_font()).unwrap_or_else(|| crate::theme::terminal_look(cx).font.clone());
        }
        if zoom {
            let base = crate::theme::terminal_look(cx).size;
            self.zoom = match new.zoom.unwrap_or_default() {
                0 => 0.0,
                z => crate::theme::TerminalLook::clamp_size(base + z as f32) - base,
            };
        }
        if scheme || highlight || font || zoom {
            cx.notify();
        }
    }

    /// Writes what this pane has of its own into a saved session.
    pub(crate) fn keep_in(&self, to: &mut myxterm_sessions::terminal::TerminalOptions) {
        if term_settings::scheme_locked().is_none() {
            to.scheme = self.look.scheme.map(|s| s.id().into());
        }
        to.font = self.look.font.as_ref().map(ToString::to_string);
        to.highlight = Some(self.look.colouring)
            .filter(|c| *c != Colouring::AsSet)
            .map(|c| c.id().into());
        to.zoom = Some(self.zoom.round() as i32).filter(|z| *z != 0);
        if let Some(set) = self.look.charset {
            to.charset = Some(set).filter(|c| !c.is_utf8()).map(|c| c.name().into());
        }
    }

    pub(crate) fn look_kept(&mut self, how: Result<(), String>, cx: &mut Context<Self>) {
        self.look.kept = Some(how);
        cx.notify();
    }

    pub(super) fn look_picked(&mut self, row: Row, id: &str, cx: &mut Context<Self>) {
        self.look.kept = None;
        match row {
            Row::Font => {
                self.look.font = (id != USUAL).then(|| id.to_string().into());
                self.font = (self.own_font())
                    .unwrap_or_else(|| crate::theme::terminal_look(cx).font.clone());
                self.hold_for_metrics(cx);
            }
            Row::Colours => self.look.scheme = Scheme::from_id(id),
            Row::Highlight => {
                let own = Colouring::OWN.into_iter().find(|c| c.id() == id);
                self.look.colouring = own.unwrap_or_default();
            }
            Row::Charset => {
                if let Some(set) = Charset::named(id) {
                    self.look.charset = Some(set);
                    self.apply_device(cx);
                }
            }
        }
        cx.notify();
    }

    /// Why this row can't be changed in this pane.
    fn look_blocked(&self, row: Row) -> Option<&'static str> {
        match row {
            Row::Colours => term_settings::scheme_locked(),
            Row::Charset if !self.is_device() => Some(myxterm_l10n::tr!(
                "Programs on this computer, tmux and mosh always use UTF-8."
            )),
            Row::Charset if !self.session.takes_charset() => Some(myxterm_l10n::tr!(
                "Works with the built-in SSH engine only: Edit session \u{2192} Advanced SSH."
            )),
            _ => None,
        }
    }

    fn look_value(&self, row: Row) -> SharedString {
        match row {
            Row::Font => match &self.look.font {
                None => as_in_settings().into(),
                Some(f) if f.is_empty() => crate::theme::MONO_FONT.into(),
                Some(f) => f.clone(),
            },
            Row::Colours => (self.look.scheme.map_or(as_in_settings(), Scheme::name)).into(),
            Row::Highlight => self.look.colouring.label().into(),
            Row::Charset => {
                crate::session_editor::SessionEditor::charset_label(self.session.charset()).into()
            }
        }
    }

    fn look_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(card) = self.look.card.as_ref().filter(|c| c.list.is_none()) else {
            return;
        };
        let at = card.stops.iter().position(|s| s.is_focused(window));
        let at = at.unwrap_or(DONE);
        let next = match ev.keystroke.key.as_str() {
            "escape" => {
                // The terminal has the keyboard again: this Esc isn't for its program.
                cx.stop_propagation();
                return self.close_look(window, cx);
            }
            "tab" if ev.keystroke.modifiers.shift => (at + STOPS - 1) % STOPS,
            "tab" | "down" => (at + 1) % STOPS,
            "up" => (at + STOPS - 1) % STOPS,
            _ => return,
        };
        window.focus(&card.stops[next], cx);
        cx.stop_propagation();
    }

    /// What becomes of the choices.
    fn look_words(&self) -> gpui::Div {
        let (text, colour) = match &self.look.kept {
            None => (
                myxterm_l10n::tr!(
                    "Counts for this terminal until its tab closes. The saved session and Settings stay as they are."
                )
                .into(),
                color::TEXT_SECONDARY,
            ),
            Some(Ok(())) => (
                myxterm_l10n::tr!("Kept: the saved session opens like this from now on.").into(),
                color::TEXT_SECONDARY,
            ),
            Some(Err(e)) => (
                myxterm_l10n::tr!("Couldn't update the session: {err}", err = e),
                color::ERROR,
            ),
        };
        div()
            .debug_selector(|| "pane-look-words".into())
            .text_size(px(size::UI_SECONDARY))
            .text_color(c(colour))
            .child(SharedString::from(text))
    }

    /// Over the terminal, in its corner.
    pub(super) fn look_card(&self, cx: &mut Context<Self>) -> Option<gpui::Div> {
        let card = self.look.card.as_ref()?;
        let button = |id: &'static str, stop: usize, label: SharedString| {
            crate::workspace::focusable_flat(div().id(id))
                .debug_selector(move || id.into())
                .track_focus(&card.stops[stop])
                .role(gpui::Role::Button)
                .aria_label(label.clone())
                .h(px(24.0))
                .min_w_0()
                .px_2()
                .flex()
                .items_center()
                .gap_1()
                .rounded(px(size::R_SM))
                .border_1()
                .border_color(c(color::BORDER))
                .text_size(px(size::UI_TEXT))
                .text_color(c(color::TEXT))
        };
        let live =
            |d: gpui::Stateful<gpui::Div>| d.cursor_pointer().hover(|s| s.bg(c(color::HOVER)));
        let cut = |t: SharedString| {
            (div().min_w_0().overflow_hidden().whitespace_nowrap())
                .text_ellipsis()
                .child(t)
        };
        let line = |name: &'static str| {
            div()
                .w_full()
                .flex()
                .items_center()
                .justify_between()
                .gap_3()
                .child(
                    div()
                        .flex_none()
                        .text_color(c(color::TEXT_SECONDARY))
                        .child(name),
                )
        };
        let sizes = div()
            .flex()
            .items_center()
            .gap_1()
            .child(
                live(button("pane-look-smaller", SMALLER, "\u{2212}".into()))
                    .aria_label(myxterm_l10n::tr!(ctx = "this terminal", "Smaller text"))
                    .child("\u{2212}")
                    .on_click(cx.listener(|this, _, _, cx| this.zoom(-1.0, cx))),
            )
            .child(
                div()
                    .debug_selector(|| "pane-look-size".into())
                    .w(px(28.0))
                    .text_center()
                    .child(format!("{}", self.font_size.round() as i32)),
            )
            .child(
                live(button("pane-look-larger", LARGER, "+".into()))
                    .aria_label(myxterm_l10n::tr!(ctx = "this terminal", "Larger text"))
                    .child("+")
                    .on_click(cx.listener(|this, _, _, cx| this.zoom(1.0, cx))),
            )
            .child(
                live(button(
                    "pane-look-usual-size",
                    USUAL_SIZE,
                    as_in_settings().into(),
                ))
                .child(as_in_settings())
                .on_click(cx.listener(|this, _, _, cx| this.zoom(0.0, cx))),
            );
        let rows = Row::ALL.map(|row| {
            let value = self.look_value(row);
            let blocked = self.look_blocked(row);
            let open = (card.list.as_ref())
                .filter(|(r, ..)| *r == row)
                .map(|(_, list, _)| list.clone());
            let b = button(row.button(), row.stop(), value.clone())
                .aria_label(format!("{}: {value}", row.name()))
                .max_w(px(210.0))
                .child(cut(value))
                .child(crate::assets::icon(
                    "chevron-down",
                    12.0,
                    color::TEXT_TERTIARY,
                ));
            let b = match blocked {
                None => live(b).on_click(
                    cx.listener(move |this, _, window, cx| this.look_list(row, window, cx)),
                ),
                Some(why) => b
                    .opacity(0.5)
                    .tooltip(crate::files_panel::tip(why, &[]))
                    .cursor_default(),
            };
            line(row.name()).child(div().min_w_0().relative().child(b).when_some(
                open,
                |d, list| {
                    d.child(
                        gpui::deferred(
                            gpui::anchored()
                                .anchor(gpui::Anchor::TopRight)
                                .snap_to_window_with_margin(px(8.0))
                                .child(list),
                        )
                        .with_priority(2),
                    )
                },
            ))
        });
        let watch = match (self.watch_only(), self.watch_asks()) {
            (false, _) => myxterm_l10n::tr!(ctx = "switch", "Off"),
            (true, false) => myxterm_l10n::tr!(ctx = "switch", "On"),
            (true, true) => myxterm_l10n::tr!(safety, "Press again to unlock"),
        };
        let saved = self.link.session().is_some();
        let stop = |_: &gpui::MouseDownEvent, _: &mut Window, cx: &mut App| cx.stop_propagation();
        Some(
            div()
                .absolute()
                .top_2()
                .left_2()
                .right_2()
                .bottom_2()
                .flex()
                .justify_end()
                .items_start()
                .child(
                    div()
                        .id("pane-look")
                        .debug_selector(|| "pane-look".into())
                        .key_context("PaneLook") // l10n: not-ui key context
                        .role(gpui::Role::Dialog)
                        .aria_label(title())
                        .occlude()
                        .on_key_down(cx.listener(Self::look_key))
                        .on_mouse_down(MouseButton::Left, stop)
                        .on_mouse_down(MouseButton::Right, stop)
                        .on_mouse_down(MouseButton::Middle, stop)
                        .w(px(360.0))
                        .max_w_full()
                        .max_h_full()
                        .overflow_y_scroll()
                        .p_3()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .rounded(px(size::R_LG))
                        .border_1()
                        .border_color(c(color::BORDER))
                        .bg(c(color::RAISED))
                        .shadow(crate::theme::elevation(2))
                        .text_size(px(size::UI_TEXT))
                        .text_color(c(color::TEXT))
                        .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child(title()))
                        .child(
                            line(myxterm_l10n::tr!(ctx = "this terminal", "Font size"))
                                .child(sizes),
                        )
                        .children(rows)
                        .child(
                            line(myxterm_l10n::tr!("Watch only (lock input)")).child(
                                live(button("pane-look-watch", WATCH, watch.into()))
                                    .role(gpui::Role::Switch)
                                    .child(watch)
                                    .on_click(cx.listener(|this, _, _, cx| this.press_watch(cx))),
                            ),
                        )
                        .child(self.look_words())
                        .child(
                            div()
                                .flex()
                                .justify_end()
                                .gap_2()
                                .child(match saved {
                                    true => live(button("pane-look-keep", KEEP, keep().into()))
                                        .child(keep())
                                        .on_click(cx.listener(|_, _, _, cx| {
                                            cx.emit(TerminalEvent::KeepLook)
                                        })),
                                    false => button("pane-look-keep", KEEP, keep().into())
                                        .child(keep())
                                        .opacity(0.5)
                                        .cursor_default()
                                        .tooltip(crate::files_panel::tip(no_session(), &[])),
                                })
                                .child(
                                    live(button("pane-look-done", DONE, done().into()))
                                        .child(done())
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.close_look(window, cx)
                                        })),
                                ),
                        ),
                ),
        )
    }
}

#[cfg(test)]
#[path = "pane_look_tests.rs"]
mod tests;
