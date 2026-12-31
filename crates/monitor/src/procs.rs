//! All processes of a host, and one ended or given another priority (MON-003).
//!
//! Two constant commands with nothing in them but checked arguments: [`list`] a random word, [`act`] that word and
//! numbers. Every line of the list begins with the path it was read from, so whatever a process calls itself, it
//! can't pass for another one. A process is its number *and* when it started: [`act`] compares both on the host right
//! before it does anything, so a number that went to another process meanwhile is left alone.

use crate::proc::{Cpu, clean, cpu};
use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;

/// Processes in one list; what is behind them is left out, and the list says so.
pub const MAX: usize = 8192;
/// Bytes of an answer.
pub const LIST_BYTES: usize = 8 << 20;
pub const ACT_BYTES: usize = 4 << 10;
/// Characters of a command line kept.
const MAX_COMMAND: usize = 300;
const MARK: &str = "MYXPROC1";

/// One POSIX `sh` program inside single quotes, as [`crate::COMMAND`]: no single quote, backslash, `!` or line break.
/// `$1`: the word that marks what is ours.
const LIST: &str = concat!(
    "exec sh -c 'LC_ALL=C; export LC_ALL; exec 2>/dev/null; n=$1; cd /proc || exit; ",
    r#"m() { echo; echo "MYXPROC1 $n $*"; }; "#,
    r#"m on $(uname -s) $$ $(getconf PAGESIZE); m as $(id -un || id -u); "#,
    r#"m a; grep "^cpu" stat; grep -H "" [0-9]*/stat; sleep 1; "#,
    r#"m b; grep "^cpu" stat; grep -H "" [0-9]*/stat; "#,
    r#"m own; stat -c "%n %u %U" [0-9]*; "#,
    // Arguments are separated by a zero byte: GNU grep takes such a file for text only when told to. The one of busybox
    // can't be told or makes a line of each argument, as its own command line shows; there each file is read by itself.
    r#"m cmd; if [ "$(grep -a "" self/cmdline | wc -l)" -eq 1 ]; then grep -a -H "" [0-9]*/cmdline; else "#,
    r#"for f in [0-9]*/cmdline; do printf %s: "$f"; tr "[:cntrl:]" " " <"$f"; echo; done; fi | cut -c 1-330; "#,
    r#"m end' myxterm-processes "#,
);

/// `$1` the word, `$2` the process, `$3` when it started, `$4` what to do, `$5` the priority.
const ACT: &str = concat!(
    "exec sh -c 'LC_ALL=C; export LC_ALL; n=$1; p=$2; t=$3; w=$4; v=$5; ",
    // The name is between the first bracket and the last. Behind it: the state, 15 numbers, the priority (19), two
    // numbers, the start (22).
    r#"look() { s=$(cat /proc/$p/stat 2>/dev/null); c=${s#*"("}; c=${c%") "*}; s=${s##*") "}; set -- $s; z=$1; i=${17}; b=${20}; }; "#,
    r#"here() { look; [ "$b" = "$t" ]; }; say() { echo; echo "MYXPROC1 $n $*"; }; "#,
    r#"here || { say gone; exit; }; "#,
    r#"case $w in look) say here; printf %s "$c";; "#,
    r#"nice) e=$(renice $v -p $p 2>&1); here || { say ended; exit; }; "#,
    r#"if [ "$i" = "$v" ]; then say nice $i; else say no $i; echo "$e"; fi;; "#,
    r#"TERM|KILL) e=$(kill -$w $p 2>&1) || { if here; then say no; echo "$e"; else say ended; fi; exit; }; "#,
    r#"for x in 1 2 3; do here || break; [ "$z" = Z ] && break; [ $x = 3 ] || sleep 1; done; "#,
    r#"if here && [ "$z" = Z ]; then say ended; elif here; then say still; else say ended; fi;; esac' "#,
    "myxterm-process ",
);

