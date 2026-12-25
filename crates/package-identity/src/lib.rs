//! Windows package identity (APP-102, ADR-0012): whether this process was started from an installed MSIX package
//! (the Microsoft Store build) and which one.
//!
//! Windows gives every process started from a package an identity, and `GetCurrentPackageFullName` answers
//! `APPMODEL_ERROR_NO_PACKAGE` for every other process. The answer comes from the OS, not from a file the user (or
//! anyone who can write next to the executable) could add or remove, so the same `myxterm.exe` behaves as the Store
//! build inside the package and as the zip/MSI build outside it. What changes inside a package: the portable marker
//! is ignored (`myxterm-paths`), and the built-in updater stands down because the Store delivers updates
//! (`myxterm-update`, the desktop app).
//!
//! macOS, Linux and an unpackaged Windows process: [`current`] is `None`.
//!
//! **Fail-closed** (review MSIX_STORE R1): only Windows' explicit answer "no package" (`APPMODEL_ERROR_NO_PACKAGE`)
//! means unpackaged. Any other answer to the first call, a failure of a later call, or a name that isn't valid Unicode
//! still means "packaged", with the parts that could not be read left empty. Wrongly assuming a package only turns the
//! self-updater off and the portable marker off; wrongly assuming none could let a Store copy run the MSI updater over
//! the shared data folder.
//!
//! This crate exists so that the `unsafe` these OS calls need lives in one small reviewed file and the rest of the
//! app stays `#![forbid(unsafe_code)]` (the same arrangement as `myxterm-kbd-probe`). It reads state only.
//!
//! [`ansi_code_page`] is here for the same reason: one more question to Windows with no answer of its own to change.

#![deny(unsafe_code)]

use std::path::PathBuf;
use std::sync::OnceLock;

/// The package this process runs from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Package {
    /// `<Name>_<Version>_<Arch>_<ResourceId>_<PublisherId>`, e.g. `Example.MyXterm_0.5.0.0_x64__1a2b3c4d5e6f7`;
    /// `None` when it could not be read (the process is packaged all the same).
    pub full_name: Option<String>,
    /// `<Name>_<PublisherId>`: names the per-package folder under `%LOCALAPPDATA%\Packages`.
    pub family_name: Option<String>,
    /// Where Windows installed the package's files (`C:\Program Files\WindowsApps\<full name>`); read-only.
    pub install_dir: Option<PathBuf>,
}

impl Package {
    /// The full name, or a placeholder that says it could not be read.
    pub fn display_name(&self) -> &str {
        self.full_name
            .as_deref()
            .unwrap_or("(package name unreadable)")
    }
}

/// What the length query of `GetCurrentPackageFullName` says about this process (pure, so it is tested everywhere).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    /// `APPMODEL_ERROR_NO_PACKAGE`: Windows says there is no package.
    NoPackage,
    /// Anything else: packaged (the name may or may not be readable). Fail-closed.
    Packaged,
}

/// `APPMODEL_ERROR_NO_PACKAGE` (winerror.h).
pub const APPMODEL_ERROR_NO_PACKAGE: i32 = 15700;

/// The answer for the return code of the length query.
pub fn classify(code: i32) -> Answer {
    if code == APPMODEL_ERROR_NO_PACKAGE {
        Answer::NoPackage
    } else {
        Answer::Packaged
    }
}

/// This process's package, asked once and fixed for the life of the process.
pub fn current() -> Option<&'static Package> {
    static PACKAGE: OnceLock<Option<Package>> = OnceLock::new();
    PACKAGE.get_or_init(imp::query).as_ref()
}

/// Whether this process runs from an installed package.
pub fn is_packaged() -> bool {
    current().is_some()
}

/// The code page this Windows writes text in when a program doesn't use Unicode (`GetACP`), e.g. 1251 on a Russian
/// one; 65001 when it is set to UTF-8. `None` on macOS and Linux.
pub fn ansi_code_page() -> Option<u32> {
    imp::ansi_code_page()
}

/// The longest answer accepted, in UTF-16 units (full names are at most 127; a package path is a normal path).
/// Anything longer is treated as "no package" rather than allocating whatever a broken call claims.
#[cfg_attr(not(windows), allow(dead_code))]
const MAX_UNITS: u32 = 32 * 1024;

/// The text in a UTF-16 buffer up to its first NUL (the OS counts the terminator in its length).
#[cfg_attr(not(windows), allow(dead_code))]
fn until_nul(buf: &[u16]) -> &[u16] {
    let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    &buf[..n]
}

