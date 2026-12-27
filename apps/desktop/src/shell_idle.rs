//! Whether a local shell is idle at its prompt (S3.01). Closing such a tab asks nothing, like Terminal.app and
//! iTerm2; anything running (top, vim, a build, ssh, `sleep`) or anything this can't tell keeps the close confirmation.
//!
//! Idle means all of these, read from one process table taken at close time:
//! - the process is a known interactive shell (zsh, bash, fish, …): a shell that `exec`'d a program (`sh -c 'sleep
//!   30'`) is that program now, never idle;
//! - its own process group owns the terminal (`pgrp == tpgid`): a job-control shell running a command has handed the
//!   terminal to the command's group;
//! - no other process is in that foreground group: a shell without job control (`set +m`, `sh -c`, scripts) runs its
//!   command inside its own group, which the group check alone read as idle (RC2 lead test: ⌘W closed a tab running
//!   `sleep 300` without asking).
//!
//! - Linux: `/proc/<pid>/stat` of every process (no process started).
//! - macOS (and other Unix): one `ps -A -o pid=,pgid=,tpgid=,comm=`, structured arguments, no shell.
//! - Windows: unknown (ConPTY has no foreground process group), so the close always asks.
//!
//! Background jobs of a job-control shell (`cmd &`) are in their own groups and leave the shell idle; they end with the
//! tab, as in other terminals.

/// One row of the process table: pid, process group, the foreground group of its terminal, command name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Proc {
    pub pid: u32,
    pub pgrp: i64,
    pub tpgid: i64,
    pub name: String,
}

/// The shells among `pids` that are certainly idle at their prompt. One process table for all of them; a shell
/// missing from it counts as busy.
pub fn idle_of(pids: &[u32]) -> std::collections::HashSet<u32> {
    if pids.is_empty() {
        return Default::default();
    }
    let table = table();
    pids.iter()
        .copied()
        .filter(|&pid| idle_in(&table, pid))
        .collect()
}

/// Whether `shell` is idle according to `table` (see the module notes).
pub fn idle_in(table: &[Proc], shell: u32) -> bool {
    let Some(me) = table.iter().find(|p| p.pid == shell) else {
        return false;
    };
    foreground_is_own(me.pgrp, me.tpgid)
        && is_shell(&me.name)
        && !table.iter().any(|p| p.pid != shell && p.pgrp == me.tpgid)
}

/// The process's group and its terminal's foreground group: the shell can only be idle when they are the same group.
pub fn foreground_is_own(pgrp: i64, tpgid: i64) -> bool {
    pgrp > 0 && tpgid > 0 && pgrp == tpgid
}

/// Interactive shells by command name (a path's last part; a login shell's leading `-` dropped). Anything else is a
/// program the shell `exec`'d, or a shell this doesn't know: not idle.
pub fn is_shell(name: &str) -> bool {
    let base = name.rsplit('/').next().unwrap_or(name);
    let base = base.strip_prefix('-').unwrap_or(base);
    matches!(
        base,
        "sh" | "bash"
            | "zsh"
            | "fish"
            | "dash"
            | "ash"
            | "ksh"
            | "mksh"
            | "oksh"
            | "pdksh"
            | "yash"
            | "tcsh"
            | "csh"
            | "nu"
            | "elvish"
            | "xonsh"
            | "pwsh"
            | "osh"
            | "ion"
    )
}

/// A row from the text of `/proc/<pid>/stat`. The command name (field 2) is in parentheses and may hold spaces or ')'
/// itself, so the fields after it are counted from the last ')'. (Linux; tested everywhere.)
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn parse_proc_stat(stat: &str) -> Option<Proc> {
    let open = stat.find('(')?;
    let close = stat.rfind(')')?;
    let pid = stat[..open].trim().parse().ok()?;
    let name = stat.get(open + 1..close)?.to_string();
    let f: Vec<&str> = stat[close + 1..].split_whitespace().collect();
    // After the name: state(3) ppid(4) pgrp(5) session(6) tty_nr(7) tpgid(8).
    Some(Proc {
        pid,
        pgrp: f.get(2)?.parse().ok()?,
        tpgid: f.get(5)?.parse().ok()?,
        name,
    })
}

