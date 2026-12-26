//! The Windows calls. Every `unsafe` block says what it relies on. A failure on the way ends what was started: the
//! guards ([`Profile`], [`Proc`]) undo their part when dropped.

use crate::owner::{FILE_MAX, Owner, profile_of};
use crate::token::{Seen, is_package_claim, mapping, packages_own};
use crate::{Cage, OTHER_BUILD, PROGRAM, Swept};
use myxterm_spawn_lock::Busy;
use myxterm_x_server::{
    EXIT_OTHER_BUILD, KEYMAP_MAX, LOG_TOTAL, Launch, Launched, LogText, Process, SOCKET_INFO,
    START_SIZE, start_block,
};
use std::ffi::{OsStr, OsString, c_void};
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::mem::{size_of, size_of_val, zeroed};
use std::net::TcpStream;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, AsRawSocket, FromRawHandle, OwnedHandle};
use std::path::Path;
use std::ptr::{null, null_mut};
use std::sync::{Arc, PoisonError};
use std::time::Duration;
use tokio::sync::oneshot;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Networking::WinSock::{WSADuplicateSocketW, WSAPROTOCOL_INFOW};
use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows_sys::Win32::Security::Isolation::*;
use windows_sys::Win32::Security::*;
use windows_sys::Win32::Storage::FileSystem::*;
use windows_sys::Win32::Storage::Packaging::Appx::GetPackageFullName;
use windows_sys::Win32::System::JobObjects::*;
use windows_sys::Win32::System::Pipes::CreatePipe;
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_READ, RRF_RT_REG_SZ, RegCloseKey, RegGetValueW, RegOpenKeyExW,
};
use windows_sys::Win32::System::Threading::*;
use windows_sys::Win32::System::WindowsProgramming::{
    GetComputerNameW, PROCESS_CREATION_CHILD_PROCESS_RESTRICTED,
    PROCESS_CREATION_DESKTOP_APP_BREAKAWAY_ENABLE_PROCESS_TREE,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetKeyboardLayout;
use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};

/// The code of a process that we ended.
const ENDED_BY_US: u32 = 9;
/// How long the start waits until MyXterm starts no other program.
const TURN: Duration = Duration::from_secs(4);
const BUSY: &str = "MyXterm's X server can't be started: MyXterm is starting another program and that hangs. Remote windows can't open.";
const TOO_SLOW: &str = "MyXterm's X server can't be started: Windows took too long to start its program, perhaps because of a virus scanner. Remote windows can't open.";
/// How long writing the start block may take.
const BLOCK_TIME: Duration = Duration::from_secs(15);
const PROCESS_MEMORY: usize = 256 << 20;
/// Everything the job can forbid a program with windows: foreign handles, the clipboard both ways, system settings, the
/// display's settings, global atoms, other desktops, the end of the Windows session (winnt.h, `JOB_OBJECT_UILIMIT_*`).
const UI_LIMITS: u32 = 0xff;
/// After this the log is read at this many bytes a second, so only the server waits.
const LOG_PER_SECOND: usize = 16 * 1024;

/// winbase.h, `PROCESS_CREATION_MITIGATION_POLICY_*_ALWAYS_ON`: windows-sys has no names for them.
const MITIGATIONS: u64 = 1 << 12 // HEAP_TERMINATE
    | 1 << 16 // BOTTOM_UP_ASLR
    | 1 << 20 // HIGH_ENTROPY_ASLR
    | 1 << 32 // EXTENSION_POINT_DISABLE
    | 1 << 36 // PROHIBIT_DYNAMIC_CODE
    | 1 << 52 // IMAGE_LOAD_NO_REMOTE
    | 1 << 56 // IMAGE_LOAD_NO_LOW_LABEL
    | 1 << 60; // IMAGE_LOAD_PREFER_SYSTEM32

/// winnt.h, `FILE_PERSISTENT_ACLS`.
const PERSISTENT_ACLS: u32 = 8;

fn wide(s: impl AsRef<OsStr>) -> Vec<u16> {
    s.as_ref().encode_wide().chain([0]).collect()
}

