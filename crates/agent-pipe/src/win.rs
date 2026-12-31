//! The Windows calls. Every `unsafe` block of the crate is in this file.
//!
//! The invariant they rely on (the one crates/comport keeps): **an overlapped request is never left pending when the
//! function that issued it returns.** Every request goes through a [`Pending`] guard that borrows its `OVERLAPPED`
//! and, on every way out (return, early return, panic), has either collected the result or cancelled the request and
//! waited for it to complete. So the caller's buffer and the `OVERLAPPED` on the stack are never touched by the OS
//! after they are gone, and no request is outstanding when the last handle is closed. Only the thread that issued a
//! request cancels it; [`Control::shutdown`] sets a flag and an event (and, on the app's side, disconnects the pipe),
//! so there is no cross-thread cancel to race.

use std::ffi::OsStr;
use std::io::{self, Read, Write};
use std::marker::PhantomData;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    BOOL, ERROR_ACCESS_DENIED, ERROR_BROKEN_PIPE, ERROR_IO_PENDING, ERROR_NO_DATA, ERROR_NOT_FOUND,
    ERROR_OPERATION_ABORTED, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, ERROR_PIPE_NOT_CONNECTED,
    FALSE, GENERIC_READ, GENERIC_WRITE, HANDLE, HLOCAL, INVALID_HANDLE_VALUE, LocalFree, PSID,
    TRUE, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityInfo,
    SDDL_REVISION_1, SE_KERNEL_OBJECT,
};
use windows_sys::Win32::Security::{
    ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, ACL_SIZE_INFORMATION, AclSizeInformation,
    DACL_SECURITY_INFORMATION, GetAce, GetAclInformation, GetTokenInformation,
    LABEL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, RevertToSelf,
    SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER, TokenUser,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, OPEN_EXISTING,
    PIPE_ACCESS_DUPLEX, ReadFile, SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT, WriteFile,
};
use windows_sys::Win32::System::Console::{
    ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE,
};
use windows_sys::Win32::System::IO::{
    CancelIoEx, GetOverlappedResult, OVERLAPPED, OVERLAPPED_0, OVERLAPPED_0_0,
};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, GetNamedPipeServerProcessId,
    ImpersonateNamedPipeClient, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE,
    PIPE_WAIT, WaitNamedPipeW,
};
use windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows_sys::Win32::System::Threading::{
    CreateEventW, GetCurrentProcess, GetCurrentProcessId, GetCurrentThread, INFINITE, OpenProcess,
    OpenProcessToken, OpenThreadToken, PROCESS_QUERY_LIMITED_INFORMATION, SetEvent,
    WaitForMultipleObjects,
};

use crate::contract::{WriteVerdict, judge};

/// Each direction's pipe buffer. A `run_command` frame is about 20 KiB at most.
const BUFFER: u32 = 64 * 1024;
/// `WaitForMultipleObjects` result for the second handle (the stop or close event).
const WAIT_SECOND: u32 = WAIT_OBJECT_0 + 1;
/// `ACE_HEADER::AceType` of an access-allowed entry (winnt.h).
const ACCESS_ALLOWED_ACE_TYPE: u8 = 0;
/// `ACE_HEADER::AceType` of a mandatory integrity label (winnt.h).
const SYSTEM_MANDATORY_LABEL_ACE_TYPE: u8 = 0x11;
/// `SECURITY_MANDATORY_MEDIUM_RID`: a pipe labelled below this was made by a sandboxed process.
pub const MEDIUM_INTEGRITY: u32 = 0x2000;
/// Every pipe name starts with this: a local pipe, never `\\host\pipe\…` (which would authenticate to that host).
const LOCAL_PIPE_PREFIX: &str = r"\\.\pipe\";
/// How long a bridge waits, in all, for a free instance when every instance is busy.
const BUSY_WAIT: Duration = Duration::from_secs(2);

fn millis(d: Duration) -> u32 {
    d.as_millis().min(u128::from(INFINITE - 1)) as u32
}

fn wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(Some(0)).collect()
}

fn is_os_error(e: &io::Error, code: u32) -> bool {
    e.raw_os_error() == Some(code as i32)
}

fn closed_error() -> io::Error {
    io::Error::new(io::ErrorKind::BrokenPipe, "the agents connection is closed")
}

/// Memory the OS allocated with `LocalAlloc` (a SID string, a security descriptor), freed on drop.
struct Local(*mut core::ffi::c_void);

impl Drop for Local {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: the pointer came from an API documented to allocate it with LocalAlloc, and is freed once.
            unsafe { LocalFree(self.0 as HLOCAL) };
        }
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

#[allow(unsafe_code)]
fn set_event(h: &OwnedHandle) {
    // SAFETY: a valid event handle, owned by the caller for the duration of the call.
    unsafe { SetEvent(raw(h)) };
}

fn raw(h: &OwnedHandle) -> HANDLE {
    h.as_raw_handle() as HANDLE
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
    /// The stop (listener) or close (connection) event was set.
    Stopped,
    TimedOut,
}

/// A finished request: how the wait ended, the bytes the OS counted, and its error if it failed.
struct Done {
    ended: Ended,
    n: usize,
    err: Option<io::Error>,
}

/// One overlapped request issued from this thread on `file`, with the `OVERLAPPED` it borrows.
///
/// Created just before the call that issues the request. Its result is collected by [`Pending::finish`]; if the guard
/// is dropped any other way (an early return, a panic), `Drop` cancels the request and waits for it. The borrow of
/// the `OVERLAPPED` makes the compiler keep it alive until then; the data buffer is the caller's argument, which
/// outlives every local of the issuing function.
struct Pending<'a> {
    file: HANDLE,
    stop: HANDLE,
    ov: *mut OVERLAPPED,
    event: HANDLE,
    in_flight: bool,
    _ov: PhantomData<&'a mut OVERLAPPED>,
}

