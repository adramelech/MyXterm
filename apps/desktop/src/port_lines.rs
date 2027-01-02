//! "Serial port lines…" (SER-102): the control lines beside the data of a serial port. DTR and RTS are switched here;
//! CTS, DSR, DCD and RI are the device's and are only shown. They are read while the sheet is open and never otherwise.

use super::notices::Closed;
use super::*;
use crate::held_key::{Asked, Press};
use gpui::Task;
use myxterm_terminal::{OwnLine, Port, PortLines};
use std::time::Duration;

/// How often the device's lines are read while the sheet shows them.
const READ_EVERY: Duration = Duration::from_millis(250);

struct LinesSheet {
    view: gpui::WeakEntity<TerminalView>,
    port: Port,
    name: String,
    prod: bool,
    now: Option<PortLines>,
    problem: Option<String>,
    /// PROD: the line whose switch was pressed once.
    armed: Option<(OwnLine, Asked)>,
    focus: FocusHandle,
    _reads: Task<()>,
}

impl gpui::EventEmitter<Closed> for LinesSheet {}

fn name_of(line: OwnLine) -> &'static str {
    match line {
        OwnLine::Dtr => "DTR",
        OwnLine::Rts => "RTS",
    }
}

impl LinesSheet {
    fn new(
        view: &Entity<TerminalView>,
        port: Port,
        name: String,
        prod: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        let reads = port.clone();
        let reads = cx.spawn(async move |sheet, cx| {
            loop {
                let port = reads.clone();
                // A slow USB adapter must not hold the window.
                let got = cx.background_spawn(async move { port.lines() }).await;
                let over = got.is_err();
                let shown = sheet.update(cx, |s, cx| s.read(got, cx));
                if over || shown.is_err() {
                    return;
                }
                cx.background_executor().timer(READ_EVERY).await;
            }
        });
        LinesSheet {
            view: view.downgrade(),
            port,
            name,
            prod,
            now: None,
            problem: None,
            armed: None,
            focus: cx.focus_handle(),
            _reads: reads,
        }
    }

    fn read(&mut self, got: std::io::Result<PortLines>, cx: &mut Context<Self>) {
        match got {
            Ok(l) if self.now == Some(l) => {}
            Ok(l) => {
                self.now = Some(l);
                cx.notify();
            }
            Err(e) => {
                self.now = None;
                self.problem = Some(tr!("The lines can't be read: {e}", e = e));
                cx.notify();
            }
        }
    }

    /// Whether `line` is on; `None`: not ours to switch now.
    fn own(&self, line: OwnLine) -> Option<bool> {
        let now = self.now?;
        match line {
            OwnLine::Dtr => Some(now.dtr),
            OwnLine::Rts => now.rts,
        }
    }

    /// The label may come while the sheet is open.
    fn on_prod(&self, cx: &App) -> bool {
        self.prod || (self.view.upgrade()).is_some_and(|v| v.read(cx).on_prod())
    }

