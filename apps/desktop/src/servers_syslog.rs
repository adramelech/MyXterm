//! The page of the syslog receiver (SRV-106): what switches, firewalls and servers say, while one works on them. The engine
//! is `myxterm_net_servers::syslog`. A message is shown as plain text and never acts: no link in it can be clicked.

use crate::nettools_view::{caption, check_box, form_card, form_row};
use crate::page_scroll;
use crate::servers_stand::{
    self, ServeChanged, Served, Stand, address_row, after_row, chip, client_text, clients_row,
    field, foot, headline, host_port, open_rows, port, port_refused, warning,
};
use crate::text_input::{InputEvent, TextInput};
use crate::theme::{self, c, color, size};
use crate::workspace::Workspace;
use gpui::{
    ClipboardItem, Context, Entity, EventEmitter, Subscription, Task, UniformListScrollHandle,
    Window, div, prelude::*, px, uniform_list,
};
use myxterm_l10n::{tr, trn};
use myxterm_net_servers::{
    At, Event, Kind, Service, Via,
    syslog::{self, Counts, Filter, Message, SEVERITIES, Seen, Store, Syslog},
};
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::Arc;

/// Each choice with the least bad severity it shows.
const WORSE: [Option<u8>; 3] = [None, Some(4), Some(3)];

pub struct SyslogView {
    pub(crate) stand: Stand,
    udp: bool,
    tcp: bool,
    port: Entity<TextInput>,
    /// Also into this new file.
    file: Option<PathBuf>,
    offer_port: bool,
    /// Outlives a run: what came can be read and saved after Stop.
    store: Arc<Store>,
    counts: Counts,
    /// What of it is kept somewhere: messages up to this one.
    saved_to: u64,
    /// What the filter lets through, oldest first.
    shown: Vec<Arc<Message>>,
    seen: Option<Seen>,
    text: Entity<TextInput>,
    severity: Option<u8>,
    from: Option<IpAddr>,
    /// The message with its details below, by number.
    chosen: Option<Arc<Message>>,
    copied: bool,
    saved: Option<String>,
    scroll: UniformListScrollHandle,
    /// A look at the store is under way; `again`: something came or changed since.
    looking: Option<Task<()>>,
    again: bool,
    _text: Subscription,
    _pick: Option<Task<()>>,
}

impl EventEmitter<ServeChanged> for SyslogView {}

impl Served for SyslogView {
    fn stand(&self) -> &Stand {
        &self.stand
    }

    fn stand_mut(&mut self) -> &mut Stand {
        &mut self.stand
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        self.offer_port = false;
        let ready = self.config(cx);
        match ready {
            Ok((common, s)) => {
                let services = || Ok(vec![Box::new(s) as Box<dyn Service>]);
                servers_stand::begin(self, common, services, cx);
            }
            Err(e) => self.stand.error = Some(e),
        }
        cx.notify();
    }

    fn news(&mut self, e: Event, cx: &mut Context<Self>) {
        self.offer_port |= port_refused(&e, Kind::Syslog);
        if matches!(e, Event::Fresh | Event::Ended(_)) {
            self.look(cx);
        }
    }

    fn address(&self, at: &At) -> String {
        let via = if at.via == Via::Udp { "UDP" } else { "TCP" };
        format!("{} {via}", host_port(at.addr, syslog::PORT))
    }
}

impl SyslogView {
    pub fn new(cx: &mut Context<Self>) -> SyslogView {
        let usual = syslog::PORT.to_string();
        let text = field(tr!(ctx = "syslog", "Text in the message"), "", 200, cx);
        let changed = cx.subscribe(&text, |v: &mut Self, _, _: &InputEvent, cx| v.refilter(cx));
        SyslogView {
            stand: Stand::new(cx),
            udp: true,
            tcp: true,
            port: field(&usual, &usual, 5, cx),
            file: None,
            offer_port: false,
            store: Arc::default(),
            counts: Counts::default(),
            saved_to: 0,
            shown: Vec::new(),
            seen: None,
            text,
            severity: None,
            from: None,
            chosen: None,
            copied: false,
            saved: None,
            scroll: UniformListScrollHandle::new(),
            looking: None,
            again: false,
            _text: changed,
            _pick: None,
        }
    }

