//! The Linux calls. GPUI's window and display connection come as raw handles; every `unsafe` block of the Linux build is in
//! this file and turns such a handle back into the X11 or Wayland library's own type, without taking ownership of it. The
//! caller keeps the window's connection open longer than the [`Held`] (`Grab::start` says so).

#![allow(unsafe_code)]

use raw_window_handle::{RawDisplayHandle, RawWindowHandle};

pub enum Held {
    X11 { _grab: x11::Grab },
    Wayland(wayland::Inhibitor),
}

impl Held {
    pub fn start(window: RawWindowHandle, display: RawDisplayHandle) -> Option<Held> {
        match (window, display) {
            (RawWindowHandle::Xcb(w), RawDisplayHandle::Xcb(d)) => {
                x11::Grab::start(d.connection?, w.window.get()).map(|_grab| Held::X11 { _grab })
            }
            (RawWindowHandle::Wayland(w), RawDisplayHandle::Wayland(d)) => {
                wayland::Inhibitor::start(d.display, w.surface).map(Held::Wayland)
            }
            _ => None,
        }
    }

    pub fn active(&self) -> bool {
        match self {
            Held::X11 { .. } => true,
            Held::Wayland(w) => w.active(),
        }
    }
}

mod x11 {
    use core::ffi::c_void;
    use std::ptr::NonNull;
    use x11rb::CURRENT_TIME;
    use x11rb::connection::Connection as _;
    use x11rb::protocol::xproto::{ConnectionExt as _, GrabMode, GrabStatus};
    use x11rb::xcb_ffi::XCBConnection;

    /// An active keyboard grab: the window manager's shortcuts don't fire, and every key goes to GPUI's window. The window
    /// has the keyboard already, so the server reports no change of focus. One that loses it later is told as always, and
    /// the view lets go.
    pub struct Grab {
        conn: XCBConnection,
    }

    impl Grab {
        pub fn start(connection: NonNull<c_void>, window: u32) -> Option<Grab> {
            // SAFETY: the pointer is GPUI's open `xcb_connection_t` (its display handle), which outlives this value
            // (`Grab::start` in lib.rs); `false`: it is not closed here.
            let conn =
                unsafe { XCBConnection::from_raw_xcb_connection(connection.as_ptr(), false) }
                    .ok()?;
            let reply = conn
                .grab_keyboard(true, window, CURRENT_TIME, GrabMode::ASYNC, GrabMode::ASYNC)
                .ok()?
                .reply()
                .ok()?;
            (reply.status == GrabStatus::SUCCESS).then_some(Grab { conn })
        }
    }

    impl Drop for Grab {
        fn drop(&mut self) {
            let _ = self.conn.ungrab_keyboard(CURRENT_TIME);
            let _ = self.conn.flush();
        }
    }
}

mod wayland {
    use core::ffi::c_void;
    use std::cell::RefCell;
    use std::mem::ManuallyDrop;
    use std::ptr::NonNull;
    use std::rc::Rc;
    use wayland_backend::client::{Backend, ObjectId};
    use wayland_client::globals::{GlobalListContents, registry_queue_init};
    use wayland_client::protocol::{wl_registry, wl_seat, wl_surface};
    use wayland_client::{Connection, Dispatch, EventQueue, Proxy as _, QueueHandle};
    use wayland_protocols::wp::keyboard_shortcuts_inhibit::zv1::client::{
        zwp_keyboard_shortcuts_inhibit_manager_v1::ZwpKeyboardShortcutsInhibitManagerV1 as Manager,
        zwp_keyboard_shortcuts_inhibitor_v1::{Event, ZwpKeyboardShortcutsInhibitorV1 as Handle},
    };

    /// Which inhibitor the compositor honours now (there is one at most).
    #[derive(Default)]
    struct State {
        active: Option<ObjectId>,
    }

    struct Bound {
        conn: Connection,
        queue: EventQueue<State>,
        state: State,
        seat: wl_seat::WlSeat,
        manager: Manager,
    }

    type Shared = Rc<RefCell<ManuallyDrop<Bound>>>;

