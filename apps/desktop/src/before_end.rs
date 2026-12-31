//! Quit in the Dock, log out and shut down come from outside MyXterm and end it at once, maybe in the middle of an update.
//! With text in an editor tab that isn't saved (EDIT-001) MyXterm stays open and asks, as for its own Quit.
//! On Linux nobody asks a program. While there is such text, MyXterm asks the desktop's portal not to log out; whether that
//! is heard is up to the desktop, and without a portal the session ends and the text is lost.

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
    #[cfg(target_os = "linux")]
    let before = all.is_empty();
    if unsaved {
        all.insert(id);
    } else {
        all.remove(&id);
    }
    // Under the lock, so that the last word is the last one sent.
    #[cfg(target_os = "linux")]
    if before != all.is_empty()
        && let Some(hold) = portal::HOLD.get()
    {
        let _ = hold.unbounded_send(!all.is_empty());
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
    #[cfg(target_os = "linux")]
    portal::listen(cx);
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

/// `org.freedesktop.portal.Inhibit`: the log-out waits, with the reason, for as long as the request is open.
#[cfg(target_os = "linux")]
mod portal {
    use futures::StreamExt;
    use futures::channel::mpsc;
    use gpui::AppContext as _;
    use myxterm_l10n::tr;
    use std::collections::HashMap;
    use std::sync::OnceLock;
    use zbus::zvariant::{OwnedObjectPath, Value};

    /// Whether there is unsaved text, each time that changes.
    pub(super) static HOLD: OnceLock<mpsc::UnboundedSender<bool>> = OnceLock::new();

    const PORTAL: &str = "org.freedesktop.portal.Desktop";
    /// The portal's flag for the log-out.
    const LOGOUT: u32 = 1;

    struct Held {
        bus: zbus::Connection,
        request: OwnedObjectPath,
    }

    async fn ask() -> zbus::Result<Held> {
        let bus = zbus::Connection::session().await?;
        let reason = tr!(safety, "A file in an editor tab isn\u{2019}t saved.");
        let options = HashMap::from([("reason", Value::from(reason))]);
        let answer = bus
            .call_method(
                Some(PORTAL),
                "/org/freedesktop/portal/desktop",
                Some("org.freedesktop.portal.Inhibit"),
                "Inhibit",
                &("", LOGOUT, options),
            )
            .await?;
        let request = answer.body().deserialize()?;
        Ok(Held { bus, request })
    }

    impl Held {
        /// The end of the connection lets go as well, should the portal not hear this.
        async fn let_go(self) {
            let what = Some("org.freedesktop.portal.Request");
            let path = self.request.as_ref();
            let _ = (self.bus.call_method(Some(PORTAL), path, what, "Close", &())).await;
        }
    }

    pub(super) fn listen(cx: &gpui::App) {
        let (hold, mut unsaved) = mpsc::unbounded();
        if HOLD.set(hold).is_err() {
            return;
        }
        cx.background_spawn(async move {
            let mut held: Option<Held> = None;
            while let Some(unsaved) = unsaved.next().await {
                match unsaved {
                    // No portal, or it refuses: as before, and asked again for the next text.
                    true if held.is_none() => held = ask().await.ok(),
                    false => {
                        if let Some(h) = held.take() {
                            h.let_go().await;
                        }
                    }
                    true => {}
                }
            }
        })
        .detach();
    }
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
