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

/// SER-101: the serial port of a virtual machine, as a Unix socket.
mod virtual_port {
    use super::read_some;
    use myxterm_serial::{LineSettings, OpenError, is_virtual, open};
    use std::io::{Read, Write};
    use std::os::unix::net::UnixListener;
    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    struct Dir(PathBuf);
    impl Dir {
        fn new(name: &str) -> Dir {
            let d = std::env::temp_dir().join(format!("mxser{}{name}", std::process::id()));
            std::fs::create_dir_all(&d).expect("folder");
            Dir(d)
        }
        fn path(&self, name: &str) -> String {
            self.0.join(name).to_string_lossy().into_owned()
        }
    }
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_socket_is_a_port_without_a_line() {
        let dir = Dir::new("a");
        let path = dir.path("vm1.sock");
        let vm = UnixListener::bind(&path).expect("bind");
        let conn = open(&path, &LineSettings::default()).expect("open");
        assert_eq!(conn.path, path);
        let (mut vm, _) = vm.accept().expect("accept");
        vm.write_all(b"login: ").expect("the machine writes");
        let mut reader = conn.reader;
        let mut buf = [0u8; 64];
        let n = reader.read(&mut buf).expect("read");
        assert_eq!(&buf[..n], b"login: ");
        let mut writer = conn.writer;
        writer.write_all(b"root\r").expect("write");
        let mut got = [0u8; 5];
        vm.read_exact(&mut got).expect("the machine reads");
        assert_eq!(&got, b"root\r");

        // At once, not after the length of the BREAK.
        let t = Instant::now();
        for e in [
            conn.control.send_break(Duration::from_secs(5)),
            conn.control.set_dtr(true),
            conn.control.set_rts(true),
            conn.control.lines().map(|_| ()),
        ] {
            assert_eq!(
                e.expect_err("no line").kind(),
                std::io::ErrorKind::Unsupported
            );
        }
        assert!(t.elapsed() < Duration::from_secs(1));

        // More than the socket holds: the writer waits until the machine takes it.
        let big = vec![b'x'; 4 << 20];
        let all = std::thread::spawn(move || {
            writer.write_all(&big).expect("write all");
            writer
        });
        let mut left = 4usize << 20;
        let mut some = vec![0u8; 1 << 16];
        while left > 0 {
            left -= vm.read(&mut some).expect("read some");
        }
        let _writer = all.join().expect("writer");

        // Turned off.
        let rx = read_some(reader);
        std::thread::sleep(Duration::from_millis(50));
        drop(vm);
        let e = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("woke up")
            .expect_err("gone");
        assert!(e.to_string().contains("disconnected"), "{e}");
    }

    /// A real QEMU: `MYXTERM_QEMU_SERIAL` is the socket of `-serial unix:…,server=on,wait=off`, and the machine sends
    /// back what it gets.
    #[test]
    #[ignore = "needs a running QEMU"]
    fn a_machine_in_qemu_answers() {
        let path = std::env::var("MYXTERM_QEMU_SERIAL").expect("MYXTERM_QEMU_SERIAL");
        let conn = open(&path, &LineSettings::default()).expect("open");
        let (mut reader, mut writer) = (conn.reader, conn.writer);
        let text: Vec<u8> = (0..4000u32).map(|n| b'a' + (n % 26) as u8).collect();
        let sent = text.clone();
        let typing = std::thread::spawn(move || writer.write_all(&sent).map(|()| writer));
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut got = Vec::new();
            let mut buf = [0u8; 256];
            while got.len() < 4000 {
                match reader.read(&mut buf) {
                    Ok(n) => got.extend_from_slice(&buf[..n]),
                    Err(e) => panic!("{e}"),
                }
            }
            tx.send(got)
        });
        let got = rx.recv_timeout(Duration::from_secs(30)).expect("the echo");
        let _writer = typing.join().expect("typed").expect("write");
        // What the firmware itself wrote may stand before it.
        assert!(got.windows(100).any(|w| w == &text[..100]));
    }

    #[test]
    fn closing_wakes_the_reader() {
        let dir = Dir::new("b");
        let path = dir.path("vm.sock");
        let _vm = UnixListener::bind(&path).expect("bind");
        let conn = open(&path, &LineSettings::default()).expect("open");
        let rx = read_some(conn.reader);
        std::thread::sleep(Duration::from_millis(50));
        conn.control.close();
        let r = rx.recv_timeout(Duration::from_secs(2)).expect("woke up");
        assert_eq!(r.expect("clean end").len(), 0);
    }

    #[test]
    fn what_is_not_there_is_said_so() {
        let dir = Dir::new("c");
        let why = |p: &str| open(p, &LineSettings::default()).err().expect("refused");
        let path = dir.path("none.sock");
        assert_eq!(why(&path), OpenError::NobodyThere(path.clone()));
        // The file is still there after the machine crashed.
        let old = dir.path("old.sock");
        drop(UnixListener::bind(&old).expect("bind"));
        assert_eq!(why(&old), OpenError::NobodyThere(old.clone()));
        let file = dir.path("file");
        std::fs::write(&file, "x").expect("file");
        assert!(why(&file).to_string().contains("neither"));
        assert!(
            why("/dev/myxterm-none")
                .to_string()
                .contains("isn't present")
        );
    }

    #[test]
    fn a_name_tells_a_wire_from_a_machine() {
        for p in ["/run/vm/a.sock", " /tmp/x", "/dev/pts/3"] {
            assert!(is_virtual(p), "{p}");
        }
        for p in ["/dev/ttyUSB0", "/dev/cu.usbserial-1", "COM3", ""] {
            assert!(!is_virtual(p), "{p}");
        }
        assert_eq!(is_virtual("/dev/ttys003"), cfg!(target_os = "macos"));
    }

    /// QEMU's `-serial pty`, and socat's link to one.
    #[test]
    fn a_pseudo_terminal_opens_by_its_path() {
        use serialport::{SerialPort, TTYPort};
        let (mut master, slave) = TTYPort::pair().expect("pty pair");
        let name = slave.name().expect("name");
        drop(slave);
        let dir = Dir::new("d");
        let link = dir.path("com1");
        std::os::unix::fs::symlink(&name, &link).expect("link");
        for path in [name, link] {
            let conn =
                open(&path, &LineSettings::default()).unwrap_or_else(|e| panic!("{path}: {e}"));
            let mut writer = conn.writer;
            writer.write_all(b"ls\r").expect("write");
            master.set_timeout(Duration::from_secs(5)).expect("timeout");
            let mut got = [0u8; 3];
            master.read_exact(&mut got).expect("read");
            assert_eq!(&got, b"ls\r", "raw: no line feed for a return");
            master.write_all(b"\x03ok").expect("answer");
            let mut reader = conn.reader;
            let mut buf = [0u8; 16];
            let mut seen = Vec::new();
            while seen.len() < 3 {
                let n = reader.read(&mut buf).expect("read");
                seen.extend_from_slice(&buf[..n]);
            }
            assert_eq!(seen, b"\x03ok");
        }
    }
}
