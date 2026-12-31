//! Whether a program's folder can be changed by someone who is not an administrator (issue #360, ADR-0015 step 3,
//! review M3). An elevated program loads DLLs from its own folder before System32, so a file planted beside it by any
//! process of the user would run as administrator. "Open as administrator" is offered only when this check passes, and
//! the elevated program runs it again on itself before it starts a shell.
//!
//! The rule is read from the Windows security descriptors, never from a write attempt (an elevated process can write
//! everywhere, and a medium one can't tell "denied to me" from "denied to everyone who isn't an administrator"):
//!
//! - **Trusted** principals: `SYSTEM`, `BUILTIN\Administrators`, `NT SERVICE\TrustedInstaller`. The placeholders
//!   `CREATOR OWNER`, `CREATOR GROUP` and `OWNER RIGHTS` grant nothing to anyone else (the owner must be trusted too).
//! - **The program file**: nobody else may write, append, change attributes, delete, change permissions or take
//!   ownership.
//! - **Its folder**: the same, plus no adding files or folders and no deleting children (a planted DLL, a
//!   `.local` redirection folder, a swapped executable).
//! - **Every folder above it, to the drive root**: nobody else may delete or rename it, delete its children,
//!   change its permissions or take it over (that would let the whole chain be swapped). Creating a new folder
//!   beside it is allowed (`C:\` lets every user do that).
//! - **Owners** along the whole chain are trusted (an owner can always rewrite the permissions).
//! - An access-allowed entry that can't be read (object or unknown types) counts as a grant to an untrusted
//!   principal; a missing (NULL) DACL means everyone has full access. Deny entries are ignored, which can only make
//!   the answer stricter. Entries that only pass to children (`INHERIT_ONLY_ACE`) don't apply to the object itself.
//! - Network paths (`\\server\share`) are refused: their permissions name another machine's principals.
//!
//! The judgement ([`judge`]) is a pure function of the descriptors, so it is tested on every OS; only reading them is
//! Windows code ([`check_program`]).

use std::fmt;
use std::path::{Path, PathBuf};

/// `NT AUTHORITY\SYSTEM`.
pub const SYSTEM: &str = "S-1-5-18";
/// `BUILTIN\Administrators`.
pub const ADMINISTRATORS: &str = "S-1-5-32-544";
/// `NT SERVICE\TrustedInstaller`.
pub const TRUSTED_INSTALLER: &str =
    "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464";
/// `CREATOR OWNER`, `CREATOR GROUP`, `OWNER RIGHTS`: placeholders, not principals that can log on.
const PLACEHOLDERS: [&str; 3] = ["S-1-3-0", "S-1-3-1", "S-1-3-4"];

/// Access mask bits (winnt.h). File and folder rights share values: `FILE_WRITE_DATA` is `FILE_ADD_FILE`,
/// `FILE_APPEND_DATA` is `FILE_ADD_SUBDIRECTORY`.
pub mod rights {
    pub const WRITE_DATA_OR_ADD_FILE: u32 = 0x0002;
    pub const APPEND_DATA_OR_ADD_SUBDIRECTORY: u32 = 0x0004;
    pub const WRITE_EA: u32 = 0x0010;
    pub const DELETE_CHILD: u32 = 0x0040;
    pub const WRITE_ATTRIBUTES: u32 = 0x0100;
    pub const DELETE: u32 = 0x0001_0000;
    pub const WRITE_DAC: u32 = 0x0004_0000;
    pub const WRITE_OWNER: u32 = 0x0008_0000;
    pub const GENERIC_ALL: u32 = 0x1000_0000;
    pub const GENERIC_WRITE: u32 = 0x4000_0000;
}

/// What an untrusted principal must not hold on the program file.
pub const PROGRAM_FORBIDDEN: u32 = rights::WRITE_DATA_OR_ADD_FILE
    | rights::APPEND_DATA_OR_ADD_SUBDIRECTORY
    | rights::WRITE_EA
    | rights::WRITE_ATTRIBUTES
    | rights::DELETE
    | rights::WRITE_DAC
    | rights::WRITE_OWNER
    | rights::GENERIC_ALL
    | rights::GENERIC_WRITE;
/// What an untrusted principal must not hold on the program's own folder.
pub const FOLDER_FORBIDDEN: u32 = PROGRAM_FORBIDDEN | rights::DELETE_CHILD;
/// What an untrusted principal must not hold on a folder above the program's folder. Adding a folder is allowed (a
/// default `C:\` grants that); adding a file is not, so no `C:\Program.exe` can appear beside the chain (review S3).
pub const ABOVE_FORBIDDEN: u32 = rights::WRITE_DATA_OR_ADD_FILE
    | rights::DELETE
    | rights::DELETE_CHILD
    | rights::WRITE_DAC
    | rights::WRITE_OWNER
    | rights::GENERIC_ALL;

/// `INHERIT_ONLY_ACE` (winnt.h): the entry is only passed on to children.
pub const INHERIT_ONLY: u8 = 0x08;

