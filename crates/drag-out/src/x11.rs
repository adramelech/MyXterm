//! A drag of remote files on X11 with "direct save" (XDS, `XdndDirectSave0`): the file manager says which folder the
//! drop went to, and the app's own download writes there. Nothing is downloaded before the drop. No `unsafe` here.
//!
//! GPUI's connection holds the pointer while the button is down and GPUI has no outbound drag on X11, so this source
//! has a connection and a small unmapped window of its own, on a thread that lives as long as the drag. It asks the
//! server where the pointer is (every 15 ms, only during a drag) and talks XDND to the window under it.
//!
//! XDS carries one name. The folder is what matters: as file-roller does, every dragged entry goes into the folder that
//! the answer names. A file manager without XDS refuses the drag, and the app shows its notice.

use crate::{Item, Message, Reply, destination};
use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{Duration, Instant};
use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ClientMessageEvent, ConnectionExt as _, CreateWindowAux, EventMask, KeyButMask,
    PropMode, SELECTION_NOTIFY_EVENT, SelectionNotifyEvent, SelectionRequestEvent, Window,
    WindowClass,
};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

type Failed = Box<dyn std::error::Error + Send + Sync>;

x11rb::atom_manager! {
    Atoms: AtomsCookie {
        XdndAware, XdndEnter, XdndPosition, XdndStatus, XdndLeave, XdndDrop, XdndFinished, XdndSelection,
        XdndActionCopy, XdndDirectSave0, TARGETS,
        TEXT_PLAIN: b"text/plain",
    }
}

/// The version of XDND spoken here.
const VERSION: u32 = 5;
const TICK: Duration = Duration::from_millis(15);
/// How long a target may take for an answer about a position, and to finish a drop.
const STATUS_WAIT: Duration = Duration::from_secs(1);
const DROP_WAIT: Duration = Duration::from_secs(20);
/// A drag nobody ends (the button's release was lost with the session) ends here.
const LONGEST: Duration = Duration::from_secs(600);
/// More than any path the property can sensibly hold.
const MAX_URI: usize = 16 * 1024;
const ESCAPE: u32 = 0xff1b;

/// The window a drag starts in.
pub struct Armed {
    window: Window,
}

/// A drag in progress. Dropping `keep` ends it.
pub struct Session {
    pub messages: UnboundedReceiver<Message>,
    pub keep: Keep,
}

/// Ends the drag's thread when dropped.
pub struct Keep {
    _alive: mpsc::Sender<()>,
}

/// Whether the desktop's window system is X11 for `window` (not Wayland).
pub fn arm(window: &impl HasWindowHandle) -> Option<Armed> {
    match window.window_handle().ok()?.as_raw() {
        RawWindowHandle::Xcb(h) => Some(Armed {
            window: h.window.get(),
        }),
        RawWindowHandle::Xlib(h) => Some(Armed {
            window: Window::try_from(h.window).ok()?,
        }),
        _ => None,
    }
}

/// Hands the drag over. The button that started it is still down. `name`: the name of an entry on this computer.
pub fn begin(
    armed: Armed,
    items: &[Item],
    name: fn(&str) -> Option<String>,
) -> Result<Session, String> {
    let first = items.first().ok_or("nothing to drag")?;
    let name = name(&first.remote_name).ok_or("a name that can't be used here")?;
    let (tx, messages) = unbounded();
    let (alive, ended) = mpsc::channel();
    let source = Source::new(armed.window, name, items.len(), tx).map_err(|e| e.to_string())?;
    std::thread::Builder::new()
        .name("myxterm-drag-out".into())
        .spawn(move || source.run(&ended))
        .map_err(|e| e.to_string())?;
    Ok(Session {
        messages,
        keep: Keep { _alive: alive },
    })
}

/// The window under the pointer that takes drops.
struct Target {
    window: Window,
    version: u32,
    /// What it said about the last position.
    accepts: bool,
    /// Since when it owes an answer.
    asked: Option<Instant>,
    at: Option<(i16, i16)>,
}

struct Source {
    x: RustConnection,
    atoms: Atoms,
    root: Window,
    window: Window,
    /// The app's own windows have IDs with the same client part.
    app: Window,
    escape: Option<u8>,
    name: String,
    items: usize,
    tx: UnboundedSender<Message>,
    target: Option<Target>,
    /// The folder was told, and the app was asked to write.
    written: bool,
}

impl Source {
    fn new(
        app: Window,
        name: String,
        items: usize,
        tx: UnboundedSender<Message>,
    ) -> Result<Source, Failed> {
        let (x, screen) = x11rb::connect(None)?;
        let atoms = Atoms::new(&x)?.reply()?;
        let root = x.setup().roots.get(screen).ok_or("no screen")?.root;
        let window = x.generate_id()?;
        x.create_window(
            0,
            window,
            root,
            -10,
            -10,
            1,
            1,
            0,
            WindowClass::INPUT_ONLY,
            0,
            &CreateWindowAux::new()
                .override_redirect(1)
                .event_mask(EventMask::PROPERTY_CHANGE),
        )?;
        x.change_property8(
            PropMode::REPLACE,
            window,
            atoms.XdndDirectSave0,
            atoms.TEXT_PLAIN,
            name.as_bytes(),
        )?;
        x.set_selection_owner(window, atoms.XdndSelection, x11rb::CURRENT_TIME)?;
        x.flush()?;
        if x.get_selection_owner(atoms.XdndSelection)?.reply()?.owner != window {
            return Err("another drag is going on".into());
        }
        let escape = key_of(&x, ESCAPE)?;
        Ok(Source {
            x,
            atoms,
            root,
            window,
            app,
            escape,
            name,
            items,
            tx,
            target: None,
            written: false,
        })
    }

