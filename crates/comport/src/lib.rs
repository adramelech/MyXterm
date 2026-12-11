//! Windows COM ports opened for overlapped I/O (BUG-106, issue #217), for `myxterm-serial`.
//!
//! **Why this crate exists.** `serialport` opens a COM port without `FILE_FLAG_OVERLAPPED`. Windows serializes every
//! I/O request on such a (synchronous) file object, duplicated handles included, so a `WriteFile` from the session's
//! writer thread waited until the reader thread's pending `ReadFile` returned. A console echoes a key only after it
//! has received it, so every keystroke waited for the read to time out: typing looked frozen.
//!
//! Here the port is opened with `FILE_FLAG_OVERLAPPED`. The reader and the writer each issue their own overlapped
//! request with their own event, so both run at the same time:
//!
//! - **Reading** waits on the read's event and a close event with no timeout: an idle port makes no system calls,
//!   and [`Control::close`] wakes the reader at once (the pending read is cancelled and waited for before `read`
//!   returns, so the buffer is never written after it).
//! - **Writing** is bounded by the driver's write timeout (`COMMTIMEOUTS`, set once at open and never overwritten
//!   by the reader) plus a grace period after which the write is cancelled; close cancels it too.
//! - **BREAK** (`SetCommBreak`/`ClearCommBreak`) no longer queues behind a pending read either.
//!
//! The rest of the app stays `#![forbid(unsafe_code)]`; the `unsafe` these calls need lives in `src/win.rs` (the
//! same arrangement as `myxterm-kbd-probe` and `myxterm-package-identity`). This file holds the parts that are plain
//! arithmetic (DCB flags, timeouts), so their tests run on every OS. On macOS and Linux the crate is empty apart from
//! them: `myxterm-serial` uses `poll(2)` there.

#![deny(unsafe_code)]

use std::time::Duration;

#[cfg(windows)]
mod win;
#[cfg(windows)]
pub use win::{Control, Reader, Writer, open};

/// Parity, as `myxterm-serial` names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Parity {
    None,
    Odd,
    Even,
}

/// Flow control, as `myxterm-serial` names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flow {
    None,
    RtsCts,
    XonXoff,
}

/// Line settings for [`open`] (validated by `myxterm-serial` before they get here).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Config {
    pub baud: u32,
    /// 5–8.
    pub data_bits: u8,
    pub parity: Parity,
    /// 1 or 2.
    pub stop_bits: u8,
    pub flow: Flow,
    /// Longest time the driver may take to accept one write (flow control held: XOFF or CTS low).
    pub write_timeout: Duration,
}

/// How long one pending read may wait for the first byte before the driver completes it empty and the reader
/// issues the next. Not a poll: a quiet port costs one system call a day. Kept well below `u32::MAX` ms because some
/// drivers convert it to 100 ns units.
pub const READ_WAIT: Duration = Duration::from_secs(24 * 60 * 60);

/// After the driver's write timeout, how long the writer still waits for the driver to complete the write before
/// cancelling it itself (a driver that ignores `COMMTIMEOUTS` must not wedge the writer thread).
pub const WRITE_GRACE: Duration = Duration::from_secs(2);

/// A read that comes back empty faster than this is a driver that doesn't honour [`READ_WAIT`]: the reader then
/// waits [`EMPTY_READ_BACKOFF`] (on the close event, so close still wakes it at once) instead of spinning.
pub const FAST_EMPTY_READ: Duration = Duration::from_millis(100);
/// See [`FAST_EMPTY_READ`].
pub const EMPTY_READ_BACKOFF: Duration = Duration::from_millis(20);

/// The `COMMTIMEOUTS` fields, in declaration order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timeouts {
    pub read_interval: u32,
    pub read_total_multiplier: u32,
    pub read_total_constant: u32,
    pub write_total_multiplier: u32,
    pub write_total_constant: u32,
}

