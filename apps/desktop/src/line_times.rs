//! Line times (TERM-123): when each line of output was received, drawn in the free space at the right end of the line.
//! The grid keeps its size and no output is ever covered: a line without room for its time shows none (copying still
//! has it). The times are stored by `myxterm_terminal` (`times.rs`), only while they are shown.

use crate::env_tint::mix;
use crate::theme::lit;
use gpui::{App, Pixels, SharedString, TextAlign, TextRun, Window, point};
use myxterm_terminal::{Palette, Snapshot, SnapshotLine, contrast_ratio};
use std::sync::atomic::{AtomicBool, Ordering};
use unicode_width::UnicodeWidthChar;

/// The same zone as the time stamps of session logs, so that the two can be compared.
static UTC: AtomicBool = AtomicBool::new(false);

pub(crate) fn set_utc(on: bool) {
    UTC.store(on, Ordering::Relaxed);
}

/// Formats many times with one look at the system's time zone.
pub(crate) struct Clock {
    zone: jiff::tz::TimeZone,
    utc: bool,
}

impl Clock {
    pub(crate) fn new() -> Clock {
        Clock::of(UTC.load(Ordering::Relaxed))
    }

    fn of(utc: bool) -> Clock {
        let zone = if utc {
            jiff::tz::TimeZone::UTC
        } else {
            jiff::tz::TimeZone::system()
        };
        Clock { zone, utc }
    }

    fn text(&self, ms: u64, local: &str, utc: &str) -> String {
        i64::try_from(ms)
            .ok()
            .and_then(|ms| jiff::Timestamp::from_millisecond(ms).ok())
            .map(|t| {
                let format = if self.utc { utc } else { local };
                t.to_zoned_datetime(self.zone.clone())
                    .strftime(format)
                    .to_string()
            })
            .unwrap_or_default()
    }

    /// On the screen: 14:03:07.120, or 12:03:07.120Z.
    pub(crate) fn short(&self, ms: u64) -> String {
        self.text(ms, "%H:%M:%S%.3f", "%H:%M:%S%.3fZ")
    }

    /// Copied with the text: as in the session log, with the date and the offset.
    pub(crate) fn full(&self, ms: u64) -> String {
        self.text(ms, "%Y-%m-%dT%H:%M:%S%.3f%:z ", "%Y-%m-%dT%H:%M:%S%.3fZ ")
    }

    /// Cells one time takes on the screen.
    fn cells(&self) -> usize {
        if self.utc { 13 } else { 12 }
    }
}

/// The first cell after everything visible on the line: text, a coloured background or a selection.
fn end_of(line: &SnapshotLine) -> usize {
    let (mut col, mut end, mut byte) = (0, 0, 0);
    for run in &line.runs {
        let Some(text) = line.text.get(byte..byte + run.len) else {
            break;
        };
        for c in text.chars() {
            col += UnicodeWidthChar::width(c).unwrap_or(1);
            if !c.is_whitespace() || run.bg.is_some() || run.selected || run.underline {
                end = col;
            }
        }
        byte += run.len;
    }
    end
}

/// Which rows show which time. A wrapped line shows it on its first row that has room.
pub(crate) fn places(snap: &Snapshot, cells: usize) -> Vec<(usize, u64)> {
    let mut out = Vec::new();
    // One free cell at the edge (the scrollbar) and one after the text.
    let Some(start) = usize::from(snap.cols).checked_sub(cells + 1) else {
        return out;
    };
    let cursor = snap
        .cursor
        .filter(|c| c.visible && usize::from(c.col) + 1 >= start)
        .map(|c| usize::from(c.row));
    let mut waiting = None;
    for (row, line) in snap.lines.iter().enumerate() {
        if !line.time.continues {
            waiting = line.time.ms;
        }
        if let Some(ms) = waiting
            && end_of(line) < start
            && cursor != Some(row)
        {
            out.push((row, ms));
            waiting = None;
        }
    }
    out
}

/// Quieter than the output, but readable (4.5:1) on this pane's background.
pub(crate) fn colour(palette: &Palette) -> u32 {
    let quiet = mix(palette.foreground, palette.background, 40);
    if contrast_ratio(quiet, palette.background) >= 4.5 {
        quiet
    } else {
        palette.foreground
    }
}

