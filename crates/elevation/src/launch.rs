//! Starting the administrator window, and what that program does first (issue #360, ADR-0015 step 3).
//!
//! - [`run_as_admin`]: `ShellExecuteExW` with the verb `runas`, which shows the Windows consent prompt. It blocks
//!   until the user answers, so it runs on its own thread, never the UI thread (review M7). A refusal is
//!   [`Launch::Cancelled`] (`ERROR_CANCELLED`), reported calmly; nothing retries it.
//! - [`harden_dll_search`]: the elevated program's first call. Libraries loaded at run time come from `System32`
//!   only, never from the program's folder or the current directory (review M2; the build also sets
//!   `/DEPENDENTLOADFLAG:0x800` for the program's own imports).
//! - [`tell`]: a plain message box for the refusals the elevated program shows before any window exists.

use std::path::Path;

/// `ERROR_CANCELLED` (winerror.h): the user said no to the consent prompt.
pub const ERROR_CANCELLED: i32 = 1223;

/// What a launch came to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Launch {
    /// Windows started the program (the user consented).
    Started,
    /// The user declined the consent prompt.
    Cancelled,
    /// Windows refused for another reason (the Win32 error code; 0 when not Windows).
    Failed(i32),
}

impl Launch {
    /// The outcome for a `ShellExecuteExW` result: success, or the error `GetLastError` gave.
    pub fn from_result(ok: bool, error: i32) -> Launch {
        match (ok, error) {
            (true, _) => Launch::Started,
            (false, ERROR_CANCELLED) => Launch::Cancelled,
            (false, e) => Launch::Failed(e),
        }
    }
}

/// Starts `program` elevated with the one argument `arg` (a shell id), owned by the window `owner` (an `HWND`, or 0)
/// so Windows attributes the prompt to it. Blocks until the user answers the consent prompt: call it off the UI
/// thread. Off Windows: [`Launch::Failed`]`(0)`.
pub fn run_as_admin(program: &Path, arg: &str, owner: isize) -> Launch {
    imp::run_as_admin(program, arg, owner)
}

/// Run-time library loads come from `System32` only. The elevated program calls this before anything else.
pub fn harden_dll_search() -> std::io::Result<()> {
    imp::harden_dll_search()
}

/// The same for MyXterm itself, which also has libraries beside it: never from the folder it was started in, nor `PATH`.
pub fn harden_app_dll_search() -> std::io::Result<()> {
    imp::harden_app_dll_search()
}

/// Shows `text` in a message box titled `title` (Windows); elsewhere writes it to stderr.
pub fn tell(title: &str, text: &str) {
    imp::tell(title, text)
}

/// Windows: whether high-contrast mode is on (`SPI_GETHIGHCONTRAST`). The administrator window reads it once, at
/// start. Elsewhere: `false`.
pub fn high_contrast() -> bool {
    imp::high_contrast()
}

/// `s` as a NUL-terminated UTF-16 string; interior NULs end it early (they can't be passed to Windows).
#[cfg_attr(not(windows), allow(dead_code))]
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16()
        .take_while(|&u| u != 0)
        .chain(Some(0))
        .collect()
}

#[cfg(windows)]
#[allow(unsafe_code)]
mod imp {
    use super::{Launch, wide};
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;

    /// `SEE_MASK_NOASYNC` (shellapi.h): return only when the launch is complete.
    const SEE_MASK_NOASYNC: u32 = 0x0000_0100;
    const SW_SHOWNORMAL: i32 = 1;
    /// `COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE`, as ShellExecuteEx's documentation asks.
    const COINIT: u32 = 0x2 | 0x4;
    /// `LOAD_LIBRARY_SEARCH_SYSTEM32` (libloaderapi.h).
    const LOAD_LIBRARY_SEARCH_SYSTEM32: u32 = 0x0000_0800;
    /// `LOAD_LIBRARY_SEARCH_DEFAULT_DIRS`: the program's folder, `System32`, folders added by the program.
    const LOAD_LIBRARY_SEARCH_DEFAULT_DIRS: u32 = 0x0000_1000;
    /// `MB_OK | MB_ICONERROR | MB_SETFOREGROUND`.
    const MB_FLAGS: u32 = 0x10 | 0x0001_0000;

    /// `SHELLEXECUTEINFOW` (shellapi.h) on 64-bit Windows (natural alignment; MyXterm ships x64 and arm64 only).
    #[repr(C)]
    struct ShellExecuteInfo {
        cb_size: u32,
        f_mask: u32,
        hwnd: isize,
        verb: *const u16,
        file: *const u16,
        parameters: *const u16,
        directory: *const u16,
        show: i32,
        inst_app: isize,
        id_list: *mut c_void,
        class: *const u16,
        hkey_class: isize,
        hot_key: u32,
        icon_or_monitor: isize,
        process: isize,
    }

    #[link(name = "shell32")]
    unsafe extern "system" {
        fn ShellExecuteExW(info: *mut ShellExecuteInfo) -> i32;
    }

    #[link(name = "ole32")]
    unsafe extern "system" {
        fn CoInitializeEx(reserved: *mut c_void, flags: u32) -> i32;
        fn CoUninitialize();
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn SetDefaultDllDirectories(flags: u32) -> i32;
        fn SetDllDirectoryW(path: *const u16) -> i32;
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn MessageBoxW(hwnd: isize, text: *const u16, caption: *const u16, flags: u32) -> i32;
        fn SystemParametersInfoW(
            action: u32,
            param: u32,
            pv: *mut core::ffi::c_void,
            ini: u32,
        ) -> i32;
    }

    const SPI_GETHIGHCONTRAST: u32 = 0x0042;
    const HCF_HIGHCONTRASTON: u32 = 0x0001;

