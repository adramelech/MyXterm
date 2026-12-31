//! The words for a connection attempt's record (SSH-002, `myxterm_ssh::timeline`): the sentence on the failure card and
//! the reconnect bar, the rows of "Connection details", and the text its Copy puts on the clipboard. No views here.
//!
//! Every word comes from the record's types. An error's own text never gets in here, so a password or a prompt can't.

use myxterm_l10n::tr;
use myxterm_ssh::knock::NotKnocked;
use myxterm_ssh::timeline::{
    Algorithms, Attempt, HopRecord, Outcome, Reason, Role, StepKind, StepRecord,
};
use std::time::{Duration, SystemTime};

/// Attempts a tab keeps, the current one included.
pub const KEPT: usize = 5;

pub fn step_name(k: StepKind) -> &'static str {
    match k {
        StepKind::Dns => tr!(ctx = "connection step", "name lookup"),
        StepKind::Knock => tr!(ctx = "connection step", "port knocking"),
        StepKind::Tcp => tr!(ctx = "connection step", "TCP connection"),
        StepKind::Proxy => tr!(ctx = "connection step", "proxy"),
        StepKind::JumpChannel => {
            tr!(ctx = "connection step", "connection from the previous host")
        }
        StepKind::KeyExchange => tr!(ctx = "connection step", "key exchange"),
        StepKind::HostKey => tr!(ctx = "connection step", "host key check"),
        StepKind::SignIn => tr!(ctx = "connection step", "sign-in"),
        StepKind::Channel => tr!(ctx = "connection step", "channel"),
        StepKind::Pty => tr!(ctx = "connection step", "terminal request"),
        StepKind::Shell => tr!(ctx = "connection step", "shell"),
        StepKind::Sftp => "SFTP", // l10n: not-ui protocol name
    }
}

pub fn not_knocked(why: NotKnocked) -> &'static str {
    match why {
        NotKnocked::Proxy => tr!("Not knocked: the connection goes through a proxy."),
        NotKnocked::Jump => tr!("Not knocked: the connection goes through another host."),
        NotKnocked::AlreadyOpen => {
            tr!(
                "Not knocked again: another connection to this host is open, and the port still was."
            )
        }
    }
}

fn algorithms(a: Algorithms) -> &'static str {
    match a {
        Algorithms::KeyExchange => step_name(StepKind::KeyExchange),
        Algorithms::HostKey => tr!(ctx = "kind of algorithm", "host key"),
        Algorithms::Cipher => tr!(ctx = "kind of algorithm", "cipher"),
        Algorithms::Mac => "MAC", // l10n: not-ui term of the protocol
        Algorithms::Compression => tr!(ctx = "kind of algorithm", "compression"),
    }
}

/// What went wrong at `step`, in a few words that follow a host's name and a colon.
pub fn problem(step: StepKind, reason: &Reason) -> String {
    let step = step_name(step);
    match reason {
        Reason::NameLookup => tr!("name not found").into(),
        Reason::Refused => tr!("connection refused").into(),
        Reason::Unreachable => tr!("no route to the host").into(),
        Reason::TimedOut => tr!("no answer in time ({step})", step = step),
        Reason::Network => tr!("network error ({step})", step = step),
        Reason::ServerClosed => tr!("closed the connection ({step})", step = step),
        Reason::ProxySignIn => tr!("the proxy refused the sign-in").into(),
        Reason::ProxyRefused => tr!("the proxy opened no connection").into(),
        Reason::JumpConnect => tr!("the previous host couldn't reach it").into(),
        Reason::JumpForbidden => {
            tr!("the previous host doesn't let connections go on through it").into()
        }
        Reason::NoCommon(n) => tr!("no algorithm in common ({kind})", kind = algorithms(n.what)),
        Reason::Protocol => tr!("unexpected answer ({step})", step = step),
        Reason::HostKeyChanged => tr!(safety, "the host key has changed").into(),
        Reason::HostKeyRevoked => tr!(safety, "the host key is revoked").into(),
        Reason::HostKeyUnverifiable => tr!(safety, "the host key can't be verified").into(),
        Reason::HostKeyNotAccepted => tr!(safety, "the host key wasn't accepted").into(),
        Reason::SignInRefused => tr!("sign-in refused").into(),
        Reason::WrongPassphrase => tr!("wrong passphrase for the key").into(),
        Reason::RequestRefused => tr!("refused ({step})", step = step),
        Reason::Cancelled => tr!("cancelled ({step})", step = step),
        Reason::NeedsPerson => tr!("needed an answer from you ({step})", step = step),
        Reason::Local => tr!("a problem on this computer ({step})", step = step),
    }
}

