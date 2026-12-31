//! `ssh://` and `telnet://` links of other programs (SESS-004): a browser, a mail, a wiki. What is read of one is
//! `myxterm_links`; here is what a person sees of it: a card with exactly where it leads, and nothing connects before one of
//! its rows is pressed.
//!
//! Whoever wrote the link is a stranger, and a page can open one while the user types here. So the card comes by itself only
//! if nobody used MyXterm a moment ago; otherwise a message says that a link waits. Enter alone never connects, and a press
//! right after the card came doesn't count.

use super::app_lock::{Pass, WayIn};
use super::notices::Closed;
use super::toasts::ToastAction;
use super::*;
use futures::StreamExt as _;
use futures::channel::mpsc;
use myxterm_links::{Link, Scheme};
use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Links that wait to be looked at; more are dropped. A page can ask for any number.
const MAX: usize = 8;
/// Saved sessions the card offers.
const SHOWN: usize = 4;
/// What is pressed sooner was meant for something else.
const ARMING: Duration = Duration::from_millis(700);
/// Somebody is using MyXterm if the last key or click is not older than this.
const CALM: Duration = Duration::from_secs(3);

/// What the system hands over (macOS), until the window takes it.
static FROM_SYSTEM: Mutex<Option<mpsc::Receiver<Vec<String>>>> = Mutex::new(None);

/// Called once, before the app runs. Only macOS calls back; elsewhere a link comes as an argument (`cli`, `handover`).
pub(crate) fn listen(app: &gpui::Application) {
    let (mut tx, rx) = mpsc::channel(MAX);
    *FROM_SYSTEM.lock().unwrap_or_else(|p| p.into_inner()) = Some(rx);
    app.on_open_urls(move |links| {
        let links = links.iter().take(MAX).map(|l| clean(l)).collect();
        let _ = tx.try_send(links);
    });
}

/// `text` as it goes on from here: without a password, and empty if it can't be read.
pub(crate) fn clean(text: &str) -> String {
    Link::read(text).map(|l| l.clean()).unwrap_or_default()
}

#[derive(Default)]
pub(super) struct Links {
    waiting: VecDeque<Link>,
    /// The message that says so.
    toast: u64,
    _task: Option<gpui::Task<()>>,
}

/// What a row of the card opens.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Way {
    Saved {
        id: String,
        name: String,
        env: Option<String>,
        target: String,
    },
    New,
}

struct Go(Link, Way);

struct LinkSheet {
    link: Link,
    ways: Vec<Way>,
    /// Saved sessions there are besides the ones shown.
    more: usize,
    /// A saved PROD session is at that address.
    prod: bool,
    since: Instant,
    focus: FocusHandle,
}

impl gpui::EventEmitter<Closed> for LinkSheet {}
impl gpui::EventEmitter<Go> for LinkSheet {}

/// The saved sessions that lead where `l` leads: same kind, host and port, and no other user name.
fn saved<'a>(l: &'a Link, all: &'a [Entry]) -> impl Iterator<Item = &'a Entry> {
    let kind = match l.scheme {
        Scheme::Ssh => Kind::Ssh,
        Scheme::Telnet => Kind::Telnet,
    };
    all.iter().filter(move |e| {
        e.kind == kind
            && e.host.trim().eq_ignore_ascii_case(&l.host)
            && e.port.unwrap_or(l.scheme.port()) == l.port()
            && (l.user.is_none() || l.user == e.user)
    })
}

impl LinkSheet {
    fn new(link: Link, all: &[Entry], cx: &mut Context<Self>) -> LinkSheet {
        let mut ways: Vec<Way> = saved(&link, all)
            .map(|e| Way::Saved {
                id: e.id.clone(),
                name: crate::cli::path_of(e),
                env: e.environment.clone(),
                target: Link {
                    user: e.user.clone(),
                    ..link.clone()
                }
                .target(),
            })
            .collect();
        let more = ways.len().saturating_sub(SHOWN);
        ways.truncate(SHOWN);
        ways.push(Way::New);
        let prod = match link.scheme {
            Scheme::Ssh => crate::ssh_tab::hop_is_prod(&link.host, link.port(), all),
            Scheme::Telnet => all.iter().any(|e| {
                e.kind == Kind::Telnet
                    && crate::close_sheet::is_prod(e.environment.as_deref())
                    && e.host.trim().eq_ignore_ascii_case(&link.host)
            }),
        };
        LinkSheet {
            link,
            ways,
            more,
            prod,
            since: cx.background_executor().now(),
            focus: cx.focus_handle(),
        }
    }

