//! The rules of a web tab, as pure functions tested on every OS (tab review W4, W5, W6, W14).
//!
//! - [`decide`]: whether a navigation goes ahead, decided on the origin (scheme, host, port) with the address rules
//!   of [`myxterm_sessions::web::parse_url`] (review M7), never by string prefixes.
//! - [`LiveSet`]: at most [`MAX_LIVE`] live pages; the oldest page not on screen is unloaded first.
//! - [`clean_text`]: remote text (page titles, dialog messages, file names) made safe to show.

use myxterm_sessions::web::{invisible, parse_url};

/// Where a page comes from: scheme, host (as the address parser gives it: lower case, punycode) and port.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Origin {
    pub https: bool,
    pub host: String,
    pub port: u16,
}

impl Origin {
    /// The origin of an absolute `http`/`https` address. Only the part before the path is read (a long query is
    /// not a reason to refuse); it goes through the same parser as a saved address, so a user name (`user@`), an
    /// invisible character or a host outside `a-z0-9._-` is refused here too.
    pub fn of(url: &str) -> Option<Origin> {
        let (scheme, rest) = url.split_once("://")?;
        let https = match scheme.to_ascii_lowercase().as_str() {
            "https" => true,
            "http" => false,
            _ => return None,
        };
        let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        let base = format!("{scheme}://{}/", &rest[..end]);
        let u = parse_url(&base).ok()?;
        (u.https == https).then(|| Origin {
            https: u.https,
            port: u.port.unwrap_or(if u.https { 443 } else { 80 }),
            host: u.host,
        })
    }

    /// `https://host:port` with the port only when it isn't the scheme's default (the strip's identity text).
    pub fn label(&self) -> String {
        let scheme = if self.https { "https" } else { "http" };
        let default = if self.https { 443 } else { 80 };
        let host = if self.host.contains(':') && !self.host.starts_with('[') {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        };
        if self.port == default {
            format!("{scheme}://{host}")
        } else {
            format!("{scheme}://{host}:{}", self.port)
        }
    }
}

/// What the tab knows when a navigation is asked for.
#[derive(Debug, Clone)]
pub struct NavState {
    /// The session's own origin (its saved address).
    pub home: Origin,
    /// Hosts this tab may show: the session's host, then each host the user chose "Open here" for.
    pub allowed: Vec<String>,
    /// The engine's committed top-level origin, once there is one.
    pub current: Option<Origin>,
    /// The exact address the user asked for (the saved address, Retry, "Open here"): allowed once.
    pub once: Option<String>,
    /// Hosts this tab has seen over HTTPS: the home when saved as https, every committed https page, every https
    /// address the user accepted. Plain HTTP to any of them is a downgrade, whatever page asks (recheck R1: else
    /// https://fw → http://sso (allowed) → http://fw walks around the same-host check).
    pub secure: Vec<String>,
}

impl NavState {
    pub fn new(home: Origin) -> NavState {
        NavState {
            allowed: vec![home.host.clone()],
            secure: if home.https {
                vec![home.host.clone()]
            } else {
                Vec::new()
            },
            home,
            current: None,
            once: None,
        }
    }

    /// The engine committed a top-level page: it becomes the reference, and an https one marks its host secure.
    pub fn commit(&mut self, origin: Option<Origin>) {
        if let Some(o) = origin.as_ref().filter(|o| o.https) {
            self.mark_secure(&o.host);
        }
        self.current = origin;
    }

    fn mark_secure(&mut self, host: &str) {
        if !self.secure.iter().any(|h| h == host) {
            self.secure.push(host.to_string());
        }
    }

    /// Whether the committed page is on a host other than the session's ("left fw-edge-01 → other.example").
    pub fn off_host(&self) -> bool {
        self.current
            .as_ref()
            .is_some_and(|c| c.host != self.home.host)
    }
}

/// Where a navigation is going.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    /// The tab's own page.
    Main,
    /// A frame inside the page.
    Frame,
    /// A new window (`target=_blank`, `window.open`): never opened. `user`: a click asked for it.
    NewWindow { user: bool },
}