fn check(ok: i32) -> io::Result<()> {
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn hresult(h: i32) -> io::Result<()> {
    if h < 0 {
        Err(io::Error::from_raw_os_error(h))
    } else {
        Ok(())
    }
}

fn failed(step: &str) -> impl Fn(io::Error) -> String {
    let step = step.to_string();
    move |e| {
        format!(
            "MyXterm's X server can't be started in its cage ({step}: {e}), so remote windows can't open."
        )
    }
}

/// Whether Windows keeps permissions with the files of the drive that `path` is on, or will be made on. The cage closes
/// files through them and through nothing else. What can't be asked counts as no.
pub(crate) fn has_rights(path: &Path) -> bool {
    let Some(there) = path.ancestors().find(|p| p.exists()) else {
        return false;
    };
    let mut flags = 0;
    // Through the open folder, so that a link or a mounted drive is asked and not the drive of the letter.
    let asked = OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(there)
        .and_then(|f| {
            // SAFETY: an open handle; every buffer that isn't wanted is null with length 0, as documented.
            check(unsafe {
                GetVolumeInformationByHandleW(
                    f.as_raw_handle(),
                    null_mut(),
                    0,
                    null_mut(),
                    null_mut(),
                    &mut flags,
                    null_mut(),
                    0,
                )
            })
        });
    asked.is_ok() && flags & PERSISTENT_ACLS != 0
}

// --------------------------------------------------------------------------------------------------- the profile

/// A SID that Windows allocated with `AllocateAndInitializeSid`'s allocator.
struct Sid(PSID);

impl Drop for Sid {
    fn drop(&mut self) {
        // SAFETY: from CreateAppContainerProfile or DeriveAppContainerSidFromAppContainerName, both documented to be
        // freed with FreeSid; freed once.
        unsafe { FreeSid(self.0) };
    }
}

fn sid_text(sid: PSID) -> io::Result<OsString> {
    let mut p: *mut u16 = null_mut();
    // SAFETY: `sid` is a valid SID of the caller; on success `p` is a zero-terminated string to be freed with LocalFree.
    unsafe {
        check(ConvertSidToStringSidW(sid, &mut p))?;
        let n = (0..).take_while(|i| *p.add(*i) != 0).count();
        let s = OsString::from_wide(std::slice::from_raw_parts(p, n));
        LocalFree(p.cast());
        Ok(s)
    }
}

/// Account, computer and, in the Store version, the package: a container that a packaged app made is another one than that
/// of the same name made by an installed or portable MyXterm, so neither can remove what the other left.
fn who() -> io::Result<String> {
    let token = own_token(TOKEN_QUERY)?;
    let user = token_info(&token, TokenUser).ok_or_else(io::Error::last_os_error)?;
    // SAFETY: TokenUser answers with a TOKEN_USER whose SID lies in the same, still living buffer.
    let sid = sid_text(unsafe { (*user.as_ptr().cast::<TOKEN_USER>()).User.Sid })?;
    let mut b = [0u16; 64];
    let mut n = b.len() as u32;
    // SAFETY: `n` is the buffer's length in units.
    check(unsafe { GetComputerNameW(b.as_mut_ptr(), &mut n) })?;
    let package = match myxterm_package_identity::current() {
        Some(p) => format!("/{}", p.family_name.as_deref().unwrap_or("?")),
        None => String::new(),
    };
    Ok(format!(
        "{}@{}{package}",
        sid.to_string_lossy(),
        String::from_utf16_lossy(&b[..n as usize])
    ))
}

/// The SID that the owner file names. Without one (killed between making the container and writing it down) Windows is
/// asked, which answers inside a package with the package's container of this name.
fn profile_sid(o: &Owner) -> io::Result<String> {
    if let Some(s) = &o.sid {
        return Ok(s.clone());
    }
    let mut sid: PSID = null_mut();
    // SAFETY: a zero-terminated name; on success `sid` is ours to free.
    hresult(unsafe {
        DeriveAppContainerSidFromAppContainerName(wide(&o.name).as_ptr(), &mut sid)
    })?;
    Ok(sid_text(Sid(sid).0)?.to_string_lossy().into_owned())
}

/// The mark on the stored profile. `None`: there is no such profile. Not to be told: an error, never "none", or the owner
/// file would go and leave a profile that nobody removes.
pub(crate) fn profile_tag(o: &Owner) -> io::Result<Option<String>> {
    let key = format!(
        "Software\\Classes\\Local Settings\\Software\\Microsoft\\Windows\\CurrentVersion\\AppContainer\\Mappings\\{}",
        mapping(&profile_sid(o)?)
    );
    let mut open: HKEY = null_mut();
    // SAFETY: a zero-terminated name; on success `open` is ours to close, and nothing else uses it.
    match unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            wide(&key).as_ptr(),
            0,
            KEY_READ,
            &mut open,
        )
    } {
        ERROR_SUCCESS => drop(unsafe { RegCloseKey(open) }),
        ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => return Ok(None),
        e => return Err(io::Error::from_raw_os_error(e as i32)),
    }
    let mut b = [0u16; 128];
    let mut n = size_of_val(&b) as u32;
    // SAFETY: zero-terminated names, `n` is the buffer's size in bytes. RegGetValueW ends the string with a zero.
    let r = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            wide(&key).as_ptr(),
            wide("DisplayName").as_ptr(),
            RRF_RT_REG_SZ,
            null_mut(),
            b.as_mut_ptr().cast(),
            &mut n,
        )
    };
    if r != ERROR_SUCCESS {
        return Err(io::Error::from_raw_os_error(r as i32));
    }
    let end = b.iter().position(|c| *c == 0).unwrap_or(b.len());
    Ok(Some(String::from_utf16_lossy(&b[..end])))
}

fn delete_profile(name: &str) -> io::Result<()> {
    // SAFETY: a zero-terminated name.
    hresult(unsafe { DeleteAppContainerProfile(wide(name).as_ptr()) })
}

/// Deletes the open file and closes it.
fn drop_file(f: File) {
    let d = FILE_DISPOSITION_INFO { DeleteFile: true };
    // SAFETY: the handle was opened with DELETE; the size is the structure's.
    unsafe {
        SetFileInformationByHandle(
            f.as_raw_handle(),
            FileDispositionInfo,
            (&raw const d).cast(),
            size_of::<FILE_DISPOSITION_INFO>() as u32,
        )
    };
}

/// The container profile of one server with its owner file. Dropped only after the process is gone.
struct Profile {
    owner: Owner,
    sid: Sid,
    file: Option<File>,
    made: bool,
}

// SAFETY: the SID is a private, never changed block of memory; FreeSid may run on any thread.
unsafe impl Send for Profile {}

impl Profile {
    /// Never deletes an existing profile first: the name is new.
    fn new(owners: &Path) -> Result<Profile, String> {
        let mut random = [0u8; 24];
        getrandom::fill(&mut random)
            .map_err(|e| failed("randomness")(io::Error::other(e.to_string())))?;
        let o = Owner::new(&random, who().map_err(failed("account"))?);
        std::fs::create_dir_all(owners).map_err(failed("owner file"))?;
        // The file first, held open for nobody else as long as the server lives: a profile without one can't exist.
        let mut file = OpenOptions::new()
            .access_mode(GENERIC_READ | GENERIC_WRITE | DELETE)
            .share_mode(0)
            .create_new(true)
            .write(true)
            .open(owners.join(o.file_name()))
            .map_err(failed("owner file"))?;
        let written = file
            .write_all(o.text().as_bytes())
            .and_then(|()| file.sync_all());
        let mut p = Profile {
            owner: o,
            sid: Sid(null_mut()),
            file: Some(file),
            made: false,
        };
        written.map_err(failed("owner file"))?;
        // SAFETY: zero-terminated strings, no capabilities; on success the SID is ours to free.
        hresult(unsafe {
            CreateAppContainerProfile(
                wide(&p.owner.name).as_ptr(),
                wide(&p.owner.tag).as_ptr(),
                wide("Runs MyXterm's X server. Removed when it ends.").as_ptr(),
                null(),
                0,
                &mut p.sid.0,
            )
        })
        .map_err(failed("container"))?;
        p.made = true;
        let sid = sid_text(p.sid.0).map_err(failed("container"))?;
        let sid = sid.to_string_lossy().into_owned();
        if let Some(f) = &mut p.file {
            f.write_all(format!("{sid}\n").as_bytes())
                .and_then(|()| f.sync_all())
                .map_err(failed("owner file"))?;
        }
        p.owner.sid = Some(sid);
        Ok(p)
    }
}

