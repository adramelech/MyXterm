//! "Tell me when it appears" (AUTO-101): connects the user's words with every session's output. What is looked for and how
//! is in `myxterm-output-watch`; what an alert does is in `pane_alerts.rs`.

use myxterm_output_watch::{Watcher, Word, Words};
use myxterm_terminal::Session;
use std::sync::{Arc, LazyLock};

/// One list for all sessions.
static WORDS: LazyLock<Arc<Words>> = LazyLock::new(Arc::default);

pub(crate) fn set(words: Vec<Word>) {
    WORDS.set(words);
}

/// Every session is watched from its first byte: a word can be added while it runs. Local shells on Windows can't be.
pub(super) fn watch(session: &Session) {
    let slot = session.alerts().clone();
    let found = move |word: &Arc<str>, line: &str| slot.put_found(word, line);
    let mut w = Watcher::new(WORDS.clone(), Box::new(found));
    session.set_output_watch(Box::new(move |bytes| w.observe(bytes)));
}

#[cfg(test)]
mod tests {
    use super::super::scrollbar_tests::{pane_fed, settle};
    use super::super::{TerminalEvent, TerminalView};
    use super::*;
    use gpui::{Entity, TestAppContext, VisualTestContext};
    use myxterm_terminal::alerts::Alert;
    use std::cell::RefCell;
    use std::io::Write as _;
    use std::rc::Rc;

    fn alerts(term: &Entity<TerminalView>, cx: &mut VisualTestContext) -> Rc<RefCell<Vec<Alert>>> {
        let got = Rc::new(RefCell::new(Vec::new()));
        let g = got.clone();
        cx.update(|_, cx| {
            cx.subscribe(term, move |_, e: &TerminalEvent, _| {
                if let TerminalEvent::Alert(a) = e {
                    g.borrow_mut().push(a.clone());
                }
            })
            .detach();
        });
        got
    }

    #[gpui::test]
    fn a_word_added_while_a_session_runs_is_found(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let (term, _wire, mut feed, cx) = pane_fed(cx, b"Link down\r\n");
        let got = alerts(&term, cx);
        settle(cx);
        let rule = myxterm_highlight::Rule::own(myxterm_highlight::Role::Error, "link down", false);
        let word = Word {
            text: "link down".into(),
            rule: rule.expect("a rule"),
        };
        set(vec![word]);
        feed.write_all(b"all good\r\nport 7: \x1b[31mLink\x1b[0m down\r\n")
            .expect("feed");
        settle(cx);
        let found = Alert::Found {
            word: "link down".into(),
            line: "port 7: Link down".into(),
        };
        assert_eq!(*got.borrow(), [found]);
    }
}
