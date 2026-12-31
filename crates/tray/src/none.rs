//! No icon on this system.

use crate::{Look, OnTold};

pub(crate) struct Icon;

impl Icon {
    pub(crate) fn put(_: Look, _: OnTold) -> Result<Icon, String> {
        Err("unsupported".into())
    }
}

pub(crate) fn show_program() {}

pub(crate) fn hide(_: isize) {}

pub(crate) fn show(_: isize, _: bool) {}
