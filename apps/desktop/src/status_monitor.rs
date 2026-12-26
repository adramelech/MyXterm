//! The host monitor in the status bar of an SSH tab (TAB_LOOK_R1 W5): a button that opens the panel, and, when
//! Settings says so, the figures of the host whose name stands beside them.
//!
//! It never asks a host by itself: `sidebar_monitor` decides which monitor there may be, and this shows what that one
//! answers. The figures are a view of their own that is drawn again only when a figure on it changed. (GPUI starts
//! each draw at the window's root, so such a draw still costs one of the workspace; see
//! `benchmarks/results/2026-12-25-monitor-bar`.)

use super::*;
use crate::strip_fit::{Face, Measure, Shaper};
use gpui::{EntityId, SharedString, WeakEntity};
use myxterm_l10n::tr;
use myxterm_monitor::{Brief, Readout};

/// The id of "Host load in the status bar" in Settings.
pub(super) const SETTING: &str = "monitor_bar";
/// After this many answers that changed nothing it is drawn all the same (30 s). A system that doesn't tell that the
/// window is hidden doesn't draw it either, and without a draw the questions end.
const REDRAW: u8 = 15;
const UNKNOWN: &str = "\u{2013}";
const HEIGHT: f32 = 18.0;
const BUTTON: f32 = 22.0;
const LABEL_GAP: f32 = 4.0;
/// CPU, memory, disk, network: the last ones give way first.
const IDS: [&str; 4] = ["status-cpu", "status-mem", "status-disk", "status-net"];

/// What the front pane's host may have down here.
#[derive(Default, PartialEq, Clone)]
pub(super) struct Offer {
    /// Beside the button's name on hover, and why there are no figures.
    pub tip: Option<SharedString>,
    /// The button isn't quiet: there is a host to watch.
    pub ready: bool,
    /// The button's name stands beside it: Start wasn't pressed yet, and who hasn't met the monitor wouldn't look for
    /// it behind an icon.
    pub invite: bool,
    /// Room is kept for figures.
    pub figures: bool,
    /// The pane and the monitor whose answers may be shown now.
    pub at: Option<(EntityId, EntityId)>,
}

pub(super) struct MonitorBar {
    hub: WeakEntity<Workspace>,
    offer: Offer,
    readout: Readout<(EntityId, EntityId)>,
    /// Answers since the last draw.
    undrawn: u8,
    /// Tests: for each draw of the status bar, the pane whose host it names and the figures beside it.
    #[cfg(test)]
    pub frames: Vec<(EntityId, Option<String>)>,
}

impl MonitorBar {
    pub fn new(hub: WeakEntity<Workspace>) -> MonitorBar {
        MonitorBar {
            hub,
            offer: Offer::default(),
            readout: Readout::default(),
            undrawn: 0,
            #[cfg(test)]
            frames: Vec::new(),
        }
    }

    /// Called by each draw of the main window, before the status bar is put together.
    pub fn offer(&mut self, offer: Offer) {
        self.readout.point_at(offer.at);
        self.offer = offer;
    }

    /// The window can't be seen: what is shown when it can be seen again has to be asked for first.
    pub fn hide(&mut self) {
        self.readout.point_at(None);
    }

    /// The draw that is going on names the host of `pane` (M10): figures of any other are dropped here, whatever was
    /// offered. Whether there is more than the button to make room for.
    pub fn beside(&mut self, pane: EntityId) -> bool {
        if self.readout.at().is_some_and(|(p, _)| *p != pane) {
            self.readout.point_at(None);
            self.offer.figures = false;
        }
        #[cfg(test)]
        {
            let shown = (self.offer.figures).then(|| values(self.readout.brief()).join(" "));
            self.frames.push((pane, shown));
        }
        self.offer.figures || self.offer.invite
    }