/// Why a top-level navigation was stopped; the tab shows each one as an in-pane card or note.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stop {
    /// Not `http`/`https` (`file:`, `javascript:`, `data:`, `mailto:`, `ssh:` …): cancelled before the OS sees it.
    Scheme(String),
    /// An `http`/`https` address the address rules refuse (a user name in it, an invisible character …).
    Invalid,
    /// Another host: Open here · Copy link · Stay.
    OtherHost { url: String, host: String },
    /// `https` → `http` on the same host: the page would leave encryption.
    Downgrade { url: String, host: String },
    /// A pop-up or `window.open`: not opened. Only a user's click is offered (Open in this tab · Copy link).
    NewWindow { url: String, user: bool },
}

/// The decision on one navigation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Nav {
    Allow,
    Cancel(Stop),
}

fn scheme_of(url: &str) -> String {
    url.split_once(':')
        .map(|(s, _)| s.to_ascii_lowercase())
        .unwrap_or_default()
}

/// Whether a navigation goes ahead (tab review W5). Rules:
/// - only `http` and `https` navigate the page; frames may also load `about:`, `data:` and `blob:` (a page's own
///   content), and nothing else (a custom scheme must never reach the OS handler);
/// - the exact address the user asked for goes once;
/// - the page may move to any port of an allowed host and from `http` to `https`; `http` to any host this tab has
///   seen over `https` and any other host are stopped and asked about; frames on other hosts are not policed (the docs say so);
/// - a new window is never opened.
pub fn decide(s: &mut NavState, url: &str, target: Target) -> Nav {
    let scheme = scheme_of(url);
    let web = scheme == "http" || scheme == "https";
    match target {
        Target::NewWindow { user } => {
            return Nav::Cancel(if web {
                Stop::NewWindow {
                    url: url.to_string(),
                    user,
                }
            } else {
                Stop::Scheme(scheme)
            });
        }
        Target::Frame => {
            return if web || matches!(scheme.as_str(), "about" | "data" | "blob") {
                Nav::Allow
            } else {
                Nav::Cancel(Stop::Scheme(scheme))
            };
        }
        Target::Main => {}
    }
    if !web {
        return Nav::Cancel(Stop::Scheme(scheme));
    }
    let Some(o) = Origin::of(url) else {
        return Nav::Cancel(Stop::Invalid);
    };
    if s.once.as_deref() == Some(url) {
        s.once = None;
        if o.https {
            s.mark_secure(&o.host);
        }
        if !s.allowed.contains(&o.host) {
            s.allowed.push(o.host);
        }
        return Nav::Allow;
    }
    if !s.allowed.contains(&o.host) {
        return Nav::Cancel(Stop::OtherHost {
            url: url.to_string(),
            host: o.host,
        });
    }
    let reference = s.current.as_ref().unwrap_or(&s.home);
    let was_secure = s.secure.contains(&o.host) || (reference.host == o.host && reference.https);
    if was_secure && !o.https {
        return Nav::Cancel(Stop::Downgrade {
            url: url.to_string(),
            host: o.host,
        });
    }
    Nav::Allow
}

/// Most live web pages at once (tab review W14: a page costs a content process of 60–150 MB).
pub const MAX_LIVE: usize = 8;

/// The live pages, most recently shown first.
#[derive(Debug, Default, Clone)]
pub struct LiveSet {
    order: Vec<u64>,
}

impl LiveSet {
    pub fn len(&self) -> usize {
        self.order.len()
    }

    pub fn is_empty(&self) -> bool {
        self.order.is_empty()
    }

    pub fn contains(&self, id: u64) -> bool {
        self.order.contains(&id)
    }

    /// The page was shown: it becomes the most recent.
    pub fn touch(&mut self, id: u64) {
        if let Some(i) = self.order.iter().position(|&k| k == id) {
            let k = self.order.remove(i);
            self.order.insert(0, k);
        }
    }

    /// A page went live. Returns the pages to unload, oldest first: beyond [`MAX_LIVE`], never one in `keep` (the
    /// one on screen and the one with the keyboard). If only kept pages are left, the set stays over the cap.
    pub fn admit(&mut self, id: u64, keep: &[u64]) -> Vec<u64> {
        self.remove(id);
        self.order.insert(0, id);
        let mut out = Vec::new();
        while self.order.len() > MAX_LIVE {
            let Some(i) = self
                .order
                .iter()
                .rposition(|k| *k != id && !keep.contains(k))
            else {
                break;
            };
            out.push(self.order.remove(i));
        }
        out
    }

