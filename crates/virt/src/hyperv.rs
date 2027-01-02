//! The virtual machines of a Hyper-V host, asked through a command on an SSH connection that is there already: no sign-in,
//! no port and no secret of its own. This is what is sent and how the answer is read; who runs it is the caller's.
//!
//! - One fixed program for Windows PowerShell 5.1, sent as `-EncodedCommand`: Base64 has no character that `cmd.exe`,
//!   PowerShell or bash reads as anything but text, so the host's login shell doesn't matter.
//! - Only three things ever go into it, all made here: a machine's GUID, written anew from its 16 bytes, the SHA-256 of
//!   the name that was shown, as hexadecimal digits, and the number of its state. Never a text that came from anywhere.
//! - The answer is Base64 of UTF-8 JSON between two marks: PowerShell prints in the console's code page otherwise, and a
//!   profile or a greeting may print before it.
//!
//! Tried on the Hyper-V of a throw-away Windows Server 2025 in CI (`.github/workflows/hyperv.yml`), with machines that have
//! no system: list, start, turn off, and every refusal below. **Not tried:** SSH to a host in use, and shutting down a
//! machine whose system answers.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::fmt;
use std::net::IpAddr;

use crate::{Address, MAX_GUESTS, shown};

/// The most bytes read of an answer.
pub const MAX_ANSWER: usize = 4 << 20;
/// `cmd.exe` takes 8191 characters, and a program grows 2.7 times.
#[cfg(test)]
const MAX_PROGRAM: usize = 2900;
const MARK: &str = "MYXHYPERV1";
/// Most addresses of one machine.
const MAX_ADDRESSES: usize = 32;
/// What a machine's name may be here at most, in characters. Hyper-V's own limit is lower for one it can start.
const MAX_NAME: usize = 200;

/// Which machine. Two hosts may have one each with the same: a replica.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Guid([u8; 16]);

impl Guid {
    /// `8-4-4-4-12` hexadecimal digits and nothing else: no braces, no spaces.
    pub fn new(text: &str) -> Option<Guid> {
        let b = text.as_bytes();
        let dash = |i: usize| matches!(i, 8 | 13 | 18 | 23);
        if b.len() != 36 || !b.iter().enumerate().all(|(i, c)| dash(i) == (*c == b'-')) {
            return None;
        }
        let mut digits = b
            .iter()
            .filter(|c| **c != b'-')
            .map(|c| (*c as char).to_digit(16));
        let mut out = [0; 16];
        for o in &mut out {
            *o = u8::try_from(digits.next()?? << 4 | digits.next()??).ok()?;
        }
        Some(Guid(out))
    }

    /// The first group: what tells two machines of one name apart.
    pub fn short(&self) -> String {
        self.to_string().chars().take(8).collect()
    }
}

impl fmt::Display for Guid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, b) in self.0.iter().enumerate() {
            if matches!(i, 4 | 6 | 8 | 10) {
                f.write_str("-")?;
            }
            write!(f, "{b:02x}")?;
        }
        Ok(())
    }
}

impl fmt::Debug for Guid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self}")
    }
}

/// How a machine is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Running,
    Off,
    Saved,
    Paused,
    /// On its way to one of the others.
    Changing,
    /// Hyper-V says something is wrong with its disk or memory; whether it runs is the second word.
    Critical {
        running: bool,
    },
    /// Another number.
    Other(i64),
}

