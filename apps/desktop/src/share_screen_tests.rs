//! Sharing the screen with a helper and windows that are only written down: the order of what is said, and who may press.

use super::*;
use gpui::{Entity, TestAppContext, VisualTestContext};
use myxterm_screen_share::pipe::{Held, Program};
use std::cell::{Cell, RefCell};
use std::net::{IpAddr, Ipv4Addr};

#[derive(Default)]
struct Fake {
    log: RefCell<Vec<String>>,
    news: RefCell<Vec<Update<Event>>>,
    notify: RefCell<Option<Notify>>,
    /// The bar can't be seen.
    blind: Cell<bool>,
    /// Why no run may start.
    not_alone: Cell<Option<&'static str>>,
    /// The walls saw another MyXterm; one didn't start.
    another: RefCell<Option<Notify>>,
    started: RefCell<Option<Notify>>,
    /// A window of ours that can't be hidden.
    seen: RefCell<Option<Notify>>,
    /// The releaser can't start.
    no_releaser: Cell<bool>,
    history: RefCell<Option<std::path::PathBuf>>,
    crowded: Cell<bool>,
    /// A window of ours is in the picture.
    bare: Cell<bool>,
}

struct Ends(Rc<Fake>);

impl Fake {
    fn log(&self, s: impl Into<String>) {
        self.log.borrow_mut().push(s.into());
    }

    fn took(&self) -> Vec<String> {
        std::mem::take(&mut *self.log.borrow_mut())
    }

    fn says(&self, u: Update<Event>, cx: &mut TestAppContext) {
        self.news.borrow_mut().push(u);
        if let Some(n) = &*self.notify.borrow() {
            n();
        }
        cx.run_until_parked();
    }

    fn event(&self, e: Event, cx: &mut TestAppContext) {
        self.says(Update::Event(e), cx);
    }
}

impl Link for Ends {
    fn send(&self, c: &Command) -> bool {
        self.0.log(format!("{c:?}"));
        true
    }
    fn poll(&self, out: &mut Vec<Update<Event>>) {
        out.append(&mut self.0.news.borrow_mut());
    }
    fn end(&self) {
        self.0.log("end");
    }
    fn kill(&self) {
        self.0.log("kill");
    }
}

impl Walls for Ends {
    fn bars(&self, _: &[Bar]) {}
    fn lock(&self, on: bool) {
        self.0.log(format!("lock {on}"));
    }
    fn look(&self) -> Look {
        Look {
            hidden: !self.0.bare.get(),
            bars: !self.0.blind.get(),
            alone: !self.0.crowded.get(),
        }
    }
}

impl Here for Ends {
    fn helper(&self, first: First, notify: Notify) -> Result<Rc<dyn Link>, String> {
        match first {
            First::Share(ours, plan, _) => {
                assert_eq!(ours.processes, [std::process::id()]);
                self.0.log(format!("share on {}", plan.port));
                *self.0.notify.borrow_mut() = Some(notify);
            }
            First::Release(_) if self.0.no_releaser.get() => return Err("no".into()),
            First::Release(_) => self.0.log("release"),
        }
        Ok(Rc::new(Ends(Rc::clone(&self.0))))
    }
    fn walls(&self, another: Notify, seen: Notify) -> Result<Rc<dyn Walls>, String> {
        self.0.log("walls");
        *self.0.another.borrow_mut() = Some(another);
        *self.0.seen.borrow_mut() = Some(seen);
        Ok(Rc::new(Ends(Rc::clone(&self.0))))
    }
    fn alone(&self, started: Notify) -> Result<Box<dyn Any>, String> {
        *self.0.started.borrow_mut() = Some(started);
        match self.0.not_alone.get() {
            Some(why) => Err(why.into()),
            None => Ok(Box::new(Alone(Rc::clone(&self.0)))),
        }
    }
    fn history(&self) -> Option<std::path::PathBuf> {
        self.0.history.borrow().clone()
    }
}

/// Says when others may start again.
struct Alone(Rc<Fake>);

impl Drop for Alone {
    fn drop(&mut self) {
        self.0.log("others may start");
    }
}

const GUEST: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);

