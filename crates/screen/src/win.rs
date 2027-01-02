//! Windows 10 and 11: GDI, Desktop Duplication for trials, and `SendInput`.
//!
//! The caller's process must know about each monitor's scale ([`be_aware`] or its manifest): places are real pixels.
//!
//! All unsafe code of the crate is here, and all of it is calls of the system. For each: pointers handed out live for
//! the call only and point to values of this file of the size the call is told; what comes back is checked by its
//! result code before it is used; handles and mapped memory are given back by a guard ([`Desktop`], [`Mapped`], ...).

use std::ffi::c_void;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use myxterm_picture::{Move, Pointer, Rect, View, size_ok};
use windows::Win32::Foundation::{
    CloseHandle, E_ACCESSDENIED, E_FAIL, ERROR_INSUFFICIENT_BUFFER, FILETIME, HANDLE, HMODULE,
    HWND, LPARAM, LRESULT, POINT, RECT, WPARAM,
};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BOX, D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_FLAG, D3D11_MAP_READ,
    D3D11_MAPPED_SUBRESOURCE, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_MODE_ROTATION_IDENTITY, DXGI_MODE_ROTATION_UNSPECIFIED,
    DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_SESSION_DISCONNECTED,
    DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO, DXGI_OUTDUPL_MOVE_RECT,
    DXGI_OUTDUPL_POINTER_SHAPE_INFO, DXGI_OUTDUPL_POINTER_SHAPE_TYPE_COLOR,
    DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MASKED_COLOR, DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MONOCHROME,
    IDXGIAdapter, IDXGIFactory1, IDXGIOutput1, IDXGIOutputDuplication, IDXGIResource,
};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CreateCompatibleDC, CreateDIBSection,
    DIB_RGB_COLORS, DISPLAY_DEVICE_ACTIVE, DISPLAY_DEVICEW, DeleteDC, DeleteObject,
    EnumDisplayDevicesW, EnumDisplayMonitors, GetDC, GetDIBits, GetMonitorInfoW, GetObjectW,
    HBITMAP, HDC, HGDIOBJ, HMONITOR, MONITORINFO, MONITORINFOEXW, ReleaseDC, SRCCOPY, SelectObject,
};
use windows::Win32::NetworkManagement::IpHelper::{
    GetExtendedTcpTable, TCP_TABLE_OWNER_PID_CONNECTIONS,
};
use windows::Win32::Security::{
    GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, TOKEN_MANDATORY_LABEL,
    TOKEN_QUERY, TokenIntegrityLevel,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_ACTIVE_PROCESS,
    JOB_OBJECT_LIMIT_PROCESS_MEMORY, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JobObjectExtendedLimitInformation, SetInformationJobObject,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::RemoteDesktop::{
    NOTIFY_FOR_THIS_SESSION, WTS_CURRENT_SESSION, WTS_SESSIONSTATE_LOCK, WTSActive, WTSFreeMemory,
    WTSINFOEXW, WTSQuerySessionInformationW, WTSRegisterSessionNotification, WTSSessionInfoEx,
    WTSUnRegisterSessionNotification,
};
use windows::Win32::System::StationsAndDesktops::{
    CloseDesktop, DESKTOP_CONTROL_FLAGS, DESKTOP_READOBJECTS, OpenInputDesktop,
};
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentThreadId, GetProcessTimes, INFINITE, OpenProcess,
    OpenProcessToken, PROCESS_ACCESS_RIGHTS, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_SYNCHRONIZE, QueryFullProcessImageNameW, TerminateProcess, WaitForSingleObject,
};
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, GetKeyboardLayout, HKL, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT,
    KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, MAPVK_VK_TO_VSC, MOUSE_EVENT_FLAGS,
    MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP,
    MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN,
    MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK, MOUSEEVENTF_WHEEL, MapVirtualKeyExW, SendInput,
    ToUnicodeEx, VIRTUAL_KEY, VK_CAPITAL, VkKeyScanExW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CURSOR_SHOWING, CURSORINFO, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
    EDD_GET_DEVICE_INTERFACE_NAME, EVENT_SYSTEM_FOREGROUND, GA_ROOT, GA_ROOTOWNER, GetAncestor,
    GetCursorInfo, GetCursorPos, GetForegroundWindow, GetIconInfo, GetMessageW, GetSystemMetrics,
    GetWindowThreadProcessId, HCURSOR, HICON, HWND_MESSAGE, ICONINFO, MONITORINFOF_PRIMARY, MSG,
    PostThreadMessageW, RegisterClassW, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_SWAPBUTTON,
    SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, WINDOW_EX_STYLE, WINDOW_STYLE, WINEVENT_OUTOFCONTEXT,
    WM_QUIT, WM_WTSSESSION_CHANGE, WNDCLASSW, WTS_SESSION_LOCK, WTS_SESSION_UNLOCK,
    WindowFromPoint,
};
use windows::core::{Interface, PCWSTR, PWSTR, w};

use crate::input::{Button, Desk, Meets};
use crate::keys::{Layout, Stroke};
use crate::person::Person;
use crate::shape::Shape;
use crate::win_person::{BUTTONS, GUEST, Watched, mouse, probes};
use crate::{Away, MAX_MOVES, Monitor, Picture, Source, who};

/// How long keys rest after another window came to the front.
const REST_MS: u32 = 200;
/// The most changed areas read one by one; with more the whole picture is compared.
const MAX_DIRTY: usize = 256;
/// Bytes of a pointer's picture: 256 x 256 in colour.
const MAX_SHAPE: usize = 256 * 256 * 4;

/// Declares that this process works in real pixels on every monitor. Once, before anything else here.
pub fn be_aware() -> bool {
    // SAFETY: takes a constant.
    unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) }.is_ok()
}

/// Puts this process into a cage of its own until it ends: it can start no other process, and gets no more memory than
/// `memory` bytes, the graphics driver's part included. It ends after its parent: [`end_after_parent`].
pub fn cage(memory: usize) -> bool {
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags =
        JOB_OBJECT_LIMIT_ACTIVE_PROCESS | JOB_OBJECT_LIMIT_PROCESS_MEMORY;
    limits.BasicLimitInformation.ActiveProcessLimit = 1;
    limits.ProcessMemoryLimit = memory;
    // SAFETY: a job without a name, given the structure it asks for and its size. The handle stays open: the limits last
    // as long as the job, and the job as long as this process in it.
    unsafe {
        let Ok(job) = CreateJobObjectW(None, PCWSTR::null()) else {
            return false;
        };
        SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            (&raw const limits).cast(),
            size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )
        .and_then(|()| AssignProcessToJobObject(job, GetCurrentProcess()))
        .is_ok()
    }
}

/// Closes it.
struct Open(HANDLE);

// SAFETY: the number of a kernel object, good on every thread.
unsafe impl Send for Open {}

