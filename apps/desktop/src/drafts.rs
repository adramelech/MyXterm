//! Encrypted drafts of the editor's unsaved text (EDIT-103), for the whole app: whether there are any, the open store, and what
//! the last runs left. The cipher and the files are `crates/drafts`; the tab's half is `editor_drafts.rs`. The rules are in
//! `docs/design/EDITOR_DRAFTS.md`.
//!
//! Off, nothing here touches the keychain or the disk but one look for a folder left from before. A start never deletes a text
//! that a person can still read: with drafts off it lists what is there, and deletes when that person says so.

use gpui::{App, AppContext as _, BorrowAppContext, Global};
use myxterm_drafts::{Draft, Found, Id, Key, Left, Store, Whose};
use myxterm_l10n::{tr, trn};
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
    /// Also with drafts off, while texts are left to read.
    store: Option<Arc<Store>>,
    found: Found,
    /// Why there are none, or what went wrong.
    note: Option<String>,
    /// The folder is being opened or cleared.
    busy: bool,
    /// All that is there goes, whoever's it is.
    wipe: bool,
    /// The bar at the start was closed.
    seen: bool,
    /// The one whose text a second press copies.
    copying: Option<Id>,
    /// What the last Copy did or asks. Told below the list, so that the button stays where it was pressed.
    copied: Option<String>,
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
        .then(myxterm_paths::drafts_dir)
        .flatten();
    start_in(keep, dir, crate::sync_disk::secrets, cx);
}

pub(crate) fn start_in(keep: Keep, dir: Option<PathBuf>, keychain: Keychain, cx: &mut App) {
    // The settings may roam or come from a backup, the folder doesn't: without it nobody chose drafts on this computer.
    let elsewhere = keep != Keep::Never && dir.as_ref().is_some_and(|d| !d.exists());
    cx.set_global(Drafts {
        keep: if elsewhere { Keep::Never } else { keep },
        dir,
        keychain,
        store: None,
        found: Found::default(),
        note: None,
        busy: false,
        wipe: false,
        seen: false,
        copying: None,
        copied: None,
    });
    settle(cx);
    if elsewhere {
        say(
            tr!("Your settings ask for drafts, but nobody turned them on on this computer. Choose it here if you want them.").into(),
            cx,
        );
    }
}

fn say(note: String, cx: &mut App) {
    cx.update_global(|d: &mut Drafts, _| d.note = Some(note));
}

/// The store, and what ended runs left; or why there is none, with what can't be read for that reason.
type Settled = Result<(Option<Arc<Store>>, Found), (String, Found)>;

fn open(dir: &Path, keychain: Keychain) -> Settled {
    let new = !dir.exists();
    let store = myxterm_drafts::key_for(dir, &*keychain()).and_then(|key| Store::open(dir, key));
    let store = store.map_err(|e| {
        let unread = myxterm_drafts::others(dir, None).map_or_else(|_| Vec::new(), |o| o.ended);
        let found = Found {
            unread,
            ..Found::default()
        };
        (tr!("No drafts are kept: {why}", why = e), found)
    })?;
    if new {
        crate::edit_copy::exclude_from_backups(dir);
    }
    let found = store.left(now()).unwrap_or_default();
    Ok((Some(Arc::new(store)), found))
}

/// Deletes what is there, but the drafts of another MyXterm that runs, and the key with the last one.
fn clear(dir: &Path, keychain: Keychain, own: Option<&Store>) -> Settled {
    let failed = |why: String| {
        (
            tr!("Not all drafts could be deleted: {why}", why = why),
            Found::default(),
        )
    };
    // The files first: without the key nobody could tell whose they are.
    if myxterm_drafts::clear(dir, own).map_err(|e| failed(e.to_string()))? {
        Key::forget(&*keychain(), dir).map_err(|e| failed(e.to_string()))?;
    }
    Ok((None, Found::default()))
}

/// Drafts are off: nothing of this run stays. What ended runs left is only looked for.
fn off(dir: &Path, keychain: Keychain, store: Option<&Store>, wipe: bool) -> Settled {
    let failed = |why: String| {
        (
            tr!("Not all drafts could be deleted: {why}", why = why),
            Found::default(),
        )
    };
    let ended = store.map_or(Ok(()), Store::end);
    if !dir.exists() {
        return Ok((None, Found::default()));
    }
    ended.map_err(|e| failed(e.to_string()))?;
    let others = myxterm_drafts::others(dir, store).map_err(|e| failed(e.to_string()))?;
    if wipe || others.ended.is_empty() {
        return clear(dir, keychain, store);
    }
    // Never a new key only to read.
    let (store, found) = match Key::get(&*keychain(), dir) {
        Ok(Some(_)) => open(dir, keychain)?,
        Ok(None) => (None, Found::default()),
        // Locked, perhaps: they may be readable the next time.
        Err(e) => {
            let found = Found {
                unread: others.ended,
                ..Found::default()
            };
            return Err((
                tr!("The drafts can\u{2019}t be read now: {why}", why = e),
                found,
            ));
        }
    };
    match store {
        Some(s) if found.left.is_empty() && found.unread.is_empty() => {
            clear(dir, keychain, Some(&s))
        }
        Some(s) => Ok((Some(s), found)),
        None => Ok((
            None,
            Found {
                unread: others.ended,
                ..found
            },
        )),
    }
}

