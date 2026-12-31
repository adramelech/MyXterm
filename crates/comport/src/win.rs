//! The Windows calls: open a COM port for overlapped I/O, configure it, read, write, BREAK and close.
//!
//! Every `unsafe` block in the crate is in this file. The invariant they rely on: **a request is never left pending
//! when the function that issued it returns.** It holds by construction: every request is issued through a
//! [`Pending`] guard, which borrows the request's `OVERLAPPED` and, on every way out (return, early return, panic),
//! either has already collected the result or cancels the request and waits for it to complete. So the caller's
//! buffer and the `OVERLAPPED` on its stack are never touched by the OS after they are gone, and no request is
//! outstanding when the last handle is closed. Only the thread that issued a request ever cancels it;
//! [`Control::close`] just sets a flag and an event, so there is no cross-thread cancel to race.

use std::ffi::OsStr;
use std::io::{self, Read, Write};
use std::marker::PhantomData;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use windows_sys::Win32::Devices::Communication::{
    CLRDTR, CLRRTS, COMMTIMEOUTS, COMSTAT, ClearCommBreak, ClearCommError, DCB, EscapeCommFunction,
    GetCommModemStatus, GetCommState, MS_CTS_ON, MS_DSR_ON, MS_RING_ON, MS_RLSD_ON, SETDTR, SETRTS,
    SetCommBreak, SetCommState, SetCommTimeouts, SetupComm,
};
use windows_sys::Win32::Foundation::{
    BOOL, ERROR_IO_PENDING, ERROR_NOT_FOUND, ERROR_OPERATION_ABORTED, ERROR_SEM_TIMEOUT,
    ERROR_TIMEOUT, FALSE, GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE, TRUE,
    WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_OVERLAPPED, OPEN_EXISTING, ReadFile, SECURITY_IDENTIFICATION,
    SECURITY_SQOS_PRESENT, WriteFile,
};
use windows_sys::Win32::System::IO::{
    CancelIoEx, GetOverlappedResult, OVERLAPPED, OVERLAPPED_0, OVERLAPPED_0_0,
};
use windows_sys::Win32::System::Threading::{
    CreateEventW, INFINITE, SetEvent, WaitForMultipleObjects, WaitForSingleObject,
};

use crate::{
    Config, EMPTY_READ_BACKOFF, FAST_EMPTY_READ, WRITE_GRACE, comm_timeouts, dcb_flags, dcb_parity,
    dcb_stop_bits, device_path, millis, pipe_path,
};

/// `WaitForMultipleObjects` result for the second handle (the close event).
const WAIT_CLOSE: u32 = WAIT_OBJECT_0 + 1;

/// The port handle and the close signal, shared by the reader, the writer and the control. The port is closed when
/// the last of them is dropped; by then none of them has a request pending.
struct Shared {
    file: OwnedHandle,
    /// Manual-reset event, set once by [`Control::close`] and never reset: every later wait sees it.
    close: OwnedHandle,
    closed: AtomicBool,
    /// A named pipe: it has no line to ask about.
    pipe: bool,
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
        if self.pipe {
            // Whoever serves it wrote nothing at all, which is allowed. A pipe that is gone fails the next read.
            return Ok(());
        }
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

/// One overlapped request issued from this thread on `shared`'s port, with the `OVERLAPPED` it borrows.
///
/// Created just before the `ReadFile`/`WriteFile` call and counted as in flight from then on. Its result is collected
/// by [`Pending::finish`]; if the guard is dropped any other way (a future early return, a panic), `Drop` cancels the
/// request and waits for it. The borrow of the `OVERLAPPED` makes the compiler keep it alive until then; the data
/// buffer is the caller's `&mut [u8]`/`&[u8]` argument, which outlives every local of the issuing function.
struct Pending<'a> {
    shared: &'a Shared,
    ov: *mut OVERLAPPED,
    event: HANDLE,
    in_flight: bool,
    _ov: PhantomData<&'a mut OVERLAPPED>,
}