impl<'a> Pending<'a> {
    fn new(file: HANDLE, stop: HANDLE, ov: &'a mut OVERLAPPED) -> Pending<'a> {
        let event = ov.hEvent;
        Pending {
            file,
            stop,
            ov,
            event,
            // A request that was never issued is harmless to drain: `Internal` is still 0, not STATUS_PENDING, so
            // GetOverlappedResult returns at once.
            in_flight: true,
            _ov: PhantomData,
        }
    }

    /// Collects the result of the issuing call `ok` (its BOOL return value), read right after the call so that
    /// `GetLastError` is still its error. Waits at most `limit_ms` (or until the stop event).
    fn finish(mut self, ok: BOOL, limit_ms: u32) -> Done {
        if ok != 0 {
            return self.drain(Ended::Completed);
        }
        let e = io::Error::last_os_error();
        if !is_os_error(&e, ERROR_IO_PENDING) {
            // Failed without being queued. Nothing is in flight; the count is what the OS recorded, normally 0.
            self.in_flight = false;
            return Done {
                ended: Ended::Completed,
                n: self.transferred(),
                err: Some(e),
            };
        }
        self.wait(limit_ms)
    }

    /// Waits for completion, stop or `limit_ms`; cancels unless completion came first; then drains.
    #[allow(unsafe_code)]
    fn wait(&mut self, limit_ms: u32) -> Done {
        let handles = [self.event, self.stop];
        // SAFETY: both handles are valid events that outlive the call. With bWaitAll = FALSE the lowest signalled
        // index wins, so a request that completed is reported as completed even when stop came at the same time.
        let w = unsafe { WaitForMultipleObjects(2, handles.as_ptr(), FALSE, limit_ms) };
        let ended = match w {
            WAIT_OBJECT_0 => Ended::Completed,
            WAIT_SECOND => Ended::Stopped,
            WAIT_TIMEOUT => Ended::TimedOut,
            // The wait itself failed: end the request as if stopped; the drained result still decides.
            _ => Ended::Stopped,
        };
        if ended != Ended::Completed {
            self.cancel();
        }
        self.drain(ended)
    }

    /// Asks the driver to end the request early. ERROR_NOT_FOUND means it already completed; on any other failure
    /// `drain` waits until it ends by itself.
    #[allow(unsafe_code)]
    fn cancel(&self) {
        // SAFETY: `self.ov` is the request issued on `file` from this thread, still alive (borrowed for 'a).
        if unsafe { CancelIoEx(self.file, self.ov) } == 0 {
            let e = io::Error::last_os_error();
            if !is_os_error(&e, ERROR_NOT_FOUND) {
                eprintln!(
                    "myxterm: agents pipe: couldn't cancel a request ({e}); waiting for it to end"
                );
            }
        }
    }

    /// The byte count the OS recorded for the request (`IO_STATUS_BLOCK.Information`), on success and on failure.
    #[allow(unsafe_code)]
    fn transferred(&self) -> usize {
        // SAFETY: `self.ov` points at the live OVERLAPPED this guard borrows; read only when no request is in flight.
        unsafe { (*self.ov).InternalHigh }
    }

    /// Waits until the request has completed. After this nothing is in flight.
    #[allow(unsafe_code)]
    fn drain(&mut self, ended: Ended) -> Done {
        let mut n = 0u32;
        // SAFETY: valid handle and the request's own OVERLAPPED. bWait = TRUE: returns only once the request has
        // completed (a cancelled one completes promptly), so the buffer and `*self.ov` are no longer in use after.
        let ok = unsafe { GetOverlappedResult(self.file, self.ov, &mut n, TRUE) };
        let err = (ok == 0).then(io::Error::last_os_error);
        self.in_flight = false;
        Done {
            ended,
            n: self.transferred(),
            err,
        }
    }
}

impl Drop for Pending<'_> {
    fn drop(&mut self) {
        if self.in_flight {
            self.cancel();
            let _ = self.drain(Ended::Stopped);
        }
    }
}

// ---- identity ------------------------------------------------------------------------------------------------------

