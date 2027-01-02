//! The system's dialogs for a file or a folder. They are windows of the system: MyXterm's lock (APP-110) can't cover one that
//! is open, and whoever passes by could choose a memory stick in it. So an answer counts only if MyXterm didn't lock
//! between the question and the answer, and no guest had control of this computer (SRV-102);
//! otherwise it is as if the dialog had been closed, and that is said later.
//!
//! Every such question goes through here (a test looks for others).

use crate::share_lock;
use crate::workspace::app_lock;
use futures::channel::oneshot::{Receiver, channel};
use gpui::{App, PathPromptOptions, Result};
use std::path::{Path, PathBuf};

/// As GPUI's: `None` when nothing was chosen.
pub(crate) type Answer<T> = Receiver<Result<Option<T>>>;

/// "Open": files or folders that exist.
pub(crate) fn open_paths(options: PathPromptOptions, cx: &App) -> Answer<Vec<PathBuf>> {
    guarded(cx.prompt_for_paths(options), cx)
}

/// "Save as": a name in `folder`.
pub(crate) fn save_path(folder: &Path, name: Option<&str>, cx: &App) -> Answer<PathBuf> {
    guarded(cx.prompt_for_new_path(folder, name), cx)
}

fn guarded<T: 'static>(asked: Answer<T>, cx: &App) -> Answer<T> {
    let (since, guests) = (app_lock::since(), share_lock::since());
    let (tell, told) = channel();
    cx.spawn(async move |cx| {
        // The dialog is gone without an answer: so is `tell`.
        let Ok(answer) = asked.await else { return };
        let used = match answer {
            Ok(Some(_)) if !since.unlocked() => {
                cx.update(app_lock::say_dropped);
                Ok(None)
            }
            Ok(Some(_)) if !guests.nobody() => {
                cx.update(share_lock::say_dropped);
                Ok(None)
            }
            answer => answer,
        };
        let _ = tell.send(used);
    })
    .detach();
    told
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use gpui::TestAppContext;

    /// Every source file of this program: its path inside `src`, with `/`, and its text.
    pub(crate) fn sources() -> Vec<(String, String)> {
        let root = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/src"));
        let (mut folders, mut found) = (vec![root.to_path_buf()], Vec::new());
        while let Some(d) = folders.pop() {
            for f in std::fs::read_dir(d).expect("a folder") {
                let p = f.expect("entry").path();
                if p.is_dir() {
                    folders.push(p);
                } else if p.extension().is_some_and(|e| e == "rs") {
                    let name = p.strip_prefix(root).expect("inside").to_string_lossy();
                    let text = std::fs::read_to_string(&p).expect("text");
                    found.push((name.replace('\\', "/"), text));
                }
            }
        }
        found.sort();
        assert!(found.len() > 100, "found them");
        found
    }

    #[gpui::test]
    fn an_answer_from_behind_the_lock_is_none(cx: &mut TestAppContext) {
        let ask = |cx: &mut TestAppContext| {
            cx.update(|cx| save_path(Path::new("/"), Some("output.txt"), cx))
        };
        let choose = |cx: &mut TestAppContext| {
            cx.simulate_new_path_selection(|_| Some("/stick/output.txt".into()));
            cx.run_until_parked();
        };
        let got = |mut a: Answer<PathBuf>| {
            let a = a.try_recv().expect("not cancelled").expect("answered");
            a.expect("no error")
        };
        let a = ask(cx);
        choose(cx);
        assert_eq!(got(a), Some("/stick/output.txt".into()));

        // Chosen while it is locked, and chosen after somebody unlocked it: the dialog is from before.
        for unlocked_again in [false, true] {
            let a = ask(cx);
            app_lock::set_locked_for_test(true);
            if unlocked_again {
                app_lock::set_locked_for_test(false);
            }
            choose(cx);
            assert_eq!(got(a), None, "{unlocked_again}");
            app_lock::set_locked_for_test(false);
        }
        let a = ask(cx);
        choose(cx);
        assert!(got(a).is_some(), "the next one counts");
    }

    /// Code review of 2 January 2027, S3: an open "Upload" would send the file that a guest chose.
    #[gpui::test]
    fn an_answer_from_a_guest_is_none(cx: &mut TestAppContext) {
        for over in [false, true] {
            let mut a = cx.update(|cx| save_path(Path::new("/"), Some("output.txt"), cx));
            cx.update(|cx| share_lock::set(true, cx));
            if over {
                cx.update(|cx| share_lock::set(false, cx));
            }
            cx.simulate_new_path_selection(|_| Some("/home/output.txt".into()));
            cx.run_until_parked();
            let got = a.try_recv().expect("not cancelled").expect("answered");
            assert_eq!(got.expect("no error"), None, "{over}");
            cx.update(|cx| share_lock::set(false, cx));
        }
    }

    /// A question of the system that doesn't go through here could be answered behind the lock.
    #[test]
    fn nobody_else_asks_with_the_systems_dialogs() {
        let mut other = Vec::new();
        for (name, text) in sources() {
            // l10n: not-ui names of functions
            for call in [".prompt_for_paths(", ".prompt_for_new_path("] {
                if name != "system_dialog.rs" && text.contains(call) {
                    other.push((name.clone(), call));
                }
            }
        }
        assert_eq!(other, []);
    }
}
