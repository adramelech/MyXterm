//! Packet capture (TOOL-102): the system's own `tcpdump`, or Wireshark's `dumpcap`, on this computer or on a host over
//! its SSH connection, into a bounded file.
//!
//! - MyXterm installs no driver and never asks for more rights: where they are missing it says what is needed
//!   ([`Trouble`]). `sudo` is used on a host only when the user switched it on, and only without a password.
//! - The program writes the packets to its output; MyXterm reads them, checks that they are a capture, counts them and
//!   writes the file, whole packets only. So the limits hold whatever the program does, and the file can always be
//!   opened, also after a lost connection.
//! - The filter is one argument, never part of a command line, and only of characters filters are made of.
//! - On a host MyXterm's own SSH connection is always left out: each packet would make the next one.

use crate::{Ctx, Event, LineReader, Os, Outcome, Run, kill};
use myxterm_spawn_lock::SpawnAlone as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _};
use tokio::sync::mpsc;

pub const MAX_FILTER: usize = 500;
const MAX_CARD: usize = 128;
/// The most of one packet; more than any network card makes.
const WHOLE: u32 = 262_144;
/// "Only the headers".
const HEADERS: u32 = 128;
pub const MAX_BYTES: u64 = 1 << 30;
pub const MAX_TIME: Duration = Duration::from_secs(60 * 60);
/// A host ends its program by itself so long after the chosen time, whatever became of MyXterm and the connection.
const HOST_AFTER: Duration = Duration::from_secs(10);
/// Asked to end, a program gets so long to hand over what it still has and to be gone.
const LAST_WORDS: Duration = Duration::from_secs(2);
const MAX_CARDS: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Options {
    /// The network card's name, as [`cards`] gives it; `any` on Linux.
    pub card: String,
    /// A pcap filter (`port 53 and host 192.0.2.1`), or nothing.
    pub filter: String,
    /// The first 128 bytes of each packet only.
    pub headers: bool,
    pub max_bytes: u64,
    pub max_time: Duration,
    /// On a host: `sudo -n`.
    pub sudo: bool,
}

impl Options {
    /// Checked and trimmed.
    pub fn check(mut self) -> Result<Options, String> {
        self.card = card(&self.card)?;
        self.filter = filter(&self.filter)?;
        self.max_bytes = self.max_bytes.clamp(1 << 16, MAX_BYTES);
        self.max_time = self.max_time.clamp(Duration::from_secs(1), MAX_TIME);
        Ok(self)
    }

    fn snap(&self) -> String {
        (if self.headers { HEADERS } else { WHOLE }).to_string()
    }
}

/// A card's name. Windows has `\Device\NPF_{…}`. Not what Wireshark's dumpcap takes besides: other computers
/// (`TCP@host`, `rpcap://…`) and pipes.
pub fn card(input: &str) -> Result<String, String> {
    let t = input.trim();
    let windows = t.strip_prefix(r"\Device\NPF_");
    let ok = |c: char| {
        c.is_ascii_alphanumeric() || "_.:-".contains(c) || windows.is_some() && "\\{}".contains(c)
    };
    if t.is_empty() {
        return Err("Enter a network card, such as eth0.".into());
    }
    if t.len() > MAX_CARD || t.starts_with('-') || !t.chars().all(ok) {
        return Err("That isn't the name of a network card.".into());
    }
    Ok(t.into())
}

/// A capture filter: what the pcap language is made of. No quotes, no `$`, no control characters.
pub fn filter(input: &str) -> Result<String, String> {
    let t = input.trim();
    if t.len() > MAX_FILTER {
        return Err(format!("A filter has at most {MAX_FILTER} characters."));
    }
    if t.starts_with('-') {
        return Err("A filter can't start with \u{2018}-\u{2019}.".into());
    }
    let ok = |c: char| c.is_ascii_alphanumeric() || " .:/-_()[]&|!=<>+*%^".contains(c);
    if let Some(c) = t.chars().find(|c| !ok(*c)) {
        return Err(format!(
            "A filter can't have \u{201c}{}\u{201d}. Example: host 192.0.2.1 and port 53",
            crate::shown(&c.to_string(), 1)
        ));
    }
    Ok(t.into())
}

/// Why nothing was recorded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Trouble {
    /// Neither tcpdump nor dumpcap.
    NoProgram,
    /// The system doesn't let this user listen.
    NoRights,
    /// `sudo` wants a password, doesn't allow it, or wouldn't let us end tcpdump again.
    Sudo,
    /// The host doesn't say which connection is MyXterm's, and there is no filter: it would record its own recording.
    Own,
    NoCard,
    /// The program didn't understand the filter; its words.
    Filter(String),
    Other(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    Stopped,
    Time,
    Size,
    /// The program ended, or the connection did.
    Ended,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Card {
    pub name: String,
    pub about: Option<String>,
}

/// What a capture reports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// The first bytes came: it records.
    Recording,
    Count {
        packets: u64,
        bytes: u64,
    },
    /// The file is complete, or with a `problem` has the packets up to then.
    Saved {
        packets: u64,
        bytes: u64,
        why: Why,
        problem: Option<String>,
    },
    /// The program was asked to end and didn't say that it has.
    Left,
    Trouble(Trouble),
    Cards(Vec<Card>),
}

/// A program's output and, for a host, its input: closed to ask it to end.
pub trait Pipe: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Pipe for T {}

/// The program's output and its error messages.
pub type Opened = (Box<dyn Pipe>, mpsc::Receiver<Vec<u8>>);
type Opening = std::pin::Pin<Box<dyn Future<Output = Result<Opened, String>> + Send>>;
/// Runs a command on a host.
pub type Open = Box<dyn FnOnce(String) -> Opening + Send>;

/// Where to listen.
pub enum At {
    Here,
    /// On a host, through its SSH connection.
    Host(Open),
}