    pub fn remove(&mut self, id: u64) {
        self.order.retain(|&k| k != id);
    }
}

/// Remote text made safe to show: control characters become spaces, invisible and text-direction characters are
/// dropped (a U+202E would reorder what is shown beside it), runs of spaces collapse, and at most `max` characters
/// are kept (an ellipsis marks the cut).
pub fn clean_text(s: &str, max: usize) -> String {
    let mut out = String::new();
    let mut n = 0;
    let mut space = false;
    for c in s.chars() {
        if invisible(c) {
            continue;
        }
        let c = if c.is_control() || c.is_whitespace() {
            ' '
        } else {
            c
        };
        if c == ' ' {
            if space || out.is_empty() {
                continue;
            }
            space = true;
        } else {
            space = false;
        }
        if n == max {
            out.push('…');
            return out;
        }
        out.push(c);
        n += 1;
    }
    out.trim_end().to_string()
}

/// Whether a challenge for `host:port` is for the top-level page's own place (`top`: its host and port, from the
/// address being loaded or the committed one). A sign-in card and the session's user name are only ever offered
/// there (review M5, S5).
pub fn same_place(top: Option<&(String, u16)>, host: &str, port: u16) -> bool {
    top.is_some_and(|(h, p)| h.eq_ignore_ascii_case(host) && *p == port)
}

/// Whether an HTTP sign-in gets a card: only the top-level page's own host and port, and never a proxy (a proxy's
/// sign-in is refused with its own note: MyXterm doesn't sign in to proxies for a page).
pub fn sign_in_card(same_place: bool, proxy: bool) -> bool {
    same_place && !proxy
}

#[cfg(test)]
mod tests {
    #[test]
    fn sign_in_cards_only_for_the_pages_own_host_and_port_and_never_a_proxy() {
        let top = ("192.0.2.30".to_string(), 8443);
        assert!(same_place(Some(&top), "192.0.2.30", 8443));
        assert!(!same_place(Some(&top), "192.0.2.30", 443), "another port");
        assert!(!same_place(Some(&top), "192.0.2.31", 8443), "another host");
        assert!(!same_place(None, "192.0.2.30", 8443), "nothing loading");
        assert!(sign_in_card(true, false));
        assert!(!sign_in_card(true, true), "a proxy");
        assert!(!sign_in_card(false, false), "a frame or image elsewhere");
    }
    use super::*;

    fn home(url: &str) -> NavState {
        NavState::new(Origin::of(url).expect("origin"))
    }

    #[test]
    fn origins_follow_the_address_rules() {
        let o = Origin::of("https://FW.example:8443/x?y=1").expect("o");
        assert_eq!(
            o,
            Origin {
                https: true,
                host: "fw.example".into(),
                port: 8443
            }
        );
        assert_eq!(o.label(), "https://fw.example:8443");
        assert_eq!(
            Origin::of("http://192.0.2.1/").expect("o").label(),
            "http://192.0.2.1"
        );
        assert_eq!(
            Origin::of("https://[2001:db8::1]/").expect("o").label(),
            "https://[2001:db8::1]"
        );
        // A long query is no reason to refuse; the origin is what is decided on.
        let long = format!("https://h.example/login?t={}", "a".repeat(5000));
        assert_eq!(Origin::of(&long).expect("o").host, "h.example");
        // Punycode first; a user name, an invisible character or another scheme: no origin.
        assert_eq!(
            Origin::of("https://bücher.example/").expect("o").host,
            "xn--bcher-kva.example"
        );
        for bad in [
            "https://fw@evil.example/",
            "https://evil\u{200b}.example/",
            "ftp://h/",
            "javascript:alert(1)",
            "https:///x",
        ] {
            assert_eq!(Origin::of(bad), None, "{bad}");
        }
    }

