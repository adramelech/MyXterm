//! The Windows calls: open a COM port for overlapped I/O, configure it, read, write, BREAK and close.
//!
//! Every `unsafe` block in the crate is in this file. The invariant they rely on: **a request is never left pending
//! when the function that issued it returns.** [`complete`] waits for the request (cancelling it first when close or
//! the time limit came first) before it returns, so the caller's buffer and the `OVERLAPPED` on its stack are never
//! touched by the OS afterwards, and no request is outstanding when the last handle is closed.

use std::ffi::OsStr;
use std::io::{self, Read, Write};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use windows_sys::Win32::Devices::Communication::{
    COMMTIMEOUTS, COMSTAT, ClearCommBreak, ClearCommError, DCB, GetCommState, SetCommBreak,
    SetCommState, SetCommTimeouts,
};
use windows_sys::Win32::Foundation::{
    ERROR_IO_PENDING, ERROR_OPERATION_ABORTED, ERROR_SEM_TIMEOUT, ERROR_TIMEOUT, FALSE,
    GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE, TRUE, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_OVERLAPPED, OPEN_EXISTING, ReadFile, WriteFile,
};
use windows_sys::Win32::System::IO::{
    CancelIoEx, GetOverlappedResult, OVERLAPPED, OVERLAPPED_0, OVERLAPPED_0_0,
};
use windows_sys::Win32::System::Threading::{
    CreateEventW, INFINITE, SetEvent, WaitForMultipleObjects, WaitForSingleObject,
};

use crate::{
    Config, EMPTY_READ_BACKOFF, FAST_EMPTY_READ, WRITE_GRACE, comm_timeouts, dcb_flags, dcb_parity,
    dcb_stop_bits, device_path, millis,
};

/// The port handle and the close signal, shared by the reader, the writer and the control. The port is closed when
/// the last of them is dropped; by then none of them has a request pending.
struct Shared {
    file: OwnedHandle,
    /// Manual-reset event, set once by [`Control::close`] and never reset: every later wait sees it.
    close: OwnedHandle,
    closed: AtomicBool,
}

impl Shared {
    fn file(&self) -> HANDLE {
        self.file.as_raw_handle() as HANDLE
    }

    fn close_event(&self) -> HANDLE {
        self.close.as_raw_handle() as HANDLE
    }

    fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }

    /// Waits up to `d` for close. Used only as a back-off for a driver that completes reads empty at once.
    #[allow(unsafe_code)]
    fn wait_for_close(&self, d: Duration) {
        // SAFETY: the close event is a valid handle owned by `self` for the duration of the call.
        unsafe { WaitForSingleObject(self.close_event(), millis(d)) };
    }

    /// Fails when the device is gone (an unplugged USB adapter fails `ClearCommError` too). Also clears a pending
    /// line error, which is harmless with `fAbortOnError` off.
    #[allow(unsafe_code)]
    fn check_alive(&self) -> io::Result<()> {
        let mut errors = 0u32;
        let mut stat = COMSTAT {
            _bitfield: 0,
            cbInQue: 0,
            cbOutQue: 0,
        };
        // SAFETY: valid handle; both out-pointers point at live locals.
        if unsafe { ClearCommError(self.file(), &mut errors, &mut stat) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

/// A fresh manual-reset event, not signalled.
#[allow(unsafe_code)]
fn event() -> io::Result<OwnedHandle> {
    // SAFETY: no security attributes and no name; the result is checked before use.
    let h = unsafe { CreateEventW(std::ptr::null(), TRUE, FALSE, std::ptr::null()) };
    if h == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `h` is a valid handle that nothing else owns.
    Ok(unsafe { OwnedHandle::from_raw_handle(h as RawHandle) })
}

fn overlapped(event: HANDLE) -> OVERLAPPED {
    OVERLAPPED {
        Internal: 0,
        InternalHigh: 0,
        Anonymous: OVERLAPPED_0 {
            Anonymous: OVERLAPPED_0_0 {
                Offset: 0,
                OffsetHigh: 0,
            },
        },
        hEvent: event,
    }
}

/// What ended the wait for an issued request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ended {
    Completed,
    Closed,
    TimedOut,
}

/// Waits until the request `ov` (already issued on `shared`'s port, with `event` as its event) completes, close is
/// signalled, or `limit_ms` passes. If it did not complete first it is cancelled. Either way this returns only once
/// the request has completed, with its byte count or error.
#[allow(unsafe_code)]
fn complete(
    shared: &Shared,
    ov: *const OVERLAPPED,
    event: HANDLE,
    limit_ms: u32,
) -> (Ended, io::Result<u32>) {
    let handles = [event, shared.close_event()];
    // SAFETY: both handles are valid events that outlive the call. With bWaitAll = FALSE the lowest signalled index
    // wins, so a request that completed is reported as completed even when close came at the same time.
    let w = unsafe { WaitForMultipleObjects(2, handles.as_ptr(), FALSE, limit_ms) };
    let ended = match w {
        WAIT_OBJECT_0 => Ended::Completed,
        WAIT_TIMEOUT => Ended::TimedOut,
        // The close event, or a failed wait (treated like close: cancel and drain).
        _ => Ended::Closed,
    };
    if ended != Ended::Completed {
        // SAFETY: `ov` is the request issued on this port. If it has completed meanwhile, this fails with
        // ERROR_NOT_FOUND and does nothing.
        unsafe { CancelIoEx(shared.file(), ov) };
    }
    let mut n = 0u32;
    // SAFETY: bWait = TRUE: returns only after the request has completed (a cancelled one completes promptly), so
    // the buffer and `*ov` are no longer in use when we return.
    let ok = unsafe { GetOverlappedResult(shared.file(), ov, &mut n, TRUE) };
    if ok == 0 {
        (ended, Err(io::Error::last_os_error()))
    } else {
        (ended, Ok(n))
    }
}

fn is_os_error(e: &io::Error, code: u32) -> bool {
    e.raw_os_error() == Some(code as i32)
}

fn closed_error() -> io::Error {
    io::Error::new(io::ErrorKind::BrokenPipe, "the port is closed")
}

/// Opens `path` (`COM3`, `COM12`, `\\.\COM12`) exclusively for overlapped I/O and applies `cfg`.
///
/// Errors: the OS error of the open (not found, access denied = in use), or `InvalidInput` when the driver rejects
/// the line settings.
#[allow(unsafe_code)]
pub fn open(path: &str, cfg: &Config) -> io::Result<(Reader, Writer, Control)> {
    let device = device_path(path);
    if device.contains('\0') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "port name contains NUL",
        ));
    }
    let wide: Vec<u16> = OsStr::new(&device).encode_wide().chain(Some(0)).collect();
    // SAFETY: `wide` is NUL-terminated and outlives the call; share mode 0 = exclusive; no security attributes,
    // no template.
    let h = unsafe {
        CreateFileW(
            wide.as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            0,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_OVERLAPPED,
            0,
        )
    };
    if h == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `h` is a valid handle that nothing else owns; it is closed when the last owner drops.
    let file = unsafe { OwnedHandle::from_raw_handle(h as RawHandle) };
    configure(&file, cfg)?;
    split(file, cfg.write_timeout)
}