/// The program on this computer. `dumpcap` first: its installer is what gives a user the rights.
fn program(os: Os) -> Option<(PathBuf, bool)> {
    let files = |list: &[&str]| list.iter().map(PathBuf::from).find(|p| p.is_file());
    let dumpcap = match os {
        Os::Mac => files(&["/Applications/Wireshark.app/Contents/MacOS/dumpcap"]),
        Os::Linux => files(&[
            "/usr/bin/dumpcap",
            "/usr/local/bin/dumpcap",
            "/usr/sbin/dumpcap",
        ])
        .filter(|p| may_run(p)),
        Os::Windows => ["ProgramFiles", "ProgramFiles(x86)"]
            .iter()
            .filter_map(std::env::var_os)
            .map(|d| Path::new(&d).join("Wireshark").join("dumpcap.exe"))
            .find(|p| p.is_file()),
    };
    if let Some(p) = dumpcap {
        return Some((p, true));
    }
    match os {
        Os::Windows => None,
        _ => files(&["/usr/sbin/tcpdump", "/usr/bin/tcpdump", "/sbin/tcpdump"]).map(|p| (p, false)),
    }
}

/// Debian and Fedora let only the group `wireshark` start dumpcap; for others tcpdump gives the clearer message.
fn may_run(p: &Path) -> bool {
    let mut c = std::process::Command::new(p);
    c.arg("-v")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    c.spawn_alone()
        .and_then(|mut c| c.wait())
        .is_ok_and(|s| s.success())
}

/// How a program is run on macOS and Linux: it ends when MyXterm closes the shell's input, or is gone itself. Alone it
/// would listen on, with the card in its hands, until the next packet it can't deliver; on a quiet network for days.
/// The program and its arguments are the script's arguments, never part of it.
const KEEPER: &str = r#"exec 3<&0
"$@" </dev/null 3<&- &
p=$!
( cat <&3 >/dev/null; kill "$p" ) >/dev/null 2>&1 &
k=$!
exec 3<&-
wait "$p"; r=$?
kill "$k" 2>/dev/null
exit $r"#;

fn here_args(dumpcap: bool, o: &Options) -> Vec<String> {
    let s = |v: &[&str]| v.iter().map(|a| (*a).to_string()).collect::<Vec<_>>();
    let snap = o.snap();
    let mut a = if dumpcap {
        // The time as well: on Windows nothing else ends it when MyXterm is gone and the network is quiet.
        let time = format!("duration:{}", o.max_time.as_secs() + 5);
        s(&[
            "-q", "-P", "-s", &snap, "-a", &time, "-i", &o.card, "-w", "-",
        ])
    } else {
        s(&[
            "-n",
            "-U",
            "--immediate-mode",
            "-s",
            &snap,
            "-i",
            &o.card,
            "-w",
            "-",
            "--",
        ])
    };
    if !o.filter.is_empty() {
        if dumpcap {
            a.push("-f".into());
        }
        a.push(o.filter.clone());
    }
    a
}

/// What a host runs for a capture. The values from the user are arguments of the script, never part of it.
///
/// Two watchers end tcpdump, each alone enough: one when the script's own input closes, that is when MyXterm stops or the
/// connection is gone, one when the time is over. Without them it would listen on until the next packet it can't deliver.
///
/// With sudo tcpdump is somebody else's process: some versions of sudo pass the user's `kill` on (1.9.16 and 1.9.17 do),
/// others may refuse it once they are root. So a trial comes first: a tcpdump that reads a file without packets from us and
/// would wait 8 seconds for more. Once it says that it reads, sudo is done with its questions; then it is ended the way the
/// real one will be. Only if it is seen to be gone does the real one start. `-k`: a password that sudo still remembers from
/// the terminal doesn't count, it could be forgotten before the end. `sudo -l` first, because a refused `sudo kill` would be
/// reported to the administrator.
const SCRIPT: &str = r#"LC_ALL=C; export LC_ALL
PATH="$PATH:/usr/sbin:/sbin:/usr/local/sbin"; export PATH
command -v tcpdump >/dev/null 2>&1 || { echo "tcpdump: not found" >&2; exit 127; }
f=$1 i=$2 n=$3 s=$4 t=$5
set -- $SSH_CONNECTION
if [ $# -eq 4 ]; then
  own="not (host ${1%%\%*} and tcp port $2)"
  if [ -n "$f" ]; then f="($f) and $own"; else f=$own; fi
elif [ -z "$f" ]; then
  echo "myxterm: own connection unknown" >&2; exit 125
fi
stop() {
  kill "$1" || { [ -n "$s" ] && sudo -n -k -l kill && sudo -n -k kill "$1"; }
} >/dev/null 2>&1
if [ -n "$s" ]; then
  {
    {
      printf '\324\303\262\241\002\000\004\000\000\000\000\000\000\000\000\000\000\000\001\000\001\000\000\000'
      sleep 8 & echo "hold $!" >&5
      wait; echo late >&5
    } 2>/dev/null | {
      exec 4<&0
      sudo -n -k tcpdump -n -r - <&4 2>&5 >/dev/null & echo "pid $!" >&5
      exec 4<&-
      wait; echo gone >&5
    }
  } 5>&1 | {
    h= p= r= ok=1
    while read -r a b; do
      case $a in
        hold) h=$b ;;
        pid) p=$b ;;
        reading) r=1; stop "$p" || break ;;
        gone) [ -z "$r" ] || ok=0; break ;;
        late) break ;;
        *) [ -n "$r" ] || echo "$a $b" >&2 ;;
      esac
    done
    [ -z "$h" ] || kill "$h" 2>/dev/null
    exit $ok
  } || { echo "sudo: tcpdump could not be ended again" >&2; exit 126; }
fi
end() {
  stop "$p"
  sleep 1
  kill -0 "$p" && stop "$p"
}
exec 3<&0
${s:+sudo -n -k} tcpdump -n -U -s "$n" -i "$i" -w - -- "$f" </dev/null 3<&- &
p=$!
( cat <&3; end ) >/dev/null 2>&1 &
k=$!
exec 3<&-
( trap 'kill "$z"; exit' TERM; sleep "$t" & z=$!; wait "$z"; end ) >/dev/null 2>&1 &
g=$!
wait "$p"; r=$?
kill "$k" "$g" 2>/dev/null
exit $r"#;

const CARDS: &str = r#"LC_ALL=C; export LC_ALL
PATH="$PATH:/usr/sbin:/sbin:/usr/local/sbin"; export PATH
command -v tcpdump >/dev/null 2>&1 || { echo "tcpdump: not found" >&2; exit 127; }
tcpdump -D"#;

