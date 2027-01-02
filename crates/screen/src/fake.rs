//! A screen and a desk that exist only here, for tests of what is built on them.

use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use myxterm_picture::{Move, Pointer, Rect, View};

use crate::input::{Button, Desk, Meets};
use crate::keys::{Layout, Stroke};
use crate::person::Person;
use crate::{Away, Picture, Source};

#[derive(Default)]
struct Scene {
    pixels: Vec<u8>,
    moves: Vec<Move>,
    changed: Vec<Rect>,
    pointer: Option<Pointer>,
    at: Option<(i32, i32)>,
    pointed: bool,
    away: Option<Away>,
    looked: u64,
}

/// What a test puts on the screen; every [`FakeSource`] made from it shows that.
#[derive(Clone)]
pub struct Stage {
    width: u16,
    height: u16,
    scene: Arc<(Mutex<Scene>, Condvar)>,
}

impl Stage {
    pub fn new(width: u16, height: u16) -> Stage {
        let scene = Scene {
            pixels: vec![0; usize::from(width) * usize::from(height) * 4],
            ..Scene::default()
        };
        Stage {
            width,
            height,
            scene: Arc::new((Mutex::new(scene), Condvar::new())),
        }
    }

    fn change(&self, f: impl FnOnce(&mut Scene)) {
        f(&mut lock(&self.scene.0));
        self.scene.1.notify_all();
    }

    /// The whole picture anew, 4 bytes for each pixel. Moves that wait are part of it then.
    pub fn show(&self, pixels: &[u8]) {
        self.change(|s| {
            assert_eq!(s.pixels.len(), pixels.len());
            s.pixels.copy_from_slice(pixels);
            s.moves.clear();
            s.changed = vec![Rect::new(0, 0, self.width, self.height)];
        });
    }

    pub fn point(&self, pointer: Option<Pointer>, at: Option<(i32, i32)>) {
        self.change(|s| (s.pointer, s.at, s.pointed) = (pointer, at, true));
    }

    pub fn away(&self, away: Option<Away>) {
        self.change(|s| s.away = away);
    }

    /// How often somebody asked for the picture.
    pub fn looked(&self) -> u64 {
        lock(&self.scene.0).looked
    }

    pub fn source(&self) -> FakeSource {
        FakeSource(self.clone())
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

pub struct FakeSource(Stage);

impl Source for FakeSource {
    fn next(&mut self, wait: Duration, into: &mut Picture) -> Result<bool, Away> {
        let Stage {
            width,
            height,
            scene,
        } = &self.0;
        into.nothing_new();
        let end = Instant::now() + wait;
        let mut s = lock(&scene.0);
        s.looked += 1;
        loop {
            if let Some(away) = s.away {
                return Err(away);
            }
            if !s.changed.is_empty() || !s.moves.is_empty() || s.pointed {
                break;
            }
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(false);
            }
            (s, _) = scene
                .1
                .wait_timeout(s, left)
                .unwrap_or_else(PoisonError::into_inner);
        }
        for m in std::mem::take(&mut s.moves) {
            if into.board.moved(&m) {
                into.moves.push(m);
            }
        }
        let changed = std::mem::take(&mut s.changed);
        let view = View::new(*width, *height, usize::from(*width) * 4, &s.pixels);
        if !view.is_some_and(|v| into.board.take(&v, &changed, &mut into.damage)) {
            return Err(Away::Changed);
        }
        if std::mem::take(&mut s.pointed) {
            into.pointer.clone_from(&s.pointer);
            into.at = s.at;
            into.pointed = true;
        }
        Ok(into.is_new())
    }
}

/// What reached the desk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Did {
    Stroke(Stroke),
    Move(i32, i32),
    Button(Button, bool),
    Wheel(i8, i8),
}

/// A desk with windows: each a rectangle (left, top, right, bottom) and what it is. The first that fits counts.
#[derive(Clone, Default)]
pub struct FakeDesk(Arc<Mutex<Desktop>>);

#[derive(Default)]
pub struct Desktop {
    pub did: Vec<Did>,
    pub front: Option<Meets>,
    pub windows: Vec<((i32, i32, i32, i32), Meets)>,
    pub pointer: (i32, i32),
    /// Letters and where they lie: the key and what it needs held.
    pub layout: Vec<(char, u8, u8)>,
    pub caps_lock: bool,
    /// What the person did. `came` is said once.
    pub person: Person,
    /// So many presses are still seen; `None`: all.
    pub seen: Option<u32>,
}

impl FakeDesk {
    /// With the letters and digits of an American keyboard.
    pub fn new() -> FakeDesk {
        let desk = FakeDesk::default();
        let mut d = desk.desktop();
        for code in b'A'..=b'Z' {
            d.layout.push((char::from(code), code, 1));
            d.layout
                .push((char::from(code.to_ascii_lowercase()), code, 0));
        }
        for (digit, sign) in ('0'..='9').zip(")!@#$%^&*(".chars()) {
            let code = u8::try_from(digit).unwrap_or(0);
            d.layout.push((digit, code, 0));
            d.layout.push((sign, code, 1));
        }
        drop(d);
        desk
    }

    pub fn desktop(&self) -> MutexGuard<'_, Desktop> {
        lock(&self.0)
    }

    /// What was done since the last call.
    pub fn did(&self) -> Vec<Did> {
        std::mem::take(&mut self.desktop().did)
    }
}

impl Layout for FakeDesk {
    fn place(&self, ch: char) -> Option<(u8, u8)> {
        let d = self.desktop();
        d.layout.iter().find(|l| l.0 == ch).map(|l| (l.1, l.2))
    }

    fn caps_lock(&self) -> bool {
        self.desktop().caps_lock
    }
}

impl Desk for FakeDesk {
    fn front(&mut self) -> Meets {
        self.desktop().front.unwrap_or(Meets::Free)
    }

    fn under_pointer(&mut self) -> Meets {
        let (x, y) = self.desktop().pointer;
        self.at(x, y)
    }

    fn at(&mut self, x: i32, y: i32) -> Meets {
        let d = self.desktop();
        d.windows
            .iter()
            .find(|((l, t, r, b), _)| (*l..*r).contains(&x) && (*t..*b).contains(&y))
            .map_or(Meets::Free, |(_, m)| *m)
    }

    fn strokes(&mut self, strokes: &[Stroke]) -> bool {
        let mut d = self.desktop();
        d.did.extend(strokes.iter().map(|s| Did::Stroke(*s)));
        true
    }

    fn move_to(&mut self, x: i32, y: i32) -> bool {
        let mut d = self.desktop();
        d.pointer = (x, y);
        d.did.push(Did::Move(x, y));
        true
    }

    fn button(&mut self, button: Button, down: bool) -> bool {
        self.desktop().did.push(Did::Button(button, down));
        true
    }

    fn wheel(&mut self, right: i8, down: i8) -> bool {
        self.desktop().did.push(Did::Wheel(right, down));
        true
    }

    fn watched(&mut self) -> bool {
        match &mut self.desktop().seen {
            None => true,
            Some(0) => false,
            Some(n) => {
                *n -= 1;
                true
            }
        }
    }

    fn person(&mut self) -> Person {
        let mut d = self.desktop();
        let now = d.person;
        d.person.came = false;
        now
    }
}
