//! Windows: `Shell_NotifyIconW` on a thread with a message loop of its own, and hiding our own windows. Not verified by
//! hand.

use crate::{Look, OnTold, Row, Told};
use std::cell::{Cell, RefCell};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::mpsc;
use std::thread::JoinHandle;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_SETVERSION, NIN_SELECT,
    NOTIFYICON_VERSION_4, NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    DispatchMessageW, EndMenu, GetCursorPos, GetMessageTime, GetMessageW, GetSystemMetrics, HICON,
    IDI_APPLICATION, IMAGE_ICON, IsIconic, LR_SHARED, LoadIconW, LoadImageW, MF_SEPARATOR,
    MF_STRING, MSG, PostMessageW, PostQuitMessage, RegisterClassW, RegisterWindowMessageW,
    SM_CXSMICON, SM_CYSMICON, SW_HIDE, SW_RESTORE, SW_SHOW, SW_SHOWNA, SetForegroundWindow,
    ShowWindow, TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenuEx, WM_APP,
    WM_CONTEXTMENU, WM_DESTROY, WM_NULL, WNDCLASSW, WS_EX_TOOLWINDOW, WS_OVERLAPPED,
};
use windows::core::{PCWSTR, w};

/// From the icon.
const FROM_ICON: u32 = WM_APP + 1;
/// From [`Icon`]'s drop.
const GO: u32 = WM_APP + 2;
/// `NINF_KEY`: Enter or the space bar on the icon.
const NIN_KEYSELECT: u32 = NIN_SELECT | 1;
/// Enter on the icon is told twice.
const ONE_PRESS_MS: i32 = 400;
const UID: u32 = 1;

pub(crate) struct Icon {
    window: isize,
    join: Option<JoinHandle<()>>,
}

/// What the icon's thread knows. Its window belongs to this thread only.
struct Here {
    look: Look,
    on: OnTold,
    icon: HICON,
    /// "TaskbarCreated": Explorer started again and has no icons yet.
    taskbar: u32,
    pressed_at: Cell<Option<i32>>,
}

thread_local! {
    static HERE: RefCell<Option<std::rc::Rc<Here>>> = const { RefCell::new(None) };
}

impl Icon {
    pub(crate) fn put(look: Look, on: OnTold) -> Result<Icon, String> {
        let (tell, told) = mpsc::channel();
        let join = std::thread::Builder::new()
            .name("tray".into())
            .spawn(move || match window() {
                Ok(hwnd) => {
                    // SAFETY: plain values; 0 on failure, which no message has.
                    let taskbar = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };
                    let here = std::rc::Rc::new(Here {
                        look,
                        on,
                        icon: own_icon(),
                        taskbar,
                        pressed_at: Cell::new(None),
                    });
                    HERE.set(Some(here.clone()));
                    let _ = tell.send(Ok(hwnd.0 as isize));
                    (here.on)(Told::Here(add(hwnd, &here)));
                    listen();
                    HERE.set(None);
                }
                Err(e) => {
                    let _ = tell.send(Err(e.message()));
                }
            })
            .map_err(|e| e.to_string())?;
        let window = told.recv().map_err(|e| e.to_string())??;
        Ok(Icon {
            window,
            join: Some(join),
        })
    }
}

impl Drop for Icon {
    fn drop(&mut self) {
        // SAFETY: plain values; the call fails for a window that is gone.
        let told = unsafe { PostMessageW(Some(hwnd(self.window)), GO, WPARAM(0), LPARAM(0)) };
        if told.is_ok()
            && let Some(j) = self.join.take()
        {
            let _ = j.join();
        }
    }
}

fn hwnd(window: isize) -> HWND {
    HWND(window as *mut _)
}

/// A window that is never shown. Not a message-only one: those don't hear "TaskbarCreated".
fn window() -> windows::core::Result<HWND> {
    let class = w!("MyXtermTray");
    // SAFETY: the class outlives its window (it is never unregistered; registering it again fails and changes nothing);
    // `proc` has the documented signature.
    unsafe {
        let instance = GetModuleHandleW(None)?;
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(proc),
            hInstance: instance.into(),
            lpszClassName: class,
            ..Default::default()
        });
        CreateWindowExW(
            WS_EX_TOOLWINDOW,
            class,
            w!("MyXterm"),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(instance.into()),
            None,
        )
    }
}

/// The program's icon (build.rs gives it the number 1) in the size of the notification area.
fn own_icon() -> HICON {
    // SAFETY: a resource of this module, by number; shared, so nobody frees it.
    unsafe {
        let own = GetModuleHandleW(None).ok().and_then(|m| {
            LoadImageW(
                Some(m.into()),
                PCWSTR(std::ptr::without_provenance(1)),
                IMAGE_ICON,
                GetSystemMetrics(SM_CXSMICON),
                GetSystemMetrics(SM_CYSMICON),
                LR_SHARED,
            )
            .ok()
        });
        match own {
            Some(h) => HICON(h.0),
            None => LoadIconW(None, IDI_APPLICATION).unwrap_or_default(),
        }
    }
}

