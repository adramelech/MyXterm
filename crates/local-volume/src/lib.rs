//! Whether an open file sits on a local Windows disk whose file system enforces share modes (issue #340).
//!
//! A session log is opened without `FILE_SHARE_DELETE`; on such a disk nobody can then delete or rename it, or
//! remove or rename a folder above it, so the writer needn't look its path up after every batch. On a network share
//! (a server, a NAS, WSL, a VM's shared folder) or a user-mode file system the other side may not honour that, so the
//! writer keeps checking there. Anything this can't tell is "not local": the safe answer.
//!
//! Two calls on the open handle, once per opened log: `GetVolumeInformationByHandleW` (the file system's name) and
//! `GetFinalPathNameByHandleW` (a network path starts `\\?\UNC\`, mapped drive letters included). The rest of the
//! app stays `#![forbid(unsafe_code)]`.

#![cfg_attr(not(windows), forbid(unsafe_code))]

/// File systems whose share modes the Windows kernel enforces for every opener.
pub const LOCAL_FILE_SYSTEMS: [&str; 5] = ["NTFS", "ReFS", "FAT", "FAT32", "exFAT"];

/// Whether a volume with this file-system name and this final path counts as local: a file system from
/// [`LOCAL_FILE_SYSTEMS`] and a drive-letter path (`\\?\C:\…`). A network path (`\\?\UNC\…`, mapped drives
/// included), a volume without a letter or an unknown file system is not.
pub fn is_local(fs_name: &str, final_path: &str) -> bool {
    let fs_ok = LOCAL_FILE_SYSTEMS
        .iter()
        .any(|n| n.eq_ignore_ascii_case(fs_name));
    let drive = final_path.strip_prefix(r"\\?\").is_some_and(|rest| {
        let b = rest.as_bytes();
        b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'\\'
    });
    fs_ok && drive
}

/// Whether `file` is on a local disk whose share modes hold. Always `false` off Windows (there is no such
/// guarantee to rely on).
pub fn share_modes_hold(file: &std::fs::File) -> bool {
    #[cfg(windows)]
    {
        win::local(file)
    }
    #[cfg(not(windows))]
    {
        let _ = file;
        false
    }
}

#[cfg(windows)]
mod win {
    use std::os::windows::io::AsRawHandle;

    type Handle = *mut core::ffi::c_void;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetVolumeInformationByHandleW(
            file: Handle,
            volume_name: *mut u16,
            volume_name_size: u32,
            serial: *mut u32,
            max_component: *mut u32,
            fs_flags: *mut u32,
            fs_name: *mut u16,
            fs_name_size: u32,
        ) -> i32;
        fn GetFinalPathNameByHandleW(file: Handle, path: *mut u16, size: u32, flags: u32) -> u32;
    }

    pub(super) fn local(file: &std::fs::File) -> bool {
        let h = file.as_raw_handle() as Handle;
        let mut fs = [0u16; 64];
        // SAFETY: `h` is a valid open handle borrowed from `file` for the call; the buffer and its length match; the
        // optional out-pointers are null, which the API allows.
        let ok = unsafe {
            GetVolumeInformationByHandleW(
                h,
                core::ptr::null_mut(),
                0,
                core::ptr::null_mut(),
                core::ptr::null_mut(),
                core::ptr::null_mut(),
                fs.as_mut_ptr(),
                fs.len() as u32,
            )
        };
        if ok == 0 {
            return false;
        }
        let fs_len = fs.iter().position(|&c| c == 0).unwrap_or(fs.len());
        let fs_name = String::from_utf16_lossy(&fs[..fs_len]);
        let mut path = vec![0u16; 1024];
        // SAFETY: as above; flags 0 = FILE_NAME_NORMALIZED | VOLUME_NAME_DOS. A return >= the size means the buffer
        // was too small (nothing usable written): treated as "not local".
        let n = unsafe { GetFinalPathNameByHandleW(h, path.as_mut_ptr(), path.len() as u32, 0) };
        if n == 0 || n as usize >= path.len() {
            return false;
        }
        let final_path = String::from_utf16_lossy(&path[..n as usize]);
        super::is_local(&fs_name, &final_path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_local_disk_file_systems_off_the_network_count() {
        assert!(is_local("NTFS", r"\\?\C:\Users\me\logs\a.log"));
        assert!(is_local("exFAT", r"\\?\E:\logs\a.log"));
        assert!(
            !is_local("NTFS", r"\\?\UNC\nas\share\a.log"),
            "SMB from a Windows server says NTFS"
        );
        assert!(!is_local("NTFS", r"\\?\unc\nas\share\a.log"));
        assert!(!is_local("9P", r"\\?\UNC\wsl.localhost\Ubuntu\a.log"));
        assert!(!is_local("FUSE-rclone", r"\\?\R:\a.log"));
        assert!(!is_local("", r"\\?\C:\a.log"));
    }

    /// On Windows CI the temp folder is on a local NTFS disk; elsewhere the answer is always "no".
    #[test]
    fn a_temp_file_is_local_only_on_windows() {
        let f = tempfile::tempfile().expect("tmp");
        assert_eq!(share_modes_hold(&f), cfg!(windows));
    }
}
