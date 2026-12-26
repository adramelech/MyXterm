//! "Your own highlighting" (HL-001): words and patterns the user wants coloured in terminal output, on top of the
//! built-in ones and before them. The rules are kept in the settings; matching is `myxterm_highlight`.

use super::notices::{Closed, sheet_frame};
use super::*;
use crate::app_settings::HighlightRule;
use gpui::{HighlightStyle, Role as Aria, StyledText};
use myxterm_highlight::{Highlighter, MAX_OWN, Role, Rule, Span};

/// What a screen reader says for the pencil and the cross of a list.
pub(super) fn edit_label(text: &str) -> String {
    tr!("Edit “{text}”", text = text)
}

pub(super) fn remove_label(text: &str) -> String {
    tr!("Remove “{text}”", text = text)
}

fn colour_name(role: Role) -> &'static str {
    match role {
        Role::Error => tr!(ctx = "highlight colour", "Red"),
        Role::Warning => tr!(ctx = "highlight colour", "Yellow"),
        Role::Success => tr!(ctx = "highlight colour", "Green"),
        Role::Address => tr!(ctx = "highlight colour", "Cyan"),
        Role::Interface => tr!(ctx = "highlight colour", "Magenta"),
        Role::Url => tr!(ctx = "highlight colour", "Blue"),
        Role::Muted => tr!(ctx = "highlight colour", "Grey"),
    }
}

fn colour_id(role: Role) -> &'static str {
    match role {
        Role::Error => "own-red",
        Role::Warning => "own-yellow",
        Role::Success => "own-green",
        Role::Address => "own-cyan",
        Role::Interface => "own-magenta",
        Role::Url => "own-blue",
        Role::Muted => "own-grey",
    }
}

/// The rules of the settings that work. One that doesn't stays in the file and does nothing.
pub(super) fn compiled(rules: &[HighlightRule]) -> Vec<Rule> {
    (rules.iter())
        .filter_map(|r| Rule::own(Role::parse(&r.colour)?, &r.text, r.pattern).ok())
        .take(MAX_OWN)
        .collect()
}

/// The rules work from now on, in the picture and as words to tell the user about.
pub(super) fn apply(rules: &[HighlightRule]) {
    crate::terminal_view::set_own_rules(compiled(rules));
    let words = (rules.iter().filter(|r| r.tell)).flat_map(|r| {
        let rule = compiled(std::slice::from_ref(r)).pop()?;
        let text = r.text.as_str().into();
        Some(myxterm_output_watch::Word { text, rule })
    });
    crate::terminal_view::watch_words::set(words.collect());
}

pub(super) struct RulesSheet {
    ws: gpui::WeakEntity<Workspace>,
    rules: Vec<HighlightRule>,
    /// Highlighting is off as a whole.
    off: bool,
    input: Entity<TextInput>,
    sample: Entity<TextInput>,
    colour: Role,
    pattern: bool,
    tell: bool,
    /// The rule in the fields; "Add" replaces it.
    editing: Option<usize>,
    problem: Option<String>,
    focus: FocusHandle,
    _subs: [gpui::Subscription; 2],
}

impl gpui::EventEmitter<Closed> for RulesSheet {}

