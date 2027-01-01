//! Snippets (AUTO-001): commands the user saved under a name, with variables that are asked for at each use.
//!
//! No UI and no terminal here: what a snippet is, what its variables are, and `snippets.toml`. The file is plain text
//! and holds what the user typed into the editor, so the app warns when that looks like a password.

pub mod store;
mod vars;

pub use store::{Error, Store};
pub use vars::{Part, Var, fill, parts, variables};

use serde::{Deserialize, Serialize};

/// Most snippets in the file.
pub const MAX_SNIPPETS: usize = 2000;
/// Longest name, in characters.
pub const MAX_NAME: usize = 80;
/// Longest text, in bytes.
pub const MAX_TEXT: usize = 8 * 1024;
/// Most lines of a text.
pub const MAX_LINES: usize = 100;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Snippet {
    pub id: String,
    pub name: String,
    pub text: String,
}

/// Why a snippet can't be saved as it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    NoName,
    NoText,
    LongName,
    LongText,
    /// A control character other than a tab or a line break: it would act on the terminal, unseen.
    Control,
}

/// `name` and `text` as they are kept: ends trimmed, line breaks as `\n`.
pub fn clean(name: &str, text: &str) -> Result<(String, String), Refused> {
    let name = name.trim();
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let text = text.trim_matches('\n');
    if name.is_empty() {
        return Err(Refused::NoName);
    }
    if text.trim().is_empty() {
        return Err(Refused::NoText);
    }
    if name.chars().count() > MAX_NAME {
        return Err(Refused::LongName);
    }
    if text.len() > MAX_TEXT || text.split('\n').count() > MAX_LINES {
        return Err(Refused::LongText);
    }
    let bad = |c: char| c.is_control() && !matches!(c, '\t' | '\n');
    if name.chars().any(char::is_control) || text.chars().any(bad) {
        return Err(Refused::Control);
    }
    Ok((name.to_owned(), text.to_owned()))
}

/// `text` without the line breaks at its end, and without lines of blanks only there: each of them would press Enter in a
/// terminal. A file that was written by hand can have them. Empty if there is nothing else.
pub fn without_end(text: &str) -> &str {
    let end = text.trim_end().len();
    let breaks = |c: char| matches!(c, '\n'..='\r' | '\u{85}' | '\u{2028}' | '\u{2029}');
    // Blanks after the last word stay: "cd ".
    let blanks = text[end..].find(breaks).unwrap_or(text.len() - end);
    if end == 0 { "" } else { &text[..end + blanks] }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_break_is_left_at_the_end() {
        for (text, want) in [
            ("reboot\n", "reboot"),
            ("reboot\r", "reboot"),
            ("reboot\r\n", "reboot"),
            ("reboot\n\r\n\r\r\n", "reboot"),
            ("reboot \n  \n\t", "reboot "),
            ("a\u{2028}\u{85}", "a"),
            ("a\r\nb\r\n", "a\r\nb"),
            ("cd ", "cd "),
            (" id", " id"),
            ("\r\n\n", ""),
            (" \n ", ""),
            ("", ""),
        ] {
            assert_eq!(without_end(text), want, "{text:?}");
        }
    }

    #[test]
    fn what_is_kept_is_trimmed_and_capped() {
        assert_eq!(
            clean("  Disk use ", "\r\ndf -h\r\nmount\n\n"),
            Ok(("Disk use".into(), "df -h\nmount".into()))
        );
        // A line that starts with a space stays so: shells leave it out of their history.
        assert_eq!(clean("a", " id").expect("kept").1, " id");
        assert_eq!(clean(" ", "x"), Err(Refused::NoName));
        assert_eq!(clean("x", " \n "), Err(Refused::NoText));
        assert_eq!(clean(&"я".repeat(81), "x"), Err(Refused::LongName));
        assert_eq!(clean("x", &"x\n".repeat(200)), Err(Refused::LongText));
        assert_eq!(
            clean("x", &"x".repeat(MAX_TEXT + 1)),
            Err(Refused::LongText)
        );
        assert_eq!(clean("x", "a\u{1b}[2J"), Err(Refused::Control));
        assert_eq!(clean("a\nb", "x"), Err(Refused::Control));
    }
}