    fn switch(&mut self, line: OwnLine, cx: &mut Context<Self>) {
        let Some(on) = self.own(line) else {
            return;
        };
        if self.on_prod(cx) {
            let asked = (self.armed.as_ref()).and_then(|(l, a)| (*l == line).then_some(a));
            match Asked::press(asked, cx) {
                Press::Answers => {}
                Press::TooSoon => return,
                Press::Asks => {
                    self.armed = Some((line, Asked::new(cx, |s: &mut Self| s.armed = None)));
                    return cx.notify();
                }
            }
        }
        self.armed = None;
        let may = (self.view.upgrade()).map_or(Err(tr!("That terminal is closed.")), |v| {
            v.read(cx).may_switch_lines()
        });
        if let Err(why) = may {
            self.problem = Some(why.into());
            return cx.notify();
        }
        self.problem = None;
        let port = self.port.clone();
        cx.spawn(async move |sheet, cx| {
            let work = async move { port.set(line, !on).and_then(|()| port.lines()) };
            let got = cx.background_spawn(work).await;
            let _ = sheet.update(cx, |s, cx| match got {
                Ok(l) => s.read(Ok(l), cx),
                Err(e) => {
                    let line = name_of(line);
                    s.problem = Some(tr!("{line} can't be switched: {e}", line = line, e = e));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn own_row(&self, line: OwnLine, cx: &mut Context<Self>) -> gpui::Div {
        let on = self.own(line);
        let (id, key, what) = match line {
            OwnLine::Dtr => ("line-dtr", "D", tr!("this computer is ready")),
            OwnLine::Rts => ("line-rts", "R", tr!("this computer asks to send")),
        };
        let label = match on {
            _ if self.armed.as_ref().is_some_and(|a| a.0 == line) => tr!("PROD: press again"),
            Some(true) => tr!("Switch off"),
            Some(false) => tr!("Switch on"),
            None => "",
        };
        let row = lamp(name_of(line), on, what);
        if on.is_none() {
            let why = tr!("the flow control drives it");
            return row.when(self.now.is_some(), |d| {
                d.child(div().text_color(c(color::TEXT_TERTIARY)).child(why))
            });
        }
        row.child(keycap(key)).child(
            Workspace::button(id, "", label, false)
                .debug_selector(move || id.into())
                .on_click(cx.listener(move |s, _, _, cx| s.switch(line, cx))),
        )
    }
}

/// One line: its name, on or off in words and as a filled or an empty dot, and what it means.
fn lamp(name: &'static str, on: Option<bool>, what: &'static str) -> gpui::Div {
    let word = match on {
        Some(true) => tr!(ctx = "serial line", "on"),
        Some(false) => tr!(ctx = "serial line", "off"),
        None => "–",
    };
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap_2()
        .min_h(px(30.0))
        .child(
            div()
                .flex_none()
                .size(px(10.0))
                .rounded_full()
                .border_1()
                .border_color(c(color::TEXT_SECONDARY))
                .when(on == Some(true), |d| d.bg(c(color::ACCENT))),
        )
        .child(
            div()
                .flex_none()
                .w(px(36.0))
                .font_family(theme::MONO_FONT)
                .text_color(c(color::TEXT))
                .child(name),
        )
        .child(
            div()
                .flex_none()
                .min_w(px(36.0))
                .text_color(c(color::TEXT))
                .child(word),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_color(c(color::TEXT_SECONDARY))
                .child(what),
        )
}

impl Render for LinesSheet {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let device = |f: fn(&PortLines) -> bool| self.now.as_ref().map(f);
        let heading = |text: &'static str| {
            div()
                .text_size(px(size::UI_SECONDARY))
                .text_color(c(color::TEXT_TERTIARY))
                .child(text)
        };
        super::notices::sheet_frame("lines-sheet", tr!("Serial port lines"), &self.focus, 520.0)
            .on_key_down(cx.listener(|s, ev: &KeyDownEvent, _, cx| {
                let k = &ev.keystroke;
                match k.key.as_str() {
                    "escape" => cx.emit(Closed),
                    _ if crate::held_key::held(ev, cx) || k.modifiers.modified() => return,
                    "d" => s.switch(OwnLine::Dtr, cx),
                    "r" => s.switch(OwnLine::Rts, cx),
                    _ => return,
                }
                cx.stop_propagation();
            }))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font_family(theme::MONO_FONT)
                            .text_color(c(color::TEXT))
                            .child(self.name.clone()),
                    )
                    .when(self.on_prod(cx), |d| d.child(super::env_plate("prod", true))),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .child(heading(tr!("Set by this computer")))
                    .child(self.own_row(OwnLine::Dtr, cx))
                    .child(self.own_row(OwnLine::Rts, cx)),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .child(heading(tr!("Set by the device")))
                    .child(lamp("CTS", device(|l| l.cts), tr!("it takes data")))
                    .child(lamp("DSR", device(|l| l.dsr), tr!("it is ready")))
                    .child(lamp("DCD", device(|l| l.dcd), tr!("it has a carrier")))
                    .child(lamp("RI", device(|l| l.ri), tr!("it rings"))),
            )
            .children(self.problem.clone().map(|p| {
                div()
                    .flex()
                    .items_start()
                    .gap_2()
                    .text_color(c(color::TEXT))
                    .child(icon("warning", 14.0, color::WARN))
                    .child(div().flex_1().min_w_0().child(p))
            }))
            .child(div().text_color(c(color::TEXT_TERTIARY)).child(tr!(
                "DTR off hangs up a modem, and many boards restart when DTR or RTS changes. An adapter without these lines shows them as off."
            )))
            .footer(
                div().flex().flex_none().child(div().flex_1()).child(
                    Workspace::button(
                        "lines-close",
                        "",
                        tr!(ctx = "port lines", "Close"),
                        false,
                    )
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(Closed))),
                ),
            )
            .finish()
    }
}

