//! Copy mode (TERM-117): the cursor walks over the screen and the scrollback by keyboard, marks text and copies it. The
//! engine keeps that cursor (its "vi mode"), so new output moves it along with the text it stands on. Which key does what
//! is here too, free of any user interface.

use crate::hints::{self, Hint};
use crate::marks::{self, bottommost, topmost};
use crate::{Listener, SelectKind, SelectionType, Session};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line, Point, Side};
use alacritty_terminal::selection::Selection;
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::{Term, TermMode};
use alacritty_terminal::vi_mode::ViMotion;

/// A step of the cursor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Left,
    Down,
    Up,
    Right,
    /// The next word, the end of this one, the one before; `true`: words between spaces, whatever is in them.
    WordNext(bool),
    WordEnd(bool),
    WordBack(bool),
    LineStart,
    LineText,
    LineEnd,
    ScreenTop,
    ScreenMiddle,
    ScreenBottom,
    ParagraphUp,
    ParagraphDown,
    Bracket,
    HalfPageUp,
    HalfPageDown,
    PageUp,
    PageDown,
    /// The oldest line there is, and the live end.
    Oldest,
    Newest,
}

/// What a key asks for in copy mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ask {
    Go(Step),
    /// Starts marking this way, changes to it, or ends marking when it is on already.
    Mark(SelectKind),
    /// Copies what is marked and leaves.
    Copy,
    /// Copies the whole line and leaves.
    CopyLine,
    /// Ends marking; without any, leaves.
    Back,
    Leave,
    Find,
    /// Labels on everything worth picking.
    Pick,
    /// A digit of a count ("12j").
    Digit(u8),
}

/// The key at the same place of a US keyboard when a Russian or Ukrainian layout is on: these are commands, not text.
fn us_key(c: char) -> char {
    const LOCAL: &str = "йцукенгшщзхъфывапролджэячсмитьбюіїє";
    const US: &str = "qwertyuiop[]asdfghjkl;'zxcvbnm,.s]'";
    let lower = c.to_lowercase().next().unwrap_or(c);
    match LOCAL.chars().position(|l| l == lower) {
        Some(i) => {
            let us = US.chars().nth(i).unwrap_or(c);
            if lower == c {
                us
            } else {
                us.to_ascii_uppercase()
            }
        }
        None => c,
    }
}

/// The letter a key press means here, whatever the layout: `typed` is the text the key gives (`V`, `$`), `key` its name
/// (`v`, `escape`). Keys with a name of more than one letter have none.
pub fn letter(key: &str, typed: Option<&str>, shift: bool) -> Option<char> {
    let one = |s: &str| {
        let mut c = s.chars();
        c.next().filter(|x| c.next().is_none() && !x.is_control())
    };
    let c = typed.and_then(one).or_else(|| {
        let c = one(key)?;
        Some(if shift { c.to_ascii_uppercase() } else { c })
    })?;
    Some(us_key(c))
}

/// What the key asks for; `None`: nothing, and it is not sent on either.
pub fn ask(key: &str, typed: Option<&str>, ctrl: bool, shift: bool) -> Option<Ask> {
    use Ask::{Back, Copy, CopyLine, Digit, Find, Go, Leave, Mark, Pick};
    match key {
        "escape" => return Some(Back),
        "enter" => return Some(Copy),
        "left" => {
            return Some(Go(if ctrl {
                Step::WordBack(false)
            } else {
                Step::Left
            }));
        }
        "right" => {
            return Some(Go(if ctrl {
                Step::WordNext(false)
            } else {
                Step::Right
            }));
        }
        "up" => return Some(Go(Step::Up)),
        "down" => return Some(Go(Step::Down)),
        "home" => return Some(Go(if ctrl { Step::Oldest } else { Step::LineStart })),
        "end" => return Some(Go(if ctrl { Step::Newest } else { Step::LineEnd })),
        "pageup" => return Some(Go(Step::PageUp)),
        "pagedown" => return Some(Go(Step::PageDown)),
        "space" => return Some(Mark(SelectKind::Simple)),
        _ => {}
    }
    if ctrl {
        return Some(match letter(key, None, false)? {
            'u' => Go(Step::HalfPageUp),
            'd' => Go(Step::HalfPageDown),
            'b' => Go(Step::PageUp),
            'f' => Go(Step::PageDown),
            'v' => Mark(SelectKind::Block),
            'c' => Leave,
            _ => return None,
        });
    }
    Some(match letter(key, typed, shift)? {
        'h' => Go(Step::Left),
        'j' => Go(Step::Down),
        'k' => Go(Step::Up),
        'l' => Go(Step::Right),
        'w' => Go(Step::WordNext(false)),
        'W' => Go(Step::WordNext(true)),
        'e' => Go(Step::WordEnd(false)),
        'E' => Go(Step::WordEnd(true)),
        'b' => Go(Step::WordBack(false)),
        'B' => Go(Step::WordBack(true)),
        '0' => Digit(0),
        c @ '1'..='9' => Digit(c as u8 - b'0'),
        '^' => Go(Step::LineText),
        '$' => Go(Step::LineEnd),
        'H' => Go(Step::ScreenTop),
        'M' => Go(Step::ScreenMiddle),
        'L' => Go(Step::ScreenBottom),
        '{' => Go(Step::ParagraphUp),
        '}' => Go(Step::ParagraphDown),
        '%' => Go(Step::Bracket),
        'g' => Go(Step::Oldest),
        'G' => Go(Step::Newest),
        ' ' | 'v' => Mark(SelectKind::Simple),
        'V' => Mark(SelectKind::Line),
        'y' => Copy,
        'Y' => CopyLine,
        'q' => Leave,
        '/' => Find,
        'f' => Pick,
        _ => return None,
    })
}

