//! The drag as Windows sees it. No test shows a dialog: nothing is dropped where a file of that name is.

use super::*;
use crate::Inside;
use std::sync::atomic::AtomicU32;
use std::time::Instant;
use windows::Win32::Foundation::{LRESULT, POINTL, RECT};
use windows::Win32::System::Com::ISequentialStream;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Ole::{
    IDropTarget, IDropTarget_Impl, RegisterDragDrop, ReleaseStgMedium, RevokeDragDrop,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_MOUSE, MOUSE_EVENT_FLAGS, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_LEFTDOWN,
    MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MOVE, MOUSEINPUT, SendInput, SetCapture,
};
use windows::Win32::UI::Shell::{BHID_SFUIObject, IShellItem, SHCreateItemFromParsingName};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, EnumWindows, GetClassNameW,
    GetWindowRect, GetWindowTextW, HWND_TOPMOST, IsWindowVisible, MSG, PM_REMOVE, PeekMessageW,
    RegisterClassW, SM_CXSCREEN, SM_CYSCREEN, SWP_SHOWWINDOW, SetForegroundWindow, SetWindowPos,
    TranslateMessage, WINDOW_EX_STYLE, WM_CLOSE, WM_LBUTTONDOWN, WNDCLASSW, WS_POPUP, WS_VISIBLE,
};
use windows::core::w;

const LONG: Duration = Duration::from_secs(60);

/// A folder of its own for each test, removed at the end.
struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Dir {
        static N: AtomicU32 = AtomicU32::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let d = std::env::temp_dir().join(format!("mxdrag-{}-{n}-{name}", std::process::id()));
        std::fs::create_dir_all(&d).expect("a folder");
        Dir(d)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn same(s: &str) -> Option<String> {
    Some(s.to_string())
}

fn file(name: &str, size: u64) -> Item {
    Item {
        size,
        modified: Some(1_700_000_000),
        ..Item::new(name, false)
    }
}

/// More than one read of any stream.
fn big() -> Vec<u8> {
    (0..3_000_017_u32).map(|i| (i % 251) as u8).collect()
}

/// What the app does: writes what is asked for, or fails it. Returns the names asked for, in order, once Windows is
/// done with the drag.
fn app(
    mut rx: UnboundedReceiver<Message>,
    items: Vec<Item>,
) -> std::thread::JoinHandle<Vec<String>> {
    std::thread::spawn(move || {
        let mut asked = Vec::new();
        let end = Instant::now() + LONG;
        while Instant::now() < end {
            match rx.try_recv() {
                Ok(Message::Write { index, dir, reply }) => {
                    let i = &items[index];
                    let to = dir.join(&i.remote_name);
                    asked.push(i.remote_name.clone());
                    if i.remote_name == "lost.txt" {
                        reply.send(Outcome::Failed("the connection was lost".into()));
                        continue;
                    }
                    if i.is_dir {
                        std::fs::create_dir(&to).expect("a folder");
                        for e in &i.inside {
                            let p = to.join(e.path.replace('/', "\\"));
                            match e.is_dir {
                                true => std::fs::create_dir(p).expect("a folder"),
                                false => std::fs::write(p, &e.path).expect("a file"),
                            }
                        }
                    } else {
                        std::fs::write(&to, big()).expect("a file");
                    }
                    reply.send(Outcome::Done);
                }
                Ok(Message::Ended { .. }) => return asked,
                Err(_) => std::thread::sleep(Duration::from_millis(5)),
            }
        }
        panic!("Windows never ended the drag");
    })
}

/// The object of a drag of `items`, as the thread that drags has it.
fn object(items: &[Item], staging: &Dir) -> (Arc<Shared>, IDataObject, UnboundedReceiver<Message>) {
    let (tx, rx) = unbounded();
    let entries = listing::entries(items, same).expect("fits");
    let shared = Arc::new(Shared::new(entries, items.len(), staging.0.clone(), tx));
    let data = make_data(shared.clone()).expect("an object");
    let stream = std::mem::ManuallyDrop::new(data.0);
    // SAFETY: as in `drag_thread`; the test's thread has OLE.
    let data = unsafe { CoGetInterfaceAndReleaseStream(&*stream) }.expect("a proxy");
    (shared, data, rx)
}

fn ask(format: u16, tymed: i32, lindex: i32) -> FORMATETC {
    FORMATETC {
        cfFormat: format,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex,
        tymed: tymed as u32,
    }
}

/// Handles this thread's messages until `done`.
fn pump(mut done: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + LONG;
    while Instant::now() < end {
        let mut m = MSG::default();
        // SAFETY: `m` lives through the calls.
        unsafe {
            while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&m);
                DispatchMessageW(&m);
            }
        }
        if done() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    false
}

