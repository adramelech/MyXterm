//! One MyXterm while the screen is shared (code review C1). Another process of MyXterm is outside of every wall here: its
//! windows are in the picture and take a guest's keys.
//!
//! The names are the same in every edition and version, and must stay so: a MyXterm of another version, from another
//! folder or from the Store asks for them, too.

use std::io;
use std::path::PathBuf;
use std::thread::JoinHandle;
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HWND,
    INVALID_HANDLE_VALUE, LPARAM, WAIT_OBJECT_0,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::RemoteDesktop::{
    WTS_CURRENT_SERVER_HANDLE, WTS_CURRENT_SESSION, WTSSendMessageW,
};
use windows_sys::Win32::System::Threading::{
    CreateEventW, CreateMutexW, EVENT_MODIFY_STATE, INFINITE, OpenEventW, OpenMutexW, OpenProcess,
    PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
    SYNCHRONIZATION_SYNCHRONIZE, SetEvent, WaitForMultipleObjects,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindowThreadProcessId, MB_ICONWARNING, MB_OK,
};
use windows_sys::core::{PCWSTR, w};

use super::Another;

/// There while the screen of this Windows session is shared. `Local`: of this session, not of the computer.
const SHARED: PCWSTR = w!("Local\\MyXterm.ScreenShared");
/// Set by a MyXterm that didn't start because of it.
const STARTED: PCWSTR = w!("Local\\MyXterm.ScreenShared.Another");
/// The program's file, whatever its folder.
const PROGRAM: &str = "myxterm.exe";

/// Closes it.
struct Open(HANDLE);

// SAFETY: the number of a kernel object, good on every thread.
unsafe impl Send for Open {}

impl Open {
    fn new(h: HANDLE) -> Option<Open> {
        (!h.is_null() && h != INVALID_HANDLE_VALUE).then_some(Open(h))
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        // SAFETY: a handle that somebody here opened, once.
        unsafe { CloseHandle(self.0) };
    }
}

pub struct Only {
    /// Set: the thread ends.
    over: Open,
    thread: Option<JoinHandle<()>>,
    /// The system takes the name away with the last handle, also when this process is killed.
    _shared: Open,
}

impl Only {
    pub fn take(another: impl Fn() + Send + 'static) -> io::Result<Option<Only>> {
        // SAFETY: a name that ends with a zero; the error is read at once, on success, too (it says whether the object
        // was there before).
        let (shared, how) = unsafe {
            let h = CreateMutexW(std::ptr::null(), 0, SHARED);
            (Open::new(h), GetLastError())
        };
        let Some(shared) = shared else {
            // Made by a MyXterm with higher rights.
            return match how {
                ERROR_ACCESS_DENIED => Ok(None),
                _ => Err(io::Error::from_raw_os_error(how as i32)),
            };
        };
        if how == ERROR_ALREADY_EXISTS {
            return Ok(None);
        }
        // SAFETY: as above; both go back to "not set" by themselves after one wait.
        let (over, started) = unsafe {
            (
                Open::new(CreateEventW(std::ptr::null(), 0, 0, std::ptr::null())),
                Open::new(CreateEventW(std::ptr::null(), 0, 0, STARTED)),
            )
        };
        let (Some(over), Some(started)) = (over, started) else {
            return Err(io::Error::last_os_error());
        };
        let end = over.0 as isize;
        let thread = std::thread::Builder::new()
            .name("another-start".into())
            .spawn(move || {
                // The whole of it, not only the number in it: closed when this thread ends.
                let started: Open = started;
                let both = [end as HANDLE, started.0];
                // SAFETY: two open handles: `started` is this thread's, `over` is closed only after it has ended.
                while unsafe { WaitForMultipleObjects(2, both.as_ptr(), 0, INFINITE) }
                    == WAIT_OBJECT_0 + 1
                {
                    another();
                }
            })?;
        Ok(Some(Only {
            over,
            thread: Some(thread),
            _shared: shared,
        }))
    }
}

