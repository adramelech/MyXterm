//! Windows: `RegisterHotKey` on a thread with a message loop of its own, and a few calls on our own window. Not verified
//! by hand.

use crate::{Chord, Fault, OnPress, Rect, Support, codes};
use raw_window_handle::RawWindowHandle;
use std::ffi::c_void;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::mpsc;
use std::thread::JoinHandle;

type Hwnd = *mut c_void;

#[repr(C)]
#[derive(Default)]
struct Point {
    x: i32,
    y: i32,
}

#[repr(C)]
#[derive(Default)]
struct Edges {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

#[repr(C)]
#[derive(Default)]
struct MonitorInfo {
    size: u32,
    whole: Edges,
    work: Edges,
    flags: u32,
}

#[repr(C)]
struct Msg {
    hwnd: Hwnd,
    message: u32,
    wparam: usize,
    lparam: isize,
    time: u32,
    pt: Point,
}

#[link(name = "user32")]
unsafe extern "system" {
    fn RegisterHotKey(hwnd: Hwnd, id: i32, modifiers: u32, vk: u32) -> i32;
    fn UnregisterHotKey(hwnd: Hwnd, id: i32) -> i32;
    fn GetMessageW(msg: *mut Msg, hwnd: Hwnd, min: u32, max: u32) -> i32;
    fn PostThreadMessageW(thread: u32, message: u32, wparam: usize, lparam: isize) -> i32;
    fn VkKeyScanW(c: u16) -> i16;
    fn GetCursorPos(at: *mut Point) -> i32;
    fn MonitorFromPoint(at: Point, flags: u32) -> *mut c_void;
    fn GetMonitorInfoW(monitor: *mut c_void, info: *mut MonitorInfo) -> i32;
    fn SetWindowPos(hwnd: Hwnd, after: Hwnd, x: i32, y: i32, w: i32, h: i32, flags: u32) -> i32;
    fn ShowWindow(hwnd: Hwnd, command: i32) -> i32;
    fn IsWindow(hwnd: Hwnd) -> i32;
    fn IsWindowVisible(hwnd: Hwnd) -> i32;
    fn GetForegroundWindow() -> Hwnd;
    fn SetForegroundWindow(hwnd: Hwnd) -> i32;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetCurrentThreadId() -> u32;
    fn GetLastError() -> u32;
}

const WM_QUIT: u32 = 0x0012;
const WM_HOTKEY: u32 = 0x0312;
const ID: i32 = 1;
const MOD_ALT: u32 = 1;
const MOD_CONTROL: u32 = 2;
const MOD_SHIFT: u32 = 4;
const MOD_WIN: u32 = 8;
/// A key held down is one press.
const MOD_NOREPEAT: u32 = 0x4000;
const ERROR_HOTKEY_ALREADY_REGISTERED: u32 = 1409;
const MONITOR_DEFAULTTONEAREST: u32 = 2;
const HWND_TOPMOST: isize = -1;
const SWP_SHOWWINDOW: u32 = 0x0040;
const SW_HIDE: i32 = 0;

/// The window that had the keyboard before ours, as a number; 0: none.
static BEFORE: AtomicIsize = AtomicIsize::new(0);

pub(crate) struct HotKey {
    thread: u32,
    join: Option<JoinHandle<()>>,
}

impl Drop for HotKey {
    fn drop(&mut self) {
        // SAFETY: plain values. The thread's message queue exists: `register` waited for its answer.
        let told = unsafe { PostThreadMessageW(self.thread, WM_QUIT, 0, 0) } != 0;
        if told && let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

pub(crate) fn support() -> Support {
    Support::Key
}

pub(crate) fn register(chord: &Chord, on_press: OnPress) -> Result<HotKey, Fault> {
    let vk = vk_of(&chord.key).ok_or(Fault::NoKey)?;
    let mods = [
        (chord.ctrl, MOD_CONTROL),
        (chord.alt, MOD_ALT),
        (chord.shift, MOD_SHIFT),
        (chord.cmd, MOD_WIN),
    ];
    let mods: u32 = mods.iter().filter(|(on, _)| *on).map(|(_, bit)| bit).sum();
    let (tell, told) = mpsc::channel();
    let join = std::thread::Builder::new()
        .name("hot-key".into())
        .spawn(move || {
            // SAFETY: no window: the key belongs to this thread, which also gives it back. Registering makes the
            // thread's message queue, so a WM_QUIT posted after the answer arrives.
            let answer = unsafe {
                if RegisterHotKey(ptr::null_mut(), ID, mods | MOD_NOREPEAT, vk) != 0 {
                    Ok(GetCurrentThreadId())
                } else {
                    Err(GetLastError())
                }
            };
            let held = answer.is_ok();
            let _ = tell.send(answer);
            if held {
                listen(&on_press);
            }
        })
        .map_err(|e| Fault::Other(e.to_string()))?;
    match told.recv() {
        Ok(Ok(thread)) => Ok(HotKey {
            thread,
            join: Some(join),
        }),
        Ok(Err(ERROR_HOTKEY_ALREADY_REGISTERED)) => Err(Fault::Taken),
        Ok(Err(e)) => Err(Fault::Other(
            std::io::Error::from_raw_os_error(e.cast_signed()).to_string(),
        )),
        Err(e) => Err(Fault::Other(e.to_string())),
    }
}

/// The hot-key thread, until WM_QUIT.
fn listen(on_press: &OnPress) {
    let mut msg = Msg {
        hwnd: ptr::null_mut(),
        message: 0,
        wparam: 0,
        lparam: 0,
        time: 0,
        pt: Point::default(),
    };
    // SAFETY: `msg` is valid and of the documented layout. 0 is WM_QUIT, -1 an error: both end the loop.
    while unsafe { GetMessageW(&mut msg, ptr::null_mut(), 0, 0) } > 0 {
        if msg.message == WM_HOTKEY {
            let _ = catch_unwind(AssertUnwindSafe(on_press));
        }
    }
    // SAFETY: the key this thread registered.
    unsafe { UnregisterHotKey(ptr::null_mut(), ID) };
}

/// The virtual key that types `key` with nothing held on the current layout, else the US keyboard's.
fn vk_of(key: &str) -> Option<u32> {
    let mut units = key.encode_utf16();
    if let (Some(c), None) = (units.next(), units.next()) {
        // SAFETY: a plain value in and out. -1: no such key; a high byte: it needs Shift or AltGr here.
        let vk = unsafe { VkKeyScanW(c) };
        if (0..0x100).contains(&vk) {
            return u32::try_from(vk).ok();
        }
    }
    codes::windows(key)
}

pub(crate) fn handle(h: RawWindowHandle) -> Option<isize> {
    match h {
        RawWindowHandle::Win32(h) => Some(h.hwnd.get()),
        _ => None,
    }
}

pub(crate) fn pointer_area() -> Option<Rect> {
    let mut at = Point::default();
    let mut info = MonitorInfo {
        size: size_of::<MonitorInfo>() as u32,
        ..Default::default()
    };
    // SAFETY: valid out pointers; `size` tells the layout, as documented. The nearest monitor always exists.
    let ok = unsafe {
        GetCursorPos(&mut at) != 0
            && GetMonitorInfoW(MonitorFromPoint(at, MONITOR_DEFAULTTONEAREST), &mut info) != 0
    };
    let w = info.work;
    ok.then(|| Rect {
        x: w.left.into(),
        y: w.top.into(),
        w: (w.right - w.left).into(),
        h: (w.bottom - w.top).into(),
    })
}

pub(crate) fn show(window: isize, at: Rect) {
    let hwnd = window as Hwnd;
    // SAFETY: plain values; a stale handle makes the calls fail. The process may take the foreground: it got the hot
    // key, the last input.
    unsafe {
        let front = GetForegroundWindow();
        if front != hwnd {
            BEFORE.store(front as isize, Ordering::Relaxed);
        }
        let place = [at.x, at.y, at.w, at.h].map(|v| v as i32);
        // Twice: a move to a monitor of another scale makes Windows ask for another size on the way.
        for _ in 0..2 {
            SetWindowPos(
                hwnd,
                HWND_TOPMOST as Hwnd,
                place[0],
                place[1],
                place[2],
                place[3],
                SWP_SHOWWINDOW,
            );
        }
        SetForegroundWindow(hwnd);
    }
}

pub(crate) fn hide(window: isize) {
    let hwnd = window as Hwnd;
    let before = BEFORE.swap(0, Ordering::Relaxed) as Hwnd;
    // SAFETY: plain values; `IsWindow` tells whether the other window is still there. Only the program in front may
    // pass the foreground on, so this comes before ours goes; when the user is already somewhere else, nothing moves.
    unsafe {
        if GetForegroundWindow() == hwnd && !before.is_null() && IsWindow(before) != 0 {
            SetForegroundWindow(before);
        }
        ShowWindow(hwnd, SW_HIDE);
    }
}

pub(crate) fn visible(window: isize) -> bool {
    // SAFETY: a plain value; false for a stale handle.
    unsafe { IsWindowVisible(window as Hwnd) != 0 }
}