    fn press(&mut self, i: usize, cx: &mut Context<Self>) {
        if cx.background_executor().now() < self.since + ARMING {
            return;
        }
        if let Some(way) = self.ways.get(i) {
            let go = Go(self.link.clone(), way.clone());
            cx.emit(go);
            cx.emit(Closed);
        }
    }

    fn row(&self, i: usize, way: &Way, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let (name, env, target) = match way {
            Way::Saved {
                name, env, target, ..
            } => (
                tr!("Open the saved session {name}", name = name),
                env.clone(),
                target.clone(),
            ),
            Way::New => (
                tr!("Connect without a saved session").to_owned(),
                self.prod.then(|| "prod".to_owned()),
                self.link.target(),
            ),
        };
        focusable(div().id(("link-way", i)))
            .debug_selector(move || format!("link-way-{i}"))
            .role(gpui::Role::Button)
            .aria_label(format!("{name}, {target}"))
            .w_full()
            .min_h(px(40.0))
            .px_3()
            .py_1()
            .flex()
            .items_center()
            .gap_2()
            .rounded(px(size::R_MD))
            .bg(c(color::RAISED))
            .border_1()
            .border_color(c(color::SEPARATOR_STRONG))
            .cursor_pointer()
            .hover(|s| s.bg(c(color::HOVER)))
            .on_click(cx.listener(move |s, _, _, cx| s.press(i, cx)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(div().text_color(c(color::TEXT)).child(name))
                    .child(
                        div()
                            .font_family(theme::MONO_FONT)
                            .text_size(px(size::UI_SECONDARY))
                            .text_color(c(color::TEXT_SECONDARY))
                            .child(target),
                    ),
            )
            .when_some(env, |d, env| d.child(env_plate(&env, true)))
    }
}

impl Render for LinkSheet {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let note = |text: &'static str| {
            div()
                .flex()
                .items_start()
                .gap_2()
                .text_color(c(color::TEXT))
                .child(icon("warning", 14.0, color::WARN))
                .child(div().flex_1().min_w_0().child(text))
        };
        let title = match self.link.scheme {
            Scheme::Ssh => tr!("Open an SSH link?"),
            Scheme::Telnet => tr!("Open a Telnet link?"),
        };
        let rows: Vec<_> = (self.ways.iter().enumerate())
            .map(|(i, w)| self.row(i, w, cx))
            .collect();
        super::notices::sheet_frame("link-card", title, &self.focus, 520.0)
            .on_key_down(cx.listener(|_, ev: &KeyDownEvent, _, cx| {
                if ev.keystroke.key == "escape" {
                    cx.emit(Closed);
                    cx.stop_propagation();
                }
            }))
            .child(
                div()
                    .debug_selector(|| "link-target".into())
                    .font_family(theme::MONO_FONT)
                    .text_color(c(color::TEXT))
                    .child(self.link.target()),
            )
            .child(div().text_color(c(color::TEXT_SECONDARY)).child(tr!(
                "Another program asked MyXterm to open it. Nothing connects until you choose."
            )))
            .children(self.link.had_password.then(|| {
                note(tr!(
                    safety,
                    "There was a password in the link. MyXterm didn't keep it: whoever sees the link sees the password."
                ))
            }))
            .children((self.link.scheme == Scheme::Telnet).then(|| {
                note(tr!(
                    safety,
                    "Telnet is not encrypted: what you type, passwords too, can be read on the way."
                ))
            }))
            .children(rows)
            .children((self.more > 0).then(|| {
                div().text_color(c(color::TEXT_TERTIARY)).child(trn!(
                    n = self.more,
                    one = "{n} more saved session leads there. Open it from the session list.",
                    other = "{n} more saved sessions lead there. Open them from the session list."
                ))
            }))
            .footer(
                div().flex().flex_none().child(div().flex_1()).child(
                    Workspace::button(
                        "link-cancel",
                        "",
                        tr!(button, ctx = "link card", "Don't open"),
                        false,
                    )
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(Closed))),
                ),
            )
            .finish()
    }
}

impl Workspace {
    /// Takes the links of this start and those that the system hands over from now on.
    pub(super) fn take_links(&mut self, cx: &mut Context<Self>) {
        if let Some(l) = crate::cli::link_asked() {
            self.links_in(vec![l], cx);
        }
        let rx = (FROM_SYSTEM.lock().unwrap_or_else(|p| p.into_inner())).take();
        let Some(mut rx) = rx else { return };
        self.links._task = Some(cx.spawn(async move |ws, cx| {
            while let Some(links) = rx.next().await {
                if ws.update(cx, |ws, cx| ws.links_in(links, cx)).is_err() {
                    return;
                }
            }
        }));
    }

