//! The page of the server for speed tests (SRV-104): iperf3 on another computer measures the way to this one. The engine
//! is `myxterm_net_servers::speed`.

use crate::nettools_view::{caption, form_card, form_row};
use crate::servers_stand::{
    self, ServeChanged, Served, Stand, address_row, after_row, chip, clients_row, field, foot,
    headline, host_port, open_rows, port, warning,
};
use crate::speed_rows;
use crate::text_input::TextInput;
use crate::theme::{c, color};
use gpui::{Context, Entity, EventEmitter, Window, div, prelude::*, px};
use myxterm_l10n::{tr, trn};
use myxterm_net_servers::speed::{self, Board, Now, Speed};
use myxterm_net_servers::{At, Common, Event, Service, Via};
use std::sync::Arc;

/// The longest test, in seconds.
const LONGEST: [u32; 3] = [60, 600, 3600];
/// Bits in a second, for UDP that this computer sends.
const UDP_RATE: u64 = 1_000_000_000;

impl EventEmitter<ServeChanged> for SpeedServerView {}

pub struct SpeedServerView {
    pub(crate) stand: Stand,
    port: Entity<TextInput>,
    longest: u32,
    board: Arc<Board>,
}

impl Served for SpeedServerView {
    fn stand(&self) -> &Stand {
        &self.stand
    }

    fn stand_mut(&mut self) -> &mut Stand {
        &mut self.stand
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        match self.wanted(cx) {
            Ok((common, s)) => {
                let services = || Ok(vec![Box::new(s) as Box<dyn Service>]);
                servers_stand::begin(self, common, services, cx);
            }
            Err(e) => self.stand.error = Some(e),
        }
        cx.notify();
    }

    /// Everything there is to see is on the board.
    fn news(&mut self, _: Event, _: &mut Context<Self>) {}

    fn address(at: &At) -> String {
        let via = if at.via == Via::Udp { "UDP" } else { "TCP" };
        format!("{} {via}", host_port(at.addr, speed::PORT))
    }
}

impl SpeedServerView {
    pub fn new(cx: &mut Context<Self>) -> SpeedServerView {
        let usual = speed::PORT.to_string();
        SpeedServerView {
            stand: Stand::new(cx),
            port: field(&usual, &usual, 5, cx),
            longest: LONGEST[0],
            board: Arc::default(),
        }
    }

    pub fn busy(&self) -> usize {
        let on = |t: &&speed::Test| t.now == Now::Running;
        self.board.look(|all| all.iter().filter(on).count())
    }

    fn wanted(&self, cx: &Context<Self>) -> Result<(Common, Speed), String> {
        let s = Speed {
            port: port(&self.port, cx)?,
            longest: self.longest,
            udp_rate: UDP_RATE,
            board: Arc::clone(&self.board),
        };
        Ok((self.stand.common(cx)?, s))
    }

    fn form(&self, cx: &mut Context<Self>) -> gpui::Div {
        let mut longest = div().flex().flex_wrap().gap_2();
        for (i, s) in LONGEST.into_iter().enumerate() {
            let label = trn!(n = s / 60, one = "{n} minute", other = "{n} minutes");
            longest = longest.child(chip(("srv-longest", i), self.longest == s, label).on_click(
                cx.listener(move |v, _, _, cx| {
                    v.longest = s;
                    cx.notify();
                }),
            ));
        }
        form_card()
            .child(address_row(self, cx))
            .when(self.stand.on_a_network(), |d| {
                d.child(warning(tr!("Everybody who reaches this address can start a test, and a test fills the line. Don't run it over a line that others work on.").into()))
            })
            .child(form_row(
                tr!(ctx = "network tools form", "Port"),
                div()
                    .w(px(72.0))
                    .child(self.port.clone())
                    .into_any_element(),
            ))
            .child(form_row(
                tr!(ctx = "network tools form", "Longest test"),
                longest.into_any_element(),
            ))
            .child(clients_row(self))
            .child(after_row(self, cx))
            .child(form_row(
                "",
                caption(tr!("Compatible with iperf3: on the other computer, run iperf3 -c with this address. One test at a time."))
                    .into_any_element(),
            ))
    }
}

impl Render for SpeedServerView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let running = self.stand.running();
        let body = match running {
            true => form_card()
                .child(headline(&self.stand, tr!("Waiting for speed tests")))
                .children(open_rows(self, cx)),
            false => self.form(cx),
        };
        let rows = self.board.look(|all| {
            let row = |(i, t)| speed_rows::row(t, i == 0);
            (all.iter().enumerate().map(row)).collect::<Vec<_>>()
        });
        let none = rows.is_empty();
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(foot(self, body, cx))
            .when(running || !none, |d| {
                d.child(speed_rows::card().children(rows).when(none, |d| {
                    d.child(
                        div()
                            .text_color(c(color::TEXT_TERTIARY))
                            .font_family(crate::theme::UI_FONT)
                            .child(tr!("No test yet. If a computer can't get through, look at this computer's firewall.")),
                    )
                }))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;

    /// SRV-104: off, for this computer only, a minute at most, with an end.
    #[gpui::test]
    fn the_first_settings_are_the_careful_ones(cx: &mut TestAppContext) {
        let (v, cx) = cx.add_window_view(|_, cx| SpeedServerView::new(cx));
        cx.simulate_resize(gpui::size(px(900.0), px(1000.0)));
        cx.run_until_parked();
        v.update(cx, |v, cx| {
            assert!(!v.stand.running() && v.busy() == 0);
            let (c, s) = v.wanted(cx).expect("wanted");
            assert!(c.ip.is_loopback() && c.stop_after.is_some());
            assert_eq!((s.port, s.longest), (5201, 60));
        });
    }
}
