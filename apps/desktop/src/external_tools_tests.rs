use super::*;
use crate::workspace::hosts_ui_tests;
use gpui::{TestAppContext, VisualTestContext};

#[test]
fn tools_are_kept_and_started_for_the_session() {
    hosts_ui_tests::in_profile("workspace::external_tools::tests::sheet_child");
}

#[gpui::test]
#[ignore = "runs in a profile of its own"]
fn sheet_child(cx: &mut TestAppContext) {
    let (ws, cx) = hosts_ui_tests::open(cx, 0);
    let entry = Entry {
        id: "s-1".into(),
        name: "core1".into(),
        host: "192.0.2.10".into(),
        ..Default::default()
    };
    ws.update_in(cx, |ws, window, cx| ws.open_tools_for(entry, window, cx));
    cx.run_until_parked();
    let sheet = ws.read_with(cx, |ws, _| {
        let view = ws.sheet.as_ref().expect("open").view.clone();
        view.downcast::<ToolsSheet>().expect("this sheet")
    });
    let add = |name: &str, command: &str, cx: &mut VisualTestContext| {
        sheet.update_in(cx, |v, _, cx| {
            v.name.update(cx, |f, cx| f.set_text(name, cx));
            v.command.update(cx, |f, cx| f.set_text(command, cx));
        });
        cx.run_until_parked();
        sheet.update_in(cx, |v, window, cx| v.add(window, cx));
        cx.run_until_parked();
    };
    let kept = || crate::app_settings::load().0.external_tools;
    let problem = |cx: &mut VisualTestContext| sheet.read_with(cx, |v, _| v.problem.clone());

    // What can never work isn't kept.
    for bad in ["", "${host}", "ping ${password}", "ping \"${host}"] {
        add("x", bad, cx);
        assert!(problem(cx).is_some() && kept().is_empty(), "{bad}");
    }
    add("Ping", "ping ${host}", cx);
    // This session has no user, another may.
    add("", "ssh ${user}@${host}", cx);
    assert_eq!(kept().len(), 2);
    assert_eq!(kept()[1].name, "ssh ${user}@${host}");

    // Started only when everything is there, and only a program that exists.
    sheet.update_in(cx, |v, window, cx| v.run(1, window, cx));
    assert!(problem(cx).expect("said").contains("${user}"));
    add("Gone", "myxterm-no-such-program ${host}", cx);
    sheet.update_in(cx, |v, window, cx| v.run(2, window, cx));
    assert!(
        problem(cx)
            .expect("said")
            .contains("myxterm-no-such-program")
    );
    assert!(ws.read_with(cx, |ws, _| ws.sheet.is_some()));

    // REG-294: no program goes to a host that a team has chosen and nobody has confirmed.
    for ask in [myxterm_sessions::Ask::New, myxterm_sessions::Ask::Changed] {
        sheet.update_in(cx, |v, window, cx| {
            v.problem = None;
            v.entry.team = Some(myxterm_sessions::TeamMark {
                ask,
                ..Default::default()
            });
            v.run(2, window, cx);
        });
        let why = problem(cx).expect("said");
        assert!(why.contains("core1") && !why.contains("no-such"), "{why}");
    }
}

#[test]
fn a_program_is_never_taken_from_the_current_folder() {
    assert!(program("./evil").is_err());
    assert!(program("sub/evil").is_err());
    assert!(program("").is_err());
}

#[test]
fn the_examples_can_be_filled_in() {
    let e = Entry {
        host: "192.0.2.10".into(),
        user: Some("admin".into()),
        ..Default::default()
    };
    for t in examples() {
        let words = command(&t, &e).expect("a command");
        assert!(words.iter().any(|w| w.contains("192.0.2.10")), "{words:?}");
    }
}

#[test]
fn a_batch_file_is_named_as_the_reason() {
    let is = |p: &str, windows| batch_file(std::path::Path::new(p), windows);
    assert!(is("run.bat", true) && is("C:/t/RUN.CMD", true));
    assert!(!is("run.bat", false) && !is("run.exe", true) && !is("bat", true));
}
