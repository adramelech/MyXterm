//! The player: takes waves from the protocol side, keeps the sound device open only while there is sound, and says
//! how it goes ([`Status`]).
//!
//! The device belongs to one thread, the player thread. Opening a device can take long or hang; nothing waits for it:
//! not the network side, not a drop of the player.

use crate::feed::{Feed, Playout};
use crate::format::Format;
use crate::ring::Ring;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// How the sound of this session is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// The server has not opened a sound channel (yet), or it was switched off after an error.
    Off,
    /// Formats are agreed; sound plays when the server sends it.
    Ready,
    /// The server has no format MyXterm plays.
    NoFormat,
    /// This computer has no sound output that works. Tried again with a later sound.
    NoDevice,
}

/// Which channel the server speaks on. Servers use one of them; both feed the same player.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lane {
    Static,
    Dynamic,
}

/// The device can't be opened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unavailable;

/// The sound device. Used from the player thread only.
pub trait Output: Send + 'static {
    /// The open device; dropping it closes it.
    type Stream;
    /// Opens the default output and lets it pull sound from the source's [`Feed`].
    fn open(&mut self, source: &Source) -> Result<Self::Stream, Unavailable>;
}

/// When the device is closed and tried again.
#[derive(Debug, Clone, Copy)]
pub struct Timing {
    /// The device is closed after this long without an audible sample.
    pub silence: Duration,
    /// After a failure the device is tried again with the first audible wave after this long.
    pub retry: Duration,
}

impl Default for Timing {
    /// Proposed, not measured.
    fn default() -> Self {
        Self {
            silence: Duration::from_secs(5),
            retry: Duration::from_secs(3),
        }
    }
}

/// Longer blocks count as this long: what the buffer grows to is bounded, whatever a server sends.
const LONGEST_BLOCK_MS: u32 = 300;

const LANE_OFF: u8 = 0;
const LANE_READY: u8 = 1;
const LANE_NO_FORMAT: u8 = 2;

const CLOSED: u8 = 0;
const OPENING: u8 = 1;
const OPEN: u8 = 2;

pub(crate) struct Shared {
    pub(crate) ring: Ring,
    /// Frames per second of what is in the ring (0: nothing was played yet).
    rate: AtomicU32,
    /// Frames of the longest block received at this rate, up to [`LONGEST_BLOCK_MS`].
    block: AtomicU32,
    muted: AtomicBool,
    lanes: [AtomicU8; 2],
    device: AtomicU8,
    /// The open device reported that it is gone.
    lost: AtomicBool,
    /// The last attempt to open the device, or the open device, failed.
    no_device: AtomicBool,
    /// When a sample was last audible, and before when the device isn't tried again (ms since `start`).
    heard: AtomicU64,
    retry_at: AtomicU64,
    start: Instant,
    timing: Timing,
    changed: Box<dyn Fn() + Send + Sync>,
    bell: Mutex<Bell>,
    ring_bell: Condvar,
}

#[derive(Default)]
struct Bell {
    open: bool,
    quit: bool,
}

impl Shared {
    pub(crate) fn rate(&self) -> u32 {
        self.rate.load(Ordering::Acquire)
    }

    pub(crate) fn block(&self) -> u32 {
        self.block.load(Ordering::Acquire)
    }

    pub(crate) fn muted(&self) -> bool {
        self.muted.load(Ordering::Acquire)
    }

    fn now(&self) -> u64 {
        u64::try_from(self.start.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    fn bell(&self) -> MutexGuard<'_, Bell> {
        self.bell.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn status(&self) -> Status {
        let lanes = [&self.lanes[0], &self.lanes[1]].map(|l| l.load(Ordering::Acquire));
        if lanes.contains(&LANE_READY) {
            if self.no_device.load(Ordering::Acquire) {
                Status::NoDevice
            } else {
                Status::Ready
            }
        } else if lanes.contains(&LANE_NO_FORMAT) {
            Status::NoFormat
        } else {
            Status::Off
        }
    }

    fn set_no_device(&self, v: bool) {
        if self.no_device.swap(v, Ordering::AcqRel) != v {
            (self.changed)();
        }
    }

    fn failed(&self) {
        let retry = u64::try_from(self.timing.retry.as_millis()).unwrap_or(u64::MAX);
        self.retry_at
            .store(self.now().saturating_add(retry), Ordering::Release);
        self.set_no_device(true);
    }
}

/// What an [`Output`] gets to open a device with.
pub struct Source {
    shared: Arc<Shared>,
    playout: fn() -> Box<dyn Playout>,
}

impl Source {
    /// The reader for a device running at `device_rate` frames per second. `None`: no real device has this rate.
    pub fn feed(&self, device_rate: u32) -> Option<Feed> {
        Feed::new(self.shared.clone(), (self.playout)(), device_rate)
    }

    /// To be called (from any thread) when the open device is gone: it is closed, and opened again with a later wave.
    pub fn lost(&self) -> impl Fn() + Send + Sync + 'static {
        let shared = self.shared.clone();
        move || shared.lost.store(true, Ordering::Release)
    }
}

/// The sound of one session. Survives a server handover: the new connection's channels use the same player.
pub struct Player {
    shared: Arc<Shared>,
}

impl std::fmt::Debug for Player {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Player")
            .field("status", &self.status())
            .field("muted", &self.muted())
            .finish_non_exhaustive()
    }
}

