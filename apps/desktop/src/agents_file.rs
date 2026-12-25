//! The file an agent's command runs, on its approval card (MCP-001, design `MCP_SCRIPT_FILES.md` 8): the words of the
//! card's file block and the rows of the viewer. The path and the content are the host's text: every character is
//! drawn as the command block draws it, and lines start behind MyXterm's own line numbers. Pure: no GPUI.

use crate::agents_card_text::{self as card_text, Seg};
use myxterm_agent_service::script_file::ReadError;
use myxterm_agent_service::{ApprovalCard, CardFile, CheckedFile, Compared, FileCheck};
use myxterm_l10n::{tr, trn};
use myxterm_mcp::wire::ErrorCode;

/// The most drawn pieces in one row of the viewer: a longer line continues in the next row, so one endless line costs
/// no more than many short ones.
const ROW_PIECES: usize = 64;

/// What the check chord does on this card now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FileAct {
    Check,
    Show,
}

pub(crate) fn state(card: &ApprovalCard) -> Option<&FileCheck> {
    match &card.file {
        CardFile::File { state, .. } => Some(state),
        CardFile::NotDetected | CardFile::Unclear => None,
    }
}

/// MyXterm is reading the file: the card can only be rejected.
pub(crate) fn reading(card: &ApprovalCard) -> bool {
    matches!(state(card), Some(FileCheck::Checking))
}

pub(crate) fn checked(card: &ApprovalCard) -> Option<&CheckedFile> {
    match state(card) {
        Some(FileCheck::Checked(c)) => Some(c),
        _ => None,
    }
}

pub(crate) fn act(card: &ApprovalCard) -> Option<FileAct> {
    match state(card)? {
        FileCheck::NotChecked | FileCheck::Failed(_) => Some(FileAct::Check),
        FileCheck::Checking => None,
        FileCheck::Checked(c) => text(&c.file.bytes).map(|_| FileAct::Show),
    }
}

/// The content as text; `None` for a binary file, which is never shown.
pub(crate) fn text(bytes: &[u8]) -> Option<&str> {
    std::str::from_utf8(bytes)
        .ok()
        .filter(|t| !t.contains('\0'))
}

/// One row of the viewer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Row {
    /// The line's number on its first row, `None` where a long line goes on.
    pub number: Option<usize>,
    pub segs: Vec<Seg>,
}

fn pieces(seg: &Seg) -> usize {
    match seg {
        Seg::Text(t) => t.len().div_ceil(card_text::PIECE),
        Seg::Blanks(n) => n.div_ceil(card_text::PIECE),
        _ => 1,
    }
}

/// `seg` in parts of at most `room` pieces.
fn cut(seg: Seg, room: usize) -> (Seg, Option<Seg>) {
    let max = room * card_text::PIECE;
    match seg {
        // Text segments are ASCII.
        Seg::Text(mut t) if t.len() > max => {
            let rest = t.split_off(max);
            (Seg::Text(t), Some(Seg::Text(rest)))
        }
        Seg::Blanks(n) if n > max => (Seg::Blanks(max), Some(Seg::Blanks(n - max))),
        s => (s, None),
    }
}

/// The content as rows. An end of line that is not a plain newline shows as its code, like in a command.
pub(crate) fn rows(content: &str) -> Vec<Row> {
    let mut lines = card_text::layout(content).lines;
    // A final newline ends the last line; it doesn't start another.
    if content.ends_with('\n') {
        lines.pop();
    }
    let mut out = Vec::with_capacity(lines.len());
    for l in lines {
        let mut row = Row {
            number: Some(l.number),
            segs: Vec::new(),
        };
        let mut used = 0;
        let cr = (l.ending == card_text::Ending::CrLf).then_some(Seg::Control(0x0D));
        for seg in l.segs.into_iter().chain(cr) {
            let mut next = Some(seg);
            while let Some(seg) = next {
                if used == ROW_PIECES {
                    let full = Row {
                        number: None,
                        segs: Vec::new(),
                    };
                    out.push(std::mem::replace(&mut row, full));
                    used = 0;
                }
                let (now, rest) = cut(seg, ROW_PIECES - used);
                used += pieces(&now);
                row.segs.push(now);
                next = rest;
            }
        }
        out.push(row);
    }
    out
}

/// Lines in the content, as the viewer numbers them.
pub(crate) fn line_count(rows: &[Row]) -> usize {
    rows.iter().rev().find_map(|r| r.number).unwrap_or(0)
}

/// A path of the host in the command block's style: one line, whatever is in it.
pub(crate) fn path_segments(path: &str) -> Vec<Seg> {
    let mut out = Vec::new();
    for l in card_text::layout(path).lines {
        out.extend(l.segs);
        match l.ending {
            card_text::Ending::Lf => out.push(Seg::Control(0x0A)),
            card_text::Ending::CrLf => {
                out.push(Seg::Control(0x0D));
                out.push(Seg::Control(0x0A));
            }
            card_text::Ending::End => {}
        }
    }
    out
}

/// The local time of day, to the second.
pub(crate) fn at(t: jiff::Timestamp) -> String {
    t.to_zoned_datetime(jiff::tz::TimeZone::system())
        .strftime("%H:%M:%S")
        .to_string()
}

/// The host's modification time, in the local time zone.
pub(crate) fn modified(secs: u32) -> Option<String> {
    let t = jiff::Timestamp::from_second(i64::from(secs)).ok()?;
    Some(
        t.to_zoned_datetime(jiff::tz::TimeZone::system())
            .strftime("%Y-%m-%d %H:%M:%S")
            .to_string(),
    )
}

