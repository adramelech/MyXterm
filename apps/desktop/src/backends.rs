//! Glue between saved sessions and the non-PTY terminal backends (SER-001, PROTO-001): builds the
//! [`StreamSpec`] a serial or telnet tab runs on. Connecting happens on the terminal session's own I/O thread,
//! never on the UI thread.

use myxterm_l10n::tr;
use myxterm_sessions::{Flow, Parity, SerialOptions};
use myxterm_terminal::{Size, Stream, StreamControl, StreamSpec};
use std::sync::Arc;
use std::time::Duration;

/// The serial crate's line settings for a saved session's options.
pub fn line_settings(o: &SerialOptions) -> myxterm_serial::LineSettings {
    myxterm_serial::LineSettings {
        baud: o.baud,
        data_bits: o.data_bits,
        parity: match o.parity {
            Parity::None => myxterm_serial::Parity::None,
            Parity::Odd => myxterm_serial::Parity::Odd,
            Parity::Even => myxterm_serial::Parity::Even,
        },
        stop_bits: o.stop_bits,
        flow: match o.flow {
            Flow::None => myxterm_serial::FlowControl::None,
            Flow::RtsCts => myxterm_serial::FlowControl::RtsCts,
            Flow::XonXoff => myxterm_serial::FlowControl::XonXoff,
        },
        lines_off: o.lines_off,
    }
}

/// The reverse mapping, for applying a vendor preset in the editor.
pub fn from_line_settings(port: String, s: &myxterm_serial::LineSettings) -> SerialOptions {
    SerialOptions {
        port,
        baud: s.baud,
        data_bits: s.data_bits,
        parity: match s.parity {
            myxterm_serial::Parity::None => Parity::None,
            myxterm_serial::Parity::Odd => Parity::Odd,
            myxterm_serial::Parity::Even => Parity::Even,
        },
        stop_bits: s.stop_bits,
        flow: match s.flow {
            myxterm_serial::FlowControl::None => Flow::None,
            myxterm_serial::FlowControl::RtsCts => Flow::RtsCts,
            myxterm_serial::FlowControl::XonXoff => Flow::XonXoff,
        },
        break_ms: None,
        lines_off: s.lines_off,
    }
}

/// BREAK length for a session (default 250 ms, capped by the serial crate).
pub fn break_duration(o: &SerialOptions) -> Duration {
    o.break_ms
        .map(|ms| Duration::from_millis(u64::from(ms)))
        .unwrap_or(myxterm_serial::DEFAULT_BREAK)
        .min(myxterm_serial::MAX_BREAK)
}

/// The line settings beside a port's name. The port of a virtual machine has none (SER-101).
pub fn line_words(o: &SerialOptions) -> String {
    if myxterm_serial::is_virtual(&o.port) {
        tr!("virtual port").to_owned()
    } else {
        o.summary()
    }
}

struct SerialCtl(myxterm_serial::Control);

impl StreamControl for SerialCtl {
    fn send_break(&self, duration: Duration) -> std::io::Result<()> {
        self.0.send_break(duration)
    }
    fn lines(&self) -> std::io::Result<myxterm_terminal::PortLines> {
        let l = self.0.lines()?;
        Ok(myxterm_terminal::PortLines {
            dtr: l.dtr,
            rts: l.rts,
            cts: l.cts,
            dsr: l.dsr,
            dcd: l.dcd,
            ri: l.ri,
        })
    }
    fn set_line(&self, line: myxterm_terminal::OwnLine, on: bool) -> std::io::Result<()> {
        match line {
            myxterm_terminal::OwnLine::Dtr => self.0.set_dtr(on),
            myxterm_terminal::OwnLine::Rts => self.0.set_rts(on),
        }
    }
    fn close(&self) {
        self.0.close()
    }
}

pub fn serial_spec(o: &SerialOptions) -> StreamSpec {
    let path = o.port.clone();
    let settings = line_settings(o);
    let machine = myxterm_serial::is_virtual(&path);
    StreamSpec {
        connecting: Some(if machine {
            tr!("Opening {path}…", path = path)
        } else {
            format!("Opening {path} at {}…", settings.summary())
        }),
        connect: Box::new(move || {
            let conn = myxterm_serial::open(&path, &settings)?;
            Ok(Stream {
                banner: Some(if machine {
                    tr!(
                        "Opened {path}. Press Enter if the virtual machine shows no prompt.",
                        path = conn.path
                    )
                } else {
                    format!(
                        "Opened {} at {}. Press Enter if the device shows no prompt.",
                        conn.path,
                        settings.summary()
                    )
                }),
                reader: Box::new(conn.reader),
                writer: Box::new(conn.writer),
                control: Arc::new(SerialCtl(conn.control)),
            })
        }),
    }
}

struct TelnetCtl(myxterm_telnet::Control);

