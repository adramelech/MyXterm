//! A made-up host answers the monitor's questions; the clock is the test's.

use super::*;
use gpui::{AppContext, Entity, TestAppContext};
use myxterm_files::{BoxFuture, CommandOutput, OpenError, SftpIo};
use std::sync::Mutex;
use std::sync::atomic::AtomicU64;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, duplex, split};

const SAMPLE: &str = "cpu  {user} 0 100 {idle} 0 0 0 0 0 0\n0.10 0.20 0.30 1/442 63366\n{up}.00 1.00\n\
    MYXMON1 mem\nMemTotal: 2000000 kB\nMemAvailable: 1500000 kB\nSwapTotal: 0 kB\nSwapFree: 0 kB\n\
    MYXMON1 net\n eth0: 1000 1 0 0 0 0 0 0 2000 1 0 0 0 0 0 0\nMYXMON1 route\n\
    eth0\t00000000\t010200C0\t0003\t0\t0\t100\t00000000\t0\t0\t0\n";

/// How the host behaves; the tests change it while it runs.
pub(crate) struct Host {
    exec: BackgroundExecutor,
    pub greeting: Mutex<&'static str>,
    pub software: Mutex<&'static str>,
    pub refuses: AtomicBool,
    /// Questions that get no answer, by letter.
    pub silent: Mutex<String>,
    pub mounts: Mutex<String>,
    pub ready: AtomicBool,
    /// Closes the channel at this question, once.
    pub hangs_up_at: Mutex<Option<char>>,
    /// How busy its CPUs are from now on, in percent.
    pub busy: AtomicU64,
    /// Every question asked, and `(` and `)` for a channel opened and closed.
    pub log: Arc<Mutex<String>>,
    /// Its own answers by letter, instead of the usual ones (pictures).
    pub says: Mutex<Option<Says>>,
}

pub(crate) type Says = Box<dyn FnMut(&str) -> Option<String> + Send>;

impl Host {
    pub(crate) fn new(cx: &TestAppContext) -> Arc<Host> {
        Host::on(cx.background_executor.clone())
    }

    pub(crate) fn on(exec: BackgroundExecutor) -> Arc<Host> {
        Arc::new(Host {
            exec,
            greeting: Mutex::new("MYXMON1 Linux 4096\n"),
            software: Mutex::new("SSH-2.0-OpenSSH_9.9"),
            refuses: AtomicBool::new(false),
            silent: Mutex::default(),
            mounts: Mutex::new("/ ext4\n".into()),
            ready: AtomicBool::new(true),
            hangs_up_at: Mutex::default(),
            busy: AtomicU64::new(0),
            log: Arc::default(),
            says: Mutex::default(),
        })
    }

    pub(crate) fn asked(&self) -> String {
        std::mem::take(&mut self.log.lock().expect("log"))
    }
}

/// The `Channels` of a [`Host`].
pub(crate) struct Link(pub Arc<Host>);