/// The string form (`S-1-5-21-…`) of a SID.
#[allow(unsafe_code)]
fn sid_string(sid: PSID) -> io::Result<String> {
    let mut s: *mut u16 = std::ptr::null_mut();
    // SAFETY: `sid` is a valid SID for the duration of the call (callers pass one from a live buffer or descriptor);
    // the out-pointer is a live local.
    if unsafe { ConvertSidToStringSidW(sid, &mut s) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let owned = Local(s.cast());
    let mut len = 0usize;
    // SAFETY: the API returns a NUL-terminated wide string; read up to the terminator, then as a slice of that length.
    let text = unsafe {
        while *s.add(len) != 0 {
            len += 1;
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(s, len))
    };
    drop(owned);
    Ok(text)
}

/// The user SID of an access token opened with `TOKEN_QUERY`.
#[allow(unsafe_code)]
fn token_user_sid(token: &OwnedHandle) -> io::Result<String> {
    let mut len = 0u32;
    // SAFETY: size query: no buffer, length out-pointer is a live local. Fails with ERROR_INSUFFICIENT_BUFFER.
    unsafe { GetTokenInformation(raw(token), TokenUser, std::ptr::null_mut(), 0, &mut len) };
    if len == 0 {
        return Err(io::Error::last_os_error());
    }
    // u64 elements: aligned for TOKEN_USER (pointer-aligned).
    let mut buf = vec![0u64; (len as usize).div_ceil(8)];
    // SAFETY: `buf` has at least `len` writable bytes and outlives the call.
    if unsafe {
        GetTokenInformation(
            raw(token),
            TokenUser,
            buf.as_mut_ptr().cast(),
            len,
            &mut len,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: on success the buffer starts with a TOKEN_USER whose SID points into the same buffer, which is alive
    // until the end of this function.
    let user = unsafe { &*(buf.as_ptr() as *const TOKEN_USER) };
    sid_string(user.User.Sid)
}

/// The SID of the user this process runs as.
#[allow(unsafe_code)]
pub fn current_user_sid() -> io::Result<String> {
    let mut t: HANDLE = 0;
    // SAFETY: the current-process pseudo handle; the out-pointer is a live local.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut t) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: a valid token handle nothing else owns.
    let t = unsafe { OwnedHandle::from_raw_handle(t as RawHandle) };
    token_user_sid(&t)
}

/// Joins the console of the process that started this one, for a window program that prints a line and ends. Does
/// nothing when the output and the errors already go somewhere (a file, a pipe) or the parent has no console. Whether a
/// line written to the errors goes anywhere now.
#[allow(unsafe_code)]
pub fn attach_parent_console() -> bool {
    // SAFETY: plain calls without pointers; the handle is only compared.
    unsafe {
        let nowhere = |h: HANDLE| h == 0 || h == INVALID_HANDLE_VALUE;
        let silent = nowhere(GetStdHandle(STD_ERROR_HANDLE));
        let joined = (silent || nowhere(GetStdHandle(STD_OUTPUT_HANDLE)))
            && AttachConsole(ATTACH_PARENT_PROCESS) != 0;
        joined || !silent
    }
}

/// The Terminal Services session this process runs in (the same user logged on twice has two).
#[allow(unsafe_code)]
pub fn current_session_id() -> io::Result<u32> {
    let mut id = 0u32;
    // SAFETY: plain call; the out-pointer is a live local.
    if unsafe { ProcessIdToSessionId(GetCurrentProcessId(), &mut id) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(id)
}

/// One entry of an ACL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ace {
    /// `ACE_HEADER::AceType` (0 = allow, 1 = deny, 0x11 = integrity label).
    pub kind: u8,
    pub mask: u32,
    /// Empty for entry types without a plain SID.
    pub sid: String,
}

/// A pipe's security as Windows reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PipeSecurity {
    pub owner: String,
    /// `None`: no DACL, which would grant everyone.
    pub dacl: Option<Vec<Ace>>,
    /// The mandatory integrity level (its RID: 0x1000 Low, 0x2000 Medium, 0x3000 High), when the pipe is labelled.
    /// An unlabelled object counts as Medium; a sandboxed (Low) process's objects are labelled Low.
    pub label: Option<u32>,
}

impl PipeSecurity {
    /// Owned by `user`, a DACL of exactly one entry that allows `user`, and labelled Medium or above: a pipe that only
    /// `user` at Medium or above made and only `user` can open. A same-SID process in a Low sandbox fails the label.
    pub fn is_private_to(&self, user: &str) -> bool {
        let only_user = self.dacl.as_deref().is_some_and(|d| {
            d.len() == 1 && d[0].kind == ACCESS_ALLOWED_ACE_TYPE && d[0].sid == user
        });
        // Our pipes always carry an explicit label: a missing one fails closed.
        self.owner == user && only_user && self.label.is_some_and(|l| l >= MEDIUM_INTEGRITY)
    }
}

/// Reads the entries of `acl`.
#[allow(unsafe_code)]
fn aces(acl: *mut ACL) -> io::Result<Vec<Ace>> {
    let mut info = ACL_SIZE_INFORMATION {
        AceCount: 0,
        AclBytesInUse: 0,
        AclBytesFree: 0,
    };
    // SAFETY: `acl` is a valid ACL inside a live descriptor; `info` is a live, correctly sized out-buffer.
    if unsafe {
        GetAclInformation(
            acl,
            (&mut info as *mut ACL_SIZE_INFORMATION).cast(),
            std::mem::size_of::<ACL_SIZE_INFORMATION>() as u32,
            AclSizeInformation,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let mut out = Vec::with_capacity(info.AceCount as usize);
    for i in 0..info.AceCount {
        let mut p: *mut core::ffi::c_void = std::ptr::null_mut();
        // SAFETY: index below AceCount of a valid ACL; `p` receives a pointer into the ACL.
        if unsafe { GetAce(acl, i, &mut p) } == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: every ACE starts with an ACE_HEADER.
        let header = unsafe { *(p as *const ACE_HEADER) };
        // Allow (0), deny (1) and mandatory label (0x11) entries share ACCESS_ALLOWED_ACE's layout: header, mask, SID.
        let ace = if header.AceType <= 1 || header.AceType == SYSTEM_MANDATORY_LABEL_ACE_TYPE {
            let a = p as *const ACCESS_ALLOWED_ACE;
            // SAFETY: the layout above; the SID starts at `SidStart` and lies inside the ACE.
            let (mask, sid) = unsafe { ((*a).Mask, std::ptr::addr_of!((*a).SidStart) as PSID) };
            Ace {
                kind: header.AceType,
                mask,
                sid: sid_string(sid)?,
            }
        } else {
            Ace {
                kind: header.AceType,
                mask: 0,
                sid: String::new(),
            }
        };
        out.push(ace);
    }
    Ok(out)
}

/// The owner, DACL and integrity label of a kernel object.
#[allow(unsafe_code)]
fn security(h: HANDLE) -> io::Result<PipeSecurity> {
    let mut owner: PSID = std::ptr::null_mut();
    let mut dacl: *mut ACL = std::ptr::null_mut();
    let mut sacl: *mut ACL = std::ptr::null_mut();
    let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
    // SAFETY: valid handle (needs READ_CONTROL, also enough for the label: both pipe ends here have it); every
    // out-pointer is a live local. `owner`, `dacl` and `sacl` point into `sd`, freed by `_sd` after their last use.
    let r = unsafe {
        GetSecurityInfo(
            h,
            SE_KERNEL_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION | LABEL_SECURITY_INFORMATION,
            &mut owner,
            std::ptr::null_mut(),
            &mut dacl,
            &mut sacl,
            &mut sd,
        )
    };
    if r != 0 {
        return Err(io::Error::from_raw_os_error(r as i32));
    }
    let _sd = Local(sd);
    if owner.is_null() {
        return Err(io::Error::other("the pipe has no owner"));
    }
    let owner = sid_string(owner)?;
    let dacl = if dacl.is_null() {
        None
    } else {
        Some(aces(dacl)?)
    };
    // The label is the integrity SID's last sub-authority: S-1-16-<level>.
    let label = if sacl.is_null() {
        None
    } else {
        aces(sacl)?
            .iter()
            .find(|a| a.kind == SYSTEM_MANDATORY_LABEL_ACE_TYPE)
            .map(|a| {
                a.sid
                    .strip_prefix("S-1-16-")
                    .and_then(|l| l.parse::<u32>().ok())
                    .unwrap_or(0)
            })
    };
    Ok(PipeSecurity { owner, dacl, label })
}

/// The user of the process serving the pipe at the other end, when this process may read it. A hint only: the id
/// may have been reused (design 5.2); the owner check is the real one.
#[allow(unsafe_code)]
fn server_process_user(pipe: HANDLE) -> Option<String> {
    let mut pid = 0u32;
    // SAFETY: valid pipe handle; the out-pointer is a live local.
    if unsafe { GetNamedPipeServerProcessId(pipe, &mut pid) } == 0 {
        return None;
    }
    // SAFETY: plain call; the result is checked.
    let p = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, pid) };
    if p == 0 {
        return None;
    }
    // SAFETY: a valid process handle nothing else owns.
    let p = unsafe { OwnedHandle::from_raw_handle(p as RawHandle) };
    let mut t: HANDLE = 0;
    // SAFETY: valid process handle; the out-pointer is a live local.
    if unsafe { OpenProcessToken(raw(&p), TOKEN_QUERY, &mut t) } == 0 {
        return None;
    }
    // SAFETY: a valid token handle nothing else owns.
    let t = unsafe { OwnedHandle::from_raw_handle(t as RawHandle) };
    token_user_sid(&t).ok()
}

/// Impersonates the client of `pipe` on this thread just long enough to read its user from its token.
#[allow(unsafe_code)]
fn impersonated_user(pipe: HANDLE) -> io::Result<String> {
    // SAFETY: valid server pipe handle. Windows requires a read from the pipe first (the caller has read a frame).
    if unsafe { ImpersonateNamedPipeClient(pipe) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut t: HANDLE = 0;
    // SAFETY: the current-thread pseudo handle; OpenAsSelf = TRUE checks access as the process, so an identification-
    // level token can be opened; the out-pointer is a live local.
    let opened = unsafe { OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, TRUE, &mut t) } != 0;
    let open_error = io::Error::last_os_error();
    // SAFETY: plain call, ends the impersonation started above.
    let reverted = unsafe { RevertToSelf() } != 0;
    // SAFETY: on success `t` is a valid token handle nothing else owns.
    let token = opened.then(|| unsafe { OwnedHandle::from_raw_handle(t as RawHandle) });
    if !reverted {
        // This thread exists only for this check and ends now; the impersonation ends with it.
        return Err(io::Error::other(
            "could not stop impersonating the agents client",
        ));
    }
    let token = token.ok_or(open_error)?;
    token_user_sid(&token)
}

// ---- connection ----------------------------------------------------------------------------------------------------

/// The pipe handle and the close signal, shared by the reader, the writer and the control. The handle is closed when
/// the last of them is dropped; by then none of them has a request pending.
struct Shared {
    file: OwnedHandle,
    /// Manual-reset event, set once by [`Control::shutdown`] and never reset: every later wait sees it.
    close: OwnedHandle,
    closed: AtomicBool,
    /// Read deadline in milliseconds; `INFINITE` for none.
    read_timeout_ms: AtomicU32,
    disconnected: AtomicBool,
    /// The app's end (a pipe instance), not the bridge's.
    server: bool,
}

impl Shared {
    fn file(&self) -> HANDLE {
        raw(&self.file)
    }

    fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }

    /// Ends this end: every pending and later read and write ends. With `disconnect` on the app's end, the client is
    /// cut off at once and what it has not read yet is discarded; without it the client still reads what is in the
    /// pipe, then the end (once the last holder of the handle lets go).
    #[allow(unsafe_code)]
    fn stop(&self, disconnect: bool) {
        if !self.closed.swap(true, Ordering::AcqRel) {
            set_event(&self.close);
        }
        if disconnect && self.server && !self.disconnected.swap(true, Ordering::AcqRel) {
            // SAFETY: valid server pipe handle; requests pending on it from other threads fail and are drained by
            // their own guards.
            unsafe { DisconnectNamedPipe(self.file()) };
        }
    }
}

fn split(file: OwnedHandle, server: bool, write_timeout: Duration) -> io::Result<Stream> {
    let shared = Arc::new(Shared {
        file,
        close: event()?,
        closed: AtomicBool::new(false),
        read_timeout_ms: AtomicU32::new(INFINITE),
        disconnected: AtomicBool::new(false),
        server,
    });
    Ok(Stream {
        reader: Reader {
            shared: shared.clone(),
            event: event()?,
        },
        writer: Writer {
            shared: shared.clone(),
            event: event()?,
            timeout_ms: millis(write_timeout),
        },
        control: Control { shared },
    })
}

/// One end of a connected pipe.
pub struct Stream {
    pub reader: Reader,
    pub writer: Writer,
    pub control: Control,
}

/// The reading half. `read` returns `Ok(0)` at the other end's close and after [`Control::shutdown`], and fails
/// with `TimedOut` past the read deadline ([`Control::set_read_timeout`]).
pub struct Reader {
    shared: Arc<Shared>,
    event: OwnedHandle,
}

impl Read for Reader {
    #[allow(unsafe_code)]
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() || self.shared.is_closed() {
            return Ok(0);
        }
        let limit = self.shared.read_timeout_ms.load(Ordering::Acquire);
        let mut ov = overlapped(raw(&self.event));
        let req = Pending::new(self.shared.file(), raw(&self.shared.close), &mut ov);
        let len = u32::try_from(buf.len()).unwrap_or(u32::MAX);
        // SAFETY: valid handle. `buf` is the caller's exclusive borrow and outlives `req`; `*req.ov` is borrowed by
        // `req`, which collects the result (or cancels and drains) before either goes away.
        let ok = unsafe {
            ReadFile(
                self.shared.file(),
                buf.as_mut_ptr(),
                len,
                std::ptr::null_mut(),
                req.ov,
            )
        };
        let d = req.finish(ok, limit);
        // Bytes are returned even when close or the deadline came at the same moment.
        if d.n > 0 {
            return Ok(d.n.min(buf.len()));
        }
        match (d.ended, d.err) {
            (Ended::Stopped, _) => Ok(0),
            (Ended::TimedOut, _) => Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "the other end of the agents pipe sent nothing in time",
            )),
            // A zero-length completion: treated as the end, never as a reason to spin.
            (Ended::Completed, None) => Ok(0),
            (Ended::Completed, Some(e))
                if [
                    ERROR_BROKEN_PIPE,
                    ERROR_PIPE_NOT_CONNECTED,
                    ERROR_NO_DATA,
                    ERROR_OPERATION_ABORTED,
                ]
                .iter()
                .any(|c| is_os_error(&e, *c)) =>
            {
                Ok(0)
            }
            (Ended::Completed, Some(e)) => Err(e),
        }
    }
}