impl Drop for Only {
    fn drop(&mut self) {
        // SAFETY: open until this function has ended.
        unsafe { SetEvent(self.over.0) };
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

pub fn taken() -> bool {
    // SAFETY: as in `take`.
    let (there, how) = unsafe {
        let h = OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, 0, SHARED);
        (Open::new(h), GetLastError())
    };
    there.is_some() || how == ERROR_ACCESS_DENIED
}

pub fn tell() {
    // SAFETY: as in `take`.
    if let Some(e) = Open::new(unsafe { OpenEventW(EVENT_MODIFY_STATE, 0, STARTED) }) {
        // SAFETY: open.
        unsafe { SetEvent(e.0) };
    }
}

/// See `super::say`. Whether Windows took it.
pub fn say(text: &str, seconds: u32) -> bool {
    let title: Vec<u16> = "MyXterm".encode_utf16().collect();
    let text: Vec<u16> = text.encode_utf16().take(1000).collect();
    let mut answer = 0;
    // SAFETY: two texts with their lengths in bytes, which Windows copies before it returns; nobody waits for the answer.
    unsafe {
        WTSSendMessageW(
            WTS_CURRENT_SERVER_HANDLE,
            WTS_CURRENT_SESSION,
            title.as_ptr(),
            (title.len() * 2) as u32,
            text.as_ptr(),
            (text.len() * 2) as u32,
            MB_OK | MB_ICONWARNING,
            seconds,
            &raw mut answer,
            0,
        ) != 0
    }
}

/// The number of every other process with our program's name.
fn by_name() -> io::Result<Vec<u32>> {
    let mut all = Vec::new();
    let mut one = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    // SAFETY: a list of all processes, closed at the end; `one` says its own size, and is read only after success.
    unsafe {
        let list = Open::new(CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0))
            .ok_or_else(io::Error::last_os_error)?;
        let mut more = Process32FirstW(list.0, &raw mut one);
        while more != 0 {
            let len = one.szExeFile.iter().position(|c| *c == 0);
            let name = String::from_utf16_lossy(&one.szExeFile[..len.unwrap_or(0)]);
            if name.eq_ignore_ascii_case(PROGRAM) && one.th32ProcessID != std::process::id() {
                all.push(one.th32ProcessID);
            }
            more = Process32NextW(list.0, &raw mut one);
        }
    }
    Ok(all)
}

fn file(process: u32) -> Option<PathBuf> {
    // SAFETY: opens by number and only to ask; may fail.
    let p = Open::new(unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, process) })?;
    let mut name = [0u16; 1024];
    let mut len = name.len() as u32;
    // SAFETY: the buffer and its length; on success `len` is the length of the name in it.
    let ok = unsafe {
        QueryFullProcessImageNameW(p.0, PROCESS_NAME_WIN32, name.as_mut_ptr(), &raw mut len)
    };
    (ok != 0).then(|| String::from_utf16_lossy(&name[..len as usize]).into())
}

/// Whether this process, which isn't ours, is a MyXterm.
pub(super) fn is_another(process: u32) -> bool {
    match file(process) {
        Some(f) => (f.file_name().and_then(|n| n.to_str()))
            .is_some_and(|n| n.eq_ignore_ascii_case(PROGRAM)),
        // The system doesn't let us ask. The list of all names is open to everybody.
        None => by_name().is_ok_and(|all| all.contains(&process)),
    }
}

/// Other processes of MyXterm that have a window on this desktop. Without one it is a part that no guest reaches from
/// the screen: the bridge for AI agents, or an update that is being put in place.
pub fn others() -> io::Result<Vec<Another>> {
    unsafe extern "system" fn one(w: HWND, to: LPARAM) -> i32 {
        let mut process = 0;
        // SAFETY: asks about a window by number, into a local; `to` is the list below, alive during the call.
        unsafe {
            GetWindowThreadProcessId(w, &raw mut process);
            let all = &mut *(to as *mut Vec<u32>);
            if !all.contains(&process) {
                all.push(process);
            }
        }
        1
    }
    let named = by_name()?;
    if named.is_empty() {
        return Ok(Vec::new());
    }
    let mut with: Vec<u32> = Vec::new();
    // SAFETY: calls `one` for each window before it returns.
    unsafe { EnumWindows(Some(one), &raw mut with as LPARAM) };
    let with_window = named.into_iter().filter(|p| with.contains(p));
    Ok(with_window
        .map(|process| Another {
            process,
            file: file(process),
        })
        .collect())
}

#[cfg(test)]
mod tests {
    /// Goes by itself after a second.
    #[test]
    fn windows_shows_a_box() {
        assert!(
            super::say("A test of MyXterm.", 1),
            "{}",
            std::io::Error::last_os_error()
        );
    }
}