    #[test]
    fn only_http_and_https_navigate_and_custom_schemes_never_go_out() {
        let mut s = home("https://fw.example/");
        for url in [
            "file:///etc/passwd",
            "javascript:alert(1)",
            "data:text/html,hi",
            "mailto:a@b.example",
            "ssh://root@fw.example",
            "rdp://fw.example",
            "ms-settings:privacy",
            "x-apple.systempreferences:com.apple",
            "blob:https://fw.example/1",
            "about:blank",
        ] {
            assert!(
                matches!(
                    decide(&mut s, url, Target::Main),
                    Nav::Cancel(Stop::Scheme(_))
                ),
                "{url}"
            );
        }
        // Frames may hold the page's own content, never an outside handler.
        for ok in [
            "about:blank",
            "about:srcdoc",
            "data:text/html,x",
            "blob:https://fw.example/1",
            "https://cdn.example/x",
        ] {
            assert_eq!(decide(&mut s, ok, Target::Frame), Nav::Allow, "{ok}");
        }
        for bad in [
            "ssh://fw.example",
            "mailto:x@y",
            "file:///tmp/x",
            "javascript:1",
        ] {
            assert!(
                matches!(
                    decide(&mut s, bad, Target::Frame),
                    Nav::Cancel(Stop::Scheme(_))
                ),
                "{bad}"
            );
        }
    }

    #[test]
    fn same_host_any_port_and_http_to_https_go_other_hosts_and_downgrades_stop() {
        let mut s = home("http://fw.example/");
        assert_eq!(
            decide(&mut s, "http://fw.example/login", Target::Main),
            Nav::Allow
        );
        // The usual appliance redirect, :80 → :443, and another port.
        assert_eq!(
            decide(&mut s, "https://fw.example/", Target::Main),
            Nav::Allow
        );
        assert_eq!(
            decide(&mut s, "https://fw.example:8443/ui", Target::Main),
            Nav::Allow
        );
        s.current = Origin::of("https://fw.example/");
        assert_eq!(
            decide(&mut s, "http://fw.example/plain", Target::Main),
            Nav::Cancel(Stop::Downgrade {
                url: "http://fw.example/plain".into(),
                host: "fw.example".into()
            })
        );
        // Another host, look-alikes included.
        for (url, host) in [
            ("https://sso.example/", "sso.example"),
            (
                "https://fw.example.evil.example/",
                "fw.example.evil.example",
            ),
            ("https://fw-example/", "fw-example"),
            ("https://xn--bcher-kva.example/", "xn--bcher-kva.example"),
        ] {
            assert_eq!(
                decide(&mut s, url, Target::Main),
                Nav::Cancel(Stop::OtherHost {
                    url: url.into(),
                    host: host.into()
                }),
                "{url}"
            );
        }
        assert_eq!(
            decide(&mut s, "https://fw@sso.example/", Target::Main),
            Nav::Cancel(Stop::Invalid)
        );
        // An https session redirected to http before anything committed: stopped too.
        let mut t = home("https://fw.example/");
        assert!(matches!(
            decide(&mut t, "http://fw.example/", Target::Main),
            Nav::Cancel(Stop::Downgrade { .. })
        ));
    }

    #[test]
    fn open_here_allows_that_address_once_and_then_its_host() {
        let mut s = home("https://fw.example/");
        let url = "https://sso.example/login?next=1";
        assert!(matches!(
            decide(&mut s, url, Target::Main),
            Nav::Cancel(Stop::OtherHost { .. })
        ));
        s.once = Some(url.into());
        assert_eq!(decide(&mut s, url, Target::Main), Nav::Allow);
        assert_eq!(s.once, None, "once only");
        // Its host is now allowed in this tab (the redirect chain of that login); a third host still stops.
        assert_eq!(
            decide(&mut s, "https://sso.example/next", Target::Main),
            Nav::Allow
        );
        assert!(matches!(
            decide(&mut s, "https://third.example/", Target::Main),
            Nav::Cancel(Stop::OtherHost { .. })
        ));
        // A once never lets a custom scheme out.
        s.once = Some("ssh://fw.example".into());
        assert!(matches!(
            decide(&mut s, "ssh://fw.example", Target::Main),
            Nav::Cancel(Stop::Scheme(_))
        ));
        // Off-host state for the strip.
        s.current = Origin::of("https://sso.example/");
        assert!(s.off_host());
        s.current = Origin::of("https://fw.example:8443/");
        assert!(!s.off_host());
    }