impl State {
    /// `Microsoft.HyperV.PowerShell.VMState`.
    fn of(n: i64) -> State {
        match n {
            2 => State::Running,
            3 => State::Off,
            6 => State::Saved,
            9 => State::Paused,
            4 | 10 | 11 | 32773 | 32776 | 32777 | 32779 | 32780 => State::Changing,
            32781 => State::Critical { running: true },
            32782..=32791 => State::Critical { running: false },
            n => State::Other(n),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Machine {
    pub id: Guid,
    /// For showing only, and clean.
    pub name: String,
    /// Of the name as the host has it: an act is refused when it was renamed meanwhile.
    name_sum: [u8; 32],
    pub state: State,
    /// As the host said it: an act is refused when it changed meanwhile. "Turn off" for a machine that was saved since the
    /// list would throw its memory away.
    state_number: i64,
    pub processors: u32,
    /// Bytes; 0 while it doesn't run.
    pub memory: u64,
    /// Seconds.
    pub uptime: u64,
    /// What its own system says. Nobody checks that.
    pub addresses: Vec<Address>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Machines {
    /// By name.
    pub list: Vec<Machine>,
    pub more: bool,
}

impl Machines {
    /// Whether another machine has the same name: then the GUID's first group is shown, and typed, too.
    pub fn is_double(&self, m: &Machine) -> bool {
        let name = m.name.to_lowercase();
        (self.list.iter()).any(|o| o.id != m.id && o.name.to_lowercase() == name)
    }
}

/// What can be done to a machine, and with which cmdlet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Act {
    Start,
    /// Its own system is asked to shut down. Never `-Force`: that cuts the power after a while.
    Shutdown,
    /// The plug.
    TurnOff,
}

impl Act {
    /// What the host is told, for the question. The program below has the same words.
    pub fn cmdlet(self) -> &'static str {
        match self {
            Act::Start => "Start-VM",
            Act::Shutdown => "Stop-VM",
            Act::TurnOff => "Stop-VM -TurnOff",
        }
    }
}

/// Why there is no list, or why an act wasn't done.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Trouble {
    /// No answer of ours: no Windows, no PowerShell, a restricted shell.
    NotUnderstood,
    /// Windows without the Hyper-V cmdlets.
    NoHyperV,
    /// The account may not manage Hyper-V.
    NotAllowed,
    /// The machine is gone, or has another name than the one shown.
    NotTheSame,
    /// The machine isn't in the state any more that was shown: started, stopped or saved by somebody else.
    OtherState,
    /// `Stop-VM` had a question: the machine's own system can't be asked to shut down, or somebody works in it.
    CantBeAsked,
    /// The host's words.
    Failed(String),
}

// The last part: Hyper-V has no error of its own for an account without rights, only words in the host's language. So the
// account's groups are looked at after an error: Hyper-V Administrators (578) and Administrators (544). If that fails, the
// error is still told, without them.
macro_rules! around {
    ($inside:expr) => {
        concat!(
            "$ErrorActionPreference='Stop';$ProgressPreference='SilentlyContinue';",
            "function Out-X($o){$j=ConvertTo-Json -InputObject $o -Depth 5 -Compress;",
            "[Console]::Out.WriteLine('MYXHYPERV1 '+[Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes($j))+' MYXHYPERV1')};",
            "try{",
            $inside,
            "}catch{$e=$_;$r=$null;try{$p=[Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent();",
            "$r=@('578','544'|Where-Object{$p.IsInRole([Security.Principal.SecurityIdentifier]('S-1-5-32-'+$_))}).Count}catch{};",
            "Out-X @{ok=0;may=$r;id=[string]$e.FullyQualifiedErrorId;text=[string]$e.Exception.Message}}"
        )
    };
}

/// Each row by hand with casts, and every list in `@(...)`: PowerShell 5.1 makes one machine an object and none nothing.
const LIST: &str = around!(concat!(
    "$v=@(Get-VM|Select-Object -First 5001|ForEach-Object{@{",
    "i=[string]$_.VMId;n=[string]$_.VMName;s=[int]$_.State;c=[int]$_.ProcessorCount;m=[string]$_.MemoryAssigned;",
    "u=[string][long]$_.Uptime.TotalSeconds;",
    "a=@($_.NetworkAdapters|ForEach-Object{$_.IPAddresses}|ForEach-Object{[string]$_})}});",
    "Out-X @{ok=1;vms=$v}"
));

const ACT: &str = around!(concat!(
    "$v=Get-VM -Id ([guid]'%ID%');",
    "$h=[Security.Cryptography.SHA256]::Create().ComputeHash([Text.Encoding]::UTF8.GetBytes([string]$v.VMName));",
    "if([BitConverter]::ToString($h).Replace('-','') -ne '%SUM%'){Out-X @{ok=0;id='MYXRENAMED';text=''}}",
    "elseif([int]$v.State -ne %STATE%){Out-X @{ok=0;id='MYXSTATE';text=''}}",
    "else{%DO%;Out-X @{ok=1}}"
));

/// The program as one command line for any login shell.
fn command(program: &str) -> String {
    let wide: Vec<u8> = program.encode_utf16().flat_map(u16::to_le_bytes).collect();
    format!(
        "powershell.exe -NoProfile -NonInteractive -EncodedCommand {}",
        STANDARD.encode(wide)
    )
}

/// Asks for every machine; [`parse`] reads the answer.
pub fn list() -> String {
    command(LIST)
}

fn program(act: Act, m: &Machine) -> String {
    let sum: String = m.name_sum.iter().map(|b| format!("{b:02X}")).collect();
    let line = match act {
        Act::Start => "Start-VM -VM $v",
        // Without `-Force` a machine that can't be asked is an error here, not a cut: nobody can answer its question.
        Act::Shutdown => "Stop-VM -VM $v -Confirm:$false",
        Act::TurnOff => "Stop-VM -VM $v -TurnOff -Force -Confirm:$false",
    };
    ACT.replace("%ID%", &m.id.to_string())
        .replace("%SUM%", &sum)
        .replace("%STATE%", &m.state_number.to_string())
        .replace("%DO%", line)
}

/// Does `act` with exactly this machine, if it still has the name and the state it was shown with; [`parse_act`] reads the answer.
pub fn act(act: Act, m: &Machine) -> String {
    command(&program(act, m))
}

#[derive(Deserialize)]
struct Row {
    #[serde(default)]
    i: String,
    #[serde(default)]
    n: String,
    #[serde(default)]
    s: i64,
    #[serde(default)]
    c: i64,
    #[serde(default)]
    m: String,
    #[serde(default)]
    u: String,
    #[serde(default)]
    a: Vec<String>,
}

#[derive(Deserialize)]
struct Said {
    ok: i64,
    #[serde(default)]
    id: String,
    /// How many of the groups that may manage Hyper-V the account is in; with an error only.
    may: Option<i64>,
    #[serde(default)]
    text: String,
    #[serde(default)]
    vms: Vec<Row>,
}

fn said(output: &[u8]) -> Result<Said, Trouble> {
    if output.len() > MAX_ANSWER {
        return Err(Trouble::NotUnderstood);
    }
    let text = String::from_utf8_lossy(output);
    let line = (text.lines())
        .find_map(|l| (l.trim().strip_prefix(MARK)?.strip_suffix(MARK)).map(str::trim));
    let json = line
        .and_then(|l| STANDARD.decode(l).ok())
        .ok_or(Trouble::NotUnderstood)?;
    let said: Said = serde_json::from_slice(&json).map_err(|_| Trouble::NotUnderstood)?;
    if said.ok == 1 {
        return Ok(said);
    }
    let id = said.id.to_ascii_lowercase();
    let is = |what: &str, cmdlet: &str| {
        id.split_once(',')
            .is_some_and(|(w, c)| w == what && c.rsplit('.').next() == Some(cmdlet))
    };
    Err(
        // The words before the comma are Hyper-V's own, as Windows Server 2025 says them (the trial in CI).
        if id == "myxrenamed" || is("objectnotfound", "getvm") {
            Trouble::NotTheSame
        } else if id == "myxstate" {
            Trouble::OtherState
        } else if is("invalidoperation", "stopvm") {
            // It can't ask in a session that nobody sits at.
            Trouble::CantBeAsked
        } else if id.starts_with("commandnotfoundexception") {
            Trouble::NoHyperV
        } else if id.starts_with("unspecified,") && said.may == Some(0) {
            Trouble::NotAllowed
        } else {
            Trouble::Failed(shown(&said.text, 300))
        },
    )
}

fn addresses(list: Vec<String>) -> Vec<Address> {
    let mut all: Vec<Address> = Vec::new();
    for ip in list
        .iter()
        .take(200)
        .filter_map(|t| t.parse::<IpAddr>().ok())
    {
        let ip = ip.to_canonical();
        if crate::reachable(ip) && !all.iter().any(|a| a.ip == ip) {
            all.push(Address { ip, inner: false });
        }
    }
    all.sort_by_key(|a| a.ip.is_ipv6());
    all.truncate(MAX_ADDRESSES);
    all
}

/// What [`list`] printed on the host.
pub fn parse(output: &[u8]) -> Result<Machines, Trouble> {
    let said = said(output)?;
    let mut all = Machines::default();
    for r in said.vms {
        let Some(id) = Guid::new(&r.i) else { continue };
        if all.list.iter().any(|m| m.id == id) {
            continue;
        }
        if all.list.len() == MAX_GUESTS {
            all.more = true;
            break;
        }
        let name = shown(&r.n, MAX_NAME);
        all.list.push(Machine {
            id,
            name: if name.is_empty() { id.short() } else { name },
            name_sum: Sha256::digest(r.n.as_bytes()).into(),
            state: State::of(r.s),
            state_number: r.s,
            processors: u32::try_from(r.c).unwrap_or(0),
            memory: r.m.parse().unwrap_or(0),
            uptime: r.u.parse().unwrap_or(0),
            addresses: addresses(r.a),
        });
    }
    all.list
        .sort_by_cached_key(|m| (m.name.to_lowercase(), m.id.0));
    Ok(all)
}

/// What [`act`] printed. An answer that never came is the caller's to call "unsure"; it is never sent again by itself.
pub fn parse_act(output: &[u8]) -> Result<(), Trouble> {
    said(output).map(|_| ())
}

/// `json` as the program on the host prints it.
#[cfg(any(test, feature = "test-support"))]
pub fn answer(json: &str) -> String {
    format!("{MARK} {} {MARK}\r\n", STANDARD.encode(json))
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "3f2504e0-4f89-11d3-9a0c-0305e82c3301";
    const B: &str = "3f2504e0-4f89-11d3-9a0c-0305e82c3302";

    /// As PowerShell prints it, after a greeting.
    fn answer(json: &str) -> Vec<u8> {
        format!("Welcome!\r\n{}", super::answer(json)).into_bytes()
    }

    fn vm(id: &str, name: &str) -> String {
        format!(
            r#"{{"i":"{id}","n":"{name}","s":2,"c":4,"m":"4294967296","u":"3600","a":["fe80::1","169.254.1.2","10.0.0.7"]}}"#
        )
    }

    fn decoded(command: &str) -> String {
        let (start, code) = command.rsplit_once(' ').expect("a program");
        assert_eq!(
            start,
            "powershell.exe -NoProfile -NonInteractive -EncodedCommand"
        );
        assert!(
            code.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'='))
        );
        let wide = STANDARD.decode(code).expect("Base64");
        let (wide, _) = wide.as_chunks::<2>();
        String::from_utf16(
            &wide
                .iter()
                .map(|b| u16::from_le_bytes(*b))
                .collect::<Vec<_>>(),
        )
        .expect("UTF-16")
    }

    #[test]
    fn only_a_guid_is_one_and_it_is_written_anew() {
        let up = A.to_uppercase();
        assert_eq!(Guid::new(&up).map(|g| g.to_string()).as_deref(), Some(A));
        assert_eq!(Guid::new(A).map(|g| g.short()).as_deref(), Some("3f2504e0"));
        for bad in [
            "",
            "{3f2504e0-4f89-11d3-9a0c-0305e82c3301}",
            "3f2504e0-4f89-11d3-9a0c-0305e82c33011",
            "3f2504e0-4f89-11d3-9a0c-0305e82c330",
            "3f2504e0-4f89-11d3-9a0c-0305e82c330'",
            "3f2504e0-4f89-11d3-9a0c-$(calc)aaaaa",
            "3f2504e0-4f89-11d3-9a0c-0305e82c33\n1",
            "3f2504e04f89-11d3-9a0c-0305e82c33011",
            "3f2504e0-4f89-11d3-9a0c-0305e82c33é",
        ] {
            assert_eq!(Guid::new(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn nothing_from_the_host_goes_into_a_program() {
        let evil = "x'; Remove-VM * #\\u0000$(calc)";
        let m = &parse(&answer(&format!(r#"{{"ok":1,"vms":[{}]}}"#, vm(A, evil))))
            .expect("a list")
            .list[0];
        for a in [Act::Start, Act::Shutdown, Act::TurnOff] {
            let p = decoded(&act(a, m));
            assert_eq!(p, program(a, m));
            assert!(p.contains(&format!("[guid]'{A}'")));
            assert!(p.contains("[int]$v.State -ne 2)"));
            assert!(
                !p.contains("Remove-VM") && !p.contains("calc") && !p.contains('%'),
                "{p}"
            );
            assert!(p.contains(a.cmdlet().split(' ').next().expect("a word")));
            assert_eq!(p.contains("-Force"), a == Act::TurnOff);
            assert!(p.len() < MAX_PROGRAM && act(a, m).len() < 8000);
        }
        assert_eq!(decoded(&list()), LIST);
        assert!(LIST.len() < MAX_PROGRAM && list().len() < 8000);
    }

    /// No PowerShell here to read the programs: at least every bracket and quote is closed (one wasn't, and only the trial
    /// on a real host said so).
    #[test]
    fn every_bracket_of_a_program_is_closed() {
        fn closed(p: &str) -> bool {
            let (mut open, mut quoted) = (Vec::new(), false);
            for c in p.chars() {
                match c {
                    '\'' => quoted = !quoted,
                    _ if quoted => {}
                    '(' => open.push(')'),
                    '{' => open.push('}'),
                    '[' => open.push(']'),
                    ')' | '}' | ']' if open.pop() != Some(c) => return false,
                    _ => {}
                }
            }
            open.is_empty() && !quoted
        }
        assert!(!closed("$r=@(@('578').Count}") && !closed("'a"));
        assert!(closed(LIST), "{LIST}");
        let m = &parse(&answer(&format!(r#"{{"ok":1,"vms":[{}]}}"#, vm(A, "a"))))
            .expect("a list")
            .list[0];
        for a in [Act::Start, Act::Shutdown, Act::TurnOff] {
            assert!(closed(&program(a, m)), "{}", program(a, m));
        }
    }

    #[test]
    fn none_one_and_two_machines() {
        let read = |rows: &str| parse(&answer(&format!(r#"{{"vms":[{rows}],"ok":1}}"#)));
        assert_eq!(read(""), Ok(Machines::default()));
        let one = read(&vm(A, "web")).expect("one");
        assert_eq!(one.list.len(), 1);
        let m = &one.list[0];
        assert_eq!(
            (m.name.as_str(), m.state, m.processors),
            ("web", State::Running, 4)
        );
        assert_eq!((m.memory, m.uptime), (4 << 30, 3600));
        let ips: Vec<String> = m.addresses.iter().map(|a| a.ip.to_string()).collect();
        assert_eq!(ips, ["10.0.0.7"]);
        assert!(!one.is_double(m));
        let two = read(&format!("{},{}", vm(B, "Web"), vm(A, "web"))).expect("two");
        assert_eq!(two.list.len(), 2);
        assert!(two.is_double(&two.list[0]) && two.is_double(&two.list[1]));
        // The same machine twice, and one without a GUID.
        let odd = read(&format!("{},{},{}", vm(A, "a"), vm(A, "b"), vm("x", "c"))).expect("one");
        assert_eq!(odd.list.len(), 1);
    }

    #[test]
    fn names_are_shown_clean_and_known_whole() {
        let read = |n: &str| {
            parse(&answer(&format!(r#"{{"ok":1,"vms":[{}]}}"#, vm(A, n))))
                .expect("a list")
                .list
                .remove(0)
        };
        assert_eq!(read("Bücher 中").name, "Bücher 中");
        let (a, b) = (read("web\\u202e"), read("web"));
        assert_eq!(a.name, b.name);
        assert_ne!(
            program(Act::Start, &a),
            program(Act::Start, &b),
            "another name on the host"
        );
        assert_eq!(read("\\u200b").name, "3f2504e0");
    }

    #[test]
    fn why_there_is_no_answer_is_told_apart() {
        // The ids as a Windows Server 2025 said them.
        let with = |id: &str, may: u8| {
            parse_act(&answer(&format!(
                r#"{{"ok":0,"may":{may},"id":"{id}","text":"why\u001b[31m"}}"#
            )))
        };
        let no = |id: &str| with(id, 1);
        let words = Err(Trouble::Failed("why[31m".into()));
        let get = "Microsoft.HyperV.PowerShell.Commands.GetVM";
        let stop = "Microsoft.HyperV.PowerShell.Commands.StopVM";
        assert_eq!(no("CommandNotFoundException"), Err(Trouble::NoHyperV));
        assert_eq!(
            with(&format!("Unspecified,{get}"), 0),
            Err(Trouble::NotAllowed)
        );
        assert_eq!(no(&format!("Unspecified,{get}")), words);
        assert_eq!(
            parse(&answer(r#"{"ok":0,"id":"Unspecified,x","text":""}"#)),
            Err(Trouble::Failed(String::new()))
        );
        assert_eq!(no("MYXRENAMED"), Err(Trouble::NotTheSame));
        assert_eq!(no("MYXSTATE"), Err(Trouble::OtherState));
        // The groups couldn't be read.
        let unknown = format!(r#"{{"ok":0,"may":null,"id":"Unspecified,{get}","text":"why"}}"#);
        assert_eq!(
            parse_act(&answer(&unknown)),
            Err(Trouble::Failed("why".into()))
        );
        assert_eq!(
            no(&format!("ObjectNotFound,{get}")),
            Err(Trouble::NotTheSame)
        );
        assert_eq!(
            no(&format!("InvalidOperation,{stop}")),
            Err(Trouble::CantBeAsked)
        );
        assert_eq!(no(&format!("InvalidOperation,{get}")), words);
        assert_eq!(no("InvalidState,x"), words);
        assert_eq!(parse_act(&answer(r#"{"ok":1}"#)), Ok(()));
        for nothing in [
            &b""[..],
            b"bash: powershell.exe: command not found",
            b"MYXHYPERV1 ??? MYXHYPERV1",
            b"MYXHYPERV1 e30= MYXHYPERV1",
            b"#< CLIXML",
        ] {
            assert_eq!(parse(nothing), Err(Trouble::NotUnderstood));
        }
        assert_eq!(
            parse(&vec![b' '; MAX_ANSWER + 1]),
            Err(Trouble::NotUnderstood)
        );
    }

    #[test]
    fn states() {
        for (n, s) in [
            (2, State::Running),
            (3, State::Off),
            (6, State::Saved),
            (9, State::Paused),
            (10, State::Changing),
            (32781, State::Critical { running: true }),
            (0, State::Other(0)),
        ] {
            assert_eq!(State::of(n), s);
        }
    }
}