    /// Messages that go with the page and are nowhere else.
    pub fn unsaved(&self) -> usize {
        let c = self.store.counts();
        // The last ones: what was pushed out or never kept can't be saved any more.
        let kept = c.came - c.pushed_out - c.too_fast;
        let since = c.came.saturating_sub(self.saved_to);
        usize::try_from(kept.min(since)).unwrap_or(usize::MAX)
    }

    fn config(&self, cx: &Context<Self>) -> Result<(myxterm_net_servers::Common, Syslog), String> {
        if !self.udp && !self.tcp {
            return Err(tr!("Switch on UDP, TCP or both.").into());
        }
        let s = Syslog {
            port: port(&self.port, cx)?,
            udp: self.udp,
            tcp: self.tcp,
            store: Arc::clone(&self.store),
            file: self.file.clone(),
        };
        Ok((self.stand.common(cx)?, s))
    }

    fn filter(&self, cx: &Context<Self>) -> Filter {
        Filter {
            text: self.text.read(cx).text(),
            severity: self.severity,
            from: self.from,
        }
    }

    /// Everything from the start with the new filter.
    fn refilter(&mut self, cx: &mut Context<Self>) {
        self.seen = None;
        self.look(cx);
        cx.notify();
    }

    /// Fetches what is new, away from the UI's thread: 50,000 messages may have to be looked at.
    fn look(&mut self, cx: &mut Context<Self>) {
        if self.looking.is_some() {
            self.again = true;
            return;
        }
        self.again = false;
        let (store, seen, filter) = (Arc::clone(&self.store), self.seen, self.filter(cx));
        let asked = filter.clone();
        let work = cx
            .background_executor()
            .spawn(async move { store.news(seen, &filter) });
        self.looking = Some(cx.spawn(async move |this, cx| {
            let news = work.await;
            let _ = this.update(cx, |v, cx| {
                v.looking = None;
                // The filter changed meanwhile: this is the answer to an old question.
                if asked == v.filter(cx) && seen == v.seen {
                    let follow = v.scroll.is_scrolled_to_end() != Some(false);
                    if news.all {
                        v.shown = news.messages;
                    } else {
                        v.shown.extend(news.messages);
                    }
                    (v.seen, v.counts) = (Some(news.seen), news.counts);
                    if follow {
                        v.scroll.scroll_to_bottom();
                    }
                }
                if v.again {
                    v.look(cx);
                }
                cx.notify();
            });
        }));
    }