impl Channels for Link {
    fn is_ready(&self) -> bool {
        self.0.ready.load(Ordering::Acquire)
    }
    fn ready(&self) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }
    fn open_sftp(&self) -> BoxFuture<'_, Result<Box<dyn SftpIo>, OpenError>> {
        Box::pin(async { Err(OpenError::Failed("no".into())) })
    }
    fn exec(
        &self,
        _: Vec<String>,
        _: Vec<u8>,
        _: usize,
    ) -> BoxFuture<'_, Result<CommandOutput, String>> {
        Box::pin(async { Err("no".into()) })
    }
    fn server_software(&self) -> Option<String> {
        Some((*self.0.software.lock().expect("software")).to_owned())
    }
    fn closed(&self) -> BoxFuture<'static, String> {
        Box::pin(std::future::pending())
    }
    fn open_exec(&self, command: String) -> BoxFuture<'_, Result<Box<dyn SftpIo>, String>> {
        assert_eq!(command, COMMAND, "nothing else is ever sent");
        let host = self.0.clone();
        Box::pin(async move {
            if host.refuses.load(Ordering::Acquire) {
                return Err("administratively\nprohibited".to_string());
            }
            let (ours, theirs) = duplex(1 << 16);
            let note = |host: &Host, s: &str| host.log.lock().expect("log").push_str(s);
            note(&host, "(");
            let h = host.clone();
            host.exec
                .spawn(async move {
                    let (r, mut w) = split(theirs);
                    let hello = *h.greeting.lock().expect("greeting");
                    let _ = w.write_all(hello.as_bytes()).await;
                    let mut lines = BufReader::new(r).lines();
                    let mut n = 0u64;
                    let (mut user, mut idle) = (100, 100);
                    while let Ok(Some(l)) = lines.next_line().await {
                        let (q, nonce) = l.split_once(' ').expect("question");
                        note(&h, q);
                        if h.silent.lock().expect("silent").contains(q) {
                            continue;
                        }
                        let hang_up = (h.hangs_up_at.lock().expect("hang up"))
                            .take_if(|c| q.starts_with(*c))
                            .is_some();
                        if hang_up {
                            break;
                        }
                        n += 1;
                        if q == "s" {
                            let busy = h.busy.load(Ordering::Acquire);
                            (user, idle) = (user + busy, idle + 100 - busy);
                        }
                        let own = (h.says.lock().expect("says").as_mut()).and_then(|f| f(q));
                        let text = match q {
                            _ if own.is_some() => own.unwrap_or_default(),
                            "s" => SAMPLE
                                .replace("{user}", &user.to_string())
                                .replace("{idle}", &idle.to_string())
                                .replace("{up}", &(1000 + n).to_string()),
                            "c" => "2\n\n\n".into(),
                            "m" => h.mounts.lock().expect("mounts").clone(),
                            "d" | "l" => {
                                "Filesystem 1024-blocks Used Available Capacity Mounted on\n\
                                 /dev/vda1 1000 800 200 80% /\n"
                                    .into()
                            }
                            _ => "cpu  100 0 100 100 0 0 0 0 0 0\n".to_string(),
                        };
                        let end = format!("{text}\nMYXMON1 END {nonce}\n");
                        if w.write_all(end.as_bytes()).await.is_err() {
                            break;
                        }
                    }
                    note(&h, ")");
                })
                .detach();
            Ok(Box::new(ours) as Box<dyn SftpIo>)
        })
    }
}

fn started(cx: &mut TestAppContext) -> (Entity<Monitor>, Arc<Host>) {
    let host = Host::new(cx);
    let m = cx.new(|_| Monitor::new(Arc::new(Link(host.clone())), Arc::default()));
    cx.run_until_parked();
    assert_eq!(host.asked(), "", "nothing is sent before Start");
    m.update(cx, |m, cx| m.start(cx));
    cx.run_until_parked();
    (m, host)
}

fn phase(m: &Entity<Monitor>, cx: &mut TestAppContext) -> Phase {
    m.read_with(cx, |m, _| m.phase.clone())
}

/// `n` seconds in which the figures are drawn after each answer.
fn watched(m: &Entity<Monitor>, n: u64, cx: &mut TestAppContext) {
    for _ in 0..n {
        m.read_with(cx, |m, _| m.look.seen());
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
    }
}

fn pass(secs: u64, cx: &mut TestAppContext) {
    cx.executor().advance_clock(Duration::from_secs(secs));
    cx.run_until_parked();
}

#[gpui::test]
fn asks_while_somebody_looks_and_not_otherwise(cx: &mut TestAppContext) {
    let (m, host) = started(cx);
    assert_eq!(host.asked(), "(csmd");
    assert_eq!(phase(&m, cx), Phase::Running);
    watched(&m, 6, cx);
    assert_eq!(host.asked(), "sss", "every two seconds");
    m.read_with(cx, |m, _| {
        let s = m.shot.as_ref().expect("figures");
        assert!(s.figures.cpu.is_some_and(|c| c < 0.1), "{:?}", s.figures);
        assert_eq!(s.limits.cpus, Some(2));
        let d = s.disks.as_ref().expect("disks");
        assert!(d.list[0].percent == 80 && !d.local_only);
    });

    // Nobody draws it any more: one more answer may be on its way, then silence; after a minute the channel goes.
    pass(2, cx);
    pass(2, cx);
    host.asked();
    assert_eq!(phase(&m, cx), Phase::Away);
    pass(50, cx);
    assert_eq!(host.asked(), "", "still open, no question");
    pass(15, cx);
    assert_eq!(host.asked(), ")");
    pass(3600, cx);
    assert_eq!(host.asked(), "");

    // Drawn again: a new channel by itself, and the line has a gap.
    m.read_with(cx, |m, _| m.look.seen());
    cx.run_until_parked();
    assert_eq!(host.asked(), "(csmd");
    assert_eq!(phase(&m, cx), Phase::Running);
    watched(&m, 4, cx);
    m.read_with(cx, |m, _| {
        let s = m.shot.as_ref().expect("figures");
        assert!(
            s.points.iter().any(Option::is_none) && s.points.last().expect("a point").is_some()
        );
    });
    host.asked();

    // Its end closes the channel.
    cx.update(|_| drop(m));
    cx.run_until_parked();
    assert_eq!(host.asked(), ")");
}

