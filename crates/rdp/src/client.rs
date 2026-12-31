//! One RDP session = one `myxterm-rdp-engine` child process (RDP_EMBED_R1 B1, Q2).
//!
//! The supervision itself (spawn, allow-listed environment, job object, writer and reader threads, disconnect
//! wins, reaping, bounded queues) is protocol-neutral and lives in `myxterm_remote_display::supervisor`; this
//! module is RDP's message set for it ([`Rdp`]) and where RDP finds its helper.

use crate::proto::{self, Command, ConnectRequest, Event, VERSION};
use myxterm_remote_display::supervisor::{self, Control, Protocol};
use std::path::{Path, PathBuf};

pub use myxterm_remote_display::supervisor::{Flush, Frame, Outbox, TrySend};

/// The helper's file name next to the app's executable.
pub const ENGINE_NAME: &str = if cfg!(windows) {
    "myxterm-rdp-engine.exe"
} else {
    "myxterm-rdp-engine"
};

/// Where the helper is: next to the running executable. Debug builds also honour `MYXTERM_RDP_ENGINE` (development);
/// release builds never do, so no environment variable can choose the program that receives a password.
pub fn engine_path() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    resolve_engine(
        std::env::var_os("MYXTERM_RDP_ENGINE"),
        &exe,
        cfg!(debug_assertions),
    )
}

fn resolve_engine(
    over: Option<std::ffi::OsString>,
    exe: &Path,
    allow_override: bool,
) -> Option<PathBuf> {
    supervisor::resolve_engine(ENGINE_NAME, over, exe, allow_override)
}

/// RDP's message set on the helper pipe.
pub struct Rdp;

impl Protocol for Rdp {
    type Request = ConnectRequest;
    type Command = Command;
    type Event = Event;
    const NAME: &'static str = "RDP";
    const PREFIX: &'static str = "rdp";
    const VERSION: u16 = VERSION;
    const RECT_TAG: u8 = proto::tag::RECT;

    fn hello() -> Frame {
        Command::Hello { version: VERSION }.encode()
    }
    fn connect(request: ConnectRequest) -> Frame {
        Command::Connect(Box::new(request)).encode()
    }
    fn disconnect() -> Frame {
        Command::Disconnect.encode()
    }
    fn encode(command: &Command) -> Frame {
        command.encode()
    }
    fn decode(tag: u8, payload: &[u8]) -> Result<Event, proto::DecodeError> {
        Event::decode(tag, payload)
    }
    fn sanitize(event: Event) -> Event {
        sanitize(event)
    }
    /// Linux: PipeWire and PulseAudio are reached through sockets in the user's runtime directory. Named only to a
    /// helper that plays sound (PROTO-107).
    fn extra_env(request: &ConnectRequest) -> &'static [&'static str] {
        if cfg!(target_os = "linux") && request.sound != proto::SoundMode::Off {
            &["XDG_RUNTIME_DIR"]
        } else {
            &[]
        }
    }
    const WIRE: Option<myxterm_remote_display::relay::WireSpec> = Some(proto::WIRE);
    /// Folder requests go to the folder service and a relayed session's bytes to the relay, never to the UI; there are no
    /// folder requests before a desktop.
    fn side(tag: u8) -> bool {
        crate::folders::Assembler::is_message(tag) || proto::WIRE.is_event(tag)
    }
    const SIDE_NEEDS_DESKTOP: bool = true;
    fn control(event: &Event) -> Control {
        match event {
            Event::HelloAck { version } => Control::HelloAck { version: *version },
            Event::Connected { width, height, .. } | Event::Redirected { width, height } => {
                Control::NewDesktop {
                    width: *width,
                    height: *height,
                }
            }
            Event::DesktopSize { width, height } => Control::Resize {
                width: *width,
                height: *height,
            },
            Event::FrameEnd => Control::FrameEnd,
            // Only the newest state matters, however often a server closes and reopens its sound channel.
            Event::Sound(_) => Control::Latest { slot: 0 },
            Event::Folders(_) => Control::Latest { slot: 1 },
            _ => Control::Other,
        }
    }
}