/// The hop's place on the way: "Jump host 2 of 3", "Target", "Proxy (socks5)".
fn place(role: Role) -> String {
    match role {
        Role::Proxy(kind) => tr!("Proxy ({kind})", kind = kind),
        Role::Jump { n, of } => tr!("Jump host {n} of {total}", n = n, total = of),
        Role::Target => tr!(ctx = "the host a connection goes to", "Target").into(),
    }
}

/// "Jump host 2 of 3, edge.example: sign-in refused". `None`: the attempt didn't fail, or before its first step.
pub fn headline(a: &Attempt) -> Option<String> {
    let f = a.failure()?;
    let what = problem(f.step, f.reason);
    let host = &f.hop.host;
    // Alone on its way, the host needs no place.
    Some(if a.hops.len() == 1 {
        format!("{host}: {what}")
    } else {
        format!("{}, {host}: {what}", place(f.hop.role))
    })
}

/// One row of the list.
#[derive(Debug, Clone, PartialEq)]
pub enum Line {
    /// An attempt's own row; its steps follow while it is open.
    Attempt {
        index: usize,
        time: String,
        text: String,
        open: bool,
        failed: bool,
    },
    Hop(String),
    Step {
        name: &'static str,
        /// Its share of the attempt's longest step, 0 to 1.
        share: f32,
        time: String,
        state: String,
        failed: bool,
    },
    Note(String),
}

impl Line {
    /// The whole row as one sentence, for a screen reader.
    pub fn spoken(&self) -> String {
        match self {
            Line::Attempt { time, text, .. } => format!("{time}, {text}"),
            Line::Hop(t) | Line::Note(t) => t.clone(),
            Line::Step {
                name, time, state, ..
            } => format!("{name}, {time}, {state}"),
        }
    }
}

/// `12 ms`, `4.21 s`.
fn took(d: Duration) -> String {
    if d < Duration::from_secs(1) {
        format!("{} ms", d.as_millis()) // l10n: not-ui unit
    } else {
        format!("{:.2} s", d.as_secs_f64()) // l10n: not-ui unit
    }
}

/// Local wall-clock time.
fn clock(t: SystemTime) -> String {
    jiff::Timestamp::try_from(t)
        .map(|t| {
            t.to_zoned_datetime(jiff::tz::TimeZone::system())
                .strftime("%H:%M:%S")
                .to_string()
        })
        .unwrap_or_default()
}

fn attempt_text(a: &Attempt) -> (String, bool) {
    if let Some(h) = headline(a) {
        (h, true)
    } else if a.before.is_some() {
        (
            tr!("stopped before the first step: a problem on this computer").into(),
            true,
        )
    } else if a.is_running() {
        (tr!("connecting").into(), false)
    } else {
        (
            tr!(ctx = "state of a connection", "connected").into(),
            false,
        )
    }
}

fn hop_text(h: &HopRecord) -> String {
    let user = if h.user.is_empty() {
        String::new()
    } else {
        format!("{}@", h.user)
    };
    let text = format!("{} \u{b7} {user}{}:{}", place(h.role), h.host, h.port);
    if h.steps.is_empty() {
        tr!("{host}, not reached", host = text)
    } else {
        text
    }
}

fn step_line(s: &StepRecord, longest: Duration) -> Line {
    let (mut state, failed) = match &s.outcome {
        Outcome::Running => (tr!(ctx = "state of a step", "running").to_string(), false),
        Outcome::Ok => (tr!(ctx = "state of a step", "done").to_string(), false),
        Outcome::Failed(r) => (problem(s.kind, r), true),
    };
    if s.waited >= Duration::from_millis(1) {
        state = tr!(
            "{state}; waited {time} for an answer here",
            state = state,
            time = took(s.waited)
        );
    }
    Line::Step {
        name: step_name(s.kind),
        share: if longest.is_zero() {
            0.0
        } else {
            (s.duration.as_secs_f32() / longest.as_secs_f32()).clamp(0.0, 1.0)
        },
        time: took(s.duration),
        state,
        failed,
    }
}