/// Line settings and timeouts. `GetCommState`/`SetCommState`/`SetCommTimeouts` work on an overlapped handle.
#[allow(unsafe_code)]
fn configure(file: &OwnedHandle, cfg: &Config) -> io::Result<()> {
    let h = file.as_raw_handle() as HANDLE;
    let mut dcb = DCB {
        DCBlength: std::mem::size_of::<DCB>() as u32,
        BaudRate: 0,
        _bitfield: 0,
        wReserved: 0,
        XonLim: 0,
        XoffLim: 0,
        ByteSize: 0,
        Parity: 0,
        StopBits: 0,
        XonChar: 0,
        XoffChar: 0,
        ErrorChar: 0,
        EofChar: 0,
        EvtChar: 0,
        wReserved1: 0,
    };
    // SAFETY: valid handle; `dcb` is a live, correctly sized DCB.
    if unsafe { GetCommState(h, &mut dcb) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // Start from the driver's state (XonLim/XoffLim and the like keep the driver's defaults).
    dcb.BaudRate = cfg.baud;
    dcb._bitfield = dcb_flags(dcb._bitfield, cfg.parity, cfg.flow);
    dcb.ByteSize = cfg.data_bits;
    dcb.Parity = dcb_parity(cfg.parity);
    dcb.StopBits = dcb_stop_bits(cfg.stop_bits);
    dcb.XonChar = 0x11;
    dcb.XoffChar = 0x13;
    dcb.ErrorChar = 0;
    dcb.EofChar = 0x1a;
    // SAFETY: valid handle; `dcb` is live for the call.
    if unsafe { SetCommState(h, &dcb) } == 0 {
        let e = io::Error::last_os_error();
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("the port rejected the line settings ({e})"),
        ));
    }
    let t = comm_timeouts(cfg.write_timeout);
    let timeouts = COMMTIMEOUTS {
        ReadIntervalTimeout: t.read_interval,
        ReadTotalTimeoutMultiplier: t.read_total_multiplier,
        ReadTotalTimeoutConstant: t.read_total_constant,
        WriteTotalTimeoutMultiplier: t.write_total_multiplier,
        WriteTotalTimeoutConstant: t.write_total_constant,
    };
    // SAFETY: valid handle; `timeouts` is live for the call.
    if unsafe { SetCommTimeouts(h, &timeouts) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Splits an overlapped handle into reader, writer and control.
fn split(file: OwnedHandle, write_timeout: Duration) -> io::Result<(Reader, Writer, Control)> {
    let shared = Arc::new(Shared {
        file,
        close: event()?,
        closed: AtomicBool::new(false),
    });
    Ok((
        Reader {
            shared: shared.clone(),
            event: event()?,
        },
        Writer {
            shared: shared.clone(),
            event: event()?,
            limit_ms: millis(write_timeout.saturating_add(WRITE_GRACE)),
            write_timeout,
        },
        Control { shared },
    ))
}

/// The reading half. `read` blocks until data arrives, the device fails, or [`Control::close`]; it returns
/// `Ok(0)` only after close.
pub struct Reader {
    shared: Arc<Shared>,
    event: OwnedHandle,
}

impl Reader {
    #[allow(unsafe_code)]
    fn read_once(&mut self, buf: &mut [u8]) -> (Ended, io::Result<u32>) {
        let event = self.event.as_raw_handle() as HANDLE;
        let mut ov = overlapped(event);
        let ov: *mut OVERLAPPED = &mut ov;
        let len = u32::try_from(buf.len()).unwrap_or(u32::MAX);
        // SAFETY: valid handle; `buf` (exclusively borrowed) and `*ov` (this frame) outlive the request, because
        // `complete` returns only after it has completed. No byte-count pointer: overlapped requests report it
        // through GetOverlappedResult.
        let ok = unsafe {
            ReadFile(
                self.shared.file(),
                buf.as_mut_ptr(),
                len,
                std::ptr::null_mut(),
                ov,
            )
        };
        if ok == 0 {
            let e = io::Error::last_os_error();
            if !is_os_error(&e, ERROR_IO_PENDING) {
                // Not issued: nothing pending.
                return (Ended::Completed, Err(e));
            }
        }
        complete(&self.shared, ov, event, INFINITE)
    }
}

impl Read for Reader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        loop {
            if self.shared.is_closed() {
                return Ok(0);
            }
            let started = Instant::now();
            match self.read_once(buf) {
                // Bytes are returned even when close came at the same moment; the next call returns Ok(0).
                (_, Ok(n)) if n > 0 => return Ok(n as usize),
                (Ended::Closed | Ended::TimedOut, Ok(_)) => return Ok(0),
                (Ended::Closed | Ended::TimedOut, Err(e))
                    if is_os_error(&e, ERROR_OPERATION_ABORTED) =>
                {
                    return Ok(0);
                }
                (_, Err(e)) => return Err(e),
                (Ended::Completed, Ok(_)) => {
                    // Completed empty: READ_WAIT passed with no data, or the device is gone, or a driver that
                    // doesn't honour the read timeouts. The first is routine; the second fails here.
                    self.shared.check_alive()?;
                    if started.elapsed() < FAST_EMPTY_READ {
                        self.shared.wait_for_close(EMPTY_READ_BACKOFF);
                    }
                }
            }
        }
    }
}