    fn run(mut self, ended: &mpsc::Receiver<()>) {
        let dropped = self.drag(ended).unwrap_or(false) || self.written;
        let _ = self.tx.unbounded_send(Message::Ended { dropped });
        let _ = self.x.destroy_window(self.window);
        // Wait until the server has done all of it. It drops a client whose connection closed at once, with the requests
        // it hadn't read yet: the last `XdndLeave` got lost, and the file manager went on showing a drag.
        let _ = self.x.sync();
    }

    /// Whether something was dropped.
    fn drag(&mut self, ended: &mpsc::Receiver<()>) -> Result<bool, Failed> {
        let since = Instant::now();
        loop {
            if self.gone(ended) || since.elapsed() > LONGEST || self.escape_down()? {
                self.leave()?;
                return Ok(false);
            }
            self.events()?;
            let p = self.x.query_pointer(self.root)?.reply()?;
            if !p.same_screen {
                self.leave()?;
            } else if p.mask.contains(KeyButMask::BUTTON1) {
                self.over(p.root_x, p.root_y)?;
            } else {
                return self.release(ended);
            }
            std::thread::sleep(TICK);
        }
    }

    /// The app gave the drag up.
    fn gone(&self, ended: &mpsc::Receiver<()>) -> bool {
        matches!(ended.try_recv(), Err(mpsc::TryRecvError::Disconnected))
    }

    fn escape_down(&self) -> Result<bool, Failed> {
        let Some(code) = self.escape else {
            return Ok(false);
        };
        let keys = self.x.query_keymap()?.reply()?.keys;
        Ok(keys[usize::from(code / 8)] & (1 << (code % 8)) != 0)
    }

    /// The pointer is at `x`, `y` with the button down.
    fn over(&mut self, x: i16, y: i16) -> Result<(), Failed> {
        let found = self.under(x, y)?;
        if self.target.as_ref().map(|t| t.window) != found.map(|(w, _)| w) {
            self.leave()?;
            if let Some((window, version)) = found {
                self.target = Some(Target {
                    window,
                    version,
                    accepts: false,
                    asked: None,
                    at: None,
                });
                let first = self.atoms.XdndDirectSave0;
                self.tell(self.atoms.XdndEnter, [version << 24, first, 0, 0])?;
            }
        }
        let Some(t) = &mut self.target else {
            return Ok(());
        };
        // One question at a time.
        let waits = t.asked.is_some_and(|since| since.elapsed() < STATUS_WAIT);
        if waits || t.at == Some((x, y)) {
            return Ok(());
        }
        (t.at, t.asked) = (Some((x, y)), Some(Instant::now()));
        // Root coordinates, 16 bits each.
        let at = u32::from(x.cast_unsigned()) << 16 | u32::from(y.cast_unsigned());
        let copy = self.atoms.XdndActionCopy;
        self.tell(self.atoms.XdndPosition, [0, at, x11rb::CURRENT_TIME, copy])
    }

    /// The window at `x`, `y` that takes drops, from the outside in, and its version of XDND. None of the app's own.
    fn under(&self, x: i16, y: i16) -> Result<Option<(Window, u32)>, Failed> {
        let mut at = self.root;
        for _ in 0..32 {
            let Ok(r) = (self.x.translate_coordinates(self.root, at, x, y)?).reply() else {
                return Ok(None); // It was closed meanwhile.
            };
            if r.child == x11rb::NONE {
                return Ok(None);
            }
            at = r.child;
            let mask = !self.x.setup().resource_id_mask;
            if at & mask == self.app & mask {
                return Ok(None);
            }
            let aware =
                (self.x).get_property(false, at, self.atoms.XdndAware, AtomEnum::ATOM, 0, 1)?;
            let version = aware.reply().ok().and_then(|p| p.value32()?.next());
            if let Some(v) = version {
                return Ok((v >= 3).then_some((at, v.min(VERSION))));
            }
        }
        Ok(None)
    }

    /// The button went up.
    fn release(&mut self, ended: &mpsc::Receiver<()>) -> Result<bool, Failed> {
        // The answer about the last position may still be on its way.
        while let Some(since) = self.target.as_ref().and_then(|t| t.asked)
            && since.elapsed() < STATUS_WAIT
        {
            self.events()?;
            std::thread::sleep(TICK);
        }
        if !self.target.as_ref().is_some_and(|t| t.accepts) {
            self.leave()?;
            return Ok(false);
        }
        self.tell(self.atoms.XdndDrop, [0, x11rb::CURRENT_TIME, 0, 0])?;
        let since = Instant::now();
        while self.target.is_some() && since.elapsed() < DROP_WAIT && !self.gone(ended) {
            self.events()?;
            std::thread::sleep(TICK);
        }
        Ok(self.written)
    }

