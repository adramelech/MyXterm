//! Windows: who sees mouse and keys before any window does, and so lets the person at the computer go first
//! ([`crate::person`]).
//!
//! Two low-level hooks on a thread of their own. Windows asks this thread about every event, a guest's and a real one,
//! and waits for the answer. So nothing in here waits for anybody: no lock that is held over a system call, no word to
//! another thread but a number and a nudge. It works on when the keeper, the app or the picture hangs.
//!
//! - **Whose event:** the guest's carry [`GUEST`]. A button or the wheel of anybody else is the person's, also from the
//!   on-screen keyboard. Keys and moves count only from a device: programs that remap keys send their own after a guest's.
//! - **The order:** the "up" of the guest's keys and the person's press go out together in one call, and the press itself
//!   is dropped. Windows keeps the events of one call in a row, so the window under the pointer gets a fresh press.
//! - **The key:** Ctrl+Alt+Backspace takes control back. It is asked for twice, by the hook and as a hot key of the
//!   system, which also works while a window with higher rights is in front.
//! - **Hooks can go without a word**, when an answer took too long. Every press of a guest is counted here; a press that
//!   wasn't seen tells that nobody looks, and the guest's hands stay empty until somebody does ([`WinDesk`]).
//!
//! Only while a guest has control. Of the person's keys nothing is kept, counted or said but that there was one.
//!
//! [`WinDesk`]: crate::win::WinDesk

use std::cell::RefCell;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{SyncSender, sync_channel};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::SystemInformation::GetTickCount64;
use windows::Win32::System::Threading::{
    GetCurrentThread, GetCurrentThreadId, SetThreadPriority, THREAD_PRIORITY_HIGHEST,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT,
    KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, MAPVK_VK_TO_VSC, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT,
    MOUSE_EVENT_FLAGS, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN,
    MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEINPUT, MapVirtualKeyW,
    RegisterHotKey, SendInput, UnregisterHotKey, VIRTUAL_KEY, VK_BACK, VK_CONTROL, VK_MENU,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GetCursorPos, GetMessageW, GetSystemMetrics, HC_ACTION, HHOOK, KBDLLHOOKSTRUCT,
    LLKHF_EXTENDED, LLKHF_INJECTED, LLMHF_INJECTED, MSG, MSLLHOOKSTRUCT, PM_NOREMOVE, PeekMessageW,
    PostThreadMessageW, SM_SWAPBUTTON, SetWindowsHookExW, UnhookWindowsHookEx, WH_KEYBOARD_LL,
    WH_MOUSE_LL, WM_HOTKEY, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP,
    WM_MOUSEMOVE, WM_QUIT, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SYSKEYDOWN,
};

use crate::keys::{ESCAPE, Vk};
use crate::person::{Did, Fence, LetGo, Person};
use crate::win::Ours;

/// Marks a guest's events. The last byte says which button of the mouse it is ([`BUTTONS`]): a hook hears of the button
/// after the system swapped it for left-handed people.
pub(crate) const GUEST: usize = 0x6d78_7300;
/// Marks what this thread sends itself.
const MINE: usize = 0x6d79_7300;
const WHO: usize = !0xff;

/// The bit, and how the button goes down and up.
pub(crate) const BUTTONS: [(u8, MOUSE_EVENT_FLAGS, MOUSE_EVENT_FLAGS); 3] = [
    (1, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP),
    (2, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP),
    (4, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP),
];

pub(crate) type Wake = Arc<dyn Fn() + Send + Sync>;

/// What the two threads know together. Only numbers.
struct News {
    /// Events of the guest that came by.
    seen: AtomicU64,
    came: AtomicBool,
    until: AtomicU64,
    back: AtomicBool,
    wake: Wake,
}

struct State {
    fence: Fence,
    news: Arc<News>,
    ours: Ours,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

fn now() -> u64 {
    // SAFETY: no arguments.
    unsafe { GetTickCount64() }
}

pub(crate) fn mouse(flags: MOUSE_EVENT_FLAGS, dx: i32, dy: i32, data: i32, extra: usize) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                mouseData: data.cast_unsigned(),
                dwFlags: flags,
                time: 0,
                dwExtraInfo: extra,
            },
        },
    }
}