impl Drop for Open {
    fn drop(&mut self) {
        // SAFETY: a handle that somebody here opened, once.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// What the list of all processes says about one of them.
fn listed(process: u32) -> Option<PROCESSENTRY32W> {
    // SAFETY: a list of all processes, closed at the end; `one` says its own size, and is read only after success.
    unsafe {
        let list = Open(CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).ok()?);
        let mut one = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        Process32FirstW(list.0, &raw mut one).ok()?;
        while one.th32ProcessID != process {
            Process32NextW(list.0, &raw mut one).ok()?;
        }
        Some(one)
    }
}

fn born(process: HANDLE) -> Option<u64> {
    let mut times = [FILETIME::default(); 4];
    let [made, ended, kernel, user] = &mut times;
    // SAFETY: an open process, and four places for times.
    unsafe { GetProcessTimes(process, made, ended, kernel, user) }.ok()?;
    Some(u64::from(made.dwHighDateTime) << 32 | u64::from(made.dwLowDateTime))
}

/// Whether the process with this number may have been there at `then`. The table of connections names the process that
/// made the connection; if that one is gone, its number can belong to a program that has nothing to do with it.
fn was_there(process: u32, then: SystemTime) -> bool {
    // SAFETY: opens by number, only to ask.
    match unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, process) } {
        Ok(p) => born(Open(p).0).is_some_and(|b| who::before(b, then)),
        // A program with higher rights, for example an SSH server: Windows doesn't say. Its name is only a hint.
        Err(e) => e.code() == E_ACCESSDENIED,
    }
}

/// The file name of the program that has the end `at` of a connection on this computer, as it calls itself. `then`: when
/// the connection was there already.
pub fn program_at(at: SocketAddr, then: SystemTime) -> Option<String> {
    const IPV4: u32 = 2;
    const MOST: usize = 1 + who::ROWS * who::COLUMNS;
    let SocketAddr::V4(at) = at else { return None };
    let mut table = vec![0u32; 4096];
    // The table can grow between two calls.
    for _ in 0..4 {
        let mut bytes = u32::try_from(size_of_val(table.as_slice())).ok()?;
        // SAFETY: the table and its size in bytes; Windows writes no more than that, and the size it needs.
        let error = unsafe {
            GetExtendedTcpTable(
                Some(table.as_mut_ptr().cast()),
                &raw mut bytes,
                false,
                IPV4,
                TCP_TABLE_OWNER_PID_CONNECTIONS,
                0,
            )
        };
        if error == 0 {
            let process = who::owner(&table, at)?;
            let name = listed(process)?.szExeFile;
            if !was_there(process, then) {
                return None;
            }
            let len = name.iter().position(|c| *c == 0).unwrap_or(name.len());
            return Some(String::from_utf16_lossy(&name[..len]));
        }
        let more = (bytes as usize).div_ceil(4) + 1024;
        if error != ERROR_INSUFFICIENT_BUFFER.0 || more > MOST {
            return None;
        }
        table = vec![0; more];
    }
    None
}

/// The process that started this one. `None` when it is gone: its number may belong to somebody else by now, so a
/// "parent" that is younger than this process isn't one.
fn starter(rights: PROCESS_ACCESS_RIGHTS) -> Option<Open> {
    let id = listed(std::process::id())?.th32ParentProcessID;
    let rights = rights | PROCESS_QUERY_LIMITED_INFORMATION;
    // SAFETY: opens by number, to ask and to wait; may fail.
    let up = Open(unsafe { OpenProcess(rights, false, id) }.ok()?);
    // SAFETY: the pseudo handle of this process needs no closing.
    (born(up.0)? <= born(unsafe { GetCurrentProcess() })?).then_some(up)
}

/// Ends this process `after` the one that started it, whatever its threads do then. Until that moment it can put right
/// what it must. `false`: the parent can't be watched, or is gone.
pub fn end_after_parent(after: Duration) -> bool {
    let Some(up) = starter(PROCESS_SYNCHRONIZE) else {
        return false;
    };
    let thread = std::thread::Builder::new().name("parent".into());
    let watch = move || {
        let up = up;
        // SAFETY: an open process; this thread has nothing else to do. Then this process itself: nothing runs after it,
        // no code of a driver's at its end either.
        unsafe {
            WaitForSingleObject(up.0, INFINITE);
            std::thread::sleep(after);
            let _ = TerminateProcess(GetCurrentProcess(), 0);
        }
    };
    thread.spawn(watch).is_ok()
}

/// The program file of the process that started this one, if it is still there.
pub fn parent() -> Option<std::path::PathBuf> {
    use std::os::windows::ffi::OsStringExt;

    let up = starter(PROCESS_QUERY_LIMITED_INFORMATION)?;
    let mut name = [0u16; 1024];
    let mut len = name.len() as u32;
    // SAFETY: the buffer and its length; on success `len` is the length of the name in it.
    unsafe {
        QueryFullProcessImageNameW(
            up.0,
            PROCESS_NAME_WIN32,
            PWSTR(name.as_mut_ptr()),
            &raw mut len,
        )
    }
    .ok()?;
    let name = name.get(..len as usize)?;
    Some(std::ffi::OsString::from_wide(name).into())
}

/// Tests: for so long Desktop Duplication says no, as Windows does now and then.
#[cfg(feature = "test-hooks")]
pub fn refuse_duplication(so_long: Duration) {
    *REFUSED.lock().unwrap_or_else(PoisonError::into_inner) = Some(Instant::now() + so_long);
}

#[cfg(feature = "test-hooks")]
static REFUSED: Mutex<Option<Instant>> = Mutex::new(None);

#[cfg(feature = "test-hooks")]
fn refused() -> bool {
    let until = *REFUSED.lock().unwrap_or_else(PoisonError::into_inner);
    until.is_some_and(|t| Instant::now() < t)
}

// ---- monitors ----

/// The monitors of this session's desktop.
pub fn monitors() -> Vec<Monitor> {
    unsafe extern "system" fn one(
        m: HMONITOR,
        _: HDC,
        _: *mut RECT,
        to: LPARAM,
    ) -> windows::core::BOOL {
        // SAFETY: `to` is the address of `all` below, which outlives the enumeration and is used by nobody else in it.
        let all = unsafe { &mut *(to.0 as *mut Vec<Monitor>) };
        all.extend(monitor(m));
        (all.len() < 64).into()
    }
    let mut all: Vec<Monitor> = Vec::new();
    // SAFETY: see `one`; the call returns only when the enumeration is over.
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(one), LPARAM(&raw mut all as isize));
    }
    all
}

fn monitor(m: HMONITOR) -> Option<Monitor> {
    let (mut found, output) = place(m)?;
    found.device = device(&output);
    Some(found)
}

/// Without its device, and the name of the output it hangs on. Cheap.
fn place(m: HMONITOR) -> Option<(Monitor, [u16; 32])> {
    let mut all = MONITORINFOEXW::default();
    all.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    // SAFETY: `all` is a MONITORINFOEXW, which begins with a MONITORINFO, and says so in its size.
    unsafe { GetMonitorInfoW(m, (&raw mut all).cast::<MONITORINFO>()) }
        .ok()
        .ok()?;
    let info = all.monitorInfo;
    let r = info.rcMonitor;
    let (width, height) = (
        u16::try_from(r.right.checked_sub(r.left)?).ok()?,
        u16::try_from(r.bottom.checked_sub(r.top)?).ok()?,
    );
    let found = Monitor {
        id: m.0 as isize,
        device: String::new(),
        x: r.left,
        y: r.top,
        width,
        height,
        first: info.dwFlags & MONITORINFOF_PRIMARY != 0,
    };
    size_ok(width, height).then_some((found, all.szDevice))
}

