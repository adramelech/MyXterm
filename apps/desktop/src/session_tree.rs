//! The Sessions tree's index (SESSION_TREE_R1 §0 F1/F3, §4 #2): folders and sessions in tree order, built
//! once per store change, never per frame. Rows refer to entries by index (no `Entry` clone per row), folders carry
//! recursive counts, and each entry's lower-cased search text is computed here once, so a filter keystroke is a
//! scan of precomputed strings.
//!
//! Order (R1 §1.2): folders first, then sessions, at every level (or the other way round, [`ViewOpts::sessions_first`]); case-insensitive natural order (`sw-2` before
//! `sw-10`). Collapse state lives outside `sessions.toml` (settings), keyed by folder path.
//!
//! Pure data: no GPUI, so the 10k-session benchmark (`benchmarks/tree-index`) compiles this file as is.

use myxterm_sessions::{Entry, Kind, query::Query};
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

/// Case-insensitive natural order: digit runs compare by value, so `sw-2` < `sw-10` and `rack-02` == `rack-2`
/// by number (then by text, so the order is total and stable).
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let (mut x, mut y) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (x.peek().copied(), y.peek().copied()) {
            (None, None) => return a.cmp(b),
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(c), Some(d)) if c.is_ascii_digit() && d.is_ascii_digit() => {
                let mut na = String::new();
                while let Some(c) = x.peek().copied().filter(char::is_ascii_digit) {
                    na.push(c);
                    x.next();
                }
                let mut nb = String::new();
                while let Some(d) = y.peek().copied().filter(char::is_ascii_digit) {
                    nb.push(d);
                    y.next();
                }
                let (ta, tb) = (na.trim_start_matches('0'), nb.trim_start_matches('0'));
                let o = ta.len().cmp(&tb.len()).then_with(|| ta.cmp(tb));
                if o != Ordering::Equal {
                    return o;
                }
            }
            (Some(c), Some(d)) => {
                let o = c.to_lowercase().cmp(d.to_lowercase());
                if o != Ordering::Equal {
                    return o;
                }
                x.next();
                y.next();
            }
        }
    }
}

fn is_prod(e: &Entry) -> bool {
    e.environment
        .as_deref()
        .is_some_and(myxterm_sessions::is_prod_env)
}

/// One folder of the saved sessions.
#[derive(Debug, Clone)]
pub struct Folder {
    pub path: Vec<String>,
    pub parent: Option<u32>,
    /// Child folders: arranged ones in their order, then by name.
    pub folders: Vec<u32>,
    /// Sessions directly inside (indices into the store's entries): arranged ones in their order, then by name.
    pub sessions: Vec<u32>,
    /// Sessions inside, sub-folders included.
    pub total: u32,
    /// PROD sessions inside, sub-folders included.
    pub prod: u32,
    /// Sub-folders inside, recursively.
    pub subfolders: u32,
    /// The folder's own icon (issue #343), if it has one this build draws.
    pub icon: Option<myxterm_sessions::icon::FolderIcon>,
    /// Its place among its sibling folders, when arranged by hand, and the heading above it (issue #448).
    pub order: Option<u32>,
    pub heading: Option<String>,
    /// The user's own picture on this folder.
    pub own_icon: Option<myxterm_sessions::icon::OwnIcon>,
}

impl Folder {
    pub fn name(&self) -> &str {
        self.path.last().map(String::as_str).unwrap_or_default()
    }
}

/// The tree of saved sessions plus the read-only `~/.ssh/config` list.
#[derive(Debug, Default)]
pub struct Index {
    pub folders: Vec<Folder>,
    pub by_path: HashMap<Vec<String>, u32>,
    pub root_folders: Vec<u32>,
    pub root_sessions: Vec<u32>,
    /// Favorites (indices into entries), natural order.
    pub favorites: Vec<u32>,
    /// Saved local shells (indices into entries), natural order: listed under Local too, wherever their folder is
    /// (issue #361).
    pub local: Vec<u32>,
    /// Imported entries, natural order.
    pub imported: Vec<u32>,
    hay: Vec<String>,
    imported_hay: Vec<String>,
}

impl Index {
    /// `folders` is the store's folder set (explicit records ∪ every prefix of every entry's path).
    pub fn build(entries: &[Entry], folders: &[Vec<String>], imported: &[Entry]) -> Index {
        let mut ix = Index {
            hay: entries.iter().map(Entry::search_text).collect(),
            imported_hay: imported.iter().map(Entry::search_text).collect(),
            ..Index::default()
        };
        // `folders` is sorted, so a parent always comes before its children.
        for p in folders {
            ix.ensure(p);
        }
        for (i, e) in entries.iter().enumerate() {
            let slot = if e.folder.is_empty() {
                None
            } else {
                Some(ix.ensure(&e.folder))
            };
            match slot {
                None => ix.root_sessions.push(i as u32),
                Some(f) => ix.folders[f as usize].sessions.push(i as u32),
            }
            if e.favorite {
                ix.favorites.push(i as u32);
            }
            if e.kind == Kind::Local {
                ix.local.push(i as u32);
            }
        }
        let by_name = |list: &mut Vec<u32>, of: &[Entry]| {
            list.sort_by(|a, b| natural_cmp(&of[*a as usize].name, &of[*b as usize].name))
        };
        // Inside a folder, sessions arranged by hand come first in their order, the rest by name (issue #228).
        let in_folder = |list: &mut Vec<u32>, of: &[Entry]| {
            list.sort_by(|a, b| {
                let (a, b) = (&of[*a as usize], &of[*b as usize]);
                (a.order.unwrap_or(u32::MAX))
                    .cmp(&b.order.unwrap_or(u32::MAX))
                    .then_with(|| natural_cmp(&a.name, &b.name))
            })
        };
        in_folder(&mut ix.root_sessions, entries);
        by_name(&mut ix.favorites, entries);
        by_name(&mut ix.local, entries);
        for f in &mut ix.folders {
            in_folder(&mut f.sessions, entries);
        }
        ix.imported = (0..imported.len() as u32).collect();
        by_name(&mut ix.imported, imported);
        // Child lists are taken out while they are sorted by the (immutable) folder names, then put back.
        let mut roots = std::mem::take(&mut ix.root_folders);
        let mut children: Vec<Vec<u32>> = ix
            .folders
            .iter_mut()
            .map(|f| std::mem::take(&mut f.folders))
            .collect();
        let all = &ix.folders;
        let folder_order = |list: &mut Vec<u32>| {
            list.sort_by(|a, b| natural_cmp(all[*a as usize].name(), all[*b as usize].name()))
        };
        folder_order(&mut roots);
        children.iter_mut().for_each(folder_order);
        ix.root_folders = roots;
        for (f, c) in ix.folders.iter_mut().zip(children) {
            f.folders = c;
        }
        // Recursive counts, children before parents (a child's index is always greater than its parent's).
        for i in (0..ix.folders.len()).rev() {
            let direct = ix.folders[i].sessions.len() as u32;
            let prod = ix.folders[i]
                .sessions
                .iter()
                .filter(|s| is_prod(&entries[**s as usize]))
                .count() as u32;
            ix.folders[i].total += direct;
            ix.folders[i].prod += prod;
            if let Some(p) = ix.folders[i].parent {
                let (t, pr, sf) = (
                    ix.folders[i].total,
                    ix.folders[i].prod,
                    ix.folders[i].subfolders,
                );
                let parent = &mut ix.folders[p as usize];
                parent.total += t;
                parent.prod += pr;
                parent.subfolders += sf + 1;
            }
        }
        ix
    }