fn data(hwnd: HWND, here: &Here) -> NOTIFYICONDATAW {
    let mut d = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: UID,
        uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP,
        uCallbackMessage: FROM_ICON,
        hIcon: here.icon,
        ..Default::default()
    };
    // The last unit stays 0.
    let most = d.szTip.len() - 1;
    let mut at = 0;
    for c in here.look.tip.chars() {
        let mut pair = [0; 2];
        let units = c.encode_utf16(&mut pair);
        if at + units.len() > most {
            break;
        }
        d.szTip[at..at + units.len()].copy_from_slice(units);
        at += units.len();
    }
    d
}

fn add(hwnd: HWND, here: &Here) -> bool {
    let mut d = data(hwnd, here);
    // SAFETY: a filled structure of the size it says.
    unsafe {
        if !Shell_NotifyIconW(NIM_ADD, &d).as_bool() {
            return false;
        }
        d.Anonymous.uVersion = NOTIFYICON_VERSION_4;
        let _ = Shell_NotifyIconW(NIM_SETVERSION, &d);
    }
    true
}

/// The thread's loop, until its window is gone.
fn listen() {
    let mut msg = MSG::default();
    // SAFETY: a valid out pointer. 0 is WM_QUIT, -1 an error: both end the loop.
    while unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 > 0 {
        // SAFETY: the message just received.
        unsafe { DispatchMessageW(&msg) };
    }
}

extern "system" fn proc(hwnd: HWND, message: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    // A panic must not cross into the system.
    let done = catch_unwind(AssertUnwindSafe(|| {
        let here = HERE.with_borrow(|h| h.clone())?;
        handle(hwnd, message, lp, &here).then_some(LRESULT(0))
    }));
    match done {
        Ok(Some(r)) => r,
        // SAFETY: the arguments as they came.
        _ => unsafe { DefWindowProcW(hwnd, message, wp, lp) },
    }
}

fn handle(hwnd: HWND, message: u32, lp: LPARAM, here: &Here) -> bool {
    match message {
        FROM_ICON => match (lp.0 as u32) & 0xffff {
            NIN_SELECT | NIN_KEYSELECT => {
                // SAFETY: no arguments; the time of the message being handled.
                let now = unsafe { GetMessageTime() };
                let last = here.pressed_at.replace(Some(now));
                if last.is_none_or(|t| now.wrapping_sub(t) > ONE_PRESS_MS) {
                    (here.on)(Told::Pressed);
                }
            }
            WM_CONTEXTMENU => menu(hwnd, here),
            _ => {}
        },
        GO => {
            // SAFETY: our own icon, menu and window, on their thread.
            unsafe {
                let _ = EndMenu();
                let _ = Shell_NotifyIconW(NIM_DELETE, &data(hwnd, here));
                let _ = DestroyWindow(hwnd);
            }
        }
        // SAFETY: ends this thread's own loop.
        WM_DESTROY => unsafe { PostQuitMessage(0) },
        m if m == here.taskbar && m != 0 => (here.on)(Told::Here(add(hwnd, here))),
        _ => return false,
    }
    true
}

fn menu(hwnd: HWND, here: &Here) {
    // SAFETY: the menu is made, shown and destroyed here; every text lives until the call that copies it is over.
    let chosen = unsafe {
        let Ok(menu) = CreatePopupMenu() else { return };
        for (row, text) in here.look.rows() {
            if row.starts_group() {
                let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            }
            // `&` marks an access key; two are one.
            let text: Vec<u16> = (text.replace('&', "&&").encode_utf16())
                .chain([0])
                .collect();
            let _ = AppendMenuW(menu, MF_STRING, row.id() as usize, PCWSTR(text.as_ptr()));
        }
        let mut at = POINT::default();
        let _ = GetCursorPos(&mut at);
        // Without this the menu stays open when the user clicks elsewhere (documented for TrackPopupMenu).
        let _ = SetForegroundWindow(hwnd);
        let chosen = TrackPopupMenuEx(
            menu,
            (TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON).0,
            at.x,
            at.y,
            hwnd,
            None,
        );
        let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(menu);
        chosen
    };
    if let Some(row) = Row::of(chosen.0 as isize) {
        (here.on)(Told::Chosen(row));
    }
}

pub(crate) fn show_program() {}

pub(crate) fn hide(window: isize) {
    // SAFETY: plain values; a stale handle makes the call fail.
    let _ = unsafe { ShowWindow(hwnd(window), SW_HIDE) };
}

pub(crate) fn show(window: isize, front: bool) {
    let hwnd = hwnd(window);
    // SAFETY: as in `hide`. The click on the icon was this process's, so it may take the foreground.
    unsafe {
        // As it was, also maximized; one that was minimized is opened.
        let _ = ShowWindow(hwnd, if front { SW_SHOW } else { SW_SHOWNA });
        if front {
            if IsIconic(hwnd).as_bool() {
                let _ = ShowWindow(hwnd, SW_RESTORE);
            }
            let _ = SetForegroundWindow(hwnd);
        }
    }
}