/// The paths of the devices that show this output: two of them when one shows the same as the other. Where the system
/// has none, as in a remote session, the name of the output.
fn device(output: &[u16; 32]) -> String {
    fn text(t: &[u16]) -> String {
        String::from_utf16_lossy(&t[..t.iter().position(|c| *c == 0).unwrap_or(t.len())])
    }

    let mut all = Vec::new();
    if output.contains(&0) {
        for n in 0..8 {
            let mut d = DISPLAY_DEVICEW {
                cb: size_of::<DISPLAY_DEVICEW>() as u32,
                ..Default::default()
            };
            // SAFETY: a name that ends with a zero (looked at above), and a structure that says its own size.
            let there = unsafe {
                EnumDisplayDevicesW(
                    PCWSTR(output.as_ptr()),
                    n,
                    &raw mut d,
                    EDD_GET_DEVICE_INTERFACE_NAME,
                )
            };
            if !there.as_bool() {
                break;
            }
            if d.StateFlags.contains(DISPLAY_DEVICE_ACTIVE) {
                all.push(text(&d.DeviceID));
            }
        }
    }
    all.retain(|d| !d.is_empty());
    if all.is_empty() {
        return text(output);
    }
    all.join("\n")
}

// ---- is anybody there ----

static LOCKED: AtomicBool = AtomicBool::new(false);
static ELSEWHERE: AtomicBool = AtomicBool::new(false);
/// When another window came to the front, in the system's milliseconds.
static FRONT_CHANGED: AtomicU32 = AtomicU32::new(0);
/// Changes of the window in front, to tell "never" from "at 0".
static FRONT_CHANGES: AtomicU32 = AtomicU32::new(0);

fn now_ms() -> u32 {
    // The clock of the events' own time stamps.
    // SAFETY: no arguments.
    unsafe { windows::Win32::System::SystemInformation::GetTickCount() }
}

/// Asks the system whether this session is at a screen, and locked.
fn ask_session() {
    let mut buf = PWSTR::null();
    let mut len = 0u32;
    // SAFETY: both pointers are to locals; on success the system gives a buffer that WTSFreeMemory takes back.
    let ok = unsafe {
        WTSQuerySessionInformationW(
            None,
            WTS_CURRENT_SESSION,
            WTSSessionInfoEx,
            &raw mut buf,
            &raw mut len,
        )
    };
    if ok.is_err() || buf.is_null() {
        return;
    }
    if len as usize >= size_of::<WTSINFOEXW>() {
        // SAFETY: the buffer holds a WTSINFOEXW for this class (length checked); level 1 is its only form.
        let info = unsafe { buf.0.cast::<WTSINFOEXW>().read_unaligned() };
        if info.Level == 1 {
            // SAFETY: level 1, see above.
            let one = unsafe { info.Data.WTSInfoExLevel1 };
            LOCKED.store(
                one.SessionFlags == WTS_SESSIONSTATE_LOCK as i32,
                Ordering::SeqCst,
            );
            ELSEWHERE.store(one.SessionState != WTSActive, Ordering::SeqCst);
        }
    }
    // SAFETY: the buffer from above, once.
    unsafe { WTSFreeMemory(buf.0.cast()) };
}

/// Why nobody may look or type now. Lock and session come from [`Watch`], the system's own questions are asked for.
fn away() -> Option<Away> {
    if ELSEWHERE.load(Ordering::SeqCst) {
        return Some(Away::OtherSession);
    }
    if LOCKED.load(Ordering::SeqCst) {
        return Some(Away::Locked);
    }
    // The desktop that has the keyboard now; the secure one isn't ours to open.
    // SAFETY: constants only; a handle that comes back is closed at once.
    match unsafe { OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, DESKTOP_READOBJECTS) } {
        Ok(desk) => {
            // SAFETY: the handle from above, once.
            let _ = unsafe { CloseDesktop(desk) };
            None
        }
        Err(_) => Some(Away::SecureDesktop),
    }
}

/// Listens for lock, unlock, change of session and of the window in front, on a thread of its own that sleeps until the
/// system has something to say. One for the process, before the first [`Screen`] or [`WinDesk`].
pub struct Watch {
    thread: Option<std::thread::JoinHandle<()>>,
    id: u32,
}

impl Watch {
    pub fn start() -> std::io::Result<Watch> {
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let thread = std::thread::Builder::new()
            .name("session-watch".into())
            .stack_size(256 * 1024)
            .spawn(move || watch(&tx))?;
        match rx.recv() {
            Ok(Ok(id)) => Ok(Watch {
                thread: Some(thread),
                id,
            }),
            Ok(Err(e)) => Err(e.into()),
            Err(_) => Err(std::io::ErrorKind::Other.into()),
        }
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        // SAFETY: a thread number and constants. The thread has a queue: it made a window.
        let _ = unsafe { PostThreadMessageW(self.id, WM_QUIT, WPARAM(0), LPARAM(0)) };
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

unsafe extern "system" fn on_message(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_WTSSESSION_CHANGE {
        ask_session();
        // The notice is newer than the answer may be.
        match wp.0 as u32 {
            WTS_SESSION_LOCK => LOCKED.store(true, Ordering::SeqCst),
            WTS_SESSION_UNLOCK => LOCKED.store(false, Ordering::SeqCst),
            _ => {}
        }
        return LRESULT(0);
    }
    // SAFETY: the arguments this procedure was given.
    unsafe { DefWindowProcW(h, msg, wp, lp) }
}

unsafe extern "system" fn on_front(
    _: HWINEVENTHOOK,
    _: u32,
    _: HWND,
    _: i32,
    _: i32,
    _: u32,
    time: u32,
) {
    FRONT_CHANGED.store(time, Ordering::SeqCst);
    FRONT_CHANGES.fetch_add(1, Ordering::SeqCst);
}

fn watch(ready: &std::sync::mpsc::SyncSender<windows::core::Result<u32>>) {
    let class = w!("MyXtermScreenWatch");
    // SAFETY: class and window live on this thread until its end; the procedure is a plain function; the event callback
    // runs on this thread while it takes messages ("out of context": nothing is loaded into other programs).
    unsafe {
        let start = || -> windows::core::Result<(HWND, HWINEVENTHOOK)> {
            let module = GetModuleHandleW(None)?;
            RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(on_message),
                hInstance: module.into(),
                lpszClassName: class,
                ..Default::default()
            });
            let window = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                class,
                None,
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                Some(module.into()),
                None,
            )?;
            WTSRegisterSessionNotification(window, NOTIFY_FOR_THIS_SESSION)?;
            let event = SetWinEventHook(
                EVENT_SYSTEM_FOREGROUND,
                EVENT_SYSTEM_FOREGROUND,
                None,
                Some(on_front),
                0,
                0,
                WINEVENT_OUTOFCONTEXT,
            );
            // Without it nobody says that one of our windows came to the front. The window goes with this thread.
            if event.is_invalid() {
                return Err(E_FAIL.into());
            }
            Ok((window, event))
        };
        let (window, event) = match start() {
            Ok(v) => v,
            Err(e) => {
                let _ = ready.send(Err(e));
                return;
            }
        };
        // Asked after the notices are on, so nothing falls in between.
        ask_session();
        let _ = ready.send(Ok(GetCurrentThreadId()));
        let mut msg = MSG::default();
        while GetMessageW(&raw mut msg, None, 0, 0).0 > 0 {
            DispatchMessageW(&raw const msg);
        }
        let _ = UnhookWinEvent(event);
        let _ = WTSUnRegisterSessionNotification(window);
        let _ = DestroyWindow(window);
    }
}

// ---- the picture ----

/// One monitor's picture. Belongs to the thread that made it.
pub struct Screen {
    monitor: Monitor,
    /// Whether Desktop Duplication is tried before GDI.
    duplication: bool,
    way: Way,
    /// The answer before was "away": the next one is asked for after a rest.
    was_away: bool,
}

