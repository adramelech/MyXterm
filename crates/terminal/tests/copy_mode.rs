//! Copy mode (TERM-117) on real sessions fed from memory: moving, marking, copying and picking.

mod mem;

use mem::Mem;
use myxterm_terminal::copy_mode::Step;
use myxterm_terminal::hints::HintKind;
use myxterm_terminal::{Palette, SelectKind, Session};

fn cursor(s: &Session) -> (u16, u16) {
    let snap = s.snapshot(&Palette::default());
    assert!(snap.copy_mode);
    let c = snap.cursor.expect("in view");
    assert!(c.visible);
    (c.col, c.row)
}

fn go(s: &Session, step: Step, n: u32) -> (u16, u16) {
    s.copy_step(step, n);
    cursor(s)
}

#[test]
fn walks_marks_and_copies() {
    let mut m = Mem::open(40, 5);
    m.write(b"one two-three four\r\nsecond line here\r\n\x1b[?25l$ ");
    m.session.enter_copy_mode();
    assert_eq!(
        cursor(&m.session),
        (2, 2),
        "on the program's cursor, also a hidden one"
    );
    assert_eq!(go(&m.session, Step::Up, 2), (2, 0));
    assert_eq!(go(&m.session, Step::LineStart, 1), (0, 0));
    assert_eq!(go(&m.session, Step::WordNext(true), 1), (4, 0));
    m.session.copy_mark(SelectKind::Simple);
    assert_eq!(m.session.selection_text().as_deref(), Some("t"));
    m.session.copy_step(Step::WordEnd(true), 1);
    assert_eq!(m.session.selection_text().as_deref(), Some("two-three"));
    m.session.copy_mark(SelectKind::Line);
    assert_eq!(
        m.session.selection_text().as_deref().map(str::trim_end),
        Some("one two-three four")
    );
    m.session.copy_step(Step::Down, 1);
    assert!(
        m.session
            .selection_text()
            .expect("two lines")
            .contains("second line here")
    );
    m.session.copy_mark(SelectKind::Line);
    assert_eq!(
        m.session.selection_text(),
        None,
        "the same key ends marking"
    );
    assert_eq!(m.session.copy_line().as_deref(), Some("second line here"));
    // A block: the same columns of both lines.
    m.session.selection_clear();
    m.session.copy_step(Step::Oldest, 1);
    m.session.copy_mark(SelectKind::Block);
    m.session.copy_step(Step::Right, 2);
    m.session.copy_step(Step::Down, 1);
    assert_eq!(m.session.selection_text().as_deref(), Some("one\nsec"));
    m.session.leave_copy_mode();
    assert!(!m.session.has_selection() && !m.session.copy_mode());
    assert!(
        !m.session
            .snapshot(&Palette::default())
            .cursor
            .expect("cursor")
            .visible
    );
}

#[test]
fn walks_through_the_scrollback_and_survives_its_end() {
    let mut m = Mem::open(20, 5);
    for i in 0..50 {
        m.write(format!("line {i}\r\n").as_bytes());
    }
    m.session.copy_step(Step::Up, 3);
    assert_eq!(m.session.scroll_position().0, 0, "off: nothing moves");
    m.session.enter_copy_mode();
    assert_eq!(go(&m.session, Step::Oldest, 1), (0, 0));
    let (offset, history) = m.session.scroll_position();
    assert_eq!(offset, history);
    m.session.copy_step(Step::Up, 9999);
    assert_eq!(go(&m.session, Step::PageDown, 1), (0, 4));
    // Output while reading: the view stays.
    m.write(b"more\r\nmore\r\n");
    assert_eq!(m.session.scroll_position().0, offset + 2);
    m.session.clear_scrollback();
    m.session.copy_step(Step::WordBack(false), 5);
    m.session.copy_mark(SelectKind::Simple);
    m.session.copy_step(Step::Newest, 1);
    m.session.copy_step(Step::Down, 9999);
    let _ = cursor(&m.session);
    m.session.copy_step(Step::Oldest, 1);
    m.write(b"\x1b[?1049h\x1b[Hfull screen");
    m.session.copy_step(Step::Left, 3);
    let _ = cursor(&m.session);
    m.session.leave_copy_mode();
    assert_eq!(m.session.scroll_position().0, 0);
}

#[test]
fn long_lines_wrap_while_it_is_on() {
    let mut m = Mem::open(10, 5);
    m.session.set_long_lines(true);
    m.write(b"0123456789abcdef");
    assert!(m.session.sideways().is_some());
    m.session.enter_copy_mode();
    assert!(m.session.sideways().is_none());
    assert_eq!(cursor(&m.session), (6, 1));
    m.session.leave_copy_mode();
    assert!(m.session.sideways().is_some());
}

#[test]
fn picks_whole_pieces_across_wrapped_rows() {
    let mut m = Mem::open(20, 4);
    m.write("世界 /very/long/path/to/a/file.txt\r\nip 192.0.2.7\r\n".as_bytes());
    let hints = m.session.visible_hints();
    let got: Vec<_> = hints
        .iter()
        .map(|h| (h.kind, h.text.as_str(), h.row, h.col))
        .collect();
    assert_eq!(
        got,
        [
            (HintKind::Path, "/very/long/path/to/a/file.txt", 0, 5),
            (HintKind::Address, "192.0.2.7", 2, 3)
        ]
    );
    // Its first row is above the view: still whole, with its label at the first cell in view.
    m.write(b"\r\n");
    let h = &m.session.visible_hints()[0];
    assert_eq!(
        (h.text.as_str(), h.row, h.col),
        ("/very/long/path/to/a/file.txt", 0, 0)
    );
}