impl Drop for Profile {
    fn drop(&mut self) {
        // A profile that can't be removed now keeps its file, no longer held, for the next sweep.
        if (!self.made || delete_profile(&self.owner.name).is_ok())
            && let Some(f) = self.file.take()
        {
            drop_file(f);
        }
    }
}

pub(crate) fn sweep(owners: &Path) -> Swept {
    let mut s = Swept::default();
    let Ok(me) = who() else { return s };
    let Ok(dir) = std::fs::read_dir(owners) else {
        return s;
    };
    for e in dir.flatten() {
        let file_name = e.file_name().to_string_lossy().into_owned();
        let Some(name) = profile_of(&file_name) else {
            s.strange += 1;
            continue;
        };
        let f = OpenOptions::new()
            .access_mode(GENERIC_READ | DELETE)
            .share_mode(0)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .read(true)
            .open(e.path());
        let f = match f {
            Ok(f) => f,
            Err(e) if e.raw_os_error() == Some(ERROR_SHARING_VIOLATION as i32) => {
                s.in_use += 1;
                continue;
            }
            Err(_) => {
                s.strange += 1;
                continue;
            }
        };
        let mut text = String::new();
        let read = (&f).take(FILE_MAX as u64).read_to_string(&mut text);
        let ours = match Owner::read(&file_name, &text) {
            Some(o) if read.is_ok() && o.who == me => match profile_tag(&o) {
                Ok(None) => true,
                Ok(Some(tag)) => tag == o.tag && delete_profile(name).is_ok(),
                Err(_) => false,
            },
            // Killed between making the file and writing it: there was no profile yet.
            _ => {
                let o = Owner {
                    name: name.into(),
                    ..Owner::default()
                };
                read.is_ok() && text.is_empty() && matches!(profile_tag(&o), Ok(None))
            }
        };
        if ours {
            drop_file(f);
            s.removed += 1;
        } else {
            s.strange += 1;
        }
    }
    s
}

// ------------------------------------------------------------------------------------------------------ the token

fn own_token(access: TOKEN_ACCESS_MASK) -> io::Result<OwnedHandle> {
    let mut t: HANDLE = null_mut();
    // SAFETY: the pseudo handle of this process is always valid; `t` is ours on success.
    unsafe {
        check(OpenProcessToken(GetCurrentProcess(), access, &mut t))?;
        Ok(OwnedHandle::from_raw_handle(t))
    }
}

/// One answer about a token, aligned for every token structure.
fn token_info(token: &OwnedHandle, what: TOKEN_INFORMATION_CLASS) -> Option<Vec<u64>> {
    let mut n = 0u32;
    // SAFETY: a call without a buffer only answers the size.
    unsafe { GetTokenInformation(token.as_raw_handle(), what, null_mut(), 0, &mut n) };
    if n == 0 || n > 1 << 20 {
        return None;
    }
    let mut b = vec![0u64; (n as usize).div_ceil(8)];
    // SAFETY: the buffer has at least `n` bytes.
    let ok = unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            what,
            b.as_mut_ptr().cast(),
            n,
            &mut n,
        )
    };
    (ok != 0).then_some(b)
}

/// The groups in a TOKEN_GROUPS answer.
///
/// # Safety
/// `b` is an answer to TokenGroups or TokenCapabilities.
unsafe fn groups(b: &[u64]) -> &[SID_AND_ATTRIBUTES] {
    let g = b.as_ptr().cast::<TOKEN_GROUPS>();
    // SAFETY: the kernel wrote `GroupCount` entries behind the count, all inside the buffer it was given.
    unsafe { std::slice::from_raw_parts((&raw const (*g).Groups).cast(), (*g).GroupCount as usize) }
}

/// The names of the token's security attributes, where Windows notes among others the app package. `None`: no answer, or
/// not in the form that is known.
fn attributes(token: &OwnedHandle) -> Option<Vec<String>> {
    // ntseapi.h, `TOKEN_SECURITY_ATTRIBUTES_INFORMATION` and `TOKEN_SECURITY_ATTRIBUTE_V1`: windows-sys doesn't have them.
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct All {
        version: u16,
        reserved: u16,
        count: u32,
        first: usize,
    }
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct One {
        name: UNICODE_STRING,
        kind: u16,
        reserved: u16,
        flags: u32,
        values: u32,
        value: usize,
    }
    let b = token_info(token, TokenSecurityAttributes)?;
    let start = b.as_ptr() as usize;
    // Nothing outside the answer is read, whatever its numbers say.
    let inside = |at: usize, len: usize, align: usize| {
        at.is_multiple_of(align)
            && at >= start
            && at
                .checked_add(len)
                .is_some_and(|end| end <= start + size_of_val(&b[..]))
    };
    if !inside(start, size_of::<All>(), align_of::<All>()) {
        return None;
    }
    // SAFETY: inside the buffer and aligned (checked above); integers only.
    let all = unsafe { *b.as_ptr().cast::<All>() };
    if all.version != 1 || all.count > 1000 {
        return None;
    }
    (0..all.count as usize)
        .map(|i| {
            let at = all.first.checked_add(i * size_of::<One>())?;
            if !inside(at, size_of::<One>(), align_of::<One>()) {
                return None;
            }
            // SAFETY: inside the buffer and aligned (checked above); integers and a pointer that is checked below.
            let name = unsafe { (*(at as *const One)).name };
            let len = usize::from(name.Length);
            if !inside(name.Buffer as usize, len, align_of::<u16>()) {
                return None;
            }
            // SAFETY: inside the buffer and aligned (checked above).
            let name = unsafe { std::slice::from_raw_parts(name.Buffer, len / 2) };
            Some(String::from_utf16_lossy(name))
        })
        .collect()
}

