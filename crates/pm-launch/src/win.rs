//! The Windows calls. Every `unsafe` block says what it relies on. A failure on the way ends what was started: [`Job`] ends
//! everything in it when it is dropped.

use crate::{Limits, MAX_STDIN, Output, Refused, Stop, command_line, environment, is_exe, starter};
use myxterm_elevation::folder;
use std::ffi::{OsStr, OsString, c_void};
use std::fs::{File, OpenOptions};
use std::io;
use std::mem::{size_of, zeroed};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::Arc;
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows_sys::Win32::Security::*;
use windows_sys::Win32::Storage::FileSystem::*;
use windows_sys::Win32::System::JobObjects::*;
use windows_sys::Win32::System::Pipes::{
    CreatePipe, PIPE_NOWAIT, PIPE_READMODE_BYTE, PeekNamedPipe, SetNamedPipeHandleState,
};
use windows_sys::Win32::System::Threading::*;
use zeroize::Zeroizing;

pub use myxterm_elevation::shells::{program_files_dir, system_dir};

/// The code of a process that we ended.
const ENDED_BY_US: u32 = 9;
/// How long the start waits until MyXterm starts no other program.
const TURN: Duration = Duration::from_secs(4);
/// How often the pipes are looked at while the program runs. Nothing runs when no program does.
const SLICE: Duration = Duration::from_millis(15);
/// Room asked for in the pipe to the program: far more than is written.
const STDIN_ROOM: u32 = 64 * 1024;

