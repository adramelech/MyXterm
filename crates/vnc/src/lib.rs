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
}

impl Protocol for Vnc {
    type Request = Request;
    type Command = Command;
    type Event = Event;
    const NAME: &'static str = "VNC";
    const PREFIX: &'static str = "vnc";
    const VERSION: u16 = proto::VERSION;
    const RECT_TAG: u8 = proto::tag::RECT;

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

    #[test]
    fn an_rdp_helper_is_not_taken_for_a_vnc_one() {
        // RDP's HelloAck (tag 0x81, version u16) has no magic: the reader refuses it.
        let s = Mutex::new(Shared::<Event>::default());
        let rdp_ack = [3u8, 0, 0, 0, 0x81, 9, 0];
        assert!(reader::<Vnc>(&rdp_ack[..], &s, &|| {}).is_err());
    }
}
