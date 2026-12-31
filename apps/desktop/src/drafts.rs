//! Encrypted drafts of the editor's unsaved text (EDIT-103), for the whole app: whether there are any, the open store, and what
//! the last runs left. The cipher and the files are `crates/drafts`; the tab's half is `editor_drafts.rs`. The rules are in
//! `docs/design/EDITOR_DRAFTS.md`.
//!
//! Off, nothing here touches the keychain or the disk but one look for a folder left from before.

use gpui::{App, AppContext as _, BorrowAppContext, Global};
use myxterm_drafts::{Id, Key, Left, Store, Whose};
use myxterm_l10n::tr;
use myxterm_vault::SecretStore;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Settings > Files > Keep drafts of unsaved text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum Keep {
    #[default]
    Never,
    NotProd,
    Always,
}

impl Keep {
    pub(crate) const ALL: [Keep; 3] = [Keep::Never, Keep::NotProd, Keep::Always];
}

type Keychain = fn() -> Box<dyn SecretStore>;

pub(crate) struct Drafts {
    keep: Keep,
    /// `None`: this MyXterm has no place for them.
    dir: Option<PathBuf>,
    keychain: Keychain,
    store: Option<Arc<Store>>,
    left: Vec<Left>,
    /// Why there are none, or what went wrong.
    note: Option<String>,
    /// The folder is being opened or cleared.
    busy: bool,
    /// The bar at the start was closed.
    seen: bool,
}

impl Global for Drafts {}

pub(crate) fn now() -> u64 {
    let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    since.map_or(0, |d| d.as_secs())
}

/// Once at the start, with what Settings say.
pub(crate) fn start(keep: Keep, cx: &mut App) {
    // On a stick the key would stay behind in the keychain of somebody's computer.
    let dir = (!myxterm_paths::is_portable())
        .then(myxterm_paths::config_dir)
        .flatten()
        .map(|d| d.join("drafts"));
    start_in(keep, dir, crate::sync_disk::secrets, cx);
}

pub(crate) fn start_in(keep: Keep, dir: Option<PathBuf>, keychain: Keychain, cx: &mut App) {
    cx.set_global(Drafts {
        keep,
        dir,
        keychain,
        store: None,
        left: Vec::new(),
        note: None,
        busy: false,
        seen: false,
    });
    settle(cx);
}

/// `Err`: what the drafts were cleared or opened with failed.
fn open(dir: &Path, keychain: Keychain) -> Result<(Arc<Store>, Vec<Left>), String> {
    let store = Key::get_or_make(&*keychain())
        .and_then(|key| Store::open(dir, key))
        .map_err(|e| tr!("No drafts are kept: {why}", why = e))?;
    let left = store.left(now()).unwrap_or_default();
    Ok((Arc::new(store), left))
}

fn clear(dir: &Path, keychain: Keychain, store: Option<Arc<Store>>) -> Result<(), String> {
    let ended = store.map_or(Ok(()), |s| s.end());
    if !dir.exists() {
        return Ok(());
    }
    // The files first: without the key nobody could tell whose they are.
    let cleared = ended.and(myxterm_drafts::clear(dir));
    let forgotten = Key::forget(&*keychain()).map_err(|e| e.to_string());
    (cleared.map_err(|e| e.to_string()))
        .and(forgotten)
        .map_err(|why| tr!("Not all drafts could be deleted: {why}", why = why))
}

/// Opens or clears the folder off the window's thread, one after the other, until it is as the setting says.
fn settle(cx: &mut App) {
    let d = cx.global::<Drafts>();
    let on = d.keep != Keep::Never;
    let Some(dir) = d.dir.clone().filter(|_| !d.busy) else {
        if on && !d.busy {
            cx.update_global(|d: &mut Drafts, _| {
                d.note = Some(tr!("There are no drafts in portable mode.").into());
            });
        }
        return;
    };
    let keychain = d.keychain;
    let store = cx.update_global(|d: &mut Drafts, _| {
        d.busy = true;
        d.store.take()
    });
    let work = cx.background_spawn(async move {
        match on {
            true => open(&dir, keychain).map(Some),
            false => clear(&dir, keychain, store).map(|()| None),
        }
    });
    cx.spawn(async move |cx| {
        let done = work.await;
        cx.update(|cx| {
            let again = cx.update_global(|d: &mut Drafts, _| {
                d.busy = false;
                (d.store, d.left, d.note) = match done {
                    Ok(Some((store, left))) => (Some(store), left, None),
                    Ok(None) => (None, Vec::new(), None),
                    Err(why) => (None, Vec::new(), Some(why)),
                };
                (d.keep != Keep::Never) != on
            });
            if again {
                settle(cx);
            }
        });
    })
    .detach();
}