impl Player {
    /// Starts the player thread, which sleeps until there is something to play. `changed` is called, from any thread,
    /// when [`Player::status`] may have changed; it must not wait.
    pub fn start(
        output: impl Output,
        playout: fn() -> Box<dyn Playout>,
        timing: Timing,
        muted: bool,
        changed: impl Fn() + Send + Sync + 'static,
    ) -> std::io::Result<Self> {
        let shared = Arc::new(Shared {
            ring: Ring::new(),
            rate: AtomicU32::new(0),
            block: AtomicU32::new(0),
            muted: AtomicBool::new(muted),
            lanes: [AtomicU8::new(LANE_OFF), AtomicU8::new(LANE_OFF)],
            device: AtomicU8::new(CLOSED),
            lost: AtomicBool::new(false),
            no_device: AtomicBool::new(false),
            heard: AtomicU64::new(0),
            retry_at: AtomicU64::new(0),
            start: Instant::now(),
            timing,
            changed: Box::new(changed),
            bell: Mutex::new(Bell::default()),
            ring_bell: Condvar::new(),
        });
        let source = Source {
            shared: shared.clone(),
            playout,
        };
        std::thread::Builder::new()
            .name("rdp-sound".into())
            .spawn(move || keep(&source, output))?;
        Ok(Self { shared })
    }

    pub fn status(&self) -> Status {
        self.shared.status()
    }

    pub fn muted(&self) -> bool {
        self.shared.muted()
    }

    /// Mute at once: the device gets silence from its next period on, and nothing received while muted is ever played.
    pub fn set_muted(&self, muted: bool) {
        self.shared.muted.store(muted, Ordering::Release);
        self.shared.ring.clear();
    }

    /// The server's format list on `lane` was answered; `any`: with at least one format.
    pub fn negotiated(&self, lane: Lane, any: bool) {
        self.lane(lane, if any { LANE_READY } else { LANE_NO_FORMAT });
    }

    /// `lane` is closed, or switched off after an error.
    pub fn detached(&self, lane: Lane) {
        self.lane(lane, LANE_OFF);
    }

    fn lane(&self, lane: Lane, v: u8) {
        let l = match lane {
            Lane::Static => &self.shared.lanes[0],
            Lane::Dynamic => &self.shared.lanes[1],
        };
        if l.swap(v, Ordering::AcqRel) != v {
            (self.shared.changed)();
        }
    }

    /// Nothing received so far is played any more (a new connection takes over).
    pub fn clear(&self) {
        self.shared.ring.clear();
    }

    /// One block of sound. Never waits for the device.
    pub fn wave(&self, format: Format, pcm: &[u8]) {
        let s = &*self.shared;
        if s.muted() {
            return;
        }
        if s.rate.load(Ordering::Relaxed) != format.rate {
            // What is left of the old rate would play at the wrong pitch.
            s.ring.clear();
            s.block.store(0, Ordering::Release);
            s.rate.store(format.rate, Ordering::Release);
        }
        let frames = u32::try_from(pcm.len() / format.frame_bytes()).unwrap_or(u32::MAX);
        let longest = format.rate.saturating_mul(LONGEST_BLOCK_MS) / 1000;
        s.block.fetch_max(frames.min(longest), Ordering::AcqRel);
        let audible = s.ring.push(pcm, format.channels);
        if s.muted() {
            // Muted while this block was being written.
            s.ring.clear();
            return;
        }
        if !audible {
            if s.device.load(Ordering::Acquire) == CLOSED {
                // Silence doesn't open the device and isn't kept for it.
                s.ring.clear();
            }
            return;
        }
        let now = s.now();
        s.heard.store(now, Ordering::Release);
        let state = s.device.load(Ordering::Acquire);
        let lost = s.lost.load(Ordering::Acquire);
        if state == OPENING || (state == OPEN && !lost) {
            return;
        }
        if state == CLOSED && now < s.retry_at.load(Ordering::Acquire) {
            s.ring.clear();
            return;
        }
        s.bell().open = true;
        s.ring_bell.notify_one();
    }

