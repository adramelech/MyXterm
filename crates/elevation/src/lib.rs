//! Whether a process runs elevated (issue #360, ADR-0015 Amendment 1): the source of the ADMIN class.
//!
//! A local shell MyXterm started is ADMIN when its own process token is elevated. The token is read once per shell
//! process, from the process handle `CreateProcess` returned (never re-opened by process id: an id can be reused),
//! when the shell starts. Nothing else decides it: never a session file, a preset or an import, and it can't be
//! switched off per tab.
//!
//! **Elevated** means `TokenElevation.TokenIsElevated` (an elevated administrator, the built-in Administrator, an
//! administrator with UAC off, SYSTEM) or a mandatory integrity level of High or above (`TokenIntegrityLevel`).
//!
//! **Fail-closed** (review M3): a token that could not be read counts as elevated ([`Token::Unreadable`] is ADMIN).
//! MyXterm owns the handle and the child is the same user, so this should never happen; if it does, the case nobody
//! can explain gets the stricter rules.
//!
//! **What it does not cover** (review M4): ADMIN means the shell was *started* elevated. Elevation later inside the
//! shell (`sudo`, `gsudo`, `runas`, `Start-Process -Verb RunAs`) is not followed: no process-tree watching, no timer.
//! A pane without ADMIN is not a promise that nothing elevated runs in it.
//!
//! macOS and Linux: nothing is read ([`Token::NotRead`], never ADMIN). The class is Windows only (review M8).
//!
//! Step 3 (the separate administrator window, ADR-0015 decision B) adds three modules: [`folder`] (whether a
//! program's folder can be changed by non-administrators), [`shells`] (the fixed shell list and where Windows keeps
//! them), [`launch`] (the consent-prompt launch and the elevated program's first calls) and [`env`] (the clean
//! environment the elevated program builds for its shell). [`running`] tells the update helper whether a program still
//! runs.
//!
//! This crate exists so that the `unsafe` these OS calls need lives in a few small reviewed modules and the rest of
//! the app stays `#![forbid(unsafe_code)]` (the same arrangement as `myxterm-title-bar`).

#![deny(unsafe_code)]

pub mod env;
pub mod folder;
pub mod launch;
pub mod running;
pub mod shells;

use std::sync::OnceLock;

/// The relative id of the High mandatory integrity level (`SECURITY_MANDATORY_HIGH_RID`, winnt.h).
pub const HIGH_INTEGRITY_RID: u32 = 0x3000;

/// What a token read found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Facts {
    /// `TOKEN_ELEVATION.TokenIsElevated`.
    pub token_is_elevated: bool,
    /// The last sub-authority of the token's integrity label SID (`0x2000` medium, `0x3000` high, `0x4000` system).
    pub integrity_rid: u32,
}

impl Facts {
    /// Elevated: the flag, or High integrity and above (review S2: one more call covers a High token without it).
    pub fn elevated(&self) -> bool {
        self.token_is_elevated || self.integrity_rid >= HIGH_INTEGRITY_RID
    }
}

/// One process's elevation, as read when it started.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Token {
    /// Not read: not Windows, or not a process MyXterm started (a serial port, a network stream).
    #[default]
    NotRead,
    Elevated,
    NotElevated,
    /// The read failed: counts as elevated (fail-closed, review M3).
    Unreadable,
}

impl Token {
    /// The class for a read's result: `Ok(true)` elevated, `Ok(false)` not, any error unreadable.
    pub fn from_read<E>(read: &Result<bool, E>) -> Token {
        match read {
            Ok(true) => Token::Elevated,
            Ok(false) => Token::NotElevated,
            Err(_) => Token::Unreadable,
        }
    }

    /// Whether a pane with this token is ADMIN: elevated, or unreadable.
    pub fn is_admin(self) -> bool {
        matches!(self, Token::Elevated | Token::Unreadable)
    }
}

/// Reads whether the process behind `handle` (a Win32 process `HANDLE` with query rights, such as the one
/// `CreateProcess` returned) is elevated. The token handle opened for it is closed before this returns.
/// Off Windows: an `Unsupported` error (callers there don't ask; see [`of_process`]).
pub fn process_elevated(handle: isize) -> std::io::Result<bool> {
    imp::read(handle).map(|f| f.elevated())
}

