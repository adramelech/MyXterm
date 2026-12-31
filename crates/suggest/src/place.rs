//! Which host the shell in a pane is on. A pane opened on one host may be typing on another (`ssh` typed at its
//! prompt), and commands never cross from one to the other: between a command that leaves the host and the shell's own
//! word that it is back (an OSC 7 report with the first host's name), nothing is offered and nothing belongs to a host.
//!
//! A command line can hide where it goes (an alias, a script). Shells that report their folder with OSC 7 are followed
//! there too, because the report names the host.

/// Always somewhere else.
const CLIENTS: &[&str] = &[
    "ssh",
    "slogin",
    "autossh",
    "sshpass",
    "telnet",
    "mosh",
    "mosh-client",
    "et",
    "rlogin",
    "rsh",
    "lxc-attach",
    "nsenter",
    "chroot",
    "arch-chroot",
    "systemd-nspawn",
    "minicom",
    "picocom",
    "tio",
    "cu",
    "wsl",
    "enter-pssession",
    "etsn",
    "psexec",
    "psexec64",
    "winrs",
    "distrobox",
    "toolbox",
];
/// Somewhere else with one of [`ENTER`] in the line: `docker ps` stays, `docker exec` goes.
const SOMETIMES: &[&str] = &[
    "docker",
    "docker-compose",
    "podman",
    "nerdctl",
    "kubectl",
    "k9s",
    "oc",
    "lxc",
    "incus",
    "virsh",
    "machinectl",
    "vagrant",
    "multipass",
    "limactl",
    "colima",
    "gcloud",
    "aws",
    "az",
    "heroku",
    "flyctl",
    "fly",
    "qm",
    "pct",
    "tsh",
    "tailscale",
];
const ENTER: &[&str] = &[
    "exec",
    "run",
    "attach",
    "enter",
    "shell",
    "console",
    "terminal",
    "ssh",
    "rsh",
    "debug",
    "login",
    "start-session",
    "execute-command",
];
/// Programs that run another program: what follows them is searched word by word.
const WRAPPERS: &[&str] = &[
    "sudo",
    "doas",
    "env",
    "exec",
    "eval",
    "nohup",
    "time",
    "command",
    "builtin",
    "nice",
    "ionice",
    "stdbuf",
    "setsid",
    "timeout",
    "watch",
    "script",
    "xargs",
    "parallel",
    "proxychains",
    "proxychains4",
    "torsocks",
    "torify",
    "winpty",
    "su",
    "sh",
    "bash",
    "zsh",
    "dash",
    "ksh",
    "fish",
    "then",
    "do",
    "else",
    "if",
    "while",
    "until",
    "elif",
    "!",
];

/// The name a word runs: `/usr/bin/ssh` and `\ssh` and `SSH.EXE` are `ssh`.
fn name(word: &str) -> String {
    let w = word.trim_matches(['"', '\'', '\\']);
    let w = w.rsplit(['/', '\\']).next().unwrap_or(w).to_lowercase();
    w.strip_suffix(".exe").map(str::to_owned).unwrap_or(w)
}

/// `NAME=value` before a command.
fn assignment(word: &str) -> bool {
    word.split_once('=').is_some_and(|(n, _)| {
        !n.is_empty() && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    })
}

/// Whether running `line` may put the shell the user types into on another host, or in a container. Errs towards yes.
pub fn leaves(line: &str) -> bool {
    line.split([';', '|', '&', '(', ')', '{', '}', '`', '\n'])
        .any(|part| {
            let words: Vec<String> = part
                .split_whitespace()
                .skip_while(|w| assignment(w))
                .map(name)
                .collect();
            let Some(first) = words.first() else {
                return false;
            };
            let enters = || words.iter().any(|w| ENTER.contains(&w.as_str()));
            let gone = |w: &str| CLIENTS.contains(&w) || (SOMETIMES.contains(&w) && enters());
            gone(first)
                || (WRAPPERS.contains(&first.as_str()) && words[1..].iter().any(|w| gone(w)))
        })
}

