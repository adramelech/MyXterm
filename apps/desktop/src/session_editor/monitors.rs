//! "Desktop on" of an RDP session (PROTO-105): its tab, one monitor in full screen, all monitors, or chosen ones.

use super::*;
use crate::rdp_view::{Display, displays};
use myxterm_sessions::RdpMonitors;

/// Monitors listed; ids are kept for as many.
const LISTED: usize = 16;

const IDS: [&str; LISTED] = [
    "o-screen-0",
    "o-screen-1",
    "o-screen-2",
    "o-screen-3",
    "o-screen-4",
    "o-screen-5",
    "o-screen-6",
    "o-screen-7",
    "o-screen-8",
    "o-screen-9",
    "o-screen-10",
    "o-screen-11",
    "o-screen-12",
    "o-screen-13",
    "o-screen-14",
    "o-screen-15",
];

pub(super) fn screen_id(i: u8) -> &'static str {
    IDS[usize::from(i) % IDS.len()]
}

fn label(n: usize, d: &Display) -> String {
    let (w, h) = (d.area.w.round() as u32, d.area.h.round() as u32);
    if d.primary {
        tr!("Monitor {n} · {w}×{h} · main", n = n, w = w, h = h)
    } else {
        tr!("Monitor {n} · {w}×{h}", n = n, w = w, h = h)
    }
}

impl SessionEditor {
    /// For [`Shape`]: how many monitors can be ticked now.
    pub(super) fn monitors_listed(&self, cx: &App) -> u8 {
        match self.monitors {
            Some(RdpMonitors::These(_)) => displays(cx).len().min(LISTED) as u8,
            _ => 0,
        }
    }

    fn toggle_monitor(&mut self, key: &str) {
        if let Some(RdpMonitors::These(ids)) = &mut self.monitors {
            if ids.iter().any(|i| i == key) {
                ids.retain(|i| i != key);
            } else if ids.len() < LISTED {
                ids.push(key.to_owned());
            }
        }
    }

    pub(super) fn monitor_choices(&self, cx: &mut Context<Self>) -> gpui::Div {
        let all = displays(cx);
        let hint = |t: &'static str, tone| {
            div()
                .text_size(px(size::UI_SECONDARY))
                .text_color(c(tone))
                .child(t)
        };
        let form = div()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .child(Self::label(tr!("Show the desktop on")));
        let these = match &self.monitors {
            Some(RdpMonitors::These(ids)) => Some(ids.clone()),
            _ => None,
        };
        let connected: Vec<String> = all.iter().map(|d| d.key.clone()).collect();
        let items = [
            ("monitors-tab", tr!("This window"), None),
            (
                "monitors-one",
                tr!("One monitor, full screen"),
                Some(RdpMonitors::One),
            ),
            ("monitors-all", tr!("All monitors"), Some(RdpMonitors::All)),
            (
                "monitors-these",
                tr!("Selected monitors"),
                // The choice made before stays while it is the one that is on.
                Some(RdpMonitors::These(these.clone().unwrap_or(connected))),
            ),
        ]
        .into_iter()
        // One that came with the session stays visible.
        .filter(|(id, _, v)| {
            myxterm_displays::SUPPORTED
                || matches!(*id, "monitors-tab" | "monitors-one")
                || (v.is_some() && *v == self.monitors)
        })
        .map(|(id, label, value)| {
            let on = self.monitors == value;
            (
                Self::chip(id.into(), label.to_string(), on, cx),
                on,
                pick(move |this, _, _| this.monitors = value.clone()),
            )
        })
        .collect();
        let row = div().flex().flex_wrap().gap_1();
        let few = these
            .as_ref()
            .is_some_and(|ids| all.iter().filter(|d| ids.contains(&d.key)).count() < 2);
        form.child(self.choices(Group::Monitors, row, items, cx))
            .when_some(these, |d, ids| {
                let chips = all.iter().take(LISTED).enumerate().map(|(i, m)| {
                    let (check, key) = (Check::Screen(i as u8), m.key.clone());
                    let on = ids.contains(&m.key);
                    let chip = Self::chip(check.id().into(), label(i + 1, m), on, cx);
                    self.stop(check.into(), chip, cx)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.toggle_monitor(&key);
                            cx.notify();
                        }))
                        .into_any_element()
                });
                d.child(div().flex().flex_wrap().gap_1().children(chips))
            })
            .when(few, |d| {
                d.child(hint(
                    tr!("Choose at least two that are connected; otherwise the desktop stays in this window."),
                    color::WARN,
                ))
            })
            .child(hint(
                if myxterm_displays::SUPPORTED {
                    tr!("Full screen, from the next connection. MyXterm tab only. For several monitors the computer must be Windows 8.1, Server 2012 R2 or later.")
                } else {
                    tr!("Full screen, from the next connection. MyXterm tab only. Several monitors don't work on Linux yet.")
                },
                color::TEXT_TERTIARY,
            ))
    }
}
