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
//! - **Hooks can go without a word**, each on its own, when an answer took too long. Every event of a guest is counted
//!   here. With each press, and twice a second while the guest holds something, go a key and a turn of the wheel that say
//!   nothing ([`probes`]) and end here. If they aren't seen, nobody looks: the guest's hands are emptied, and stay empty
//!   until somebody does. If nobody can, control is over.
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
    GetAsyncKeyState, HOT_KEY_MODIFIERS, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE,
    KEYBD_EVENT_FLAGS, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, MAPVK_VK_TO_VSC,
    MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN, MOUSE_EVENT_FLAGS,
    MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP,
    MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_WHEEL, MOUSEINPUT, MapVirtualKeyW,
    RegisterHotKey, SendInput, UnregisterHotKey, VIRTUAL_KEY, VK_BACK, VK_CONTROL, VK_LBUTTON,
    VK_MBUTTON, VK_MENU, VK_RBUTTON,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GetCursorPos, GetMessageW, GetSystemMetrics, HC_ACTION, HHOOK, KBDLLHOOKSTRUCT,
    LLKHF_EXTENDED, LLKHF_INJECTED, LLMHF_INJECTED, MSG, MSLLHOOKSTRUCT, PM_NOREMOVE, PeekMessageW,
    PostQuitMessage, PostThreadMessageW, SM_SWAPBUTTON, SetWindowsHookExW, UnhookWindowsHookEx,
    WH_KEYBOARD_LL, WH_MOUSE_LL, WM_APP, WM_HOTKEY, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEMOVE, WM_QUIT, WM_RBUTTONDOWN, WM_RBUTTONUP,
    WM_SYSKEYDOWN,
};

use crate::keys::{ESCAPE, Vk};
use crate::person::{Did, Fence, LetGo, Person};
use crate::win::Ours;

/// Marks a guest's events. The last byte says which button of the mouse it is ([`BUTTONS`]): a hook hears of the button
/// after the system swapped it for left-handed people.
pub(crate) const GUEST: usize = 0x6d78_7300;
/// In the last byte: no window may get it.
const PROBE: usize = 0x80;
/// A key that no keyboard has and no program knows. Between the "down" and the "up" of Alt, it keeps the menu shut.
const NOTHING: Vk = Vk {
    code: 0xe8,
    extended: false,
};
/// Marks a made-up device in the tests. Anywhere else nobody asks for it.
const DEVICE: usize = 0x7465_7374;
/// To the thread in the tests: one of the hooks goes.
const LOSE: u32 = WM_APP;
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
    left: AtomicBool,
    wake: Wake,
}

struct State {
    fence: Fence,
    news: Arc<News>,
    ours: Ours,
    /// Whoever started the thread is gone.
    ended: Arc<AtomicBool>,
}

thread_local! {
    static NEWS: RefCell<Option<Arc<News>>> = const { RefCell::new(None) };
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

fn key(k: Vk, down: bool, extra: usize) -> INPUT {
    let mut flags = Default::default();
    if k.extended {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    if !down {
        flags |= KEYEVENTF_KEYUP;
    }
    // SAFETY: numbers only.
    let scan = unsafe { MapVirtualKeyW(k.code.into(), MAPVK_VK_TO_VSC) };
    raw_key(k.code.into(), scan, flags, extra)
}

fn raw_key(code: u32, scan: u32, flags: KEYBD_EVENT_FLAGS, extra: usize) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(u16::try_from(code).unwrap_or(0)),
                wScan: u16::try_from(scan).unwrap_or(0),
                dwFlags: flags,
                time: 0,
                dwExtraInfo: extra,
            },
        },
    }
}

/// One for each hook. Without the hooks they do nothing either.
pub(crate) fn probes() -> [INPUT; 2] {
    [
        key(NOTHING, false, GUEST | PROBE),
        mouse(MOUSEEVENTF_WHEEL, 0, 0, 0, GUEST | PROBE),
    ]
}

