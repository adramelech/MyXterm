//! Counting-allocator check of the output watch on the read path (ENGINEERING_RULES §4): output without a hit costs no
//! allocation, watched or not.

use myxterm_highlight::{Role, Rule};
use myxterm_output_watch::{Watcher, Word, Words};
use std::sync::Arc;

#[global_allocator]
static GLOBAL: myxterm_alloc_count::Counting = myxterm_alloc_count::Counting;

#[test]
fn watching_allocates_nothing_in_steady_state() {
    let mut s = myxterm_alloc_count::serial();
    let words = Arc::new(Words::default());
    let mut w = Watcher::new(words.clone(), Box::new(|_, _| panic!("no such line")));
    let chunk = b"\x1b[01;34mprojects\x1b[0m  \x1b[32mrun.sh\x1b[0m  notes.txt\r\n".repeat(64);
    let word = |text: &str, pattern| Word {
        text: text.into(),
        rule: Rule::own(Role::Error, text, pattern).expect("a rule"),
    };
    for watched in [
        vec![],
        vec![word("link down", false), word(r"port \d+ failed", true)],
    ] {
        let n = watched.len();
        words.set(watched);
        // The line buffer and the pattern's own workspace grow once.
        (0..50).for_each(|_| w.observe(&chunk));
        let got = myxterm_alloc_count::count(&mut s, || {
            (0..200).for_each(|_| w.observe(&chunk));
        });
        assert_eq!(got.total(), 0, "{n} words: {got:?}");
    }
}
