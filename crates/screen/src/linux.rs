//! What the helper asks Linux about processes.

use std::net::SocketAddr;
use std::os::unix::process::parent_id;
use std::path::Path;
use std::time::Duration;

use rustix::event::{PollFd, PollFlags, poll};
use rustix::process::{Pid, PidfdFlags, Signal, kill_process, pidfd_open};

use crate::who;

/// The most processes that are looked through, and open files of each.
const PROCESSES: usize = 50_000;
const FILES: usize = 65_536;

/// The file name of the program that has the end `at` of a connection on this computer. Only programs of the same user
/// can be seen; `None` for others, for example an SSH server.
pub fn program_at(at: SocketAddr) -> Option<String> {
    let SocketAddr::V4(at) = at else { return None };
    let table = std::fs::read_to_string("/proc/net/tcp").ok()?;
    let socket = format!("socket:[{}]", who::socket(&table, at)?);
    let holds = |process: &Path| {
        let files = std::fs::read_dir(process.join("fd"));
        (files.into_iter().flatten().flatten().take(FILES))
            .any(|f| std::fs::read_link(f.path()).is_ok_and(|to| to == Path::new(&socket)))
    };
    let all = std::fs::read_dir("/proc").ok()?.flatten();
    let found = all
        .filter(|p| (p.file_name().to_str()).is_some_and(|n| n.parse::<u32>().is_ok()))
        .take(PROCESSES)
        .find(|p| holds(&p.path()))?;
    let file = std::fs::read_link(found.path().join("exe")).ok()?;
    Some(file.file_name()?.to_string_lossy().into_owned())
}

/// Whether this process is a MyXterm, by the name of its program file. An update takes the file away under a program that
/// runs.
pub(crate) fn is_myxterm(process: u32) -> bool {
    let file = std::fs::read_link(format!("/proc/{process}/exe")).unwrap_or_default();
    let name = file.file_name().and_then(|n| n.to_str());
    name.is_some_and(|n| n.strip_suffix(" (deleted)").unwrap_or(n) == "myxterm")
}

/// From here on this process and what it starts can't get more rights, by no program file that gives them.
pub fn no_more_rights() -> bool {
    rustix::thread::set_no_new_privs(true).is_ok()
}

/// Ends this process `after` the one that started it, whatever its threads do then. Until that moment it can put right
/// what it must. `false`: the parent can't be watched, or is gone.
pub fn end_after_parent(after: Duration) -> bool {
    let Some(parent) = i32::try_from(parent_id()).ok().and_then(Pid::from_raw) else {
        return false;
    };
    let Ok(up) = pidfd_open(parent, PidfdFlags::empty()) else {
        return false;
    };
    // Gone before it was opened: the number could be somebody else's.
    if parent_id() != parent.as_raw_nonzero().get().cast_unsigned() {
        return false;
    }
    let watch = move || {
        loop {
            let mut one = [PollFd::new(&up, PollFlags::IN)];
            match poll(&mut one, None) {
                Ok(_) => break,
                Err(rustix::io::Errno::INTR) => {}
                // Nothing tells when it goes: then now.
                Err(_) => break,
            }
        }
        std::thread::sleep(after);
        // No code runs after this, not at the end of the process either.
        let _ = kill_process(rustix::process::getpid(), Signal::KILL);
    };
    let thread = std::thread::Builder::new().name("parent".into());
    thread.spawn(watch).is_ok()
}

#[cfg(test)]
mod tests {
    use std::net::{TcpListener, TcpStream};

    #[test]
    fn this_program_has_its_own_connection() {
        let door = TcpListener::bind("127.0.0.1:0").unwrap();
        let guest = TcpStream::connect(door.local_addr().unwrap()).unwrap();
        let own = std::env::current_exe().unwrap();
        let name = own.file_name().unwrap().to_str().map(String::from);
        assert_eq!(super::program_at(guest.local_addr().unwrap()), name);
        drop(guest);
        assert_eq!(super::program_at("127.0.0.1:1".parse().unwrap()), None);
    }
}
