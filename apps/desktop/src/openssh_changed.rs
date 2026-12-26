//! System OpenSSH refused a changed host key (HOST_KEY_REPLACE_R1 S4): the ended bar then says, in one plain sentence,
//! where a confirmed change is handled. Said only when the tab ended with ssh's own error status, OpenSSH's
//! changed-key warning ends its output, and the file it names is the one the known-hosts page manages: not in portable
//! mode (that page has its own file) and not when ssh names another file. Output is remote text in the worst case: it
//! can bring up this sentence and nothing else, no button and no host name.

use myxterm_l10n::tr;
use std::path::Path;

/// OpenSSH's own status for "ssh failed" (the terminal's words, crates/terminal `describe_exit`).
const SSH_FAILED: &str = "exit code 255"; // l10n: not-ui the terminal crate's exit reason
const WARNING: &str = "WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED!"; // l10n: not-ui OpenSSH's text
const REFUSED: &str = "Host key verification failed."; // l10n: not-ui OpenSSH's text
const KEY_IN: &str = "key in "; // l10n: not-ui OpenSSH's text
/// OpenSSH's warning is about 15 lines; behind a jump host a line or two follow the refusal.
const LOOK_BACK: usize = 60;
const AFTER_REFUSAL: usize = 4;

/// The known_hosts files OpenSSH blamed when it ended by refusing a changed key; empty: it didn't end that way.
fn blamed(output: &str) -> Vec<&str> {
    let mut tail: Vec<&str> = output
        .lines()
        .rev()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        // Only this attempt: the output of earlier ones is kept above a reconnect line.
        .take_while(|l| !(l.starts_with("— ") && l.contains("reconnect ")))
        .take(LOOK_BACK)
        .collect();
    if !tail.iter().take(AFTER_REFUSAL).any(|l| *l == REFUSED) {
        return Vec::new();
    }
    tail.reverse();
    let Some(at) = tail.iter().rposition(|l| l.contains(WARNING)) else {
        return Vec::new();
    };
    tail[at..]
        .iter()
        // "Offending ED25519 key in /home/ops/.ssh/known_hosts:12"
        .filter_map(|l| l.strip_prefix("Offending ")?.split_once(KEY_IN))
        .filter_map(|(_, at)| at.rsplit_once(':'))
        .filter(|(_, line)| line.parse::<usize>().is_ok())
        .map(|(path, _)| path)
        .collect()
}

fn same_file(a: &str, b: &Path) -> bool {
    if cfg!(windows) {
        return windows_form(a) == windows_form(&b.display().to_string());
    }
    Path::new(a) == b
}

/// A Windows path for comparing: OpenSSH for Windows prints it escaped and mixed, `C:\\Users\\ops/.ssh/known_hosts`.
fn windows_form(path: &str) -> String {
    let mut out = path.replace('\\', "/").to_lowercase();
    while out.contains("//") {
        out = out.replace("//", "/");
    }
    out
}

/// Whether the sentence is shown for a system-OpenSSH tab that ended with `reason` after `output`. `managed`: the file
/// the known-hosts page manages; `portable`: portable mode.
pub(crate) fn applies(
    reason: Option<&str>,
    output: impl FnOnce() -> String,
    managed: Option<&Path>,
    portable: bool,
) -> bool {
    let Some(managed) = managed.filter(|_| !portable && reason == Some(SSH_FAILED)) else {
        return false;
    };
    let output = output();
    let files = blamed(&output);
    !files.is_empty() && files.iter().all(|f| same_file(f, managed))
}