#[gpui::test]
fn back_within_the_minute_it_goes_on(cx: &mut TestAppContext) {
    let (m, host) = started(cx);
    pass(2, cx);
    pass(20, cx);
    host.asked();
    m.read_with(cx, |m, _| m.look.seen());
    cx.run_until_parked();
    assert_eq!(host.asked(), "s", "on the same channel");
    // The server closed the quiet channel meanwhile: not a failure.
    pass(2, cx);
    pass(20, cx);
    host.asked();
    *host.hangs_up_at.lock().expect("hang up") = Some('c');
    m.read_with(cx, |m, _| m.look.seen());
    cx.run_until_parked();
    assert_eq!(host.asked(), "c)(csmd");
    watched(&m, 14, cx);
    assert_eq!(phase(&m, cx), Phase::Running);
    // Off the screen: not one question more.
    host.asked();
    m.read_with(cx, |m, _| {
        m.look.seen();
        m.look.unseen();
    });
    pass(30, cx);
    assert_eq!((host.asked(), phase(&m, cx)), (String::new(), Phase::Away));
}

#[gpui::test]
fn processes_are_asked_for_only_while_they_are_open(cx: &mut TestAppContext) {
    let (m, host) = started(cx);
    host.asked();
    m.read_with(cx, |m, _| m.look.want_processes(true));
    watched(&m, 12, cx);
    let asked = host.asked();
    let n = asked.matches('p').count();
    assert!((2..=3).contains(&n), "{asked}");
    m.read_with(cx, |m, _| m.look.want_processes(false));
    watched(&m, 10, cx);
    assert!(!host.asked().contains('p'));
    m.read_with(cx, |m, _| {
        assert!(m.shot.as_ref().expect("shot").processes.is_none())
    });
}

#[gpui::test]
fn graphics_cards_are_asked_for_only_where_there_are_some(cx: &mut TestAppContext) {
    let shot = |m: &Entity<Monitor>, cx: &mut TestAppContext| {
        m.read_with(cx, |m, _| m.shot.clone().expect("shot"))
    };
    let (m, host) = started(cx);
    watched(&m, 40, cx);
    assert!(!host.asked().contains('g'));
    assert!(shot(&m, cx).cards.is_empty() && !shot(&m, cx).no_cards);

    let host = Host::new(cx);
    let table = "0, RTX 3090, 97, 10240, 24576, 71\n";
    *host.says.lock().expect("says") = Some(Box::new(move |q| match q {
        "c" => Some("2\n\n\ncards\n".into()),
        "g" => Some(table.into()),
        _ => None,
    }));
    let m = cx.new(|_| Monitor::new(Arc::new(Link(host.clone())), Arc::default()));
    m.update(cx, |m, cx| m.start(cx));
    watched(&m, 29, cx);
    let asked = host.asked();
    assert_eq!(asked.matches('g').count(), 3, "{asked}");
    assert_eq!(shot(&m, cx).cards[0].celsius, Some(71));

    // The driver holds the command: asked once, the rest goes on, and Retry on this connection starts no second one.
    *host.silent.lock().expect("silent") = "g".into();
    watched(&m, 60, cx);
    let asked = host.asked();
    assert_eq!(asked.matches('g').count(), 1, "{asked}");
    assert!(asked.ends_with('s') && phase(&m, cx) == Phase::Running);
    assert!(shot(&m, cx).cards.is_empty() && shot(&m, cx).no_cards);
    m.update(cx, |m, cx| m.start(cx));
    watched(&m, 20, cx);
    assert!(!host.asked().contains('g'));
}

/// The board of hosts asks less often, but its first figures are whole soon.
#[gpui::test]
fn a_slower_pace_has_its_second_answer_soon(cx: &mut TestAppContext) {
    let host = Host::new(cx);
    let m = cx.new(|_| Monitor::new(Arc::new(Link(host.clone())), Arc::default()));
    m.update(cx, |m, cx| {
        m.look.every(Duration::from_secs(10));
        m.start(cx)
    });
    watched(&m, 3, cx);
    assert_eq!(host.asked(), "(csmds");
    m.read_with(cx, |m, _| {
        assert!(m.answer().expect("an answer").cpu.is_some())
    });
    watched(&m, 24, cx);
    assert_eq!(host.asked(), "ss");
    // Slower still from the next question on.
    m.update(cx, |m, _| m.look.every(Duration::from_secs(60)));
    watched(&m, 12, cx);
    host.asked();
    watched(&m, 180, cx);
    let asked = host.asked().matches('s').count();
    assert!((2..=3).contains(&asked), "{asked}");
}

