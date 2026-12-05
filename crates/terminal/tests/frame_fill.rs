//! What a row looks like and when a kept frame changes it, checked against hand-written expectations (the
//! differential test compares two fills that share their row code, so it can't see a mistake in that code). Also the
//! frame's contract with the output notice: `snapshot_into` never takes it.

mod support;

use myxterm_terminal::{ExitStatus, Palette, SearchOptions, Snapshot};
use std::sync::atomic::Ordering;
use support::Mem;

#[test]
fn a_find_match_wrapped_over_two_rows_is_highlighted_on_both() {
    let mut m = Mem::open(20, 5);
    // 17 x then "needle": "nee" ends row 0, "dle" starts row 1 (soft wrap).
    m.write(format!("{}needle", "x".repeat(17)).as_bytes());
    m.session
        .find("needle", SearchOptions::default())
        .expect("find");
    let palette = Palette::default();
    let mut snap = Snapshot::default();
    m.session.snapshot_into(&palette, &mut snap);
    let highlighted = |row: usize| -> String {
        let line = &snap.lines[row];
        let mut out = String::new();
        let mut at = 0;
        for run in &line.runs {
            if run.bg == Some(palette.search_current) || run.bg == Some(palette.search_match) {
                out.push_str(&line.text[at..at + run.len]);
            }
            at += run.len;
        }
        out
    };
    assert_eq!(highlighted(0), "nee");
    assert_eq!(highlighted(1), "dle");
    // And the fresh build agrees.
    let fresh = m.session.snapshot(&palette);
    assert!(fresh.lines[0].same_content(&snap.lines[0]));
    assert!(fresh.lines[1].same_content(&snap.lines[1]));
}

#[test]
fn a_wide_character_that_wraps_leaves_a_blank_at_the_margin() {
    let mut m = Mem::open(10, 3);
    // Nine cells, then a wide character that doesn't fit in the last one: it goes to the next row.
    m.write("123456789漢".as_bytes());
    let mut snap = Snapshot::default();
    m.session.snapshot_into(&Palette::default(), &mut snap);
    assert_eq!(
        snap.lines[0].text, "123456789 ",
        "the margin cell shows as a blank"
    );
    assert!(snap.lines[1].text.starts_with('漢'));
    // The wide character takes two cells: 漢 + 8 blanks fill the 10 columns.
    assert_eq!(snap.lines[1].text.chars().count(), 9);
    // Overwriting it clears the margin flag in row 0 without damaging row 0: the row must not change.
    m.write(b"\x1b[2;1Hab");
    let before = snap.lines[0].version;
    m.session.snapshot_into(&Palette::default(), &mut snap);
    assert_eq!(snap.lines[0].text, "123456789 ");
    assert_eq!(snap.lines[0].version, before);
    assert!(snap.lines[1].text.starts_with("ab"));
}

/// OSC 133 D records the exit status in the prompt row's first cell, a write alacritty doesn't see as damage. The
/// next frame still shows it: that row, and only that row, changes.
#[test]
fn a_mark_written_to_a_row_without_other_output_changes_that_row() {
    let mut m = Mem::open(40, 6);
    m.write(b"\x1b]133;A\x07$ \x1b]133;B\x07make\r\n\x1b]133;C\x07built\r\n");
    let palette = Palette::default();
    let mut snap = Snapshot::default();
    m.session.snapshot_into(&palette, &mut snap);
    m.session.snapshot_into(&palette, &mut snap);
    assert!(snap.lines[0].mark.prompt);
    assert_eq!(snap.lines[0].mark.exit, None);
    let before: Vec<u64> = snap.lines.iter().map(|l| l.version).collect();
    // Only the mark: the cursor stays where it is, no cell text changes.
    m.write(b"\x1b]133;D;2\x07");
    let s = m.session.snapshot_into(&palette, &mut snap);
    assert_eq!(snap.lines[0].mark.exit, Some(ExitStatus::Code(2)));
    assert_ne!(snap.lines[0].version, before[0], "the prompt row is new");
    assert_eq!(s.changed, 1, "{s:?}");
    for (row, line) in snap.lines.iter().enumerate().skip(1) {
        assert_eq!(line.version, before[row], "row {row} kept its version");
    }
    // A prompt mark on a row that already has text (OSC 133 A after output on the same row).
    m.write(b"text\x1b]133;A\x07");
    m.session.snapshot_into(&palette, &mut snap);
    let fresh = m.session.snapshot(&palette);
    for (a, b) in snap.lines.iter().zip(&fresh.lines) {
        assert!(a.same_content(b));
    }
}

/// Output parsed after the frame took the output notice (`take_damage`) but before it read the screen wakes the
/// view again: `snapshot_into` leaves the notice alone, so no output is ever neither drawn nor announced.
#[test]
fn snapshot_into_never_takes_the_output_notice() {
    let mut m = Mem::open(40, 6);
    let palette = Palette::default();
    let mut snap = Snapshot::default();
    let notices = m.damage_notices.clone();
    let notices = move || notices.load(Ordering::SeqCst);
    m.write(b"a");
    assert_eq!(notices(), 1);
    // A frame: take the notice, then (output arrives) read the screen.
    assert!(m.session.take_damage());
    m.write(b"b");
    assert_eq!(notices(), 2, "re-armed by take_damage");
    m.session.snapshot_into(&palette, &mut snap);
    // The notice is still pending: more output sends nothing new, and the next frame finds it.
    m.write(b"c");
    assert_eq!(notices(), 2);
    assert!(
        m.session.take_damage(),
        "snapshot_into left the notice for the next frame"
    );
    m.session.snapshot_into(&palette, &mut snap);
    assert!(snap.lines[0].text.starts_with("abc"));
    // Nothing pending after it was taken, however many frames are read.
    m.session.snapshot_into(&palette, &mut snap);
    assert!(!m.session.take_damage());
    m.write(b"d");
    assert_eq!(notices(), 3);
}