enum Way {
    /// To be opened.
    Closed,
    Copy(Box<Copied>),
    /// Until this time, when Desktop Duplication is only refused for now.
    Gdi(Box<Gdi>, Option<Instant>),
}

/// Between two questions which device a monitor is, while GDI copies. Its number, place and size are asked each time.
const DEVICE: Duration = Duration::from_millis(250);
/// GDI costs more. So long until the better way is tried again.
const AGAIN: Duration = Duration::from_secs(3);

impl Screen {
    /// By GDI, always. It costs more than Desktop Duplication, but that was never watched on a real graphics card.
    pub fn new(monitor: Monitor) -> Screen {
        Screen {
            monitor,
            duplication: false,
            way: Way::Closed,
            was_away: false,
        }
    }

    /// Desktop Duplication, and GDI where that doesn't work. Only for trials (`examples/screen_probe.rs`): to be used by
    /// the helper when it has been watched on a real graphics card.
    pub fn with_duplication(monitor: Monitor) -> Screen {
        Screen {
            duplication: true,
            ..Screen::new(monitor)
        }
    }

    pub fn size(&self) -> (u16, u16) {
        (self.monitor.width, self.monitor.height)
    }

    /// How the picture is taken now.
    pub fn way(&self) -> &'static str {
        match self.way {
            Way::Closed => "none",
            Way::Copy(_) => "desktop duplication",
            Way::Gdi(..) => "gdi",
        }
    }

    fn open(&mut self) -> Result<(), Away> {
        if monitor(HMONITOR(self.monitor.id as *mut c_void)).as_ref() != Some(&self.monitor) {
            return Err(Away::Changed);
        }
        let mut until = None;
        if self.duplication {
            match Copied::open(&self.monitor) {
                Ok(Some(c)) => {
                    self.way = Way::Copy(Box::new(c));
                    return Ok(());
                }
                // On the secure desktop; but also for some seconds on a screen that was off for long, where nothing
                // is asked and GDI works.
                Err(e) if e.code() == E_ACCESSDENIED => match away() {
                    Some(why) => return Err(why),
                    None => until = Some(Instant::now() + AGAIN),
                },
                Err(e) if e.code() == DXGI_ERROR_SESSION_DISCONNECTED => {
                    return Err(Away::OtherSession);
                }
                // Not this graphics chip, too many programs, a turned monitor.
                Ok(None) | Err(_) => {}
            }
        }
        self.way = Way::Gdi(Box::new(Gdi::open(&self.monitor)?), until);
        Ok(())
    }
}

impl Source for Screen {
    fn next(&mut self, wait: Duration, into: &mut Picture) -> Result<bool, Away> {
        into.nothing_new();
        if std::mem::take(&mut self.was_away) {
            std::thread::sleep(wait.min(Duration::from_millis(500)));
        }
        let r = if into.board.size() != (self.monitor.width, self.monitor.height) {
            Err(Away::Changed)
        } else if let Some(away) = away() {
            // Nothing of the graphics driver is held while there is nothing to see.
            self.way = Way::Closed;
            Err(away)
        } else {
            self.look(wait, into)
        };
        self.was_away = r.is_err();
        r.map(|()| into.is_new())
    }
}

impl Screen {
    fn look(&mut self, wait: Duration, into: &mut Picture) -> Result<(), Away> {
        if matches!(self.way, Way::Gdi(_, Some(until)) if Instant::now() >= until) {
            self.way = Way::Closed;
        }
        if matches!(self.way, Way::Closed) {
            self.open()?;
        }
        match &mut self.way {
            Way::Copy(c) => match c.next(wait, into) {
                Ok(()) => Ok(()),
                Err(e) if e.code() == DXGI_ERROR_ACCESS_LOST => {
                    // Another mode, another desktop, a full-screen program: opened again by the next call, not in a
                    // tight loop.
                    self.way = Way::Closed;
                    std::thread::sleep(Duration::from_millis(30));
                    Ok(())
                }
                Err(e) => {
                    self.way = Way::Closed;
                    Err(Away::Failed(e.code().0))
                }
            },
            Way::Gdi(g, _) => {
                let r = g.next(wait, into, &self.monitor);
                if let Err(e) = &r {
                    let changed = e.code() == DXGI_ERROR_ACCESS_LOST;
                    self.way = Way::Closed;
                    return Err(away().unwrap_or(if changed {
                        Away::Changed
                    } else {
                        Away::Failed(0)
                    }));
                }
                Ok(())
            }
            Way::Closed => Err(Away::Failed(0)),
        }
    }
}

/// Desktop Duplication: the system says what moved and what changed; only that is copied out of the graphics memory.
struct Copied {
    context: ID3D11DeviceContext,
    copy: IDXGIOutputDuplication,
    /// Readable by the processor. Only what changed is brought up to date in it.
    staging: ID3D11Texture2D,
    fresh: bool,
    moves: Vec<DXGI_OUTDUPL_MOVE_RECT>,
    dirty: Vec<RECT>,
    changed: Vec<Rect>,
    shape: Vec<u8>,
}

/// Gives the frame back.
struct Frame<'a>(&'a IDXGIOutputDuplication);

impl Drop for Frame<'_> {
    fn drop(&mut self) {
        // SAFETY: a frame was acquired from this duplication and not yet released.
        let _ = unsafe { self.0.ReleaseFrame() };
    }
}

/// The staging picture in the processor's reach.
struct Mapped<'a> {
    context: &'a ID3D11DeviceContext,
    texture: &'a ID3D11Texture2D,
    map: D3D11_MAPPED_SUBRESOURCE,
}

impl<'a> Mapped<'a> {
    fn new(
        context: &'a ID3D11DeviceContext,
        texture: &'a ID3D11Texture2D,
    ) -> windows::core::Result<Mapped<'a>> {
        let mut map = D3D11_MAPPED_SUBRESOURCE::default();
        // SAFETY: a staging texture made for reading; `map` is filled on success.
        unsafe { context.Map(texture, 0, D3D11_MAP_READ, 0, Some(&raw mut map))? };
        Ok(Mapped {
            context,
            texture,
            map,
        })
    }

    fn view(&self, width: u16, height: u16) -> Option<View<'_>> {
        let stride = self.map.RowPitch as usize;
        let len = stride
            .checked_mul(usize::from(height).checked_sub(1)?)?
            .checked_add(usize::from(width) * 4)?;
        if self.map.pData.is_null() || stride < usize::from(width) * 4 {
            return None;
        }
        // SAFETY: the texture is `width` x `height` pixels of 4 bytes, its rows `RowPitch` apart, mapped until `self`
        // is dropped, and nobody writes to it meanwhile.
        let bytes = unsafe { std::slice::from_raw_parts(self.map.pData.cast::<u8>(), len) };
        View::new(width, height, stride, bytes)
    }
}

impl Drop for Mapped<'_> {
    fn drop(&mut self) {
        // SAFETY: mapped in `new`, once.
        unsafe { self.context.Unmap(self.texture, 0) };
    }
}

fn rect(r: &RECT, width: u16, height: u16) -> Rect {
    Rect::from_corners((r.left, r.top, r.right, r.bottom), width, height)
}