/// Another choice in Settings. `false`: it would take texts of the last run away, so it isn't made.
pub(crate) fn choose(keep: Keep, cx: &mut App) -> bool {
    let Some(d) = cx.try_global::<Drafts>() else {
        return false;
    };
    let was = d.keep;
    if keep < was && !d.left.is_empty() {
        cx.update_global(|d: &mut Drafts, _| {
            d.note = Some(
                tr!("Copy or delete the texts below first: this choice would delete them.").into(),
            );
        });
        return false;
    }
    cx.update_global(|d: &mut Drafts, _| (d.keep, d.note) = (keep, None));
    if (was == Keep::Never) != (keep == Keep::Never) {
        settle(cx);
    }
    true
}

pub(crate) fn keep(cx: &App) -> Keep {
    cx.try_global::<Drafts>().map_or(Keep::Never, |d| d.keep)
}

/// Where a tab writes its draft. `None`: nowhere, or not yet.
pub(crate) fn store(cx: &App) -> Option<Arc<Store>> {
    cx.try_global::<Drafts>()?.store.clone()
}

pub(crate) fn note(cx: &App) -> Option<&str> {
    cx.try_global::<Drafts>()?.note.as_deref()
}

/// What the last runs left, the newest first.
pub(crate) fn left(cx: &App) -> &[Left] {
    cx.try_global::<Drafts>().map_or(&[], |d| &d.left)
}

pub(crate) fn left_of(whose: &Whose, path: &str, cx: &App) -> Option<Left> {
    let is_it = |l: &&Left| l.about.path == path && l.about.whose.same(whose);
    left(cx).iter().find(is_it).cloned()
}

/// How many the bar at the start tells of.
pub(crate) fn told(cx: &App) -> usize {
    let d = cx.try_global::<Drafts>().filter(|d| !d.seen);
    d.map_or(0, |d| d.left.len())
}

pub(crate) fn seen(cx: &mut App) {
    if cx.has_global::<Drafts>() {
        cx.update_global(|d: &mut Drafts, _| d.seen = true);
    }
}

/// Deletes one that a run left.
pub(crate) fn delete(id: &Id, cx: &mut App) {
    let Some(store) = store(cx) else { return };
    cx.update_global(|d: &mut Drafts, _| d.left.retain(|l| l.id != *id));
    let id = id.clone();
    cx.spawn(async move |cx| {
        let gone = cx.background_spawn(async move { store.remove(&id) }).await;
        if let Err(why) = gone {
            cx.update(|cx| {
                cx.update_global(|d: &mut Drafts, _| {
                    d.note = Some(tr!("Not all drafts could be deleted: {why}", why = why));
                });
            });
        }
    })
    .detach();
}

/// Its text to the clipboard.
pub(crate) fn copy(id: &Id, cx: &mut App) {
    let Some(store) = store(cx) else { return };
    let id = id.clone();
    cx.spawn(async move |cx| {
        let draft = cx.background_spawn(async move { store.get(&id) }).await;
        cx.update(|cx| {
            let note = match draft {
                Ok(d) => {
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(d.text.to_string()));
                    tr!("The text is in the clipboard.").into()
                }
                Err(why) => tr!("The draft can\u{2019}t be read: {why}", why = why),
            };
            cx.update_global(|d: &mut Drafts, _| d.note = Some(note));
        });
    })
    .detach();
}

/// MyXterm ends, and whatever there was to ask is answered: what is unsaved now was thrown away by a person.
pub(crate) fn end(cx: &App) {
    if let Some(store) = store(cx) {
        let _ = store.end();
    }
}
