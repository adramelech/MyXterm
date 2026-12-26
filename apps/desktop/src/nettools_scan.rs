//! Network tools > Network scan (TOOL-101): which computers of a network are there, and "open as" on what they offer.
//! The scanner is `myxterm_nettools::scan`; this is its page. It starts only with its button, one scan at a time.

use crate::assets::icon;
use crate::nettools_serve::chip;
use crate::nettools_view::{caption, check_box, form_card, form_row};
use crate::text_input::TextInput;
use crate::theme::{self, c, color, size};
use crate::workspace::Workspace;
use futures::StreamExt;
use gpui::{Context, Entity, EventEmitter, Task, Window, div, prelude::*, px};
use myxterm_l10n::{tr, trn};
use myxterm_nettools::{
    Event, Outcome, Run,
    own::{self, Own},
    scan::{self, Ask, Found, Open, Part, Plan, Seen, Step},
};
use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr};

/// Rows drawn; the CSV file has all of them.
const MAX_SHOWN: usize = 250;

/// How a found port is opened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpenAs {
    Ssh,
    Telnet,
    Rdp,
    Vnc,
    Http,
    Https,
}

impl OpenAs {
    /// By what the server said, else by the usual number.
    pub fn of(o: &Open) -> Option<OpenAs> {
        if o.line.as_deref().is_some_and(|l| l.starts_with("SSH-")) {
            return Some(OpenAs::Ssh);
        }
        Some(match o.port {
            22 => OpenAs::Ssh,
            23 => OpenAs::Telnet,
            3389 => OpenAs::Rdp,
            5900..=5909 => OpenAs::Vnc,
            80 | 8080 => OpenAs::Http,
            443 | 8443 => OpenAs::Https,
            _ => return None,
        })
    }

    fn name(self) -> &'static str {
        // l10n: not-ui protocol names
        match self {
            OpenAs::Ssh => "SSH",
            OpenAs::Telnet => "Telnet",
            OpenAs::Rdp => "RDP",
            OpenAs::Vnc => "VNC",
            OpenAs::Http => "HTTP",
            OpenAs::Https => "HTTPS",
        }
    }
}

/// A click on a found port.
#[derive(Clone, Copy)]
pub struct ScanOpen {
    pub how: OpenAs,
    pub ip: Ipv4Addr,
    pub port: u16,
}

impl ScanOpen {
    /// The RDP or VNC session of it, as if its address was typed.
    pub fn desktop(self) -> Option<myxterm_sessions::Entry> {
        // l10n: not-ui addresses
        let scheme = match self.how {
            OpenAs::Rdp => "rdp",
            OpenAs::Vnc => "vnc",
            _ => return None,
        };
        crate::palette::desktop_entry(&format!("{scheme}://{}:{}", self.ip, self.port))
    }
}

impl EventEmitter<ScanOpen> for ScanView {}

pub struct ScanView {
    net: Entity<TextInput>,
    ports: Entity<TextInput>,
    names: bool,
    /// Networks of this computer, to choose with a click.
    offers: Vec<(String, String)>,
    /// The field got its first value from `offers`.
    filled: bool,
    run: Option<Run>,
    /// "Yes, scan it" is asked for this plan.
    asked: Option<(Plan, Ask)>,
    found: BTreeMap<Ipv4Addr, Found>,
    progress: Option<(Part, u32, u32)>,
    end: Option<Outcome>,
    notes: Vec<String>,
    error: Option<String>,
    saved: Option<String>,
    _task: Option<Task<()>>,
    _look: Option<Task<()>>,
}

impl ScanView {
    pub fn new(cx: &mut Context<Self>) -> ScanView {
        let field = |hint: &str, value: &str, cx: &mut Context<Self>| {
            let (hint, value) = (hint.to_string(), value.to_string());
            cx.new(move |cx| {
                TextInput::new(&hint, &value, cx)
                    .mono()
                    .first_line_paste()
                    .max_len(400)
            })
        };
        ScanView {
            net: field("192.0.2.0/24", "", cx), // l10n: not-ui an example network
            ports: field(
                tr!("empty: only look who is there"),
                scan::DEFAULT_PORTS,
                cx,
            ),
            names: true,
            offers: Vec::new(),
            filled: false,
            run: None,
            asked: None,
            found: BTreeMap::new(),
            progress: None,
            end: None,
            notes: Vec::new(),
            error: None,
            saved: None,
            _task: None,
            _look: None,
        }
    }

