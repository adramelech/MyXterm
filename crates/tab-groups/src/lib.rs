//! Pinned tabs and named tab groups (APP-126), without any user interface: which tabs are pinned, which stand together
//! in a group, where a tab may go, and what a folded group hides.
//!
//! A tab is known by its key only. The tabs of one window are a row of keys: first the ones that never move (`fixed`:
//! the Hosts tab), then the pinned tabs, then all others, where the tabs of one group stand next to each other. Every
//! change gives back the new order of the row, so the caller keeps one list of tabs and this crate none.
#![forbid(unsafe_code)]

use std::collections::HashMap;

/// No tab's key: holds the place of one that is being replaced ([`Groups::rekey`]).
pub const IN_BETWEEN: u64 = u64::MAX;
/// The longest group name, in characters.
pub const MAX_NAME: usize = 40;

/// A group, as long as the program runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct GroupId(u64);

impl GroupId {
    /// For element ids and tests.
    pub const fn raw(self) -> u64 {
        self.0
    }
}

/// A group's colour. No red, amber or pink: those say PROD, staging and multi-input everywhere else.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub enum Colour {
    #[default]
    Blue,
    Violet,
    Green,
    Orange,
    Grey,
}

impl Colour {
    pub const ALL: [Colour; 5] = [
        Colour::Blue,
        Colour::Violet,
        Colour::Green,
        Colour::Orange,
        Colour::Grey,
    ];

    /// The id written to files.
    pub const fn id(self) -> &'static str {
        match self {
            Colour::Blue => "blue",
            Colour::Violet => "violet",
            Colour::Green => "green",
            Colour::Orange => "orange",
            Colour::Grey => "grey",
        }
    }

    /// The colour with this id; an unknown one (a newer version's, a hand edit) is the first.
    pub fn from_id(id: &str) -> Colour {
        (Self::ALL.into_iter())
            .find(|c| c.id() == id)
            .unwrap_or_default()
    }
}

/// A named group of tabs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    pub id: GroupId,
    pub name: String,
    pub colour: Colour,
    /// Only its label shows (and the window's active tab, if that is one of its tabs).
    pub folded: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mark {
    Pinned,
    In(GroupId),
}

/// Where a dragged tab or group is dropped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Onto {
    /// On the tab at this place.
    Tab(usize),
    /// On a group's label.
    Group(GroupId),
    /// On the empty end of the row.
    End,
}

/// What the row shows, in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Item {
    /// A group's label, before its first tab.
    Label(GroupId),
    /// The tab at this place.
    Tab(usize),
}

/// A run of tabs that moves as one.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Block {
    group: Option<GroupId>,
    at: std::ops::Range<usize>,
}

/// The pinned tabs and the groups of all windows.
#[derive(Debug, Default)]
pub struct Groups {
    list: Vec<Group>,
    marks: HashMap<u64, Mark>,
    next: u64,
}

/// A name as it is kept: one line, no control characters, at most [`MAX_NAME`] characters.
pub fn clean_name(name: &str) -> String {
    let s: String = name
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .filter(|c| !hidden(*c))
        .collect();
    let cut: String = s.trim().chars().take(MAX_NAME).collect();
    cut.trim_end().to_owned()
}

/// Characters that change the direction of the text around them, or can't be seen.
fn hidden(c: char) -> bool {
    matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}')
}

impl Groups {
    pub fn is_pinned(&self, key: u64) -> bool {
        self.marks.get(&key) == Some(&Mark::Pinned)
    }

    /// The group the tab is in.
    pub fn group_of(&self, key: u64) -> Option<&Group> {
        match self.marks.get(&key)? {
            Mark::In(id) => self.group(*id),
            Mark::Pinned => None,
        }
    }

    pub fn group(&self, id: GroupId) -> Option<&Group> {
        self.list.iter().find(|g| g.id == id)
    }

    /// Every group, oldest first.
    pub fn all(&self) -> &[Group] {
        &self.list
    }

    /// The groups with a tab among `keys`, in that order.
    pub fn among(&self, keys: &[u64]) -> Vec<GroupId> {
        let mut out = Vec::new();
        for g in keys.iter().filter_map(|k| self.group_of(*k)) {
            if !out.contains(&g.id) {
                out.push(g.id);
            }
        }
        out
    }

