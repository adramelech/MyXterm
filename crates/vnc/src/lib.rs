//! VNC sessions in a MyXterm tab, app side (PROTO-004, ADR-0014).
//!
//! The VNC protocol itself runs in a helper process per tab (`myxterm-vnc-engine`), the only process that parses
//! server bytes. This crate is what the app needs to talk to it:
//! - [`proto`]: the pipe message set (version [`proto::VERSION`]), with server text escaped and capped while it is
//!   decoded and credentials kept in zeroizing storage;
//! - [`sequence`]: the order and policy check of everything the helper reports, and the app's own decisions (the
//!   UNENCRYPTED plate, PROD, password answers, refresh epochs, the certificate retry);
//! - [`session`]: the wrapper the view uses, so nothing that must arrive is dropped and every event is checked.
//!
//! This crate never links the RFB core (`myxterm-rfb`): CI checks the app's dependency tree. The reader allocates
//! the framebuffer for `Connected` and `Resize` (up to the app-wide cap) before `Sequence` checks the session's own
//! caps a moment later; a violation then ends the session.

#![forbid(unsafe_code)]

pub mod input;
mod keysyms;
pub mod policy;
pub mod proto;
pub mod records;
pub mod sequence;
pub mod session;

use myxterm_remote_display::pipe::DecodeError;
use myxterm_remote_display::supervisor::{self, Control, Frame, Protocol};
use proto::{Command, Event, Request};

/// The VNC message set for the shared helper supervisor.
pub struct Vnc;

/// Latest-wins slots of the reader (see `Control::Latest`).
pub mod slot {
    pub const BELL: u8 = 0;
    pub const CUT_TEXT: u8 = 1;
    /// The server's newest text, or that it was too long.
    pub const REMOTE_TEXT: u8 = 2;
    pub const NEED_TEXT: u8 = 3;
    pub const NOT_SENT: u8 = 4;
}

impl Protocol for Vnc {
    type Request = Request;
    type Command = Command;
    type Event = Event;
    const NAME: &'static str = "VNC";
    const PREFIX: &'static str = "vnc";
    const VERSION: u16 = proto::VERSION;
    const RECT_TAG: u8 = proto::tag::RECT;
    const WIRE: Option<myxterm_remote_display::relay::WireSpec> = Some(proto::WIRE);

    fn hello() -> Frame {
        Command::Hello.encode()
    }
    fn connect(request: Request) -> Frame {
        Command::Connect(Box::new(request)).encode()
    }
    fn disconnect() -> Frame {
        Command::Disconnect.encode()
    }
    fn encode(command: &Command) -> Frame {
        command.encode()
    }
    fn decode(tag: u8, payload: &[u8]) -> Result<Event, DecodeError> {
        Event::decode(tag, payload)
    }
    /// Server text is escaped and capped while it is decoded ([`proto::ServerText`]): nothing is left to do here.
    fn sanitize(event: Event) -> Event {
        event
    }
    fn control(event: &Event) -> Control {
        match event {
            Event::HelloAck { version } => Control::HelloAck { version: *version },
            Event::Connected { width, height, .. } => Control::NewDesktop {
                width: *width,
                height: *height,
            },
            Event::Resize { width, height } => Control::Resize {
                width: *width,
                height: *height,
            },
            Event::FrameEnd => Control::FrameEnd,
            Event::Bell => Control::Latest { slot: slot::BELL },
            Event::CutTextDropped { .. } => Control::Latest {
                slot: slot::CUT_TEXT,
            },
            // A server that floods these takes one place in the queue, and the newest text wins.
            Event::RemoteText(_) | Event::RemoteTextTooLong => Control::Latest {
                slot: slot::REMOTE_TEXT,
            },
            Event::NeedText => Control::Latest {
                slot: slot::NEED_TEXT,
            },
            Event::TextNotSent => Control::Latest {
                slot: slot::NOT_SENT,
            },
            _ => Control::Other,
        }
    }
}

/// One VNC session's helper.
pub type Client = supervisor::Client<Vnc>;

/// The pin file scope for VNC certificates (RDP has its own: a pin never crosses protocols).
pub const PIN_SCOPE: &str = "vnc";

/// The helper's file name next to the app's executable.
pub const ENGINE_NAME: &str = if cfg!(windows) {
    "myxterm-vnc-engine.exe"
} else {
    "myxterm-vnc-engine"
};

