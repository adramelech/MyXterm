//! Whether the computer's screen is locked at this moment, asked once and not watched: a locked screen means that nobody
//! is at this computer (anti-idle, SSH-115).
//!
//! - macOS: `CGSessionCopyCurrentDictionary` has the key `CGSSessionScreenIsLocked` while the screen is locked. The key is
//!   not in Apple's documentation; without it the answer is "not locked".
//! - Windows: the documented `WTSSessionInfoEx` of this session. (Windows 7 and Server 2008 R2 answer it the wrong way
//!   round; MyXterm doesn't run there.)
//! - Linux: there is no one place to ask without a D-Bus call that can block, so the answer is `None`.

#![deny(unsafe_code)]

/// `None`: this system can't tell.
pub fn locked() -> Option<bool> {
    imp::locked()
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
mod imp {
    use std::ffi::{CStr, c_char, c_void};

    type Ref = *const c_void;
    const UTF8: u32 = 0x0800_0100;

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGSessionCopyCurrentDictionary() -> Ref;
    }
    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFStringCreateWithCString(allocator: Ref, text: *const c_char, encoding: u32) -> Ref;
        fn CFDictionaryGetValue(dict: Ref, key: Ref) -> Ref;
        fn CFGetTypeID(v: Ref) -> usize;
        fn CFBooleanGetTypeID() -> usize;
        fn CFBooleanGetValue(v: Ref) -> u8;
        fn CFRelease(v: Ref);
    }

    const KEY: &CStr = c"CGSSessionScreenIsLocked";

    pub(super) fn locked() -> Option<bool> {
        // SAFETY: "Copy" and "Create" give references this function owns and releases once each, after the last use of what
        // is read out of them; null is checked before every use. `KEY` is a NUL-terminated string that lives for ever, and
        // the value is read as a boolean only when its type says so.
        unsafe {
            // Null: no window session (ssh, a daemon).
            let dict = CGSessionCopyCurrentDictionary();
            if dict.is_null() {
                return None;
            }
            let key = CFStringCreateWithCString(std::ptr::null(), KEY.as_ptr(), UTF8);
            let mut on = false;
            if !key.is_null() {
                let v = CFDictionaryGetValue(dict, key);
                on = !v.is_null()
                    && (CFGetTypeID(v) != CFBooleanGetTypeID() || CFBooleanGetValue(v) != 0);
                CFRelease(key);
            }
            CFRelease(dict);
            Some(on)
        }
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
mod imp {
    use windows_sys::Win32::System::RemoteDesktop::{
        WTS_CURRENT_SERVER_HANDLE, WTS_CURRENT_SESSION, WTS_SESSIONSTATE_LOCK,
        WTS_SESSIONSTATE_UNLOCK, WTSFreeMemory, WTSINFOEXW, WTSQuerySessionInformationW,
        WTSSessionInfoEx,
    };

    pub(super) fn locked() -> Option<bool> {
        let mut buffer: *mut u16 = std::ptr::null_mut();
        let mut len = 0u32;
        // SAFETY: two out-parameters of the right types. After success `buffer` is memory of the system that is read only
        // if it is at least a WTSINFOEXW long (the system aligns it for that) and freed once, after the last read.
        unsafe {
            let ok = WTSQuerySessionInformationW(
                WTS_CURRENT_SERVER_HANDLE,
                WTS_CURRENT_SESSION,
                WTSSessionInfoEx,
                &mut buffer,
                &mut len,
            );
            if ok == 0 || buffer.is_null() {
                return None;
            }
            let info = buffer.cast::<WTSINFOEXW>();
            let state = (len as usize >= size_of::<WTSINFOEXW>() && (*info).Level == 1)
                .then(|| (*info).Data.WTSInfoExLevel1.SessionFlags as u32);
            WTSFreeMemory(buffer.cast());
            match state? {
                WTS_SESSIONSTATE_LOCK => Some(true),
                WTS_SESSIONSTATE_UNLOCK => Some(false),
                _ => None,
            }
        }
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
mod imp {
    pub(super) fn locked() -> Option<bool> {
        None
    }
}

#[cfg(test)]
mod tests {
    /// Asking works and gives back what it took; the answer depends on the computer.
    #[test]
    fn it_can_be_asked_many_times() {
        let first = super::locked();
        for _ in 0..200 {
            let _ = super::locked();
        }
        if cfg!(target_os = "linux") {
            assert_eq!(first, None);
        }
    }
}