    /// How long until the sound received so far has been played (for the server's own pacing). Zero while nothing plays.
    pub fn latency(&self) -> Duration {
        let s = &*self.shared;
        let rate = s.rate();
        if rate == 0 || s.muted() || s.device.load(Ordering::Acquire) != OPEN {
            return Duration::ZERO;
        }
        Duration::from_secs_f64(s.ring.waiting() as f64 / f64::from(rate))
    }
}

impl Drop for Player {
    /// The thread closes the device and ends by itself; it isn't waited for (a device driver may hang).
    fn drop(&mut self) {
        self.shared.bell().quit = true;
        self.shared.ring_bell.notify_one();
    }
}

/// The player thread.
fn keep<O: Output>(source: &Source, mut output: O) {
    let s = &*source.shared;
    loop {
        // Closed: sleep without a timeout until a wave rings.
        {
            let mut bell = s.bell();
            while !bell.open && !bell.quit {
                bell = s
                    .ring_bell
                    .wait(bell)
                    .unwrap_or_else(PoisonError::into_inner);
            }
            if bell.quit {
                return;
            }
            bell.open = false;
        }
        s.lost.store(false, Ordering::Release);
        s.device.store(OPENING, Ordering::Release);
        let stream = match output.open(source) {
            Ok(stream) => stream,
            Err(Unavailable) => {
                s.ring.clear();
                s.failed();
                // A wave that rang while the attempt began doesn't make a second one.
                s.bell().open = false;
                s.device.store(CLOSED, Ordering::Release);
                continue;
            }
        };
        let opened = s.now();
        s.device.store(OPEN, Ordering::Release);
        s.set_no_device(false);
        let end = stay_open(s, opened);
        drop(stream);
        match end {
            End::Quit => return,
            End::Silence => s.ring.clear(),
            // Headphones pulled in the middle of a sound: the default output is opened again at once. A device that
            // is lost right after it was opened counts as a failure, so this can't become a loop.
            End::Lost if Duration::from_millis(s.now() - opened) >= s.timing.retry => {
                s.bell().open = true;
            }
            End::Lost => {
                s.ring.clear();
                s.failed();
            }
        }
        s.device.store(CLOSED, Ordering::Release);
    }
}

/// Why the device is closed.
enum End {
    Silence,
    Lost,
    Quit,
}