/// The sentence (UI_SPEC §5: no button, no host).
pub(crate) fn sentence() -> &'static str {
    tr!(
        safety,
        "If the host owner confirmed the change: Tools → SSH keys and known hosts"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const MANAGED: &str = "/home/ops/.ssh/known_hosts";

    fn warning(file: &str) -> String {
        format!(
            "@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@\n\
             @    WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED!     @\n\
             @@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@\n\
             IT IS POSSIBLE THAT SOMEONE IS DOING SOMETHING NASTY!\n\
             The fingerprint for the ED25519 key sent by the remote host is\n\
             SHA256:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA.\n\
             Please contact your system administrator.\n\
             Add correct host key in {file} to get rid of this message.\n\
             Offending ED25519 key in {file}:12\n\
             Host key for db1.lab.example has changed and you have requested strict checking.\n\
             Host key verification failed.\n\n\n"
        )
    }

    fn shown(reason: &str, output: &str, portable: bool) -> bool {
        applies(
            Some(reason),
            || output.to_string(),
            Some(Path::new(MANAGED)),
            portable,
        )
    }

    /// The line OpenSSH_for_Windows_9.5p2 printed on Windows 11 (2026-12-24): each backslash twice. The sentence never
    /// came up there, because the path was compared as printed.
    #[test]
    fn windows_paths_match_as_ssh_prints_them() {
        let out = warning(r"C:\\Users\\Ops/.ssh/known_hosts");
        let files = blamed(&out);
        assert_eq!(files, [r"C:\\Users\\Ops/.ssh/known_hosts"]);
        let own = windows_form(r"C:\Users\ops\.ssh\known_hosts");
        assert_eq!(windows_form(files[0]), own);
        assert_ne!(windows_form(r"C:\\Users\\other/.ssh/known_hosts"), own);
        assert_eq!(
            applies(
                Some("exit code 255"),
                || out.clone(),
                Some(Path::new(r"C:\Users\ops\.ssh\known_hosts")),
                false
            ),
            cfg!(windows)
        );
    }

    /// HOST_KEY_REPLACE_R1 test 19: only status 255, the warning at the end of this attempt's output, the manager's
    /// own file, and not in portable mode.
    #[test]
    fn the_sentence_needs_every_condition() {
        let ok = warning(MANAGED);
        assert!(shown("exit code 255", &ok, false));
        assert!(!shown("exit code 255", &ok, true), "portable mode");
        assert!(!shown("exit code 1", &ok, false));
        assert!(!applies(
            None,
            || ok.clone(),
            Some(Path::new(MANAGED)),
            false
        ));
        assert!(!applies(Some("exit code 255"), || ok.clone(), None, false));
        for other in ["/etc/ssh/ssh_known_hosts", "/home/ops/.ssh/known_hosts2"] {
            assert!(!shown("exit code 255", &warning(other), false), "{other}");
            let both = format!("{ok}{}", warning(other));
            assert!(!shown("exit code 255", &both, false), "{other} last");
        }
        assert!(!shown(
            "exit code 255",
            "ssh: connect to host db1.lab.example port 22: Connection refused\n",
            false
        ));
        // The refusal of a jump host, passed on.
        let jump = format!("{ok}Connection closed by UNKNOWN port 65535\n");
        assert!(shown("exit code 255", &jump, false));
        // A key that isn't known (strict checking) is refused without the warning.
        assert!(!shown(
            "exit code 255",
            "Host key verification failed.\n",
            false
        ));
        // The warning scrolled by, then the session ran and was lost later.
        let later = format!("{ok}$ uptime\nup 3 days\n$ exit\nlogout\nConnection to db1 closed.\n");
        assert!(!shown("exit code 255", &later, false));
        // An earlier attempt's warning above the reconnect line.
        let id = crate::terminal_view::Identity::Telnet {
            host: "db1.lab.example".into(),
            port: 23,
            via: None,
        };
        for automatic in [false, true] {
            let line = crate::reconnect::marker(&id, "14:02", automatic);
            let again = format!("{ok}{line}\nssh: No route to host\n");
            assert!(!shown("exit code 255", &again, false), "{line}");
            let twice = format!("{ok}{line}\n{ok}");
            assert!(shown("exit code 255", &twice, false), "{line}");
        }
    }

    /// The output isn't even read when the tab didn't end with ssh's status.
    #[test]
    fn a_tab_that_ended_otherwise_is_not_searched() {
        let read = || -> String { panic!("read") };
        assert!(!applies(
            Some("exit code 0"),
            read,
            Some(Path::new(MANAGED)),
            false
        ));
    }
}