/// Whether somebody has it down.
fn is_down(key: VIRTUAL_KEY) -> bool {
    // SAFETY: a number only. In a hook it is the state before this event.
    let state = unsafe { GetAsyncKeyState(key.0.into()) };
    state < 0
}

fn swapped() -> bool {
    // SAFETY: a number only.
    unsafe { GetSystemMetrics(SM_SWAPBUTTON) != 0 }
}

/// Whether a real keyboard or mouse did it.
fn by_hand(injected: bool, extra: usize) -> bool {
    !injected || cfg!(test) && extra == DEVICE
}

impl State {
    /// Lets go of what the guest held, then does `then`. Nothing comes in between. Whether all of it went out.
    fn empty(&mut self, held: LetGo, then: Option<INPUT>) -> bool {
        let nothing = [true, false].map(|down| (key(NOTHING, down, MINE), None));
        let escape = [true, false].map(|down| (key(ESCAPE, down, MINE), None));
        let modifier = |k: &Vk| matches!(k.code, 0x5b | 0x5c | 0xa0..=0xa5);
        // Alt or the Windows key that goes down and up opens a menu, and the person's key would go there.
        let nothing = nothing
            .into_iter()
            .filter(|_| held.keys.iter().any(modifier));
        let keys = nothing.chain(held.keys.iter().rev().map(|k| {
            let up = Did::Key(*k, false);
            (key(*k, false, MINE), Some(up))
        }));
        let buttons = BUTTONS.iter().filter(|(bit, ..)| held.buttons & bit != 0);
        let buttons = buttons.map(|(bit, _, up)| {
            let did = Did::Button(*bit, false);
            (mouse(*up, 0, 0, 0, MINE), Some(did))
        });
        let mut p = POINT::default();
        // SAFETY: a local.
        let there = held.buttons != 0 && unsafe { GetCursorPos(&raw mut p) }.is_ok();
        // The same order as `Rules::release_all`, for the same reasons.
        let (mut all, mut what): (Vec<INPUT>, Vec<Option<Did>>) = match there && self.ours.at(p) {
            true => keys.chain(escape).chain(buttons).unzip(),
            false => buttons.chain(keys).unzip(),
        };
        if let Some(then) = then {
            all.push(then);
            what.push(None);
        }
        if all.is_empty() {
            return true;
        }
        // SAFETY: whole INPUTs, and their size.
        let sent = unsafe { SendInput(&all, size_of::<INPUT>() as i32) } as usize;
        let mut rest = LetGo::default();
        for did in what.into_iter().skip(sent).flatten() {
            match did {
                Did::Key(k, _) => rest.keys.push(k),
                Did::Button(b, _) => rest.buttons |= b,
                _ => {}
            }
        }
        if !rest.is_empty() {
            self.fence.keep(rest);
            self.news.left.store(true, Ordering::SeqCst);
        }
        sent == all.len()
    }

    fn taken_back(&mut self) {
        let held = self.fence.take_back();
        self.empty(held, None);
        self.news.back.store(true, Ordering::SeqCst);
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
        let again = again.filter(|_| !held.is_empty());
        let sent = again.is_some();
        // If it couldn't be sent, the press goes on as it came.
        let went = self.empty(held, again);
        self.news.came.store(true, Ordering::SeqCst);
        (self.news.wake)();
        went && sent
    }

    /// An event of the guest. Whether it is dropped.
    fn guest(&mut self, did: Did) -> bool {
        // What somebody else holds already would be let go with the guest's "up".
        let down = match did {
            Did::Key(k, true) => is_down(VIRTUAL_KEY(k.code.into())),
            Did::Button(1, true) => is_down(VK_LBUTTON),
            Did::Button(2, true) => is_down(VK_MBUTTON),
            Did::Button(4, true) => is_down(VK_RBUTTON),
            _ => false,
        };
        down && !self.fence.holds(did) || !self.fence.guest(did, now())
    }
}

