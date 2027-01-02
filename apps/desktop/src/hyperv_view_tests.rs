//! The panel of a Windows host's virtual machines on a made-up host.

use super::super::close_guard_ui_tests::live_tab_in;
use super::super::hosts_ui_tests::{in_profile, open};
use super::*;
use futures::future::BoxFuture;
use gpui::{Modifiers, TestAppContext, VisualTestContext};
use myxterm_files::{CommandOutput, OpenError, SftpIo};
use myxterm_virt::hyperv::answer;
use std::sync::Mutex;

const CHILD: &str = "workspace::hyperv_view::tests::";
const WEB: &str = "3f2504e0-4f89-11d3-9a0c-0305e82c3301";
const TWIN: &str = "7a2504e0-4f89-11d3-9a0c-0305e82c3302";
const DB: &str = "11111111-4f89-11d3-9a0c-0305e82c3303";

fn vm(id: &str, name: &str, state: i64) -> String {
    let (memory, ip) = match state {
        2 => ("4294967296", r#""10.0.0.7""#),
        _ => ("0", ""),
    };
    format!(r#"{{"i":"{id}","n":"{name}","s":{state},"c":4,"m":"{memory}","u":"60","a":[{ip}]}}"#)
}

fn list(rows: &[String]) -> String {
    answer(&format!(r#"{{"ok":1,"vms":[{}]}}"#, rows.join(",")))
}

struct Fake {
    software: &'static str,
    /// Everything it was sent.
    asked: Mutex<Vec<String>>,
    /// Its answer to the list.
    machines: Mutex<String>,
    /// Its answer to an act; `None`: the connection is cut.
    done: Mutex<Option<String>>,
}

impl Fake {
    fn asked(&self) -> Vec<String> {
        std::mem::take(&mut *self.asked.lock().unwrap())
    }
}

impl Channels for Fake {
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
        let said = match command == hyperv::list() {
            true => Some(self.machines.lock().unwrap().clone()),
            false => self.done.lock().unwrap().clone(),
        };
        self.asked.lock().unwrap().push(command);
        Box::pin(async move {
            use tokio::io::AsyncWriteExt as _;
            let (ours, mut theirs) = tokio::io::duplex(1 << 20);
            if let Some(t) = said {
                theirs.write_all(t.as_bytes()).await.expect("write");
            }
            Ok(Box::new(ours) as Box<dyn SftpIo>)
        })
    }
    fn server_software(&self) -> Option<String> {
        Some(self.software.into())
    }
}

/// A tab of a new session "hv-1" in front, the panel open over it.
fn start(
    ws: &Entity<Workspace>,
    env: Option<&str>,
    software: &'static str,
    cx: &mut VisualTestContext,
) -> Arc<Fake> {
    let host = Arc::new(Fake {
        software,
        asked: Mutex::default(),
        machines: Mutex::new(list(&[vm(WEB, "web", 2), vm(DB, "db", 3)])),
        done: Mutex::new(Some(answer(r#"{"ok":1}"#))),
    });
    let link: Arc<dyn Channels> = host.clone();
    ws.update_in(cx, |ws, window, cx| {
        let key = live_tab_in(ws, "hv-1", env, None, cx);
        ws.containers_fake = Some(link);
        ws.activate(ws.tab_index(key).expect("tab"), window, cx);
    });
    cx.run_until_parked();
    ws.update_in(cx, |ws, window, cx| ws.open_hyperv(window, cx));
    cx.run_until_parked();
    host
}

const WINDOWS: &str = "SSH-2.0-OpenSSH_for_Windows_9.5";

fn panel(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<Entity<Panel>> {
    ws.read_with(cx, |ws, _| ws.hyperv.as_ref().map(|p| p.panel.clone()))
}

fn wait(cx: &mut VisualTestContext) {
    cx.executor()
        .advance_clock(TYPE_AHEAD_GRACE + Duration::from_millis(10));
    cx.run_until_parked();
}

fn click(what: &'static str, cx: &mut VisualTestContext) {
    let at = cx.debug_bounds(what).expect(what).center();
    cx.simulate_click(at, Modifiers::none());
    cx.run_until_parked();
}

fn machine(p: &Entity<Panel>, id: &str, cx: &mut VisualTestContext) -> Machine {
    p.read_with(cx, |p, _| {
        (p.all.list.iter())
            .find(|m| m.id.to_string() == id)
            .expect("listed")
            .clone()
    })
}

#[test]
fn the_list_and_an_act() {
    in_profile(&format!("{CHILD}list_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by the_list_and_an_act"]
fn list_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 0);
    let host = start(&ws, None, WINDOWS, cx);
    let p = panel(&ws, cx).expect("open");
    assert_eq!(host.asked(), [hyperv::list()]);
    cx.executor().advance_clock(Duration::from_secs(600));
    cx.run_until_parked();
    assert_eq!(host.asked(), [""; 0], "no polling");
    p.read_with(cx, |p, _| {
        assert_eq!(p.notes(), []);
        assert_eq!(p.highlighted().unwrap().name, "db");
        assert_eq!(p.offered(), [Press::Do(Act::Start)]);
    });
    // Enter without a button changes nothing.
    cx.simulate_keystrokes("enter");
    assert!(p.read_with(cx, |p, _| p.question.is_none()));
    cx.simulate_input("10.0.0.7");
    p.read_with(cx, |p, _| {
        assert_eq!(p.highlighted().unwrap().name, "web");
        assert_eq!(
            p.offered(),
            [
                Press::Do(Act::Shutdown),
                Press::Do(Act::TurnOff),
                Press::Copy
            ]
        );
    });
    let at = |cx: &mut VisualTestContext| p.read_with(cx, |p, _| p.question.as_ref().map(|q| q.at));
    // Cancel has the keyboard, and the first moment takes no answer.
    cx.simulate_keystrokes("tab enter");
    assert_eq!(at(cx), Some(At::Cancel));
    click("hyperv-do", cx);
    assert_eq!(at(cx), Some(At::Cancel), "too soon");
    cx.simulate_keystrokes("enter");
    assert_eq!(at(cx), None);
    assert_eq!(host.asked(), [""; 0]);
    // Yes: this machine, once, and the list is read again.
    let web = machine(&p, WEB, cx);
    click("hyperv-shutdown", cx);
    wait(cx);
    click("hyperv-do", cx);
    assert_eq!(
        host.asked(),
        [hyperv::act(Act::Shutdown, &web), hyperv::list()]
    );
    p.read_with(cx, |p, _| {
        let said = p.said.clone().expect("said");
        assert!(!said.0 && said.1.contains("was shut down"), "{said:?}");
        assert!(p.busy.is_none());
    });
    // The host's no.
    *host.done.lock().unwrap() = Some(answer(r#"{"ok":0,"id":"InvalidState,x","text":"busy"}"#));
    click("hyperv-off", cx);
    wait(cx);
    click("hyperv-do", cx);
    p.read_with(cx, |p, _| {
        let said = p.said.clone().expect("said");
        assert!(said.0 && said.1.contains("didn't work. busy"), "{said:?}");
    });
    // Cut in the middle: nobody knows, and it isn't sent a second time.
    *host.done.lock().unwrap() = None;
    host.asked();
    click("hyperv-off", cx);
    wait(cx);
    click("hyperv-do", cx);
    assert_eq!(
        host.asked(),
        [hyperv::act(Act::TurnOff, &web), hyperv::list()]
    );
    p.read_with(cx, |p, _| {
        let said = p.said.clone().expect("said");
        assert!(said.0 && said.1.contains("nobody knows"), "{said:?}");
    });
    // Without a list there is nothing to act on.
    *host.machines.lock().unwrap() = answer(
        r#"{"ok":0,"may":0,"id":"Unspecified,Microsoft.HyperV.PowerShell.Commands.GetVM","text":"no permission"}"#,
    );
    click("hyperv-refresh", cx);
    p.read_with(cx, |p, _| {
        assert!(p.offered().is_empty() && p.all.list.is_empty());
        assert!(p.notes()[0].1.contains("may not manage Hyper-V"));
    });
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(panel(&ws, cx).is_none());
}

#[test]
fn a_prod_host_wants_the_machine_typed() {
    in_profile(&format!("{CHILD}prod_child"));
}

/// CLAUDE.md, production safety: starting counts, too, and of two machines with one name the ID is typed.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_prod_host_wants_the_machine_typed"]
fn prod_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 0);
    let host = start(&ws, Some("prod"), WINDOWS, cx);
    let p = panel(&ws, cx).expect("open");
    let asking = |cx: &mut VisualTestContext| p.read_with(cx, |p, _| p.question.is_some());
    let db = machine(&p, DB, cx);
    host.asked();
    click("hyperv-start", cx);
    wait(cx);
    click("hyperv-do", cx);
    cx.simulate_input("d");
    cx.simulate_keystrokes("enter");
    click("hyperv-do", cx);
    assert!(asking(cx));
    assert_eq!(host.asked(), [""; 0]);
    cx.simulate_input("b");
    cx.simulate_keystrokes("enter");
    assert!(asking(cx), "Enter in the field answers nothing");
    click("hyperv-do", cx);
    assert!(!asking(cx));
    assert_eq!(host.asked(), [hyperv::act(Act::Start, &db), hyperv::list()]);

    *host.machines.lock().unwrap() = list(&[vm(WEB, "web", 2), vm(TWIN, "WEB", 2)]);
    click("hyperv-refresh", cx);
    host.asked();
    let first = p.read_with(cx, |p, _| p.highlighted().unwrap().clone());
    click("hyperv-off", cx);
    wait(cx);
    cx.simulate_input("web");
    click("hyperv-do", cx);
    assert!(asking(cx), "the name fits both");
    cx.simulate_keystrokes("escape");
    click("hyperv-off", cx);
    wait(cx);
    cx.simulate_input(&first.id.short());
    click("hyperv-do", cx);
    assert_eq!(
        host.asked(),
        [hyperv::act(Act::TurnOff, &first), hyperv::list()]
    );
}

#[test]
fn other_systems_are_sent_nothing() {
    in_profile(&format!("{CHILD}other_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by other_systems_are_sent_nothing"]
fn other_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 0);
    for software in ["SSH-2.0-OpenSSH_9.6", "SSH-2.0-Cisco-1.25"] {
        let host = start(&ws, None, software, cx);
        assert!(panel(&ws, cx).is_none());
        assert_eq!(host.asked(), [""; 0]);
        let said = ws.read_with(cx, |ws, _| ws.banner.clone()).expect("said");
        assert!(said.contains("OpenSSH for Windows"), "{said}");
    }
}