fn started(cx: &mut TestAppContext) -> (Rc<Fake>, Entity<Share>) {
    cx.update(share_lock::watch_keys);
    let fake = Rc::new(Fake::default());
    let share = cx.new(|_| Share::with(Rc::new(Ends(Rc::clone(&fake)))));
    share.update(cx, Share::start);
    cx.run_until_parked();
    fake.event(Event::Listening(PORT), cx);
    (fake, share)
}

fn knocks(fake: &Fake, guest: u64, cx: &mut TestAppContext) {
    fake.event(Event::Used, cx);
    let knock = Event::Knock {
        guest,
        ip: GUEST,
        program: Program::new("ssh.exe"),
    };
    fake.event(knock, cx);
}

/// Somebody who looks.
fn with_guest(cx: &mut TestAppContext) -> (Rc<Fake>, Entity<Share>) {
    let (fake, share) = started(cx);
    knocks(&fake, 7, cx);
    share.update(cx, |s, cx| s.answer(7, true, cx));
    cx.run_until_parked();
    fake.took();
    (fake, share)
}

fn with_control(cx: &mut TestAppContext) -> (Rc<Fake>, Entity<Share>) {
    let (fake, share) = with_guest(cx);
    share.update(cx, |s, cx| s.give(7, cx));
    cx.run_until_parked();
    cx.executor().advance_clock(SOON * 2);
    cx.run_until_parked();
    (fake, share)
}

/// Until everything after a run is done.
fn all_over(cx: &mut TestAppContext) {
    for _ in 0..LETS_GO + 6 {
        cx.executor().advance_clock(SOON);
        cx.run_until_parked();
    }
}

fn bars(share: &Entity<Share>, cx: &mut TestAppContext) -> usize {
    share.read_with(cx, |s, _| s.bars.len())
}

#[gpui::test]
fn our_windows_are_hidden_before_anything_looks(cx: &mut TestAppContext) {
    let (fake, share) = started(cx);
    assert_eq!(fake.took(), ["walls", "share on 5901"]);
    assert_eq!(
        share.read_with(cx, |s, _| s.address()).as_deref(),
        Some("127.0.0.1:5901")
    );
    // Nobody there: no bar, and nothing runs.
    assert_eq!(bars(&share, cx), 0);
    assert!(share.read_with(cx, |s, _| s.next(Instant::now()).is_none()));
}

#[gpui::test]
fn a_person_presses_in_the_bar(cx: &mut TestAppContext) {
    let (fake, share) = started(cx);
    fake.took();
    knocks(&fake, 7, cx);
    assert!(share.read_with(cx, |s, _| s.password().is_none()));
    assert_eq!(bars(&share, cx), 1);
    assert_eq!(fake.took(), Vec::<String>::new());
    let bar = share.read_with(cx, |s, _| s.bars[0].0);
    let mut bar = VisualTestContext::from_window(bar.into(), cx);
    bar.run_until_parked();
    let press = |name: &'static str, cx: &mut VisualTestContext| {
        let at = cx.debug_bounds(name).expect(name).center();
        cx.simulate_click(at, gpui::Modifiers::none());
        cx.run_until_parked();
    };
    // The test's windows don't change their size by themselves.
    bar.simulate_resize(gpui::size(px(WIDTH), px(200.0)));
    bar.run_until_parked();
    // Where the connection comes from, and it fits.
    assert!(bar.debug_bounds("share-program").is_some());
    // Keys answer nothing, whatever button they reach.
    for _ in 0..4 {
        bar.simulate_keystrokes("tab enter space y");
        assert_eq!(fake.took(), Vec::<String>::new());
    }
    press("share-look", &mut bar);
    assert!(fake.took()[0].starts_with("Answer { guest: 7, look: true"));
    // Control is a second card.
    press("share-give-ask", &mut bar);
    assert!(!share_lock::on());
    press("share-give", &mut bar);
    assert!(share_lock::on());
    press("share-back", &mut bar);
    // It was taken back before the helper heard of it.
    bar.executor().advance_clock(SOON * 3);
    bar.run_until_parked();
    let log = fake.took();
    assert!(!log.iter().any(|l| l.contains("Control(Some")), "{log:?}");
    assert!(log.iter().any(|l| l == "Control(None)"), "{log:?}");
    press("share-end", &mut bar);
    assert!(fake.took().contains(&"end".to_string()));
}