    fn leave(&mut self) -> Result<(), Failed> {
        if self.target.is_some() {
            self.tell(self.atoms.XdndLeave, [0; 4])?;
        }
        self.target = None;
        Ok(())
    }

    /// Sends the target a message: `data` after this source's window.
    fn tell(&self, kind: Atom, data: [u32; 4]) -> Result<(), Failed> {
        let Some(t) = &self.target else {
            return Ok(());
        };
        debug_assert!(t.version <= VERSION);
        let [a, b, c, d] = data;
        let m = ClientMessageEvent::new(32, t.window, kind, [self.window, a, b, c, d]);
        (self.x).send_event(false, t.window, EventMask::NO_EVENT, m)?;
        self.x.flush()?;
        Ok(())
    }

    fn events(&mut self) -> Result<(), Failed> {
        while let Some(e) = self.x.poll_for_event()? {
            match e {
                Event::ClientMessage(m) if m.format == 32 => {
                    let data = m.data.as_data32();
                    let Some(t) = (self.target.as_mut()).filter(|t| t.window == data[0]) else {
                        continue; // An answer of a window the pointer has left.
                    };
                    if m.type_ == self.atoms.XdndStatus {
                        (t.accepts, t.asked) = (data[1] & 1 != 0, None);
                    } else if m.type_ == self.atoms.XdndFinished {
                        self.target = None;
                    }
                }
                Event::SelectionRequest(r) if r.selection == self.atoms.XdndSelection => {
                    self.answer(&r)?;
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// The target asks for the data: with XDS that means "I put the place into your property; save it now".
    fn answer(&mut self, r: &SelectionRequestEvent) -> Result<(), Failed> {
        // Requesters from before ICCCM name no property.
        let property = match r.property {
            x11rb::NONE => r.target,
            p => p,
        };
        let (a, w) = (self.atoms, r.requestor);
        let known = if r.target == a.TARGETS {
            let all = [a.TARGETS, a.XdndDirectSave0];
            (self.x).change_property32(PropMode::REPLACE, w, property, AtomEnum::ATOM, &all)?;
            true
        } else if r.target == a.XdndDirectSave0 {
            // "S": saved; the app shows its own progress and its own errors. "E": nothing will come.
            let said: &[u8] = if self.save()? { b"S" } else { b"E" };
            (self.x).change_property8(PropMode::REPLACE, w, property, r.target, said)?;
            true
        } else {
            false
        };
        let notify = SelectionNotifyEvent {
            response_type: SELECTION_NOTIFY_EVENT,
            sequence: 0,
            time: r.time,
            requestor: w,
            selection: r.selection,
            target: r.target,
            property: if known { property } else { x11rb::NONE },
        };
        (self.x).send_event(false, w, EventMask::NO_EVENT, notify)?;
        self.x.flush()?;
        Ok(())
    }

    /// Asks the app to write every entry into the folder the target named, once, and only after the button went up.
    fn save(&mut self) -> Result<bool, Failed> {
        if self.written {
            return Ok(true);
        }
        let down = (self.x.query_pointer(self.root)?.reply()?.mask).contains(KeyButMask::BUTTON1);
        let p = (self.x.get_property(
            false,
            self.window,
            self.atoms.XdndDirectSave0,
            AtomEnum::ANY,
            0,
            (MAX_URI / 4) as u32,
        )?)
        .reply()?;
        let whole = p.bytes_after == 0 && p.format == 8;
        let host = crate::xds::host_name();
        let dir = (whole && !down)
            .then(|| crate::xds::local_path(&p.value, host.as_deref()))
            .flatten()
            .and_then(|path| destination(&path).ok());
        let Some(dir) = dir else {
            return Ok(false);
        };
        debug_assert!(!self.name.is_empty());
        self.written = true;
        for index in 0..self.items {
            self.write(index, dir.clone());
        }
        Ok(true)
    }

    fn write(&self, index: usize, dir: PathBuf) {
        // Nobody waits for the outcome: the file manager was told already.
        let (reply, _) = mpsc::channel();
        let _ = self.tx.unbounded_send(Message::Write {
            index,
            dir,
            reply: Reply(reply),
        });
    }
}

/// The key code of `sym` on this keyboard.
fn key_of(x: &RustConnection, sym: u32) -> Result<Option<u8>, Failed> {
    let (min, max) = (x.setup().min_keycode, x.setup().max_keycode);
    let map = x
        .get_keyboard_mapping(min, max.saturating_sub(min).saturating_add(1))?
        .reply()?;
    let per = usize::from(map.keysyms_per_keycode).max(1);
    let at = map.keysyms.chunks(per).position(|c| c.contains(&sym));
    Ok(at.and_then(|i| u8::try_from(i).ok()?.checked_add(min)))
}

#[cfg(test)]
#[path = "x11_tests.rs"]
mod tests;
