//! Pasting a picture or files into a terminal (XFER-105): the decisions, without UI and without a connection.
//!
//! - [`choose`]: what a clipboard with several things in it means.
//! - [`picture`]: a clipboard picture as a file, checked and bounded, with a small copy to show.
//! - [`stage`]: that file on this computer, private, gone when it isn't needed any more.
//! - [`place`]: the folder on the server.
//! - [`quote`]: a path as one word of a shell's command line.
//! - [`flow`]: an upload that ends, and whether its path may still be typed at the prompt.

#![forbid(unsafe_code)]

pub mod flow;
pub mod picture;
pub mod place;
pub mod quote;
pub mod stage;

/// Most files and folders one paste takes; more is a job for the Files panel.
pub const MAX_ITEMS: usize = 50;

/// What a paste is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Content {
    Files,
    Text,
    Picture,
}

/// Files win over text (a file manager puts the names there as text too), text wins over a picture (a word processor
/// puts a picture of the text there).
pub fn choose(files: bool, text: bool, picture: bool) -> Option<Content> {
    match (files, text, picture) {
        (true, ..) => Some(Content::Files),
        (_, true, _) => Some(Content::Text),
        (_, _, true) => Some(Content::Picture),
        _ => None,
    }
}

/// `count` random bytes as hex digits.
fn random_hex(count: usize) -> std::io::Result<String> {
    let mut bytes = [0u8; 16];
    let bytes = &mut bytes[..count.min(16)];
    getrandom::fill(bytes).map_err(|e| std::io::Error::other(e.to_string()))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_win_over_text_and_text_over_a_picture() {
        use Content::*;
        for (f, t, p, want) in [
            (true, true, true, Some(Files)),
            (true, false, false, Some(Files)),
            (false, true, true, Some(Text)),
            (false, false, true, Some(Picture)),
            (false, false, false, None),
        ] {
            assert_eq!(choose(f, t, p), want);
        }
    }

    #[test]
    fn random_names_differ() {
        let a = random_hex(8).expect("random");
        assert_eq!(a.len(), 16);
        assert_ne!(a, random_hex(8).expect("random"));
    }
}