    /// Puts each folder's icon, place and heading on its node (issues #343, #448): `(path, look)` from the store. A
    /// look for a folder the index doesn't have is ignored.
    pub fn set_folder_looks(&mut self, looks: &[(Vec<String>, myxterm_sessions::look::Look)]) {
        let mut arranged = false;
        for (path, look) in looks {
            if let Some(&i) = self.by_path.get(path) {
                let f = &mut self.folders[i as usize];
                f.icon = look.folder_icon();
                f.own_icon = look.own_icon();
                f.order = look.order();
                f.heading = look.heading().map(str::to_string);
                arranged |= f.order.is_some();
            }
        }
        if !arranged {
            return;
        }
        // Stable, and the lists are in name order already: folders without a place keep it, after the arranged ones.
        let place: Vec<u32> = self
            .folders
            .iter()
            .map(|f| f.order.unwrap_or(u32::MAX))
            .collect();
        let sort = |list: &mut Vec<u32>| list.sort_by_key(|i| place[*i as usize]);
        sort(&mut self.root_folders);
        self.folders.iter_mut().for_each(|f| sort(&mut f.folders));
    }

    /// The names of the folders directly in `path` (empty = the top level), in the order shown.
    pub fn folder_names_in(&self, path: &[String]) -> Vec<String> {
        let list = match self.folder(path) {
            Some(f) => &f.folders,
            None if path.is_empty() => &self.root_folders,
            None => return Vec::new(),
        };
        list.iter()
            .map(|i| self.folders[*i as usize].name().to_string())
            .collect()
    }

    /// The folder node for `path`, created (with its ancestors) when missing.
    fn ensure(&mut self, path: &[String]) -> u32 {
        if let Some(i) = self.by_path.get(path) {
            return *i;
        }
        let parent = (path.len() > 1).then(|| self.ensure(&path[..path.len() - 1]));
        let i = self.folders.len() as u32;
        self.folders.push(Folder {
            path: path.to_vec(),
            parent,
            folders: Vec::new(),
            sessions: Vec::new(),
            total: 0,
            prod: 0,
            subfolders: 0,
            icon: None,
            order: None,
            heading: None,
            own_icon: None,
        });
        match parent {
            Some(p) => self.folders[p as usize].folders.push(i),
            None => self.root_folders.push(i),
        }
        self.by_path.insert(path.to_vec(), i);
        i
    }

    pub fn folder(&self, path: &[String]) -> Option<&Folder> {
        self.by_path.get(path).map(|i| &self.folders[*i as usize])
    }

    /// The sessions directly in `path` (empty = the top level), in the order shown.
    pub fn sessions_in(&self, path: &[String]) -> &[u32] {
        if path.is_empty() {
            &self.root_sessions
        } else {
            self.folder(path).map_or(&[], |f| f.sessions.as_slice())
        }
    }

    pub fn saved_count(&self) -> usize {
        self.hay.len()
    }
}

/// The "N prod" a folder row shows (ENV_COLOUR_R1 §2.5): collapsing must not hide production, so a
/// collapsed folder holding PROD sessions (recursively) reports how many; an expanded one reports nothing (its PROD
/// rows are visible). Read from the index's recursive count, never computed per frame. There is no environment
/// roll-up: a folder never shows a derived plate.
pub fn collapsed_prod(folder: &Folder, expanded: bool) -> Option<u32> {
    (!expanded && folder.prod > 0).then_some(folder.prod)
}

/// Which group a header row starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Group {
    Local,
    Favorites,
    Saved,
    SshConfig,
}

impl Group {
    /// Its name in settings.toml if its rows can be folded away. "Saved" has the folders for that.
    pub fn fold_id(self) -> Option<&'static str> {
        match self {
            Group::Local => Some("local"),
            Group::Favorites => Some("favorites"),
            Group::SshConfig => Some("ssh-config"),
            Group::Saved => None,
        }
    }
}

/// One visible row. Entries are referred to by index (into the store's entries, or the imported list).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Row {
    Group(Group, u32),
    Local,
    Folder {
        folder: u32,
        depth: u16,
        expanded: bool,
        /// Sessions shown under it: all of them, or the matches while filtering.
        count: u32,
    },
    Session {
        entry: u32,
        depth: u16,
    },
    Favorite {
        entry: u32,
    },
    /// A saved local shell's copy in the Local group (issue #361); the session itself stays in its folder.
    LocalSaved {
        entry: u32,
    },
    SshConfig {
        entry: u32,
    },
    /// The inline "new folder" edit row (R1 §1.3).
    NewFolder {
        depth: u16,
    },
    /// The heading above a folder (issue #448), or its edit field.
    Heading {
        folder: u32,
        depth: u16,
    },
}

/// What a row is, by identity (survives rebuilds; the cursor and the selection hold these).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Key {
    Local,
    Session(String),
    /// The same session's copy in the Favorites group (a separate row for the cursor).
    Favorite(String),
    /// The same session's copy in the Local group (issue #361).
    LocalSaved(String),
    SshConfig(String),
    Folder(Vec<String>),
}

/// Inputs of the visible-row list besides the index.
pub struct ViewOpts<'a> {
    pub filter: &'a str,
    pub collapsed: &'a HashSet<Vec<String>>,
    /// The default local shell matches the filter (saved local shells are filtered like any session).
    pub local: bool,
    /// Where an inline "new folder" row goes (the parent path; empty = top level).
    pub new_folder_in: Option<&'a [String]>,
    /// The folder whose heading is being typed: its row is there before it has any text.
    pub heading_of: Option<&'a [String]>,
    /// The `~/.ssh/config` group is shown (issue #342: some people want only their saved sessions here).
    pub ssh_config: bool,
    /// At every level the sessions stand above the folders instead of below them.
    pub sessions_first: bool,
    /// Groups of which only the header shows ([`Group::fold_id`]). A filter shows its matches in them all the same.
    pub folded: &'a [String],
}