/// The writing half. A write the other end does not take within the write timeout fails with `TimedOut`; a write
/// after [`Control::shutdown`] fails with `BrokenPipe`. An error always means the last byte did not go into the pipe
/// ([`crate::contract`]).
pub struct Writer {
    shared: Arc<Shared>,
    event: OwnedHandle,
    timeout_ms: u32,
}

impl Write for Writer {
    #[allow(unsafe_code)]
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        if self.shared.is_closed() {
            return Err(closed_error());
        }
        let len = u32::try_from(buf.len()).unwrap_or(u32::MAX);
        let mut ov = overlapped(raw(&self.event));
        let req = Pending::new(self.shared.file(), raw(&self.shared.close), &mut ov);
        // SAFETY: as in `Reader::read`: `buf` and `*req.ov` outlive the request, `req` collects or drains it.
        let ok = unsafe {
            WriteFile(
                self.shared.file(),
                buf.as_ptr(),
                len,
                std::ptr::null_mut(),
                req.ov,
            )
        };
        let d = req.finish(ok, self.timeout_ms);
        match judge(len as usize, d.n, d.err.is_none()) {
            WriteVerdict::Wrote(n) => Ok(n),
            WriteVerdict::DeliveredThenFailed => {
                // Every byte went in although the request failed: report it written (the caller must not say "not
                // sent") and end the connection, so the caller's call ends as outcome unknown.
                self.shared.stop(true);
                Ok(len as usize)
            }
            WriteVerdict::NotDelivered => Err(match (d.ended, d.err) {
                (Ended::TimedOut, _) => io::Error::new(
                    io::ErrorKind::TimedOut,
                    "the other end of the agents pipe stopped reading",
                ),
                (Ended::Stopped, _) => closed_error(),
                (Ended::Completed, Some(e)) => e,
                (Ended::Completed, None) => io::Error::from(io::ErrorKind::WriteZero),
            }),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        // A completed write is in the pipe; there is nothing buffered here.
        Ok(())
    }
}