/// Everything with the guest's mark, also what comes while `SendInput` of this thread waits for other hooks.
fn count() {
    NEWS.with(|n| {
        if let Ok(n) = n.try_borrow()
            && let Some(n) = &*n
        {
            n.seen.fetch_add(1, Ordering::SeqCst);
        }
    });
}

/// Runs `f` on this thread's state. `None`: an event that came while another one is looked at (Windows asks again while
/// `SendInput` waits for other hooks), or a panic, which must not cross into Windows.
fn with(f: impl FnOnce(&mut State) -> bool) -> Option<bool> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        STATE.with(|s| {
            let mut s = s.try_borrow_mut().ok()?;
            let s = s.as_mut()?;
            if s.ended.load(Ordering::SeqCst) {
                // SAFETY: a number only. This thread ends, and the hooks with it.
                unsafe { PostQuitMessage(0) };
                return None;
            }
            Some(f(s))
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
        let device = by_hand(e.flags & LLMHF_INJECTED != 0, e.dwExtraInfo);
        let drop = match (who, did) {
            (MINE, _) => false,
            // In doubt against the guest.
            (GUEST, _) => {
                count();
                e.dwExtraInfo & PROBE != 0 || with(|s| s.guest(did)).unwrap_or(true)
            }
            (_, Did::Move(_)) if !device => false,
            (_, Did::Button(bit, true)) => {
                // The system swaps it again on its way out.
                let raw = match (swapped(), bit) {
                    (true, 1) => 4,
                    (true, 4) => 1,
                    _ => bit,
                };
                let down = BUTTONS.iter().find(|b| b.0 == raw);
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
        // As it came: a window may read the number of the key on the keyboard.
        let again = || {
            let flags = match k.extended {
                true => KEYEVENTF_EXTENDEDKEY,
                false => Default::default(),
            };
            (e.vkCode != 0).then(|| raw_key(e.vkCode, e.scanCode, flags, MINE))
        };
        let drop = match e.dwExtraInfo & WHO {
            MINE => false,
            GUEST => {
                count();
                e.dwExtraInfo & PROBE != 0 || with(|s| s.guest(did)).unwrap_or(true)
            }
            _ if down
                && e.vkCode == u32::from(VK_BACK.0)
                && is_down(VK_CONTROL)
                && is_down(VK_MENU) =>
            {
                with(|s| {
                    s.taken_back();
                    true
                })
                .unwrap_or(false)
            }
            _ if !by_hand(e.flags.contains(LLKHF_INJECTED), e.dwExtraInfo) => false,
            _ => with(|s| s.person(did, down.then(again).flatten())).unwrap_or(false),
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
    ended: Arc<AtomicBool>,
}

impl Hooks {
    fn start(news: Arc<News>, ours: Ours) -> Option<Hooks> {
        let (ready, rx) = sync_channel(1);
        let ended = Arc::new(AtomicBool::new(false));
        let (until, over) = (&news.until, &news.back);
        let state = State {
            fence: Fence::after(until.load(Ordering::SeqCst), over.load(Ordering::SeqCst)),
            news,
            ours,
            ended: Arc::clone(&ended),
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
            ended,
        })
    }
}

impl Drop for Hooks {
    fn drop(&mut self) {
        // If the message can't be sent, the next event ends the thread.
        self.ended.store(true, Ordering::SeqCst);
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
    // The system wants the same modifiers, neither less nor more, and a guest may hold some.
    const MORE: [HOT_KEY_MODIFIERS; 4] = [
        HOT_KEY_MODIFIERS(0),
        MOD_SHIFT,
        MOD_WIN,
        HOT_KEY_MODIFIERS(MOD_SHIFT.0 | MOD_WIN.0),
    ];
    let mut msg = MSG::default();
    NEWS.with(|n| *n.borrow_mut() = Some(Arc::clone(&state.news)));
    STATE.with(|s| *s.borrow_mut() = Some(state));
    // SAFETY: the procedures are plain functions of this program, and both hooks are removed by this thread before its
    // state goes. `msg` is a local; the first call makes the thread's queue before its number is given away.
    unsafe {
        let _ = PeekMessageW(&raw mut msg, None, 0, 0, PM_NOREMOVE);
        // Every event of this computer waits for this thread.
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
        let module = GetModuleHandleW(None).ok().map(Into::into);
        let mut all: [Option<HHOOK>; 2] = [
            SetWindowsHookExW(WH_MOUSE_LL, Some(on_mouse), module, 0).ok(),
            SetWindowsHookExW(WH_KEYBOARD_LL, Some(on_key), module, 0).ok(),
        ];
        // Another program may have it; the hook hears of it all the same.
        let hot: Vec<i32> = (1..)
            .zip(MORE)
            .filter(|(id, more)| {
                let keys = MOD_CONTROL | MOD_ALT | MOD_NOREPEAT | *more;
                RegisterHotKey(None, *id, keys, VK_BACK.0.into()).is_ok()
            })
            .map(|(id, _)| id)
            .collect();
        let both = all.iter().all(Option::is_some);
        let _ = ready.send(both.then(|| GetCurrentThreadId()));
        // The hooks run inside of this call.
        while both && GetMessageW(&raw mut msg, None, 0, 0).0 > 0 {
            if cfg!(test)
                && msg.message == LOSE
                && let Some(h) = all[msg.wParam.0].take()
            {
                let _ = UnhookWindowsHookEx(h);
            }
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
        for id in hot {
            let _ = UnregisterHotKey(None, id);
        }
    }
    STATE.with(|s| s.borrow_mut().take());
    NEWS.with(|n| n.borrow_mut().take());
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
    lost: u8,
}

/// After so many times control is over: on this computer nobody can look out for the person.
const LOST: u8 = 5;

impl Watched {
    /// `None`: the system doesn't let us look.
    pub fn start(ours: Ours, wake: Wake) -> Option<Watched> {
        let news = Arc::new(News {
            seen: AtomicU64::new(0),
            came: AtomicBool::new(false),
            until: AtomicU64::new(0),
            back: AtomicBool::new(false),
            left: AtomicBool::new(false),
            wake,
        });
        Some(Watched {
            hooks: Some(Hooks::start(Arc::clone(&news), ours.clone())?),
            news,
            ours,
            blind: None,
            lost: 0,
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
                self.lost = self.lost.saturating_add(1);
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
                if self.lost < LOST {
                    self.hooks = Hooks::start(Arc::clone(&self.news), self.ours.clone());
                }
                if self.hooks.is_none() {
                    self.news.back.store(true, Ordering::SeqCst);
                    (self.news.wake)();
                    return false;
                }
                self.blind = None;
                true
            }
        }
    }

    pub fn person(&self) -> Person {
        Person {
            came: self.news.came.swap(false, Ordering::SeqCst),
            busy: now() < self.news.until.load(Ordering::SeqCst),
            back: self.news.back.load(Ordering::SeqCst),
            left: self.news.left.swap(false, Ordering::SeqCst),
        }
    }

    /// The hooks go as Windows takes them, without a word.
    #[cfg(test)]
    fn lose(&mut self) {
        self.hooks = None;
    }

    /// The one for the mouse, or the one for the keys.
    #[cfg(test)]
    fn lose_one(&self, which: usize) {
        let id = self.hooks.as_ref().expect("hooks").id;
        // SAFETY: the number of our own thread, and a message that only the tests know.
        unsafe { PostThreadMessageW(id, LOSE, WPARAM(which), LPARAM(0)) }.expect("post");
    }
}

#[cfg(test)]
#[path = "win_person_tests.rs"]
mod tests;
