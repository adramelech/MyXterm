//! The real WebView2 engine in a GPUI window on Windows against loopback servers: what the reviews ask for that runs
//! on a build machine. `engine.rs` is the same for macOS. The rules of drawing and of the keyboard are the vendored
//! `gpui_windows`' own; here it is about what a page may do. Elsewhere this does nothing.

/// See `engine.rs`: the part of libtest's command line that cargo-nextest speaks.
fn wanted() -> bool {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--list") {
        if cfg!(all(windows, feature = "windows-pages")) && !args.iter().any(|a| a == "--ignored") {
            println!("engine_win: test");
        }
        return false;
    }
    let filters: Vec<&String> = args.iter().filter(|a| !a.starts_with('-')).collect();
    filters.is_empty() || filters.iter().any(|f| "engine_win".contains(f.as_str()))
}

fn main() {
    if wanted() {
        #[cfg(all(windows, feature = "windows-pages"))]
        win::run();
    }
}

#[cfg(all(windows, feature = "windows-pages"))]
mod win {
    use futures_channel::mpsc;
    use gpui::{
        AnyWindowHandle, App, AppContext as _, AsyncApp, Context, Entity, NativeView, Render,
        Window, WindowOptions, div, prelude::*,
    };
    use myxterm_webview::policy::sha256;
    use myxterm_webview::{
        Accepted, Config, Denied, DialogAnswer, DialogKind, Event, Origin, PageState, PinLookup,
        Stop, Trust, WebView, Why,
    };
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::path::{Path, PathBuf};
    use std::rc::Rc;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    const CANARY: &str = "mxwebcanary";

    // ------------------------------------------------------------------------------------------- the servers

    #[derive(Clone, Default)]
    struct Hits(Arc<Mutex<Vec<(u16, String, String)>>>);

    impl Hits {
        /// The requests for `path` on `port`, with their heads.
        fn of(&self, port: u16, path: &str) -> Vec<String> {
            let all = self.0.lock().unwrap();
            (all.iter())
                .filter(|(p, u, _)| *p == port && u == path)
                .map(|(_, _, head)| head.clone())
                .collect()
        }
        fn paths(&self) -> Vec<String> {
            let all = self.0.lock().unwrap();
            all.iter().map(|(_, u, _)| u.clone()).collect()
        }
        /// The first request whose path begins so.
        fn first(&self, start: &str) -> Option<String> {
            self.paths().into_iter().find(|u| u.starts_with(start))
        }
        /// What a page reported as `/ev/…`.
        fn said(&self, what: &str) -> bool {
            let want = format!("/ev/{what}");
            self.0.lock().unwrap().iter().any(|(_, u, _)| *u == want)
        }
    }

    fn body(path: &str, port: u16, other: u16) -> (&'static str, String, String) {
        let html = "Content-Type: text/html".to_string();
        let page = |script: &str| {
            format!(
                "<!doctype html><meta charset=utf-8><title>{path}</title><body>page<script>\
                 const ev=v=>fetch('/ev/'+encodeURIComponent(v));{script}</script>"
            )
        };
        let ok = |script: &str| ("200 OK", html.clone(), page(script));
        match path {
            "/" => ok(""),
            "/alert" => ok("alert('hello');ev('after-alert')"),
            "/confirm" => ok("ev('confirm-'+confirm('sure?'))"),
            "/prompt" => ok("ev('prompt-'+prompt('name?','x'))"),
            "/loop" => ok("for(let i=0;i<5;i++)alert(i);ev('loop-done')"),
            "/popup" => ok("window.open('/');ev('popup-done')"),
            "/other" => ok("location='http://localhost:'+location.port+'/'"),
            "/ssh" => ok("location='ssh://192.0.2.1'"),
            "/file" => ok("location='file:///C:/Windows/win.ini'"),
            "/bridge" => ok(
                "let r='none';try{chrome.webview.postMessage('x');r='sent'}catch(e){r='refused'}\
                 ev('bridge-'+r+'-'+(window.chrome&&chrome.webview&&chrome.webview.hostObjects?'objects':'nothing'))",
            ),
            "/ask" => ok(
                "Promise.allSettled([navigator.mediaDevices.getUserMedia({video:true}),\
                 navigator.mediaDevices.getDisplayMedia(),Notification.requestPermission().then(p=>{if(p!='granted')throw p}),\
                 navigator.clipboard.readText()]).then(r=>ev('ask-'+r.map(x=>x.status=='rejected'?'no':'YES').join('-')))",
            ),
            "/download" => (
                "200 OK",
                "Content-Type: application/octet-stream\r\nContent-Disposition: attachment; filename=\"fw.bin\"".into(),
                "data".into(),
            ),
            "/set" => (
                "200 OK",
                format!("{html}\r\nSet-Cookie: c={CANARY}; Max-Age=9999"),
                page(&format!("localStorage.setItem('c','{CANARY}');ev('set')")),
            ),
            "/get" => ok(&format!(
                "ev('get-'+(document.cookie.includes('{CANARY}')||localStorage.getItem('c')?'FOUND':'empty'))"
            )),
            "/ntlm" => ("401 Unauthorized", format!("{html}\r\nWWW-Authenticate: NTLM"), page("")),
            "/negotiate" => ("401 Unauthorized", format!("{html}\r\nWWW-Authenticate: Negotiate"), page("")),
            "/titles" => ok("let i=0;const t=setInterval(()=>{document.title='t'+(i++);if(i>1000){clearInterval(t);ev('titles')}},0)"),
            "/to-other-port" => ok(&format!("location='https://127.0.0.1:{other}/'")),
            "/down" => ok(&format!("location='http://127.0.0.1:{port}/'")),
            "/long" => ok("setTimeout(()=>ev('long'),500)"),
            p if p.starts_with("/ev/") => ("204 No Content", String::from("Cache-Control: no-store"), String::new()),
            _ => ("404 Not Found", html, page("")),
        }
    }

