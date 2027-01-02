//! Against a real X server (CI: Xvfb with the XTEST extension; `DISPLAY` must be set): a second client plays the file
//! manager, and the pointer and its button are moved with XTEST.

use super::*;
use futures::StreamExt;
use std::num::NonZeroU32;
use x11rb::protocol::xproto::{BUTTON_PRESS_EVENT, BUTTON_RELEASE_EVENT, MOTION_NOTIFY_EVENT};
use x11rb::protocol::xtest::ConnectionExt as _;

/// What the file manager does with a drop.
#[derive(Clone, Copy, PartialEq)]
enum Manager {
    /// Names this address in the property and asks for the save.
    Saves(&'static str),
    /// Has no XDS: refuses the drag.
    Refuses,
}

struct Desk {
    x: RustConnection,
    root: Window,
    window: Window,
    atoms: Atoms,
}

impl Desk {
    /// A window at 100,100 that takes drops.
    fn new() -> Desk {
        let (x, screen) = x11rb::connect(None).expect("an X server");
        let atoms = Atoms::new(&x).expect("sent").reply().expect("atoms");
        let root = x.setup().roots[screen].root;
        let window = x.generate_id().expect("id");
        x.create_window(
            0,
            window,
            root,
            100,
            100,
            200,
            200,
            0,
            WindowClass::INPUT_OUTPUT,
            0,
            &CreateWindowAux::new().override_redirect(1),
        )
        .expect("window");
        x.change_property32(
            PropMode::REPLACE,
            window,
            atoms.XdndAware,
            AtomEnum::ATOM,
            &[5],
        )
        .expect("aware");
        x.map_window(window).expect("mapped");
        x.sync().expect("sync");
        Desk {
            x,
            root,
            window,
            atoms,
        }
    }

    fn input(&self, kind: u8, detail: u8, (x, y): (i16, i16)) {
        (self.x.xtest_fake_input(kind, detail, 0, self.root, x, y, 0)).expect("input");
        self.x.sync().expect("sync");
    }

    fn move_to(&self, at: (i16, i16)) {
        self.input(MOTION_NOTIFY_EVENT, 0, at);
    }

    fn button(&self, down: bool) {
        let kind = if down {
            BUTTON_PRESS_EVENT
        } else {
            BUTTON_RELEASE_EVENT
        };
        self.input(kind, 1, (0, 0));
    }

    fn send(&self, to: Window, kind: Atom, data: [u32; 5]) {
        let m = ClientMessageEvent::new(32, to, kind, data);
        (self.x.send_event(false, to, EventMask::NO_EVENT, m)).expect("sent");
        self.x.flush().expect("flush");
    }

    /// Plays the file manager until the drop is over or the drag leaves; the answer to the save.
    fn play(&self, does: Manager, ready: &dyn Fn()) -> Option<Vec<u8>> {
        let a = self.atoms;
        let since = Instant::now();
        let mut told = false;
        while since.elapsed() < Duration::from_secs(10) {
            let Some(e) = self.x.poll_for_event().expect("events") else {
                std::thread::sleep(Duration::from_millis(5));
                continue;
            };
            match e {
                Event::ClientMessage(m) => {
                    let d = m.data.as_data32();
                    if m.type_ == a.XdndEnter {
                        assert_eq!(d[2], a.XdndDirectSave0);
                    } else if m.type_ == a.XdndPosition {
                        let takes = u32::from(does != Manager::Refuses);
                        let status = [self.window, takes, 0, 0, a.XdndActionCopy];
                        self.send(d[0], a.XdndStatus, status);
                        if !std::mem::replace(&mut told, true) {
                            ready();
                        }
                    } else if m.type_ == a.XdndLeave {
                        return None;
                    } else if m.type_ == a.XdndDrop {
                        let Manager::Saves(uri) = does else {
                            panic!("dropped on a window that refused");
                        };
                        (self.x)
                            .change_property8(
                                PropMode::REPLACE,
                                d[0],
                                a.XdndDirectSave0,
                                a.TEXT_PLAIN,
                                uri.as_bytes(),
                            )
                            .expect("place");
                        let (sel, what) = (a.XdndSelection, a.XdndDirectSave0);
                        (self.x)
                            .convert_selection(self.window, sel, what, what, x11rb::CURRENT_TIME)
                            .expect("asked");
                        self.x.flush().expect("flush");
                    }
                }
                Event::SelectionNotify(n) => {
                    let p = (self.x)
                        .get_property(true, self.window, n.property, AtomEnum::ANY, 0, 10)
                        .expect("sent")
                        .reply()
                        .expect("answer");
                    let source = (self.x.get_selection_owner(a.XdndSelection))
                        .expect("sent")
                        .reply()
                        .expect("owner")
                        .owner;
                    self.send(
                        source,
                        a.XdndFinished,
                        [self.window, 1, a.XdndActionCopy, 0, 0],
                    );
                    return Some(p.value);
                }
                _ => {}
            }
        }
        panic!("the drag never ended");
    }
}

/// Drags two entries over the window and lets go: what the app was told, and what the file manager was.
fn drag(does: Manager) -> (Vec<Message>, Option<Vec<u8>>) {
    let desk = Desk::new();
    desk.move_to((10, 10));
    desk.button(true);
    let items = [Item::new("a.txt", false), Item::new("logs", true)];
    let armed = Armed {
        window: NonZeroU32::MIN.get(),
    };
    let s = begin(armed, &items, |n| Some(n.to_string())).expect("started");
    desk.move_to((150, 150));
    let said = desk.play(does, &|| desk.button(false));
    let told = futures::executor::block_on(async {
        let mut all = Vec::new();
        let mut messages = s.messages;
        while let Some(m) = messages.next().await {
            let over = matches!(m, Message::Ended { .. });
            all.push(m);
            if over {
                break;
            }
        }
        all
    });
    drop(s.keep);
    (told, said)
}

/// One after the other: there is one pointer.
#[test]
#[ignore = "needs an X server of its own (CI: Xvfb)"]
fn xvfb_a_drop_names_the_folder_and_a_refusal_writes_nothing() {
    let (told, said) = drag(Manager::Saves("file:///tmp/My%20files/a.txt"));
    assert_eq!(said.as_deref(), Some(&b"S"[..]));
    let dirs: Vec<_> = (told.iter())
        .filter_map(|m| match m {
            Message::Write { index, dir, .. } => Some((*index, dir.clone())),
            Message::Ended { .. } => None,
        })
        .collect();
    let dir = PathBuf::from("/tmp/My files");
    assert_eq!(dirs, [(0, dir.clone()), (1, dir)]);
    assert!(matches!(
        told.last(),
        Some(Message::Ended { dropped: true })
    ));

    for (does, answer) in [
        (Manager::Refuses, None),
        (Manager::Saves("file://elsewhere/tmp/a.txt"), Some(b"E")),
        (Manager::Saves("sftp:///tmp/a.txt"), Some(b"E")),
        (Manager::Saves("a.txt"), Some(b"E")),
    ] {
        let (told, said) = drag(does);
        assert_eq!(said.as_deref(), answer.map(|a| &a[..]));
        assert!(
            matches!(told[..], [Message::Ended { dropped: false }]),
            "{told:?}"
        );
    }
}