/// The rows for `attempts` (newest first). `open`: whether an attempt's steps are shown.
pub fn lines(attempts: &[Attempt], open: impl Fn(usize) -> bool) -> Vec<Line> {
    let mut out = Vec::new();
    for (index, a) in attempts.iter().enumerate() {
        let (text, failed) = attempt_text(a);
        out.push(Line::Attempt {
            index,
            time: clock(a.at),
            text,
            open: open(index),
            failed,
        });
        if !open(index) {
            continue;
        }
        if let Some(t) = a.shares {
            out.push(Line::Note(tr!(
                "This tab shares a connection made at {time}: the steps up to the sign-in are from then.",
                time = clock(t)
            )));
        }
        let steps = a.hops.iter().flat_map(|h| &h.steps);
        let longest = steps.map(|s| s.duration).max().unwrap_or_default();
        for h in &a.hops {
            out.push(Line::Hop(hop_text(h)));
            if let Some(why) = h.not_knocked {
                out.push(Line::Note(not_knocked(why).into()));
            }
            for s in &h.steps {
                out.push(step_line(s, longest));
                if h.terrapin && s.kind == StepKind::KeyExchange {
                    out.push(Line::Note(
                        tr!(
                            safety,
                            "Somebody on the way could remove messages at the start of this connection unseen (the Terrapin attack). What you type and read stays secret. An update of the server's SSH software closes it."
                        )
                        .into(),
                    ));
                }
                if let Outcome::Failed(Reason::NoCommon(n)) = &s.outcome {
                    let list = |v: &[String]| match v {
                        [] => "\u{2014}".to_string(),
                        v => v.join(", "),
                    };
                    out.push(Line::Note(tr!(
                        "MyXterm offered: {names}",
                        names = list(&n.ours)
                    )));
                    out.push(Line::Note(tr!(
                        "The server offered: {names}",
                        names = list(&n.theirs)
                    )));
                }
            }
        }
    }
    out
}

/// What Copy puts on the clipboard: MyXterm, OS, engine, and every attempt kept, in English for whoever reads the
/// ticket. Host and user names only with `names`.
pub fn ticket(attempts: &[Attempt], names: bool) -> String {
    let mut out = crate::about::version_info();
    // l10n: not-ui clipboard text for tickets, English in every language
    out.push_str("\nSSH engine: built in\n");
    if !names {
        // l10n: not-ui clipboard text for tickets, English in every language
        out.push_str("Host and user names are left out.\n");
    }
    for a in attempts {
        out.push('\n');
        out.push_str(&a.report(names));
    }
    out
}