/// Opens or clears the folder off the window's thread, one after the other, until it is as the setting says.
fn settle(cx: &mut App) {
    let d = cx.global::<Drafts>();
    let (on, wipe) = (d.keep != Keep::Never, d.wipe);
    let Some(dir) = d.dir.clone().filter(|_| !d.busy) else {
        if on && !d.busy {
            say(tr!("There are no drafts in portable mode.").into(), cx);
        }
        return;
    };
    let keychain = d.keychain;
    let store = cx.update_global(|d: &mut Drafts, _| {
        (d.busy, d.wipe) = (true, false);
        d.store.take()
    });
    let work = cx.background_spawn(async move {
        if on && !wipe {
            // The lock of the one before goes first.
            drop(store);
            open(&dir, keychain)
        } else {
            let done = off(&dir, keychain, store.as_deref(), wipe);
            match done {
                Ok(_) if on => open(&dir, keychain),
                done => done,
            }
        }
    });
    cx.spawn(async move |cx| {
        let done = work.await;
        cx.update(|cx| {
            let again = cx.update_global(|d: &mut Drafts, _| {
                d.busy = false;
                match done {
                    Ok((store, found)) => (d.store, d.found) = (store, found),
                    Err((why, found)) => {
                        (d.store, d.found, d.note) = (None, found, Some(why));
                    }
                }
                (d.keep != Keep::Never) != on || d.wipe
            });
            if again {
                settle(cx);
            }
        });
    })
    .detach();
}

/// `keep` would have made no draft of this one.
fn not_with(keep: Keep, l: &Left) -> bool {
    match keep {
        Keep::Always => false,
        Keep::NotProd => {
            l.about.whose != Whose::Here && !known_not_prod(l.about.environment.as_deref())
        }
        Keep::Never => true,
    }
}

/// A server that has an environment, and not a production one. Without one nobody said what it is.
pub(crate) fn known_not_prod(environment: Option<&str>) -> bool {
    environment.is_some_and(|e| !e.trim().is_empty() && !myxterm_sessions::is_prod_env(e))
}

/// Another choice in Settings. `false`: it would take texts of the last run away, so it isn't made.
pub(crate) fn choose(keep: Keep, cx: &mut App) -> bool {
    let Some(d) = cx.try_global::<Drafts>() else {
        return false;
    };
    let was = d.keep;
    if keep < was && d.found.left.iter().any(|l| not_with(keep, l)) {
        say(
            tr!("Copy or delete the texts below first: this choice would delete them.").into(),
            cx,
        );
        return false;
    }
    cx.update_global(|d: &mut Drafts, _| (d.keep, d.note) = (keep, None));
    if (was == Keep::Never) != (keep == Keep::Never) {
        settle(cx);
    }
    true
}

/// The button "Delete all and switch off", after its second press.
pub(crate) fn delete_all(cx: &mut App) {
    if cx.has_global::<Drafts>() {
        cx.update_global(|d: &mut Drafts, _| {
            (d.keep, d.wipe, d.note) = (Keep::Never, true, None);
            (d.copied, d.copying) = (None, None);
            d.found = Found::default();
        });
        settle(cx);
    }
}

pub(crate) fn keep(cx: &App) -> Keep {
    cx.try_global::<Drafts>().map_or(Keep::Never, |d| d.keep)
}

/// Where a tab writes its draft. `None`: nowhere, or not yet.
pub(crate) fn store(cx: &App) -> Option<Arc<Store>> {
    reader(cx).filter(|_| keep(cx) != Keep::Never)
}

/// Where what was left is read, also with drafts off.
pub(crate) fn reader(cx: &App) -> Option<Arc<Store>> {
    cx.try_global::<Drafts>()?.store.clone()
}

pub(crate) fn note(cx: &App) -> Option<&str> {
    cx.try_global::<Drafts>()?.note.as_deref()
}

pub(crate) fn copied(cx: &App) -> Option<&str> {
    cx.try_global::<Drafts>()?.copied.as_deref()
}

/// What the last runs left, the newest first.
pub(crate) fn left(cx: &App) -> &[Left] {
    cx.try_global::<Drafts>().map_or(&[], |d| &d.found.left)
}

/// How many can't be read on this computer.
pub(crate) fn unread(cx: &App) -> usize {
    (cx.try_global::<Drafts>()).map_or(0, |d| d.found.unread.len())
}

pub(crate) fn left_of(whose: &Whose, path: &str, cx: &App) -> Option<Left> {
    let is_it = |l: &&Left| l.about.path == path && l.about.whose.same(whose);
    left(cx).iter().find(is_it).cloned()
}

