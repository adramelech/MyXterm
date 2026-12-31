//! The Windows calls: a `WH_KEYBOARD_LL` hook on a thread of its own, with the message loop such a hook needs. Every
//! `unsafe` block of the crate is in this file. The hook procedure takes no pointer from anywhere but its own `lparam`
//! and finds its state in a thread-local of the thread that installed the hook: Windows calls a low-level hook only on
//! that thread, inside its `GetMessageW`.

#![allow(unsafe_code)]

use crate::{ESC, Held, Kept, Key, LWIN, RWIN, TAB, Verdict, Waiting};
use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::JoinHandle;

type Handle = *mut core::ffi::c_void;

#[repr(C)]
struct KbdLlHook {
    vk_code: u32,
    scan_code: u32,
    flags: u32,
    time: u32,
    extra_info: usize,
}

#[repr(C)]
struct Point {
    x: i32,
    y: i32,
}

#[repr(C)]
struct Msg {
    hwnd: Handle,
    message: u32,
    wparam: usize,
    lparam: isize,
    time: u32,
    pt: Point,
}

type HookProc = unsafe extern "system" fn(i32, usize, isize) -> isize;

#[link(name = "user32")]
unsafe extern "system" {
    fn SetWindowsHookExW(id: i32, proc: HookProc, module: Handle, thread: u32) -> Handle;
    fn UnhookWindowsHookEx(hook: Handle) -> i32;
    fn CallNextHookEx(hook: Handle, code: i32, wparam: usize, lparam: isize) -> isize;
    fn GetMessageW(msg: *mut Msg, hwnd: Handle, min: u32, max: u32) -> i32;
    fn PeekMessageW(msg: *mut Msg, hwnd: Handle, min: u32, max: u32, remove: u32) -> i32;
    fn PostThreadMessageW(thread: u32, message: u32, wparam: usize, lparam: isize) -> i32;
    fn GetForegroundWindow() -> Handle;
    fn PostMessageW(hwnd: Handle, message: u32, wparam: usize, lparam: isize) -> i32;
    fn GetAsyncKeyState(vk: i32) -> i16;
    fn MapVirtualKeyW(code: u32, map: u32) -> u32;
    fn GetKeyboardLayoutList(size: i32, list: *mut Handle) -> i32;
    fn LockWorkStation() -> i32;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetCurrentThreadId() -> u32;
    fn GetCurrentThread() -> Handle;
    fn SetThreadPriority(thread: Handle, priority: i32) -> i32;
    fn GetModuleHandleW(name: *const u16) -> Handle;
}

const WH_KEYBOARD_LL: i32 = 13;
const WM_QUIT: u32 = 0x0012;
const WM_KEYDOWN: usize = 0x0100;
const WM_KEYUP: usize = 0x0101;
const WM_SYSKEYDOWN: usize = 0x0104;
const WM_SYSKEYUP: usize = 0x0105;
const WM_INPUTLANGCHANGEREQUEST: u32 = 0x0050;
const INPUTLANGCHANGE_FORWARD: usize = 0x0002;
const INPUTLANGCHANGE_BACKWARD: usize = 0x0004;
const THREAD_PRIORITY_HIGHEST: i32 = 2;
const LLKHF_EXTENDED: u32 = 0x01;
/// Sent by a program with fewer rights than this one.
const LLKHF_LOWER_IL_INJECTED: u32 = 0x02;
const VK_SHIFT: i32 = 0x10;
const VK_CONTROL: i32 = 0x11;
const VK_MENU: i32 = 0x12;
const VK_PAUSE: u32 = 0x13;
const VK_NUMLOCK: u32 = 0x90;
const VK_RSHIFT: u32 = 0xA1;
/// Shift presses the keyboard driver makes up around extended keys.
const VK_FAKE: u32 = 0xFF;
const VK_L: u32 = 0x4C;
const VK_SPACE: u32 = 0x20;
const VK_LWIN: u32 = 0x5B;
const VK_RWIN: u32 = 0x5C;
const MAPVK_VK_TO_VSC_EX: u32 = 4;