/// [`ticket`] for a tab that uses the system's ssh. `ended`: how that program ended.
pub fn system_ticket(ended: Option<&str>) -> String {
    let mut out = crate::about::version_info();
    // l10n: not-ui clipboard text for tickets, English in every language
    out.push_str(
        "\nSSH engine: the system's ssh program. Its steps and times are not known to MyXterm.\n",
    );
    if let Some(e) = ended {
        out.push_str(&format!("It ended: {e}\n")); // l10n: not-ui clipboard text for tickets
    }
    out
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use myxterm_ssh::timeline::NoCommon;

    pub(crate) fn step(kind: StepKind, ms: u64, outcome: Outcome) -> StepRecord {
        StepRecord {
            kind,
            start: Duration::ZERO,
            duration: Duration::from_millis(ms),
            waited: Duration::ZERO,
            outcome,
        }
    }

    pub(crate) fn hop(role: Role, host: &str, steps: Vec<StepRecord>) -> HopRecord {
        HopRecord {
            role,
            host: host.into(),
            port: 22,
            user: "ops".into(),
            steps,
            terrapin: false,
            not_knocked: None,
        }
    }

    /// Jump host 1 is fine, jump host 2 refuses the sign-in, the target isn't reached.
    pub(crate) fn refused() -> Attempt {
        Attempt {
            at: SystemTime::UNIX_EPOCH,
            hops: vec![
                hop(
                    Role::Jump { n: 1, of: 2 },
                    "gate.example",
                    vec![
                        step(StepKind::Tcp, 20, Outcome::Ok),
                        step(StepKind::KeyExchange, 200, Outcome::Ok),
                    ],
                ),
                hop(
                    Role::Jump { n: 2, of: 2 },
                    "edge.example",
                    vec![
                        step(StepKind::JumpChannel, 30, Outcome::Ok),
                        StepRecord {
                            waited: Duration::from_millis(4210),
                            ..step(
                                StepKind::SignIn,
                                100,
                                Outcome::Failed(Reason::SignInRefused),
                            )
                        },
                    ],
                ),
                hop(Role::Target, "db.example", Vec::new()),
            ],
            shares: None,
            before: None,
        }
    }

    #[test]
    fn the_sentence_names_the_hop_and_the_step() {
        let a = refused();
        assert_eq!(
            headline(&a).as_deref(),
            Some("Jump host 2 of 2, edge.example: sign-in refused")
        );
        let mut one = a.clone();
        one.hops = vec![hop(
            Role::Target,
            "db.example",
            vec![step(
                StepKind::KeyExchange,
                9,
                Outcome::Failed(Reason::TimedOut),
            )],
        )];
        assert_eq!(
            headline(&one).as_deref(),
            Some("db.example: no answer in time (key exchange)")
        );
        one.hops[0].steps[0].outcome = Outcome::Ok;
        assert_eq!(headline(&one), None);
    }

    #[test]
    fn the_rows_say_everything_the_bars_show() {
        let mut a = refused();
        a.hops[1].steps[1].outcome = Outcome::Failed(Reason::NoCommon(Box::new(NoCommon {
            what: Algorithms::KeyExchange,
            ours: vec!["curve25519-sha256".into()],
            theirs: vec!["diffie-hellman-group1-sha1".into()],
        })));
        let rows = lines(&[a.clone(), refused()], |i| i == 0);
        let said: Vec<String> = rows.iter().map(Line::spoken).collect();
        assert_eq!(
            said[1..].to_vec(),
            [
                "Jump host 1 of 2 \u{b7} ops@gate.example:22".to_string(),
                "TCP connection, 20 ms, done".into(),
                "key exchange, 200 ms, done".into(),
                "Jump host 2 of 2 \u{b7} ops@edge.example:22".into(),
                "connection from the previous host, 30 ms, done".into(),
                "sign-in, 100 ms, no algorithm in common (key exchange); waited 4.21 s for an answer here"
                    .into(),
                "MyXterm offered: curve25519-sha256".into(),
                "The server offered: diffie-hellman-group1-sha1".into(),
                "Target \u{b7} ops@db.example:22, not reached".into(),
                said.last().unwrap().clone(),
            ]
        );
        assert!(
            said.last()
                .unwrap()
                .ends_with("edge.example: sign-in refused")
        );
        assert!(!said.iter().any(|l| l.contains("Terrapin")));
        // Said once, below the key exchange of the host it is about.
        a.hops[0].terrapin = true;
        let rows = lines(&[a.clone()], |_| true);
        let at: Vec<_> = (rows.iter().enumerate())
            .filter(|(_, l)| l.spoken().contains("Terrapin"))
            .map(|(i, l)| (i, matches!(l, Line::Note(_))))
            .collect();
        assert_eq!(at, [(4, true)]);
        assert!(rows[3].spoken().starts_with("key exchange"));
        assert_eq!(a.report(false).matches("Terrapin").count(), 1);
        let shares: Vec<f32> = (rows.iter())
            .filter_map(|l| match l {
                Line::Step { share, .. } => Some(*share),
                _ => None,
            })
            .collect();
        for (got, want) in shares.iter().zip([0.1, 1.0, 0.15, 0.5]) {
            assert!((got - want).abs() < 0.001, "{shares:?}");
        }
        assert_eq!(shares.len(), 4);
    }

    #[test]
    fn the_copied_text_has_names_only_when_chosen() {
        let a = [refused(), refused()];
        let plain = ticket(&a, false);
        assert!(
            !plain.contains("example") && !plain.contains("ops@"),
            "{plain}"
        );
        assert!(plain.contains(crate::about::version()) && plain.contains("SSH engine: built in"));
        assert_eq!(
            plain.matches("failed at hop 2, port 22, sign-in").count(),
            2
        );
        assert!(ticket(&a, true).contains("ops@edge.example:22"));
        let system = system_ticket(Some("exit code 255"));
        assert!(system.contains("not known to MyXterm") && system.contains("exit code 255"));
    }
}
