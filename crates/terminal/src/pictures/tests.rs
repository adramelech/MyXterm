use super::*;
use crate::feed::Feeder;
use crate::links::LinkTable;
use alacritty_terminal::event::VoidListener;
use base64::Engine as _;

struct Screen {
    term: Term<VoidListener>,
    feeder: Feeder,
    pictures: Arc<Pictures>,
    said: Arc<Mutex<String>>,
}

/// 20 by 6 cells of 10 by 20 dots.
fn screen() -> Screen {
    let size = Size {
        cols: 20,
        rows: 6,
        cell_width: 10,
        cell_height: 20,
    };
    let pictures = Arc::new(Pictures::new(size));
    pictures.set(true);
    let said = Arc::new(Mutex::new(String::new()));
    let to = said.clone();
    Screen {
        term: Term::new(crate::engine_config(100), &size, VoidListener),
        feeder: Feeder::new(Arc::new(LinkTable::new()))
            .with_pictures(pictures.clone(), move |s| to.lock().unwrap().push_str(&s)),
        pictures,
        said,
    }
}

impl Screen {
    fn feed(&mut self, s: &str) {
        // Pieces of any size give the same.
        for (i, part) in s.as_bytes().chunks(7).enumerate() {
            let (a, b) = part.split_at((i % 3).min(part.len()));
            self.feeder.feed(&mut self.term, a);
            self.feeder.feed(&mut self.term, b);
        }
    }

    /// Column, row, first row of the picture, rows.
    fn shown(&self) -> Vec<(u16, u16, u16, u16)> {
        let top = -(self.term.grid().display_offset() as i32);
        let rows =
            (0..self.term.screen_lines() as i32).map(|r| &self.term.grid()[Line(top + r)][..]);
        let shown = self.pictures.shown(rows);
        shown
            .iter()
            .map(|s| (s.col, s.row, s.first, s.rows))
            .collect()
    }

    fn cursor(&self) -> (usize, i32) {
        let p = self.term.grid().cursor.point;
        (p.column.0, p.line.0)
    }

    fn said(&self) -> String {
        std::mem::take(&mut self.said.lock().unwrap())
    }

    fn row(&self, line: i32) -> String {
        let row = &self.term.grid()[Line(line)];
        let text: String = (0..self.term.columns()).map(|c| row[Column(c)].c).collect();
        text.trim_end().into()
    }
}

/// 30 by 42 dots: three columns, three rows.
const SIXEL: &str = "\x1bPq#1;2;100;0;0#1!30~-!30~-!30~-!30~-!30~-!30~-!30~\x1b\\";

fn kitty(keys: &str, w: usize, h: usize) -> String {
    let dots = base64::engine::general_purpose::STANDARD.encode(vec![9; w * h * 4]);
    format!("\x1b_Gf=32,s={w},v={h},{keys};{dots}\x1b\\")
}

#[test]
fn a_sixel_takes_its_rows_and_text_goes_on_below() {
    let mut s = screen();
    s.feed(&format!("ab{SIXEL}\r\nnext"));
    assert_eq!(s.shown(), [(2, 0, 0, 3)]);
    assert_eq!((s.row(0), s.row(3)), ("ab".into(), "next".into()));
    // It moves with the lines, part of it goes above the screen and is there in the scrollback.
    s.feed("\r\n\r\n\r\n");
    assert_eq!(s.shown(), [(2, 0, 1, 2)]);
    s.term.scroll_display(alacritty_terminal::grid::Scroll::Top);
    assert_eq!(s.shown(), [(2, 0, 0, 3)]);
}

#[test]
fn at_the_bottom_the_screen_scrolls_for_it() {
    let mut s = screen();
    s.feed(&format!("\x1b[6;4H{SIXEL}"));
    assert_eq!((s.shown(), s.cursor()), (vec![(3, 3, 0, 3)], (3, 5)));
}

