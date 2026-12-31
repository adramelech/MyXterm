//! What the checks need from Windows: the picture on the screen, typed keys, a window behind ours, memory.

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    time::Duration,
};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        System::{LibraryLoader::GetModuleHandleW, ProcessStatus::*, Threading::*},
        UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
    },
    core::w,
};

pub const MAGENTA: [u8; 3] = [255, 0, 255];

/// The screen as people see it, with everything the desktop composes.
pub fn screen(r: RECT) -> Option<image::RgbImage> {
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    unsafe {
        let dc = GetDC(None);
        let mem = CreateCompatibleDC(Some(dc));
        let bmp = CreateCompatibleBitmap(dc, w, h);
        let old = SelectObject(mem, bmp.into());
        let ok = BitBlt(mem, 0, 0, w, h, Some(dc), r.left, r.top, SRCCOPY).is_ok();
        let mut info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut data = vec![0_u8; (w * h * 4) as usize];
        let lines = GetDIBits(
            mem,
            bmp,
            0,
            h as u32,
            Some(data.as_mut_ptr().cast()),
            &mut info,
            DIB_RGB_COLORS,
        );
        SelectObject(mem, old);
        let _ = DeleteObject(bmp.into());
        let _ = DeleteDC(mem);
        ReleaseDC(None, dc);
        if !ok || lines == 0 {
            return None;
        }
        image::RgbImage::from_raw(
            w as u32,
            h as u32,
            data.chunks_exact(4)
                .flat_map(|p| [p[2], p[1], p[0]])
                .collect(),
        )
    }
}

pub fn near(a: [u8; 3], b: [u8; 3]) -> bool {
    a.iter().zip(b).all(|(a, b)| a.abs_diff(b) < 24)
}

pub fn pixel(x: i32, y: i32) -> [u8; 3] {
    screen(RECT {
        left: x,
        top: y,
        right: x + 1,
        bottom: y + 1,
    })
    .map_or([1, 2, 3], |i| i.get_pixel(0, 0).0)
}

/// A magenta window that takes no focus: where it shines through ours, ours has a see-through pixel.
pub fn marker(r: RECT) -> HWND {
    unsafe extern "system" fn proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        unsafe { DefWindowProcW(h, m, w, l) }
    }
    unsafe {
        let class = WNDCLASSW {
            lpfnWndProc: Some(proc),
            hInstance: GetModuleHandleW(None).unwrap().into(),
            hbrBackground: CreateSolidBrush(COLORREF(0x00ff_00ff)),
            lpszClassName: w!("mxspike-marker"),
            ..Default::default()
        };
        RegisterClassW(&class);
        CreateWindowExW(
            WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
            w!("mxspike-marker"),
            w!("marker"),
            WS_POPUP | WS_VISIBLE,
            r.left,
            r.top,
            r.right - r.left,
            r.bottom - r.top,
            None,
            None,
            Some(class.hInstance),
            None,
        )
        .expect("the marker window")
    }
}

pub fn put_behind(marker: HWND, front: HWND) {
    unsafe {
        let _ = SetWindowPos(
            marker,
            Some(front),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
    }
}

/// Looks at one part of the screen all the time and counts pictures with the marker's colour in them.
pub struct Watch {
    stop: Arc<AtomicBool>,
    pub seen: Arc<AtomicU32>,
    pub pictures: Arc<AtomicU32>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl Watch {
    pub fn start(r: RECT, name: &'static str) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let (seen, pictures) = (Arc::new(AtomicU32::new(0)), Arc::new(AtomicU32::new(0)));
        let worker = {
            let (stop, seen, pictures) = (stop.clone(), seen.clone(), pictures.clone());
            std::thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    if let Some(i) = screen(r) {
                        pictures.fetch_add(1, Ordering::Relaxed);
                        if i.pixels().any(|p| near(p.0, MAGENTA))
                            && seen.fetch_add(1, Ordering::Relaxed) == 0
                        {
                            let _ = i.save(format!("see-through-{name}.png"));
                        }
                    }
                    std::thread::sleep(Duration::from_millis(4));
                }
            })
        };
        Self {
            stop,
            seen,
            pictures,
            worker: Some(worker),
        }
    }
    /// (pictures with the marker, pictures)
    pub fn end(mut self) -> (u32, u32) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(w) = self.worker.take() {
            let _ = w.join();
        }
        (
            self.seen.load(Ordering::Relaxed),
            self.pictures.load(Ordering::Relaxed),
        )
    }
}

fn send(inputs: &[INPUT]) -> bool {
    unsafe { SendInput(inputs, size_of::<INPUT>() as i32) as usize == inputs.len() }
}