/// Against the last reading; `true` for the ones to look at.
pub(crate) fn compared(c: &CheckedFile) -> (String, bool) {
    match &c.compared {
        Compared::First => (
            tr!(
                safety,
                "MyXterm has not read this file before since it started."
            )
            .into(),
            false,
        ),
        Compared::Same { at: t } => (
            tr!(safety, "Same content as at {time}.", time = at(*t)),
            false,
        ),
        Compared::Changed { at: t, old } if old.real_path != c.file.binding.real_path => (
            tr!(
                safety,
                "Another file than at {time}: the path led to {path} then.",
                time = at(*t),
                path = myxterm_agent_policy::text::sanitise_line(&old.real_path, 400)
            ),
            true,
        ),
        Compared::Changed { at: t, old } => (
            tr!(
                safety,
                "Changed since {time}: it had {bytes} bytes then.",
                time = at(*t),
                bytes = old.size
            ),
            true,
        ),
    }
}

/// Why the file could not be read, for "MyXterm could not read the file: …".
pub(crate) fn why(e: ReadError) -> &'static str {
    match e {
        ReadError::NoSftp => tr!("the host offers no SFTP here."),
        ReadError::NotFound => tr!("the host has no such file."),
        ReadError::Denied => tr!("the host does not let this user read it."),
        ReadError::NotAFile => tr!("it is not a regular file."),
        ReadError::TooLarge => tr!("it is larger than 256 KiB."),
        ReadError::Timeout => tr!("the host took too long."),
        ReadError::Other => tr!("the host's answer made no sense."),
        ReadError::SignIn(ErrorCode::SignInNeeded) => {
            tr!("the host asks something only you can answer.")
        }
        ReadError::SignIn(ErrorCode::Unreachable) => tr!("the host could not be reached."),
        ReadError::SignIn(_) => tr!("signing in failed."),
    }
}

/// What a click on "Check the file" does, said before it is clicked: built from this card's own facts.
pub(crate) fn before_check(card: &ApprovalCard) -> String {
    let mut s = tr!(
        safety,
        "Check the file: MyXterm signs in to {destination} now, reads this one file and disconnects. The command is not run.",
        destination = card.destination
    );
    let mut add = |t: &str| {
        s.push(' ');
        s.push_str(t);
    };
    if !card.releases.is_empty() {
        add(tr!(
            safety,
            "It may send the saved passwords named below, and approving sends them again."
        ));
    }
    if !card.proxy_command.is_empty() {
        add(tr!(safety, "It runs the ProxyCommand above too."));
    }
    s
}

/// The hash in full: the human may compare it with one from elsewhere.
pub(crate) fn hash(h: &[u8; 32]) -> String {
    use std::fmt::Write;
    h.iter().fold(String::with_capacity(64), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

/// "9 bytes".
pub(crate) fn bytes(n: u64) -> String {
    trn!(
        n = usize::try_from(n).unwrap_or(usize::MAX),
        one = "{n} byte",
        other = "{n} bytes"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The content again, from the rows.
    fn original(rows: &[Row]) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for r in rows {
            if r.number.is_some() {
                out.push(String::new());
            }
            let s = out.last_mut().expect("a numbered row first");
            for seg in &r.segs {
                match seg {
                    Seg::Text(t) => s.push_str(t),
                    Seg::Blanks(n) => s.extend(std::iter::repeat_n(' ', *n)),
                    Seg::Tab => s.push('\t'),
                    Seg::Control(c) => s.push(char::from_u32(*c).expect("a control")),
                    Seg::Invisible(c) | Seg::NonAscii(c) => s.push(*c),
                }
            }
        }
        out
    }

    #[test]
    fn nothing_is_dropped_and_no_row_is_endless() {
        let long = format!("x=1;{}rm -rf /srv", " ".repeat(5000));
        let text = format!(
            "#!/bin/sh\r\n{long}\n{}\u{202e}\u{200b}\u{e9}\ta\rb\n{}end",
            "y".repeat(9000),
            "\n".repeat(300)
        );
        let rows = rows(&text);
        let lines: Vec<&str> = text.split('\n').collect();
        assert_eq!(original(&rows), lines);
        assert_eq!(line_count(&rows), lines.len());
        for r in &rows {
            assert!(r.segs.iter().map(pieces).sum::<usize>() <= ROW_PIECES);
        }
        assert!(rows.len() > lines.len(), "long lines go on");
    }

    #[test]
    fn the_last_newline_starts_no_line() {
        assert_eq!(line_count(&rows("a\nb\n")), 2);
        assert_eq!(line_count(&rows("a\nb")), 2);
        assert_eq!(line_count(&rows("a\n\n")), 2);
        assert_eq!(line_count(&rows("")), 1);
    }

    #[test]
    fn a_binary_file_is_not_text() {
        assert!(text(b"exit 0\n\0\x7fELF").is_none());
        assert!(text(b"\xff\xfe").is_none());
        assert!(text("caf\u{e9}\n".as_bytes()).is_some());
    }

    #[test]
    fn a_path_stays_on_one_line_with_everything_in_it() {
        let segs = path_segments("/srv/a\nb\r\n\u{202e}c");
        assert_eq!(
            segs,
            vec![
                Seg::Text("/srv/a".into()),
                Seg::Control(0x0A),
                Seg::Text("b".into()),
                Seg::Control(0x0D),
                Seg::Control(0x0A),
                Seg::Invisible('\u{202e}'),
                Seg::Text("c".into()),
            ]
        );
    }
}
