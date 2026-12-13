//! The one way the app talks to a VNC helper (design gate VNC-ENGINE-R3 M9, round 2 M6/M7).
//!
//! - Everything the app sends that `Sequence` must know about goes through here and is recorded there: `Go`,
//!   credentials, `Visible` epochs. Every event from the helper is checked by `Sequence` before the UI sees it; a
//!   violation kills the helper and the UI gets one `Exited` saying why.
//! - Nothing that must arrive is ever dropped: `Go`, credentials, key-ups, `ReleaseAll`, `Visible`, `Refresh` wait
//!   in an ordered backlog when the helper's queue is full, and are never refused. Key-downs wait too, but a backlog
//!   past [`MAX_BACKLOG`] refuses new key-downs (a key that is never pressed needs no release).
//! - Pointer moves are the only droppable input, and only when nothing waits in the backlog: a move never overtakes
//!   a queued button change (a drag would start in the wrong place). Button changes always go through the backlog.

use std::collections::VecDeque;

use myxterm_remote_display::supervisor::{Frame, TrySend};

use crate::proto::{Command, Event, Secret};
use crate::sequence::{Sequence, Violation};

/// Key-downs are refused while this many frames wait.
pub const MAX_BACKLOG: usize = 65_536;

/// What the session needs from the helper client (the real one is `supervisor::Client<Vnc>`; tests use a fake).
pub trait Pipe {
    /// Queues a frame if there is room; never blocks.
    fn try_send(&self, frame: Frame) -> TrySend;
    /// Drops the frame when the queue is full (pointer moves only).
    fn send_or_drop(&self, frame: Frame) -> bool;
    fn disconnect(&self);
    fn poll(&self, out: &mut Vec<myxterm_remote_display::supervisor::Update<Event>>);
    /// The helper's picture, for drawing.
    fn framebuffer(&self, f: &mut dyn FnMut(&mut myxterm_remote_display::Framebuffer));
}

/// A boxed pipe (the view holds `Session<Box<dyn Pipe>>`, so its tests can drive it with a fake).
impl<P: Pipe + ?Sized> Pipe for Box<P> {
    fn try_send(&self, frame: Frame) -> TrySend {
        (**self).try_send(frame)
    }
    fn send_or_drop(&self, frame: Frame) -> bool {
        (**self).send_or_drop(frame)
    }
    fn disconnect(&self) {
        (**self).disconnect()
    }
    fn poll(&self, out: &mut Vec<myxterm_remote_display::supervisor::Update<Event>>) {
        (**self).poll(out)
    }
    fn framebuffer(&self, f: &mut dyn FnMut(&mut myxterm_remote_display::Framebuffer)) {
        (**self).framebuffer(f)
    }
}

impl Pipe for crate::Client {
    fn try_send(&self, frame: Frame) -> TrySend {
        self.try_send_frame(frame)
    }
    fn send_or_drop(&self, frame: Frame) -> bool {
        matches!(self.try_send_frame(frame), TrySend::Sent)
    }
    fn disconnect(&self) {
        crate::Client::disconnect(self)
    }
    fn poll(&self, out: &mut Vec<myxterm_remote_display::supervisor::Update<Event>>) {
        crate::Client::poll(self, out)
    }
    fn framebuffer(&self, f: &mut dyn FnMut(&mut myxterm_remote_display::Framebuffer)) {
        crate::Client::with_framebuffer(self, f)
    }
}

/// What the UI gets from [`Session::poll`].
pub type Update = myxterm_remote_display::supervisor::Update<Event>;

pub struct Session<P: Pipe> {
    pipe: P,
    sequence: Sequence,
    backlog: VecDeque<Frame>,
    buttons: u8,
    refused: usize,
    stopped: bool,
}

impl<P: Pipe> Session<P> {
    pub fn new(pipe: P, sequence: Sequence) -> Session<P> {
        Session {
            pipe,
            sequence,
            backlog: VecDeque::new(),
            buttons: 0,
            refused: 0,
            stopped: false,
        }
    }

