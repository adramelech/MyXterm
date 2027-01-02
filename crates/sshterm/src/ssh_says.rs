//! What the system's `ssh` says about itself, on every system. Never a shell, bounded in time.

use myxterm_spawn_lock::SpawnAlone as _;
use std::time::{Duration, Instant};

pub(crate) fn run_bounded(
    cmd: &mut std::process::Command,
    limit: Duration,
) -> Option<std::process::Output> {
    use std::process::Stdio;
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn_alone()
        .ok()?;
    let end = Instant::now() + limit;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return child.wait_with_output().ok(),
            Ok(None) if Instant::now() < end => std::thread::sleep(Duration::from_millis(15)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

/// Whether `ssh -G` names an agent to forward: `yes`, or the socket of another agent.
pub(crate) fn agent_line(value: &str) -> bool {
    value != "no"
}

/// Whether the system's `ssh` would forward the agent when it is started with `args`, by them or by the person's ssh
/// config (SSH-017, review S9). `None`: it didn't say. Not on the UI thread.
pub fn forwards_agent(program: &str, args: &[String]) -> Option<bool> {
    let out = run_bounded(
        std::process::Command::new(program).arg("-G").args(args),
        Duration::from_secs(5),
    )?;
    let text = String::from_utf8_lossy(&out.stdout);
    let value = |l: &str| l.strip_prefix("forwardagent ").map(agent_line);
    out.status
        .success()
        .then(|| text.lines().find_map(value))
        .flatten()
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn ssh_says_whether_it_forwards() {
        let d = tempfile::tempdir().expect("dir");
        let conf = d.path().join("config");
        std::fs::write(&conf, "Host *\n  ForwardAgent yes\n").expect("write");
        let ask = |more: &[&str]| {
            let mut args = vec!["-F".to_string(), conf.display().to_string()];
            args.extend(more.iter().map(|a| a.to_string()));
            args.extend(["--".to_string(), "db1.example".to_string()]);
            forwards_agent("ssh", &args)
        };
        if ask(&[]).is_none() {
            eprintln!("SKIP: no ssh here that knows -G");
            return;
        }
        assert_eq!(ask(&[]), Some(true), "a Host * line");
        // The command line comes first.
        assert_eq!(ask(&["-o", "ForwardAgent=no"]), Some(false));
        assert_eq!(forwards_agent("/nonexistent/ssh", &[]), None);
    }
}