#[gpui::test]
fn control_comes_after_the_walls_and_goes_before_them(cx: &mut TestAppContext) {
    let (fake, share) = with_control(cx);
    let log = fake.took();
    let at = |s: &str| log.iter().position(|l| l == s);
    assert!(
        at("lock true").unwrap() < at("Control(Some(7))").unwrap(),
        "{log:?}"
    );
    assert!(share_lock::on());
    share.update(cx, |s, cx| s.take_back(cx));
    cx.run_until_parked();
    assert!(fake.took().contains(&"Control(None)".to_string()));
    fake.event(Event::Closed, cx);
    cx.executor().advance_clock(SOON);
    cx.run_until_parked();
    // What was sent before may still be on its way.
    assert!(share_lock::on());
    assert!(!fake.took().contains(&"lock false".to_string()));
    std::thread::sleep(myxterm_screen_share::state::REST + Duration::from_millis(20));
    cx.executor().advance_clock(SOON * 2);
    cx.run_until_parked();
    assert!(!share_lock::on());
    assert!(fake.took().contains(&"lock false".to_string()));
    // Still watched.
    assert_eq!(bars(&share, cx), 1);
}

/// Taken back while the bars are still being looked for: nobody may switch our windows off after that.
#[gpui::test]
fn a_quick_take_back_leaves_no_wall(cx: &mut TestAppContext) {
    let (fake, share) = with_guest(cx);
    fake.blind.set(true);
    share.update(cx, |s, cx| s.give(7, cx));
    cx.run_until_parked();
    cx.executor().advance_clock(SOON);
    cx.run_until_parked();
    share.update(cx, |s, cx| s.take_back(cx));
    fake.event(Event::Closed, cx);
    std::thread::sleep(myxterm_screen_share::state::REST + Duration::from_millis(20));
    for _ in 0..TRIES + 2 {
        cx.executor().advance_clock(SOON);
        cx.run_until_parked();
    }
    let locks: Vec<_> = (fake.took().into_iter())
        .filter(|l| l.starts_with("lock"))
        .collect();
    assert_eq!(
        locks.last().map(String::as_str),
        Some("lock false"),
        "{locks:?}"
    );
    assert!(!share_lock::on());
}

#[gpui::test]
fn end_between_two_ports_is_the_end(cx: &mut TestAppContext) {
    let (fake, share) = started(cx);
    fake.took();
    fake.event(Event::Ended(End::PortTaken), cx);
    share.update(cx, |s, cx| s.end(cx));
    fake.says(Update::Exited(None), cx);
    cx.run_until_parked();
    assert!(!fake.took().iter().any(|l| l.starts_with("share on")));
    assert!(!share.read_with(cx, |s, _| s.running()));
}

#[gpui::test]
fn no_control_without_a_bar_that_is_seen(cx: &mut TestAppContext) {
    let (fake, share) = with_guest(cx);
    fake.blind.set(true);
    share.update(cx, |s, cx| s.give(7, cx));
    for _ in 0..TRIES + 2 {
        cx.run_until_parked();
        cx.executor().advance_clock(SOON);
    }
    cx.run_until_parked();
    let log = fake.took();
    assert!(!log.iter().any(|l| l.contains("Control(Some")), "{log:?}");
    // And no word that the app is alive: the helper covers the picture.
    assert!(!log.contains(&"Beat".to_string()), "{log:?}");
    assert!(share.read_with(cx, |s, _| s.note.is_some()));
}

#[gpui::test]
fn a_dead_helper_leaves_no_key_down_and_no_wall(cx: &mut TestAppContext) {
    let (fake, share) = with_control(cx);
    fake.event(
        Event::Held(Held {
            keys: vec![(0x1d, false)],
            ..Held::default()
        }),
        cx,
    );
    fake.took();
    fake.says(Update::Exited(Some("gone".into())), cx);
    assert!(fake.took().contains(&"release".to_string()));
    assert!(share_lock::on());
    cx.executor().advance_clock(SOON * 3);
    cx.run_until_parked();
    // The releaser hasn't ended yet, so our windows stay switched off.
    assert!(share_lock::on());
    fake.says(Update::Exited(None), cx);
    all_over(cx);
    assert!(!share_lock::on());
    assert!(!share_lock::sharing());
    let log = fake.took();
    assert!(log.contains(&"lock false".to_string()), "{log:?}");
    assert_eq!(bars(&share, cx), 0);
    assert!(!share.read_with(cx, |s, _| s.running()));
    assert!(cx.windows().is_empty());
    assert!(share.read_with(cx, |s, _| s.note.is_none()));
}

