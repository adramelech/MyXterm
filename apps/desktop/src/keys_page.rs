//! Settings > Keyboard: every command with its shortcuts, to add, remove and reset them (APP-009). What a shortcut may
//! be, and the file, are `keybinds` and `myxterm_keymap`; this is the page.
//!
//! While a row listens for a key, the key goes nowhere else: an interceptor sees it before any binding, field or pane
//! does, and stops it there. It listens in one window, only while its own field has the focus, and ends with Esc, a
//! click elsewhere, or when the window is no longer in front.

use super::*;
use crate::keybinds::{self, Edit, Fail};
use gpui::{AnyWindowHandle, Keystroke};
use myxterm_keymap::{Chord, Error, Keymap, MAX_CHORDS, Refused};

/// The row in Settings and its section.
pub(super) use crate::keybinds::SETTING;
pub(super) const SECTION: &str = "Keyboard"; // l10n: not-ui section key

/// The command that stops the AI agents: the page says when no key does.
const STOP_AGENTS: &str = "stop-all-agents";

#[derive(Default)]
pub(super) struct KeysPage {
    filter: Option<Entity<TextInput>>,
    /// The focus of the row in work: its key field, then its question, then its Add button.
    focus: Option<gpui::FocusHandle>,
    all_focus: Option<gpui::FocusHandle>,
    /// The row that was changed last, which has `focus`.
    row: &'static str,
    listening: Option<Listening>,
    /// "Used by …. Take it?" for the row in work.
    question: Option<(Chord, Vec<&'static str>)>,
    /// What the last change did, under its row: text, and whether it is a problem.
    said: Option<(String, bool)>,
    /// "Reset all" waits for its answer.
    ask_all: bool,
}

struct Listening {
    window: AnyWindowHandle,
    /// The last key pressed, when it can't be used.
    pressed: Option<Chord>,
    _keys: Subscription,
}

/// One row of the list.
struct Row {
    id: &'static str,
    group: &'static str,
    name: String,
    place: &'static str,
    chords: Vec<Chord>,
    changed: bool,
}

/// The groups in page order: the menus, then the session tree.
fn groups() -> impl Iterator<Item = &'static str> {
    (crate::palette::MENUS.into_iter()).chain([keybinds::TREE_GROUP])
}

fn group_title(group: &'static str) -> &'static str {
    if group == keybinds::TREE_GROUP {
        tr!(ctx = "group of keyboard shortcuts", "Sessions sidebar")
    } else {
        crate::palette::menu_title(group)
    }
}

/// Whether every word of `query` is in `hay` (both in lower case). Beside a modifier, a single character is a key of its
/// own: "ctrl shift e" is Ctrl+Shift+E, not every Ctrl+Shift command with an "e" in its name.
fn finds(hay: &str, query: &str) -> bool {
    let keys = query.split_whitespace().any(|w| {
        matches!(
            w,
            "ctrl" | "shift" | "alt" | "cmd" | "option" | "win" | "super"
        )
    });
    query.split_whitespace().all(|w| {
        if keys && w.chars().count() == 1 {
            hay.split([' ', '+']).any(|k| k == w)
        } else {
            hay.contains(w)
        }
    })
}

/// Every command that `query` finds, by its name, its group or its keys ("ctrl shift k"), in page order.
fn rows(map: &Keymap, query: &str) -> Vec<Row> {
    let mac = crate::platform::IS_MAC;
    let cmds = crate::palette::commands();
    let query = query.to_lowercase();
    let mut all: Vec<Row> = (keybinds::defs(mac).iter().zip(keybinds::here()))
        .filter_map(|(d, c)| {
            let (group, name) = match cmds.iter().find(|c| c.id == d.cmd) {
                Some(c) => (c.section, c.label.to_string()),
                None => keybinds::extra(d.id)?,
            };
            let chords = map.keys(c);
            let mut hay = format!(
                "{name} {} {group} {}",
                crate::palette::english_label(d.cmd),
                group_title(group)
            );
            for c in &chords {
                hay.push(' ');
                hay.push_str(keybinds::shown(c, mac).label);
            }
            let hay = hay.to_lowercase();
            finds(&hay, &query).then(|| Row {
                id: d.id,
                group,
                name,
                place: d.place,
                chords,
                changed: map.changed(d.id),
            })
        })
        .collect();
    let at = |g: &str| groups().position(|x| x == g);
    all.sort_by_key(|r| at(r.group));
    all
}

/// Where a command works, when that isn't everywhere.
fn place_note(place: &str) -> Option<&'static str> {
    match place {
        "Terminal" => Some(tr!(ctx = "where a shortcut works", "in a terminal")), // l10n: not-ui key context
        "SessionTree" => Some(tr!(ctx = "where a shortcut works", "in the sessions list")), // l10n: not-ui key context
        "WebTab" => Some(tr!(ctx = "where a shortcut works", "in a web tab")), // l10n: not-ui key context
        _ => None,
    }
}

