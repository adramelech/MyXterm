//! The session's loop, and the three sides the terminal session has: reader, writer, control.

use crate::net::{BUFFER, Net};
use crate::{Late, Live, clock, draw, end_of, lock, route};
use myxterm_mosh::{Client, Datagram, End, Event, Health, Millis, Received, Taken};
use myxterm_terminal::{Grid, Size, StreamControl};
use std::io::{self, ErrorKind, Read, Write};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::time::{Duration, Instant};
use tokio::runtime::Handle;
use tokio::sync::Notify;

/// Pictures aren't drawn more often: a fast display's frame.
const FRAME: u64 = 8;
/// Packets handled before something else gets a turn.
const MANY: usize = 64;
/// The same as a time: an instruction may have much to draw.
const TURN: Duration = Duration::from_millis(50);

pub(crate) struct Core {
    pub(crate) client: Mutex<Client>,
    /// Something for the loop to do: keys, a size, the end.
    pub(crate) wake: Notify,
    /// Input was confirmed, or the state changed: for a writer that waits.
    pub(crate) room: Condvar,
    size: Mutex<Option<(u16, u16)>>,
    grid: Mutex<Option<Grid>>,
    closed: AtomicBool,
    /// Its reader is gone: nothing more goes out.
    over: AtomicBool,
    /// This computer's network changed.
    pub(crate) moved: AtomicBool,
    /// How much of a paste its writer still has. Only changed with `client` locked.
    pub(crate) left: AtomicUsize,
    live: Arc<Live>,
}

/// Every session of this program that may still run, for [`end_all`].
static ALL: Mutex<Vec<Weak<Core>>> = Mutex::new(Vec::new());

