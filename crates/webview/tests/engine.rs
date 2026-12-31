//! A real `WKWebView` (macOS) on the main thread against loopback HTTP and HTTPS servers: what the tab review's
//! platform list and the code review's M11 ask for that runs without a window. Each step turns the main run loop
//! until the engine's state or events show the result; nothing leaves the machine except one DNS question: the App
//! Transport Security step loads a public name for 127.0.0.1 (`MYXTERM_WEB_ATS_NAME`, by default `nip.io`'s; CI uses
//! an /etc/hosts line and `MYXTERM_WEB_REQUIRE_ATS`, so there no name is a failure). Elsewhere this does nothing.
//!
//! This binary carries the app bundle's App Transport Security keys (build.rs embeds `ats.plist`), as the shipped app
//! does: what loads here loads there.

/// The part of libtest's command line that cargo-nextest speaks: `--list` names the one test, a run with a filter
/// that doesn't match it does nothing. (A `harness = false` binary that ran on `--list` would break nextest's listing.)
fn wanted() -> bool {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--list") {
        if cfg!(target_os = "macos") && !args.iter().any(|a| a == "--ignored") {
            println!("engine: test");
        }
        return false;
    }
    let filters: Vec<&String> = args.iter().filter(|a| !a.starts_with('-')).collect();
    filters.is_empty() || filters.iter().any(|f| "engine".contains(f.as_str()))
}

#[cfg(not(target_os = "macos"))]
fn main() {
    let _ = wanted();
}

