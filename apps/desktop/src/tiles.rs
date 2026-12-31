//! Tiles (TERM-120): several terminal tabs side by side in one, as a grid, and back to the tabs they were. A tile is the
//! pane it was before: nothing disconnects, each keeps the strip that says where it leads, and none of them gets what is
//! typed into another one before the user includes it in multi-input (`pane_move::join_tab_at`).

use super::*;
use myxterm_tab_groups::{Colour, GroupId};

/// What a tab was before it became tiles.
pub(super) struct Home {
    /// Its key then; the tab that took the others in still has it.
    key: u64,
    /// The tab before it in the strip, and on which side of the tiles it was.
    after: Option<u64>,
    before: bool,
    opened: u64,
    panes: Vec<gpui::EntityId>,
    focused: Option<gpui::EntityId>,
    layout: Layout,
    narrow_warned: bool,
    name: Option<String>,
    pinned: bool,
    group: Option<(GroupId, String, Colour)>,
}

fn too_few() -> &'static str {
    tr!("Tiles need at least two connected terminal tabs in this window.")
}

/// Which tabs become tiles: at most `n`, with no more than `max` panes together. `tabs` are the ones that can, as
/// (place, panes); the one at `first` is always among them, then those after it, then those before it. In the strip's
/// order.
fn pick(tabs: &[(usize, usize)], first: usize, n: usize, max: usize) -> Vec<usize> {
    let Some(at) = tabs.iter().position(|(i, _)| *i == first) else {
        return Vec::new();
    };
    let (mut room, mut out) = (max, Vec::new());
    for (i, panes) in tabs[at..].iter().chain(tabs[..at].iter().rev()) {
        if out.len() < n && *panes <= room {
            room -= panes;
            out.push(*i);
        }
    }
    out.sort_unstable();
    out
}

impl Workspace {
    fn home_of(&self, i: usize, before: bool) -> Option<Home> {
        let Some(Tab::Terminal(t)) = self.tabs.get(i) else {
            return None;
        };
        let start = self.strip_start(self.strip_of(i));
        let group = self.groups.group_of(t.uid);
        Some(Home {
            key: t.uid,
            after: (i > start).then(|| self.tabs[i - 1].key()),
            before,
            opened: t.opened,
            panes: t.panes.iter().map(|p| p.view.entity_id()).collect(),
            focused: t.panes.get(t.focused).map(|p| p.view.entity_id()),
            layout: t.layout,
            narrow_warned: t.narrow_warned,
            name: self.tab_names.get(&t.uid).cloned(),
            pinned: self.groups.is_pinned(t.uid),
            group: group.map(|g| (g.id, g.name.clone(), g.colour)),
        })
    }

    /// Shows the active tab and others of its window, `n` at most, as tiles of one tab.
    pub(super) fn show_tiles(&mut self, n: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(why) = self.move_blocked() {
            self.banner = Some(why.to_owned());
            return cx.notify();
        }
        let active = self.active_in(window);
        let can: Vec<(usize, usize)> = (self.strip_range(self.strip_of(active)))
            .filter_map(|i| match self.tabs.get(i)? {
                // One that waits in a bulk connect keeps its place there.
                Tab::Terminal(t)
                    if !self.is_tmux(i, cx)
                        && !self.wsp.queue.holds(t.uid)
                        && (i == active || t.tiles.is_empty()) =>
                {
                    Some((i, t.panes.len()))
                }
                _ => None,
            })
            .collect();
        let first = (can.iter().find(|(i, _)| *i == active).or(can.first())).map(|(i, _)| *i);
        let chosen = first.map_or(Vec::new(), |f| pick(&can, f, n, MAX_PANES));
        let (Some(first), true) = (first, chosen.len() > 1) else {
            self.banner = Some(too_few().to_owned());
            return cx.notify();
        };
        let homes: Vec<Home> = (chosen.iter())
            .filter_map(|i| self.home_of(*i, *i < first))
            .collect();
        let Some(Tab::Terminal(t)) = self.tabs.get_mut(first) else {
            return;
        };
        let (key, was_tiles) = (t.uid, !t.tiles.is_empty());
        let focused = t.panes[t.focused.min(t.panes.len() - 1)].view.entity_id();
        let own_panes = t.panes.len();
        // The tab's own name is that of one tile now.
        if !was_tiles {
            self.tab_names.remove(&key);
        }
        let mut at = 0;
        for h in &homes {
            if h.key == key {
                at += own_panes;
                continue;
            }
            let place = pane_move::JoinPlace {
                at,
                layout: Layout::Grid,
            };
            self.join_tab_at(h.key, key, Some(place), window, cx);
            at += h.panes.len();
        }
        let left = if n >= MAX_PANES {
            can.len() - chosen.len()
        } else {
            0
        };
        let Some(ti) = self.tab_index(key) else {
            return;
        };
        let Some(Tab::Terminal(t)) = self.tabs.get_mut(ti) else {
            return;
        };
        t.layout = Layout::Grid;
        t.fit_splits();
        t.splits.reset();
        t.focused = (t.panes.iter())
            .position(|p| p.view.entity_id() == focused)
            .unwrap_or(0);
        // That tiles are narrow is what the user asked for.
        t.narrow_warned = true;
        (t.tiles).extend(homes.into_iter().filter(|h| !(was_tiles && h.key == key)));
        if left > 0 {
            self.info = Some(trn!(
                n = left,
                one = "{n} tab stays as it is: a tab holds at most {max} panes.",
                other = "{n} tabs stay as they are: a tab holds at most {max} panes.",
                max = MAX_PANES
            ));
        } else if self.info.is_none() {
            self.info = Some(
                tr!("Nothing was disconnected. “Tiles: back to tabs” in the command box makes them tabs again.")
                    .to_owned(),
            );
        }
        self.sync_member_flags(ti, cx);
        self.activate(ti, window, cx);
        self.tabs_changed(cx);
        cx.notify();
    }