/// Reads all of entry `index`.
fn contents(data: &IDataObject, index: i32) -> windows::core::Result<Vec<u8>> {
    let f = Formats::new();
    // SAFETY: the medium is released after its stream was read; `buf` is as long as said.
    unsafe {
        let mut m = data.GetData(&ask(f.contents, TYMED_ISTREAM.0, index))?;
        let s: ISequentialStream = (*m.u.pstm).clone().expect("a stream").cast()?;
        let (mut all, mut buf) = (Vec::new(), vec![0_u8; 65_536]);
        loop {
            let mut n = 0;
            s.Read(buf.as_mut_ptr().cast(), buf.len() as u32, Some(&mut n))
                .ok()?;
            if n == 0 {
                break;
            }
            all.extend_from_slice(&buf[..n as usize]);
        }
        drop(s);
        ReleaseStgMedium(&mut m);
        Ok(all)
    }
}

/// While the pointer only passes over, a target gets the names and nothing is downloaded; no real path is ever offered.
#[test]
fn before_the_drop_there_are_names_and_no_contents() {
    // SAFETY: undone at the end, after the objects are gone.
    unsafe { OleInitialize(None) }.expect("OLE");
    let staging = Dir::new("names");
    let items = [file("a.txt", 3)];
    let (shared, data, mut rx) = object(&items, &staging);
    let f = Formats::new();
    // SAFETY: valid formats.
    unsafe {
        let list = ask(f.list, TYMED_HGLOBAL.0, -1);
        assert_eq!(data.QueryGetData(&list), S_OK);
        let mut m = data.GetData(&list).expect("the list");
        ReleaseStgMedium(&mut m);
        const CF_HDROP: u16 = 15;
        assert_ne!(data.QueryGetData(&ask(CF_HDROP, TYMED_HGLOBAL.0, -1)), S_OK);
    }
    assert!(contents(&data, 0).is_err());
    assert!(rx.try_recv().is_err(), "nothing was asked of the app");
    // Let go outside of everything: the app hears that it is over.
    drop(data);
    assert!(pump(|| matches!(rx.try_recv(), Ok(Message::Ended { .. }))));
    drop(shared);
    // SAFETY: see above.
    unsafe { OleUninitialize() };
}

