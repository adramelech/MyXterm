//! A shell in a pseudo console, born in a job of its own: there is no moment in which one of its programs could be
//! outside. Every `unsafe` block says what it relies on.

#![allow(unsafe_code)]

use crate::{GRACE, Program, environment};
use myxterm_net_servers::shell::{Running, Size};
use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString, c_void};
use std::fs::OpenOptions;
use std::io::{self, ErrorKind};
use std::mem::{size_of, size_of_val, zeroed};
use std::os::windows::ffi::OsStrExt as _;
use std::os::windows::io::{AsRawHandle as _, FromRawHandle as _, OwnedHandle};
use std::pin::{Pin, pin};
use std::ptr::{null, null_mut};
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll, Waker};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};
use tokio::sync::oneshot;
use windows_sys::Win32::Foundation::{HANDLE, S_OK};
use windows_sys::Win32::System::Console::{
    COORD, ClosePseudoConsole, CreatePseudoConsole, HPCON, ResizePseudoConsole,
};
use windows_sys::Win32::System::JobObjects::{
    CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JobObjectExtendedLimitInformation, SetInformationJobObject, TerminateJobObject,
};
use windows_sys::Win32::System::Threading::{
    CREATE_UNICODE_ENVIRONMENT, CreateProcessW, DeleteProcThreadAttributeList,
    EXTENDED_STARTUPINFO_PRESENT, GetExitCodeProcess, INFINITE, InitializeProcThreadAttributeList,
    LPPROC_THREAD_ATTRIBUTE_LIST, PROC_THREAD_ATTRIBUTE_JOB_LIST,
    PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE, PROCESS_INFORMATION, STARTF_USESTDHANDLES, STARTUPINFOEXW,
    UpdateProcThreadAttribute, WaitForSingleObject,
};

fn check(ok: i32) -> io::Result<()> {
    match ok {
        0 => Err(io::Error::last_os_error()),
        _ => Ok(()),
    }
}

fn wide(s: impl AsRef<OsStr>) -> io::Result<Vec<u16>> {
    let mut w: Vec<u16> = s.as_ref().encode_wide().collect();
    if w.contains(&0) {
        return Err(ErrorKind::InvalidInput.into());
    }
    w.push(0);
    Ok(w)
}

/// Our end, and the other one for the console. Our end can wait without a thread; the console wants one that can't.
fn pipe(ours_reads: bool) -> io::Result<(NamedPipeServer, OwnedHandle)> {
    let mut some = [0u8; 16];
    getrandom::fill(&mut some).map_err(|e| io::Error::other(e.to_string()))?;
    let name = format!(
        r"\\.\pipe\myxterm-shell-{:032x}",
        u128::from_le_bytes(some)
    );
    // The first and only one of this name, and not for other computers. Should somebody else be faster than the next
    // line, it finds the pipe taken, and the start fails.
    let ours = ServerOptions::new()
        .access_inbound(ours_reads)
        .access_outbound(!ours_reads)
        .first_pipe_instance(true)
        .max_instances(1)
        .reject_remote_clients(true)
        .create(&name)?;
    let theirs = OpenOptions::new()
        .read(!ours_reads)
        .write(ours_reads)
        .open(&name)?;
    // Its other end is there already, so this is ready at once.
    let joined = pin!(ours.connect()).poll(&mut Context::from_waker(Waker::noop()));
    match joined {
        Poll::Ready(r) => r?,
        Poll::Pending => return Err(ErrorKind::NotConnected.into()),
    }
    Ok((ours, theirs.into()))
}

struct Ends {
    out: NamedPipeServer,
    keys: NamedPipeServer,
}

impl AsyncRead for Ends {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        match Pin::new(&mut self.out).poll_read(cx, buf) {
            // The console is gone: the end, not a fault.
            Poll::Ready(Err(e)) if e.kind() == ErrorKind::BrokenPipe => Poll::Ready(Ok(())),
            r => r,
        }
    }
}

impl AsyncWrite for Ends {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.keys).poll_write(cx, buf)
    }

    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

/// Closing it hangs its programs up, and may wait for them.
struct Console(HPCON);

// SAFETY: the handle names an object of the system that any thread may use; closing takes `self`, and resizing goes
// through the lock around it.
unsafe impl Send for Console {}