/// How many the bar at the start tells of.
pub(crate) fn told(cx: &App) -> usize {
    let d = cx.try_global::<Drafts>().filter(|d| !d.seen);
    d.map_or(0, |d| d.found.left.len())
}

pub(crate) fn seen(cx: &mut App) {
    if cx.has_global::<Drafts>() {
        cx.update_global(|d: &mut Drafts, _| d.seen = true);
    }
}

/// Deletes one that a run left.
pub(crate) fn delete(id: &Id, cx: &mut App) {
    delete_these(vec![id.clone()], cx);
}

pub(crate) fn delete_unread(cx: &mut App) {
    if let Some(d) = cx.try_global::<Drafts>() {
        delete_these(d.found.unread.clone(), cx);
    }
}

fn delete_these(ids: Vec<Id>, cx: &mut App) {
    let Some(dir) = cx.try_global::<Drafts>().and_then(|d| d.dir.clone()) else {
        return;
    };
    cx.update_global(|d: &mut Drafts, _| {
        (d.copied, d.copying) = (None, None);
        d.found.left.retain(|l| !ids.contains(&l.id));
        d.found.unread.retain(|id| !ids.contains(id));
    });
    let work = cx.background_spawn(async move { myxterm_drafts::remove(&dir, &ids) });
    cx.spawn(async move |cx| {
        let gone = work.await;
        cx.update(|cx| {
            if let Err(why) = gone {
                return say(tr!("Not all drafts could be deleted: {why}", why = why), cx);
            }
            // The last one: the folder and the key go with drafts off, and a new key can be made with them on.
            let d = cx.global::<Drafts>();
            let none = d.found.left.is_empty() && d.found.unread.is_empty();
            if none && (d.keep == Keep::Never || d.store.is_none()) {
                cx.update_global(|d: &mut Drafts, _| d.note = None);
                settle(cx);
            }
        });
    })
    .detach();
}

/// Whether other programs, a clipboard history and other computers should rather not see it.
fn is_delicate(d: &Draft) -> bool {
    let server = d.about.whose != Whose::Here;
    (server && !known_not_prod(d.about.environment.as_deref()))
        || myxterm_drafts::path_is_secret(&d.about.path)
        || myxterm_drafts::text_is_secret(&d.text)
}

/// Its text to the clipboard; one of a production server or with a secret after a second press, and
/// then as a password is copied: out of the clipboard's history, and gone after a minute.
pub(crate) fn copy(id: &Id, cx: &mut App) {
    let Some(store) = reader(cx) else { return };
    let id = id.clone();
    let sure = cx.global::<Drafts>().copying.as_ref() == Some(&id);
    let work = cx.background_spawn({
        let id = id.clone();
        async move {
            let d = store.get(&id)?;
            let delicate = is_delicate(&d);
            Ok::<_, myxterm_drafts::Error>((d, delicate))
        }
    });
    cx.spawn(async move |cx| {
        let draft = work.await;
        cx.update(|cx| {
            let (note, copying) = match draft {
                Ok((_, true)) if !sure => (
                    tr!(safety, "This text looks like a secret, or its server is or may be a production one. The clipboard shows it to other programs, and maybe to other computers. Press Copy again to copy it.").into(),
                    Some(id),
                ),
                Ok((d, true)) => {
                    let done = crate::secret_copy::copy(&d.text, cx);
                    (crate::secret_copy::words(done).into(), None)
                }
                Ok((d, false)) => {
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(d.text.to_string()));
                    let note = tr!(
                        "In the clipboard: the text of {file} from {place}",
                        file = d.about.path,
                        place = place(&d.about.whose, d.about.environment.as_deref())
                    );
                    (note, None)
                }
                Err(why) => (tr!("The draft can\u{2019}t be read: {why}", why = why), None),
            };
            cx.update_global(|d: &mut Drafts, _| (d.copied, d.copying) = (Some(note), copying));
        });
    })
    .detach();
}

/// The server a text came from, by which way, and its environment.
pub(crate) fn place(whose: &Whose, environment: Option<&str>) -> String {
    match (whose, environment) {
        (Whose::Here, _) => crate::commander::this_computer().to_owned(),
        (Whose::Server { words, .. }, Some(e)) => format!("{words} \u{b7} {e}"),
        (Whose::Server { words, .. }, None) => words.clone(),
    }
}

/// What the button that ends it all says.
pub(crate) fn delete_all_says(cx: &App) -> Option<String> {
    let n = left(cx).len() + unread(cx);
    let on = keep(cx) != Keep::Never;
    (n > 0).then(|| match on {
        true => trn!(
            n = n,
            one = "Delete {n} draft and switch off",
            other = "Delete all {n} drafts and switch off"
        ),
        false => trn!(
            n = n,
            one = "Delete {n} draft",
            other = "Delete all {n} drafts"
        ),
    })
}

/// MyXterm ends, and whatever there was to ask is answered: what is unsaved now was thrown away by a person.
pub(crate) fn end(cx: &App) {
    if let Some(store) = store(cx) {
        let _ = store.end();
    }
}