#[cfg(windows)]
#[allow(unsafe_code)]
mod imp {
    use super::{Answer, MAX_UNITS, Package, classify, until_nul};
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use std::path::PathBuf;

    // appmodel.h, kernel32.dll (Windows 8 and later). raw-dylib: no import library needed.
    #[link(name = "kernel32", kind = "raw-dylib")]
    unsafe extern "system" {
        fn GetCurrentPackageFullName(length: *mut u32, name: *mut u16) -> i32;
        fn GetCurrentPackageFamilyName(length: *mut u32, name: *mut u16) -> i32;
        fn GetCurrentPackagePath(length: *mut u32, path: *mut u16) -> i32;
        // winnls.h: no arguments, can't fail, touches no memory of ours.
        safe fn GetACP() -> u32;
    }

    pub fn ansi_code_page() -> Option<u32> {
        Some(GetACP())
    }

    const ERROR_SUCCESS: i32 = 0;
    const ERROR_INSUFFICIENT_BUFFER: i32 = 122;

    type Query = unsafe extern "system" fn(*mut u32, *mut u16) -> i32;

    /// The length query alone: its return code.
    fn length(f: Query) -> (i32, u32) {
        let mut len: u32 = 0;
        // SAFETY: a zero length with a null buffer is the documented way to ask for the length; nothing is written
        // through the null pointer.
        let r = unsafe { f(&mut len, std::ptr::null_mut()) };
        (r, len)
    }

    /// The two-call pattern of these functions: ask for the length, then fill a buffer of that length. `None` for
    /// any failure.
    fn text(f: Query) -> Option<OsString> {
        let (r, mut len) = length(f);
        if r != ERROR_INSUFFICIENT_BUFFER || len == 0 || len > MAX_UNITS {
            return None;
        }
        let mut buf = vec![0u16; len as usize];
        // SAFETY: the buffer holds exactly `len` UTF-16 units, the length passed; the call writes at most that many,
        // NUL included.
        let r = unsafe { f(&mut len, buf.as_mut_ptr()) };
        if r != ERROR_SUCCESS {
            return None;
        }
        let used = (len as usize).min(buf.len());
        let s = until_nul(&buf[..used]);
        (!s.is_empty()).then(|| OsString::from_wide(s))
    }

    pub fn query() -> Option<Package> {
        let (code, _) = length(GetCurrentPackageFullName);
        if classify(code) == Answer::NoPackage {
            return None;
        }
        Some(Package {
            full_name: text(GetCurrentPackageFullName).and_then(|s| s.into_string().ok()),
            family_name: text(GetCurrentPackageFamilyName).and_then(|s| s.into_string().ok()),
            install_dir: text(GetCurrentPackagePath).map(PathBuf::from),
        })
    }
}

#[cfg(not(windows))]
mod imp {
    use super::Package;

    pub fn query() -> Option<Package> {
        None
    }

    pub fn ansi_code_page() -> Option<u32> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_explicit_no_package_answer_means_unpackaged() {
        assert_eq!(classify(15700), Answer::NoPackage);
        assert_eq!(
            classify(122),
            Answer::Packaged,
            "ERROR_INSUFFICIENT_BUFFER: a name exists"
        );
        for other in [0, 5, 87, 15701, -1] {
            assert_eq!(classify(other), Answer::Packaged, "{other}: fail-closed");
        }
        let unreadable = Package {
            full_name: None,
            family_name: None,
            install_dir: None,
        };
        assert_eq!(unreadable.display_name(), "(package name unreadable)");
    }

    #[test]
    fn text_ends_at_the_first_nul() {
        assert_eq!(until_nul(&[0x41, 0x42, 0, 0x43]), &[0x41, 0x42]);
        assert_eq!(until_nul(&[0x41]), &[0x41]);
        assert!(until_nul(&[0]).is_empty());
    }

    #[test]
    fn only_windows_has_a_code_page() {
        assert_eq!(ansi_code_page().is_some(), cfg!(windows));
        assert!(ansi_code_page().is_none_or(|n| n > 0));
    }

    /// `cargo test` never runs inside a package: every OS answers "not packaged" here, and asking twice gives the
    /// same (cached) answer. The packaged answer is checked by the MSIX job in release-build.yml.
    #[test]
    fn a_test_process_is_not_packaged() {
        assert_eq!(current(), None);
        assert!(!is_packaged());
        assert!(!is_packaged());
    }
}
