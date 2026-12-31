//! The processes sheet with a made-up host. Release-gate cases of UI_SPEC §5: a process of production is ended only
//! after its name was typed, and only as long as it is still the same one.

use super::super::close_guard_ui_tests::live_tab_in;
use super::super::hosts_ui_tests::{in_profile, open};
use super::super::sidebar_monitor::tests::{click, pass};
use super::*;
use gpui::{TestAppContext, VisualTestContext};
use myxterm_files::{BoxFuture, CommandOutput, OpenError, SftpIo};
use std::sync::Mutex;

const CHILD: &str = "workspace::processes_view::tests::";

type Reply = Box<dyn Fn(&str) -> String + Send + Sync>;

/// A host that answers each command by a rule.
pub(in crate::workspace) struct Scripted {
    reply: Mutex<Reply>,
    asked: Mutex<Vec<String>>,
}

impl Scripted {
    pub fn new(reply: impl Fn(&str) -> String + Send + Sync + 'static) -> Arc<Scripted> {
        Arc::new(Scripted {
            reply: Mutex::new(Box::new(reply)),
            asked: Mutex::default(),
        })
    }

    pub fn now(&self, reply: impl Fn(&str) -> String + Send + Sync + 'static) {
        *self.reply.lock().expect("reply") = Box::new(reply);
    }

    /// What it was asked since the last look.
    pub fn asked(&self) -> Vec<String> {
        std::mem::take(&mut *self.asked.lock().expect("asked"))
    }
}

impl Channels for Scripted {
    fn is_ready(&self) -> bool {
        true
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
    fn closed(&self) -> BoxFuture<'static, String> {
        Box::pin(std::future::pending())
    }
    fn open_exec(&self, command: String) -> BoxFuture<'_, Result<Box<dyn SftpIo>, String>> {
        let said = (self.reply.lock().expect("reply"))(&command);
        self.asked.lock().expect("asked").push(command);
        Box::pin(async move {
            use tokio::io::AsyncWriteExt as _;
            let (ours, mut theirs) = tokio::io::duplex(said.len().max(1));
            theirs.write_all(said.as_bytes()).await.expect("write");
            Ok(Box::new(ours) as Box<dyn SftpIo>)
        })
    }
    fn server_software(&self) -> Option<String> {
        Some("SSH-2.0-OpenSSH_9.6".into())
    }
}

/// The host with a tab in front of it.
pub(in crate::workspace) fn in_front(
    ws: &Entity<Workspace>,
    env: Option<&str>,
    host: &Arc<Scripted>,
    cx: &mut VisualTestContext,
) {
    let link: Arc<dyn Channels> = host.clone();
    ws.update_in(cx, |ws, window, cx| {
        let key = live_tab_in(ws, "web-1", env, None, cx);
        ws.containers_fake = Some(link);
        ws.activate(ws.tab_index(key).expect("tab"), window, cx);
    });
    cx.run_until_parked();
}

/// The arguments behind the command's text.
fn args(command: &str) -> Vec<&str> {
    let (_, args) = command.rsplit_once("' myxterm-process").expect("ours");
    args.trim_start_matches("es").split_whitespace().collect()
}

fn one(pid: u32, name: &str, parent: u32, ticks: u64, pages: u64) -> String {
    format!(
        "{pid}/stat:{pid} ({name}) S {parent} 1 1 0 -1 0 0 0 0 0 {ticks} 0 0 0 20 0 1 0 77 1000 {pages} 0 0\n"
    )
}

/// `n` processes "job-…" and a database; `act` answers what is done to one.
pub(in crate::workspace) fn host(
    n: u32,
    act: impl Fn(&[&str]) -> String + Send + Sync + 'static,
) -> impl Fn(&str) -> String + Send + Sync {
    move |command| {
        let a = args(command);
        let m = format!("\nMYXPROC1 {}", a[0]);
        if a.len() > 1 {
            return format!("{m} {}\n", act(&a[1..]));
        }
        let jobs: String = (0..n)
            .map(|i| one(5000 + i, &format!("job-{i}"), 1, 0, 10))
            .collect();
        let kernel = one(2, "kthreadd", 0, 0, 0) + &one(9, "ksoftirqd/0", 2, 0, 0);
        let (then, now) = (
            one(812, "postgres", 1, 100, 25600),
            one(812, "postgres", 1, 150, 25600),
        );
        format!(
            "{m} on Linux 50 4096\n{m} as deploy\n{m} a\ncpu  100 0 0 900\ncpu0 1\n{then}{jobs}{m} b\ncpu  200 0 0 1000\ncpu0 1\n\
             {kernel}{now}{jobs}{m} own\n812 70 postgres\n{m} cmd\n\
             812/cmdline:/usr/bin/postgres\0-D\0/var/lib/db\0\n{}{m} end\n",
            (0..n)
                .map(|i| format!("{}/cmdline:/opt/job\0--number\0{i}\0\n", 5000 + i))
                .collect::<String>()
        )
    }
}