/// Asks Windows what the suspended process got.
fn seen(process: &OwnedHandle, job: &OwnedHandle, container: &Sid) -> Seen {
    let mut s = Seen::default();
    let mut t: HANDLE = null_mut();
    // SAFETY: a process handle of ours; `t` is ours on success.
    let token = unsafe {
        if OpenProcessToken(process.as_raw_handle(), TOKEN_QUERY, &mut t) == 0 {
            return s;
        }
        OwnedHandle::from_raw_handle(t)
    };
    let mut in_job: i32 = 0;
    // SAFETY (whole block): each buffer is the kernel's answer to the class it is read as, and outlives the pointers
    // into it; the SIDs compared are valid.
    unsafe {
        if IsProcessInJob(process.as_raw_handle(), job.as_raw_handle(), &mut in_job) != 0 {
            s.in_our_job = Some(in_job != 0);
        }
        let is = token_info(&token, TokenIsAppContainer);
        let sid = token_info(&token, TokenAppContainerSid);
        if let (Some(is), Some(sid)) = (is, sid) {
            let sid = (*sid.as_ptr().cast::<TOKEN_APPCONTAINER_INFORMATION>()).TokenAppContainer;
            s.container =
                Some(is[0] as u32 == 1 && !sid.is_null() && EqualSid(sid, container.0) != 0);
        }
        let mut n = 0;
        let named = match GetPackageFullName(process.as_raw_handle(), &mut n, null_mut()) {
            APPMODEL_ERROR_NO_PACKAGE => Some(false),
            ERROR_INSUFFICIENT_BUFFER => Some(true),
            _ => None,
        };
        let claimed = attributes(&token).map(|a| a.iter().any(|a| is_package_claim(a)));
        s.packaged = named.zip(claimed).map(|(n, c)| n || c);
        let name = sid_text(container.0).unwrap_or_default();
        let family = myxterm_package_identity::current().and_then(|p| p.family_name.as_deref());
        s.capabilities = token_info(&token, TokenCapabilities).map(|b| {
            let own = |g: &&SID_AND_ATTRIBUTES| {
                sid_text(g.Sid).is_ok_and(|c| {
                    packages_own(&c.to_string_lossy(), &name.to_string_lossy(), family)
                })
            };
            let all = groups(&b);
            (all.len() - all.iter().filter(own).count()) as u32
        });
        s.user_deny_only = token_info(&token, TokenUser).map(|b| {
            let u = (*b.as_ptr().cast::<TOKEN_USER>()).User;
            u.Attributes & DENY_ONLY != 0
        });
        let mut admins = [0u64; 9]; // SECURITY_MAX_SID_SIZE is 68 bytes
        let mut n = size_of_val(&admins) as u32;
        if CreateWellKnownSid(
            WinBuiltinAdministratorsSid,
            null_mut(),
            admins.as_mut_ptr().cast(),
            &mut n,
        ) != 0
        {
            s.active_admin = token_info(&token, TokenGroups).map(|b| {
                groups(&b).iter().any(|g| {
                    EqualSid(g.Sid, admins.as_mut_ptr().cast()) != 0
                        && g.Attributes & DENY_ONLY == 0
                })
            });
        }
        s.integrity = token_info(&token, TokenIntegrityLevel).map(|b| {
            let sid = (*b.as_ptr().cast::<TOKEN_MANDATORY_LABEL>()).Label.Sid;
            *GetSidSubAuthority(sid, 0)
        });
        s.privileges = token_info(&token, TokenPrivileges)
            .map(|b| (*b.as_ptr().cast::<TOKEN_PRIVILEGES>()).PrivilegeCount);
    }
    s
}

/// winnt.h, `SE_GROUP_USE_FOR_DENY_ONLY`.
const DENY_ONLY: u32 = 0x10;

// ----------------------------------------------------------------------------------------------------- the process

struct Proc {
    job: OwnedHandle,
    /// Held as long as anybody may name the process by its number, so the number can't be given to another one.
    process: Arc<OwnedHandle>,
    pid: u32,
}

impl Process for Proc {
    fn duplicate(&self, socket: &TcpStream) -> io::Result<[u8; SOCKET_INFO]> {
        const { assert!(size_of::<WSAPROTOCOL_INFOW>() == SOCKET_INFO) };
        // SAFETY: a plain C structure for which zero is a valid value.
        let mut i: WSAPROTOCOL_INFOW = unsafe { zeroed() };
        // SAFETY: a living socket; the process number belongs to the process we hold.
        let r = unsafe { WSADuplicateSocketW(socket.as_raw_socket() as usize, self.pid, &mut i) };
        if r != 0 {
            return Err(io::Error::last_os_error());
        }
        let mut out = [0u8; SOCKET_INFO];
        // SAFETY: same size (checked above); integers only, without padding.
        unsafe {
            std::ptr::copy_nonoverlapping((&raw const i).cast(), out.as_mut_ptr(), SOCKET_INFO);
        }
        Ok(out)
    }

    fn end(&self) {
        // SAFETY: handles we own. Ending an ended process does nothing.
        unsafe {
            TerminateJobObject(self.job.as_raw_handle(), ENDED_BY_US);
            TerminateProcess(self.process.as_raw_handle(), ENDED_BY_US);
        }
    }
}