struct State {
    /// The window the grab is for, as a number (only ever compared).
    window: usize,
    /// Cleared before anything else when the grab ends, so a hook that can't be told to stop takes nothing more.
    live: Arc<AtomicBool>,
    kept: Kept,
    waiting: Waiting,
    on_key: Box<dyn FnMut(Key) + Send>,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

/// The scancode of an event in RDP's form, `None` for a key that is not taken. Synthetic input may carry only the
/// virtual key. A low-level hook reports right Shift and Num Lock as extended, which they are not for RDP; Pause has no
/// single scancode there and stays this computer's (with the Windows key held it ends the shortcut on the remote).
fn scancode(e: &KbdLlHook) -> Option<u16> {
    match e.vk_code {
        VK_LWIN => return Some(LWIN),
        VK_RWIN => return Some(RWIN),
        VK_RSHIFT => return Some(0x36),
        VK_NUMLOCK => return Some(0x45),
        VK_PAUSE | VK_FAKE => return None,
        _ => {}
    }
    let code = if e.scan_code != 0 {
        let extended = if e.flags & LLKHF_EXTENDED != 0 {
            0xE000
        } else {
            0
        };
        extended | (e.scan_code & 0xFF)
    } else {
        // SAFETY: plain values in and out.
        unsafe { MapVirtualKeyW(e.vk_code, MAPVK_VK_TO_VSC_EX) }
    };
    u16::try_from(code).ok().filter(|c| *c != 0)
}

/// The modifiers down now, as the system saw them: a press kept from it isn't among them.
fn held() -> Held {
    // SAFETY: a plain value in and out.
    let down = |vk| unsafe { GetAsyncKeyState(vk) } < 0;
    Held {
        control: down(VK_CONTROL),
        alt: down(VK_MENU),
        shift: down(VK_SHIFT),
    }
}

/// One key event anywhere on the computer. Returns 1 to keep it from the system.
unsafe extern "system" fn hook(code: i32, wparam: usize, lparam: isize) -> isize {
    // Not to be looked at (negative), or not a key: pass it on, as the documentation asks.
    let down = match wparam {
        WM_KEYDOWN | WM_SYSKEYDOWN => Some(true),
        WM_KEYUP | WM_SYSKEYUP => Some(false),
        _ => None,
    };
    if code == 0
        && lparam != 0
        && let Some(down) = down
    {
        // SAFETY: for code 0 (HC_ACTION) of a WH_KEYBOARD_LL hook Windows passes a valid KBDLLHOOKSTRUCT for the
        // length of this call; it is only read.
        let event = unsafe { &*(lparam as *const KbdLlHook) };
        // A panic must not cross into Windows. `try_borrow_mut`: a nested call (none is expected) passes its key.
        let keep = std::panic::catch_unwind(|| {
            STATE.with(|s| {
                let mut s = s.try_borrow_mut().ok()?;
                let s = s.as_mut()?;
                if !s.live.load(Ordering::Acquire) || event.flags & LLKHF_LOWER_IL_INJECTED != 0 {
                    return None;
                }
                if s.waiting.hangs(event.time) {
                    // The app lets go of everything on the remote when it finds keys this old.
                    s.kept.let_go(&mut |_| {});
                    return None;
                }
                s.kept.tick(event.time, &mut s.on_key);
                let mut key = Key::new(scancode(event)?, down);
                // SAFETY: no arguments; the handle is compared, never used.
                let front = unsafe { GetForegroundWindow() } as usize == s.window;
                if down && event.vk_code == VK_L && s.kept.lock(&mut s.on_key) {
                    // Windows was never shown the Windows key, so this computer is locked from here (BUG-228). Where
                    // locking is turned off by policy nothing happens.
                    // SAFETY: no arguments; it only asks for the lock and returns at once.
                    unsafe { LockWorkStation() };
                    return Some(());
                }
                if down && event.vk_code == VK_SPACE && !s.kept.holds(key.scancode) {
                    // SAFETY: size 0 only asks for the number of layouts; nothing is written. 0 is a failure: the
                    // language is switched here then, as with several.
                    s.kept.one_language =
                        unsafe { GetKeyboardLayoutList(0, std::ptr::null_mut()) } == 1;
                }
                let held = if down && matches!(key.scancode, TAB | ESC) {
                    held()
                } else {
                    Held::default()
                };
                match s.kept.decide(&mut key, front, held) {
                    Verdict::Pass => None,
                    Verdict::Keep(report) => {
                        if report {
                            s.waiting.reported(event.time);
                            (s.on_key)(key);
                        }
                        Some(())
                    }
                    Verdict::Language(back) => {
                        // A Shift pressed before the Windows key was not kept.
                        // SAFETY: plain values in and out.
                        let way = if back || unsafe { GetAsyncKeyState(VK_SHIFT) } < 0 {
                            INPUTLANGCHANGE_BACKWARD
                        } else {
                            INPUTLANGCHANGE_FORWARD
                        };
                        // SAFETY: plain values; Windows checks the handle. The window's own thread switches, when it
                        // handles the message; nothing waits here.
                        unsafe {
                            PostMessageW(s.window as Handle, WM_INPUTLANGCHANGEREQUEST, way, 0)
                        };
                        Some(())
                    }
                }
            })
        });
        if matches!(keep, Ok(Some(()))) {
            return 1;
        }
    }
    // SAFETY: passes on exactly what this call received; the first argument is ignored by Windows.
    unsafe { CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam) }
}

