//! Long lines without wrapping (TERM-146): what the joined view shows, and that everything that names a place on the
//! screen means the same cell in it. Real sessions fed from memory.

mod mem;

use mem::{Mem, size};
use myxterm_terminal::export::Scope;
use myxterm_terminal::{CellSide, Palette, SearchOptions, SelectKind, Session, Snapshot};

fn snap(s: &Session) -> Snapshot {
    s.snapshot(&Palette::default())
}

/// The screen without the blanks at the ends.
fn screen(s: &Session) -> Vec<String> {
    let snap = snap(s);
    assert_eq!(snap.lines.len(), usize::from(snap.rows));
    let mut lines: Vec<String> = (snap.lines.iter())
        .map(|l| l.text.trim_end().to_string())
        .collect();
    while lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }
    lines
}

fn place(s: &Session) -> (usize, usize) {
    let p = s.sideways().expect("lines are joined");
    (p.offset, p.total)
}

/// `n` cells that tell where they are: `name:0010..0020..`.
fn long(name: &str, n: usize) -> String {
    let mut out = format!("{name}:");
    while out.len() < n {
        let at = out.len().div_ceil(10) * 10;
        while out.len() < at {
            out.push('.');
        }
        out += &format!("{at:04}");
    }
    out.truncate(n);
    out
}

fn on(cols: u16, rows: u16) -> Mem {
    let m = Mem::open(cols, rows);
    m.session.set_long_lines(true);
    m
}

fn selected(s: &Session) -> Vec<String> {
    (snap(s).lines.iter())
        .filter_map(|l| {
            let mut at = 0;
            let mut out = String::new();
            for r in &l.runs {
                if r.selected {
                    out += &l.text[at..at + r.len];
                }
                at += r.len;
            }
            (!out.is_empty()).then_some(out)
        })
        .collect()
}

#[test]
fn a_wrapped_line_is_one_line_and_the_view_moves_sideways() {
    let mut m = on(20, 5);
    let a = long("a", 75);
    m.write(format!("{a}\r\nshort\r\n$ "));
    assert_eq!(screen(&m.session), [&a[..20], "short", "$"]);
    assert_eq!(place(&m.session), (0, 75));
    assert!(m.session.scroll_sideways(30));
    assert_eq!(screen(&m.session), [&a[30..50], "", ""][..1]);
    // To the end of the longest line in view, not past it.
    assert!(m.session.scroll_sideways(1000));
    assert_eq!(place(&m.session), (55, 75));
    assert_eq!(screen(&m.session), [&a[55..]]);
    assert!(!m.session.scroll_sideways(1));
    assert!(m.session.scroll_sideways(-1000));
    assert_eq!(place(&m.session), (0, 75));
    // The program still has 20 columns.
    assert_eq!(m.session.size(), size(20, 5));
    m.session.set_long_lines(false);
    let s = snap(&m.session);
    assert_eq!(s.lines[2].text.trim_end(), &a[60..]);
    assert_eq!(s.sideways, None);
}

#[test]
fn the_screen_is_filled_from_the_scrollback() {
    let mut m = on(20, 5);
    let lines: Vec<String> = (0..12).map(|i| long(&format!("l{i}"), 70)).collect();
    m.write(lines.join("\r\n"));
    let want: Vec<&str> = lines[7..].iter().map(|l| &l[..20]).collect();
    assert_eq!(screen(&m.session), want);
    // Nothing more than what is above it can be scrolled to.
    assert_eq!(m.session.scroll_position(), (0, 12 * 4 - 5 * 4));
    m.session.scroll(1);
    assert_eq!(screen(&m.session)[0], lines[6][..20]);
    m.session.scroll(100);
    assert_eq!(screen(&m.session)[0], lines[0][..20]);
    assert_eq!(m.session.scroll_position(), (28, 28));
    m.session.scroll(-1);
    assert_eq!(screen(&m.session)[0], lines[1][..20]);
    m.session.scroll(-100);
    assert_eq!(screen(&m.session), want);
    // The scrollbar's thumb.
    m.session.scroll_to_offset(9);
    assert_eq!(screen(&m.session)[0], lines[4][..20]);
    m.session.scroll_to_offset(0);
    assert_eq!(screen(&m.session), want);
}