/// `sh -c script name args…`, for whatever shell the user of the host has.
fn command(script: &str, args: &[&str]) -> String {
    let quoted = |s: &str| format!("'{}'", s.replace('\'', r"'\''"));
    let mut c = format!("sh -c {} myxterm-capture", quoted(script));
    for a in args {
        c.push(' ');
        c.push_str(&quoted(a));
    }
    c
}

fn host_command(o: &Options) -> String {
    let sudo = if o.sudo { "1" } else { "" };
    let time = (o.max_time + HOST_AFTER).as_secs().to_string();
    command(SCRIPT, &[&o.filter, &o.card, &o.snap(), sudo, &time])
}

/// Splits a program's output into packets and writes them. The file never ends inside a packet, also when MyXterm is
/// killed: what is whole goes to the system in one piece.
struct Pcap {
    path: PathBuf,
    max: u64,
    /// Whether the numbers are little-endian, once the first bytes said so. From then on there is a file.
    little: Option<bool>,
    left: Vec<u8>,
    file: Option<std::fs::File>,
    packets: u64,
    bytes: u64,
}

enum Fed {
    More,
    Full,
}

impl Pcap {
    fn new(path: PathBuf, max: u64) -> Pcap {
        Pcap {
            path,
            max,
            little: None,
            left: Vec::new(),
            file: None,
            packets: 0,
            bytes: 0,
        }
    }

    fn feed(&mut self, data: &[u8]) -> Result<Fed, String> {
        const NOT: &str = "the program's output isn't a packet capture";
        self.left.extend_from_slice(data);
        let mut at = 0;
        let little = match self.little {
            Some(l) => l,
            None if self.left.len() < 24 => return Ok(Fed::More),
            None => {
                let l = match self.left[..4] {
                    [0xD4, 0xC3, 0xB2, 0xA1] | [0x4D, 0x3C, 0xB2, 0xA1] => true,
                    [0xA1, 0xB2, 0xC3, 0xD4] | [0xA1, 0xB2, 0x3C, 0x4D] => false,
                    _ => return Err(NOT.into()),
                };
                // Only now: a capture that never starts leaves the user's old file alone.
                self.file = Some(create(&self.path)?);
                self.little = Some(l);
                at = 24;
                l
            }
        };
        let (mut packets, mut result) = (0, Ok(Fed::More));
        while let Some(head) = self.left.get(at..at + 16) {
            let n: [u8; 4] = [head[8], head[9], head[10], head[11]];
            let len = if little {
                u32::from_le_bytes(n)
            } else {
                u32::from_be_bytes(n)
            };
            if len > WHOLE {
                result = Err(NOT.into());
                break;
            }
            let end = at + 16 + len as usize;
            if self.left.len() < end {
                break;
            }
            if self.bytes + end as u64 > self.max {
                result = Ok(Fed::Full);
                break;
            }
            packets += 1;
            at = end;
        }
        if at > 0 {
            let f = self.file.as_mut().ok_or("no file")?;
            if let Err(e) = f.write_all(&self.left[..at]) {
                // A full disk: away with the piece of a packet.
                let _ = f.set_len(self.bytes);
                return Err(e.to_string());
            }
            self.bytes += at as u64;
            self.packets += packets;
            self.left.drain(..at);
        }
        result
    }
}

/// Readable for this user only: a capture holds what went over the wire, passwords included.
fn create(path: &Path) -> Result<std::fs::File, String> {
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
        o.mode(0o600);
        let f = o.open(path).map_err(|e| e.to_string())?;
        // A file that was there keeps its rights otherwise. A disk without rights (FAT) is no reason to stop.
        let _ = f.set_permissions(std::fs::Permissions::from_mode(0o600));
        Ok(f)
    }
    #[cfg(not(unix))]
    o.open(path).map_err(|e| e.to_string())
}

/// What the program's messages mean. The words are those of libpcap, tcpdump, dumpcap and sudo.
fn trouble(said: &str) -> Trouble {
    let low = said.to_lowercase();
    let any = |words: &[&str]| words.iter().any(|w| low.contains(w));
    // The line that says it, not the ones about versions and link types around it.
    let line = |words: &[&str]| {
        let l = (said.lines()).find(|l| words.iter().any(|w| l.to_lowercase().contains(w)));
        crate::shown(l.unwrap_or_default().trim(), 300)
    };
    const FILTER: [&str; 6] = [
        "syntax error",
        "can't parse filter",
        "unknown host",
        "parse error",
        "invalid capture filter",
        "illegal token",
    ];
    if any(&["myxterm: own connection unknown"]) {
        Trouble::Own
    } else if any(&["sudo:"]) {
        Trouble::Sudo
    } else if any(&["not found\n", "tcpdump: not found", "command not found"])
        || low.ends_with("not found")
    {
        Trouble::NoProgram
    } else if any(&FILTER) {
        Trouble::Filter(line(&FILTER))
    } else if any(&[
        "permission",
        "not permitted",
        "don't have",
        "access is denied",
    ]) {
        Trouble::NoRights
    } else if any(&[
        "no such device",
        "doesn't exist",
        "isn't an interface",
        "there is no",
        "bad interface",
    ]) {
        Trouble::NoCard
    } else {
        let l = said.lines().find(|l| !l.trim().is_empty());
        Trouble::Other(crate::shown(l.unwrap_or_default().trim(), 300))
    }
}

/// The program on this computer. Closing `input` asks it to end; Windows has only the hard way.
struct Here {
    child: tokio::process::Child,
    input: Option<tokio::process::ChildStdin>,
}

/// Starts the program here. Its messages come through the channel like a host's.
fn start_here(o: &Options) -> Result<(Here, Opened), Trouble> {
    let (program, dumpcap) = program(Os::current()).ok_or(Trouble::NoProgram)?;
    start_program(&program, &here_args(dumpcap, o))
}