#[cfg(target_os = "macos")]
fn main() {
    if wanted() {
        mac::run();
    }
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
mod mac {
    use myxterm_webview::{
        Config, Denied, DialogAnswer, DialogKind, Event, Origin, PageState, PinLookup, Stop, Trust,
        WebView,
    };
    use std::cell::Cell;
    use std::ffi::c_void;
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::rc::Rc;
    use std::sync::atomic::{AtomicU16, AtomicUsize, Ordering};
    use std::sync::{Arc, OnceLock};
    use std::time::{Duration, Instant};

    #[link(name = "AppKit", kind = "framework")]
    unsafe extern "C" {}

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        static kCFRunLoopDefaultMode: *const c_void;
        fn CFRunLoopRunInMode(mode: *const c_void, seconds: f64, ret: u8) -> i32;
    }

    static TLS_PORT: AtomicU16 = AtomicU16::new(0);
    /// A second loopback HTTP server: the same host as the page on another port (RS2).
    static SIDE_PORT: AtomicU16 = AtomicU16::new(0);
    static AUTH_ASKS: AtomicUsize = AtomicUsize::new(0);
    static PINGS: AtomicUsize = AtomicUsize::new(0);
    static CANARY: OnceLock<String> = OnceLock::new();

    fn spin(seconds: f64) {
        // SAFETY: the main thread's run loop, in its default mode, for a bounded time.
        unsafe {
            CFRunLoopRunInMode(kCFRunLoopDefaultMode, seconds, 0);
        }
    }

    fn page(title: &str, body: &str) -> String {
        format!("<!doctype html><title>{title}</title><body>{body}</body>")
    }

    fn script(title: &str, js: &str) -> String {
        page(title, &format!("<script>{js}</script>"))
    }

    fn read_head(s: &mut impl Read) -> Option<String> {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 4096];
        while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
            match s.read(&mut chunk) {
                Ok(0) | Err(_) => return None,
                Ok(n) => buf.extend_from_slice(&chunk[..n]),
            }
        }
        Some(String::from_utf8_lossy(&buf).to_string())
    }

    fn respond(mut s: TcpStream, port: u16) {
        let Some(req) = read_head(&mut s) else { return };
        let path = req.split_whitespace().nth(1).unwrap_or("/").to_string();
        let authed = req
            .lines()
            .any(|l| l.eq_ignore_ascii_case("authorization: basic dTpw"));
        let other = format!("http://localhost:{port}/");
        let tport = TLS_PORT.load(Ordering::Relaxed);
        let canary = CANARY.get().cloned().unwrap_or_default();
        let deny = || {
            AUTH_ASKS.fetch_add(1, Ordering::Relaxed);
            (
                "401 Unauthorized",
                "WWW-Authenticate: Basic realm=\"lab\"\r\n".to_string(),
                page("no", "no"),
            )
        };
        let (status, extra, body) = match path.as_str() {
            "/" => ("200 OK", String::new(), page("Home", "home")),
            "/alert" => ("200 OK", String::new(), script("A", "alert('hi')")),
            "/confirm" => (
                "200 OK",
                String::new(),
                script("C", "document.title = confirm('ok?') ? 'yes' : 'no'"),
            ),
            "/prompt" => (
                "200 OK",
                String::new(),
                script("Q", "document.title = prompt('name?', 'd') || 'none'"),
            ),
            "/loop" => (
                "200 OK",
                String::new(),
                script(
                    "L",
                    "for (let i = 0; i < 6; i++) alert(i); document.title = 'done'",
                ),
            ),
            "/popup" => ("200 OK", String::new(), script("P", "window.open('/x')")),
            "/other" => (
                "200 OK",
                String::new(),
                script("O", &format!("location = '{other}'")),
            ),
            "/redirect-other" => ("302 Found", format!("Location: {other}\r\n"), String::new()),
            "/to-https" => (
                "200 OK",
                String::new(),
                script("T", &format!("location = 'https://127.0.0.1:{tport}/'")),
            ),
            "/ssh" => (
                "200 OK",
                String::new(),
                script("S", "location = 'ssh://root@192.0.2.1'"),
            ),
            "/mailto" => (
                "200 OK",
                String::new(),
                script("M", "location = 'mailto:noc@example.com'"),
            ),
            "/handlers" => (
                "200 OK",
                String::new(),
                script(
                    "H",
                    "document.title = (window.webkit && window.webkit.messageHandlers && Object.keys(window.webkit.messageHandlers).length) ? 'handlers' : 'none'",
                ),
            ),
            "/download" => (
                "200 OK",
                "Content-Disposition: attachment; filename=\"backup.cfg\"\r\n".to_string(),
                "config".to_string(),
            ),
            "/auth" if authed => ("200 OK", String::new(), page("authed", "in")),
            "/auth" => deny(),
            "/authpage" if authed => {
                let imgs: String = (0..20)
                    .map(|i| format!("<img src=\"/authimg/{i}\">"))
                    .collect();
                (
                    "200 OK",
                    String::new(),
                    page(
                        "many",
                        &format!("{imgs}<script>onload = () => document.title = 'loaded'</script>"),
                    ),
                )
            }
            "/authpage" => deny(),
            p if p.starts_with("/authimg/") && authed => ("200 OK", String::new(), String::new()),
            p if p.starts_with("/authimg/") => deny(),
            "/frameauth" => (
                "200 OK",
                String::new(),
                page(
                    "F",
                    &format!(
                        "<iframe src=\"http://localhost:{port}/auth\"></iframe><img src=\"http://localhost:{port}/auth\"><script>onload = () => document.title = 'framed'</script>"
                    ),
                ),
            ),
            "/portauth" => (
                "200 OK",
                String::new(),
                page(
                    "PA",
                    &format!(
                        "<iframe src=\"http://127.0.0.1:{}/auth\"></iframe><script>onload = () => document.title = 'ported'</script>",
                        SIDE_PORT.load(Ordering::Relaxed)
                    ),
                ),
            ),
            "/camera" => (
                "200 OK",
                String::new(),
                script(
                    "cam",
                    "navigator.mediaDevices && navigator.mediaDevices.getUserMedia ? navigator.mediaDevices.getUserMedia({video: true}).then(() => document.title = 'granted', () => document.title = 'denied') : (document.title = 'denied')",
                ),
            ),
            "/setcookie" => (
                "200 OK",
                format!("Set-Cookie: canary={canary}; Max-Age=86400; Path=/\r\n"),
                script("set", "document.title = document.cookie ? 'set' : 'unset'"),
            ),
            "/showcookie" => (
                "200 OK",
                String::new(),
                script(
                    "show",
                    &format!(
                        "document.title = document.cookie.includes('{canary}') ? 'has' : 'none'"
                    ),
                ),
            ),
            "/titles" => (
                "200 OK",
                String::new(),
                script(
                    "t",
                    "for (let i = 0; i < 1000; i++) document.title = 't' + i; setTimeout(() => location = '/after', 0)",
                ),
            ),
            "/after" => ("200 OK", String::new(), page("after", "after")),
            // A dashboard that asks the server for news every second (W15's "hidden polling dashboard").
            "/poll" => (
                "200 OK",
                String::new(),
                script(
                    "poll",
                    "setInterval(() => fetch('/ping').catch(() => {}), 1000)",
                ),
            ),
            "/ping" => {
                PINGS.fetch_add(1, Ordering::Relaxed);
                ("200 OK", String::new(), "ok".to_string())
            }
            _ => ("404 Not Found", String::new(), page("404", "no")),
        };
        let head = format!(
            "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n{extra}\r\n",
            body.len()
        );
        let _ = s.write_all(head.as_bytes());
        let _ = s.write_all(body.as_bytes());
    }

    /// A loopback HTTPS server with a new self-signed certificate for 127.0.0.1 only; returns its port and the leaf.
    fn tls_server(http_port: u16) -> (u16, Vec<u8>) {
        let key = rcgen::KeyPair::generate().expect("key");
        let cert = rcgen::CertificateParams::new(vec!["127.0.0.1".to_string()])
            .expect("params")
            .self_signed(&key)
            .expect("cert");
        let der = cert.der().to_vec();
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let cfg = rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .expect("versions")
            .with_no_client_auth()
            .with_single_cert(
                vec![cert.der().clone()],
                rustls::pki_types::PrivateKeyDer::Pkcs8(key.serialize_der().into()),
            )
            .expect("server config");
        let cfg = Arc::new(cfg);
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        std::thread::spawn(move || {
            for s in listener.incoming().flatten() {
                let cfg = cfg.clone();
                std::thread::spawn(move || {
                    let Ok(conn) = rustls::ServerConnection::new(cfg) else {
                        return;
                    };
                    let mut tls = rustls::StreamOwned::new(conn, s);
                    let Some(req) = read_head(&mut tls) else {
                        return;
                    };
                    let path = req.split_whitespace().nth(1).unwrap_or("/").to_string();
                    let body = match path.as_str() {
                        "/down" => script(
                            "down",
                            &format!("location = 'http://127.0.0.1:{http_port}/'"),
                        ),
                        "/mixed" => page(
                            "secure2",
                            &format!("<img src=\"https://localhost:{port}/img.png\">"),
                        ),
                        _ => page("secure", "tls"),
                    };
                    let _ = write!(
                        tls,
                        "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = tls.flush();
                    tls.conn.send_close_notify();
                    let _ = tls.flush();
                });
            }
        });
        (port, der)
    }

    struct Page {
        view: WebView,
        rx: futures_channel::mpsc::Receiver<Event>,
        log: Vec<Event>,
    }

    impl Page {
        fn new(home: &str, pins: myxterm_webview::PinFn) -> Page {
            let (view, rx) = WebView::new(Config {
                home: Origin::of(home).expect("origin"),
                pins,
                folders: std::path::PathBuf::new(),
                behind: [0; 3],
            })
            .expect("a web view on the main thread");
            Page {
                view,
                rx,
                log: Vec::new(),
            }
        }

        fn drain(&mut self) {
            while let Ok(ev) = self.rx.try_recv() {
                self.log.push(ev);
            }
        }

        /// Turns the run loop until `want` matches an event (earlier ones are kept), or fails after 10 s.
        fn wait(&mut self, what: &str, mut want: impl FnMut(&Event) -> bool) -> Event {
            let end = Instant::now() + Duration::from_secs(10);
            loop {
                self.drain();
                if let Some(i) = self.log.iter().position(&mut want) {
                    return self.log.drain(..=i).next_back().expect("found");
                }
                if Instant::now() > end {
                    panic!("{what}: not seen in 10 s; saw {:?}", self.log);
                }
                spin(0.02);
            }
        }

        /// Turns the run loop until the engine's state matches, or fails after 10 s.
        fn until(&mut self, what: &str, want: impl Fn(&PageState) -> bool) -> PageState {
            let end = Instant::now() + Duration::from_secs(10);
            loop {
                self.drain();
                let s = self.view.state();
                if want(&s) {
                    return s;
                }
                if Instant::now() > end {
                    panic!("{what}: state {s:?}; events {:?}", self.log);
                }
                spin(0.02);
            }
        }

        fn title(&mut self, what: &str, title: &str) -> PageState {
            self.until(what, |s| s.title == title)
        }

        /// No event matching `bad` for `ms` milliseconds.
        fn none_for(&mut self, ms: u64, bad: impl Fn(&Event) -> bool) {
            let end = Instant::now() + Duration::from_millis(ms);
            while Instant::now() < end {
                spin(0.02);
                self.drain();
                if let Some(e) = self.log.iter().find(|e| bad(e)) {
                    panic!("unexpected {e:?}");
                }
            }
        }
    }

    fn step(name: &str) {
        println!("engine: {name}");
    }

    /// The class names of the app's windows.
    fn windows() -> Vec<String> {
        // SAFETY: AppKit's shared application on the main thread; public API.
        unsafe {
            let app: *mut objc2::runtime::AnyObject =
                objc2::msg_send![objc2::class!(NSApplication), sharedApplication];
            let w: *mut objc2::runtime::AnyObject = objc2::msg_send![app, windows];
            let n: usize = objc2::msg_send![w, count];
            (0..n)
                .map(|i| {
                    let win: *mut objc2::runtime::AnyObject = objc2::msg_send![w, objectAtIndex: i];
                    (*win).class().name().to_string_lossy().into_owned()
                })
                .collect()
        }
    }

    /// Files under `dir` (bounded walk) that contain `needle`.
    fn files_with(dir: &std::path::Path, needle: &[u8]) -> Vec<std::path::PathBuf> {
        let mut out = Vec::new();
        let mut stack = vec![dir.to_path_buf()];
        let mut seen = 0;
        while let Some(d) = stack.pop() {
            let Ok(rd) = std::fs::read_dir(&d) else {
                continue;
            };
            for e in rd.flatten() {
                seen += 1;
                if seen > 20_000 {
                    return out;
                }
                let p = e.path();
                let Ok(m) = e.metadata() else { continue };
                if m.is_dir() {
                    stack.push(p);
                } else if m.len() < 64 << 20
                    && std::fs::read(&p).is_ok_and(|b| b.windows(needle.len()).any(|w| w == needle))
                {
                    out.push(p);
                }
            }
        }
        out
    }

    /// M8: a device by name over plain HTTP loads under App Transport Security.
    fn ats(port: u16) {
        step("App Transport Security: a device by name over plain HTTP loads (M8)");
        // A public name for 127.0.0.1 (IP literals, localhost and .local are exempt from ATS, so they prove nothing).
        // Without NSAllowsArbitraryLoadsInWebContent in the binary's Info.plist this load fails with -1022 (checked
        // by hand on macOS 26 with a probe binary whose plist lacks the key).
        // CI names its own (an /etc/hosts line) so no third party's DNS is asked (recheck RS4).
        let name =
            std::env::var("MYXTERM_WEB_ATS_NAME").unwrap_or_else(|_| "127-0-0-1.nip.io".into());
        let name = name.as_str();
        let resolves = std::net::ToSocketAddrs::to_socket_addrs(&(name, port))
            .is_ok_and(|mut a| a.any(|a| a.ip().is_loopback()));
        if !resolves {
            // RS4: where the check must run (CI sets this), no DNS is a failure, not a skip.
            assert!(
                std::env::var("MYXTERM_WEB_REQUIRE_ATS").map_or(true, |v| v.is_empty()),
                "{name} doesn't resolve to loopback here: the ATS check can't run"
            );
            println!("engine:   NOT CHECKED: {name} doesn't resolve here (no DNS)");
            return;
        }
        let fqdn = format!("http://{name}:{port}/");
        let mut n = Page::new(&fqdn, Box::new(|_, _| PinLookup::None));
        n.view.load(&fqdn);
        let end = Instant::now() + Duration::from_secs(15);
        let failed = loop {
            spin(0.05);
            n.drain();
            let f = n.log.iter().find_map(|e| match e {
                Event::Failed(f) => Some(f.clone()),
                _ => None,
            });
            if f.is_some() || n.view.state().title == "Home" || Instant::now() > end {
                break f;
            }
        };
        let s = n.view.state();
        assert_eq!(
            (s.title.as_str(), failed),
            ("Home", None),
            "plain HTTP by name must load (-1022 is App Transport Security refusing it)"
        );
        assert_eq!(s.committed.as_deref(), Some(fqdn.as_str()));
        println!("engine:   loaded");
    }

    pub fn run() {
        // SAFETY: AppKit's shared application, made on the main thread before any view.
        unsafe {
            let _: *mut objc2::runtime::AnyObject =
                objc2::msg_send![objc2::class!(NSApplication), sharedApplication];
        }
        if std::env::var_os("MYXTERM_WEB_MEASURE").is_some() {
            return measure();
        }
        let windows_at_start = windows();
        let canary = format!(
            "MYXTERMCANARY{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        );
        CANARY.set(canary.clone()).expect("once");
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let port = listener.local_addr().expect("addr").port();
        std::thread::spawn(move || {
            for s in listener.incoming().flatten() {
                std::thread::spawn(move || respond(s, port));
            }
        });
        let side = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let side_port = side.local_addr().expect("addr").port();
        SIDE_PORT.store(side_port, Ordering::Relaxed);
        std::thread::spawn(move || {
            for s in side.incoming().flatten() {
                std::thread::spawn(move || respond(s, side_port));
            }
        });
        let (tport, leaf) = tls_server(port);
        TLS_PORT.store(tport, Ordering::Relaxed);
        let base = format!("http://127.0.0.1:{port}");
        let mut p = Page::new(&format!("{base}/"), Box::new(|_, _| PinLookup::None));

        step(
            "context menu: kept items only, through the KVO-swizzled class (M1); no link preview or force click (M9)",
        );
        let probe = p
            .view
            .probe(&[
                "WKMenuItemIdentifierCopy",
                "WKMenuItemIdentifierOpenLinkInNewWindow",
                "WKMenuItemIdentifierDownloadLinkedFile",
                "WKMenuItemIdentifierSearchWeb",
                "WKMenuItemIdentifierLookUp",
                "WKMenuItemIdentifierShareMenu",
                "WKMenuItemIdentifierOpenLink",
            ])
            .expect("the real view");
        assert_eq!(
            probe.menu_kept,
            ["WKMenuItemIdentifierCopy", "WKMenuItemIdentifierOpenLink"]
        );
        assert!(!probe.link_preview, "link preview off");
        assert_eq!(probe.force_click_recognizers, 0);

        step("load, commit, finish: the state says where the engine is (W6)");
        p.view.load(&format!("{base}/"));
        let s = p.until("home", |s| s.title == "Home" && !s.loading);
        assert_eq!(s.committed.as_deref(), Some(format!("{base}/").as_str()));
        assert!(!s.posted && !s.crashed && s.trust.is_none());

        step(
            "a thousand title changes and a navigation, nothing read meanwhile: the state is right (M4)",
        );
        p.view.load(&format!("{base}/titles"));
        let end = Instant::now() + Duration::from_secs(10);
        while Instant::now() < end {
            spin(0.05);
            // The queue isn't drained here: the page's events can't push the state aside.
            if p.view.state().title == "after" {
                break;
            }
        }
        let s = p.view.state();
        assert_eq!(s.title, "after");
        assert_eq!(
            s.committed.as_deref(),
            Some(format!("{base}/after").as_str())
        );
        p.drain();
        assert!(p.log.len() <= myxterm_webview::EVENT_QUEUE, "bounded");
        p.log.clear();

        step("no script message handlers (W9)");
        p.view.load(&format!("{base}/handlers"));
        p.title("handlers", "none");

        step("alert comes to us with the frame's origin, and waits");
        p.view.load(&format!("{base}/alert"));
        let Event::Dialog {
            id,
            kind,
            text,
            origin,
        } = p.wait("alert", |e| matches!(e, Event::Dialog { .. }))
        else {
            unreachable!()
        };
        assert_eq!((kind, text.as_str()), (DialogKind::Alert, "hi"));
        assert_eq!(origin, base);
        p.view.answer_dialog(id, DialogAnswer::Ok(String::new()));
        p.until("after alert", |s| s.title == "A" && !s.loading);

        step("confirm is answered by us (W7: never a silent no)");
        p.view.load(&format!("{base}/confirm"));
        let Event::Dialog { id, kind, .. } =
            p.wait("confirm", |e| matches!(e, Event::Dialog { .. }))
        else {
            unreachable!()
        };
        assert_eq!(kind, DialogKind::Confirm);
        p.view.answer_dialog(id, DialogAnswer::Ok(String::new()));
        p.title("yes", "yes");

        step("prompt: our text goes back");
        p.view.load(&format!("{base}/prompt"));
        let Event::Dialog { id, kind, .. } =
            p.wait("prompt", |e| matches!(e, Event::Dialog { .. }))
        else {
            unreachable!()
        };
        assert_eq!(
            kind,
            DialogKind::Prompt {
                default: "d".into()
            }
        );
        p.view.answer_dialog(id, DialogAnswer::Ok("typed".into()));
        p.title("typed", "typed");

        step("Stop dialogs from this page: the rest are answered at once (S8)");
        p.view.load(&format!("{base}/loop"));
        let Event::Dialog { id, .. } = p.wait("loop", |e| matches!(e, Event::Dialog { .. })) else {
            unreachable!()
        };
        p.view.mute_dialogs();
        p.view.answer_dialog(id, DialogAnswer::Ok(String::new()));
        p.title("done", "done");
        assert!(
            !p.log.iter().any(|e| matches!(e, Event::Dialog { .. })),
            "no more dialog cards: {:?}",
            p.log
        );

        step("window.open by a script opens nothing (the engine drops it: no window, no event)");
        p.view.load(&format!("{base}/popup"));
        p.title("popup page", "P");
        p.none_for(800, |e| matches!(e, Event::Stopped(Stop::NewWindow { .. })));

        step("another host stops with its name: by script and by a 302 (M11)");
        p.view.load(&format!("{base}/other"));
        p.wait(
            "other host",
            |e| matches!(e, Event::Stopped(Stop::OtherHost { host, .. }) if host == "localhost"),
        );
        p.view.load(&format!("{base}/redirect-other"));
        p.wait(
            "302 to another host",
            |e| matches!(e, Event::Stopped(Stop::OtherHost { host, .. }) if host == "localhost"),
        );
        assert_ne!(
            p.view.state().committed.as_deref(),
            Some(format!("http://localhost:{port}/").as_str()),
            "never committed there"
        );

        step("a custom scheme and mailto: never leave");
        p.view.load(&format!("{base}/ssh"));
        p.wait(
            "ssh",
            |e| matches!(e, Event::Stopped(Stop::Scheme(s)) if s == "ssh"),
        );
        p.view.load(&format!("{base}/mailto"));
        p.wait(
            "mailto",
            |e| matches!(e, Event::Stopped(Stop::Scheme(s)) if s == "mailto"),
        );

        step("a download is refused and named");
        p.view.load(&format!("{base}/download"));
        p.wait(
            "download",
            |e| matches!(e, Event::Download { name } if name == "backup.cfg"),
        );

        step(
            "HTTP Basic comes to us; the answer signs in; 20 more resources don't ask again (S11)",
        );
        p.view.load(&format!("{base}/auth"));
        let Event::Auth {
            id,
            realm,
            retry,
            host,
            ..
        } = p.wait("auth", |e| matches!(e, Event::Auth { .. }))
        else {
            unreachable!()
        };
        assert_eq!(
            (realm.as_str(), retry, host.as_str()),
            ("lab", false, "127.0.0.1")
        );
        p.view.answer_auth(id, Some(("u", "p")));
        p.title("authed", "authed");
        p.view.load(&format!("{base}/authpage"));
        p.title("many", "loaded");
        assert!(
            !p.log.iter().any(|e| matches!(e, Event::Auth { .. })),
            "no second sign-in card: {:?}",
            p.log
        );

        step(
            "a sign-in kept \"for session\" stays in its page: another page and a new one ask again (R3, W8)",
        );
        let asks = |q: &mut Page, what: &str| {
            q.view.load(&format!("{base}/auth"));
            let Event::Auth { id, retry, .. } = q.wait(what, |e| matches!(e, Event::Auth { .. }))
            else {
                unreachable!()
            };
            assert!(!retry, "{what}: a first ask, not a retry");
            id
        };
        let mut b = Page::new(&format!("{base}/"), Box::new(|_, _| PinLookup::None));
        let id = asks(&mut b, "a second page asks while the first is signed in");
        b.view.answer_auth(id, None);
        drop(b);
        drop(p);
        spin(0.5);
        p = Page::new(&format!("{base}/"), Box::new(|_, _| PinLookup::None));
        let id = asks(&mut p, "a new page after the signed-in one closed asks");
        p.view.answer_auth(id, None);
        p.title("a cancelled sign-in shows the server's own page", "no");

        step("a sign-in another host asks for is refused, never a card (M5)");
        p.log.clear();
        let asked = AUTH_ASKS.load(Ordering::Relaxed);
        p.view.load(&format!("{base}/frameauth"));
        p.title("framed", "framed");
        p.none_for(500, |e| matches!(e, Event::Auth { .. }));
        // WebKit itself may not ask for a cross-origin part's sign-in at all; when it does, we refuse it.
        let refused = p.log.iter().any(
            |e| matches!(e, Event::SignInRefused { host, proxy: false } if host == "localhost"),
        );
        println!(
            "engine:   the server asked {} time(s); WebKit passed it to us: {refused}",
            AUTH_ASKS.load(Ordering::Relaxed) - asked
        );
        // RS2: a case that must reach us. The page's own host on another port asks from a frame: not the page's
        // place (host and port), so refused with a note, never a card.
        p.log.clear();
        p.view.load(&format!("{base}/portauth"));
        p.title("ported", "ported");
        p.wait(
            "refused on another port",
            |e| matches!(e, Event::SignInRefused { host, proxy: false } if host == "127.0.0.1"),
        );
        assert!(!p.log.iter().any(|e| matches!(e, Event::Auth { .. })));

        step("camera: not granted");
        p.view.load(&format!("{base}/camera"));
        // The page asks for the camera; the engine must never grant it. Where the system has a camera WebKit asks our
        // delegate, which denies ("denied"); a machine without one (a CI runner on macOS 15) may leave the request
        // unanswered. Either way the page never says "granted".
        let end = Instant::now() + Duration::from_secs(10);
        let cam = loop {
            p.drain();
            let s = p.view.state();
            if s.title == "denied" || s.title == "granted" || Instant::now() > end {
                break s;
            }
            spin(0.02);
        };
        assert_ne!(cam.title, "granted", "camera: granted; events {:?}", p.log);
        let _ = Denied::Camera;

        step("http → https on the same host is followed (to the certificate check)");
        p.log.clear();
        p.view.load(&format!("{base}/to-https"));
        let Event::Certificate {
            host,
            port: cp,
            trust,
            ..
        } = p.wait("followed", |e| matches!(e, Event::Certificate { .. }))
        else {
            unreachable!()
        };
        assert_eq!(
            (host.as_str(), cp, trust),
            ("127.0.0.1", tport, Trust::FirstUse)
        );
        assert!(!p.log.iter().any(|e| matches!(e, Event::Stopped(_))));

        step("a self-signed certificate: first-use card, never loaded until pinned (W4)");
        let turl = format!("https://127.0.0.1:{tport}/");
        let pin: Rc<Cell<PinLookup>> = Rc::new(Cell::new(PinLookup::None));
        let lookup = pin.clone();
        let mut t = Page::new(
            &turl,
            Box::new(move |h, port| {
                if (h, port) == ("127.0.0.1", tport) {
                    lookup.get()
                } else {
                    PinLookup::None
                }
            }),
        );
        t.view.load(&turl);
        // `cport`, not `port`: shadowing the HTTP server's port here once sent the name-based step (M8) to the TLS
        // server, whose answer to plain HTTP is "cannot parse response" (-1017).
        let Event::Certificate {
            host,
            port: cport,
            url,
            der,
            trust,
            ..
        } = t.wait("certificate", |e| matches!(e, Event::Certificate { .. }))
        else {
            unreachable!()
        };
        assert_eq!(
            (host.as_str(), cport, url.as_str()),
            ("127.0.0.1", tport, turl.as_str())
        );
        assert_eq!(der, leaf, "the leaf the server sent");
        assert_eq!(trust, Trust::FirstUse);
        assert_eq!(t.view.committed_url(), None, "nothing committed");

        step("pinned: it loads, and the state says how it was accepted (S9)");
        pin.set(PinLookup::Pinned(myxterm_webview::policy::sha256(&der)));
        t.view.load(&turl);
        let s = t.title("secure", "secure");
        assert_eq!(s.trust, Some(myxterm_webview::Accepted::Pinned));

        step("an untrusted part from another host isn't covered by the pin (M11)");
        t.view.load(&format!("{turl}mixed"));
        t.wait(
            "subresource",
            |e| matches!(e, Event::SubresourceCertificate { host } if host == "localhost"),
        );
        t.title("mixed page", "secure2");
        assert!(!t.log.iter().any(|e| matches!(e, Event::Certificate { .. })));

        step("https → http on the same host is stopped (W5)");
        t.view.load(&format!("{turl}down"));
        t.wait(
            "downgrade",
            |e| matches!(e, Event::Stopped(Stop::Downgrade { host, .. }) if host == "127.0.0.1"),
        );

        step("another certificate on that host:port: refused, no accept-once");
        let mut other = myxterm_webview::policy::sha256(&der);
        other[0] ^= 0xff;
        pin.set(PinLookup::Pinned(other));
        let mut c = Page::new(&turl, {
            let p = pin.clone();
            Box::new(move |_, _| p.get())
        });
        c.view.load(&turl);
        c.wait("changed", |e| {
            matches!(
                e,
                Event::Certificate {
                    trust: Trust::Changed,
                    ..
                }
            )
        });
        drop(c);
        drop(t);

        step(
            "a pin lookup that panics: the load is cancelled, the page says it broke, the process lives (R2)",
        );
        let mut bad = Page::new(&turl, Box::new(|_, _| panic!("test: the pin store broke")));
        bad.view.load(&turl);
        bad.until("crashed", |s| s.crashed);
        assert!(
            !bad.log
                .iter()
                .any(|e| matches!(e, Event::Certificate { .. })),
            "no card from a broken lookup"
        );
        assert_eq!(bad.view.committed_url(), None, "nothing loaded");
        drop(bad);
        let mut after = Page::new(&format!("{base}/"), Box::new(|_, _| PinLookup::None));
        after.view.load(&format!("{base}/"));
        after.title("the next page loads", "Home");
        drop(after);

        step("two pages don't share cookies (W8)");
        let mut a = Page::new(&format!("{base}/"), Box::new(|_, _| PinLookup::None));
        a.view.load(&format!("{base}/setcookie"));
        a.title("set", "set");
        a.view.load(&format!("{base}/showcookie"));
        a.title("has", "has");
        let mut b = Page::new(&format!("{base}/"), Box::new(|_, _| PinLookup::None));
        b.view.load(&format!("{base}/showcookie"));
        b.title("none", "none");
        drop(a);
        drop(b);
        spin(1.0);

        step("the canary cookie is nowhere on disk after close (W8)");
        let exe = std::env::current_exe().expect("exe");
        let name = exe
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .to_string();
        let home = std::path::PathBuf::from(std::env::var("HOME").expect("HOME"));
        let user_dir = |which: &str| {
            std::process::Command::new("/usr/bin/getconf")
                .arg(which)
                .output()
                .map(|o| std::path::PathBuf::from(String::from_utf8_lossy(&o.stdout).trim()))
                .ok()
        };
        let mut places = vec![
            home.join("Library/WebKit").join(&name),
            home.join("Library/Caches").join(&name),
            home.join("Library/HTTPStorages").join(&name),
            home.join("Library/Cookies"),
        ];
        for which in ["DARWIN_USER_CACHE_DIR", "DARWIN_USER_TEMP_DIR"] {
            if let Some(d) = user_dir(which) {
                places.push(d.join(&name));
                places.push(d.join("com.apple.WebKit.Networking"));
                places.push(d.join("com.apple.WebKit.WebContent"));
            }
        }
        places.retain(|p| p.exists());
        let found: Vec<_> = places
            .iter()
            .flat_map(|p| files_with(p, canary.as_bytes()))
            .collect();
        assert!(found.is_empty(), "the canary is on disk: {found:?}");
        println!("engine:   searched {places:?}");

        ats(port);

        step("no window and no child process of ours (W7, W1)");
        // TUINSWindow is the system's text-input indicator (TextInputUI), made once a text field had focus; not ours.
        let made: Vec<String> = windows()
            .into_iter()
            .filter(|w| !windows_at_start.contains(w) && !w.starts_with("TUI"))
            .collect();
        assert!(made.is_empty(), "windows were made: {made:?}");
        let kids = std::process::Command::new("/usr/bin/pgrep")
            .args(["-P", &std::process::id().to_string()])
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .unwrap_or_default();
        assert!(kids.is_empty(), "child processes: {kids}");

        step("a dialog left open is answered when the page goes");
        p.view.load(&format!("{base}/alert"));
        p.wait("alert again", |e| matches!(e, Event::Dialog { .. }));
        drop(p);
        spin(0.2);
        println!("engine: ok");
    }

    /// The engine's processes (content, networking, GPU) now: pid → (CPU seconds, RSS KiB).
    fn webkit_processes() -> std::collections::HashMap<u32, (f64, u64)> {
        let out = std::process::Command::new("/bin/ps")
            .args(["-axo", "pid=,time=,rss=,comm="])
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
            .unwrap_or_default();
        out.lines()
            .filter(|l| l.contains("com.apple.WebKit."))
            .filter_map(|l| {
                let mut f = l.split_whitespace();
                let pid = f.next()?.parse().ok()?;
                let time = f.next()?;
                let rss = f.next()?.parse().ok()?;
                // [[dd-]hh:]mm:ss.ss
                let secs = time.split(':').rev().enumerate().fold(0.0, |acc, (i, p)| {
                    let p = p.rsplit('-').next().unwrap_or(p);
                    acc + p.parse::<f64>().unwrap_or(0.0) * 60f64.powi(i as i32)
                });
                Some((pid, (secs, rss)))
            })
            .collect()
    }

    fn own_cpu() -> f64 {
        // SAFETY: getrusage fills the struct it is given.
        unsafe {
            let mut r: libc_rusage = std::mem::zeroed();
            getrusage(0, &mut r);
            let t = |v: Timeval| v.sec as f64 + v.usec as f64 / 1e6;
            t(r.utime) + t(r.stime)
        }
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Timeval {
        sec: i64,
        usec: i32,
    }

    #[repr(C)]
    struct libc_rusage {
        utime: Timeval,
        stime: Timeval,
        rest: [i64; 14],
    }

    unsafe extern "C" {
        fn getrusage(who: i32, usage: *mut libc_rusage) -> i32;
    }

    /// W15 hand numbers (`MYXTERM_WEB_MEASURE=1`): with 1 and with 8 pages that poll the loopback server every second
    /// and are in no window (as a hidden tab's page: GPUI hides it), the CPU used over 30 s by this process and by
    /// the engine's processes started for it, and their memory. Prints; asserts nothing.
    fn measure() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let port = listener.local_addr().expect("addr").port();
        std::thread::spawn(move || {
            for s in listener.incoming().flatten() {
                std::thread::spawn(move || respond(s, port));
            }
        });
        let base = format!("http://127.0.0.1:{port}");
        let others: std::collections::HashSet<u32> = webkit_processes().keys().copied().collect();
        let mut pages = Vec::new();
        for n in [1usize, 8] {
            while pages.len() < n {
                let mut p = Page::new(&format!("{base}/"), Box::new(|_, _| PinLookup::None));
                p.view.load(&format!("{base}/poll"));
                p.title("poll", "poll");
                pages.push(p);
            }
            // Settle, then measure 30 s of an idle app with n hidden polling pages.
            let settle = Instant::now() + Duration::from_secs(10);
            while Instant::now() < settle {
                spin(0.25);
            }
            let ours = |m: &std::collections::HashMap<u32, (f64, u64)>| {
                m.iter()
                    .filter(|(pid, _)| !others.contains(pid))
                    .map(|(pid, v)| (*pid, *v))
                    .collect::<std::collections::HashMap<u32, (f64, u64)>>()
            };
            let (c0, w0, p0) = (
                own_cpu(),
                ours(&webkit_processes()),
                PINGS.load(Ordering::Relaxed),
            );
            let end = Instant::now() + Duration::from_secs(30);
            while Instant::now() < end {
                spin(0.25);
                for p in &mut pages {
                    p.drain();
                }
            }
            let (c1, w1, p1) = (
                own_cpu(),
                ours(&webkit_processes()),
                PINGS.load(Ordering::Relaxed),
            );
            let engine_cpu: f64 = w1
                .iter()
                .map(|(pid, (t, _))| t - w0.get(pid).map_or(0.0, |v| v.0))
                .sum();
            let rss: u64 = w1.values().map(|v| v.1).sum();
            println!(
                "measure: {n} page(s): this process {:.2} % of a core; engine processes ({}) {:.2} % of a core; engine RSS {} MiB in all, {} MiB per page; polls {} in 30 s (a visible page would make {})",
                (c1 - c0) / 30.0 * 100.0,
                w1.len(),
                engine_cpu / 30.0 * 100.0,
                rss / 1024,
                rss / 1024 / n as u64,
                p1 - p0,
                30 * n
            );
        }
        drop(pages);
        println!("measure: done");
    }
}