#[test]
fn output_leaves_a_scrolled_view_where_it_is() {
    let mut m = on(20, 5);
    for i in 0..30 {
        m.write(format!("{}\r\n", long(&format!("l{i}"), 50)));
    }
    m.session.scroll(7);
    m.session.scroll_sideways(12);
    let (before, at) = (screen(&m.session), place(&m.session));
    for i in 0..30 {
        m.write(format!("{}\r\n", long(&format!("m{i}"), 30 + i)));
        assert_eq!(screen(&m.session), before);
        assert_eq!(place(&m.session), at);
    }
}

/// Typing over the edge, erasing back and the output that follows never push the lines above down.
#[test]
fn the_lines_above_stay_while_a_line_grows_and_shrinks() {
    for before in [0, 3, 40] {
        let mut m = on(20, 8);
        for i in 0..before {
            m.write(format!("{}\r\n", long(&format!("l{i}"), 45)));
        }
        m.write("$ ");
        let top = screen(&m.session);
        let above = top.len() - 1;
        for _ in 0..70 {
            m.write("x");
            assert_eq!(screen(&m.session)[..above], top[..above], "{before}");
        }
        for _ in 0..70 {
            m.write("\x08 \x08\x1b[K");
            assert_eq!(screen(&m.session)[..above], top[..above], "{before}");
        }
    }
}

#[test]
fn a_cleared_screen_stays_clear_until_it_is_full_again() {
    for clear in ["\x1b[H\x1b[2J", "\x1b[H\x1b[J"] {
        let mut m = on(20, 8);
        for i in 0..40 {
            m.write(format!("{}\r\n", long(&format!("l{i}"), 45)));
        }
        assert_eq!(screen(&m.session).len(), 7);
        m.write(format!("{clear}$ "));
        assert_eq!(screen(&m.session), ["$"]);
        // Six lines of three rows: more rows than the screen has, all in view, the first one still at the top.
        for i in 0..6 {
            m.write(format!("\r\n{}", long(&format!("n{i}"), 45)));
            let now = screen(&m.session);
            assert_eq!(now[0], "$");
            assert_eq!(now.len(), i + 2);
        }
        m.write("\r\nend\r\n$ ");
        assert_eq!(screen(&m.session)[0], long("n0", 45)[..20]);
    }
}

#[test]
fn a_full_scrollback_changes_nothing_about_it() {
    let mut m = on(20, 8);
    m.write("filler\r\n".repeat(myxterm_terminal::SCROLLBACK_LINES + 20));
    for i in 0..30 {
        m.write(format!("{}\r\n", long(&format!("l{i}"), 45)));
        assert_eq!(screen(&m.session).len(), 7);
    }
    m.write("$ ");
    let top = screen(&m.session);
    assert_eq!(top[0], long("l23", 45)[..20]);
    for _ in 0..70 {
        m.write("x");
        assert_eq!(screen(&m.session)[..7], top[..7]);
    }
    for _ in 0..70 {
        m.write("\x08 \x08\x1b[K");
        assert_eq!(screen(&m.session)[..7], top[..7]);
    }
    m.write("\x1b[H\x1b[2J$ ");
    assert_eq!(screen(&m.session), ["$"]);
}

#[test]
fn a_selection_is_the_text_under_the_pointer_and_is_copied_as_one_line() {
    let mut m = on(20, 6);
    let (a, b) = (long("a", 75), long("b", 50));
    m.write(format!("{a}\r\n{b}\r\nshort\r\n"));
    let s = &m.session;
    s.scroll_sideways(25);
    s.selection_start(5, 0, CellSide::Left, SelectKind::Simple);
    s.selection_update(9, 1, CellSide::Right);
    assert_eq!(selected(s), [&a[30..45], &b[25..35]]);
    assert_eq!(
        s.selection_text().unwrap(),
        format!("{}\n{}", &a[30..], &b[..35])
    );
    // Past the end of a line, and below the last one: up to the end.
    s.selection_start(0, 1, CellSide::Left, SelectKind::Simple);
    s.selection_update(19, 2, CellSide::Left);
    assert_eq!(s.selection_text().unwrap(), format!("{}\nshort", &b[25..]));
    s.selection_start(0, 0, CellSide::Left, SelectKind::Line);
    assert_eq!(s.selection_text().unwrap().trim_end(), a);
    s.selection_start(3, 0, CellSide::Left, SelectKind::Word);
    assert!(s.selection_text().unwrap().len() > 20);
    // The same cells once the lines wrap again.
    s.selection_start(5, 0, CellSide::Left, SelectKind::Simple);
    s.selection_update(9, 0, CellSide::Right);
    s.set_long_lines(false);
    assert_eq!(s.selection_text().unwrap(), &a[30..35]);
}