/// The hook and its thread. Dropping it ends both.
pub struct Hook {
    live: Arc<AtomicBool>,
    thread_id: u32,
    thread: Option<JoinHandle<()>>,
}

impl Hook {
    pub fn start(
        window: isize,
        waiting: Waiting,
        on_key: Box<dyn FnMut(Key) + Send>,
    ) -> Option<Hook> {
        if window == 0 {
            return None;
        }
        let window = window as usize;
        let live = Arc::new(AtomicBool::new(true));
        let hook_live = live.clone();
        let (tx, rx) = mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("win-key".into())
            .spawn(move || {
                let mut msg = std::mem::MaybeUninit::<Msg>::uninit();
                // SAFETY: `msg` is a writable MSG. The call makes this thread's message queue exist before its id is
                // handed out, so a WM_QUIT posted to it can't be lost.
                unsafe { PeekMessageW(msg.as_mut_ptr(), std::ptr::null_mut(), 0, 0, 0) };
                STATE.with(|s| {
                    *s.borrow_mut() = Some(State {
                        window,
                        live: hook_live,
                        kept: Kept::default(),
                        waiting,
                        on_key,
                    });
                });
                // Every key press on the computer waits for this thread, and Windows drops a hook that answers late.
                // SAFETY: the pseudo handle of this thread; a refusal changes nothing.
                unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST) };
                // SAFETY: a null name is this program's own module; `hook` has the signature Windows expects and is
                // removed below, before the thread and its state end.
                let installed = unsafe {
                    SetWindowsHookExW(WH_KEYBOARD_LL, hook, GetModuleHandleW(std::ptr::null()), 0)
                };
                // SAFETY: no arguments.
                let id = unsafe { GetCurrentThreadId() };
                let _ = tx.send((!installed.is_null()).then_some(id));
                if installed.is_null() {
                    return;
                }
                // SAFETY: `msg` as above. 0 is WM_QUIT and -1 an error: either ends the loop. No window belongs to
                // this thread, so there is nothing to dispatch; the hook runs inside the call.
                while unsafe { GetMessageW(msg.as_mut_ptr(), std::ptr::null_mut(), 0, 0) } > 0 {}
                // SAFETY: the hook installed above, removed once, by its own thread.
                unsafe { UnhookWindowsHookEx(installed) };
                STATE.with(|s| s.borrow_mut().take());
            })
            .ok()?;
        match rx.recv() {
            Ok(Some(thread_id)) => Some(Hook {
                live,
                thread_id,
                thread: Some(thread),
            }),
            _ => None,
        }
    }
}

impl Drop for Hook {
    fn drop(&mut self) {
        self.live.store(false, Ordering::Release);
        // SAFETY: the id is of our own thread, which is still joinable, so it can't have been reused.
        let posted = unsafe { PostThreadMessageW(self.thread_id, WM_QUIT, 0, 0) };
        if posted != 0
            && let Some(t) = self.thread.take()
        {
            let _ = t.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scancodes_are_rdp_s() {
        let e = |vk_code, scan_code, flags| KbdLlHook {
            vk_code,
            scan_code,
            flags,
            time: 0,
            extra_info: 0,
        };
        assert_eq!(scancode(&e(0x52, 0x13, 0)), Some(0x13), "r");
        assert_eq!(scancode(&e(0x26, 0x48, LLKHF_EXTENDED)), Some(0xE048), "up");
        assert_eq!(scancode(&e(VK_LWIN, 0, 0)), Some(LWIN));
        assert_eq!(scancode(&e(VK_RWIN, 0x5C, LLKHF_EXTENDED)), Some(RWIN));
        assert_eq!(scancode(&e(0x52, 0, 0)), Some(0x13), "synthetic r");
        assert_eq!(scancode(&e(VK_RSHIFT, 0x36, LLKHF_EXTENDED)), Some(0x36));
        assert_eq!(scancode(&e(VK_NUMLOCK, 0x45, LLKHF_EXTENDED)), Some(0x45));
        assert_eq!(scancode(&e(VK_PAUSE, 0x45, 0)), None, "not Num Lock");
        assert_eq!(scancode(&e(VK_FAKE, 0x2A, LLKHF_EXTENDED)), None);
    }

    /// Starts and ends without a desktop to type on. The number is no window's, so the hook takes nothing meanwhile.
    #[test]
    fn a_hook_starts_and_ends() {
        assert!(Hook::start(0, Waiting::default(), Box::new(|_| {})).is_none());
        for _ in 0..3 {
            drop(Hook::start(1, Waiting::default(), Box::new(|_| {})));
        }
    }
}
