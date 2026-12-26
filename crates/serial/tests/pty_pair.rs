//! Integration test on a pseudo-terminal pair: the closest thing to a virtual serial port pair available without
//! installing socat or a driver. The pty slave stands in for the device; the master is "the other end".
//!
//! A pty has no UART: baud/parity can't be verified on it, and macOS refuses to set a baud rate on one at all, so
//! there the slave is attached as-is ([`attach`]) and only the I/O, close, unplug and BREAK paths are exercised.
//! Opening by path with line settings ([`open`]) is tested on Linux, where a pty accepts termios settings.

#![cfg(unix)]

use myxterm_serial::{Connection, attach};
use serialport::{SerialPort, TTYPort};
use std::io::{Read, Write};
use std::sync::mpsc;
use std::time::{Duration, Instant};

fn pair() -> (TTYPort, Connection) {
    let (master, slave) = TTYPort::pair().expect("pty pair");
    let name = slave.name().expect("slave name");
    let conn = attach(slave, name).expect("attach the pty slave");
    (master, conn)
}

/// Reads on a helper thread so a hang fails the test instead of stalling it.
fn read_some(mut r: impl Read + Send + 'static) -> mpsc::Receiver<std::io::Result<Vec<u8>>> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = [0u8; 256];
        let _ = tx.send(r.read(&mut buf).map(|n| buf[..n].to_vec()));
    });
    rx
}

#[test]
fn bytes_flow_both_ways_and_break_returns() {
    let (mut master, conn) = pair();
    master.set_timeout(Duration::from_secs(5)).expect("timeout");

    master.write_all(b"Router>").expect("device output");
    let got = read_some(conn.reader)
        .recv_timeout(Duration::from_secs(5))
        .expect("reader answered")
        .expect("read ok");
    assert_eq!(got, b"Router>");

    let mut writer = conn.writer;
    writer.write_all(b"show ver\r").expect("write");
    let mut buf = [0u8; 64];
    let mut seen = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !seen.ends_with(b"show ver\r") && Instant::now() < deadline {
        let n = master.read(&mut buf).expect("master read");
        seen.extend_from_slice(&buf[..n]);
    }
    assert!(seen.ends_with(b"show ver\r"), "{seen:?}");

    // BREAK on a pty may be unsupported by the OS, but it must return (not hang), bounded by its duration.
    let t = Instant::now();
    let _ = conn.control.send_break(Duration::from_millis(50));
    assert!(t.elapsed() < Duration::from_secs(2));
}

#[test]
fn close_ends_a_blocked_read_promptly() {
    let (_master, conn) = pair();
    let rx = read_some(conn.reader);
    std::thread::sleep(Duration::from_millis(100));
    let t = Instant::now();
    conn.control.close();
    let r = rx
        .recv_timeout(Duration::from_secs(2))
        .expect("the reader woke up");
    assert_eq!(r.expect("clean end").len(), 0, "end of stream after close");
    assert!(t.elapsed() < Duration::from_secs(1));
}

#[test]
fn the_other_end_going_away_is_a_disconnect_not_a_hang() {
    let (master, conn) = pair();
    let rx = read_some(conn.reader);
    std::thread::sleep(Duration::from_millis(100));
    drop(master);
    match rx
        .recv_timeout(Duration::from_secs(5))
        .expect("reader returned")
    {
        Err(e) => assert!(e.to_string().contains("device disconnected"), "{e}"),
        Ok(b) => panic!("expected a disconnect error, got {b:?}"),
    }
}

#[cfg(target_os = "linux")]
mod by_path {
    use myxterm_serial::{LineSettings, OpenError, PRESETS, open};
    use serialport::{SerialPort, TTYPort};

    fn slave_path() -> (TTYPort, TTYPort, String) {
        let (master, slave) = TTYPort::pair().expect("pty pair");
        let name = slave.name().expect("name");
        (master, slave, name)
    }

    #[test]
    fn presets_open_by_path() {
        let (_m, slave, name) = slave_path();
        drop(slave);
        for s in PRESETS.iter().map(|p| p.settings) {
            let c = open(&name, &s).unwrap_or_else(|e| panic!("{}: {e}", s.summary()));
            c.control.close();
            drop(c);
        }
        let _ = LineSettings::default();
    }

    #[test]
    fn a_port_held_by_another_session_is_busy() {
        let (_m, slave, name) = slave_path();
        drop(slave);
        let first = open(&name, &LineSettings::default()).expect("open");
        let root = std::env::var("USER").is_ok_and(|u| u == "root");
        match open(&name, &LineSettings::default()) {
            Err(OpenError::Busy(p)) => assert_eq!(p, name),
            // Root can bypass TIOCEXCL.
            Ok(_) if root => {}
            other => panic!("expected Busy, got {:?}", other.err()),
        }
        drop(first);
    }
}

/// SER-102: a pseudo-terminal has no control lines: reading and switching them fails, and what was set stays as it was.
#[test]
fn a_port_without_control_lines_says_so() {
    let (_master, conn) = pair();
    assert!(conn.control.lines().is_err());
    assert!(conn.control.set_dtr(false).is_err());
    assert!(conn.control.set_rts(false).is_err());
}
