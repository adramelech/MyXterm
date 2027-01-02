//! The server's screen in the terminal session. Cells only: no byte of the network gets to the ordinary parser.

use myxterm_mosh::Client;
use myxterm_mosh::screen::{self, Cell, Color, Part, attr};
use myxterm_terminal::Grid;
use myxterm_terminal::picture::{Glyph, Half, Ink, Modes, Mouse};

/// Draws what changed since the last time.
pub(crate) fn draw(client: &mut Client, grid: &Grid, title: &mut Option<String>) {
    let screen = client.screen();
    let modes = screen.modes();
    grid.picture(|p| {
        // Also when it is the same: from the first picture on, the size of the grid is the server's.
        p.size(screen.cols() as u16, screen.rows().len() as u16);
        for (y, row) in screen.changed(client.shown()) {
            let cells = row.cells().iter().enumerate();
            p.row(
                y,
                row.wrapped(),
                cells.map(|(x, c)| (glyph(c, modes.reverse), row.marks(x))),
            );
        }
        let (x, y) = screen.cursor();
        p.cursor(x, y);
        p.modes(modes_of(modes));
    });
    if screen.title() != title.as_deref() {
        *title = screen.title().map(str::to_owned);
        grid.title(title.as_deref());
    }
    client.drawn();
}

fn glyph(c: &Cell, reverse: bool) -> Glyph {
    let ink = |c| match c {
        Color::Own => Ink::Own,
        Color::Index(n) => Ink::Index(n),
        Color::Rgb(r, g, b) => Ink::Rgb(r, g, b),
    };
    let has = |a| c.pen.attrs & a != 0;
    Glyph {
        ch: c.ch,
        half: match c.part {
            Part::Whole => Half::Whole,
            Part::Wide => Half::Left,
            Part::Second => Half::Right,
        },
        fg: ink(c.pen.fg),
        bg: ink(c.pen.bg),
        bold: has(attr::BOLD),
        italic: has(attr::ITALIC),
        underline: has(attr::UNDERLINE),
        inverse: has(attr::INVERSE) != reverse,
        hidden: has(attr::HIDDEN),
    }
}

fn modes_of(m: screen::Modes) -> Modes {
    Modes {
        cursor: m.cursor,
        // The server expects this form of the arrow keys all the time and turns it back where a program wants the
        // other one (W 5).
        app_cursor: true,
        focus: m.focus,
        paste: m.paste,
        mouse: match m.mouse {
            0 => Mouse::Off,
            1002 => Mouse::Drag,
            1003 => Mouse::Motion,
            _ => Mouse::Clicks,
        },
        sgr_mouse: m.mouse_form == 1006,
        utf8_mouse: m.mouse_form == 1005,
    }
}