impl Copied {
    /// `None` when this monitor can't be duplicated as it is (turned).
    fn open(m: &Monitor) -> windows::core::Result<Option<Copied>> {
        #[cfg(feature = "test-hooks")]
        if refused() {
            return Err(E_ACCESSDENIED.into());
        }
        // SAFETY: calls with constants and with interfaces that this function holds; out pointers are locals that are
        // looked at only after success.
        unsafe {
            let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
            for a in 0.. {
                let Ok(adapter) = factory.EnumAdapters1(a) else {
                    return Ok(None);
                };
                for o in 0.. {
                    let Ok(output) = adapter.EnumOutputs(o) else {
                        break;
                    };
                    let desc = output.GetDesc()?;
                    if desc.Monitor.0 as isize != m.id {
                        continue;
                    }
                    if ![DXGI_MODE_ROTATION_IDENTITY, DXGI_MODE_ROTATION_UNSPECIFIED]
                        .contains(&desc.Rotation)
                    {
                        return Ok(None);
                    }
                    let adapter: IDXGIAdapter = adapter.cast()?;
                    let (mut device, mut context) = (None, None);
                    D3D11CreateDevice(
                        &adapter,
                        D3D_DRIVER_TYPE_UNKNOWN,
                        HMODULE::default(),
                        D3D11_CREATE_DEVICE_FLAG(0),
                        None,
                        D3D11_SDK_VERSION,
                        Some(&raw mut device),
                        None,
                        Some(&raw mut context),
                    )?;
                    let (Some(device), Some(context)): (Option<ID3D11Device>, _) =
                        (device, context)
                    else {
                        return Ok(None);
                    };
                    let copy = output.cast::<IDXGIOutput1>()?.DuplicateOutput(&device)?;
                    let mode = copy.GetDesc().ModeDesc;
                    if (mode.Width, mode.Height) != (m.width.into(), m.height.into()) {
                        return Ok(None);
                    }
                    let desc = D3D11_TEXTURE2D_DESC {
                        Width: m.width.into(),
                        Height: m.height.into(),
                        MipLevels: 1,
                        ArraySize: 1,
                        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                        SampleDesc: DXGI_SAMPLE_DESC {
                            Count: 1,
                            Quality: 0,
                        },
                        Usage: D3D11_USAGE_STAGING,
                        BindFlags: 0,
                        CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                        MiscFlags: 0,
                    };
                    let mut staging = None;
                    device.CreateTexture2D(&raw const desc, None, Some(&raw mut staging))?;
                    return Ok(staging.map(|staging| Copied {
                        context,
                        copy,
                        staging,
                        fresh: true,
                        moves: vec![DXGI_OUTDUPL_MOVE_RECT::default(); MAX_MOVES],
                        dirty: vec![RECT::default(); MAX_DIRTY],
                        changed: Vec::with_capacity(MAX_DIRTY + MAX_MOVES),
                        shape: Vec::new(),
                    }));
                }
            }
        }
        Ok(None)
    }

    fn next(&mut self, wait: Duration, into: &mut Picture) -> windows::core::Result<()> {
        let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut resource: Option<IDXGIResource> = None;
        let ms = u32::try_from(wait.as_millis()).unwrap_or(1000);
        // SAFETY: both out pointers are locals.
        match unsafe {
            self.copy
                .AcquireNextFrame(ms, &raw mut info, &raw mut resource)
        } {
            Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => return Ok(()),
            r => r?,
        }
        let copy = self.copy.clone();
        let _frame = Frame(&copy);
        if info.PointerShapeBufferSize > 0 {
            self.shape(info.PointerShapeBufferSize, into);
        }
        if info.LastMouseUpdateTime != 0 {
            let p = info.PointerPosition;
            // The system says where the picture's corner is.
            let (hx, hy) = into.pointer.as_ref().map_or((0, 0), Pointer::hot);
            into.at = p.Visible.as_bool().then(|| {
                (
                    p.Position.x.saturating_add(hx.into()),
                    p.Position.y.saturating_add(hy.into()),
                )
            });
            into.pointed = true;
        }
        if let Some(r) = resource
            && (info.LastPresentTime != 0 || self.fresh)
        {
            self.pixels(&r.cast()?, into)?;
            self.fresh = false;
        }
        Ok(())
    }

    /// Fills `changed` and moves what moved. Without a list everything may have changed.
    fn lists(&mut self, into: &mut Picture) {
        let (w, h) = into.board.size();
        self.changed.clear();
        let (mut moves, mut dirty) = (0u32, 0u32);
        // SAFETY: each buffer with its own length in bytes; the call writes at most that and says how much it was.
        let ok = !self.fresh
            && unsafe {
                self.copy
                    .GetFrameMoveRects(
                        size_of_val(self.moves.as_slice()) as u32,
                        self.moves.as_mut_ptr(),
                        &raw mut moves,
                    )
                    .is_ok()
                    && self
                        .copy
                        .GetFrameDirtyRects(
                            size_of_val(self.dirty.as_slice()) as u32,
                            self.dirty.as_mut_ptr(),
                            &raw mut dirty,
                        )
                        .is_ok()
            };
        if !ok {
            self.changed.push(Rect::new(0, 0, w, h));
            return;
        }
        let moves = moves as usize / size_of::<DXGI_OUTDUPL_MOVE_RECT>();
        let dirty = dirty as usize / size_of::<RECT>();
        for m in self.moves.iter().take(moves) {
            let to = rect(&m.DestinationRect, w, h);
            let one = u16::try_from(m.SourcePoint.x)
                .ok()
                .zip(u16::try_from(m.SourcePoint.y).ok())
                .map(|(x, y)| Move { x, y, to });
            match one {
                // A rectangle that was cut at the edge has lost its source.
                Some(m2)
                    if i64::from(to.width)
                        == i64::from(m.DestinationRect.right)
                            - i64::from(m.DestinationRect.left)
                        && i64::from(to.height)
                            == i64::from(m.DestinationRect.bottom)
                                - i64::from(m.DestinationRect.top)
                        && into.board.moved(&m2) =>
                {
                    into.moves.push(m2);
                }
                _ => self.changed.push(to),
            }
        }
        for r in self.dirty.iter().take(dirty) {
            self.changed.push(rect(r, w, h));
        }
    }

    fn pixels(
        &mut self,
        screen: &ID3D11Texture2D,
        into: &mut Picture,
    ) -> windows::core::Result<()> {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        // SAFETY: fills a local.
        unsafe { screen.GetDesc(&raw mut desc) };
        let (w, h) = into.board.size();
        // The graphics driver doesn't check it: a copy between two sizes reads or writes beside the picture.
        if (desc.Width, desc.Height, desc.Format)
            != (w.into(), h.into(), DXGI_FORMAT_B8G8R8A8_UNORM)
        {
            return Err(DXGI_ERROR_ACCESS_LOST.into());
        }
        self.lists(into);
        self.changed.retain(|r| !r.is_empty());
        for r in &self.changed {
            let (right, bottom) = r.ends();
            let area = D3D11_BOX {
                left: r.x.into(),
                top: r.y.into(),
                front: 0,
                right,
                bottom,
                back: 1,
            };
            // SAFETY: the same size and format on both sides, `area` inside it (cut by `rect`).
            unsafe {
                self.context.CopySubresourceRegion(
                    &self.staging,
                    0,
                    r.x.into(),
                    r.y.into(),
                    0,
                    screen,
                    0,
                    Some(&raw const area),
                );
            }
        }
        if self.changed.is_empty() {
            return Ok(());
        }
        let map = Mapped::new(&self.context, &self.staging)?;
        let (w, h) = into.board.size();
        if let Some(view) = map.view(w, h) {
            into.board.take(&view, &self.changed, &mut into.damage);
        }
        Ok(())
    }

