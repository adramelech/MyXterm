//! On a real desktop: two windows, a guest's hand, and a "person" whose input has another mark: [`PERSON`] as an on-screen
//! keyboard or another program would do it, [`HAND`] taken for a real mouse or keyboard. A real one is a matter of the hand
//! tests. They use the one mouse of this computer, so they run only when asked for, one after the other.

use std::sync::{Mutex, MutexGuard, PoisonError};

use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_MOVE, MOUSEEVENTF_VIRTUALDESK, ReleaseCapture, SetCapture,
    SwapMouseButton,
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
/// In the tests a program's input with this mark counts as a real mouse or keyboard.
const HAND: usize = DEVICE;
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
            // The number of the key on the keyboard is in the second word.
            WM_KEYDOWN | WM_SYSKEYDOWN => heard().push((n, msg, lp.0 as usize >> 16 & 0xff)),
            WM_RBUTTONDOWN => heard().push((n, msg, wp.0)),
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

fn goes_to((x, y): (i32, i32), who: usize) -> INPUT {
    // SAFETY: numbers only.
    let m = |i| unsafe { GetSystemMetrics(i) };
    let at = |v: i32, from, size: i32| ((v - from) * 65536 + size - 1) / size;
    let flags = MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK;
    let x = at(x, m(SM_XVIRTUALSCREEN), m(SM_CXVIRTUALSCREEN));
    let y = at(y, m(SM_YVIRTUALSCREEN), m(SM_CYVIRTUALSCREEN));
    mouse(flags, x, y, 0, who)
}

/// The person's first button, whichever that is.
fn first(down: bool, who: usize) -> INPUT {
    let flags = match (swapped(), down) {
        (false, true) => MOUSEEVENTF_LEFTDOWN,
        (false, false) => MOUSEEVENTF_LEFTUP,
        (true, true) => MOUSEEVENTF_RIGHTDOWN,
        (true, false) => MOUSEEVENTF_RIGHTUP,
    };
    mouse(flags, 0, 0, 0, who)
}

/// The person goes to a window and clicks.
fn clicks(at: (i32, i32), who: usize) {
    send(&[goes_to(at, who)]);
    send(&[first(true, who)]);
    send(&[first(false, who)]);
}

fn types(k: VIRTUAL_KEY, scan: u32, down: bool, who: usize) {
    let flags = match down {
        true => KEYBD_EVENT_FLAGS(0),
        false => KEYEVENTF_KEYUP,
    };
    send(&[raw_key(k.0.into(), scan, flags, who)]);
}

const SHIFT: VIRTUAL_KEY = VIRTUAL_KEY(0x10);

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

fn points(hand: &mut Rules<WinDesk>, at: (i32, i32), buttons: u8) -> Hit {
    hand.pointer(at.0 as u16, at.1 as u16, buttons)
}

/// Only what was pressed, without the modifiers.
fn presses() -> Vec<(isize, u32)> {
    heard().drain(..).map(|h| (h.0, h.1)).collect()
}

/// Row 1 of the hand tests: Shift, Ctrl and the left button.
fn holds(hand: &mut Rules<WinDesk>) {
    assert_eq!(points(hand, A, 1), Hit::Done);
    settle();
    assert_eq!(presses(), [(1, WM_LBUTTONDOWN)]);
    assert_eq!(hand.key(named::SHIFT_L, true), Hit::Done);
    assert_eq!(hand.key(named::CONTROL_L, true), Hit::Done);
    settle();
    assert!(is_down(SHIFT) && is_down(VK_CONTROL));
    assert_ne!(is_down(VK_LBUTTON), is_down(VK_RBUTTON));
    heard().clear();
}

fn empty_hands() -> bool {
    ![SHIFT, VK_CONTROL, VK_LBUTTON, VK_RBUTTON]
        .into_iter()
        .any(is_down)
}

fn rests() {
    std::thread::sleep(Duration::from_millis(crate::person::REST + 200));
}

const CLICK: [(isize, u32); 2] = [(2, WM_LBUTTONDOWN), (2, WM_LBUTTONUP)];

/// The fault of the hand test, without the cure: the window under the guest's button gets the person's click. The end of
/// that click is the end of the guest's press, too, so the next one arrives.
#[test]
#[ignore = "moves the mouse of this computer"]
fn moves_the_mouse_a_held_button_swallows_the_persons_click() {
    windows();
    let mut hand = desk(false);
    holds(&mut hand);
    clicks(B, PERSON);
    let got = presses();
    assert!(!got.is_empty() && got.iter().all(|h| h.0 == 1), "{got:x?}");
    clicks(B, PERSON);
    assert_eq!(presses(), CLICK);
    drop(hand);
    settle();
    assert!(empty_hands());

    // Keys alone keep nobody's click away.
    heard().clear();
    let mut hand = desk(false);
    assert_eq!(hand.key(named::SHIFT_L, true), Hit::Done);
    assert_eq!(hand.key(named::CONTROL_L, true), Hit::Done);
    clicks(B, PERSON);
    let got: Vec<_> = presses()
        .into_iter()
        .filter(|h| h.1 != WM_KEYDOWN)
        .collect();
    assert_eq!(got, CLICK);
}