/// The visible rows: Local (the default shell, then saved local shells), Favorites, Saved (the folder tree),
/// `~/.ssh/config`.
///
/// While filtering, matching sessions show under their ancestor folders, every folder on the way is expanded for
/// the duration of the filter (the saved collapse state is untouched), and folders without a match are hidden.
pub fn rows(ix: &Index, o: &ViewOpts<'_>) -> Vec<Row> {
    let q = Query::parse(o.filter);
    let filtering = !q.is_empty();
    let mut out = Vec::with_capacity(ix.hay.len() + ix.local.len() + ix.folders.len() + 8);
    let matched: Vec<bool> = if filtering {
        ix.hay.iter().map(|h| q.fits(h)).collect()
    } else {
        Vec::new()
    };
    let is_hit = |e: u32| !filtering || matched[e as usize];
    let folded = |g: Group| {
        !filtering
            && g.fold_id()
                .is_some_and(|id| o.folded.iter().any(|f| f == id))
    };
    // Issue #361: saved local shells are listed under Local as well as in their folder, so they are found where a
    // local shell is looked for.
    let locals = ix.local.iter().copied().filter(|e| is_hit(*e));
    let local_count = locals.clone().count() as u32;
    if o.local || local_count > 0 {
        out.push(Row::Group(Group::Local, local_count + u32::from(o.local)));
        if !folded(Group::Local) {
            if o.local {
                out.push(Row::Local);
            }
            out.extend(locals.map(|entry| Row::LocalSaved { entry }));
        }
    }
    let favs: Vec<u32> = ix
        .favorites
        .iter()
        .copied()
        .filter(|e| is_hit(*e))
        .collect();
    if !favs.is_empty() {
        out.push(Row::Group(Group::Favorites, favs.len() as u32));
        if !folded(Group::Favorites) {
            out.extend(favs.into_iter().map(|entry| Row::Favorite { entry }));
        }
    }
    // Matches per folder, recursive (children have higher indices than their parents).
    let shown: Vec<u32> = if filtering {
        let mut n: Vec<u32> = ix
            .folders
            .iter()
            .map(|f| f.sessions.iter().filter(|e| matched[**e as usize]).count() as u32)
            .collect();
        for i in (0..ix.folders.len()).rev() {
            if let Some(p) = ix.folders[i].parent {
                n[p as usize] += n[i];
            }
        }
        n
    } else {
        ix.folders.iter().map(|f| f.total).collect()
    };
    let root_hits = ix.root_sessions.iter().filter(|e| is_hit(**e)).count() as u32
        + ix.root_folders
            .iter()
            .map(|f| shown[*f as usize])
            .sum::<u32>();
    if root_hits > 0 || !filtering {
        out.push(Row::Group(Group::Saved, root_hits));
        if o.new_folder_in.is_some_and(<[String]>::is_empty) {
            out.push(Row::NewFolder { depth: 0 });
        }
        // Folders first, then sessions, at every level (unless `sessions_first`): emit a folder, its subtree, then the next folder; the
        // level's sessions follow its last folder. An explicit stack keeps deep trees off the call stack.
        enum Step {
            Folder(u32, u16),
            Sessions(Option<u32>, u16),
        }
        let mut steps: Vec<Step> = Vec::new();
        let level = |steps: &mut Vec<Step>, of, folders: &[u32], depth| {
            // The last one pushed comes first.
            if !o.sessions_first {
                steps.push(Step::Sessions(of, depth));
            }
            steps.extend(folders.iter().rev().map(|f| Step::Folder(*f, depth)));
            if o.sessions_first {
                steps.push(Step::Sessions(of, depth));
            }
        };
        level(&mut steps, None, &ix.root_folders, 0);
        while let Some(step) = steps.pop() {
            match step {
                Step::Folder(f, depth) => {
                    if filtering && shown[f as usize] == 0 {
                        continue;
                    }
                    let node = &ix.folders[f as usize];
                    let editing_here = o.new_folder_in == Some(node.path.as_slice());
                    let expanded = filtering || editing_here || !o.collapsed.contains(&node.path);
                    // A filter shows matches only: no headings between them.
                    if !filtering
                        && (node.heading.is_some() || o.heading_of == Some(node.path.as_slice()))
                    {
                        out.push(Row::Heading { folder: f, depth });
                    }
                    out.push(Row::Folder {
                        folder: f,
                        depth,
                        expanded,
                        count: shown[f as usize],
                    });
                    if editing_here {
                        out.push(Row::NewFolder { depth: depth + 1 });
                    }
                    if expanded {
                        level(&mut steps, Some(f), &node.folders, depth + 1);
                    }
                }
                Step::Sessions(of, depth) => {
                    let list = match of {
                        None => &ix.root_sessions,
                        Some(f) => &ix.folders[f as usize].sessions,
                    };
                    out.extend(
                        list.iter()
                            .copied()
                            .filter(|e| is_hit(*e))
                            .map(|entry| Row::Session { entry, depth }),
                    );
                }
            }
        }
    }
    let imported: Vec<u32> = ix
        .imported
        .iter()
        .copied()
        .filter(|e| !filtering || q.fits(&ix.imported_hay[*e as usize]))
        .collect();
    if o.ssh_config && !imported.is_empty() {
        out.push(Row::Group(Group::SshConfig, imported.len() as u32));
        if !folded(Group::SshConfig) {
            out.extend(imported.into_iter().map(|entry| Row::SshConfig { entry }));
        }
    }
    out
}

/// The identity of a row (`None` for headers and the edit row).
pub fn key_of(row: &Row, ix: &Index, entries: &[Entry], imported: &[Entry]) -> Option<Key> {
    Some(match *row {
        Row::Local => Key::Local,
        Row::Folder { folder, .. } => Key::Folder(ix.folders[folder as usize].path.clone()),
        Row::Session { entry, .. } => Key::Session(entries.get(entry as usize)?.id.clone()),
        Row::Favorite { entry } => Key::Favorite(entries.get(entry as usize)?.id.clone()),
        Row::LocalSaved { entry } => Key::LocalSaved(entries.get(entry as usize)?.id.clone()),
        Row::SshConfig { entry } => Key::SshConfig(imported.get(entry as usize)?.id.clone()),
        Row::Group(..) | Row::NewFolder { .. } | Row::Heading { .. } => return None,
    })
}