    fn shape(&mut self, size: u32, into: &mut Picture) {
        let size = (size as usize).min(MAX_SHAPE);
        self.shape.resize(size, 0);
        let mut info = DXGI_OUTDUPL_POINTER_SHAPE_INFO::default();
        let mut need = 0u32;
        // SAFETY: the buffer and its length; the call fails when the shape is longer.
        let ok = unsafe {
            self.copy.GetFramePointerShape(
                size as u32,
                self.shape.as_mut_ptr().cast(),
                &raw mut need,
                &raw mut info,
            )
        };
        if ok.is_err() {
            return;
        }
        let shape = Shape {
            width: info.Width,
            height: info.Height,
            pitch: info.Pitch,
            hot: (info.HotSpot.x, info.HotSpot.y),
            bytes: &self.shape,
        };
        let kind = info.Type as i32;
        let new = if kind == DXGI_OUTDUPL_POINTER_SHAPE_TYPE_COLOR.0 {
            shape.colour()
        } else if kind == DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MASKED_COLOR.0 {
            shape.masked_colour()
        } else if kind == DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MONOCHROME.0 {
            shape.two_masks()
        } else {
            None
        };
        into.pointer = new;
        into.pointed = true;
    }
}

/// The old way: the whole monitor is copied and compared. It must ask; how often depends on whether anything happens.
struct Gdi {
    screen: HDC,
    memory: HDC,
    bitmap: HBITMAP,
    before: HGDIOBJ,
    bits: *const u8,
    x: i32,
    y: i32,
    width: u16,
    height: u16,
    rest: Duration,
    /// When the monitor's device was asked for.
    asked: Instant,
    cursor: HCURSOR,
}

const QUICK: Duration = Duration::from_millis(66);
const SLOW: Duration = Duration::from_millis(500);

fn picture_info(width: i32, height: i32) -> BITMAPINFO {
    BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            // Top row first.
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    }
}

impl Gdi {
    fn open(m: &Monitor) -> Result<Gdi, Away> {
        let info = picture_info(m.width.into(), m.height.into());
        let mut bits: *mut c_void = std::ptr::null_mut();
        // SAFETY: handles made here are kept in the struct at once and given back in `drop`; the bitmap's memory
        // (`bits`) lives as long as the bitmap.
        unsafe {
            let screen = GetDC(None);
            let memory = CreateCompatibleDC(Some(screen));
            let mut gdi = Gdi {
                screen,
                memory,
                bitmap: HBITMAP::default(),
                before: HGDIOBJ::default(),
                bits: std::ptr::null(),
                x: m.x,
                y: m.y,
                width: m.width,
                height: m.height,
                rest: Duration::ZERO,
                asked: Instant::now(),
                cursor: HCURSOR::default(),
            };
            if screen.is_invalid() || memory.is_invalid() {
                return Err(Away::Failed(0));
            }
            gdi.bitmap = CreateDIBSection(
                Some(screen),
                &raw const info,
                DIB_RGB_COLORS,
                &raw mut bits,
                None,
                0,
            )
            .map_err(|e| Away::Failed(e.code().0))?;
            if bits.is_null() {
                return Err(Away::Failed(0));
            }
            gdi.bits = bits.cast();
            gdi.before = SelectObject(memory, gdi.bitmap.into());
            Ok(gdi)
        }
    }

    fn next(
        &mut self,
        wait: Duration,
        into: &mut Picture,
        of: &Monitor,
    ) -> windows::core::Result<()> {
        std::thread::sleep(wait.min(self.rest));
        let (w, h) = (i32::from(self.width), i32::from(self.height));
        // SAFETY: both contexts are ours; the bitmap in `memory` is w x h.
        unsafe {
            BitBlt(
                self.memory,
                0,
                0,
                w,
                h,
                Some(self.screen),
                self.x,
                self.y,
                SRCCOPY,
            )?;
            let _ = windows::Win32::Graphics::Gdi::GdiFlush();
        }
        // This was a place on the desktop. If the monitors were arranged anew it may belong to another one by now, and
        // nobody gave that one: what was copied is dropped.
        let now = HMONITOR(of.id as *mut c_void);
        let still = if self.asked.elapsed() >= DEVICE {
            self.asked = Instant::now();
            monitor(now).as_ref() == Some(of)
        } else {
            place(now).is_some_and(|(m, _)| of.lies(&m, true))
        };
        if !still {
            return Err(DXGI_ERROR_ACCESS_LOST.into());
        }
        let stride = usize::from(self.width) * 4;
        // SAFETY: the bitmap's own memory: rows of 4 bytes for each pixel, without gaps; GDI is done with it (flushed)
        // and only this thread draws into it.
        let bytes =
            unsafe { std::slice::from_raw_parts(self.bits, stride * usize::from(self.height)) };
        if let Some(view) = View::new(self.width, self.height, stride, bytes) {
            let whole = Rect::new(0, 0, self.width, self.height);
            into.board.take(&view, &[whole], &mut into.damage);
        }
        self.pointer(into);
        self.rest = if into.is_new() {
            QUICK
        } else {
            (self.rest.max(QUICK) * 5 / 4).min(SLOW)
        };
        Ok(())
    }

    fn pointer(&mut self, into: &mut Picture) {
        let mut info = CURSORINFO {
            cbSize: size_of::<CURSORINFO>() as u32,
            ..Default::default()
        };
        // SAFETY: `info` says its own size.
        if unsafe { GetCursorInfo(&raw mut info) }.is_err() {
            return;
        }
        let at = (info.flags == CURSOR_SHOWING).then(|| {
            (
                info.ptScreenPos.x.saturating_sub(self.x),
                info.ptScreenPos.y.saturating_sub(self.y),
            )
        });
        if at.is_some() && info.hCursor != self.cursor {
            self.cursor = info.hCursor;
            into.pointer = icon(self.screen, info.hCursor);
            into.pointed = true;
        }
        if at != into.at {
            into.at = at;
            into.pointed = true;
        }
    }
}

impl Drop for Gdi {
    fn drop(&mut self) {
        // SAFETY: what `open` made, each once; the bitmap is taken out of the context before it is deleted.
        unsafe {
            if !self.before.is_invalid() {
                SelectObject(self.memory, self.before);
            }
            if !self.bitmap.is_invalid() {
                let _ = DeleteObject(self.bitmap.into());
            }
            if !self.memory.is_invalid() {
                let _ = DeleteDC(self.memory);
            }
            if !self.screen.is_invalid() {
                ReleaseDC(None, self.screen);
            }
        }
    }
}

/// A bitmap that is deleted at the end.
struct Bitmap(HBITMAP);

