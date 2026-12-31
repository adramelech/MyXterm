//! What a speed test brought, for the page of the server (SRV-104) and of the client (TOOL-107).

use crate::nettools_view::caption;
use crate::servers_stand::client_text;
use crate::theme::{self, c, color, size};
use gpui::{div, prelude::*, px};
use myxterm_l10n::{tr, trn};
use myxterm_net_servers::speed::{Now, Second, Sum, Test, Why};

/// Seconds listed below a test; the older ones are in its result.
const SECONDS: usize = 12;

/// "943 Mbit/s", with the units that every device writes.
pub(crate) fn bits(per_second: f64) -> String {
    let n = per_second.max(0.0);
    for (unit, name) in [(1e9, "Gbit/s"), (1e6, "Mbit/s"), (1e3, "kbit/s")] {
        if n >= unit {
            let v = n / unit;
            let digits = if v < 10.0 { 2 } else { usize::from(v < 100.0) };
            return format!("{v:.digits$} {name}");
        }
    }
    format!("{n:.0} bit/s")
}

fn lost(lost: u64, packets: u64) -> String {
    let percent = lost as f64 * 100.0 / packets.max(1) as f64;
    tr!("{percent} % lost", percent = format!("{percent:.2}"))
}

/// "TCP, 4 streams, the server sends".
fn plan_words(t: &Test) -> String {
    let p = &t.plan;
    // l10n: not-ui protocol names
    let mut out = vec![if p.udp { "UDP" } else { "TCP" }.to_string()];
    if p.streams > 1 {
        out.push(trn!(
            n = p.streams,
            one = "{n} stream",
            other = "{n} streams"
        ));
    }
    if p.reverse {
        out.push(tr!("the server sends").into());
    } else {
        out.push(tr!("the client sends").into());
    }
    out.join(", ")
}

/// The receiver's numbers count: what was only sent never arrived.
fn result(plan_udp: bool, received: &Sum) -> String {
    let mut out = bits(received.rate());
    if plan_udp {
        let jitter = format!("{:.2}", received.jitter_ms);
        out = format!(
            "{out}, {}, {}",
            lost(received.lost, received.packets),
            tr!("jitter {ms} ms", ms = jitter)
        );
    }
    out
}

fn second(t: &Test, s: &Second) -> String {
    let rate = bits(s.bytes as f64 * 8.0);
    // Only the receiver sees what is missing.
    match t.plan.udp && s.lost > 0 {
        true => format!("{rate}, {}", lost(s.lost, s.packets)),
        false => rate,
    }
}

pub(crate) fn why(w: &Why) -> String {
    match w {
        Why::NotHere => tr!("a kind of test that the server doesn't do").into(),
        Why::TooLong(s) => trn!(
            n = *s,
            one = "longer than {n} second, the most that is allowed here",
            other = "longer than {n} seconds, the most that is allowed here"
        ),
        Why::TooManyStreams => tr!("too many streams").into(),
        Why::BlockSize => tr!("a block size that can't be").into(),
        Why::Protocol => tr!("it doesn't speak iperf3").into(),
        Why::Gone => tr!("the other side ended the test, or the line broke").into(),
        Why::Silent => tr!("the other side stopped answering").into(),
        Why::NoUdp => tr!("no UDP packet came through: look at the firewalls on the way").into(),
        Why::Busy => tr!("the server is busy with another test").into(),
        Why::Refused(n) => tr!("the server refused the test (its error {n})", n = n),
        Why::NoName => tr!("this name has no address").into(),
        Why::NoConnection => tr!("no connection: no server on this port, or a firewall").into(),
        Why::Stopped => tr!(ctx = "network tools status", "Stopped").into(),
    }
}

/// A test in lines, to copy.
pub(crate) fn text(t: &Test) -> String {
    let peer = t.peer.map(client_text).unwrap_or_default();
    let mut out = format!("{peer}  {}\n", plan_words(t));
    for (i, s) in t.seconds.iter().enumerate() {
        out += &format!("{:>4} s  {}\n", i + 1, second(t, s));
    }
    match &t.now {
        Now::Done { sent, received } => {
            out += &tr!(ctx = "speed test", "sent: {rate}", rate = bits(sent.rate()));
            out.push('\n');
            out += &tr!(
                ctx = "speed test",
                "received: {rate}",
                rate = result(t.plan.udp, received)
            );
        }
        Now::Failed(w) => out += &why(w),
        Now::Running => {}
    }
    out
}

