//! Plays a recording into a [`Screen`]: one thread that reads the file as it goes and waits for the next event's time or
//! for a command. Paused or at the end it only waits: no timer, nothing to wake up for.

use crate::read::{Event, Header, Problem, Reader, What};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// How fast it can be played.
pub const SPEEDS: [f64; 6] = [0.5, 1.0, 1.5, 2.0, 4.0, 8.0];
/// With "skip idle time" no wait is longer than this.
pub const IDLE_LIMIT: Duration = Duration::from_secs(2);
/// Events applied between two looks for a newer command while it runs to another place.
const LOOK_EVERY: usize = 32;
/// The same in bytes: one event can hold megabytes.
const LOOK_BYTES: usize = 256 * 1024;
/// What the screen gets at once. It draws each piece in one go, and whoever shows it waits that long at most.
const PIECE: usize = 64 * 1024;

/// Where it is drawn. Called on the player's thread.
pub trait Screen: Send {
    /// A new, empty terminal of this size: nothing of what was drawn before counts.
    fn reset(&mut self, cols: u16, rows: u16);
    fn resize(&mut self, cols: u16, rows: u16);
    fn output(&mut self, bytes: &[u8]);
    /// What was drawn since the last call may be shown.
    fn show(&mut self);
}

enum Command {
    Play,
    Pause,
    Seek(Duration),
    Speed(f64),
    SkipIdle(bool),
    Close,
}

/// What the view shows.
#[derive(Debug, Clone)]
pub struct State {
    pub header: Option<Header>,
    pub playing: bool,
    /// It played to the end; playing again starts over.
    pub ended: bool,
    pub speed: f64,
    pub skip_idle: bool,
    /// The recording's length, once the file was read through.
    pub length: Option<Duration>,
    /// Why it can't be played, or not on from here.
    pub problem: Option<Problem>,
    /// The place at `since`, which moves on from there while it plays.
    at: Duration,
    since: Instant,
    /// It doesn't move past the next event's time.
    next: Duration,
}

impl State {
    /// The place in the recording now.
    pub fn place(&self) -> Duration {
        if !self.playing {
            return self.at;
        }
        let gone = self.since.elapsed().mul_f64(self.speed);
        (self.at + gone).min(self.next.max(self.at))
    }
}

struct Shared {
    state: Mutex<State>,
    /// The first pass, which finds the length, stops.
    closed: AtomicBool,
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Plays one file. Dropping it ends its threads.
pub struct Player {
    tx: Sender<Command>,
    shared: Arc<Shared>,
}

impl Player {
    /// Opens `path` and starts to play it. `changed` is called on one of the player's threads whenever [`State`]
    /// changed other than by time going on: it must not block.
    pub fn open(
        path: PathBuf,
        screen: Box<dyn Screen>,
        changed: impl Fn() + Send + Sync + 'static,
    ) -> std::io::Result<Player> {
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                header: None,
                playing: true,
                ended: false,
                speed: 1.0,
                skip_idle: true,
                length: None,
                problem: None,
                at: Duration::ZERO,
                since: Instant::now(),
                next: Duration::ZERO,
            }),
            closed: AtomicBool::new(false),
        });
        let changed: Changed = Arc::new(changed);
        let (tx, rx) = channel();
        let (path2, s, c) = (path.clone(), shared.clone(), changed.clone());
        std::thread::Builder::new()
            .name("myxterm-replay".into())
            .spawn(move || {
                // A panic costs this recording, and its tab says so.
                let ran = AssertUnwindSafe(|| run(&path, screen, &rx, &s, &c));
                let failed = match catch_unwind(ran) {
                    Ok(done) => done.err(),
                    Err(_) => Some(Problem::Io("internal error".into())),
                };
                if let Some(p) = failed {
                    let mut st = s.state();
                    (st.at, st.playing) = (st.place(), false);
                    st.problem = Some(p);
                    drop(st);
                    c();
                }
            })?;
        let s = shared.clone();
        std::thread::Builder::new()
            .name("myxterm-replay-length".into())
            .spawn(move || {
                let length = length(&path2, &s.closed);
                if let Some(l) = length {
                    s.state().length = Some(l);
                    changed();
                }
            })?;
        Ok(Player { tx, shared })
    }

    pub fn state(&self) -> State {
        self.shared.state().clone()
    }

    pub fn play(&self) {
        let _ = self.tx.send(Command::Play);
    }

    pub fn pause(&self) {
        let _ = self.tx.send(Command::Pause);
    }

    pub fn seek(&self, to: Duration) {
        let _ = self.tx.send(Command::Seek(to));
    }

    pub fn set_speed(&self, speed: f64) {
        let _ = self.tx.send(Command::Speed(speed.clamp(0.5, 8.0)));
    }

    pub fn skip_idle(&self, on: bool) {
        let _ = self.tx.send(Command::SkipIdle(on));
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.shared.closed.store(true, Ordering::Release);
        let _ = self.tx.send(Command::Close);
    }
}

