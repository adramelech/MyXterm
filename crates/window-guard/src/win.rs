//! The calls to Windows.

use crate::{Bar, Look, Told, alone, places};
use std::io;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc};
use windows_sys::Wdk::System::SystemServices::RtlGetVersion;
use windows_sys::Win32::Foundation::{HWND, LPARAM, POINT, RECT};
use windows_sys::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows_sys::Win32::Graphics::Gdi::{
    GetMonitorInfoW, HMONITOR, MONITOR_DEFAULTTONULL, MONITORINFO, MonitorFromWindow,
};
use windows_sys::Win32::System::SystemInformation::OSVERSIONINFOW;
use windows_sys::Win32::System::Threading::{GetCurrentProcessId, GetCurrentThreadId};
use windows_sys::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, IsWindowEnabled};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EVENT_OBJECT_CREATE, EVENT_OBJECT_SHOW, EVENT_SYSTEM_FOREGROUND, EnumWindows, GA_ROOT,
    GWL_EXSTYLE, GetAncestor, GetMessageW, GetWindowDisplayAffinity, GetWindowLongW, GetWindowRect,
    GetWindowThreadProcessId, HWND_TOPMOST, IsIconic, IsWindow, IsWindowVisible, MSG, OBJID_WINDOW,
    PostThreadMessageW, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOOWNERZORDER, SWP_NOSIZE, SWP_NOZORDER,
    SetWindowDisplayAffinity, SetWindowPos, WDA_EXCLUDEFROMCAPTURE, WDA_MONITOR, WDA_NONE,
    WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WM_QUIT, WS_EX_TOPMOST, WindowFromPoint,
};

#[derive(Default)]
struct State {
    over: bool,
    locked: bool,
    bars: Vec<Bar>,
    /// Switched off by us. A window that somebody else switched off stays so.
    off: Vec<isize>,
    another: Option<Arc<Told>>,
    seen: Option<Arc<Told>>,
}

/// The one guard there may be: the system calls back without a word of ours.
static NOW: Mutex<Option<Arc<Mutex<State>>>> = Mutex::new(None);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn h(window: isize) -> HWND {
    window as HWND
}

/// Every top-level window of this process.
fn ours() -> Vec<isize> {
    unsafe extern "system" fn one(w: HWND, to: LPARAM) -> i32 {
        let mut process = 0;
        // SAFETY: asks about a window by number, into a local; `to` is the list below, alive during the call.
        unsafe {
            GetWindowThreadProcessId(w, &raw mut process);
            if process == GetCurrentProcessId() {
                (*(to as *mut Vec<isize>)).push(w as isize);
            }
        }
        1
    }
    let mut all: Vec<isize> = Vec::new();
    // SAFETY: calls `one` for each window before it returns.
    unsafe { EnumWindows(Some(one), &raw mut all as LPARAM) };
    all
}

/// The number of this Windows, whatever compatibility mode the program runs in.
pub fn build() -> Option<u32> {
    let mut v = OSVERSIONINFOW {
        dwOSVersionInfoSize: size_of::<OSVERSIONINFOW>() as u32,
        ..Default::default()
    };
    // SAFETY: writes into the local, whose size is told; kept nowhere. 0 is success.
    (unsafe { RtlGetVersion(&raw mut v) } == 0).then_some(v.dwBuildNumber)
}

/// Takes a window out of every picture. Before Windows 10 2004 it is black there instead, and the page isn't offered.
fn hide(w: isize) -> bool {
    // SAFETY: windows by number; one that is gone is an error, not undefined behaviour.
    unsafe {
        if hidden(w) {
            return true;
        }
        if SetWindowDisplayAffinity(h(w), WDA_EXCLUDEFROMCAPTURE) == 0 {
            SetWindowDisplayAffinity(h(w), WDA_MONITOR);
        }
    }
    hidden(w)
}

fn hidden(w: isize) -> bool {
    let mut how = 0;
    // SAFETY: as in `hide`, into a local.
    unsafe { GetWindowDisplayAffinity(h(w), &raw mut how) != 0 && how != WDA_NONE }
}

fn rect(w: isize) -> Option<RECT> {
    let mut r = RECT::default();
    // SAFETY: as in `hidden`.
    (unsafe { GetWindowRect(h(w), &raw mut r) } != 0).then_some(r)
}

/// On the screen: visible, not minimized, not held back by the system, and with a size.
fn on_screen(w: isize) -> bool {
    let mut cloaked = 0u32;
    // SAFETY: as in `hidden`; the attribute is a u32.
    let seen = unsafe {
        DwmGetWindowAttribute(
            h(w),
            DWMWA_CLOAKED as u32,
            (&raw mut cloaked).cast(),
            size_of::<u32>() as u32,
        );
        IsWindowVisible(h(w)) != 0 && IsIconic(h(w)) == 0
    };
    seen && cloaked == 0 && rect(w).is_some_and(|r| r.right > r.left && r.bottom > r.top)
}