fn key(k: Vk, down: bool) -> INPUT {
    let mut flags = Default::default();
    if k.extended {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    if !down {
        flags |= KEYEVENTF_KEYUP;
    }
    // SAFETY: numbers only.
    let scan = unsafe { MapVirtualKeyW(k.code.into(), MAPVK_VK_TO_VSC) };
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(k.code.into()),
                wScan: u16::try_from(scan).unwrap_or(0),
                dwFlags: flags,
                time: 0,
                dwExtraInfo: MINE,
            },
        },
    }
}

impl State {
    /// Lets go of what the guest held, then does `then`. Nothing comes in between. Whether all of it went out.
    fn empty(&self, held: &LetGo, then: Option<INPUT>) -> bool {
        let keys = held.keys.iter().rev().map(|k| key(*k, false));
        let buttons = BUTTONS.iter().filter(|(bit, ..)| held.buttons & bit != 0);
        let buttons = buttons.map(|(_, _, up)| mouse(*up, 0, 0, 0, MINE));
        let mut p = POINT::default();
        // SAFETY: a local.
        let there = held.buttons != 0 && unsafe { GetCursorPos(&raw mut p) }.is_ok();
        // The same order as `Rules::release_all`, for the same reasons.
        let mut all: Vec<INPUT> = match there && self.ours.at(p) {
            true => keys
                .chain([key(ESCAPE, true), key(ESCAPE, false)])
                .chain(buttons)
                .collect(),
            false => buttons.chain(keys).collect(),
        };
        all.extend(then);
        // SAFETY: whole INPUTs, and their size.
        let sent = || unsafe { SendInput(&all, size_of::<INPUT>() as i32) } as usize;
        all.is_empty() || sent() == all.len()
    }

    fn taken_back(&mut self) {
        let held = self.fence.take_back();
        self.news.back.store(true, Ordering::SeqCst);
        self.empty(&held, None);
        (self.news.wake)();
    }

    /// An event of the person. `again`: how to send it once more. Whether it is dropped here because it was.
    fn person(&mut self, did: Did, again: Option<INPUT>) -> bool {
        let now = now();
        let was = self.fence.busy(now);
        let Some(held) = self.fence.person(did, now) else {
            return false;
        };
        self.news.until.store(self.fence.until(), Ordering::SeqCst);
        if was && held.is_empty() {
            return false;
        }
        self.news.came.store(true, Ordering::SeqCst);
        let again = again.filter(|_| !held.is_empty());
        // If it couldn't be sent, the press goes on as it came.
        let went = self.empty(&held, again);
        (self.news.wake)();
        went && again.is_some()
    }

    /// An event of the guest. Whether it is dropped.
    fn guest(&mut self, did: Did) -> bool {
        self.news.seen.fetch_add(1, Ordering::SeqCst);
        !self.fence.guest(did, now())
    }
}

/// Runs `f` on this thread's state. `None`: an event that came while another one is looked at (Windows asks again while
/// `SendInput` waits for other hooks), or a panic, which must not cross into Windows.
fn with(f: impl FnOnce(&mut State) -> bool) -> Option<bool> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        STATE.with(|s| {
            let mut s = s.try_borrow_mut().ok()?;
            Some(f(s.as_mut()?))
        })
    }))
    .ok()
    .flatten()
}