/// The person must know what to do about a key that nobody can let go.
#[gpui::test]
fn a_releaser_that_fails_is_said(cx: &mut TestAppContext) {
    for hangs in [true, false] {
        let (fake, share) = with_control(cx);
        fake.no_releaser.set(!hangs);
        fake.says(Update::Exited(Some("gone".into())), cx);
        all_over(cx);
        assert!(!share_lock::on());
        assert!(share.read_with(cx, |s, _| s.note.is_some() && !s.running()));
    }
}

/// The helper shows a new guest the picture after the first `Beat`. What it must not see is said before that.
#[gpui::test]
fn the_first_look_covers_before_it_shows(cx: &mut TestAppContext) {
    for (bare, crowded) in [(true, false), (false, true)] {
        let (fake, share) = started(cx);
        fake.bare.set(bare);
        fake.crowded.set(crowded);
        fake.took();
        knocks(&fake, 7, cx);
        share.update(cx, |s, cx| s.answer(7, true, cx));
        fake.event(Event::In(7), cx);
        for _ in 0..3 {
            cx.executor().advance_clock(LOOK);
            cx.run_until_parked();
        }
        let log = fake.took();
        let at = |s: &str| log.iter().position(|l| l == s);
        let cover = at("Secret(true)").unwrap_or_else(|| panic!("{log:?}"));
        assert!(
            cover < at("Beat").unwrap_or_else(|| panic!("{log:?}")),
            "{log:?}"
        );
        share.update(cx, Share::end);
        all_over(cx);
    }
}

/// From the Start menu nobody reads a line on stderr.
#[test]
fn a_refused_start_is_said() {
    let said = RefCell::new(Vec::new());
    say_refused(true, |t| said.borrow_mut().push(t.to_string()));
    assert!(said.borrow().is_empty());
    say_refused(false, |t| said.borrow_mut().push(t.to_string()));
    assert!(said.borrow()[0].contains("another MyXterm shares this screen"));
}

/// A new window that the system can't take out of the picture.
#[gpui::test]
fn a_window_that_is_seen_covers_the_picture_at_once(cx: &mut TestAppContext) {
    let (fake, share) = with_guest(cx);
    fake.seen.borrow().as_ref().unwrap()();
    cx.run_until_parked();
    assert!(fake.took().contains(&"Secret(true)".to_string()));
    for _ in 0..3 {
        cx.executor().advance_clock(LOOK);
        cx.run_until_parked();
    }
    assert!(fake.took().contains(&"Secret(false)".to_string()));
    assert!(share.read_with(cx, |s, _| !s.wants_cover()));
}

#[gpui::test]
fn a_secret_in_view_covers_the_picture(cx: &mut TestAppContext) {
    let (fake, share) = started(cx);
    fake.took();
    let page = share.clone();
    let window = cx.add_window(|_, _| Root(page));
    let mut w = VisualTestContext::from_window(window.into(), cx);
    w.run_until_parked();
    assert_eq!(fake.took(), ["Secret(true)"]);
    assert!(w.debug_bounds("share-secret").is_none());
    fake.event(Event::Covered, &mut w);
    assert!(w.debug_bounds("share-secret").is_some());
    share.update(&mut w, |s, cx| {
        s.show = false;
        cx.notify();
    });
    w.run_until_parked();
    assert_eq!(fake.took(), Vec::<String>::new());
    w.executor().advance_clock(GONE * 2);
    w.run_until_parked();
    assert_eq!(fake.took(), ["Secret(false)"]);
}

struct Root(Entity<Share>);

impl gpui::Render for Root {
    fn render(&mut self, _: &mut gpui::Window, _: &mut Context<Self>) -> impl IntoElement {
        share_lock::begin();
        gpui::div()
            .size_full()
            .child(self.0.clone())
            .children(share_lock::frame())
    }
}

/// Windows of another process, a second MyXterm or our X server: nothing here could hide them or keep a guest's keys
/// from them.
#[gpui::test]
fn not_beside_another_of_ours(cx: &mut TestAppContext) {
    let fake = Rc::new(Fake::default());
    fake.not_alone.set(Some("somebody is there"));
    let share = cx.new(|_| Share::with(Rc::new(Ends(Rc::clone(&fake)))));
    share.update(cx, Share::start);
    cx.run_until_parked();
    assert_eq!(fake.took(), Vec::<String>::new());
    assert!(share.read_with(cx, |s, _| s.error.is_some() && !s.running()));
}

