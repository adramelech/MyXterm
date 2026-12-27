// Modified by the MyXterm project: see MYXTERM_PATCH.md. A display is a monitor (RandR 1.5), not the whole X screen.
use uuid::Uuid;
use x11rb::{
    connection::Connection as _,
    protocol::{
        randr::{self, ConnectionExt as _},
        xproto::{self, ConnectionExt as _},
    },
    xcb_ffi::XCBConnection,
};

use gpui::{Bounds, DisplayId, Pixels, PlatformDisplay, Point, point, px, size};

/// A monitor; the whole X screen where the server doesn't name its monitors.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct X11Display {
    id: u64,
    bounds: Bounds<Pixels>,
    uuid: Uuid,
    primary: bool,
}

/// What RandR says about one monitor.
struct Monitor {
    /// The atom of its name: the same as long as the X server runs, for as long as it is connected.
    atom: xproto::Atom,
    name: Vec<u8>,
    primary: bool,
    /// Position and size in pixels of the X screen.
    area: (i32, i32, u32, u32),
}

/// The X screen in a display's id. Its upper half is the monitor's name, or 0 for the whole screen.
pub(super) fn screen_of(id: DisplayId) -> usize {
    u64::from(id) as u32 as usize
}

fn from_monitors(
    screen_index: usize,
    screen_size: (u32, u32),
    scale_factor: f32,
    monitors: Option<Vec<Monitor>>,
) -> Vec<X11Display> {
    let to_bounds = |(x, y, w, h): (i32, i32, u32, u32)| {
        let scaled = |v: f32| px(v / scale_factor);
        Bounds::new(
            point(scaled(x as f32), scaled(y as f32)),
            size(scaled(w as f32), scaled(h as f32)),
        )
    };
    let named = monitors
        .filter(|all| !all.is_empty() && all.iter().all(|m| m.atom != 0 && !m.name.is_empty()));
    match named {
        Some(all) => all
            .into_iter()
            .filter(|m| m.area.2 > 0 && m.area.3 > 0)
            .map(|m| X11Display {
                id: u64::from(m.atom) << 32 | screen_index as u64,
                bounds: to_bounds(m.area),
                // As on Wayland: from the connector's name, so the same after a restart.
                uuid: Uuid::new_v5(&Uuid::NAMESPACE_DNS, &m.name),
                primary: m.primary,
            })
            .collect(),
        None => vec![X11Display {
            id: screen_index as u64,
            bounds: to_bounds((0, 0, screen_size.0, screen_size.1)),
            uuid: Uuid::nil(),
            primary: true,
        }],
    }
}

/// Asks to be told when monitors of any X screen change. Before the first [`read`], so that nothing is missed.
pub(super) fn watch(xcb: &XCBConnection) -> anyhow::Result<()> {
    // A client has to say which RandR it speaks before anything else.
    xcb.randr_query_version(1, 5)?.reply()?;
    for screen in &xcb.setup().roots {
        xcb.randr_select_input(
            screen.root,
            randr::NotifyMask::SCREEN_CHANGE
                | randr::NotifyMask::CRTC_CHANGE
                | randr::NotifyMask::OUTPUT_CHANGE,
        )?
        .check()?;
        // `xrandr --setmonitor` is told as a change of the root window only.
        xcb.change_window_attributes(
            screen.root,
            &xproto::ChangeWindowAttributesAux::new()
                .event_mask(xproto::EventMask::STRUCTURE_NOTIFY),
        )?
        .check()?;
    }
    Ok(())
}

fn monitors(xcb: &XCBConnection, root: xproto::Window) -> anyhow::Result<Vec<Monitor>> {
    let reply = xcb.randr_get_monitors(root, true)?.reply()?;
    let mut all = Vec::with_capacity(reply.monitors.len());
    for m in reply.monitors {
        all.push(Monitor {
            atom: m.name,
            name: xcb.get_atom_name(m.name)?.reply()?.name,
            primary: m.primary,
            area: (m.x.into(), m.y.into(), m.width.into(), m.height.into()),
        });
    }
    Ok(all)
}

/// The monitors of all X screens as they are now.
pub(super) fn read(xcb: &XCBConnection, scale_factor: f32) -> Vec<X11Display> {
    let mut all = Vec::new();
    for (index, screen) in xcb.setup().roots.iter().enumerate() {
        let known = monitors(xcb, screen.root)
            .inspect_err(|error| log::info!("X11: no list of monitors: {error:#}"))
            .ok();
        // The connection's own record of the size is the one from when it was made.
        let now = (xcb.get_geometry(screen.root).ok()).and_then(|cookie| cookie.reply().ok());
        let screen_size = now.map_or(
            (
                screen.width_in_pixels.into(),
                screen.height_in_pixels.into(),
            ),
            |g| (g.width.into(), g.height.into()),
        );
        all.extend(from_monitors(index, screen_size, scale_factor, known));
    }
    all
}