type Changed = Arc<dyn Fn() + Send + Sync>;

/// The time of the last event that can be read; `None` when closed meanwhile or not readable at all.
fn length(path: &Path, closed: &AtomicBool) -> Option<Duration> {
    let mut r = Reader::open(path).ok()?;
    let mut last = Duration::ZERO;
    while let Ok(Some(e)) = r.next_event() {
        last = e.at;
        if closed.load(Ordering::Acquire) {
            return None;
        }
    }
    Some(last)
}

struct Run<'a> {
    path: &'a Path,
    closed: &'a AtomicBool,
    reader: Reader<std::io::BufReader<std::io::Take<std::fs::File>>>,
    screen: Box<dyn Screen>,
    /// Read, not yet drawn.
    next: Option<Event>,
    /// The time of what is drawn.
    at: Duration,
    /// The place `at_now` stood for at this moment.
    base: (Instant, Duration),
    playing: bool,
    ended: bool,
    speed: f64,
    skip_idle: bool,
}

impl Run<'_> {
    /// The next event, read if need be. `None`: the end.
    fn peek(&mut self) -> Result<Option<Duration>, Problem> {
        if self.next.is_none() {
            self.next = self.reader.next_event()?;
        }
        Ok(self.next.as_ref().map(|e| e.at))
    }

    /// How many bytes it drew. It stops in the middle of an event when the player is closed.
    fn draw_next(&mut self) -> usize {
        let Some(e) = self.next.take() else { return 0 };
        self.at = e.at;
        match e.what {
            What::Output(s) => {
                for piece in s.as_bytes().chunks(PIECE) {
                    if self.closed.load(Ordering::Acquire) {
                        break;
                    }
                    self.screen.output(piece);
                }
                s.len()
            }
            What::Resize(c, r) => {
                self.screen.resize(c, r);
                0
            }
        }
    }

    fn rewind(&mut self) -> Result<(), Problem> {
        self.reader = Reader::open(self.path)?;
        self.next = None;
        self.at = Duration::ZERO;
        let h = self.reader.header();
        self.screen.reset(h.cols, h.rows);
        Ok(())
    }

    /// The place now, while it plays or not.
    fn place(&self) -> Duration {
        if !self.playing {
            return self.base.1;
        }
        let p = self.base.1 + self.base.0.elapsed().mul_f64(self.speed);
        // Never past what is not drawn yet, however late this thread is.
        self.next.as_ref().map_or(p, |e| p.min(e.at.max(self.at)))
    }

    fn stand_at(&mut self, place: Duration) {
        self.base = (Instant::now(), place);
    }

    fn publish(&self, shared: &Shared) {
        let mut st = shared.state();
        st.at = self.place();
        st.since = Instant::now();
        st.next = self.next.as_ref().map_or(self.at, |e| e.at);
        (st.playing, st.ended) = (self.playing, self.ended);
        (st.speed, st.skip_idle) = (self.speed, self.skip_idle);
    }
}