fn check_ok(ok: i32) -> io::Result<()> {
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn wide(s: &OsStr) -> Vec<u16> {
    s.encode_wide().collect()
}

fn zero_ended(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain([0]).collect()
}

/// A file that passed the check, held open: nobody can write, rename or delete it while this lives.
#[derive(Debug)]
pub struct Checked {
    path: PathBuf,
    _held: File,
    /// The volume's number and the file's, as text: which file this is, whatever it is called.
    pub file: String,
    /// The owner's SID.
    pub owner: String,
    pub size: u64,
    pub modified: std::time::SystemTime,
}

impl Checked {
    /// Where the file really is, every link and junction resolved: the path that is started.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// Opened for reading; others may read too, nothing else.
fn hold(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .open(path)
}

fn file_id(f: &File) -> io::Result<String> {
    // SAFETY: a plain C structure for which zero is a valid value.
    let mut id: FILE_ID_INFO = unsafe { zeroed() };
    // SAFETY: `f` is an open file; the buffer has the size and type of its class.
    check_ok(unsafe {
        GetFileInformationByHandleEx(
            f.as_raw_handle(),
            FileIdInfo,
            (&raw mut id).cast(),
            size_of::<FILE_ID_INFO>() as u32,
        )
    })?;
    let mut text = format!("{:016x}:", id.VolumeSerialNumber);
    for b in id.FileId.Identifier {
        text.push_str(&format!("{b:02x}"));
    }
    Ok(text)
}

/// Checks the program at `found`; nothing is run. See the crate's text for the rules.
pub fn check(found: &Path) -> Result<Checked, Refused> {
    let gone = |e: io::Error| match e.kind() {
        io::ErrorKind::NotFound => Refused::Missing,
        _ => Refused::Unsafe(format!("{} can't be opened ({e})", found.display())),
    };
    let name = |p: &Path| p.to_str().map(str::to_string).ok_or(Refused::NotAProgram);
    let rules = |p: &Path| {
        let p = name(p)?;
        if !is_exe(&p) {
            return Err(Refused::NotAProgram);
        }
        starter(&p).map_or(Ok(()), |s| Err(Refused::Starter(s)))
    };
    if !found.is_absolute() {
        return Err(Refused::NotAProgram);
    }
    rules(found)?;
    let held = hold(found).map_err(gone)?;
    let me = my_sid().map_err(|e| Refused::Unsafe(format!("the account can't be read ({e})")))?;
    let path = folder::check_program_for(found, &me).map_err(|why| match why {
        folder::Refusal::NotLocal(_) => Refused::NotAProgram,
        why => Refused::Unsafe(why.to_string()),
    })?;
    rules(&path)?;
    // The path that was checked leads to the file that is held; both stay so while it is held.
    let same = hold(&path)
        .and_then(|f| Ok(file_id(&f)? == file_id(&held)?))
        .map_err(gone)?;
    if !same {
        return Err(Refused::Unsafe(format!(
            "{} was replaced just now",
            found.display()
        )));
    }
    let meta = held.metadata().map_err(gone)?;
    if !meta.is_file() {
        return Err(Refused::NotAProgram);
    }
    let owner = folder::security_of(&path)
        .map_err(|e| Refused::Unsafe(format!("{} has no readable owner ({e})", path.display())))?
        .owner;
    Ok(Checked {
        file: file_id(&held).map_err(gone)?,
        owner,
        size: meta.len(),
        modified: meta.modified().map_err(gone)?,
        path,
        _held: held,
    })
}

/// The account this process runs as, as a string SID.
pub fn my_sid() -> io::Result<String> {
    let mut token: HANDLE = null_mut();
    // SAFETY: the pseudo handle of this process; `token` is ours on success.
    let token = unsafe {
        check_ok(OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_QUERY,
            &mut token,
        ))?;
        OwnedHandle::from_raw_handle(token)
    };
    let mut size = 0u32;
    // SAFETY: the first call only answers the size.
    unsafe { GetTokenInformation(token.as_raw_handle(), TokenUser, null_mut(), 0, &mut size) };
    if size == 0 {
        return Err(io::Error::last_os_error());
    }
    // u64: aligned for the pointers in it.
    let mut user = vec![0u64; (size as usize).div_ceil(8)];
    // SAFETY: the buffer has `size` bytes; on success it starts with a TOKEN_USER whose SID lies in the same buffer.
    let sid = unsafe {
        check_ok(GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            user.as_mut_ptr().cast(),
            size,
            &mut size,
        ))?;
        (*user.as_ptr().cast::<TOKEN_USER>()).User.Sid
    };
    let mut text: *mut u16 = null_mut();
    // SAFETY: a valid SID in the living buffer; `text` is a zero-ended string of Windows' on success, freed here once.
    unsafe {
        check_ok(ConvertSidToStringSidW(sid, &mut text))?;
        let mut n = 0;
        while *text.add(n) != 0 {
            n += 1;
        }
        let s = String::from_utf16_lossy(std::slice::from_raw_parts(text, n));
        LocalFree(text.cast());
        Ok(s)
    }
}

/// Everything in it ends when this is dropped.
struct Job(OwnedHandle);