    /// Monitor `m` has news: an answer, or `None` when it doesn't run (now). True when this changes nothing on screen
    /// although somebody looks: then no draw says so, and the caller does.
    pub fn heard(&mut self, m: EntityId, answer: Option<Brief>, cx: &mut Context<Self>) -> bool {
        if self.readout.at().is_none_or(|(_, on)| *on != m) {
            return false;
        }
        let before = values(self.readout.brief());
        match answer {
            Some(b) => self.readout.answer(b),
            None => self.readout.forget(),
        }
        self.undrawn += 1;
        if values(self.readout.brief()) != before || self.undrawn >= REDRAW {
            self.undrawn = 0;
            cx.notify();
            return false;
        }
        self.readout.brief().is_some()
    }

    /// Opens the panel for the host in front and sends nothing: Start, its PROD question and the reasons a host can't
    /// be watched are there (S6). The keyboard stays in the terminal.
    fn open(&self, window: &mut Window, cx: &mut App) {
        let _ = self.hub.update(cx, |ws, cx| {
            ws.show_side_panel(super::sidebar_history::Side::Monitor, cx);
            ws.refocus_active(window, cx);
        });
    }

    /// The button's text on hover.
    fn tip(&self) -> String {
        match &self.offer.tip {
            Some(why) => format!("{}. {why}", name()), // l10n: not-ui put together from translated parts
            None => name().to_owned(),
        }
    }

    /// The whole of it for a screen reader, also what a narrow window has no room for.
    fn spoken(&self) -> String {
        if !self.offer.figures {
            return self.tip();
        }
        let [cpu, memory, disk, network] = values(self.readout.brief());
        let said = match self.readout.brief() {
            None => tr!("Asking the host\u{2026}").to_owned(),
            Some(_) => tr!(
                "CPU {cpu}, memory {memory}, fullest disk {disk}, network {network}",
                cpu = cpu,
                memory = memory,
                disk = disk,
                network = network
            ),
        };
        format!("{}. {said}", name()) // l10n: not-ui put together from translated parts
    }

    fn button(&self, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let col = if self.offer.ready {
            color::TEXT_SECONDARY
        } else {
            color::TEXT_TERTIARY
        };
        focusable_flat(div().id("status-monitor"))
            .debug_selector(|| "status-monitor".into())
            .role(gpui::Role::Button)
            .aria_label(self.spoken())
            .tooltip(crate::files_panel::tip(self.tip(), &[]))
            .flex_none()
            .w(px(BUTTON))
            .h(px(HEIGHT))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(size::R_SM))
            .cursor_pointer()
            .hover(|s| s.bg(c(color::HOVER)))
            .child(icon("pulse", 14.0, col))
            .on_click(cx.listener(|bar, _, window, cx| bar.open(window, cx)))
    }
}

impl Render for MonitorBar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.undrawn = 0;
        let button = self.button(cx);
        if self.offer.invite {
            // As the figures below: whole or, without room, not at all.
            return row(button)
                .child(
                    div()
                        .id("status-monitor-name")
                        .debug_selector(|| "status-monitor-name".into())
                        .flex_none()
                        .h(px(HEIGHT))
                        .pl(px(LABEL_GAP))
                        .flex()
                        .items_center()
                        .whitespace_nowrap()
                        .cursor_pointer()
                        .on_click(cx.listener(|bar, _, window, cx| bar.open(window, cx)))
                        .child(name()),
                )
                .into_any_element();
        }
        if !self.offer.figures {
            return button.into_any_element();
        }
        let brief = self.readout.brief();
        let widest = widest();
        let mut m = Shaper { window };
        let figures = values(brief).into_iter().enumerate().map(|(i, value)| {
            let room = m.width(&widest[i], Face::Mono, size::UI_SECONDARY).ceil();
            let me = cx.entity();
            div()
                .id(IDS[i])
                .debug_selector(move || IDS[i].into())
                .flex_none()
                .h(px(HEIGHT))
                .pl(px(10.0))
                .flex()
                .items_center()
                .gap(px(LABEL_GAP))
                .whitespace_nowrap()
                .cursor_pointer()
                // Asked for when it opens: by then there may be a newer answer.
                .tooltip(move |window, cx| {
                    let text = explained(i, me.read(cx).readout.brief());
                    crate::files_panel::tip(text, &[])(window, cx)
                })
                .on_click(cx.listener(|bar, _, window, cx| bar.open(window, cx)))
                .child(label(i))
                .child(
                    // Its widest value's width: nothing moves when a number changes.
                    div()
                        .w(px(room))
                        .flex()
                        .justify_end()
                        .font_family(theme::MONO_FONT)
                        .text_color(c(color::TEXT_SECONDARY))
                        .child(value),
                )
        });
        row(button)
            .debug_selector(|| "status-figures".into())
            .children(figures)
            .into_any_element()
    }
}