    pub fn sequence(&self) -> &Sequence {
        &self.sequence
    }

    /// Takes the helper's events, each checked by `Sequence`. After a violation the helper is disconnected and the
    /// UI gets one `Exited` with the reason; nothing else from that helper is shown.
    pub fn poll(&mut self, out: &mut Vec<Update>) {
        let mut got = Vec::new();
        self.pipe.poll(&mut got);
        for u in got {
            if self.stopped {
                continue;
            }
            match u {
                Update::Event(e) => match self.sequence.accept(&e) {
                    Ok(()) => out.push(Update::Event(e)),
                    Err(Violation(why)) => {
                        self.stop();
                        out.push(Update::Exited(Some(format!(
                            "the VNC engine stopped: {why}"
                        ))));
                    }
                },
                Update::Exited(r) => out.push(Update::Exited(r)),
            }
        }
    }

    fn stop(&mut self) {
        self.stopped = true;
        self.backlog.clear();
        self.pipe.disconnect();
    }

    /// Proceeds with the reported security choice (after the app showed what it had to).
    pub fn go(&mut self) -> Result<(), Violation> {
        let c = self.sequence.go()?;
        self.queue(c.encode());
        Ok(())
    }

    /// Answers the password request.
    pub fn credentials(&mut self, user: Option<Secret>, password: Secret) -> Result<(), Violation> {
        let c = self.sequence.credentials(user, password)?;
        self.queue(c.encode());
        Ok(())
    }

    /// Clipboard text for the server, queued like a key (never dropped, in order: a paste chord's keys queued after
    /// it reach the server after the text). Refused by [`Sequence::cut_text`] outside a connected session, with the
    /// clipboard off, or on a wire the server cannot take.
    pub fn cut_text(
        &mut self,
        wire: crate::clipboard::Wire,
        text: crate::clipboard::LocalText,
    ) -> Result<(), Violation> {
        if self.stopped {
            return Err(Violation("the session stopped"));
        }
        let c = self.sequence.cut_text(wire, text)?;
        self.queue(c.encode());
        Ok(())
    }

    /// Ask the server for the text it said it holds (refused by [`Sequence::clip_request`] unless that is the last
    /// news and nothing was asked for it yet).
    pub fn clip_request(&mut self) -> Result<(), Violation> {
        if self.stopped {
            return Err(Violation("the session stopped"));
        }
        let c = self.sequence.clip_request()?;
        self.queue(c.encode());
        Ok(())
    }

    /// The tab was shown or hidden. Hiding also releases everything held.
    pub fn visible(&mut self, shown: bool) {
        if !shown {
            self.release_all();
        }
        let c = self.sequence.visible(shown);
        self.queue(c.encode());
    }

    pub fn refresh(&mut self) {
        if self.sequence.connected() {
            self.queue(Command::Refresh.encode());
        }
    }

    /// A key press or release (an X11 keysym). Dropped while input is not allowed; a key-down is refused when the
    /// backlog is full, a key-up never.
    pub fn key(&mut self, keysym: u32, down: bool) -> bool {
        if !self.sequence.input_allowed() && down {
            return false;
        }
        let f = Command::Key { keysym, down }.encode();
        if down && self.backlog.len() >= MAX_BACKLOG {
            self.refused += 1;
            return false;
        }
        self.queue(f);
        true
    }

    /// The pointer at remote position `x`, `y` with `buttons` held (bit 0 left, 1 middle, 2 right, 3/4 wheel).
    pub fn pointer(&mut self, buttons: u8, x: u16, y: u16) {
        if !self.sequence.input_allowed() {
            return;
        }
        let f = Command::Pointer { buttons, x, y }.encode();
        if buttons == self.buttons && self.backlog.is_empty() {
            // A plain move: may be dropped when the helper is busy (the next one carries the position).
            let _ = self.pipe.send_or_drop(f);
        } else {
            self.buttons = buttons;
            self.queue(f);
        }
    }

