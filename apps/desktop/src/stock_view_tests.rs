//! The images, volumes, networks and projects sheet with a made-up host. Release-gate cases of UI_SPEC §5: on
//! production nothing is stopped or removed before its name was typed.

use super::super::hosts_ui_tests::{in_profile, open};
use super::super::processes_view::tests::{Scripted, in_front};
use super::super::sidebar_monitor::tests::{click, pass};
use super::*;
use gpui::{TestAppContext, VisualTestContext};

const CHILD: &str = "workspace::stock_view::tests::";
const A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

const B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

/// The words behind the command's text: the one of this answer, then a kind for a list, else engine, kind, name and what
/// it is compared with.
fn all_words(command: &str) -> Vec<&str> {
    let (_, args) = command.rsplit_once("' myxterm-containers ").expect("ours");
    args.split(' ').collect()
}

fn words(command: &str) -> Vec<&str> {
    all_words(command).split_off(1)
}

fn list_of(kind: &str) -> String {
    let rows = match kind {
        "image" => {
            format!("sha256:{A}|142MB|2 weeks ago|web:1.2\nsha256:{A}|142MB|2 weeks ago|web:latest")
        }
        "volume" => (0..300)
            .map(|i| format!("local|2026-05-01T10:00:00Z|data-{i:03}|/v/{i}\n"))
            .collect(),
        "network" => format!("{A}|bridge|bridge"),
        _ => {
            let of = |id: &str, up: &str, name: &str, folder: &str| {
                format!(
                    "{id}|{up}|{name}|\"shop\"|\"web\"|\"{folder}\"|\"{folder}/compose.yaml\"\n"
                )
            };
            of(A, "Up 3 hours", "shop-web-1", "/srv/shop")
                + &of(B, "Exited (0) 1 day ago", "shop-db-1", "/srv/shop")
                + &format!("net|{A}|shop_default|\"shop\"")
        }
    };
    format!("M engine docker\n{rows}\nM rc 0\nM end\n")
}

fn host(command: &str) -> String {
    let said = match words(command)[..] {
        [kind] => list_of(kind),
        _ if command.contains("m text") => {
            let lines: String = (0..400).map(|i| format!("  line {i}\n")).collect();
            format!("M text\n{lines}M rc 0\n")
        }
        _ => "M rc 0\n".into(),
    };
    marked(command, &said)
}

/// `said` with the marks that belong to this command.
fn marked(command: &str, said: &str) -> String {
    let mark = format!("MYXCONT1 {} ", all_words(command)[0]);
    (said.lines())
        .map(|l| match l.strip_prefix("M ") {
            Some(l) => format!("{mark}{l}\n"),
            None => format!("{l}\n"),
        })
        .collect()
}