/// The main monitor of an X screen; its first one if none is.
pub(super) fn primary(all: &[X11Display], screen_index: usize) -> Option<&X11Display> {
    let mut here = all.iter().filter(|d| screen_of(d.id()) == screen_index);
    here.clone().find(|d| d.primary).or_else(|| here.next())
}

/// The monitor of an X screen under a point, else the nearest one.
pub(super) fn at(
    all: &[X11Display],
    screen_index: usize,
    at: Point<Pixels>,
) -> Option<&X11Display> {
    let away = |d: &X11Display| {
        let b = d.bounds;
        let dx = (b.left() - at.x).max(at.x - b.right()).max(px(0.));
        let dy = (b.top() - at.y).max(at.y - b.bottom()).max(px(0.));
        f32::from(dx).hypot(f32::from(dy))
    };
    let here = all.iter().filter(|d| screen_of(d.id()) == screen_index);
    here.clone()
        .find(|d| d.bounds.contains(&at))
        .or_else(|| here.min_by(|a, b| away(a).total_cmp(&away(b))))
}

impl PlatformDisplay for X11Display {
    // The refresh loop runs at one rate for the whole X screen (`update_refresh_loop`).
    fn refresh_interval(&self) -> Option<std::time::Duration> {
        None
    }

    fn id(&self) -> DisplayId {
        DisplayId::new(self.id)
    }

    fn uuid(&self) -> anyhow::Result<Uuid> {
        Ok(self.uuid)
    }

    fn bounds(&self) -> Bounds<Pixels> {
        self.bounds
    }
}

#[cfg(test)]
mod myxterm_tests {
    use super::*;

    fn monitor(atom: u32, name: &str, x: i32, w: u32, primary: bool) -> Monitor {
        Monitor {
            atom,
            name: name.as_bytes().to_vec(),
            primary,
            area: (x, 0, w, 1000),
        }
    }

    fn two() -> Vec<X11Display> {
        let all = vec![
            monitor(70, "HDMI-1", 0, 1000, false),
            monitor(71, "DP-1", 1000, 2000, true),
        ];
        from_monitors(0, (3000, 1000), 2.0, Some(all))
    }

    #[test]
    fn a_display_is_a_monitor() {
        let all = two();
        let left: Vec<f32> = all.iter().map(|d| f32::from(d.bounds.left())).collect();
        assert_eq!(left, [0.0, 500.0]);
        assert_eq!(all[1].bounds.size, size(px(1000.), px(500.)));
        assert_ne!(all[0].id(), all[1].id());
        assert_ne!(all[0].uuid, all[1].uuid);
        assert!(all.iter().all(|d| screen_of(d.id()) == 0));
        assert_eq!(primary(&all, 0), Some(&all[1]));
        assert_eq!(primary(&all, 1), None);
    }

    /// The ids stay when the list is read again in another order, and with another main monitor.
    #[test]
    fn a_monitor_keeps_its_id() {
        let all = two();
        let turned = vec![
            monitor(71, "DP-1", 0, 2000, false),
            monitor(70, "HDMI-1", 2000, 1000, true),
        ];
        let turned = from_monitors(0, (3000, 1000), 2.0, Some(turned));
        assert_eq!((all[0].id(), all[0].uuid), (turned[1].id(), turned[1].uuid));
        assert_eq!((all[1].id(), all[1].uuid), (turned[0].id(), turned[0].uuid));
    }

    #[test]
    fn a_point_beside_the_monitors_counts_for_the_nearest() {
        let all = two();
        let on = |x: f32, y: f32| at(&all, 0, point(px(x), px(y))).map(|d| d.id());
        assert_eq!(on(10., 10.), Some(all[0].id()));
        assert_eq!(on(500., 10.), Some(all[1].id()));
        assert_eq!(on(-50., 10.), Some(all[0].id()));
        assert_eq!(on(1600., 900.), Some(all[1].id()));
        assert_eq!(at(&all, 3, point(px(0.), px(0.))), None);
    }

    /// Without RandR 1.5 it is one display with the screen's number as its id, as before.
    #[test]
    fn a_server_without_monitors_has_one_display() {
        let nameless = vec![monitor(0, "", 0, 1000, true)];
        for unknown in [None, Some(Vec::new()), Some(nameless)] {
            let all = from_monitors(1, (3000, 1000), 1.0, unknown);
            assert_eq!(all.len(), 1);
            assert_eq!(all[0].id(), DisplayId::new(1));
            assert!(all[0].uuid.is_nil());
            assert_eq!(all[0].bounds.size.width, px(3000.));
        }
    }
}