fn run(
    path: &Path,
    screen: Box<dyn Screen>,
    rx: &Receiver<Command>,
    shared: &Shared,
    changed: &Changed,
) -> Result<(), Problem> {
    let reader = Reader::open(path)?;
    let header = reader.header().clone();
    let mut p = Run {
        path,
        closed: &shared.closed,
        reader,
        screen,
        next: None,
        at: Duration::ZERO,
        base: (Instant::now(), Duration::ZERO),
        playing: true,
        ended: false,
        speed: 1.0,
        skip_idle: true,
    };
    p.screen.reset(header.cols, header.rows);
    p.screen.show();
    shared.state().header = Some(header);
    changed();
    // A command that came in while it ran to another place.
    let mut waiting: Option<Command> = None;
    loop {
        let mut command = waiting.take();
        if command.is_none() && !p.playing {
            command = Some(rx.recv().unwrap_or(Command::Close));
        } else if command.is_none() {
            let Some(at) = p.peek()? else {
                (p.playing, p.ended) = (false, true);
                p.stand_at(p.at);
                p.publish(shared);
                changed();
                continue;
            };
            if p.skip_idle && at.saturating_sub(p.place()) > IDLE_LIMIT {
                p.stand_at(at - IDLE_LIMIT);
            }
            p.publish(shared);
            let due = p.base.0 + at.saturating_sub(p.base.1).div_f64(p.speed);
            match rx.recv_timeout(due.saturating_duration_since(Instant::now())) {
                Ok(c) => command = Some(c),
                Err(RecvTimeoutError::Disconnected) => command = Some(Command::Close),
                Err(RecvTimeoutError::Timeout) => {
                    p.draw_next();
                    p.screen.show();
                    continue;
                }
            }
        }
        match command {
            None => {}
            Some(Command::Close) => return Ok(()),
            Some(Command::Pause) => {
                p.stand_at(p.place());
                p.playing = false;
            }
            Some(Command::Play) if p.ended => {
                p.rewind()?;
                p.stand_at(Duration::ZERO);
                (p.playing, p.ended) = (true, false);
            }
            Some(Command::Play) => {
                p.stand_at(p.place());
                p.playing = true;
            }
            Some(Command::Speed(s)) => {
                p.stand_at(p.place());
                p.speed = s;
            }
            Some(Command::SkipIdle(on)) => p.skip_idle = on,
            Some(Command::Seek(to)) => {
                waiting = seek(&mut p, to, rx)?;
                p.screen.show();
                p.ended = false;
            }
        }
        p.publish(shared);
        changed();
    }
}