    /// The places in `keys` of the tabs of a group.
    pub fn members(&self, keys: &[u64], id: GroupId) -> Vec<usize> {
        (keys.iter().enumerate())
            .filter(|(_, k)| self.marks.get(k) == Some(&Mark::In(id)))
            .map(|(i, _)| i)
            .collect()
    }

    /// Pins the tab (it leaves its group) or lets it go.
    pub fn set_pinned(&mut self, key: u64, on: bool) {
        if on {
            self.marks.insert(key, Mark::Pinned);
        } else if self.is_pinned(key) {
            self.marks.remove(&key);
        }
        self.tidy();
    }

    /// A new group with this tab in it (it is no longer pinned or in another group). An empty `name` gets `fallback`.
    pub fn create(&mut self, name: &str, fallback: &str, colour: Colour, key: u64) -> GroupId {
        self.next += 1;
        let id = GroupId(self.next);
        let name = Some(clean_name(name))
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| clean_name(fallback));
        self.list.push(Group {
            id,
            name,
            colour,
            folded: false,
        });
        self.marks.insert(key, Mark::In(id));
        self.tidy();
        id
    }

    /// The colour the fewest groups have, the first of them.
    pub fn next_colour(&self) -> Colour {
        (Colour::ALL.into_iter())
            .min_by_key(|c| self.list.iter().filter(|g| g.colour == *c).count())
            .unwrap_or_default()
    }

    /// Puts the tab into a group. `false`: there is no such group.
    pub fn join(&mut self, key: u64, id: GroupId) -> bool {
        if self.group(id).is_none() {
            return false;
        }
        self.marks.insert(key, Mark::In(id));
        self.tidy();
        true
    }

    /// Takes the tab out of its group. A pinned tab stays pinned.
    pub fn leave(&mut self, key: u64) {
        if matches!(self.marks.get(&key), Some(Mark::In(_))) {
            self.marks.remove(&key);
            self.tidy();
        }
    }

    /// The tab is gone. A group without tabs goes with its last one.
    pub fn forget(&mut self, key: u64) {
        if self.marks.remove(&key).is_some() {
            self.tidy();
        }
    }

    /// The tab `old` goes on as `new` (a tab that was not connected yet became another kind of tab). While there is no
    /// tab in between, [`IN_BETWEEN`] keeps its place.
    pub fn rekey(&mut self, old: u64, new: u64) {
        if old != new
            && let Some(m) = self.marks.remove(&old)
        {
            self.marks.insert(new, m);
        }
    }

    /// An empty name changes nothing.
    pub fn rename(&mut self, id: GroupId, name: &str) {
        let name = clean_name(name);
        if let Some(g) = self.list.iter_mut().find(|g| g.id == id)
            && !name.is_empty()
        {
            g.name = name;
        }
    }

    pub fn set_colour(&mut self, id: GroupId, colour: Colour) {
        if let Some(g) = self.list.iter_mut().find(|g| g.id == id) {
            g.colour = colour;
        }
    }

    pub fn set_folded(&mut self, id: GroupId, folded: bool) {
        if let Some(g) = self.list.iter_mut().find(|g| g.id == id) {
            g.folded = folded;
        }
    }

    /// The group goes, its tabs stay.
    pub fn dissolve(&mut self, id: GroupId) {
        self.marks.retain(|_, m| *m != Mark::In(id));
        self.tidy();
    }

    fn tidy(&mut self) {
        let marks = &self.marks;
        self.list
            .retain(|g| marks.values().any(|m| *m == Mark::In(g.id)));
    }

    /// A tab opened next to another one (`at`: its place in `keys`) stands in that one's group, unless it has a place
    /// of its own already.
    pub fn opened_beside(&mut self, keys: &[u64], at: usize) {
        let Some(key) = keys.get(at).filter(|k| !self.marks.contains_key(k)) else {
            return;
        };
        if let Some(id) = at
            .checked_sub(1)
            .and_then(|before| self.group_of(keys[before]))
            .map(|g| g.id)
        {
            self.marks.insert(*key, Mark::In(id));
        }
    }

    // ------------------------------------------------------------------------------------------------------ order

    /// The order the row must have: `fixed` tabs, pinned tabs, then the others with every group together at the place of
    /// its first tab. Places in `keys`; the identity when it is in order.
    pub fn arrange(&self, keys: &[u64], fixed: usize) -> Vec<usize> {
        let fixed = fixed.min(keys.len());
        let mut out: Vec<usize> = (0..fixed).collect();
        out.extend((fixed..keys.len()).filter(|&i| self.is_pinned(keys[i])));
        let mut done: Vec<GroupId> = Vec::new();
        for i in (fixed..keys.len()).filter(|&i| !self.is_pinned(keys[i])) {
            match self.group_of(keys[i]) {
                None => out.push(i),
                Some(g) if done.contains(&g.id) => {}
                Some(g) => {
                    done.push(g.id);
                    out.extend(
                        (i..keys.len())
                            .filter(|&j| self.marks.get(&keys[j]) == Some(&Mark::In(g.id))),
                    );
                }
            }
        }
        out
    }

    /// `order` of `keys`, put right by [`Self::arrange`].
    fn settled(&self, keys: &[u64], fixed: usize, order: Vec<usize>) -> Vec<usize> {
        let now: Vec<u64> = order.iter().map(|&i| keys[i]).collect();
        (self.arrange(&now, fixed).into_iter())
            .map(|i| order[i])
            .collect()
    }

    /// How many tabs at the start are fixed or pinned.
    fn front(&self, keys: &[u64], fixed: usize) -> usize {
        let fixed = fixed.min(keys.len());
        fixed
            + (keys[fixed..].iter())
                .take_while(|k| self.is_pinned(**k))
                .count()
    }

    /// The runs behind the pinned tabs.
    fn blocks(&self, keys: &[u64], fixed: usize) -> Vec<Block> {
        let mut out: Vec<Block> = Vec::new();
        for (i, key) in keys.iter().enumerate().skip(self.front(keys, fixed)) {
            let group = self.group_of(*key).map(|g| g.id);
            match out.last_mut() {
                Some(b) if group.is_some() && b.group == group => b.at.end = i + 1,
                _ => out.push(Block {
                    group,
                    at: i..i + 1,
                }),
            }
        }
        out
    }

    /// The new order after one step of the tab at `i` to the left or right: among the pinned tabs, inside its group, or
    /// past the next tab or whole group. `None`: it can't go further.
    pub fn step(&self, keys: &[u64], fixed: usize, i: usize, left: bool) -> Option<Vec<usize>> {
        if i < fixed || i >= keys.len() {
            return None;
        }
        let beside = if left { i.checked_sub(1)? } else { i + 1 };
        let front = self.front(keys, fixed);
        let same_zone = |j: usize| {
            j < keys.len() && j >= fixed && self.marks.get(&keys[j]) == self.marks.get(&keys[i])
        };
        if self.marks.contains_key(&keys[i]) {
            return same_zone(beside).then(|| moved(keys.len(), i, beside));
        }
        if beside < front || beside >= keys.len() {
            return None;
        }
        let blocks = self.blocks(keys, fixed);
        let over = blocks.iter().find(|b| b.at.contains(&beside))?;
        let to = if left { over.at.start } else { over.at.end - 1 };
        Some(moved(keys.len(), i, to))
    }

    /// The new order after one step of a whole group past the tab or group next to it.
    pub fn step_group(
        &self,
        keys: &[u64],
        fixed: usize,
        id: GroupId,
        left: bool,
    ) -> Option<Vec<usize>> {
        let blocks = self.blocks(keys, fixed);
        let b = blocks.iter().position(|b| b.group == Some(id))?;
        let to = if left { b.checked_sub(1)? } else { b + 1 };
        (to < blocks.len()).then(|| self.block_to(keys, fixed, &blocks, b, to))
    }

    fn block_to(
        &self,
        keys: &[u64],
        fixed: usize,
        blocks: &[Block],
        from: usize,
        to: usize,
    ) -> Vec<usize> {
        let mut out: Vec<usize> = (0..self.front(keys, fixed)).collect();
        for b in moved(blocks.len(), from, to) {
            out.extend(blocks[b].at.clone());
        }
        out
    }

    /// The tab at `from` was dropped. On a tab it takes that tab's place and stands in its group, or in none if that
    /// one has none; on a group's label it joins; at the end it is alone. A pinned tab stays among the pinned ones and
    /// no other gets there. Gives the new order, `None` when nothing changed.
    pub fn drop_tab(
        &mut self,
        keys: &[u64],
        fixed: usize,
        from: usize,
        onto: Onto,
    ) -> Option<Vec<usize>> {
        let n = keys.len();
        if from < fixed || from >= n || onto == Onto::Tab(from) {
            return None;
        }
        let key = keys[from];
        let front = self.front(keys, fixed);
        let was = self.marks.get(&key).copied();
        let to = if was == Some(Mark::Pinned) {
            match onto {
                Onto::Tab(i) => i.clamp(fixed, front - 1),
                Onto::Group(_) | Onto::End => front - 1,
            }
        } else {
            let (to, group) = match onto {
                Onto::Tab(i) if i < front => (front, None),
                Onto::Tab(i) => {
                    let i = i.min(n - 1);
                    (i, self.group_of(keys[i]).map(|g| g.id))
                }
                Onto::Group(id) => {
                    let g = self.group(id)?;
                    let there: Vec<usize> = (self.members(keys, id).into_iter())
                        .filter(|i| *i != from)
                        .collect();
                    let at = if g.folded {
                        there.last().map(|l| if from > *l { l + 1 } else { *l })
                    } else {
                        there.first().map(|f| if from < *f { f - 1 } else { *f })
                    };
                    (at.unwrap_or(from), Some(id))
                }
                Onto::End => (n - 1, None),
            };
            match group {
                Some(id) => {
                    self.marks.insert(key, Mark::In(id));
                }
                None => {
                    self.marks.remove(&key);
                }
            }
            to
        };
        self.tidy();
        let order = self.settled(keys, fixed, moved(n, from, to));
        let same = order.iter().copied().eq(0..n) && self.marks.get(&key).copied() == was;
        (!same).then_some(order)
    }

    /// A whole group was dropped: it takes the place of the tab or group there. Never into another group or among the
    /// pinned tabs.
    pub fn drop_group(
        &self,
        keys: &[u64],
        fixed: usize,
        id: GroupId,
        onto: Onto,
    ) -> Option<Vec<usize>> {
        let blocks = self.blocks(keys, fixed);
        let from = blocks.iter().position(|b| b.group == Some(id))?;
        let to = match onto {
            Onto::Tab(i) if i < self.front(keys, fixed) => 0,
            Onto::Tab(i) => blocks.iter().position(|b| b.at.contains(&i))?,
            Onto::Group(g) => blocks.iter().position(|b| b.group == Some(g))?,
            Onto::End => blocks.len() - 1,
        };
        (to != from).then(|| self.block_to(keys, fixed, &blocks, from, to))
    }

    // ------------------------------------------------------------------------------------------------------ shown

    /// Whether the tab at `i` is drawn: not in a folded group, unless it is the active one.
    pub fn shown(&self, keys: &[u64], i: usize, active: Option<usize>) -> bool {
        active == Some(i) || !self.group_of(keys[i]).is_some_and(|g| g.folded)
    }

    /// What the row draws: a label before each group, and the tabs that show.
    pub fn items(&self, keys: &[u64], active: Option<usize>) -> Vec<Item> {
        let mut out = Vec::with_capacity(keys.len());
        let mut last = None;
        for (i, key) in keys.iter().enumerate() {
            let group = self.group_of(*key).map(|g| g.id);
            if let Some(id) = group
                && last != group
            {
                out.push(Item::Label(id));
            }
            last = group;
            if self.shown(keys, i, active) {
                out.push(Item::Tab(i));
            }
        }
        out
    }

    /// The tab `delta` steps from the active one among those that show, round the row.
    pub fn next_shown(&self, keys: &[u64], active: usize, delta: isize) -> Option<usize> {
        let shown: Vec<usize> = (0..keys.len())
            .filter(|&i| self.shown(keys, i, Some(active)))
            .collect();
        let at = shown.iter().position(|&i| i == active)?;
        let n = isize::try_from(shown.len()).ok()?;
        let to = (isize::try_from(at).ok()? + delta).rem_euclid(n);
        shown.get(usize::try_from(to).ok()?).copied()
    }
}

/// `0..n` with the one at `from` moved to `to`.
fn moved(n: usize, from: usize, to: usize) -> Vec<usize> {
    let mut v: Vec<usize> = (0..n).collect();
    let it = v.remove(from);
    v.insert(to.min(v.len()), it);
    v
}

#[cfg(test)]
mod tests;