/// Code review C1: one that doesn't know that it must not start, as an older version.
#[gpui::test]
fn another_myxterm_covers_the_picture_and_ends_control(cx: &mut TestAppContext) {
    let (fake, share) = with_control(cx);
    fake.took();
    fake.crowded.set(true);
    fake.another.borrow().as_ref().unwrap()();
    cx.run_until_parked();
    let log = fake.took();
    let at = |s: &str| log.iter().position(|l| l == s);
    assert!(
        at("Control(None)").unwrap() < at("Secret(true)").unwrap(),
        "{log:?}"
    );
    assert!(share.read_with(cx, |s, _| s.note.is_some() && !s.may_give()));
    fake.event(Event::Closed, cx);
    // As long as it is there.
    cx.executor().advance_clock(LOOK * 3);
    cx.run_until_parked();
    assert!(!fake.took().contains(&"Secret(false)".to_string()));
    fake.crowded.set(false);
    for _ in 0..3 {
        cx.executor().advance_clock(LOOK);
        cx.run_until_parked();
    }
    assert!(fake.took().contains(&"Secret(false)".to_string()));
    assert!(share.read_with(cx, |s, _| s.note.is_none()));
}

/// Also while nobody is in, when nothing else looks.
#[gpui::test]
fn another_myxterm_before_the_first_guest(cx: &mut TestAppContext) {
    let (fake, share) = started(cx);
    fake.took();
    fake.crowded.set(true);
    fake.another.borrow().as_ref().unwrap()();
    cx.run_until_parked();
    assert_eq!(fake.took(), ["Secret(true)"]);
    fake.crowded.set(false);
    for _ in 0..3 {
        cx.executor().advance_clock(LOOK);
        cx.run_until_parked();
    }
    assert!(fake.took().contains(&"Secret(false)".to_string()));
    // And nothing runs again.
    assert!(share.read_with(cx, |s, _| s.next(Instant::now()).is_none()));
}

#[gpui::test]
fn others_may_start_only_when_all_is_over(cx: &mut TestAppContext) {
    let (fake, share) = with_control(cx);
    fake.took();
    fake.started.borrow().as_ref().unwrap()();
    cx.run_until_parked();
    assert!(share.read_with(cx, |s, _| s.note.is_some()));
    fake.says(Update::Exited(Some("gone".into())), cx);
    assert!(!fake.took().contains(&"others may start".to_string()));
    all_over(cx);
    let log = fake.took();
    let at = |s: &str| log.iter().position(|l| l == s);
    assert!(
        at("lock false").unwrap() < at("others may start").unwrap(),
        "{log:?}"
    );
}

/// Every way to a window of MyXterm goes through `main`: there is no second place that would have to ask.
#[test]
fn a_start_asks_before_it_opens_or_reads_anything() {
    let main = include_str!("main.rs");
    let at = |s: &str| main.find(s).unwrap_or_else(|| panic!("{s}"));
    let ask = at("share_screen::shared_elsewhere()");
    assert!(at("handover::start(") < ask);
    for later in [
        "\n    crash_reports();",
        "updates::early_start()",
        "handover::begin(",
        "with_platform(",
    ] {
        assert!(ask < at(later), "{later}");
    }
}

/// Code review C2: the monitor that was shared is gone, and no other one takes its place.
#[gpui::test]
fn a_monitor_that_goes_away_ends_the_run(cx: &mut TestAppContext) {
    let (fake, share) = with_guest(cx);
    assert!(share.read_with(cx, |s, _| s.monitor.is_some()));
    fake.event(Event::Ended(End::NoScreen), cx);
    fake.says(Update::Exited(None), cx);
    all_over(cx);
    assert!(!fake.took().iter().any(|l| l.starts_with("share on")));
    assert!(share.read_with(cx, |s, _| s.error.is_some()
        && s.monitor.is_none()
        && !s.running()));
}