/// Draws everything up to `to` at once. Going back means starting over with an empty terminal. A command that arrives
/// meanwhile ends it early and is returned.
fn seek(p: &mut Run, to: Duration, rx: &Receiver<Command>) -> Result<Option<Command>, Problem> {
    if to < p.at {
        p.rewind()?;
    }
    let (mut n, mut bytes) = (0, 0);
    while let Some(at) = p.peek()? {
        if at > to {
            break;
        }
        bytes += p.draw_next();
        n += 1;
        if n < LOOK_EVERY && bytes < LOOK_BYTES {
            continue;
        }
        (n, bytes) = (0, 0);
        if let Ok(c) = rx.try_recv() {
            p.stand_at(p.at);
            return Ok(Some(c));
        }
    }
    let end = p.next.is_none();
    p.stand_at(if end { p.at } else { to });
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[derive(Default)]
    struct Drawn {
        text: String,
        size: (u16, u16),
        resets: usize,
    }

    struct Paper(Arc<Mutex<Drawn>>);

    impl Screen for Paper {
        fn reset(&mut self, cols: u16, rows: u16) {
            let mut d = self.0.lock().expect("drawn");
            let resets = d.resets + 1;
            *d = Drawn {
                text: String::new(),
                size: (cols, rows),
                resets,
            };
        }
        fn resize(&mut self, cols: u16, rows: u16) {
            self.0.lock().expect("drawn").size = (cols, rows);
        }
        fn output(&mut self, bytes: &[u8]) {
            assert!(bytes.len() <= PIECE, "never much at once");
            let s = String::from_utf8_lossy(bytes);
            self.0.lock().expect("drawn").text.push_str(&s);
        }
        fn show(&mut self) {}
    }

    struct Rig {
        player: Player,
        drawn: Arc<Mutex<Drawn>>,
        changes: mpsc::Receiver<()>,
        _dir: tempfile::TempDir,
    }

    fn rig(body: &str) -> Rig {
        let dir = tempfile::tempdir().expect("tmp");
        let path = dir.path().join("a.cast");
        let head = "{\"version\": 2, \"width\": 80, \"height\": 24}\n";
        std::fs::write(&path, format!("{head}{body}")).expect("write");
        let drawn = Arc::new(Mutex::new(Drawn::default()));
        let (tx, changes) = mpsc::channel();
        let tx = Mutex::new(tx);
        let player = Player::open(path, Box::new(Paper(drawn.clone())), move || {
            let _ = tx.lock().expect("tx").send(());
        })
        .expect("open");
        Rig {
            player,
            drawn,
            changes,
            _dir: dir,
        }
    }

    impl Rig {
        fn until(&self, what: &str, ok: impl Fn(&State) -> bool) -> State {
            let end = Instant::now() + Duration::from_secs(20);
            loop {
                let s = self.player.state();
                if ok(&s) {
                    return s;
                }
                let left = end.saturating_duration_since(Instant::now());
                assert!(!left.is_zero(), "{what}: {s:?}");
                let _ = self
                    .changes
                    .recv_timeout(left.min(Duration::from_millis(50)));
            }
        }
        fn text(&self) -> String {
            self.drawn.lock().expect("drawn").text.clone()
        }
    }

    const LONG: &str = "[0.0, \"o\", \"a\"]\n[100, \"o\", \"b\"]\n[100.1, \"r\", \"100x30\"]\n[200, \"o\", \"c\"]\n[3000, \"o\", \"d\"]\n";

    #[test]
    fn it_plays_to_the_end_and_again_from_the_start() {
        let r = rig("[0.01, \"o\", \"a\"]\n[0.02, \"o\", \"b\"]\n");
        let s = r.until("the end", |s| s.ended && s.length.is_some());
        assert_eq!((r.text().as_str(), s.playing), ("ab", false));
        assert_eq!(s.length, Some(Duration::from_millis(20)));
        assert_eq!(s.place(), Duration::from_millis(20));
        r.player.play();
        r.until("started over", |_| {
            r.drawn.lock().expect("drawn").resets == 2 && r.player.state().ended
        });
        assert_eq!(r.text(), "ab");
    }

    #[test]
    fn seeking_draws_what_was_there_then() {
        let r = rig(LONG);
        r.player.pause();
        r.until("paused", |s| !s.playing);
        r.player.seek(Duration::from_secs(150));
        r.until("there", |s| s.place() == Duration::from_secs(150));
        assert_eq!(r.text(), "ab");
        assert_eq!(r.drawn.lock().expect("drawn").size, (100, 30));
        r.player.seek(Duration::from_secs(50));
        r.until("back", |s| s.place() == Duration::from_secs(50));
        assert_eq!(r.text(), "a");
        let d = r.drawn.lock().expect("drawn");
        assert_eq!((d.size, d.resets), ((80, 24), 2), "a new terminal");
        drop(d);
        r.player.seek(Duration::from_secs(99_999));
        r.until("the end", |s| s.place() == Duration::from_secs(3000));
        assert_eq!(r.text(), "abcd");
    }

    #[test]
    fn idle_time_is_skipped_only_when_asked() {
        let r = rig(LONG);
        r.player.set_speed(8.0);
        // 100 s, 100 s and 2800 s of nothing: a quarter of a second each.
        let s = r.until("the end", |s| s.ended);
        assert_eq!((s.speed, r.text().as_str()), (8.0, "abcd"));

        let r = rig(LONG);
        r.player.skip_idle(false);
        r.player.seek(Duration::from_secs(1));
        r.until("there", |s| s.place() >= Duration::from_secs(1));
        std::thread::sleep(Duration::from_millis(300));
        let at = r.player.state().place();
        assert!(at < Duration::from_secs(50), "{at:?}");
        assert_eq!(r.text(), "a");
    }

    /// Draws slowly, so that a large recording takes minutes.
    struct Slow(Arc<AtomicBool>, Arc<std::sync::atomic::AtomicUsize>);

    impl Screen for Slow {
        fn reset(&mut self, _: u16, _: u16) {}
        fn resize(&mut self, _: u16, _: u16) {}
        fn output(&mut self, bytes: &[u8]) {
            assert!(bytes != b"panic", "a test");
            self.1.fetch_add(bytes.len(), Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(20));
        }
        fn show(&mut self) {}
    }

    impl Drop for Slow {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }

    fn slow(body: &str) -> (Player, Slow, tempfile::TempDir) {
        let dir = tempfile::tempdir().expect("tmp");
        let path = dir.path().join("a.cast");
        let head = "{\"version\": 2, \"width\": 80, \"height\": 24}\n";
        std::fs::write(&path, format!("{head}{body}")).expect("write");
        let (gone, bytes) = (Arc::default(), Arc::default());
        let screen = Slow(Arc::clone(&gone), Arc::clone(&bytes));
        let p = Player::open(path, Box::new(screen), || {}).expect("open");
        (p, Slow(gone, bytes), dir)
    }

    fn wait(what: &str, ok: impl Fn() -> bool) {
        let end = Instant::now() + Duration::from_secs(20);
        while !ok() {
            assert!(Instant::now() < end, "{what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Large events: a command is looked for between them, and closing stops in the middle of one.
    #[test]
    fn a_large_event_keeps_nobody_waiting() {
        let mb = "x".repeat(1 << 20);
        let body: String = (1..=30)
            .map(|i| format!("[{i}, \"o\", \"{mb}\"]\n"))
            .collect();
        // 30 MB in pieces of 64 KB, 20 ms each: about 10 s.
        let (p, seen, _dir) = slow(&body);
        p.seek(Duration::from_secs(30));
        wait("it runs", || seen.1.load(Ordering::SeqCst) > 0);
        p.pause();
        wait("paused on the way", || !p.state().playing);
        assert!(seen.1.load(Ordering::SeqCst) < 10 << 20);
        p.seek(Duration::from_secs(30));
        std::thread::sleep(Duration::from_millis(50));
        let before = seen.1.load(Ordering::SeqCst);
        drop(p);
        wait("the thread ended", || seen.0.load(Ordering::SeqCst));
        let more = seen.1.load(Ordering::SeqCst) - before;
        assert!(more < 1 << 20, "in the middle of an event: {more}");
    }

    #[test]
    fn a_panic_is_said_in_the_tab() {
        let (p, seen, _dir) = slow("[0.01, \"o\", \"a\"]\n[0.02, \"o\", \"panic\"]\n");
        wait("the problem", || p.state().problem.is_some());
        assert_eq!(
            p.state().problem,
            Some(Problem::Io("internal error".into()))
        );
        assert!(!p.state().playing && seen.0.load(Ordering::SeqCst));
    }

    #[test]
    fn a_file_that_can_t_be_played_says_why() {
        let r = rig("");
        let s = r.until("an empty one ends", |s| s.ended);
        assert_eq!(s.problem, None);
        let p = Player::open(
            "/nowhere/x.cast".into(),
            Box::new(Paper(r.drawn.clone())),
            || {},
        )
        .expect("open");
        let end = Instant::now() + Duration::from_secs(20);
        while p.state().problem.is_none() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(matches!(p.state().problem, Some(Problem::Io(_))));
    }
}