    #[test]
    fn plain_http_to_any_host_seen_over_https_is_a_downgrade_whatever_page_asks() {
        let down = |s: &mut NavState, url: &str| {
            matches!(
                decide(s, url, Target::Main),
                Nav::Cancel(Stop::Downgrade { .. })
            )
        };
        // https://fw, then the user accepts https://sso: neither may be reached over http afterwards.
        let mut s = home("https://fw.example/");
        s.commit(Origin::of("https://fw.example/"));
        s.once = Some("https://sso.example/login".into());
        assert_eq!(
            decide(&mut s, "https://sso.example/login", Target::Main),
            Nav::Allow
        );
        s.commit(Origin::of("https://sso.example/login"));
        assert!(
            down(&mut s, "http://sso.example/x"),
            "sso was seen over https"
        );
        assert!(
            down(&mut s, "http://fw.example/"),
            "from sso back to fw over http"
        );
        // The two-hop walk: sso accepted (any scheme) while on fw, a page on http://sso, then http://fw.
        let mut t = home("https://fw.example/");
        t.commit(Origin::of("https://fw.example/"));
        t.allowed.push("sso.example".into());
        t.once = Some("http://sso.example/".into());
        assert_eq!(
            decide(&mut t, "http://sso.example/", Target::Main),
            Nav::Allow,
            "the user accepted that exact http address"
        );
        t.commit(Origin::of("http://sso.example/"));
        assert!(
            down(&mut t, "http://fw.example/"),
            "the reference is sso now, fw is still secure"
        );
        assert!(
            down(&mut t, "http://fw.example:8080/"),
            "any port of the host"
        );
        // A host committed over https on another port counts for the host.
        let mut u = home("http://lab.example/");
        u.commit(Origin::of("https://lab.example:8443/"));
        assert!(down(&mut u, "http://lab.example/"));
        // An http-only session is unaffected: its host was never seen over https.
        let mut h = home("http://switch.example/");
        h.commit(Origin::of("http://switch.example/"));
        assert_eq!(
            decide(&mut h, "http://switch.example/next", Target::Main),
            Nav::Allow
        );
        assert_eq!(
            decide(&mut h, "https://switch.example/", Target::Main),
            Nav::Allow,
            "upgrades are fine"
        );
        h.commit(Origin::of("https://switch.example/"));
        assert!(
            down(&mut h, "http://switch.example/"),
            "but once seen over https, it is secure"
        );
    }

    #[test]
    fn new_windows_are_never_opened() {
        let mut s = home("https://fw.example/");
        assert_eq!(
            decide(
                &mut s,
                "https://fw.example/help",
                Target::NewWindow { user: true }
            ),
            Nav::Cancel(Stop::NewWindow {
                url: "https://fw.example/help".into(),
                user: true
            })
        );
        assert!(matches!(
            decide(
                &mut s,
                "https://ads.example/",
                Target::NewWindow { user: false }
            ),
            Nav::Cancel(Stop::NewWindow { user: false, .. })
        ));
        assert!(matches!(
            decide(&mut s, "mailto:x@y", Target::NewWindow { user: true }),
            Nav::Cancel(Stop::Scheme(_))
        ));
    }

    #[test]
    fn the_ninth_live_page_unloads_the_oldest_hidden_one() {
        let mut l = LiveSet::default();
        for id in 1..=8 {
            assert!(l.admit(id, &[id]).is_empty());
        }
        assert_eq!(l.len(), 8);
        // 1 is the oldest; shown again it becomes the newest, so 2 goes.
        l.touch(1);
        assert_eq!(l.admit(9, &[9]), vec![2]);
        assert!(!l.contains(2) && l.contains(1) && l.len() == 8);
        // Never the one on screen or the one with the keyboard: 3 (oldest) is kept, 4 goes.
        assert_eq!(l.admit(10, &[10, 3]), vec![4]);
        // Only kept pages left over the cap: none goes.
        let mut k = LiveSet::default();
        for id in 1..=9 {
            k.admit(id, &[]);
        }
        let all: Vec<u64> = (1..=10).collect();
        assert_eq!(k.admit(10, &all), Vec::<u64>::new());
        k.remove(10);
        assert!(!k.contains(10));
    }

    #[test]
    fn remote_text_is_cleaned_and_cut() {
        assert_eq!(
            clean_text("  Admin\u{202e}lanoitpo\n\tpanel ", 80),
            "Adminlanoitpo panel"
        );
        assert_eq!(clean_text("a\u{200b}b\u{0007}c", 80), "ab c");
        assert_eq!(clean_text("abcdef", 3), "abc…");
        assert_eq!(clean_text("", 3), "");
    }
}
