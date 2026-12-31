//! The one command MyXterm runs on a monitored host, and what it is asked. The command waits: it answers one question
//! at a time and ends when the channel closes, so the pace is ours and an idle panel costs the host nothing.

/// One POSIX `sh` program inside single quotes: no single quote, backslash, `!` or line break in it, so sh, bash, zsh,
/// fish, csh and tcsh as login shells all hand it on unchanged. Constant: nothing is ever put into it. It only reads.
///
/// Its first line is `MYXMON1 <kernel> <page size>`, which this text itself doesn't contain: a device that sends the
/// command back doesn't pass for a host.
pub const COMMAND: &str = concat!(
    "exec sh -c 'LC_ALL=C; export LC_ALL; ",
    r#"echo "MYXMON1 $(uname -s) $(getconf PAGESIZE 2>/dev/null)"; "#,
    "while read -r q n; do case $q in ",
    // Emptied first: a file that can't be read must not leave the last sample's line.
    "s) c=; a=; u=; read -r c </proc/stat; read -r a </proc/loadavg; read -r u </proc/uptime; ",
    r#"echo "$c"; echo "$a"; echo "$u"; echo "MYXMON1 mem"; cat /proc/meminfo; "#,
    // The default route is the first of what can be a million.
    r#"echo "MYXMON1 net"; head -c 131072 /proc/net/dev; echo "MYXMON1 route"; head -n 32 /proc/net/route;; "#,
    r#"c) grep -c "^cpu[0-9]" /proc/stat; for f in memory.max cpu.max; do v=; read -r v </sys/fs/cgroup/$f; "#,
    r#"echo "$v"; done; command -v nvidia-smi >/dev/null && echo cards;; "#,
    // Without `timeout` it isn't started: a driver in trouble can hold it for ever.
    // A driver in trouble doesn't let it end when asked: then it is killed.
    "g) timeout -k 2 8 nvidia-smi --query-gpu=index,name,utilization.gpu,memory.used,memory.total,temperature.gpu ",
    "--format=csv,noheader,nounits;; ",
    // Without the options: an overlay's are a page long, for every container.
    r#"m) cut -d " " -f 2,3 /proc/mounts;; d) df -P -k;; l) df -P -k -l;; "#,
    r#"p) c=; read -r c </proc/stat; echo "$c"; cat /proc/[0-9]*/stat | head -c 1048576;; "#,
    r#"*) exit;; esac </dev/null 2>/dev/null; echo; echo "MYXMON1 END $n"; done' myxterm-monitor"#,
);

/// Where `head` cuts the process list.
pub const PROCESS_BYTES: usize = 1 << 20;

/// What the host is asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ask {
    /// CPU, load, uptime, memory, network.
    Sample,
    /// How many CPUs, the limits of the container if it is one, and whether there is a command for graphics cards.
    Limits,
    Mounts,
    /// All file systems.
    Disks,
    /// Only those on this host's own disks.
    LocalDisks,
    Processes,
    /// Only where [`crate::Limits::cards`] says that there is a command for it.
    Cards,
}

impl Ask {
    pub(crate) fn letter(self) -> char {
        match self {
            Ask::Sample => 's',
            Ask::Limits => 'c',
            Ask::Mounts => 'm',
            Ask::Disks => 'd',
            Ask::LocalDisks => 'l',
            Ask::Processes => 'p',
            Ask::Cards => 'g',
        }
    }

    /// Bytes an answer may have.
    pub(crate) fn cap(self) -> usize {
        match self {
            Ask::Limits | Ask::Cards => 4 << 10,
            Ask::Sample | Ask::Mounts | Ask::Disks | Ask::LocalDisks => 256 << 10,
            Ask::Processes => PROCESS_BYTES + (64 << 10),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_command_is_one_word_for_every_login_shell() {
        let inside = COMMAND.strip_prefix("exec sh -c '").expect("start");
        let inside = inside.strip_suffix("' myxterm-monitor").expect("end");
        assert!(!inside.contains(['\'', '\\', '!']));
        assert!(COMMAND.chars().all(|c| c == ' ' || c.is_ascii_graphic()));
        assert!(COMMAND.len() <= 1024, "{}", COMMAND.len());
        assert!(
            !COMMAND.contains("MYXMON1 Linux"),
            "sent back, it is no greeting"
        );
    }
}
