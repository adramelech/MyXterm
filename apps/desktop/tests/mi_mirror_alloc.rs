//! Issue #342 (PR A1, MULTI_HOST_SPLIT.md §8): the multi-input mirror finds its receivers without allocating. The
//! workspace calls `multi_input::receivers` for every keystroke typed in a member pane; the list is inline (a tab holds
//! at most `MAX` panes), so a full tab of members costs no allocation, at any typing rate.
//!
//! What still allocates per keystroke, outside this check (Fable's review, NOTE Q11): the event that carries the
//! bytes from the view and each receiver's owned write to its PTY or channel.

#[global_allocator]
static GLOBAL: myxterm_alloc_count::Counting = myxterm_alloc_count::Counting;

// The pure module, compiled on its own: it depends on std and smallvec only.
#[allow(dead_code)]
#[path = "../src/multi_input.rs"]
mod multi_input;

use multi_input::{Broadcast, Guard, Live, MAX, Member, Why, at_start, receivers};
use std::hint::black_box;

#[test]
fn finding_the_receivers_allocates_nothing() {
    let mut serial = myxterm_alloc_count::serial();
    let member = at_start(Guard::None, Live::Yes);
    assert!(member.is_in());
    let mut members = [member; MAX];
    members[3] = Member::out(Why::Prod);
    members[5] = Member::out(Why::New);
    // Warm-up, and the result is what the workspace delivers to.
    let got = receivers(Broadcast::On, 0, members);
    let all_others: Vec<usize> = (1..MAX).filter(|i| ![3, 5].contains(i)).collect();
    assert_eq!(&got[..], &all_others[..]);
    let n = myxterm_alloc_count::count(&mut serial, || {
        for from in 0..1000 {
            let got = receivers(
                black_box(Broadcast::On),
                black_box(from % MAX),
                black_box(members).iter().copied(),
            );
            black_box(got);
        }
    });
    assert!(n.is_zero(), "receivers: {n}");
    // The negative control: the Vec it replaced allocates on every keystroke.
    let n = myxterm_alloc_count::count(&mut serial, || {
        let v: Vec<usize> = black_box(&members)
            .iter()
            .enumerate()
            .filter(|(i, m)| *i != 0 && m.is_in())
            .map(|(i, _)| i)
            .collect();
        black_box(v);
    });
    assert!(n.total() >= 1, "a Vec of receivers allocates: {n}");
}