/// For a line that is only on the screen (its beginning may be a search prompt): any such word counts.
pub fn mentions(line: &str) -> bool {
    line.split(|c: char| c.is_whitespace() || ";|&(){}`:'\"".contains(c))
        .map(name)
        .any(|w| CLIENTS.contains(&w.as_str()) || SOMETIMES.contains(&w.as_str()))
}

/// Where a pane's shell is, as far as is known.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Whereabouts {
    /// The host the shell named in its first OSC 7 report.
    home: Option<Box<str>>,
    away: bool,
    /// The command that left was typed ahead, while another one still ran: the next prompt, and its report, come
    /// before it runs and don't mean that the pane is back.
    ahead: bool,
}

impl Whereabouts {
    /// An OSC 7 report; `host` is empty when the shell gave none, which says nothing.
    pub fn reported(&mut self, host: &str) {
        if host.is_empty() {
            return;
        }
        match &self.home {
            Some(home) if home.eq_ignore_ascii_case(host) => self.away = self.ahead,
            Some(_) => (self.away, self.ahead) = (true, false),
            // Without a name for this host, a report from another one can't be told from its own.
            None if self.away => {}
            None => self.home = Some(host.into()),
        }
    }

    /// The pane may be on another host from now on. `at_prompt`: the command was sent at the shell's prompt, so
    /// nothing else comes before it. If not, only a report from another host and then one from the first bring the
    /// pane home.
    pub fn left(&mut self, at_prompt: bool) {
        self.away = true;
        self.ahead |= !at_prompt;
    }

    /// The shell is on the host the pane was opened to, for all that is known.
    pub fn at_home(&self) -> bool {
        !self.away
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_that_leave_the_host_are_seen_behind_wrappers_too() {
        for l in [
            "ssh web1",
            "/usr/bin/ssh web1",
            "\\ssh web1",
            "ssh.exe web1",
            "LANG=C ssh web1",
            "sudo -u deploy ssh web1",
            "cd /tmp && ssh web1",
            "true;ssh web1",
            "(ssh web1)",
            "mosh web1",
            "sudo docker exec -it app sh",
            "docker compose exec app sh",
            "kubectl -n a exec -it pod -- sh",
            "podman run -it alpine",
            "bash -c 'ssh web1'",
            "sudo chroot /mnt",
            "wsl",
            "aws ssm start-session --target i-1",
            "if ssh web1",
            "tsh ssh web1",
            "tailscale ssh web1",
            "Enter-PSSession web1",
            "etsn web1",
            "PsExec64.exe \\\\web1 cmd",
            "winrs -r:web1 cmd",
        ] {
            assert!(leaves(l), "{l:?}");
        }
        for l in [
            "ls -la",
            "man ssh",
            "systemctl restart ssh",
            "docker ps",
            "kubectl get pods",
            "ssh-keygen -t ed25519",
            "tsh status",
            "tailscale status",
            "cat ~/.ssh/config",
            "sudo systemctl restart nginx",
            "",
            ";;",
        ] {
            assert!(!leaves(l), "{l:?}");
        }
        assert!(mentions("(reverse-i-search)`ss': ssh web1"));
        assert!(!mentions("(reverse-i-search)`l': ls -la"));
    }

    #[test]
    fn only_the_first_hosts_own_name_brings_the_pane_home() {
        let mut w = Whereabouts::default();
        assert!(w.at_home());
        w.reported("lab1");
        w.left(true);
        assert!(!w.at_home());
        w.reported("");
        assert!(!w.at_home(), "a report without a name says nothing");
        w.reported("lab2");
        assert!(!w.at_home());
        w.reported("LAB1");
        assert!(w.at_home());
        w.reported("lab2");
        assert!(!w.at_home(), "an alias or a script went there");

        // `make; ` still runs, `ssh lab2` typed ahead: lab1's prompt comes first, and lab2 reports nothing.
        w.reported("lab1");
        w.left(false);
        w.reported("lab1");
        assert!(!w.at_home());
        w.reported("lab2");
        w.reported("lab1");
        assert!(w.at_home());

        let mut w = Whereabouts::default();
        w.left(true);
        w.reported("lab2");
        assert!(!w.at_home(), "whose name that is can't be known");
    }
}