    /// Links that came in, each as [`clean`] left it.
    pub(super) fn links_in(&mut self, links: Vec<String>, cx: &mut Context<Self>) {
        if self.way_in(WayIn::Link, cx) != Pass::Go {
            return self.lock_later(move |ws, _, cx| ws.links_in(links, cx));
        }
        for l in links {
            match Link::read(&l) {
                None => self.push_hint(
                    tr!("A link was not opened: MyXterm reads only ssh:// and telnet:// with a user name, a host and a port.").into(),
                    cx,
                ),
                Some(l) if self.links.waiting.len() < MAX && !self.links.waiting.contains(&l) => {
                    self.links.waiting.push_back(l)
                }
                Some(_) => {}
            }
        }
        if self.links.waiting.is_empty() {
            return;
        }
        let calm = self.unused_for(cx).is_none_or(|t| t >= CALM);
        self.in_main(cx, move |ws, window, cx| {
            let free = ws.sheet.is_none()
                && !ws.asks_in(window)
                && ws.palette.is_none()
                && ws.menu.is_none();
            if !(calm && free) {
                return ws.say_link(cx);
            }
            if ws.tray_hidden() {
                ws.tray_show(true, cx);
            }
            cx.activate(true);
            window.activate_window();
            ws.show_link(window, cx);
        });
    }

    /// The message about links that wait, and no keyboard moves.
    fn say_link(&mut self, cx: &mut Context<Self>) {
        let old = self.links.toast;
        self.toasts.retain(|t| t.id != old);
        let Some(l) = self.links.waiting.front() else {
            return;
        };
        let target = format!("{}://{}", l.scheme.name(), l.target());
        let text = match self.links.waiting.len() {
            1 => tr!(
                "Another program wants to open {target}. Nothing is connected.",
                target = target
            ),
            n => tr!(
                "Links of other programs wait: {n}. The first is {target}. Nothing is connected.",
                n = n,
                target = target
            ),
        };
        self.links.toast = self.push_toast_with(text, Some(ToastAction::ShowLink), cx);
    }

    /// The card of the first link that waits.
    pub(super) fn show_link(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.sheet.is_some() {
            return self.say_link(cx);
        }
        let Some(link) = self.links.waiting.pop_front() else {
            return;
        };
        let old = self.links.toast;
        self.toasts.retain(|t| t.id != old);
        let sheet = cx.new(|cx| LinkSheet::new(link, self.saved_entries(), cx));
        let focus = sheet.read(cx).focus.clone();
        self.open_sheet(sheet.clone(), &focus, window, cx);
        let go = self.hub_subscribe(&sheet, cx, |ws, _, Go(link, way), _, cx| {
            // First the card gives the keyboard back, then the new tab takes it.
            let (link, way) = (link.clone(), way.clone());
            ws.in_main(cx, move |ws, window, cx| {
                ws.open_link(&link, &way, window, cx)
            });
        });
        let closed = self.hub_subscribe(&sheet, cx, |ws, _, _: &Closed, _, cx| ws.say_link(cx));
        self._subs.extend([go, closed]);
    }

    fn open_link(&mut self, l: &Link, way: &Way, window: &mut Window, cx: &mut Context<Self>) {
        match (way, l.scheme) {
            (Way::Saved { id, .. }, _) => {
                if let Some(e) = self.saved_entry(id).cloned() {
                    self.open_entry(&e, false, window, cx);
                }
            }
            (Way::New, Scheme::Ssh) => {
                let target = SshTarget {
                    user: l.user.clone(),
                    host: l.host.clone(),
                    port: l.port,
                    ..SshTarget::default()
                };
                self.open_quick(target, false, window, cx);
            }
            (Way::New, Scheme::Telnet) => self.open_telnet_at(l.host.clone(), l.port(), window, cx),
        }
    }

    #[cfg(all(test, target_os = "macos"))]
    pub(super) fn link_for_picture(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let link = Link::read("ssh://ops:x@192.0.2.44:2222").expect("link");
        let sheet = cx.new(|cx| {
            let mut s = LinkSheet::new(link, &[], cx);
            s.ways.insert(
                0,
                Way::Saved {
                    id: "x".into(),
                    name: "Prod/web-1".into(),
                    env: Some("prod".into()),
                    target: s.link.target(),
                },
            );
            s.prod = true;
            s
        });
        let focus = sheet.read(cx).focus.clone();
        self.open_sheet(sheet, &focus, window, cx);
    }
}

#[cfg(test)]
#[path = "link_card_tests.rs"]
mod tests;