/// One entry of a DACL, as far as this check needs it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ace {
    pub kind: AceKind,
    /// The `AceFlags` byte.
    pub flags: u8,
    pub mask: u32,
    /// The principal as a string SID (`S-1-5-32-545`); empty when [`AceKind::Unreadable`].
    pub sid: String,
}

/// How an entry counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AceKind {
    /// `ACCESS_ALLOWED_ACE` (or its callback form): the SID was read.
    Allow,
    /// Deny, audit or alarm entries: they never widen access.
    Ignored,
    /// An access-allowed entry this check can't read (object types, unknown types): counts as a grant of everything
    /// to an untrusted principal.
    Unreadable,
}

/// The owner and DACL of one file or folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Security {
    /// The owner as a string SID.
    pub owner: String,
    /// `None`: a NULL DACL (everyone has full access).
    pub dacl: Option<Vec<Ace>>,
}

/// Where an object sits in the chain.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    /// The executable itself.
    Program,
    /// The folder it is in.
    Folder,
    /// A folder above that one, up to the drive root.
    Above,
}

impl Part {
    /// The rights no untrusted principal may hold here.
    pub fn forbidden(self) -> u32 {
        match self {
            Part::Program => PROGRAM_FORBIDDEN,
            Part::Folder => FOLDER_FORBIDDEN,
            Part::Above => ABOVE_FORBIDDEN,
        }
    }
}

/// Why the check refused. `Display` is English for the log; the app shows its own translated text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// Not Windows: there is nothing to elevate.
    NotWindows,
    /// Not an absolute local path (relative, or a network share).
    NotLocal(PathBuf),
    /// The permissions could not be read.
    Unreadable { path: PathBuf, error: String },
    /// No DACL: everyone has full access.
    NoDacl(PathBuf),
    /// The owner is not a trusted principal.
    Owner { path: PathBuf, sid: String },
    /// An untrusted principal holds forbidden rights.
    Writable {
        path: PathBuf,
        sid: String,
        mask: u32,
    },
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Refusal::NotWindows => write!(f, "not Windows"),
            Refusal::NotLocal(p) => write!(f, "{} is not a local absolute path", p.display()),
            Refusal::Unreadable { path, error } => {
                write!(
                    f,
                    "can't read the permissions of {}: {error}",
                    path.display()
                )
            }
            Refusal::NoDacl(p) => write!(
                f,
                "{} has no access list (everyone may change it)",
                p.display()
            ),
            Refusal::Owner { path, sid } => write!(f, "{} is owned by {sid}", path.display()),
            Refusal::Writable { path, sid, mask } => {
                write!(f, "{sid} may change {} (rights {mask:#x})", path.display())
            }
        }
    }
}

/// Whether `sid` is a principal this check trusts.
pub fn trusted(sid: &str) -> bool {
    [SYSTEM, ADMINISTRATORS, TRUSTED_INSTALLER].contains(&sid)
}

/// The judgement on one object.
pub fn judge_one(path: &Path, part: Part, sec: &Security) -> Result<(), Refusal> {
    judge_one_for(path, part, sec, None)
}

/// [`judge_one`] for a program that runs with the rights of the person who uses MyXterm, not as administrator: that
/// person (`me`, a string SID) may change it, nobody else but the system.
pub fn judge_one_for(
    path: &Path,
    part: Part,
    sec: &Security,
    me: Option<&str>,
) -> Result<(), Refusal> {
    let trusted = |sid: &str| trusted(sid) || (!sid.is_empty() && me == Some(sid));
    if !trusted(&sec.owner) {
        return Err(Refusal::Owner {
            path: path.to_path_buf(),
            sid: sec.owner.clone(),
        });
    }
    let Some(dacl) = &sec.dacl else {
        return Err(Refusal::NoDacl(path.to_path_buf()));
    };
    let forbidden = part.forbidden();
    for ace in dacl {
        if ace.flags & INHERIT_ONLY != 0 {
            continue;
        }
        match ace.kind {
            AceKind::Ignored => {}
            AceKind::Unreadable => {
                return Err(Refusal::Writable {
                    path: path.to_path_buf(),
                    sid: "(unreadable entry)".into(),
                    mask: u32::MAX,
                });
            }
            AceKind::Allow => {
                if trusted(&ace.sid) || PLACEHOLDERS.contains(&ace.sid.as_str()) {
                    continue;
                }
                if ace.mask & forbidden != 0 {
                    return Err(Refusal::Writable {
                        path: path.to_path_buf(),
                        sid: ace.sid.clone(),
                        mask: ace.mask & forbidden,
                    });
                }
            }
        }
    }
    Ok(())
}

/// The judgement on a whole chain: every object must pass.
pub fn judge(chain: &[(PathBuf, Part, Security)]) -> Result<(), Refusal> {
    chain
        .iter()
        .try_for_each(|(path, part, sec)| judge_one(path, *part, sec))
}