/// Why a key can't be a shortcut, in plain words.
fn refused_text(keys: &str, why: Refused) -> String {
    match why {
        Refused::Types => tr!(
            "{keys} types a character. Add {modifier} to it.",
            keys = keys,
            modifier = if crate::platform::IS_MAC {
                "⌘"
            } else {
                "Ctrl+Shift" // l10n: not-ui key names
            }
        ),
        Refused::Program => tr!(
            "{keys} belongs to the program in the terminal: shells and editors need it.",
            keys = keys
        ),
        Refused::AltGr => tr!(
            "{keys} types a character on many keyboards (Ctrl+Alt is AltGr there).",
            keys = keys
        ),
        Refused::System => tr!(
            "{keys} is used by your system: it may never reach MyXterm.",
            keys = keys
        ),
        Refused::Own => tr!(
            "{keys} already does something in MyXterm's forms, file lists or remote desktops.",
            keys = keys
        ),
    }
}

/// The chord of a key press; `None` for a modifier alone and for a key that has no name here.
pub(super) fn chord_of(k: &Keystroke) -> Option<Chord> {
    let m = k.modifiers;
    let mut c = Chord::parse(&k.key)?;
    c.ctrl = m.control;
    c.alt = m.alt;
    c.shift |= m.shift;
    c.cmd = m.platform;
    Some(c.canonical(crate::platform::IS_MAC))
}

pub(super) fn is_modifier(key: &str) -> bool {
    matches!(
        key,
        "" | "shift"
            | "control"
            | "alt"
            | "platform"
            | "function"
            | "ctrl"
            | "cmd"
            | "super"
            | "fn" // l10n: not-ui key names
    )
}

pub(super) fn label_of(c: &Chord) -> &'static str {
    keybinds::shown(c, crate::platform::IS_MAC).label
}