/// `COMMTIMEOUTS` for the port, set once at open for the whole device (reads and writes alike).
///
/// Reads use the documented special case `ReadIntervalTimeout = ReadTotalTimeoutMultiplier = MAXDWORD` with
/// `0 < ReadTotalTimeoutConstant < MAXDWORD`: a read returns at once with whatever is buffered, or, when nothing is,
/// as soon as the first byte arrives (or after [`READ_WAIT`]). Writes are bounded by `write_timeout` alone.
pub fn comm_timeouts(write_timeout: Duration) -> Timeouts {
    Timeouts {
        read_interval: u32::MAX,
        read_total_multiplier: u32::MAX,
        read_total_constant: millis(READ_WAIT),
        write_total_multiplier: 0,
        // 0 would mean "no write timeout at all".
        write_total_constant: millis(write_timeout).max(1),
    }
}

/// Milliseconds as a `COMMTIMEOUTS` constant: `MAXDWORD` is reserved, so anything longer is clamped below it.
pub fn millis(d: Duration) -> u32 {
    d.as_millis().min(u128::from(u32::MAX - 1)) as u32
}

// DCB flag bits (the `DCB` bit fields in declaration order, winbase.h).
const F_BINARY: u32 = 1 << 0;
const F_PARITY: u32 = 1 << 1;
const F_OUTX_CTS_FLOW: u32 = 1 << 2;
const F_OUTX_DSR_FLOW: u32 = 1 << 3;
const F_DTR_CONTROL: u32 = 0b11 << 4;
const F_DSR_SENSITIVITY: u32 = 1 << 6;
const F_TX_CONTINUE_ON_XOFF: u32 = 1 << 7;
const F_OUTX: u32 = 1 << 8;
const F_INX: u32 = 1 << 9;
const F_ERROR_CHAR: u32 = 1 << 10;
const F_NULL: u32 = 1 << 11;
const F_RTS_CONTROL: u32 = 0b11 << 12;
const F_ABORT_ON_ERROR: u32 = 1 << 14;
const RTS_CONTROL_ENABLE: u32 = 1 << 12;
/// Bits this crate sets explicitly; the rest (fTXContinueOnXoff, the reserved fDummy2) keep the driver's value.
const OWNED: u32 = F_BINARY
    | F_PARITY
    | F_OUTX_CTS_FLOW
    | F_OUTX_DSR_FLOW
    | F_DTR_CONTROL
    | F_DSR_SENSITIVITY
    | F_OUTX
    | F_INX
    | F_ERROR_CHAR
    | F_NULL
    | F_RTS_CONTROL
    | F_ABORT_ON_ERROR;

/// The DCB flag word for `parity` and `flow`, starting from the driver's current flags (`previous`).
///
/// The same line behaviour the app had with `serialport` on Windows, so this change alters only how I/O is issued:
/// binary mode; DTR off and DSR ignored; no error-character replacement and NUL bytes kept; `fAbortOnError` off (a
/// framing or parity error must not stall every later read and write until someone calls `ClearCommError`).
/// RTS/CTS waits for CTS before sending and holds RTS on; XON/XOFF handles both directions.
pub fn dcb_flags(previous: u32, parity: Parity, flow: Flow) -> u32 {
    let mut f = (previous & !OWNED) | F_BINARY;
    if parity != Parity::None {
        f |= F_PARITY;
    }
    match flow {
        Flow::None => {}
        Flow::RtsCts => f |= F_OUTX_CTS_FLOW | RTS_CONTROL_ENABLE,
        Flow::XonXoff => f |= F_OUTX | F_INX,
    }
    debug_assert_eq!(f & F_TX_CONTINUE_ON_XOFF, previous & F_TX_CONTINUE_ON_XOFF);
    f
}

/// `DCB.Parity` for `parity` (NOPARITY, ODDPARITY, EVENPARITY).
pub fn dcb_parity(parity: Parity) -> u8 {
    match parity {
        Parity::None => 0,
        Parity::Odd => 1,
        Parity::Even => 2,
    }
}

/// `DCB.StopBits` for 1 or 2 stop bits (ONESTOPBIT = 0, TWOSTOPBITS = 2).
pub fn dcb_stop_bits(stop_bits: u8) -> u8 {
    if stop_bits == 2 { 2 } else { 0 }
}