    fn serve(s: &mut (impl Read + Write), port: u16, other: u16, hits: &Hits) {
        let mut buf = Vec::new();
        let mut part = [0_u8; 4096];
        while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
            match s.read(&mut part) {
                Ok(n) if n > 0 && buf.len() < 65_536 => buf.extend_from_slice(&part[..n]),
                _ => return,
            }
        }
        let head = String::from_utf8_lossy(&buf).into_owned();
        let path = head.split(' ').nth(1).unwrap_or("/").to_owned();
        // The engine asks for this one by itself: no page's doing.
        if path != "/favicon.ico" {
            hits.0
                .lock()
                .unwrap()
                .push((port, path.clone(), head.clone()));
        }
        let signed = head
            .to_ascii_lowercase()
            .contains("\r\nauthorization: basic");
        let (status, headers, body) = if path == "/basic" && !signed {
            (
                "401 Unauthorized",
                "Content-Type: text/html\r\nWWW-Authenticate: Basic realm=\"rack\"".to_string(),
                "no".to_string(),
            )
        } else if path == "/basic" {
            body("/", port, other)
        } else {
            body(&path, port, other)
        };
        let _ = write!(
            s,
            "HTTP/1.1 {status}\r\n{headers}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = s.flush();
    }

    struct Key(Arc<rustls::ServerConfig>, Vec<u8>);