impl Job {
    fn new() -> io::Result<Job> {
        // SAFETY: no name, not inheritable; the structure matches its class and size.
        unsafe {
            let j = CreateJobObjectW(null(), null());
            if j.is_null() {
                return Err(io::Error::last_os_error());
            }
            let j = OwnedHandle::from_raw_handle(j);
            let mut x: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = zeroed();
            // Neither of the "breakaway" limits: a helper can't leave.
            x.BasicLimitInformation.LimitFlags =
                JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION;
            check_ok(SetInformationJobObject(
                j.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                (&raw const x).cast(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            ))?;
            Ok(Job(j))
        }
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        // At once and by name, not only through the closing of the last handle.
        // SAFETY: a job of ours.
        unsafe { TerminateJobObject(self.0.as_raw_handle(), ENDED_BY_US) };
    }
}

/// (read end, write end), neither inheritable.
fn pipe(room: u32) -> io::Result<(OwnedHandle, OwnedHandle)> {
    let (mut r, mut w): (HANDLE, HANDLE) = (null_mut(), null_mut());
    // SAFETY: both handles are ours on success.
    unsafe {
        check_ok(CreatePipe(&mut r, &mut w, null(), room))?;
        Ok((
            OwnedHandle::from_raw_handle(r),
            OwnedHandle::from_raw_handle(w),
        ))
    }
}

fn inheritable(h: &OwnedHandle, on: bool) -> io::Result<()> {
    let flag = if on { HANDLE_FLAG_INHERIT } else { 0 };
    // SAFETY: a handle of ours.
    check_ok(unsafe { SetHandleInformation(h.as_raw_handle(), HANDLE_FLAG_INHERIT, flag) })
}

/// An attribute list for the start of a process.
struct Attributes(Vec<u64>);

impl Attributes {
    fn new(count: u32) -> io::Result<Attributes> {
        let mut size = 0usize;
        // SAFETY: the first call only answers the size; the second gets a buffer of that size.
        unsafe {
            InitializeProcThreadAttributeList(null_mut(), count, 0, &mut size);
            let mut list = vec![0u64; size.div_ceil(8).max(1)];
            check_ok(InitializeProcThreadAttributeList(
                list.as_mut_ptr().cast(),
                count,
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
    /// `value` must be what `attribute` wants and live until the process is created.
    unsafe fn set<T>(&mut self, attribute: u32, value: &T) -> io::Result<()> {
        // SAFETY: by the caller.
        check_ok(unsafe {
            UpdateProcThreadAttribute(
                self.ptr(),
                0,
                attribute as usize,
                (&raw const *value).cast(),
                size_of::<T>(),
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

/// Writes all of `text` into the empty pipe `to` and closes it. Never waits: a program that doesn't read can't hold us up.
fn hand_over(to: OwnedHandle, text: &[u8]) -> io::Result<()> {
    if text.is_empty() {
        return Ok(());
    }
    let mode = PIPE_READMODE_BYTE | PIPE_NOWAIT;
    let mut written = 0u32;
    // SAFETY: our own end of the pipe; the text has the length given, which is far below u32.
    unsafe {
        check_ok(SetNamedPipeHandleState(
            to.as_raw_handle(),
            &mode,
            null(),
            null(),
        ))?;
        check_ok(WriteFile(
            to.as_raw_handle(),
            text.as_ptr(),
            text.len() as u32,
            &mut written,
            null_mut(),
        ))?;
    }
    if written as usize == text.len() {
        Ok(())
    } else {
        Err(io::ErrorKind::WriteZero.into())
    }
}

/// Reads what is in the pipe now into `chunk`. `Ok(0)`: nothing yet. `Err`: every writer is gone.
fn read_now(from: &OwnedHandle, chunk: &mut [u8]) -> io::Result<usize> {
    let (mut there, mut got) = (0u32, 0u32);
    // SAFETY: our own end of the pipe; no buffer is given, only the count is asked.
    check_ok(unsafe {
        PeekNamedPipe(
            from.as_raw_handle(),
            null_mut(),
            0,
            null_mut(),
            &mut there,
            null_mut(),
        )
    })?;
    if there == 0 {
        return Ok(0);
    }
    let want = (there as usize).min(chunk.len()) as u32;
    // SAFETY: at least `want` bytes are in the pipe and nobody else reads it, so this returns at once; `chunk` has room
    // for them.
    check_ok(unsafe {
        ReadFile(
            from.as_raw_handle(),
            chunk.as_mut_ptr(),
            want,
            &mut got,
            null_mut(),
        )
    })?;
    Ok(got as usize)
}

/// Runs `program` once. `stdin` is written before its first instruction and the pipe closed; `env` is its whole environment.
/// The caller's thread waits here, up to the time limit; `cancelled` is asked often.
pub fn run(
    program: &Checked,
    args: &[OsString],
    env: &[(OsString, OsString)],
    stdin: &[u8],
    limits: &Limits,
    cancelled: &dyn Fn() -> bool,
) -> Result<Output, Stop> {
    let deadline = Instant::now() + limits.time;
    let start = |_: io::Error| Stop::Start;
    if stdin.len() > MAX_STDIN {
        return Err(Stop::Start);
    }
    let application = zero_ended(program.path.as_os_str());
    let args: Vec<Vec<u16>> = args.iter().map(|a| wide(a)).collect();
    let mut command = command_line(&wide(program.path.as_os_str()), &args).ok_or(Stop::Start)?;
    let mut vars: Vec<(Vec<u16>, Vec<u16>)> = env.iter().map(|(k, v)| (wide(k), wide(v))).collect();
    let block = environment(&vars);
    vars.iter_mut()
        .for_each(|(_, v)| zeroize::Zeroize::zeroize(v));
    let block = block.ok_or(Stop::Start)?;
    // Only administrators and the system write there, so nothing in it can be loaded or run by mistake.
    let folder = system_dir().map_err(start)?;
    let folder = zero_ended(folder.as_os_str());

    let job = Job::new().map_err(start)?;
    let (child_in, to_child) = pipe(STDIN_ROOM).map_err(start)?;
    let (out, child_out) = pipe(0).map_err(start)?;
    let (err, child_err) = pipe(0).map_err(start)?;
    let theirs = [child_in, child_out, child_err].map(Arc::new);
    let (process, thread) = create(&application, &mut command, &block, &folder, &job, &theirs)?;
    drop(theirs);
    drop(block);
    hand_over(to_child, stdin).map_err(|_| Stop::Internal)?;
    // SAFETY: the main thread of the process, suspended once.
    if unsafe { ResumeThread(thread.as_raw_handle()) } == u32::MAX {
        return Err(Stop::Start);
    }
    drop(thread);
    collect(&process, out, err, limits, deadline, cancelled)
    // `job` ends here: whatever the program left behind ends with it.
}

/// Creates the process, suspended and inside `job`. `theirs` are the only handles of ours it gets.
fn create(
    application: &[u16],
    command: &mut [u16],
    env: &[u16],
    folder: &[u16],
    job: &Job,
    theirs: &[Arc<OwnedHandle>; 3],
) -> Result<(OwnedHandle, OwnedHandle), Stop> {
    let handles: [HANDLE; 3] = theirs.each_ref().map(|h| h.as_raw_handle());
    let jobs: [HANDLE; 1] = [job.0.as_raw_handle()];
    let mut a = Attributes::new(2).map_err(|_| Stop::Start)?;
    // SAFETY: each value has the type its attribute wants and lives until the end of this function.
    unsafe {
        a.set(PROC_THREAD_ATTRIBUTE_HANDLE_LIST, &handles)
            .and_then(|()| a.set(PROC_THREAD_ATTRIBUTE_JOB_LIST, &jobs))
            .map_err(|_| Stop::Start)?;
    }
    // SAFETY: plain C structures for which zero is a valid value.
    let (mut si, mut pi): (STARTUPINFOEXW, PROCESS_INFORMATION) = unsafe { (zeroed(), zeroed()) };
    si.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
    si.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
    si.StartupInfo.hStdInput = handles[0];
    si.StartupInfo.hStdOutput = handles[1];
    si.StartupInfo.hStdError = handles[2];
    si.lpAttributeList = a.ptr();

    // The one moment in which the three can be inherited: no other program of ours is started in it.
    let three = theirs.clone();
    let reach = move |on| three.iter().for_each(|h| drop(inheritable(h, on)));
    let made = myxterm_spawn_lock::start_alone(TURN, reach, || {
        // SAFETY: every pointer is to a living, zero-ended or sized value from above.
        check_ok(unsafe {
            CreateProcessW(
                application.as_ptr(),
                command.as_mut_ptr(),
                null(),
                null(),
                1,
                CREATE_SUSPENDED
                    | EXTENDED_STARTUPINFO_PRESENT
                    | CREATE_NO_WINDOW
                    | CREATE_UNICODE_ENVIRONMENT,
                env.as_ptr().cast::<c_void>(),
                folder.as_ptr(),
                (&raw const si).cast(),
                &mut pi,
            )
        })
    });
    let cut = match made {
        Err(myxterm_spawn_lock::Busy) | Ok((Err(_), _)) => return Err(Stop::Start),
        Ok((Ok(()), cut)) => cut,
    };
    // SAFETY: both handles are ours and valid.
    let (process, thread) = unsafe {
        (
            OwnedHandle::from_raw_handle(pi.hProcess),
            OwnedHandle::from_raw_handle(pi.hThread),
        )
    };
    let mut inside = 0;
    // SAFETY: both are handles of ours; `inside` is a live local.
    let asked =
        unsafe { IsProcessInJob(process.as_raw_handle(), job.0.as_raw_handle(), &mut inside) };
    // Without its handles (the start took too long) or outside the job it never runs an instruction.
    if cut || asked == 0 || inside == 0 {
        // SAFETY: a process of ours that is still suspended.
        unsafe { TerminateProcess(process.as_raw_handle(), ENDED_BY_US) };
        return Err(Stop::Start);
    }
    Ok((process, thread))
}

fn collect(
    process: &OwnedHandle,
    out: OwnedHandle,
    err: OwnedHandle,
    limits: &Limits,
    deadline: Instant,
    cancelled: &dyn Fn() -> bool,
) -> Result<Output, Stop> {
    let (mut out, mut err) = (Some(out), Some(err));
    let mut stdout = Zeroizing::new(Vec::with_capacity(limits.stdout));
    let mut stderr = Zeroizing::new(Vec::with_capacity(limits.stderr));
    let mut chunk = Zeroizing::new([0u8; 1024]);
    let mut ended: Option<Instant> = None;
    loop {
        if cancelled() {
            return Err(Stop::Cancelled);
        }
        let now = Instant::now();
        if now >= deadline {
            return Err(Stop::Timeout);
        }
        // Whether it had ended is asked before the pipes are emptied: all it wrote is there then.
        if ended.is_none() {
            // SAFETY: a process handle of ours.
            match unsafe { WaitForSingleObject(process.as_raw_handle(), 0) } {
                WAIT_OBJECT_0 => ended = Some(now),
                WAIT_TIMEOUT => {}
                _ => return Err(Stop::Internal),
            }
        }
        let mut read = false;
        if let Some(o) = &out {
            match read_now(o, &mut chunk[..]) {
                Ok(0) => {}
                Ok(n) if stdout.len() + n > limits.stdout => return Err(Stop::TooLarge),
                Ok(n) => {
                    stdout.extend_from_slice(&chunk[..n]);
                    read = true;
                }
                Err(_) => out = None,
            }
        }
        if let Some(e) = &err {
            match read_now(e, &mut chunk[..]) {
                Ok(0) => {}
                Ok(n) => {
                    let room = limits.stderr - stderr.len();
                    stderr.extend_from_slice(&chunk[..n.min(room)]);
                    read = true;
                }
                Err(_) => err = None,
            }
        }
        if read {
            continue;
        }
        if let Some(at) = ended
            && (out.is_none() && err.is_none() || now.duration_since(at) >= limits.grace)
        {
            break;
        }
        let slice = SLICE.min(deadline.saturating_duration_since(now));
        match ended {
            Some(_) => std::thread::sleep(slice),
            // SAFETY: a process handle of ours.
            None => unsafe {
                WaitForSingleObject(process.as_raw_handle(), slice.as_millis() as u32);
            },
        }
    }
    let mut code = 0u32;
    // SAFETY: a process handle of ours; the process has ended.
    check_ok(unsafe { GetExitCodeProcess(process.as_raw_handle(), &mut code) })
        .map_err(|_| Stop::Internal)?;
    Ok(Output {
        code: code as i32,
        stdout,
        stderr,
    })
}

#[cfg(test)]
#[path = "win_tests.rs"]
mod tests;
