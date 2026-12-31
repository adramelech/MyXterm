//! Pinned tabs and tab groups in the workspace (APP-126): the commands, the label of a group in the tab bar and in the
//! list at the side, its menu and its name field. What stands where is decided in `myxterm-tab-groups` (pure, tested).
//!
//! A folded group hides its tabs but never what they have to say: its label carries PROD, REC, multi-input, a waiting
//! sign-in and new output of the tabs that aren't drawn. The active tab is always drawn.

use super::strips::WinId;
use super::tab_menu_view::DraggedTab;
use super::*;
use crate::strip_fit::{Face, Measure};
use crate::tab_menu::{Action, GroupFacts};
use myxterm_l10n::{tr, trn};
use myxterm_sessions::workspaces::{SavedTab, SavedWorkspace};
use myxterm_tab_groups::{Colour, GroupId, Item, Onto};

/// The most of a group's name in the tab bar.
const NAME_MAX: f32 = 140.0;
const PAD: f32 = 6.0;
const GAP: f32 = 4.0;
const CHEVRON: f32 = 12.0;

/// The name of a group being typed in its label.
pub(super) struct GroupNaming {
    id: GroupId,
    input: Entity<TextInput>,
    _blur: gpui::Subscription,
}

/// A group dragged by its label.
#[derive(Clone)]
pub(crate) struct DraggedGroup {
    id: GroupId,
    win: WinId,
    /// Where its first tab was: the marker goes on the side it will land.
    pub from: usize,
    name: gpui::SharedString,
}

/// The theme role of a group's colour.
pub(super) fn colour_role(c: Colour) -> u32 {
    match c {
        Colour::Blue => color::ENV_BLUE,
        Colour::Violet => color::ENV_VIOLET,
        Colour::Green => color::ENV_GREEN,
        Colour::Orange => color::ENV_ORANGE,
        Colour::Grey => color::ENV_SLATE,
    }
}

/// Why a group's commands do nothing.
pub(super) fn in_no_group() -> &'static str {
    tr!("This tab is in no group")
}

/// What the tabs a folded group hides have to say.
#[derive(Default, Clone, Copy, PartialEq, Debug)]
struct Hidden {
    /// All its tabs in this window.
    tabs: usize,
    prod: bool,
    recording: bool,
    multi: bool,
    waiting: bool,
    fresh: bool,
}

impl Workspace {
    /// What strip `s` draws: its tabs (places in the strip) and a label before each group.
    pub(super) fn strip_items(&self, s: usize) -> Vec<Item> {
        let start = self.strip_start(s);
        let active = self.active_of(s).checked_sub(start);
        self.groups.items(&self.strip_keys(s), active)
    }

    /// The groups of strip `s` in its order, but `own`.
    pub(super) fn joinable_groups(&self, s: usize, own: Option<GroupId>) -> Vec<GroupId> {
        let mut all = self.groups.among(&self.strip_keys(s));
        all.retain(|id| Some(*id) != own);
        all
    }