fn start_program(program: &Path, args: &[String]) -> Result<(Here, Opened), Trouble> {
    let started = if cfg!(windows) {
        child(program, args)
    } else {
        let mut all = vec!["-c".to_string(), KEEPER.into(), "myxterm-capture".into()];
        all.push(program.to_string_lossy().into_owned());
        all.extend_from_slice(args);
        child(Path::new("/bin/sh"), &all)
    };
    let mut child = started.map_err(|e| Trouble::Other(e.to_string()))?;
    let (Some(out), Some(err)) = (child.stdout.take(), child.stderr.take()) else {
        return Err(Trouble::Other("no output pipe".into()));
    };
    let input = child.stdin.take();
    let (tx, rx) = mpsc::channel(16);
    tokio::spawn(async move {
        let mut err = LineReader::new(err);
        while let Some(mut l) = err.next_line().await {
            l.push('\n');
            if tx.send(l.into_bytes()).await.is_err() {
                break;
            }
        }
    });
    let pipe: Box<dyn Pipe> = Box::new(tokio::io::join(out, tokio::io::sink()));
    Ok((Here { child, input }, (pipe, rx)))
}

fn child(program: &Path, args: &[String]) -> std::io::Result<tokio::process::Child> {
    let mut c = tokio::process::Command::new(program);
    c.args(args)
        // As for the other tools (VAULT-102 F10).
        .env_remove("BW_SESSION")
        .env("LC_ALL", "C")
        // A program that reads it (none of these does) finds it empty on Windows; elsewhere see [`KEEPER`].
        .stdin(if cfg!(windows) {
            std::process::Stdio::null()
        } else {
            std::process::Stdio::piped()
        })
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    c.spawn_alone()
}

/// Records into `file` until stopped, or until a limit is reached.
pub fn capture(
    at: At,
    options: Options,
    file: PathBuf,
    notify: impl Fn(Event) + Send + Sync + 'static,
) -> Result<Run, String> {
    let o = options.check()?;
    let limit = o.max_time + Duration::from_secs(60);
    crate::spawn("capture", limit, notify, move |ctx| async move {
        let mut child = None;
        let opened = match at {
            At::Here => start_here(&o).map(|(c, opened)| {
                child = Some(c);
                opened
            }),
            At::Host(open) => {
                let opening = tokio::time::timeout(Duration::from_secs(20), open(host_command(&o)));
                match ctx.guard(opening).await {
                    Err(o) => return o,
                    Ok(Err(_)) => Err(Trouble::Other("the host didn't answer".into())),
                    Ok(Ok(r)) => r.map_err(|e| Trouble::Other(crate::shown(&e, 300))),
                }
            }
        };
        let r = match opened {
            Ok(opened) => record(&ctx, opened, &mut child, &o, file).await,
            Err(t) => Err(t),
        };
        if let Some(mut c) = child {
            drop(c.input.take());
            kill(&mut c.child).await;
        }
        match r {
            Ok(Why::Stopped) => Outcome::Stopped,
            Ok(_) => Outcome::Done,
            Err(t) => {
                ctx.emit(Event::Capture(Step::Trouble(t)));
                Outcome::Done
            }
        }
    })
}

async fn record(
    ctx: &Ctx,
    (mut pipe, mut errors): Opened,
    child: &mut Option<Here>,
    o: &Options,
    file: PathBuf,
) -> Result<Why, Trouble> {
    let mut pcap = Pcap::new(file, o.max_bytes);
    // What went wrong with the file or the output. Never a reason to leave without ending the program.
    let mut problem: Option<String> = None;
    let mut stop = ctx.stop.clone();
    let end = tokio::time::Instant::now() + o.max_time;
    let mut said = String::new();
    let hear = |said: &mut String, m: Vec<u8>| {
        if said.len() < 4096 {
            said.push_str(&String::from_utf8_lossy(&m[..m.len().min(1024)]));
        }
    };
    let mut buf = vec![0u8; 64 * 1024];
    let mut tick = tokio::time::interval(Duration::from_millis(500));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let (mut told, mut talking) = (0, true);
    let why = loop {
        tokio::select! {
            biased;
            _ = crate::stopped(&mut stop) => break Why::Stopped,
            _ = tokio::time::sleep_until(end) => break Why::Time,
            m = errors.recv(), if talking => match m {
                Some(m) => hear(&mut said, m),
                None => talking = false,
            },
            r = pipe.read(&mut buf) => match r {
                Ok(0) | Err(_) => break Why::Ended,
                Ok(n) => {
                    let first = pcap.little.is_none();
                    match pcap.feed(&buf[..n]) {
                        Ok(Fed::More) => {}
                        Ok(Fed::Full) => break Why::Size,
                        Err(e) => {
                            problem = Some(e);
                            break Why::Ended;
                        }
                    }
                    if first && pcap.little.is_some() {
                        ctx.emit(Event::Capture(Step::Recording));
                    }
                }
            },
            // Only while something changes: a quiet network wakes nobody but this timer.
            _ = tick.tick(), if told != pcap.packets => {
                told = pcap.packets;
                ctx.emit(Event::Capture(Step::Count { packets: pcap.packets, bytes: pcap.bytes }));
            }
        }
    };
    // Ask it to end, take what it still has, and see its output close: then it is gone.
    let mut gone = why == Why::Ended && problem.is_none();
    let mut take = matches!(why, Why::Stopped | Why::Time);
    let _ = tokio::time::timeout(LAST_WORDS, async {
        let _ = pipe.shutdown().await;
        if let Some(c) = child
            && c.input.take().is_none()
        {
            let _ = c.child.start_kill();
        }
        while !gone {
            match pipe.read(&mut buf).await {
                Ok(n @ 1..) if take => match pcap.feed(&buf[..n]) {
                    Ok(Fed::More) => {}
                    Ok(Fed::Full) => take = false,
                    Err(e) => (problem, take) = (Some(e), false),
                },
                Ok(1..) => {}
                _ => gone = true,
            }
        }
        while talking && pcap.little.is_none() {
            match errors.recv().await {
                Some(m) => hear(&mut said, m),
                None => break,
            }
        }
    })
    .await;
    if !gone {
        ctx.emit(Event::Capture(Step::Left));
    }
    let problem = problem.map(|e| crate::shown(&e, 300));
    if pcap.little.is_none() {
        return match (problem, why) {
            (Some(e), _) => Err(Trouble::Other(e)),
            (None, Why::Stopped) => Ok(why),
            _ => Err(trouble(&said)),
        };
    }
    ctx.emit(Event::Capture(Step::Saved {
        packets: pcap.packets,
        bytes: pcap.bytes,
        why,
        problem,
    }));
    Ok(why)
}