    /// Key-ups for every held key and a button release, in the helper.
    pub fn release_all(&mut self) {
        self.buttons = 0;
        if self.sequence.connected() {
            self.queue(Command::ReleaseAll.encode());
        }
    }

    /// Ends the session at once. Nothing more is reported afterwards, not even the helper's `Exited`: the view
    /// sets its own ended state here (design review VNC-UI-R4 M3).
    pub fn disconnect(&mut self) {
        self.stop();
    }

    /// What `input::Keyboard` and `input::Mouse` return, in order. False when anything was not sent (a key-down
    /// refused while input is off or the backlog is full, or a command that is not input): the view then resets
    /// its keyboard state with `Keyboard::release_all`, or a modifier it believes held never reached the server.
    pub fn input(&mut self, cmds: &[Command]) -> bool {
        let mut all = true;
        for c in cmds {
            match c {
                Command::Key { keysym, down } => all &= self.key(*keysym, *down),
                Command::Pointer { buttons, x, y } => {
                    if self.sequence.input_allowed() {
                        self.pointer(*buttons, *x, *y);
                    } else {
                        all = false;
                    }
                }
                Command::ReleaseAll => self.release_all(),
                _ => all = false,
            }
        }
        all
    }

    /// Hands the backlog to the helper's queue in order; call again when the UI is woken.
    pub fn flush(&mut self) {
        while let Some(f) = self.backlog.pop_front() {
            match self.pipe.try_send(f) {
                TrySend::Sent => {}
                TrySend::Full(back) => {
                    self.backlog.push_front(back);
                    return;
                }
                TrySend::Gone => {
                    self.backlog.clear();
                    return;
                }
            }
        }
    }

    /// Frames waiting for room in the helper's queue.
    pub fn backlog(&self) -> usize {
        self.backlog.len()
    }

    /// Key-downs refused since the last call (for a notice).
    pub fn take_refused(&mut self) -> usize {
        std::mem::take(&mut self.refused)
    }

    fn queue(&mut self, f: Frame) {
        if self.stopped {
            return;
        }
        self.backlog.push_back(f);
        self.flush();
    }
}