impl Workspace {
    pub(super) fn open_port_lines(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let view = match self.tabs.get(self.active_in(window)) {
            Some(Tab::Terminal(t)) => t.panes.get(t.focused).map(|p| p.view.clone()),
            _ => None,
        };
        // A serial tab whose port is closed: "open a serial session" would be wrong there.
        if let Some(v) = &view
            && v.read(cx).serial_closed()
        {
            let why = tr!("This port isn't open now. Reconnect the tab first.");
            return self.push_hint(why.into(), cx);
        }
        let open = view.and_then(|v| {
            let (port, name, prod) = v.read(cx).serial_port()?;
            Some((v, port, name, prod))
        });
        let Some((view, port, name, prod)) = open else {
            return self.push_hint(tr!("Open a serial session first.").into(), cx);
        };
        let sheet = cx.new(|cx| LinesSheet::new(&view, port, name, prod, cx));
        let focus = sheet.read(cx).focus.clone();
        self.open_sheet(sheet, &focus, window, cx);
    }
}

#[cfg(all(test, target_os = "macos"))]
impl Workspace {
    /// No port here: lines as an adapter would give them.
    pub(super) fn port_lines_for_picture(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let view = self.tabs.iter().find_map(|t| match t {
            Tab::Terminal(t) => t.panes.first().map(|p| p.view.clone()),
            _ => None,
        });
        let Some((view, port)) =
            view.and_then(|v| Some((v.clone(), v.read(cx).port_for_picture()?)))
        else {
            return;
        };
        let sheet = cx.new(|cx| {
            let mut s = LinesSheet::new(&view, port, "/dev/cu.usbserial-1420".into(), true, cx);
            s._reads = Task::ready(());
            s.now = Some(PortLines {
                dtr: true,
                rts: Some(false),
                cts: true,
                ..Default::default()
            });
            s
        });
        let focus = sheet.read(cx).focus.clone();
        self.open_sheet(sheet, &focus, w, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::held_key::{Repeats, hold_while};
    use crate::multi_input::ARM_MAX;
    use crate::terminal_view::Identity;
    use gpui::{TestAppContext, VisualTestContext};
    use myxterm_terminal::{Stream, StreamControl, StreamSpec};
    use std::io;
    use std::sync::{Arc, Mutex};

    #[derive(Default)]
    struct Fake(Mutex<PortLines>);

    impl StreamControl for Fake {
        fn lines(&self) -> io::Result<PortLines> {
            Ok(*self.0.lock().expect("lines"))
        }
        fn set_line(&self, line: OwnLine, on: bool) -> io::Result<()> {
            let mut l = self.0.lock().expect("lines");
            match line {
                OwnLine::Dtr => l.dtr = on,
                OwnLine::Rts => l.rts = Some(on),
            }
            // A null-modem cable.
            l.dsr = l.dtr;
            Ok(())
        }
    }

    struct Shown(Entity<LinesSheet>, Entity<TerminalView>);
    impl Render for Shown {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            crate::held_key::guard(div().size_full()).child(self.0.clone())
        }
    }

    fn settle(cx: &mut VisualTestContext) {
        for _ in 0..12 {
            std::thread::sleep(Duration::from_millis(10));
            cx.executor().advance_clock(READ_EVERY);
            cx.run_until_parked();
        }
    }

    /// The device's lines follow without a key; D switches DTR, on PROD only when pressed twice; a watch-only
    /// terminal's lines stay as they are, and so does RTS while the flow control has it.
    #[gpui::test]
    fn lines_are_shown_and_switched(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let fake = Arc::new(Fake::default());
        let (rx, feed) = io::pipe().expect("pipe");
        let control = fake.clone();
        let spec = StreamSpec {
            connecting: None,
            connect: Box::new(move || {
                Ok(Stream {
                    reader: Box::new(rx),
                    writer: Box::new(io::sink()),
                    control,
                    banner: None,
                })
            }),
        };
        let (shown, cx) = cx.add_window_view(|window, cx| {
            let id = Identity::Serial {
                port: "COM7".into(),
                settings: "9600 8N1".into(),
                break_len: Duration::from_millis(250),
            };
            let term = TerminalView::open_stream(spec, id, cx).expect("view");
            let port = loop {
                // The stream opens on its own thread.
                if let Some(p) = term.read(cx).serial_port().filter(|p| p.0.lines().is_ok()) {
                    break p;
                }
                std::thread::sleep(Duration::from_millis(5));
            };
            let sheet = cx.new(|cx| LinesSheet::new(&term, port.0, port.1, false, cx));
            window.focus(&sheet.read(cx).focus.clone(), cx);
            Shown(sheet, term)
        });
        cx.update(|w, _| w.activate_window());
        settle(cx);
        let (sheet, term) = shown.read_with(cx, |s, _| (s.0.clone(), s.1.clone()));
        let at = |cx: &mut VisualTestContext| sheet.read_with(cx, |s, _| s.now).expect("read");
        assert_eq!(at(cx), PortLines::default());
        fake.0.lock().expect("lines").cts = true;
        settle(cx);
        assert!(at(cx).cts, "the device's line follows");
        cx.simulate_keystrokes("d");
        settle(cx);
        assert!(at(cx).dtr && at(cx).dsr);
        cx.simulate_keystrokes("r");
        settle(cx);
        assert_eq!(at(cx).rts, None, "the flow control has it");
        // The PROD label comes while the sheet is open. One held key asks, and so does a double press.
        term.update(cx, |t, _| t.prod_for_test(true));
        for how in [Repeats::Marked, Repeats::Plain, Repeats::Pairs] {
            hold_while("d", how, cx, |cx| {
                cx.executor().advance_clock(Duration::from_millis(600));
                cx.run_until_parked();
            });
            settle(cx);
            assert!(at(cx).dtr, "held, {how:?}");
            cx.executor().advance_clock(ARM_MAX);
            cx.run_until_parked();
            assert!(sheet.read_with(cx, |s, _| s.armed.is_none()), "gone");
        }
        cx.simulate_keystrokes("d d");
        settle(cx);
        assert!(at(cx).dtr, "a double press");
        cx.executor().advance_clock(ARM_MAX);
        cx.run_until_parked();
        cx.simulate_keystrokes("d");
        cx.executor().advance_clock(Duration::from_millis(600));
        cx.simulate_keystrokes("d");
        settle(cx);
        assert!(!at(cx).dtr);
        term.update(cx, |t, _| t.prod_for_test(false));
        term.update(cx, |t, cx| t.press_watch(cx));
        cx.simulate_keystrokes("d");
        settle(cx);
        assert!(!at(cx).dtr, "watch only");
        assert!(sheet.read_with(cx, |s, _| s.problem.is_some()));

        // Unplugged: still a serial tab, and it says that the port isn't open.
        assert!(!term.read_with(cx, |t, _| t.serial_closed()));
        drop(feed);
        settle(cx);
        assert!(term.read_with(cx, |t, _| t.serial_closed()));
    }
}