/// The writing half. A write the device doesn't accept within the write timeout (flow control held) fails with
/// `TimedOut`; a write after [`Control::close`] fails with `BrokenPipe`.
pub struct Writer {
    shared: Arc<Shared>,
    event: OwnedHandle,
    limit_ms: u32,
    write_timeout: Duration,
}

impl Writer {
    #[allow(unsafe_code)]
    fn write_once(&mut self, buf: &[u8]) -> (Ended, io::Result<u32>) {
        let event = self.event.as_raw_handle() as HANDLE;
        let mut ov = overlapped(event);
        let ov: *mut OVERLAPPED = &mut ov;
        let len = u32::try_from(buf.len()).unwrap_or(u32::MAX);
        // SAFETY: as in `Reader::read_once`: `buf` and `*ov` outlive the request, `complete` waits for it.
        let ok = unsafe {
            WriteFile(
                self.shared.file(),
                buf.as_ptr(),
                len,
                std::ptr::null_mut(),
                ov,
            )
        };
        if ok == 0 {
            let e = io::Error::last_os_error();
            if !is_os_error(&e, ERROR_IO_PENDING) {
                return (Ended::Completed, Err(e));
            }
        }
        complete(&self.shared, ov, event, self.limit_ms)
    }

    fn timed_out(&self) -> io::Error {
        io::Error::new(
            io::ErrorKind::TimedOut,
            format!(
                "the device accepted nothing for {} s (flow control holding the line: XOFF or CTS low?)",
                self.write_timeout.as_secs()
            ),
        )
    }
}

impl Write for Writer {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        if self.shared.is_closed() {
            return Err(closed_error());
        }
        match self.write_once(buf) {
            // A partial write (the driver's timeout passed mid-way) is reported as such; write_all goes on.
            (_, Ok(n)) if n > 0 => Ok(n as usize),
            (Ended::Closed, _) => Err(closed_error()),
            (Ended::TimedOut, _) | (Ended::Completed, Ok(_)) => Err(self.timed_out()),
            (Ended::Completed, Err(e))
                if is_os_error(&e, ERROR_TIMEOUT) || is_os_error(&e, ERROR_SEM_TIMEOUT) =>
            {
                Err(self.timed_out())
            }
            (_, Err(e)) => Err(e),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        // A completed write is in the driver's buffer; waiting for the UART to drain it would block at 9600 baud.
        Ok(())
    }
}

/// BREAK and close. Shared between threads.
pub struct Control {
    shared: Arc<Shared>,
}

impl Control {
    /// Starts (`true`) or ends (`false`) a BREAK condition. Runs alongside a pending read.
    #[allow(unsafe_code)]
    pub fn set_break(&self, on: bool) -> io::Result<()> {
        let h = self.shared.file();
        // SAFETY: valid handle owned by `self.shared`.
        let ok = unsafe {
            if on {
                SetCommBreak(h)
            } else {
                ClearCommBreak(h)
            }
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    /// Ends the session: a pending read is cancelled and returns `Ok(0)`, a pending write is cancelled, and every
    /// later read returns `Ok(0)` and write fails. Never blocks.
    #[allow(unsafe_code)]
    pub fn close(&self) {
        self.shared.closed.store(true, Ordering::Release);
        // SAFETY: valid event handle owned by `self.shared`.
        unsafe { SetEvent(self.shared.close_event()) };
    }
}

/// These tests use a named pipe in place of the device: it is *not* a COM port (no line settings, no BREAK, no
/// COMMTIMEOUTS), so they cover this file's overlapped plumbing (concurrent read and write on one handle, close,
/// the far end going away), not a serial driver.
#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU32;
    use std::sync::mpsc;
    use windows_sys::Win32::Foundation::ERROR_PIPE_CONNECTED;
    use windows_sys::Win32::Storage::FileSystem::PIPE_ACCESS_DUPLEX;
    use windows_sys::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_TYPE_BYTE, PIPE_WAIT,
    };