impl<'a> Pending<'a> {
    fn new(shared: &'a Shared, ov: &'a mut OVERLAPPED) -> Pending<'a> {
        let event = ov.hEvent;
        Pending {
            shared,
            ov,
            event,
            // A request that was never issued is harmless to "drain": `Internal` is still 0, not STATUS_PENDING,
            // so GetOverlappedResult returns at once.
            in_flight: true,
            _ov: PhantomData,
        }
    }

    /// Collects the result of the issuing call `ok` (its BOOL return value), read right after the call so that
    /// `GetLastError` is still its error.
    fn finish(mut self, ok: BOOL, limit_ms: u32) -> (Ended, io::Result<u32>) {
        if ok != 0 {
            // Completed inline: collect the result without waiting on the event (no assumption that the event was
            // signalled; GetOverlappedResult doesn't block for a completed request).
            return (Ended::Completed, self.drain());
        }
        let e = io::Error::last_os_error();
        if !is_os_error(&e, ERROR_IO_PENDING) {
            // Not issued: nothing is in flight.
            self.in_flight = false;
            return (Ended::Completed, Err(e));
        }
        self.wait(limit_ms)
    }

    /// Waits for completion, close or `limit_ms`; cancels if completion didn't come first; then drains.
    #[allow(unsafe_code)]
    fn wait(&mut self, limit_ms: u32) -> (Ended, io::Result<u32>) {
        let handles = [self.event, self.shared.close_event()];
        // SAFETY: both handles are valid events that outlive the call. With bWaitAll = FALSE the lowest signalled
        // index wins, so a request that completed is reported as completed even when close came at the same time.
        let w = unsafe { WaitForMultipleObjects(2, handles.as_ptr(), FALSE, limit_ms) };
        let ended = match w {
            WAIT_OBJECT_0 => Ended::Completed,
            WAIT_CLOSE => Ended::Closed,
            WAIT_TIMEOUT => Ended::TimedOut,
            _ => {
                // The wait itself failed: that's an error, not a close (the port is still open).
                let e = io::Error::last_os_error();
                self.cancel();
                return match self.drain() {
                    Ok(n) if n > 0 => (Ended::Completed, Ok(n)),
                    _ => (
                        Ended::Completed,
                        Err(io::Error::other(format!(
                            "waiting for the serial port failed ({e})"
                        ))),
                    ),
                };
            }
        };
        if ended != Ended::Completed {
            self.cancel();
        }
        (ended, self.drain())
    }

    /// Asks the driver to end the request early. Failing with ERROR_NOT_FOUND means it already completed; any other
    /// failure means `drain` waits until the request ends by itself, so it is logged to make a stuck close
    /// diagnosable.
    #[allow(unsafe_code)]
    fn cancel(&self) {
        // SAFETY: `self.ov` is the request issued on this port from this thread, still alive (borrowed for 'a).
        if unsafe { CancelIoEx(self.shared.file(), self.ov) } == 0 {
            let e = io::Error::last_os_error();
            if !is_os_error(&e, ERROR_NOT_FOUND) {
                eprintln!(
                    "myxterm: serial: couldn't cancel a pending request ({e}); waiting for the driver to end it"
                );
            }
        }
    }

    /// Waits until the request has completed and returns its byte count or error. After this nothing is in flight.
    #[allow(unsafe_code)]
    fn drain(&mut self) -> io::Result<u32> {
        let mut n = 0u32;
        // SAFETY: valid handle and the request's own OVERLAPPED. bWait = TRUE: returns only once the request has
        // completed (a cancelled one completes promptly on a working driver), so the buffer and `*self.ov` are no
        // longer in use afterwards.
        let ok = unsafe { GetOverlappedResult(self.shared.file(), self.ov, &mut n, TRUE) };
        self.in_flight = false;
        if ok == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(n)
        }
    }
}

