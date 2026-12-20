//! The bridge's connector on Windows: the app's named pipe (design 5.2, threat T2). The pipe must be owned by this
//! user and is opened for identification-level impersonation only ([`myxterm_agent_pipe::connect`]); a pipe of
//! anyone else is "MyXterm is not running", and nothing is sent to it. The app checks this bridge's user in turn.
//!
//! Writes keep the [`Connector`] contract: an error means the frame's last byte did not go into the pipe
//! ([`myxterm_agent_pipe::contract`]); a write the OS fails after counting every byte is reported written and ends the
//! connection, so its call is answered `ran: unknown`, never `ran: no`.

use crate::bridge::{Conn, Connector, IPC_WRITE_TIMEOUT};
use crate::wire::ErrorCode;
use std::time::Duration;

/// Deadline for the handshake (review R2-M8).
pub const HANDSHAKE_DEADLINE: Duration = Duration::from_secs(5);

/// Connects to the pipe `name`, which must belong to `user`.
pub struct PipeConnector {
    pub name: String,
    /// This user's SID.
    pub user: String,
}

impl PipeConnector {
    /// `None` when Windows does not tell this process its user.
    pub fn new(name: String) -> Option<PipeConnector> {
        Some(PipeConnector {
            name,
            user: myxterm_agent_pipe::current_user_sid().ok()?,
        })
    }
}