unsafe extern "system" fn on_mouse(code: i32, what: WPARAM, lp: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && lp.0 != 0 {
        // SAFETY: for HC_ACTION the system passes a MSLLHOOKSTRUCT that lives as long as this call; it is only read.
        let e = unsafe { &*(lp.0 as *const MSLLHOOKSTRUCT) };
        let who = e.dwExtraInfo & WHO;
        let button = |down| {
            let seen = match what.0 as u32 {
                WM_LBUTTONDOWN | WM_LBUTTONUP => 1,
                WM_MBUTTONDOWN | WM_MBUTTONUP => 2,
                _ => 4,
            };
            let bit = match who {
                GUEST => (e.dwExtraInfo & 7) as u8,
                _ => seen,
            };
            Did::Button(bit, down)
        };
        let did = match what.0 as u32 {
            WM_LBUTTONDOWN | WM_MBUTTONDOWN | WM_RBUTTONDOWN => button(true),
            WM_LBUTTONUP | WM_MBUTTONUP | WM_RBUTTONUP => button(false),
            WM_MOUSEMOVE => {
                let mut p = POINT::default();
                // SAFETY: a local. It is where the pointer was before this move.
                let _ = unsafe { GetCursorPos(&raw mut p) };
                Did::Move(p.x.abs_diff(e.pt.x).saturating_add(p.y.abs_diff(e.pt.y)))
            }
            // Also the buttons at the side.
            _ => Did::Wheel,
        };
        let device = e.flags & LLMHF_INJECTED == 0;
        let drop = match (who, did) {
            (MINE, _) => false,
            // In doubt against the guest.
            (GUEST, _) => with(|s| s.guest(did)).unwrap_or(true),
            (_, Did::Move(_)) if !device => false,
            (_, Did::Button(bit, true)) => {
                // SAFETY: a number only. What is swapped can't be said again without knowing who swapped it.
                let swapped = unsafe { GetSystemMetrics(SM_SWAPBUTTON) } != 0;
                let down = BUTTONS.iter().find(|b| b.0 == bit).filter(|_| !swapped);
                let again = down.map(|(_, down, _)| mouse(*down, 0, 0, 0, MINE));
                with(|s| s.person(did, again)).unwrap_or(false)
            }
            _ => with(|s| s.person(did, None)).unwrap_or(false),
        };
        if drop {
            return LRESULT(1);
        }
    }
    // SAFETY: what this call was given; the first argument isn't used.
    unsafe { CallNextHookEx(None, code, what, lp) }
}