#[test]
fn what_clears_or_overwrites_a_row_takes_the_picture_from_it() {
    let mut s = screen();
    s.feed(&format!("{SIXEL}\x1b[2;1Hx"));
    assert_eq!(s.shown(), [(0, 0, 0, 1), (0, 2, 2, 1)]);
    s.feed("\x1b[3;1H\x1b[2K");
    assert_eq!(s.shown(), [(0, 0, 0, 1)]);
    s.feed("\x1b[2J");
    assert_eq!(s.shown(), []);
    // Letters that were there don't shine through, and half a wide one doesn't stay.
    let mut s = screen();
    s.feed(&format!("a日本語\x1b[1;3H{SIXEL}"));
    assert_eq!(s.row(0), "a    語");
}

#[test]
fn kittys_pictures_and_answers() {
    let mut s = screen();
    s.feed(&kitty("a=q,i=31", 1, 1));
    assert_eq!(
        (s.said(), s.shown()),
        ("\x1b_Gi=31;OK\x1b\\".into(), vec![])
    );
    s.feed(&kitty("a=T,i=5,c=4,r=2", 10, 10));
    assert_eq!(s.said(), "\x1b_Gi=5;OK\x1b\\");
    assert_eq!((s.shown(), s.cursor()), (vec![(0, 0, 0, 2)], (4, 1)));
    // Once more elsewhere, the cursor stays; then a new place for the same one.
    s.feed("\x1b[4;8H\x1b_Ga=p,i=5,p=1,C=1,q=1\x1b\\");
    assert_eq!(
        (s.shown().len(), s.cursor(), s.said()),
        (2, (7, 3), String::new())
    );
    s.feed("\x1b[1;12H\x1b_Ga=p,i=5,p=1,C=1,q=1\x1b\\");
    assert_eq!(s.shown(), [(0, 0, 0, 2), (11, 0, 0, 1)]);
    s.feed("\x1b_Ga=d,d=i,i=5\x1b\\");
    assert_eq!(s.shown(), []);
    s.feed("\x1b_Ga=p,i=5,q=1\x1b\\\x1b_Ga=d,d=A\x1b\\\x1b_Ga=p,i=5\x1b\\");
    assert_eq!(
        (s.shown(), s.said()),
        (vec![], "\x1b_Gi=5;ENOENT:no such picture\x1b\\".into())
    );
    // Without a number nobody waits for an answer.
    s.feed(&kitty("a=T,t=f", 1, 1));
    assert_eq!(s.said(), "");
    // Inside a synchronized update, too.
    s.feed(&format!(
        "\x1b[H\x1b[?2026h\x1b[3;3H{}\x1b[?2026l",
        kitty("a=T", 5, 5)
    ));
    assert_eq!(s.shown(), [(2, 2, 0, 1)]);
}

/// Off, the escape codes do nothing at all, and the terminal is the one it was.
#[test]
fn off_means_nobody_hears_of_pictures() {
    let mut s = screen();
    s.feed(SIXEL);
    let with = "\x1b[?62;4;22c";
    assert_eq!(s.pictures.device("\x1b[?6c".into()), with);
    s.pictures.set(false);
    assert_eq!(s.shown(), []);
    s.feed(&format!("\x1b[H{SIXEL}{}x", kitty("a=T,i=3", 2, 2)));
    assert_eq!(
        (s.shown(), s.said(), s.row(0)),
        (vec![], String::new(), "x".into())
    );
    assert_eq!(s.pictures.device("\x1b[?6c".into()), "\x1b[?6c");
    assert_eq!(s.pictures.table().bytes(), 0);
}

#[test]
fn broken_off_and_other_escape_codes() {
    let mut s = screen();
    for other in [
        "\x1bP+q544e\x1b\\",
        "\x1bP$qm\x1b\\",
        "\x1bPtmux;x\x1b\\",
        "\x1b_other\x1b\\",
        "\x1bPq#1~~~\x18",
        "\x1b_Ga=T,f=32,s=1,v=1;AAAAAA==\x1a",
        "\x1b^G\x1b\\",
    ] {
        s.feed(&format!("{other}."));
        assert_eq!(s.shown(), [], "{other:?}");
    }
    assert!(s.row(0).ends_with('.'), "{}", s.row(0));
}

