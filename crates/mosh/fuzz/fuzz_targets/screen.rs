//! Screen bytes, cut into items, with new sizes and older screens in between: the cursor stays inside, wide characters
//! keep their two halves, and a screen put back is the one that was kept.

#![no_main]

use libfuzzer_sys::fuzz_target;
use myxterm_mosh::screen::{Frame, Part, Screen};

fuzz_target!(|data: &[u8]| {
    let mut screen = Screen::blank(20, 6);
    let mut kept = Frame::default();
    screen.keep(&mut kept);
    for item in data.split(|b| *b == 0) {
        screen.allow(item.len() * 4);
        match item.split_first() {
            Some((1, [c, r, ..])) => screen.size(u16::from(*c), u16::from(*r)),
            Some((2, _)) => screen.keep(&mut kept),
            Some((3, _)) => {
                screen.put_back(&kept);
                assert_eq!(screen.changed(&kept).count(), 0);
            }
            _ => screen.feed(item, &mut |_| {}),
        }
        assert!(screen.overrun() <= 4 * screen.cols() * screen.rows().len() + 20_000);
        let (x, y) = screen.cursor();
        assert!(x < screen.cols() && y < screen.rows().len());
        for row in screen.rows() {
            assert_eq!(row.cells().len(), screen.cols());
            for (x, c) in row.cells().iter().enumerate() {
                assert_eq!(c.marked, row.marks(x).next().is_some());
                let other = |x: usize| row.cells().get(x).map(|c| c.part);
                match c.part {
                    Part::Whole => {}
                    // Alone only in the last column.
                    Part::Wide => assert!(other(x + 1).is_none_or(|p| p == Part::Second)),
                    Part::Second => assert_eq!(x.checked_sub(1).and_then(other), Some(Part::Wide)),
                }
            }
        }
    }
});