/// Rows from `ps -A -o pid=,pgid=,tpgid=,comm=` output: three numbers, then the command (which may hold spaces); any
/// other line is skipped. (macOS and other non-Linux Unix; tested everywhere.)
#[cfg_attr(any(target_os = "linux", not(unix)), allow(dead_code))]
pub fn parse_ps(out: &str) -> Vec<Proc> {
    out.lines()
        .filter_map(|l| {
            let mut f = l.split_whitespace();
            let pid = f.next()?.parse().ok()?;
            let pgrp = f.next()?.parse().ok()?;
            let tpgid = f.next()?.parse().ok()?;
            let name = f.collect::<Vec<_>>().join(" ");
            (!name.is_empty()).then_some(Proc {
                pid,
                pgrp,
                tpgid,
                name,
            })
        })
        .collect()
}

#[cfg(target_os = "linux")]
fn table() -> Vec<Proc> {
    let Ok(dir) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    dir.filter_map(Result::ok)
        .filter(|d| {
            d.file_name()
                .to_str()
                .is_some_and(|n| n.bytes().all(|b| b.is_ascii_digit()))
        })
        .filter_map(|d| std::fs::read_to_string(d.path().join("stat")).ok())
        .filter_map(|s| parse_proc_stat(&s))
        .collect()
}

#[cfg(all(unix, not(target_os = "linux")))]
fn table() -> Vec<Proc> {
    if crate::edition::STORE {
        return Vec::new(); // no shell of ours to ask about
    }
    use myxterm_spawn_lock::RunElsewhere as _;
    let Ok(out) = std::process::Command::new("/bin/ps")
        .args(["-A", "-o", "pid=,pgid=,tpgid=,comm="])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output_elsewhere()
    else {
        return Vec::new();
    };
    parse_ps(&String::from_utf8_lossy(&out.stdout))
}

