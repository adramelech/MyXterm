//! Network tools > Speed test (TOOL-107): how fast is the way to a computer that runs an iperf3 server, or MyXterm's own.
//! The engine is `myxterm_net_servers::speed::client`. The test runs from this computer, not from an SSH host.

use crate::host_key_rule::HostKeyRule;
use crate::nettools_view::{caption, form_card, form_row};
use crate::servers_stand::{chip, field, port};
use crate::speed_rows;
use crate::text_input::TextInput;
use crate::theme::{c, color};
use crate::workspace::Workspace;
use futures::{StreamExt as _, channel::mpsc};
use gpui::{ClipboardItem, Context, Entity, Task, Window, div, prelude::*, px};
use myxterm_l10n::{tr, trn};
use myxterm_net_servers::speed::{self, Board, MAX_STREAMS, MAX_TIME, Now, Plan, UDP_LEN, client};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const SECONDS: [u32; 3] = [10, 30, 60];
const STREAMS: [u32; 4] = [1, 4, 8, MAX_STREAMS];
/// The second press counts from one second after the first until this.
const ARMED: Duration = Duration::from_secs(10);

pub struct SpeedView {
    host: Entity<TextInput>,
    port: Entity<TextInput>,
    udp: bool,
    reverse: bool,
    streams: u32,
    time: u32,
    /// Mbit/s, all streams together; TCP goes as fast as it can.
    rate: Entity<TextInput>,
    board: Arc<Board>,
    run: Option<client::Run>,
    error: Option<String>,
    /// The first press for a PROD host: when, and which one.
    armed: Option<(Instant, String)>,
    /// What was copied last.
    copied: Option<Copied>,
    _task: Option<Task<()>>,
}

#[derive(Clone, Copy, PartialEq)]
enum Copied {
    Text,
    Json,
}

/// Its text, whether it is chosen, and what a click on it (by its number) does.
type Choice = (String, bool, fn(&mut SpeedView, usize));

impl SpeedView {
    pub fn new(cx: &mut Context<Self>) -> SpeedView {
        let usual = speed::PORT.to_string();
        SpeedView {
            host: field(tr!(ctx = "network tools", "Name or address"), "", 255, cx),
            port: field(&usual, &usual, 5, cx),
            udp: false,
            reverse: false,
            streams: 1,
            time: SECONDS[0],
            rate: field("10", "10", 6, cx),
            board: Arc::default(),
            run: None,
            error: None,
            armed: None,
            copied: None,
            _task: None,
        }
    }

    pub fn running(&self) -> bool {
        self.run.is_some()
    }