/// For a script. The names stay as they are in every language.
pub(crate) fn json(t: &Test) -> String {
    let sum = |s: &Sum| {
        serde_json::json!({
            "bytes": s.bytes,
            "seconds": s.seconds,
            "bits_per_second": s.rate(),
            "packets": s.packets,
            "lost_packets": s.lost,
            "jitter_ms": s.jitter_ms,
        })
    };
    let (sent, received) = match &t.now {
        Now::Done { sent, received } => (sum(sent), sum(received)),
        _ => Default::default(),
    };
    let v = serde_json::json!({
        "peer": t.peer.map(myxterm_net_servers::doors::named),
        "protocol": if t.plan.udp { "UDP" } else { "TCP" },
        "streams": t.plan.streams,
        "server_sends": t.plan.reverse,
        "bits_in_each_second": t.seconds.iter().map(|s| s.bytes * 8).collect::<Vec<_>>(),
        "sent": sent,
        "received": received,
    });
    serde_json::to_string_pretty(&v).unwrap_or_default()
}

/// One test: who, what, and how fast. `seconds`: also the last ones of its course.
pub(crate) fn row(t: &Test, seconds: bool) -> gpui::Div {
    let (col, words) = match &t.now {
        Now::Running => (
            color::ACCENT,
            match t.seconds.last() {
                Some(s) => second(t, s),
                None => tr!("begins\u{2026}").into(),
            },
        ),
        Now::Done { received, .. } => (color::OK, result(t.plan.udp, received)),
        Now::Failed(Why::Stopped) => (color::TEXT_SECONDARY, why(&Why::Stopped)),
        Now::Failed(w) => (color::WARN, why(w)),
    };
    let peer = t.peer.map(client_text).unwrap_or_default();
    let head = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap_x_3()
        .child(div().min_w(px(130.0)).child(peer))
        .child(
            div()
                .min_w_0()
                .text_color(c(color::TEXT_TERTIARY))
                .child(plan_words(t)),
        )
        .child(
            div()
                .debug_selector(|| "speed-result".into())
                .min_w_0()
                .text_color(c(col))
                .child(words),
        );
    let mut all = div().flex().flex_col().gap(px(2.0)).child(head);
    if seconds {
        let from = t.seconds.len().saturating_sub(SECONDS);
        for (i, s) in t.seconds.iter().enumerate().skip(from) {
            all = all.child(
                div()
                    .flex()
                    .gap_3()
                    .text_color(c(color::TEXT_SECONDARY))
                    // l10n: not-ui the unit of time
                    .child(div().w(px(56.0)).flex_none().child(format!("{} s", i + 1)))
                    .child(second(t, s)),
            );
        }
        if let Now::Done { sent, received } = &t.now
            && sent.bytes > received.bytes
            && t.plan.udp
        {
            all = all.child(caption(tr!(
                ctx = "speed test",
                "sent: {rate}",
                rate = bits(sent.rate())
            )));
        }
    }
    all
}

/// The box around the rows.
pub(crate) fn card() -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .rounded(px(8.0))
        .border_1()
        .border_color(c(color::SEPARATOR))
        .bg(c(color::SURFACE))
        .px_3()
        .py_2()
        .gap_2()
        .font_family(theme::MONO_FONT)
        .text_size(px(size::UI_SECONDARY))
}

#[cfg(test)]
pub(crate) fn made_up(udp: bool) -> Test {
    use myxterm_net_servers::speed::Plan;
    let s = |bytes, lost| Second {
        bytes,
        packets: if udp { bytes / 1400 } else { 0 },
        lost,
    };
    let sum = |bytes, lost| Sum {
        bytes,
        seconds: 4.0,
        packets: if udp { bytes / 1400 } else { 0 },
        lost,
        jitter_ms: if udp { 0.21 } else { 0.0 },
    };
    let all = [117_000_000, 118_100_000, 96_400_000, 117_900_000];
    let bytes = all.iter().sum();
    Test {
        number: 1,
        peer: "192.0.2.31".parse().ok(),
        plan: Plan {
            udp,
            streams: 4,
            time: 4,
            ..Plan::tcp()
        },
        seconds: all
            .map(|b| s(b, if udp { b / 2_000_000 } else { 0 }))
            .to_vec(),
        now: Now::Done {
            sent: sum(bytes, 0),
            received: sum(bytes, if udp { 220 } else { 0 }),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rates_are_short_and_failures_are_no_results() {
        for (n, s) in [
            (0.0, "0 bit/s"),
            (999.0, "999 bit/s"),
            (1500.0, "1.50 kbit/s"),
            (94_300_000.0, "94.3 Mbit/s"),
            (943_000_000.0, "943 Mbit/s"),
            (9_412_000_000.0, "9.41 Gbit/s"),
        ] {
            assert_eq!(bits(n), s);
        }
        let mut t = made_up(true);
        let lines = text(&t);
        assert!(lines.contains("UDP") && lines.contains("% lost") && lines.contains("4 streams"));
        let v: serde_json::Value = serde_json::from_str(&json(&t)).expect("JSON");
        assert_eq!(v["received"]["lost_packets"], 220);
        t.now = Now::Failed(Why::Busy);
        let v: serde_json::Value = serde_json::from_str(&json(&t)).expect("JSON");
        assert!(v["received"].is_null());
        assert!(text(&t).contains("busy"));
    }
}
