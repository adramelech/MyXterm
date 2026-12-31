//! macOS and Linux: `std::process` starts and ends the program; what it can't do is here. The program gets no open file of
//! MyXterm's but the three it is given (terminals of other tabs, sockets, whatever a library left open), and no terminal to
//! ask in: MyXterm may have been started from a shell, and nobody looks there (review PASSWORD_MANAGERS_CODE_R1, M2, S6).

use std::io;
use std::os::unix::process::CommandExt;
use std::process::Command;

/// Descriptors that other threads may open between the look and the start: a new one takes the lowest free number.
const MARGIN: i32 = 1024;

/// `cmd` will start in a session of its own, which is a process group of its own, too, with its standard input, output and
/// errors and no other descriptor. Don't combine it with `process_group`: a group's leader can't begin a session.
pub fn apart(cmd: &mut Command) {
    let top = highest_open().saturating_add(MARGIN);
    let leave = move || {
        // SAFETY: a system call without arguments.
        if unsafe { libc::setsid() } == -1 {
            return Err(io::Error::last_os_error());
        }
        close_at_exec(top);
        Ok(())
    };
    // SAFETY: `leave` runs in the child between fork and exec. It makes system calls only (`setsid`, `close_range`,
    // `fcntl`), allocates nothing and takes no lock. The pipe on which the child reports a failed start to `std` closes at
    // exec already; here it is marked so again, never closed.
    unsafe {
        cmd.pre_exec(leave);
    }
}

/// The highest descriptor in use, or the system's limit where that can't be read.
fn highest_open() -> i32 {
    let open = std::fs::read_dir("/dev/fd")
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().to_str()?.parse::<i32>().ok())
        .max();
    open.unwrap_or_else(|| {
        // SAFETY: a call with a constant; -1 means no limit.
        let limit = unsafe { libc::sysconf(libc::_SC_OPEN_MAX) };
        i32::try_from(limit)
            .ok()
            .filter(|l| (0..=1 << 20).contains(l))
            .unwrap_or(1 << 20)
    })
}

fn close_at_exec(top: i32) {
    #[cfg(target_os = "linux")]
    {
        const CLOSE_RANGE_CLOEXEC: libc::c_uint = 4;
        // SAFETY: a system call with numbers only. Linux before 5.11 refuses it, then the loop does the same.
        let done = unsafe {
            libc::syscall(
                libc::SYS_close_range,
                3 as libc::c_uint,
                libc::c_uint::MAX,
                CLOSE_RANGE_CLOEXEC,
            )
        };
        if done == 0 {
            return;
        }
    }
    for fd in 3..=top {
        // SAFETY: marks a descriptor of this very process, which is about to become the program; for one that isn't open
        // the call fails and changes nothing.
        unsafe {
            libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Stdio;

    fn sh(script: &str, apart_too: bool) -> String {
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", script])
            .stdin(Stdio::null())
            .stderr(Stdio::piped());
        if apart_too {
            apart(&mut cmd);
        }
        // l10n: not-ui
        let out = cmd.output().expect("started");
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    #[test]
    fn nothing_that_is_open_here_is_open_there() {
        // As a C library opens it: not marked, and far up.
        // SAFETY: duplicates standard error; the two are closed below.
        let (low, far) = unsafe { (libc::dup(2), libc::fcntl(2, libc::F_DUPFD, 700)) };
        assert!(low > 2 && far >= 700);
        let look = format!(
            "for n in {low} {far}; do if [ -e /dev/fd/$n ]; then echo open; else echo gone; fi; done"
        );
        assert_eq!(sh(&look, false), "open\nopen\n", "the test sees them");
        assert_eq!(sh(&look, true), "gone\ngone\n");
        // `ls` opens the folder itself: 3, and on macOS the current one before it. One more from here would move them up.
        let own = if cfg!(target_os = "macos") { "4\n" } else { "" };
        assert_eq!(sh("/bin/ls /dev/fd", true), format!("0\n1\n2\n3\n{own}"));
        // SAFETY: closes the two from above.
        unsafe {
            libc::close(low);
            libc::close(far);
        }
    }

    #[test]
    fn it_leads_a_session_of_its_own_without_a_terminal() {
        let says = sh(
            "echo $$ $(ps -o pgid= -p $$); if (: </dev/tty) 2>/dev/null; then echo tty; else echo none; fi",
            true,
        );
        let mut words = says.split_whitespace();
        assert_eq!(words.next(), words.next(), "{says}");
        assert_eq!(words.next(), Some("none"), "{says}");
    }

    #[test]
    fn a_program_that_cant_start_is_still_an_error() {
        let mut cmd = Command::new("/nowhere/at/all");
        apart(&mut cmd);
        let e = cmd.output().expect_err("no such program");
        assert_eq!(e.kind(), io::ErrorKind::NotFound);
    }
}
