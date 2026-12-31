//! A stream that draws cells instead of sending bytes (PROTO-112).

use myxterm_terminal::picture::{Glyph, Half, Ink, Modes, Mouse, Picture};
use myxterm_terminal::{
    CellSide, Grid, Notice, Palette, SelectKind, Session, Size, Stream, StreamControl, StreamSpec,
};
use std::io::Read;
use std::iter::empty;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};

type Job = Box<dyn FnOnce(&Grid) + Send>;

struct Draws(Receiver<Job>, Arc<Control>);

impl Read for Draws {
    fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
        while let Ok(job) = self.0.recv() {
            job(self.1.grid.lock().unwrap().as_ref().unwrap());
        }
        Ok(0)
    }
}

#[derive(Default)]
struct Control {
    grid: Mutex<Option<Grid>>,
    wanted: Mutex<Vec<(u16, u16)>>,
}

impl StreamControl for Control {
    fn grid(&self, grid: Grid) {
        grid.keep(0);
        *self.grid.lock().unwrap() = Some(grid);
    }
    fn wanted(&self, s: Size) {
        self.wanted.lock().unwrap().push((s.cols, s.rows));
    }
}

struct Tab {
    session: Session,
    jobs: Option<Sender<Job>>,
    control: Arc<Control>,
    notices: Arc<Mutex<Vec<Notice>>>,
}

fn size(cols: u16, rows: u16) -> Size {
    Size {
        cols,
        rows,
        cell_width: 8,
        cell_height: 16,
    }
}

impl Tab {
    fn new(cols: u16, rows: u16) -> Tab {
        let (tx, rx) = channel::<Job>();
        let control = Arc::new(Control::default());
        let c = control.clone();
        let spec = StreamSpec {
            connecting: None,
            connect: Box::new(move || {
                Ok(Stream {
                    reader: Box::new(Draws(rx, c.clone())),
                    writer: Box::new(std::io::sink()),
                    control: c,
                    banner: None,
                })
            }),
        };
        let notices = Arc::new(Mutex::new(Vec::new()));
        let n = notices.clone();
        let session =
            Session::spawn_stream(spec, size(cols, rows), move |x| n.lock().unwrap().push(x));
        Tab {
            session: session.unwrap(),
            jobs: Some(tx),
            control,
            notices,
        }
    }

    /// Runs `job` with the grid on the stream's thread, to its end.
    fn grid(&self, job: impl FnOnce(&Grid) + Send + 'static) {
        let (tx, rx) = channel();
        let job: Job = Box::new(move |g| {
            job(g);
            tx.send(()).unwrap();
        });
        self.jobs.as_ref().unwrap().send(job).unwrap();
        rx.recv().unwrap();
    }

