//! Whether a program file is running (BUG-289). The update helper waits for MyXterm and its engines to end before it
//! replaces them. Asking the file is not enough: Windows lets anybody open the file of a running program for reading,
//! even without sharing, so the processes are asked.

use std::path::Path;

/// Whether a process runs from the file `exe`. A process of another account that hides its path counts only when the
/// file itself refuses to be opened for writing, as the file of a running program does.
#[cfg(windows)]
#[must_use]
pub fn is_running(exe: &Path) -> bool {
    imp::any_process_of(exe) || imp::write_refused(exe)
}

/// Whether a process that is, or may be, `exe` runs: one of that name whose path this account can't see counts. For a
/// warning, where missing one is worse than one too many (APP-110).
#[must_use]
pub fn may_be_running(exe: &Path) -> bool {
    #[cfg(windows)]
    return imp::any_process(exe, true);
    #[cfg(not(windows))]
    {
        let _ = exe;
        false
    }
}

/// Only the Windows update helper waits for programs.
#[cfg(not(windows))]
#[must_use]
pub fn is_running(_exe: &Path) -> bool {
    false
}

#[cfg(windows)]
#[allow(unsafe_code)]
mod imp {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use std::path::{Path, PathBuf};

    type Handle = isize;
    const TH32CS_SNAPPROCESS: u32 = 0x2;
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    const ERROR_SHARING_VIOLATION: i32 = 32;
    /// The longest path Windows gives.
    const LONG_PATH: usize = 32_768;

    /// `PROCESSENTRY32W` (tlhelp32.h).
    #[repr(C)]
    struct ProcessEntry {
        size: u32,
        usage: u32,
        pid: u32,
        heap: usize,
        module: u32,
        threads: u32,
        parent: u32,
        priority: i32,
        flags: u32,
        name: [u16; 260],
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CloseHandle(handle: Handle) -> i32;
        fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> Handle;
        fn Process32FirstW(snapshot: Handle, entry: *mut ProcessEntry) -> i32;
        fn Process32NextW(snapshot: Handle, entry: *mut ProcessEntry) -> i32;
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> Handle;
        fn QueryFullProcessImageNameW(
            process: Handle,
            flags: u32,
            name: *mut u16,
            len: *mut u32,
        ) -> i32;
    }

    /// An open handle, closed on every path out.
    struct Owned(Handle);

    impl Drop for Owned {
        fn drop(&mut self) {
            // SAFETY: `self.0` is a valid handle one of the calls below returned and nothing else closes it.
            let _ = unsafe { CloseHandle(self.0) };
        }
    }

    pub fn any_process_of(exe: &Path) -> bool {
        any_process(exe, false)
    }

    /// `unseen`: whether one of that name counts whose path isn't told.
    pub fn any_process(exe: &Path, unseen: bool) -> bool {
        let Some(wanted) = exe.file_name().map(|n| n.to_string_lossy().to_lowercase()) else {
            return false;
        };
        let wanted_path = resolved(exe);
        // SAFETY: no pointers; the result is checked before use.
        let raw = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
        if raw == 0 || raw == -1 {
            return false;
        }
        let snapshot = Owned(raw);
        let mut entry = ProcessEntry {
            size: u32::try_from(size_of::<ProcessEntry>()).unwrap_or_default(),
            usage: 0,
            pid: 0,
            heap: 0,
            module: 0,
            threads: 0,
            parent: 0,
            priority: 0,
            flags: 0,
            name: [0; 260],
        };
        // SAFETY: the snapshot is open, `entry` is writable, has the C layout and names its own size.
        let mut more = unsafe { Process32FirstW(snapshot.0, &raw mut entry) } != 0;
        while more {
            let len = entry.name.iter().position(|c| *c == 0).unwrap_or(260);
            let name = String::from_utf16_lossy(&entry.name[..len]).to_lowercase();
            if name == wanted && image_of(entry.pid).map_or(unseen, |p| resolved(&p) == wanted_path)
            {
                return true;
            }
            // SAFETY: as for the first call.
            more = unsafe { Process32NextW(snapshot.0, &raw mut entry) } != 0;
        }
        false
    }

    /// One spelling for a path: short names, links and letter case as Windows resolves them.
    fn resolved(p: &Path) -> String {
        std::fs::canonicalize(p)
            .unwrap_or_else(|_| p.to_path_buf())
            .to_string_lossy()
            .to_lowercase()
    }

    fn image_of(pid: u32) -> Option<PathBuf> {
        // SAFETY: no pointers; a zero result is handled.
        let raw = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if raw == 0 {
            return None;
        }
        let process = Owned(raw);
        let mut buf = vec![0u16; LONG_PATH];
        let mut len = u32::try_from(buf.len()).ok()?;
        // SAFETY: the handle is open with the right this call needs; `buf` holds `len` units and `len` is writable.
        let ok =
            unsafe { QueryFullProcessImageNameW(process.0, 0, buf.as_mut_ptr(), &raw mut len) };
        if ok == 0 {
            return None;
        }
        let text = buf.get(..usize::try_from(len).ok()?)?;
        Some(PathBuf::from(OsString::from_wide(text)))
    }

    /// Windows refuses to open the file of a running program for writing. Nothing is written or cut here. In a folder
    /// the user can't change the answer is "access denied" for every file, which says nothing.
    pub fn write_refused(exe: &Path) -> bool {
        std::fs::OpenOptions::new()
            .write(true)
            .open(exe)
            .is_err_and(|e| e.raw_os_error() == Some(ERROR_SHARING_VIOLATION))
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    /// A real program, copied to a folder of its own: running, then ended, and its twin in another folder never.
    #[test]
    fn a_program_is_running_until_its_process_ends() {
        let root = std::env::temp_dir().join(format!("myxterm running é {}", std::process::id()));
        let (a, b) = (root.join("a"), root.join("b"));
        std::fs::create_dir_all(&a).expect("a");
        std::fs::create_dir_all(&b).expect("b");
        let ping = Path::new(&std::env::var_os("SystemRoot").expect("SystemRoot"))
            .join("System32")
            .join("PING.EXE");
        let (exe, twin) = (a.join("engine.exe"), b.join("engine.exe"));
        std::fs::copy(&ping, &exe).expect("copy");
        std::fs::copy(&ping, &twin).expect("copy");
        assert!(!is_running(&exe), "not started yet");
        let mut child = std::process::Command::new(&exe)
            .args(["-n", "60", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .spawn()
            .expect("start");
        assert!(imp::any_process_of(&exe), "found by its process");
        assert!(imp::write_refused(&exe), "the file refuses writing");
        assert!(is_running(&a.join("ENGINE.EXE")), "any letter case");
        assert!(!is_running(&twin), "the same name in another folder");
        assert!(may_be_running(&exe) && !may_be_running(&twin));
        child.kill().expect("kill");
        child.wait().expect("wait");
        let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while is_running(&exe) && std::time::Instant::now() < until {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert!(!is_running(&exe), "ended");
        let _ = std::fs::remove_dir_all(&root);
    }
}