/// The app closed its tab: whoever waits gets an answer.
#[test]
fn a_cancelled_drag_answers_who_waits() {
    // SAFETY: undone at the end, after the objects are gone.
    unsafe { OleInitialize(None) }.expect("OLE");
    let staging = Dir::new("cancel");
    let (shared, data, mut rx) = object(&[file("a.txt", 3)], &staging);
    shared.dropped.store(true, Ordering::Release);
    let stop = std::thread::spawn(move || {
        let end = Instant::now() + LONG;
        while Instant::now() < end {
            if let Ok(Message::Write { reply, .. }) = rx.try_recv() {
                drop(Keep(shared));
                drop(reply);
                return true;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        false
    });
    assert_eq!(contents(&data, 0).expect_err("cancelled").code(), E_ABORT);
    assert!(stop.join().expect("ended"));
    drop(data);
    // SAFETY: see above.
    unsafe { OleUninitialize() };
}

/// Closes what this process shows, as a person would: Explorer's own code asks here when a file fails. Class and title
/// of each. (One process for each test: nextest.)
fn close_dialogs() -> Vec<String> {
    extern "system" fn each(h: HWND, all: LPARAM) -> BOOL {
        // SAFETY: `all` is the list below, which lives through the call that calls this.
        let all = unsafe { &mut *(all.0 as *mut Vec<String>) };
        let (mut pid, mut class, mut title) = (0, [0; 128], [0; 128]);
        // SAFETY: the places live through the calls.
        unsafe {
            GetWindowThreadProcessId(h, Some(&mut pid));
            if pid == std::process::id() && IsWindowVisible(h).as_bool() {
                let c = GetClassNameW(h, &mut class) as usize;
                let t = GetWindowTextW(h, &mut title) as usize;
                let text = |s: &[u16]| String::from_utf16_lossy(s);
                all.push(format!("{} {}", text(&class[..c]), text(&title[..t])));
                let _ = PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        }
        true.into()
    }
    let mut all = Vec::new();
    // SAFETY: `all` lives through the call.
    let _ = unsafe { EnumWindows(Some(each), LPARAM((&raw mut all) as isize)) };
    all
}

/// Drops `items` on a new folder with Explorer's own code: the folder and what the app was asked for.
fn drop_on_a_folder(items: Vec<Item>) -> (Dir, Vec<String>) {
    // SAFETY: undone at the end, after the objects are gone.
    unsafe { OleInitialize(None) }.expect("OLE");
    let (staging, target) = (Dir::new("staging"), Dir::new("target"));
    let (shared, data, rx) = object(&items, &staging);
    let app = app(rx, items);
    let wide: Vec<u16> = target.0.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: valid pointers through the calls, on a thread with OLE.
    unsafe {
        let folder: IShellItem =
            SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None).expect("the folder");
        let onto: IDropTarget = folder
            .BindToHandler(None, &BHID_SFUIObject)
            .expect("a target");
        let at = POINTL::default();
        let mut effect = DROPEFFECT_COPY;
        onto.DragEnter(&data, MK_LBUTTON, at, &mut effect)
            .expect("enter");
        assert_eq!(effect, DROPEFFECT_COPY, "Explorer takes the drag");
        shared.dropped.store(true, Ordering::Release);
        onto.Drop(&data, MK_LBUTTON, at, &mut effect).expect("drop");
    }
    drop(data);
    let (mut shown, mut looked) = (Vec::new(), Instant::now());
    let over = pump(|| {
        if looked.elapsed() > Duration::from_millis(500) {
            looked = Instant::now();
            shown.extend(close_dialogs());
        }
        app.is_finished()
    });
    eprintln!("closed: {shown:?}");
    assert!(over, "Explorer finished");
    let asked = app.join().expect("the app");
    // SAFETY: see above.
    unsafe { OleUninitialize() };
    (target, asked)
}

/// Explorer's own code takes the drop: files and folders arrive whole, a file that is longer now than in the list too.
#[test]
fn explorer_copies_what_was_dropped_on_a_folder() {
    let inside = |path: &str, is_dir| Inside {
        path: path.into(),
        is_dir,
        size: path.len() as u64,
        modified: None,
    };
    let items = vec![
        file("whole.bin", big().len() as u64),
        file("grown.log", 1000),
        Item {
            inside: vec![
                inside("empty", true),
                inside("sub", true),
                inside("sub/x.txt", false),
                inside("y.txt", false),
            ],
            ..Item::new("folder", true)
        },
    ];
    let (target, asked) = drop_on_a_folder(items);
    let got = |name: &str| std::fs::read(target.0.join(name));
    assert!(
        got("whole.bin").is_ok_and(|b| b == big()),
        "asked for: {asked:?}"
    );
    assert!(
        got("grown.log").is_ok_and(|b| b == big()),
        "a file that grew"
    );
    assert_eq!(got("folder\\sub\\x.txt").expect("a file"), b"sub/x.txt");
    assert_eq!(got("folder\\y.txt").expect("a file"), b"y.txt");
    assert!(target.0.join("folder\\empty").is_dir());
}

/// A file that couldn't be downloaded gives an error and no contents, however often it is asked for; the others arrive.
#[test]
fn a_failed_download_gives_an_error_and_no_contents() {
    // SAFETY: undone at the end, after the objects are gone.
    unsafe { OleInitialize(None) }.expect("OLE");
    let staging = Dir::new("lost");
    let items = vec![file("lost.txt", 10), file("whole.bin", big().len() as u64)];
    let (shared, data, rx) = object(&items, &staging);
    let app = app(rx, items);
    shared.dropped.store(true, Ordering::Release);
    for _ in 0..2 {
        assert_eq!(contents(&data, 0).expect_err("lost").code(), E_FAIL);
    }
    assert!(contents(&data, 1).is_ok_and(|b| b == big()));
    drop(data);
    assert!(pump(|| app.is_finished()), "the object is gone");
    assert_eq!(app.join().expect("the app"), ["lost.txt", "whole.bin"]);
    // SAFETY: see above.
    unsafe { OleUninitialize() };
}

/// The same with Explorer's own code: nothing is under the name.
#[test]
fn a_failed_download_leaves_nothing_in_the_folder() {
    let (target, asked) = drop_on_a_folder(vec![file("lost.txt", 10)]);
    assert_eq!(asked, ["lost.txt"]);
    assert!(!target.0.join("lost.txt").exists());
}

/// A window that takes a drop, and what it saw.
#[implement(IDropTarget)]
struct Target {
    got: mpsc::Sender<windows::core::Result<Vec<u8>>>,
}

impl IDropTarget_Impl for Target_Impl {
    fn DragEnter(
        &self,
        _: Ref<IDataObject>,
        _: MODIFIERKEYS_FLAGS,
        _: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> windows::core::Result<()> {
        // SAFETY: OLE gives a valid pointer.
        unsafe { *effect = DROPEFFECT_COPY };
        Ok(())
    }

    fn DragOver(
        &self,
        _: MODIFIERKEYS_FLAGS,
        _: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> windows::core::Result<()> {
        // SAFETY: OLE gives a valid pointer.
        unsafe { *effect = DROPEFFECT_COPY };
        Ok(())
    }

    fn DragLeave(&self) -> windows::core::Result<()> {
        Ok(())
    }

    fn Drop(
        &self,
        data: Ref<IDataObject>,
        _: MODIFIERKEYS_FLAGS,
        _: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> windows::core::Result<()> {
        // SAFETY: OLE gives a valid pointer.
        unsafe { *effect = DROPEFFECT_COPY };
        let _ = self.got.send(contents(data.ok()?, 0));
        Ok(())
    }
}

extern "system" fn proc(w: HWND, m: u32, a: WPARAM, b: LPARAM) -> LRESULT {
    // SAFETY: the arguments Windows gave; the capture is what GPUI's window does on a press.
    unsafe {
        if m == WM_LBUTTONDOWN {
            SetCapture(w);
        }
        DefWindowProcW(w, m, a, b)
    }
}

/// A plain window of this thread at `x`.
fn window(x: i32) -> HWND {
    // SAFETY: constants and values that live through the calls.
    unsafe {
        let module = GetModuleHandleW(None).expect("this program");
        let class = WNDCLASSW {
            lpfnWndProc: Some(proc),
            hInstance: module.into(),
            lpszClassName: w!("mxdrag-test"),
            ..Default::default()
        };
        RegisterClassW(&class); // the second time it is there already
        let h = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("mxdrag-test"),
            w!("drag"),
            WS_POPUP | WS_VISIBLE,
            x,
            100,
            200,
            200,
            None,
            None,
            Some(module.into()),
            None,
        )
        .expect("a window");
        SetWindowPos(h, Some(HWND_TOPMOST), x, 100, 200, 200, SWP_SHOWWINDOW).expect("on top");
        h
    }
}

/// The mouse at (x, y) of the first screen, with `flags`. False: this desktop takes no input.
fn mouse(x: i32, y: i32, flags: MOUSE_EVENT_FLAGS) -> bool {
    // SAFETY: one input of the size said.
    unsafe {
        let (w, h) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
        let input = INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx: x * 65_535 / (w - 1).max(1),
                    dy: y * 65_535 / (h - 1).max(1),
                    dwFlags: flags | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_MOVE,
                    ..Default::default()
                },
            },
        };
        SendInput(&[input], size_of::<INPUT>() as i32) == 1
    }
}

struct Handle(isize);

impl HasWindowHandle for Handle {
    fn window_handle(
        &self,
    ) -> Result<raw_window_handle::WindowHandle<'_>, raw_window_handle::HandleError> {
        let h = std::num::NonZeroIsize::new(self.0).expect("a window");
        let raw = RawWindowHandle::Win32(raw_window_handle::Win32WindowHandle::new(h));
        // SAFETY: the window lives through the test.
        Ok(unsafe { raw_window_handle::WindowHandle::borrow_raw(raw) })
    }
}

