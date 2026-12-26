//! The start block: everything the server gets, through its standard input, before its first instruction runs.

use crate::{Cookie, MARK_UNITS, Mark, Mode};
use zeroize::Zeroizing;

/// `sizeof(WSAPROTOCOL_INFOW)`, the record of one duplicated socket.
pub const SOCKET_INFO: usize = 628;
/// Largest compiled keymap (ours are 10 to 12 KB).
pub const KEYMAP_MAX: usize = 32768;
const MAGIC: u32 = 0x3358_484d; // "MHX3"
/// The build of the server program that belongs to this code. The program has the same number compiled in and ends with
/// code 3 when the block names another one, so an old program file can't be started under a new number. The off-switch
/// in the signed update data names builds. Raise it with every new program file that is given to users.
pub const SERVER_BUILD: u32 = 1;
/// The exit code of a program that got a start block for another build.
pub const EXIT_OTHER_BUILD: u32 = 3;
/// The block without the keymap that follows it.
pub const START_SIZE: usize = 20 + 16 + 2 * MARK_UNITS + 5 * SOCKET_INFO;

/// Little endian: magic, size of the block, mode (1 limited, 2 full), size of the keymap, build; the cookie; the mark as
/// UTF-16 with a final zero; then the records of the control connection, two inner and two outer ends for the server's
/// own window manager. Then the keymap. The server ends with code 2 unless exactly this is in the pipe when it starts, so
/// write it before the process runs and close the pipe. `None`: no keymap or too large a one.
pub fn start_block(
    mode: Mode,
    cookie: &Cookie,
    mark: &Mark,
    sockets: &[[u8; SOCKET_INFO]; 5],
    keymap: &[u8],
) -> Option<Zeroizing<Vec<u8>>> {
    if keymap.is_empty() || keymap.len() > KEYMAP_MAX {
        return None;
    }
    let mode = match mode {
        Mode::Limited => 1u32,
        Mode::Full => 2,
    };
    let mut b = Zeroizing::new(Vec::with_capacity(START_SIZE + keymap.len()));
    for n in [
        MAGIC,
        START_SIZE as u32,
        mode,
        keymap.len() as u32,
        SERVER_BUILD,
    ] {
        b.extend_from_slice(&n.to_le_bytes());
    }
    b.extend_from_slice(&cookie[..]);
    for u in mark.units() {
        b.extend_from_slice(&u.to_le_bytes());
    }
    for s in sockets {
        b.extend_from_slice(s);
    }
    b.extend_from_slice(keymap);
    Some(b)
}