#[gpui::test]
fn control_is_gone_after_sleep(cx: &mut TestAppContext) {
    let (fake, share) = with_control(cx);
    assert!(fake.took().contains(&"Control(Some(7))".to_string()));
    let long_ago = Instant::now().checked_sub(SLEPT).expect("a time");
    share.update(cx, |s, _| s.run.as_mut().unwrap().looked = Some(long_ago));
    cx.executor().advance_clock(LOOK);
    cx.run_until_parked();
    let log = fake.took();
    assert!(log.contains(&"Control(None)".to_string()), "{log:?}");
    assert!(share.read_with(cx, |s, _| s.sharing().in_control().is_none()));
}

#[gpui::test]
fn a_taken_port_is_not_the_end(cx: &mut TestAppContext) {
    let (fake, share) = started(cx);
    fake.took();
    fake.event(Event::Ended(End::PortTaken), cx);
    fake.says(Update::Exited(None), cx);
    cx.run_until_parked();
    let log = fake.took();
    assert!(log.contains(&"share on 5902".to_string()), "{log:?}");
    assert!(share.read_with(cx, |s, _| s.running() && s.error.is_none()));
}

#[test]
fn tunnels_do_not_lead_to_the_door() {
    let at = |s: &str| s.parse().unwrap();
    for here in [
        "127.0.0.1:5901",
        "[::1]:5901",
        "[::ffff:127.0.0.1]:5901",
        "0.0.0.0:5901",
    ] {
        assert!(leads(at(here), Some(5901)), "{here}");
    }
    assert!(!leads(at("127.0.0.1:5902"), Some(5901)));
    assert!(!leads(at("192.0.2.1:5901"), Some(5901)));
    assert!(!leads(at("127.0.0.1:5901"), None));
}

/// Review M5: a guest is let in, and gets control, only by a press in the bar. No action, key, palette entry, link, script
/// or agent leads there.
#[test]
fn only_the_bar_lets_somebody_in() {
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut dirs = vec![src];
    let mut seen = 0;
    while let Some(d) = dirs.pop() {
        for f in std::fs::read_dir(d).unwrap() {
            let f = f.unwrap().path();
            if f.is_dir() {
                dirs.push(f);
                continue;
            }
            let name = f.file_name().unwrap().to_string_lossy().into_owned();
            if !name.ends_with(".rs") {
                continue;
            }
            let text = std::fs::read_to_string(&f).unwrap();
            seen += 1;
            if !name.starts_with("share_") {
                assert!(!text.contains("ShareBar"), "{name}");
                let page = matches!(name.as_str(), "servers_page.rs");
                assert!(page || !text.contains("share_screen::Share"), "{name}");
            }
            if name != "share_bar.rs" && name != "share_screen_tests.rs" {
                for call in ["s.give(", "s.answer("] {
                    assert!(
                        !(name.starts_with("share_") && text.contains(call)),
                        "{name}: {call}"
                    );
                }
            }
        }
    }
    assert!(seen > 100);
    let bar = include_str!("share_bar.rs");
    assert!(!bar.contains("on_action") && !bar.contains("key_context") && !bar.contains("on_key"));
}

#[gpui::test]
fn who_was_here_is_kept(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("screen-sharing.txt");
    std::fs::write(&file, "100\t160\t127.0.0.1\t0\t\n").unwrap();
    let fake = Rc::new(Fake::default());
    *fake.history.borrow_mut() = Some(file.clone());
    cx.update(share_lock::watch_keys);
    let share = cx.new(|_| Share::with(Rc::new(Ends(Rc::clone(&fake)))));
    share.update(cx, Share::start);
    cx.run_until_parked();
    fake.event(Event::Listening(PORT), cx);
    knocks(&fake, 7, cx);
    share.update(cx, |s, cx| s.answer(7, true, cx));
    cx.run_until_parked();
    let lines = || std::fs::read_to_string(&file).unwrap().lines().count();
    // While somebody is here, too: MyXterm may be ended.
    assert_eq!(lines(), 2);
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(text.ends_with("\tssh.exe\n"), "{text}");
    fake.event(Event::Left(7), cx);
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(text.starts_with("100\t160\t"), "{text}");
    assert!(!text.contains("\t-\t"), "{text}");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&file).unwrap().permissions().mode();
        assert_eq!(mode & 0o77, 0);
    }
    share.update(cx, |s, cx| {
        assert!(s.earlier(cx).is_some());
        s.clear_earlier(cx);
        assert!(s.earlier(cx).is_none());
    });
    cx.run_until_parked();
    assert_eq!(lines(), 0);
    share.update(cx, Share::end);
}

