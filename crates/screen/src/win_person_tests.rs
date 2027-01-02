//! On a real desktop: two windows, a guest's hand, and a "person" whose input has another mark. They use the one mouse
//! of this computer, so they run only when asked for, one after the other.

use std::sync::{Mutex, MutexGuard, PoisonError};

use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_MOVE, MOUSEEVENTF_VIRTUALDESK, ReleaseCapture, SetCapture,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GWLP_USERDATA, GetWindowLongPtrW, IDC_ARROW,
    LoadCursorW, RegisterClassW, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
    SM_YVIRTUALSCREEN, SetForegroundWindow, SetWindowLongPtrW, WNDCLASSW, WS_EX_TOPMOST, WS_POPUP,
    WS_VISIBLE,
};
use windows::core::w;

use super::*;
use crate::input::Rules;
use crate::win::{Ours, WinDesk, monitors};
use crate::{Hand, Hit};
use myxterm_keysym::named;

/// Another program's mark.
const PERSON: usize = 0x1234_5678;
const A: (i32, i32) = (150, 150);
const B: (i32, i32) = (450, 150);

/// Window 1 or 2, the message, and what was held with it.
static HEARD: Mutex<Vec<(isize, u32, usize)>> = Mutex::new(Vec::new());

fn heard() -> MutexGuard<'static, Vec<(isize, u32, usize)>> {
    HEARD.lock().unwrap_or_else(PoisonError::into_inner)
}

/// As an edit field does it: a press takes the mouse until the button goes up.
unsafe extern "system" fn proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    // SAFETY: the arguments this procedure was given.
    unsafe {
        let n = GetWindowLongPtrW(h, GWLP_USERDATA);
        match msg {
            WM_LBUTTONDOWN => {
                SetCapture(h);
                heard().push((n, msg, wp.0));
            }
            WM_LBUTTONUP => {
                let _ = ReleaseCapture();
                heard().push((n, msg, wp.0));
            }
            _ => {}
        }
        DefWindowProcW(h, msg, wp, lp)
    }
}

fn windows() {
    let (ready, rx) = sync_channel(1);
    std::thread::spawn(move || {
        // SAFETY: a class and two windows of this thread, which takes their messages until the test's end.
        unsafe {
            let class = w!("MyXtermPersonTest");
            let module = GetModuleHandleW(None).expect("module");
            RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(proc),
                hInstance: module.into(),
                lpszClassName: class,
                hCursor: LoadCursorW(None, IDC_ARROW).expect("cursor"),
                ..Default::default()
            });
            let mut all = Vec::new();
            for (n, (x, y)) in [(1, A), (2, B)] {
                let window = CreateWindowExW(
                    WS_EX_TOPMOST,
                    class,
                    None,
                    WS_POPUP | WS_VISIBLE,
                    x - 100,
                    y - 100,
                    200,
                    200,
                    None,
                    None,
                    Some(module.into()),
                    None,
                )
                .expect("window");
                SetWindowLongPtrW(window, GWLP_USERDATA, n);
                all.push(window);
            }
            let _ = SetForegroundWindow(all[0]);
            ready.send(()).expect("ready");
            let mut msg = MSG::default();
            while GetMessageW(&raw mut msg, None, 0, 0).0 > 0 {
                DispatchMessageW(&raw const msg);
            }
        }
    });
    rx.recv().expect("windows");
    settle();
}

fn settle() {
    std::thread::sleep(Duration::from_millis(150));
}

fn send(all: &[INPUT]) {
    // SAFETY: whole INPUTs, and their size.
    let n = unsafe { SendInput(all, size_of::<INPUT>() as i32) };
    assert_eq!(n as usize, all.len());
    settle();
}

fn goes_to((x, y): (i32, i32)) -> INPUT {
    // SAFETY: numbers only.
    let m = |i| unsafe { GetSystemMetrics(i) };
    let at = |v: i32, from, size: i32| ((v - from) * 65536 + size - 1) / size;
    let flags = MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK;
    let x = at(x, m(SM_XVIRTUALSCREEN), m(SM_CXVIRTUALSCREEN));
    let y = at(y, m(SM_YVIRTUALSCREEN), m(SM_CYVIRTUALSCREEN));
    mouse(flags, x, y, 0, PERSON)
}

/// The person goes to the other window and clicks.
fn clicks(at: (i32, i32)) {
    let button = |flags| mouse(flags, 0, 0, 0, PERSON);
    send(&[goes_to(at)]);
    send(&[button(MOUSEEVENTF_LEFTDOWN)]);
    send(&[button(MOUSEEVENTF_LEFTUP)]);
}

fn persons_key(k: VIRTUAL_KEY, down: bool) {
    let code = u8::try_from(k.0).expect("code");
    let mut i = key(
        Vk {
            code,
            extended: false,
        },
        down,
    );
    i.Anonymous.ki.dwExtraInfo = PERSON;
    send(&[i]);
}

fn is_down(code: i32) -> bool {
    // SAFETY: a number only.
    unsafe { GetAsyncKeyState(code) < 0 }
}