#[cfg(not(unix))]
fn table() -> Vec<Proc> {
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(pid: u32, pgrp: i64, tpgid: i64, name: &str) -> Proc {
        Proc {
            pid,
            pgrp,
            tpgid,
            name: name.into(),
        }
    }

    #[test]
    fn idle_only_when_the_shell_group_owns_the_terminal() {
        assert!(foreground_is_own(4242, 4242));
        assert!(
            !foreground_is_own(4242, 5151),
            "vim / top in the foreground"
        );
        assert!(!foreground_is_own(4242, -1), "no controlling terminal");
        assert!(!foreground_is_own(0, 0));
    }

    /// RC2 lead test: a foreground program in the shell's own group (no job control) or a shell that exec'd a
    /// program is busy; a shell alone in its foreground group is idle, with or without background jobs.
    #[test]
    fn any_foreground_process_besides_the_shell_is_busy() {
        let at_prompt = [p(100, 100, 100, "/bin/zsh"), p(7, 7, 0, "launchd")];
        assert!(idle_in(&at_prompt, 100));
        let job_control = [p(100, 100, 200, "-zsh"), p(200, 200, 200, "sleep")];
        assert!(!idle_in(&job_control, 100), "sleep has the terminal");
        let no_job_control = [p(100, 100, 100, "sh"), p(101, 100, 100, "sleep")];
        assert!(
            !idle_in(&no_job_control, 100),
            "sleep in the shell's own group"
        );
        let execd = [p(100, 100, 100, "sleep")];
        assert!(!idle_in(&execd, 100), "sh -c 'sleep 30' exec'd sleep");
        let background = [p(100, 100, 100, "bash"), p(300, 300, 100, "make")];
        assert!(idle_in(&background, 100), "a background job: own group");
        assert!(!idle_in(&at_prompt, 999), "not in the table: busy");
    }

    #[test]
    fn shells_are_known_by_name() {
        for n in [
            "zsh",
            "/bin/zsh",
            "-zsh",
            "/opt/homebrew/bin/fish",
            "bash",
            "sh",
            "nu",
            "pwsh",
        ] {
            assert!(is_shell(n), "{n}");
        }
        for n in ["sleep", "vim", "ssh", "/usr/bin/top", "python3", ""] {
            assert!(!is_shell(n), "{n}");
        }
    }

    #[test]
    fn proc_stat_fields_are_counted_from_the_last_parenthesis() {
        let stat = "4242 (zsh) S 4200 4242 4242 34816 4242 4194560 1 2 3";
        assert_eq!(parse_proc_stat(stat), Some(p(4242, 4242, 4242, "zsh")));
        // A command name with spaces and a ')' in it.
        let stat = "77 (a b) c)) S 1 77 77 34817 99 0";
        assert_eq!(parse_proc_stat(stat), Some(p(77, 77, 99, "a b) c)")));
        assert_eq!(parse_proc_stat("garbage"), None);
    }

    #[test]
    fn ps_rows_are_three_numbers_and_a_name() {
        assert_eq!(
            parse_ps("  4242  4242  4242 /bin/zsh\n 5000 5000 5151 /Applications/My App/x\n"),
            vec![
                p(4242, 4242, 4242, "/bin/zsh"),
                p(5000, 5000, 5151, "/Applications/My App/x")
            ]
        );
        assert_eq!(parse_ps(""), vec![]);
        assert_eq!(parse_ps("PID PGID TPGID COMM\n1 2 3"), vec![]);
    }

    /// A real process with no controlling terminal is never "idle" (the close keeps asking when unsure).
    #[cfg(unix)]
    #[test]
    fn a_process_without_a_terminal_is_not_idle() {
        let mut child = std::process::Command::new("sleep")
            .arg("5")
            .stdin(std::process::Stdio::null())
            .spawn()
            .expect("sleep");
        let idle = idle_of(&[child.id()]).contains(&child.id());
        let _ = child.kill();
        let _ = child.wait();
        assert!(!idle);
    }

    /// Spawns `program args` on a real PTY with the app's own session code.
    #[cfg(unix)]
    fn pty(program: &str, args: &[&str]) -> (myxterm_terminal::Session, u32) {
        use myxterm_terminal::{Command, Session, Size};
        let cmd = Command {
            program: Some(program.into()),
            args: args.iter().map(|a| a.to_string()).collect(),
            ..Default::default()
        };
        let size = Size {
            cols: 80,
            rows: 24,
            cell_width: 8,
            cell_height: 16,
        };
        let s = Session::spawn(&cmd, size, |_| {}).expect("spawn");
        let pid = s.child_pid().expect("pid");
        (s, pid)
    }

    /// Waits (up to 10 s) until the idle state of `pid` is `want`.
    #[cfg(unix)]
    fn becomes(pid: u32, want: bool) -> bool {
        let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while std::time::Instant::now() < end {
            if idle_of(&[pid]).contains(&pid) == want {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        false
    }

    /// Never idle for `ms` (a busy state that flickers to idle would close without asking).
    #[cfg(unix)]
    fn stays_busy(pid: u32, ms: u64) -> bool {
        let end = std::time::Instant::now() + std::time::Duration::from_millis(ms);
        while std::time::Instant::now() < end {
            if idle_of(&[pid]).contains(&pid) {
                return false;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        true
    }

    /// S3.01 end to end on a real PTY: an interactive shell at its prompt is idle; with `sleep` in the foreground it
    /// is not; back at the prompt it is idle again.
    #[cfg(unix)]
    #[test]
    #[cfg_attr(
        feature = "mac-app-store",
        ignore = "starts a shell: this edition has no local terminal"
    )]
    fn a_shell_at_its_prompt_is_idle_and_a_running_command_is_not() {
        let (s, pid) = pty("/bin/sh", &["-i"]);
        assert!(becomes(pid, true), "the shell at its prompt");
        s.write(&b"sleep 30\r"[..]);
        assert!(becomes(pid, false), "sleep in the foreground");
        assert!(stays_busy(pid, 1000));
        s.write(&b"\x03"[..]);
        assert!(becomes(pid, true), "back at the prompt after Ctrl+C");
    }

    /// RC2 lead test: a shell without job control runs `sleep` in its own process group; that is busy, not idle.
    #[cfg(unix)]
    #[test]
    #[cfg_attr(
        feature = "mac-app-store",
        ignore = "starts a shell: this edition has no local terminal"
    )]
    fn a_shell_without_job_control_running_a_command_is_busy() {
        let (s, pid) = pty("/bin/sh", &["-i"]);
        assert!(becomes(pid, true), "the shell at its prompt");
        s.write(&b"set +m; sleep 30\r"[..]);
        assert!(becomes(pid, false), "sleep in the shell's own group");
        assert!(stays_busy(pid, 1000));
        s.write(&b"\x03"[..]);
    }

    /// RC2 lead test: `sh -c 'sleep 30'` under the PTY (the shell runs, or execs, sleep) is busy from start to end.
    #[cfg(unix)]
    #[test]
    #[cfg_attr(
        feature = "mac-app-store",
        ignore = "starts a shell: this edition has no local terminal"
    )]
    fn sh_c_sleep_under_a_pty_is_busy() {
        let (s, pid) = pty("/bin/sh", &["-c", "sleep 30"]);
        // The instant before the shell starts `sleep` it really is a lone shell (Linux CI saw it): wait for sleep to
        // run, then it must stay busy. With the group check alone it never became busy at all.
        assert!(becomes(pid, false), "sleep started");
        assert!(stays_busy(pid, 2000));
        drop(s);
    }
}