    fn key() -> Key {
        use rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};
        let k = rcgen::generate_simple_self_signed(vec!["127.0.0.1".to_owned()]).expect("a key");
        let der = k.cert.der().clone();
        let config = rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![der.clone()],
            PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(k.signing_key.serialize_der())),
        )
        .unwrap();
        Key(Arc::new(config), der.to_vec())
    }

    fn listen() -> (TcpListener, u16) {
        let l = TcpListener::bind("127.0.0.1:0").expect("a port");
        let port = l.local_addr().unwrap().port();
        (l, port)
    }

    fn start(l: TcpListener, port: u16, other: u16, tls: Option<&Key>, hits: &Hits) {
        let (hits, tls) = (hits.clone(), tls.map(|k| k.0.clone()));
        std::thread::spawn(move || {
            for mut s in l.incoming().flatten() {
                let (hits, tls) = (hits.clone(), tls.clone());
                std::thread::spawn(move || match tls {
                    None => serve(&mut s, port, other, &hits),
                    Some(config) => {
                        if let Ok(mut c) = rustls::ServerConnection::new(config) {
                            serve(&mut rustls::Stream::new(&mut c, &mut s), port, other, &hits);
                            c.send_close_notify();
                            let _ = c.write_tls(&mut s);
                        }
                    }
                });
            }
        });
    }

    // -------------------------------------------------------------------------------------------- the window

    /// The second: a page that stays open until the program ends.
    struct View(Vec<NativeView>, Option<Page>);

    impl Render for View {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            (div().size_full().flex()).children(
                self.0
                    .iter()
                    .map(|v| div().flex_1().h_full().child(v.clone())),
            )
        }
    }

    struct Test {
        cx: AsyncApp,
        window: AnyWindowHandle,
        view: Entity<View>,
        folders: PathBuf,
        hits: Hits,
    }

    struct Page {
        web: WebView,
        rx: mpsc::Receiver<Event>,
        log: Vec<Event>,
    }

    type Pins = Rc<RefCell<HashMap<u16, PinLookup>>>;

    impl Test {
        async fn wait(&self, ms: u64) {
            let timer = self
                .cx
                .background_executor()
                .timer(Duration::from_millis(ms));
            timer.await;
        }

        async fn until(&self, what: &str, mut f: impl FnMut() -> bool) {
            let start = Instant::now();
            while !f() {
                let waited = start.elapsed();
                assert!(
                    waited < Duration::from_secs(30),
                    "no {what}; the server was asked for {:?}",
                    self.hits.paths()
                );
                self.wait(10).await;
            }
        }

        fn change<T>(&self, f: impl FnOnce(&mut View, &mut Window, &mut App) -> T) -> T {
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

        fn page(&self, home: &str, pins: &Pins) -> Page {
            let pins = pins.clone();
            let (web, rx) = WebView::new(Config {
                home: Origin::of(home).expect("origin"),
                pins: Box::new(move |_, port| {
                    pins.borrow().get(&port).copied().unwrap_or(PinLookup::None)
                }),
                folders: self.folders.clone(),
                behind: [40, 40, 40],
            })
            .unwrap_or_else(|e| panic!("no engine: {e:?}"));
            self.change(|v, window, cx| v.0.push(web.attach(window, cx).expect("attached")));
            Page {
                web,
                rx,
                log: Vec::new(),
            }
        }

        fn close(&self, p: Page) {
            self.change(|v, _, _| v.0.clear());
            drop(p);
        }

        /// Takes events until one fits.
        async fn event(&self, p: &mut Page, what: &str, f: impl Fn(&Event) -> bool) -> Event {
            let start = Instant::now();
            loop {
                while let Ok(e) = p.rx.try_recv() {
                    p.log.push(e.clone());
                    if f(&e) {
                        return e;
                    }
                }
                let state = p.web.state();
                let waited = start.elapsed();
                assert!(
                    waited < Duration::from_secs(30),
                    "no {what}: {:?}, {state:?}",
                    p.log
                );
                self.wait(10).await;
            }
        }

        async fn state(
            &self,
            p: &mut Page,
            what: &str,
            f: impl Fn(&PageState) -> bool,
        ) -> PageState {
            let start = Instant::now();
            loop {
                while let Ok(e) = p.rx.try_recv() {
                    p.log.push(e);
                }
                let s = p.web.state();
                if f(&s) {
                    return s;
                }
                let waited = start.elapsed();
                assert!(
                    waited < Duration::from_secs(30),
                    "no {what}: {:?}, {s:?}",
                    p.log
                );
                self.wait(10).await;
            }
        }

        async fn said(&self, what: &str) {
            self.until(what, || self.hits.said(what)).await;
        }
    }

    fn at(s: &PageState, url: &str) -> bool {
        !s.loading && s.committed.as_deref() == Some(url)
    }

    fn step(name: &str) {
        println!("- {name}");
    }

    fn files_with(dir: &Path, needle: &[u8], found: &mut Vec<PathBuf>) {
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                files_with(&p, needle, found);
            } else if std::fs::read(&p).is_ok_and(|b| b.windows(needle.len()).any(|w| w == needle))
            {
                found.push(p);
            }
        }
    }

    pub fn run() {
        match std::env::var(PART) {
            Ok(name) => run_part(name),
            Err(_) => {
                let me = std::env::current_exe().expect("this program");
                let bad: Vec<String> =
                    (PARTS.iter().filter_map(|name| watch(&me, name).err())).collect();
                assert!(bad.is_empty(), "engine_win failed in: {bad:?}");
                println!("engine_win: ok, {} parts", PARTS.len());
            }
        }
    }

    const PART: &str = "MXWEB_PART";
    /// The file a part makes when it has seen everything.
    const DONE: &str = "MXWEB_DONE";
    const LIMIT: Duration = Duration::from_secs(60);
    /// For the end of a process that has nothing more to do.
    const END: Duration = Duration::from_secs(15);

    /// Runs a part in a process of its own. One that hangs is killed with its engine.
    fn watch(me: &Path, name: &str) -> Result<(), String> {
        println!("== {name}");
        let done = std::env::temp_dir().join(format!("mxweb-done-{}-{name}", std::process::id()));
        let start = Instant::now();
        let mut child = (std::process::Command::new(me).env(PART, name))
            .env(DONE, &done)
            .spawn()
            .expect("a part starts");
        let mut seen: Option<Instant> = None;
        let how = loop {
            if let Some(how) = child.try_wait().expect("the part's state") {
                break Some(how);
            }
            if seen.is_none() && done.exists() {
                seen = Some(Instant::now());
            }
            if seen.map_or(start.elapsed() > LIMIT, |s| s.elapsed() > END) {
                break None;
            }
            std::thread::sleep(Duration::from_millis(100));
        };
        let said = match how {
            Some(how) if how.success() && done.exists() => Ok(()),
            Some(how) => Err(format!("{name}: {how}")),
            None => {
                let _ = std::process::Command::new("taskkill")
                    .args(["/F", "/T", "/PID", &child.id().to_string()])
                    .output();
                let _ = child.kill();
                let _ = child.wait();
                Err(match seen {
                    Some(_) => format!("{name}: saw everything, but its process didn't end"),
                    None => format!("{name}: not through after {} s", LIMIT.as_secs()),
                })
            }
        };
        let _ = std::fs::remove_file(&done);
        let word = said.as_ref().err().map_or("ok", String::as_str);
        println!("   {word}, {:.1} s", start.elapsed().as_secs_f32());
        said
    }

    fn run_part(name: String) {
        // Read by nobody: the engine must not see them.
        // SAFETY: before the first thread.
        unsafe {
            std::env::set_var("SSLKEYLOGFILE", std::env::temp_dir().join("mxweb-keys.txt"));
            std::env::set_var(
                "WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS",
                "--remote-debugging-port=0",
            );
        }
        std::panic::set_hook(Box::new(|p| {
            eprintln!("{p}");
            std::process::exit(101);
        }));
        gpui_platform::application().run(|cx: &mut App| {
            let mut view = None;
            let window = cx
                .open_window(WindowOptions::default(), |_, cx| {
                    let v = cx.new(|_| View(Vec::new(), None));
                    view = Some(v.clone());
                    v
                })
                .expect("a window");
            let folders = std::env::temp_dir().join(format!("mxweb-{}", std::process::id()));
            let t = Rc::new(Test {
                cx: cx.to_async(),
                window: window.into(),
                view: view.expect("the view"),
                folders,
                hits: Hits::default(),
            });
            cx.spawn(async move |cx| {
                part(&t, &name).await;
                println!("   everything seen");
                let _ = std::fs::write(std::env::var_os(DONE).expect("run by its parent"), "");
                if name == QUIT {
                    // As MyXterm ends: with the page open.
                    return cx.update(|cx| cx.quit());
                }
                let _ = std::fs::remove_dir_all(&t.folders);
                println!("   folder gone");
                std::process::exit(0);
            })
            .detach();
        });
    }

    /// Each in a process of its own, so that one that fails doesn't hide what the others would say.
    const PARTS: [&str; 11] = [
        "start",
        "dialogs",
        "limits",
        "asks",
        "sign-in",
        "gone",
        "titles",
        "sharing",
        "certificates",
        "crash",
        QUIT,
    ];
    const QUIT: &str = "quit";

    async fn part(t: &Test, name: &str) {
        let ((plain, port), hits) = (listen(), t.hits.clone());
        start(plain, port, 0, None, &hits);
        let base = format!("http://127.0.0.1:{port}");
        let url = |p: &str| format!("{base}{p}");
        let none = Pins::default();
        match name {
            "start" => {
                // What an earlier run left is cleared by the first page.
                std::fs::create_dir_all(t.folders.join("1-0")).unwrap();
                std::fs::write(t.folders.join("1-0.lock"), "").unwrap();
                let mut p = t.page(&base, &none);

                step(
                    "an address given before the engine is there; the state says where the engine is",
                );
                p.web.load(&base);
                let s = t.state(&mut p, "page", |s| at(s, &url("/"))).await;
                assert_eq!((s.title.as_str(), s.commits, s.trust), ("/", 1, None));
                assert!(!s.can_go_back && !s.crashed && !s.posted);
                assert!(!t.folders.join("1-0").exists());

                step("the environment steers nothing, and shells get their names back");
                assert!(std::env::var_os("SSLKEYLOGFILE").is_none());
                assert_eq!(myxterm_webview::taken_from_the_environment().len(), 2);

                step("no bridge");
                p.web.load(&url("/bridge"));
                // The page may call it, but nobody listens: `windows_rules.rs` sees that the app takes no messages.
                t.until("bridge", || hits.first("/ev/bridge-").is_some())
                    .await;
                println!("  the page says: {:?}", hits.first("/ev/bridge-"));
            }
            QUIT => {
                step("MyXterm ends while a page is open");
                let mut p = t.page(&base, &none);
                p.web.load(&base);
                t.state(&mut p, "page", |s| at(s, &url("/"))).await;
                t.change(|v, _, _| v.1 = Some(p));
            }
            "dialogs" => {
                let mut p = t.page(&base, &none);
                step("dialogs wait for our answer");
                p.web.load(&url("/alert"));
                let e = t
                    .event(&mut p, "alert", |e| matches!(e, Event::Dialog { .. }))
                    .await;
                let Event::Dialog {
                    id,
                    kind,
                    text,
                    origin,
                } = e
                else {
                    unreachable!()
                };
                assert_eq!(
                    (kind, text.as_str(), origin),
                    (DialogKind::Alert, "hello", base.clone())
                );
                t.wait(200).await;
                assert!(!hits.said("after-alert"), "it waits");
                p.web.answer_dialog(id, DialogAnswer::Ok(String::new()));
                t.said("after-alert").await;
                for (answer, want) in [
                    (DialogAnswer::Ok(String::new()), "confirm-true"),
                    (DialogAnswer::Cancel, "confirm-false"),
                ] {
                    p.web.load(&url("/confirm"));
                    let e = t
                        .event(&mut p, "confirm", |e| matches!(e, Event::Dialog { .. }))
                        .await;
                    let Event::Dialog { id, .. } = e else {
                        unreachable!()
                    };
                    p.web.answer_dialog(id, answer);
                    t.said(want).await;
                }
                p.web.load(&url("/prompt"));
                let e = t
                    .event(&mut p, "prompt", |e| matches!(e, Event::Dialog { .. }))
                    .await;
                let Event::Dialog { id, kind, .. } = e else {
                    unreachable!()
                };
                assert_eq!(
                    kind,
                    DialogKind::Prompt {
                        default: "x".into()
                    }
                );
                p.web.answer_dialog(id, DialogAnswer::Ok("mine".into()));
                t.said("prompt-mine").await;
                p.web.load(&url("/loop"));
                let e = t
                    .event(&mut p, "loop", |e| matches!(e, Event::Dialog { .. }))
                    .await;
                let Event::Dialog { id, .. } = e else {
                    unreachable!()
                };
                p.web.mute_dialogs();
                p.web.answer_dialog(id, DialogAnswer::Cancel);
                t.said("loop-done").await;
            }
            "limits" => {
                let mut p = t.page(&base, &none);
                step("where a page may not go");
                p.web.load(&url("/popup"));
                t.event(&mut p, "popup", |e| {
                    matches!(e, Event::Stopped(Stop::NewWindow { .. }))
                })
                .await;
                t.said("popup-done").await;
                p.web.load(&url("/other"));
                let e = t
                    .event(&mut p, "other host", |e| {
                        matches!(e, Event::Stopped(Stop::OtherHost { .. }))
                    })
                    .await;
                assert!(
                    matches!(e, Event::Stopped(Stop::OtherHost { host, .. }) if host == "localhost")
                );
                assert_eq!(p.web.committed_url(), Some(url("/other")), "the page stays");
                for (path, scheme) in [("/ssh", "ssh"), ("/file", "file")] {
                    p.log.clear();
                    p.web.load(&url(path));
                    t.state(&mut p, path, |s| at(s, &url(path))).await;
                    t.wait(500).await;
                    t.state(&mut p, path, |s| at(s, &url(path))).await;
                    // The engine itself refuses file: before anybody is asked.
                    let stopped = p.log.contains(&Event::Stopped(Stop::Scheme(scheme.into())));
                    assert!(stopped || scheme == "file", "{:?}", p.log);
                }
                p.web.load(&url("/download"));
                let e = t
                    .event(&mut p, "download", |e| matches!(e, Event::Download { .. }))
                    .await;
                assert_eq!(
                    e,
                    Event::Download {
                        name: "fw.bin".into()
                    }
                );
            }
            "asks" => {
                let p = t.page(&base, &none);
                step("camera, screen, notices and the clipboard: refused without a question");
                p.web.load(&url("/ask"));
                t.said("ask-no-no-no-no").await;
                assert!(
                    !p.log
                        .iter()
                        .any(|e| matches!(e, Event::Denied(Denied::Microphone)))
                );
            }
            "sign-in" => {
                let mut p = t.page(&base, &none);
                step("signing in: our card for Basic, nothing for the Windows account");
                p.web.load(&url("/basic"));
                let e = t
                    .event(&mut p, "sign-in", |e| matches!(e, Event::Auth { .. }))
                    .await;
                let Event::Auth {
                    id,
                    port: asked,
                    realm,
                    https,
                    retry,
                    ..
                } = e
                else {
                    unreachable!()
                };
                assert_eq!(
                    (asked, realm.as_str(), https, retry),
                    (port, "rack", false, false)
                );
                p.web.answer_auth(id, Some(("admin", "test")));
                t.state(&mut p, "signed in", |s| at(s, &url("/basic")))
                    .await;
                assert!(
                    hits.of(port, "/basic")
                        .last()
                        .unwrap()
                        .to_ascii_lowercase()
                        .contains("authorization: basic")
                );
                for path in ["/ntlm", "/negotiate"] {
                    p.web.load(&url(path));
                    t.state(&mut p, path, |s| at(s, &url(path))).await;
                    let heads = hits.of(port, path);
                    assert!(
                        !heads.is_empty()
                            && !heads
                                .concat()
                                .to_ascii_lowercase()
                                .contains("authorization:")
                    );
                }
            }
            "gone" => {
                let mut p = t.page(&base, &none);
                step("a server that isn't there: our words, and nobody's page");
                let (gone, dead) = listen();
                drop(gone);
                p.web.load(&format!("http://127.0.0.1:{dead}/"));
                let e = t
                    .event(&mut p, "error", |e| matches!(e, Event::Failed(_)))
                    .await;
                let Event::Failed(e) = e else { unreachable!() };
                assert!(
                    matches!(e.why(), Some(Why::Refused | Why::Unreachable)),
                    "{e:?}"
                );
                assert_eq!(
                    t.state(&mut p, "nothing", |s| !s.loading).await.committed,
                    None
                );
            }
            "titles" => {
                let mut p = t.page(&base, &none);
                step("a thousand titles wake the tab now and then");
                p.web.load(&url("/titles"));
                t.state(&mut p, "titles", |s| at(s, &url("/titles"))).await;
                p.log.clear();
                t.said("titles").await;
                t.wait(200).await;
                while let Ok(e) = p.rx.try_recv() {
                    p.log.push(e);
                }
                assert!(
                    p.log.len() <= 1,
                    "nobody read the state meanwhile: {}",
                    p.log.len()
                );
            }
            "sharing" => {
                let mut p = t.page(&base, &none);
                step("two pages share nothing");
                p.web.load(&url("/set"));
                t.said("set").await;
                let second = t.page(&base, &none);
                second.web.load(&url("/get"));
                t.said("get-empty").await;
                assert!(!hits.said("get-FOUND"));
                assert!(!hits.of(port, "/get")[0].contains(CANARY));
                let folders = || {
                    std::fs::read_dir(&t.folders)
                        .unwrap()
                        .flatten()
                        .filter(|e| e.path().is_dir())
                        .count()
                };
                assert_eq!(folders(), 2, "one folder per page");
                t.close(second);

                step("a page goes with its folder, and a waiting question doesn't hold it");
                p.web.load(&url("/alert"));
                t.event(&mut p, "last alert", |e| matches!(e, Event::Dialog { .. }))
                    .await;
                t.close(p);
                let start = Instant::now();
                while folders() > 0 {
                    let mut left = Vec::new();
                    files_with(&t.folders, CANARY.as_bytes(), &mut left);
                    assert!(
                        start.elapsed() < Duration::from_secs(20),
                        "folders stay: {left:?}"
                    );
                    t.wait(50).await;
                }
            }
            "certificates" => certificates(t).await,
            "crash" => crash(t, &base).await,
            _ => panic!("no such part: {name}"),
        }
        assert!(!std::env::temp_dir().join("mxweb-keys.txt").exists());
    }

    async fn certificates(t: &Test) {
        step("a certificate Windows doesn't trust: not loaded before it is pinned");
        let (own, foreign) = (key(), key());
        let ((la, a), (lb, b)) = (listen(), listen());
        // Two devices behind one address; the second one shows the first one's certificate.
        start(la, a, b, Some(&own), &t.hits);
        start(lb, b, a, Some(&own), &t.hits);
        let pins = Pins::default();
        let home = format!("https://127.0.0.1:{a}/");
        let mut p = t.page(&home, &pins);
        p.web.load(&home);
        let e = t
            .event(&mut p, "certificate", |e| {
                matches!(e, Event::Certificate { .. })
            })
            .await;
        let Event::Certificate {
            port,
            url,
            der,
            trust,
            why,
            ..
        } = e
        else {
            unreachable!()
        };
        assert_eq!(
            (port, url.as_str(), trust),
            (a, home.as_str(), Trust::FirstUse)
        );
        assert!(der == own.1 && why.is_some());
        t.wait(300).await;
        assert!(
            t.hits.of(a, "/").is_empty(),
            "nothing was asked of the server"
        );
        assert!(
            !p.log.iter().any(|e| matches!(e, Event::Failed(_))),
            "one card, not two"
        );

        step("pinned for this port");
        pins.borrow_mut()
            .insert(a, PinLookup::Pinned(sha256(&own.1)));
        p.web.load(&home);
        let s = t.state(&mut p, "pinned", |s| at(s, &home)).await;
        assert_eq!(s.trust, Some(Accepted::Pinned));

        step(
            "the same certificate on another port, where another one is pinned: refused, by a link too",
        );
        pins.borrow_mut()
            .insert(b, PinLookup::Pinned(sha256(&foreign.1)));
        for url in [
            format!("https://127.0.0.1:{b}/"),
            format!("{home}to-other-port"),
        ] {
            p.web.load(&url);
            let e = t
                .event(&mut p, "changed", |e| {
                    matches!(e, Event::Certificate { .. })
                })
                .await;
            let Event::Certificate { port, trust, .. } = e else {
                unreachable!()
            };
            assert_eq!((port, trust), (b, Trust::Changed));
            assert!(
                t.hits.of(b, "/").is_empty(),
                "the second device never got a request"
            );
            p.web.load(&home);
            t.state(&mut p, "back at the first", |s| at(s, &home)).await;
        }

        step("https to http on the same host is stopped");
        p.web.load(&format!("{home}down"));
        t.event(&mut p, "downgrade", |e| {
            matches!(e, Event::Stopped(Stop::Downgrade { .. }))
        })
        .await;
        t.close(p);
    }

    async fn crash(t: &Test, base: &str) {
        step(
            "the engine is killed: the page says so, MyXterm goes on, the next press starts it again",
        );
        let mut p = t.page(base, &Pins::default());
        p.web.load(base);
        t.state(&mut p, "page", |s| at(s, &format!("{base}/")))
            .await;
        // Ours alone: other programs on the machine have engines, too.
        let mine = format!(
            "$p = Get-CimInstance Win32_Process -Filter \"ParentProcessId={} AND Name='msedgewebview2.exe'\"; \
             if (-not $p) {{ exit 1 }}; $p | ForEach-Object {{ taskkill /F /T /PID $_.ProcessId }}; exit 0",
            std::process::id()
        );
        let killed = std::process::Command::new("powershell")
            .args(["-NoProfile", "-Command", &mine])
            .output()
            .expect("powershell");
        assert!(killed.status.success());
        t.state(&mut p, "crash", |s| s.crashed && !s.loading).await;
        p.web.reload();
        let s = t
            .state(&mut p, "again", |s| {
                at(s, &format!("{base}/")) && !s.crashed
            })
            .await;
        assert!(s.commits >= 2);
        t.close(p);
    }
}