/// However many a server sends, a session holds so much and not more, and gives it back.
#[test]
fn the_caps_hold() {
    let mut s = screen();
    for _ in 0..PLACES + 20 {
        s.feed("\x1b[H");
        s.feed(SIXEL);
    }
    let places = s.pictures.table().places.len();
    assert!(places <= PLACES, "{places}");
    let one = || {
        let dots = Pixels::new(2048, 2048, vec![0; 2048 * 2048 * 4]).unwrap();
        Picture::new(dots).map(Arc::new)
    };
    let mut table = Table::default();
    for n in 0..8 {
        table.make_room(2048 * 2048 * 4);
        table.kept.push_back((n, one().expect("room for one")));
        assert!(table.bytes() <= MOST_OF_SESSION);
    }
    assert_eq!(table.kept.len(), 3);
    // All sessions together.
    let mut held = Vec::new();
    while let Some(p) = one() {
        held.push(p);
        assert!(held.len() <= 16);
    }
    assert!(held.len() >= 8);
}

/// Whatever comes, in whatever order and wherever it is cut: no panic, the caps hold, and text still works after it.
#[test]
fn nonsense_of_every_kind() {
    const PARTS: &[&str] = &[
        "\x1bPq",
        "\x1bP0;1;0q\"1;1;99999;99999",
        "\x1b_G",
        "\x1b\\",
        "\x18",
        "a=T,f=100,m=1;",
        "a=T,f=32,s=2,v=2,i=1,p=2;AAAAAAAAAAAAAAAAAAAAAA==",
        "a=p,i=1,c=4000,r=4000;",
        "a=d,d=z;",
        "a=T,o=z,s=65535,v=65535;eJwDAAAAAAE=",
        "s=99999999999999999999,v=-5;",
        "#1;2;50;50;50#1!99999999~",
        "$-",
        "!255~-",
        "#300;1;400;200;200",
        "\x1b[2J",
        "\x1b[5;18H",
        "\r\n",
        "\x1b[?1049h",
        "\x1b[?1049l",
        "\x1b[2;4r",
        "\x1b[3S",
        "\x1b[2L",
        "日本",
        "x",
        ";",
        "\x1b[?2026h",
        "\x1b[?2026l",
    ];
    let mut n = 0x2545_f491_4f6c_dd1d_u64;
    let mut next = |below: usize| {
        n ^= n << 13;
        n ^= n >> 7;
        n ^= n << 17;
        (n >> 16) as usize % below
    };
    for _ in 0..60 {
        let mut s = screen();
        for _ in 0..200 {
            let part = PARTS[next(PARTS.len())];
            let cut = next(3 * part.len() + 1).min(part.len());
            s.feeder.feed(&mut s.term, &part.as_bytes()[..cut]);
            if next(20) == 0 {
                let (cols, rows) = (1 + next(30), 1 + next(12));
                let size = Size {
                    cols: cols as u16,
                    rows: rows as u16,
                    cell_width: next(40) as u16,
                    cell_height: next(40) as u16,
                };
                s.term.resize(size);
                s.pictures.set_cell(size);
            }
            for (col, row, _, rows) in s.shown() {
                assert!(usize::from(col) < s.term.columns());
                assert!(usize::from(row + rows) <= s.term.screen_lines());
            }
            assert!(s.pictures.table().bytes() <= MOST_OF_SESSION);
        }
        s.feeder.feed(
            &mut s.term,
            b"\x18\x1b\\\x1b[?2026l\x1b[?1049l\x1b[r\x1b[2J\x1b[Hz",
        );
        assert_eq!(s.row(0), "z");
        assert_eq!(s.shown(), []);
    }
}