impl Console {
    fn new(size: Size, keys: &OwnedHandle, out: &OwnedHandle) -> io::Result<Console> {
        let mut c: HPCON = 0;
        // SAFETY: two living handles, which the call copies; `c` is ours on success.
        let r = unsafe {
            CreatePseudoConsole(
                coord(size),
                keys.as_raw_handle(),
                out.as_raw_handle(),
                0,
                &mut c,
            )
        };
        match r {
            S_OK => Ok(Console(c)),
            e => Err(io::Error::from_raw_os_error(e)),
        }
    }
}

impl Drop for Console {
    fn drop(&mut self) {
        // SAFETY: ours, and closed only here.
        unsafe { ClosePseudoConsole(self.0) };
    }
}

fn coord(s: Size) -> COORD {
    // At most 500, see `Size::of`.
    let n = |n: u16| i16::try_from(n).unwrap_or(i16::MAX);
    COORD {
        X: n(s.cols),
        Y: n(s.rows),
    }
}

/// Everything in it ends when its last handle is closed, also when MyXterm itself is killed.
fn job() -> io::Result<OwnedHandle> {
    // SAFETY: no name, not inheritable; the structure matches its class and size.
    unsafe {
        let j = CreateJobObjectW(null(), null());
        if j.is_null() {
            return Err(io::Error::last_os_error());
        }
        let j = OwnedHandle::from_raw_handle(j);
        let mut x: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = zeroed();
        x.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        check(SetInformationJobObject(
            j.as_raw_handle(),
            JobObjectExtendedLimitInformation,
            (&raw const x).cast(),
            size_of_val(&x) as u32,
        ))?;
        Ok(j)
    }
}

/// An attribute list for two values.
struct Attributes(Vec<u64>);

impl Attributes {
    fn new() -> io::Result<Attributes> {
        let mut size = 0usize;
        // SAFETY: the first call only answers the size; the second gets a buffer of that size.
        unsafe {
            InitializeProcThreadAttributeList(null_mut(), 2, 0, &mut size);
            let mut list = vec![0u64; size.div_ceil(8).max(1)];
            check(InitializeProcThreadAttributeList(
                list.as_mut_ptr().cast(),
                2,
                0,
                &mut size,
            ))?;
            Ok(Attributes(list))
        }
    }

    fn ptr(&mut self) -> LPPROC_THREAD_ATTRIBUTE_LIST {
        self.0.as_mut_ptr().cast()
    }

    /// # Safety
    /// `value` and `size` are what `attribute` wants, and live until the process is created.
    unsafe fn set(&mut self, attribute: u32, value: *const c_void, size: usize) -> io::Result<()> {
        // SAFETY: by the caller.
        check(unsafe {
            UpdateProcThreadAttribute(
                self.ptr(),
                0,
                attribute as usize,
                value,
                size,
                null_mut(),
                null(),
            )
        })
    }
}

impl Drop for Attributes {
    fn drop(&mut self) {
        // SAFETY: initialised in `new`.
        unsafe { DeleteProcThreadAttributeList(self.ptr()) };
    }
}

/// `NAME=value`, each with a zero, and one more at the end; in the order that Windows wants.
fn block(term: &str) -> Vec<u16> {
    let all: BTreeMap<OsString, (OsString, OsString)> = environment(term)
        .into_iter()
        .map(|(n, v)| (n.to_ascii_uppercase(), (n, v)))
        .collect();
    let mut b = Vec::new();
    for (name, value) in all.into_values() {
        b.extend(name.encode_wide().chain([u16::from(b'=')]));
        b.extend(value.encode_wide().chain([0]));
    }
    b.push(0);
    b
}

/// The program by its full path in quotes, and its arguments. They are ours (`-NoLogo`), so one that would need quotes is
/// a mistake.
fn command_line(p: &Program) -> io::Result<Vec<u16>> {
    let path = p.path.to_str().filter(|p| !p.contains('"'));
    let mut line = format!("\"{}\"", path.ok_or(ErrorKind::InvalidInput)?);
    for a in &p.args {
        if a.is_empty() || a.contains([' ', '\t', '"']) {
            return Err(ErrorKind::InvalidInput.into());
        }
        line.push(' ');
        line += a;
    }
    wide(line)
}