impl Drop for Pending<'_> {
    fn drop(&mut self) {
        if self.in_flight {
            self.cancel();
            let _ = self.drain();
        }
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
/// Errors: `InvalidInput` for a name that isn't a device name ([`device_path`]) or line settings the driver rejects;
/// otherwise the OS error of the open (not found, access denied = in use).
#[allow(unsafe_code)]
pub fn open(path: &str, cfg: &Config) -> io::Result<(Reader, Writer, Control)> {
    let device = device_path(path).map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
    let wide: Vec<u16> = OsStr::new(&device).encode_wide().chain(Some(0)).collect();
    // SAFETY: `wide` is NUL-terminated (and has no other NUL: `device_path` allows only [A-Za-z0-9_.-] after the
    // prefix) and outlives the call; share mode 0 = exclusive; no security attributes, no template.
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
    // SAFETY: `h` is a valid handle that nothing else owns; it is closed when the last owner drops (also when
    // `configure` fails below).
    let file = unsafe { OwnedHandle::from_raw_handle(h as RawHandle) };
    configure(&file, cfg)?;
    split(file, cfg.write_timeout, false)
}

/// Opens a named pipe of this computer as if it were a port: the same overlapped reads and writes, no line settings.
///
/// Errors: `InvalidInput` for anything but such a pipe ([`pipe_path`]); otherwise the OS error of the open (not found,
/// all instances busy, access denied).
#[allow(unsafe_code)]
pub fn open_pipe(path: &str, write_timeout: Duration) -> io::Result<(Reader, Writer, Control)> {
    let pipe = pipe_path(path).map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
    let wide: Vec<u16> = OsStr::new(&pipe).encode_wide().chain(Some(0)).collect();
    // SAFETY: `wide` is NUL-terminated (`pipe_path` refuses control characters, so it has no other NUL) and outlives the
    // call; no security attributes, no template. The SQOS flags let whoever serves the pipe see who the user is, never
    // act as him: MyXterm may run as administrator here, and any program can make a pipe with the expected name.
    let h = unsafe {
        CreateFileW(
            wide.as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            0,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
            0,
        )
    };
    if h == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `h` is a valid handle that nothing else owns.
    let file = unsafe { OwnedHandle::from_raw_handle(h as RawHandle) };
    split(file, write_timeout, true)
}

/// Line settings and timeouts. `GetCommState`/`SetCommState`/`SetCommTimeouts` work on an overlapped handle.
#[allow(unsafe_code)]
fn configure(file: &OwnedHandle, cfg: &Config) -> io::Result<()> {
    let h = file.as_raw_handle() as HANDLE;
    // Room for a fast line (1.5 Mbaud fills the usual 4 KiB in 27 ms). A wish: a driver may keep its own size.
    // SAFETY: valid handle, no pointers.
    unsafe { SetupComm(h, 64 * 1024, 4096) };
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
        let e = io::Error::last_os_error();
        return Err(io::Error::new(
            e.kind(),
            format!("the device doesn't answer as a serial port ({e})"),
        ));
    }
    // Start from the driver's state (XonLim/XoffLim and the like keep the driver's defaults).
    dcb.BaudRate = cfg.baud;
    dcb._bitfield = dcb_flags(dcb._bitfield, cfg.parity, cfg.flow, cfg.lines_off);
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
fn split(
    file: OwnedHandle,
    write_timeout: Duration,
    pipe: bool,
) -> io::Result<(Reader, Writer, Control)> {
    let shared = Arc::new(Shared {
        file,
        close: event()?,
        closed: AtomicBool::new(false),
        pipe,
    });
    Ok((
        Reader {
            shared: shared.clone(),
            event: event()?,
            noted_fast_empty_reads: false,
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
    noted_fast_empty_reads: bool,
}

impl Reader {
    #[allow(unsafe_code)]
    fn read_once(&mut self, buf: &mut [u8]) -> (Ended, io::Result<u32>) {
        let mut ov = overlapped(self.event.as_raw_handle() as HANDLE);
        let req = Pending::new(&self.shared, &mut ov);
        let len = u32::try_from(buf.len()).unwrap_or(u32::MAX);
        // SAFETY: valid handle. `buf` is the caller's exclusive borrow and outlives `req`; `*req.ov` is borrowed by
        // `req`, which collects the result (or cancels and drains) before either goes away. No byte-count pointer:
        // overlapped requests report it through GetOverlappedResult.
        let ok = unsafe {
            ReadFile(
                self.shared.file(),
                buf.as_mut_ptr(),
                len,
                std::ptr::null_mut(),
                req.ov,
            )
        };
        req.finish(ok, INFINITE)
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
                        // The third: back off instead of spinning (see "Known limits" in the crate docs).
                        if !self.noted_fast_empty_reads {
                            self.noted_fast_empty_reads = true;
                            eprintln!(
                                "myxterm: serial: the port's driver ends reads at once with no data; \
                                 polling it every {} ms while idle",
                                EMPTY_READ_BACKOFF.as_millis()
                            );
                        }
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
        let mut ov = overlapped(self.event.as_raw_handle() as HANDLE);
        let req = Pending::new(&self.shared, &mut ov);
        let len = u32::try_from(buf.len()).unwrap_or(u32::MAX);
        // SAFETY: as in `Reader::read_once`: `buf` and `*req.ov` outlive the request, `req` collects or drains it.
        let ok = unsafe {
            WriteFile(
                self.shared.file(),
                buf.as_ptr(),
                len,
                std::ptr::null_mut(),
                req.ov,
            )
        };
        req.finish(ok, self.limit_ms)
    }

    fn timed_out(&self) -> io::Error {
        if self.shared.pipe {
            return io::Error::new(
                io::ErrorKind::TimedOut,
                "the virtual machine takes no input",
            );
        }
        io::Error::new(
            io::ErrorKind::TimedOut,
            format!(
                "the device accepted nothing for {} s (flow control holding the line: XOFF or CTS low?)",
                self.write_timeout.as_secs_f32()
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

/// BREAK and close. Shared between threads. Dropping it closes the port's session too, so a reader blocked on a
/// port nobody can close any more ends instead of holding the port.
pub struct Control {
    shared: Arc<Shared>,
}

impl Control {
    /// Only a port has a line behind it.
    fn wire(&self) -> io::Result<()> {
        if self.shared.pipe {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "a virtual serial port has no BREAK and no control lines",
            ));
        }
        Ok(())
    }

    /// Starts (`true`) or ends (`false`) a BREAK condition. Runs alongside a pending read.
    #[allow(unsafe_code)]
    pub fn set_break(&self, on: bool) -> io::Result<()> {
        self.wire()?;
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

    /// Switches DTR. Runs alongside a pending read.
    pub fn set_dtr(&self, on: bool) -> io::Result<()> {
        self.escape(if on { SETDTR } else { CLRDTR })
    }

    /// Switches RTS; the driver refuses it while RTS/CTS flow control has the line.
    pub fn set_rts(&self, on: bool) -> io::Result<()> {
        self.escape(if on { SETRTS } else { CLRRTS })
    }

    #[allow(unsafe_code)]
    fn escape(&self, what: u32) -> io::Result<()> {
        self.wire()?;
        // SAFETY: valid handle owned by `self.shared`; `what` is one of the documented functions.
        if unsafe { EscapeCommFunction(self.shared.file(), what) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    /// What the device sets: CTS, DSR, DCD, RI. Runs alongside a pending read.
    #[allow(unsafe_code)]
    pub fn device_lines(&self) -> io::Result<(bool, bool, bool, bool)> {
        self.wire()?;
        let mut now = 0u32;
        // SAFETY: valid handle owned by `self.shared`; `now` lives across the call.
        if unsafe { GetCommModemStatus(self.shared.file(), &mut now) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let on = |bit: u32| now & bit != 0;
        Ok((on(MS_CTS_ON), on(MS_DSR_ON), on(MS_RLSD_ON), on(MS_RING_ON)))
    }

    /// Ends the session: a pending read is cancelled and returns `Ok(0)`, a pending write is cancelled, and every
    /// later read returns `Ok(0)` and write fails. Never blocks. (The reader or writer thread itself returns once
    /// the driver completes the cancelled request; see "Known limits" in the crate docs.)
    #[allow(unsafe_code)]
    pub fn close(&self) {
        self.shared.closed.store(true, Ordering::Release);
        // SAFETY: valid event handle owned by `self.shared`.
        unsafe { SetEvent(self.shared.close_event()) };
    }
}

impl Drop for Control {
    fn drop(&mut self) {
        self.close();
    }
}

/// These tests use a named pipe in place of the device: it is *not* a COM port (no line settings, no BREAK, no
/// COMMTIMEOUTS), so they cover this file's overlapped plumbing (concurrent read and write on one handle, close,
/// cancel, the write limit, the far end going away), not a serial driver.
#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU32;
    use std::sync::{Barrier, mpsc};
    use windows_sys::Win32::Foundation::ERROR_PIPE_CONNECTED;
    use windows_sys::Win32::Storage::FileSystem::PIPE_ACCESS_DUPLEX;
    use windows_sys::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_TYPE_BYTE, PIPE_TYPE_MESSAGE,
        PIPE_WAIT,
    };

    /// (device end: a synchronous pipe server, reader, writer, control on the overlapped client end).
    fn pair() -> (std::fs::File, Reader, Writer, Control) {
        pair_with(Duration::from_secs(5))
    }

    #[allow(unsafe_code)]
    fn pair_with(write_timeout: Duration) -> (std::fs::File, Reader, Writer, Control) {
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
        let (r, w, c) = split(client, write_timeout, false).expect("split");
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

    /// Writes until a write fails (the device end never reads, so the pipe fills and a write stays pending).
    fn write_until_error(w: &mut Writer) -> io::Error {
        let chunk = [0x55u8; 16 * 1024];
        let mut sent = 0usize;
        loop {
            match w.write(&chunk) {
                Ok(n) => {
                    sent += n;
                    assert!(sent < 64 * 1024 * 1024, "the pipe never filled");
                }
                Err(e) => return e,
            }
        }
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

    /// Dropping the last `Control` without calling `close` still ends a blocked reader (review F9).
    #[test]
    fn dropping_the_control_ends_a_pending_read() {
        let (_device, reader, _writer, control) = pair();
        let rx = read_on_thread(reader);
        std::thread::sleep(Duration::from_millis(200));
        drop(control);
        let r = rx
            .recv_timeout(Duration::from_secs(2))
            .expect("reader woke");
        assert_eq!(r.expect("clean end").len(), 0);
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

    /// A write the device never takes: the writer's own limit (write timeout + WRITE_GRACE) cancels it, drains it
    /// and reports `TimedOut` (review F1; a pipe ignores COMMTIMEOUTS, so this is the guard path).
    #[test]
    fn a_write_that_never_completes_times_out() {
        let (_device, _reader, mut writer, _control) = pair_with(Duration::from_millis(200));
        let t = Instant::now();
        let e = write_until_error(&mut writer);
        assert_eq!(e.kind(), io::ErrorKind::TimedOut, "{e}");
        assert!(e.to_string().contains("flow control"), "{e}");
        let took = t.elapsed();
        assert!(
            took >= Duration::from_millis(2000) && took < Duration::from_secs(10),
            "{took:?}"
        );
    }

    /// Close while a write is pending: the writer returns `BrokenPipe` at once, not after its limit (review F1).
    #[test]
    fn close_ends_a_pending_write_at_once() {
        let (_device, _reader, mut writer, control) = pair_with(Duration::from_secs(30));
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let e = write_until_error(&mut writer);
            let _ = tx.send((e.kind(), Instant::now()));
        });
        // Long enough for the pipe to fill and a write to be pending.
        std::thread::sleep(Duration::from_millis(500));
        let t = Instant::now();
        control.close();
        let (kind, at) = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("writer woke");
        assert_eq!(kind, io::ErrorKind::BrokenPipe);
        assert!(at.duration_since(t) < Duration::from_secs(1));
    }

    /// Close racing a byte's arrival, many times: every round ends with the byte or a clean end, never a hang, and
    /// after close the reader always reports the end (review F1).
    #[test]
    fn close_racing_data_never_hangs() {
        for round in 0..300 {
            let (mut device, mut reader, _writer, control) = pair();
            let (tx, rx) = mpsc::channel();
            std::thread::spawn(move || {
                let mut buf = [0u8; 16];
                let first = reader.read(&mut buf).map(|n| buf[..n].to_vec());
                let second = reader.read(&mut buf);
                let _ = tx.send((first, second));
            });
            let go = Arc::new(Barrier::new(2));
            let go2 = go.clone();
            let feeder = std::thread::spawn(move || {
                go2.wait();
                // The far end may already see the pipe closed later on; only the timing matters here.
                let _ = device.write_all(b"x");
                device
            });
            go.wait();
            control.close();
            let (first, second) = rx
                .recv_timeout(Duration::from_secs(5))
                .unwrap_or_else(|_| panic!("round {round}: the reader hung"));
            let first = first.unwrap_or_else(|e| panic!("round {round}: {e}"));
            assert!(
                first.is_empty() || first == b"x",
                "round {round}: {first:?}"
            );
            assert_eq!(
                second.unwrap_or_else(|e| panic!("round {round}: {e}")),
                0,
                "round {round}: after close"
            );
            let _ = feeder.join();
        }
    }

    /// A virtual machine's pipe (SER-101): opened by its name, both ways, also after an empty message; busy while
    /// somebody has it; then gone.
    #[allow(unsafe_code)]
    #[test]
    fn a_pipe_is_opened_by_name() {
        let name = format!(r"\\.\pipe\myxterm vm {}", std::process::id());
        let gone = |e: io::Error| assert!(is_os_error(&e, 2), "{e}");
        gone(
            open_pipe(&name, Duration::from_secs(5))
                .err()
                .expect("not there"),
        );
        let wide: Vec<u16> = OsStr::new(&name).encode_wide().chain(Some(0)).collect();
        // SAFETY: NUL-terminated name; result checked.
        let server = unsafe {
            CreateNamedPipeW(
                wide.as_ptr(),
                PIPE_ACCESS_DUPLEX,
                PIPE_TYPE_MESSAGE | PIPE_READMODE_BYTE | PIPE_WAIT,
                1,
                4096,
                4096,
                0,
                std::ptr::null(),
            )
        };
        assert_ne!(server, INVALID_HANDLE_VALUE);
        // SAFETY: valid, unowned handle.
        let mut vm =
            std::fs::File::from(unsafe { OwnedHandle::from_raw_handle(server as RawHandle) });
        let (mut r, mut w, c) = open_pipe(&name, Duration::from_secs(5)).expect("open");
        // SAFETY: valid server handle, synchronous; the client is already connected.
        if unsafe { ConnectNamedPipe(server, std::ptr::null_mut()) } == 0 {
            let e = io::Error::last_os_error();
            assert!(is_os_error(&e, ERROR_PIPE_CONNECTED), "{e}");
        }
        let busy = open_pipe(&name, Duration::from_secs(5))
            .err()
            .expect("busy");
        assert!(is_os_error(&busy, 231), "{busy}");

        w.write_all(b"root\r").expect("write");
        let mut got = [0u8; 5];
        vm.read_exact(&mut got).expect("the machine reads");
        assert_eq!(&got, b"root\r");
        // A pipe of messages (the server chooses) also delivers an empty one.
        let waiting = std::thread::spawn(move || {
            let mut buf = [0u8; 64];
            let n = r.read(&mut buf).expect("read");
            (r, buf[..n].to_vec())
        });
        std::thread::sleep(Duration::from_millis(200));
        let mut n = 0u32;
        // SAFETY: valid handle; nothing is written, so no buffer is read.
        unsafe { WriteFile(server, got.as_ptr(), 0, &mut n, std::ptr::null_mut()) };
        std::thread::sleep(Duration::from_millis(100));
        vm.write_all(b"login: ").expect("the machine writes");
        let (mut r, seen) = waiting.join().expect("still reading");
        assert_eq!(seen, b"login: ");

        for e in [
            c.set_break(true),
            c.set_dtr(true),
            c.device_lines().map(|_| ()),
        ] {
            assert_eq!(e.expect_err("no line").kind(), io::ErrorKind::Unsupported);
        }
        drop(vm);
        assert!(r.read(&mut [0; 8]).is_err(), "the machine was turned off");
        for bad in [r"\\host\pipe\vm", r"\\.\pipe\..\C:"] {
            let e = open_pipe(bad, Duration::from_secs(5)).err().expect(bad);
            assert_eq!(e.kind(), io::ErrorKind::InvalidInput);
        }
    }

    /// `open` runs `configure`: on a device that isn't a serial port (NUL) it fails instead of handing out halves,
    /// and the handle it opened is closed with the error (review F1).
    #[test]
    fn open_refuses_a_device_that_is_not_a_serial_port() {
        let cfg = Config {
            baud: 115_200,
            data_bits: 8,
            parity: crate::Parity::None,
            stop_bits: 1,
            flow: crate::Flow::None,
            lines_off: false,
            write_timeout: Duration::from_secs(5),
        };
        // NUL passes the name check, opens, and then fails GetCommState or SetCommState.
        let e = open(r"\\.\NUL", &cfg).err().expect("NUL is no serial port");
        assert!(!e.to_string().contains("port name"), "{e}");
        // Names that aren't device names never reach CreateFileW.
        for bad in [
            r"\\host\share\x",
            r"\\.\UNC\host\share\x",
            r"C:\Windows\win.ini",
        ] {
            let e = open(bad, &cfg).err().expect(bad);
            assert_eq!(e.kind(), io::ErrorKind::InvalidInput, "{bad}: {e}");
        }
    }
}