/// A whole drag with a real mouse, from one window to one of another thread: the window it starts in keeps handling its
/// messages, the drop comes when the button goes up, and the window hears that it went up. Needs a desktop that takes
/// input; CI asks for it with `MYXTERM_DRAG_DESKTOP=1`.
#[test]
fn a_drag_with_the_mouse_ends_in_a_drop() {
    if std::env::var_os("MYXTERM_DRAG_DESKTOP").is_none() {
        eprintln!("not run: MYXTERM_DRAG_DESKTOP is not set");
        return;
    }
    let (tx, got) = mpsc::channel();
    let (ready, place) = mpsc::channel();
    let stop = Arc::new(AtomicBool::new(false));
    let stopped = stop.clone();
    let other = std::thread::spawn(move || {
        // SAFETY: undone at the end of the thread.
        unsafe {
            OleInitialize(None).expect("OLE");
            let h = window(500);
            let target: IDropTarget = Target { got: tx }.into();
            RegisterDragDrop(h, &target).expect("a target");
            let mut r = RECT::default();
            GetWindowRect(h, &mut r).expect("its place");
            ready.send((r.left + 100, r.top + 100)).expect("the test");
            pump(|| stopped.load(Ordering::Acquire));
            let _ = RevokeDragDrop(h);
            let _ = DestroyWindow(h);
            drop(target);
            OleUninitialize();
        }
    });
    let to = place.recv_timeout(LONG).expect("the other window");
    let from = window(100);
    // SAFETY: a window of this thread.
    let _ = unsafe { SetForegroundWindow(from) };
    assert!(
        mouse(200, 200, MOUSE_EVENT_FLAGS(0)),
        "the desktop takes input"
    );
    pump_for(200);
    assert!(mouse(200, 200, MOUSEEVENTF_LEFTDOWN));
    assert!(pump(button_down), "the button is down");
    pump_for(100);

    let staging = Dir::new("mouse");
    let items = vec![file("whole.bin", big().len() as u64)];
    let armed = arm(&Handle(from.0 as isize)).expect("the button is down");
    let session = begin(armed, &items, same, staging.0.clone()).expect("the drag runs");
    let app = app(session.messages, items);
    for step in 1..=10 {
        mouse(200 + (to.0 - 200) * step / 10, 200, MOUSE_EVENT_FLAGS(0));
        pump_for(40);
    }
    assert!(got.try_recv().is_err(), "no drop while the button is down");
    mouse(to.0, to.1, MOUSEEVENTF_LEFTUP);
    let mut dropped = None;
    let mut up = false;
    assert!(
        pump(|| {
            dropped = dropped.take().or_else(|| got.try_recv().ok());
            dropped.is_some()
        }),
        "a drop"
    );
    let bytes = dropped.expect("a drop").expect("contents");
    assert!(bytes == big(), "{} bytes", bytes.len());
    let mut m = MSG::default();
    let end = Instant::now() + Duration::from_secs(5);
    while !up && Instant::now() < end {
        // SAFETY: `m` lives through the call.
        up = unsafe { PeekMessageW(&mut m, Some(from), WM_LBUTTONUP, WM_LBUTTONUP, PM_REMOVE) }
            .as_bool();
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(up, "the window hears that the button went up");
    assert!(pump(|| app.is_finished()));
    assert_eq!(app.join().expect("the app"), ["whole.bin"]);
    drop(session.keep);
    stop.store(true, Ordering::Release);
    let _ = other.join();
    // SAFETY: a window of this thread.
    let _ = unsafe { DestroyWindow(from) };
}

fn pump_for(ms: u64) {
    let end = Instant::now() + Duration::from_millis(ms);
    pump(|| Instant::now() >= end);
}
