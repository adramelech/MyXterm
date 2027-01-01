use std::ptr::null_mut;
use std::time::Duration;
use windows_sys::Win32::Foundation::{GlobalFree, HANDLE};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardSequenceNumber, OpenClipboard,
    RegisterClipboardFormatW, SetClipboardData,
};
use windows_sys::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};

const CF_UNICODETEXT: u32 = 13;
/// Four bytes of zero in each: "no". Not in Windows' history, not in the cloud, and nothing for other managers.
const MARKS: [&str; 3] = [
    "CanIncludeInClipboardHistory",
    "CanUploadToCloudClipboard",
    "ExcludeClipboardContentFromMonitorProcessing",
];

/// The clipboard, open for this program until it is dropped.
struct Open;

impl Open {
    fn new() -> Option<Open> {
        // Another program may have it for a moment.
        for _ in 0..10 {
            // SAFETY: no window; closed by `Drop`.
            if unsafe { OpenClipboard(null_mut()) } != 0 {
                return Some(Open);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        None
    }

    fn empty(&self) -> bool {
        // SAFETY: it is open.
        unsafe { EmptyClipboard() != 0 }
    }

    fn set(&self, format: u32, data: &[u8]) -> bool {
        if format == 0 || data.is_empty() {
            return false;
        }
        // SAFETY: the block is as long as `data`, is written to only while it is locked, and belongs to the system as
        // soon as SetClipboardData took it; else it is freed here.
        unsafe {
            let block = GlobalAlloc(GMEM_MOVEABLE, data.len());
            if block.is_null() {
                return false;
            }
            let to = GlobalLock(block);
            if to.is_null() {
                GlobalFree(block);
                return false;
            }
            std::ptr::copy_nonoverlapping(data.as_ptr(), to.cast::<u8>(), data.len());
            GlobalUnlock(block);
            if SetClipboardData(format, block as HANDLE).is_null() {
                GlobalFree(block);
                return false;
            }
        }
        true
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        // SAFETY: opened by `new`.
        unsafe { CloseClipboard() };
    }
}

fn count() -> i64 {
    // SAFETY: no arguments. 0: no access to it, which no `copy` gives back.
    i64::from(unsafe { GetClipboardSequenceNumber() })
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

pub fn copy(secret: &str) -> Option<i64> {
    let c = Open::new()?;
    if !c.empty() {
        return None;
    }
    // The marks first, and no text without them.
    let marked = MARKS.iter().all(|m| {
        let name = wide(m);
        // SAFETY: a text with a zero at its end.
        let format = unsafe { RegisterClipboardFormatW(name.as_ptr()) };
        c.set(format, &0u32.to_ne_bytes())
    });
    let mut text: Vec<u8> = wide(secret).iter().flat_map(|u| u.to_ne_bytes()).collect();
    let done = marked && c.set(CF_UNICODETEXT, &text);
    text.fill(0);
    std::hint::black_box(&text);
    if !done {
        c.empty();
        return None;
    }
    drop(c);
    Some(count()).filter(|n| *n != 0)
}

pub fn clear(at: i64) {
    if count() != at {
        return;
    }
    if let Some(c) = Open::new()
        && count() == at
    {
        c.empty();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::System::DataExchange::IsClipboardFormatAvailable;

    fn there(name: &str) -> bool {
        let name = wide(name);
        // SAFETY: a text with a zero at its end.
        unsafe { IsClipboardFormatAvailable(RegisterClipboardFormatW(name.as_ptr())) != 0 }
    }

    /// Windows has one clipboard, the person's: only on CI's computers.
    #[test]
    fn a_secret_is_marked_and_taken_back() {
        if std::env::var_os("GITHUB_ACTIONS").is_none() {
            return;
        }
        let first = copy("secret").expect("copied");
        assert!(MARKS.iter().all(|m| there(m)));
        // SAFETY: only a question.
        let text = || unsafe { IsClipboardFormatAvailable(CF_UNICODETEXT) != 0 };
        assert!(text());
        clear(first);
        assert!(!text());
        let old = copy("secret").expect("copied");
        copy("another").expect("copied");
        clear(old);
        assert!(text(), "somebody else's text stays");
    }
}
