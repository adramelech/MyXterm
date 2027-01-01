//! Who is in a session (Unix). A shell with job control puts each job into a process group of its own, so its session is
//! what belongs to a guest, not its group.

use rustix::process::Pid;

/// The living processes of session `sid`, without its leader. Who left the session on purpose (`setsid`) isn't there.
pub fn of(sid: Pid) -> Vec<Pid> {
    let sid_is = sid.as_raw_nonzero().get();
    all()
        .into_iter()
        .filter(|p| *p != sid && session(*p) == Some(sid_is))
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

/// Not by `getsid` of rustix: the kernel's own threads are in session 0, which it takes for impossible.
#[cfg(target_os = "linux")]
fn session(p: Pid) -> Option<i32> {
    session_in(&std::fs::read_to_string(format!("/proc/{}/stat", p.as_raw_nonzero())).ok()?)
}

/// `123 (name) S parent group session ...`. `None` also for one that ended and only waits to be collected: nothing can
/// and nothing must be done about it.
#[cfg(any(target_os = "linux", test))]
fn session_in(stat: &str) -> Option<i32> {
    // The name may hold anything, brackets too.
    let mut words = stat.rsplit_once(") ")?.1.split(' ');
    match words.next()? {
        "Z" | "X" => None,
        _ => words.nth(2)?.parse().ok(),
    }
}

#[cfg(target_os = "macos")]
fn all() -> Vec<Pid> {
    list(PROC_ALL_PIDS, 0)
}

/// macOS gives no list entry for those that only wait to be collected, but it may take a moment.
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
fn session(p: Pid) -> Option<i32> {
    // SAFETY: a plain call with a number.
    let sid = unsafe { libc::getsid(p.as_raw_nonzero().get()) };
    (sid > 0).then_some(sid)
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
fn session(_: Pid) -> Option<i32> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_session_out_of_the_kernels_line() {
        assert_eq!(session_in("812 (sh) S 1 812 811 34816 900 0"), Some(811));
        assert_eq!(session_in("9 (a) b) S 1) R 1 9 7 0 -1"), Some(7));
        // A thread of the kernel.
        assert_eq!(session_in("2 (kthreadd) S 0 0 0 0 -1"), Some(0));
        assert_eq!(session_in("5 (sh) Z 1 5 5 0 -1"), None);
        assert_eq!(session_in("5 (sh"), None);
    }
}