fn sheet(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Entity<View> {
    ws.update_in(cx, |ws, window, cx| {
        let whose = ws.front_host("", window, cx).expect("a host");
        let s = Processes {
            whose,
            account: String::new(),
            list: Vec::new(),
            by: Column::default(),
            more: false,
            trouble: None,
            asking: false,
            form: None,
        };
        ws.open_list(s, window, cx).expect("open")
    })
}

#[test]
fn a_process_is_ended_after_a_question() {
    in_profile(&format!("{CHILD}end_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_process_is_ended_after_a_question"]
fn end_child(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (ws, cx) = open(cx, 0);
    let h = Scripted::new(host(3000, |a| {
        match a[2] {
            "look" => "here\njob-2999",
            "TERM" => "ended",
            "nice" => "nice 5",
            other => panic!("{other}"),
        }
        .into()
    }));
    in_front(&ws, None, &h, cx);
    let v = sheet(&ws, cx);
    cx.run_until_parked();
    assert_eq!(h.asked().len(), 1);
    // The busiest first; only what is in sight is drawn; no timer.
    v.read_with(cx, |v, _| {
        assert_eq!(
            (v.s.list.len(), v.s.list[0].name.as_str()),
            (3003, "postgres")
        );
        // 50 of the 200 ticks of its only CPU.
        assert_eq!(v.s.lines("")[0].cells[3].text, percent(0.25));
    });
    assert!(cx.debug_bounds("processes-row-0").is_some());
    assert!(cx.debug_bounds("processes-row-200").is_none());
    pass(120, cx);
    assert!(h.asked().is_empty());

    // Sorted by a press on a head, by mouse and by keyboard; the search looks at the command line too.
    click("processes-by-name", cx);
    v.read_with(cx, |v, _| assert_eq!(v.s.list[0].name, "job-0"));
    cx.simulate_keystrokes("shift-tab shift-tab enter");
    v.read_with(cx, |v, _| assert_eq!(v.s.by, Column::Cpu));
    cx.simulate_input("number 2999");
    cx.run_until_parked();
    // A thread of the kernel offers nothing.
    v.read_with(cx, |v, _| {
        let i = v.s.list.iter().position(|r| r.id.pid == 9).expect("it");
        assert!(v.s.of_row(i).is_empty());
        assert_eq!(v.offered().len(), 3);
    });
    pass(1, cx);
    // Enter alone does nothing: no button of a row is the first choice here.
    cx.simulate_keystrokes("enter");
    assert!(!v.read_with(cx, |v, _| v.asks()));
    cx.simulate_keystrokes("tab enter");
    cx.run_until_parked();
    assert!(v.read_with(cx, |v, _| v.asks() && v.checked()));
    assert_eq!(args(&h.asked()[0])[1..], ["7999", "77", "look", "0"]);
    pass(1, cx);
    click("list-sheet-do", cx);
    cx.run_until_parked();
    let asked = h.asked();
    assert_eq!(args(&asked[0])[1..], ["7999", "77", "TERM", "0"]);
    assert_eq!(asked.len(), 2, "then the list anew");
    v.read_with(cx, |v, _| {
        let said = v.said.clone().expect("said");
        assert!(
            !said.0 && said.1.contains("job-2999, process 7999"),
            "{said:?}"
        );
    });

    // Another priority: a number in range, then it is done.
    click("processes-nice", cx);
    let set = |t: &str, cx: &mut VisualTestContext| {
        v.update(cx, |v, cx| {
            let f = v.s.form.as_ref().expect("form");
            f.value.update(cx, |f, cx| f.set_text(t, cx));
        });
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
    };
    set("20", cx);
    assert!(v.read_with(cx, |v, _| v.s.form.as_ref().expect("still").trouble));
    assert!(h.asked().is_empty());
    set("5", cx);
    assert_eq!(args(&h.asked()[0])[1..], ["7999", "77", "nice", "5"]);
    assert!(v.read_with(cx, |v, _| v.s.form.is_none()));
}

#[test]
fn on_production_the_name_is_typed_and_another_process_is_safe() {
    in_profile(&format!("{CHILD}prod_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by on_production_the_name_is_typed_and_another_process_is_safe"]
fn prod_child(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (ws, cx) = open(cx, 0);
    let h = Scripted::new(host(1, |a| {
        match a[2] {
            "look" => "here\npostgres",
            _ => "no\nkill: (812) - Operation not permitted",
        }
        .into()
    }));
    in_front(&ws, Some("prod"), &h, cx);
    let v = sheet(&ws, cx);
    cx.run_until_parked();
    v.read_with(cx, |v, cx| {
        let (env, host) = v.s.whose(cx);
        assert_eq!(env.as_deref(), Some("prod"));
        // The account that the host says, not the one of the session.
        assert!(
            host.contains("ops@web-1") && host.ends_with("deploy"),
            "{host}"
        );
    });
    // A change of priority asks here too.
    pass(1, cx);
    click("processes-nice", cx);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(v.read_with(cx, |v, _| v.asks()));
    cx.simulate_keystrokes("escape");
    h.asked();

    click("processes-kill", cx);
    cx.run_until_parked();
    pass(1, cx);
    click("list-sheet-do", cx);
    assert_eq!(h.asked().len(), 1, "only looked at: no name typed");
    // A process calls itself what it likes: the name alone is not enough.
    cx.simulate_input("postgres");
    click("list-sheet-do", cx);
    assert!(h.asked().is_empty());
    cx.simulate_input(" 812");
    click("list-sheet-do", cx);
    cx.run_until_parked();
    assert_eq!(args(&h.asked()[0])[1..], ["812", "77", "KILL", "0"]);
    v.read_with(cx, |v, _| {
        let said = v.said.clone().expect("said");
        assert!(
            said.0 && said.1.contains("Operation not permitted"),
            "{said:?}"
        );
    });

    // The number is another process now: the question says so, and yes does nothing.
    h.now(host(1, |_| "gone".into()));
    click("processes-end", cx);
    cx.run_until_parked();
    assert!(v.read_with(cx, |v, _| v.asks() && !v.checked()));
    cx.simulate_input("postgres 812");
    pass(1, cx);
    h.asked();
    click("list-sheet-do", cx);
    cx.run_until_parked();
    assert!(h.asked().is_empty());
    cx.simulate_keystrokes("escape");

    // The same process, but it runs another program since: not what was chosen.
    h.now(host(1, |_| "here\nbash".into()));
    click("processes-end", cx);
    cx.run_until_parked();
    assert!(v.read_with(cx, |v, _| v.asks() && !v.checked()));
}

/// The board opened it over its own connection, no tab stands behind it: the session is asked what it is now.
#[test]
fn a_session_that_becomes_production_is_one_here_too() {
    in_profile(&format!("{CHILD}became_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_session_that_becomes_production_is_one_here_too"]
fn became_child(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (ws, cx) = open(cx, 0);
    let h = Scripted::new(host(1, |_| "here\npostgres".into()));
    in_front(&ws, None, &h, cx);
    let v = sheet(&ws, cx);
    cx.run_until_parked();
    let id = ws.read_with(cx, |ws, _| {
        ws.store.as_ref().expect("store").entries()[0].id.clone()
    });
    v.update(cx, |v, _| {
        v.s.whose.view = None;
        assert_eq!(v.s.whose.session.as_ref(), Some(&id));
    });
    let act = v.read_with(cx, |v, _| (v.s.list[0].clone(), Act::End));
    let prod =
        |cx: &VisualTestContext| v.read_with(cx, |v, cx| (v.s.prod(&act, cx), v.s.typed(&act, cx)));
    assert_eq!(prod(cx), (false, false));
    ws.update(cx, |ws, _| {
        let store = ws.store.as_mut().expect("store");
        let mut e = store.get(&id).expect("session").clone();
        e.environment = Some("prod".into());
        store.update(e).expect("update");
    });
    assert_eq!(prod(cx), (true, true));
    // Without the service nobody gets back in: its name is typed everywhere.
    ws.update(cx, |ws, _| {
        let store = ws.store.as_mut().expect("store");
        let mut e = store.get(&id).expect("session").clone();
        e.environment = None;
        store.update(e).expect("update");
    });
    let service = Row {
        ours: Ours::Service,
        ..act.0.clone()
    };
    v.read_with(cx, |v, cx| {
        assert!(v.s.typed(&(service.clone(), Act::End), cx));
        assert!(!v.s.typed(&(service, Act::Nice(5)), cx));
    });
}

#[test]
fn a_host_without_a_shell_says_so() {
    in_profile(&format!("{CHILD}other_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_host_without_a_shell_says_so"]
fn other_child(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (ws, cx) = open(cx, 0);
    let h = Scripted::new(|_| "% Invalid input detected\n".into());
    in_front(&ws, None, &h, cx);
    let v = sheet(&ws, cx);
    cx.run_until_parked();
    v.read_with(cx, |v, _| {
        assert!(v.s.list.is_empty() && v.s.notes()[0].0);
        assert!(v.offered().is_empty());
    });
    // A name that nobody can type: its number instead.
    let l = procs::parse(&Word::new().expect("word"), "");
    assert!(l.is_err());
}