/// The program ends: ends the shells on the hosts too and waits up to `wait` for them to confirm it. Without this they
/// would stay until mosh-server gives up.
pub fn end_all(wait: Duration) {
    let cores: Vec<Arc<Core>> = lock(&ALL).drain(..).filter_map(|c| c.upgrade()).collect();
    cores.iter().for_each(|c| c.close());
    let until = Instant::now() + wait;
    let over = |c: &Arc<Core>| c.over.load(Ordering::Acquire);
    while !cores.iter().all(over) && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// This computer has other addresses now.
fn network_changed() {
    for c in lock(&ALL).iter().filter_map(Weak::upgrade) {
        c.moved.store(true, Ordering::Release);
        c.wake.notify_one();
    }
}

/// How often any session's loop ran, for measuring.
#[cfg(test)]
pub(crate) static TURNS: AtomicUsize = AtomicUsize::new(0);

impl Core {
    pub(crate) fn new(client: Client, live: Arc<Live>) -> Arc<Core> {
        let core = Arc::new(Core {
            client: Mutex::new(client),
            wake: Notify::new(),
            room: Condvar::new(),
            size: Mutex::default(),
            grid: Mutex::default(),
            closed: AtomicBool::new(false),
            over: AtomicBool::new(false),
            moved: AtomicBool::new(false),
            left: AtomicUsize::new(0),
            live,
        });
        *lock(&core.live.core) = Arc::downgrade(&core);
        core
    }

    /// Stops a paste. The waiting writer sees that nothing is left of its part.
    pub(crate) fn stop_sending(&self) -> usize {
        let (n, news) = {
            let mut c = lock(&self.client);
            let n = c.drop_unsent() + self.left.swap(0, Ordering::AcqRel);
            (n, self.live.unsent(0))
        };
        self.room.notify_all();
        self.live.tell(news);
        n
    }

    /// The yes to input that waits for one. `false`: nothing waited any more.
    pub(crate) fn send_late(&self) -> bool {
        let sent = lock(&self.client).send_late(clock::now());
        self.wake.notify_one();
        sent
    }

    /// Runs until the end; without a grid only until the first packet (`None`).
    async fn run(&self, net: &mut Net, grid: Option<&Grid>) -> Option<End> {
        let mut buffer = vec![0u8; 2 * BUFFER];
        let mut out = Datagram::default();
        let (mut title, mut drawn, mut heard) = (None, 0, clock::now());
        let mut fresh = false;
        let mut events = Vec::new();
        // Other addresses here since then, and no packet came after that.
        let mut moved: Option<Millis> = None;
        loop {
            #[cfg(test)]
            TURNS.fetch_add(1, Ordering::Relaxed);
            let now = clock::now();
            if self.moved.swap(false, Ordering::AcqRel) {
                moved = Some(now);
            }
            moved = moved.filter(|t| heard <= *t);
            let mut news = false;
            let (due, frame, end) = {
                let mut c = lock(&self.client);
                if let Some((cols, rows)) = lock(&self.size).take() {
                    c.size(cols, rows);
                }
                if self.closed.load(Ordering::Acquire) {
                    c.close(now);
                }
                // A session that is well needs nothing: its socket isn't tied to an address, and its next beat tells the
                // server the new one. Systems report a change also when only a lifetime was renewed.
                if moved.is_some() && !matches!(c.health(now), Health::Live { .. }) {
                    moved = None;
                    net.moved(now);
                    c.ask(now);
                }
                c.ask_before_late(self.live.asks());
                while c.send(now, &mut out) {
                    net.send(out.bytes());
                }
                news |= self.give_up(&mut c);
                news |= self
                    .live
                    .unsent(c.unsent() + self.left.load(Ordering::Acquire));
                events.extend(c.events());
                let health = c.health(now);
                news |= self.live.health(&health, now, heard);
                news |= self.live.waits(c.waits_for_yes(now), now);
                let due = c.deadline(now);
                // The server repeats its end until it is confirmed: that still goes out.
                let end = match health {
                    Health::Ended(e) if due.is_none() => Some(e),
                    _ => None,
                };
                let mut frame = None;
                if let Some(g) = grid
                    && (c.needs_drawing() || end.is_some())
                {
                    if now.0 >= drawn + FRAME || end.is_some() {
                        draw::draw(&mut c, g, &mut title);
                        drawn = now.0;
                    } else {
                        frame = Some(Millis(drawn + FRAME));
                    }
                }
                (due, frame, end)
            };
            // Nothing of the program outside runs while the client is locked.
            self.room.notify_all();
            for e in events.drain(..) {
                news |= self.event(e, grid);
            }
            self.live.tell(news);
            if let Some(end) = end {
                if let Some(g) = grid {
                    g.picture(|p| p.end());
                }
                return Some(end);
            }
            if grid.is_none() && fresh {
                return None;
            }
            net.renew(heard, now);
            let next = [due, frame, net.renew_at(heard)].into_iter().flatten();
            // At least 1 ms: the clock may have coarser steps than the timer, and must not make a busy loop.
            let wait = next
                .min()
                .map(|t| Duration::from_millis(t.0.saturating_sub(now.0).max(1)));
            let mut got = tokio::select! {
                n = net.receive(&mut buffer) => {
                    if n.is_none() {
                        // Errors in a row (no network) must not make a busy loop either.
                        tokio::time::sleep(Duration::from_millis(20)).await;
                    }
                    n
                }
                () = self.wake.notified() => None,
                () = tokio::time::sleep(wait.unwrap_or(Duration::MAX)) => None,
            };
            let began = Instant::now();
            for _ in 0..MANY {
                let Some(n) = got.take() else {
                    break;
                };
                let now = clock::now();
                if lock(&self.client).receive(now, &mut buffer[..n]) == Received::Fresh {
                    (heard, fresh) = (now, true);
                }
                // A closed tab ends, and keys get their turn, whatever the host sends.
                if self.closed.load(Ordering::Acquire) || began.elapsed() > TURN {
                    break;
                }
                got = net.receive_more(&mut buffer);
            }
            // Read, but its turn didn't come.
            if let Some(n) = got
                && lock(&self.client).receive(clock::now(), &mut buffer[..n]) == Received::Fresh
            {
                (heard, fresh) = (clock::now(), true);
            }
        }
    }

    /// The pane has something new.
    fn event(&self, e: Event, grid: Option<&Grid>) -> bool {
        match (e, grid) {
            (Event::Late { bytes, ago }, _) => {
                lock(&self.live.shown).late = Some(Late { bytes, ago });
                return true;
            }
            (Event::Bell, Some(g)) => g.bell(),
            (Event::Clipboard(text), Some(g)) => g.clipboard(&text),
            _ => {}
        }
        false
    }

    /// The link was lost: what no packet had is gone, also what the writer still holds. Says it.
    fn give_up(&self, c: &mut Client) -> bool {
        let n = c.dropped();
        if n == 0 {
            return false;
        }
        let left = self.left.swap(0, Ordering::AcqRel);
        self.live.lost(n + left);
        true
    }

    /// Takes the input or says that it didn't. A paste that is larger than what may wait goes on piece by piece. It waits
    /// while a line that loses packets confirms nothing, but once the link was lost, or after a sleep, nothing goes on by
    /// itself.
    pub(crate) fn type_in(&self, bytes: &[u8]) -> io::Result<()> {
        let mut c = lock(&self.client);
        // An outage before this paste isn't one during it.
        let _ = c.keys(clock::now(), &[]);
        let outages = c.outages();
        self.live.begins(bytes.len());
        let mut left = bytes;
        loop {
            if self.closed.load(Ordering::Acquire) || self.over.load(Ordering::Acquire) {
                return Err(ErrorKind::BrokenPipe.into());
            }
            let now = clock::now();
            if matches!(c.health(now), Health::Ended(_)) {
                return Err(ErrorKind::BrokenPipe.into());
            }
            // First the outages, then the next piece: the packet that ended one may have come already.
            let _ = c.keys(now, &[]);
            let lost = c.outages() != outages;
            let n = if lost { 0 } else { left.len().min(c.room()) };
            let taken = c.keys(now, &left[..n]);
            let begun = left.len() < bytes.len();
            if taken == Taken::No && !begun || lost {
                self.live.lost(c.dropped() + left.len());
                break;
            }
            if taken == Taken::All {
                left = &left[n..];
            }
            let news = self.live.unsent(c.unsent() + left.len());
            self.left.store(left.len(), Ordering::Release);
            drop(c);
            self.wake.notify_one();
            self.live.tell(news);
            if left.is_empty() {
                return Ok(());
            }
            c = lock(&self.client);
            // Zero: stopped, or given up after an outage.
            if self.left.load(Ordering::Acquire) != 0 && (c.room() == 0 || taken == Taken::No) {
                let wait = self.room.wait_timeout(c, Duration::from_millis(500));
                c = wait.unwrap_or_else(|e| e.into_inner()).0;
            }
            if self.left.swap(0, Ordering::AcqRel) == 0 {
                return Ok(());
            }
        }
        drop(c);
        self.wake.notify_one();
        self.live.tell(true);
        Ok(())
    }

    fn wants(&self, s: Size) {
        *lock(&self.size) = Some((s.cols, s.rows));
        self.wake.notify_one();
    }
}

impl StreamControl for Core {
    fn resize(&self, size: Size) {
        self.wants(size);
    }

    fn wanted(&self, size: Size) {
        self.wants(size);
    }

    fn grid(&self, grid: Grid) {
        // The server answers programs itself, and there is no history to keep.
        grid.no_replies();
        grid.keep(0);
        *lock(&self.grid) = Some(grid);
    }

    fn close(&self) {
        self.closed.store(true, Ordering::Release);
        self.wake.notify_one();
        self.room.notify_all();
    }
}

/// Owns the socket. When it goes, for whatever reason, the shell on the host is told to end.
pub(crate) struct Reader {
    pub(crate) core: Arc<Core>,
    net: Net,
    rt: Handle,
}

impl Reader {
    pub(crate) fn new(core: Arc<Core>, net: Net, rt: Handle) -> Reader {
        route::watch(&rt, network_changed);
        let mut all = lock(&ALL);
        all.retain(|c| c.strong_count() > 0);
        all.push(Arc::downgrade(&core));
        Reader { core, net, rt }
    }

    /// Waits for the server's first packet. `Some`: it was over before that.
    pub(crate) async fn first(&mut self) -> Option<End> {
        self.core.run(&mut self.net, None).await
    }
}

/// Without an answer it stays unknown whether one arrived.
const LAST_WORDS: usize = 3;

impl Drop for Reader {
    fn drop(&mut self) {
        // Also after a panic of this thread, and one more must not end the program. The number of a packet is taken
        // before anything else, so also a half changed client uses none twice.
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let (mut c, mut out) = (lock(&self.core.client), Datagram::default());
            for _ in 0..LAST_WORDS {
                if c.last_word(clock::now(), &mut out) {
                    self.net.send(out.bytes());
                }
            }
        }));
        self.core.over.store(true, Ordering::Release);
        self.core.room.notify_all();
    }
}

impl Read for Reader {
    /// Never returns bytes: the screen is drawn from here, and this returns when the session is over.
    fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
        let Some(grid) = lock(&self.core.grid).take() else {
            return Ok(0);
        };
        let end = self.rt.block_on(self.core.run(&mut self.net, Some(&grid)));
        match end.and_then(end_of) {
            Some(e) => Err(e),
            None => Ok(0),
        }
    }
}

pub(crate) struct Writer(pub(crate) Arc<Core>);

impl Write for Writer {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.type_in(bytes)?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