impl Drop for Proc {
    fn drop(&mut self) {
        self.end();
    }
}

fn make_job() -> io::Result<OwnedHandle> {
    // SAFETY: no name, not inheritable; the structures match their classes and sizes.
    unsafe {
        let j = CreateJobObjectW(null(), null());
        if j.is_null() {
            return Err(io::Error::last_os_error());
        }
        let j = OwnedHandle::from_raw_handle(j);
        let mut x: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = zeroed();
        x.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
            | JOB_OBJECT_LIMIT_ACTIVE_PROCESS
            | JOB_OBJECT_LIMIT_PROCESS_MEMORY
            | JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION;
        x.BasicLimitInformation.ActiveProcessLimit = 1;
        x.ProcessMemoryLimit = PROCESS_MEMORY;
        check(SetInformationJobObject(
            j.as_raw_handle(),
            JobObjectExtendedLimitInformation,
            (&raw const x).cast(),
            size_of_val(&x) as u32,
        ))?;
        let u = JOBOBJECT_BASIC_UI_RESTRICTIONS {
            UIRestrictionsClass: UI_LIMITS,
        };
        check(SetInformationJobObject(
            j.as_raw_handle(),
            JobObjectBasicUIRestrictions,
            (&raw const u).cast(),
            size_of_val(&u) as u32,
        ))?;
        Ok(j)
    }
}

/// (read end, write end), neither inheritable.
fn pipe(size: usize) -> io::Result<(OwnedHandle, OwnedHandle)> {
    let (mut r, mut w): (HANDLE, HANDLE) = (null_mut(), null_mut());
    // SAFETY: both handles are ours on success.
    unsafe {
        check(CreatePipe(&mut r, &mut w, null(), size as u32))?;
        Ok((
            OwnedHandle::from_raw_handle(r),
            OwnedHandle::from_raw_handle(w),
        ))
    }
}

/// This process's token without privileges, with the administrators and the person's own account for refusals only.
fn restricted_token() -> io::Result<OwnedHandle> {
    let own = own_token(TOKEN_ALL_ACCESS)?;
    let user = token_info(&own, TokenUser).ok_or_else(io::Error::last_os_error)?;
    let mut t: HANDLE = null_mut();
    // SAFETY: the SID lies in `user`, which lives through the call; `t` is ours on success.
    unsafe {
        let me = SID_AND_ATTRIBUTES {
            Sid: (*user.as_ptr().cast::<TOKEN_USER>()).User.Sid,
            Attributes: 0,
        };
        check(CreateRestrictedToken(
            own.as_raw_handle(),
            DISABLE_MAX_PRIVILEGE | LUA_TOKEN,
            1,
            &me,
            0,
            null(),
            0,
            null(),
            &mut t,
        ))?;
        Ok(OwnedHandle::from_raw_handle(t))
    }
}

/// Nothing of the person's environment but what the system libraries need.
fn environment() -> Vec<u16> {
    let var = |n: &str| std::env::var_os(n).unwrap_or_default();
    let root = var("SystemRoot");
    let mut path = root.clone();
    path.push("\\System32");
    let mut b = Vec::new();
    for (name, value) in [
        ("LOCALAPPDATA", var("LOCALAPPDATA")),
        ("PATH", path),
        ("SystemDrive", var("SystemDrive")),
        ("SystemRoot", root.clone()),
        ("windir", root),
    ] {
        b.extend(name.encode_utf16());
        b.push(u16::from(b'='));
        b.extend(value.encode_wide());
        b.push(0);
    }
    b.push(0);
    b
}

/// An attribute list and the values it points to.
struct Attributes {
    list: Vec<u64>,
}

impl Attributes {
    fn new(count: u32) -> io::Result<Attributes> {
        let mut size = 0usize;
        // SAFETY: the first call only answers the size; the second gets a buffer of that size.
        unsafe {
            InitializeProcThreadAttributeList(null_mut(), count, 0, &mut size);
            let mut a = Attributes {
                list: vec![0; size.div_ceil(8).max(1)],
            };
            check(InitializeProcThreadAttributeList(
                a.ptr(),
                count,
                0,
                &mut size,
            ))?;
            Ok(a)
        }
    }

    fn ptr(&mut self) -> LPPROC_THREAD_ATTRIBUTE_LIST {
        self.list.as_mut_ptr().cast()
    }