/// `1.en0 [Up, Running]`, `2. \Device\NPF_{…} (Ethernet)`, `3.any (Pseudo-device …) [Up]`.
fn card_line(line: &str) -> Option<Card> {
    let (n, rest) = line.trim().split_once('.')?;
    if n.is_empty() || !n.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let rest = rest.trim_start();
    let (name, about) = rest.split_once(' ').unwrap_or((rest, ""));
    let about = about.split('[').next().unwrap_or_default().trim();
    let about = about.trim_start_matches('(').trim_end_matches(')').trim();
    Some(Card {
        name: card(name).ok()?,
        about: (!about.is_empty()).then(|| crate::shown(about, 80)),
    })
}

/// Which network cards there are. Starts the program with its list switch; captures nothing.
pub fn cards(at: At, notify: impl Fn(Event) + Send + Sync + 'static) -> Result<Run, String> {
    crate::spawn(
        "cards",
        Duration::from_secs(20),
        notify,
        move |ctx| async move {
            let mut child = None;
            let opened = match at {
                At::Here => program(Os::current())
                    .ok_or(Trouble::NoProgram)
                    .and_then(|(p, _)| start_program(&p, &["-D".to_string()]))
                    .map(|(c, opened)| {
                        child = Some(c);
                        opened
                    }),
                At::Host(open) => match ctx.guard(open(command(CARDS, &[]))).await {
                    Err(o) => return o,
                    Ok(r) => r.map_err(|e| Trouble::Other(crate::shown(&e, 300))),
                },
            };
            let found = match opened {
                Ok(opened) => ctx.guard(read_cards(opened)).await,
                Err(t) => Ok(Err(t)),
            };
            if let Some(mut c) = child {
                drop(c.input.take());
                kill(&mut c.child).await;
            }
            match found {
                Err(o) => return o,
                Ok(Ok(cards)) => ctx.emit(Event::Capture(Step::Cards(cards))),
                Ok(Err(t)) => ctx.emit(Event::Capture(Step::Trouble(t))),
            }
            Outcome::Done
        },
    )
}

async fn read_cards((pipe, mut errors): Opened) -> Result<Vec<Card>, Trouble> {
    let mut lines = LineReader::new(pipe);
    let mut found = Vec::new();
    while let Some(l) = lines.next_line().await {
        if found.len() < MAX_CARDS {
            found.extend(card_line(&l));
        }
    }
    if !found.is_empty() {
        return Ok(found);
    }
    let mut said = String::new();
    while let Ok(Some(m)) = tokio::time::timeout(Duration::from_millis(300), errors.recv()).await {
        if said.len() < 4096 {
            said.push_str(&String::from_utf8_lossy(&m[..m.len().min(1024)]));
        }
    }
    Err(trouble(&said))
}