/// The token class of a process MyXterm just started (`handle` from `CreateProcess`), with the reason when the read
/// failed (for the log). Windows reads it; elsewhere [`Token::NotRead`].
pub fn of_process(handle: isize) -> (Token, Option<String>) {
    if !cfg!(windows) {
        return (Token::NotRead, None);
    }
    let read = process_elevated(handle);
    (Token::from_read(&read), read.err().map(|e| e.to_string()))
}

/// MyXterm's own process: read once, fixed for the life of the process ([`Token::NotRead`] off Windows).
pub fn this_process() -> Token {
    static THIS: OnceLock<Token> = OnceLock::new();
    *THIS.get_or_init(|| {
        if cfg!(windows) {
            Token::from_read(&imp::current().map(|f| f.elevated()))
        } else {
            Token::NotRead
        }
    })
}

/// Whether MyXterm itself runs elevated (fail-closed like a pane): "Administrator:" in the title, the status-bar
/// mark and the one-time note (review M6).
pub fn app_elevated() -> bool {
    this_process().is_admin()
}

/// The account the process behind `handle` runs as, from its own token (`TokenUser`, then `LookupAccountSidW`):
/// `DOMAIN\name`. Never from the environment: under over-the-shoulder elevation the shell's account is not the
/// desktop user's, and `USERNAME` can say anything (issue #360 review M2). Off Windows: an `Unsupported` error.
pub fn process_account(handle: isize) -> std::io::Result<String> {
    imp::account(handle)
}

/// The account MyXterm's own process runs as (the administrator window shows it: under over-the-shoulder
/// elevation it is not the desktop user). Off Windows: an `Unsupported` error.
pub fn this_account() -> std::io::Result<String> {
    imp::this_account()
}

/// The user MyXterm's own process runs as, as a string SID (`S-1-5-21-…`), to compare with [`folder::Security::owner`]. Off Windows:
/// an `Unsupported` error.
pub fn this_user_sid() -> std::io::Result<String> {
    imp::this_user_sid()
}

/// Whether the user is an administrator, also while this process runs without those rights (UAC). `false` when that can't
/// be read, and off Windows.
pub fn this_user_is_administrator() -> bool {
    imp::administrator().unwrap_or(false)
}