/// Inside the servers' runtime.
pub fn start(p: &Program, term: &str, size: Size) -> io::Result<Running> {
    let (keys, keys_end) = pipe(false)?;
    let (out, out_end) = pipe(true)?;
    let console = Console::new(size, &keys_end, &out_end)?;
    let job = job()?;
    let mut line = command_line(p)?;
    let program = wide(&p.path)?;
    let home = p.home.is_dir().then(|| wide(&p.home)).transpose()?;
    let env = block(term);
    let jobs: [HANDLE; 1] = [job.as_raw_handle()];
    let mut a = Attributes::new()?;
    // SAFETY: the console's handle is itself the value; the list of one job lives until the end of this function.
    unsafe {
        a.set(
            PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE,
            console.0 as *const c_void,
            size_of::<HPCON>(),
        )?;
        a.set(
            PROC_THREAD_ATTRIBUTE_JOB_LIST,
            jobs.as_ptr().cast(),
            size_of_val(&jobs),
        )?;
    }
    // SAFETY: plain C structures for which zero is a valid value.
    let (mut si, mut pi): (STARTUPINFOEXW, PROCESS_INFORMATION) = unsafe { (zeroed(), zeroed()) };
    si.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
    // Named, and named as nothing: else a redirected output of MyXterm would be the shell's, too.
    si.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
    si.lpAttributeList = a.ptr();
    // No handle is inherited, so it needs no turn among other starts (`myxterm_spawn_lock`).
    // SAFETY: every pointer is to a living, zero-terminated or sized value from above.
    check(unsafe {
        CreateProcessW(
            program.as_ptr(),
            line.as_mut_ptr(),
            null(),
            null(),
            0,
            EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT,
            env.as_ptr().cast(),
            home.as_ref().map_or(null(), |h| h.as_ptr()),
            (&raw const si).cast(),
            &mut pi,
        )
    })?;
    // SAFETY: both handles are ours and valid.
    let process = unsafe {
        drop(OwnedHandle::from_raw_handle(pi.hThread));
        Arc::new(OwnedHandle::from_raw_handle(pi.hProcess))
    };
    let console = Arc::new(Mutex::new(Some(console)));
    let end = End {
        console: Arc::clone(&console),
        rest: Some((job, Arc::clone(&process))),
    };
    let (tell, told) = oneshot::channel();
    std::thread::Builder::new()
        .name("shell-end".into())
        .spawn(move || {
            let mut code = 0;
            // SAFETY: a handle that this thread keeps open.
            unsafe {
                WaitForSingleObject(process.as_raw_handle(), INFINITE);
                GetExitCodeProcess(process.as_raw_handle(), &mut code);
            }
            let _ = tell.send(code);
        })?;
    Ok(Running {
        io: Box::new(Ends { out, keys }),
        resize: Box::new(move |s| {
            let c = console.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(c) = &*c {
                // SAFETY: open as long as it is in there.
                unsafe { ResizePseudoConsole(c.0, coord(s)) };
            }
        }),
        over: Box::pin(async { told.await.unwrap_or(0) }),
        end: Box::new(end),
    })
}

/// Ends the job when it is dropped.
struct End {
    console: Arc<Mutex<Option<Console>>>,
    rest: Option<(OwnedHandle, Arc<OwnedHandle>)>,
}

impl Drop for End {
    fn drop(&mut self) {
        let console = self
            .console
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        let Some((job, process)) = self.rest.take() else {
            return;
        };
        // Closing hangs up, and may wait until its programs are gone: beside the one who counts the seconds. Without a
        // thread for either the job is closed at once, which kills everything in it.
        let hang_up = std::thread::Builder::new().name("shell-end".into());
        let hang_up = hang_up.spawn(move || drop(console));
        let wait = std::thread::Builder::new().name("shell-end".into());
        let _ = wait.spawn(move || {
            if hang_up.is_ok() {
                let ms = u32::try_from(GRACE.as_millis()).unwrap_or(0);
                // SAFETY: a handle that lives in this thread.
                unsafe { WaitForSingleObject(process.as_raw_handle(), ms) };
            }
            // SAFETY: ours. What the shell left behind ends here, also when the shell itself is gone already.
            unsafe { TerminateJobObject(job.as_raw_handle(), 1) };
            drop(job);
        });
    }
}