/// The objects to check for `program`: the file, its folder, and every folder above it to the root. Refuses relative
/// paths and network shares. Windows path rules (`\\?\` prefixes are accepted for drive paths) on every OS, so it is
/// tested everywhere.
pub fn chain(program: &Path) -> Result<Vec<(PathBuf, Part)>, Refusal> {
    let text = program.to_string_lossy();
    let plain = strip_verbatim(&text);
    if !is_drive_absolute(plain) {
        return Err(Refusal::NotLocal(program.to_path_buf()));
    }
    // Split on both separators: Windows accepts either, and tests on other OSes build Windows paths.
    let parts: Vec<&str> = plain[3..]
        .split(['\\', '/'])
        .filter(|s| !s.is_empty())
        .collect();
    if parts.is_empty() || parts.iter().any(|p| *p == "." || *p == "..") {
        return Err(Refusal::NotLocal(program.to_path_buf()));
    }
    let root = format!("{}\\", &plain[..2]);
    let mut out = Vec::with_capacity(parts.len() + 1);
    for depth in (0..=parts.len()).rev() {
        let path = if depth == 0 {
            root.clone()
        } else {
            format!("{root}{}", parts[..depth].join("\\"))
        };
        let part = if depth == parts.len() {
            Part::Program
        } else if depth + 1 == parts.len() {
            Part::Folder
        } else {
            Part::Above
        };
        out.push((PathBuf::from(path), part));
    }
    Ok(out)
}

/// `\\?\C:\x` → `C:\x`; anything else unchanged (a `\\?\UNC\…` path stays a network path).
fn strip_verbatim(s: &str) -> &str {
    match s.strip_prefix(r"\\?\") {
        Some(rest) if is_drive_absolute(rest) => rest,
        _ => s,
    }
}

/// `C:\…` or `C:/…`.
fn is_drive_absolute(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/')
}

/// The path to start once `program` passed: the canonical path (every junction, link and `subst` drive resolved), as
/// a plain drive path. A canonical path that is not on a local drive (`\\?\UNC\…`) is refused. Pure.
///
/// Review M1: the path that was checked is the path that is started. A junction the user owns can be pointed
/// elsewhere after the check; the resolved path can't, since every folder on it passed the check.
pub fn start_path(program: &Path, canonical: &Path) -> Result<PathBuf, Refusal> {
    let Some(text) = canonical.to_str() else {
        return Err(Refusal::NotLocal(program.to_path_buf()));
    };
    let plain = strip_verbatim(text);
    if !is_drive_absolute(plain) {
        return Err(Refusal::NotLocal(program.to_path_buf()));
    }
    Ok(PathBuf::from(plain))
}

/// Checks `program` (an absolute path to an executable): its own path and the path with every junction and link
/// resolved. Returns the resolved path, the one to start ([`start_path`]). Windows reads the descriptors; elsewhere
/// [`Refusal::NotWindows`].
pub fn check_program(program: &Path) -> Result<PathBuf, Refusal> {
    check_for(program, None)
}

/// [`check_program`] with the rule of [`judge_one_for`] for the person `me`.
pub fn check_program_for(program: &Path, me: &str) -> Result<PathBuf, Refusal> {
    check_for(program, Some(me))
}

/// The owner and access list of one file or folder. `Unsupported` off Windows.
pub fn security_of(path: &Path) -> std::io::Result<Security> {
    imp::security(path)
}

fn check_for(program: &Path, me: Option<&str>) -> Result<PathBuf, Refusal> {
    if !cfg!(windows) {
        return Err(Refusal::NotWindows);
    }
    let canonical = std::fs::canonicalize(program).map_err(|e| Refusal::Unreadable {
        path: program.to_path_buf(),
        error: e.to_string(),
    })?;
    let real = start_path(program, &canonical)?;
    check_chain(program, me)?;
    if real != program {
        check_chain(&real, me)?;
    }
    Ok(real)
}

fn check_chain(program: &Path, me: Option<&str>) -> Result<(), Refusal> {
    for (path, part) in chain(program)? {
        let sec = imp::security(&path).map_err(|e| Refusal::Unreadable {
            path: path.clone(),
            error: e.to_string(),
        })?;
        judge_one_for(&path, part, &sec, me)?;
    }
    Ok(())
}

/// `Everyone`: what Windows names as the owner on a drive that keeps none (FAT, exFAT).
pub const EVERYONE: &str = "S-1-1-0";

/// Whose a file or folder is, for a program that runs as the user `me`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Whose {
    /// The user's. Also the administrators' if the user is one: what their elevated programs make belongs to that group.
    Own,
    SomebodyElses,
    /// The drive keeps no owners.
    Nobodys,
}

/// Judges the `owner` of a file or folder for the user `me`, who is an `administrator` or not. Pure.
pub fn whose(owner: &str, me: &str, administrator: bool) -> Whose {
    match owner {
        EVERYONE => Whose::Nobodys,
        ADMINISTRATORS if administrator => Whose::Own,
        _ if owner == me => Whose::Own,
        _ => Whose::SomebodyElses,
    }
}

/// `OBJECT_INHERIT_ACE` (winnt.h): the entry is passed on to files.
const TO_FILES: u8 = 0x01;