fn sheet(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Entity<View> {
    let v = ws.update_in(cx, |ws, window, cx| {
        let whose = ws.front_host("", window, cx).expect("a host");
        ws.open_list(Stock::new(whose), window, cx).expect("open")
    });
    cx.run_until_parked();
    v
}

#[test]
fn volumes_and_projects_are_shown_and_changed_after_a_question() {
    in_profile(&format!("{CHILD}change_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by volumes_and_projects_are_shown_and_changed_after_a_question"]
fn change_child(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (ws, cx) = open(cx, 0);
    let h = Scripted::new(host);
    in_front(&ws, None, &h, cx);
    let v = sheet(&ws, cx);
    v.read_with(cx, |v, _| {
        assert_eq!(v.s.found.list.len(), 2, "two names of one image")
    });
    h.asked();
    click("stock-volumes", cx);
    cx.run_until_parked();
    assert_eq!(words(&h.asked()[0]), ["volume"]);
    assert!(cx.debug_bounds("stock-row-0").is_some());
    assert!(cx.debug_bounds("stock-row-250").is_none());
    pass(300, cx);
    assert!(h.asked().is_empty(), "no timer");

    // Its details: read with the keyboard, back to the list with Escape.
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(h.asked()[0].contains("inspect"));
    assert!(cx.debug_bounds("stock-line-0").is_some());
    cx.simulate_keystrokes("end");
    cx.run_until_parked();
    assert!(cx.debug_bounds("stock-line-399").is_some());
    assert!(cx.debug_bounds("stock-line-0").is_none());
    cx.simulate_keystrokes("escape");
    assert!(v.read_with(cx, |v, _| v.s.page.is_none()));

    // Removed only after a question, whose first choice is Cancel.
    cx.simulate_input("data-007");
    click("stock-remove", cx);
    cx.run_until_parked();
    assert!(v.read_with(cx, |v, _| v.asks() && v.checked()));
    h.asked();
    pass(1, cx);
    cx.simulate_keystrokes("enter");
    assert!(!v.read_with(cx, |v, _| v.asks()) && h.asked().is_empty());
    click("stock-remove", cx);
    cx.run_until_parked();
    pass(1, cx);
    h.asked();
    click("list-sheet-do", cx);
    cx.run_until_parked();
    let asked = h.asked();
    assert_eq!(
        words(&asked[0]),
        ["docker", "volume", "data-007", "20260501100000"]
    );
    assert!(asked[0].contains("volume rm") && words(&asked[1]) == ["volume"]);

    // The engine's own network offers no removal; a project that runs in part can be started and stopped.
    click("stock-networks", cx);
    cx.run_until_parked();
    let ids = |cx: &VisualTestContext| {
        v.read_with(cx, |v, _| {
            v.offered().iter().map(|p| p.id).collect::<Vec<_>>()
        })
    };
    assert_eq!(ids(cx), ["stock-inspect"]);
    click("stock-projects", cx);
    cx.run_until_parked();
    assert_eq!(
        ids(cx),
        [
            "stock-inspect",
            "stock-start",
            "stock-restart",
            "stock-stop",
            "stock-remove"
        ]
    );
}

#[test]
fn on_production_a_project_is_stopped_only_by_its_name() {
    in_profile(&format!("{CHILD}prod_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by on_production_a_project_is_stopped_only_by_its_name"]
fn prod_child(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (ws, cx) = open(cx, 0);
    let h = Scripted::new(host);
    in_front(&ws, Some("prod"), &h, cx);
    let v = sheet(&ws, cx);
    click("stock-projects", cx);
    cx.run_until_parked();
    let ask = |id: &'static str, cx: &mut VisualTestContext| {
        click(id, cx);
        cx.run_until_parked();
        pass(1, cx);
        h.asked();
        click("list-sheet-do", cx);
        cx.run_until_parked();
        h.asked().len()
    };
    assert_eq!(ask("stock-stop", cx), 0);
    cx.simulate_input("shop");
    click("list-sheet-do", cx);
    cx.run_until_parked();
    // The host compares the containers and networks that the question was about.
    let (a, b, n) = (&A[..12], &B[..12], format!("n{}", &A[..12]));
    assert_eq!(
        words(&h.asked()[0]),
        ["docker", "project", "shop", a, b, &n]
    );
    // To start one asks too, but without its name.
    assert_eq!(ask("stock-start", cx), 2, "done, and the list anew");

    // The question about its end names every part of it.
    click("stock-remove", cx);
    cx.run_until_parked();
    let text = v.read_with(cx, |v, _| v.question_text());
    for part in ["/srv/shop", "shop-web-1", "shop-db-1", "shop_default"] {
        assert!(text.contains(part), "{part}: {text}");
    }
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();

    // Replaced meanwhile: said, and nothing is done.
    h.now(|c| match words(c)[..] {
        [kind] => marked(c, &list_of(kind)),
        _ => marked(c, "M gone\n"),
    });
    click("stock-remove", cx);
    cx.run_until_parked();
    assert!(v.read_with(cx, |v, _| v.asks() && !v.checked()));
    cx.simulate_input("shop");
    pass(1, cx);
    h.asked();
    click("list-sheet-do", cx);
    assert!(h.asked().is_empty());
}