/// Shutdown, deadlines and identity of one connection. Cloneable; dropping it does not close the connection.
#[derive(Clone)]
pub struct Control {
    shared: Arc<Shared>,
}

impl Control {
    /// Aborts the connection: a pending read returns `Ok(0)`, a pending write fails, every later read returns
    /// `Ok(0)` and every write fails. On the app's end the client is disconnected at once, and what it has not read yet
    /// is discarded. Never blocks.
    pub fn shutdown(&self) {
        self.shared.stop(true);
    }

    /// Ends this end like [`Control::shutdown`], but on the app's end the client still reads what was written before
    /// (a final refusal), then the end once this end's handle is closed. Never blocks.
    pub fn close(&self) {
        self.shared.stop(false);
    }

    /// The deadline of each later read; `None` for none.
    pub fn set_read_timeout(&self, t: Option<Duration>) {
        let ms = t.map_or(INFINITE, millis);
        self.shared.read_timeout_ms.store(ms, Ordering::Release);
    }

    /// The user SID of the client at the other end (app's end only), from its impersonation token. Windows allows
    /// this only after something was read from the pipe. Fails for a client that allowed only anonymous access.
    pub fn client_user_sid(&self) -> io::Result<String> {
        if !self.shared.server {
            return Err(io::Error::other("only the app's end has a client"));
        }
        let pipe = self.shared.file();
        // A thread of its own: if ending the impersonation ever failed, the impersonated thread ends with this check
        // and nothing else runs as the client.
        std::thread::scope(|s| {
            std::thread::Builder::new()
                .name("agents-pipe-peer".into())
                .spawn_scoped(s, move || impersonated_user(pipe))?
                .join()
                .unwrap_or_else(|_| Err(io::Error::other("the client check panicked")))
        })
    }

    /// The pipe's security as Windows reports it.
    pub fn security(&self) -> io::Result<PipeSecurity> {
        security(self.shared.file())
    }
}

// ---- bridge side ---------------------------------------------------------------------------------------------------

/// Opens the app's pipe `name` as the bridge (design 5.2): identification-level impersonation only, and only a pipe
/// owned by `user` (the current user's SID, [`current_user_sid`]) served by a process that is not known to run as
/// another user. Writes time out after `write_timeout`.
#[allow(unsafe_code)]
pub fn connect(name: &str, user: &str, write_timeout: Duration) -> io::Result<Stream> {
    local_name(name)?;
    let w = wide(name);
    let deadline = Instant::now() + BUSY_WAIT;
    let file = loop {
        // SAFETY: `w` is NUL-terminated and outlives the call; no sharing, no security attributes, no template.
        let h = unsafe {
            CreateFileW(
                w.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                0,
                std::ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
                0,
            )
        };
        if h != INVALID_HANDLE_VALUE {
            // SAFETY: a valid handle that nothing else owns.
            break unsafe { OwnedHandle::from_raw_handle(h as RawHandle) };
        }
        let e = io::Error::last_os_error();
        let left = deadline.saturating_duration_since(Instant::now());
        if !is_os_error(&e, ERROR_PIPE_BUSY) || left.is_zero() {
            return Err(e);
        }
        // Every instance is in use for a moment (the app creates the next one right after a connect).
        // SAFETY: `w` is NUL-terminated and outlives the call.
        unsafe { WaitNamedPipeW(w.as_ptr(), millis(left).max(1)) };
    };
    if !security(raw(&file))?.is_private_to(user) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "the agents endpoint was not created by this user, or not for this user alone",
        ));
    }
    if server_process_user(raw(&file)).is_some_and(|u| u != user) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "the agents endpoint is served by another user's process",
        ));
    }
    split(file, false, write_timeout)
}

// ---- app side ------------------------------------------------------------------------------------------------------

/// The read-back refusal: the name belongs to a pipe whose security is not this user's alone.
const NOT_OURS: &str = "the agents endpoint name belongs to a pipe that is not this user's alone";

/// Owner `user`, a protected DACL allowing `user` only, labelled Medium with no read or write up (so a sandboxed
/// process of the same user can neither open it nor pass for it). An elevated app may label below its own level.
fn sddl_for(user: &str) -> String {
    format!("O:{user}D:P(A;;GA;;;{user})S:(ML;;NWNR;;;ME)")
}

fn local_name(name: &str) -> io::Result<()> {
    if name.starts_with(LOCAL_PIPE_PREFIX) {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "not a local pipe name",
        ))
    }
}

/// Whether an accept failed only because the client came and went.
pub fn client_went_away(e: &io::Error) -> bool {
    [ERROR_BROKEN_PIPE, ERROR_NO_DATA, ERROR_PIPE_NOT_CONNECTED]
        .iter()
        .any(|c| is_os_error(e, *c))
}

/// Creates one instance of the pipe `name` for `user`: owner `user`, a protected DACL that allows `user` only, no
/// remote clients; the first one with `FILE_FLAG_FIRST_PIPE_INSTANCE`. Then reads the security back and refuses an
/// instance of a pipe that is not this user's (a later instance joins the existing pipe and gets its security).
#[allow(unsafe_code)]
fn create_instance(name: &[u16], user: &str, first: bool, max: u32) -> io::Result<OwnedHandle> {
    let sddl = wide(&sddl_for(user));
    let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
    // SAFETY: `sddl` is NUL-terminated and outlives the call; `sd` receives a LocalAlloc'd descriptor, freed by `_sd`
    // after CreateNamedPipeW.
    if unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            SDDL_REVISION_1,
            &mut sd,
            std::ptr::null_mut(),
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let _sd = Local(sd);
    let sa = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: sd,
        bInheritHandle: FALSE,
    };
    let open = PIPE_ACCESS_DUPLEX
        | FILE_FLAG_OVERLAPPED
        | if first {
            FILE_FLAG_FIRST_PIPE_INSTANCE
        } else {
            0
        };
    // SAFETY: `name` is NUL-terminated; `sa` and the descriptor it points to outlive the call.
    let h = unsafe {
        CreateNamedPipeW(
            name.as_ptr(),
            open,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            max,
            BUFFER,
            BUFFER,
            0,
            &sa,
        )
    };
    if h == INVALID_HANDLE_VALUE {
        let e = io::Error::last_os_error();
        if is_os_error(&e, ERROR_ACCESS_DENIED) {
            return Err(io::Error::new(
                io::ErrorKind::AddrInUse,
                "the agents endpoint name is held by another process",
            ));
        }
        return Err(e);
    }
    // SAFETY: a valid handle that nothing else owns.
    let h = unsafe { OwnedHandle::from_raw_handle(h as RawHandle) };
    if !security(raw(&h))?.is_private_to(user) {
        return Err(io::Error::new(io::ErrorKind::AddrInUse, NOT_OURS));
    }
    Ok(h)
}

