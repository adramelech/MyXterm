//! The script: it changes the window, types, looks at the screen and writes down what it finds.

use crate::{
    page::{self, Page},
    server::{self, Hits},
    view::*,
    win::{self, MAGENTA, near},
};
use gpui::{
    AnyWindowHandle, App, AppContext as _, AsyncApp, Bounds, Entity, Focusable as _, KeyBinding,
    TitlebarOptions, WindowBounds, WindowOptions, point, px, size,
};
use std::{
    cell::RefCell,
    io::Write,
    path::{Path, PathBuf},
    rc::Rc,
    time::{Duration, Instant},
};
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use windows::Win32::{
    Foundation::{HWND, POINT, RECT},
    Graphics::Gdi::ClientToScreen,
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};
use windows::core::Interface as _;

const GREEN: [u8; 3] = [0x00, 0xc8, 0x53];
const BLUE: [u8; 3] = [0x29, 0x62, 0xff];
const RED: [u8; 3] = [0xff, 0x17, 0x44];

/// The width of the list beside the page.
const PANEL: f32 = 200.;

type Env = ICoreWebView2Environment;

struct Run {
    cx: AsyncApp,
    window: AnyWindowHandle,
    view: Entity<View>,
    hwnd: HWND,
    marker: HWND,
    hits: Hits,
    port: u16,
    out: RefCell<std::fs::File>,
    failed: RefCell<Vec<String>>,
    /// Before every name: under what the checks run.
    under: RefCell<String>,
}

pub fn main() {
    let wanted: Vec<String> = std::env::args().skip(1).collect();
    let wants = move |s: &str| wanted.iter().any(|w| w == s);
    // As the app will: nobody outside decides how the engine starts.
    for (name, _) in std::env::vars_os() {
        let n = name.to_string_lossy().to_uppercase();
        if n.starts_with("WEBVIEW2_") || n.starts_with("COREWEBVIEW2_") {
            // SAFETY: before the first thread.
            unsafe { std::env::remove_var(&name) };
        }
    }
    std::panic::set_hook(Box::new(|p| {
        let _ = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open("results.txt")
            .and_then(|mut f| writeln!(f, "FAIL panic: {p}"));
    }));
    gpui_platform::application().run(move |cx: &mut App| {
        cx.bind_keys([
            KeyBinding::new("ctrl-shift-p", Reserved, None),
            KeyBinding::new("ctrl-b x", Leader, None),
        ]);
        let mut view = None;
        let window = cx
            .open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds {
                        origin: point(px(40.), px(40.)),
                        size: size(px(900.), px(600.)),
                    })),
                    titlebar: Some(TitlebarOptions {
                        title: Some("web-spike".into()),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                |window, cx| {
                    let v = cx.new(View::new);
                    window.focus(&v.read(cx).focus.clone(), cx);
                    view = Some(v.clone());
                    v
                },
            )
            .expect("a window");
        cx.activate(true);
        let view = view.expect("the view");
        let hwnd = window
            .update(cx, |_, window, _| {
                use raw_window_handle::{HasWindowHandle, RawWindowHandle};
                match HasWindowHandle::window_handle(window).map(|h| h.as_raw()) {
                    Ok(RawWindowHandle::Win32(h)) => HWND(h.hwnd.get() as _),
                    _ => HWND::default(),
                }
            })
            .unwrap_or_default();
        let hits = Hits::default();
        let port = server::http(&hits);
        let window: AnyWindowHandle = window.into();
        cx.spawn(async move |cx| {
            let r = Run {
                cx: cx.clone(),
                window,
                view,
                hwnd,
                marker: win::marker(RECT {
                    left: 0,
                    top: 0,
                    right: 2400,
                    bottom: 1600,
                }),
                hits,
                port,
                out: RefCell::new(
                    std::fs::OpenOptions::new()
                        .create(true)
                        .append(true)
                        .open("results.txt")
                        .expect("results.txt"),
                ),
                failed: RefCell::default(),
                under: RefCell::default(),
            };
            r.wait(800).await;
            r.info("runtime", format!("{:?}", page::runtime()));
            r.info(
                "system",
                format!(
                    "{:?} scale {}",
                    std::env::var("COMPUTERNAME").is_ok(),
                    r.scale()
                ),
            );
            r.front().await;
            if wants("tree") {
                r.tree().await;
            }
            if wants("focus") {
                r.focus().await;
            }
            if wants("rules") {
                r.rules().await;
            }
            if wants("more") {
                r.more().await;
            }
            if wants("ime") {
                r.ime().await;
            }
            if wants("scale") {
                r.scales().await;
            }
            if wants("quiet") {
                r.quiet().await;
            }
            if wants("policy") {
                r.accounts("-policy").await;
            }
            if wants("numbers") {
                r.numbers().await;
            }
            if wants("show") {
                r.show().await;
            }
            let failed = r.failed.borrow().join(", ");
            r.info("end", format!("failed: [{failed}]"));
            std::process::exit(i32::from(!failed.is_empty()));
        })
        .detach();
    });
}