/// The top of its monitor, in the middle, above the others. Its size and who has the keyboard stay as they are.
fn put(bar: &Bar) {
    let mut m = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let Some(r) = rect(bar.window) else {
        return;
    };
    // SAFETY: a monitor by number, into a structure that says its size; then a window of this process.
    unsafe {
        if GetMonitorInfoW(bar.monitor as HMONITOR, &raw mut m) == 0 {
            return;
        }
        let m = m.rcMonitor;
        let x = m.left + (m.right - m.left - (r.right - r.left)) / 2;
        SetWindowPos(
            h(bar.window),
            HWND_TOPMOST,
            x,
            m.top,
            0,
            0,
            SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
        );
    }
}

/// Nothing without a guard.
pub fn hide_new(w: isize) {
    let now = lock(&NOW).clone();
    if let Some(s) = now
        && !lock(&s).over
    {
        hide(w);
    }
}

pub fn stretch(w: isize, by: f32) {
    let Some(r) = rect(w).filter(|_| by.is_finite() && by > 0.0) else {
        return;
    };
    let high = ((r.bottom - r.top) as f32 * by).round().clamp(1.0, 2000.0) as i32;
    // SAFETY: a window of this process; its place, its layer and who has the keyboard stay as they are.
    unsafe {
        SetWindowPos(
            h(w),
            std::ptr::null_mut(),
            0,
            0,
            r.right - r.left,
            high,
            SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
        )
    };
}

fn bar_seen(bar: &Bar) -> bool {
    let w = bar.window;
    let Some(r) = rect(w).filter(|_| on_screen(w)) else {
        return false;
    };
    // SAFETY: as in `hidden`.
    let there = unsafe {
        GetWindowLongW(h(w), GWL_EXSTYLE) as u32 & WS_EX_TOPMOST != 0
            && MonitorFromWindow(h(w), MONITOR_DEFAULTTONULL) as isize == bar.monitor
    };
    there
        && places(r.left, r.top, r.right, r.bottom)
            .iter()
            .all(|&(x, y)| {
                // SAFETY: plain values.
                let top = unsafe { GetAncestor(WindowFromPoint(POINT { x, y }), GA_ROOT) };
                top as isize == w
            })
}

/// Switches a window off, once.
fn off(s: &Mutex<State>, w: isize) {
    {
        let mut s = lock(s);
        // SAFETY: as in `hidden`.
        if s.bars.iter().any(|b| b.window == w)
            || s.off.contains(&w)
            || unsafe { IsWindowEnabled(h(w)) } == 0
        {
            return;
        }
        s.off.push(w);
    }
    // Without the lock: the window's own code runs before this returns.
    // SAFETY: a window of this process.
    unsafe { EnableWindow(h(w), 0) };
}

/// A window of this process was made or shown.
unsafe extern "system" fn came(
    _: HWINEVENTHOOK,
    _: u32,
    w: HWND,
    object: i32,
    child: i32,
    _: u32,
    _: u32,
) {
    // SAFETY: as in `hidden`.
    if object != OBJID_WINDOW || child != 0 || unsafe { GetAncestor(w, GA_ROOT) } != w {
        return;
    }
    let Some(s) = lock(&NOW).clone() else {
        return;
    };
    let (locked, seen) = {
        let s = lock(&s);
        if s.over {
            return;
        }
        // Under the lock, so that nothing is hidden after the guard has gone.
        let seen = !hide(w as isize) && on_screen(w as isize);
        (s.locked, s.seen.clone().filter(|_| seen))
    };
    // Not only at the next look, which may be 2 s away.
    if let Some(seen) = seen {
        seen();
    }
    if locked {
        off(&s, w as isize);
    }
}

/// A window of another process was shown or came to the front.
unsafe extern "system" fn other_came(
    _: HWINEVENTHOOK,
    _: u32,
    w: HWND,
    object: i32,
    child: i32,
    _: u32,
    _: u32,
) {
    // SAFETY: as in `hidden`.
    if object != OBJID_WINDOW || child != 0 || unsafe { GetAncestor(w, GA_ROOT) } != w {
        return;
    }
    let mut process = 0;
    // SAFETY: as in `ours`.
    unsafe { GetWindowThreadProcessId(w, &raw mut process) };
    if process == 0 || process == std::process::id() || !alone::is_another(process) {
        return;
    }
    let told = lock(&NOW).clone().and_then(|s| {
        let s = lock(&s);
        s.another.clone().filter(|_| !s.over)
    });
    if let Some(told) = told {
        told();
    }
}

