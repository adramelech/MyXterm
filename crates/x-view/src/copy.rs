//! The marked text of the remote programs, fetched for one key press.
//!
//! On a connection of its own that counts as a program like theirs. That is what makes it work for limited programs: they
//! can't write anything into a window of ours, but into one of their own kind they can.

use crate::CLIP;
use crate::guard::Guard;
use std::io;
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};
use x11rb::connection::Connection;
use x11rb::errors::ReplyOrIdError;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::*;
use x11rb::rust_connection::RustConnection;

/// For the whole of it.
const TIME: Duration = Duration::from_secs(3);

x11rb::atom_manager! {
    Atoms: AtomsCookie { CLIPBOARD, UTF8_STRING, INCR, MYXTERM_COPY, }
}

/// `stream`: a fresh connection that the server has taken in as it takes in remote programs; `cookie`: theirs. The marked
/// text, or else what a program put on its clipboard: at most [`CLIP`] bytes, without control characters. `None`: there is
/// no text. Blocks, for three seconds at most.
pub fn copy(stream: UnixStream, cookie: &[u8; 16]) -> io::Result<Option<String>> {
    let end = Instant::now() + TIME;
    let x = RustConnection::connect_to_stream_with_auth_info(
        Guard::new(stream, TIME)?,
        0,
        b"MIT-MAGIC-COOKIE-1".to_vec(),
        cookie.to_vec(),
    )
    .map_err(io::Error::other)?;
    x.stream().until(end);
    let bytes = fetch(&x).map_err(io::Error::other)?;
    Ok(bytes.map(|b| clean(&b)).filter(|t| !t.is_empty()))
}

fn fetch(x: &RustConnection<Guard>) -> Result<Option<Vec<u8>>, ReplyOrIdError> {
    let Some(screen) = x.setup().roots.first() else {
        return Ok(None);
    };
    let a = Atoms::new(x)?.reply()?;
    let window = x.generate_id()?;
    let see = CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE);
    x.create_window(
        0,
        window,
        screen.root,
        -10,
        -10,
        1,
        1,
        0,
        WindowClass::INPUT_ONLY,
        0,
        &see,
    )?
    .check()?;
    for from in [AtomEnum::PRIMARY.into(), a.CLIPBOARD] {
        if x.get_selection_owner(from)?.reply()?.owner == x11rb::NONE {
            continue;
        }
        for target in [a.UTF8_STRING, AtomEnum::STRING.into()] {
            x.convert_selection(window, from, target, a.MYXTERM_COPY, x11rb::CURRENT_TIME)?
                .check()?;
            // The answer is an event from the other program, so nothing in it is believed but whether it has the text.
            let given = loop {
                let e = x.wait_for_event()?;
                x.stream().taken();
                if let Event::SelectionNotify(e) = e
                    && e.selection == from
                    && e.target == target
                {
                    break e.property == a.MYXTERM_COPY;
                }
            };
            if given && let Some(text) = property(x, window, &a)? {
                return Ok(Some(match target == u32::from(AtomEnum::STRING) {
                    true => text
                        .iter()
                        .map(|b| char::from(*b))
                        .collect::<String>()
                        .into(),
                    false => text,
                }));
            }
        }
    }
    Ok(None)
}

/// The text from our window's property, in one or in many pieces.
fn property(
    x: &RustConnection<Guard>,
    window: u32,
    a: &Atoms,
) -> Result<Option<Vec<u8>>, ReplyOrIdError> {
    let read = || {
        x.get_property(
            true,
            window,
            a.MYXTERM_COPY,
            AtomEnum::ANY,
            0,
            (CLIP / 4) as u32,
        )
        .map_err(ReplyOrIdError::from)
        .and_then(|c| Ok(c.reply()?))
    };
    let p = read()?;
    if p.type_ != a.INCR {
        return Ok((p.format == 8 && p.bytes_after == 0).then_some(p.value));
    }
    let mut all = Vec::new();
    loop {
        let e = x.wait_for_event()?;
        x.stream().taken();
        let Event::PropertyNotify(e) = e else {
            continue;
        };
        if e.atom != a.MYXTERM_COPY || e.state != Property::NEW_VALUE {
            continue;
        }
        let p = read()?;
        if p.format != 8 || p.bytes_after != 0 || all.len() + p.value.len() > CLIP {
            return Ok(None);
        }
        if p.value.is_empty() {
            return Ok(Some(all));
        }
        all.extend(p.value);
    }
}

/// What may go on this computer's clipboard and from there into a terminal: text, line ends and tabs.
fn clean(b: &[u8]) -> String {
    let text = String::from_utf8_lossy(b)
        .replace("\r\n", "\n")
        .replace('\r', "\n");
    let bidi = |c: char| matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}');
    text.chars()
        .filter(|c| matches!(c, '\n' | '\t') || !(c.is_control() || bidi(*c)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copied_text_has_nothing_that_a_terminal_obeys() {
        assert_eq!(
            clean(b"a\x1b[201~\x07b\tc\r\nd\re\x9d"),
            "a[201~b\tc\nd\ne\u{fffd}"
        );
        assert_eq!(
            clean("x\u{9b}31m \u{202e}привет €".as_bytes()),
            "x31m привет €"
        );
        assert_eq!(clean(b"\0\x1b"), "");
    }
}