/// One RDP session's helper (see `myxterm_remote_display::supervisor::Client`).
pub type Client = supervisor::Client<Rdp>;
/// What the UI gets from [`Client::poll`].
pub type Update = supervisor::Update<Event>;

/// Helper text shown in MyXterm's own cards: control and bidi characters escaped, length capped.
fn clean(s: &str) -> String {
    const CAP: usize = 300;
    let mut out = myxterm_tlstrust::escape(s.as_bytes());
    if out.chars().count() > CAP {
        out = out.chars().take(CAP).collect::<String>() + "…";
    }
    out
}

fn clean_cert(c: &mut myxterm_tlstrust::CertInfo) {
    c.subject = clean(&c.subject);
    c.issuer = clean(&c.issuer);
    c.error = clean(&c.error);
    for n in &mut c.sans {
        *n = clean(n);
    }
}

/// A gateway's message: its lines stay, any other character that could make it read differently is escaped.
fn clean_consent(s: &str) -> String {
    s.lines()
        .map(|l| myxterm_tlstrust::escape(l.replace('\t', " ").as_bytes()))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Escapes and caps every string the helper sends before the UI sees it (the helper relays server text).
fn sanitize(ev: Event) -> Event {
    match ev {
        Event::Failed {
            kind,
            phase,
            message,
        } => Event::Failed {
            kind,
            phase,
            message: clean(&message),
        },
        Event::Closed { reason } => Event::Closed {
            reason: clean(&reason),
        },
        Event::CertUntrusted(mut c) => {
            clean_cert(&mut c);
            Event::CertUntrusted(c)
        }
        Event::CertChanged {
            pinned,
            mut presented,
        } => {
            clean_cert(&mut presented);
            Event::CertChanged { pinned, presented }
        }
        Event::GatewayCertUntrusted(mut c) => {
            clean_cert(&mut c);
            Event::GatewayCertUntrusted(c)
        }
        Event::GatewayCertChanged {
            pinned,
            mut presented,
        } => {
            clean_cert(&mut presented);
            Event::GatewayCertChanged { pinned, presented }
        }
        Event::GatewayConsent { nonce, text } => Event::GatewayConsent {
            nonce,
            text: clean_consent(&text),
        },
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use myxterm_remote_display::framebuffer::{Framebuffer, Rect};
    #[cfg(unix)]
    use myxterm_remote_display::supervisor::hang_up;
    use myxterm_remote_display::supervisor::{
        EVENT_QUEUE, Hangup, INPUT_QUEUE, Shared, child_env, push, push_final,
    };
    use std::collections::VecDeque;
    use std::io::Write;
    #[cfg(unix)]
    use std::process::{Child, Command as Process, Stdio};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};
    use zeroize::Zeroizing;

    // The supervisor is generic now (crates/remote-display); these give the tests below RDP's instance of it.
    fn writer(pipe: impl Write, rx: Receiver<Zeroizing<Vec<u8>>>, hangup: &Hangup) {
        supervisor::writer(pipe, rx, hangup, Rdp::disconnect)
    }
    fn reader(
        r: impl std::io::Read,
        shared: &Mutex<Shared<Event>>,
        wake: &dyn Fn(),
    ) -> std::io::Result<()> {
        supervisor::reader::<Rdp>(r, shared, wake)
    }

    /// A helper's stdin for tests: every write waits for a token (a helper that reads slowly, or not at all), then
    /// records the frame. An end of the token channel lets every later write through.
    struct SlowPipe {
        tokens: Receiver<()>,
        frames: Arc<Mutex<Vec<Vec<u8>>>>,
        closed: Arc<AtomicBool>,
    }

    impl Write for SlowPipe {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            let _ = self.tokens.recv();
            self.frames.lock().unwrap().push(buf.to_vec());
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl Drop for SlowPipe {
        fn drop(&mut self) {
            self.closed.store(true, Ordering::Release);
        }
    }

    /// A [`Client`] without a helper process: its input queue is drained by the real writer into a [`SlowPipe`].
    struct Rig {
        client: Client,
        tokens: Option<SyncSender<()>>,
        frames: Arc<Mutex<Vec<Vec<u8>>>>,
        closed: Arc<AtomicBool>,
        writer: Option<std::thread::JoinHandle<()>>,
    }

    impl Rig {
        fn new() -> Rig {
            let (tx, rx) = sync_channel::<Zeroizing<Vec<u8>>>(INPUT_QUEUE);
            let (tokens, token_rx) = sync_channel::<()>(INPUT_QUEUE * 4);
            let frames = Arc::new(Mutex::new(Vec::new()));
            let closed = Arc::new(AtomicBool::new(false));
            let hangup = Arc::new(Hangup::default());
            let pipe = SlowPipe {
                tokens: token_rx,
                frames: frames.clone(),
                closed: closed.clone(),
            };
            let writer = {
                let hangup = hangup.clone();
                std::thread::spawn(move || writer(pipe, rx, &hangup))
            };
            Rig {
                client: Client::from_parts(tx, None, hangup),
                tokens: Some(tokens),
                frames,
                closed,
                writer: Some(writer),
            }
        }

        /// Lets the helper read `n` more frames and waits until they are on the pipe.
        fn read(&self, n: usize) {
            let want = self.frames.lock().unwrap().len() + n;
            for _ in 0..n {
                self.tokens.as_ref().unwrap().send(()).unwrap();
            }
            let deadline = Instant::now() + Duration::from_secs(10);
            while self.frames.lock().unwrap().len() < want {
                assert!(Instant::now() < deadline, "the writer stopped");
                std::thread::sleep(Duration::from_millis(1));
            }
        }

        /// The helper reads everything from now on; returns what reached the pipe once the writer is done.
        fn finish(&mut self) -> Vec<Vec<u8>> {
            self.tokens = None;
            self.writer.take().unwrap().join().unwrap();
            self.frames.lock().unwrap().clone()
        }
    }

    fn typed(i: usize) -> Command {
        Command::Unicode {
            ch: char::from(b'a' + (i % 26) as u8),
            down: i.is_multiple_of(2),
        }
    }

    /// BUG-070: a paste is still being typed (the helper's queue is full, the rest waits in the pane's outbox) when
    /// the user disconnects. Nothing of it is typed afterwards: the queue is wiped unwritten, the outbox is told the
    /// helper is gone, new input is refused, and `Disconnect` is the next and last frame on the pipe.
    #[test]
    fn disconnect_wins_over_a_paste_backlog() {
        let mut rig = Rig::new();
        let paste: Vec<Frame> = (0..3000).map(|i| typed(i).encode()).collect();
        let mut outbox = Outbox::default();
        assert!(outbox.push_batch(paste.clone()));
        assert_eq!(
            outbox.flush(|f| rig.client.try_send_frame(f)),
            Flush::Blocked,
            "the helper's queue is full"
        );
        // The helper has read two frames and is slow with the third.
        rig.read(2);
        let waiting = outbox.len();
        assert!(waiting > 2000, "{waiting}");

        rig.client.disconnect();

        // The pane's next flush drops the backlog instead of queueing it behind the Disconnect.
        assert_eq!(outbox.flush(|f| rig.client.try_send_frame(f)), Flush::Gone);
        assert!(outbox.is_empty());
        assert!(!rig.client.send(&typed(0)), "no input after Disconnect");
        assert!(matches!(
            rig.client.try_send_frame(typed(1).encode()),
            TrySend::Gone
        ));

        let written = rig.finish();
        // The two frames read before, at most the one frame that was already being written, then Disconnect.
        let (last, before) = written.split_last().unwrap();
        assert_eq!(*last, *Command::Disconnect.encode(), "Disconnect is last");
        assert!((2..=3).contains(&before.len()), "{} frames", before.len());
        for (i, f) in before.iter().enumerate() {
            assert_eq!(*f, *paste[i], "frame {i} is the paste, in order");
        }
        assert!(rig.closed.load(Ordering::Acquire), "the pipe is closed");
        assert!(rig.client.hangup().said.load(Ordering::Acquire));
    }

    /// With nothing queued the writer is asleep on its queue: Disconnect wakes it, goes out alone, closes the pipe.
    #[test]
    fn disconnect_on_an_idle_session_is_one_frame_and_closes_the_pipe() {
        let mut rig = Rig::new();
        assert!(rig.client.send(&typed(0)));
        rig.read(1);
        rig.client.disconnect();
        rig.client.disconnect(); // again: nothing more
        let written = rig.finish();
        assert_eq!(written.len(), 2, "{written:?}");
        assert_eq!(written[1], *Command::Disconnect.encode());
        assert!(rig.closed.load(Ordering::Acquire));
    }

    /// Input that races with the Disconnect (queued after the flag, before the writer woke) is not written either.
    #[test]
    fn nothing_queued_around_a_disconnect_is_written() {
        let mut rig = Rig::new();
        // As `disconnect` does, but with frames slipped into the queue on both sides of the Disconnect frame.
        rig.client.hangup().closing.store(true, Ordering::Release);
        for i in 0..10 {
            let _ = rig.client.input().try_send(typed(i).encode());
        }
        let _ = rig.client.input().try_send(Command::Disconnect.encode());
        for i in 0..10 {
            let _ = rig.client.input().try_send(typed(i).encode());
        }
        let written = rig.finish();
        assert_eq!(written, vec![Command::Disconnect.encode().to_vec()]);
    }

    #[cfg(unix)]
    fn sleeper() -> Mutex<Option<Child>> {
        Mutex::new(Some(
            Process::new("sleep")
                .arg("30")
                .stdin(Stdio::null())
                .spawn()
                .unwrap(),
        ))
    }

    /// A helper that doesn't take the Disconnect (stalled, with input still ahead of it) is killed after the
    /// delivery time, not left to work through its backlog for the whole grace period.
    #[cfg(unix)]
    #[test]
    fn a_helper_that_does_not_take_the_disconnect_is_killed_at_once() {
        let child = sleeper();
        let said = AtomicBool::new(false);
        let t = Instant::now();
        let status = hang_up(
            &said,
            &child,
            Duration::from_millis(50),
            Duration::from_secs(20),
        );
        assert!(t.elapsed() < Duration::from_secs(5), "{:?}", t.elapsed());
        assert!(status.is_some_and(|s| !s.success()), "killed: {status:?}");
    }

    /// A helper that took the Disconnect gets the grace period to say goodbye to the server, and no longer.
    #[cfg(unix)]
    #[test]
    fn a_helper_that_took_the_disconnect_is_killed_only_after_the_grace_period() {
        let child = sleeper();
        let said = AtomicBool::new(true);
        let t = Instant::now();
        let status = hang_up(
            &said,
            &child,
            Duration::from_secs(20),
            Duration::from_millis(300),
        );
        assert!(t.elapsed() >= Duration::from_millis(300));
        assert!(t.elapsed() < Duration::from_secs(5), "{:?}", t.elapsed());
        assert!(status.is_some_and(|s| !s.success()), "killed: {status:?}");

        // One that exits by itself is not killed.
        let child = Mutex::new(Some(
            Process::new("true").stdin(Stdio::null()).spawn().unwrap(),
        ));
        let status = hang_up(
            &said,
            &child,
            Duration::from_secs(20),
            Duration::from_secs(20),
        );
        assert!(status.is_some_and(|s| s.success()), "{status:?}");
    }

    fn stream(events: &[Event], rects: &[(Rect, Vec<u8>)]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&Event::HelloAck { version: VERSION }.encode());
        for e in events {
            out.extend_from_slice(&e.encode());
        }
        for (r, px) in rects {
            proto::write_rect(&mut out, r.x, r.y, r.w, r.h, px, usize::from(r.w) * 4).unwrap();
        }
        out.extend_from_slice(&Event::FrameEnd.encode());
        out
    }

    fn shared() -> Mutex<Shared<Event>> {
        Mutex::new(Shared {
            fb: Framebuffer::default(),
            events: VecDeque::new(),
            ..Shared::default()
        })
    }

    #[test]
    fn reader_puts_rects_into_the_framebuffer() {
        let s = shared();
        let bytes = stream(
            &[Event::Connected {
                width: 8,
                height: 4,
                nla: true,
            }],
            &[(
                Rect {
                    x: 2,
                    y: 1,
                    w: 2,
                    h: 2,
                },
                vec![7u8; 16],
            )],
        );
        let wakes = std::sync::atomic::AtomicUsize::new(0);
        reader(&bytes[..], &s, &|| {
            wakes.fetch_add(1, Ordering::Relaxed);
        })
        .unwrap();
        let mut g = s.lock().unwrap();
        assert_eq!((g.fb.width(), g.fb.height()), (8, 4));
        let stride = g.fb.stride();
        assert_eq!(&g.fb.data()[stride + 8..stride + 16], &[7; 8]);
        assert_eq!(g.fb.data()[0], 0);
        assert!(!g.fb.take_damage().is_empty());
        assert!(matches!(
            g.events.front(),
            Some(Update::Event(Event::Connected { .. }))
        ));
        assert!(wakes.load(Ordering::Relaxed) >= 2);
    }

    /// RC1 S11.04: a server resize (`DesktopSize`) keeps the last picture until the repaint; a handover to another
    /// server (`Redirected`) starts black.
    #[test]
    fn a_desktop_resize_keeps_the_picture_and_a_handover_clears_it() {
        let s = shared();
        let lit = |r: Rect| (r, vec![9u8; usize::from(r.w) * usize::from(r.h) * 4]);
        let mut bytes = stream(
            &[Event::Connected {
                width: 8,
                height: 4,
                nla: true,
            }],
            &[lit(Rect {
                x: 0,
                y: 0,
                w: 8,
                h: 4,
            })],
        );
        // Several resizes in a row, smaller then larger, with no repaint in between.
        for (w, h) in [(6u16, 2u16), (10, 6), (8, 4)] {
            bytes.extend_from_slice(
                &Event::DesktopSize {
                    width: w,
                    height: h,
                }
                .encode(),
            );
        }
        bytes.extend_from_slice(&Event::FrameEnd.encode());
        reader(&bytes[..], &s, &|| {}).unwrap();
        {
            let g = s.lock().unwrap();
            assert_eq!((g.fb.width(), g.fb.height()), (8, 4));
            let stride = g.fb.stride();
            // Rows 0-1, columns 0-5 survived every step; what was black at some step stays black.
            for y in 0..2 {
                assert!(
                    g.fb.data()[y * stride..y * stride + 24]
                        .iter()
                        .all(|b| *b == 9)
                );
                assert!(
                    g.fb.data()[y * stride + 24..(y + 1) * stride]
                        .iter()
                        .all(|b| *b == 0)
                );
            }
            assert!(g.fb.data()[2 * stride..].iter().all(|b| *b == 0));
        }
        let mut more = Event::HelloAck { version: VERSION }.encode().to_vec();
        more.extend_from_slice(
            &Event::Redirected {
                width: 8,
                height: 4,
            }
            .encode(),
        );
        more.extend_from_slice(&Event::FrameEnd.encode());
        reader(&more[..], &s, &|| {}).unwrap();
        assert!(s.lock().unwrap().fb.data().iter().all(|b| *b == 0));
    }

    #[test]
    fn hostile_helper_output_is_contained() {
        // Rect outside the desktop: dropped, the framebuffer untouched.
        let s = shared();
        let bytes = stream(
            &[Event::Connected {
                width: 4,
                height: 4,
                nla: true,
            }],
            &[(
                Rect {
                    x: 3,
                    y: 3,
                    w: 2,
                    h: 2,
                },
                vec![9u8; 16],
            )],
        );
        reader(&bytes[..], &s, &|| {}).unwrap();
        assert!(s.lock().unwrap().fb.data().iter().all(|b| *b == 0));

        // Oversized desktop: the session ends with an error instead of allocating.
        let s = shared();
        let bytes = stream(
            &[Event::Connected {
                width: 8192,
                height: 8192,
                nla: true,
            }],
            &[],
        );
        assert!(reader(&bytes[..], &s, &|| {}).is_err());

        // Rect whose declared size doesn't match its payload.
        let s = shared();
        let mut bytes = Event::HelloAck { version: VERSION }.encode().to_vec();
        bytes.extend_from_slice(&13u32.to_le_bytes());
        bytes.push(proto::tag::RECT);
        bytes.extend_from_slice(&[0, 0, 0, 0, 100, 0, 100, 0, 1, 2, 3, 4]);
        assert!(reader(&bytes[..], &s, &|| {}).is_err());

        // Anything before the hello, or a different protocol version.
        let s = shared();
        let bytes = Event::FrameEnd.encode();
        assert!(reader(&bytes[..], &s, &|| {}).is_err());
        let bytes = Event::HelloAck { version: 99 }.encode();
        assert!(reader(&bytes[..], &s, &|| {}).is_err());
    }

    #[test]
    fn a_full_event_queue_ends_the_session_instead_of_losing_state() {
        let s = shared();
        for i in 0..EVENT_QUEUE {
            assert!(push(
                &s,
                Update::Event(Event::Closed {
                    reason: i.to_string(),
                }),
            ));
        }
        assert!(
            !push(&s, Update::Event(Event::FrameEnd)),
            "refused, not dropped"
        );
        assert_eq!(s.lock().unwrap().events.len(), EVENT_QUEUE);
        // The reader turns a flood into an error (the session ends).
        let s = shared();
        let mut bytes = Event::HelloAck { version: VERSION }.encode().to_vec();
        for _ in 0..(EVENT_QUEUE + 1) {
            bytes.extend_from_slice(&Event::Stage(crate::Stage::Tls).encode());
        }
        assert!(reader(&bytes[..], &s, &|| {}).is_err());
        // The final "exited" update still fits.
        push_final(&s, Update::Exited(None));
        assert_eq!(s.lock().unwrap().events.back(), Some(&Update::Exited(None)));
    }

    #[test]
    fn release_builds_ignore_the_engine_override() {
        let dir = std::env::temp_dir().join(format!("myxterm-engine-path-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("myxterm");
        let rogue = dir.join("rogue");
        std::fs::write(&rogue, b"x").unwrap();
        // Override not allowed (release): only the sibling counts, and there is none.
        assert_eq!(
            resolve_engine(Some(rogue.clone().into_os_string()), &exe, false),
            None
        );
        std::fs::write(dir.join(ENGINE_NAME), b"x").unwrap();
        assert_eq!(
            resolve_engine(Some(rogue.clone().into_os_string()), &exe, false),
            Some(dir.join(ENGINE_NAME))
        );
        // Debug builds may point elsewhere (development).
        assert_eq!(
            resolve_engine(Some(rogue.clone().into_os_string()), &exe, true),
            Some(rogue)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_helper_gets_only_allow_listed_environment() {
        let vars = [
            ("HOME", "/home/u"),
            ("SSH_AUTH_SOCK", "/tmp/agent"),
            ("MYXTERM_RDP_TEST_PASSWORD", "x"),
            ("AWS_SECRET_ACCESS_KEY", "y"),
            ("SYSTEMROOT", "C:\\Windows"),
            ("TZ", "UTC"),
        ]
        .map(|(k, v)| (k.into(), v.into()));
        let kept: Vec<String> = child_env(vars.clone().into_iter(), false, &[])
            .into_iter()
            .map(|(k, _)| k.to_string_lossy().into_owned())
            .collect();
        assert_eq!(kept, vec!["SYSTEMROOT", "TZ"]);
        // The TLS stack's trust overrides never reach the helper.
        let tls = [
            ("SSL_CERT_FILE", "/tmp/evil-ca.pem"),
            ("SSL_CERT_DIR", "/tmp/evil"),
        ]
        .map(|(k, v)| (k.into(), v.into()));
        assert!(child_env(tls.into_iter(), false, &[]).is_empty());
    }

    /// PROTO-107: folder requests reach the folder service and never the UI's queue; without a service, or before there
    /// is a desktop, one ends the session. The service's answers wait behind every key.
    #[test]
    fn folder_requests_go_beside_the_ui_and_answers_wait_for_keys() {
        use crate::folders::{Op, Reply, Request, encode};
        use myxterm_remote_display::side::{Nudge, Side};
        #[derive(Default)]
        struct Service {
            nudge: Nudge,
            got: Mutex<Vec<u8>>,
            out: Mutex<VecDeque<Frame>>,
            /// Dropped with the last answer: then the writer ends.
            tx: Mutex<Option<SyncSender<Frame>>>,
        }
        impl Side for Service {
            fn event(&self, tag: u8, _: &[u8]) -> Result<(), &'static str> {
                self.got.lock().unwrap().push(tag);
                Ok(())
            }
            fn take(&self) -> Option<Frame> {
                let mut out = self.out.lock().unwrap();
                let f = out.pop_front();
                if out.is_empty() {
                    *self.tx.lock().unwrap() = None;
                }
                f
            }
            fn nudge(&self) -> &Nudge {
                &self.nudge
            }
            fn writer_gone(&self) {}
            fn helper_gone(&self) {}
        }
        let hello = Event::HelloAck { version: VERSION }.encode();
        let desktop = Event::Connected {
            width: 640,
            height: 480,
            nla: true,
        }
        .encode();
        let ask = &encode(&Request {
            id: 1,
            share: 0,
            op: Op::Volume,
        })[0];
        let read = |parts: &[&[u8]], side: Option<&dyn Side>| {
            let shared = Mutex::new(Shared::default());
            let r = supervisor::reader_beside::<Rdp>(&parts.concat()[..], &shared, &|| {}, side);
            (r, shared.into_inner().unwrap().events.len())
        };
        let s = Service::default();
        let many: Vec<&[u8]> = [&hello[..], &desktop[..]]
            .into_iter()
            .chain(std::iter::repeat_n(&ask[..], EVENT_QUEUE * 4))
            .collect();
        let (r, queued) = read(&many, Some(&s));
        r.unwrap();
        assert_eq!(queued, 1, "only Connected");
        assert_eq!(s.got.lock().unwrap().len(), EVENT_QUEUE * 4);
        assert!(read(&many, None).0.is_err(), "not asked for");
        assert!(read(&[&hello, ask], Some(&s)).0.is_err(), "no desktop");

        // Answers and keys wait at the same time: every key is written first.
        let (tx, rx) = sync_channel::<Frame>(8);
        for id in 0..3 {
            s.out.lock().unwrap().push_back(
                Command::Folder(Reply {
                    id,
                    result: Err(crate::folders::Status::OK),
                })
                .encode(),
            );
        }
        for i in 0..4 {
            tx.send(typed(i).encode()).unwrap();
        }
        *s.tx.lock().unwrap() = Some(tx);
        let mut written = Vec::new();
        supervisor::writer_beside(
            &mut written,
            rx,
            &Hangup::default(),
            Rdp::disconnect,
            Some(&s),
        );
        let mut tags = Vec::new();
        let mut rest = &written[..];
        while let Some((tag, len)) = proto::read_header(&mut rest).unwrap() {
            tags.push(tag);
            rest = &rest[len..];
        }
        use proto::tag::{FOLDER_REPLY, UNICODE};
        assert_eq!(tags[..4], [UNICODE; 4]);
        assert_eq!(tags[4..], [FOLDER_REPLY; 3]);
    }

    /// PROTO-107: the sound server's directory is named only to a Linux helper that plays sound; nothing else is added.
    #[test]
    fn only_a_session_with_sound_gets_the_runtime_directory() {
        use proto::SoundMode;
        let request = |sound| ConnectRequest {
            relayed: false,
            address_host: "h".into(),
            address_port: 1,
            server_name: "h".into(),
            width: 800,
            height: 600,
            scale: 100,
            policy: crate::NlaPolicy::Require,
            pin: None,
            username: String::new(),
            domain: String::new(),
            legacy_graphics: false,
            clipboard: proto::ClipboardMode::Off,
            folders: Vec::new(),
            sound,
            keyboard_layout: crate::layout::US,
            gateway: None,
        };
        assert!(Rdp::extra_env(&request(SoundMode::Off)).is_empty());
        for on in [SoundMode::On, SoundMode::Muted] {
            let want: &[&str] = if cfg!(target_os = "linux") {
                &["XDG_RUNTIME_DIR"]
            } else {
                &[]
            };
            assert_eq!(Rdp::extra_env(&request(on)), want);
        }
        let vars = [
            ("XDG_RUNTIME_DIR", "/run/user/1000"),
            ("LD_PRELOAD", "/tmp/x.so"),
            ("ALSA_CONFIG_PATH", "/tmp/x"),
            ("TZ", "UTC"),
        ]
        .map(|(k, v)| (k.into(), v.into()));
        let names = |extra| -> Vec<String> {
            child_env(vars.clone().into_iter(), false, extra)
                .into_iter()
                .map(|(k, _): (std::ffi::OsString, _)| k.to_string_lossy().into_owned())
                .collect()
        };
        assert_eq!(names(&[]), ["TZ"]);
        assert_eq!(names(&["XDG_RUNTIME_DIR"]), ["XDG_RUNTIME_DIR", "TZ"]);
    }

    #[test]
    fn windows_names_match_whatever_their_case() {
        let vars = [
            ("windir", "C:\\Windows"),
            ("SystemRoot", "C:\\Windows"),
            ("Path", "x"),
        ]
        .map(|(k, v)| (k.into(), v.into()));
        let kept: Vec<String> = child_env(vars.clone().into_iter(), true, &[])
            .into_iter()
            .map(|(k, _)| k.to_string_lossy().into_owned())
            .collect();
        assert_eq!(kept, vec!["windir", "SystemRoot"]);
        // Case-sensitive elsewhere.
        assert!(child_env(vars.into_iter(), false, &[]).is_empty());
    }

    #[test]
    fn a_gateways_message_keeps_its_lines_and_loses_its_tricks() {
        let ev = sanitize(Event::GatewayConsent {
            nonce: 1,
            text: "Rules:\r\n\tone\u{202e}\rtwo\n".into(),
        });
        assert_eq!(
            ev,
            Event::GatewayConsent {
                nonce: 1,
                text: "Rules:\n one\\u{202e}\\u{d}two".into(),
            }
        );
    }

    #[test]
    fn helper_text_is_escaped_and_capped_before_the_ui() {
        let ev = sanitize(Event::Failed {
            kind: crate::FailKind::Protocol,
            phase: crate::FailPhase::Session,
            message: format!("evil\u{202e}txt\n{}", "a".repeat(5000)),
        });
        match ev {
            Event::Failed { message, .. } => {
                assert!(!message.contains('\u{202e}') && !message.contains('\n'));
                assert!(message.chars().count() <= 301, "{}", message.len());
            }
            other => panic!("{other:?}"),
        }
    }
}