/// A word that marks an answer: hexadecimal digits only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Word(String);

impl Word {
    pub fn new() -> Result<Word, getrandom::Error> {
        let mut b = [0u8; 16];
        getrandom::fill(&mut b)?;
        Ok(Word::of(b))
    }

    fn of(bytes: [u8; 16]) -> Word {
        Word(bytes.iter().fold(String::new(), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        }))
    }
}

/// Lists all processes. Takes a little more than a second: the load is what passes between two looks.
pub fn list(word: &Word) -> String {
    format!("{LIST}{}", word.0)
}

/// One process, for as long as it runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Id {
    pub pid: u32,
    /// When it started, in ticks since the host did.
    pub started: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Act {
    /// Only whether it is still there.
    Look,
    /// Asked to end (TERM).
    End,
    /// Ended without being asked (KILL).
    Kill,
    /// This priority from now on.
    Nice(i8),
}

pub const NICE: std::ops::RangeInclusive<i8> = -20..=19;

/// `None`: not for the first process of a host, and not with a priority that there isn't.
pub fn act(word: &Word, id: Id, what: Act) -> Option<String> {
    let (what, value) = match what {
        Act::Look => ("look", 0),
        Act::End => ("TERM", 0),
        Act::Kill => ("KILL", 0),
        Act::Nice(v) if NICE.contains(&v) => ("nice", v),
        Act::Nice(_) => return None,
    };
    (id.pid > 1).then(|| format!("{ACT}{} {} {} {what} {value}", word.0, id.pid, id.started))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// It is there ([`Act::Look`]), and this is its name now: a process keeps its number and its start when it becomes
    /// another program.
    Here(String),
    /// It had ended before anything was done, or its number is another process now: nothing was done.
    Gone,
    Ended,
    /// It was asked to end and goes on.
    Still,
    Niced(i8),
    /// The host refused, and what it said.
    Refused(String),
}

/// The answer of [`act`]. `None`: it isn't one.
pub fn outcome(word: &Word, text: &str) -> Option<Outcome> {
    let mark = format!("{MARK} {} ", word.0);
    // Only at the start of a line.
    let said = match text.strip_prefix(&mark) {
        Some(said) => said,
        None => text.split_once(&format!("\n{mark}"))?.1,
    };
    let (said, below) = said.split_once('\n').unwrap_or((said, ""));
    let rest = || {
        let said: Vec<&str> = (below.lines().map(str::trim))
            .filter(|l| !l.is_empty())
            .collect();
        clean_line(&said.join(" "))
    };
    let mut w = said.split(' ');
    Some(match (w.next()?, w.next()) {
        ("here", None) => Outcome::Here(clean(below.strip_suffix('\n').unwrap_or(below))),
        ("gone", None) => Outcome::Gone,
        ("ended", None) => Outcome::Ended,
        ("still", None) => Outcome::Still,
        ("nice", Some(v)) => Outcome::Niced(v.parse().ok()?),
        ("no", _) => Outcome::Refused(rest()),
        _ => return None,
    })
}

fn clean_line(s: &str) -> String {
    // Longer than a name may be: in pieces, so that the rule is the one of all names.
    let all: Vec<char> = s.chars().take(MAX_COMMAND + 1).collect();
    let cut = all.len() > MAX_COMMAND;
    let mut out: String = (all[..all.len().min(MAX_COMMAND)])
        .chunks(crate::proc::MAX_NAME)
        .map(|c| clean(&c.iter().collect::<String>()))
        .collect();
    if cut {
        out.push('\u{2026}');
    }
    out
}

/// One row of the list. The texts are cleaned.
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub id: Id,
    pub parent: u32,
    pub name: String,
    /// The whole command line; empty for a thread of the kernel and for what this account can't see.
    pub command: String,
    /// Its account: the name, else the number.
    pub user: String,
    /// The state's letter of proc(5).
    pub state: char,
    pub nice: i8,
    /// The share of one CPU (1.0 = one all the time); `None`: it has just started.
    pub cpu: Option<f32>,
    /// Memory in use, bytes.
    pub memory: u64,
    pub ours: Ours,
}