/// A column of a wide table.
#[test]
fn a_block_selection_takes_the_columns_of_the_joined_lines() {
    let mut m = on(20, 6);
    let lines: Vec<String> = (0..4).map(|i| long(&format!("r{i}"), 58)).collect();
    m.write(lines.join("\r\n"));
    m.write("\r\n");
    let s = &m.session;
    s.scroll_sideways(28);
    let want: Vec<&str> = lines[..3].iter().map(|l| &l[30..34]).collect();
    // All four ways to drag it.
    for (from, to) in [
        ((2, 0), (5, 2)),
        ((5, 2), (2, 0)),
        ((5, 0), (2, 2)),
        ((2, 2), (5, 0)),
    ] {
        s.selection_start(from.0, from.1, CellSide::Left, SelectKind::Block);
        assert_eq!(s.selection_text(), None, "a click selects nothing");
        assert!(selected(s).is_empty());
        s.selection_update(10, 1, CellSide::Left);
        s.selection_update(to.0, to.1, CellSide::Left);
        assert_eq!(selected(s), want, "{from:?} {to:?}");
        assert_eq!(s.selection_text().unwrap(), want.join("\n"));
    }
    // It goes with its lines.
    m.write("more\r\n".repeat(5));
    assert_eq!(m.session.selection_text().unwrap(), want.join("\n"));
    m.session.scroll(4);
    assert_eq!(selected(&m.session), want);
    m.session.set_long_lines(false);
    assert!(!m.session.has_selection());
}