/// `button` and what follows it, in the room the text to its left leaves over. What has none wraps into a second row,
/// which isn't shown: so each is there whole or not at all, and the last ones go first.
fn row(button: impl IntoElement) -> gpui::Div {
    div()
        .flex_1()
        .min_w(px(BUTTON))
        .h(px(HEIGHT))
        .overflow_hidden()
        .flex()
        .flex_wrap()
        .content_start()
        .child(button)
}

fn name() -> &'static str {
    tr!(ctx = "button that opens the host monitor", "Host monitor")
}

fn label(i: usize) -> &'static str {
    match i {
        0 => tr!(ctx = "status bar figure, very short", "CPU"),
        1 => tr!(ctx = "status bar figure, very short", "MEM"),
        2 => tr!(ctx = "status bar figure, very short", "DISK"),
        _ => tr!(ctx = "status bar figure, very short", "NET"),
    }
}

fn traffic((down, up): (f64, f64)) -> String {
    use super::sidebar_monitor::rate;
    format!("\u{2193} {} \u{2191} {}", rate(down), rate(up)) // l10n: not-ui numbers
}

/// CPU, memory, disk and network as they are drawn; a dash for what isn't known.
fn values(b: Option<&Brief>) -> [String; 4] {
    use super::sidebar_monitor::percent;
    let of = |v: Option<String>| v.unwrap_or_else(|| UNKNOWN.to_owned());
    let b = b.cloned().unwrap_or_default();
    [
        of(b.cpu.map(|v| percent(v.into()))),
        of(b.memory.map(|m| percent(m.used as f64 / m.total as f64))),
        of(b.disk.map(|d| percent(f64::from(d.percent) / 100.0))),
        of(b.net.map(traffic)),
    ]
}

/// The longest text each of them can have.
fn widest() -> [String; 4] {
    use super::sidebar_monitor::percent;
    let most = 1023.0 * 1024.0 * 1024.0;
    let whole = percent(1.0);
    [whole.clone(), whole.clone(), whole, traffic((most, most))]
}

/// What figure `i` is, on hover.
fn explained(i: usize, b: Option<&Brief>) -> String {
    use super::sidebar_monitor::{bytes, percent, rate};
    let Some(b) = b else {
        return tr!("Asking the host\u{2026}").to_owned();
    };
    let said = match i {
        0 => b.cpu.map(|v| {
            let cpu = percent(v.into());
            match b.load {
                Some([one, five, fifteen]) => tr!(
                    "CPU: {cpu}. Load over 1, 5 and 15 minutes: {load}",
                    cpu = cpu,
                    load = format!("{one:.2}  {five:.2}  {fifteen:.2}")
                ),
                None => tr!("CPU: {cpu}", cpu = cpu),
            }
        }),
        1 => b.memory.map(|m| {
            tr!(
                "Memory: {used} of {total} used",
                used = bytes(m.used),
                total = bytes(m.total)
            )
        }),
        2 => b.disk.as_ref().map(|d| {
            tr!(
                "Fullest disk: {path}, {used} of {total} used",
                path = d.path,
                used = bytes(d.used),
                total = bytes(d.total)
            )
        }),
        _ => b.net.map(|(down, up)| {
            tr!(
                "Network, all interfaces: {down} received, {up} sent",
                down = rate(down),
                up = rate(up)
            )
        }),
    };
    said.unwrap_or_else(|| tr!("No figure from the host.").to_owned())
}

#[cfg(test)]
#[path = "status_monitor_tests.rs"]
mod tests;