/// Whether somebody else than the user `me` and the administrators may change a folder, or a file that is made or already
/// lies in it: a file has the entries that its folder passes on. Pure.
pub fn others_may_change(sec: &Security, me: &str) -> bool {
    let Some(dacl) = &sec.dacl else {
        return true;
    };
    dacl.iter().any(|ace| {
        let applies = ace.flags & INHERIT_ONLY == 0 || ace.flags & TO_FILES != 0;
        let mine = ace.sid == me || trusted(&ace.sid) || PLACEHOLDERS.contains(&ace.sid.as_str());
        applies
            && match ace.kind {
                AceKind::Ignored => false,
                AceKind::Unreadable => true,
                AceKind::Allow => !mine && ace.mask & FOLDER_FORBIDDEN != 0,
            }
    })
}

/// The owner and the access list of a file or folder. Off Windows: an `Unsupported` error.
pub fn security(path: &Path) -> std::io::Result<Security> {
    imp::security(path)
}

#[cfg(windows)]
#[allow(unsafe_code)]
pub(crate) mod imp {
    use super::{Ace, AceKind, Security};
    use std::ffi::c_void;
    use std::io::{Error, ErrorKind};
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;

    /// `SE_FILE_OBJECT` (accctrl.h).
    const SE_FILE_OBJECT: i32 = 1;
    /// `OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION` (winnt.h).
    const OWNER_AND_DACL: u32 = 0x1 | 0x4;
    /// ACE types (winnt.h).
    const ACCESS_ALLOWED: u8 = 0x0;
    const ACCESS_DENIED: u8 = 0x1;
    const SYSTEM_AUDIT: u8 = 0x2;
    const SYSTEM_ALARM: u8 = 0x3;
    const ACCESS_DENIED_OBJECT: u8 = 0x6;
    const SYSTEM_AUDIT_OBJECT: u8 = 0x7;
    const SYSTEM_ALARM_OBJECT: u8 = 0x8;
    const ACCESS_ALLOWED_CALLBACK: u8 = 0x9;
    const ACCESS_DENIED_CALLBACK: u8 = 0xA;
    const ACCESS_DENIED_CALLBACK_OBJECT: u8 = 0xC;
    const SYSTEM_AUDIT_CALLBACK: u8 = 0xD;
    const SYSTEM_ALARM_CALLBACK: u8 = 0xE;
    const SYSTEM_AUDIT_CALLBACK_OBJECT: u8 = 0xF;
    const SYSTEM_ALARM_CALLBACK_OBJECT: u8 = 0x10;
    const SYSTEM_MANDATORY_LABEL: u8 = 0x11;
    /// A string SID is far below this many UTF-16 units; a longer one is refused, never read on.
    const MAX_SID_TEXT: usize = 256;

    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn GetNamedSecurityInfoW(
            name: *const u16,
            object_type: i32,
            info: u32,
            owner: *mut *mut c_void,
            group: *mut *mut c_void,
            dacl: *mut *mut c_void,
            sacl: *mut *mut c_void,
            descriptor: *mut *mut c_void,
        ) -> u32;
        fn GetAce(acl: *mut c_void, index: u32, ace: *mut *mut c_void) -> i32;
        fn IsValidSid(sid: *mut c_void) -> i32;
        fn ConvertSidToStringSidW(sid: *mut c_void, text: *mut *mut u16) -> i32;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LocalFree(mem: *mut c_void) -> *mut c_void;
    }

    /// Memory Windows allocated with `LocalAlloc`, freed on every path out.
    struct Local(*mut c_void);

    impl Drop for Local {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: `self.0` came from a call that documents LocalFree as its release; nothing else frees it.
                let _ = unsafe { LocalFree(self.0) };
            }
        }
    }

    pub fn security(path: &Path) -> std::io::Result<Security> {
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
        let (mut owner, mut dacl, mut sd) = (
            std::ptr::null_mut::<c_void>(),
            std::ptr::null_mut::<c_void>(),
            std::ptr::null_mut::<c_void>(),
        );
        // SAFETY: `wide` is NUL-terminated and alive for the call; the out pointers are live locals. On success
        // `owner` and `dacl` point into the descriptor `sd`, which is freed by `_sd` after the last use below.
        let rc = unsafe {
            GetNamedSecurityInfoW(
                wide.as_ptr(),
                SE_FILE_OBJECT,
                OWNER_AND_DACL,
                &raw mut owner,
                std::ptr::null_mut(),
                &raw mut dacl,
                std::ptr::null_mut(),
                &raw mut sd,
            )
        };
        if rc != 0 {
            return Err(Error::from_raw_os_error(rc as i32));
        }
        let _sd = Local(sd);
        if owner.is_null() {
            return Err(Error::new(ErrorKind::InvalidData, "no owner"));
        }
        let owner = sid_text(owner)?;
        if dacl.is_null() {
            return Ok(Security { owner, dacl: None });
        }
        // ACL { AclRevision: u8, Sbz1: u8, AclSize: u16, AceCount: u16, Sbz2: u16 }.
        // SAFETY: `dacl` points to a valid ACL inside the descriptor (the call succeeded); the header is 8 bytes.
        let count = unsafe { dacl.cast::<u8>().add(4).cast::<u16>().read_unaligned() };
        let mut aces = Vec::with_capacity(usize::from(count));
        for i in 0..u32::from(count) {
            let mut ace = std::ptr::null_mut::<c_void>();
            // SAFETY: `i` is below the ACL's own count; `ace` is a live out pointer.
            if unsafe { GetAce(dacl, i, &raw mut ace) } == 0 || ace.is_null() {
                return Err(Error::last_os_error());
            }
            aces.push(read_ace(ace.cast::<u8>())?);
        }
        Ok(Security {
            owner,
            dacl: Some(aces),
        })
    }

    /// One entry: ACE_HEADER { AceType: u8, AceFlags: u8, AceSize: u16 }, then for the access-allowed forms
    /// `Mask: u32` and the SID at offset 8.
    fn read_ace(p: *const u8) -> std::io::Result<Ace> {
        // SAFETY: GetAce returned a pointer to an entry inside the ACL; every entry starts with the 4-byte header.
        let (kind, flags, size) = unsafe {
            (
                p.read(),
                p.add(1).read(),
                p.add(2).cast::<u16>().read_unaligned(),
            )
        };
        let ignored = |flags| Ace {
            kind: AceKind::Ignored,
            flags,
            mask: 0,
            sid: String::new(),
        };
        match kind {
            ACCESS_DENIED
            | ACCESS_DENIED_OBJECT
            | ACCESS_DENIED_CALLBACK
            | ACCESS_DENIED_CALLBACK_OBJECT
            | SYSTEM_AUDIT
            | SYSTEM_ALARM
            | SYSTEM_AUDIT_OBJECT
            | SYSTEM_ALARM_OBJECT
            | SYSTEM_AUDIT_CALLBACK
            | SYSTEM_ALARM_CALLBACK
            | SYSTEM_AUDIT_CALLBACK_OBJECT
            | SYSTEM_ALARM_CALLBACK_OBJECT
            | SYSTEM_MANDATORY_LABEL => return Ok(ignored(flags)),
            ACCESS_ALLOWED | ACCESS_ALLOWED_CALLBACK => {}
            _ => {
                return Ok(Ace {
                    kind: AceKind::Unreadable,
                    flags,
                    mask: u32::MAX,
                    sid: String::new(),
                });
            }
        }
        let size = usize::from(size);
        // Header (4) + mask (4) + a SID of at least 8 bytes.
        if size < 16 {
            return Err(Error::new(ErrorKind::InvalidData, "short access entry"));
        }
        // SAFETY: the entry is at least 16 bytes (checked above), so the mask at offset 4 and the SID header at
        // offset 8 lie inside it.
        let (mask, sub_count) =
            unsafe { (p.add(4).cast::<u32>().read_unaligned(), p.add(9).read()) };
        if 8 + 8 + 4 * usize::from(sub_count) > size {
            return Err(Error::new(
                ErrorKind::InvalidData,
                "SID longer than its entry",
            ));
        }
        // SAFETY: the whole SID lies inside the entry (checked above).
        let sid = unsafe { p.add(8) }.cast_mut().cast::<c_void>();
        Ok(Ace {
            kind: AceKind::Allow,
            flags,
            mask,
            sid: sid_text(sid)?,
        })
    }

    /// `S-1-5-…` for a SID.
    pub(crate) fn sid_text(sid: *mut c_void) -> std::io::Result<String> {
        // SAFETY: `sid` points to memory owned by the descriptor that the caller keeps alive; IsValidSid only reads.
        if unsafe { IsValidSid(sid) } == 0 {
            return Err(Error::new(ErrorKind::InvalidData, "invalid SID"));
        }
        let mut text = std::ptr::null_mut::<u16>();
        // SAFETY: `sid` is valid (checked above); `text` is a live out pointer, freed by `_text` below.
        if unsafe { ConvertSidToStringSidW(sid, &raw mut text) } == 0 || text.is_null() {
            return Err(Error::last_os_error());
        }
        let _text = Local(text.cast());
        let mut len = 0usize;
        // SAFETY: Windows returned a NUL-terminated string; the walk stops at the NUL or at MAX_SID_TEXT.
        while len < MAX_SID_TEXT && unsafe { text.add(len).read() } != 0 {
            len += 1;
        }
        if len == MAX_SID_TEXT {
            return Err(Error::new(ErrorKind::InvalidData, "SID text too long"));
        }
        // SAFETY: `len` units before the NUL are initialized (counted above).
        let units = unsafe { std::slice::from_raw_parts(text, len) };
        Ok(String::from_utf16_lossy(units))
    }
}