impl Bitmap {
    /// Its pixels as blue, green, red, anything; and its size.
    fn read(&self, dc: HDC) -> Option<(u32, u32, Vec<u8>)> {
        let mut b = BITMAP::default();
        // SAFETY: a BITMAP and its size.
        let n = unsafe {
            GetObjectW(
                self.0.into(),
                size_of::<BITMAP>() as i32,
                Some((&raw mut b).cast()),
            )
        };
        let (w, h) = (
            u32::try_from(b.bmWidth).ok()?,
            u32::try_from(b.bmHeight).ok()?,
        );
        // Two masks lie one below the other.
        if n == 0 || !(1..=256).contains(&w) || !(1..=512).contains(&h) {
            return None;
        }
        let mut bytes = vec![0u8; w as usize * h as usize * 4];
        let mut info = picture_info(b.bmWidth, b.bmHeight);
        // SAFETY: `bytes` holds w x h pixels of 4 bytes, as `info` asks for.
        let lines = unsafe {
            GetDIBits(
                dc,
                self.0,
                0,
                h,
                Some(bytes.as_mut_ptr().cast()),
                &raw mut info,
                DIB_RGB_COLORS,
            )
        };
        (lines == b.bmHeight).then_some((w, h, bytes))
    }
}

impl Drop for Bitmap {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: a bitmap that GetIconInfo gave us, once.
            let _ = unsafe { DeleteObject(self.0.into()) };
        }
    }
}

fn icon(dc: HDC, cursor: HCURSOR) -> Option<Pointer> {
    let mut info = ICONINFO::default();
    // SAFETY: a handle of the system's; if it is gone the call fails. Both bitmaps are ours then.
    unsafe { GetIconInfo(HICON(cursor.0), &raw mut info) }.ok()?;
    let (mask, colour) = (Bitmap(info.hbmMask), Bitmap(info.hbmColor));
    let hot = (info.xHotspot as i32, info.yHotspot as i32);
    let (mw, mh, mask) = mask.read(dc)?;
    let shape = |width, height, bytes| Shape {
        width,
        height,
        pitch: width * 4,
        hot,
        bytes,
    };
    if colour.0.is_invalid() {
        let (height, out) = crate::one_mask(mw, mh, &mask)?;
        return shape(mw, height, &out).masked_colour();
    }
    let (w, h, mut pixels) = colour.read(dc)?;
    if (w, h) != (mw, mh) {
        return None;
    }
    if pixels.chunks(4).all(|p| p[3] == 0) {
        // An old colour pointer without transparency: the mask says what to keep of the screen.
        for (p, m) in pixels.chunks_mut(4).zip(mask.chunks(4)) {
            p[3] = m[0];
        }
        return shape(w, h, &pixels).masked_colour();
    }
    shape(w, h, &pixels).colour()
}

// ---- keys and mouse ----

/// The windows of MyXterm: all of these processes, and single windows of others (a web view, the X server's). Told by
/// the app, by number and never by name, and kept up to date while a guest has control.
#[derive(Clone, Default)]
pub struct Ours(Arc<Mutex<(Vec<u32>, Vec<isize>)>>);

impl Ours {
    pub fn set(&self, processes: Vec<u32>, windows: Vec<isize>) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = (processes, windows);
    }

    fn has(&self, process: u32, window: HWND) -> bool {
        let ours = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        ours.0.contains(&process) || ours.1.contains(&(window.0 as isize))
    }

    /// Whether the window at a place is one of ours. Waits for no window.
    pub(crate) fn at(&self, p: POINT) -> bool {
        // SAFETY: a place.
        whose(unsafe { WindowFromPoint(p) }, self).is_some_and(|(_, ours)| ours)
    }
}

/// The process of a window, and whether it, or one it belongs to, is ours. `None`: there is no such window.
fn whose(window: HWND, ours: &Ours) -> Option<(u32, bool)> {
    let mut process = 0;
    // SAFETY: window numbers may be stale: then the calls give nothing, and `process` stays 0.
    let family = unsafe {
        GetWindowThreadProcessId(window, Some(&raw mut process));
        [
            window,
            GetAncestor(window, GA_ROOT),
            GetAncestor(window, GA_ROOTOWNER),
        ]
    };
    let one = |w: HWND| {
        let mut p = 0;
        // SAFETY: as above.
        unsafe { GetWindowThreadProcessId(w, Some(&raw mut p)) };
        ours.has(p, w)
    };
    (process != 0).then(|| (process, family.into_iter().any(one)))
}

/// [`Desk`] through `SendInput`.
pub struct WinDesk {
    ours: Ours,
    /// Tests: every other process counts as ours.
    pub(crate) only: Option<u32>,
    own_level: u32,
    /// Who lets the person go first. `None`: a hand that only lets go, or a test.
    pub(crate) watch: Option<Watched>,
}

/// How high a process stands: the last number of its integrity level. `None` when it may not be asked.
fn level(process: HANDLE) -> Option<u32> {
    let mut token = HANDLE::default();
    // SAFETY: an open process; the token is closed below.
    unsafe { OpenProcessToken(process, TOKEN_QUERY, &raw mut token) }.ok()?;
    // Room for the label and its SID, aligned for the pointer in it.
    let mut buf = [0usize; 16];
    let mut len = 0u32;
    // SAFETY: the buffer and its length in bytes. On success it starts with a TOKEN_MANDATORY_LABEL whose SID lies in
    // the same buffer, so it can be read while `buf` lives.
    unsafe {
        let ok = GetTokenInformation(
            token,
            TokenIntegrityLevel,
            Some(buf.as_mut_ptr().cast()),
            size_of_val(&buf) as u32,
            &raw mut len,
        );
        let _ = CloseHandle(token);
        ok.ok()?;
        let sid = (*buf.as_ptr().cast::<TOKEN_MANDATORY_LABEL>()).Label.Sid;
        let last = (*GetSidSubAuthorityCount(sid)).checked_sub(1)?;
        Some(*GetSidSubAuthority(sid, last.into()))
    }
}

impl WinDesk {
    pub fn new(ours: Ours) -> WinDesk {
        // SAFETY: the pseudo handle of this process needs no closing.
        let own_level = level(unsafe { GetCurrentProcess() }).unwrap_or(0);
        WinDesk {
            ours,
            only: None,
            own_level,
            watch: None,
        }
    }

    /// For a guest. `wake` is called, on another thread, when the person does something the caller should ask about.
    /// `None`: the system doesn't let us look out for the person, so no guest gets control.
    pub fn for_guest(ours: Ours, wake: impl Fn() + Send + Sync + 'static) -> Option<WinDesk> {
        let watch = Watched::start(ours.clone(), Arc::new(wake))?;
        Some(WinDesk {
            watch: Some(watch),
            ..WinDesk::new(ours)
        })
    }

    /// For tests on a computer that others use: no event reaches a window of another process than `process`.
    pub fn only_into(process: u32) -> WinDesk {
        WinDesk {
            only: Some(process),
            ..WinDesk::new(Ours::default())
        }
    }

    fn window(&self, window: HWND) -> Meets {
        if window.is_invalid() {
            // Between two windows.
            return Meets::Resting;
        }
        let Some((process, ours)) = whose(window, &self.ours) else {
            return Meets::Resting;
        };
        if self.only.is_some_and(|only| only != process) || ours {
            return Meets::Ours;
        }
        // SAFETY: asks for the least; the handle is closed at once.
        let theirs = unsafe {
            OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, process)
                .ok()
                .and_then(|h| {
                    let l = level(h);
                    let _ = CloseHandle(h);
                    l
                })
        };
        match theirs {
            Some(l) if l <= self.own_level => Meets::Free,
            _ => Meets::Higher,
        }
    }

    fn send(&self, inputs: &[INPUT]) -> bool {
        // SAFETY: whole INPUTs, and their size.
        let n = unsafe { SendInput(inputs, size_of::<INPUT>() as i32) };
        n as usize == inputs.len()
    }

    /// The same for a press: whoever looks out for the person must have seen it.
    fn press(&mut self, inputs: &[INPUT]) -> bool {
        let Some(w) = &self.watch else {
            return self.send(inputs);
        };
        let seen = w.seen();
        let all: Vec<INPUT> = inputs.iter().copied().chain(probes()).collect();
        let ok = self.send(&all);
        if let Some(w) = &mut self.watch {
            w.must_be(seen + all.len() as u64);
        }
        ok
    }

    fn mouse(&self, dx: i32, dy: i32, data: i32, flags: MOUSE_EVENT_FLAGS) -> bool {
        self.send(&[mouse(flags, dx, dy, data, GUEST)])
    }
}