impl Run {
    async fn wait(&self, ms: u64) {
        self.cx
            .background_executor()
            .timer(Duration::from_millis(ms))
            .await;
    }
    /// Waits until `f` is true; how long it took.
    async fn until(&self, ms: u64, mut f: impl FnMut() -> bool) -> Option<u128> {
        let start = Instant::now();
        while start.elapsed() < Duration::from_millis(ms) {
            if f() {
                return Some(start.elapsed().as_millis());
            }
            self.wait(20).await;
        }
        None
    }
    fn line(&self, l: String) {
        println!("{l}");
        let _ = writeln!(self.out.borrow_mut(), "{l}");
    }
    fn info(&self, name: &str, detail: impl std::fmt::Display) {
        let under = self.under.borrow().clone();
        self.line(format!("INFO {under}{name}: {detail}"));
    }
    fn check(&self, name: &str, ok: bool, detail: impl std::fmt::Display) {
        let under = self.under.borrow().clone();
        self.line(format!(
            "{} {under}{name}: {detail}",
            if ok { "PASS" } else { "FAIL" }
        ));
        if !ok {
            self.failed.borrow_mut().push(format!("{under}{name}"));
        }
    }
    fn change<T>(
        &self,
        f: impl FnOnce(&mut View, &mut gpui::Window, &mut gpui::Context<View>) -> T,
    ) -> T {
        let view = self.view.clone();
        self.window
            .update(&mut self.cx.clone(), |_, window, cx| {
                view.update(cx, |v, cx| {
                    cx.notify();
                    f(v, window, cx)
                })
            })
            .expect("the window")
    }
    fn scale(&self) -> f32 {
        self.change(|_, w, _| w.scale_factor())
    }
    /// A point of the window (GPUI's units) on the screen.
    fn at(&self, x: f32, y: f32) -> (i32, i32) {
        let s = self.scale();
        let mut p = POINT {
            x: (x * s).round() as i32,
            y: (y * s).round() as i32,
        };
        unsafe {
            let _ = ClientToScreen(self.hwnd, &mut p);
        }
        (p.x, p.y)
    }
    fn colour(&self, x: f32, y: f32) -> [u8; 3] {
        let (x, y) = self.at(x, y);
        win::pixel(x, y)
    }
    fn inner(&self) -> RECT {
        let mut r = RECT::default();
        unsafe {
            let _ = GetClientRect(self.hwnd, &mut r);
        }
        let (left, top) = self.at(0., 0.);
        RECT {
            left,
            top,
            right: left + r.right,
            bottom: top + r.bottom,
        }
    }
    fn picture(&self, name: &str) {
        let mut r = self.inner();
        r.left -= 20;
        r.top -= 40;
        r.right += 20;
        r.bottom += 20;
        r.left = r.left.max(0);
        r.top = r.top.max(0);
        if let Some(i) = win::screen(r) {
            let under = self.under.borrow().replace(' ', "-");
            let _ = i.save(format!("{under}{name}.png"));
        }
    }
    /// Our window in front and active, the marker directly behind it.
    async fn front(&self) {
        unsafe {
            let _ = SetForegroundWindow(self.hwnd);
        }
        self.wait(200).await;
        let (x, y) = self.at(50., STRIP + 300.);
        win::point_at(x, y);
        win::button(true);
        win::button(false);
        self.wait(200).await;
        win::put_behind(self.marker, self.hwnd);
        self.wait(200).await;
        let front = unsafe { GetForegroundWindow() } == self.hwnd;
        self.info(
            "front",
            format!(
                "ours {front}, keyboard {:?}, layout {:?}",
                win::keyboard_owner(),
                unsafe { GetKeyboardLayout(0) }
            ),
        );
    }
    fn url(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}{path}", self.port)
    }
    async fn env(&self, folder: &Path, arguments: &str) -> Option<Env> {
        let made = page::environment(folder, arguments);
        let took = self.until(30_000, || made.borrow().is_some()).await;
        let r = made.borrow_mut().take();
        match r {
            Some(Ok(e)) => {
                self.info(
                    "environment",
                    format!("{} ms, arguments {arguments:?}", took.unwrap_or(0)),
                );
                Some(e)
            }
            r => {
                self.check("environment", false, format!("{:?}", r.map(|r| r.err())));
                None
            }
        }
    }
    fn folder(name: &str) -> PathBuf {
        let f = std::env::current_dir()
            .unwrap_or_default()
            .join("browser")
            .join(name);
        let _ = std::fs::create_dir_all(&f);
        f
    }
    async fn page(&self, env: &Env, profile: &str, private: bool, first: &str) -> Option<Rc<Page>> {
        let window = self.window;
        let cx = self.cx.clone();
        let waits = Box::new(move || {
            window
                .update(&mut cx.clone(), |_, w, _| w.has_pending_keystrokes())
                .unwrap_or(false)
        });
        let p = match Page::new(env, self.hwnd, profile, private, first.to_owned(), waits) {
            Ok(p) => p,
            Err(e) => {
                self.check("page", false, e);
                return None;
            }
        };
        let added = self.change(|v, w, cx| v.add(p.clone(), w, cx));
        if !added {
            self.check("page", false, "GPUI attaches no native view");
            return None;
        }
        Some(p)
    }
    async fn loaded(&self, p: &Rc<Page>, n: usize) -> bool {
        self.until(20_000, || p.heard("loaded") >= n)
            .await
            .is_some()
    }
    /// Takes the page out of the window and ends it.
    fn drop_page(&self, p: &Rc<Page>) {
        self.change(|v, _, _| v.slots.retain(|s| !Rc::ptr_eq(&s.page, p)));
        p.close();
    }
    fn panel_focus(&self) {
        self.change(|v, w, cx| {
            let f = v.focus.clone();
            w.focus(&f, cx);
        });
    }
    fn keys(&self) -> Vec<String> {
        self.change(|v, _, _| std::mem::take(&mut v.keys))
    }
    fn actions(&self) -> Vec<&'static str> {
        self.change(|v, _, _| std::mem::take(&mut v.actions))
    }
    fn client(&self) -> (f32, f32) {
        let s = self.scale();
        let r = self.inner();
        ((r.right - r.left) as f32 / s, (r.bottom - r.top) as f32 / s)
    }

    // ------------------------------------------------------------------------------------------------------ 1. tree

    async fn tree(&self) {
        let Some(env) = self.env(&Self::folder("tree"), "").await else {
            return;
        };
        let (w, h) = self.client();
        let mid = |from: f32, to: f32| (from + to) / 2.;
        let watch = win::Watch::start(self.inner(), "start");
        self.check(
            "tree.window",
            near(self.colour(w - 30., 20.), STRIP_COLOUR),
            format!("{:x?}", self.colour(w - 30., 20.)),
        );
        let start = Instant::now();
        let Some(p) = self.page(&env, "a", true, &self.url("/slow")).await else {
            return;
        };
        self.wait(500).await;
        let c = self.colour(mid(200., w), h / 2.);
        self.check(
            "tree.before-the-first-picture",
            near(c, WAITING),
            format!("{c:x?}"),
        );
        let loaded = self.loaded(&p, 1).await;
        let (x, y) = (mid(200., w), h / 2.);
        let green = self.until(5_000, || near(self.colour(x, y), GREEN)).await;
        self.picture("tree-page");
        self.check(
            "tree.page",
            loaded && green.is_some(),
            format!(
                "{} ms after its creation began (1500 are the server's); {:?}",
                start.elapsed().as_millis(),
                p.said.borrow()
            ),
        );
        let edges = [
            (201., STRIP + 1.),
            (w - 2., STRIP + 1.),
            (201., h - 2.),
            (w - 2., h - 2.),
        ]
        .map(|(x, y)| self.colour(x, y));
        self.check(
            "tree.edges",
            edges.iter().all(|c| near(*c, GREEN)),
            format!("{edges:x?}"),
        );

        self.change(|v, _, _| v.menu = true);
        self.wait(300).await;
        let on = self.colour(200. + MENU[0] + 80., MENU[1] + 60.);
        let beside = self.colour(200. + MENU[0] + MENU[2] + 20., MENU[1] + 60.);
        self.picture("tree-menu");
        self.check(
            "tree.menu-over-page",
            near(on, MENU_COLOUR) && near(beside, GREEN),
            format!("menu {on:x?}, beside {beside:x?}"),
        );
        self.change(|v, _, _| v.menu = false);

        for i in 0..120 {
            let k = (i as f32 / 120. * std::f32::consts::TAU).sin();
            self.change(|v, _, _| v.panel = 300. + 150. * k);
            self.wait(16).await;
        }
        self.change(|v, _, _| v.panel = 200.);
        let (seen, all) = watch.end();
        self.check(
            "tree.no-see-through",
            seen == 0,
            format!("{seen} of {all} pictures"),
        );

        let watch = win::Watch::start(
            RECT {
                left: self.inner().left + 10,
                top: self.inner().top + 10,
                right: self.inner().left + 500,
                // Inside the window at its smallest: 400 high with its title bar.
                bottom: self.inner().top + 300,
            },
            "resize",
        );
        for i in 0..80 {
            let d = if i < 40 { i } else { 80 - i } * 6;
            unsafe {
                let _ = SetWindowPos(
                    self.hwnd,
                    None,
                    0,
                    0,
                    900 - d,
                    640 - d,
                    SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            self.wait(16).await;
        }
        let (seen, all) = watch.end();
        self.check(
            "tree.no-see-through-while-the-window-resizes",
            seen == 0,
            format!("{seen} of {all} pictures"),
        );
        self.wait(300).await;

        let Some(b) = self.page(&env, "b", true, &self.url("/blue")).await else {
            return;
        };
        self.loaded(&b, 1).await;
        self.wait(500).await;
        let (w, h) = self.client();
        let half = mid(200., w);
        let two = [
            self.colour(mid(200., half), h / 2.),
            self.colour(mid(half, w), h / 2.),
        ];
        self.picture("tree-split");
        self.check(
            "tree.two-pages",
            near(two[0], GREEN) && near(two[1], BLUE),
            format!("{two:x?}"),
        );

        let visuals = p.heard("visual");
        gpui_windows::lose_device(self.hwnd.0 as isize);
        let again = self.until(8_000, || p.heard("visual") > visuals).await;
        self.wait(1_000).await;
        let after = [
            self.colour(mid(200., half), h / 2.),
            self.colour(mid(half, w), h / 2.),
            self.colour(w - 30., 20.),
        ];
        self.picture("tree-device-lost");
        self.check(
            "tree.device-lost",
            again.is_some()
                && near(after[0], GREEN)
                && near(after[1], BLUE)
                && near(after[2], STRIP_COLOUR),
            format!("new visuals after {again:?} ms, {after:x?}"),
        );

        let watch = win::Watch::start(self.inner(), "tabs");
        for i in 0..20 {
            self.change(|v, _, _| {
                v.slots[0].shown = i % 2 == 1;
                v.slots[1].shown = i % 4 < 2;
            });
            self.wait(120).await;
        }
        self.change(|v, _, _| v.slots.iter_mut().for_each(|s| s.shown = false));
        self.wait(300).await;
        let (seen, all) = watch.end();
        // With no page in the window its lower right is empty, and GPUI fills an opaque window.
        self.check(
            "tree.no-see-through-while-tabs-change",
            seen == 0,
            format!("{seen} of {all} pictures"),
        );
        self.change(|v, _, _| v.slots[0].shown = true);
        self.wait(500).await;
        let c = self.colour(mid(200., w), h / 2.);
        self.check("tree.back-from-hidden", near(c, GREEN), format!("{c:x?}"));
        self.drop_page(&b);

        // The engine's own list window must stand at its field.
        p.go(&self.url("/select"));
        self.loaded(&p, 2).await;
        self.wait(500).await;
        let before = win::windows();
        let (x, y) = self.at(200. + 100., STRIP + 32.);
        win::point_at(x, y);
        win::button(true);
        win::button(false);
        self.wait(1_200).await;
        let new: Vec<_> = win::windows()
            .into_iter()
            .filter(|w| before.iter().all(|b| b.0 != w.0))
            .map(|(_, class, _, r, _)| {
                (
                    class,
                    r.left - x,
                    r.top - y,
                    r.right - r.left,
                    r.bottom - r.top,
                )
            })
            .collect();
        let list = self.colour(200. + 60., STRIP + 32. + 40.);
        self.picture("tree-select");
        self.check(
            "tree.list-at-its-field",
            near(list, MENU_COLOUR) || new.iter().any(|n| n.1.abs() < 140 && n.2.abs() < 60),
            format!("windows (from the click) {new:?}, colour below the field {list:x?}"),
        );
        win::press(VK_ESCAPE);
        self.wait(200).await;
        self.drop_page(&p);
        self.wait(300).await;
        self.info("tree.events", format!("{:?}", p.said.borrow()));
    }

    // ----------------------------------------------------------------------------------------------------- 2. focus

    async fn focus(&self) {
        let Some(env) = self.env(&Self::folder("focus"), "").await else {
            return;
        };
        self.front().await;
        self.panel_focus();
        self.keys();
        self.hits.clear();
        let hwnd = self.hwnd.0 as isize;
        let Some(p) = self.page(&env, "a", true, &self.url("/field")).await else {
            return;
        };
        // Typed the whole time the page is made, loads and calls focus().
        let mut owners = std::collections::BTreeSet::new();
        for _ in 0..60 {
            win::typed("a");
            self.wait(50).await;
            let (h, class) = win::keyboard_owner();
            if h != hwnd {
                owners.insert(class);
            }
        }
        self.loaded(&p, 1).await;
        self.wait(800).await;
        let ours = self.keys().len();
        let theirs = self.hits.events("key").len();
        let back = gpui_windows::keyboard_taken_back(hwnd);
        self.check("focus.creation-and-autofocus", ours == 60 && theirs == 0, format!("panel got {ours} of 60 keys, page {theirs}; taken back {back} times; others seen with the keyboard: {owners:?}"));

        p.go(&self.url("/field?2"));
        for _ in 0..40 {
            win::typed("b");
            self.wait(40).await;
        }
        self.loaded(&p, 2).await;
        self.wait(500).await;
        let (ours, theirs) = (self.keys().len(), self.hits.events("key").len());
        self.check(
            "focus.navigation",
            ours == 40 && theirs == 0,
            format!(
                "panel got {ours} of 40 keys, page {theirs}; taken back {} times",
                gpui_windows::keyboard_taken_back(hwnd)
            ),
        );

        self.hits.clear();
        let (x, y) = self.at(200. + 100., STRIP + 32.);
        win::point_at(x, y);
        self.wait(100).await;
        win::button(true);
        win::button(false);
        self.wait(500).await;
        win::typed("def");
        self.wait(600).await;
        let text = self.hits.events("text");
        let down = self.hits.events("down");
        let focused = self.change(|v, w, cx| v.slots[0].native.focus_handle(cx).is_focused(w));
        self.picture("focus-field");
        self.check("focus.click-and-type", text.last().is_some_and(|t| t == "def") && self.keys().is_empty() && focused, format!("text {text:?}, press at {down:?} (100,32 expected), GPUI's focus on the page {focused}, keyboard {:?}", win::keyboard_owner()));
        self.check(
            "focus.press-position",
            down.first()
                .is_some_and(|d| d == "100%2C32" || d == "100,32"),
            format!("{down:?}"),
        );
        win::wheel(-1);
        self.wait(400).await;
        self.check(
            "focus.wheel",
            self.hits.events("wheel") == ["1"],
            format!("{:?}", self.hits.events("wheel")),
        );

        self.hits.clear();
        self.actions();
        win::chord(&[VK_CONTROL, VK_SHIFT], "p", "");
        self.wait(400).await;
        let a = self.actions();
        let keys = self.hits.events("key");
        self.check(
            "focus.reserved",
            a == ["reserved"] && !keys.iter().any(|k| k.eq_ignore_ascii_case("ctrl-p")),
            format!("app {a:?}, page {keys:?}"),
        );

        // The leader's second key, typed with no pause at all, and what is typed after it.
        self.hits.clear();
        win::chord(&[VK_CONTROL], "b", "xyz");
        self.wait(800).await;
        let a = self.actions();
        let (page, panel) = (self.hits.events("key"), self.keys());
        self.check(
            "focus.leader-typed-fast",
            a == ["leader"] && !page.iter().any(|k| k == "x"),
            format!("app {a:?}, page {page:?}, panel {panel:?}"),
        );
        self.check(
            "focus.after-leader",
            page.ends_with(&["y".into(), "z".into()]),
            format!("page {page:?}"),
        );
        self.hits.clear();
        win::chord(&[VK_CONTROL], "b", "");
        self.wait(150).await;
        win::typed("x");
        self.wait(150).await;
        win::typed("q");
        self.wait(500).await;
        let (a, page) = (self.actions(), self.hits.events("key"));
        self.check(
            "focus.leader-typed-slowly",
            a == ["leader"]
                && page.last().is_some_and(|k| k == "q")
                && !page.iter().any(|k| k == "x"),
            format!("app {a:?}, page {page:?}"),
        );
        self.hits.clear();
        win::chord(&[VK_CONTROL], "b", "");
        self.wait(1_600).await;
        win::typed("r");
        self.wait(500).await;
        let page = self.hits.events("key");
        self.check(
            "focus.leader-given-up",
            page.last().is_some_and(|k| k == "r"),
            format!("page {page:?}"),
        );

        // Another program in front and back.
        unsafe {
            let _ = SetForegroundWindow(self.marker);
        }
        self.wait(400).await;
        unsafe {
            let _ = SetForegroundWindow(self.hwnd);
        }
        self.wait(500).await;
        self.hits.clear();
        win::typed("s");
        self.wait(400).await;
        self.check(
            "focus.back-to-the-window",
            self.hits.events("key") == ["s"],
            format!(
                "page {:?}, keyboard {:?}",
                self.hits.events("key"),
                win::keyboard_owner()
            ),
        );

        // Locked: the page is out of the tree, and nothing reaches it.
        self.hits.clear();
        self.change(|v, _, _| v.slots[0].shown = false);
        self.panel_focus();
        self.wait(300).await;
        self.keys();
        win::typed("t");
        win::point_at(x, y);
        win::button(true);
        win::button(false);
        win::wheel(-1);
        win::typed("u");
        self.wait(500).await;
        let page: Vec<_> = self
            .hits
            .all()
            .iter()
            .map(|h| h.path.clone())
            .filter(|p| !p.contains("blur"))
            .collect();
        self.check(
            "focus.locked",
            page.is_empty() && self.keys() == ["t", "u"],
            format!("page {page:?}"),
        );
        self.change(|v, _, _| v.slots[0].shown = true);
        self.wait(500).await;
        win::typed("v");
        self.wait(300).await;
        self.check(
            "focus.shown-again-takes-nothing",
            self.keys() == ["v"] && self.hits.events("key").is_empty(),
            format!("page {:?}", self.hits.events("key")),
        );
        self.info("focus.events", format!("{:?}", p.said.borrow()));
        self.drop_page(&p);
        self.wait(300).await;
    }

    // ----------------------------------------------------------------------------------------------------- 3. rules

    /// Servers that ask for an account: does Windows' own go to them without a question? `with`: what else is set up.
    async fn accounts(&self, with: &str) {
        for (name, private, arguments) in [
            ("private", true, ""),
            ("private-switch", true, "--auth-schemes=basic,digest"),
            ("regular", false, ""),
            ("regular-switch", false, "--auth-schemes=basic,digest"),
        ] {
            let Some(env) = self
                .env(&Self::folder(&format!("auth{with}-{name}")), arguments)
                .await
            else {
                continue;
            };
            for path in ["/ntlm", "/negotiate", "/basic"] {
                // By name, too: a name without a dot is "intranet", where Windows signs in by itself.
                for host in ["127.0.0.1", "localhost"] {
                    self.hits.clear();
                    let url = format!("http://{host}:{}{path}", self.port);
                    let Some(p) = self.page(&env, "a", private, &url).await else {
                        continue;
                    };
                    self.until(8_000, || p.heard("loaded") > 0).await;
                    self.wait(300).await;
                    let sent: Vec<String> = self
                        .hits
                        .all()
                        .iter()
                        .flat_map(|h| {
                            h.head
                                .lines()
                                .filter(|l| l.to_ascii_lowercase().starts_with("authorization"))
                                .map(|l| l.chars().take(40).collect::<String>())
                                .collect::<Vec<_>>()
                        })
                        .collect();
                    let asked: Vec<String> = p
                        .said
                        .borrow()
                        .iter()
                        .filter(|s| s.starts_with("signin"))
                        .cloned()
                        .collect();
                    let detail = format!("sent by itself {sent:?}, asked {asked:?}");
                    let name = format!("rules.account{with}.{name}{path}@{host}");
                    if private {
                        self.check(&name, sent.is_empty(), detail);
                    } else {
                        self.info(&name, detail);
                    }
                    self.drop_page(&p);
                }
            }
        }
    }

    async fn rules(&self) {
        self.accounts("").await;

        let folder = Self::folder("storage");
        let Some(env) = self.env(&folder, "").await else {
            return;
        };
        let Some(a) = self.page(&env, "one", true, &self.url("/cookie")).await else {
            return;
        };
        self.loaded(&a, 1).await;
        self.hits.clear();
        let Some(b) = self.page(&env, "two", true, &self.url("/seecookie")).await else {
            return;
        };
        self.loaded(&b, 1).await;
        self.wait(500).await;
        let sees = |hits: &Hits| {
            let cookie = hits
                .all()
                .iter()
                .any(|h| h.path == "/seecookie" && h.head.contains("mxspikecanary"));
            (cookie, hits.events("storage"))
        };
        let s = sees(&self.hits);
        self.check(
            "rules.two-private-profiles",
            s == (false, vec!["none".to_owned()]),
            format!("cookie, storage: {s:?}"),
        );
        self.hits.clear();
        let Some(c) = self.page(&env, "one", true, &self.url("/seecookie")).await else {
            return;
        };
        self.loaded(&c, 1).await;
        self.wait(500).await;
        self.info(
            "rules.same-profile-name",
            format!("cookie, storage: {:?}", sees(&self.hits)),
        );

        a.go(&self.url("/links"));
        let before = win::windows();
        self.until(6_000, || self.hits.events("after").len() == 1)
            .await;
        self.wait(1_000).await;
        let new: Vec<_> = win::windows()
            .into_iter()
            .filter(|w| before.iter().all(|b| b.0 != w.0))
            .map(|w| (w.1, w.2))
            .collect();
        self.picture("rules-print");
        let said = a.said.borrow().clone();
        let has = |k: &str| said.iter().any(|s| s.starts_with(k));
        self.info("rules.address-without-a-program", format!("{said:?}"));
        self.check(
            "rules.address-without-a-program-is-seen",
            has("leaves: ssh:") || has("program: ssh:"),
            "",
        );
        self.check("rules.new-window", has("window:"), "");
        self.check("rules.script-dialog", has("dialog:"), "");
        self.check(
            "rules.print",
            new.is_empty(),
            format!("windows that came {new:?}"),
        );
        #[cfg(feature = "tls")]
        self.certificates(&env).await;

        let pid = a.browser_process();
        for p in [&a, &b, &c] {
            self.drop_page(p);
        }
        drop((a, b, c, env));
        let gone = self.until(20_000, || win::cost(pid).is_none()).await;
        self.check(
            "rules.process-ends",
            gone.is_some(),
            format!("{gone:?} ms after the last page closed"),
        );
        let mut found = Vec::new();
        let mut files = 0;
        look_for(&folder, b"mxspikecanary", &mut files, &mut found);
        self.check(
            "rules.nothing-on-the-disk",
            found.is_empty(),
            format!("{files} files, with the canary: {found:?}"),
        );
        let removed = std::fs::remove_dir_all(&folder);
        self.check(
            "rules.folder-can-go",
            removed.is_ok(),
            format!("{removed:?}"),
        );
    }

    /// Same certificate, two ports: what the engine remembers, and what clearing does.
    #[cfg(feature = "tls")]
    async fn certificates(&self, env: &Env) {
        let (one, two) = server::https_pair(&self.hits);
        let url = |p: u16| format!("https://127.0.0.1:{p}/green");
        let Some(p) = self.page(env, "tls", true, &url(one)).await else {
            return;
        };
        let certs = |p: &Rc<Page>| p.heard("certificate");
        self.loaded(&p, 1).await;
        self.wait(300).await;
        let first = p
            .said
            .borrow()
            .iter()
            .filter(|s| s.starts_with("cert") || s.starts_with("loaded"))
            .cloned()
            .collect::<Vec<_>>();
        self.check(
            "rules.certificate-refused",
            certs(&p) > 0 && self.hits.all().iter().all(|h| h.port != one),
            format!("{first:?}"),
        );
        p.trust.set(page::Trust::Port(one));
        let n = p.heard("loaded");
        p.go(&url(one));
        self.loaded(&p, n + 1).await;
        self.wait(300).await;
        let served = |port: u16| {
            self.hits
                .all()
                .iter()
                .filter(|h| h.port == port && h.path == "/green")
                .count()
        };
        self.check(
            "rules.certificate-trusted",
            served(one) > 0,
            format!("served {}", served(one)),
        );
        let (events, n) = (certs(&p), p.heard("loaded"));
        p.go(&url(two));
        self.loaded(&p, n + 1).await;
        self.wait(300).await;
        self.info(
            "rules.other-port-without-clearing",
            format!("asked {} times, served {}", certs(&p) - events, served(two)),
        );
        p.go("about:blank");
        self.wait(300).await;
        p.clear_certificates();
        self.until(5_000, || p.heard("cleared") > 0).await;
        let (events, before, n) = (certs(&p), served(two), p.heard("loaded"));
        p.go(&url(two));
        self.loaded(&p, n + 1).await;
        self.wait(300).await;
        self.check(
            "rules.other-port-after-clearing",
            certs(&p) > events && served(two) == before,
            format!(
                "asked {} times, served {}",
                certs(&p) - events,
                served(two) - before
            ),
        );
        // And the first port again: our answer is asked for once more.
        let (events, before, n) = (certs(&p), served(one), p.heard("loaded"));
        p.go(&url(one));
        self.loaded(&p, n + 1).await;
        self.wait(300).await;
        self.check(
            "rules.first-port-after-clearing",
            certs(&p) > events && served(one) > before,
            format!(
                "asked {} times, served {}",
                certs(&p) - events,
                served(one) - before
            ),
        );
        // An environment of its own per session: does it know the first one's answers?
        if let Some(env) = self.env(&Self::folder("own"), "").await
            && let Some(q) = self.page(&env, "tls", true, &url(one)).await
        {
            self.loaded(&q, 1).await;
            self.wait(300).await;
            self.check(
                "rules.other-folder-asks-itself",
                certs(&q) > 0,
                format!("{:?}", q.said.borrow()),
            );
            self.drop_page(&q);
        }
        self.drop_page(&p);
    }

    // --------------------------------------------------------------------------------------------------- 5. numbers

    fn processes(&self, env: &Env) -> Vec<u32> {
        let get = || -> windows::core::Result<Vec<u32>> {
            unsafe {
                let all = env.cast::<ICoreWebView2Environment8>()?.GetProcessInfos()?;
                let mut n = 0;
                all.Count(&mut n)?;
                (0..n)
                    .map(|i| {
                        let mut pid = 0;
                        all.GetValueAtIndex(i)?.ProcessId(&mut pid)?;
                        Ok(pid as u32)
                    })
                    .collect()
            }
        };
        get().unwrap_or_default()
    }
    fn memory(&self, env: &Env) -> (usize, u64) {
        let p = self.processes(env);
        (
            p.len(),
            p.iter().filter_map(|p| win::cost(*p)).map(|c| c.0).sum(),
        )
    }
    async fn frames(&self, name: &str) {
        self.change(|v, _, _| {
            v.flood = true;
            v.frames.clear();
        });
        self.wait(4_000).await;
        let f = self.change(|v, _, _| {
            v.flood = false;
            std::mem::take(&mut v.frames)
        });
        let mut d: Vec<f64> = f
            .windows(2)
            .map(|w| (w[1] - w[0]).as_secs_f64() * 1_000.)
            .collect();
        d.sort_by(f64::total_cmp);
        let at = |q: f64| d.get((d.len() as f64 * q) as usize).copied().unwrap_or(0.);
        self.info(
            name,
            format!(
                "{} frames in 4 s, median {:.1} ms, 95 % {:.1} ms, 99 % {:.1} ms",
                d.len(),
                at(0.5),
                at(0.95),
                at(0.99)
            ),
        );
    }
    async fn idle(&self, name: &str, env: Option<&Env>) {
        let me = std::process::id();
        let theirs = env.map(|e| self.processes(e)).unwrap_or_default();
        let sum = |p: &[u32]| {
            p.iter()
                .filter_map(|p| win::cost(*p))
                .map(|c| c.1)
                .sum::<u64>()
        };
        let (a, b) = (sum(&[me]), sum(&theirs));
        self.wait(10_000).await;
        self.info(
            name,
            format!(
                "in 10 s: MyXterm's side {} ms, engine {} ms of processor time",
                sum(&[me]) - a,
                sum(&theirs) - b
            ),
        );
    }

    /// The picture and the keyboard again, with the screen at other scales while the window is open.
    async fn scales(&self) {
        let large = win::screen_of(1920, 1080);
        self.info("scale.screen", format!("made larger {large}"));
        self.wait(2_000).await;
        for steps in [1, 2] {
            let set = win::scale_step(steps);
            self.wait(3_000).await;
            let scale = self.scale();
            let there = set.is_ok() && scale > 1.;
            self.check(
                "scale.set",
                there,
                format!("{steps} steps: {set:?}, the window has {scale}"),
            );
            if !there {
                continue;
            }
            *self.under.borrow_mut() = format!("scale {scale} ");
            self.front().await;
            self.tree().await;
            self.front().await;
            self.focus().await;
            self.under.borrow_mut().clear();
        }
        let _ = win::scale_step(0);
    }

    /// Chinese typed into the page's field. The machine has that input method as its first one.
    async fn ime(&self) {
        let Some(env) = self.env(&Self::folder("ime"), "").await else {
            return;
        };
        let Some(p) = self.page(&env, "a", true, &self.url("/field")).await else {
            return;
        };
        self.loaded(&p, 1).await;
        self.wait(1_500).await;
        self.press_at(40., 32.);
        self.wait(1_000).await;
        self.hits.clear();
        self.keys();
        let layout = win::layout_in_use();
        for key in ["n", "i", "h", "a", "o"] {
            win::typed(key);
            self.wait(150).await;
        }
        self.wait(1_000).await;
        self.picture("ime-choice");
        let open: Vec<_> = win::windows()
            .into_iter()
            .filter(|w| w.1.contains("IME") || w.1.contains("Input") || w.1.contains("Candidate"))
            .map(|w| (w.1, w.3.left, w.3.top, w.3.right, w.3.bottom))
            .collect();
        win::press(VK_SPACE);
        self.wait(1_500).await;
        self.picture("ime-done");
        let done = self.hits.events("ime");
        let text = self.hits.events("text");
        // "%E4…": UTF-8 of Chinese characters, as the page reports them.
        let chinese = |v: &[String]| v.iter().any(|t| t.contains("%E4") || t.contains("%E5"));
        self.info(
            "ime.setup",
            format!(
                "layout {layout:#x}, windows {open:?}, the field at {:?}",
                self.at(PANEL + 20., STRIP + 44.)
            ),
        );
        self.check(
            "ime.chinese-into-the-page",
            chinese(&done) && chinese(&text),
            format!("done {done:?}, text {text:?}"),
        );
        let panel = self.keys();
        self.check(
            "ime.panel-got-nothing",
            panel.is_empty(),
            format!("{panel:?}"),
        );

        // The page is hidden in the middle of a word: nothing of it may land in the panel.
        self.press_at(40., 32.);
        for key in ["n", "i"] {
            win::typed(key);
            self.wait(150).await;
        }
        self.change(|v, _, _| v.slots.iter_mut().for_each(|s| s.shown = false));
        self.panel_focus();
        self.wait(1_000).await;
        self.picture("ime-hidden");
        let panel = self.keys();
        self.check(
            "ime.half-a-word-stays-out-of-the-panel",
            panel.is_empty(),
            format!("{panel:?}"),
        );
        self.drop_page(&p);
    }

    /// One page of our own server for a while, with nothing that needs the network.
    /// The engine writes down its own network traffic (`MXSPIKE_NET`), so that what it sends can be searched for the
    /// address of the page: `mxspikecanary`.
    async fn quiet(&self) {
        let log = (std::env::var("MXSPIKE_NET").ok())
            .map(|f| format!("--log-net-log={f} --net-log-capture-mode=Everything --disable-quic"));
        let more = std::env::var("MXSPIKE_ARGS").unwrap_or_default();
        let log = log.map(|l| format!("{l} {more}"));
        let folder = Self::folder("quiet");
        let Some(env) = self.env(&folder, log.as_deref().unwrap_or("")).await else {
            return;
        };
        let Some(p) = self
            .page(&env, "a", true, &self.url("/green?mxspikecanary"))
            .await
        else {
            return;
        };
        self.loaded(&p, 1).await;
        let s = std::env::var("MXSPIKE_SECONDS").ok();
        let s = s.and_then(|s| s.parse().ok()).unwrap_or(60_u64);
        self.wait(s * 500).await;
        // By a name, and one that nobody serves.
        for (n, host) in [(2, "mxspikecanary.localhost"), (3, "mxspikecanary.test")] {
            p.go(&format!("http://{host}:{}/blue?mxspikecanary", self.port));
            self.loaded(&p, n).await;
        }
        self.info("contacts.pages", format!("{:?}", p.said.borrow()));
        self.wait(s * 500).await;
        self.drop_page(&p);
        self.wait(5_000).await;
    }

    fn new_windows(before: &[(isize, String, String, RECT, u32)]) -> Vec<(isize, String, String)> {
        win::windows()
            .into_iter()
            .filter(|w| before.iter().all(|b| b.0 != w.0))
            .map(|w| (w.0, w.1, w.2))
            .collect()
    }

    fn press_at(&self, x: f32, y: f32) {
        let (x, y) = self.at(PANEL + x, STRIP + y);
        win::point_at(x, y);
        win::button(true);
        win::button(false);
    }

    /// Files, other programs, PDF and dragging.
    async fn more(&self) {
        let Some(env) = self.env(&Self::folder("more"), "").await else {
            return;
        };
        let Some(p) = self.page(&env, "a", true, &self.url("/upload")).await else {
            return;
        };
        self.loaded(&p, 1).await;
        self.wait(1_000).await;

        // Windows' dialog: whose is it, and does it go with the page's tab?
        let dialogs = |before: &[_]| {
            let mut v = Self::new_windows(before);
            v.retain(|w| w.1 == "#32770");
            v
        };
        let before = win::windows();
        self.press_at(40., 32.);
        let came = self
            .until(8_000, || !dialogs(&before).is_empty())
            .await
            .is_some();
        self.wait(500).await;
        let d = dialogs(&before);
        let ours = d.iter().map(|w| win::owner(w.0)).collect::<Vec<_>>();
        self.picture("more-file-dialog");
        self.check(
            "more.file-dialog",
            came && ours == [self.hwnd.0 as isize],
            format!("{d:?}, owned by {ours:?}, ours is {}", self.hwnd.0 as isize),
        );
        self.change(|v, _, _| v.slots.iter_mut().for_each(|s| s.shown = false));
        self.wait(1_000).await;
        self.info(
            "more.file-dialog-when-the-tab-is-hidden",
            format!("{:?}", dialogs(&before)),
        );
        for w in dialogs(&before) {
            win::close(w.0);
        }
        let closed = self.until(5_000, || dialogs(&before).is_empty()).await;
        self.check(
            "more.file-dialog-can-be-closed-by-us",
            closed.is_some(),
            format!("{closed:?} ms"),
        );
        self.change(|v, _, _| v.slots.iter_mut().for_each(|s| s.shown = true));
        self.wait(500).await;

        // The same without Windows' dialog: the page asks us.
        if let Err(e) = p.ask_us_for_files() {
            self.check("more.files-asked-of-us", false, e);
        }
        self.until(5_000, || p.heard("devtools") >= 2).await;
        let before = win::windows();
        self.press_at(40., 32.);
        self.until(8_000, || p.heard("chooser") > 0).await;
        self.wait(1_000).await;
        let asked = p
            .said
            .borrow()
            .iter()
            .find_map(|s| s.strip_prefix("chooser: ").map(str::to_owned))
            .unwrap_or_default();
        self.check(
            "more.files-asked-of-us",
            asked.contains("backendNodeId") && dialogs(&before).is_empty(),
            format!("{asked}, dialogs {:?}", dialogs(&before)),
        );
        let node: String = asked
            .split("\"backendNodeId\":")
            .nth(1)
            .unwrap_or("")
            .chars()
            .take_while(char::is_ascii_digit)
            .collect();
        let file = std::env::current_dir()
            .unwrap_or_default()
            .join("given.txt");
        let _ = std::fs::write(&file, "given");
        let json = format!(
            "{{\"files\":[\"{}\"],\"backendNodeId\":{}}}",
            file.display().to_string().replace('\\', "\\\\"),
            if node.is_empty() { "0" } else { &node }
        );
        p.devtools("DOM.setFileInputFiles", &json);
        self.until(5_000, || !self.hits.events("file").is_empty())
            .await;
        self.check(
            "more.file-given-by-us",
            self.hits.events("file") == ["given.txt"],
            format!("{:?} {:?}", self.hits.events("file"), p.said.borrow()),
        );

        // An address of a program that is there. The workflow registers `mxspike:`, which writes a file when it runs.
        if let Ok(mark) = std::env::var("MXSPIKE_PROGRAM") {
            p.said.borrow_mut().clear();
            self.hits.clear();
            p.go(&self.url("/program"));
            self.until(10_000, || !self.hits.events("after").is_empty())
                .await;
            self.wait(3_000).await;
            let said = p.said.borrow().clone();
            self.check(
                "more.other-program",
                said.iter().any(|s| s.starts_with("program: mxspike:"))
                    && !Path::new(&mark).exists(),
                format!("started {}, {said:?}", Path::new(&mark).exists()),
            );
        }

        for hidden in [false, true] {
            if hidden && let Err(e) = p.hide_pdf_toolbar() {
                self.info("more.pdf-toolbar", e);
            }
            p.said.borrow_mut().clear();
            p.go(&self.url("/pdf"));
            self.until(10_000, || p.heard("loaded") > 0).await;
            self.wait(2_500).await;
            self.picture(if hidden {
                "more-pdf-hidden"
            } else {
                "more-pdf"
            });
            self.info(
                "more.pdf",
                format!("toolbar hidden {hidden}: {:?}", p.said.borrow()),
            );
        }

        // Out of the page: the engine must not start the system's drag by itself.
        p.said.borrow_mut().clear();
        self.hits.clear();
        p.go(&self.url("/drag"));
        self.until(10_000, || p.heard("loaded") > 0).await;
        self.wait(1_000).await;
        let (x, y) = self.at(PANEL + 100., STRIP + 60.);
        win::point_at(x, y);
        win::button(true);
        for i in 1..=20 {
            win::point_at(x - i * 12, y + i * 6);
            self.wait(30).await;
        }
        self.picture("more-drag");
        win::button(false);
        self.wait(1_000).await;
        let said = p.said.borrow().clone();
        let pages = self.hits.events("drag");
        self.check(
            "more.drag-out-is-ours",
            said.iter().any(|s| s.starts_with("drag:")),
            format!("{said:?}, page {pages:?}"),
        );
        self.hits.clear();
        self.press_at(300., 300.);
        self.wait(800).await;
        self.check(
            "more.page-works-after-a-drag",
            !self.hits.events("down").is_empty(),
            format!("{:?}", self.hits.events("down")),
        );
        self.drop_page(&p);
    }

    async fn numbers(&self) {
        self.frames("numbers.frames-without-page").await;
        self.idle("numbers.idle-without-page", None).await;
        let Some(env) = self.env(&Self::folder("numbers"), "").await else {
            return;
        };
        let Some(p) = self.page(&env, "a", true, &self.url("/green")).await else {
            return;
        };
        self.loaded(&p, 1).await;
        self.wait(2_000).await;
        self.info(
            "numbers.memory-one-page",
            format!("{:?} (processes, MB)", self.memory(&env)),
        );
        self.frames("numbers.frames-beside-a-still-page").await;
        self.idle("numbers.idle-one-page", Some(&env)).await;
        p.go(&self.url("/busy"));
        self.loaded(&p, 2).await;
        self.frames("numbers.frames-beside-a-moving-page").await;
        p.go(&self.url("/green"));
        self.loaded(&p, 3).await;
        let own = self.env(&Self::folder("numbers-own"), "").await;
        if let Some(own) = &own
            && let Some(q) = self.page(own, "a", true, &self.url("/green")).await
        {
            self.loaded(&q, 1).await;
            self.wait(2_000).await;
            self.info(
                "numbers.memory-second-folder",
                format!("{:?} (processes, MB) more", self.memory(own)),
            );
            self.drop_page(&q);
        }
        let mut more = Vec::new();
        for i in 0..7 {
            if let Some(q) = self
                .page(&env, &format!("n{i}"), true, &self.url("/green"))
                .await
            {
                self.loaded(&q, 1).await;
                more.push(q);
            }
        }
        self.wait(1_000).await;
        self.info(
            "numbers.memory-eight-pages",
            format!("{:?} (processes, MB)", self.memory(&env)),
        );
        self.change(|v, _, _| v.slots.iter_mut().for_each(|s| s.shown = false));
        self.wait(2_000).await;
        self.idle("numbers.idle-eight-hidden", Some(&env)).await;
        for q in more.iter().chain([&p]) {
            self.drop_page(q);
        }
    }

    /// For a person: a page to try with IME, drag and the file dialog, until the window is closed.
    async fn show(&self) {
        let Some(env) = self.env(&Self::folder("show"), "").await else {
            return;
        };
        let path = std::env::var("MXSPIKE_PAGE").unwrap_or_else(|_| "/field".into());
        let Some(p) = self.page(&env, "a", true, &self.url(&path)).await else {
            return;
        };
        self.wait(600_000).await;
        self.info("show.events", format!("{:?}", p.said.borrow()));
        self.info(
            "show.page",
            format!(
                "{:?}",
                self.hits
                    .all()
                    .iter()
                    .map(|h| h.path.clone())
                    .collect::<Vec<_>>()
            ),
        );
        let _ = (MAGENTA, RED, PANEL_COLOUR);
    }
}

fn look_for(dir: &Path, what: &[u8], files: &mut u32, found: &mut Vec<String>) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = e.path();
        if path.is_dir() {
            look_for(&path, what, files, found);
        } else {
            *files += 1;
            let wide: Vec<u8> = what.iter().flat_map(|b| [*b, 0]).collect();
            match std::fs::read(&path) {
                Ok(b) => {
                    if b.windows(what.len()).any(|w| w == what)
                        || b.windows(wide.len()).any(|w| w == wide)
                    {
                        found.push(path.display().to_string());
                    }
                }
                Err(e) => found.push(format!("{}: {e}", path.display())),
            }
        }
    }
}