    fn choose_file(&mut self, cx: &mut Context<Self>) {
        // l10n: not-ui a file name
        let rx = crate::system_dialog::save_path(
            &crate::platform::downloads_dir(),
            Some("syslog.log"),
            cx,
        );
        self._pick = Some(cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(path))) = rx.await else { return };
            let _ = this.update(cx, |v, cx| {
                v.stand.error = None;
                v.file = Some(path);
                cx.notify();
            });
        }));
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        // Exactly what is shown now, whatever comes while the person chooses a name.
        let (list, all) = (self.shown.clone(), self.filter(cx) == Filter::default());
        let upto = list.last().map_or(0, |m| m.number);
        // l10n: not-ui a file name
        let rx = crate::system_dialog::save_path(
            &crate::platform::downloads_dir(),
            Some("syslog.csv"),
            cx,
        );
        self._pick = Some(cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(path))) = rx.await else { return };
            let to = path.clone();
            let write = cx.background_executor().spawn(async move {
                let csv = to
                    .extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case("csv"));
                myxterm_sessionlog::save_atomic(&to, |f| syslog::write_all(f, csv, &list))
            });
            let done = write.await;
            let _ = this.update(cx, |v, cx| {
                match done {
                    Ok(()) => {
                        if all {
                            v.saved_to = v.saved_to.max(upto);
                        }
                        v.saved = Some(tr!("Saved to {path}", path = path.display()));
                    }
                    Err(e) => {
                        v.stand.error = Some(tr!(
                            "Couldn't save {path}: {e}",
                            path = path.display(),
                            e = e
                        ));
                    }
                }
                cx.notify();
            });
        }));
    }

    fn clear(&mut self, cx: &mut Context<Self>) {
        self.store.clear();
        (self.shown, self.chosen, self.saved) = (Vec::new(), None, None);
        self.refilter(cx);
    }

    fn form(&self, cx: &mut Context<Self>) -> gpui::Div {
        let mut d = form_card().child(address_row(self, cx));
        if self.stand.on_a_network() {
            d = d.child(warning(tr!(
                "Everybody who reaches {ip} can send messages here, also under a false name and address. Nothing is encrypted, and messages may hold names and passwords.",
                ip = self.stand.place.ip
            )));
        }
        // l10n: not-ui protocol names
        let udp = check_box("sl-udp", self.udp, "UDP").on_click(cx.listener(|v, _, _, cx| {
            v.udp = !v.udp;
            cx.notify();
        }));
        // l10n: not-ui protocol names
        let tcp = check_box("sl-tcp", self.tcp, "TCP").on_click(cx.listener(|v, _, _, cx| {
            v.tcp = !v.tcp;
            cx.notify();
        }));
        d = d.child(form_row(
            tr!(ctx = "network tools form", "Port"),
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_4()
                .child(div().w(px(72.0)).flex_none().child(self.port.clone()))
                .child(udp)
                .child(tcp)
                .into_any_element(),
        ));
        if self.offer_port {
            let other = Workspace::button(
                "sl-other-port",
                "",
                tr!(ctx = "syslog", "Use port 1514"),
                false,
            )
            .on_click(cx.listener(|v, _, _, cx| {
                let p = syslog::OTHER_PORT.to_string();
                v.port.update(cx, |t, cx| t.set_text(&p, cx));
                (v.offer_port, v.stand.error) = (false, None);
                cx.notify();
            }));
            d = d.child(form_row(
                "",
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(other)
                    .child(caption(tr!("The devices must be told this port, too.")))
                    .into_any_element(),
            ));
        }
        let file = check_box(
            "sl-file",
            self.file.is_some(),
            tr!(ctx = "syslog", "Also write them to a new file"),
        )
        .on_click(cx.listener(|v, _, _, cx| {
            if v.file.take().is_none() {
                v.choose_file(cx);
            }
            cx.notify();
        }));
        d.child(clients_row(self))
            .child(after_row(self, cx))
            .child(form_row(
                tr!(ctx = "syslog", "Messages"),
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(file)
                    .when_some(self.file.as_ref(), |d, f| {
                        d.child(
                            div()
                                .max_w_full()
                                .truncate()
                                .font_family(theme::MONO_FONT)
                                .child(f.display().to_string()),
                        )
                    })
                    .into_any_element(),
            ))
            .child(form_row(
                "",
                caption(tr!("Programs and web pages on this computer can send messages here, too. MyXterm never answers one. The newest 50,000 are kept until this tab is closed."))
                    .into_any_element(),
            ))
    }

    fn listening(&self, cx: &mut Context<Self>) -> gpui::Div {
        form_card()
            .child(headline(&self.stand, tr!("Messages are being received")))
            .children(open_rows(self, cx))
            .when_some(self.file.as_ref(), |d, f| {
                d.child(form_row(
                    tr!(ctx = "syslog", "Also in"),
                    div()
                        .max_w_full()
                        .truncate()
                        .font_family(theme::MONO_FONT)
                        .child(f.display().to_string())
                        .into_any_element(),
                ))
            })
    }

    fn tools(&self, cx: &mut Context<Self>) -> gpui::Div {
        let mut d = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(div().w(px(240.0)).max_w_full().child(self.text.clone()));
        for (i, s) in WORSE.into_iter().enumerate() {
            let name = match s {
                None => tr!(ctx = "syslog", "All"),
                Some(4) => tr!(ctx = "syslog", "Warnings and errors"),
                Some(_) => tr!(ctx = "syslog", "Errors"),
            };
            d = d.child(
                chip(("sl-worse", i), s == self.severity, name).on_click(cx.listener(
                    move |v, _, _, cx| {
                        v.severity = s;
                        v.refilter(cx);
                    },
                )),
            );
        }
        d.when_some(self.from, |d, ip| {
            d.child(
                chip(
                    "sl-from",
                    true,
                    tr!(ctx = "syslog", "Only {ip} \u{00d7}", ip = client_text(ip)),
                )
                .on_click(cx.listener(|v, _, _, cx| {
                    v.from = None;
                    v.refilter(cx);
                })),
            )
        })
        .child(div().flex_1())
        .when(!self.shown.is_empty(), |d| {
            d.child(
                Workspace::button(
                    "sl-save",
                    "download",
                    tr!(ctx = "syslog", "Save\u{2026}"),
                    false,
                )
                .on_click(cx.listener(|v, _, _, cx| v.save(cx))),
            )
        })
        .when(self.counts.came > 0, |d| {
            d.child(
                Workspace::button("sl-clear", "trash", tr!(ctx = "syslog", "Clear"), false)
                    .on_click(cx.listener(|v, _, _, cx| v.clear(cx))),
            )
        })
    }

    fn rows(&self, range: std::ops::Range<usize>, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
        let zone = jiff::tz::TimeZone::system();
        let one = |i: usize| {
            let m = Arc::clone(self.shown.get(i)?);
            let on = self.chosen.as_ref().is_some_and(|o| o.number == m.number);
            let time = jiff::Timestamp::try_from(m.came).ok().map(|t| {
                let t = t.to_zoned_datetime(zone.clone());
                t.strftime("%H:%M:%S").to_string()
            });
            let cell = |w: f32, text: String, col: u32| {
                div()
                    .w(px(w))
                    .flex_none()
                    .truncate()
                    .text_color(c(col))
                    .child(text)
            };
            let word = m.severity.map_or("", |s| SEVERITIES[usize::from(s & 7)]);
            Some(
                div()
                    .id(("sl-row", i))
                    .role(gpui::Role::ListItem)
                    .aria_label(format!("{} {word} {}", client_text(m.from), m.line()))
                    .w_full()
                    .h(px(22.0))
                    .px_2()
                    .flex()
                    .items_center()
                    .gap_3()
                    .cursor_pointer()
                    .when(on, |d| d.bg(c(color::SELECTED)))
                    .when(!on, |d| d.hover(|s| s.bg(c(color::HOVER))))
                    .child(cell(62.0, time.unwrap_or_default(), color::TEXT_TERTIARY))
                    .child(cell(124.0, client_text(m.from), color::TEXT_SECONDARY))
                    .child(cell(56.0, word.to_string(), severity_color(m.severity)))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .truncate()
                            .text_color(c(color::TEXT))
                            .child(m.line().to_string()),
                    )
                    .on_click(cx.listener(move |v, _, _, cx| {
                        let same = v.chosen.as_ref().is_some_and(|o| o.number == m.number);
                        v.chosen = (!same).then(|| Arc::clone(&m));
                        v.copied = false;
                        cx.notify();
                    }))
                    .into_any_element(),
            )
        };
        range.filter_map(one).collect()
    }

    fn list(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        if self.shown.is_empty() {
            return div()
                .py_3()
                .text_color(c(color::TEXT_TERTIARY))
                .child(if self.counts.came == 0 {
                    tr!("No message has come yet. Set the address above as the syslog server of the device. If nothing comes, look at this computer's firewall.")
                } else {
                    tr!("No message matches.")
                })
                .into_any_element();
        }
        page_scroll::tracked_rows(
            "sl-list-bar",
            div()
                .w_full()
                .min_h_0()
                .flex()
                .flex_col()
                .rounded(px(size::R_LG))
                .border_1()
                .border_color(c(color::SEPARATOR))
                .bg(c(color::SURFACE)),
            &self.scroll,
            uniform_list(
                "sl-list",
                self.shown.len(),
                cx.processor(|v, range: std::ops::Range<usize>, _, cx| v.rows(range, cx)),
            )
            .track_scroll(&self.scroll)
            .h(px(360.0))
            .font_family(theme::MONO_FONT)
            .text_size(px(size::UI_SECONDARY)),
        )
        .into_any_element()
    }

    /// The whole of one message, to read and to copy.
    fn details(&self, m: &Arc<Message>, cx: &mut Context<Self>) -> gpui::Div {
        let (ip, line) = (m.from, syslog::line_of(m));
        form_card()
            .debug_selector(|| "sl-details".into())
            .child(
                div()
                    .min_w_0()
                    .max_w_full()
                    .font_family(theme::MONO_FONT)
                    .text_size(px(size::UI_SECONDARY))
                    .child(line.clone()),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        Workspace::button(
                            "sl-copy",
                            if self.copied { "check" } else { "copy" },
                            if self.copied {
                                tr!(ctx = "network tools", "Copied")
                            } else {
                                tr!(ctx = "network tools", "Copy")
                            },
                            false,
                        )
                        .on_click(cx.listener(move |v, _, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(line.clone()));
                            v.copied = true;
                            cx.notify();
                        })),
                    )
                    .when(self.from != Some(ip), |d| {
                        d.child(
                            Workspace::button(
                                "sl-only",
                                "",
                                tr!(ctx = "syslog", "Only from this sender"),
                                false,
                            )
                            .on_click(cx.listener(
                                move |v, _, _, cx| {
                                    v.from = Some(ip);
                                    v.refilter(cx);
                                },
                            )),
                        )
                    }),
            )
    }

    /// How many there are, and what isn't there any more.
    fn count_words(&self) -> String {
        let n = |n: usize| {
            trn!(
                n = n,
                one = "{n} message shown.",
                other = "{n} messages shown."
            )
        };
        let mut out = n(self.shown.len());
        let c = self.counts;
        if c.pushed_out > 0 {
            out.push(' ');
            out.push_str(&trn!(
                n = c.pushed_out,
                one = "{n} older one is gone.",
                other = "{n} older ones are gone."
            ));
        }
        if c.too_fast > 0 {
            out.push(' ');
            out.push_str(&trn!(
                n = c.too_fast,
                one = "{n} came too fast and was only counted.",
                other = "{n} came too fast and were only counted."
            ));
        }
        out
    }

    /// Made-up messages; nothing listens.
    #[cfg(test)]
    pub(crate) fn show_for_test(&mut self, cx: &mut Context<Self>) {
        let at = |s: &str| s.parse::<IpAddr>().expect("address");
        let lan = myxterm_nettools::own::Own {
            card: "en0".into(),
            ip: at("192.0.2.17"),
            prefix: 24,
        };
        self.stand.found(vec![lan.clone()]);
        self.stand.choose(lan.clone());
        self.stand.made_up = true;
        let open = |via| At {
            kind: Kind::Syslog,
            via,
            addr: (lan.ip, 514).into(),
        };
        servers_stand::handle(
            self,
            Event::Listening(vec![open(Via::Udp), open(Via::Tcp)]),
            cx,
        );
        for (from, text) in [
            (
                "192.0.2.31",
                "<189>45: %LINK-3-UPDOWN: Interface GigabitEthernet1/0/7, changed state to down",
            ),
            (
                "192.0.2.31",
                "<189>46: %LINEPROTO-5-UPDOWN: Line protocol on Interface GigabitEthernet1/0/7, changed state to down",
            ),
            (
                "192.0.2.1",
                "<134>date=2026-12-31 devname=\"fw1\" level=\"notice\" msg=\"policy 12 accept\"",
            ),
            (
                "192.0.2.40",
                "<86>Dec 31 10:14:15 web1 sshd[1201]: Accepted publickey for deploy",
            ),
            (
                "192.0.2.31",
                "<187>47: %SPANTREE-2-ROOTGUARD_BLOCK: Root guard blocking port GigabitEthernet1/0/9",
            ),
        ] {
            self.store.put(at(from), text.as_bytes(), false);
        }
        servers_stand::handle(self, Event::Fresh, cx);
    }
}

fn severity_color(s: Option<u8>) -> u32 {
    match s {
        Some(0..=3) => color::ERROR,
        Some(4) => color::WARN,
        _ => color::TEXT_TERTIARY,
    }
}

impl Render for SyslogView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let running = self.stand.running();
        let body = match running {
            true => self.listening(cx),
            false => self.form(cx),
        };
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(foot(self, body, cx))
            // After Stop the messages are still there.
            .when(running || self.counts.came > 0, |d| {
                d.child(self.tools(cx))
                    .child(self.list(cx))
                    .when(!self.shown.is_empty() || self.counts.came > 0, |d| {
                        d.child(caption(self.count_words()))
                    })
                    .when_some(self.saved.clone(), |d, s| d.child(caption(s)))
                    .when_some(self.chosen.clone(), |d, m| d.child(self.details(&m, cx)))
            })
    }
}

#[cfg(test)]
#[path = "servers_syslog_tests.rs"]
mod tests;