/// Wakes a [`Listener::accept`] for good. Cloneable, usable from any thread.
#[derive(Clone)]
pub struct Stopper(Arc<OwnedHandle>);

impl Stopper {
    pub fn stop(&self) {
        set_event(&self.0);
    }
}

/// The app's end: owns the pipe name while it exists (one instance is always open, waiting for the next client).
pub struct Listener {
    name: Vec<u16>,
    user: String,
    max: u32,
    write_timeout: Duration,
    waiting: Option<OwnedHandle>,
    stop: Arc<OwnedHandle>,
    event: OwnedHandle,
}

impl Listener {
    /// Creates the pipe `name` for the current user. Fails with `AddrInUse` when another process holds the name.
    /// `max` instances at most (1 to 255); writes time out after `write_timeout`.
    pub fn bind(name: &str, max: u32, write_timeout: Duration) -> io::Result<Listener> {
        local_name(name)?;
        let user = current_user_sid()?;
        let name = wide(name);
        let max = max.clamp(1, 255);
        let first = create_instance(&name, &user, true, max)?;
        Ok(Listener {
            name,
            user,
            max,
            write_timeout,
            waiting: Some(first),
            stop: Arc::new(event()?),
            event: event()?,
        })
    }

    /// The current user's SID, as the pipe's owner.
    pub fn user(&self) -> &str {
        &self.user
    }

    pub fn stopper(&self) -> Stopper {
        Stopper(self.stop.clone())
    }

    /// The security of the waiting instance (the pipe's), as Windows reports it.
    pub fn security(&self) -> io::Result<PipeSecurity> {
        match &self.waiting {
            Some(h) => security(raw(h)),
            None => Err(io::Error::other("no instance is waiting")),
        }
    }

    /// Waits for the next client. `Ok(None)` once stopped. A client that came and went fails this call; the next one
    /// waits again. `AddrInUse` means the name is no longer this user's pipe: stop serving.
    #[allow(unsafe_code)]
    pub fn accept(&mut self) -> io::Result<Option<Stream>> {
        let h = match self.waiting.take() {
            Some(h) => h,
            None => create_instance(&self.name, &self.user, false, self.max)?,
        };
        let mut ov = overlapped(raw(&self.event));
        let req = Pending::new(raw(&h), raw(&self.stop), &mut ov);
        // SAFETY: valid instance handle; `*req.ov` is borrowed by `req`, which collects or drains the request.
        let ok = unsafe { ConnectNamedPipe(raw(&h), req.ov) };
        let d = req.finish(ok, INFINITE);
        if d.ended == Ended::Stopped {
            return Ok(None);
        }
        let connected = match &d.err {
            None => true,
            Some(e) => is_os_error(e, ERROR_PIPE_CONNECTED),
        };
        // The next instance exists before this one is handed out or dropped, so the name never lapses while serving.
        self.waiting = create_instance(&self.name, &self.user, false, self.max).ok();
        if !connected {
            return Err(d.err.unwrap_or_else(|| io::Error::other("connect failed")));
        }
        split(h, true, self.write_timeout).map(Some)
    }
}

