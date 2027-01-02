//! Copying a password: the clipboard's history and the person's other devices don't get it (macOS and Windows,
//! `myxterm-secret-clip`), and after a minute, at the end of what it opened, and when the app quits it is gone, unless
//! something else was copied meanwhile. On Linux it is an ordinary copy with the same end: the UI library offers text and
//! nothing beside it there, so a clipboard history gets no mark.

use gpui::{App, ClipboardItem, Task};
use myxterm_l10n::tr;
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

/// `false`: nothing was copied, because the clipboard didn't take it as a secret. Say so ([`words`]); the ordinary
/// clipboard would keep it in its history (code review R2, S2).
#[must_use]
pub(crate) fn copy(secret: &str, cx: &mut App) -> bool {
    // A test has a clipboard of its own, and never touches the person's.
    let marks = cfg!(any(target_os = "macos", windows)) && !cfg!(test);
    put(secret, marks.then_some(&myxterm_secret_clip::copy), cx)
}

type Marked<'a> = &'a dyn Fn(&str) -> Option<Copied>;

fn put(secret: &str, marked: Option<Marked>, cx: &mut App) -> bool {
    let held = match marked {
        // Twice: another program may have the clipboard for a moment.
        Some(copy) => match copy(secret).or_else(|| copy(secret)) {
            Some(c) => Held::Marked(c),
            None => return false,
        },
        None => {
            cx.write_to_clipboard(ClipboardItem::new_string(secret.to_string()));
            Held::Plain(Zeroizing::new(secret.to_string()))
        }
    };
    let end = cx.spawn(async move |cx| {
        cx.background_executor().timer(STAYS).await;
        cx.update(take_back);
    });
    cx.set_global(Last {
        held: Some(held),
        due: false,
        _end: Some(end),
    });
    true
}

/// What to say beside the button after [`copy`].
pub(crate) fn words(done: bool) -> &'static str {
    if !done {
        tr!(
            "It wasn't copied: the clipboard didn't take it as a secret. Try again, or type it from here."
        )
    } else if cfg!(target_os = "linux") {
        tr!(
            "It leaves the clipboard after a minute. A program that keeps a history of the clipboard may keep it."
        )
    } else {
        tr!("It leaves the clipboard after a minute.")
    }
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
        assert!(cx.update(|cx| copy("first", cx)));
        cx.executor().advance_clock(Duration::from_secs(40));
        assert!(cx.update(|cx| copy("second", cx)));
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
            assert!(copy("secret", cx));
            in_front(cx);
        });
        assert_eq!(there(cx).as_deref(), Some("secret"), "not yet");
        cx.update(|cx| {
            cx.default_global::<Last>().due = true;
            in_front(cx);
        });
        assert!(there(cx).is_none_or(|t| t.is_empty()));
    }

    /// Code review R2, S2: never in silence on the ordinary clipboard.
    #[gpui::test]
    fn what_cannot_be_marked_is_not_copied(cx: &mut TestAppContext) {
        let asked = std::cell::Cell::new(0);
        let none = |_: &str| {
            asked.set(asked.get() + 1);
            None
        };
        cx.write_to_clipboard(ClipboardItem::new_string("mine".into()));
        assert!(!cx.update(|cx| put("secret", Some(&none), cx)));
        assert_eq!(asked.get(), 2);
        assert_eq!(there(cx).as_deref(), Some("mine"));
        assert!(words(false) != words(true));
    }

    /// Code review R2, S3: a file that begins to copy is looked at by a person. Is it a password, a key, a code? Then
    /// [`copy`]. Else it is added here.
    #[test]
    fn who_copies_to_the_ordinary_clipboard() {
        const NO_SECRETS: &[&str] = &[
            "about.rs",
            "agents_page.rs",
            "cmd_history.rs",
            "compare_view.rs",
            "conn_details_view.rs",
            "copy_view.rs",
            "data_page.rs",
            "drafts.rs", // what may be a secret goes through `copy`
            "drop_terminal.rs",
            "editor_view.rs",
            "files_panel.rs",
            "help_view.rs",
            "hyperv_view.rs", // an address
            "keys_view.rs",
            "moba_passwords.rs",
            "nettools_speed.rs",
            "nettools_view.rs",
            "notices.rs",
            "offline.rs",
            "paste_upload.rs",
            "preview_view.rs",
            "rdp_view.rs",
            "replay_view.rs",
            "secure_input.rs",
            "select_text.rs",
            "servers_ssh.rs",
            "servers_stand.rs",
            "servers_syslog.rs",
            "session_editor.rs",
            "session_editor/code.rs", // only empties it
            "snippet_sheet.rs",       // a runbook
            "stock_view.rs",
            "tab_history.rs",
            "tab_menu_view.rs",
            "tab_window.rs",
            "teams_page.rs",
            "terminal_view.rs",
            "text_input.rs",
            "update_view.rs",
            "vnc_view.rs",      // its tests
            "vnc_view/clip.rs", // what the VNC server copied
            "web_open.rs",
            "web_tab.rs",
            "who_view.rs",
            "workspace.rs",
            "zmodem_card.rs",
        ];
        let src = std::path::PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/src"));
        let (mut found, mut folders) = (Vec::new(), vec![src.clone()]);
        while let Some(d) = folders.pop() {
            for e in std::fs::read_dir(&d).expect("src").flatten() {
                let path = e.path();
                // Under `src`, so that a file of the same name in another folder is a file of its own.
                let name = path.strip_prefix(&src).expect("src").to_string_lossy();
                let name = name.replace('\\', "/");
                if path.is_dir() {
                    folders.push(path);
                } else if name.ends_with(".rs")
                    && !name.ends_with("_tests.rs")
                    && name != "secret_copy.rs"
                    && std::fs::read_to_string(&path)
                        .expect("source")
                        .contains("write_to_clipboard(")
                {
                    found.push(name);
                }
            }
        }
        found.sort();
        assert_eq!(found, NO_SECRETS);
    }

    #[gpui::test]
    fn what_the_person_copied_later_stays(cx: &mut TestAppContext) {
        cx.update(|cx| {
            assert!(copy("secret", cx));
            cx.write_to_clipboard(ClipboardItem::new_string("mine".into()));
            take_back(cx);
        });
        assert_eq!(there(cx).as_deref(), Some("mine"));
    }
}