/// `DOMAIN\\name`, or the name alone when there is no domain; control characters are dropped (the text is shown in
/// the identity strip).
#[cfg_attr(not(windows), allow(dead_code))]
fn account_text(domain: &str, name: &str) -> String {
    let clean = |s: &str| s.chars().filter(|c| !c.is_control()).collect::<String>();
    let (domain, name) = (clean(domain), clean(name));
    if domain.is_empty() {
        name
    } else {
        format!("{domain}\\{name}")
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
mod imp {
    use super::Facts;
    use std::ffi::c_void;
    use std::io::{Error, ErrorKind};

    /// A Win32 `HANDLE`, pointer-sized.
    type Handle = isize;

    /// `TOKEN_QUERY` (winnt.h).
    const TOKEN_QUERY: u32 = 0x0008;
    /// `TOKEN_INFORMATION_CLASS` values (winnt.h).
    const TOKEN_USER: i32 = 1;
    const TOKEN_ELEVATION_TYPE: i32 = 18;
    const TOKEN_ELEVATION: i32 = 20;
    const TOKEN_INTEGRITY_LEVEL: i32 = 25;
    /// A `TOKEN_MANDATORY_LABEL` with its SID is far below this; anything bigger is refused, never allocated.
    const MAX_LABEL: u32 = 256;
    /// A `TOKEN_USER` with its SID (at most 68 bytes) is far below this; anything bigger is refused.
    const MAX_USER: u32 = 256;
    /// Account and domain names are at most 256 UTF-16 units each (UNLEN / DNLEN are smaller).
    const MAX_NAME: u32 = 256;
    /// `ERROR_INSUFFICIENT_BUFFER` (winerror.h).
    const ERROR_INSUFFICIENT_BUFFER: i32 = 122;

    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn OpenProcessToken(process: Handle, access: u32, token: *mut Handle) -> i32;
        fn GetTokenInformation(
            token: Handle,
            class: i32,
            info: *mut c_void,
            len: u32,
            returned: *mut u32,
        ) -> i32;
        fn IsValidSid(sid: *mut c_void) -> i32;
        fn GetSidSubAuthorityCount(sid: *mut c_void) -> *mut u8;
        fn GetSidSubAuthority(sid: *mut c_void, index: u32) -> *mut u32;
        fn LookupAccountSidW(
            system: *const u16,
            sid: *mut c_void,
            name: *mut u16,
            name_len: *mut u32,
            domain: *mut u16,
            domain_len: *mut u32,
            usage: *mut i32,
        ) -> i32;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CloseHandle(handle: Handle) -> i32;
        fn GetCurrentProcess() -> Handle;
    }

    /// An open token handle, closed on every path out.
    struct TokenHandle(Handle);

    impl Drop for TokenHandle {
        fn drop(&mut self) {
            // SAFETY: `self.0` is a handle OpenProcessToken returned and nothing else closes it.
            let _ = unsafe { CloseHandle(self.0) };
        }
    }

    pub fn read(process: isize) -> std::io::Result<Facts> {
        if process == 0 {
            return Err(Error::new(ErrorKind::InvalidInput, "no process handle"));
        }
        let mut raw: Handle = 0;
        // SAFETY: `raw` is a live, writable handle slot for the call. An invalid process handle makes the call fail;
        // it is not dereferenced by us.
        if unsafe { OpenProcessToken(process, TOKEN_QUERY, &raw mut raw) } == 0 {
            return Err(Error::last_os_error());
        }
        let token = TokenHandle(raw);

        let mut elevated: u32 = 0;
        let mut returned: u32 = 0;
        // SAFETY: TOKEN_ELEVATION is one DWORD; `elevated` is a live, aligned u32 and the length says exactly that.
        let ok = unsafe {
            GetTokenInformation(
                token.0,
                TOKEN_ELEVATION,
                (&raw mut elevated).cast::<c_void>(),
                std::mem::size_of::<u32>() as u32,
                &raw mut returned,
            )
        };
        if ok == 0 {
            return Err(Error::last_os_error());
        }

        // The integrity label: ask its size, then read it into an 8-byte-aligned buffer (the SID it points to lives
        // in the same buffer, after the structure).
        let mut need: u32 = 0;
        // SAFETY: a null buffer with length 0 only asks for the size; Windows writes `need` and fails as expected.
        let _ = unsafe {
            GetTokenInformation(
                token.0,
                TOKEN_INTEGRITY_LEVEL,
                std::ptr::null_mut(),
                0,
                &raw mut need,
            )
        };
        if need == 0 || need > MAX_LABEL {
            return Err(Error::new(
                ErrorKind::InvalidData,
                format!("integrity label of {need} bytes"),
            ));
        }
        let mut buf = vec![0u64; (need as usize).div_ceil(8)];
        // SAFETY: `buf` holds at least `need` writable bytes, 8-byte aligned, for the call.
        let ok = unsafe {
            GetTokenInformation(
                token.0,
                TOKEN_INTEGRITY_LEVEL,
                buf.as_mut_ptr().cast::<c_void>(),
                need,
                &raw mut need,
            )
        };
        if ok == 0 {
            return Err(Error::last_os_error());
        }
        // TOKEN_MANDATORY_LABEL { Label: SID_AND_ATTRIBUTES { Sid: PSID, Attributes: DWORD } }: the SID pointer is
        // the first field.
        // SAFETY: the buffer is aligned for a pointer and Windows filled at least the structure (the call succeeded).
        let sid = unsafe { buf.as_ptr().cast::<*mut c_void>().read() };
        // SAFETY: IsValidSid only reads the SID, which lies inside `buf` (alive until the end of this function).
        if sid.is_null() || unsafe { IsValidSid(sid) } == 0 {
            return Err(Error::new(ErrorKind::InvalidData, "invalid integrity SID"));
        }
        // SAFETY: `sid` is a valid SID (checked above); both functions return pointers into it.
        let count = unsafe { *GetSidSubAuthorityCount(sid) };
        if count == 0 {
            return Err(Error::new(
                ErrorKind::InvalidData,
                "integrity SID without sub-authorities",
            ));
        }
        // SAFETY: as above; `count - 1` is the last existing sub-authority.
        let rid = unsafe { *GetSidSubAuthority(sid, u32::from(count) - 1) };
        Ok(Facts {
            token_is_elevated: elevated != 0,
            integrity_rid: rid,
        })
    }

    pub fn current() -> std::io::Result<Facts> {
        // SAFETY: GetCurrentProcess takes nothing and returns a pseudo-handle that needs no closing.
        read(unsafe { GetCurrentProcess() })
    }

    /// The `TOKEN_USER` of a process's token, in a buffer that also holds the SID it points to, which is valid.
    fn token_user(process: isize) -> std::io::Result<Vec<u64>> {
        if process == 0 {
            return Err(Error::new(ErrorKind::InvalidInput, "no process handle"));
        }
        let mut raw: Handle = 0;
        // SAFETY: as in `read`.
        if unsafe { OpenProcessToken(process, TOKEN_QUERY, &raw mut raw) } == 0 {
            return Err(Error::last_os_error());
        }
        let token = TokenHandle(raw);
        let mut need: u32 = 0;
        // SAFETY: a null buffer with length 0 only asks for the size.
        let _ = unsafe {
            GetTokenInformation(token.0, TOKEN_USER, std::ptr::null_mut(), 0, &raw mut need)
        };
        if need == 0 || need > MAX_USER {
            return Err(Error::new(
                ErrorKind::InvalidData,
                format!("token user of {need} bytes"),
            ));
        }
        let mut buf = vec![0u64; (need as usize).div_ceil(8)];
        // SAFETY: `buf` holds at least `need` writable bytes, 8-byte aligned, for the call.
        let ok = unsafe {
            GetTokenInformation(
                token.0,
                TOKEN_USER,
                buf.as_mut_ptr().cast::<c_void>(),
                need,
                &raw mut need,
            )
        };
        if ok == 0 {
            return Err(Error::last_os_error());
        }
        // TOKEN_USER { User: SID_AND_ATTRIBUTES { Sid: PSID, .. } }: the SID pointer is the first field.
        // SAFETY: the buffer is aligned for a pointer and Windows filled at least the structure.
        let sid = unsafe { buf.as_ptr().cast::<*mut c_void>().read() };
        // SAFETY: IsValidSid only reads the SID, which lies inside `buf`.
        if sid.is_null() || unsafe { IsValidSid(sid) } == 0 {
            return Err(Error::new(ErrorKind::InvalidData, "invalid user SID"));
        }
        Ok(buf)
    }

    /// With UAC an administrator has two tokens, a full one and a limited one (`TokenElevationTypeFull` = 2, `…Limited` = 3).
    /// So has a member of a few other groups with special rights, such as Backup Operators: they can make any folder
    /// theirs anyway. One token (`…Default` = 1) is a standard user's, or an administrator's without UAC: that one is
    /// elevated.
    pub fn administrator() -> std::io::Result<bool> {
        let mut raw: Handle = 0;
        // SAFETY: as in `read`; the pseudo-handle of this process needs no closing.
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &raw mut raw) } == 0 {
            return Err(Error::last_os_error());
        }
        let token = TokenHandle(raw);
        let (mut kind, mut returned) = (0u32, 0u32);
        // SAFETY: TOKEN_ELEVATION_TYPE is one DWORD; `kind` is a live, aligned u32 and the length says exactly that.
        let ok = unsafe {
            GetTokenInformation(
                token.0,
                TOKEN_ELEVATION_TYPE,
                (&raw mut kind).cast::<c_void>(),
                std::mem::size_of::<u32>() as u32,
                &raw mut returned,
            )
        };
        if ok == 0 {
            return Err(Error::last_os_error());
        }
        Ok(matches!(kind, 2 | 3) || current()?.elevated())
    }

    /// The SID pointer in what [`token_user`] returned; it is good as long as that buffer is.
    fn user_sid(token_user: &[u64]) -> *mut c_void {
        // SAFETY: the buffer is aligned for a pointer and holds a whole TOKEN_USER, whose first field is this one.
        unsafe { token_user.as_ptr().cast::<*mut c_void>().read() }
    }

    pub fn this_user_sid() -> std::io::Result<String> {
        // SAFETY: GetCurrentProcess takes nothing and returns a pseudo-handle that needs no closing.
        let user = token_user(unsafe { GetCurrentProcess() })?;
        super::folder::imp::sid_text(user_sid(&user))
    }

    pub fn account(process: isize) -> std::io::Result<String> {
        let user = token_user(process)?;
        let sid = user_sid(&user);
        let mut name = [0u16; MAX_NAME as usize];
        let mut domain = [0u16; MAX_NAME as usize];
        let (mut name_len, mut domain_len, mut usage) = (MAX_NAME, MAX_NAME, 0i32);
        // SAFETY: both buffers are live and writable for the lengths passed; `sid` is valid (checked above).
        let ok = unsafe {
            LookupAccountSidW(
                std::ptr::null(),
                sid,
                name.as_mut_ptr(),
                &raw mut name_len,
                domain.as_mut_ptr(),
                &raw mut domain_len,
                &raw mut usage,
            )
        };
        if ok == 0 {
            let e = Error::last_os_error();
            if e.raw_os_error() == Some(ERROR_INSUFFICIENT_BUFFER) {
                return Err(Error::new(ErrorKind::InvalidData, "account name too long"));
            }
            return Err(e);
        }
        // On success the lengths are the characters written, without the terminating NUL.
        let name = String::from_utf16_lossy(&name[..(name_len.min(MAX_NAME)) as usize]);
        let domain = String::from_utf16_lossy(&domain[..(domain_len.min(MAX_NAME)) as usize]);
        Ok(super::account_text(&domain, &name))
    }

    pub fn this_account() -> std::io::Result<String> {
        // SAFETY: GetCurrentProcess takes nothing and returns a pseudo-handle that needs no closing.
        account(unsafe { GetCurrentProcess() })
    }

    #[cfg(test)]
    pub fn handle_count() -> u32 {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetProcessHandleCount(process: Handle, count: *mut u32) -> i32;
        }
        let mut n = 0u32;
        // SAFETY: `n` is a live, writable u32; the pseudo-handle is always valid.
        let _ = unsafe { GetProcessHandleCount(GetCurrentProcess(), &raw mut n) };
        n
    }
}

