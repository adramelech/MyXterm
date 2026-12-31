//! A new file takes the place of an old one, in one step: whoever opens the name gets one or the other, never half. And what
//! that needs: a new file that only its owner may open, and everything the old one had.

#![deny(unsafe_op_in_unsafe_fn)]

use std::fs::File;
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

/// Makes a file that wasn't there, open for reading and writing, and for nobody but its owner. On Windows that is so only
/// with `replaces`, for a file that gets the rights of another one by [`replace`]; else it has those of its folder.
pub fn create(path: &Path, replaces: bool) -> io::Result<File> {
    #[cfg(windows)]
    if replaces {
        return win::create(path);
    }
    let _ = replaces;
    let mut o = std::fs::OpenOptions::new();
    o.read(true).write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    o.open(path)
}

/// Gives `new` the ACL and the extended attributes of `old`; its permissions are right already. An error: not all of them.
/// Windows does it in [`replace`].
pub fn keep(old: &File, new: &File) -> io::Result<()> {
    #[cfg(target_os = "macos")]
    return mac::keep(old, new);
    #[cfg(target_os = "linux")]
    return linux::keep(old, new);
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = (old, new);
        Ok(())
    }
}

#[cfg(target_os = "macos")]
mod mac {
    use std::fs::File;
    use std::io;
    use std::os::fd::AsRawFd;

    pub fn keep(old: &File, new: &File) -> io::Result<()> {
        // SAFETY: both are open files that live over the call; no state is given, which the call allows.
        let r = unsafe {
            libc::fcopyfile(
                old.as_raw_fd(),
                new.as_raw_fd(),
                std::ptr::null_mut(),
                libc::COPYFILE_ACL | libc::COPYFILE_XATTR,
            )
        };
        match r {
            0 => Ok(()),
            _ => Err(io::Error::last_os_error()),
        }
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use std::ffi::CStr;
    use std::fs::File;
    use std::io;
    use std::os::fd::AsRawFd;

    /// More than any file system keeps for one file (64 KiB of names, 64 KiB a value).
    const MOST: usize = 64 << 10;

    /// What `call` writes into a room of [`MOST`] bytes.
    fn filled(call: impl Fn(*mut u8, usize) -> isize) -> io::Result<Vec<u8>> {
        let mut room = vec![0u8; MOST];
        let n = call(room.as_mut_ptr(), room.len());
        if n < 0 {
            return Err(io::Error::last_os_error());
        }
        room.truncate(n as usize);
        Ok(room)
    }

    fn get(f: &File, name: &CStr) -> io::Result<Vec<u8>> {
        // SAFETY: `name` ends in a zero byte, and `filled` gives a room of the length it says.
        filled(|room, len| unsafe {
            libc::fgetxattr(f.as_raw_fd(), name.as_ptr(), room.cast(), len)
        })
    }

    pub fn keep(old: &File, new: &File) -> io::Result<()> {
        // SAFETY: `filled` gives a room of the length it says.
        let names =
            filled(|room, len| unsafe { libc::flistxattr(old.as_raw_fd(), room.cast(), len) });
        let names = match names {
            Ok(n) => n,
            // The disk has none.
            Err(e) if e.raw_os_error() == Some(libc::ENOTSUP) => return Ok(()),
            Err(e) => return Err(e),
        };
        let mut lost = None;
        for name in names.split_inclusive(|b| *b == 0) {
            let Ok(name) = CStr::from_bytes_with_nul(name) else {
                continue;
            };
            let had = get(old, name)?;
            // Also the label that a new file here gets by itself, which may not be set.
            if get(new, name).is_ok_and(|has| has == had) {
                continue;
            }
            // SAFETY: `name` ends in a zero byte, and `had` lives over the call with the length given.
            let r = unsafe {
                libc::fsetxattr(
                    new.as_raw_fd(),
                    name.as_ptr(),
                    had.as_ptr().cast(),
                    had.len(),
                    0,
                )
            };
            if r != 0 {
                lost = Some(io::Error::last_os_error());
            }
        }
        lost.map_or(Ok(()), Err)
    }
}

#[cfg(windows)]
mod win {
    use std::fs::File;
    use std::io;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::FromRawHandle;
    use std::path::Path;
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Foundation::{
        ERROR_CALL_NOT_IMPLEMENTED, ERROR_INVALID_FUNCTION, ERROR_NOT_SUPPORTED, ERROR_SUCCESS,
        GENERIC_READ, GENERIC_WRITE, INVALID_HANDLE_VALUE, LocalFree,
    };
    use windows_sys::Win32::Security::Authorization::{
        ConvertStringSecurityDescriptorToSecurityDescriptorW, GetNamedSecurityInfoW,
        SDDL_REVISION_1, SE_FILE_OBJECT, SetNamedSecurityInfoW,
    };
    use windows_sys::Win32::Security::{
        ACL, DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES,
        UNPROTECTED_DACL_SECURITY_INFORMATION,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        CREATE_NEW, CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, ReplaceFileW,
    };

    /// All rights for the owner, none for anybody else, and nothing from the folder.
    const OWNER_ONLY: &str = "D:P(A;;FA;;;OW)";