/// APP-110: behind MyXterm's lock control goes back, and nobody can let a guest in or give control. Looking goes on.
#[gpui::test]
fn the_app_lock_takes_control_back(cx: &mut TestAppContext) {
    use crate::workspace::app_lock::set_locked_for_test;
    let (fake, share) = with_control(cx);
    fake.took();
    set_locked_for_test(true);
    cx.update(share_lock::app_locked);
    cx.run_until_parked();
    assert!(fake.took().contains(&"Control(None)".to_string()));
    share.read_with(cx, |s, _| {
        assert!(s.sharing().in_control().is_none());
        assert_eq!(s.sharing().present().len(), 1);
        assert!(!s.may_give());
    });
    fake.event(Event::Closed, cx);
    std::thread::sleep(myxterm_screen_share::state::REST + Duration::from_millis(20));
    cx.executor().advance_clock(SOON * 2);
    cx.run_until_parked();
    // The walls are down again, so it is the lock alone that says no.
    assert!(!share_lock::on());
    share.update(cx, |s, cx| s.give(7, cx));
    assert!(share.read_with(cx, |s, _| s.sharing().in_control().is_none()));
    set_locked_for_test(false);
    assert!(share.read_with(cx, |s, _| s.may_give()));
}

#[gpui::test]
fn behind_the_app_lock_nobody_comes_in(cx: &mut TestAppContext) {
    use crate::workspace::app_lock::set_locked_for_test;
    let (fake, share) = started(cx);
    knocks(&fake, 7, cx);
    fake.took();
    set_locked_for_test(true);
    share.update(cx, |s, cx| s.answer(7, true, cx));
    assert_eq!(fake.took(), Vec::<String>::new());
    // No always works.
    share.update(cx, |s, cx| s.answer(7, false, cx));
    assert_eq!(fake.took().len(), 1);
    set_locked_for_test(false);
}

/// Code review of 2 January 2027, M3: an input method (ibus, fcitx) writes into the field that has the keyboard, and
/// no keystroke comes before it. What GPUI calls for it is called here.
#[gpui::test]
fn text_of_an_input_method_reaches_no_field(cx: &mut TestAppContext) {
    use crate::text_input::TextInput;
    use gpui::{ElementInputHandler, Focusable as _, InputHandler as _};
    let (fake, share) = with_control(cx);
    let (field, w) = cx.add_window_view(|_, cx| TextInput::new("", "", cx));
    let own = field.read_with(w, |f, cx| f.focus_handle(cx));
    w.update(|window, cx| window.focus(&own, cx));
    let writes = |w: &mut VisualTestContext| {
        w.update(|window, cx| {
            let at = Bounds::default();
            let field = ElementInputHandler::new(at, field.clone());
            let mut h = myxterm_ui_scale::ScaledInputHandler(field);
            h.replace_text_in_range(None, "reboot", window, cx);
            h.replace_and_mark_text_in_range(None, "x", None, window, cx);
        });
        w.run_until_parked();
        field.read_with(w, |f, _| f.text())
    };
    assert!(share_lock::on());
    assert_eq!(writes(w), "");
    share.update(w, |s, cx| s.take_back(cx));
    w.run_until_parked();
    assert_eq!(writes(w), "", "what was sent before may still come");
    fake.event(Event::Closed, w);
    std::thread::sleep(myxterm_screen_share::state::REST + Duration::from_millis(20));
    w.executor().advance_clock(SOON * 2);
    w.run_until_parked();
    assert!(!share_lock::on());
    // The field never lost the keyboard, so the person goes on where he was.
    assert!(w.update(|window, _| own.is_focused(window)));
    assert_eq!(writes(w), "rebootx");
}

/// The same code review, S1: when nobody tells of the lock, the page says so for as long as the screen is shared.
#[gpui::test]
fn a_lock_that_is_not_told_is_said(cx: &mut TestAppContext) {
    let (fake, share) = started(cx);
    let (_, w) = cx.add_window_view(|_, _| Root(share.clone()));
    w.simulate_resize(gpui::size(px(700.0), px(900.0)));
    w.run_until_parked();
    assert!(w.debug_bounds("share-lock-unknown").is_none());
    fake.event(Event::LockUnknown, w);
    w.run_until_parked();
    assert!(w.debug_bounds("share-lock-unknown").is_some());
}
