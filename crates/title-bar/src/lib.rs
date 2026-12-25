//! The native Windows title bar's light/dark mode (BUG-058).
//!
//! Windows draws the title bar of a window with server-side decorations light unless the window asks for the dark one
//! with `DwmSetWindowAttribute(DWMWA_USE_IMMERSIVE_DARK_MODE)`. GPUI sets it from the Windows app mode when the window
//! opens and whenever that mode changes; MyXterm's own theme (Dark, Light, High contrast, or "follow system") decides
//! instead, so the app calls [`set_dark`] after GPUI, every time its effective theme changes.
//!
//! macOS and Linux: nothing to do ([`set_dark`] returns `false`). macOS draws its title bar from the window's
//! appearance; on Linux the window manager draws it.
//!
//! This crate exists so that the `unsafe` this OS call needs lives in one small reviewed file and the rest of the app
//! stays `#![forbid(unsafe_code)]` (the same arrangement as `myxterm-kbd-probe`). It changes nothing but this one
//! attribute of the window it is given.

#![deny(unsafe_code)]

/// Asks Windows to draw the title bar of window `hwnd` (a Win32 `HWND`) dark (`true`) or light (`false`). Returns
/// whether Windows accepted it. Windows 10 before 1809 has no such attribute and answers with an error: the bar keeps
/// its look. An invalid handle is an error too, never undefined behaviour. No-op (`false`) off Windows.
/// When accepted, the window frame is redrawn at once (issue #356: Windows 10 in light mode kept a white bar over a
/// dark app until the window was minimized and restored).
pub fn set_dark(hwnd: isize, dark: bool) -> bool {
    imp::set_dark(hwnd, dark)
}

#[cfg(windows)]
#[allow(unsafe_code)]
mod imp {
    use std::ffi::c_void;

    /// `DWMWA_USE_IMMERSIVE_DARK_MODE` (dwmapi.h), Windows 10 20H1 and later.
    const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
    /// The same attribute's number in Windows 10 1809 to 1909 (never documented by Microsoft; an error elsewhere).
    const DARK_MODE_BEFORE_20H1: u32 = 19;
    const WM_NCACTIVATE: u32 = 0x0086;

    /// `SetWindowPos` flags (winuser.h): keep size, place, Z order and activation; only recompute the frame.
    const SWP_NOSIZE: u32 = 0x0001;
    const SWP_NOMOVE: u32 = 0x0002;
    const SWP_NOZORDER: u32 = 0x0004;
    const SWP_NOACTIVATE: u32 = 0x0010;
    const SWP_FRAMECHANGED: u32 = 0x0020;
    /// The frame is redrawn and nothing else about the window changes.
    pub(crate) const REDRAW_FRAME: u32 =
        SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE;

    #[link(name = "dwmapi")]
    unsafe extern "system" {
        fn DwmSetWindowAttribute(
            hwnd: isize,
            attribute: u32,
            value: *const c_void,
            size: u32,
        ) -> i32;
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn SetWindowPos(
            hwnd: isize,
            insert_after: isize,
            x: i32,
            y: i32,
            cx: i32,
            cy: i32,
            flags: u32,
        ) -> i32;
        fn GetForegroundWindow() -> isize;
        fn DefWindowProcW(hwnd: isize, msg: u32, wparam: usize, lparam: isize) -> isize;
    }

    fn ask(hwnd: isize, attribute: u32, dark: bool) -> bool {
        // A Win32 BOOL.
        let value: i32 = i32::from(dark);
        // SAFETY: `value` is a live, aligned 4-byte BOOL for the duration of the call and `size` says exactly that;
        // DWM only reads it. A stale or foreign HWND makes the call fail with an HRESULT, it is not dereferenced by us.
        let hr = unsafe {
            DwmSetWindowAttribute(
                hwnd,
                attribute,
                (&raw const value).cast::<c_void>(),
                std::mem::size_of::<i32>() as u32,
            )
        };
        hr >= 0
    }

    pub fn set_dark(hwnd: isize, dark: bool) -> bool {
        if hwnd == 0 {
            return false;
        }
        if !ask(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, dark)
            && !ask(hwnd, DARK_MODE_BEFORE_20H1, dark)
        {
            return false;
        }
        // Size, place, Z order and focus stay as they are (the flags say so), so nothing moves and no focus is taken.
        // SAFETY: plain values only; an invalid HWND makes the call fail, it is not dereferenced by us.
        let _ = unsafe { SetWindowPos(hwnd, 0, 0, 0, 0, 0, REDRAW_FRAME) };
        // On Windows 10 the frame change alone left the bar white (issue #356, 0.1.5): it takes the new colours when it
        // is drawn as active or inactive anew. Both, ending with what is true. Straight to the default procedure: this
        // is drawing only, the app's own window procedure must not take it for a real change of activation.
        // SAFETY: plain values only, on the thread that owns the window; an invalid HWND is ignored by Windows.
        unsafe {
            let active = usize::from(GetForegroundWindow() == hwnd);
            DefWindowProcW(hwnd, WM_NCACTIVATE, 1 - active, 0);
            DefWindowProcW(hwnd, WM_NCACTIVATE, active, 0);
        }
        true
    }
}

#[cfg(not(windows))]
mod imp {
    pub fn set_dark(_hwnd: isize, _dark: bool) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Issue #356: the frame redraw changes nothing else about the window (no move, size, Z order or focus).
    #[cfg(windows)]
    #[test]
    fn the_frame_redraw_keeps_the_window_where_it_is() {
        assert_eq!(
            imp::REDRAW_FRAME,
            0x0020 | 0x0002 | 0x0001 | 0x0004 | 0x0010
        );
    }

    #[test]
    fn a_null_window_is_refused() {
        assert!(!set_dark(0, true));
        assert!(!set_dark(0, false));
    }
}