/// Whether `row` is the row `key` names, without allocating.
pub fn row_is(row: &Row, key: &Key, ix: &Index, entries: &[Entry], imported: &[Entry]) -> bool {
    fn id_at(list: &[Entry], i: u32) -> Option<&str> {
        list.get(i as usize).map(|e| e.id.as_str())
    }
    match (row, key) {
        (Row::Local, Key::Local) => true,
        (Row::Folder { folder, .. }, Key::Folder(p)) => ix.folders[*folder as usize].path == *p,
        (Row::Session { entry, .. }, Key::Session(id)) => {
            id_at(entries, *entry) == Some(id.as_str())
        }
        (Row::Favorite { entry }, Key::Favorite(id)) => id_at(entries, *entry) == Some(id.as_str()),
        (Row::LocalSaved { entry }, Key::LocalSaved(id)) => {
            id_at(entries, *entry) == Some(id.as_str())
        }
        (Row::SshConfig { entry }, Key::SshConfig(id)) => {
            id_at(imported, *entry) == Some(id.as_str())
        }
        _ => false,
    }
}

/// Whether `row` belongs to the Local group (its header, the default shell, a saved local shell's copy). Local is a
/// list, not a folder: nothing is dropped there (issue #361).
pub fn in_local_group(row: &Row) -> bool {
    matches!(
        row,
        Row::Group(Group::Local, _) | Row::Local | Row::LocalSaved { .. }
    )
}

/// What a drag over the Local group says instead of a destination (issue #361): never a silent refusal.
pub const LOCAL_DROP_HINT: &str = "Local isn't a folder: saved local shells are listed here on their own. Drop on Saved or a folder to move.";

/// Whether the row can hold the keyboard cursor (headers and the edit row can't).
pub fn selectable(row: &Row) -> bool {
    !matches!(
        row,
        Row::Group(..) | Row::NewFolder { .. } | Row::Heading { .. }
    )
}

/// The depth of a row inside the Saved tree (`None` outside it).
pub fn tree_depth(row: &Row) -> Option<u16> {
    match row {
        Row::Folder { depth, .. } | Row::Session { depth, .. } | Row::Heading { depth, .. } => {
            Some(*depth)
        }
        _ => None,
    }
}

/// The folders whose visible part ends with row `i`, so that a folder dropped below that row can go after them: the
/// row's own folder and the open folders it is the last row of, innermost first, with their depth (issue #448).
pub fn folders_ending_at(rows: &[Row], i: usize) -> Vec<(u32, u16)> {
    let next = rows.get(i + 1).and_then(tree_depth);
    let mut out = Vec::new();
    let mut at = rows.get(i).and_then(|r| match r {
        Row::Folder { .. } => Some(i),
        Row::Session { .. } => parent_row(rows, i),
        _ => None,
    });
    while let Some(j) = at {
        if let Row::Folder { folder, depth, .. } = rows[j] {
            if next.is_some_and(|n| n > depth) {
                break;
            }
            out.push((folder, depth));
        }
        at = parent_row(rows, j);
    }
    out
}

/// The longest names of a list by an estimate of their width, so that only those few are shaped (10,000 rows).
#[derive(Debug, Clone, PartialEq)]
pub struct Longest<T> {
    /// (estimated px: the name and what surrounds it in the row, the row)
    pub top: Vec<(f32, T)>,
}

/// How many names [`Longest`] keeps.
const LONGEST: usize = 32;

/// A name's width in px, estimated high enough that a name which doesn't fit is never taken for one that does:
/// 13 px letters are 7 to 8 px, capitals up to 9 (network gear is often in capitals), W and M up to 13.
pub fn name_px(name: &str) -> f32 {
    use unicode_width::UnicodeWidthChar;
    name.chars()
        .map(|c| match c {
            'W' | 'M' | 'm' | 'w' | '@' | '%' => 13.0,
            'A'..='Z' => 9.5,
            ' '..='~' => 8.0,
            _ => 9.5 * c.width().unwrap_or(0) as f32,
        })
        .sum()
}

impl<T> Longest<T> {
    pub fn new() -> Longest<T> {
        Longest {
            top: Vec::with_capacity(LONGEST),
        }
    }

    pub fn push(&mut self, px: f32, row: T) {
        if self.top.len() < LONGEST {
            self.top.push((px, row));
        } else if let Some(least) = self.top.iter_mut().min_by(|a, b| a.0.total_cmp(&b.0))
            && least.0 < px
        {
            *least = (px, row);
        }
    }
}

/// The index of the folder row that contains row `i` (Left on a session or a collapsed folder).
pub fn parent_row(rows: &[Row], i: usize) -> Option<usize> {
    let depth = tree_depth(rows.get(i)?)?;
    if depth == 0 {
        return None;
    }
    (0..i)
        .rev()
        .take_while(|j| tree_depth(&rows[*j]).is_some())
        .find(|j| matches!(rows[*j], Row::Folder { depth: d, .. } if d + 1 == depth))
}

/// (session id, its folder) pairs and top-most folders: what a selection moves or deletes.
pub type Payload = (Vec<(String, Vec<String>)>, Vec<Vec<String>>);

/// Removes descendants of selected folders from a selection, so every item moves once (R1 §2.1).
/// `sessions` are (id, folder) pairs.
pub fn normalize(sessions: Vec<(String, Vec<String>)>, mut folders: Vec<Vec<String>>) -> Payload {
    folders.sort();
    folders.dedup();
    let tops: Vec<Vec<String>> = folders
        .iter()
        .filter(|f| {
            !folders
                .iter()
                .any(|g| g.len() < f.len() && f.starts_with(g))
        })
        .cloned()
        .collect();
    // A set for the duplicate check: Cmd+A on 10,000 rows must stay linear.
    let mut seen: HashSet<String> = HashSet::new();
    let mut out = Vec::new();
    for (id, folder) in sessions {
        if !tops.iter().any(|t| folder.starts_with(t)) && seen.insert(id.clone()) {
            out.push((id, folder));
        }
    }
    (out, tops)
}

/// Rewrites stored folder paths (the collapse set) after a rename, move or ungroup: `map` returns the new path, or
/// `None` to drop it.
pub fn rekey(set: &mut HashSet<Vec<String>>, map: impl Fn(&[String]) -> Option<Vec<String>>) {
    *set = set.drain().filter_map(|p| map(&p)).collect();
}

/// `p` with the prefix `from` replaced by `to` (unchanged when `p` is not under `from`).
pub fn rebase(p: &[String], from: &[String], to: &[String]) -> Vec<String> {
    if p.starts_with(from) {
        to.iter()
            .cloned()
            .chain(p[from.len()..].iter().cloned())
            .collect()
    } else {
        p.to_vec()
    }
}

