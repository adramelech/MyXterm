//! The size a VNC desktop is drawn in (PROTO-114): fitted to the tab, or a number of device pixels per remote pixel. The
//! part of a desktop larger than the tab follows the pointer ([`tiles::place_zoomed`]).

use super::*;

/// Device pixels per 100 remote pixels; `None`: fitted.
pub(super) const SIZES: [(&str, Option<u16>); 5] = [
    ("vnc-size-fit", None),
    ("vnc-size-50", Some(50)),
    ("vnc-size-100", Some(100)),
    ("vnc-size-150", Some(150)),
    ("vnc-size-200", Some(200)),
];

/// The size and where the pointer was last.
#[derive(Clone, Copy, Default, PartialEq)]
pub(super) struct Zoom {
    percent: Option<u16>,
    pointer: gpui::Point<Pixels>,
}

impl Zoom {
    pub(super) fn place(
        self,
        bounds: Bounds<Pixels>,
        remote: (u16, u16),
        device: f32,
    ) -> tiles::Placed {
        match self.percent {
            None => tiles::place(bounds, remote, device),
            Some(p) => tiles::place_zoomed(bounds, remote, device, p, self.pointer),
        }
    }
}

pub(super) fn label(percent: Option<u16>) -> String {
    match percent {
        None => tr!(ctx = "desktop size", "Fit").into(),
        // l10n: not-ui a number
        Some(p) => format!("{p} %"),
    }
}

impl VncView {
    pub(super) fn placed(&self) -> tiles::Placed {
        (self.zoom).place(self.bounds.get(), self.remote, self.device.get())
    }

    /// The pointer is at `pos`: a desktop larger than the tab follows it, before the point is looked up.
    pub(super) fn pan(&mut self, pos: gpui::Point<Pixels>, cx: &mut Context<Self>) {
        let before = self.zoom;
        self.zoom.pointer = pos;
        let place = |z: Zoom| z.place(self.bounds.get(), self.remote, self.device.get());
        if matches!(self.phase, Phase::Connected) && place(before) != place(self.zoom) {
            cx.notify();
        }
    }

    pub(super) fn set_zoom(&mut self, percent: Option<u16>, cx: &mut Context<Self>) {
        self.zoom.percent = percent;
        self.menu = None;
        cx.notify();
    }

    pub(super) fn zoom_label(&self) -> String {
        label(self.zoom.percent)
    }

    pub(super) fn zoomed(&self) -> Option<u16> {
        self.zoom.percent
    }
}