#[test]
fn a_match_far_to_the_right_comes_into_sight() {
    let mut m = on(20, 5);
    for i in 0..30 {
        m.write(format!("{}needle{i}{}\r\n", long("x", 85), "-".repeat(20)));
    }
    let s = &m.session;
    let status = s.find("needle7", SearchOptions::default()).unwrap();
    assert_eq!(status.total, 1);
    let lines = snap(s).lines;
    assert_eq!(
        lines[0]
            .text
            .trim_start_matches(|c: char| c != 'n')
            .get(..7),
        Some("needle7")
    );
    let found = |s: &Session| {
        let p = Palette::default();
        let l = &s.snapshot(&p).lines[0];
        let mut at = 0;
        (l.runs.iter())
            .filter_map(|r| {
                at += r.len;
                (r.bg == Some(p.search_current)).then(|| l.text[at - r.len..at].to_string())
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(found(s), ["needle7"]);
    // One that is in sight at the first column goes back there.
    s.find("x:", SearchOptions::default()).unwrap();
    assert_eq!(place(s).0, 0);
}

#[test]
fn links_and_addresses_are_whole() {
    let mut m = on(20, 5);
    let url = "https://example.com/a/very/long/path/that/wraps?twice=1";
    m.write(format!(
        "{}\x1b]8;;{url}\x07{}\x1b]8;;\x07 tail\r\n",
        long("a", 35),
        long("link", 40)
    ));
    m.write(format!("{} {url} end\r\n", long("b", 30)));
    let s = &m.session;
    assert!(s.link_at(3, 0).is_none());
    s.scroll_sideways(30);
    assert!(s.link_at(4, 0).is_none());
    for col in [5, 12, 19] {
        let hit = s.link_at(col, 0).expect("a link");
        assert_eq!((hit.uri.as_str(), hit.row), (url, 0));
        assert_eq!(hit.text, long("link", 40));
        assert_eq!((hit.start_col, hit.end_col), (5, 19));
    }
    let links = s.visible_links();
    assert_eq!(links.len(), 1, "one link, not one a row");
    assert_eq!(links[0].text, long("link", 40));
    // An address that is cut by the edge of the pane is read whole.
    let (text, col) = s.long_line_at(8, 1).expect("a line");
    assert_eq!(text, format!("{} {url} end", long("b", 30)));
    assert_eq!(col, 38);
}

#[test]
fn prompts_come_to_the_top() {
    let mut m = on(20, 5);
    for i in 0..8 {
        m.write(format!(
            "\x1b]133;A\x07$ \x1b]133;B\x07cmd{i}\r\n\x1b]133;C\x07"
        ));
        m.write(format!("{}\r\n{}\r\n", long("o", 70), long("p", 50)));
        m.write(format!("\x1b]133;D;{}\x07", i % 2));
    }
    let s = &m.session;
    assert!(snap(s).lines.iter().any(|l| l.mark.prompt));
    // The live view starts with "$ cmd7"'s first line above it: each step goes to an earlier prompt.
    let mut seen = Vec::new();
    while s.jump_prompt(true) {
        let l = &snap(s).lines[0];
        assert!(l.mark.prompt);
        seen.push(l.text.trim_end().to_string());
    }
    assert_eq!(seen.first().map(String::as_str), Some("$ cmd6"));
    assert_eq!(seen.last().map(String::as_str), Some("$ cmd0"));
    assert_eq!(seen.len(), 7);
    s.scroll_sideways(30);
    assert!(s.jump_prompt(false));
    assert_eq!(snap(s).lines[0].text.trim_end(), "$ cmd1");
    while s.jump_prompt(false) {}
    assert_eq!(s.scroll_position().0, 0);
}

#[test]
fn every_line_has_its_own_time() {
    let mut m = on(30, 5);
    m.session.set_line_times(true);
    for i in 0..9 {
        m.write(format!("{}\r\n", long(&format!("l{i}"), 100)));
    }
    let lines = snap(&m.session).lines;
    assert!(
        lines[..4]
            .iter()
            .all(|l| l.time.ms.is_some() && !l.time.continues)
    );
    m.session
        .selection_start(2, 0, CellSide::Left, SelectKind::Block);
    m.session.selection_update(4, 1, CellSide::Left);
    let text = m.session.selection_text_with_times(&|_| "T ".into(), "- ");
    assert_eq!(text.as_deref(), Some("T :..\nT :.."));
}

#[test]
fn the_cursor_stays_in_sight_while_a_line_is_typed() {
    let mut m = on(20, 5);
    m.write("$ ");
    let mut seen = 0;
    for i in 0..90 {
        m.session.scroll_to_bottom(); // every key does
        m.write(format!("{}", i % 10));
        let c = snap(&m.session).cursor.expect("a cursor");
        assert!(c.visible && c.row == 0, "{i}");
        let at = place(&m.session).0 + usize::from(c.col);
        assert_eq!(at, 3 + i);
        seen = seen.max(place(&m.session).0);
    }
    assert!(seen >= 70);
    // Back to its start (Ctrl+A).
    m.write("\x1b[4A\r");
    let c = snap(&m.session).cursor.unwrap();
    assert_eq!((c.col, c.visible, place(&m.session).0), (0, true, 0));
    m.write("\x1b[4B\x1b[10C");
    assert!(snap(&m.session).cursor.unwrap().visible);
    // The user looks elsewhere: the view stays there, and the input method's place is inside the pane.
    m.session.scroll_sideways(-1000);
    let c = snap(&m.session).cursor.unwrap();
    assert_eq!((c.col, c.visible, place(&m.session).0), (19, false, 0));
    m.session.follow_cursor();
    assert!(snap(&m.session).cursor.unwrap().visible);
    // Enter: the output is read from its first column.
    m.session.write(&b"\r"[..]);
    assert_eq!(place(&m.session).0, 0);
    m.write(format!("\r\n{}", long("out", 70)));
    assert_eq!(place(&m.session).0, 0);
    // Without it too, once the cursor is on another line (a pager's space).
    m.session.scroll_to_bottom();
    assert!(place(&m.session).0 > 0);
    m.write(format!("\r\n{}", long("out", 70)));
    assert_eq!(place(&m.session).0, 0);
}

#[test]
fn full_screen_programs_and_the_mouse_get_the_plain_grid() {
    for (enter, leave) in [
        ("\x1b[?1049h", "\x1b[?1049l"),
        ("\x1b[?1000h", "\x1b[?1000l"),
    ] {
        let mut m = on(20, 5);
        let a = long("a", 75);
        m.write(format!("{a}\r\n"));
        m.session.scroll_sideways(20);
        let joined = screen(&m.session);
        m.write(enter);
        assert_eq!(m.session.sideways(), None);
        assert!(!m.session.scroll_sideways(5));
        assert!(m.session.long_lines(), "the switch stays on");
        if enter.contains("1000") {
            assert_eq!(screen(&m.session)[1], a[20..40]);
        }
        let hit = m.session.long_line_at(0, 0);
        assert!(hit.is_none());
        m.write(leave);
        assert_eq!(screen(&m.session), joined);
        assert_eq!(place(&m.session).0, 20);
    }
}

#[test]
fn wide_characters_at_the_edge_leave_no_gap() {
    // 19 columns: every row ends with a filler.
    let mut m = on(19, 5);
    let text = "漢字かな交じり文テスト長い行".repeat(3);
    m.write(format!("{text}\r\n"));
    assert_eq!(place(&m.session), (0, 84));
    let mut seen = String::new();
    for _ in 0..3 {
        seen += &snap(&m.session).lines[0].text;
        m.session.scroll_sideways(18);
        // An even place: whole characters, the last column shows half of one.
        assert_eq!(place(&m.session).0 % 2, 0);
    }
    assert!(seen.starts_with(&text.chars().take(9).collect::<String>()));
    assert!(seen.contains(&text.chars().skip(9).take(9).collect::<String>()));
    m.session.scroll_sideways(-1000);
    // Cut in half on the left: a blank.
    m.session.scroll_sideways(1);
    let line = &snap(&m.session).lines[0].text;
    let want: String = text.chars().skip(1).take(9).collect();
    assert_eq!(*line, format!(" {want}"));
    // Every cell of the view is the one that is copied.
    m.session
        .selection_start(1, 0, CellSide::Left, SelectKind::Simple);
    m.session.selection_update(18, 0, CellSide::Right);
    assert_eq!(m.session.selection_text().unwrap(), want);
}

#[test]
fn trailing_blanks_count_for_nothing() {
    let mut m = on(20, 5);
    m.write(format!("{}{}\r\nx", long("a", 45), " ".repeat(60)));
    assert_eq!(
        place(&m.session),
        (0, 100),
        "written blanks wrap, those of the last row end it"
    );
    let mut m = on(20, 5);
    m.write(format!("{}{}\r\nx", long("a", 15), " ".repeat(5)));
    assert_eq!(place(&m.session), (0, 15));
}

#[test]
fn a_resize_keeps_the_line_at_the_top() {
    let mut m = on(40, 8);
    for i in 0..60 {
        m.write(format!("{}\r\n", long(&format!("l{i}"), 20 + i * 3)));
    }
    m.write("$ ");
    let live = |s: &Session| {
        screen(s)
            .iter()
            .map(|l| l.chars().take(2).collect::<String>())
            .collect::<Vec<_>>()
    };
    let now = live(&m.session);
    assert_eq!(now.len(), 8);
    for cols in [25, 60, 13, 200, 40] {
        m.session.resize(size(cols, 8));
        assert_eq!(live(&m.session), now, "live, {cols} columns");
    }
    m.session.scroll(20);
    let top = screen(&m.session)[0][..5].to_string();
    assert!(top.starts_with("l33"), "{top}");
    for (cols, rows) in [(25, 8), (60, 8), (13, 5), (200, 12), (40, 8)] {
        m.session.resize(size(cols, rows));
        assert_eq!(
            screen(&m.session)[0][..5],
            top,
            "scrolled back, {cols} x {rows}"
        );
    }
    // A screen that isn't full stays at its top.
    let mut m = on(40, 8);
    m.write(format!("{}\r\n$ ", long("only", 90)));
    for cols in [25, 60, 13, 200, 40] {
        m.session.resize(size(cols, 8));
        assert_eq!(live(&m.session), ["on", "$"], "{cols}");
    }
}

/// "Save visible screen": the lines that are shown, whole.
#[test]
fn the_saved_screen_is_the_one_that_is_shown() {
    let mut m = on(20, 5);
    let lines: Vec<String> = (0..12).map(|i| long(&format!("l{i}"), 70)).collect();
    m.write(lines.join("\r\n"));
    m.session.scroll(2);
    let saved = (m.session.capture_source()).capture(Scope::Screen, &Palette::default());
    let mut out = Vec::new();
    saved.write_text(&mut out).unwrap();
    let out = String::from_utf8(out).unwrap();
    assert_eq!(out.lines().collect::<Vec<_>>(), lines[5..10]);
}

/// One line without an end: shown in pieces, so a frame never walks the scrollback.
#[test]
fn an_endless_line_is_shown_in_pieces() {
    let mut m = on(20, 5);
    let a = long("a", 20 * 1000);
    m.write(format!("start\r\n{a}\r\nend"));
    assert!(place(&m.session).1 < 2 * 256 * 20);
    let (offset, history) = m.session.scroll_position();
    assert_eq!(offset, 0);
    m.session.scroll(1000);
    assert_eq!(m.session.scroll_position(), (history, history));
    assert_eq!(screen(&m.session)[..2], ["start", &a[..20]]);
    // Nothing is lost between the pieces, and a copy is the whole line.
    let mut rows = 0;
    for l in 1..4 {
        if let Some((text, _)) = m.session.long_line_at(0, l) {
            assert_eq!(text, a[rows..rows + text.len()]);
            rows += text.len();
        }
    }
    assert_eq!(rows, a.len());
    m.session
        .selection_start(0, 1, CellSide::Left, SelectKind::Line);
    assert_eq!(m.session.selection_text().unwrap().trim_end(), a);
}

/// Output of every shape while every reader of the view runs: no panic, never a view outside the grid.
#[test]
fn any_output_keeps_the_view_inside_the_grid() {
    let mut seed = 7u64;
    let mut next = |n: usize| {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (seed >> 33) as usize % n
    };
    let mut m = on(17, 6);
    for _ in 0..1500 {
        let what = match next(14) {
            0 => "\x1b[2J".to_string(),
            1 => format!("\x1b[{};{}H", next(6) + 1, next(17) + 1),
            2 => "\x1b[J".into(),
            3 => "漢字".repeat(next(12)),
            4 => format!("\x1b[2;{}r\x1b[{}S\x1b[r", next(4) + 3, next(9)),
            5 => "\x1b[3J".into(),
            6 => format!("\x1b[{}L", next(4)),
            7 => "\x1b[?1049h".into(),
            8 | 9 => "\x1b[?1049l".into(),
            _ => format!("{}\r\n", long("t", next(90) + 1)),
        };
        m.write(what);
        match next(9) {
            0 => m
                .session
                .resize(size(next(40) as u16 + 2, next(9) as u16 + 1)),
            1 => m.session.scroll(next(20) as i32 - 10),
            2 => m.session.scroll_to_offset(next(60)),
            3 => {
                m.session.scroll_sideways(next(90) as i64 - 40);
            }
            4 => {
                let _ = m.session.find("t:", SearchOptions::default());
                let _ = m.session.find_step(next(2) == 0);
            }
            5 => m.session.find_clear(),
            6 => m.session.scroll_to_bottom(),
            7 => {
                m.session.jump_prompt(next(2) == 0);
            }
            _ => {}
        }
        let kind = [SelectKind::Simple, SelectKind::Block, SelectKind::Word][next(3)];
        let (c, r) = (next(45) as u16, next(12) as u16);
        m.session.selection_start(c, r, CellSide::Left, kind);
        m.session.selection_update(r, c, CellSide::Right);
        // The engine's own copy looks a row too high for a wide character at the edge (alacritty_terminal 0.26,
        // `line_to_string`), which its debug assertion refuses in the oldest row.
        if kind == SelectKind::Block && m.session.sideways().is_some() {
            let _ = m.session.selection_text();
        }
        let _ = m.session.link_at(c, r);
        let _ = m.session.visible_links();
        let s = snap(&m.session);
        assert_eq!(s.lines.len(), usize::from(s.rows));
        assert!(s.display_offset <= s.history);
        if let (Some(p), Some(c)) = (s.sideways, s.cursor) {
            assert!(c.col < s.cols && c.row < s.rows);
            assert!(p.offset == 0 || p.offset + usize::from(s.cols) <= p.total);
        }
    }
}
