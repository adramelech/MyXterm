//! The folder a process is in now, asked from the system (discussion #473): for shells that don't report it with
//! OSC 7 (tcsh, plain sh, bash without a prompt hook).

use std::path::PathBuf;

/// The current folder of process `pid`, or `None`: no such process, another user's, or a system this can't ask
/// (Windows). One system call; the folder may be gone by the time it is used.
#[cfg(target_os = "linux")]
pub fn folder_of(pid: u32) -> Option<PathBuf> {
    // A removed folder reads as "/path (deleted)", which is no folder: callers check that it exists.
    std::fs::read_link(format!("/proc/{pid}/cwd")).ok()
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
pub fn folder_of(pid: u32) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    let pid = libc::c_int::try_from(pid).ok()?;
    let mut info = std::mem::MaybeUninit::<libc::proc_vnodepathinfo>::zeroed();
    let size = libc::c_int::try_from(std::mem::size_of::<libc::proc_vnodepathinfo>()).ok()?;
    // SAFETY: the buffer is a zeroed `proc_vnodepathinfo` of exactly `size` bytes, owned here and alive for the call,
    // which writes at most `size` bytes into it and keeps no pointer.
    let wrote = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDVNODEPATHINFO,
            0,
            info.as_mut_ptr().cast(),
            size,
        )
    };
    if wrote != size {
        return None;
    }
    // SAFETY: plain integers and byte arrays, for which all-zero and whatever the kernel wrote are valid values.
    let info = unsafe { info.assume_init() };
    let path: Vec<u8> = info
        .pvi_cdir
        .vip_path
        .iter()
        .flatten()
        .map(|c| c.to_ne_bytes()[0])
        .take_while(|b| *b != 0)
        .collect();
    (!path.is_empty()).then(|| PathBuf::from(std::ffi::OsStr::from_bytes(&path)))
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub fn folder_of(_pid: u32) -> Option<PathBuf> {
    None
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod tests {
    use super::folder_of;

    #[test]
    fn the_folder_of_this_process_and_of_none() {
        let here = std::env::current_dir().expect("cwd");
        assert_eq!(
            folder_of(std::process::id()).and_then(|p| p.canonicalize().ok()),
            here.canonicalize().ok()
        );
        assert_eq!(folder_of(u32::MAX), None);
        assert_eq!(folder_of(i32::MAX as u32), None);
    }
}
