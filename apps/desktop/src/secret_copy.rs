//! Copying a password: the clipboard's history and the person's other devices don't get it (macOS and Windows,
//! `myxterm-secret-clip`), and after a minute, at the end of what it opened, and when the app quits it is gone, unless
//! something else was copied meanwhile. On Linux it is an ordinary copy with the same end: the UI library offers text and
//! nothing beside it there, so a clipboard history gets no mark.

use gpui::{App, ClipboardItem, Task};
use myxterm_secret_clip::Copied;
use std::time::Duration;
use zeroize::Zeroizing;

const STAYS: Duration = Duration::from_secs(60);

enum Held {
    /// The system knows whether it is still there.
    Marked(Copied),
    Plain(Zeroizing<String>),
}

/// The last one: there is one clipboard.
#[derive(Default)]
struct Last {
    held: Option<Held>,
    /// Its end came while no window of ours was in front.
    due: bool,
    _end: Option<Task<()>>,
}

impl gpui::Global for Last {}

pub(crate) fn copy(secret: &str, cx: &mut App) {
    // A test has a clipboard of its own, and never touches the person's.
    let marked = (!cfg!(test)).then(|| myxterm_secret_clip::copy(secret));
    let held = marked.flatten().map(Held::Marked).unwrap_or_else(|| {
        cx.write_to_clipboard(ClipboardItem::new_string(secret.to_string()));
        Held::Plain(Zeroizing::new(secret.to_string()))
    });
    let end = cx.spawn(async move |cx| {
        cx.background_executor().timer(STAYS).await;
        cx.update(take_back);
    });
    cx.set_global(Last {
        held: Some(held),
        due: false,
        _end: Some(end),
    });
}

/// Empties the clipboard if the password still lies there.
pub(crate) fn take_back(cx: &mut App) {
    // Wayland lets only the program in front change the clipboard, and says nothing when another one tries.
    if cfg!(all(target_os = "linux", not(test))) && cx.active_window().is_none() {
        let last = cx.default_global::<Last>();
        last.due = last.held.is_some();
        return;
    }
    empty(cx);
}

/// A window of ours is in front again: what could not be done meanwhile.
pub(crate) fn in_front(cx: &mut App) {
    if cx.try_global::<Last>().is_some_and(|l| l.due) {
        empty(cx);
    }
}

fn empty(cx: &mut App) {
    cx.default_global::<Last>().due = false;
    match cx.default_global::<Last>().held.take() {
        Some(Held::Marked(c)) => c.clear(),
        Some(Held::Plain(p)) => {
            let now = cx.read_from_clipboard().and_then(|i| i.text());
            if now.map(Zeroizing::new).is_some_and(|t| *t == *p) {
                cx.write_to_clipboard(ClipboardItem::new_string(String::new()));
            }
        }
        None => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;

    fn there(cx: &mut TestAppContext) -> Option<String> {
        cx.read_from_clipboard().and_then(|i| i.text())
    }

    /// Code review R1 of the built-in servers, C-S2.
    #[gpui::test]
    fn a_copied_password_goes_after_a_minute(cx: &mut TestAppContext) {
        cx.update(|cx| copy("first", cx));
        cx.executor().advance_clock(Duration::from_secs(40));
        cx.update(|cx| copy("second", cx));
        cx.executor().advance_clock(Duration::from_secs(40));
        cx.run_until_parked();
        assert_eq!(there(cx).as_deref(), Some("second"), "a minute of its own");
        cx.executor().advance_clock(Duration::from_secs(21));
        cx.run_until_parked();
        assert!(there(cx).is_none_or(|t| t.is_empty()));
    }

    /// Linux, Wayland: the minute is over while another program is in front.
    #[gpui::test]
    fn what_waited_is_done_when_a_window_is_in_front(cx: &mut TestAppContext) {
        cx.update(|cx| {
            copy("secret", cx);
            in_front(cx);
        });
        assert_eq!(there(cx).as_deref(), Some("secret"), "not yet");
        cx.update(|cx| {
            cx.default_global::<Last>().due = true;
            in_front(cx);
        });
        assert!(there(cx).is_none_or(|t| t.is_empty()));
    }

    #[gpui::test]
    fn what_the_person_copied_later_stays(cx: &mut TestAppContext) {
        cx.update(|cx| {
            copy("secret", cx);
            cx.write_to_clipboard(ClipboardItem::new_string("mine".into()));
            take_back(cx);
        });
        assert_eq!(there(cx).as_deref(), Some("mine"));
    }
}