pub struct Guard {
    state: Arc<Mutex<State>>,
    thread: u32,
}

impl Guard {
    pub fn start(another: Told, seen: Told) -> io::Result<Guard> {
        let state = Arc::new(Mutex::new(State {
            another: Some(Arc::new(another)),
            seen: Some(Arc::new(seen)),
            ..State::default()
        }));
        {
            let mut now = lock(&NOW);
            if now.is_some() {
                return Err(io::ErrorKind::AlreadyExists.into());
            }
            *now = Some(Arc::clone(&state));
        }
        let (tx, rx) = mpsc::sync_channel(1);
        let spawned = std::thread::Builder::new()
            .name("window-guard".into())
            .spawn(move || {
                // SAFETY: hooks out of context: nothing is loaded into another program. They are called by `GetMessageW`
                // below, on this thread, and taken away before the thread ends.
                unsafe {
                    let hook = SetWinEventHook(
                        EVENT_OBJECT_CREATE,
                        EVENT_OBJECT_SHOW,
                        std::ptr::null_mut(),
                        Some(came),
                        GetCurrentProcessId(),
                        0,
                        WINEVENT_OUTOFCONTEXT,
                    );
                    let others = [EVENT_OBJECT_SHOW, EVENT_SYSTEM_FOREGROUND].map(|e| {
                        SetWinEventHook(
                            e,
                            e,
                            std::ptr::null_mut(),
                            Some(other_came),
                            0,
                            0,
                            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
                        )
                    });
                    let all = [hook, others[0], others[1]];
                    let there = all.iter().all(|h| !h.is_null());
                    let mut msg = MSG::default();
                    // The thread has a queue from here on, so a message to it can't be lost.
                    windows_sys::Win32::UI::WindowsAndMessaging::PeekMessageW(
                        &raw mut msg,
                        std::ptr::null_mut(),
                        0,
                        0,
                        0,
                    );
                    let _ = tx.send(there.then(|| GetCurrentThreadId()));
                    while there && GetMessageW(&raw mut msg, std::ptr::null_mut(), 0, 0) > 0 {}
                    for h in all.into_iter().filter(|h| !h.is_null()) {
                        UnhookWinEvent(h);
                    }
                }
            });
        let thread = spawned.ok().and_then(|_| rx.recv().ok()).flatten();
        let Some(thread) = thread else {
            *lock(&NOW) = None;
            return Err(io::Error::other("no news of windows"));
        };
        let guard = Guard { state, thread };
        for w in ours() {
            hide(w);
        }
        Ok(guard)
    }

    pub fn bars(&self, bars: &[Bar]) {
        let was_off = {
            let mut s = lock(&self.state);
            s.bars = bars.to_vec();
            let (mut keep, mut on) = (Vec::new(), Vec::new());
            for w in std::mem::take(&mut s.off) {
                match bars.iter().any(|b| b.window == w) {
                    true => on.push(w),
                    false => keep.push(w),
                }
            }
            s.off = keep;
            on
        };
        // One that opened while the others were off: "Take back" must work on it.
        for w in was_off {
            // SAFETY: a window of this process, without the lock as in `off`.
            unsafe { EnableWindow(h(w), 1) };
        }
    }

    pub fn lock(&self, on: bool) {
        lock(&self.state).locked = on;
        if on {
            for w in ours() {
                off(&self.state, w);
            }
        } else {
            self.enable();
        }
    }

    fn enable(&self) {
        let off = std::mem::take(&mut lock(&self.state).off);
        for w in off {
            // SAFETY: the number may belong to a new window by now; switching that one on does no harm.
            unsafe {
                if IsWindow(h(w)) != 0 {
                    EnableWindow(h(w), 1);
                }
            }
        }
    }

    pub fn look(&self) -> Look {
        let (bars, locked) = {
            let s = lock(&self.state);
            (s.bars.clone(), s.locked)
        };
        bars.iter().for_each(put);
        let mut all_hidden = true;
        for w in ours() {
            all_hidden &= hide(w) || !on_screen(w);
            if locked {
                off(&self.state, w);
            }
        }
        Look {
            hidden: all_hidden,
            bars: !bars.is_empty() && bars.iter().all(bar_seen),
            // Not known: not alone.
            alone: alone::others().is_ok_and(|all| all.is_empty()),
        }
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        lock(&self.state).over = true;
        *lock(&NOW) = None;
        // SAFETY: a thread of ours. Nobody waits for it: it may be waiting for this one.
        unsafe { PostThreadMessageW(self.thread, WM_QUIT, 0, 0) };
        self.enable();
        for w in ours() {
            // SAFETY: a window of this process.
            unsafe { SetWindowDisplayAffinity(h(w), WDA_NONE) };
        }
    }
}