#[cfg(not(windows))]
mod imp {
    use super::Facts;

    pub fn read(_process: isize) -> std::io::Result<Facts> {
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "elevation is read on Windows only",
        ))
    }

    #[allow(dead_code)]
    pub fn current() -> std::io::Result<Facts> {
        read(0)
    }

    pub fn account(_process: isize) -> std::io::Result<String> {
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "the account is read on Windows only",
        ))
    }

    pub fn this_account() -> std::io::Result<String> {
        account(0)
    }

    pub fn this_user_sid() -> std::io::Result<String> {
        account(0)
    }

    pub fn administrator() -> std::io::Result<bool> {
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_account_reads_domain_backslash_name_without_control_characters() {
        assert_eq!(account_text("LAB", "admin"), "LAB\\admin");
        assert_eq!(account_text("", "admin"), "admin");
        assert_eq!(account_text("LA\u{1b}B", "ad\nmin"), "LAB\\admin");
    }

    #[cfg(not(windows))]
    #[test]
    fn no_account_is_read_off_windows() {
        assert!(process_account(1234).is_err());
        assert!(this_user_sid().is_err() && folder::security("/".as_ref()).is_err());
    }

    /// Windows CI: a file of this process belongs to its user, or to the administrators when it runs elevated; Windows'
    /// own folder doesn't belong to the user.
    #[cfg(windows)]
    #[test]
    fn the_owner_of_an_own_file_is_the_user() {
        let me = this_user_sid().expect("the token user");
        assert!(me.starts_with("S-1-5-"), "{me}");
        let file = std::env::temp_dir().join(format!("myxterm-owner-{}", std::process::id()));
        std::fs::write(&file, "x").expect("a file");
        let owner = folder::security(&file).map(|s| s.owner);
        let _ = std::fs::remove_file(&file);
        let owner = owner.expect("its owner");
        let admin = this_user_is_administrator();
        assert!(
            admin || !app_elevated(),
            "an elevated user is an administrator"
        );
        assert_eq!(
            folder::whose(&owner, &me, admin),
            folder::Whose::Own,
            "{owner}, not {me}"
        );
        let system = shells::system_dir().expect("System32");
        assert_ne!(folder::security(&system).expect("the owner").owner, me);
    }

    /// Windows CI: a spawned child's account is read from its own handle, names a user, and the token handle is
    /// closed every time.
    #[cfg(windows)]
    #[test]
    fn a_child_has_an_account_and_leaks_no_handle() {
        use std::os::windows::io::AsRawHandle;
        let mut child = std::process::Command::new("cmd.exe")
            .args(["/d", "/c", "exit"])
            .spawn()
            .expect("cmd");
        let handle = child.as_raw_handle() as isize;
        let account = process_account(handle).expect("the token user");
        assert!(!account.is_empty());
        assert!(!account.chars().any(char::is_control));
        let before = imp::handle_count();
        for _ in 0..200 {
            assert_eq!(process_account(handle).expect("again"), account);
        }
        assert!(imp::handle_count() <= before + 2, "token handles leak");
        let _ = child.wait();
    }

    /// T1: `Ok(true)` is ADMIN, `Ok(false)` is not, an error is ADMIN (fail-closed); nothing read is never ADMIN.
    #[test]
    fn the_class_follows_the_read_and_fails_closed() {
        assert_eq!(Token::from_read::<()>(&Ok(true)), Token::Elevated);
        assert_eq!(Token::from_read::<()>(&Ok(false)), Token::NotElevated);
        assert_eq!(Token::from_read(&Err("denied")), Token::Unreadable);
        assert!(Token::Elevated.is_admin());
        assert!(Token::Unreadable.is_admin());
        assert!(!Token::NotElevated.is_admin());
        assert!(!Token::NotRead.is_admin());
        assert_eq!(Token::default(), Token::NotRead);
    }

    /// S2: the flag, or High integrity and above.
    #[test]
    fn high_integrity_counts_as_elevated() {
        let f = |token_is_elevated, integrity_rid| Facts {
            token_is_elevated,
            integrity_rid,
        };
        assert!(!f(false, 0x2000).elevated(), "medium");
        assert!(!f(false, 0x2100).elevated(), "medium plus");
        assert!(f(false, 0x3000).elevated(), "high");
        assert!(f(false, 0x4000).elevated(), "system");
        assert!(f(true, 0x2000).elevated(), "the flag alone");
    }

    #[cfg(not(windows))]
    #[test]
    fn nothing_is_read_off_windows() {
        assert_eq!(of_process(1234), (Token::NotRead, None));
        assert_eq!(this_process(), Token::NotRead);
        assert!(!app_elevated());
        assert!(process_elevated(1234).is_err());
    }

    /// T12: the token module reads once and watches nothing: no timer, no thread, no process-tree walk.
    #[test]
    fn the_token_read_never_polls() {
        let src = include_str!("lib.rs");
        let code = src.split("#[cfg(test)]\nmod tests").next().expect("code");
        for banned in [
            "CreateToolhelp32Snapshot",
            "Process32",
            "thread::spawn",
            "sleep(",
            "Timer",
            "NtQueryInformationProcess",
        ] {
            assert!(!code.contains(banned), "{banned}");
        }
    }

    /// T13 (Windows CI): a real read on a spawned child's own handle agrees with this process, and the token handle
    /// is closed every time (no handle growth over 1 000 reads).
    #[cfg(windows)]
    #[test]
    fn a_child_reads_like_its_parent_and_leaks_no_handle() {
        use std::os::windows::io::AsRawHandle;
        let me = imp::current().expect("own token").elevated();
        let mut child = std::process::Command::new("cmd.exe")
            .args(["/d", "/c", "exit"])
            .spawn()
            .expect("cmd");
        let read = process_elevated(child.as_raw_handle() as isize);
        let _ = child.wait();
        assert_eq!(read.expect("child token"), me);
        assert_eq!(app_elevated(), me);
        let before = imp::handle_count();
        for _ in 0..1000 {
            let _ = imp::current().expect("read");
        }
        assert!(imp::handle_count() <= before + 2, "token handles leak");
        assert!(process_elevated(0).is_err(), "no handle, no answer");
    }
}