impl StreamControl for TelnetCtl {
    fn resize(&self, size: Size) {
        // A failed NAWS write means the socket is gone; the reader reports the disconnect.
        let _ = self.0.resize(size.cols, size.rows);
    }
    fn set_read_timeout(&self, timeout: Option<Duration>) {
        let _ = self.0.set_read_timeout(timeout);
    }
    fn close(&self) {
        self.0.close()
    }
}

/// `term` is the TTYPE answer (TERM-126): a saved session's terminal type, already checked, or the default.
/// `via`: the SSH session that carries it (TUN-101), never left out silently.
pub fn telnet_spec(
    host: &str,
    port: u16,
    term: &str,
    size: (u16, u16),
    via: Option<Box<crate::telnet_via::Through>>,
) -> StreamSpec {
    let mut cfg = myxterm_telnet::Config::new(host.trim(), port);
    (cfg.cols, cfg.rows) = size;
    if myxterm_sessions::valid_term(term) {
        cfg.term_type = term.to_string();
    }
    let connecting = Some(match &via {
        Some(v) => tr!(
            "Connecting to {host}:{port} (Telnet) through {via}…",
            host = cfg.host,
            port = port,
            via = v.name
        ),
        None => format!("Connecting to {}:{port} (telnet)…", cfg.host),
    });
    // UI tests open saved Telnet sessions on the documentation range 192.0.2.0/24 (RFC 5737). A real dial there ends
    // whenever the CI network decides (no route at once, or a SYN timeout tens of seconds later), and that thread
    // waking the GPUI test scheduler made `reopen_dropped_ui_tests` and `middle_click_ui_tests` fail as "not
    // deterministic". In test builds such a stream never opens, like the parked streams of the other UI tests, and
    // shows no "Connecting…" line: the reader thread draws that line and wakes the view, which the test scheduler
    // also counts as outside activity (BUG-197).
    #[cfg(test)]
    if cfg.host.starts_with("192.0.2.") {
        return StreamSpec {
            connecting: None,
            connect: Box::new(|| {
                loop {
                    std::thread::park();
                }
            }),
        };
    }
    StreamSpec {
        connecting,
        connect: Box::new(move || {
            let (conn, banner) = match &via {
                Some(v) => (
                    crate::telnet_via::connect(v, &cfg)?,
                    tr!(
                        safety,
                        "Through {via}: SSH protects the way to it; from there to {host} Telnet is unencrypted, passwords included.",
                        via = v.name,
                        host = cfg.host
                    ),
                ),
                None => {
                    let c = myxterm_telnet::connect(&cfg)?;
                    let to = c.peer.map_or_else(|| cfg.host.clone(), |p| p.to_string());
                    (
                        c,
                        format!(
                            "Connected to {to}. Telnet is unencrypted: everything you type, passwords included, is sent in clear text."
                        ),
                    )
                }
            };
            Ok(Stream {
                banner: Some(banner),
                reader: Box::new(conn.reader),
                writer: Box::new(conn.writer),
                control: Arc::new(TelnetCtl(conn.control)),
            })
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_options_map_to_line_settings_and_back() {
        let o = SerialOptions {
            port: "COM3".into(),
            baud: 115_200,
            data_bits: 7,
            parity: Parity::Even,
            stop_bits: 2,
            flow: Flow::RtsCts,
            break_ms: None,
            lines_off: false,
        };
        let s = line_settings(&o);
        assert_eq!(s.summary(), "115200 7E2 RTS/CTS");
        assert_eq!(
            s.summary(),
            o.summary(),
            "both crates describe it the same way"
        );
        assert_eq!(from_line_settings("COM3".into(), &s), o);
        let x = SerialOptions {
            flow: Flow::XonXoff,
            parity: Parity::Odd,
            ..SerialOptions::default()
        };
        assert_eq!(line_settings(&x).summary(), "9600 8O1 XON/XOFF");
        assert_eq!(
            line_settings(&SerialOptions::default()),
            myxterm_serial::LineSettings::default()
        );
    }

    #[test]
    fn a_virtual_port_has_no_speed() {
        let mut o = SerialOptions {
            port: "/dev/ttyUSB0".into(),
            ..SerialOptions::default()
        };
        if cfg!(windows) {
            o.port = "COM3".into();
        }
        assert_eq!(line_words(&o), "9600 8N1");
        o.port = if cfg!(windows) {
            r"\\.\pipe\vm1"
        } else {
            "/run/vm1.sock"
        }
        .into();
        assert_eq!(line_words(&o), "virtual port");
        let said = serial_spec(&o).connecting.expect("a line while it opens");
        assert_eq!(said, format!("Opening {}\u{2026}", o.port));
    }

    #[test]
    fn break_length_defaults_and_is_capped() {
        let mut o = SerialOptions::default();
        assert_eq!(break_duration(&o), Duration::from_millis(250));
        o.break_ms = Some(600_000);
        assert_eq!(break_duration(&o), myxterm_serial::MAX_BREAK);
    }
}