unsafe extern "system" fn on_key(code: i32, what: WPARAM, lp: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && lp.0 != 0 {
        // SAFETY: as in `on_mouse`, a KBDLLHOOKSTRUCT.
        let e = unsafe { &*(lp.0 as *const KBDLLHOOKSTRUCT) };
        let down = matches!(what.0 as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
        let k = Vk {
            code: u8::try_from(e.vkCode).unwrap_or(0),
            extended: e.flags.contains(LLKHF_EXTENDED),
        };
        let did = Did::Key(k, down);
        let held = |k: VIRTUAL_KEY| {
            // SAFETY: a number only.
            let state = unsafe { GetAsyncKeyState(k.0.into()) };
            state < 0
        };
        let drop = match e.dwExtraInfo & WHO {
            MINE => false,
            GUEST => with(|s| s.guest(did)).unwrap_or(true),
            _ if down && e.vkCode == u32::from(VK_BACK.0) && held(VK_CONTROL) && held(VK_MENU) => {
                with(|s| {
                    s.taken_back();
                    true
                })
                .unwrap_or(false)
            }
            _ if e.flags.contains(LLKHF_INJECTED) => false,
            _ => with(|s| s.person(did, down.then(|| key(k, true)))).unwrap_or(false),
        };
        if drop {
            return LRESULT(1);
        }
    }
    // SAFETY: as in `on_mouse`.
    unsafe { CallNextHookEx(None, code, what, lp) }
}

/// The thread, until it is dropped.
struct Hooks {
    thread: Option<JoinHandle<()>>,
    id: u32,
}

impl Hooks {
    fn start(news: Arc<News>, ours: Ours) -> Option<Hooks> {
        let (ready, rx) = sync_channel(1);
        let state = State {
            fence: Fence::default(),
            news,
            ours,
        };
        let thread = std::thread::Builder::new()
            .name("person".into())
            .stack_size(256 * 1024)
            .spawn(move || hooks(state, &ready))
            .ok()?;
        let id = rx.recv().ok().flatten()?;
        Some(Hooks {
            thread: Some(thread),
            id,
        })
    }
}

impl Drop for Hooks {
    fn drop(&mut self) {
        // SAFETY: the number of our own thread, which isn't joined yet, and constants.
        let posted = unsafe { PostThreadMessageW(self.id, WM_QUIT, WPARAM(0), LPARAM(0)) };
        if posted.is_ok()
            && let Some(t) = self.thread.take()
        {
            let _ = t.join();
        }
    }
}

fn hooks(state: State, ready: &SyncSender<Option<u32>>) {
    const BACK: i32 = 1;
    let mut msg = MSG::default();
    STATE.with(|s| *s.borrow_mut() = Some(state));
    // SAFETY: the procedures are plain functions of this program, and both hooks are removed by this thread before its
    // state goes. `msg` is a local; the first call makes the thread's queue before its number is given away.
    unsafe {
        let _ = PeekMessageW(&raw mut msg, None, 0, 0, PM_NOREMOVE);
        // Every event of this computer waits for this thread.
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
        let module = GetModuleHandleW(None).ok().map(Into::into);
        let all: [Option<HHOOK>; 2] = [
            SetWindowsHookExW(WH_MOUSE_LL, Some(on_mouse), module, 0).ok(),
            SetWindowsHookExW(WH_KEYBOARD_LL, Some(on_key), module, 0).ok(),
        ];
        // Another program may have it; the hook hears of it all the same.
        let keys = MOD_CONTROL | MOD_ALT | MOD_NOREPEAT;
        let hot = RegisterHotKey(None, BACK, keys, VK_BACK.0.into()).is_ok();
        let both = all.iter().all(Option::is_some);
        let _ = ready.send(both.then(|| GetCurrentThreadId()));
        // The hooks run inside of this call.
        while both && GetMessageW(&raw mut msg, None, 0, 0).0 > 0 {
            if msg.message == WM_HOTKEY {
                with(|s| {
                    s.taken_back();
                    true
                });
            }
        }
        for h in all.into_iter().flatten() {
            let _ = UnhookWindowsHookEx(h);
        }
        if hot {
            let _ = UnregisterHotKey(None, BACK);
        }
    }
    STATE.with(|s| s.borrow_mut().take());
}

/// So long an unseen press keeps the guest's hands empty before the hooks are set anew.
const AGAIN: Duration = Duration::from_secs(1);
/// So long a press may take to come by. It is there when `SendInput` returns; this is for a computer that is busy.
const COMES_BY: Duration = Duration::from_millis(100);

/// The guest's side of it, for [`crate::win::WinDesk`].
pub(crate) struct Watched {
    hooks: Option<Hooks>,
    news: Arc<News>,
    ours: Ours,
    blind: Option<Instant>,
}

impl Watched {
    /// `None`: the system doesn't let us look.
    pub fn start(ours: Ours, wake: Wake) -> Option<Watched> {
        let news = Arc::new(News {
            seen: AtomicU64::new(0),
            came: AtomicBool::new(false),
            until: AtomicU64::new(0),
            back: AtomicBool::new(false),
            wake,
        });
        Some(Watched {
            hooks: Some(Hooks::start(Arc::clone(&news), ours.clone())?),
            news,
            ours,
            blind: None,
        })
    }

    pub fn seen(&self) -> u64 {
        self.news.seen.load(Ordering::SeqCst)
    }

    /// After a press: whether it came by.
    pub fn must_be(&mut self, seen: u64) {
        let end = Instant::now() + COMES_BY;
        while self.seen() < seen {
            if Instant::now() >= end {
                self.blind = Some(Instant::now());
                return;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    pub fn looks(&mut self) -> bool {
        match self.blind {
            None => true,
            Some(since) if since.elapsed() < AGAIN => false,
            Some(_) => {
                self.hooks = None;
                self.hooks = Hooks::start(Arc::clone(&self.news), self.ours.clone());
                self.blind = self.hooks.is_none().then(Instant::now);
                self.blind.is_none()
            }
        }
    }

    pub fn person(&self) -> Person {
        Person {
            came: self.news.came.swap(false, Ordering::SeqCst),
            busy: now() < self.news.until.load(Ordering::SeqCst),
            back: self.news.back.load(Ordering::SeqCst),
        }
    }

    /// The hooks go as Windows takes them, without a word.
    #[cfg(test)]
    fn lose(&mut self) {
        self.hooks = None;
    }
}

#[cfg(test)]
#[path = "win_person_tests.rs"]
mod tests;