    /// # Safety
    /// `value` must be what `attribute` wants and live until the process is created.
    unsafe fn set<T>(&mut self, attribute: u32, value: &T) -> io::Result<()> {
        // SAFETY: by the caller.
        check(unsafe {
            UpdateProcThreadAttribute(
                self.ptr(),
                0,
                attribute as usize,
                (value as *const T).cast(),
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

fn inheritable(h: &OwnedHandle, on: bool) -> io::Result<()> {
    let flag = if on { HANDLE_FLAG_INHERIT } else { 0 };
    // SAFETY: a handle of ours.
    check(unsafe { SetHandleInformation(h.as_raw_handle(), HANDLE_FLAG_INHERIT, flag) })
}

/// Creates the process from the program in `folder`, suspended, in `job`. `stdin` and `log` are the only handles of ours it
/// gets.
fn create(
    cage: &Cage,
    folder: &Path,
    profile: &Profile,
    job: OwnedHandle,
    stdin: &Arc<OwnedHandle>,
    log: &Arc<OwnedHandle>,
) -> Result<(Proc, OwnedHandle), String> {
    let token = restricted_token().map_err(failed("token"))?;
    let program = folder.join(PROGRAM);
    let application = wide(&program);
    let mut quoted = OsString::from("\"");
    quoted.push(&program);
    quoted.push("\"");
    let mut command = wide(quoted);
    let folder = wide(folder);
    let env = environment();
    let mut desktop = cage.desktop.as_ref().map(wide);

    let handles: [HANDLE; 2] = [stdin.as_raw_handle(), log.as_raw_handle()];
    let no_children = PROCESS_CREATION_CHILD_PROCESS_RESTRICTED;
    let container = SECURITY_CAPABILITIES {
        AppContainerSid: profile.sid.0,
        Capabilities: null_mut(),
        CapabilityCount: 0,
        Reserved: 0,
    };
    // Born in the job: there is no moment in which the end of MyXterm would leave it behind.
    let jobs: [HANDLE; 1] = [job.as_raw_handle()];
    // Takes the process out of the app package, for a program outside its folder only. By Microsoft's words this value speaks of
    // the children of the new process, but it also ends a "stay inside" that MyXterm inherited, and there is none for the
    // process itself: `OVERRIDE` puts it *inside*. What came of it is read back.
    let leave = PROCESS_CREATION_DESKTOP_APP_BREAKAWAY_ENABLE_PROCESS_TREE;
    let mut a = Attributes::new(6).map_err(failed("attributes"))?;
    // SAFETY: each value has the type its attribute wants and lives until the end of this function.
    unsafe {
        a.set(PROC_THREAD_ATTRIBUTE_HANDLE_LIST, &handles)
            .and_then(|()| a.set(PROC_THREAD_ATTRIBUTE_JOB_LIST, &jobs))
            .and_then(|()| a.set(PROC_THREAD_ATTRIBUTE_MITIGATION_POLICY, &MITIGATIONS))
            .and_then(|()| a.set(PROC_THREAD_ATTRIBUTE_CHILD_PROCESS_POLICY, &no_children))
            .and_then(|()| a.set(PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES, &container))
            .and_then(|()| match myxterm_package_identity::is_packaged() {
                true => a.set(PROC_THREAD_ATTRIBUTE_DESKTOP_APP_POLICY, &leave),
                false => Ok(()),
            })
            .map_err(failed("attributes"))?;
    }
    // SAFETY: plain C structures for which zero is a valid value.
    let (mut si, mut pi): (STARTUPINFOEXW, PROCESS_INFORMATION) = unsafe { (zeroed(), zeroed()) };
    si.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
    si.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
    si.StartupInfo.hStdInput = handles[0];
    si.StartupInfo.hStdOutput = handles[1];
    si.StartupInfo.hStdError = handles[1];
    si.StartupInfo.lpDesktop = desktop.as_mut().map_or(null_mut(), |d| d.as_mut_ptr());
    si.lpAttributeList = a.ptr();

    // The one moment in which two handles can be inherited: no other program of ours is started in it.
    let two = [stdin.clone(), log.clone()];
    // A handle that can't be made inheritable makes the start itself fail: the list above names it.
    let reach = move |on| two.iter().for_each(|h| drop(inheritable(h, on)));
    let made = myxterm_spawn_lock::start_alone(TURN, reach, || {
        // SAFETY: every pointer is to a living, zero-terminated or sized value from above.
        check(unsafe {
            CreateProcessAsUserW(
                token.as_raw_handle(),
                application.as_ptr(),
                command.as_mut_ptr(),
                null(),
                null(),
                1,
                CREATE_SUSPENDED
                    | EXTENDED_STARTUPINFO_PRESENT
                    | DETACHED_PROCESS
                    | CREATE_UNICODE_ENVIRONMENT,
                env.as_ptr().cast::<c_void>(),
                folder.as_ptr(),
                (&raw const si).cast(),
                &mut pi,
            )
        })
    });
    match made {
        Err(Busy) => return Err(BUSY.into()),
        // Created or not, it may be without its two handles.
        Ok((Err(_), true)) => return Err(TOO_SLOW.into()),
        Ok((r, _)) => r.map_err(failed("process"))?,
    }
    // SAFETY: both handles are ours and valid.
    let (process, thread) = unsafe {
        (
            OwnedHandle::from_raw_handle(pi.hProcess),
            OwnedHandle::from_raw_handle(pi.hThread),
        )
    };
    // From here on every way out ends the process.
    let p = Proc {
        job,
        process: Arc::new(process),
        pid: pi.dwProcessId,
    };
    let got = seen(&p.process, &p.job, &profile.sid);
    if !got.is_the_cage() {
        return Err(
            "Windows didn't give MyXterm's X server the cage it needs, so it wasn't started. Remote windows can't open."
                .into(),
        );
    }
    Ok((p, thread))
}

pub(crate) fn launch(cage: &Cage, folder: &Path, l: &Launch) -> Result<Launched, String> {
    let keymap: &[u8] = match &cage.keymap {
        Some(k) => k,
        None => keymap(),
    };
    let profile = Profile::new(&cage.owners)?;
    *cage.last.lock().unwrap_or_else(PoisonError::into_inner) = Some(profile.owner.clone());
    let job = make_job().map_err(failed("job"))?;
    // The whole block has to fit into the pipe: the server looks for it at its first instruction and refuses to run
    // without it, so it is written before.
    let (stdin, to_server) = pipe(START_SIZE + KEYMAP_MAX + 4096).map_err(failed("pipe"))?;
    let (log, log_in) = pipe(65536).map_err(failed("pipe"))?;
    let (stdin, log_in) = (Arc::new(stdin), Arc::new(log_in));
    let (p, thread) = create(cage, folder, &profile, job, &stdin, &log_in)?;
    drop((stdin, log_in));

    let s = &l.sockets;
    let mut records = [[0u8; SOCKET_INFO]; 5];
    for (r, socket) in records.iter_mut().zip([
        &s.control,
        &s.inner[0],
        &s.inner[1],
        &s.outer[0],
        &s.outer[1],
    ]) {
        *r = p.duplicate(socket).map_err(failed("sockets"))?;
    }
    let block = start_block(l.mode, &l.cookie, &l.mark, &records, keymap)
        .ok_or_else(|| failed("keymap")(io::ErrorKind::InvalidData.into()))?;
    hand_over(to_server, block, BLOCK_TIME).map_err(failed("start block"))?;
    let say = cage.log;
    std::thread::Builder::new()
        .name("x-server-log".into())
        .spawn(move || read_log(File::from(log), say))
        .map_err(failed("log"))?;
    let (tx, gone) = oneshot::channel();
    let process = p.process.clone();
    std::thread::Builder::new()
        .name("x-server-end".into())
        .spawn(move || {
            let code = wait(&process);
            // Windows' own reasons are large numbers: 0xc0000135 is a missing DLL, 0xc0000142 one that didn't start.
            if code != 0 && code != EXIT_OTHER_BUILD {
                say(&format!("The X server ended with {code:#x}.")); // l10n: not-ui log line
            }
            let _ = tx.send((code == EXIT_OTHER_BUILD).then(|| OTHER_BUILD.to_string()));
            drop(profile); // only now nobody is in it
        })
        .map_err(failed("watch"))?;
    // SAFETY: the main thread of the process, suspended once.
    if unsafe { ResumeThread(thread.as_raw_handle()) } == u32::MAX {
        return Err(failed("resume")(io::Error::last_os_error()));
    }
    Ok(Launched {
        process: Arc::new(p),
        gone,
    })
}

/// Writes the start block and closes the pipe. Nobody reads yet, so a pipe that is too small for it (Windows takes the size
/// as a wish) would block for ever: that costs `limit` and no more. The caller then ends the process, and with the last
/// reader gone the writing thread ends too.
fn hand_over(
    to: OwnedHandle,
    block: impl AsRef<[u8]> + Send + 'static,
    limit: Duration,
) -> io::Result<()> {
    let (done, written) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("x-server-start".into())
        .spawn(move || {
            let _ = done.send(File::from(to).write_all(block.as_ref())); // and closed
        })?;
    written
        .recv_timeout(limit)
        .unwrap_or_else(|_| Err(io::ErrorKind::TimedOut.into()))
}

/// Sleeps in the kernel until the process has ended; its exit code.
fn wait(process: &OwnedHandle) -> u32 {
    let mut code = 0;
    // SAFETY: a process handle of ours.
    unsafe {
        WaitForSingleObject(process.as_raw_handle(), INFINITE);
        GetExitCodeProcess(process.as_raw_handle(), &mut code);
    }
    code
}

/// Hostile text: bounded, slowed down, and nothing of it is kept.
fn read_log(mut log: File, say: fn(&str)) {
    let mut text = LogText::default();
    let mut b = [0u8; 4096];
    let mut total = 0;
    while let Ok(n @ 1..) = log.read(&mut b) {
        let Some(lines) = text.feed(&b[..n]) else {
            break;
        };
        lines.iter().for_each(|l| say(l));
        total += n;
        if total >= LOG_TOTAL {
            break;
        }
        if total > LOG_PER_SECOND {
            std::thread::sleep(Duration::from_millis((n * 1000 / LOG_PER_SECOND) as u64));
        }
    }
}

/// The compiled keymap for the layout the person types with now.
fn keymap() -> &'static [u8] {
    // SAFETY: no pointers; without a foreground window the thread is 0, which means this one.
    let hkl =
        unsafe { GetKeyboardLayout(GetWindowThreadProcessId(GetForegroundWindow(), null_mut())) };
    crate::keymap::compiled(hkl as usize)
}

#[cfg(test)]
#[path = "win_tests.rs"]
mod tests;

#[cfg(any(feature = "lab", test))]
#[cfg_attr(not(feature = "lab"), allow(dead_code))]
pub(crate) mod lab {
    use super::*;
    use windows_sys::Wdk::System::Threading::{
        NtQueryInformationProcess, ProcessHandleInformation,
    };
    use windows_sys::Win32::Security::Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW;
    use windows_sys::Win32::System::StationsAndDesktops::*;

    const LOGON_ID: u32 = 0xC000_0000; // SE_GROUP_LOGON_ID

    /// `None`: this session has a visible desktop. The handles stay open for the life of the test program.
    pub fn stand_in_desktop() -> io::Result<Option<String>> {
        // SAFETY (whole block): sized buffers and zero-terminated strings that live through each call.
        unsafe {
            let mut f: USEROBJECTFLAGS = zeroed();
            let own = GetProcessWindowStation();
            check(GetUserObjectInformationW(
                own.cast(),
                UOI_FLAGS,
                (&raw mut f).cast(),
                size_of_val(&f) as u32,
                null_mut(),
            ))?;
            if f.dwFlags & 1 != 0 {
                return Ok(None);
            }
            let t = own_token(TOKEN_QUERY)?;
            let g = token_info(&t, TokenGroups).ok_or_else(io::Error::last_os_error)?;
            let logon = groups(&g)
                .iter()
                .find(|g| g.Attributes & LOGON_ID == LOGON_ID)
                .ok_or(io::ErrorKind::NotFound)?;
            let logon = sid_text(logon.Sid)?.to_string_lossy().into_owned();
            let security = |acl: String| -> io::Result<SECURITY_ATTRIBUTES> {
                let mut d: PSECURITY_DESCRIPTOR = null_mut();
                check(ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    wide(acl).as_ptr(),
                    1,
                    &mut d,
                    null_mut(),
                ))?;
                Ok(SECURITY_ATTRIBUTES {
                    nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
                    lpSecurityDescriptor: d,
                    bInheritHandle: 0,
                })
            };
            let name = format!("mxqa{}", std::process::id());
            let sa = security(format!(
                "D:(A;NP;0xf037f;;;{logon})(A;NP;0x20327;;;S-1-15-2-2)(A;NP;0x20327;;;AC)(A;NP;0xf037f;;;SY)S:(ML;;NW;;;LW)"
            ))?;
            let ws = CreateWindowStationW(wide(&name).as_ptr(), 0, 0x0200_0000, &sa);
            if ws.is_null() {
                return Err(io::Error::last_os_error());
            }
            let old = GetThreadDesktop(GetCurrentThreadId());
            check(SetProcessWindowStation(ws))?;
            let sa = security(format!(
                "D:(A;;CCDCLCSWRPWPDTLOCRSDRCWDWO;;;{logon})(A;;CCDCLCSWRPWPDTLOCRSDRCWDWO;;;SY)(A;;CCDCLCSWRPWPDTLOSDRCWDWO;;;S-1-15-2-2)(A;;CCDCLCSWRPWPDTLOSDRCWDWO;;;AC)S:(ML;;NW;;;LW)"
            ))?;
            let d = CreateDesktopW(wide("d").as_ptr(), null(), null(), 0, GENERIC_ALL, &sa);
            let e = io::Error::last_os_error();
            SetProcessWindowStation(own);
            SetThreadDesktop(old);
            if d.is_null() {
                return Err(e);
            }
            Ok(Some(format!("{name}\\d")))
        }
    }

    /// A named event of this Windows session, made if it isn't there.
    fn event(name: &str) -> io::Result<OwnedHandle> {
        // SAFETY: a zero-terminated name; the handle is ours.
        unsafe {
            let h = CreateEventW(null(), 1, 0, wide(format!("Local\\{name}")).as_ptr());
            if h.is_null() {
                return Err(io::Error::last_os_error());
            }
            Ok(OwnedHandle::from_raw_handle(h))
        }
    }

    pub fn set_event(name: &str) -> io::Result<()> {
        // SAFETY: an event handle of ours.
        check(unsafe { SetEvent(event(name)?.as_raw_handle()) })
    }

    pub fn wait_event(name: &str) -> io::Result<()> {
        let e = event(name)?;
        // SAFETY: an event handle of ours.
        unsafe { WaitForSingleObject(e.as_raw_handle(), INFINITE) };
        Ok(())
    }

    /// A top-level window of the X server as Windows shows it.
    #[derive(Debug)]
    pub struct Shown {
        pub title: String,
        pub caption: bool,
        pub topmost: bool,
        pub maximized: bool,
    }

    /// The visible windows of the X server on `desktop` (its name without the window station; it is open in this process).
    pub fn windows(desktop: &Option<String>) -> io::Result<Vec<Shown>> {
        use windows_sys::Win32::Foundation::{HWND, LPARAM};
        use windows_sys::Win32::UI::WindowsAndMessaging::*;
        unsafe extern "system" fn each(h: HWND, to: LPARAM) -> i32 {
            // SAFETY: `to` is the vector of the caller, which waits for the enumeration; sized buffers.
            unsafe {
                let to = &mut *(to as *mut Vec<Shown>);
                let mut class = [0u16; 64];
                let n = GetClassNameW(h, class.as_mut_ptr(), 64) as usize;
                let style = GetWindowLongPtrW(h, GWL_STYLE) as u32;
                // Not IsWindowVisible: nothing on a stand-in desktop is.
                if style & WS_VISIBLE != 0
                    && String::from_utf16_lossy(&class[..n]).starts_with("MyXterm.X11.Window")
                {
                    let mut t = [0u16; 512];
                    let n = GetWindowTextW(h, t.as_mut_ptr(), 512) as usize;
                    to.push(Shown {
                        title: String::from_utf16_lossy(&t[..n]),
                        caption: style & WS_CAPTION == WS_CAPTION,
                        topmost: GetWindowLongPtrW(h, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST != 0,
                        maximized: style & WS_MAXIMIZE != 0,
                    });
                }
            }
            1
        }
        let mut out: Vec<Shown> = Vec::new();
        // SAFETY: the handles are valid or null; `each` gets our vector and no longer than this call.
        unsafe {
            let own = GetProcessWindowStation();
            let mut desk = null_mut();
            let mut station = null_mut();
            if let Some(d) = desktop {
                let (ws, d) = d.split_once('\\').ok_or(io::ErrorKind::InvalidInput)?;
                station = OpenWindowStationW(wide(ws).as_ptr(), 0, 0x37f);
                if station.is_null() {
                    return Err(io::Error::last_os_error());
                }
                SetProcessWindowStation(station);
                desk = OpenDesktopW(wide(d).as_ptr(), 0, 0, 0x1ff);
                let e = io::Error::last_os_error();
                SetProcessWindowStation(own);
                if desk.is_null() {
                    return Err(e);
                }
            }
            EnumDesktopWindows(desk, Some(each), (&raw mut out) as LPARAM);
            if !desk.is_null() {
                CloseDesktop(desk);
                CloseWindowStation(station);
            }
        }
        Ok(out)
    }

    /// Pipes and sockets among this process's own handles. Windows is asked for the list: trying the numbers one by one
    /// ends a program in an app container on Windows Server 2025, with 0xC0000008 at the first one that is no handle.
    pub fn pipes_here() -> u32 {
        // PROCESS_HANDLE_SNAPSHOT_INFORMATION: the count and a reserved word, then five words for each handle: its value,
        // two counts, the access with the kind of object, and the attributes.
        let mut b = vec![0usize; 64 * 1024];
        let mut got = 0;
        // SAFETY: the buffer is as large as said, and nothing is read from it when the call failed.
        let status = unsafe {
            NtQueryInformationProcess(
                GetCurrentProcess(),
                ProcessHandleInformation,
                b.as_mut_ptr().cast(),
                size_of_val(&b[..]) as u32,
                &mut got,
            )
        };
        assert!(status >= 0, "the list of handles: {status:#x}");
        let kind = |h: &[usize; 5]| h[3] >> 32;
        let all: Vec<&[usize; 5]> = b[2..].as_chunks().0.iter().take(b[0]).collect();
        let out = io::stdout().as_raw_handle() as usize;
        let files = all.iter().find(|h| h[0] == out).map(|h| kind(h));
        all.iter()
            .filter(|h| files == Some(kind(h)))
            // SAFETY: a handle of this process, for a file, a pipe or a socket.
            .filter(|h| unsafe { GetFileType(h[0] as HANDLE) == FILE_TYPE_PIPE })
            .count() as u32
    }
}
