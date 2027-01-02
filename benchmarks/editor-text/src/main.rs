//! What the text of the built-in editor costs on the window's thread (EDIT-001).
//!
//! Two files, both as large as can be edited: `long` has 500,000 lines of a configuration, `hostile` 260 lines of 20,000
//! bytes each, where every key on the first line may open or close a comment over all of them. Timed is what a key does
//! while "Find" is open and the text is coloured:
//! - `key`: the change itself, the colours and the hits right behind it, which are all that a key waits for;
//! - `slice`: one more piece of the colours and of the hits: they are done between the frames;
//! - `line`: the colours of one line, as a frame needs them for each line on the screen;
//! - `bytes`: the whole file as bytes, once per save.
//!
//! Budgets (docs/performance/PERFORMANCE_BUDGET.md, "Editor"): key p99 ≤ 4 ms, slice p99 ≤ 4 ms, bytes ≤ 16 ms.
//! Run: `cargo run --profile fast -p editor-text`.

use myxterm_editor::{Buffer, Colours, Hits, Language, Pos, Query};
use std::time::{Duration, Instant};

/// As the editor's view does.
const SLICE: usize = 256 << 10;
const RUNS: usize = 400;

fn report(what: &str, mut t: Vec<Duration>, budget: Duration) -> bool {
    t.sort();
    let at = |p: usize| t[(t.len() * p / 100).min(t.len() - 1)];
    let ok = at(99) <= budget;
    println!(
        "{what:<16} p50 {:>9.1?}  p99 {:>9.1?}  max {:>9.1?}  budget {budget:?} {}",
        at(50),
        at(99),
        at(100),
        if ok { "ok" } else { "OVER" }
    );
    ok
}

fn main() {
    let long = "a = 1 # b\n".repeat(499_999);
    let mut wide = "x = \"1\" / 2 + 3 ; ".repeat(1100);
    wide.truncate(19_900);
    let hostile = format!("{wide}\n").repeat(260);
    let mut ok = true;
    let ms = Duration::from_millis;
    for (name, text, language) in [
        ("long", long, Language::Conf),
        ("hostile", hostile, Language::C),
    ] {
        let mut b = Buffer::open(text.as_bytes()).expect("a text");
        let lines = (0..b.lines()).map(|l| b.line(l));
        let mut colours = Colours::new(language, lines);
        let mut hits = Hits::new(Query::new("1", false).expect("a query"));
        while !hits.go_on(&b, SLICE) {}
        let (mut keys, mut slices, mut drawn, mut bytes) = (vec![], vec![], vec![], vec![]);
        for i in 0..RUNS {
            // Opens and closes a comment over everything.
            b.go_to(Pos::new(0, 0), false);
            let t = Instant::now();
            match i % 4 {
                0 => b.type_text("/").expect("room"),
                1 => b.type_text("*").expect("room"),
                _ => {
                    b.undo();
                }
            }
            if i % 4 == 0 {
                b.go_to(Pos::new(0, 1), false);
            }
            let now = b.take_changed();
            if let Some(now) = now {
                colours.changed(now, |l| b.line(l));
                hits.changed(now, &b);
            }
            keys.push(t.elapsed());
            let t = Instant::now();
            colours.go_on(SLICE, |l| b.line(l));
            slices.push(t.elapsed());
            let t = Instant::now();
            std::hint::black_box(colours.of(b.lines() / 2, b.line(b.lines() / 2)));
            drawn.push(t.elapsed());
        }
        let mut hits = Hits::new(Query::new("1", false).expect("a query"));
        loop {
            let t = Instant::now();
            let done = hits.go_on(&b, SLICE);
            slices.push(t.elapsed());
            if done {
                break;
            }
        }
        for _ in 0..40 {
            let t = Instant::now();
            std::hint::black_box(b.bytes());
            bytes.push(t.elapsed());
        }
        ok &= report(&format!("{name} key"), keys, ms(4));
        ok &= report(&format!("{name} slice"), slices, ms(4));
        ok &= report(&format!("{name} line"), drawn, ms(1));
        ok &= report(&format!("{name} bytes"), bytes, ms(16));
    }
    if !ok {
        std::process::exit(1);
    }
}
