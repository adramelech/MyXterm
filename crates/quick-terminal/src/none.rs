//! A system without global keys known here.

use crate::{Chord, Fault, OnPress, Rect, Support};

pub(crate) struct HotKey;

pub(crate) fn support() -> Support {
    Support::Nothing
}

pub(crate) fn register(_: &Chord, _: OnPress) -> Result<HotKey, Fault> {
    Err(Fault::NoKey)
}

pub(crate) fn handle(_: raw_window_handle::RawWindowHandle) -> Option<isize> {
    None
}

pub(crate) fn pointer_area() -> Option<Rect> {
    None
}

pub(crate) fn show(_: isize, _: Rect) {}

pub(crate) fn hide(_: isize) {}

pub(crate) fn visible(_: isize) -> bool {
    false
}