/// `nvidia-smi` wakes the cards: at the pace of many hosts it runs once a minute.
#[gpui::test]
fn a_slower_pace_asks_the_cards_once_a_minute(cx: &mut TestAppContext) {
    let host = Host::new(cx);
    *host.says.lock().expect("says") = Some(Box::new(|q| match q {
        "c" => Some("2\n\n\ncards\n".into()),
        "g" => Some("0, RTX 3090, 97, 10240, 24576, 71\n".into()),
        _ => None,
    }));
    let m = cx.new(|_| Monitor::new(Arc::new(Link(host.clone())), Arc::default()));
    m.update(cx, |m, cx| {
        m.look.every(Duration::from_secs(10));
        m.start(cx)
    });
    watched(&m, 300, cx);
    let asked = host.asked().matches('g').count();
    assert!((1..=6).contains(&asked), "{asked}");
}

/// Fable's review M4: `df` may hang for ever, and what hangs stays on the host.
#[gpui::test]
fn a_hanging_df_is_never_asked_twice(cx: &mut TestAppContext) {
    let host = Host::new(cx);
    *host.silent.lock().expect("silent") = "d".into();
    let m = cx.new(|_| Monitor::new(Arc::new(Link(host.clone())), Arc::default()));
    m.update(cx, |m, cx| m.start(cx));
    watched(&m, 11, cx);
    assert_eq!(phase(&m, cx), Phase::Running, "on a new channel");
    watched(&m, 120, cx);
    let asked = host.asked();
    assert_eq!(asked.matches('d').count(), 1, "{asked}");
    m.read_with(cx, |m, _| {
        assert!(m.df_hangs() && m.shot.as_ref().expect("shot").no_disks)
    });
    // Not after Retry either.
    m.update(cx, |m, cx| m.start(cx));
    watched(&m, 60, cx);
    assert!(!host.asked().contains('d'));

    // A network share: only the host's own disks.
    let host = Host::new(cx);
    *host.mounts.lock().expect("mounts") = "/ ext4\n/mnt/x nfs4\n".into();
    let m = cx.new(|_| Monitor::new(Arc::new(Link(host.clone())), Arc::default()));
    m.update(cx, |m, cx| m.start(cx));
    cx.run_until_parked();
    assert_eq!(host.asked(), "(csml");
    m.read_with(cx, |m, _| {
        assert!(
            m.shot
                .as_ref()
                .expect("shot")
                .disks
                .as_ref()
                .expect("disks")
                .local_only
        )
    });
}

#[gpui::test]
fn one_missed_answer_is_a_pause_and_two_are_a_failure(cx: &mut TestAppContext) {
    let (m, host) = started(cx);
    host.asked();
    *host.silent.lock().expect("silent") = "s".into();
    watched(&m, 13, cx);
    let asked = host.asked();
    let n = |c: char| asked.matches(c).count();
    assert_eq!(
        (n('('), n('s')),
        (1, 2),
        "once more on a new channel: {asked}"
    );
    watched(&m, 10, cx);
    assert_eq!(phase(&m, cx), Phase::Stopped(Stopped::Silent));
    host.asked();
    watched(&m, 300, cx);
    assert_eq!(host.asked(), "", "it doesn't go on by itself");
    host.silent.lock().expect("silent").clear();
    m.update(cx, |m, cx| m.start(cx));
    cx.run_until_parked();
    assert_eq!(phase(&m, cx), Phase::Running);
}

#[gpui::test]
fn what_is_no_linux_shell_is_left_alone(cx: &mut TestAppContext) {
    for (says, why) in [
        ("% Invalid input\n", None),
        (
            "MYXMON1 FreeBSD 4096\n",
            Some(Stopped::NotLinux("FreeBSD".into())),
        ),
        // A menu that waits: no line break, no end.
        ("Select: ", Some(Stopped::NotAShell("Select:".into()))),
    ] {
        let host = Host::new(cx);
        *host.greeting.lock().expect("greeting") = says;
        let m = cx.new(|_| Monitor::new(Arc::new(Link(host.clone())), Arc::default()));
        m.update(cx, |m, cx| m.start(cx));
        watched(&m, 30, cx);
        let Phase::Stopped(s) = phase(&m, cx) else {
            panic!("{says}: {:?}", phase(&m, cx))
        };
        assert!(s.for_good() && why.is_none_or(|w| w == s), "{s:?}");
        assert_eq!(host.asked(), "()", "no question, no second try");
    }
    let host = Host::new(cx);
    host.refuses.store(true, Ordering::Release);
    let m = cx.new(|_| Monitor::new(Arc::new(Link(host.clone())), Arc::default()));
    m.update(cx, |m, cx| m.start(cx));
    cx.run_until_parked();
    let Phase::Stopped(Stopped::Refused(e)) = phase(&m, cx) else {
        panic!("refused")
    };
    assert!(!e.contains('\n'));
}