    pub fn running(&self) -> bool {
        self.run.is_some()
    }

    /// The page came up: offers the networks this computer is in. Nothing is sent.
    pub fn shown(&mut self, cx: &mut Context<Self>) {
        let look = cx
            .background_executor()
            .spawn(async { (own::addresses(), own::main_address()) });
        self._look = Some(cx.spawn(async move |this, cx| {
            let (own, main) = look.await;
            let _ = this.update(cx, |v, cx| v.offer(own, main, cx));
        }));
    }

    pub(crate) fn offer(&mut self, own: Vec<Own>, main: Option<IpAddr>, cx: &mut Context<Self>) {
        self.offers.clear();
        // The network with the way out first.
        let (first, rest): (Vec<Own>, Vec<Own>) = own.into_iter().partition(|o| Some(o.ip) == main);
        for o in first.iter().chain(&rest) {
            if let Some(net) = scan::suggested(o)
                && !self.offers.iter().any(|(n, _)| *n == net)
            {
                self.offers.push((net, o.card.clone()));
            }
        }
        if !self.filled
            && self.net.read(cx).text().is_empty()
            && let Some((net, _)) = self.offers.first().cloned()
        {
            self.net.update(cx, |t, cx| t.set_text(&net, cx));
        }
        self.filled = true;
        cx.notify();
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        if self.running() {
            return;
        }
        (self.error, self.saved) = (None, None);
        let (net, ports) = (self.net.read(cx).text(), self.ports.read(cx).text());
        let plan = match scan::plan(&net, &ports, self.names) {
            Ok(p) => p,
            Err(e) => {
                (self.error, self.asked) = (Some(e), None);
                cx.notify();
                return;
            }
        };
        // Asked for exactly this; a change of the fields asks again.
        let yes = self.asked.take().is_some_and(|(p, _)| p == plan);
        if let Some(ask) = plan.ask()
            && !yes
        {
            self.asked = Some((plan, ask));
            cx.notify();
            return;
        }
        let (tx, mut rx) = futures::channel::mpsc::unbounded::<Event>();
        match scan::scan(plan, move |e| {
            let _ = tx.unbounded_send(e);
        }) {
            Err(e) => self.error = Some(e),
            Ok(run) => {
                self.run = Some(run);
                self.found.clear();
                self.notes.clear();
                (self.progress, self.end) = (None, None);
                self._task = Some(cx.spawn(async move |this, cx| {
                    while let Some(e) = rx.next().await {
                        // What came together is drawn once.
                        let mut all = vec![e];
                        while let Ok(more) = rx.try_recv() {
                            all.push(more);
                        }
                        let told = this.update(cx, |v, cx| {
                            for e in all {
                                v.handle(e);
                            }
                            cx.notify();
                        });
                        if told.is_err() {
                            break;
                        }
                    }
                }));
            }
        }
        cx.notify();
    }

