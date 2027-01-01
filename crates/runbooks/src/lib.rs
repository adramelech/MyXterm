//! Runbooks (AUTO-106): notes in Markdown that belong to a session or a folder, with command lines that go into the
//! terminal when the user presses one.
//!
//! No UI and no terminal here: [`rows`] reads a small part of Markdown into rows to draw, [`Store`] keeps the texts.
//! A [`Row::Command`] is always one line without a line break, so putting it into a terminal can't run it.

#![forbid(unsafe_code)]

mod markdown;
mod store;

pub use markdown::{MAX_ROWS, Row, Span, Style, rows};
pub use store::{Error, Store, id_of_session, new_folder_id};

/// Most notes in the file.
pub const MAX_NOTES: usize = 2000;
/// Longest text, in bytes.
pub const MAX_TEXT: usize = 64 * 1024;
/// Most lines of a text.
pub const MAX_LINES: usize = 1000;

/// Why a text can't be kept as it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    Long,
    /// A control character other than a tab or a line break: it would act on the terminal, unseen.
    Control,
}

/// `text` as it is kept: line breaks as `\n`, none at the ends. Empty: there is no note.
pub fn clean(text: &str) -> Result<String, Refused> {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let text = text.trim_end().trim_start_matches('\n');
    if text.len() > MAX_TEXT || text.split('\n').count() > MAX_LINES {
        return Err(Refused::Long);
    }
    if (text.chars()).any(|c| c.is_control() && !matches!(c, '\t' | '\n')) {
        return Err(Refused::Control);
    }
    Ok(text.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_kept_is_trimmed_and_capped() {
        assert_eq!(clean("\r\n# A\r\nb\t\n\n"), Ok("# A\nb".into()));
        assert_eq!(clean(" \n "), Ok(String::new()));
        assert_eq!(clean("a\u{1b}[2J"), Err(Refused::Control));
        assert_eq!(clean(&"x\n".repeat(MAX_LINES + 1)), Err(Refused::Long));
        assert!(clean(&vec!["x"; MAX_LINES].join("\n")).is_ok());
        assert_eq!(clean(&"x".repeat(MAX_TEXT + 1)), Err(Refused::Long));
    }
}
