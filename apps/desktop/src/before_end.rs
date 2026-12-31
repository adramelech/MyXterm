//! Quit in the Dock, log out and shut down come from outside MyXterm and end it at once, maybe in the middle of an update.
//! With text in an editor tab that isn't saved (EDIT-001) MyXterm stays open and asks, as for its own Quit.
//! Linux has no such question: a session that ends there ends MyXterm.

use crate::editor_view::EditorView;
use futures::StreamExt;
use futures::channel::mpsc;
use gpui::{App, Context, EntityId};
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError};

/// The editor tabs with such text. The question can't look into the app: that may be in use when it comes.
static UNSAVED: Mutex<Option<HashSet<EntityId>>> = Mutex::new(None);
/// Everything was asked.
static GOES: AtomicBool = AtomicBool::new(false);
static ASK: OnceLock<mpsc::UnboundedSender<()>> = OnceLock::new();

fn mark(id: EntityId, unsaved: bool) {
    let mut all = UNSAVED.lock().unwrap_or_else(PoisonError::into_inner);
    let all = all.get_or_insert_default();
    if unsaved {
        all.insert(id);
    } else {
        all.remove(&id);
    }
}

/// Keeps the list up to date for this tab.
pub(crate) fn watch(cx: &mut Context<EditorView>) -> [gpui::Subscription; 2] {
    let id = cx.entity_id();
    [
        cx.observe_self(move |v, _| mark(id, v.unsaved())),
        cx.on_release(move |_, _| mark(id, false)),
    ]
}

/// MyXterm ends now: whatever there was to ask is answered.
pub(crate) fn goes() {
    GOES.store(true, Ordering::Relaxed);
}

/// Whether MyXterm has to stay open. It asks then, as soon as it can.
#[cfg(any(target_os = "macos", windows, test))]
fn waits() -> bool {
    let unsaved = UNSAVED.lock().unwrap_or_else(PoisonError::into_inner);
    let stays =
        !GOES.load(Ordering::Relaxed) && unsaved.as_ref().is_some_and(|all| !all.is_empty());
    if stays && let Some(ask) = ASK.get() {
        let _ = ask.unbounded_send(());
    }
    stays
}

pub(crate) fn listen(cx: &mut App) {
    let (ask, mut asked) = mpsc::unbounded();
    if ASK.set(ask).is_err() {
        return;
    }
    #[cfg(target_os = "macos")]
    gpui_macos::myxterm_before_end(waits);
    #[cfg(windows)]
    gpui_windows::myxterm_before_end(|| {
        waits().then(|| {
            myxterm_l10n::tr!(safety, "A file in an editor tab isn\u{2019}t saved.").into()
        })
    });
    cx.spawn(async move |cx| {
        while asked.next().await.is_some() {
            cx.update(|cx| {
                cx.activate(true);
                crate::workspace::quit_guarded(cx);
            });
        }
    })
    .detach();
}

#[cfg(test)]
#[gpui::test]
fn the_system_waits_for_unsaved_text_only(cx: &mut gpui::TestAppContext) {
    use gpui::AppContext as _;
    // Other tests of this process have editor tabs of their own.
    let has = |id| {
        let all = UNSAVED.lock().unwrap_or_else(PoisonError::into_inner);
        all.as_ref().is_some_and(|all| all.contains(&id))
    };
    let dir = tempfile::tempdir().expect("dir");
    let file = dir.path().join("a.txt");
    std::fs::write(&file, "one\n").expect("write");
    cx.executor().allow_parking();
    let place = crate::editor_view::Place::Local;
    let path = file.display().to_string();
    let v = cx.new(|cx| EditorView::new(place, path, false, cx));
    cx.run_until_parked();
    let id = v.entity_id();
    assert!(!has(id));
    v.update(cx, |v, cx| v.type_for_test("x", cx));
    cx.run_until_parked();
    assert!(has(id) && waits());
    cx.update(|_| drop(v));
    cx.run_until_parked();
    assert!(!has(id), "the tab is gone");
}
