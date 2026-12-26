//! Where a monitor stands on this computer's desktop, in one unit for all monitors: points on macOS, pixels on Windows.
//!
//! GPUI's `PlatformDisplay::bounds` says 0,0 for every monitor on macOS, and on Windows it divides each monitor's
//! position by that monitor's own scale, so two monitors can't be compared. The ids are GPUI's `DisplayId`.

#![deny(unsafe_code)]

/// A monitor's place: left, top, width, height.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Place {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

/// Whether [`place`] can answer on this system.
pub const SUPPORTED: bool = cfg!(any(target_os = "macos", windows));

/// The place of monitor `id`; `None` if it isn't connected, and on Linux.
pub fn place(id: u64) -> Option<Place> {
    os::place(id).filter(|p| p.w > 0.0 && p.h > 0.0)
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
mod os {
    use super::Place;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CGRect {
        x: f64,
        y: f64,
        w: f64,
        h: f64,
    }

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGDisplayBounds(display: u32) -> CGRect;
    }

    pub fn place(id: u64) -> Option<Place> {
        let id = u32::try_from(id).ok()?;
        // SAFETY: takes any number; one that names no display gives an empty rectangle. `CGRect` is four doubles.
        let r = unsafe { CGDisplayBounds(id) };
        Some(Place {
            x: r.x,
            y: r.y,
            w: r.w,
            h: r.h,
        })
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
mod os {
    use super::Place;
    use std::ffi::c_void;

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct Rect {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }

    #[repr(C)]
    struct MonitorInfo {
        size: u32,
        monitor: Rect,
        work: Rect,
        flags: u32,
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetMonitorInfoW(monitor: *mut c_void, info: *mut MonitorInfo) -> i32;
    }

    pub fn place(id: u64) -> Option<Place> {
        let mut info = MonitorInfo {
            size: size_of::<MonitorInfo>() as u32,
            monitor: Rect::default(),
            work: Rect::default(),
            flags: 0,
        };
        // SAFETY: `info` is a MONITORINFO with its size set; a handle that names no monitor makes the call fail.
        let ok = unsafe { GetMonitorInfoW(id as usize as *mut c_void, &mut info) };
        let r = info.monitor;
        (ok != 0).then(|| Place {
            x: f64::from(r.left),
            y: f64::from(r.top),
            w: f64::from(r.right - r.left),
            h: f64::from(r.bottom - r.top),
        })
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
mod os {
    pub fn place(_: u64) -> Option<super::Place> {
        None
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_monitor_that_is_not_there_has_no_place() {
        assert_eq!(super::place(0xFFFF_FFF0), None);
        assert_eq!(super::place(u64::MAX), None);
    }
}
