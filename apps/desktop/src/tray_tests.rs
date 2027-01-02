//! APP-107 through the workspace, in GPUI's test windows, with a desk that shows no icon and hides nothing.

use super::super::hosts_ui_tests::{in_profile, open};
use super::super::strips::MAIN_STRIP;
use super::*;
use gpui::{TestAppContext, VisualTestContext};
use std::cell::{Cell, RefCell};

/// The desk of every other test: whatever reaches it was not asked for.
pub(super) struct NoDesk;

impl Desk for NoDesk {
    fn put(&self, _: Look, _: OnTold) -> Result<Box<dyn Any>, String> {
        panic!("a test asked for an icon")
    }
    fn way(&self) -> Way {
        Way::Windows
    }
    fn hide(&self, _: AnyWindowHandle, _: &mut AsyncApp) {}
    fn show(&self, _: AnyWindowHandle, _: bool, _: &mut AsyncApp) {}
    fn hide_program(&self, _: &mut AsyncApp) {}
    fn show_program(&self, _: &mut AsyncApp) {}
}

struct Fake {
    way: Way,
    refuses: Cell<bool>,
    icons: Rc<Cell<u32>>,
    on: RefCell<Option<OnTold>>,
    calls: RefCell<Vec<&'static str>>,
}

struct Held(Rc<Cell<u32>>);

impl Drop for Held {
    fn drop(&mut self) {
        self.0.set(self.0.get() - 1);
    }
}

impl Fake {
    fn new(way: Way) -> Rc<Self> {
        Rc::new(Self {
            way,
            refuses: Cell::new(false),
            icons: Rc::default(),
            on: RefCell::default(),
            calls: RefCell::default(),
        })
    }

    fn tell(&self, t: Told, cx: &mut VisualTestContext) {
        (self.on.borrow().as_ref().unwrap())(t);
        cx.run_until_parked();
    }

    fn calls(&self) -> Vec<&'static str> {
        std::mem::take(&mut *self.calls.borrow_mut())
    }
}

impl Desk for Fake {
    fn put(&self, look: Look, on: OnTold) -> Result<Box<dyn Any>, String> {
        assert!(!look.show.is_empty() && !look.hide.is_empty() && !look.quit.is_empty());
        if self.refuses.get() {
            return Err("no".into());
        }
        self.icons.set(self.icons.get() + 1);
        *self.on.borrow_mut() = Some(on);
        Ok(Box::new(Held(self.icons.clone())))
    }
    fn way(&self) -> Way {
        self.way
    }
    fn hide(&self, _: AnyWindowHandle, _: &mut AsyncApp) {
        self.calls.borrow_mut().push("hide");
    }
    fn show(&self, _: AnyWindowHandle, front: bool, _: &mut AsyncApp) {
        (self.calls.borrow_mut()).push(if front { "front" } else { "show" });
    }
    fn hide_program(&self, _: &mut AsyncApp) {
        self.calls.borrow_mut().push("hide program");
    }
    fn show_program(&self, _: &mut AsyncApp) {
        self.calls.borrow_mut().push("show program");
    }
}

#[test]
fn no_hidden_window_without_an_icon() {
    in_profile("workspace::tray_view::tests::no_hidden_window_without_an_icon_child");
}

#[gpui::test]
#[ignore = "run by no_hidden_window_without_an_icon with its own profile"]
fn no_hidden_window_without_an_icon_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 0);
    let fake = Fake::new(Way::Windows);
    ws.update(cx, |ws, cx| {
        assert!(!ws.tray.on, "off by default");
        ws.tray.desk = fake.clone();
        ws.sync_tray(cx);
        assert_eq!(fake.icons.get(), 0);
        assert!(ws.tray_blocked().is_some());
        // Without the icon nothing is hidden, whoever asks.
        ws.tray_hide(cx);
    });
    cx.run_until_parked();
    assert!(fake.calls().is_empty());

    // Asked for, but the system hasn't said yet that it shows it.
    ws.update(cx, |ws, cx| {
        ws.tray.on = true;
        ws.sync_tray(cx);
        ws.tray_hide(cx);
        assert!(!ws.tray_hidden());
    });
    assert_eq!(fake.icons.get(), 1);
    fake.tell(Told::Here(true), cx);
    assert!(fake.calls().is_empty());
    ws.update(cx, |ws, _| assert!(ws.tray_blocked().is_none()));

    // Hidden: what the user can't see is no shown tab.
    fake.tell(Told::Chosen(Row::Hide), cx);
    assert_eq!(fake.calls(), ["hide"]);
    ws.update(cx, |ws, _| {
        assert!(ws.tray_hidden() && ws.strip_unseen(MAIN_STRIP));
        assert!(!ws.is_shown(ws.active_of(MAIN_STRIP)));
    });
    // One press brings it back, with the keyboard.
    fake.tell(Told::Pressed, cx);
    assert_eq!(fake.calls(), ["front"]);
    ws.update(cx, |ws, _| assert!(!ws.tray_hidden()));

    // The panel ends while it is hidden: back at once, but the keyboard stays where it is.
    fake.tell(Told::Chosen(Row::Hide), cx);
    fake.calls();
    fake.tell(Told::Here(false), cx);
    assert_eq!(fake.calls(), ["show"]);
    ws.update(cx, |ws, _| {
        assert!(!ws.tray_hidden() && ws.tray.refused);
        assert!(ws.tray_blocked().is_some());
    });

    // The same when the setting is turned off, and the icon goes.
    fake.tell(Told::Here(true), cx);
    fake.tell(Told::Chosen(Row::Hide), cx);
    fake.calls();
    ws.update(cx, |ws, cx| {
        ws.tray.on = false;
        ws.sync_tray(cx);
    });
    cx.run_until_parked();
    assert_eq!(fake.calls(), ["show"]);
    assert_eq!(fake.icons.get(), 0);

    // A desktop without such icons: said, and nothing else.
    fake.refuses.set(true);
    ws.update(cx, |ws, cx| {
        ws.tray.on = true;
        ws.sync_tray(cx);
        assert!(ws.tray.refused && ws.tray_blocked().is_some());
    });
}

#[test]
fn a_press_hides_what_is_in_front() {
    in_profile("workspace::tray_view::tests::a_press_hides_what_is_in_front_child");
}

#[gpui::test]
#[ignore = "run by a_press_hides_what_is_in_front with its own profile"]
fn a_press_hides_what_is_in_front_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 0);
    for (way, hide, show) in [
        (Way::Windows, vec!["hide"], vec!["front"]),
        (Way::Minimize, vec!["hide"], vec!["front"]),
        (
            Way::Program,
            vec!["hide program"],
            vec!["show program", "front"],
        ),
    ] {
        let fake = Fake::new(way);
        ws.update(cx, |ws, cx| {
            ws.tray_release();
            ws.tray.desk = fake.clone();
            ws.tray.on = true;
            ws.sync_tray(cx);
            ws.tray_active(WinId::MAIN, true);
        });
        fake.tell(Told::Here(true), cx);
        fake.tell(Told::Pressed, cx);
        assert_eq!(fake.calls(), hide, "{way:?}");
        ws.update(cx, |ws, _| {
            assert_eq!(ws.tray_hidden(), way == Way::Windows);
            ws.tray.front = false;
            ws.tray.lost = None;
        });
        fake.tell(Told::Pressed, cx);
        assert_eq!(fake.calls(), show, "{way:?}");
    }
}