/// Where the helper is: next to the running executable. Debug builds also honour `MYXTERM_VNC_ENGINE`
/// (development); release builds never do, so no environment variable can choose the program that receives a
/// password.
pub fn engine_path() -> Option<std::path::PathBuf> {
    let exe = std::env::current_exe().ok()?;
    supervisor::resolve_engine(
        ENGINE_NAME,
        std::env::var_os("MYXTERM_VNC_ENGINE"),
        &exe,
        cfg!(debug_assertions),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use myxterm_remote_display::supervisor::{Shared, Update, reader};
    use std::sync::Mutex;

    #[test]
    fn the_reader_coalesces_bells_and_dropped_clipboard_counts() {
        let s = Mutex::new(Shared::<Event>::default());
        let mut bytes = Event::HelloAck {
            version: proto::VERSION,
        }
        .encode()
        .to_vec();
        for i in 0..10_000u32 {
            bytes.extend_from_slice(&Event::Bell.encode());
            bytes.extend_from_slice(
                &Event::CutTextDropped {
                    count: i + 1,
                    bytes: u64::from(i) * 10,
                }
                .encode(),
            );
        }
        bytes.extend_from_slice(&Event::FrameEnd.encode());
        reader::<Vnc>(&bytes[..], &s, &|| {}).unwrap();
        let events: Vec<Update<Event>> = s.lock().unwrap().events.drain(..).collect();
        assert_eq!(
            events,
            vec![
                Update::Event(Event::Bell),
                Update::Event(Event::CutTextDropped {
                    count: 10_000,
                    bytes: 99_990
                }),
            ]
        );
    }

    /// The engine's hello never reaches the Sequence: the reader checks and takes it, so the first event the app
    /// sees is the engine's own (found connecting to a real server: the Sequence used to wait for a hello the
    /// reader had already taken, and every connection ended with "no hello").
    #[test]
    fn the_reader_takes_the_hello_and_the_sequence_starts_after_it() {
        use crate::proto::{Offered, Request, Transport, allowed};
        use crate::sequence::{Route, Sequence};
        let s = Mutex::new(Shared::<Event>::default());
        let mut bytes = Event::HelloAck {
            version: proto::VERSION,
        }
        .encode()
        .to_vec();
        bytes.extend_from_slice(&Event::Stage(proto::Stage::Connecting).encode());
        bytes.extend_from_slice(
            &Event::Security {
                minor: 8,
                offered: Offered::from_types(&[1]),
                chosen: 1,
                nonce: 7,
            }
            .encode(),
        );
        reader::<Vnc>(&bytes[..], &s, &|| {}).unwrap();
        let request = Request {
            transport: Transport::Tcp,
            host: "192.0.2.1".into(),
            port: 5900,
            tls_name: "192.0.2.1".into(),
            allowed: allowed::ALL,
            max_width: 4096,
            max_height: 4096,
            max_pixels: proto::DEFAULT_MAX_PIXELS,
            pin: None,
            fast: false,
            clipboard: false,
            account_first: false,
        };
        let mut seq = Sequence::new(
            request,
            Route {
                prod: false,
                path: crate::policy::Path::Direct,
            },
        );
        for u in s.lock().unwrap().events.drain(..) {
            let Update::Event(e) = u else {
                panic!("exited")
            };
            seq.accept(&e)
                .expect("every event the reader passes on is accepted");
        }
        assert!(seq.go().is_ok(), "the offer arrived and None may proceed");
    }

    /// Review VNC-TUNNEL-R1 M1: the helper's wire frames go to the relay, never to the UI; a direct session never
    /// takes one, and one that breaks the window ends the session.
    #[test]
    fn wire_frames_go_to_the_relay_and_never_to_the_ui() {
        use myxterm_remote_display::relay::Relay;
        use myxterm_remote_display::supervisor::reader_beside;
        let hello = Event::HelloAck {
            version: proto::VERSION,
        }
        .encode()
        .to_vec();
        let mut bytes = hello.clone();
        bytes.extend_from_slice(&Event::Wire(b"abc".to_vec()).encode());
        bytes.extend_from_slice(&Event::Bell.encode());
        let s = Mutex::new(Shared::<Event>::default());
        assert!(
            reader::<Vnc>(&bytes[..], &s, &|| {}).is_err(),
            "a direct session takes no wire frame"
        );
        let s = Mutex::new(Shared::<Event>::default());
        let relay = Relay::new(proto::WIRE);
        reader_beside::<Vnc>(&bytes[..], &s, &|| {}, Some(relay.wire())).unwrap();
        let events: Vec<Update<Event>> = s.lock().unwrap().events.drain(..).collect();
        assert_eq!(events, vec![Update::Event(Event::Bell)]);
        relay.wire().helper_gone();
        let mut out = Vec::new();
        relay.pump_in(&mut out).unwrap();
        assert_eq!(out, b"abc");
        // Past the 64 KiB window without an ack: the session ends.
        let mut bytes = hello.clone();
        for _ in 0..5 {
            bytes.extend_from_slice(&Event::Wire(vec![0; proto::MAX_WIRE as usize]).encode());
        }
        let s = Mutex::new(Shared::<Event>::default());
        let relay = Relay::new(proto::WIRE);
        assert!(reader_beside::<Vnc>(&bytes[..], &s, &|| {}, Some(relay.wire())).is_err());
        // An ack for bytes never sent.
        let mut bytes = hello;
        bytes.extend_from_slice(&Event::WireAck { bytes: 1 }.encode());
        let relay = Relay::new(proto::WIRE);
        assert!(reader_beside::<Vnc>(&bytes[..], &s, &|| {}, Some(relay.wire())).is_err());
    }

    #[test]
    fn an_rdp_helper_is_not_taken_for_a_vnc_one() {
        // RDP's HelloAck (tag 0x81, version u16) has no magic: the reader refuses it.
        let s = Mutex::new(Shared::<Event>::default());
        let rdp_ack = [3u8, 0, 0, 0, 0x81, 9, 0];
        assert!(reader::<Vnc>(&rdp_ack[..], &s, &|| {}).is_err());
    }
}