    pub(crate) fn handle(&mut self, e: Event) {
        match e {
            Event::Scan(Step::Host(f)) => {
                self.found.insert(f.ip, *f);
            }
            Event::Scan(Step::Progress { part, done, all }) => {
                self.progress = Some((part, done, all));
            }
            Event::Scan(Step::NoNames) => self.notes.push(
                tr!("This computer's name server doesn't answer: no names.").into(),
            ),
            Event::Scan(Step::LocalNetwork) => self.notes.push(tr!("macOS keeps MyXterm from the local network. Allow it in System Settings > Privacy & Security > Local Network.").into()),
            Event::Finished(o) => {
                (self.run, self.progress) = (None, None);
                self.end = Some(o);
            }
            _ => {}
        }
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let body = csv(self.found.values());
        let dir = crate::platform::downloads_dir();
        // l10n: not-ui a file name
        let rx = cx.prompt_for_new_path(&dir, Some("network-scan.csv"));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(path))) = rx.await else { return };
            let done = myxterm_sessionlog::save_atomic(&path, |f| {
                use std::io::Write as _;
                f.write_all(body.as_bytes())
            });
            let _ = this.update(cx, |v, cx| {
                match done {
                    Ok(()) => v.saved = Some(tr!("Saved to {path}", path = path.display())),
                    Err(e) => {
                        v.error = Some(tr!(
                            "Couldn't save {path}: {e}",
                            path = path.display(),
                            e = e
                        ));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn form(&self, cx: &mut Context<Self>) -> gpui::Div {
        let mut offers = div().flex().flex_wrap().gap_2();
        let now = self.net.read(cx).text();
        for (i, (net, card)) in self.offers.iter().take(8).enumerate() {
            let set = net.clone();
            offers = offers.child(
                chip(
                    ("scan-net", i),
                    *net == now,
                    format!("{net} \u{00b7} {card}"),
                )
                .on_click(cx.listener(move |v, _, _, cx| {
                    v.net.update(cx, |t, cx| t.set_text(&set, cx));
                    v.asked = None;
                    cx.notify();
                })),
            );
        }
        let running = self.running();
        let asked = self.asked.as_ref().map(|(_, a)| match a {
            Ask::Many(n) => tr!(
                "{n} addresses: that takes minutes and shows in the logs of firewalls. Scan them all?",
                n = n
            ),
            Ask::Public => tr!("There are addresses of the internet among these, not of a private network. Scan only what you are allowed to scan. Go on?").to_string(),
        });
        let button = if running {
            Workspace::button(
                "scan-stop",
                "close",
                tr!(ctx = "network tools", "Stop"),
                false,
            )
            .on_click(cx.listener(|v, _, _, cx| {
                if let Some(r) = &v.run {
                    r.stop();
                }
                cx.notify();
            }))
        } else {
            let label = match asked {
                Some(_) => tr!("Yes, scan"),
                None => tr!(ctx = "network tools", "Start"),
            };
            Workspace::button("scan-start", "chevron-right", label, true)
                .on_click(cx.listener(|v, _, _, cx| v.start(cx)))
        };
        form_card()
            .child(form_row(
                tr!(ctx = "network tools form", "Network"),
                self.net.clone().into_any_element(),
            ))
            .when(self.offers.len() > 1, |d| {
                d.child(form_row("", offers.into_any_element()))
            })
            .child(form_row(
                tr!(ctx = "network tools form", "Ports"),
                self.ports.clone().into_any_element(),
            ))
            .child(form_row(
                "",
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        check_box("scan-names", self.names, tr!("Ask the name server for names"))
                            .on_click(cx.listener(|v, _, _, cx| {
                                v.names = !v.names;
                                cx.notify();
                            })),
                    )
                    .child(caption(tr!("For your own network. Whole TCP connections, ping and this computer's ARP table; at most 200 connections a second. Up to 4096 addresses and 32 ports.")))
                    .into_any_element(),
            ))
            .when_some(self.error.clone(), |d, e| {
                d.child(div().text_color(c(color::ERROR)).child(e))
            })
            .when_some(asked, |d, t| {
                d.child(
                    div()
                        .debug_selector(|| "scan-ask".into())
                        .text_color(c(color::WARN))
                        .child(t),
                )
            })
            .child(div().flex().justify_end().pt_1().child(button))
    }

    fn status(&self) -> Option<String> {
        if let Some((part, done, all)) = self.progress {
            return Some(match part {
                Part::Looking => tr!(
                    "Looking who is there: {done} of {all}",
                    done = done,
                    all = all
                ),
                Part::Pinging => tr!(
                    "Asking the quiet ones with ping: {done} of {all}",
                    done = done,
                    all = all
                ),
                Part::Names => tr!("Looking up names: {done} of {all}", done = done, all = all),
                Part::Ports => tr!("Trying ports: {done} of {all}", done = done, all = all),
            });
        }
        if self.running() {
            return Some(tr!("The scan is starting\u{2026}").into());
        }
        Some(match self.end.as_ref()? {
            Outcome::Done => tr!(ctx = "network tools status", "Done").into(),
            Outcome::Stopped => tr!(ctx = "network tools status", "Stopped").into(),
            Outcome::TimedOut => tr!("Stopped: it took too long. What was found so far:").into(),
            Outcome::Failed(e) => tr!("The scan ended with an error: {m}", m = e),
        })
    }

    fn results(&self, cx: &mut Context<Self>) -> gpui::Div {
        let n = self.found.len();
        let count = trn!(
            n = n,
            one = "{n} computer found",
            other = "{n} computers found"
        );
        let mut list = div()
            .flex()
            .flex_col()
            .rounded(px(8.0))
            .border_1()
            .border_color(c(color::SEPARATOR))
            .bg(c(color::SURFACE))
            .px_3()
            .py_2()
            .gap(px(4.0))
            .font_family(theme::MONO_FONT)
            .text_size(px(size::UI_SECONDARY));
        for f in self.found.values().take(MAX_SHOWN) {
            list = list.child(self.row(f, cx));
        }
        if n > MAX_SHOWN {
            list = list.child(
                div()
                    .font_family(theme::UI_FONT)
                    .text_color(c(color::TEXT_TERTIARY))
                    .child(tr!(
                        "The first {n} are shown. The CSV file has all of them.",
                        n = MAX_SHOWN
                    )),
            );
        }
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_3()
                    .text_size(px(size::UI_SECONDARY))
                    .text_color(c(color::TEXT_SECONDARY))
                    .children(self.status())
                    .child(count)
                    .child(div().flex_1())
                    .when(n > 0 && !self.running(), |d| {
                        d.child(
                            Workspace::button(
                                "scan-csv",
                                "copy",
                                tr!("Save as CSV\u{2026}"),
                                false,
                            )
                            .on_click(cx.listener(|v, _, _, cx| v.save(cx))),
                        )
                    }),
            )
            .children((self.notes.iter().chain(&self.saved)).map(|t| {
                div()
                    .text_size(px(size::UI_SECONDARY))
                    .text_color(c(color::TEXT_SECONDARY))
                    .child(t.clone())
            }))
            .when(n > 0, |d| d.child(list))
    }

    fn row(&self, f: &Found, cx: &mut Context<Self>) -> gpui::Div {
        let cell = |w: f32, text: String, col: u32| {
            div()
                .w(px(w))
                .max_w_full()
                .flex_none()
                .truncate()
                .text_color(c(col))
                .child(text)
        };
        let name = match (&f.name, f.own) {
            (n, true) => {
                let me = tr!(ctx = "network scan", "this computer");
                n.as_ref().map_or(me.into(), |n| format!("{me}: {n}"))
            }
            (n, false) => n.clone().unwrap_or_default(),
        };
        let mut ports = div().flex().flex_wrap().min_w_0().max_w_full().gap_1();
        for o in &f.open {
            let line = o.line.clone().map(|l| format!("  {l}")).unwrap_or_default();
            let id = gpui::SharedString::from(format!("scan-open-{}-{}", f.ip, o.port));
            ports = ports.child(match OpenAs::of(o) {
                Some(how) => {
                    let (ip, port) = (f.ip, o.port);
                    chip(id, false, format!("{port} {}{line}", how.name()))
                        .debug_selector(move || format!("scan-open-{port}"))
                        .tooltip(crate::files_panel::tip(
                            tr!(
                                "Open {address} as a {kind} session",
                                address = format!("{ip}:{port}"),
                                kind = how.name()
                            ),
                            &[],
                        ))
                        .on_click(cx.listener(move |_, _, _, cx| {
                            cx.emit(ScanOpen { how, ip, port });
                        }))
                        .into_any_element()
                }
                None => div()
                    .px_2()
                    .min_w_0()
                    .truncate()
                    .child(format!("{}{line}", o.port))
                    .into_any_element(),
            });
        }
        let quiet = f.seen == Seen::Arp && f.open.is_empty() && !f.own;
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x_3()
            .min_h(px(22.0))
            .child(cell(116.0, f.ip.to_string(), color::TEXT))
            .child(cell(190.0, name, color::TEXT))
            .child(cell(
                250.0,
                f.mac.map(mac_words).unwrap_or_default(),
                color::TEXT_SECONDARY,
            ))
            .child(ports)
            .when(quiet, |d| {
                d.child(
                    div()
                        .text_color(c(color::TEXT_TERTIARY))
                        .child(tr!("quiet; was in this network a short while ago")),
                )
            })
    }
}

fn mac_words(m: [u8; 6]) -> String {
    let t = scan::mac_text(m);
    match scan::maker(m) {
        Some(who) => format!("{t} {who}"),
        None if scan::made_up(m) => format!("{t} {}", tr!("(random)")),
        None => t,
    }
}

/// For a spreadsheet, English in every language. Names and first lines come from the network: no cell can become a
/// formula.
fn csv<'a>(found: impl Iterator<Item = &'a Found>) -> String {
    let mut out =
        "address,name,hardware address,maker,seen by,open ports,first lines\r\n".to_string();
    for f in found {
        let list = |g: &dyn Fn(&Open) -> Option<String>| {
            f.open.iter().filter_map(g).collect::<Vec<_>>().join(" ")
        };
        let cells = [
            f.ip.to_string(),
            f.name.clone().unwrap_or_default(),
            f.mac.map(scan::mac_text).unwrap_or_default(),
            f.mac.and_then(scan::maker).unwrap_or_default().to_string(),
            match f.seen {
                Seen::Arp => "arp",
                Seen::Ping => "ping",
                Seen::Tcp => "tcp",
            }
            .to_string(),
            list(&|o| Some(o.port.to_string())),
            list(&|o| o.line.as_ref().map(|l| format!("{}={l}", o.port))),
        ];
        for (i, text) in cells.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            myxterm_sessions::csv::cell(&mut out, text);
        }
        out.push_str("\r\n");
    }
    out
}