/// A name for the file: the place and the time, letters every system takes.
pub fn file_name(place: &str, stamp: &str) -> String {
    let clean = |s: &str| {
        s.chars()
            .take(60)
            .map(|c| {
                if c.is_ascii_alphanumeric() || "._-".contains(c) {
                    c
                } else {
                    '-'
                }
            })
            .collect::<String>()
    };
    let place = clean(place);
    let place = place.trim_matches(['.', '-']);
    let place = if place.is_empty() { "capture" } else { place };
    format!("{place}-{}.pcap", clean(stamp))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use std::sync::{Arc, Mutex};

    fn options() -> Options {
        Options {
            card: "eth0".into(),
            filter: "port 53".into(),
            headers: false,
            max_bytes: 1 << 20,
            max_time: Duration::from_secs(20),
            sudo: false,
        }
    }

    #[test]
    fn filters_and_cards_are_checked() {
        for ok in [
            "",
            "host 192.0.2.1 and (tcp port 443 or udp port 53)",
            "tcp[tcpflags] & (tcp-syn|tcp-fin) != 0",
            "net 2001:db8::/32 and not arp",
            "ether[0] & 1 = 0",
        ] {
            assert_eq!(filter(ok).as_deref(), Ok(ok));
        }
        for bad in [
            "-w /etc/passwd",
            "a; rm -rf ~",
            "$(id)",
            "`id`",
            "a'b",
            "a\"b",
            "a\nb",
            "\u{1b}[31m",
            "\u{202e}",
            &"a".repeat(MAX_FILTER + 1),
        ] {
            let e = filter(bad).expect_err(bad);
            assert!(!e.chars().any(char::is_control), "{e:?}");
        }
        for ok in ["eth0", "any", "br-1a2b", "eth0.100", "\\Device\\NPF_{0A-1}"] {
            assert!(card(ok).is_ok(), "{ok}");
        }
        // Also what dumpcap takes for another computer or a pipe (review S3).
        for bad in [
            "",
            "-i",
            "eth0;id",
            "a b",
            "$x",
            "é",
            "TCP@192.0.2.1:19000",
            "rpcap://192.0.2.1/eth0",
            "/tmp/pipe",
            r"\\.\pipe\x",
            r"\Device\x",
        ] {
            assert!(card(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_filter_is_one_argument_here() {
        let mut o = options();
        o.filter = "host 192.0.2.1 and port 53".into();
        let a = here_args(false, &o);
        assert_eq!(
            a.last().map(String::as_str),
            Some("host 192.0.2.1 and port 53")
        );
        assert_eq!(a[a.len() - 2], "--");
        let a = here_args(true, &o);
        assert_eq!(a[a.len() - 2..], ["-f".to_string(), o.filter.clone()]);
        o.filter.clear();
        assert!(!here_args(true, &o).contains(&"-f".to_string()));
    }

    #[test]
    fn messages_of_the_programs() {
        for (said, t) in [
            (
                "tcpdump: en0: You don't have permission to capture on that device\n((cannot open BPF device) /dev/bpf0: Permission denied)\n",
                Trouble::NoRights,
            ),
            (
                "tcpdump: eth0: You don't have permission to perform this capture on that device\n(socket: Operation not permitted)\n",
                Trouble::NoRights,
            ),
            ("tcpdump: not found\n", Trouble::NoProgram),
            ("sudo: a password is required\n", Trouble::Sudo),
            ("myxterm: own connection unknown\n", Trouble::Own),
            (
                "tcpdump: eth9: No such device exists\n(SIOCGIFHWADDR: No such device)\n",
                Trouble::NoCard,
            ),
            (
                "tcpdump: can't parse filter expression: syntax error\n",
                Trouble::Filter("tcpdump: can't parse filter expression: syntax error".into()),
            ),
            (
                "something \u{1b}[31melse\n",
                Trouble::Other("something \u{b7}[31melse".into()),
            ),
        ] {
            assert_eq!(trouble(said), t, "{said}");
        }
    }

    #[test]
    fn lists_of_cards() {
        let c = |l: &str| card_line(l).map(|c| (c.name, c.about));
        assert_eq!(
            c("1.en0 [Up, Running, Connected]"),
            Some(("en0".into(), None))
        );
        assert_eq!(
            c("2.any (Pseudo-device that captures on all interfaces) [Up, Running]"),
            Some((
                "any".into(),
                Some("Pseudo-device that captures on all interfaces".into())
            ))
        );
        assert_eq!(
            c("1. \\Device\\NPF_{0A1B} (Ethernet)"),
            Some(("\\Device\\NPF_{0A1B}".into(), Some("Ethernet".into())))
        );
        for bad in ["", "en0", "x.en0", "1.-w", "1.$(id)"] {
            assert_eq!(c(bad), None, "{bad}");
        }
    }

    #[test]
    fn names_for_the_file() {
        assert_eq!(
            file_name("root@sw/1", "20260102-0304"),
            "root-sw-1-20260102-0304.pcap"
        );
        assert_eq!(file_name("../..", "x"), "capture-x.pcap");
    }

    fn head() -> Vec<u8> {
        let mut h = vec![0xD4, 0xC3, 0xB2, 0xA1, 2, 0, 4, 0];
        h.resize(24, 0);
        h
    }

    fn packet(len: u32) -> Vec<u8> {
        let mut p = vec![0; 8];
        p.extend(len.to_le_bytes());
        p.extend(len.to_le_bytes());
        p.resize(16 + len as usize, 7);
        p
    }

    /// REG-279: whatever the sizes of the pieces, the file has whole packets only and stays below the limit; an output
    /// that isn't a capture never touches the file.
    #[test]
    fn reg_279_whole_packets_only() {
        let dir = tempfile::tempdir().expect("folder");
        let path = dir.path().join("a.pcap");
        let mut all = head();
        for n in [0, 60, 1500, 9000] {
            all.extend(packet(n));
        }
        for piece in [1, 7, 100, 100_000] {
            let mut p = Pcap::new(path.clone(), 1 << 20);
            for c in all.chunks(piece) {
                assert!(matches!(p.feed(c), Ok(Fed::More)));
            }
            p.feed(&packet(500)[..100]).expect("the start of another");
            assert_eq!(p.packets, 4);
            assert_eq!(std::fs::read(&path).expect("file"), all);
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(&path).expect("file").permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        // Full.
        let mut p = Pcap::new(path.clone(), 24 + 16 + 100);
        p.feed(&head()).expect("head");
        assert!(matches!(p.feed(&packet(100)), Ok(Fed::More)));
        assert!(matches!(p.feed(&packet(0)), Ok(Fed::Full)));
        assert_eq!(std::fs::metadata(&path).expect("file").len(), 140);
        // Not a capture, and a packet of an impossible size.
        std::fs::write(&path, "mine").expect("write");
        let mut p = Pcap::new(path.clone(), 1 << 20);
        assert!(
            p.feed(b"Last login: yesterday, from a profile script")
                .is_err()
        );
        assert_eq!(std::fs::read(&path).expect("file"), b"mine");
        let mut p = Pcap::new(path, 1 << 20);
        p.feed(&head()).expect("head");
        assert!(p.feed(&packet(WHOLE + 1)[..16]).is_err());
    }

    fn collect(at: At, o: Options, file: PathBuf, stop: bool) -> (Vec<Step>, Outcome) {
        let (tx, rx) = std::sync::mpsc::channel();
        let run = capture(at, o, file, move |e| {
            let _ = tx.send(e);
        })
        .expect("capture");
        let mut steps = Vec::new();
        loop {
            match rx.recv_timeout(Duration::from_secs(30)).expect("an event") {
                Event::Capture(s) => {
                    if stop && s == Step::Recording {
                        run.stop();
                    }
                    steps.push(s);
                }
                Event::Finished(o) => return (steps, o),
                _ => {}
            }
        }
    }

    /// Like an SSH channel, and unlike a pipe of the standard library: shutting it down closes it.
    #[cfg(unix)]
    struct Input(Option<tokio::process::ChildStdin>);

    #[cfg(unix)]
    impl AsyncWrite for Input {
        fn poll_write(
            self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
            b: &[u8],
        ) -> std::task::Poll<std::io::Result<usize>> {
            std::task::Poll::Ready(Ok(b.len()))
        }
        fn poll_flush(
            self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::task::Poll::Ready(Ok(()))
        }
        fn poll_shutdown(
            mut self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            self.0 = None;
            std::task::Poll::Ready(Ok(()))
        }
    }

    /// The script as a host's shell runs it, with a tcpdump that notes its arguments, gives one packet and waits.
    #[cfg(unix)]
    #[test]
    fn a_host_ends_its_program_when_the_connection_goes() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().expect("folder");
        let at = |n: &str| dir.path().join(n);
        let mut one = head();
        one.extend(packet(60));
        std::fs::write(at("one"), &one).expect("write");
        let fake = format!(
            "#!/bin/sh\nfor a; do echo \"[$a]\"; done > {d}/args\ntrap 'cat {d}/one-more; echo gone > {d}/gone; exit 0' TERM\ncat {d}/one\nwhile :; do sleep 0.05; done\n",
            d = dir.path().display()
        );
        std::fs::write(at("one-more"), packet(20)).expect("write");
        std::fs::write(at("tcpdump"), fake).expect("write");
        std::fs::set_permissions(at("tcpdump"), std::fs::Permissions::from_mode(0o755))
            .expect("rights");
        let path = format!("{}:/usr/bin:/bin", dir.path().display());
        let asked = Arc::new(Mutex::new(String::new()));
        let kept = asked.clone();
        let open: Open = Box::new(move |c| {
            *kept.lock().expect("lock") = c.clone();
            Box::pin(async move {
                let mut child = tokio::process::Command::new("/bin/sh")
                    .args(["-c", &c])
                    .env("PATH", path)
                    .env("SSH_CONNECTION", "2001:db8::9%eth0 50123 2001:db8::1 22")
                    .stdin(std::process::Stdio::piped())
                    .stdout(std::process::Stdio::piped())
                    .spawn_alone()
                    .map_err(|e| e.to_string())?;
                let io =
                    tokio::io::join(child.stdout.take().expect("out"), Input(child.stdin.take()));
                tokio::spawn(async move { child.wait().await });
                let (_, rx) = mpsc::channel(1);
                let pipe: Box<dyn Pipe> = Box::new(io);
                Ok((pipe, rx))
            })
        });
        let (steps, end) = collect(At::Host(open), options(), at("out.pcap"), true);
        assert_eq!(end, Outcome::Stopped);
        // With the packet the program still had when it was asked to end.
        let bytes = (one.len() + 36) as u64;
        assert_eq!(
            steps.last(),
            Some(&Step::Saved {
                packets: 2,
                bytes,
                why: Why::Stopped,
                problem: None
            })
        );
        assert!(at("gone").exists(), "it was ended, not left behind");
        let args = std::fs::read_to_string(at("args")).expect("args");
        assert!(
            args.ends_with("[--]\n[(port 53) and not (host 2001:db8::9 and tcp port 50123)]\n"),
            "{args}"
        );
        assert!(args.contains("[-i]\n[eth0]\n[-w]\n[-]\n"));
        assert!(asked.lock().expect("lock").starts_with("sh -c '"));
    }

    /// Nothing listens on behind MyXterm's back: the program here ends when its keeper's input closes, which is also what
    /// happens when MyXterm is killed.
    #[cfg(unix)]
    #[test]
    fn a_program_here_ends_with_us() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().expect("folder");
        let at = |n: &str| dir.path().join(n);
        let gone = at("gone");
        let fake = format!(
            "#!/bin/sh\ntrap 'echo \"$1\" > {}; exit 0' TERM\necho here\nwhile :; do sleep 0.05; done\n",
            gone.display()
        );
        std::fs::write(at("fake"), fake).expect("write");
        std::fs::set_permissions(at("fake"), std::fs::Permissions::from_mode(0o755))
            .expect("rights");
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        rt.block_on(async {
            let (mut here, (mut out, _)) =
                start_program(&at("fake"), &["a b; $(id)".into()]).expect("started");
            let mut said = [0; 5];
            out.read_exact(&mut said).await.expect("it runs");
            drop(here.input.take());
            let mut rest = Vec::new();
            let end = out.read_to_end(&mut rest);
            tokio::time::timeout(Duration::from_secs(10), end)
                .await
                .expect("in time")
                .expect("its output closed");
        });
        let said = std::fs::read_to_string(gone).expect("it was asked to end");
        assert_eq!(said, "a b; $(id)\n");
    }

    /// A host in a folder: programs of its own first in the path. `ssh`: what its sshd says about the connection.
    #[cfg(unix)]
    fn host(dir: &Path, ssh: &str, programs: &[(&str, &str)]) -> impl Fn() -> At + use<> {
        use std::os::unix::fs::PermissionsExt as _;
        for (name, body) in programs {
            let body = body.replace("DIR", &dir.display().to_string());
            std::fs::write(dir.join(name), format!("#!/bin/sh\n{body}")).expect("write");
            std::fs::set_permissions(dir.join(name), std::fs::Permissions::from_mode(0o755))
                .expect("rights");
        }
        let (path, ssh) = (format!("{}:/usr/bin:/bin", dir.display()), ssh.to_string());
        move || {
            let (path, ssh) = (path.clone(), ssh.clone());
            At::Host(Box::new(move |c| {
                Box::pin(async move {
                    let mut child = tokio::process::Command::new("/bin/sh")
                        .args(["-c", &c])
                        .env("PATH", path)
                        .env("SSH_CONNECTION", ssh)
                        .stdin(std::process::Stdio::piped())
                        .stdout(std::process::Stdio::piped())
                        .stderr(std::process::Stdio::piped())
                        .spawn_alone()
                        .map_err(|e| e.to_string())?;
                    let io = tokio::io::join(
                        child.stdout.take().expect("out"),
                        Input(child.stdin.take()),
                    );
                    let mut err = child.stderr.take().expect("err");
                    let (tx, rx) = mpsc::channel(4);
                    tokio::spawn(async move {
                        let mut b = vec![0; 512];
                        while let Ok(n @ 1..) = err.read(&mut b).await {
                            let _ = tx.send(b[..n].to_vec()).await;
                        }
                    });
                    tokio::spawn(async move { child.wait().await });
                    let pipe: Box<dyn Pipe> = Box::new(io);
                    Ok((pipe, rx))
                })
            }))
        }
    }

    #[cfg(unix)]
    const HERE: &str = "192.0.2.9 50123 192.0.2.1 22";
    /// Gives the start of a capture and waits; notes that it ran and that it ended.
    #[cfg(unix)]
    const LISTENS: &str = "[ \"$2\" = -r ] && { echo 'reading from file -, link-type EN10MB' >&2; exec cat >/dev/null; }\necho ran >> DIR/ran\ntrap 'echo gone > DIR/gone; exit 0' TERM\ncat DIR/head\nwhile :; do sleep 0.05; done\n";

    /// The program notes its end. A busy machine may take longer than the two seconds after which the page warns.
    #[cfg(unix)]
    fn comes(note: &Path) {
        let begun = std::time::Instant::now();
        while !note.exists() {
            assert!(begun.elapsed() < Duration::from_secs(60), "it was left");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Review M1: a tcpdump that sudo wouldn't let us end is never started. Where it can be ended, it is.
    #[cfg(unix)]
    #[test]
    fn with_sudo_only_what_can_be_ended_is_started() {
        let mut o = options();
        o.sudo = true;
        // Only tcpdump is allowed; asked for anything else it refuses.
        let only = "while [ \"${1#-}\" != \"$1\" ]; do [ \"$1\" = -l ] && exit 1; shift; done\n[ \"$1\" = tcpdump ] || { echo 'sudo: a password is required' >&2; exit 1; }\n";
        for (sudo, may) in [
            // A signal reaches it, as with sudo 1.9.17.
            (format!("{only}exec \"$@\"\n"), true),
            // It asks somebody for a while, can be ended until then, and no longer once tcpdump runs (review R2).
            (format!("{only}sleep 1.5; trap '' TERM\n\"$@\"\n"), false),
            // The trial isn't allowed.
            (
                format!(
                    "{only}[ \"$3\" != -r ] || {{ echo 'sudo: a password is required' >&2; exit 1; }}\nexec \"$@\"\n"
                ),
                false,
            ),
        ] {
            let dir = tempfile::tempdir().expect("folder");
            std::fs::write(dir.path().join("head"), head()).expect("write");
            let at = host(dir.path(), HERE, &[("sudo", &sudo), ("tcpdump", LISTENS)]);
            let file = dir.path().join("out.pcap");
            let (steps, _) = collect(at(), o.clone(), file.clone(), true);
            if may {
                assert!(
                    matches!(steps.last(), Some(Step::Saved { .. })),
                    "{steps:?}"
                );
                comes(&dir.path().join("gone"));
            } else {
                assert_eq!(steps, [Step::Trouble(Trouble::Sudo)]);
                assert!(!dir.path().join("ran").exists() && !file.exists());
            }
        }
    }

    /// Review S4: when neither the end of the connection nor a Stop arrives, the host's own clock ends it.
    #[cfg(unix)]
    #[test]
    fn the_host_ends_it_after_the_time() {
        let dir = tempfile::tempdir().expect("folder");
        std::fs::write(dir.path().join("head"), head()).expect("write");
        let _ = host(dir.path(), HERE, &[("tcpdump", LISTENS)]);
        let mut child = std::process::Command::new("/bin/sh")
            .args(["-c", &command(SCRIPT, &["", "eth0", "128", "", "1"])])
            .env("PATH", format!("{}:/usr/bin:/bin", dir.path().display()))
            .env("SSH_CONNECTION", HERE)
            // Stays open all the time.
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .spawn_alone()
            .expect("sh");
        let input = child.stdin.take();
        let begun = std::time::Instant::now();
        while child.try_wait().expect("wait").is_none() {
            assert!(begun.elapsed() < Duration::from_secs(60), "it listens on");
            std::thread::sleep(Duration::from_millis(50));
        }
        // The script waits for tcpdump, so that is gone too. (On a slow machine before it could write "gone".)
        drop(input);
    }

    /// A program that doesn't care is said to be left; one that broke the file off is ended all the same, and the file is
    /// named (review M1, S1).
    #[cfg(unix)]
    #[test]
    fn what_goes_wrong_in_the_middle_is_said() {
        let dir = tempfile::tempdir().expect("folder");
        let at = |n: &str| dir.path().join(n);
        std::fs::write(at("head"), head()).expect("write");
        // Deaf for three seconds: longer than we wait.
        let deaf = "trap '' TERM\ncat DIR/head\nn=0; while [ $n -lt 60 ]; do n=$((n+1)); sleep 0.05; done\n";
        let to = host(dir.path(), HERE, &[("tcpdump", deaf)]);
        let (steps, _) = collect(to(), options(), at("a.pcap"), true);
        assert!(steps.contains(&Step::Left), "{steps:?}");

        let mut one = head();
        one.extend(packet(60));
        let good = one.len() as u64;
        one.extend(packet(WHOLE + 1)[..16].iter());
        std::fs::write(at("head"), one).expect("write");
        let to = host(dir.path(), HERE, &[("tcpdump", LISTENS)]);
        let (steps, _) = collect(to(), options(), at("b.pcap"), false);
        let Some(Step::Saved {
            packets: 1,
            bytes,
            problem: Some(why),
            ..
        }) = steps.last()
        else {
            panic!("the file must be named: {steps:?}");
        };
        assert!(why.contains("isn't a packet capture"), "{why}");
        assert_eq!(*bytes, good);
        assert_eq!(std::fs::metadata(at("b.pcap")).expect("file").len(), good);
        comes(&at("gone"));
    }

    /// Without a filter and without knowing its own connection it would record its own recording.
    #[cfg(unix)]
    #[test]
    fn a_host_that_hides_the_connection_needs_a_filter() {
        let dir = tempfile::tempdir().expect("folder");
        std::fs::write(dir.path().join("head"), head()).expect("write");
        let to = host(dir.path(), "", &[("tcpdump", LISTENS)]);
        let mut o = options();
        let (steps, _) = collect(to(), o.clone(), dir.path().join("a"), true);
        assert!(matches!(steps.last(), Some(Step::Saved { .. })));
        std::fs::remove_file(dir.path().join("ran")).expect("ran");
        o.filter.clear();
        let (steps, _) = collect(to(), o, dir.path().join("b"), true);
        assert_eq!(steps, [Step::Trouble(Trouble::Own)]);
        assert!(!dir.path().join("ran").exists());
    }

    #[test]
    fn no_program_on_the_host() {
        let open: Open = Box::new(|_| {
            Box::pin(async {
                let (tx, rx) = mpsc::channel(1);
                let _ = tx.send(b"tcpdump: not found\n".to_vec()).await;
                let pipe: Box<dyn Pipe> =
                    Box::new(tokio::io::join(tokio::io::empty(), tokio::io::sink()));
                Ok((pipe, rx))
            })
        });
        let dir = tempfile::tempdir().expect("folder");
        let file = dir.path().join("out.pcap");
        let (steps, _) = collect(At::Host(open), options(), file.clone(), false);
        assert_eq!(steps, [Step::Trouble(Trouble::NoProgram)]);
        assert!(!file.exists());
    }
}