    /// Why tab `i` can't be pinned or grouped.
    pub(super) fn groups_blocked(&self, i: usize) -> Option<&'static str> {
        match self.tabs.get(i) {
            None | Some(Tab::Home) => Some(tr!("The Hosts tab stays where it is")),
            Some(_) => None,
        }
    }

    /// The group of the active tab of `window`.
    pub(super) fn active_group(&mut self, window: &Window) -> Option<GroupId> {
        let key = self.tabs.get(self.active_in(window)).map(Tab::key);
        let id = key.and_then(|k| self.groups.group_of(k)).map(|g| g.id);
        if id.is_none() {
            self.info = Some(format!("{}.", in_no_group()));
        }
        id
    }

    /// After a change of pins and groups: every tab in its place, and the workspace remembered.
    fn regrouped(&mut self, i: usize, cx: &mut Context<Self>) {
        self.settle(self.strip_of(i));
        self.tabs_changed(cx);
        cx.notify();
    }

    pub(super) fn toggle_pin(&mut self, i: usize, cx: &mut Context<Self>) {
        if self.groups_blocked(i).is_some() {
            return;
        }
        let key = self.tabs[i].key();
        self.groups.set_pinned(key, !self.groups.is_pinned(key));
        self.regrouped(i, cx);
    }

    /// A new group with tab `i`; its name field opens at once.
    pub(super) fn new_group(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.groups_blocked(i).is_some() {
            return;
        }
        let key = self.tabs[i].key();
        let name = (1..)
            .map(|n| tr!(ctx = "name of a tab group", "Group {n}", n = n))
            .find(|n| self.groups.all().iter().all(|g| g.name != *n))
            .unwrap_or_default();
        let colour = self.groups.next_colour();
        let id = self.groups.create(&name, &name, colour, key);
        self.regrouped(i, cx);
        self.start_group_rename(id, window, cx);
    }

    pub(super) fn join_group(&mut self, i: usize, id: GroupId, cx: &mut Context<Self>) {
        if self.groups_blocked(i).is_none() && self.groups.join(self.tabs[i].key(), id) {
            self.regrouped(i, cx);
        }
    }

    pub(super) fn leave_group(&mut self, i: usize, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(i) else { return };
        // Behind its group, not in the middle of it.
        let key = tab.key();
        let s = self.strip_of(i);
        if let Some(g) = self.groups.group_of(key).map(|g| g.id) {
            let keys = self.strip_keys(s);
            let last = self.groups.members(&keys, g).last().copied();
            if let Some(last) = last {
                let start = self.strip_start(s);
                self.move_in_strip(i, start + last);
            }
            self.groups.leave(key);
            self.regrouped(self.strip_start(s), cx);
        }
    }

    /// Tab `i` goes to another window by itself: it leaves its group, unless it is the only tab in it.
    pub(super) fn leave_group_behind(&mut self, i: usize) {
        let key = self.tabs[i].key();
        let keys = self.strip_keys(self.strip_of(i));
        if let Some(g) = self.groups.group_of(key).map(|g| g.id)
            && self.groups.members(&keys, g).len() > 1
        {
            self.groups.leave(key);
        }
    }

    pub(super) fn drop_tab_on(&mut self, from: usize, onto: Onto, cx: &mut Context<Self>) {
        let s = self.strip_of(from);
        let (keys, fixed, start) = (self.strip_keys(s), self.strip_fixed(s), self.strip_start(s));
        if let Some(order) = self.groups.drop_tab(&keys, fixed, from - start, onto) {
            self.order_tabs(s, &order, cx);
        }
    }

    /// A dragged group dropped on the tab at `onto`, or on the empty end.
    pub(super) fn drop_group(
        &mut self,
        d: &DraggedGroup,
        onto: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        // Inside its own window only.
        let Some(s) = self.strip_ix(d.win) else {
            return;
        };
        let r = self.strip_range(s);
        let onto = match onto {
            Some(i) if r.contains(&i) => Onto::Tab(i - r.start),
            Some(_) => return,
            None => Onto::End,
        };
        self.group_onto(s, d.id, onto, cx);
    }

    fn group_onto(&mut self, s: usize, id: GroupId, onto: Onto, cx: &mut Context<Self>) {
        let order = (self.groups).drop_group(&self.strip_keys(s), self.strip_fixed(s), id, onto);
        if let Some(order) = order {
            self.order_tabs(s, &order, cx);
        }
    }

    pub(super) fn toggle_fold(&mut self, id: GroupId, cx: &mut Context<Self>) {
        if let Some(folded) = self.groups.group(id).map(|g| g.folded) {
            self.groups.set_folded(id, !folded);
            self.tabs_changed(cx);
            cx.notify();
        }
    }

    /// The strip that has the group.
    fn group_strip(&self, id: GroupId) -> Option<usize> {
        (0..self.strips.len()).find(|s| self.groups.among(&self.strip_keys(*s)).contains(&id))
    }

    pub(super) fn group_facts(&self, id: GroupId) -> Option<GroupFacts> {
        let g = self.groups.group(id)?;
        let s = self.group_strip(id)?;
        let (keys, fixed) = (self.strip_keys(s), self.strip_fixed(s));
        let can = |left| self.groups.step_group(&keys, fixed, id, left).is_some();
        Some(GroupFacts {
            folded: g.folded,
            tabs: self.groups.members(&keys, id).len(),
            colour: g.colour,
            can_left: can(true),
            can_right: can(false),
        })
    }

    /// A row of the menu of a group's label.
    pub(super) fn run_group_action(
        &mut self,
        id: GroupId,
        action: Action,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(s) = self.group_strip(id) else {
            return self.give_focus_back(window, cx);
        };
        if action == Action::RenameGroup {
            self.menu_return = None;
            return self.start_group_rename(id, window, cx);
        }
        self.give_focus_back(window, cx);
        match action {
            Action::FoldGroup => self.toggle_fold(id, cx),
            Action::ColourGroup(n) => {
                if let Some(c) = Colour::ALL.get(usize::from(n)) {
                    self.groups.set_colour(id, *c);
                    self.tabs_changed(cx);
                }
            }
            Action::GroupLeft | Action::GroupRight => {
                let left = action == Action::GroupLeft;
                let order =
                    (self.groups).step_group(&self.strip_keys(s), self.strip_fixed(s), id, left);
                if let Some(order) = order {
                    self.order_tabs(s, &order, cx);
                }
            }
            Action::Ungroup => {
                self.groups.dissolve(id);
                self.tabs_changed(cx);
            }
            Action::CloseGroup => {
                let start = self.strip_start(s);
                let tabs = (self.groups.members(&self.strip_keys(s), id).into_iter())
                    .map(|i| start + i)
                    .collect();
                // Through the same guard as every close.
                self.request_close(tabs, window, cx);
            }
            _ => {}
        }
    }

    /// The active tab's menu, at its "Group" section ("Add tab to a group…").
    pub(super) fn open_group_section(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let i = self.active_in(window);
        if self.groups_blocked(i).is_some() {
            return;
        }
        let key = self.tabs[i].key();
        self.open_tab_menu_by_key(key, window, cx);
        self.run_menu_action(Some(key), Action::GroupMore, window, cx);
    }

    /// The menu of a group's label from the keyboard: under its first tab that is drawn, else under the strip.
    pub(super) fn open_group_menu_by_key(
        &mut self,
        id: GroupId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let s = self.strip_in(window);
        let keys = self.strip_keys(s);
        let at = (self.groups.members(&keys, id).into_iter())
            .find_map(|i| self.tab_bounds.borrow().get(&keys[i]).copied())
            .map_or_else(
                || {
                    gpui::point(
                        px(self.sidebar_space(window) + 8.0),
                        px(self.bar_height() + size::TAB_BAR),
                    )
                },
                |b| gpui::point(b.origin.x, b.origin.y + b.size.height + px(2.0)),
            );
        self.open_tab_menu(MenuTarget::Group(id), at, true, window, cx);
    }

    // ------------------------------------------------------------------------------------------------ the name field

    fn start_group_rename(&mut self, id: GroupId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(name) = self.groups.group(id).map(|g| g.name.clone()) else {
            return;
        };
        let input = cx.new(|cx| {
            TextInput::new(tr!("Group name"), &name, cx)
                .bare()
                .first_line_paste()
                .max_len(myxterm_tab_groups::MAX_NAME * 4)
        });
        input.update(cx, |i, cx| i.select_whole(cx));
        let fh = input.focus_handle(cx);
        window.focus(&fh, cx);
        // Leaving the field keeps what was typed, as for a tab's name.
        let blur = cx.on_blur(&fh, window, |ws, window, cx| {
            ws.end_group_rename(true, false, window, cx)
        });
        self.naming_group = Some(GroupNaming {
            id,
            input,
            _blur: blur,
        });
        cx.notify();
    }

    /// `refocus`: Enter and Esc give the keyboard back to the tab.
    pub(super) fn end_group_rename(
        &mut self,
        commit: bool,
        refocus: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(n) = self.naming_group.take() else {
            return;
        };
        if commit {
            self.groups.rename(n.id, &n.input.read(cx).text());
        }
        drop(n);
        if refocus {
            self.refocus_active(window, cx);
        }
        self.tabs_changed(cx);
        cx.notify();
    }

    // ------------------------------------------------------------------------------------------------------ the label

    /// What the tabs of the group that strip `s` doesn't draw have to say.
    fn group_hidden(&self, id: GroupId, s: usize, cx: &App) -> Hidden {
        let start = self.strip_start(s);
        let keys = self.strip_keys(s);
        let active = self.active_of(s).checked_sub(start);
        let members = self.groups.members(&keys, id);
        let mut h = Hidden {
            tabs: members.len(),
            ..Hidden::default()
        };
        for i in members {
            let tab = &self.tabs[start + i];
            let Some(p) = self
                .tab_parts(tab, false, cx)
                .filter(|_| !self.groups.shown(&keys, i, active))
            else {
                continue;
            };
            h.prod |= p.prod != crate::tab_fit::Prod::No;
            h.recording |= p.recording;
            h.multi |= p.multi.is_some();
            h.waiting |= p.waiting;
            h.fresh |= self.new_output.contains(&keys[i]) || self.tab_alert(tab).is_some();
        }
        h
    }

    /// How wide the label is in the tab bar.
    pub(super) fn group_label_w(
        &self,
        id: GroupId,
        s: usize,
        m: &mut impl Measure,
        cx: &App,
    ) -> f32 {
        let Some(g) = self.groups.group(id) else {
            return 0.0;
        };
        if self.naming_group.as_ref().is_some_and(|n| n.id == id) {
            return NAME_FIELD + 2.0 * PAD + GAP + CHEVRON;
        }
        let h = self.group_hidden(id, s, cx);
        let mut w = 2.0 * PAD + CHEVRON + GAP;
        for (on, word) in [
            (h.prod, "PROD"), // l10n: not-ui plates stay English in every language
            (h.recording, crate::strip_fit::words::recording()),
        ] {
            if on {
                w += m.width(word, Face::Semibold, size::TAG) + 14.0 + GAP + 1.0;
            }
        }
        for on in [h.multi, h.waiting, h.fresh] {
            w += if on { 12.0 + GAP } else { 0.0 };
        }
        if g.folded {
            let n = m.width(&h.tabs.to_string(), Face::Mono, size::TAG);
            w += (n + 8.0).max(16.0) + GAP + 1.0;
        }
        w + m
            .width(&g.name, Face::Semibold, size::UI_SECONDARY)
            .min(NAME_MAX)
            + 1.0
    }

    /// The label of a group: a click folds it, its menu has the rest. `list`: a row of the list at the side.
    pub(super) fn group_label(
        &self,
        id: GroupId,
        s: usize,
        list: bool,
        cx: &mut Context<Self>,
    ) -> Option<gpui::Stateful<gpui::Div>> {
        let g = self.groups.group(id)?;
        let role = colour_role(g.colour);
        let h = self.group_hidden(id, s, cx);
        let start = self.strip_start(s);
        let first = start + *self.groups.members(&self.strip_keys(s), id).first()?;
        let win = self.strips.get(s)?.win;
        let naming = (self.naming_group.as_ref())
            .filter(|n| n.id == id)
            .map(|n| n.input.clone());
        let is_naming = naming.is_some();
        let targeted =
            matches!(self.menu.as_ref().map(|m| &m.target), Some(MenuTarget::Group(k)) if *k == id);
        let n = id.raw();
        let mut tip = trn!(
            n = h.tabs,
            one = "{name}: {n} tab",
            other = "{name}: {n} tabs",
            name = g.name
        );
        for (on, line) in [
            (h.waiting, tr!("A folded tab waits for you").to_owned()),
            (h.fresh, new_output_label()),
        ] {
            if on {
                tip = format!("{tip}\n{line}");
            }
        }
        let name: gpui::SharedString = g.name.clone().into();
        let folded = g.folded;
        let dragged = DraggedGroup {
            id,
            win,
            from: first,
            name: name.clone(),
        };
        Some(
            focusable_flat(div().id(("tab-group", n)))
                .debug_selector(move || format!("tab-group-{n}"))
                .role(gpui::Role::Button)
                .aria_label(name.clone())
                .relative()
                .h(px(if list { 28.0 } else { 24.0 }))
                .flex()
                .flex_none()
                .items_center()
                .gap(px(GAP))
                .px(px(PAD))
                .rounded(px(size::R_MD))
                .cursor_pointer()
                .text_size(px(size::UI_SECONDARY))
                .text_color(c(color::TEXT))
                .when(list, |d| d.w_full())
                .when(theme::tints(), |d| d.bg(theme::tint(role)))
                // High contrast has no tints: an outline.
                .when(!theme::tints(), |d| d.border_1().border_color(c(role)))
                .hover(|s| s.bg(c(color::HOVER)))
                .when(targeted, |d| {
                    d.bg(c(color::HOVER)).shadow(theme::focus_ring_inside())
                })
                .when(!is_naming, |d| {
                    d.on_click(cx.listener(move |ws, _, _, cx| ws.toggle_fold(id, cx)))
                        .on_drag(dragged, move |d, _, _, cx| {
                            cx.new(|_| super::tab_menu_view::TabChip(d.name.clone()))
                        })
                        .tooltip(crate::files_panel::tip(tip, &[]))
                })
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |ws, ev: &MouseDownEvent, window, cx| {
                        ws.open_tab_menu(MenuTarget::Group(id), ev.position, false, window, cx);
                        cx.stop_propagation();
                    }),
                )
                .on_action(cx.listener(move |ws, _: &SessionActions, window, cx| {
                    ws.open_group_menu_by_key(id, window, cx);
                }))
                .on_key_down(cx.listener(move |ws, ev: &KeyDownEvent, window, cx| {
                    let k = &ev.keystroke;
                    if k.modifiers.modified() {
                        return;
                    }
                    match k.key.as_str() {
                        "menu" | "contextmenu" | "apps" => {
                            ws.open_group_menu_by_key(id, window, cx)
                        }
                        "f2" => ws.start_group_rename(id, window, cx),
                        _ => return,
                    }
                    cx.stop_propagation();
                }))
                .drag_over::<DraggedTab>(|style, _, _, _| style.bg(c(color::SELECTED)))
                .on_drop(cx.listener(move |ws, d: &DraggedTab, _, cx| {
                    // Only in its own window, as on a tab.
                    if let Some(from) = ws.tab_index(d.key)
                        && Some(ws.strip_of(from)) == ws.group_strip(id)
                    {
                        ws.drop_tab_on(from, Onto::Group(id), cx);
                    }
                }))
                .drag_over::<DraggedGroup>(move |style, d, _, _| {
                    if d.id == id {
                        style
                    } else {
                        drop_edge(style, d.from < first, !list)
                    }
                })
                .on_drop(cx.listener(move |ws, d: &DraggedGroup, _, cx| {
                    if let Some(s) = ws
                        .strip_ix(d.win)
                        .filter(|s| ws.group_strip(id) == Some(*s))
                    {
                        ws.group_onto(s, d.id, Onto::Group(id), cx);
                    }
                }))
                .child(icon(
                    if folded {
                        "chevron-right"
                    } else {
                        "chevron-down"
                    },
                    CHEVRON,
                    color::TEXT_SECONDARY,
                ))
                .child(match naming {
                    Some(input) => div()
                        .w(px(NAME_FIELD))
                        .h(px(22.0))
                        .px_1()
                        .rounded(px(size::R_SM))
                        .border_1()
                        .border_color(c(color::ACCENT))
                        .bg(c(crate::text_input::field_fill(theme::theme())))
                        .on_key_down(cx.listener(|ws, ev: &KeyDownEvent, window, cx| {
                            match ev.keystroke.key.as_str() {
                                "enter" => ws.end_group_rename(true, true, window, cx),
                                "escape" => ws.end_group_rename(false, true, window, cx),
                                _ => return,
                            }
                            cx.stop_propagation();
                        }))
                        .child(input)
                        .into_any_element(),
                    None => div()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .font_weight(FontWeight::SEMIBOLD)
                        .map(|d| {
                            if list {
                                d.flex_1()
                            } else {
                                d.max_w(px(NAME_MAX))
                            }
                        })
                        .child(name)
                        .into_any_element(),
                })
                .when(folded, |d| d.child(count_chip(h.tabs)))
                .when(h.prod, |d| {
                    d.child(
                        plate("PROD".into(), color::PROD, false)
                            .debug_selector(move || format!("tab-group-prod-{n}")),
                    )
                })
                .when(h.recording, |d| {
                    d.child(plate(
                        crate::strip_fit::words::recording().into(),
                        color::WARN,
                        false,
                    ))
                })
                .when(h.multi, |d| {
                    d.child(icon("multi-input", 12.0, color::BROADCAST))
                })
                .when(h.waiting, |d| d.child(icon("key", 12.0, color::WARN)))
                .when(h.fresh, |d| {
                    d.child(
                        div()
                            .debug_selector(move || format!("tab-group-new-{n}"))
                            .size(px(8.0))
                            .mx(px(2.0))
                            .flex_none()
                            .rounded_full()
                            .bg(c(color::ACCENT)),
                    )
                }),
        )
    }

    // ------------------------------------------------------------------------------------------------------ restoring

    /// Gives a tab that comes back from a file its pin, or its group: `groups` has the ones made so far, by their place in
    /// the file.
    pub(super) fn mark_restored(
        &mut self,
        key: u64,
        t: &SavedTab,
        w: &SavedWorkspace,
        groups: &mut std::collections::HashMap<usize, GroupId>,
    ) {
        if t.pinned {
            return self.groups.set_pinned(key, true);
        }
        let Some((at, g)) = t.group.and_then(|at| Some((at, w.groups.get(at)?))) else {
            return;
        };
        match groups.get(&at) {
            Some(id) if self.groups.join(key, *id) => {}
            _ => {
                let fallback = tr!(ctx = "name of a tab group", "Group {n}", n = at + 1);
                let id = (self.groups).create(&g.name, &fallback, Colour::from_id(&g.colour), key);
                self.groups.set_folded(id, g.folded);
                groups.insert(at, id);
            }
        }
    }
}

/// The name field's width.
const NAME_FIELD: f32 = 140.0;

#[cfg(test)]
#[path = "tab_groups_tests.rs"]
mod tests;