impl Render for ScanView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let begun = self.running() || self.end.is_some();
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(self.form(cx))
            .map(|d| match begun {
                true => d.child(self.results(cx)),
                false => d.child(
                    div()
                        .pt_6()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap_2()
                        .text_color(c(color::TEXT_TERTIARY))
                        .child(icon("search", 28.0, color::TEXT_TERTIARY))
                        .child(tr!("Nothing is sent until you press Start.")),
                ),
            })
    }
}

#[cfg(test)]
impl ScanView {
    /// Made-up computers; nothing is sent.
    pub(crate) fn show_for_test(&mut self, cx: &mut Context<Self>) {
        self._look = None;
        let own = |ip: &str, card: &str| Own {
            card: card.into(),
            ip: ip.parse().expect("ip"),
            prefix: 24,
        };
        self.offer(
            vec![own("192.0.2.17", "en0"), own("198.51.100.4", "en7")],
            None,
            cx,
        );
        let host = |ip: &str, name: &str, mac: [u8; 6], ports: &[(u16, &str)]| {
            Event::Scan(Step::Host(Box::new(Found {
                ip: ip.parse().expect("ip"),
                seen: if ports.is_empty() {
                    Seen::Arp
                } else {
                    Seen::Tcp
                },
                own: ip.ends_with(".17"),
                name: (!name.is_empty()).then(|| name.into()),
                mac: Some(mac),
                open: (ports.iter())
                    .map(|(p, l)| Open {
                        port: *p,
                        line: (!l.is_empty()).then(|| (*l).into()),
                    })
                    .collect(),
            })))
        };
        for e in [
            host(
                "192.0.2.1",
                "gw.example.net",
                [0, 0, 0x0C, 1, 2, 3],
                &[(22, "SSH-2.0-Cisco-1.25"), (443, "")],
            ),
            host(
                "192.0.2.17",
                "laptop.example.net",
                [0x02, 1, 2, 3, 4, 5],
                &[(22, "SSH-2.0-OpenSSH_9.9")],
            ),
            host(
                "192.0.2.31",
                "",
                [0x3C, 1, 2, 3, 4, 5],
                &[(23, ""), (80, "")],
            ),
            host(
                "192.0.2.40",
                "win-app-1.example.net",
                [0, 0x15, 0x5D, 3, 4, 5],
                &[(3389, ""), (5900, ""), (9100, "")],
            ),
            host("192.0.2.77", "", [0x52, 0x54, 0, 3, 4, 5], &[]),
            Event::Finished(Outcome::Done),
        ] {
            self.handle(e);
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;

    #[test]
    fn what_a_port_is_opened_as() {
        let o = |port, line: Option<&str>| {
            OpenAs::of(&Open {
                port,
                line: line.map(String::from),
            })
        };
        assert_eq!(o(22, None), Some(OpenAs::Ssh));
        assert_eq!(o(2222, Some("SSH-2.0-x")), Some(OpenAs::Ssh));
        assert_eq!(o(2222, Some("220 ftp")), None);
        assert_eq!(o(5903, None), Some(OpenAs::Vnc));
        assert_eq!(o(8443, None), Some(OpenAs::Https));
        assert_eq!(o(9100, None), None);
        let ip = Ipv4Addr::new(192, 0, 2, 40);
        for (how, kind, port) in [
            (OpenAs::Rdp, myxterm_sessions::Kind::Rdp, 3390),
            (OpenAs::Vnc, myxterm_sessions::Kind::Vnc, 5901),
        ] {
            let e = ScanOpen { how, ip, port }.desktop().expect("a session");
            assert_eq!((e.kind, e.host.as_str()), (kind, "192.0.2.40"));
            assert_eq!((e.port, e.user), (Some(port), None));
        }
    }

    /// What a hostile name or greeting says never becomes a formula, and stays in its cell.
    #[test]
    fn the_csv_file_is_harmless() {
        let f = Found {
            ip: Ipv4Addr::new(192, 0, 2, 9),
            seen: Seen::Tcp,
            own: false,
            name: Some("@SUM(A1)".into()),
            mac: Some([0x52, 0x54, 0, 1, 2, 3]),
            open: vec![Open {
                port: 22,
                line: Some("SSH-2.0-a\",=cmd|' /C calc'!A0".into()),
            }],
        };
        let text = csv([&f].into_iter());
        let line = text.lines().nth(1).expect("a line");
        assert_eq!(
            line,
            "192.0.2.9,'@SUM(A1),52:54:00:01:02:03,QEMU/KVM,tcp,22,\"22=SSH-2.0-a\"\",=cmd|' /C calc'!A0\""
        );
    }

    /// A big network and the internet are asked about, for exactly what was in the fields; nothing runs before.
    #[gpui::test]
    fn asks_once_more(cx: &mut TestAppContext) {
        let (v, cx) = cx.add_window_view(|_, cx| ScanView::new(cx));
        v.update(cx, |v, cx| {
            v.net.update(cx, |t, cx| t.set_text("198.51.100.0/22", cx));
            v.ports.update(cx, |t, cx| t.set_text("", cx));
            v.start(cx);
            assert!(!v.running());
            assert!(matches!(v.asked, Some((_, Ask::Public | Ask::Many(_)))));
            v.net.update(cx, |t, cx| t.set_text("10.0.0.0/22", cx));
            v.start(cx);
            assert!(!v.running(), "another network is another question");
            v.net.update(cx, |t, cx| t.set_text("nonsense", cx));
            v.start(cx);
            assert!(!v.running() && v.asked.is_none() && v.error.is_some());
        });
    }

    #[gpui::test]
    fn a_click_on_a_port_says_what_to_open(cx: &mut TestAppContext) {
        let (v, cx) = cx.add_window_view(|_, cx| ScanView::new(cx));
        cx.simulate_resize(gpui::size(px(1000.0), px(900.0)));
        v.update(cx, |v, cx| v.show_for_test(cx));
        cx.run_until_parked();
        let got = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let to = got.clone();
        let _sub = cx.update(|_, cx| {
            cx.subscribe(&v, move |_, e: &ScanOpen, _| {
                to.borrow_mut().push((e.how, e.ip, e.port));
            })
        });
        let at = cx.debug_bounds("scan-open-3389").expect("a port").center();
        cx.simulate_click(at, gpui::Modifiers::none());
        assert_eq!(
            *got.borrow(),
            [(OpenAs::Rdp, Ipv4Addr::new(192, 0, 2, 40), 3389)]
        );
    }
}