/// Waits while the device plays: until the silence is long enough, a wave finds the device lost, or the end. Wakes
/// about once per silence time, for that one deadline.
fn stay_open(s: &Shared, opened: u64) -> End {
    let silence = u64::try_from(s.timing.silence.as_millis()).unwrap_or(u64::MAX);
    let mut bell = s.bell();
    loop {
        if bell.quit {
            return End::Quit;
        }
        // A wave rings while the device is open only when the device is lost.
        if std::mem::take(&mut bell.open) && s.lost.load(Ordering::Acquire) {
            return End::Lost;
        }
        let until = s
            .heard
            .load(Ordering::Acquire)
            .max(opened)
            .saturating_add(silence);
        let now = s.now();
        if now >= until {
            return End::Silence;
        }
        bell = s
            .ring_bell
            .wait_timeout(bell, Duration::from_millis(until - now))
            .unwrap_or_else(PoisonError::into_inner)
            .0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::feed::{Step, fill};
    use std::sync::atomic::AtomicUsize;

    /// Plays whatever is there, without a jitter buffer.
    pub(crate) struct Plain;
    impl Playout for Plain {
        fn restart(&mut self, _rate: u32, _block: usize) {}
        fn next(&mut self, buffered: usize, requested: usize) -> Step {
            if buffered >= requested {
                Step::Play {
                    skip: 0,
                    consume: requested,
                }
            } else {
                Step::Underrun { consume: buffered }
            }
        }
        fn stretch(&self, input: &[i16], output: &mut [i16]) {
            let n = input.len() / 2;
            let m = output.len() / 2;
            for (i, o) in output.as_chunks_mut::<2>().0.iter_mut().enumerate() {
                let at = (i * n / m).min(n - 1) * 2;
                o.copy_from_slice(&input[at..at + 2]);
            }
        }
    }

    /// A device that is pulled by the test.
    #[derive(Default)]
    struct Fake {
        feed: Option<Feed>,
        lost: Option<Box<dyn Fn() + Send>>,
        rate: u32,
        broken: bool,
    }
    #[derive(Clone, Default)]
    struct FakeOutput {
        dev: Arc<Mutex<Fake>>,
        opens: Arc<AtomicUsize>,
        closes: Arc<AtomicUsize>,
    }
    struct Open(FakeOutput);
    impl Drop for Open {
        fn drop(&mut self) {
            self.0.dev.lock().unwrap().feed = None;
            self.0.closes.fetch_add(1, Ordering::SeqCst);
        }
    }
    impl Output for FakeOutput {
        type Stream = Open;
        fn open(&mut self, source: &Source) -> Result<Open, Unavailable> {
            self.opens.fetch_add(1, Ordering::SeqCst);
            let mut d = self.dev.lock().unwrap();
            if d.broken {
                return Err(Unavailable);
            }
            let rate = if d.rate == 0 { 48_000 } else { d.rate };
            d.feed = Some(source.feed(rate).ok_or(Unavailable)?);
            d.lost = Some(Box::new(source.lost()));
            Ok(Open(self.clone()))
        }
    }
    impl FakeOutput {
        fn pull(&self, frames: usize) -> Vec<i16> {
            let mut out = vec![7; frames * 2];
            let mut d = self.dev.lock().unwrap();
            d.feed
                .as_mut()
                .expect("the device is open")
                .render(&mut out);
            out
        }
        fn opens(&self) -> usize {
            self.opens.load(Ordering::SeqCst)
        }
        fn closes(&self) -> usize {
            self.closes.load(Ordering::SeqCst)
        }
    }

    fn until(what: &str, f: impl Fn() -> bool) {
        let t = Instant::now();
        while !f() {
            assert!(t.elapsed() < Duration::from_secs(20), "waiting for {what}");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    const CD: Format = Format {
        rate: 44_100,
        channels: 2,
    };
    const HD: Format = Format {
        rate: 48_000,
        channels: 2,
    };
    const LONG: Timing = Timing {
        silence: Duration::from_secs(60),
        retry: Duration::from_secs(60),
    };

    fn player(timing: Timing) -> (Player, FakeOutput, Arc<AtomicUsize>) {
        let out = FakeOutput::default();
        let changes = Arc::new(AtomicUsize::new(0));
        let c = changes.clone();
        let p = Player::start(
            out.clone(),
            || Box::new(Plain),
            timing,
            false,
            move || {
                c.fetch_add(1, Ordering::SeqCst);
            },
        )
        .expect("a thread");
        (p, out, changes)
    }

    fn is_open(p: &Player) -> bool {
        p.shared.device.load(Ordering::SeqCst) == OPEN
    }

    fn tone(frames: usize, v: i16) -> Vec<u8> {
        std::iter::repeat_n(v.to_le_bytes(), frames * 2)
            .flatten()
            .collect()
    }

    #[test]
    fn the_device_opens_with_the_first_audible_wave_and_plays_it() {
        let (p, out, _) = player(LONG);
        p.negotiated(Lane::Static, true);
        assert_eq!(p.status(), Status::Ready);
        p.wave(HD, &tone(480, 0));
        std::thread::sleep(Duration::from_millis(30));
        assert_eq!(out.opens(), 0, "silence opens nothing");
        assert_eq!(p.latency(), Duration::ZERO);
        p.wave(HD, &tone(480, 1000));
        until("open", || is_open(&p));
        assert_eq!(p.latency(), Duration::from_millis(10));
        assert!(out.pull(480).iter().all(|s| *s == 1000));
        assert_eq!(p.latency(), Duration::ZERO);
        assert!(out.pull(480).iter().all(|s| *s == 0), "then silence");
        assert_eq!(out.opens(), 1);
    }

    #[test]
    fn mute_is_immediate_and_never_plays_the_past() {
        let (p, out, _) = player(LONG);
        p.wave(HD, &tone(4800, 5));
        until("open", || is_open(&p));
        assert_eq!(out.pull(10)[0], 5);
        p.set_muted(true);
        assert!(p.muted());
        assert!(out.pull(480).iter().all(|s| *s == 0));
        p.wave(HD, &tone(4800, 6));
        assert_eq!(p.latency(), Duration::ZERO);
        p.set_muted(false);
        assert!(out.pull(480).iter().all(|s| *s == 0));
        p.wave(HD, &tone(480, 7));
        assert_eq!(out.pull(480)[0], 7);
    }

    #[test]
    fn a_muted_session_opens_no_device() {
        let out = FakeOutput::default();
        let p = Player::start(out.clone(), || Box::new(Plain), LONG, true, || {}).unwrap();
        p.wave(HD, &tone(480, 5));
        std::thread::sleep(Duration::from_millis(30));
        assert_eq!(out.opens(), 0);
        p.set_muted(false);
        p.wave(HD, &tone(480, 5));
        until("open", || is_open(&p));
    }

    #[test]
    fn silence_closes_the_device_and_a_later_sound_opens_it_again() {
        let (p, out, _) = player(Timing {
            silence: Duration::from_millis(60),
            retry: Duration::from_millis(10),
        });
        p.wave(HD, &tone(480, 5));
        until("open", || out.opens() == 1);
        let t = Instant::now();
        while out.closes() == 0 {
            assert!(t.elapsed() < Duration::from_secs(20), "closed in silence");
            // All-zero blocks are silence too.
            p.wave(HD, &tone(480, 0));
            std::thread::sleep(Duration::from_millis(5));
        }
        until("closed", || {
            p.shared.device.load(Ordering::SeqCst) == CLOSED
        });
        assert_eq!(out.opens(), 1);
        p.wave(HD, &tone(480, 5));
        until("open again", || out.opens() == 2);
    }

    #[test]
    fn a_missing_device_is_tried_again_with_a_later_wave_only() {
        let (p, out, changes) = player(Timing {
            silence: Duration::from_secs(60),
            retry: Duration::from_millis(150),
        });
        p.negotiated(Lane::Dynamic, true);
        out.dev.lock().unwrap().broken = true;
        p.wave(HD, &tone(480, 5));
        until("the failure", || p.status() == Status::NoDevice);
        until("closed", || {
            p.shared.device.load(Ordering::SeqCst) == CLOSED
        });
        for _ in 0..20 {
            p.wave(HD, &tone(480, 5));
        }
        assert_eq!(out.opens(), 1, "a flood doesn't hammer the device");
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(out.opens(), 1, "no wave, no attempt");
        out.dev.lock().unwrap().broken = false;
        p.wave(HD, &tone(480, 5));
        until("open", || p.status() == Status::Ready && is_open(&p));
        assert_eq!(out.opens(), 2);
        assert_eq!(changes.load(Ordering::SeqCst), 3);
    }

    #[test]
    fn a_lost_device_is_opened_again_but_not_in_a_loop() {
        let (p, out, _) = player(Timing {
            silence: Duration::from_secs(60),
            retry: Duration::from_millis(100),
        });
        p.negotiated(Lane::Static, true);
        p.wave(HD, &tone(480, 5));
        until("open", || is_open(&p));
        // Lost right after opening: a failure, with its pause.
        (out.dev.lock().unwrap().lost.as_ref().unwrap())();
        p.wave(HD, &tone(480, 5));
        until("the failure", || p.status() == Status::NoDevice);
        std::thread::sleep(Duration::from_millis(150));
        assert_eq!(out.opens(), 1);
        p.wave(HD, &tone(480, 5));
        until("open", || out.opens() == 2 && is_open(&p));
        // Lost later: the next wave opens the default device at once.
        std::thread::sleep(Duration::from_millis(150));
        (out.dev.lock().unwrap().lost.as_ref().unwrap())();
        assert_eq!(out.opens(), 2, "nothing happens before a wave");
        p.wave(HD, &tone(480, 5));
        until("open at once", || out.opens() == 3 && is_open(&p));
        assert_eq!(p.status(), Status::Ready);
    }

    #[test]
    fn a_new_rate_drops_what_is_left_of_the_old_one() {
        let (p, out, _) = player(LONG);
        p.wave(HD, &tone(480, 5));
        until("open", || is_open(&p));
        p.wave(CD, &tone(441, 9));
        let got = out.pull(480);
        assert!(got.iter().all(|s| *s == 9), "441 frames fill 480");
        assert_eq!(out.pull(48)[0], 0);
        // Rates that alternate with every wave: bounded, no panic.
        for i in 0..2000 {
            p.wave(if i % 2 == 0 { CD } else { HD }, &tone(64, 3));
        }
        out.pull(480);
    }

    #[test]
    fn a_flood_never_waits_and_stays_bounded() {
        let (p, out, _) = player(LONG);
        let block = tone(16_000, 5);
        for _ in 0..300 {
            p.wave(HD, &block);
        }
        until("open", || is_open(&p));
        p.wave(HD, &block);
        assert!(p.shared.ring.waiting() <= crate::RING_FRAMES);
        assert_eq!(out.pull(4096).len(), 8192);
    }

    #[test]
    fn a_device_that_opens_slowly_starts_near_the_present() {
        let (p, out, _) = player(LONG);
        // One second arrives before the reader exists.
        p.shared.rate.store(48_000, Ordering::SeqCst);
        p.shared.ring.push(&tone(48_000, 5), 2);
        p.wave(HD, &tone(480, 5));
        until("open", || is_open(&p));
        out.pull(1);
        let ms = p.latency().as_millis();
        assert!((390..=400).contains(&ms), "{ms} ms");
    }

    #[test]
    fn both_channels_make_one_status() {
        let (p, _, changes) = player(LONG);
        assert_eq!(p.status(), Status::Off);
        p.negotiated(Lane::Static, false);
        assert_eq!(p.status(), Status::NoFormat);
        p.negotiated(Lane::Dynamic, true);
        assert_eq!(p.status(), Status::Ready);
        p.negotiated(Lane::Dynamic, true);
        assert_eq!(changes.load(Ordering::SeqCst), 2, "changes only");
        p.detached(Lane::Dynamic);
        assert_eq!(p.status(), Status::NoFormat);
        p.detached(Lane::Static);
        assert_eq!(p.status(), Status::Off);
    }

    #[test]
    fn dropping_the_player_closes_the_device_and_doesnt_wait() {
        let (p, out, _) = player(LONG);
        p.wave(HD, &tone(480, 5));
        until("open", || is_open(&p));
        drop(p);
        until("closed", || out.closes() == 1);

        /// A driver that never comes back.
        struct Hung;
        impl Output for Hung {
            type Stream = ();
            fn open(&mut self, _: &Source) -> Result<(), Unavailable> {
                loop {
                    std::thread::park();
                }
            }
        }
        let p = Player::start(Hung, || Box::new(Plain), LONG, false, || {}).unwrap();
        for _ in 0..200 {
            p.wave(HD, &tone(480, 5));
        }
        p.set_muted(true);
        drop(p);
    }

    #[test]
    fn any_device_shape_is_filled() {
        let (p, out, _) = player(LONG);
        p.wave(HD, &tone(4800, 100));
        until("open", || is_open(&p));
        let mut feed = out.dev.lock().unwrap().feed.take().unwrap();
        let mut scratch = vec![0i16; Feed::STEP * 2];
        let to_f32 = |s: i16| f32::from(s) / 32768.0;
        let mut six = vec![1.0f32; 6 * 10 + 3];
        fill(&mut feed, &mut six, 6, &mut scratch, to_f32);
        let v = to_f32(100);
        assert_eq!(six[..6], [v, v, 0.0, 0.0, 0.0, 0.0]);
        assert_eq!(six[60..], [0.0; 3], "an incomplete frame is silent");
        let mut one = vec![1i16; 2000];
        fill(&mut feed, &mut one, 1, &mut scratch, |s| s);
        assert!(one.iter().all(|s| *s == 100));
        let mut none = vec![1i16; 4];
        fill(&mut feed, &mut none, 0, &mut scratch, |s| s);
        assert_eq!(none, [0; 4]);
        // A device rate nothing real has.
        let source = Source {
            shared: p.shared.clone(),
            playout: || Box::new(Plain),
        };
        assert!(source.feed(0).is_none() && source.feed(1_000_000).is_none());
        // The slowest and the fastest accepted.
        for rate in [8_000, 384_000] {
            p.wave(HD, &tone(48_000, 5));
            let mut f = source.feed(rate).unwrap();
            let mut out = vec![0i16; 5000];
            f.render(&mut out);
            assert!(out.contains(&5));
        }
    }
}