/// The layout of the window in front, which is the one that will get the key.
fn layout() -> HKL {
    // SAFETY: numbers only; a stale window gives thread 0, which is this one.
    unsafe { GetKeyboardLayout(GetWindowThreadProcessId(GetForegroundWindow(), None)) }
}

fn scan(code: u8, layout: HKL) -> u32 {
    // SAFETY: numbers only.
    unsafe { MapVirtualKeyExW(code.into(), MAPVK_VK_TO_VSC, Some(layout)) }
}

impl Layout for WinDesk {
    fn place(&self, ch: char) -> Option<(u8, u8)> {
        let unit = u16::try_from(u32::from(ch)).ok()?;
        let layout = layout();
        // SAFETY: numbers only.
        let found = unsafe { VkKeyScanExW(unit, layout) };
        let [state, code] = found.to_be_bytes();
        if found == -1 || state > 7 {
            return None;
        }
        // Ask back what the key makes: a dead key, or one that a Kana or other lock changes, is no place.
        let mut held = [0u8; 256];
        for (bit, key) in [(1, 0x10), (2, 0x11), (4, 0x12)] {
            if state & bit != 0 {
                held[key] = 0x80;
            }
        }
        let mut made = [0u16; 8];
        // SAFETY: arrays of the sizes the binding asks for; flag 4 leaves the keyboard's own state alone.
        let n = unsafe {
            ToUnicodeEx(
                code.into(),
                scan(code, layout),
                &held,
                &mut made,
                4,
                Some(layout),
            )
        };
        (n == 1 && made[0] == unit).then_some((code, state))
    }

    fn caps_lock(&self) -> bool {
        // SAFETY: a number only.
        unsafe { GetKeyState(VK_CAPITAL.0.into()) & 1 != 0 }
    }
}

impl Desk for WinDesk {
    fn front(&mut self) -> Meets {
        if away().is_some() {
            return Meets::Away;
        }
        let rested = now_ms().wrapping_sub(FRONT_CHANGED.load(Ordering::SeqCst)) >= REST_MS;
        if FRONT_CHANGES.load(Ordering::SeqCst) != 0 && !rested {
            return Meets::Resting;
        }
        // SAFETY: no arguments.
        self.window(unsafe { GetForegroundWindow() })
    }

    fn under_pointer(&mut self) -> Meets {
        let mut p = POINT::default();
        // SAFETY: a local.
        if unsafe { GetCursorPos(&raw mut p) }.is_err() {
            return Meets::Away;
        }
        self.at(p.x, p.y)
    }

    fn at(&mut self, x: i32, y: i32) -> Meets {
        if away().is_some() {
            return Meets::Away;
        }
        // SAFETY: a place.
        self.window(unsafe { WindowFromPoint(POINT { x, y }) })
    }

    fn strokes(&mut self, strokes: &[Stroke]) -> bool {
        let layout = layout();
        let mut inputs = Vec::with_capacity(strokes.len() * 2);
        let mut push = |code: u16, scan: u32, flags| {
            inputs.push(INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: VIRTUAL_KEY(code),
                        wScan: u16::try_from(scan).unwrap_or(0),
                        dwFlags: flags,
                        time: 0,
                        dwExtraInfo: GUEST,
                    },
                },
            });
        };
        for s in strokes {
            match *s {
                Stroke::Key(k, down) => {
                    let mut flags = Default::default();
                    if k.extended {
                        flags |= KEYEVENTF_EXTENDEDKEY;
                    }
                    if !down {
                        flags |= KEYEVENTF_KEYUP;
                    }
                    push(k.code.into(), scan(k.code, layout), flags);
                }
                Stroke::Text(ch) => {
                    for unit in ch.encode_utf16(&mut [0; 2]) {
                        push(0, u32::from(*unit), KEYEVENTF_UNICODE);
                        push(0, u32::from(*unit), KEYEVENTF_UNICODE | KEYEVENTF_KEYUP);
                    }
                }
            }
        }
        match strokes.iter().any(|s| matches!(s, Stroke::Key(_, true))) {
            true => self.press(&inputs),
            false => self.send(&inputs),
        }
    }

    fn move_to(&mut self, x: i32, y: i32) -> bool {
        // SAFETY: numbers only.
        let metric = |i| unsafe { GetSystemMetrics(i) };
        // The system computes place = value * size / 65536, rounded down; so the value is rounded up.
        let value = |at: i32, from: i32, size: i32| {
            let (at, size) = (i64::from(at) - i64::from(from), i64::from(size.max(1)));
            i32::try_from((at.clamp(0, size - 1) * 65536 + size - 1) / size).unwrap_or(0)
        };
        self.mouse(
            value(x, metric(SM_XVIRTUALSCREEN), metric(SM_CXVIRTUALSCREEN)),
            value(y, metric(SM_YVIRTUALSCREEN), metric(SM_CYVIRTUALSCREEN)),
            0,
            MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
        )
    }

    fn button(&mut self, button: Button, down: bool) -> bool {
        // SAFETY: a number only. The system swaps what we send, for left-handed people; the guest has swapped already.
        let swapped = unsafe { GetSystemMetrics(SM_SWAPBUTTON) } != 0;
        let flags = match (button, swapped, down) {
            (Button::Left, false, true) | (Button::Right, true, true) => MOUSEEVENTF_LEFTDOWN,
            (Button::Left, false, false) | (Button::Right, true, false) => MOUSEEVENTF_LEFTUP,
            (Button::Right, false, true) | (Button::Left, true, true) => MOUSEEVENTF_RIGHTDOWN,
            (Button::Right, false, false) | (Button::Left, true, false) => MOUSEEVENTF_RIGHTUP,
            (Button::Middle, _, true) => MOUSEEVENTF_MIDDLEDOWN,
            (Button::Middle, _, false) => MOUSEEVENTF_MIDDLEUP,
        };
        // The bit of what the system is told, see `GUEST`.
        let bit = BUTTONS.iter().find(|b| b.1 == flags || b.2 == flags);
        let extra = GUEST | usize::from(bit.map_or(0, |b| b.0));
        let input = [mouse(flags, 0, 0, 0, extra)];
        match down {
            true => self.press(&input),
            false => self.send(&input),
        }
    }

    fn wheel(&mut self, right: i8, down: i8) -> bool {
        (down == 0 || self.mouse(0, 0, -120 * i32::from(down), MOUSEEVENTF_WHEEL))
            && (right == 0 || self.mouse(0, 0, 120 * i32::from(right), MOUSEEVENTF_HWHEEL))
    }

    fn watched(&mut self) -> bool {
        self.watch.as_mut().is_none_or(Watched::looks)
    }

    fn probe(&mut self) -> bool {
        self.press(&[]);
        self.watched()
    }

    fn person(&mut self) -> Person {
        self.watch.as_ref().map(Watched::person).unwrap_or_default()
    }
}
