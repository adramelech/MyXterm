//! A new file takes the place of an old one, in one step: whoever opens the name gets one or the other, never half.

#![deny(unsafe_op_in_unsafe_fn)]

use std::io;
use std::path::Path;

/// `new` is `old` from now on. Both are in the same folder, and `old` exists.
///
/// On Windows the new file gets the old one's permissions, creation time, attributes and named streams; elsewhere the
/// caller has given `new` what it should have. A link at `old` is replaced itself, not what it leads to.
pub fn replace(new: &Path, old: &Path) -> io::Result<()> {
    #[cfg(windows)]
    return win::replace(new, old);
    #[cfg(not(windows))]
    std::fs::rename(new, old)
}

#[cfg(windows)]
mod win {
    use std::io;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use windows_sys::Win32::Foundation::{
        ERROR_CALL_NOT_IMPLEMENTED, ERROR_INVALID_FUNCTION, ERROR_NOT_SUPPORTED,
    };
    use windows_sys::Win32::Storage::FileSystem::ReplaceFileW;

    fn wide(p: &Path) -> io::Result<Vec<u16>> {
        let mut w: Vec<u16> = p.as_os_str().encode_wide().collect();
        if w.contains(&0) {
            return Err(io::Error::from(io::ErrorKind::InvalidInput));
        }
        w.push(0);
        Ok(w)
    }

    pub fn replace(new: &Path, old: &Path) -> io::Result<()> {
        let (n, o) = (wide(new)?, wide(old)?);
        // SAFETY: both are zero-terminated UTF-16 strings that live over the call; no backup name, and the two reserved
        // pointers are null, as documented.
        let done = unsafe {
            ReplaceFileW(
                o.as_ptr(),
                n.as_ptr(),
                std::ptr::null(),
                0,
                std::ptr::null(),
                std::ptr::null(),
            )
        };
        if done != 0 {
            return Ok(());
        }
        let e = io::Error::last_os_error();
        let code = e.raw_os_error().unwrap_or(0) as u32;
        // Some network and FAT disks don't have it; they have no permissions to keep either.
        if matches!(
            code,
            ERROR_NOT_SUPPORTED | ERROR_INVALID_FUNCTION | ERROR_CALL_NOT_IMPLEMENTED
        ) {
            return std::fs::rename(new, old);
        }
        Err(e)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_new_file_is_at_the_old_name() {
        let d = tempfile::tempdir().expect("folder");
        let (new, old) = (d.path().join("new"), d.path().join("old \u{17e}"));
        std::fs::write(&new, b"new").expect("write");
        std::fs::write(&old, b"old").expect("write");
        replace(&new, &old).expect("replaced");
        assert_eq!(std::fs::read(&old).expect("read"), b"new");
        assert!(!new.exists());
        assert!(replace(&new, &old).is_err(), "nothing to put there");
        assert_eq!(std::fs::read(&old).expect("read"), b"new");
    }

    #[cfg(windows)]
    #[test]
    fn a_named_stream_stays() {
        let d = tempfile::tempdir().expect("folder");
        let (new, old) = (d.path().join("new"), d.path().join("old"));
        std::fs::write(&new, b"new").expect("write");
        std::fs::write(&old, b"old").expect("write");
        let stream = d.path().join("old:note");
        std::fs::write(&stream, b"kept").expect("a disk with streams");
        replace(&new, &old).expect("replaced");
        assert_eq!(std::fs::read(&old).expect("read"), b"new");
        assert_eq!(std::fs::read(&stream).expect("read"), b"kept");
    }
}