impl<P: Pipe> Session<P> {
    /// The picture, for drawing. Only this: the pipe itself stays inside, so nothing reaches the helper around
    /// [`Sequence`].
    pub fn with_framebuffer<R>(
        &self,
        f: impl FnOnce(&mut myxterm_remote_display::Framebuffer) -> R,
    ) -> Option<R> {
        let mut f = Some(f);
        let mut out = None;
        self.pipe.framebuffer(&mut |fb| {
            if let Some(f) = f.take() {
                out = Some(f(fb));
            }
        });
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::tests::request;
    use crate::proto::{Auth, Offered, allowed, connected_frame, tag};
    use crate::sequence::Route;
    use std::cell::{Cell, RefCell};
    use zeroize::Zeroizing;

    /// A helper queue with a capacity; records what was taken.
    #[derive(Default)]
    struct Fake {
        cap: Cell<usize>,
        taken: RefCell<Vec<Frame>>,
        events: RefCell<Vec<Update>>,
        disconnected: Cell<bool>,
    }

    impl Pipe for &Fake {
        fn try_send(&self, f: Frame) -> TrySend {
            if self.taken.borrow().len() >= self.cap.get() {
                return TrySend::Full(f);
            }
            self.taken.borrow_mut().push(f);
            TrySend::Sent
        }
        fn send_or_drop(&self, f: Frame) -> bool {
            matches!(self.try_send(f), TrySend::Sent)
        }
        fn disconnect(&self) {
            self.disconnected.set(true);
        }
        fn poll(&self, out: &mut Vec<Update>) {
            out.append(&mut self.events.borrow_mut());
        }
        fn framebuffer(&self, _: &mut dyn FnMut(&mut myxterm_remote_display::Framebuffer)) {}
    }

    fn tags(f: &Fake) -> Vec<(u8, Vec<u8>)> {
        f.taken
            .borrow()
            .iter()
            .map(|v| (v[4], v[5..].to_vec()))
            .collect()
    }

    fn connected_session(f: &Fake) -> Session<&Fake> {
        f.cap.set(usize::MAX);
        let mut s = Session::new(
            f,
            Sequence::new(
                request(),
                Route {
                    prod: false,
                    path: crate::policy::Path::Direct,
                },
            ),
        );
        let c = connected_frame(800, 600, Auth::None, b"d");
        *f.events.borrow_mut() = vec![Update::Event(Event::Security {
            minor: 8,
            offered: Offered::from_types(&[1]),
            chosen: 1,
            nonce: 3,
        })];
        let mut out = Vec::new();
        s.poll(&mut out);
        s.go().unwrap();
        *f.events.borrow_mut() = vec![Update::Event(Event::decode(c[4], &c[5..]).unwrap())];
        s.poll(&mut out);
        assert!(s.sequence().input_allowed());
        f.taken.borrow_mut().clear();
        s
    }

    #[test]
    fn a_full_queue_delays_but_never_loses_key_ups_or_visible() {
        let f = Fake::default();
        let mut s = connected_session(&f);
        f.cap.set(1);
        assert!(s.key(0x61, true));
        assert!(s.key(0x61, false));
        s.visible(false);
        s.pointer(0, 5, 5); // hidden: dropped, not queued
        assert_eq!(f.taken.borrow().len(), 1);
        assert_eq!(s.backlog(), 3, "key-up, release-all, visible wait");
        f.cap.set(usize::MAX);
        s.flush();
        let t: Vec<u8> = tags(&f).iter().map(|(t, _)| *t).collect();
        assert_eq!(t, vec![tag::KEY, tag::KEY, tag::RELEASE_ALL, tag::VISIBLE]);
        assert_eq!(tags(&f)[1].1, vec![0x61, 0, 0, 0, 0], "the key-up");
    }

    #[test]
    fn moves_never_overtake_a_queued_button_change() {
        let f = Fake::default();
        let mut s = connected_session(&f);
        f.cap.set(0);
        s.pointer(1, 10, 10); // button down: queued
        s.pointer(1, 20, 20); // a move while something waits: queued behind it, not sent around it
        assert_eq!(s.backlog(), 2);
        f.cap.set(usize::MAX);
        s.flush();
        s.pointer(1, 30, 30); // nothing waits: straight through
        let moves: Vec<Vec<u8>> = tags(&f).into_iter().map(|(_, p)| p).collect();
        assert_eq!(
            moves,
            vec![
                vec![1, 10, 0, 10, 0],
                vec![1, 20, 0, 20, 0],
                vec![1, 30, 0, 30, 0]
            ]
        );
        // A plain move on a full queue is dropped, not queued.
        f.cap.set(0);
        s.pointer(1, 40, 40);
        assert_eq!(s.backlog(), 0);
    }

    #[test]
    fn key_downs_are_refused_past_the_backlog_cap_key_ups_never() {
        let f = Fake::default();
        let mut s = connected_session(&f);
        f.cap.set(0);
        for _ in 0..MAX_BACKLOG {
            s.key(0x62, false);
        }
        assert!(!s.key(0x61, true));
        assert_eq!(s.take_refused(), 1);
        assert!(s.key(0x61, false));
        assert_eq!(s.backlog(), MAX_BACKLOG + 1);
    }

    #[test]
    fn a_violation_stops_the_helper_and_says_why_once() {
        let f = Fake::default();
        let mut s = connected_session(&f);
        *f.events.borrow_mut() = vec![
            Update::Event(Event::Resize {
                width: 9000,
                height: 10,
            }),
            Update::Event(Event::Bell),
        ];
        let mut out = Vec::new();
        s.poll(&mut out);
        assert!(f.disconnected.get());
        assert_eq!(out.len(), 1);
        assert!(matches!(&out[0], Update::Exited(Some(why)) if why.contains("desktop size")));
        // Nothing is sent after that.
        s.key(0x61, false);
        assert!(f.taken.borrow().is_empty());
    }

    #[test]
    fn credentials_and_go_are_recorded_and_checked() {
        let f = Fake::default();
        f.cap.set(usize::MAX);
        let mut s = Session::new(
            &f,
            Sequence::new(
                crate::proto::Request {
                    allowed: allowed::VNC_AUTH,
                    ..request()
                },
                Route {
                    prod: false,
                    path: crate::policy::Path::Direct,
                },
            ),
        );
        let pw = || Secret::new(Zeroizing::new("pw".to_string())).unwrap();
        assert!(s.go().is_err(), "nothing to proceed with yet");
        assert!(s.credentials(None, pw()).is_err(), "not asked");
        *f.events.borrow_mut() = vec![Update::Event(Event::Security {
            minor: 8,
            offered: Offered::from_types(&[2]),
            chosen: 2,
            nonce: 3,
        })];
        let mut out = Vec::new();
        s.poll(&mut out);
        s.go().unwrap();
        *f.events.borrow_mut() = vec![Update::Event(Event::NeedPassword {
            nonce: 11,
            kind: crate::proto::CredentialKind::Password,
        })];
        s.poll(&mut out);
        s.credentials(None, pw()).unwrap();
        let t = tags(&f);
        assert_eq!(t[0], (tag::GO, 3u64.to_le_bytes().to_vec()));
        assert_eq!(t[1].0, tag::CREDENTIALS);
        assert_eq!(&t[1].1[..8], &11u64.to_le_bytes());
        // Input before Connected is dropped.
        assert!(!s.key(0x61, true));
    }

    /// Clipboard text waits in the backlog like a key and is never overtaken by the keys queued after it.
    #[test]
    fn clipboard_text_goes_before_the_keys_queued_after_it() {
        let f = Fake::default();
        let mut s = connected_session(&f);
        f.cap.set(0);
        let crate::clipboard::Outgoing::Send { text: t, .. } =
            crate::clipboard::local_text("pasted")
        else {
            panic!()
        };
        s.cut_text(crate::clipboard::Wire::Classic, t).unwrap();
        assert!(s.key(0x76, true));
        assert_eq!(s.backlog(), 2);
        f.cap.set(usize::MAX);
        s.flush();
        let t: Vec<u8> = tags(&f).iter().map(|(t, _)| *t).collect();
        assert_eq!(t, vec![tag::CUT_TEXT, tag::KEY]);
        assert_eq!(tags(&f)[0].1, b"\0pasted");
    }

    /// VNC-UI-R4 M3: a modifier pressed while input is off is refused and `input` says so, so the view resets its
    /// keyboard instead of sending the next chord without the modifier the server never saw.
    #[test]
    fn a_refused_modifier_down_is_reported_and_input_routes_every_command() {
        let f = Fake::default();
        let mut s = connected_session(&f);
        s.visible(false);
        s.visible(true); // refreshing: input off until Refreshed
        let before = tags(&f).len();
        let ctrl = crate::input::keysym::CONTROL_L;
        assert!(!s.input(&[Command::Key {
            keysym: ctrl,
            down: true
        }]));
        assert!(!s.input(&[Command::Pointer {
            buttons: 1,
            x: 1,
            y: 1
        }]));
        assert_eq!(tags(&f).len(), before, "nothing went out");
        // A key-up and ReleaseAll always go.
        assert!(s.input(&[
            Command::Key {
                keysym: ctrl,
                down: false
            },
            Command::ReleaseAll
        ]));
        assert_eq!(
            tags(&f)[before..].iter().map(|t| t.0).collect::<Vec<_>>(),
            [tag::KEY, tag::RELEASE_ALL]
        );
        // Anything that is not input is refused.
        assert!(!s.input(&[Command::Refresh]));
    }
}