/// Fable's code review S1: a host under load says nothing for a while. That is no other kind of host.
#[gpui::test]
fn silence_instead_of_a_greeting_is_no_verdict(cx: &mut TestAppContext) {
    let host = Host::new(cx);
    *host.greeting.lock().expect("greeting") = "";
    let m = cx.new(|_| Monitor::new(Arc::new(Link(host.clone())), Arc::default()));
    m.update(cx, |m, cx| m.start(cx));
    watched(&m, 11, cx);
    assert_eq!(host.asked().matches('(').count(), 2, "a second try");
    watched(&m, 11, cx);
    assert_eq!(phase(&m, cx), Phase::Stopped(Stopped::Silent));
    assert!(!Stopped::Silent.for_good());
}

/// Fable's code review M2: what can't be read is left out, and the rest goes on.
#[gpui::test]
fn a_bad_answer_costs_only_its_section(cx: &mut TestAppContext) {
    let host = Host::new(cx);
    *host.mounts.lock().expect("mounts") =
        "/var/lib/docker/overlay2/x/merged overlay\n".repeat(12000);
    let m = cx.new(|_| Monitor::new(Arc::new(Link(host.clone())), Arc::default()));
    m.update(cx, |m, cx| m.start(cx));
    cx.run_until_parked();
    // When the old channel's end is noted is up to the host.
    let asked = host.asked().replace(')', "");
    assert_eq!(asked, "(csm(cs", "a new channel, no mounts");
    watched(&m, 60, cx);
    assert_eq!(phase(&m, cx), Phase::Running);
    let asked = host.asked();
    assert!(
        !asked.contains(['m', 'd', '(']) && asked.contains('c'),
        "{asked}"
    );
    m.read_with(cx, |m, _| {
        let s = m.shot.as_ref().expect("shot");
        assert!(s.no_disks && s.disks.is_none() && s.figures.cpu.is_some() && !m.df_hangs());
    });

    // No answer about processes: asked again only when the list is opened again.
    *host.silent.lock().expect("silent") = "p".into();
    m.read_with(cx, |m, _| m.look.want_processes(true));
    watched(&m, 60, cx);
    let asked = host.asked();
    assert_eq!(asked.matches('p').count(), 1, "{asked}");
    assert_eq!(phase(&m, cx), Phase::Running);
    assert!(m.read_with(cx, |m, _| m.shot.as_ref().expect("shot").no_processes));
    host.silent.lock().expect("silent").clear();
    m.read_with(cx, |m, _| m.look.want_processes(false));
    watched(&m, 5, cx);
    m.read_with(cx, |m, _| m.look.want_processes(true));
    watched(&m, 5, cx);
    assert!(host.asked().contains('p'));
    assert!(m.read_with(cx, |m, _| {
        m.shot.as_ref().expect("shot").processes.is_some()
    }));
}

#[gpui::test]
fn the_end_of_the_connection_is_said_as_such(cx: &mut TestAppContext) {
    let (m, host) = started(cx);
    host.ready.store(false, Ordering::Release);
    *host.hangs_up_at.lock().expect("hang up") = Some('s');
    watched(&m, 4, cx);
    assert_eq!(phase(&m, cx), Phase::Stopped(Stopped::Disconnected));
}

#[test]
fn only_servers_that_can_be_linux_are_asked() {
    for yes in ["SSH-2.0-OpenSSH_9.9", "SSH-2.0-dropbear_2024.85"] {
        assert!(may_ask(Some(yes)));
    }
    for no in [
        "SSH-2.0-OpenSSH_for_Windows_9.5",
        "SSH-2.0-Cisco-1.25",
        "SSH-2.0-ROSSSH",
        "",
    ] {
        assert!(!may_ask(Some(no)), "{no}");
    }
    assert!(!may_ask(None));
}