/// Real pipes on the CI's Windows runner. What they cannot do: a second account (the squatter is simulated by a pipe
/// of this user with another security descriptor, or by an administrators-owned pipe when the runner is elevated),
/// and a remote client (`PIPE_REJECT_REMOTE_CLIENTS` needs a second machine).
#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU64;

    fn name() -> String {
        static N: AtomicU64 = AtomicU64::new(0);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        format!(
            r"\\.\pipe\myxterm-agent-pipe-test-{}-{}-{nanos}",
            std::process::id(),
            N.fetch_add(1, Ordering::SeqCst)
        )
    }

    const T: Duration = Duration::from_secs(5);

    /// A pipe instance created the plain way (the same pipe mode as ours), with the given SDDL or the default
    /// security (`None`), allowing `max` instances.
    #[allow(unsafe_code)]
    fn raw_pipe(name: &str, sddl: Option<&str>, max: u32) -> io::Result<OwnedHandle> {
        let w = wide(name);
        let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        if let Some(sddl) = sddl {
            let s = wide(sddl);
            // SAFETY: as in `create_instance`.
            if unsafe {
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    s.as_ptr(),
                    SDDL_REVISION_1,
                    &mut sd,
                    std::ptr::null_mut(),
                )
            } == 0
            {
                return Err(io::Error::last_os_error());
            }
        }
        let _sd = Local(sd);
        let sa = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd,
            bInheritHandle: FALSE,
        };
        // SAFETY: as in `create_instance`.
        let h = unsafe {
            CreateNamedPipeW(
                w.as_ptr(),
                PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                max,
                BUFFER,
                BUFFER,
                0,
                if sddl.is_some() {
                    &sa
                } else {
                    std::ptr::null()
                },
            )
        };
        if h == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: a valid handle nothing else owns.
        Ok(unsafe { OwnedHandle::from_raw_handle(h as RawHandle) })
    }

    fn pair(write_timeout: Duration) -> (Stream, Stream, Listener) {
        let n = name();
        let mut l = Listener::bind(&n, 8, write_timeout).unwrap();
        let user = l.user().to_string();
        let c = std::thread::spawn(move || connect(&n, &user, write_timeout).unwrap());
        let s = l.accept().unwrap().unwrap();
        (s, c.join().unwrap(), l)
    }

    #[test]
    fn connects_and_the_pipe_is_this_users_alone() {
        let (mut server, mut client, l) = pair(T);
        let me = current_user_sid().unwrap();
        assert!(me.starts_with("S-1-"), "{me}");
        client.writer.write_all(b"hello").unwrap();
        let mut b = [0u8; 5];
        server.reader.read_exact(&mut b).unwrap();
        assert_eq!(&b, b"hello");
        // The client's user, from its identification-level token (after a read, as Windows requires).
        assert_eq!(server.control.client_user_sid().unwrap(), me);
        server.writer.write_all(b"world").unwrap();
        client.reader.read_exact(&mut b).unwrap();
        assert_eq!(&b, b"world");
        // Owner: this user. DACL: exactly one entry, allowing this user. Label: Medium.
        for sec in [
            server.control.security().unwrap(),
            client.control.security().unwrap(),
            l.security().unwrap(),
        ] {
            assert_eq!(sec.owner, me);
            let dacl = sec.dacl.as_deref().expect("a DACL, never none");
            assert_eq!(dacl.len(), 1, "{dacl:?}");
            assert_eq!(dacl[0].kind, ACCESS_ALLOWED_ACE_TYPE);
            assert_eq!(dacl[0].sid, me);
            eprintln!("pipe DACL entry mask: {:#x}", dacl[0].mask);
            assert_eq!(sec.label, Some(MEDIUM_INTEGRITY), "{sec:?}");
            assert!(sec.is_private_to(&me));
        }
        assert!(current_session_id().is_ok());
    }

    #[test]
    fn a_held_name_is_refused_never_joined() {
        let me = current_user_sid().unwrap();
        // FILE_FLAG_FIRST_PIPE_INSTANCE: our own listener holds the name.
        let n = name();
        let _l = Listener::bind(&n, 8, T).unwrap();
        let e = Listener::bind(&n, 8, T).err().unwrap();
        assert_eq!(e.kind(), io::ErrorKind::AddrInUse, "{e}");
        // A pipe created first with the default security.
        let n = name();
        let _squat = raw_pipe(&n, None, 8).unwrap();
        let e = Listener::bind(&n, 8, T).err().unwrap();
        assert_eq!(e.kind(), io::ErrorKind::AddrInUse, "{e}");

        // Decision 3: a later instance (no FIRST flag) joins whatever pipe holds the name and reports that pipe's
        // security, set by its first instance; the read-back refuses it unless it is this user's alone. The squatters
        // here allow this user in and use our pipe mode and instance count, so Windows lets the join happen and only
        // the read-back can refuse it.
        let read_back_refuses = |sddl: String| {
            let n = name();
            let _squat = raw_pipe(&n, Some(&sddl), 8).unwrap();
            let e = create_instance(&wide(&n), &me, false, 8).err().unwrap();
            assert_eq!(e.kind(), io::ErrorKind::AddrInUse, "{sddl}: {e}");
            assert_eq!(e.to_string(), NOT_OURS, "{sddl}: refused by the read-back");
        };
        // One more DACL entry (Everyone).
        read_back_refuses(format!(
            "O:{me}D:P(A;;GA;;;{me})(A;;GA;;;WD)S:(ML;;NWNR;;;ME)"
        ));
        // Labelled Low: a sandboxed process of this user.
        read_back_refuses(format!("O:{me}D:P(A;;GA;;;{me})S:(ML;;NW;;;LW)"));
        // Owned by the Administrators group, which only an elevated process can set (the CI runner is elevated).
        let admins = format!("O:BAD:P(A;;GA;;;{me})");
        if raw_pipe(&name(), Some(&admins), 8).is_ok() {
            read_back_refuses(admins);
        } else {
            eprintln!("not elevated: the administrators-owned squatter is skipped");
        }
        // Control: a pipe with exactly our security is joined.
        let n = name();
        let _ours = raw_pipe(&n, Some(&sddl_for(&me)), 8).unwrap();
        create_instance(&wide(&n), &me, false, 8).unwrap();
    }

    #[test]
    fn the_bridge_refuses_a_pipe_that_is_not_this_users_alone() {
        let me = current_user_sid().unwrap();
        let n = name();
        let mut l = Listener::bind(&n, 8, T).unwrap();
        let stop = l.stopper();
        let t = std::thread::spawn(move || while let Ok(Some(_)) = l.accept() {});
        // Expecting another user (LocalSystem): this user's pipe is then "someone else's".
        let e = connect(&n, "S-1-5-18", T).err().unwrap();
        assert_eq!(e.kind(), io::ErrorKind::PermissionDenied, "{e}");
        stop.stop();
        t.join().unwrap();
        let refused = |sddl: &str| {
            let n = name();
            let _squat = raw_pipe(&n, Some(sddl), 8).unwrap();
            let e = connect(&n, &me, T).err().unwrap();
            assert_eq!(e.kind(), io::ErrorKind::PermissionDenied, "{sddl}: {e}");
        };
        // A sandboxed (Low) process of this user, and a pipe that lets everyone in.
        refused(&format!("O:{me}D:P(A;;GA;;;{me})S:(ML;;NW;;;LW)"));
        refused(&format!("O:{me}D:P(A;;GA;;;{me})(A;;GA;;;WD)"));
        // Owned by the Administrators group (elevated runner only).
        let admins = "O:BAD:(A;;GA;;;WD)";
        if raw_pipe(&name(), Some(admins), 8).is_ok() {
            refused(admins);
        } else {
            eprintln!("not elevated: the administrators-owned squatter is skipped");
        }
        // Design decision 1 rests on this: a process can't make another principal the owner (here LocalSystem)
        // without the restore privilege enabled, which an elevated process has but does not enable.
        match raw_pipe(&name(), Some("O:SYD:(A;;GA;;;WD)"), 8) {
            Err(e) => assert!(
                is_os_error(&e, windows_sys::Win32::Foundation::ERROR_INVALID_OWNER),
                "{e}"
            ),
            Ok(_) => {
                eprintln!("owner LocalSystem was accepted: the restore privilege is enabled here")
            }
        }
        // Only local pipe names.
        let e = connect(r"\\server\pipe\myxterm-agents-x", &me, T)
            .err()
            .unwrap();
        assert_eq!(e.kind(), io::ErrorKind::InvalidInput, "{e}");
        let e = Listener::bind(r"C:\x", 8, T).err().unwrap();
        assert_eq!(e.kind(), io::ErrorKind::InvalidInput, "{e}");
    }

    /// A client end opened the plain way with `flags` (impersonation flags), after writing one byte.
    #[allow(unsafe_code)]
    fn open_client(name: &str, flags: u32) -> Stream {
        let w = wide(name);
        // SAFETY: as in `connect`, with the caller's impersonation flags.
        let h = unsafe {
            CreateFileW(
                w.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                0,
                std::ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED | flags,
                0,
            )
        };
        assert_ne!(h, INVALID_HANDLE_VALUE, "{}", io::Error::last_os_error());
        // SAFETY: valid handle nothing else owns.
        let h = unsafe { OwnedHandle::from_raw_handle(h as RawHandle) };
        let mut s = split(h, false, T).unwrap();
        s.writer.write_all(b"x").unwrap();
        s
    }

    /// The impersonation level the client at the other end of `server` allowed, as the app (or a squatter) gets it.
    #[allow(unsafe_code)]
    fn client_level(server: &Stream) -> io::Result<i32> {
        use windows_sys::Win32::Security::TokenImpersonationLevel;
        let pipe = server.control.shared.file();
        std::thread::scope(|sc| {
            sc.spawn(move || {
                // SAFETY: as in `impersonated_user`.
                if unsafe { ImpersonateNamedPipeClient(pipe) } == 0 {
                    return Err(io::Error::last_os_error());
                }
                let mut t: HANDLE = 0;
                // SAFETY: as in `impersonated_user`.
                let opened =
                    unsafe { OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, TRUE, &mut t) } != 0;
                let e = io::Error::last_os_error();
                // SAFETY: plain call.
                assert_ne!(unsafe { RevertToSelf() }, 0);
                if !opened {
                    return Err(e);
                }
                // SAFETY: a valid token handle nothing else owns.
                let t = unsafe { OwnedHandle::from_raw_handle(t as RawHandle) };
                let mut level = -1i32;
                let mut len = 0u32;
                // SAFETY: `level` is a live 4-byte out-buffer.
                if unsafe {
                    GetTokenInformation(
                        raw(&t),
                        TokenImpersonationLevel,
                        (&mut level as *mut i32).cast(),
                        4,
                        &mut len,
                    )
                } == 0
                {
                    return Err(io::Error::last_os_error());
                }
                Ok(level)
            })
            .join()
            .unwrap()
        })
    }

    /// Design 5.2 and prototype 5: with the bridge's flags a server (the app, or a squatter) can identify the user but
    /// never act as it; a client without them would hand any server an impersonation-level token, which is why
    /// `connect` always sets them. A client that allows only anonymous access has no user for the app to check.
    #[test]
    fn the_bridge_allows_identification_only() {
        use windows_sys::Win32::Security::{SecurityIdentification, SecurityImpersonation};
        use windows_sys::Win32::Storage::FileSystem::SECURITY_ANONYMOUS;
        let me = current_user_sid().unwrap();
        // `connect` itself.
        let (mut server, mut client, _l) = pair(T);
        client.writer.write_all(b"x").unwrap();
        let mut b = [0u8; 1];
        server.reader.read_exact(&mut b).unwrap();
        assert_eq!(client_level(&server).unwrap(), SecurityIdentification);
        assert_eq!(server.control.client_user_sid().unwrap(), me);
        // The same flags opened by hand, then no flags (the Windows default), then anonymous only.
        let cases = [
            (
                SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
                Some(SecurityIdentification),
            ),
            (0, Some(SecurityImpersonation)),
            (SECURITY_SQOS_PRESENT | SECURITY_ANONYMOUS, None),
        ];
        for (flags, want) in cases {
            let n = name();
            let mut l = Listener::bind(&n, 8, T).unwrap();
            let c = std::thread::spawn(move || open_client(&n, flags));
            let mut s = l.accept().unwrap().unwrap();
            let _client = c.join().unwrap();
            s.reader.read_exact(&mut b).unwrap();
            match want {
                Some(level) => {
                    assert_eq!(client_level(&s).unwrap(), level, "flags {flags:#x}");
                    assert_eq!(s.control.client_user_sid().unwrap(), me);
                }
                None => {
                    assert!(
                        s.control.client_user_sid().is_err(),
                        "anonymous has no user"
                    );
                }
            }
        }
    }

    #[test]
    fn a_write_that_times_out_was_not_delivered() {
        // The app never reads: the pipe buffer fills, the write waits, the deadline cancels it.
        let (mut server, mut client, _l) = pair(Duration::from_millis(300));
        let big = vec![7u8; 4 * 1024 * 1024];
        let started = Instant::now();
        let e = client.writer.write_all(&big).expect_err("times out");
        assert_eq!(e.kind(), io::ErrorKind::TimedOut, "{e}");
        assert!(started.elapsed() < Duration::from_secs(3));
        // The error means the last byte did not go in: closing now, the app can never read the whole frame.
        client.control.shutdown();
        drop(client);
        let mut got = 0usize;
        let mut b = vec![0u8; 64 * 1024];
        server
            .control
            .set_read_timeout(Some(Duration::from_secs(5)));
        loop {
            match server.reader.read(&mut b) {
                Ok(0) => break,
                Ok(n) => got += n,
                Err(e) => panic!("{e}"),
            }
        }
        assert!(got < big.len(), "{got} of {} bytes", big.len());
    }

    #[test]
    fn shutdown_and_deadlines_end_blocked_calls() {
        let (server, mut client, _l) = pair(T);
        // A blocked read on the bridge's end ends at its own shutdown.
        let ctl = client.control.clone();
        let t = std::thread::spawn(move || {
            let mut b = [0u8; 8];
            let r = client.reader.read(&mut b);
            (r.map_err(|e| e.kind()), client)
        });
        std::thread::sleep(Duration::from_millis(200));
        ctl.shutdown();
        let (r, mut client) = t.join().unwrap();
        assert_eq!(r, Ok(0));
        assert_eq!(
            client.writer.write(b"x").err().map(|e| e.kind()),
            Some(io::ErrorKind::BrokenPipe)
        );
        drop(server);

        // The app's shutdown disconnects the bridge at once.
        let (server, mut client, _l) = pair(T);
        let ctl = server.control.clone();
        let t = std::thread::spawn(move || {
            let mut b = [0u8; 8];
            client.reader.read(&mut b).map_err(|e| e.kind())
        });
        std::thread::sleep(Duration::from_millis(200));
        ctl.shutdown();
        assert_eq!(t.join().unwrap(), Ok(0));
        drop(server);

        // The read deadline.
        let (_server, mut client, _l) = pair(T);
        client
            .control
            .set_read_timeout(Some(Duration::from_millis(200)));
        let started = Instant::now();
        let mut b = [0u8; 8];
        assert_eq!(
            client.reader.read(&mut b).err().map(|e| e.kind()),
            Some(io::ErrorKind::TimedOut)
        );
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn stopping_ends_a_waiting_accept_and_frees_the_name() {
        let n = name();
        let mut l = Listener::bind(&n, 8, T).unwrap();
        let stop = l.stopper();
        let t = std::thread::spawn(move || {
            let r = l.accept().map(|s| s.is_none());
            drop(l);
            r.unwrap()
        });
        std::thread::sleep(Duration::from_millis(200));
        stop.stop();
        assert!(t.join().unwrap());
        // Every instance is closed: the name can be served again.
        Listener::bind(&n, 8, T).unwrap();
    }

    #[test]
    fn the_name_stays_held_between_clients() {
        let n = name();
        let mut l = Listener::bind(&n, 8, T).unwrap();
        let user = l.user().to_string();
        let (n2, u2) = (n.clone(), user.clone());
        let c = std::thread::spawn(move || connect(&n2, &u2, T).unwrap());
        let s = l.accept().unwrap().unwrap();
        let c = c.join().unwrap();
        // The connection ends; the next instance already waits, so the name is never free for another process.
        drop((s, c));
        assert_eq!(
            Listener::bind(&n, 8, T).err().map(|e| e.kind()),
            Some(io::ErrorKind::AddrInUse)
        );
        let c = std::thread::spawn(move || connect(&n, &user, T).unwrap());
        assert!(l.accept().unwrap().is_some());
        c.join().unwrap();
    }
}
