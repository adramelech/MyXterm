//! Text on a background the program chose stays readable, whatever the scheme's sixteen colours are.

mod mem;

use mem::Mem;
use myxterm_terminal::{Palette, Run, Scheme, contrast_ratio};

/// The run that holds the first character of `line`.
fn first(bytes: &[u8], p: &Palette) -> Run {
    let mut m = Mem::open(40, 3);
    m.write(b"\x1b[?25l");
    m.write(bytes);
    m.session.snapshot(p).lines[0].runs[0].clone()
}

#[test]
fn midnight_commander_is_readable_in_every_scheme() {
    for s in Scheme::ALL {
        let p = s.palette();
        for (what, sgr) in [
            ("a file", &b"\x1b[37;44mX"[..]),
            ("a folder", b"\x1b[1;37;44mX"),
            ("a marked file", b"\x1b[1;33;44mX"),
            ("the bar", b"\x1b[30;46mX"),
            ("a dialog", b"\x1b[30;47mX"),
            ("an error", b"\x1b[37;41mX"),
            ("htop's bar", b"\x1b[30;42mX"),
            ("reversed", b"\x1b[34;47;7mX"),
        ] {
            let r = first(sgr, &p);
            let bg = r.bg.expect("a background");
            let c = contrast_ratio(r.fg, bg);
            assert!(
                c >= 4.49,
                "{} {what}: #{:06X} on #{bg:06X} = {c:.2}",
                s.name(),
                r.fg
            );
        }
    }
}

#[test]
fn what_the_program_fixed_or_hid_is_left_alone() {
    let p = Scheme::Day.palette();
    let r = first(b"\x1b[38;2;90;90;90;48;2;80;80;80mX", &p);
    assert_eq!((r.fg, r.bg), (0x5A5A5A, Some(0x505050)), "24-bit pair");
    let r = first(b"\x1b[38;5;240;48;5;238mX", &p);
    assert_eq!((r.fg, r.bg), (0x585858, Some(0x444444)), "fixed table pair");
    let r = first(b"\x1b[31mX", &p);
    assert_eq!((r.fg, r.bg), (p.ansi[1], None), "the terminal's own ground");
    let r = first(b"\x1b[44;34mX", &p);
    assert_eq!(Some(r.fg), r.bg, "same colour: hidden on purpose");
    let r = first(b"\x1b[8;37;44mX", &p);
    assert_eq!(Some(r.fg), r.bg, "concealed text stays concealed");
    // A Powerline separator must meet the next cell's background; a half block is a picture.
    for ch in ["\u{E0B0}", "\u{2580}"] {
        let r = first(format!("\x1b[37;44m{ch}").as_bytes(), &p);
        assert_eq!(r.fg, p.ansi[7], "{ch:?}");
    }
}

/// The point of a Powerline prompt: the separator has the colour of the segment it ends.
#[test]
fn a_separator_has_the_colour_of_its_segment() {
    for s in Scheme::ALL {
        let p = s.palette();
        for n in 0..8 {
            let segment = first(format!("\x1b[37;4{n}mX").as_bytes(), &p).bg;
            let end = first(format!("\x1b[3{n}m\u{E0B0}").as_bytes(), &p).fg;
            assert_eq!(Some(end), segment, "{} {n}", s.name());
        }
        let bar = first("\x1b[34m\u{2588}".as_bytes(), &p).fg;
        assert_eq!(bar, p.ansi[4], "a bar on the terminal's own ground");
    }
}

#[test]
fn colours_the_program_set_itself_are_left_alone() {
    let p = Scheme::Day.palette();
    let r = first(b"\x1b]4;4;#0000aa;7;#2222bb\x07\x1b[37;44mX", &p);
    assert_eq!((r.fg, r.bg), (0x2222BB, Some(0x0000AA)));
}
