//! The helper process as the app holds it: started, contained and ended like the other helpers
//! ([`myxterm_remote_display::supervisor`]).

use std::path::{Path, PathBuf};

use myxterm_remote_display::pipe::DecodeError;
use myxterm_remote_display::supervisor::{Client, Control, Protocol, resolve_engine};

use crate::pipe::{Command, Event, Frame, Held, Ours, Password, VERSION};
use crate::plan::Plan;

/// The helper's file. If a package has no page for this, it must not have the file either (review M6).
pub const FILE: &str = if cfg!(windows) {
    "myxterm-screen-engine.exe"
} else {
    "myxterm-screen-engine"
};

/// What a helper is started for.
#[derive(Debug)]
pub enum First {
    Share(Ours, Plan, Password),
    /// The one before was killed with these down: let them go, and end.
    Release(Held),
}

#[derive(Debug)]
pub struct Screen;

pub type Helper = Client<Screen>;

/// Only the file beside the program: the helper serves nobody else either.
pub fn file(program: &Path) -> Option<PathBuf> {
    resolve_engine(FILE, None, program, false)
}

impl Protocol for Screen {
    type Request = First;
    type Command = Command;
    type Event = Event;
    const NAME: &'static str = "screen sharing";
    const PREFIX: &'static str = "screen";
    const VERSION: u16 = VERSION;
    /// It never sends a picture: a message with this number ends it.
    const RECT_TAG: u8 = u8::MAX;
    /// It lets go of the keys and buttons a guest holds down; killed together with the app it could not. It watches the
    /// app's process and ends seconds after it (`end_after_parent` in `myxterm_screen`).
    const ENDS_WITH_APP: bool = false;

    /// Linux: which screen it is, the leave to talk to it, and whether it is a Wayland one, where nothing is shared.
    fn extra_env(_: &First) -> &'static [&'static str] {
        if cfg!(target_os = "linux") {
            &[
                "DISPLAY",
                "XAUTHORITY",
                "HOME",
                "WAYLAND_DISPLAY",
                "XDG_SESSION_TYPE",
            ]
        } else {
            &[]
        }
    }

    fn hello() -> Frame {
        Command::Hello(VERSION).encode()
    }

    fn connect(first: First) -> Frame {
        match first {
            First::Share(ours, plan, password) => {
                let mut both = Command::Ours(ours).encode();
                both.extend_from_slice(&Command::Start(plan, password).encode());
                both
            }
            First::Release(held) => Command::Release(held).encode(),
        }
    }

    fn disconnect() -> Frame {
        Command::End.encode()
    }

    fn encode(command: &Command) -> Frame {
        command.encode()
    }

    fn decode(tag: u8, payload: &[u8]) -> Result<Event, DecodeError> {
        Event::decode(tag, payload)
    }

    fn sanitize(event: Event) -> Event {
        event
    }

    fn control(event: &Event) -> Control {
        match event {
            Event::Hello(version) => Control::HelloAck { version: *version },
            _ => Control::Other,
        }
    }
}