/// The highest count a step is repeated.
pub const MAX_COUNT: u32 = 9999;

fn inside(t: &Term<Listener>, p: Point) -> Point {
    Point::new(
        p.line.clamp(Line(topmost(t)), Line(bottommost(t))),
        p.column.min(Column(t.columns() - 1)),
    )
}

/// The engine's cursor may stand outside the grid after the scrollback was cleared or trimmed by us.
fn hold(t: &mut Term<Listener>) {
    t.vi_mode_cursor.point = inside(t, t.vi_mode_cursor.point);
}

impl Session {
    pub fn copy_mode(&self) -> bool {
        self.term.lock().mode().contains(TermMode::VI)
    }

    /// Puts the cursor where the program's is, or at the top of the view when that is out of sight. The program isn't told.
    /// While it is on, long lines wrap (TERM-146), so that the cursor has a cell for everything.
    pub fn enter_copy_mode(&self) {
        let mut t = self.term.lock();
        crate::feed::clamp_display_offset(&mut t);
        if !t.mode().contains(TermMode::VI) {
            t.selection = None;
            t.toggle_vi_mode();
            hold(&mut t);
        }
    }

    /// Back to the live end, nothing marked.
    pub fn leave_copy_mode(&self) {
        let mut t = self.term.lock();
        if t.mode().contains(TermMode::VI) {
            t.selection = None;
            t.toggle_vi_mode();
            t.scroll_display(Scroll::Bottom);
        }
    }

    pub fn copy_step(&self, step: Step, count: u32) {
        let mut t = self.term.lock();
        if !t.mode().contains(TermMode::VI) {
            return;
        }
        hold(&mut t);
        let rows = i32::try_from(t.screen_lines()).unwrap_or(1);
        let count = i32::try_from(count.clamp(1, MAX_COUNT)).unwrap_or(1);
        let far = |t: &mut Term<Listener>, by: i32| {
            let p = t.vi_mode_cursor.point;
            let line = p.line.0.saturating_add(by.saturating_mul(count));
            let line = line.clamp(topmost(t), bottommost(t));
            t.vi_goto_point(Point::new(Line(line), p.column));
        };
        let motion = match step {
            // Straight to the line: a count of 9,999 single steps would redraw the selection as often.
            Step::Up => return far(&mut t, -1),
            Step::Down => return far(&mut t, 1),
            Step::HalfPageUp => return far(&mut t, -(rows / 2).max(1)),
            Step::HalfPageDown => return far(&mut t, (rows / 2).max(1)),
            Step::PageUp => return far(&mut t, -(rows - 1).max(1)),
            Step::PageDown => return far(&mut t, (rows - 1).max(1)),
            Step::Oldest => {
                let top = topmost(&t);
                return t.vi_goto_point(Point::new(Line(top), Column(0)));
            }
            Step::Newest => {
                let end = t.grid().cursor.point;
                return t.vi_goto_point(end);
            }
            Step::Left => ViMotion::Left,
            Step::Right => ViMotion::Right,
            Step::WordNext(false) => ViMotion::SemanticRight,
            Step::WordNext(true) => ViMotion::WordRight,
            Step::WordEnd(false) => ViMotion::SemanticRightEnd,
            Step::WordEnd(true) => ViMotion::WordRightEnd,
            Step::WordBack(false) => ViMotion::SemanticLeft,
            Step::WordBack(true) => ViMotion::WordLeft,
            Step::LineStart => ViMotion::First,
            Step::LineText => ViMotion::FirstOccupied,
            Step::LineEnd => ViMotion::Last,
            Step::ScreenTop => ViMotion::High,
            Step::ScreenMiddle => ViMotion::Middle,
            Step::ScreenBottom => ViMotion::Low,
            Step::ParagraphUp => ViMotion::ParagraphUp,
            Step::ParagraphDown => ViMotion::ParagraphDown,
            Step::Bracket => ViMotion::Bracket,
        };
        for _ in 0..count {
            let before = t.vi_mode_cursor.point;
            t.vi_motion(motion);
            if t.vi_mode_cursor.point == before {
                break;
            }
        }
    }