/// Issue #228: a folder's order (session ids as shown) after `moved` is dropped before or after `anchor`, the moved
/// ones in the order given. `None` when the anchor is one of the moved or not in the folder, or nothing would change.
pub fn arranged(
    current: &[String],
    moved: &[String],
    anchor: &str,
    after: bool,
) -> Option<Vec<String>> {
    if moved.is_empty() || moved.iter().any(|m| m == anchor) {
        return None;
    }
    let mut out: Vec<String> = current
        .iter()
        .filter(|id| !moved.contains(id))
        .cloned()
        .collect();
    let at = out.iter().position(|id| id == anchor)? + usize::from(after);
    out.splice(at..at, moved.iter().cloned());
    (out != current).then_some(out)
}

/// Issue #228: a folder's order with `id` one place up (`delta` -1) or down (+1). `None` at either end.
pub fn nudged(current: &[String], id: &str, delta: isize) -> Option<Vec<String>> {
    let at = current.iter().position(|x| x == id)?;
    let to = at
        .checked_add_signed(delta)
        .filter(|t| *t < current.len())?;
    let mut out = current.to_vec();
    out.swap(at, to);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    /// Issue #228: dropping above or below a row, several at once, from another folder, or onto itself.
    #[test]
    fn a_drop_between_rows_gives_the_new_order() {
        let cur = ids(&["a", "b", "c", "d"]);
        assert_eq!(
            arranged(&cur, &ids(&["d"]), "a", false),
            Some(ids(&["d", "a", "b", "c"]))
        );
        assert_eq!(
            arranged(&cur, &ids(&["a"]), "c", true),
            Some(ids(&["b", "c", "a", "d"]))
        );
        assert_eq!(
            arranged(&cur, &ids(&["d", "a"]), "b", true),
            Some(ids(&["b", "d", "a", "c"]))
        );
        assert_eq!(
            arranged(&cur, &ids(&["x"]), "b", false),
            Some(ids(&["a", "x", "b", "c", "d"])),
            "from elsewhere"
        );
        assert_eq!(
            arranged(&cur, &ids(&["b"]), "a", true),
            None,
            "already there"
        );
        assert_eq!(arranged(&cur, &ids(&["b"]), "b", true), None, "onto itself");
        assert_eq!(
            arranged(&cur, &ids(&["b"]), "zz", true),
            None,
            "the anchor left"
        );
        assert_eq!(arranged(&cur, &[], "a", true), None);
    }

    /// Issue #228: Alt+Up / Alt+Down.
    #[test]
    fn a_session_moves_one_place_and_stops_at_the_ends() {
        let cur = ids(&["a", "b", "c"]);
        assert_eq!(nudged(&cur, "b", -1), Some(ids(&["b", "a", "c"])));
        assert_eq!(nudged(&cur, "b", 1), Some(ids(&["a", "c", "b"])));
        assert_eq!(nudged(&cur, "a", -1), None);
        assert_eq!(nudged(&cur, "c", 1), None);
        assert_eq!(nudged(&cur, "x", 1), None);
    }

    /// Issue #228: arranged sessions first in their order, the rest by name; favorites stay by name.
    #[test]
    fn arranged_sessions_come_first_then_by_name() {
        let mk = |name: &str, order: Option<u32>| {
            let mut e = myxterm_sessions::entry(name, "192.0.2.1", None, None);
            e.folder = vec!["F".into()];
            e.order = order;
            e.favorite = true;
            e
        };
        let entries = vec![
            mk("zeta", Some(1)),
            mk("alpha", None),
            mk("omega", Some(0)),
            mk("beta", None),
        ];
        let ix = Index::build(&entries, &[vec!["F".to_string()]], &[]);
        let names = |v: &[u32]| {
            v.iter()
                .map(|i| entries[*i as usize].name.as_str())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            names(ix.sessions_in(&["F".to_string()])),
            ["omega", "zeta", "alpha", "beta"]
        );
        assert_eq!(names(&ix.favorites), ["alpha", "beta", "omega", "zeta"]);
        assert!(ix.sessions_in(&[]).is_empty());
    }

    fn path(p: &[&str]) -> Vec<String> {
        p.iter().map(|s| s.to_string()).collect()
    }

    fn e(name: &str, folder: &[&str]) -> Entry {
        let mut e = myxterm_sessions::entry(name, "192.0.2.1", None, None);
        e.id = format!("id-{name}");
        e.folder = path(folder);
        e
    }

    fn folders_of(entries: &[Entry], extra: &[Vec<String>]) -> Vec<Vec<String>> {
        let mut out: Vec<Vec<String>> = extra.to_vec();
        for e in entries {
            for n in 1..=e.folder.len() {
                out.push(e.folder[..n].to_vec());
            }
        }
        out.sort();
        out.dedup();
        out
    }

    fn view(ix: &Index, filter: &str, collapsed: &HashSet<Vec<String>>) -> Vec<Row> {
        rows(
            ix,
            &ViewOpts {
                filter,
                collapsed,
                local: false,
                new_folder_in: None,
                heading_of: None,
                ssh_config: true,
                sessions_first: false,
                folded: &[],
            },
        )
    }

    /// The rows as text: "  Firewalls/" for folders, "  fw1" for sessions (two spaces per level).
    fn render(ix: &Index, entries: &[Entry], rows: &[Row]) -> Vec<String> {
        rows.iter()
            .filter_map(|r| match r {
                Row::Folder { folder, depth, .. } => Some(format!(
                    "{}{}/",
                    "  ".repeat(*depth as usize),
                    ix.folders[*folder as usize].name()
                )),
                Row::Session { entry, depth } => Some(format!(
                    "{}{}",
                    "  ".repeat(*depth as usize),
                    entries[*entry as usize].name
                )),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn same_named_sub_folders_each_get_their_own_row() {
        // SESSION_TREE_R1 F1: `A/Firewalls` then `B/Firewalls` lost the second Firewalls row.
        let entries = vec![
            e("fw-a", &["A", "Firewalls"]),
            e("fw-b", &["B", "Firewalls"]),
        ];
        let ix = Index::build(&entries, &folders_of(&entries, &[]), &[]);
        let r = view(&ix, "", &HashSet::new());
        assert_eq!(
            render(&ix, &entries, &r),
            [
                "A/",
                "  Firewalls/",
                "    fw-a",
                "B/",
                "  Firewalls/",
                "    fw-b"
            ]
        );
    }

    #[test]
    fn folders_come_first_in_natural_order_with_recursive_counts() {
        let entries = vec![
            e("sw-10", &["DC"]),
            e("sw-2", &["DC"]),
            e("top", &[]),
            e("fw1", &["DC", "Fw"]),
            e("Alpha", &[]),
        ];
        let ix = Index::build(
            &entries,
            &folders_of(&entries, &[path(&["DC", "Empty"])]),
            &[],
        );
        let r = view(&ix, "", &HashSet::new());
        assert_eq!(
            render(&ix, &entries, &r),
            [
                "DC/", "  Empty/", "  Fw/", "    fw1", "  sw-2", "  sw-10", "Alpha", "top"
            ]
        );
        let dc = ix.folder(&path(&["DC"])).expect("DC");
        assert_eq!((dc.total, dc.subfolders), (3, 2));
        assert_eq!(ix.folder(&path(&["DC", "Empty"])).expect("empty").total, 0);
    }

    /// A user's wish: a session such as the host itself above the folders with what runs on it, at every level.
    #[test]
    fn sessions_can_stand_above_the_folders() {
        let entries = vec![
            e("pve-01", &["Lab"]),
            e("vm1", &["Lab", "kvm"]),
            e("ct1", &["Lab", "lxc"]),
            e("top", &[]),
        ];
        let ix = Index::build(&entries, &folders_of(&entries, &[]), &[]);
        let r = |filter| {
            let rows = rows(
                &ix,
                &ViewOpts {
                    filter,
                    collapsed: &HashSet::new(),
                    local: false,
                    new_folder_in: None,
                    heading_of: None,
                    ssh_config: true,
                    sessions_first: true,
                    folded: &[],
                },
            );
            render(&ix, &entries, &rows)
        };
        assert_eq!(
            r(""),
            [
                "top", "Lab/", "  pve-01", "  kvm/", "    vm1", "  lxc/", "    ct1"
            ]
        );
        assert_eq!(r("ct1"), ["Lab/", "  lxc/", "    ct1"]);
    }

    #[test]
    fn natural_order_compares_numbers_by_value_and_ignores_case() {
        let mut v = vec![
            "sw-10", "SW-2", "sw-1", "rack-02a", "rack-2", "Rack-11", "b", "A",
        ];
        v.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(
            v,
            [
                "A", "b", "rack-2", "rack-02a", "Rack-11", "sw-1", "SW-2", "sw-10"
            ]
        );
        assert_eq!(natural_cmp("x", "x"), Ordering::Equal);
    }

    #[test]
    fn collapsed_folders_hide_their_subtree_but_filtering_shows_matches_inside() {
        let entries = vec![
            e("fw1", &["DC", "Fw"]),
            e("sw1", &["DC"]),
            e("lab1", &["Lab"]),
        ];
        let ix = Index::build(&entries, &folders_of(&entries, &[]), &[]);
        let collapsed: HashSet<Vec<String>> = [path(&["DC"])].into_iter().collect();
        assert_eq!(
            render(&ix, &entries, &view(&ix, "", &collapsed)),
            ["DC/", "Lab/", "  lab1"]
        );
        assert_eq!(
            render(&ix, &entries, &view(&ix, "fw", &collapsed)),
            ["DC/", "  Fw/", "    fw1"],
            "a match inside a collapsed folder is shown; folders without one are hidden"
        );
        let r = view(&ix, "fw", &collapsed);
        assert!(matches!(r[0], Row::Group(Group::Saved, 1)));
    }

    #[test]
    fn the_new_folder_row_sits_under_its_parent_and_expands_it() {
        let entries = vec![e("sw1", &["DC"])];
        let ix = Index::build(&entries, &folders_of(&entries, &[]), &[]);
        let collapsed: HashSet<Vec<String>> = [path(&["DC"])].into_iter().collect();
        let dc = path(&["DC"]);
        let r = rows(
            &ix,
            &ViewOpts {
                filter: "",
                collapsed: &collapsed,
                local: false,
                new_folder_in: Some(&dc),
                heading_of: None,
                ssh_config: true,
                sessions_first: false,
                folded: &[],
            },
        );
        assert!(matches!(r[1], Row::Folder { expanded: true, .. }));
        assert_eq!(r[2], Row::NewFolder { depth: 1 });
    }

    #[test]
    fn parent_row_and_keys_follow_the_tree() {
        let entries = vec![e("fw1", &["DC", "Fw"]), e("sw1", &["DC"])];
        let ix = Index::build(&entries, &folders_of(&entries, &[]), &[]);
        let r = view(&ix, "", &HashSet::new());
        // Saved header, DC, Fw, fw1, sw1
        assert_eq!(parent_row(&r, 3), Some(2));
        assert_eq!(parent_row(&r, 4), Some(1));
        assert_eq!(parent_row(&r, 1), None);
        let k = key_of(&r[3], &ix, &entries, &[]).expect("key");
        assert_eq!(k, Key::Session("id-fw1".into()));
        assert!(row_is(&r[3], &k, &ix, &entries, &[]));
        assert!(!row_is(&r[4], &k, &ix, &entries, &[]));
        assert!(key_of(&r[0], &ix, &entries, &[]).is_none());
    }

    #[test]
    fn favorites_and_ssh_config_rows_are_separate_keys() {
        let mut fav = e("core", &["DC"]);
        fav.favorite = true;
        let entries = vec![fav];
        let imported = vec![e("cfg-host", &[])];
        let ix = Index::build(&entries, &folders_of(&entries, &[]), &imported);
        let r = view(&ix, "", &HashSet::new());
        let keys: Vec<Key> = r
            .iter()
            .filter_map(|r| key_of(r, &ix, &entries, &imported))
            .collect();
        assert_eq!(
            keys,
            [
                Key::Favorite("id-core".into()),
                Key::Folder(path(&["DC"])),
                Key::Session("id-core".into()),
                Key::SshConfig("id-cfg-host".into())
            ]
        );
    }

    /// Issue #342: with the `~/.ssh/config` group turned off, neither its header nor its hosts are rows, also while
    /// filtering for one of them; saved sessions are unchanged.
    #[test]
    fn the_ssh_config_group_can_be_hidden() {
        let entries = vec![e("core", &["DC"])];
        let imported = vec![e("cfg-host", &[])];
        let ix = Index::build(&entries, &folders_of(&entries, &[]), &imported);
        let none = HashSet::new();
        for filter in ["", "cfg"] {
            let shown = rows(
                &ix,
                &ViewOpts {
                    filter,
                    collapsed: &none,
                    local: true,
                    new_folder_in: None,
                    heading_of: None,
                    ssh_config: true,
                    sessions_first: false,
                    folded: &[],
                },
            );
            let hidden = rows(
                &ix,
                &ViewOpts {
                    filter,
                    collapsed: &none,
                    local: true,
                    new_folder_in: None,
                    heading_of: None,
                    ssh_config: false,
                    sessions_first: false,
                    folded: &[],
                },
            );
            let cfg = |r: &[Row]| {
                r.iter()
                    .filter(|r| {
                        matches!(r, Row::SshConfig { .. } | Row::Group(Group::SshConfig, _))
                    })
                    .count()
            };
            assert_eq!(cfg(&shown), 2, "{filter:?}: header and host");
            assert_eq!(cfg(&hidden), 0, "{filter:?}: hidden");
            assert_eq!(
                shown.len() - hidden.len(),
                2,
                "{filter:?}: nothing else changes"
            );
        }
    }

    #[test]
    fn a_selection_moves_each_item_once() {
        let (ids, folders) = normalize(
            vec![
                ("a".into(), path(&["DC", "Fw"])),
                ("b".into(), path(&["Lab"])),
                ("b".into(), path(&["Lab"])),
            ],
            vec![path(&["DC"]), path(&["DC", "Fw"]), path(&["Old"])],
        );
        assert_eq!(ids, [("b".to_string(), path(&["Lab"]))]);
        assert_eq!(folders, [path(&["DC"]), path(&["Old"])]);
    }

    #[test]
    fn collapse_state_follows_renames() {
        let mut set: HashSet<Vec<String>> = [path(&["DC", "Fw"]), path(&["DC"]), path(&["Lab"])]
            .into_iter()
            .collect();
        let (from, to) = (path(&["DC"]), path(&["East"]));
        rekey(&mut set, |p| Some(rebase(p, &from, &to)));
        assert!(set.contains(&path(&["East", "Fw"])) && set.contains(&path(&["East"])));
        assert!(set.contains(&path(&["Lab"])) && !set.contains(&path(&["DC"])));
    }

    /// ENV_COLOUR_R1 §8.4: a collapsed folder with k PROD descendants (recursively) reports k; expanded reports
    /// none; no environment roll-up exists on a folder.
    #[test]
    fn a_collapsed_folder_reports_its_prod_sessions_and_nothing_else() {
        let env = |mut x: Entry, v: &str| {
            x.environment = Some(v.to_string());
            x
        };
        let entries = vec![
            env(e("fw1", &["DC", "Fw"]), "prod"),
            env(e("fw2", &["DC", "Fw"]), "Production"),
            env(e("core", &["DC"]), "PROD"),
            env(e("stg", &["DC"]), "staging"),
            e("unknown", &["DC"]),
            env(e("lab-r1", &["Lab"]), "lab"),
        ];
        let ix = Index::build(&entries, &folders_of(&entries, &[]), &[]);
        let dc = ix.folder(&path(&["DC"])).expect("DC");
        let fw = ix.folder(&path(&["DC", "Fw"])).expect("Fw");
        let lab = ix.folder(&path(&["Lab"])).expect("Lab");
        assert_eq!(collapsed_prod(dc, false), Some(3), "recursive");
        assert_eq!(collapsed_prod(fw, false), Some(2));
        assert_eq!(
            collapsed_prod(dc, true),
            None,
            "expanded: its PROD rows are visible"
        );
        assert_eq!(collapsed_prod(lab, false), None, "no PROD, no badge");

        // The rows carry the expansion state the badge is chosen from.
        let collapsed: HashSet<Vec<String>> = [path(&["DC"])].into_iter().collect();
        let r = view(&ix, "", &collapsed);
        let badges: Vec<Option<u32>> = r
            .iter()
            .filter_map(|row| match row {
                Row::Folder {
                    folder, expanded, ..
                } => Some(collapsed_prod(&ix.folders[*folder as usize], *expanded)),
                _ => None,
            })
            .collect();
        assert_eq!(badges, [Some(3), None], "DC collapsed (Fw hidden), Lab");

        // No roll-up field (§2.5): this pattern stops compiling if a folder ever grows an environment.
        let Folder {
            path: _,
            parent: _,
            folders: _,
            sessions: _,
            total: _,
            prod: _,
            subfolders: _,
            // The folder's own icon (issue #343), not a roll-up of what is inside.
            icon: _,
            // How it is arranged (issue #448), its own too.
            order: _,
            heading: _,
            own_icon: _,
        } = dc;
    }

    /// Issue #448: arranged folders first in their order, the rest by name; a heading has a row above its folder,
    /// except while filtering, and never takes the cursor.
    #[test]
    fn a_row_ends_every_open_folder_it_is_the_last_of() {
        let entries = [e("s", &["a", "b", "c"]), e("t", &["a", "z"])];
        let folders: Vec<Vec<String>> = [&["a"][..], &["a", "b"], &["a", "b", "c"], &["a", "z"]]
            .iter()
            .map(|f| path(f))
            .collect();
        let ix = Index::build(&entries, &folders, &[]);
        let r = view(&ix, "", &HashSet::new());
        let depths = |entry: u32| -> Vec<u16> {
            let i = r
                .iter()
                .position(|x| matches!(x, Row::Session { entry: n, .. } if *n == entry))
                .expect("row");
            let f = folders_ending_at(&r, i).into_iter();
            f.map(|(_, d)| d).collect()
        };
        assert_eq!(depths(0), [2, 1], "a goes on with z");
        assert_eq!(depths(1), [1, 0]);
    }

    #[test]
    fn the_longest_names_are_kept_and_capitals_count_for_more() {
        assert!(name_px("CORE-SWITCH") > name_px("core-switch"));
        assert!(name_px("\u{4e2d}\u{6587}") >= 32.0);
        let mut l = Longest::new();
        for n in 0..1000u32 {
            l.push((n % 700) as f32, n);
        }
        assert_eq!(l.top.len(), LONGEST);
        assert!(l.top.iter().any(|(_, n)| *n == 699));
        assert!(l.top.iter().all(|(px, _)| *px >= 668.0));
    }

    #[test]
    fn folders_follow_their_places_and_headings() {
        use myxterm_sessions::look::Look;
        let entries = [
            e("a1", &["a"]),
            e("b1", &["b"]),
            e("c1", &["c"]),
            e("d1", &["d"]),
        ];
        let folders: Vec<Vec<String>> = ["a", "b", "c", "d"].iter().map(|f| path(&[f])).collect();
        let mut ix = Index::build(&entries, &folders, &[]);
        let look = |order: Option<u32>, heading: Option<&str>| {
            let mut l = Look::default();
            l.set_order(order);
            l.set_heading(heading.map(str::to_string));
            l
        };
        ix.set_folder_looks(&[
            (path(&["c"]), look(Some(1), None)),
            (path(&["d"]), look(Some(0), Some("Office"))),
        ]);
        assert_eq!(ix.folder_names_in(&[]), ["d", "c", "a", "b"]);
        let r = view(&ix, "", &HashSet::new());
        let at = r
            .iter()
            .position(|x| matches!(x, Row::Heading { .. }))
            .expect("a heading");
        assert!(!selectable(&r[at]));
        assert!(
            matches!(r[at + 1], Row::Folder { folder, .. } if ix.folders[folder as usize].name() == "d")
        );
        let filtered = view(&ix, "d1", &HashSet::new());
        assert!(!filtered.iter().any(|x| matches!(x, Row::Heading { .. })));
        // What a folder dropped below a row can go after.
        let row_of = |want: &str| {
            r.iter()
                .position(|x| match x {
                    Row::Folder { folder, .. } => ix.folders[*folder as usize].name() == want,
                    Row::Session { entry, .. } => entries[*entry as usize].name == want,
                    _ => false,
                })
                .expect("row")
        };
        let ends = |i: usize| -> Vec<&str> {
            let f = folders_ending_at(&r, i).into_iter();
            f.map(|(f, _)| ix.folders[f as usize].name()).collect()
        };
        assert_eq!(ends(row_of("d")), Vec::<&str>::new(), "open: d1 is in it");
        assert_eq!(ends(row_of("d1")), ["d"]);
        assert_eq!(ends(row_of("b1")), ["b"], "the last row of all");
        // A heading between a session and its folder's row doesn't hide the way up.
        let c1 = r
            .iter()
            .position(|x| matches!(x, Row::Session { entry: 2, .. }))
            .expect("c1");
        assert!(matches!(
            r[parent_row(&r, c1).expect("parent")],
            Row::Folder { .. }
        ));
    }

    fn local(name: &str, folder: &[&str]) -> Entry {
        let mut x = e(name, folder);
        x.kind = Kind::Local;
        x.host.clear();
        x
    }

    fn local_view(ix: &Index, filter: &str, default_shell: bool) -> Vec<Row> {
        rows(
            ix,
            &ViewOpts {
                filter,
                collapsed: &HashSet::new(),
                local: default_shell,
                new_folder_in: None,
                heading_of: None,
                ssh_config: true,
                sessions_first: false,
                folded: &[],
            },
        )
    }

    /// Issue #361: a saved local shell is listed under Local (after the default shell, by name) and stays in its
    /// folder under Saved; SSH sessions are not listed under Local.
    #[test]
    fn saved_local_shells_are_listed_under_local_and_in_their_folder() {
        let entries = vec![
            e("core-sw", &["DC"]),
            local("pwsh", &["Shells"]),
            local("cmd", &[]),
        ];
        let ix = Index::build(&entries, &folders_of(&entries, &[]), &[]);
        let r = local_view(&ix, "", true);
        assert_eq!(
            &r[..4],
            [
                Row::Group(Group::Local, 3),
                Row::Local,
                Row::LocalSaved { entry: 2 },
                Row::LocalSaved { entry: 1 },
            ]
        );
        assert_eq!(r[4], Row::Group(Group::Saved, 3));
        assert_eq!(
            render(&ix, &entries, &r),
            ["DC/", "  core-sw", "Shells/", "  pwsh", "cmd"],
            "still in Saved, so folders keep working"
        );
        assert!(r[..4].iter().all(in_local_group));
        assert!(!r[4..].iter().any(in_local_group));
    }

    /// The Local copy is its own row for the cursor and the selection, like the Favorites copy.
    #[test]
    fn a_local_copy_is_a_separate_key() {
        let entries = vec![local("cmd", &["Shells"])];
        let ix = Index::build(&entries, &folders_of(&entries, &[]), &[]);
        let r = local_view(&ix, "", true);
        let keys: Vec<Key> = r
            .iter()
            .filter_map(|r| key_of(r, &ix, &entries, &[]))
            .collect();
        assert_eq!(
            keys,
            [
                Key::Local,
                Key::LocalSaved("id-cmd".into()),
                Key::Folder(path(&["Shells"])),
                Key::Session("id-cmd".into()),
            ]
        );
        let k = Key::LocalSaved("id-cmd".into());
        assert!(row_is(&r[2], &k, &ix, &entries, &[]));
        assert!(!row_is(&r[5], &k, &ix, &entries, &[]), "the folder copy");
        assert!(selectable(&r[2]));
        assert_eq!(tree_depth(&r[2]), None, "outside the Saved tree");
    }

    /// While filtering, a matching saved local shell keeps the Local group even when the default shell does not
    /// match; with no match anywhere in Local the group is gone.
    #[test]
    fn filtering_keeps_local_for_a_matching_saved_shell() {
        let entries = vec![local("wsl-ubuntu", &[]), e("core-sw", &[])];
        let ix = Index::build(&entries, &folders_of(&entries, &[]), &[]);
        let r = local_view(&ix, "ubuntu", false);
        assert_eq!(
            &r[..2],
            [Row::Group(Group::Local, 1), Row::LocalSaved { entry: 0 }]
        );
        let r = local_view(&ix, "core", false);
        assert!(!r.iter().any(in_local_group), "{r:?}");
        // No saved local shells: Local is the default shell only, as before.
        let ix = Index::build(&entries[1..], &[], &[]);
        assert_eq!(
            &local_view(&ix, "", true)[..2],
            [Row::Group(Group::Local, 1), Row::Local]
        );
    }

    /// A folded group keeps its header with the count; a filter shows its matches all the same. "Saved" can't be folded.
    #[test]
    fn folded_groups_show_only_their_header() {
        let mut fav = e("core-sw", &[]);
        fav.favorite = true;
        let entries = vec![local("wsl-ubuntu", &[]), fav];
        let imported = vec![e("bastion", &[]), e("core-gw", &[])];
        let ix = Index::build(&entries, &folders_of(&entries, &[]), &imported);
        let all: Vec<String> = ["local", "favorites", "ssh-config", "saved"]
            .map(str::to_string)
            .into();
        let view = |filter: &str, folded: &[String]| {
            rows(
                &ix,
                &ViewOpts {
                    filter,
                    collapsed: &HashSet::new(),
                    local: true,
                    new_folder_in: None,
                    heading_of: None,
                    ssh_config: true,
                    sessions_first: false,
                    folded,
                },
            )
        };
        let open = view("", &[]);
        let r = view("", &all);
        let headers = |r: &[Row]| -> Vec<Row> {
            r.iter()
                .copied()
                .filter(|r| matches!(r, Row::Group(..)))
                .collect()
        };
        assert_eq!(headers(&r), headers(&open), "the counts stay");
        assert_eq!(open.len() - r.len(), 2 + 1 + 2);
        assert!(r.iter().any(|r| matches!(r, Row::Session { .. })), "Saved");
        assert_eq!(view("core", &all), view("core", &[]));
    }
}