    fn draw(&self, job: impl FnOnce(&mut Picture<'_>) + Send + 'static) {
        self.grid(|g| g.picture(job));
    }

    fn text(&self) -> Vec<String> {
        let s = self.session.snapshot(&Palette::default());
        s.lines
            .iter()
            .map(|l| l.text.trim_end().to_owned())
            .collect()
    }
}

fn glyphs(text: &str) -> Vec<(Glyph, std::iter::Empty<char>)> {
    let glyph = |ch| Glyph {
        ch,
        ..Glyph::default()
    };
    text.chars().map(|c| (glyph(c), empty())).collect()
}

const PLAIN: Modes = Modes {
    cursor: true,
    app_cursor: false,
    focus: false,
    paste: false,
    mouse: Mouse::Off,
    sgr_mouse: false,
    utf8_mouse: false,
};

#[test]
fn rows_cursor_and_size() {
    let mut t = Tab::new(10, 4);
    t.draw(|p| {
        p.size(6, 3);
        assert_eq!(p.dimensions(), (6, 3));
        p.row(0, false, glyphs("one"));
        p.row(1, false, glyphs("longer than the row"));
        p.row(3, false, glyphs("outside"));
        p.cursor(2, 1);
    });
    assert_eq!(t.text(), ["one", "longer", ""]);
    let s = t.session.snapshot(&Palette::default());
    let c = s.cursor.unwrap();
    assert_eq!(
        (c.col, c.row, c.visible, s.cols, s.rows, s.history),
        (2, 1, true, 6, 3, 0)
    );
    // A shorter row leaves nothing of the old one; a cursor outside is put inside.
    t.draw(|p| {
        p.row(1, false, glyphs("x"));
        p.cursor(99, 99);
    });
    assert_eq!(t.text(), ["one", "x", ""]);
    let c = t.session.snapshot(&Palette::default()).cursor.unwrap();
    assert_eq!((c.col, c.row), (5, 2));
    // The window's size is a wish from now on, also when the grid has that size already.
    t.session.resize(size(9, 5));
    t.session.resize(size(6, 3));
    assert_eq!((t.session.size().cols, t.session.size().rows), (6, 3));
    assert_eq!(*t.control.wanted.lock().unwrap(), [(9, 5), (6, 3)]);
}

#[test]
fn what_a_cell_can_be() {
    let t = Tab::new(6, 2);
    let wide = |half, bg| Glyph {
        ch: '漢',
        half,
        bg,
        ..Glyph::default()
    };
    t.draw(move |p| {
        let red = Ink::Index(1);
        p.row(
            0,
            false,
            [
                (
                    Glyph {
                        ch: 'e',
                        ..Glyph::default()
                    },
                    "\u{301}\x1b\u{302}".chars(),
                ),
                (wide(Half::Left, red), "".chars()),
                (wide(Half::Right, red), "".chars()),
                // Never a control character, whoever says so.
                (
                    Glyph {
                        ch: '\x1b',
                        ..Glyph::default()
                    },
                    "".chars(),
                ),
                (
                    Glyph {
                        ch: 'x',
                        bold: true,
                        italic: true,
                        underline: true,
                        ..Glyph::default()
                    },
                    "".chars(),
                ),
                // Half a character has no place to be.
                (wide(Half::Left, Ink::Rgb(1, 2, 3)), "\u{301}".chars()),
            ],
        );
    });
    assert_eq!(t.text()[0], "e\u{301}\u{302}漢 x");
    let s = t.session.snapshot(&Palette::default());
    let runs = &s.lines[0].runs;
    assert!(
        runs.iter().any(|r| r.bold && r.italic && r.underline),
        "{runs:?}"
    );
    assert!(runs.iter().any(|r| r.bg == Some(0x0001_0203)), "{runs:?}");
}

/// A line the program wrapped is copied as one, and a full one that isn't wrapped as two.
#[test]
fn wrapped_rows_and_the_selection() {
    let t = Tab::new(4, 3);
    t.draw(|p| {
        p.row(0, true, glyphs("abcd"));
        p.row(1, false, glyphs("efgh"));
        p.row(2, false, glyphs("ijkl"));
    });
    t.session
        .selection_start(0, 0, CellSide::Left, SelectKind::Simple);
    t.session.selection_update(3, 2, CellSide::Right);
    assert_eq!(
        t.session.selection_text().as_deref(),
        Some("abcdefgh\nijkl")
    );
    t.session.selection_update(3, 1, CellSide::Right);
    t.draw(|p| p.row(2, false, glyphs("new")));
    assert!(t.session.has_selection(), "that row isn't in it");
    t.draw(|p| p.row(1, false, glyphs("new")));
    assert!(!t.session.has_selection());
}

#[test]
fn modes_title_bell_and_clipboard() {
    let t = Tab::new(4, 2);
    t.draw(|p| {
        p.modes(Modes {
            cursor: false,
            app_cursor: true,
            focus: true,
            paste: true,
            mouse: Mouse::Drag,
            sgr_mouse: true,
            utf8_mouse: false,
        });
    });
    assert!(t.session.bracketed_paste() && t.session.wants_focus() && t.session.app_cursor());
    let mouse = format!("{:?}", t.session.mouse_mode());
    assert!(
        !t.session
            .snapshot(&Palette::default())
            .cursor
            .unwrap()
            .visible
    );
    // Said again: nothing changes.
    t.draw(|p| {
        p.modes(Modes {
            cursor: false,
            app_cursor: true,
            focus: true,
            paste: true,
            mouse: Mouse::Drag,
            sgr_mouse: true,
            utf8_mouse: false,
        });
    });
    assert_eq!(format!("{:?}", t.session.mouse_mode()), mouse);
    t.draw(|p| {
        p.modes(Modes {
            mouse: Mouse::Clicks,
            ..PLAIN
        })
    });
    assert_ne!(format!("{:?}", t.session.mouse_mode()), mouse);
    let clicks = format!("{:?}", t.session.mouse_mode());
    t.draw(|p| p.modes(PLAIN));
    assert_ne!(format!("{:?}", t.session.mouse_mode()), clicks);
    assert!(!t.session.bracketed_paste() && !t.session.wants_focus());

    t.grid(|g| {
        g.title(Some("a\x1b]0;b\x07"));
        g.bell();
        g.clipboard("aGk=");
    });
    assert_eq!(t.session.take_title().as_deref(), Some("a]0;b"));
    assert!(t.session.take_bell());
    assert_eq!(t.session.take_clipboard_request().unwrap().text, "hi");
    t.grid(|g| {
        g.title(None);
        g.clipboard("not base64!");
    });
    assert_eq!(t.session.take_title().as_deref(), Some(""));
    assert!(t.session.take_clipboard_request().is_none());
    assert!(
        t.notices
            .lock()
            .unwrap()
            .iter()
            .any(|n| matches!(n, Notice::Damage))
    );
}

/// After the end the terminal's own line stands below the last picture, and the modes are off.
#[test]
fn the_end() {
    for full in [false, true] {
        let mut t = Tab::new(60, 3);
        t.draw(move |p| {
            p.modes(Modes {
                paste: true,
                cursor: false,
                ..PLAIN
            });
            p.row(0, false, glyphs("one"));
            p.row(if full { 2 } else { 1 }, false, glyphs("two"));
            p.cursor(1, 0);
            p.end();
        });
        assert!(!t.session.bracketed_paste());
        t.jobs = None;
        for _ in 0..500 {
            if t.session.exit_reason().is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let text = t.text();
        let two = text.iter().position(|l| l == "two").expect("still there");
        assert!(text[two + 1].starts_with("Disconnected"), "{text:?}");
    }
}