    /// Marks from the cursor on; the same kind again ends marking, another one changes what is marked.
    pub fn copy_mark(&self, kind: SelectKind) {
        let mut t = self.term.lock();
        if !t.mode().contains(TermMode::VI) {
            return;
        }
        hold(&mut t);
        let ty = SelectionType::from(kind);
        match t.selection.as_mut().filter(|s| !s.is_empty()) {
            Some(s) if s.ty == ty => t.selection = None,
            Some(s) => s.ty = ty,
            None => {
                let mut s = Selection::new(ty, t.vi_mode_cursor.point, Side::Left);
                s.include_all();
                t.selection = Some(s);
            }
        }
    }

    /// The text of the line the cursor is on, with the rows it wrapped to.
    pub fn copy_line(&self) -> Option<String> {
        self.selection_clear();
        self.copy_mark(SelectKind::Line);
        let text = self.selection_text()?;
        let text = text.trim_end_matches(['\r', '\n']);
        (!text.is_empty()).then(|| text.to_string())
    }

    /// Puts the cursor on the match the find bar shows, so that marking goes on from there.
    pub fn copy_to_match(&self) {
        let mut t = self.term.lock();
        let find = self.find.lock().unwrap_or_else(|e| e.into_inner());
        let at = find
            .as_ref()
            .and_then(|f| f.current.as_ref())
            .map(|m| *m.start());
        if let Some(at) = at.filter(|_| t.mode().contains(TermMode::VI)) {
            let at = inside(&t, at);
            t.vi_goto_point(at);
        }
    }

    /// Addresses, links, hashes and paths in view, in reading order. A piece that wraps is one; one that goes on above or
    /// below the view is whole up to [`WHOLE`] rows.
    pub fn visible_hints(&self) -> Vec<Hint> {
        let mut t = self.term.lock();
        crate::feed::clamp_display_offset(&mut t);
        let t = &*t;
        let grid = t.grid();
        let cols = t.columns();
        let wraps = |row: i32| {
            grid[Line(row)][Column(cols - 1)]
                .flags
                .contains(Flags::WRAPLINE)
        };
        let top = -i32::try_from(grid.display_offset()).unwrap_or(0);
        let end = top + i32::try_from(t.screen_lines()).unwrap_or(1) - 1;
        let mut out = Vec::new();
        let mut row = top;
        while row > topmost(t) && top - row < WHOLE && wraps(row - 1) {
            row -= 1;
        }
        let mut text = String::new();
        // The byte each cell starts at.
        let mut cells: Vec<(usize, i32, usize)> = Vec::new();
        while row <= end {
            text.clear();
            cells.clear();
            loop {
                for col in 0..cols {
                    let cell = &grid[Line(row)][Column(col)];
                    if !(cell.flags)
                        .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
                    {
                        cells.push((text.len(), row, col));
                        text.push(if cell.c == '\0' || marks::is_sentinel(cell.c) {
                            ' '
                        } else {
                            cell.c
                        });
                    }
                }
                row += 1;
                if !wraps(row - 1) || row > bottommost(t) || row > end + WHOLE {
                    break;
                }
            }
            for (range, kind) in hints::find(&text) {
                let from = cells.partition_point(|c| c.0 < range.start);
                let seen = cells[from..]
                    .iter()
                    .take_while(|c| c.0 < range.end)
                    .find(|c| (top..=end).contains(&c.1));
                if let Some(&(_, r, col)) = seen {
                    out.push(Hint {
                        kind,
                        text: text[range].to_string(),
                        row: u16::try_from(r - top).unwrap_or(0),
                        col: u16::try_from(col).unwrap_or(0),
                    });
                }
            }
        }
        out
    }
}

/// Rows looked at beyond each edge of the view for the rest of a wrapped line.
const WHOLE: i32 = 32;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_mean_the_same_on_a_russian_layout() {
        let plain = |k: &str| ask(k, Some(k), false, false);
        for (ru, us) in [
            ("о", "j"),
            ("л", "k"),
            ("м", "v"),
            ("н", "y"),
            ("а", "f"),
            ("ц", "w"),
        ] {
            assert_eq!(plain(ru), plain(us), "{ru}");
            assert!(plain(us).is_some());
        }
        assert_eq!(
            ask("м", Some("М"), false, true),
            Some(Ask::Mark(SelectKind::Line))
        );
        assert_eq!(
            ask("v", None, false, true),
            Some(Ask::Mark(SelectKind::Line))
        );
        assert_eq!(
            ask("м", None, true, false),
            Some(Ask::Mark(SelectKind::Block))
        );
        assert_eq!(
            ask("4", Some("$"), false, true),
            Some(Ask::Go(Step::LineEnd))
        );
        assert_eq!(ask("escape", None, false, false), Some(Ask::Back));
        for nothing in ["x", "f5", "tab", "ж"] {
            assert_eq!(plain(nothing), None, "{nothing}");
        }
    }
}