impl Connector for PipeConnector {
    fn open(&self) -> Result<Conn, ErrorCode> {
        let s = myxterm_agent_pipe::connect(&self.name, &self.user, IPC_WRITE_TIMEOUT)
            .map_err(|_| ErrorCode::AppNotRunning)?;
        s.control.set_read_timeout(Some(HANDSHAKE_DEADLINE));
        let (down, ready) = (s.control.clone(), s.control);
        Ok(Conn {
            reader: Box::new(s.reader),
            writer: Box::new(s.writer),
            shutdown: Box::new(move || down.shutdown()),
            ready: Some(Box::new(move || ready.set_read_timeout(None))),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridge::{Bridge, handshake};
    use crate::wire::{self, ToApp, ToBridge};
    use myxterm_agent_pipe::{Listener, Stream};
    use serde_json::Value;
    use std::io::{self, Read, Write};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, Mutex, mpsc};

    fn name() -> String {
        static N: AtomicU64 = AtomicU64::new(0);
        format!(
            r"\\.\pipe\myxterm-mcp-test-{}-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::SeqCst),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        )
    }

    /// The app's side of a handshake without a token.
    fn app_handshake(s: &mut Stream) {
        let b = wire::read_frame(&mut s.reader, wire::PRE_AUTH_MAX)
            .unwrap()
            .unwrap();
        assert!(matches!(
            wire::parse::<ToApp>(&b).unwrap(),
            ToApp::Hello { .. }
        ));
        assert_eq!(
            s.control.client_user_sid().unwrap(),
            myxterm_agent_pipe::current_user_sid().unwrap()
        );
        wire::write_frame(
            &mut s.writer,
            &ToBridge::Challenge {
                nonce_s: hex::encode([5u8; 32]),
                proof: None,
            },
        )
        .unwrap();
        let b = wire::read_frame(&mut s.reader, wire::PRE_AUTH_MAX)
            .unwrap()
            .unwrap();
        assert_eq!(
            wire::parse::<ToApp>(&b).unwrap(),
            ToApp::Proof { proof: None }
        );
        wire::write_frame(&mut s.writer, &ToBridge::Welcome).unwrap();
    }

    #[test]
    fn connects_only_to_this_users_pipe() {
        let n = name();
        let mut l = Listener::bind(&n, 8, Duration::from_secs(5)).unwrap();
        let app = std::thread::spawn(move || {
            let mut s = l.accept().unwrap().unwrap();
            app_handshake(&mut s);
            l
        });
        let c = PipeConnector::new(n.clone()).unwrap();
        let conn = handshake(c.open().unwrap(), "opencode-7f3a", None).unwrap();
        (conn.ready.unwrap())();
        let mut l = app.join().unwrap();
        // A pipe that is not this user's (simulated: expecting another user's SID) is refused before anything is sent.
        let stop = l.stopper();
        let t = std::thread::spawn(move || while let Ok(Some(_)) = l.accept() {});
        let other = PipeConnector {
            name: n.clone(),
            user: "S-1-5-18".into(),
        };
        assert!(matches!(other.open(), Err(ErrorCode::AppNotRunning)));
        stop.stop();
        t.join().unwrap();
        // No pipe at all.
        assert!(matches!(
            PipeConnector::new(name()).unwrap().open(),
            Err(ErrorCode::AppNotRunning)
        ));
    }

    #[test]
    fn a_silent_endpoint_hits_the_handshake_deadline() {
        let n = name();
        let mut l = Listener::bind(&n, 8, Duration::from_secs(5)).unwrap();
        let hold = std::thread::spawn(move || {
            let s = l.accept().unwrap().unwrap();
            std::thread::sleep(HANDSHAKE_DEADLINE + Duration::from_secs(1));
            drop(s);
        });
        let started = std::time::Instant::now();
        let r = handshake(
            PipeConnector::new(n).unwrap().open().unwrap(),
            "opencode-7f3a",
            None,
        );
        assert!(r.is_err());
        // The property is "does not hang"; a loaded runner may stall well past the deadline itself.
        assert!(started.elapsed() < HANDSHAKE_DEADLINE * 2);
        hold.join().unwrap();
    }

    #[derive(Clone, Default)]
    struct Out(Arc<Mutex<Vec<u8>>>);
    impl Write for Out {
        fn write(&mut self, b: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    impl Out {
        fn lines(&self) -> Vec<Value> {
            String::from_utf8(self.0.lock().unwrap().clone())
                .unwrap()
                .lines()
                .map(|l| serde_json::from_str(l).unwrap())
                .collect()
        }
    }
    struct Lines(mpsc::Receiver<Vec<u8>>, Vec<u8>);
    impl Read for Lines {
        fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
            if self.1.is_empty() {
                match self.0.recv() {
                    Ok(b) => self.1 = b,
                    Err(_) => return Ok(0),
                }
            }
            let n = out.len().min(self.1.len());
            out[..n].copy_from_slice(&self.1[..n]);
            self.1.drain(..n);
            Ok(n)
        }
    }

    fn meta(l: &Value) -> Option<Value> {
        l.get("result")
            .and_then(|r| r["content"][0]["text"].as_str())
            .and_then(|t| serde_json::from_str::<Value>(t).ok())
    }

    /// The write-error contract over a real pipe: the app stops reading, the pipe's buffer (64 KiB) fills, and the
    /// bridge's write deadline ends a write part-way. That call is answered `ran: no`, and the app never reads it
    /// whole: the bridge shuts the connection before writing again. Calls whose frames did go in whole are answered
    /// `ran: unknown`, never `ran: no`.
    #[test]
    fn a_write_that_times_out_is_ran_no_and_never_reaches_the_app() {
        const CALLS: usize = 20;
        const PAD: usize = 3_990;
        let n = name();
        let mut l = Listener::bind(&n, 8, Duration::from_secs(5)).unwrap();
        let (go_tx, go_rx) = mpsc::channel::<()>();
        let app = std::thread::spawn(move || {
            let mut s = l.accept().unwrap().unwrap();
            app_handshake(&mut s);
            // Read nothing until the bridge has answered every call.
            go_rx.recv().unwrap();
            s.control.set_read_timeout(Some(Duration::from_secs(5)));
            let mut seen = Vec::new();
            while let Ok(Some(b)) = wire::read_frame(&mut s.reader, wire::FRAME_MAX) {
                if let Ok(ToApp::Call {
                    request: crate::tools::ToolCall::RunCommand { command, .. },
                    ..
                }) = wire::parse::<ToApp>(&b)
                {
                    seen.push(command);
                }
            }
            drop(l);
            seen
        });
        // About 4 KB per call (COMMAND_MAX): some fifteen fit in the buffer, the next waits and is cut by the
        // deadline; the rest find an app that does not answer their handshake, or no free instance.
        let init = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"t","version":"1"}}}"#;
        let mut input = format!("{init}\n");
        for i in 0..CALLS {
            let command = format!("{i:03}{}", "x".repeat(PAD));
            input.push_str(&format!(
                r#"{{"jsonrpc":"2.0","id":{},"method":"tools/call","params":{{"name":"run_command","arguments":{{"profile_id":"p1","command":"{command}","wait_s":0}}}}}}"#,
                100 + i
            ));
            input.push('\n');
        }
        let (line_tx, line_rx) = mpsc::channel::<Vec<u8>>();
        line_tx.send(input.into_bytes()).unwrap();
        let out = Out::default();
        let w = out.clone();
        let c = PipeConnector::new(n).unwrap();
        let t = std::thread::spawn(move || {
            Bridge::new("opencode-7f3a".into(), c, None)
                .run(io::BufReader::new(Lines(line_rx, Vec::new())), Box::new(w))
        });
        let answered = || out.lines().iter().filter(|l| meta(l).is_some()).count();
        for _ in 0..1200 {
            if answered() >= CALLS {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        go_tx.send(()).unwrap();
        drop(line_tx);
        t.join().unwrap().unwrap();
        let seen = app.join().unwrap();
        assert_eq!(answered(), CALLS, "{:?}", out.lines());
        let mut ran = std::collections::HashMap::new();
        for l in out.lines() {
            if let (Some(m), Some(id)) = (meta(&l), l["id"].as_u64()) {
                ran.insert(
                    (id - 100) as usize,
                    m["ran"].as_str().unwrap_or("").to_string(),
                );
            }
        }
        // The app read a run of whole frames from the start, in order...
        for (k, c) in seen.iter().enumerate() {
            assert_eq!(
                c.strip_suffix(&"x".repeat(PAD)),
                Some(format!("{k:03}").as_str())
            );
        }
        assert!(!seen.is_empty(), "no call went in whole");
        assert!(seen.len() < CALLS, "no write was cut");
        // ...each answered `ran: unknown` (sent, never answered)...
        for k in 0..seen.len() {
            assert_eq!(ran[&k], "unknown", "call {k} went in whole");
        }
        // ...and the very next call is the one whose write was cut: `ran: no`, never read. Later calls never got a
        // working connection and are `ran: no` too.
        for k in seen.len()..CALLS {
            assert_eq!(ran[&k], "no", "call {k} never reached the app");
        }
    }
}