impl RulesSheet {
    fn new(ws: &Workspace, me: gpui::WeakEntity<Workspace>, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| {
            let label = tr!("Word or phrase, e.g. BGP or customer-7");
            TextInput::new(label, "", cx).max_len(200)
        });
        let sample = cx.new(|cx| {
            let label = tr!("Paste a line of output here to try the rules");
            TextInput::new(label, "", cx).mono()
        });
        let changed =
            |v: &mut Self, _, _: &crate::text_input::InputEvent, cx: &mut Context<Self>| {
                v.problem = None;
                cx.notify();
            };
        RulesSheet {
            ws: me,
            rules: ws.highlight_rules.clone(),
            off: !ws.highlight,
            _subs: [
                cx.subscribe(&input, changed),
                cx.subscribe(&sample, changed),
            ],
            input,
            sample,
            colour: Role::Warning,
            pattern: false,
            tell: false,
            editing: None,
            problem: None,
            focus: cx.focus_handle(),
        }
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let rules = self.rules.clone();
        // Later: the window's entity may be the one that is running this.
        let ws = self.ws.clone();
        cx.defer(move |cx| {
            let _ = ws.update(cx, |ws, cx| {
                apply(&rules);
                ws.highlight_rules = rules;
                ws.save_settings();
                cx.refresh_windows();
            });
        });
        cx.notify();
    }

    fn add(&mut self, cx: &mut Context<Self>) {
        let text = self.input.read(cx).text();
        // A pattern may begin or end with a space on purpose.
        let text = if self.pattern { &text } else { text.trim() }.to_owned();
        if text.is_empty() {
            return;
        }
        let rule = HighlightRule {
            text,
            colour: self.colour.name().into(),
            pattern: self.pattern,
            tell: self.tell,
        };
        let same =
            (self.rules.iter()).position(|r| r.text == rule.text && r.pattern == rule.pattern);
        self.problem = if let Err(why) = Rule::own(self.colour, &rule.text, rule.pattern) {
            // The last line says what is wrong; the ones before draw the pattern again.
            let why = why.lines().last().unwrap_or_default().trim().to_owned();
            Some(tr!("This pattern doesn't work: {why}", why = why))
        } else if self.editing.or(same).is_none() && self.rules.len() >= MAX_OWN {
            Some(tr!(
                "There are {n} rules, the most there can be.",
                n = MAX_OWN
            ))
        } else {
            None
        };
        if self.problem.is_some() {
            return cx.notify();
        }
        match self.editing.take().or(same) {
            Some(i) if i < self.rules.len() => {
                self.rules[i] = rule;
            }
            _ => self.rules.push(rule),
        }
        self.input.update(cx, |i, cx| i.set_text("", cx));
        self.save(cx);
    }

    fn edit(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(r) = self.rules.get(i).cloned() else {
            return;
        };
        self.colour = Role::parse(&r.colour).unwrap_or(Role::Warning);
        (self.pattern, self.tell) = (r.pattern, r.tell);
        (self.editing, self.problem) = (Some(i), None);
        self.input.update(cx, |f, cx| f.set_text(&r.text, cx));
        window.focus(&self.input.focus_handle(cx), cx);
        cx.notify();
    }

    fn remove(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.rules.remove(i);
        // The button that had the keyboard is gone.
        window.focus(&self.input.focus_handle(cx), cx);
        if self.editing.take().is_some() {
            self.input.update(cx, |f, cx| f.set_text("", cx));
        }
        self.save(cx);
    }

    fn row(
        &self,
        i: usize,
        r: &HighlightRule,
        colours: &Colours,
        cx: &Context<Self>,
    ) -> gpui::AnyElement {
        let role = Role::parse(&r.colour);
        let works = role.is_some_and(|role| Rule::own(role, &r.text, r.pattern).is_ok());
        let name = role.map_or("?", colour_name);
        let tells = tr!("tells you");
        let edit = edit_label(&r.text);
        let remove = remove_label(&r.text);
        div()
            .id(("own-rule", i))
            .debug_selector(move || format!("own-rule-{i}"))
            .role(Aria::ListItem)
            .aria_label(if r.tell {
                format!("{}, {name}, {}", r.text, tells)
            } else {
                format!("{}, {name}", r.text)
            })
            .flex_none()
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .py_1()
            .rounded(px(size::R_MD))
            .when(self.editing == Some(i), |d| d.bg(c(color::SELECTED)))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .px_2()
                    .rounded(px(size::R_SM))
                    .bg(c(colours.bg))
                    .font_family(theme::MONO_FONT)
                    .text_color(c(role
                        .and_then(|r| colours.roles.get(r))
                        .unwrap_or(colours.fg)))
                    .child(r.text.clone()),
            )
            .child(
                div()
                    .flex_none()
                    .text_size(px(size::UI_SECONDARY))
                    .text_color(c(color::TEXT_TERTIARY))
                    .child(match (works, r.pattern) {
                        (false, _) => tr!("doesn't work"),
                        (true, true) => tr!("pattern"),
                        (true, false) => "",
                    }),
            )
            .children((works && r.tell).then(|| {
                div()
                    .flex_none()
                    .text_size(px(size::UI_SECONDARY))
                    .text_color(c(color::TEXT_TERTIARY))
                    .child(tells)
            }))
            .child(div().flex_1())
            .children(
                [
                    ("own-rule-edit", "pencil", edit),
                    ("own-rule-remove", "close", remove),
                ]
                .map(|(id, glyph, label)| {
                    focusable_flat(div().id((id, i)))
                        .debug_selector(move || format!("{id}-{i}"))
                        .role(Aria::Button)
                        .aria_label(label)
                        .flex_none()
                        .p_1()
                        .rounded(px(size::R_SM))
                        .cursor_pointer()
                        .hover(|s| s.bg(c(color::HOVER)))
                        .child(icon(glyph, 14.0, color::TEXT_SECONDARY))
                        .on_click(cx.listener(move |v, _, window, cx| {
                            if id == "own-rule-edit" {
                                v.edit(i, window, cx);
                            } else {
                                v.remove(i, window, cx);
                            }
                        }))
                }),
            )
            .into_any_element()
    }

    /// The sample line as a terminal would show it, with the rule in the fields as if it were added.
    fn preview(&self, colours: &Colours, cx: &App) -> Option<gpui::AnyElement> {
        let line = self.sample.read(cx).text();
        if line.is_empty() {
            return None;
        }
        let mut own = compiled(&self.rules);
        let text = self.input.read(cx).text();
        own.extend(Rule::own(self.colour, text.trim(), self.pattern).ok());
        let mut spans: Vec<Span> = Vec::new();
        Highlighter::with_own(
            own,
            crate::terminal_view::built_in_sets(),
            Default::default(),
        )
        .spans(&line, &mut spans);
        let marks: Vec<_> = (spans.iter())
            .filter_map(|s| {
                let style = HighlightStyle {
                    color: Some(c(colours.roles.get(s.role)?)),
                    ..Default::default()
                };
                Some((s.start..s.end, style))
            })
            .collect();
        Some(
            div()
                .debug_selector(|| "own-rules-preview".into())
                .flex_none()
                .p_2()
                .rounded(px(size::R_MD))
                .bg(c(colours.bg))
                .font_family(theme::MONO_FONT)
                .text_size(px(size::UI_SECONDARY))
                .text_color(c(colours.fg))
                .child(StyledText::new(line).with_highlights(marks))
                .into_any_element(),
        )
    }
}