fn a_click_arrives() {
    let mut hand = desk(true);
    for who in [PERSON, HAND, PERSON, HAND] {
        holds(&mut hand);
        clicks(B, who);
        // The guest's button goes up where it was pressed; the click comes whole, and without the guest's Shift and Ctrl.
        let got: Vec<_> = heard().drain(..).collect();
        let want = [
            (1, WM_LBUTTONUP, 4 | 8),
            (2, WM_LBUTTONDOWN, 1),
            (2, WM_LBUTTONUP, 0),
        ];
        assert_eq!(got, want, "{who:x}");
        assert!(empty_hands());
        let p = hand.person();
        assert!(p.came && p.busy && !p.back && !p.left, "{p:?}");
        // What the keeper didn't hear of yet, and the guest's late end of a press.
        points(&mut hand, A, 1);
        points(&mut hand, A, 0);
        hand.key(named::SHIFT_L, true);
        settle();
        assert!(presses().is_empty() && empty_hands());
        hand.forget();
        rests();
        assert!(!hand.person().busy);
    }
}

#[test]
#[ignore = "moves the mouse of this computer"]
fn moves_the_mouse_the_persons_click_arrives() {
    windows();
    a_click_arrives();
}

/// For left-handed people the system swaps the buttons.
#[test]
#[ignore = "moves the mouse of this computer, and swaps its buttons for a moment"]
fn moves_the_mouse_the_persons_click_arrives_from_the_other_button() {
    struct Back(bool);
    impl Drop for Back {
        fn drop(&mut self) {
            // SAFETY: a flag.
            let _ = unsafe { SwapMouseButton(self.0) };
        }
    }
    windows();
    let _back = Back(swapped());
    // SAFETY: a flag.
    let _ = unsafe { SwapMouseButton(true) };
    assert!(swapped());
    a_click_arrives();
}

/// The person's key comes once, as it was, after the guest's keys went up.
#[test]
#[ignore = "moves the mouse of this computer"]
fn moves_the_mouse_the_persons_key_arrives() {
    const J: VIRTUAL_KEY = VIRTUAL_KEY(0x4a);
    windows();
    let mut hand = desk(true);
    holds(&mut hand);
    // Another number on the keyboard than this layout has for it.
    types(J, 0x55, true, HAND);
    types(J, 0x55, false, HAND);
    assert!(empty_hands());
    let keys: Vec<_> = heard().drain(..).filter(|h| h.1 == WM_KEYDOWN).collect();
    let last = keys.last().copied();
    assert_eq!(last, Some((1, WM_KEYDOWN, 0x55)), "{keys:x?}");
    assert_eq!(keys.iter().filter(|k| k.2 == 0x55).count(), 1);
}

/// A key or button that the person holds is not the guest's to let go, however long the person is still.
#[test]
#[ignore = "moves the mouse of this computer"]
fn moves_the_mouse_what_the_person_holds_stays_down() {
    windows();
    let mut hand = desk(true);
    clicks(A, PERSON);
    types(SHIFT, 0x2a, true, HAND);
    rests();
    assert_eq!(hand.key(named::SHIFT_L, true), Hit::Done);
    assert_eq!(hand.key(named::SHIFT_L, false), Hit::Done);
    settle();
    assert!(is_down(SHIFT));
    types(SHIFT, 0x2a, false, HAND);
    assert!(!is_down(SHIFT));
}

#[test]
#[ignore = "moves the mouse of this computer"]
fn moves_the_mouse_the_key_takes_back() {
    windows();
    for who in [PERSON, HAND] {
        let mut hand = desk(true);
        holds(&mut hand);
        // Nobody asks the hand: as if everything else hung.
        types(VK_CONTROL, 0x1d, true, who);
        types(VK_MENU, 0x38, true, who);
        types(VK_BACK, 0x0e, true, who);
        assert!(!is_down(SHIFT) && !is_down(VK_LBUTTON));
        for (k, scan) in [(VK_BACK, 0x0e), (VK_MENU, 0x38), (VK_CONTROL, 0x1d)] {
            types(k, scan, false, who);
        }
        rests();
        heard().clear();
        hand.forget();
        points(&mut hand, B, 1);
        hand.key(named::SHIFT_L, true);
        settle();
        assert!(presses().is_empty() && empty_hands());
        assert!(hand.person().back);
    }
}

/// Windows takes hooks away without a word.
#[test]
#[ignore = "moves the mouse of this computer"]
fn moves_the_mouse_nothing_is_held_without_hooks() {
    windows();
    let mut hand = desk(true);
    holds(&mut hand);
    assert!(hand.watched());
    hand.desk.watch.as_mut().expect("watch").lose();
    // Nothing new is pressed: the look twice a second finds it.
    assert!(!hand.watched());
    settle();
    assert!(empty_hands() && hand.held().is_empty());
    // Nor is anything pressed now.
    points(&mut hand, A, 0);
    assert_eq!(points(&mut hand, A, 1), Hit::Unwatched);
    assert_eq!(hand.key(named::SHIFT_L, true), Hit::Unwatched);
    settle();
    assert!(empty_hands());
    // They are set anew, and the guest presses again.
    std::thread::sleep(AGAIN + Duration::from_millis(100));
    assert_eq!(points(&mut hand, A, 0), Hit::Done);
    settle();
    heard().clear();
    holds(&mut hand);
    clicks(B, PERSON);
    assert!(presses().contains(&CLICK[0]));
}

/// One of them may go alone.
#[test]
#[ignore = "moves the mouse of this computer"]
fn moves_the_mouse_each_hook_is_looked_after() {
    windows();
    for one in [0, 1] {
        let mut hand = desk(true);
        holds(&mut hand);
        hand.desk.watch.as_ref().expect("watch").lose_one(one);
        settle();
        assert!(!hand.watched(), "{one}");
        settle();
        assert!(empty_hands());
        heard().clear();
    }
}
