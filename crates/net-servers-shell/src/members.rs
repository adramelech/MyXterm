//! Who is in a session (Unix). A shell with job control puts each job into a process group of its own, so its session is
//! what belongs to a guest, not its group.

use rustix::process::{Pid, getsid};

/// The living processes of session `sid`, without its leader. Who left the session on purpose (`setsid`) isn't there.
pub fn of(sid: Pid) -> Vec<Pid> {
    all()
        .into_iter()
        .filter(|p| *p != sid && getsid(Some(*p)) == Ok(sid) && !gone(*p))
        .collect()
}

#[cfg(target_os = "linux")]
fn all() -> Vec<Pid> {
    let Ok(list) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    list.flatten()
        .filter_map(|e| e.file_name().to_str()?.parse().ok())
        .filter_map(Pid::from_raw)
        .collect()
}

/// It ended, but nobody collected it yet: nothing can and nothing must be done about it.
#[cfg(target_os = "linux")]
fn gone(p: Pid) -> bool {
    let stat = std::fs::read_to_string(format!("/proc/{}/stat", p.as_raw_nonzero()));
    // The name before the state is in brackets and may hold anything.
    stat.is_ok_and(|s| {
        s.rsplit_once(") ")
            .is_some_and(|(_, r)| r.starts_with(['Z', 'X']))
    })
}

#[cfg(target_os = "macos")]
fn all() -> Vec<Pid> {
    list(PROC_ALL_PIDS, 0)
}

/// macOS gives no list entry for those that only wait to be collected, but it may take a moment.
#[cfg(target_os = "macos")]
fn gone(_: Pid) -> bool {
    false
}

/// `<sys/proc_info.h>`.
#[cfg(target_os = "macos")]
const PROC_ALL_PIDS: u32 = 1;

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
fn list(kind: u32, about: u32) -> Vec<Pid> {
    // Room for more than there are; a list that doesn't fit is cut by the system.
    let mut pids = vec![0 as libc::c_int; 16 << 10];
    let size = libc::c_int::try_from(std::mem::size_of_val(&pids[..])).unwrap_or(0);
    // SAFETY: the buffer is ours, alive for the call and `size` bytes long; the call writes at most that much into it and
    // keeps no pointer.
    let wrote = unsafe { libc::proc_listpids(kind, about, pids.as_mut_ptr().cast(), size) };
    let n = usize::try_from(wrote).unwrap_or(0) / size_of::<libc::c_int>();
    pids.truncate(n);
    pids.into_iter().filter_map(Pid::from_raw).collect()
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn all() -> Vec<Pid> {
    Vec::new()
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn gone(_: Pid) -> bool {
    false
}