    /// (device end: a synchronous pipe server, reader, writer, control on the overlapped client end).
    #[allow(unsafe_code)]
    fn pair() -> (std::fs::File, Reader, Writer, Control) {
        static N: AtomicU32 = AtomicU32::new(0);
        let name = format!(
            r"\\.\pipe\myxterm-comport-test-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        );
        let wide: Vec<u16> = OsStr::new(&name).encode_wide().chain(Some(0)).collect();
        // SAFETY: NUL-terminated name; result checked.
        let server = unsafe {
            CreateNamedPipeW(
                wide.as_ptr(),
                PIPE_ACCESS_DUPLEX,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
                1,
                4096,
                4096,
                0,
                std::ptr::null(),
            )
        };
        assert_ne!(
            server,
            INVALID_HANDLE_VALUE,
            "{}",
            io::Error::last_os_error()
        );
        // SAFETY: valid, unowned handle.
        let server = unsafe { OwnedHandle::from_raw_handle(server as RawHandle) };
        // SAFETY: as in `open`.
        let client = unsafe {
            CreateFileW(
                wide.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                0,
                std::ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED,
                0,
            )
        };
        assert_ne!(
            client,
            INVALID_HANDLE_VALUE,
            "{}",
            io::Error::last_os_error()
        );
        // SAFETY: valid, unowned handle.
        let client = unsafe { OwnedHandle::from_raw_handle(client as RawHandle) };
        // SAFETY: valid server handle, synchronous; the client is already connected.
        if unsafe { ConnectNamedPipe(server.as_raw_handle() as HANDLE, std::ptr::null_mut()) } == 0
        {
            let e = io::Error::last_os_error();
            assert!(is_os_error(&e, ERROR_PIPE_CONNECTED), "{e}");
        }
        let (r, w, c) = split(client, Duration::from_secs(5)).expect("split");
        (std::fs::File::from(server), r, w, c)
    }

    fn read_on_thread(mut r: Reader) -> mpsc::Receiver<io::Result<Vec<u8>>> {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut buf = [0u8; 256];
            let _ = tx.send(r.read(&mut buf).map(|n| buf[..n].to_vec()));
        });
        rx
    }

    /// The bug of issue #217: with a read pending, a write must go out at once instead of waiting for the read.
    #[test]
    fn a_write_does_not_wait_for_a_pending_read() {
        let (mut device, reader, mut writer, _control) = pair();
        let rx = read_on_thread(reader);
        std::thread::sleep(Duration::from_millis(200)); // the read is now pending
        let t = Instant::now();
        writer.write_all(b"ls\r").expect("write");
        assert!(
            t.elapsed() < Duration::from_millis(500),
            "{:?}",
            t.elapsed()
        );
        let mut got = [0u8; 3];
        device.read_exact(&mut got).expect("device read");
        assert_eq!(&got, b"ls\r");
        // The echo reaches the pending read.
        device.write_all(b"ls\r\n$ ").expect("device write");
        let echoed = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("reader answered")
            .expect("read ok");
        assert!(
            b"ls\r\n$ ".starts_with(&echoed) && !echoed.is_empty(),
            "{echoed:?}"
        );
    }

    #[test]
    fn close_ends_a_pending_read_at_once() {
        let (_device, reader, mut writer, control) = pair();
        let rx = read_on_thread(reader);
        std::thread::sleep(Duration::from_millis(200));
        let t = Instant::now();
        control.close();
        let r = rx
            .recv_timeout(Duration::from_secs(2))
            .expect("reader woke");
        assert_eq!(r.expect("clean end").len(), 0);
        assert!(t.elapsed() < Duration::from_secs(1), "{:?}", t.elapsed());
        let e = writer.write(b"x").expect_err("closed");
        assert_eq!(e.kind(), io::ErrorKind::BrokenPipe);
    }

    #[test]
    fn data_already_waiting_is_read_before_close_ends_the_stream() {
        let (mut device, mut reader, _writer, control) = pair();
        device.write_all(b"login: ").expect("device write");
        let mut buf = [0u8; 64];
        let n = reader.read(&mut buf).expect("read");
        assert_eq!(&buf[..n], b"login: ");
        control.close();
        assert_eq!(reader.read(&mut buf).expect("after close"), 0);
    }

    #[test]
    fn the_far_end_going_away_is_an_error_not_a_hang() {
        let (device, reader, _writer, _control) = pair();
        let rx = read_on_thread(reader);
        std::thread::sleep(Duration::from_millis(200));
        drop(device);
        let r = rx
            .recv_timeout(Duration::from_secs(2))
            .expect("reader woke");
        assert!(r.is_err(), "{r:?}");
    }
}
