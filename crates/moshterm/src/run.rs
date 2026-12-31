//! The session's loop, and the three sides the terminal session has: reader, writer, control.

use crate::net::{BUFFER, Net};
use crate::{Late, Live, clock, draw, end_of, lock};
use myxterm_mosh::{Client, Datagram, End, Event, Health, Millis, Received, Taken};
use myxterm_terminal::{Grid, Size, StreamControl};
use std::io::{self, ErrorKind, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::time::{Duration, Instant};
use tokio::runtime::Handle;
use tokio::sync::Notify;

/// Pictures aren't drawn more often: a fast display's frame.
const FRAME: u64 = 8;
/// Packets handled before something else gets a turn.
const MANY: usize = 64;
/// The rest of a paste waits so long for the host to confirm the part before it.
const PASTE_WAIT: u64 = 30_000;

pub(crate) struct Core {
    client: Mutex<Client>,
    /// Something for the loop to do: keys, a size, the end.
    wake: Notify,
    /// Input was confirmed, or the state changed: for a writer that waits.
    room: Condvar,
    size: Mutex<Option<(u16, u16)>>,
    grid: Mutex<Option<Grid>>,
    closed: AtomicBool,
    /// Its reader is gone: nothing more goes out.
    over: AtomicBool,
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

impl Core {
    pub(crate) fn new(client: Client, live: Arc<Live>) -> Arc<Core> {
        Arc::new(Core {
            client: Mutex::new(client),
            wake: Notify::new(),
            room: Condvar::new(),
            size: Mutex::default(),
            grid: Mutex::default(),
            closed: AtomicBool::new(false),
            over: AtomicBool::new(false),
            live,
        })
    }

    /// Runs until the end; without a grid only until the first packet (`None`).
    pub(crate) async fn run(&self, net: &mut Net, grid: Option<&Grid>) -> Option<End> {
        let mut buffer = vec![0u8; 2 * BUFFER];
        let mut out = Datagram::default();
        let (mut title, mut drawn, mut heard) = (None, 0, clock::now());
        let mut fresh = false;
        loop {
            let now = clock::now();
            let next = {
                let mut c = lock(&self.client);
                if let Some((cols, rows)) = lock(&self.size).take() {
                    c.size(cols, rows);
                }
                if self.closed.load(Ordering::Acquire) {
                    c.close(now);
                }
                while c.send(now, &mut out) {
                    net.send(out.bytes());
                }
                self.news(&mut c, grid);
                let health = c.health(now);
                self.live.health(&health, now);
                self.room.notify_all();
                let due = c.deadline(now);
                // The server repeats its end until it is confirmed: that still goes out.
                if let Health::Ended(end) = health
                    && due.is_none()
                {
                    if let Some(g) = grid {
                        draw::draw(&mut c, g, &mut title);
                        g.picture(|p| p.end());
                    }
                    return Some(end);
                }
                let mut frame = None;
                match grid {
                    None if fresh => return None,
                    Some(g) if c.needs_drawing() => {
                        if now.0 >= drawn + FRAME {
                            draw::draw(&mut c, g, &mut title);
                            drawn = now.0;
                        } else {
                            frame = Some(Millis(drawn + FRAME));
                        }
                    }
                    _ => {}
                }
                [due, frame].into_iter().flatten().min()
            };
            net.renew(heard, now);
            let renew = net.renew_at(heard);
            let until = next.map_or(renew, |t| t.min(renew));
            // At least 1 ms: the clock may have coarser steps than the timer, and must not make a busy loop.
            let wait = Duration::from_millis(until.0.saturating_sub(now.0).max(1));
            let mut got = tokio::select! {
                n = net.receive(&mut buffer) => {
                    if n.is_none() {
                        // Errors in a row (no network) must not make a busy loop either.
                        tokio::time::sleep(Duration::from_millis(20)).await;
                    }
                    n
                }
                () = self.wake.notified() => None,
                () = tokio::time::sleep(wait) => None,
            };
            if got.is_some() {
                let now = clock::now();
                let mut c = lock(&self.client);
                for _ in 0..MANY {
                    let Some(n) = got else {
                        break;
                    };
                    if c.receive(now, &mut buffer[..n]) == Received::Fresh {
                        (heard, fresh) = (now, true);
                    }
                    got = net.receive_more(&mut buffer);
                }
            }
        }
    }

    fn news(&self, c: &mut Client, grid: Option<&Grid>) {
        for e in c.events() {
            match (e, grid) {
                (Event::Late { bytes, ago }, _) => self.live.change(|s| {
                    s.late = Some(Late { bytes, ago });
                    true
                }),
                (Event::Bell, Some(g)) => g.bell(),
                (Event::Clipboard(text), Some(g)) => g.clipboard(&text),
                _ => {}
            }
        }
    }

    /// Takes the input or says that it didn't. Only the rest of what was begun waits: half a paste is worse than one
    /// that comes a little later.
    fn type_in(&self, bytes: &[u8]) -> io::Result<()> {
        let mut left = bytes;
        let mut since = None;
        let mut c = lock(&self.client);
        while !left.is_empty() {
            let now = clock::now();
            let n = left.len().min(c.room());
            // Also with no room it is asked first: a silent host gets nothing, not even later.
            let taken = match c.keys(now, &left[..n]) {
                Taken::All if n == 0 => Taken::Full,
                t => t,
            };
            let begun = left.len() < bytes.len();
            let waiting = now.0.saturating_sub(*since.get_or_insert(now.0));
            match taken {
                Taken::All => {
                    left = &left[n..];
                    since = None;
                    self.wake.notify_one();
                    continue;
                }
                Taken::No if !begun || waiting > PASTE_WAIT => {
                    self.live.change(|s| {
                        s.dropped += left.len() as u64;
                        true
                    });
                    return Ok(());
                }
                _ => {}
            }
            if self.closed.load(Ordering::Acquire) || matches!(c.health(now), Health::Ended(_)) {
                return Err(ErrorKind::BrokenPipe.into());
            }
            let wait = self.room.wait_timeout(c, Duration::from_millis(200));
            c = wait.unwrap_or_else(|e| e.into_inner()).0;
        }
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

pub(crate) struct Reader {
    core: Arc<Core>,
    net: Net,
    rt: Handle,
}

impl Reader {
    pub(crate) fn new(core: Arc<Core>, net: Net, rt: Handle) -> Reader {
        let mut all = lock(&ALL);
        all.retain(|c| c.strong_count() > 0);
        all.push(Arc::downgrade(&core));
        Reader { core, net, rt }
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        self.core.over.store(true, Ordering::Release);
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