    /// A descriptor that Windows made for us.
    struct Descriptor(PSECURITY_DESCRIPTOR);

    impl Drop for Descriptor {
        fn drop(&mut self) {
            // SAFETY: both calls that make one say to free it like this; it is used nowhere afterwards.
            unsafe { LocalFree(self.0) };
        }
    }

    pub fn create(path: &Path) -> io::Result<File> {
        let path = wide(path)?;
        let text: Vec<u16> = OWNER_ONLY.encode_utf16().chain([0]).collect();
        let mut d: PSECURITY_DESCRIPTOR = null_mut();
        // SAFETY: a zero-terminated text, and a place for the pointer; the size isn't asked for.
        let made = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                text.as_ptr(),
                SDDL_REVISION_1,
                &mut d,
                null_mut(),
            )
        };
        if made == 0 {
            return Err(io::Error::last_os_error());
        }
        let d = Descriptor(d);
        let rights = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: d.0,
            bInheritHandle: 0,
        };
        // SAFETY: the path is zero-terminated; `rights` and its descriptor live over the call.
        let h = unsafe {
            CreateFileW(
                path.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_READ,
                &rights,
                CREATE_NEW,
                FILE_ATTRIBUTE_NORMAL,
                null_mut(),
            )
        };
        if h == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: a new handle that nobody else has.
        Ok(unsafe { File::from_raw_handle(h) })
    }

    /// `new` gets the rights that `old` has. On a disk without rights there is nothing to give.
    fn same_rights(new: &[u16], old: &[u16]) -> io::Result<()> {
        let (mut dacl, mut d): (*mut ACL, PSECURITY_DESCRIPTOR) = (null_mut(), null_mut());
        // SAFETY: a zero-terminated path, and places for the two pointers that are asked for.
        let e = unsafe {
            GetNamedSecurityInfoW(
                old.as_ptr(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                null_mut(),
                null_mut(),
                &mut dacl,
                null_mut(),
                &mut d,
            )
        };
        if e != ERROR_SUCCESS {
            return Ok(());
        }
        let _d = Descriptor(d);
        // SAFETY: `dacl` points into `_d`, which lives over the call.
        let e = unsafe {
            SetNamedSecurityInfoW(
                new.as_ptr(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | UNPROTECTED_DACL_SECURITY_INFORMATION,
                null_mut(),
                null_mut(),
                dacl,
                null(),
            )
        };
        match e {
            ERROR_SUCCESS => Ok(()),
            e => Err(io::Error::from_raw_os_error(e as i32)),
        }
    }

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
            same_rights(&n, &o)?;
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

    /// Nobody else may read the new file while it is written, and afterwards it has the rights of the old one, with ReplaceFile
    /// and without.
    #[cfg(windows)]
    #[test]
    fn the_new_file_is_private_and_then_has_the_old_rights() {
        let d = tempfile::tempdir().expect("folder");
        let rights = |p: &Path| {
            let out = std::process::Command::new("icacls").arg(p).output();
            let text = String::from_utf8_lossy(&out.expect("icacls").stdout).into_owned();
            text.replace(&p.display().to_string(), "")
        };
        let (new, old) = (d.path().join("n"), d.path().join("o"));
        std::fs::write(&old, b"old").expect("write");
        let done = std::process::Command::new("icacls")
            .arg(&old)
            .args(["/grant", "*S-1-1-0:(R)"])
            .output();
        assert!(done.expect("icacls").status.success());
        let before = rights(&old);
        drop(create(&new, true).expect("new"));
        assert_ne!(rights(&new), before);
        assert_eq!(rights(&new).matches(":(").count(), 1, "{}", rights(&new));
        replace(&new, &old).expect("replaced");
        assert_eq!(rights(&old), before);
        // "Create again": nothing to take rights from.
        let plain = create(&d.path().join("p"), false).expect("new");
        drop(plain);
        let usual = d.path().join("u");
        std::fs::write(&usual, b"").expect("write");
        let (has, usual) = (rights(&d.path().join("p")), rights(&usual));
        assert!(has.contains(":("), "{has}");
        assert_eq!(has, usual, "those of its folder");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn attributes_stay() {
        use std::os::fd::AsRawFd;
        let d = tempfile::tempdir_in(".").expect("folder");
        let open = |n: &str| create(&d.path().join(n), true).expect("new");
        let (old, new) = (open("old"), open("new"));
        let (name, value) = (c"user.note", b"kept");
        // SAFETY: a zero-terminated name and a value of the length given.
        let r =
            unsafe { libc::fsetxattr(old.as_raw_fd(), name.as_ptr(), value.as_ptr().cast(), 4, 0) };
        if r != 0 {
            eprintln!("no attributes on this disk; test skipped");
            return;
        }
        keep(&old, &new).expect("kept");
        let mut has = [0u8; 8];
        // SAFETY: a zero-terminated name and a room of the length given.
        let n =
            unsafe { libc::fgetxattr(new.as_raw_fd(), name.as_ptr(), has.as_mut_ptr().cast(), 8) };
        assert_eq!((n, &has[..4]), (4, &value[..]));
    }
}