    /// HIGHCONTRASTW.
    #[repr(C)]
    struct HighContrast {
        size: u32,
        flags: u32,
        default_scheme: *mut u16,
    }

    pub fn high_contrast() -> bool {
        let mut hc = HighContrast {
            size: std::mem::size_of::<HighContrast>() as u32,
            flags: 0,
            default_scheme: std::ptr::null_mut(),
        };
        // SAFETY: `hc` is a HIGHCONTRASTW with its size set, alive for the call; Windows writes into it only.
        let ok =
            unsafe { SystemParametersInfoW(SPI_GETHIGHCONTRAST, hc.size, (&raw mut hc).cast(), 0) };
        ok != 0 && hc.flags & HCF_HIGHCONTRASTON != 0
    }

    pub fn run_as_admin(program: &Path, arg: &str, owner: isize) -> Launch {
        let file: Vec<u16> = program.as_os_str().encode_wide().chain(Some(0)).collect();
        if file[..file.len() - 1].contains(&0) {
            return Launch::Failed(87); // ERROR_INVALID_PARAMETER
        }
        let verb = wide("runas");
        let params = wide(arg);
        // Review S1: the elevated program starts in System32, not in whatever folder MyXterm was started from.
        let directory: Option<Vec<u16>> = crate::shells::system_dir()
            .ok()
            .map(|d| d.as_os_str().encode_wide().chain(Some(0)).collect());
        let mut info = ShellExecuteInfo {
            cb_size: std::mem::size_of::<ShellExecuteInfo>() as u32,
            f_mask: SEE_MASK_NOASYNC,
            hwnd: owner,
            verb: verb.as_ptr(),
            file: file.as_ptr(),
            parameters: params.as_ptr(),
            directory: directory.as_ref().map_or(std::ptr::null(), |d| d.as_ptr()),
            show: SW_SHOWNORMAL,
            inst_app: 0,
            id_list: std::ptr::null_mut(),
            class: std::ptr::null(),
            hkey_class: 0,
            hot_key: 0,
            icon_or_monitor: 0,
            process: 0,
        };
        // SAFETY: this thread's COM state is set for the call and undone after it (only when this call set it).
        let hr = unsafe { CoInitializeEx(std::ptr::null_mut(), COINIT) };
        // SAFETY: `info` is a live, correctly sized structure; its strings are NUL-terminated and outlive the call.
        let ok = unsafe { ShellExecuteExW(&raw mut info) } != 0;
        let error = if ok {
            0
        } else {
            std::io::Error::last_os_error().raw_os_error().unwrap_or(0)
        };
        if hr >= 0 {
            // SAFETY: balances the successful CoInitializeEx above on this same thread.
            unsafe { CoUninitialize() };
        }
        Launch::from_result(ok, error)
    }

    pub fn harden_dll_search() -> std::io::Result<()> {
        // SAFETY: takes a flag value only.
        if unsafe { SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32) } == 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    }

    pub fn harden_app_dll_search() -> std::io::Result<()> {
        // SAFETY: the first takes a flag value only; the second an empty, NUL-terminated string.
        let ok = unsafe {
            SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_DEFAULT_DIRS) != 0
                && SetDllDirectoryW([0u16].as_ptr()) != 0
        };
        if !ok {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    }

    pub fn tell(title: &str, text: &str) {
        let (title, text) = (wide(title), wide(text));
        // SAFETY: both strings are NUL-terminated and alive for the call; no owner window.
        let _ = unsafe { MessageBoxW(0, text.as_ptr(), title.as_ptr(), MB_FLAGS) };
    }

    #[cfg(test)]
    #[test]
    fn the_structure_has_the_size_windows_expects() {
        // sizeof(SHELLEXECUTEINFOW) on x64 and arm64.
        assert_eq!(std::mem::size_of::<ShellExecuteInfo>(), 112);
        // sizeof(HIGHCONTRASTW) on 64-bit Windows.
        assert_eq!(std::mem::size_of::<HighContrast>(), 16);
    }

    #[cfg(test)]
    #[test]
    fn the_high_contrast_read_answers() {
        // The runner's setting is whatever it is; the call must succeed and not crash.
        let _ = high_contrast();
    }
}

#[cfg(not(windows))]
mod imp {
    use super::Launch;
    use std::path::Path;

    pub fn run_as_admin(_program: &Path, _arg: &str, _owner: isize) -> Launch {
        Launch::Failed(0)
    }

    pub fn harden_dll_search() -> std::io::Result<()> {
        Ok(())
    }

    pub fn harden_app_dll_search() -> std::io::Result<()> {
        Ok(())
    }

    pub fn tell(title: &str, text: &str) {
        eprintln!("{title}: {text}");
    }

    pub fn high_contrast() -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refused_prompt_is_cancelled_not_failed() {
        assert_eq!(Launch::from_result(true, 0), Launch::Started);
        assert_eq!(
            Launch::from_result(false, ERROR_CANCELLED),
            Launch::Cancelled
        );
        assert_eq!(Launch::from_result(false, 5), Launch::Failed(5));
        assert_eq!(Launch::from_result(false, 0), Launch::Failed(0));
    }

    #[test]
    fn wide_strings_end_at_the_first_nul() {
        assert_eq!(wide("cmd"), [99, 109, 100, 0]);
        assert_eq!(wide("a\0b"), [97, 0]);
    }

    #[cfg(not(windows))]
    #[test]
    fn nothing_is_launched_off_windows() {
        assert_eq!(
            run_as_admin(Path::new("/bin/sh"), "cmd", 0),
            Launch::Failed(0)
        );
    }
}