#[cfg(not(windows))]
mod imp {
    use super::Security;
    use std::path::Path;

    pub fn security(_path: &Path) -> std::io::Result<Security> {
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "permissions are read on Windows only",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const USERS: &str = "S-1-5-32-545";
    const AUTH_USERS: &str = "S-1-5-11";
    const SOME_USER: &str = "S-1-5-21-1-2-3-1001";
    /// Read & execute (FILE_GENERIC_READ | FILE_EXECUTE).
    const READ_EXECUTE: u32 = 0x0012_00a9;
    /// Modify.
    const MODIFY: u32 = 0x0013_01bf;
    const FULL: u32 = 0x001f_01ff;

    fn allow(sid: &str, mask: u32) -> Ace {
        Ace {
            kind: AceKind::Allow,
            flags: 0,
            mask,
            sid: sid.into(),
        }
    }

    fn sec(owner: &str, aces: Vec<Ace>) -> Security {
        Security {
            owner: owner.into(),
            dacl: Some(aces),
        }
    }

    #[test]
    fn a_folder_is_the_users_own_by_its_owner() {
        for (owner, is) in [
            (SOME_USER, Whose::Own),
            (EVERYONE, Whose::Nobodys),
            ("S-1-5-21-1-2-3-1002", Whose::SomebodyElses),
            (USERS, Whose::SomebodyElses),
            (SYSTEM, Whose::SomebodyElses),
            (TRUSTED_INSTALLER, Whose::SomebodyElses),
            ("", Whose::SomebodyElses),
        ] {
            for administrator in [false, true] {
                assert_eq!(whose(owner, SOME_USER, administrator), is, "{owner}");
            }
        }
        let theirs = |administrator| whose(ADMINISTRATORS, SOME_USER, administrator);
        assert_eq!(
            (theirs(true), theirs(false)),
            (Whose::Own, Whose::SomebodyElses)
        );
    }

    #[test]
    fn an_access_list_says_whether_others_may_change_a_folder() {
        const ME: &str = "S-1-5-21-1-2-3-1002";
        let changed = |more: Option<Ace>| {
            let own = [ME, SYSTEM, ADMINISTRATORS].map(|sid| allow(sid, FULL));
            others_may_change(&sec(ME, own.into_iter().chain(more).collect()), ME)
        };
        let passed_on = |flags, sid, mask| Ace {
            flags,
            ..allow(sid, mask)
        };
        assert!(!changed(None));
        assert!(!changed(Some(allow(USERS, READ_EXECUTE))));
        // What a second drive gives everybody who signs in, and what that is on the files in the folder only.
        assert!(changed(Some(allow(AUTH_USERS, MODIFY))));
        assert!(changed(Some(passed_on(
            INHERIT_ONLY | TO_FILES,
            AUTH_USERS,
            MODIFY
        ))));
        // For folders below, which are judged themselves; and for whoever makes something there.
        assert!(!changed(Some(passed_on(
            INHERIT_ONLY | 0x02,
            AUTH_USERS,
            MODIFY
        ))));
        assert!(!changed(Some(passed_on(
            INHERIT_ONLY | TO_FILES,
            "S-1-3-0",
            FULL
        ))));
        assert!(changed(Some(Ace {
            kind: AceKind::Unreadable,
            ..allow("", 0)
        })));
        let everybody = Security {
            owner: ME.into(),
            dacl: None,
        };
        assert!(others_may_change(&everybody, ME));
    }

    /// A Program Files folder as Windows ships it: administrators and SYSTEM full, users read and execute.
    fn program_files_like() -> Security {
        sec(
            TRUSTED_INSTALLER,
            vec![
                allow(TRUSTED_INSTALLER, FULL),
                allow(SYSTEM, FULL),
                allow(ADMINISTRATORS, FULL),
                allow(USERS, READ_EXECUTE),
                Ace {
                    flags: INHERIT_ONLY,
                    ..allow("S-1-3-0", FULL)
                },
                allow("S-1-15-2-1", READ_EXECUTE),
            ],
        )
    }

    /// `C:\` on Windows 10/11: authenticated users may create folders in it, and modify inside them (inherit only).
    fn drive_root_like() -> Security {
        sec(
            TRUSTED_INSTALLER,
            vec![
                allow(ADMINISTRATORS, FULL),
                allow(SYSTEM, FULL),
                allow(USERS, READ_EXECUTE),
                allow(AUTH_USERS, rights::APPEND_DATA_OR_ADD_SUBDIRECTORY),
                Ace {
                    flags: INHERIT_ONLY | 0x01 | 0x02,
                    ..allow(AUTH_USERS, MODIFY)
                },
            ],
        )
    }

    /// VAULT-102: a program that isn't elevated may lie in the person's own folders, but in nobody else's.
    #[test]
    fn the_persons_own_program_is_theirs_alone() {
        let path = Path::new(r"C:\Users\me\bin\op.exe");
        let own = |more: Option<Ace>| {
            let mut aces = vec![
                allow(SYSTEM, FULL),
                allow(ADMINISTRATORS, FULL),
                allow(SOME_USER, FULL),
            ];
            aces.extend(more);
            sec(SOME_USER, aces)
        };
        for part in [Part::Program, Part::Folder, Part::Above] {
            let ask = |s: &Security, me| judge_one_for(path, part, s, me);
            assert_eq!(ask(&own(None), Some(SOME_USER)), Ok(()));
            assert!(ask(&own(None), Some("S-1-5-21-1-2-3-1002")).is_err());
            // The elevated check knows no "me".
            assert!(judge_one(path, part, &own(None)).is_err());
            for other in [USERS, AUTH_USERS, "S-1-1-0", "S-1-5-21-1-2-3-1002"] {
                let shared = own(Some(allow(other, MODIFY)));
                assert!(ask(&shared, Some(SOME_USER)).is_err(), "{other}");
                let read = own(Some(allow(other, READ_EXECUTE)));
                assert_eq!(ask(&read, Some(SOME_USER)), Ok(()));
            }
            // An empty name is nobody.
            assert!(ask(&sec("", Vec::new()), Some("")).is_err());
        }
    }

    fn installed() -> Vec<(PathBuf, Part, Security)> {
        chain(Path::new(
            r"C:\Program Files\MyXterm\myxterm-admin-shell.exe",
        ))
        .expect("chain")
        .into_iter()
        .map(|(p, part)| {
            let s = if part == Part::Above && p == Path::new(r"C:\") {
                drive_root_like()
            } else {
                program_files_like()
            };
            (p, part, s)
        })
        .collect()
    }

    #[test]
    fn the_chain_runs_from_the_program_to_the_drive_root() {
        let c = chain(Path::new(
            r"C:\Program Files\MyXterm\myxterm-admin-shell.exe",
        ))
        .expect("chain");
        let got: Vec<(String, Part)> = c
            .into_iter()
            .map(|(p, part)| (p.to_string_lossy().into_owned(), part))
            .collect();
        assert_eq!(
            got,
            [
                (
                    r"C:\Program Files\MyXterm\myxterm-admin-shell.exe".to_string(),
                    Part::Program
                ),
                (r"C:\Program Files\MyXterm".to_string(), Part::Folder),
                (r"C:\Program Files".to_string(), Part::Above),
                (r"C:\".to_string(), Part::Above),
            ]
        );
        let verbatim = chain(Path::new(r"\\?\D:\Tools\x.exe")).expect("verbatim drive path");
        assert_eq!(verbatim[0].0, PathBuf::from(r"D:\Tools\x.exe"));
        assert_eq!(verbatim.len(), 3);
    }

    #[test]
    fn network_relative_and_dotted_paths_are_refused() {
        for p in [
            r"\\server\share\MyXterm\x.exe",
            r"\\?\UNC\server\share\x.exe",
            r"MyXterm\x.exe",
            r"C:x.exe",
            r"C:\",
            r"C:\a\..\b\x.exe",
            "/usr/bin/x",
        ] {
            assert!(
                matches!(chain(Path::new(p)), Err(Refusal::NotLocal(_))),
                "{p}"
            );
        }
    }

    /// An MSI install under Program Files passes.
    #[test]
    fn a_program_files_install_passes() {
        assert_eq!(judge(&installed()), Ok(()));
    }

    /// A folder the user can write (portable zip in Downloads, Scoop, a dev build) is refused, whoever holds the
    /// right: the user's own SID, Users, Authenticated Users, Everyone.
    #[test]
    fn a_writable_folder_is_refused() {
        for sid in [SOME_USER, USERS, AUTH_USERS, "S-1-1-0", "S-1-5-4"] {
            for mask in [
                rights::WRITE_DATA_OR_ADD_FILE,
                rights::APPEND_DATA_OR_ADD_SUBDIRECTORY,
                rights::DELETE_CHILD,
                rights::WRITE_DAC,
                rights::WRITE_OWNER,
                rights::GENERIC_WRITE,
                rights::GENERIC_ALL,
                MODIFY,
            ] {
                let mut c = installed();
                c[1].2.dacl.as_mut().expect("dacl").push(allow(sid, mask));
                assert!(
                    matches!(judge(&c), Err(Refusal::Writable { ref sid, .. }) if !sid.is_empty()),
                    "{sid} {mask:#x}"
                );
            }
        }
    }

    #[test]
    fn a_writable_program_file_is_refused() {
        let mut c = installed();
        c[0].2
            .dacl
            .as_mut()
            .expect("dacl")
            .push(allow(USERS, rights::WRITE_DATA_OR_ADD_FILE));
        assert!(matches!(judge(&c), Err(Refusal::Writable { .. })));
    }

    /// Above the folder, creating a sub-folder is fine (C:\ allows it), but adding a file (a `C:\Program.exe`),
    /// renaming or deleting the chain is not.
    #[test]
    fn folders_above_may_allow_new_folders_but_not_files_or_renames() {
        let mut c = installed();
        c[2].2
            .dacl
            .as_mut()
            .expect("dacl")
            .push(allow(AUTH_USERS, rights::APPEND_DATA_OR_ADD_SUBDIRECTORY));
        assert_eq!(judge(&c), Ok(()), "new folders beside the chain");
        for mask in [
            rights::WRITE_DATA_OR_ADD_FILE,
            rights::DELETE,
            rights::DELETE_CHILD,
            rights::WRITE_DAC,
            rights::WRITE_OWNER,
            rights::GENERIC_ALL,
        ] {
            let mut c = installed();
            c[2].2
                .dacl
                .as_mut()
                .expect("dacl")
                .push(allow(SOME_USER, mask));
            assert!(
                matches!(judge(&c), Err(Refusal::Writable { .. })),
                "{mask:#x}"
            );
        }
    }

    #[test]
    fn an_untrusted_owner_anywhere_is_refused() {
        for i in 0..4 {
            let mut c = installed();
            c[i].2.owner = SOME_USER.into();
            assert!(matches!(judge(&c), Err(Refusal::Owner { .. })), "level {i}");
        }
    }

    #[test]
    fn a_null_dacl_or_an_unreadable_grant_is_refused() {
        let mut c = installed();
        c[1].2.dacl = None;
        assert!(matches!(judge(&c), Err(Refusal::NoDacl(_))));
        let mut c = installed();
        c[1].2.dacl.as_mut().expect("dacl").push(Ace {
            kind: AceKind::Unreadable,
            flags: 0,
            mask: u32::MAX,
            sid: String::new(),
        });
        assert!(matches!(judge(&c), Err(Refusal::Writable { .. })));
    }

    /// Deny entries never widen access, entries for children only don't apply here, and the placeholders grant
    /// nothing to another principal.
    #[test]
    fn denies_inherit_only_entries_and_placeholders_are_not_grants() {
        let mut c = installed();
        let dacl = c[1].2.dacl.as_mut().expect("dacl");
        dacl.push(Ace {
            kind: AceKind::Ignored,
            flags: 0,
            mask: FULL,
            sid: String::new(),
        });
        dacl.push(Ace {
            flags: INHERIT_ONLY,
            ..allow(USERS, MODIFY)
        });
        dacl.push(allow("S-1-3-4", FULL));
        dacl.push(allow("S-1-3-0", FULL));
        assert_eq!(judge(&c), Ok(()));
    }

    /// Review M1: a program reached through a junction (or a `subst` drive) is started at its resolved path, never
    /// at the junction path that was handed in.
    #[test]
    fn a_junction_path_starts_the_resolved_target() {
        let via = Path::new(r"C:\Foo\MyXterm\myxterm-admin-shell.exe");
        let real = Path::new(r"\\?\C:\Program Files\MyXterm\myxterm-admin-shell.exe");
        assert_eq!(
            start_path(via, real),
            Ok(PathBuf::from(
                r"C:\Program Files\MyXterm\myxterm-admin-shell.exe"
            ))
        );
        let subst = Path::new(r"X:\myxterm-admin-shell.exe");
        assert_eq!(
            start_path(subst, real),
            Ok(PathBuf::from(
                r"C:\Program Files\MyXterm\myxterm-admin-shell.exe"
            ))
        );
        // A junction to a share, or anything that doesn't resolve to a local drive path: refused.
        for bad in [
            r"\\?\UNC\server\share\myxterm-admin-shell.exe",
            r"\\server\share\myxterm-admin-shell.exe",
            r"relative\myxterm-admin-shell.exe",
        ] {
            assert!(
                matches!(start_path(via, Path::new(bad)), Err(Refusal::NotLocal(_))),
                "{bad}"
            );
        }
    }

    #[cfg(not(windows))]
    #[test]
    fn nothing_is_offered_off_windows() {
        assert_eq!(
            check_program(Path::new(r"C:\Program Files\MyXterm\x.exe")),
            Err(Refusal::NotWindows)
        );
    }

    /// Windows CI: System32's cmd.exe passes the real check; this test binary, in a build folder the runner's user
    /// owns, is refused.
    #[cfg(windows)]
    #[test]
    fn real_permissions_pass_system32_and_refuse_a_build_folder() {
        let sys = crate::shells::system_dir().expect("System32");
        let cmd = sys.join("cmd.exe");
        let got = check_program(&cmd).expect("System32 cmd.exe passes");
        assert!(
            got.as_os_str().eq_ignore_ascii_case(cmd.as_os_str()),
            "{}",
            got.display()
        );
        let me = std::env::current_exe().expect("own path");
        assert!(check_program(&me).is_err(), "{}", me.display());
    }

    /// Windows CI, review M1 / section 5.2 item 6: a junction in the temp folder pointing at System32. The temp
    /// folder belongs to the runner's user, so the junction path is refused; if it ever passed, the path to start
    /// would still be System32's own, never the junction's.
    #[cfg(windows)]
    #[test]
    fn a_real_junction_is_refused_or_resolved() {
        let sys = crate::shells::system_dir().expect("System32");
        let dir = std::env::temp_dir().join(format!("myxterm-junction-{}", std::process::id()));
        let _ = std::fs::remove_dir(&dir);
        let made = std::process::Command::new(sys.join("cmd.exe"))
            .args(["/D", "/C", "mklink", "/J"])
            .arg(&dir)
            .arg(&sys)
            .output()
            .expect("run mklink");
        assert!(made.status.success(), "mklink /J: {made:?}");
        let via = dir.join("cmd.exe");
        let got = check_program(&via);
        let _ = std::fs::remove_dir(&dir);
        match got {
            Err(_) => {}
            Ok(p) => assert!(
                p.as_os_str()
                    .eq_ignore_ascii_case(sys.join("cmd.exe").as_os_str()),
                "{}",
                p.display()
            ),
        }
    }
}