    thread_local! {
        /// Asked for once per run, also where the desktop doesn't have it: a registry can't be given back. `ManuallyDrop`: the thread may end after GPUI closed
        /// the connection.
        static BOUND: RefCell<Option<(NonNull<c_void>, Option<Shared>)>> = const { RefCell::new(None) };
    }

    impl Bound {
        /// One round trip to the compositor, on a queue of its own; events for GPUI wait in GPUI's queue meanwhile.
        fn new(display: NonNull<c_void>) -> Option<Bound> {
            // SAFETY: GPUI's open `wl_display` (its display handle), not closed here; it is used only through a live
            // `Inhibitor`, which the caller drops before the connection ends.
            let backend = unsafe { Backend::from_foreign_display(display.as_ptr().cast()) };
            let conn = Connection::from_backend(backend);
            let (globals, queue) = registry_queue_init::<State>(&conn).ok()?;
            let qh = queue.handle();
            Some(Bound {
                seat: globals.bind(&qh, 1..=1, ()).ok()?,
                manager: globals.bind(&qh, 1..=1, ()).ok()?,
                conn,
                queue,
                state: State::default(),
            })
        }

        fn shared(display: NonNull<c_void>) -> Option<Shared> {
            BOUND.with(|b| {
                let mut b = b.borrow_mut();
                if b.as_ref().is_none_or(|(of, _)| *of != display) {
                    let new = Bound::new(display)
                        .map(|new| Rc::new(RefCell::new(ManuallyDrop::new(new))));
                    *b = Some((display, new));
                }
                b.as_ref().and_then(|(_, bound)| bound.clone())
            })
        }
    }

    pub struct Inhibitor {
        handle: Handle,
        bound: Shared,
    }

    impl Inhibitor {
        pub fn start(display: NonNull<c_void>, surface: NonNull<c_void>) -> Option<Inhibitor> {
            let bound = Bound::shared(display)?;
            let handle = {
                let b = bound.borrow();
                // SAFETY: GPUI's live `wl_surface` proxy (its window handle) on the same display; the interface is
                // checked by the call.
                let id = unsafe {
                    ObjectId::from_ptr(wl_surface::WlSurface::interface(), surface.as_ptr().cast())
                }
                .ok()?;
                let surface = wl_surface::WlSurface::from_id(&b.conn, id).ok()?;
                let handle =
                    (b.manager).inhibit_shortcuts(&surface, &b.seat, &b.queue.handle(), ());
                b.conn.flush().ok()?;
                handle
            };
            Some(Inhibitor { handle, bound })
        }

        /// What the compositor said last. GPUI reads the connection; this only takes what came for this queue.
        pub fn active(&self) -> bool {
            let mut b = self.bound.borrow_mut();
            let Bound { queue, state, .. } = &mut **b;
            let _ = queue.dispatch_pending(state);
            state.active.as_ref() == Some(&self.handle.id())
        }
    }

    impl Drop for Inhibitor {
        fn drop(&mut self) {
            self.handle.destroy();
            let _ = self.bound.borrow().conn.flush();
        }
    }

    impl Dispatch<Handle, ()> for State {
        fn event(
            state: &mut State,
            handle: &Handle,
            event: Event,
            (): &(),
            _: &Connection,
            _: &QueueHandle<State>,
        ) {
            match event {
                Event::Active => state.active = Some(handle.id()),
                Event::Inactive => state.active = None,
                _ => {}
            }
        }
    }

    impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
        fn event(
            _: &mut State,
            _: &wl_registry::WlRegistry,
            _: wl_registry::Event,
            _: &GlobalListContents,
            _: &Connection,
            _: &QueueHandle<State>,
        ) {
        }
    }

    impl Dispatch<wl_seat::WlSeat, ()> for State {
        fn event(
            _: &mut State,
            _: &wl_seat::WlSeat,
            _: wl_seat::Event,
            (): &(),
            _: &Connection,
            _: &QueueHandle<State>,
        ) {
        }
    }

    impl Dispatch<Manager, ()> for State {
        fn event(
            _: &mut State,
            _: &Manager,
            _: <Manager as wayland_client::Proxy>::Event,
            (): &(),
            _: &Connection,
            _: &QueueHandle<State>,
        ) {
        }
    }
}