/// What a process is to the connection that the list came over.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Ours {
    #[default]
    Not,
    /// The connection ends with it.
    Connection,
    /// The service that takes the host's connections. This one goes on without it, but nobody signs in any more.
    Service,
}

impl Row {
    /// A thread of the kernel: no signal ends it.
    pub fn kernel(&self) -> bool {
        self.command.is_empty() && (self.id.pid == 2 || self.parent == 2)
    }

    /// Whether it can be ended and given another priority from here at all.
    pub fn can_act(&self) -> bool {
        self.id.pid > 1 && !self.kernel()
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct List {
    pub rows: Vec<Row>,
    /// The account that asked: whoever the connection is signed in as.
    pub account: String,
    /// There are more than [`MAX`], or the answer was cut.
    pub more: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Trouble {
    /// What answered isn't our command in a shell.
    NotAShell,
    /// Another system, as it calls itself.
    NotLinux(String),
}

struct Stat {
    id: Id,
    parent: u32,
    name: String,
    state: char,
    ticks: u64,
    nice: i8,
    pages: u64,
}

/// `<pid>/stat:<the file>`; only a file that says the same number as its path.
fn stat(line: &str) -> Option<Stat> {
    let (path, text) = line.split_once("/stat:")?;
    let pid: u32 = path.parse().ok()?;
    let (said, rest) = text.split_once(" (")?;
    let (name, rest) = rest.rsplit_once(") ")?;
    if said != path {
        return None;
    }
    let f: Vec<&str> = rest.split_ascii_whitespace().collect();
    // Field 3 of proc(5), the state, is f[0].
    let field = |i: usize| f.get(i - 3)?.parse::<u64>().ok();
    let mut state = f.first()?.chars();
    let (state, None) = (state.next()?, state.next()) else {
        return None;
    };
    Some(Stat {
        id: Id {
            pid,
            started: field(22)?,
        },
        parent: field(4)?.try_into().ok()?,
        name: clean(name),
        state: if state.is_ascii_alphabetic() {
            state
        } else {
            return None;
        },
        ticks: field(14)?.saturating_add(field(15)?),
        nice: f.get(16)?.parse().ok()?,
        pages: field(24)?,
    })
}

/// The CPU time of all CPUs, and how many there are.
#[derive(Default)]
struct Cpus {
    all: Option<Cpu>,
    count: usize,
}

impl Cpus {
    fn line(&mut self, l: &str) -> bool {
        if let Some(c) = cpu(l) {
            self.all = Some(c);
        } else if l.starts_with("cpu") {
            self.count += 1;
        } else {
            return false;
        }
        true
    }
}

/// The answer of [`list`].
pub fn parse(word: &Word, text: &str) -> Result<List, Trouble> {
    let mark = format!("{MARK} {} ", word.0);
    let mut part = "";
    let (mut page, mut own_pid, mut whole) = (4096, 0, false);
    let mut account = String::new();
    let (mut first, mut last) = (Cpus::default(), Cpus::default());
    let mut before: HashMap<Id, u64> = HashMap::new();
    let mut now: Vec<Stat> = Vec::new();
    let mut users: HashMap<u32, String> = HashMap::new();
    let mut commands: HashMap<u32, String> = HashMap::new();
    let mut more = false;
    for l in text.lines() {
        if let Some(said) = l.strip_prefix(&mark) {
            let mut w = said.split(' ');
            part = w.next().unwrap_or_default();
            if part == "on" {
                let system = w.next().unwrap_or_default();
                if system != "Linux" {
                    return Err(Trouble::NotLinux(clean(system)));
                }
                own_pid = w.next().and_then(|v| v.parse().ok()).unwrap_or(0);
                page = w.next().and_then(|v| v.parse().ok()).unwrap_or(page);
            }
            if part == "as" {
                account = clean(w.next().unwrap_or_default());
            }
            whole |= part == "end";
            continue;
        }
        match part {
            "a" if !first.line(l) && before.len() < MAX => {
                before.extend(stat(l).map(|s| (s.id, s.ticks)));
            }
            "b" if !last.line(l) => match stat(l) {
                Some(_) if now.len() == MAX => more = true,
                Some(s) => now.push(s),
                None => {}
            },
            "own" if users.len() < MAX => {
                let mut w = l.split(' ');
                if let (Some(Ok(pid)), Some(uid), Some(name), None) =
                    (w.next().map(str::parse), w.next(), w.next(), w.next())
                {
                    // An account without a name.
                    let name = if name == "UNKNOWN" { uid } else { name };
                    users.insert(pid, clean(name));
                }
            }
            "cmd" if commands.len() < MAX => {
                if let Some((pid, said)) = l.split_once("/cmdline:")
                    && let Ok(pid) = pid.parse()
                {
                    // A line break inside: the first line is what is shown.
                    commands
                        .entry(pid)
                        .or_insert_with(|| clean_line(said.replace('\0', " ").trim()));
                }
            }
            _ => {}
        }
    }
    if part.is_empty() {
        return Err(Trouble::NotAShell);
    }
    let passed = (first.all.zip(last.all)).and_then(|(a, b)| b.total.checked_sub(a.total));
    let one = (passed.zip(Some(last.count).filter(|n| *n > 0)))
        .map(|(t, n)| t as f32 / n as f32)
        .filter(|t| *t > 0.0);
    let parents: HashMap<u32, u32> = now.iter().map(|s| (s.id.pid, s.parent)).collect();
    let mut ours = HashSet::new();
    let (mut at, mut top) = (own_pid, 0);
    // Up to the server's own process that takes all connections (its parent is the first one), without a circle.
    while let Some(up) = parents.get(&at).filter(|_| at > 1) {
        if !ours.insert(at) {
            break;
        }
        (top, at) = (at, *up);
    }
    let of_ours = |pid: u32, command: &str| match ours.contains(&pid) {
        false => Ours::Not,
        // OpenSSH calls the process of one connection "sshd: ops [priv]"; without a service of its own (started by
        // systemd for each connection) that one is the topmost.
        true if pid == top && ours.len() > 1 && !command.contains("[priv]") => Ours::Service,
        true => Ours::Connection,
    };
    let rows = now.into_iter().map(|s| Row {
        cpu: (before.get(&s.id).zip(one)).map(|(t, one)| {
            let share = s.ticks.saturating_sub(*t) as f32 / one;
            share.min(last.count as f32)
        }),
        ours: of_ours(s.id.pid, commands.get(&s.id.pid).map_or("", String::as_str)),
        command: commands.remove(&s.id.pid).unwrap_or_default(),
        user: users.remove(&s.id.pid).unwrap_or_default(),
        memory: s.pages.saturating_mul(page),
        id: s.id,
        parent: s.parent,
        name: s.name,
        state: s.state,
        nice: s.nice,
    });
    Ok(List {
        rows: rows.collect(),
        account,
        more: more || !whole,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Column {
    #[default]
    Cpu,
    Memory,
    Name,
    User,
    Pid,
}

impl Column {
    pub const ALL: [Column; 5] = [
        Column::Cpu,
        Column::Memory,
        Column::Name,
        Column::User,
        Column::Pid,
    ];
}

/// Figures from the highest, names from a; among equals the busier, then the lower number.
pub fn sort(rows: &mut [Row], by: Column) {
    let figure = |r: &Row| r.cpu.unwrap_or(0.0);
    rows.sort_by(|a, b| {
        let first = match by {
            Column::Cpu => std::cmp::Ordering::Equal,
            Column::Memory => b.memory.cmp(&a.memory),
            Column::Name => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
            Column::User => a.user.cmp(&b.user),
            Column::Pid => a.id.pid.cmp(&b.id.pid),
        };
        first
            .then_with(|| figure(b).total_cmp(&figure(a)))
            .then_with(|| b.memory.cmp(&a.memory))
            .then_with(|| a.id.pid.cmp(&b.id.pid))
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn word() -> Word {
        Word::of([0xab; 16])
    }

    #[test]
    fn the_commands_are_one_word_for_every_login_shell() {
        let id = Id {
            pid: 77,
            started: 5,
        };
        let all = [
            (list(&word()), "' myxterm-processes "),
            (
                act(&word(), id, Act::Nice(-5)).expect("one"),
                "' myxterm-process ",
            ),
        ];
        for (c, end) in all {
            let inside = c.strip_prefix("exec sh -c '").expect("start");
            let (inside, args) = inside.split_once(end).expect("end");
            assert!(!inside.contains(['\'', '\\', '!']), "{inside}");
            assert!(
                args.chars()
                    .all(|c| c.is_ascii_alphanumeric() || " -".contains(c)),
                "{args}"
            );
            assert!(c.chars().all(|c| c == ' ' || c.is_ascii_graphic()));
        }
        // Never the first process, and only priorities that there are.
        assert_eq!(act(&word(), Id { pid: 1, started: 0 }, Act::Kill), None);
        assert_eq!(act(&word(), Id { pid: 0, started: 0 }, Act::Look), None);
        assert_eq!(act(&word(), id, Act::Nice(20)), None);
        assert_eq!(act(&word(), id, Act::Nice(-21)), None);
    }

    fn line(pid: u32, name: &str, parent: u32, ticks: u64, nice: i8, start: u64) -> String {
        format!(
            "{pid}/stat:{pid} ({name}) S {parent} 1 1 0 -1 0 0 0 0 0 {ticks} 0 0 0 20 {nice} 1 0 {start} 1000 10 0 0\n"
        )
    }

    fn answer(a: &str, b: &str, own: &str, cmd: &str) -> String {
        let m = format!("\n{MARK} {}", word().0);
        format!(
            "Welcome\n{m} on Linux 50 4096\n{m} as ops\n{m} a\ncpu  100 0 0 900 0 0 0 0\ncpu0 1\ncpu1 1\n{a}{m} b\n\
             cpu  150 0 0 1050 0 0 0 0\ncpu0 1\ncpu1 1\n{b}{m} own\n{own}{m} cmd\n{cmd}{m} end\n"
        )
    }

    #[test]
    fn a_list_with_load_owner_and_command() {
        let a = line(9, "db", 1, 100, 0, 7) + &line(8, "old", 1, 5, 0, 7);
        let b = line(9, "db", 1, 150, 5, 7)
            + &line(8, "new", 1, 9, 0, 99)
            + &line(2, "kthreadd", 0, 0, 0, 1)
            + &line(3, "ksoftirqd/0", 2, 0, 0, 1)
            + &line(40, "sshd", 1, 0, 0, 1)
            + &line(45, "sshd", 40, 0, 0, 1)
            + &line(50, "sh", 45, 0, 0, 1);
        let own = "9 999 postgres\n8 1234 UNKNOWN\nstat: cannot stat x\n";
        let cmd =
            "9/cmdline:/usr/bin/db\0--port\u{0}5432\0\n9/cmdline:forged\n8/cmdline:a\u{1b}[2Jb\n";
        let l = parse(&word(), &answer(&a, &b, own, cmd)).expect("a list");
        assert!(!l.more);
        let row = |pid: u32| l.rows.iter().find(|r| r.id.pid == pid).expect("row");
        let db = row(9);
        // 200 ticks for two CPUs passed, 50 of them here: half of one.
        assert_eq!(db.cpu, Some(0.5));
        assert_eq!(
            (db.nice, db.memory, db.user.as_str()),
            (5, 40960, "postgres")
        );
        assert_eq!(db.command, "/usr/bin/db --port 5432");
        assert!(db.can_act() && db.ours == Ours::Not);
        // The same number, another process: no load from the one before.
        assert_eq!((row(8).cpu, row(8).user.as_str()), (None, "1234"));
        assert!(!row(8).command.contains('\u{1b}'));
        assert!(row(3).kernel() && !row(3).can_act() && !row(2).can_act());
        assert_eq!(
            (row(50).ours, row(45).ours),
            (Ours::Connection, Ours::Connection)
        );
        assert_eq!(row(40).ours, Ours::Service, "nobody signs in without it");
        // Started for this connection alone, there is no such process in the list.
        let cmd = "40/cmdline:sshd: ops [priv]\0\n";
        let l = parse(&word(), &answer(&a, &b, own, cmd)).expect("a list");
        let top = l.rows.iter().find(|r| r.id.pid == 40).expect("row");
        assert_eq!(top.ours, Ours::Connection);
        assert_eq!(l.account, "ops", "as the host says it");
        let mut rows = l.rows.clone();
        let mut by = |c| {
            sort(&mut rows, c);
            rows.iter().map(|r| r.id.pid).take(2).collect::<Vec<_>>()
        };
        assert_eq!(by(Column::Cpu), [9, 2]);
        assert_eq!(by(Column::Pid), [2, 3]);
        assert_eq!(by(Column::Name), [9, 3]);
    }

    /// A process can call itself anything: it never gets another one's number.
    #[test]
    fn a_name_cant_forge_a_row() {
        let evil = "x) S 1\n1234 (sshd";
        let b = line(66, evil, 1, 0, 0, 5)
            + "77/stat:78 (a) S 1 1 1 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 5 1 1 0\n";
        // grep puts the path before each line of the file.
        let b = b.replace("\n1234", "\n66/stat:1234");
        let l = parse(&word(), &answer("", &b, "", "")).expect("a list");
        assert!(l.rows.is_empty(), "{:?}", l.rows);
        // Brackets and blanks alone are a name.
        let l = parse(
            &word(),
            &answer("", &line(66, "a) (b) c", 1, 0, 0, 5), "", ""),
        );
        assert_eq!(l.expect("a list").rows[0].name, "a) (b) c");
    }

    #[test]
    fn what_isnt_a_list() {
        assert_eq!(parse(&word(), "% Invalid input"), Err(Trouble::NotAShell));
        let m = format!("{MARK} {} on Darwin 5 16384\n", word().0);
        assert_eq!(parse(&word(), &m), Err(Trouble::NotLinux("Darwin".into())));
        // The answer to another question.
        let other = Word::of([1; 16]);
        assert_eq!(
            parse(&other, &answer("", "", "", "")),
            Err(Trouble::NotAShell)
        );
        // Cut, and too long.
        let whole = answer("", &line(9, "a", 1, 0, 0, 1), "", "");
        let cut = &whole[..whole.find(" own").expect("own")];
        let l = parse(&word(), cut).expect("a list");
        assert!(l.more && l.rows.len() == 1);
        let many: String = (0..MAX as u32 + 5)
            .map(|i| line(i + 10, "a", 1, 0, 0, 1))
            .collect();
        let l = parse(&word(), &answer(&many, &many, "", "")).expect("a list");
        assert!(l.more && l.rows.len() == MAX);
        // Numbers at their ends.
        let odd = "9/stat:9 (a) S 1 1 1 0 -1 0 0 0 0 0 18446744073709551615 18446744073709551615 0 0 20 0 1 0 5 1 18446744073709551615 0\n";
        let l = parse(&word(), &answer("", odd, "", "")).expect("a list");
        assert_eq!(l.rows[0].memory, u64::MAX);
    }

    #[test]
    fn what_became_of_it() {
        let say = |s: &str| outcome(&word(), &format!("motd\n\n{MARK} {} {s}\n", word().0));
        assert_eq!(say("here\nsh"), Some(Outcome::Here("sh".into())));
        // A name is whatever the process says, a mark too.
        let odd = format!("here\n a) (b\n{MARK} {} gone", word().0);
        assert!(matches!(say(&odd), Some(Outcome::Here(n)) if n != " a) (b"));
        assert_eq!(say("gone"), Some(Outcome::Gone));
        assert_eq!(say("ended"), Some(Outcome::Ended));
        assert_eq!(say("still"), Some(Outcome::Still));
        assert_eq!(say("nice -5"), Some(Outcome::Niced(-5)));
        assert_eq!(say("nice 5000"), None);
        assert_eq!(
            say("no\nsh: kill: (9) - Operation\u{1b} not permitted"),
            Some(Outcome::Refused(
                "sh: kill: (9) - Operation\u{FFFD} not permitted".into()
            ))
        );
        assert_eq!(say("anything"), None);
        assert_eq!(outcome(&word(), "MYXPROC1 0000 ended"), None);
    }

    /// The program itself, by a real `sh`; only where there is a /proc.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_real_host_lists_and_ends_a_process() {
        use std::process::Command;
        let run = |c: &str| {
            let out = Command::new("sh").args(["-c", c]).output().expect("sh");
            String::from_utf8_lossy(&out.stdout).into_owned()
        };
        let mut child = Command::new("sleep").arg("600").spawn().expect("sleep");
        let w = Word::new().expect("a word");
        let l = parse(&w, &run(&list(&w))).expect("a list");
        assert!(!l.more);
        let row = (l.rows.iter())
            .find(|r| r.id.pid == child.id())
            .expect("the child");
        assert_eq!(
            (row.name.as_str(), row.command.as_str()),
            ("sleep", "sleep 600")
        );
        assert!(row.can_act() && !row.user.is_empty() && row.memory > 0);
        assert_eq!((row.ours, &l.account), (Ours::Not, &row.user));
        assert!(
            l.rows.iter().any(|r| r.ours != Ours::Not),
            "the shell that lists"
        );
        let go = |id: Id, what| {
            let c = act(&w, id, what).expect("a command");
            outcome(&w, &run(&c)).expect("an answer")
        };
        assert_eq!(go(row.id, Act::Look), Outcome::Here("sleep".into()));
        assert_eq!(go(row.id, Act::Nice(7)), Outcome::Niced(7));
        // Its number with another start: another process, left alone.
        let other = Id {
            started: row.id.started + 1,
            ..row.id
        };
        for what in [Act::Look, Act::End, Act::Kill, Act::Nice(9)] {
            assert_eq!(go(other, what), Outcome::Gone);
        }
        assert!(child.try_wait().expect("child").is_none(), "still there");
        // Nobody has waited for it: it stays as a zombie, which counts as ended.
        assert_eq!(go(row.id, Act::End), Outcome::Ended);
        child.wait().expect("ended");
        // The same number and start, another program.
        let mut child = Command::new("sh")
            .args(["-c", "sleep 1; exec sleep 600"])
            .spawn()
            .expect("sh");
        let l = parse(&w, &run(&list(&w))).expect("a list");
        let before = l
            .rows
            .iter()
            .find(|r| r.id.pid == child.id())
            .expect("it")
            .clone();
        std::thread::sleep(std::time::Duration::from_secs(2));
        assert_eq!(go(before.id, Act::Look), Outcome::Here("sleep".into()));
        assert_eq!(go(before.id, Act::Kill), Outcome::Ended);
        child.wait().expect("ended");
        assert_eq!(go(row.id, Act::End), Outcome::Gone);
    }
}