/// The terminal's colours, for the samples.
struct Colours {
    fg: u32,
    bg: u32,
    roles: myxterm_highlight::RoleColours,
}

impl Render for RulesSheet {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = crate::theme::terminal_palette();
        let colours = Colours {
            fg: p.foreground,
            bg: p.background,
            roles: myxterm_highlight::RoleColours::resolve(&p.ansi, p.foreground, p.background),
        };
        let rows: Vec<_> = (self.rules.iter().enumerate())
            .map(|(i, r)| self.row(i, r, &colours, cx))
            .collect();
        let preview = self.preview(&colours, cx);
        let swatches: Vec<_> = (Role::ALL.into_iter())
            .map(|role| {
                let on = role == self.colour;
                Workspace::button(
                    colour_id(role),
                    if on { "check" } else { "" },
                    colour_name(role),
                    false,
                )
                .aria_selected(on)
                .when_some(colours.roles.get(role).filter(|_| !on), |d, col| {
                    d.child(div().size(px(8.0)).flex_none().rounded_full().bg(c(col)))
                })
                .on_click(cx.listener(move |v, _, _, cx| {
                    v.colour = role;
                    cx.notify();
                }))
            })
            .collect();
        sheet_frame("own-rules", tr!("Your own highlighting"), &self.focus, 640.0)
            .on_key_down(cx.listener(|v, ev: &KeyDownEvent, window, cx| {
                match ev.keystroke.key.as_str() {
                    "escape" => cx.emit(Closed),
                    "enter" if v.input.focus_handle(cx).is_focused(window) => v.add(cx),
                    _ => return,
                }
                cx.stop_propagation();
            }))
            .child(
                div()
                    .text_color(c(color::TEXT_SECONDARY))
                    .child(tr!("These words get a colour in every terminal, whatever their capital letters. They win over the built-in ones. Copied text and logs stay as they are.")),
            )
            .children(self.off.then(|| {
                div()
                    .text_color(c(color::TEXT))
                    .child(tr!("“Highlight output” is off in Settings > Terminal, so nothing is coloured now."))
            }))
            .child(div().flex_none().child(self.input.clone()))
            .child(div().flex().flex_none().flex_wrap().gap_1().children(swatches))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(
                        Workspace::button(
                            "own-rule-pattern",
                            if self.pattern { "check" } else { "" },
                            tr!("Pattern (regular expression)"),
                            false,
                        )
                        .aria_selected(self.pattern)
                        .on_click(cx.listener(|v, _, _, cx| {
                            v.pattern = !v.pattern;
                            v.problem = None;
                            cx.notify();
                        })),
                    )
                    .child(
                        Workspace::button(
                            "own-rule-tell",
                            if self.tell { "check" } else { "" },
                            tr!("Tell me when it appears"),
                            false,
                        )
                        .debug_selector(|| "own-rule-tell".into())
                        .aria_selected(self.tell)
                        .on_click(cx.listener(|v, _, _, cx| {
                            v.tell = !v.tell;
                            cx.notify();
                        })),
                    )
                    .child(div().flex_1())
                    .child(
                        Workspace::button(
                            "own-rule-add",
                            "",
                            if self.editing.is_some() {
                                tr!(button, ctx = "highlight rule", "Change")
                            } else {
                                tr!(button, ctx = "highlight rule", "Add")
                            },
                            true,
                        )
                        .debug_selector(|| "own-rule-add".into())
                        .on_click(cx.listener(|v, _, _, cx| v.add(cx))),
                    ),
            )
            .children(self.tell.then(|| {
                div()
                    .flex_none()
                    .text_size(px(size::UI_SECONDARY))
                    .text_color(c(color::TEXT_SECONDARY))
                    .child(tr!("When a line with it arrives in a tab you aren't looking at, the tab gets a sign. With system notifications on, you also get one while MyXterm is in the background."))
            }))
            .children(self.problem.clone().map(|p| {
                div()
                    .debug_selector(|| "own-rule-problem".into())
                    .text_color(c(color::ERROR))
                    .child(p)
            }))
            .children((!rows.is_empty()).then(|| {
                crate::page_scroll::block("own-rules-list-bar", div().w_full().min_h_0().flex().flex_col(), div()
                    .id("own-rules-list")
                    .role(Aria::List)
                    .min_h_0()
                    .max_h(px(220.0))
                    .overflow_y_scroll()
.pr(px(crate::page_scroll::ROOM))
                    .flex()
                    .flex_col()
                    .children(rows))
            }))
            .child(div().flex_none().child(self.sample.clone()))
            .children(preview)
            .footer(
                div().flex().flex_none().child(div().flex_1()).child(
                    Workspace::button(
                        "own-rules-close",
                        "",
                        tr!(button, ctx = "highlight rule", "Close"),
                        false,
                    )
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(Closed))),
                ),
            )
            .finish()
    }
}

impl Workspace {
    pub(super) fn open_own_rules(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let me = cx.weak_entity();
        let sheet = cx.new(|cx| RulesSheet::new(self, me, cx));
        let focus = sheet.read(cx).input.focus_handle(cx);
        self.open_sheet(sheet, &focus, window, cx);
    }
}

#[cfg(all(test, target_os = "macos"))]
impl Workspace {
    pub(super) fn open_own_rules_for_picture(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let me = cx.weak_entity();
        let sheet = cx.new(|cx| RulesSheet::new(self, me, cx));
        sheet.update(cx, |v, cx| {
            let line = "BGP neighbor 192.0.2.1 is now down, Customer-7 flapping, retry in 5 s";
            v.sample.update(cx, |i, cx| i.set_text(line, cx));
            v.tell = true;
        });
        let focus = sheet.read(cx).input.focus_handle(cx);
        self.open_sheet(sheet, &focus, w, cx);
    }
}

#[cfg(test)]
#[path = "own_rules_tests.rs"]
mod tests;