fn key(vk: VIRTUAL_KEY, up: bool) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: unsafe { MapVirtualKeyW(vk.0.into(), MAPVK_VK_TO_VSC) } as u16,
                dwFlags: if up {
                    KEYEVENTF_KEYUP
                } else {
                    Default::default()
                },
                ..Default::default()
            },
        },
    }
}

/// Types letters and digits, with nothing between the strokes.
pub fn typed(text: &str) -> bool {
    let keys: Vec<INPUT> = text
        .to_ascii_uppercase()
        .bytes()
        .flat_map(|b| {
            [
                key(VIRTUAL_KEY(b.into()), false),
                key(VIRTUAL_KEY(b.into()), true),
            ]
        })
        .collect();
    send(&keys)
}

/// Holds `mods` while `text` is typed, then types `after`, all in one go.
pub fn chord(mods: &[VIRTUAL_KEY], text: &str, after: &str) -> bool {
    let mut keys: Vec<INPUT> = mods.iter().map(|m| key(*m, false)).collect();
    let strokes = |t: &str| {
        t.to_ascii_uppercase()
            .bytes()
            .flat_map(|b| {
                [
                    key(VIRTUAL_KEY(b.into()), false),
                    key(VIRTUAL_KEY(b.into()), true),
                ]
            })
            .collect::<Vec<_>>()
    };
    keys.extend(strokes(text));
    keys.extend(mods.iter().rev().map(|m| key(*m, true)));
    keys.extend(strokes(after));
    send(&keys)
}

pub fn press(vk: VIRTUAL_KEY) -> bool {
    send(&[key(vk, false), key(vk, true)])
}

pub fn point_at(x: i32, y: i32) {
    unsafe {
        let _ = SetCursorPos(x, y);
    }
    // A real move, so that messages are sent for it.
    let step = |dx| INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dwFlags: MOUSEEVENTF_MOVE,
                ..Default::default()
            },
        },
    };
    send(&[step(1), step(-1)]);
}

pub fn button(down: bool) {
    send(&[INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dwFlags: if down {
                    MOUSEEVENTF_LEFTDOWN
                } else {
                    MOUSEEVENTF_LEFTUP
                },
                ..Default::default()
            },
        },
    }]);
}

pub fn wheel(notches: i32) {
    send(&[INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                mouseData: (notches * 120) as u32,
                dwFlags: MOUSEEVENTF_WHEEL,
                ..Default::default()
            },
        },
    }]);
}

/// The window that has the keyboard, and its class.
pub fn keyboard_owner() -> (isize, String) {
    unsafe {
        let mut info = GUITHREADINFO {
            cbSize: size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        let _ = GetGUIThreadInfo(0, &mut info);
        (info.hwndFocus.0 as isize, class_of(info.hwndFocus))
    }
}

pub fn class_of(h: HWND) -> String {
    let mut name = [0_u16; 128];
    let n = unsafe { GetClassNameW(h, &mut name) };
    String::from_utf16_lossy(&name[..n.max(0) as usize])
}

/// Visible top-level windows of the system: class, title, rectangle, process.
pub fn windows() -> Vec<(isize, String, String, RECT, u32)> {
    unsafe extern "system" fn each(h: HWND, l: LPARAM) -> windows_core::BOOL {
        unsafe {
            if IsWindowVisible(h).as_bool() {
                let all = &mut *(l.0 as *mut Vec<(isize, String, String, RECT, u32)>);
                let mut title = [0_u16; 200];
                let n = GetWindowTextW(h, &mut title).max(0) as usize;
                let mut r = RECT::default();
                let _ = GetWindowRect(h, &mut r);
                let mut pid = 0;
                GetWindowThreadProcessId(h, Some(&mut pid));
                all.push((
                    h.0 as isize,
                    class_of(h),
                    String::from_utf16_lossy(&title[..n]),
                    r,
                    pid,
                ));
            }
        }
        true.into()
    }
    let mut all = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&raw mut all as isize));
    }
    all
}

/// Private memory in MB and processor time in ms of a process.
pub fn cost(pid: u32) -> Option<(u64, u64)> {
    unsafe {
        let p = OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ,
            false,
            pid,
        )
        .or_else(|_| OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid))
        .ok()?;
        let mut m = PROCESS_MEMORY_COUNTERS_EX::default();
        let ok = GetProcessMemoryInfo(
            p,
            (&raw mut m).cast(),
            size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
        );
        let [mut a, mut b, mut k, mut u] = [FILETIME::default(); 4];
        let _ = GetProcessTimes(p, &mut a, &mut b, &mut k, &mut u);
        let _ = CloseHandle(p);
        ok.ok()?;
        let t =
            |f: FILETIME| (u64::from(f.dwHighDateTime) << 32 | u64::from(f.dwLowDateTime)) / 10_000;
        Some((m.PrivateUsage as u64 / 1_048_576, t(k) + t(u)))
    }
}