fn desk(watched: bool) -> Rules<WinDesk> {
    let m = monitors().into_iter().find(|m| m.first).expect("monitor");
    assert_eq!((m.x, m.y), (0, 0));
    let mut desk = match watched {
        true => WinDesk::for_guest(Ours::default(), || {}).expect("hooks"),
        false => WinDesk::new(Ours::default()),
    };
    desk.only = Some(std::process::id());
    Rules::new(desk, m)
}

/// Row 1 of the hand tests: Shift, Ctrl and the left button.
fn holds(hand: &mut Rules<WinDesk>) {
    let at = (A.0 as u16, A.1 as u16);
    assert_eq!(hand.pointer(at.0, at.1, 1), Hit::Done);
    settle();
    assert_eq!(hand.key(named::SHIFT_L, true), Hit::Done);
    assert_eq!(hand.key(named::CONTROL_L, true), Hit::Done);
    settle();
    assert!(is_down(0x10) && is_down(0x11) && is_down(1));
    assert_eq!(
        heard().drain(..).map(|h| (h.0, h.1)).collect::<Vec<_>>(),
        [(1, WM_LBUTTONDOWN)]
    );
}

/// The fault of the hand test, without the cure: the window under the guest's button gets the person's click.
#[test]
#[ignore = "moves the mouse of this computer"]
fn moves_the_mouse_a_held_button_swallows_the_persons_click() {
    windows();
    let mut hand = desk(false);
    holds(&mut hand);
    clicks(B);
    let got: Vec<_> = heard().drain(..).collect();
    assert!(!got.is_empty() && got.iter().all(|h| h.0 == 1), "{got:x?}");
    drop(hand);
    settle();
    heard().clear();
    clicks(B);
    let got: Vec<_> = heard().drain(..).map(|h| (h.0, h.1)).collect();
    assert_eq!(got, [(2, WM_LBUTTONDOWN), (2, WM_LBUTTONUP)]);
}

#[test]
#[ignore = "moves the mouse of this computer"]
fn moves_the_mouse_the_persons_click_arrives() {
    windows();
    let mut hand = desk(true);
    for _ in 0..3 {
        holds(&mut hand);
        clicks(B);
        // The guest's button goes up where it was pressed, with Shift and Ctrl; the click comes whole and without them.
        let got: Vec<_> = heard().drain(..).collect();
        let want = [
            (1, WM_LBUTTONUP, 4 | 8),
            (2, WM_LBUTTONDOWN, 1),
            (2, WM_LBUTTONUP, 0),
        ];
        assert_eq!(got, want);
        assert!(!is_down(0x10) && !is_down(0x11) && !is_down(1));
        let p = hand.person();
        assert!(p.came && p.busy && !p.back, "{p:?}");
        // What the keeper didn't hear of yet, and the guest's late end of a press.
        hand.pointer(A.0 as u16, A.1 as u16, 1);
        hand.pointer(A.0 as u16, A.1 as u16, 0);
        hand.key(named::SHIFT_L, true);
        settle();
        assert!(heard().is_empty() && !is_down(0x10) && !is_down(1));
        hand.forget();
        std::thread::sleep(Duration::from_millis(crate::person::REST + 200));
        assert!(!hand.person().busy);
    }
}

#[test]
#[ignore = "moves the mouse of this computer"]
fn moves_the_mouse_the_key_takes_back() {
    windows();
    let mut hand = desk(true);
    holds(&mut hand);
    // Nobody asks the hand: as if everything else hung.
    persons_key(VK_CONTROL, true);
    persons_key(VK_MENU, true);
    persons_key(VK_BACK, true);
    assert!(!is_down(0x10) && !is_down(1), "the guest's hands are empty");
    for k in [VK_BACK, VK_MENU, VK_CONTROL] {
        persons_key(k, false);
    }
    assert_eq!(
        heard().drain(..).map(|h| (h.0, h.1)).collect::<Vec<_>>(),
        [(1, WM_LBUTTONUP)]
    );
    std::thread::sleep(Duration::from_millis(crate::person::REST + 200));
    hand.forget();
    hand.pointer(B.0 as u16, B.1 as u16, 1);
    hand.key(named::SHIFT_L, true);
    settle();
    assert!(heard().is_empty() && !is_down(0x10) && !is_down(1));
    assert!(hand.person().back);
}

/// Windows takes hooks away without a word.
#[test]
#[ignore = "moves the mouse of this computer"]
fn moves_the_mouse_nothing_is_held_without_hooks() {
    windows();
    let mut hand = desk(true);
    hand.desk.watch.as_mut().expect("watch").lose();
    let at = (A.0 as u16, A.1 as u16);
    assert_eq!(hand.pointer(at.0, at.1, 1), Hit::Unwatched);
    settle();
    assert!(!is_down(1));
    assert!(hand.held().is_empty());
    assert_eq!(hand.key(named::SHIFT_L, true), Hit::Unwatched);
    assert!(!is_down(0x10));
    // They are set anew, and the guest presses again.
    std::thread::sleep(AGAIN + Duration::from_millis(100));
    assert_eq!(hand.pointer(at.0, at.1, 0), Hit::Done);
    settle();
    heard().clear();
    holds(&mut hand);
    clicks(B);
    assert!(heard().iter().any(|h| (h.0, h.1) == (2, WM_LBUTTONDOWN)));
}
