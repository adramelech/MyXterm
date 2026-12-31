use super::*;
use gpui::{TestAppContext, VisualTestContext};

fn open<'a>(
    cx: &'a mut TestAppContext,
    toml: &str,
) -> (Entity<SessionEditor>, &'a mut VisualTestContext) {
    let e: Entry = toml::from_str(toml).expect("entry");
    cx.add_window_view(|window, cx| {
        SessionEditor::new(Some(&e), Vec::new(), Vec::new(), Vec::new(), window, cx)
    })
}

fn yes(ed: &Entity<SessionEditor>, cx: &mut VisualTestContext) -> Result<Option<Yes>, String> {
    ed.read_with(cx, |e, cx| e.idle_yes(&e.build(cx)?))
}

/// A8: PROD needs its own yes, Enter there a second one, and both are for the host that stands in the field.
#[gpui::test]
fn prod_needs_words_of_its_own(cx: &mut TestAppContext) {
    let (ed, cx) = open(
        cx,
        "id = \"p\"\nname = \"fw\"\nhost = \"fw01.example\"\nenvironment = \"prod\"\n",
    );
    assert_eq!(yes(&ed, cx), Ok(None), "off by default");
    ed.update(cx, |e, _| e.idle.on = true);
    assert!(yes(&ed, cx).is_err());
    let here = ed.read_with(cx, |e, cx| e.idle_address(cx));
    ed.update(cx, |e, _| e.idle.prod = here.clone());
    assert!(
        yes(&ed, cx)
            .unwrap()
            .is_some_and(|y| y.prod && !y.prod_enter)
    );
    ed.update(cx, |e, _| e.idle.setting.keys = Keys::Enter);
    assert!(yes(&ed, cx).is_err_and(|e| e.contains("second yes")));
    ed.update(cx, |e, _| e.idle.prod_enter = here);
    assert!(yes(&ed, cx).unwrap().is_some_and(|y| y.prod_enter));
    // Another host: said again.
    let host = ed.read_with(cx, |e, _| e.host.clone());
    host.update(cx, |f, cx| f.set_text("fw02.example", cx));
    assert!(yes(&ed, cx).is_err());
}

/// A9: the words stand there while it is on, and only sessions that have an own idle logout offer it.
#[gpui::test]
fn it_says_what_it_does(cx: &mut TestAppContext) {
    let (ed, cx) = open(cx, "id = \"s\"\nname = \"sw\"\nhost = \"sw1.example\"\n");
    let shape = |cx: &mut VisualTestContext| ed.read_with(cx, |e, _| e.idle_shape());
    assert!(shape(cx).offered && !shape(cx).on);
    ed.update(cx, |e, cx| {
        e.page = Page::Terminal;
        e.idle.on = true;
        e.idle.setting.keys = Keys::Enter;
        cx.notify();
    });
    cx.simulate_resize(gpui::size(px(900.0), px(2400.0)));
    cx.run_until_parked();
    for what in ["editor-idle-warning", "editor-idle-enter"] {
        assert!(cx.debug_bounds(what).is_some(), "{what}");
    }
    assert!(cx.debug_bounds("editor-idle-host").is_none(), "not PROD");
    ed.update(cx, |e, cx| e.set_kind(Kind::Rdp, cx));
    assert!(!shape(cx).offered);
    assert_eq!(yes(&ed, cx).ok().flatten(), None);
}