fn names(ids: &[&'static str]) -> String {
    let all: Vec<String> = ids.iter().map(|id| keybinds::name(id)).collect();
    all.join(", ")
}

/// Whether to say that no key stops the AI agents. Out of the box none does, which matters once agents are on; whoever
/// took the last one away is told in any case.
fn stop_needs_key(map: &Keymap, agents_on: bool) -> bool {
    (keybinds::here().iter().find(|c| c.id == STOP_AGENTS))
        .is_some_and(|c| map.keys(c).is_empty() && (agents_on || map.changed(STOP_AGENTS)))
}

impl Workspace {
    /// Settings opens: the filter exists, nothing listens, and a file repaired meanwhile is read again.
    pub(super) fn keys_page_init(&mut self, cx: &mut Context<Self>) {
        self.keys_page.listening = None;
        self.keys_page.question = None;
        self.keys_page.said = None;
        self.keys_page.ask_all = false;
        if keybinds::retry() {
            keybinds::apply(cx);
        }
        if self.keys_page.filter.is_none() {
            let input =
                cx.new(|cx| TextInput::new(tr!("Filter by command or keys"), "", cx).max_len(80));
            self._subs.push(
                cx.subscribe(&input, |_, _, _: &crate::text_input::InputEvent, cx| {
                    cx.notify()
                }),
            );
            self.keys_page.filter = Some(input);
            self.keys_page.focus = Some(cx.focus_handle());
            self.keys_page.all_focus = Some(cx.focus_handle());
        }
    }

    /// Help > Change shortcuts…: Settings at its Keyboard section.
    pub(crate) fn open_keys_page(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_settings(window, cx);
        self.show_keys_section(window, cx);
    }

    fn show_keys_section(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_settings_section(SECTION, cx);
        if let Some(f) = &self.keys_page.filter {
            f.update(cx, |f, cx| f.set_text("", cx));
            window.focus(&f.focus_handle(cx), cx);
        }
        cx.notify();
    }

    fn keys_locked() -> bool {
        settings_page::Policy::current().lock_of(SETTING).is_some()
    }

    /// Row `id` listens for the next key.
    fn keys_listen(&mut self, id: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        if Self::keys_locked() {
            return;
        }
        self.keys_page.row = id;
        self.keys_page.question = None;
        self.keys_page.ask_all = false;
        self.keys_page.said = None;
        cx.notify();
        let map = keybinds::current();
        let full = (keybinds::here().iter().find(|c| c.id == id))
            .is_some_and(|c| map.keys(c).len() >= MAX_CHORDS);
        if full {
            self.keys_page.said = Some((too_many(), true));
            return;
        }
        let Some(focus) = self.keys_page.focus.clone() else {
            return;
        };
        window.focus(&focus, cx);
        let here = window.window_handle();
        let ws = cx.weak_entity();
        let keys = cx.intercept_keystrokes(move |ev, window, cx| {
            if window.window_handle() == here
                && ws
                    .update(cx, |ws, cx| ws.keys_heard(&ev.keystroke, window, cx))
                    .unwrap_or(false)
            {
                // Nothing else sees it: no command runs, nothing is typed or sent.
                cx.stop_propagation();
            }
        });
        self.keys_page.listening = Some(Listening {
            window: here,
            pressed: None,
            _keys: keys,
        });
    }

    /// Nothing listens any more. Called when the window is no longer in front, too.
    pub(super) fn keys_stop(&mut self, cx: &mut Context<Self>) {
        self.drop_listen_stop(cx);
        if self.keys_page.listening.take().is_some() {
            cx.notify();
        }
    }

    /// A key pressed while a row listens. Whether it was taken: `false` lets it go on as always.
    fn keys_heard(&mut self, key: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        // TERM-101: the system gives this one to the drop-down terminal before any window sees it.
        let dropped = chord_of(key).filter(|c| self.drop_has_key(c));
        let Some(l) = &mut self.keys_page.listening else {
            return false;
        };
        let focused = (self.keys_page.focus.as_ref()).is_some_and(|f| f.is_focused(window));
        if l.window != window.window_handle() || !focused {
            self.keys_stop(cx);
            return false;
        }
        cx.notify();
        if is_modifier(&key.key) {
            return true;
        }
        if key.key == "escape" && !key.modifiers.modified() {
            self.keys_stop(cx);
            return true;
        }
        let id = self.keys_page.row;
        let mac = crate::platform::IS_MAC;
        let Some(chord) = chord_of(key) else {
            l.pressed = None;
            self.keys_page.said = Some((tr!("That key can't be a shortcut.").into(), true));
            return true;
        };
        if dropped.is_some() {
            self.keys_page.said = Some((
                tr!(
                    "{keys} shows the drop-down terminal (Settings, Terminal).",
                    keys = label_of(&chord)
                ),
                true,
            ));
            l.pressed = Some(chord);
            return true;
        }
        let mut after = keybinds::current();
        match after.add(keybinds::here(), id, chord.clone(), false, mac) {
            Err(Error::Refused(why)) => {
                self.keys_page.said = Some((refused_text(label_of(&chord), why), true));
                l.pressed = Some(chord);
            }
            Err(Error::Taken(_)) => {
                let who = keybinds::here()
                    .iter()
                    .find(|c| c.id == id)
                    .map(|c| keybinds::current().holders(keybinds::here(), c, &chord));
                self.keys_page.listening = None;
                self.keys_page.said = None;
                self.keys_page.question = Some((chord, who.unwrap_or_default()));
            }
            // Free, or an error that the change itself reports.
            _ => {
                self.keys_page.listening = None;
                self.keys_change(
                    Edit::Add {
                        id,
                        chord,
                        take: false,
                    },
                    cx,
                );
            }
        }
        true
    }

    /// "Take it": the other command loses the key.
    fn keys_take(&mut self, cx: &mut Context<Self>) {
        let Some((chord, who)) = self.keys_page.question.take() else {
            return;
        };
        let id = self.keys_page.row;
        if !self.keys_change(
            Edit::Add {
                id,
                chord,
                take: true,
            },
            cx,
        ) {
            return;
        }
        let map = keybinds::current();
        let bare: Vec<&'static str> = who
            .into_iter()
            .filter(|w| {
                (keybinds::here().iter().find(|c| c.id == *w))
                    .is_some_and(|c| map.keys(c).is_empty())
            })
            .collect();
        if !bare.is_empty() {
            self.keys_page.said = Some((
                tr!(
                    "Without a shortcut now: {commands}.",
                    commands = names(&bare)
                ),
                false,
            ));
        }
    }

    /// Makes a change, saves it, and uses it at once in every window. Whether it worked; if not, the page says why.
    fn keys_change(&mut self, edit: Edit, cx: &mut Context<Self>) -> bool {
        self.keys_page.said = None;
        self.keys_page.question = None;
        self.keys_page.listening = None;
        cx.notify();
        if Self::keys_locked() {
            return false;
        }
        match keybinds::edit(&edit) {
            Ok(lost) => {
                keybinds::apply(cx);
                if !lost.is_empty() {
                    let keys: Vec<&str> = lost.iter().map(label_of).collect();
                    self.keys_page.said = Some((
                        tr!(
                            "{keys} stays with the command that has it now.",
                            keys = keys.join(", ")
                        ),
                        false,
                    ));
                }
                true
            }
            Err(why) => {
                let text = match why {
                    Fail::File(e) => tr!("The shortcuts couldn't be saved: {e}", e = e),
                    Fail::Keys(Error::TooMany) => too_many(),
                    Fail::Keys(Error::Refused(why)) => match &edit {
                        Edit::Add { chord, .. } => refused_text(label_of(chord), why),
                        _ => String::new(),
                    },
                    Fail::Keys(Error::Taken(who)) => {
                        tr!("Used by {commands}.", commands = keybinds::name(who))
                    }
                    Fail::Keys(Error::Unknown) => String::new(),
                };
                self.keys_page.said = Some((text, true));
                false
            }
        }
    }

    /// The control of the row in Settings: how many are changed, and the way to the list when it isn't shown below.
    pub(super) fn keys_control(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let n = {
            let map = keybinds::current();
            (keybinds::here().iter())
                .filter(|c| map.changed(c.id))
                .count()
        };
        let shown = self.keys_shown(cx);
        div()
            .flex()
            .items_center()
            .gap_3()
            .child(div().text_color(c(color::TEXT_SECONDARY)).child(if n == 0 {
                tr!(ctx = "keyboard shortcuts", "None changed").to_string()
            } else {
                trn!(
                    n = n,
                    one = "{n} command changed",
                    other = "{n} commands changed"
                )
            }))
            .when(!shown, |d| {
                d.child(
                    Self::button_kind(
                        "set-keys",
                        "",
                        tr!(button, ctx = "keyboard shortcuts", "Change…"),
                        ButtonKind::Secondary,
                    )
                    .debug_selector(|| "set-keys".into())
                    .on_click(cx.listener(|ws, _, window, cx| ws.show_keys_section(window, cx))),
                )
            })
            .into_any_element()
    }

    /// Whether the list itself is on the page: only in its own section, so that a search stays short.
    pub(super) fn keys_shown(&self, cx: &App) -> bool {
        self.settings_nav.section == SECTION
            && (self.settings_search.as_ref()).is_none_or(|s| s.read(cx).text().trim().is_empty())
    }

    /// The list, under the section's own row.
    pub(super) fn keys_card(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let page = &self.keys_page;
        let map = keybinds::current();
        let query = (page.filter.as_ref()).map_or_else(String::new, |f| f.read(cx).text());
        let rows = rows(&map, &query);
        let trouble = keybinds::trouble();
        let can = !Self::keys_locked() && trouble.is_none();
        let mut card = div()
            .debug_selector(|| "keys-card".into())
            .rounded(px(size::R_LG))
            .bg(c(color::SURFACE))
            .border_1()
            .border_color(c(color::BORDER))
            .shadow(theme::elevation(1))
            .flex()
            .flex_col();
        let line = || {
            div()
                .px_4()
                .py_2()
                .border_b_1()
                .border_color(c(color::SEPARATOR))
        };
        let any_changed = keybinds::here().iter().any(|c| map.changed(c.id));
        card = card.child(
            line()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_3()
                .children((page.filter.clone()).map(|f| div().flex_1().min_w(px(200.0)).child(f)))
                .when(can && any_changed && !page.ask_all, |d| {
                    d.child(self.keys_reset_all_button(cx))
                }),
        );
        if can && page.ask_all {
            card = card.child(self.keys_reset_all_question(line(), cx));
        }
        if let Some(why) = trouble {
            card = card.child(
                line()
                    .debug_selector(|| "keys-trouble".into())
                    .text_color(c(color::WARN))
                    .child(why),
            );
        }
        if stop_needs_key(&map, self.agents_enabled) {
            card = card.child(
                line()
                    .debug_selector(|| "keys-stop-warning".into())
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_color(c(color::WARN))
                    .child(icon("status-error", 14.0, color::WARN).flex_none())
                    .child(div().min_w_0().child(tr!(
                        safety,
                        "No shortcut stops the AI agents. Give “{command}” one, or run it from the search box.",
                        command = keybinds::name(STOP_AGENTS)
                    ))),
            );
        }
        if rows.is_empty() {
            card = card.child(
                line()
                    .debug_selector(|| "keys-none".into())
                    .py_4()
                    .text_color(c(color::TEXT_SECONDARY))
                    .child(tr!("No command matches “{query}”.", query = query.trim())),
            );
        }
        let mut group = "";
        for r in &rows {
            if r.group != group {
                group = r.group;
                card = card.child(
                    line()
                        .bg(c(color::RAISED))
                        .text_size(px(size::UI_SECONDARY))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(c(color::TEXT_SECONDARY))
                        .child(group_title(group)),
                );
            }
            card = card.child(self.keys_row(r, can, cx));
        }
        card.child(
            div()
                .px_4()
                .py_3()
                .text_size(px(size::UI_SECONDARY))
                .text_color(c(color::TEXT_TERTIARY))
                .child(tr!(
                    "The first shortcut of a command is the one menus and tooltips show. Keys that a shell or an editor needs can't be used. Saved in keys.toml beside the other settings."
                )),
        )
        .into_any_element()
    }

    fn keys_reset_all_button(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let b = Self::button_kind(
            "keys-reset-all",
            "refresh",
            tr!(button, ctx = "keyboard shortcuts", "Reset all"),
            ButtonKind::Ghost,
        )
        .debug_selector(|| "keys-reset-all".into())
        .on_click(cx.listener(|ws, _, window, cx| {
            ws.keys_page.ask_all = true;
            ws.keys_page.question = None;
            ws.keys_page.said = None;
            if let Some(f) = &ws.keys_page.all_focus {
                window.focus(f, cx);
            }
            cx.notify();
        }));
        match &self.keys_page.all_focus {
            Some(f) => b.track_focus(f),
            None => b,
        }
    }

    fn keys_reset_all_question(
        &self,
        line: gpui::Div,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let yes = Self::button_kind(
            "keys-reset-all-yes",
            "",
            tr!(button, ctx = "keyboard shortcuts", "Reset all"),
            ButtonKind::Primary,
        )
        .debug_selector(|| "keys-reset-all-yes".into())
        .on_click(cx.listener(|ws, _, window, cx| {
            ws.keys_page.ask_all = false;
            ws.keys_page.row = "";
            ws.keys_change(Edit::ResetAll, cx);
            // The button that asked is gone with the last change: the filter is the nearest place to go on from.
            if let Some(f) = &ws.keys_page.filter {
                window.focus(&f.focus_handle(cx), cx);
            }
        }));
        let yes = match &self.keys_page.all_focus {
            Some(f) => yes.track_focus(f),
            None => yes,
        };
        line.flex()
            .flex_wrap()
            .items_center()
            .gap_3()
            .on_key_down(cx.listener(|ws, ev: &gpui::KeyDownEvent, _, cx| {
                if ev.keystroke.key == "escape" {
                    cx.stop_propagation();
                    ws.keys_page.ask_all = false;
                    cx.notify();
                }
            }))
            .child(
                div()
                    .flex_1()
                    .min_w(px(200.0))
                    .text_color(c(color::TEXT))
                    .child(tr!(
                        "Give every command its usual shortcuts again? Yours are lost."
                    )),
            )
            .child(yes)
            .child(
                Self::button_kind(
                    "keys-reset-all-no",
                    "",
                    tr!(button, ctx = "keyboard shortcuts", "Cancel"),
                    ButtonKind::Secondary,
                )
                .debug_selector(|| "keys-reset-all-no".into())
                .on_click(cx.listener(|ws, _, _, cx| {
                    ws.keys_page.ask_all = false;
                    cx.notify();
                })),
            )
    }

    fn keys_row(&self, r: &Row, can: bool, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let page = &self.keys_page;
        let id = r.id;
        let here = page.row == id;
        let listening = page.listening.as_ref().filter(|_| here);
        let question = page.question.as_ref().filter(|_| here);
        let mut keys = div().flex().flex_wrap().items_center().gap_2();
        for chord in &r.chords {
            keys = keys.child(self.keys_chip(id, &r.name, chord, can, cx));
        }
        if r.chords.is_empty() && listening.is_none() {
            keys = keys.child(
                div()
                    .text_color(c(color::TEXT_TERTIARY))
                    .child(tr!(ctx = "keyboard shortcuts", "None")),
            );
        }
        if let Some(l) = listening {
            keys = keys.child(self.keys_field(l, cx));
        } else if can && question.is_none() {
            let add = Self::button_kind(
                gpui::SharedString::from(format!("keys-add-{id}")),
                "",
                tr!(button, ctx = "keyboard shortcuts", "Add"),
                ButtonKind::Secondary,
            )
            .debug_selector(move || format!("keys-add-{id}"))
            .aria_label(tr!("Add a shortcut to {command}", command = r.name))
            .on_click(cx.listener(move |ws, _, window, cx| ws.keys_listen(id, window, cx)));
            keys = keys.child(match page.focus.as_ref().filter(|_| here) {
                Some(f) => add.track_focus(f),
                None => add,
            });
            if r.changed {
                keys = keys.child(
                    Self::button_kind(
                        gpui::SharedString::from(format!("keys-reset-{id}")),
                        "",
                        tr!(button, ctx = "keyboard shortcuts", "Reset"),
                        ButtonKind::Ghost,
                    )
                    .debug_selector(move || format!("keys-reset-{id}"))
                    .aria_label(tr!("Reset the shortcuts of {command}", command = r.name))
                    .on_click(cx.listener(move |ws, _, window, cx| {
                        ws.keys_page.row = id;
                        ws.keys_change(Edit::Reset(id), cx);
                        ws.keys_focus_row(window, cx);
                    })),
                );
            }
        }
        div()
            .debug_selector(move || format!("keys-row-{id}"))
            .px_4()
            .py_2()
            .flex()
            .flex_col()
            .gap_1()
            .border_b_1()
            .border_color(c(color::SEPARATOR))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_x_4()
                    .gap_y_1()
                    .child(
                        div()
                            .flex_grow(1.0)
                            .flex_basis(px(200.0))
                            .min_w_0()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_x_2()
                            .text_color(c(color::TEXT))
                            .child(div().min_w_0().child(r.name.clone()))
                            .children(place_note(r.place).map(|p| {
                                div()
                                    .text_size(px(size::UI_SECONDARY))
                                    .text_color(c(color::TEXT_TERTIARY))
                                    .child(p)
                            })),
                    )
                    .child(keys),
            )
            .when_some(question, |d, (chord, who)| {
                d.child(self.keys_question(chord, who, cx))
            })
            .when_some(page.said.as_ref().filter(|_| here), |d, (text, bad)| {
                d.child(
                    div()
                        .id("keys-said")
                        .debug_selector(|| "keys-said".into())
                        .role(gpui::Role::Status)
                        .text_size(px(size::UI_SECONDARY))
                        .text_color(c(if *bad {
                            color::WARN
                        } else {
                            color::TEXT_SECONDARY
                        }))
                        .child(text.clone()),
                )
            })
    }

    /// A row's Add button has the focus again after something of the row went away.
    fn keys_focus_row(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(f) = &self.keys_page.focus {
            window.focus(f, cx);
        }
    }

    /// One shortcut: its keycaps and the button that takes it away.
    fn keys_chip(
        &self,
        id: &'static str,
        name: &str,
        chord: &Chord,
        can: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let label = label_of(chord);
        let gone = chord.clone();
        div()
            .h(px(28.0))
            .px_2()
            .flex()
            .flex_none()
            .items_center()
            .gap_1()
            .rounded(px(size::R_MD))
            .border_1()
            .border_color(c(color::BORDER))
            .child(shortcut_caps(label))
            .when(can, |d| {
                let what = tr!("Remove {keys} from {command}", keys = label, command = name);
                d.child(
                    focusable_flat(div().id(gpui::SharedString::from(format!(
                        "keys-remove-{id}-{chord}"
                    ))))
                    .debug_selector(move || format!("keys-remove-{id}"))
                    .role(gpui::Role::Button)
                    .aria_label(what.clone())
                    .size(px(20.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(size::R_SM))
                    .cursor_pointer()
                    .hover(|s| s.bg(c(color::HOVER)))
                    .tooltip(crate::files_panel::tip(what, &[]))
                    .on_click(cx.listener(move |ws, _, window, cx| {
                        ws.keys_page.row = id;
                        let chord = gone.clone();
                        ws.keys_change(Edit::Remove { id, chord }, cx);
                        ws.keys_focus_row(window, cx);
                    }))
                    .child(icon("close", 12.0, color::TEXT_TERTIARY)),
                )
            })
    }

    /// The field that listens.
    fn keys_field(&self, l: &Listening, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let d = div()
            .id("keys-field")
            .debug_selector(|| "keys-field".into())
            .role(gpui::Role::TextInput)
            .aria_label(tr!("Press the new shortcut. Esc cancels."))
            .h(px(28.0))
            .px_3()
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .rounded(px(size::R_MD))
            .bg(c(color::RAISED))
            .shadow(theme::focus_ring_inside())
            .on_mouse_down_out(cx.listener(|ws, _, _, cx| ws.keys_stop(cx)))
            .children((l.pressed.as_ref()).map(|p| shortcut_caps(label_of(p))))
            .child(
                div()
                    .text_color(c(color::TEXT_SECONDARY))
                    .child(tr!("Press the new shortcut. Esc cancels.")),
            );
        match &self.keys_page.focus {
            Some(f) => d.track_focus(f),
            None => d,
        }
    }

    /// "Used by Split right. Take it?"
    fn keys_question(
        &self,
        chord: &Chord,
        who: &[&'static str],
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let take = Self::button_kind(
            "keys-take",
            "",
            tr!(button, ctx = "keyboard shortcuts", "Take it"),
            ButtonKind::Primary,
        )
        .debug_selector(|| "keys-take".into())
        .on_click(cx.listener(|ws, _, window, cx| {
            ws.keys_take(cx);
            ws.keys_focus_row(window, cx);
        }));
        let take = match &self.keys_page.focus {
            Some(f) => take.track_focus(f),
            None => take,
        };
        div()
            .debug_selector(|| "keys-question".into())
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .on_key_down(cx.listener(|ws, ev: &gpui::KeyDownEvent, _, cx| {
                if ev.keystroke.key == "escape" {
                    cx.stop_propagation();
                    ws.keys_page.question = None;
                    cx.notify();
                }
            }))
            .child(shortcut_caps(label_of(chord)))
            .child(
                div()
                    .min_w_0()
                    .text_color(c(color::TEXT))
                    .child(tr!("Used by {commands}. Take it?", commands = names(who))),
            )
            .child(take)
            .child(
                Self::button_kind(
                    "keys-keep",
                    "",
                    tr!(button, ctx = "keyboard shortcuts", "Cancel"),
                    ButtonKind::Secondary,
                )
                .debug_selector(|| "keys-keep".into())
                .on_click(cx.listener(|ws, _, window, cx| {
                    ws.keys_page.question = None;
                    ws.keys_focus_row(window, cx);
                    cx.notify();
                })),
            )
    }
}

fn too_many() -> String {
    trn!(
        n = MAX_CHORDS,
        one = "A command can have {n} shortcut. Remove it first.",
        other = "A command can have {n} shortcuts. Remove one first."
    )
}

#[cfg(test)]
#[path = "keys_page_tests.rs"]
mod tests;