pub(crate) struct Cells {
    pub origin: gpui::Point<Pixels>,
    pub width: Pixels,
    pub height: Pixels,
}

pub(crate) fn paint(
    snap: &Snapshot,
    palette: &Palette,
    at: Cells,
    (font, size): (gpui::Font, Pixels),
    window: &mut Window,
    cx: &mut App,
) {
    if snap.lines.iter().all(|l| l.time.ms.is_none()) {
        return;
    }
    let clock = Clock::new();
    let start = usize::from(snap.cols).saturating_sub(clock.cells() + 1);
    let run = TextRun {
        len: clock.cells(),
        font,
        color: lit(colour(palette)),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    for (row, ms) in places(snap, clock.cells()) {
        let text = clock.short(ms);
        if text.len() != run.len {
            continue;
        }
        let shaped = window.text_system().shape_line(
            SharedString::from(text),
            size,
            std::slice::from_ref(&run),
            Some(at.width),
        );
        let x = at.origin.x + at.width * start as f32;
        let y = at.origin.y + at.height * row as f32;
        let _ = shaped.paint(point(x, y), at.height, TextAlign::Left, None, window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use myxterm_terminal::{Cursor, RowTime, Run};

    fn line(text: &str, cols: usize, ms: Option<u64>, continues: bool) -> SnapshotLine {
        let text = format!("{text:cols$}");
        SnapshotLine {
            runs: vec![Run {
                len: text.len(),
                fg: 0,
                bg: None,
                bold: false,
                italic: false,
                underline: false,
                selected: false,
                link: false,
                link_hover: false,
            }],
            text,
            time: RowTime { ms, continues },
            ..Default::default()
        }
    }

    fn snap(cols: u16, lines: Vec<SnapshotLine>) -> Snapshot {
        Snapshot {
            cols,
            rows: lines.len() as u16,
            lines,
            ..Default::default()
        }
    }

    #[test]
    fn a_time_never_covers_output_the_cursor_or_a_coloured_background() {
        // 30 columns, 12 for a time: it starts at column 17.
        let full = "x".repeat(17);
        let mut s = snap(
            30,
            vec![
                line("short", 30, Some(1), false),
                line(&full[..16], 30, Some(2), false),
                line(&full, 30, Some(3), false),
                line("short", 30, Some(4), false),
                line("", 30, None, false),
            ],
        );
        s.lines[3].runs[0].bg = Some(0xff0000);
        assert_eq!(places(&s, 12), [(0, 1), (1, 2)]);
        s.cursor = Some(Cursor {
            col: 16,
            row: 0,
            visible: true,
        });
        assert_eq!(places(&s, 12), [(1, 2)]);
        assert!(places(&snap(12, s.lines), 12).is_empty(), "too narrow");
    }

    #[test]
    fn a_wrapped_line_shows_its_time_once_on_the_first_row_with_room() {
        let full = "x".repeat(30);
        let s = snap(
            30,
            vec![
                line("tail of a line above", 30, None, true),
                line(&full, 30, Some(5), false),
                line("rest", 30, None, true),
                line("more", 30, None, true),
                line(&full, 30, Some(6), false),
                line("next", 30, None, false),
            ],
        );
        assert_eq!(places(&s, 12), [(2, 5)]);
    }

    #[test]
    fn times_have_a_fixed_width_and_the_copied_form_is_the_logs() {
        let utc = Clock::of(true);
        assert_eq!(utc.short(1_798_178_226_007), "05:57:06.007Z");
        assert_eq!(utc.short(0).len(), utc.cells());
        assert_eq!(utc.full(1_798_178_226_007), "2026-12-25T05:57:06.007Z ");
        let local = Clock::of(false);
        assert_eq!(local.short(1_798_178_226_007).len(), local.cells());
        assert_eq!(
            local.full(1_798_178_226_007).len(),
            "2026-12-25T05:57:06.007+00:00 ".len()
        );
    }

    #[test]
    fn the_colour_is_readable_in_every_scheme() {
        for p in [Palette::default(), Palette::high_contrast()] {
            assert!(contrast_ratio(colour(&p), p.background) >= 4.5);
        }
    }
}
