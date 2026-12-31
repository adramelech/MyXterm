use objc2_app_kit::{NSPasteboard, NSPasteboardContentsOptions, NSPasteboardTypeString};
use objc2_foundation::NSString;

/// nspasteboard.org: "a secret", and "it will not stay long".
const MARKS: [&str; 2] = [
    "org.nspasteboard.ConcealedType",
    "org.nspasteboard.TransientType",
];

pub fn copy(secret: &str) -> Option<i64> {
    put(&NSPasteboard::generalPasteboard(), secret)
}

pub fn clear(count: i64) {
    take_back(&NSPasteboard::generalPasteboard(), count);
}

fn put(board: &NSPasteboard, secret: &str) -> Option<i64> {
    // Not to the person's other devices.
    board.prepareForNewContentsWithOptions(NSPasteboardContentsOptions::CurrentHostOnly);
    // The marks first: a manager that looks in between must not find a text without them.
    let empty = NSString::from_str("");
    for m in MARKS {
        board.setString_forType(&empty, &NSString::from_str(m));
    }
    // SAFETY: a constant of AppKit, there for the whole life of the program.
    let text = unsafe { NSPasteboardTypeString };
    let done = board.setString_forType(&NSString::from_str(secret), text);
    done.then(|| board.changeCount() as i64)
}

fn take_back(board: &NSPasteboard, count: i64) {
    if board.changeCount() as i64 == count {
        board.clearContents();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// On a clipboard of its own, never on the person's.
    #[test]
    fn a_secret_is_marked_and_taken_back() {
        let board = NSPasteboard::pasteboardWithUniqueName();
        // SAFETY: as above.
        let kind = unsafe { NSPasteboardTypeString };
        let text = || board.stringForType(kind).map(|t| t.to_string());
        let first = put(&board, "secret").expect("copied");
        assert_eq!(text().as_deref(), Some("secret"));
        let there = |m: &str| board.stringForType(&NSString::from_str(m)).is_some();
        assert!(MARKS.iter().all(|m| there(m)));
        take_back(&board, first);
        assert_eq!(text(), None);

        let old = put(&board, "secret").expect("copied");
        board.clearContents();
        board.setString_forType(&NSString::from_str("the person's own"), kind);
        take_back(&board, old);
        assert_eq!(text().as_deref(), Some("the person's own"));
    }
}