/// `\\.\COM10`-style device path for `COM10` (needed from COM10 up; harmless below). Paths already starting with `\`
/// are used as given.
pub fn device_path(path: &str) -> String {
    if path.starts_with('\\') {
        path.to_string()
    } else {
        format!(r"\\.\{path}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_wait_for_the_first_byte_and_writes_keep_their_own_timeout() {
        let t = comm_timeouts(Duration::from_secs(5));
        assert_eq!(t.read_interval, u32::MAX);
        assert_eq!(t.read_total_multiplier, u32::MAX);
        // The special case needs 0 < constant < MAXDWORD.
        assert!(t.read_total_constant > 0 && t.read_total_constant < u32::MAX);
        assert_eq!(t.read_total_constant, 86_400_000);
        // The write timeout is the writer's 5 s, not the reader's wait (the old code overwrote it with 500 ms).
        assert_eq!(t.write_total_multiplier, 0);
        assert_eq!(t.write_total_constant, 5_000);
        assert_eq!(comm_timeouts(Duration::ZERO).write_total_constant, 1);
        assert_eq!(millis(Duration::from_secs(u64::MAX)), u32::MAX - 1);
    }

    #[test]
    fn dcb_flags_match_the_documented_bit_layout() {
        // From a zeroed DCB: binary mode only.
        assert_eq!(dcb_flags(0, Parity::None, Flow::None), 0b1);
        assert_eq!(dcb_flags(0, Parity::Even, Flow::None), 0b11);
        // RTS/CTS: fOutxCtsFlow (bit 2) and fRtsControl = RTS_CONTROL_ENABLE (bits 12-13 = 01).
        assert_eq!(
            dcb_flags(0, Parity::None, Flow::RtsCts),
            0b1 | 1 << 2 | 1 << 12
        );
        // XON/XOFF: fOutX (bit 8) and fInX (bit 9).
        assert_eq!(
            dcb_flags(0, Parity::None, Flow::XonXoff),
            0b1 | 1 << 8 | 1 << 9
        );
    }

    #[test]
    fn dcb_flags_clear_what_another_program_left_behind() {
        // Every flag set (as a previous program might leave them): everything owned is reset, fTXContinueOnXoff and
        // the reserved bits are kept.
        let f = dcb_flags(u32::MAX, Parity::None, Flow::None);
        assert_eq!(f & F_ABORT_ON_ERROR, 0, "fAbortOnError off");
        assert_eq!(f & F_DTR_CONTROL, 0, "DTR off, as before");
        assert_eq!(f & F_RTS_CONTROL, 0);
        assert_eq!(f & (F_OUTX | F_INX | F_OUTX_CTS_FLOW | F_OUTX_DSR_FLOW), 0);
        assert_eq!(
            f & (F_ERROR_CHAR | F_NULL | F_DSR_SENSITIVITY | F_PARITY),
            0
        );
        assert_eq!(f & F_BINARY, F_BINARY);
        assert_eq!(f & F_TX_CONTINUE_ON_XOFF, F_TX_CONTINUE_ON_XOFF);
        assert_eq!(f >> 15, u32::MAX >> 15, "reserved bits untouched");
        assert_eq!(
            dcb_flags(0, Parity::None, Flow::None) & F_TX_CONTINUE_ON_XOFF,
            0
        );
    }

    #[test]
    fn dcb_fields() {
        assert_eq!(dcb_parity(Parity::None), 0);
        assert_eq!(dcb_parity(Parity::Odd), 1);
        assert_eq!(dcb_parity(Parity::Even), 2);
        assert_eq!(dcb_stop_bits(1), 0);
        assert_eq!(dcb_stop_bits(2), 2);
    }

    #[test]
    fn device_paths() {
        assert_eq!(device_path("COM3"), r"\\.\COM3");
        assert_eq!(device_path("COM10"), r"\\.\COM10");
        assert_eq!(device_path(r"\\.\COM12"), r"\\.\COM12");
    }
}