    fn wanted(&self, cx: &Context<Self>) -> Result<(String, u16, Plan), String> {
        let host = self.host.read(cx).text().trim().to_string();
        let host = host
            .trim_start_matches('[')
            .trim_end_matches(']')
            .to_string();
        if host.is_empty() || host.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return Err(tr!("Type the name or the address of the other computer.").into());
        }
        let mut plan = Plan {
            reverse: self.reverse,
            streams: self.streams,
            time: self.time.min(MAX_TIME),
            ..Plan::tcp()
        };
        if self.udp {
            let all = self.rate.read(cx).text().trim().parse::<u64>().ok();
            let all = all.filter(|n| (1..=100_000).contains(n));
            let all = all.ok_or_else(|| tr!("The rate is a number from 1 to 100000."))?;
            plan.udp = true;
            plan.len = UDP_LEN;
            plan.rate = all * 1_000_000 / u64::from(self.streams);
        }
        Ok((host, port(&self.port, cx)?, plan))
    }

    /// A test fills the line of a host that others work on: for PROD the button is pressed twice.
    fn sure(&mut self, host: &str, cx: &mut Context<Self>) -> bool {
        if !HostKeyRule::of(cx).is_prod_name(host) {
            return true;
        }
        let old = (self.armed.as_ref().filter(|a| a.1 == host)).map(|a| a.0.elapsed());
        if old.is_some_and(|e| e >= Duration::from_secs(1) && e <= ARMED) {
            self.armed = None;
            return true;
        }
        if old.is_none_or(|e| e > ARMED) {
            self.armed = Some((Instant::now(), host.to_string()));
        }
        self.error = Some(tr!(
            safety,
            "{host} is PROD. A test fills the line to it. Press once more to go on.",
            host = host
        ));
        cx.notify();
        false
    }

    pub(crate) fn start(&mut self, cx: &mut Context<Self>) {
        if self.run.is_some() {
            return;
        }
        let (host, port, plan) = match self.wanted(cx) {
            Ok(w) => w,
            Err(e) => {
                self.error = Some(e);
                cx.notify();
                return;
            }
        };
        if !self.sure(&host, cx) {
            return;
        }
        (self.error, self.copied) = (None, None);
        // The test never waits for the page: the channel only says that there is something new.
        let (tx, mut rx) = mpsc::channel::<()>(1);
        let tx = Mutex::new(tx);
        let told = move || {
            if let Ok(mut tx) = tx.lock() {
                let _ = tx.try_send(());
            }
        };
        match client::start(host, port, plan, Arc::clone(&self.board), told) {
            Ok(run) => self.run = Some(run),
            Err(e) => self.error = Some(e.to_string()),
        }
        self._task = Some(cx.spawn(async move |this, cx| {
            while rx.next().await.is_some() {
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    return;
                }
            }
            // The test's thread is over.
            let _ = this.update(cx, |v, cx| {
                v.run = None;
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn choices(
        &self,
        id: &'static str,
        all: Vec<Choice>,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let mut row = div().flex().flex_wrap().gap_2();
        for (i, (label, on, set)) in all.into_iter().enumerate() {
            row = row.child(
                chip((id, i), on, label).on_click(cx.listener(move |v, _, _, cx| {
                    set(v, i);
                    (v.error, v.armed) = (None, None);
                    cx.notify();
                })),
            );
        }
        row.into_any_element()
    }

    fn form(&self, cx: &mut Context<Self>) -> gpui::Div {
        let armed = self.armed.as_ref().is_some_and(|a| a.0.elapsed() <= ARMED);
        let ways = vec![
            (
                tr!("From this computer to the server").to_string(),
                !self.reverse,
                (|v, _| v.reverse = false) as fn(&mut Self, usize),
            ),
            (
                tr!("From the server to this computer").to_string(),
                self.reverse,
                |v, _| v.reverse = true,
            ),
        ];
        let kinds = vec![
            // l10n: not-ui protocol names
            (
                "TCP".to_string(),
                !self.udp,
                (|v, _| v.udp = false) as fn(&mut Self, usize),
            ),
            // l10n: not-ui protocol names
            ("UDP".to_string(), self.udp, |v, _| v.udp = true),
        ];
        let streams = STREAMS.map(|n| {
            let set: fn(&mut Self, usize) = |v, i| v.streams = STREAMS[i];
            (n.to_string(), self.streams == n, set)
        });
        let seconds = SECONDS.map(|n| {
            let set: fn(&mut Self, usize) = |v, i| v.time = SECONDS[i];
            let label = trn!(n = n, one = "{n} second", other = "{n} seconds");
            (label, self.time == n, set)
        });
        form_card()
            .child(form_row(
                tr!(ctx = "network tools form", "Server"),
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().min_w_0().child(self.host.clone()))
                    .child(div().w(px(72.0)).flex_none().child(self.port.clone()))
                    .into_any_element(),
            ))
            .child(form_row(
                tr!(ctx = "network tools form", "Direction"),
                self.choices("speed-way", ways, cx),
            ))
            .child(form_row(
                tr!(ctx = "network tools form", "Protocol"),
                self.choices("speed-kind", kinds, cx),
            ))
            .when(self.udp, |d| {
                d.child(form_row(
                    tr!(ctx = "network tools form", "Rate, Mbit/s"),
                    div()
                        .w(px(96.0))
                        .child(self.rate.clone())
                        .into_any_element(),
                ))
            })
            .child(form_row(
                tr!(ctx = "network tools form", "Streams"),
                self.choices("speed-streams", streams.into(), cx),
            ))
            .child(form_row(
                tr!(ctx = "network tools form", "Time"),
                self.choices("speed-time", seconds.into(), cx),
            ))
            .child(form_row(
                "",
                caption(tr!("The other computer runs iperf3 -s, or Servers > Speed test in its MyXterm. A test fills the line: don't run it over a line that others work on."))
                    .into_any_element(),
            ))
            .when_some(self.error.clone(), |d, e| {
                d.child(
                    div()
                        .debug_selector(|| "speed-message".into())
                        .text_color(c(color::ERROR))
                        .child(e),
                )
            })
            .child(div().flex().justify_end().pt_1().child(if self.running() {
                Workspace::button(
                    "speed-stop",
                    "",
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
                Workspace::button(
                    "speed-start",
                    "chevron-right",
                    if armed {
                        tr!(safety, "Test the line to PROD")
                    } else {
                        tr!(ctx = "network tools", "Start")
                    },
                    true,
                )
                .on_click(cx.listener(|v, _, _, cx| v.start(cx)))
            }))
    }

    fn copy_buttons(&self, cx: &mut Context<Self>) -> gpui::Div {
        let one = |id, what, label: &'static str, cx: &mut Context<Self>| {
            let done = self.copied == Some(what);
            Workspace::button(
                id,
                if done { "check" } else { "copy" },
                if done {
                    tr!(ctx = "network tools", "Copied")
                } else {
                    label
                },
                false,
            )
            .on_click(cx.listener(move |v, _, _, cx| {
                let text = v.board.look(|all| {
                    all.front().map(|t| match what {
                        Copied::Text => speed_rows::text(t),
                        Copied::Json => speed_rows::json(t),
                    })
                });
                if let Some(t) = text {
                    cx.write_to_clipboard(ClipboardItem::new_string(t));
                    v.copied = Some(what);
                    cx.notify();
                }
            }))
        };
        let text = one(
            "speed-copy",
            Copied::Text,
            tr!(ctx = "network tools", "Copy"),
            cx,
        );
        let json = one("speed-json", Copied::Json, tr!("Copy as JSON"), cx);
        div().flex().flex_wrap().gap_2().child(text).child(json)
    }

    #[cfg(test)]
    pub(crate) fn show_for_test(&mut self, cx: &mut Context<Self>) {
        self.host.update(cx, |h, cx| h.set_text("192.0.2.31", cx));
        self.streams = 4;
        self.board.put_for_test(speed_rows::made_up(true));
        self.board.put_for_test(speed_rows::made_up(false));
        cx.notify();
    }
}

impl Render for SpeedView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (rows, done) = self.board.look(|all| {
            let row = |(i, t)| speed_rows::row(t, i == 0);
            let rows: Vec<_> = all.iter().enumerate().map(row).collect();
            (rows, all.front().is_some_and(|t| t.now != Now::Running))
        });
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(self.form(cx))
            .when(!rows.is_empty(), |d| {
                d.child(speed_rows::card().children(rows))
            })
            .when(done, |d| d.child(self.copy_buttons(cx)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;

    fn view(cx: &mut TestAppContext) -> (Entity<SpeedView>, &mut gpui::VisualTestContext) {
        let (v, cx) = cx.add_window_view(|_, cx| SpeedView::new(cx));
        cx.simulate_resize(gpui::size(px(900.0), px(1000.0)));
        cx.run_until_parked();
        (v, cx)
    }

    #[gpui::test]
    fn what_is_typed_is_checked(cx: &mut TestAppContext) {
        let (v, cx) = view(cx);
        v.update(cx, |v, cx| {
            assert!(v.wanted(cx).is_err(), "no host");
            v.host.update(cx, |h, cx| h.set_text("a b", cx));
            assert!(v.wanted(cx).is_err());
            v.host.update(cx, |h, cx| h.set_text(" [fd00::5] ", cx));
            let (host, port, plan) = v.wanted(cx).expect("wanted");
            assert_eq!((host.as_str(), port), ("fd00::5", 5201));
            assert_eq!(plan, Plan::tcp());
            (v.udp, v.streams) = (true, 4);
            assert_eq!(v.wanted(cx).expect("wanted").2.rate, 2_500_000);
            v.rate.update(cx, |r, cx| r.set_text("0", cx));
            assert!(v.wanted(cx).is_err(), "never without an end");
        });
    }

    /// Sessions that can't be read: every host counts as PROD, and one press starts nothing.
    #[gpui::test]
    fn a_prod_host_is_asked_for_twice(cx: &mut TestAppContext) {
        let (v, cx) = view(cx);
        v.update(cx, |v, cx| {
            v.host.update(cx, |h, cx| h.set_text("127.0.0.1", cx));
            cx.set_global(HostKeyRule::new(None, false));
            v.start(cx);
            v.start(cx);
            assert!(!v.running() && v.error.is_some(), "a double click");
            v.armed = Some((Instant::now() - Duration::from_secs(2), "127.0.0.1".into()));
            assert!(v.sure("127.0.0.1", cx));
            v.armed = Some((Instant::now() - Duration::from_secs(2), "127.0.0.2".into()));
            assert!(!v.sure("127.0.0.1", cx), "the yes was for another host");
        });
    }

    #[gpui::test]
    fn results_are_shown(cx: &mut TestAppContext) {
        let (v, cx) = view(cx);
        v.update(cx, |v, cx| v.show_for_test(cx));
        cx.run_until_parked();
        assert!(cx.debug_bounds("speed-result").is_some());
    }
}