    /// Makes tabs of the active tab's tiles again: where they were, with their names, groups and arrangement. What was
    /// split or joined meanwhile stays in the tab.
    pub(super) fn tiles_apart(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(why) = self.move_blocked() {
            self.banner = Some(why.to_owned());
            return cx.notify();
        }
        let ti = self.active_in(window);
        let (key, focused, mut homes) = match self.tabs.get_mut(ti) {
            Some(Tab::Terminal(t)) if !t.tiles.is_empty() => {
                let focused = t.panes[t.focused.min(t.panes.len() - 1)].view.entity_id();
                (t.uid, focused, std::mem::take(&mut t.tiles))
            }
            _ => {
                self.banner = Some(tr!("This tab has no tiles.").to_owned());
                return cx.notify();
            }
        };
        let here: Vec<gpui::EntityId> = match self.tabs.get(ti) {
            Some(Tab::Terminal(t)) => t.panes.iter().map(|p| p.view.entity_id()).collect(),
            _ => return,
        };
        for h in &mut homes {
            h.panes.retain(|id| here.contains(id));
        }
        homes.retain(|h| !h.panes.is_empty());
        // The tab keeps at least one: its own, or what came later, or else the last one.
        let others = |h: &&Home| h.key != key;
        let leaving: usize = homes.iter().filter(others).map(|h| h.panes.len()).sum();
        let stays = if leaving == here.len() {
            homes.last().map_or(key, |h| h.key)
        } else {
            key
        };
        let mut now: std::collections::HashMap<u64, u64> = Default::default();
        let mut groups: std::collections::HashMap<GroupId, GroupId> = Default::default();
        let staying = homes.iter().position(|h| h.key == stays);
        for (i, h) in homes.iter().enumerate().filter(|(_, h)| h.key != stays) {
            // Beside the tab they leave, if the one they were behind is gone.
            let before = if stays == key {
                h.before
            } else {
                Some(i) < staying
            };
            let after = h.after.filter(|k| stays == key || *k != key);
            let after = after.map(|k| now.get(&k).copied().unwrap_or(k));
            let first = h.after.is_none();
            if let Some(new) = self.tile_to_tab(h, key, (first, after, before), cx) {
                now.insert(h.key, new);
                self.mark_as(new, h, &mut groups);
            }
        }
        if let Some(h) = homes.iter().find(|h| h.key == stays) {
            if let Some(Tab::Terminal(t)) = self.tab_by_uid(key).and_then(|i| self.tabs.get_mut(i))
            {
                t.layout = h.layout;
                t.narrow_warned = h.narrow_warned;
                t.fit_splits();
                t.splits.reset();
            }
            if let Some(name) = &h.name {
                (self.tab_names).entry(key).or_insert_with(|| name.clone());
            }
            if h.key != key {
                self.mark_as(key, h, &mut groups);
            }
        }
        let Some((ti, _)) = self.pane_at(focused) else {
            return;
        };
        self.activate(ti, window, cx);
        self.queue_event(window, cx);
        self.tabs_changed(cx);
        cx.notify();
    }

    /// Takes the panes of `h` out of the tiles `key` into a tab of their own: the first of the strip, or behind that tab,
    /// or before the tiles or behind them. Its key.
    fn tile_to_tab(
        &mut self,
        h: &Home,
        key: u64,
        (first, after, before): (bool, Option<u64>, bool),
        cx: &mut Context<Self>,
    ) -> Option<u64> {
        let mut panes = Vec::with_capacity(h.panes.len());
        for id in &h.panes {
            let (ti, pi) = self.pane_at(*id)?;
            let Some(mut pane) = self.remove_pane(ti, pi, cx) else {
                break;
            };
            // It receives nothing in a tab whose multi-input is off.
            pane.member = Member::IDLE;
            panes.push(pane);
        }
        if panes.is_empty() {
            return None;
        }
        let focused = (panes.iter())
            .position(|p| Some(p.view.entity_id()) == h.focused)
            .unwrap_or(0);
        let mut tab = TermTab::new(next_tab_uid(cx), panes, focused, h.layout);
        (tab.opened, tab.narrow_warned) = (h.opened, h.narrow_warned);
        let new = tab.uid;
        let tiles = self.tab_index(key)?;
        let s = self.strip_of(tiles);
        let range = self.strip_range(s);
        let after = (after.and_then(|k| self.tab_index(k))).filter(|i| range.contains(i));
        let at = match after {
            _ if first => range.start,
            Some(i) => i + 1,
            None if before => tiles,
            None => tiles + 1,
        };
        let at = self.insert_tab(s, at, Tab::Terminal(tab));
        if let Some(name) = &h.name {
            self.tab_names.insert(new, name.clone());
        }
        self.sync_member_flags(at, cx);
        Some(new)
    }

    /// Pins tab `key` or puts it into its group as `h` was, and in no other.
    fn mark_as(
        &mut self,
        key: u64,
        h: &Home,
        groups: &mut std::collections::HashMap<GroupId, GroupId>,
    ) {
        self.groups.forget(key);
        if h.pinned {
            self.groups.set_pinned(key, true);
        }
        if let Some((id, name, colour)) = &h.group {
            let id = groups.get(id).copied().unwrap_or(*id);
            if !self.groups.join(key, id) {
                // It went with its last tab.
                let made = self.groups.create(name, name, *colour, key);
                groups.insert(id, made);
            }
        }
        if let Some(i) = self.tab_index(key) {
            self.settle(self.strip_of(i));
        }
    }
}

#[cfg(test)]
#[path = "tiles_tests.rs"]
mod tests;
