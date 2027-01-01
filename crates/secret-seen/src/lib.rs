//! Password managers mark what they copy, so that programs which pass the clipboard on by themselves leave it alone. A
//! remote desktop that gets the clipboard with the keyboard is such a program (review REMOTE_DESKTOPS_CODE_R1 S4).
//!
//! macOS: the type of nspasteboard.org. Windows: the format that clipboard managers look for. Linux: `false`; GPUI doesn't
//! tell which kinds of data the clipboard has, and the mark there is one of them (`x-kde-passwordManagerHint`).

#![deny(unsafe_code)]

/// The clipboard holds something marked as a secret. Only the kinds of data are looked at, never the data.
pub fn marked() -> bool {
    os::marked()
}

#[cfg(target_os = "macos")]
mod os {
    use objc2_app_kit::NSPasteboard;

    const MARK: &str = "org.nspasteboard.ConcealedType";

    pub fn marked() -> bool {
        on(&NSPasteboard::generalPasteboard())
    }

    pub fn on(board: &NSPasteboard) -> bool {
        board
            .types()
            .is_some_and(|t| (0..t.count()).any(|i| t.objectAtIndex(i).to_string() == MARK))
    }

    #[cfg(test)]
    #[test]
    fn a_marked_text_is_told_from_a_plain_one() {
        use objc2_foundation::NSString;
        // One of its own, never the person's.
        let board = NSPasteboard::pasteboardWithUniqueName();
        let put = |kind: &str| {
            board.setString_forType(&NSString::from_str("x"), &NSString::from_str(kind));
        };
        board.clearContents();
        put("public.utf8-plain-text");
        assert!(!on(&board));
        put(MARK);
        assert!(on(&board));
        board.clearContents();
        assert!(!on(&board));
    }
}

#[cfg(windows)]
mod os {
    use windows_sys::Win32::System::DataExchange::{
        IsClipboardFormatAvailable, RegisterClipboardFormatW,
    };

    const MARK: &str = "ExcludeClipboardContentFromMonitorProcessing";

    #[allow(unsafe_code)]
    pub fn marked() -> bool {
        let name: Vec<u16> = MARK.encode_utf16().chain([0]).collect();
        // SAFETY: a text with a zero at its end; the second call is a question about a number. Neither opens the clipboard.
        unsafe {
            let format = RegisterClipboardFormatW(name.as_ptr());
            format != 0 && IsClipboardFormatAvailable(format) != 0
        }
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
mod os {
    pub fn marked() -> bool {
        false
    }
}
