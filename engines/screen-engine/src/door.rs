//! The door, and one guest's connection from its first byte to its last.
//!
//! The order is the protection: the password, then the question to the person, then the picture. Nothing here can move
//! the mouse: what a guest with control does is only passed on to the keeper, which asks the gate.

use std::io;
use std::net::IpAddr;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{SyncSender, TrySendError};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime};

use myxterm_net_servers as servers;
use myxterm_rfb_server::{FromGuest, Handshake, Offer, Reader, Request, Step};
use myxterm_screen_share::pipe::Password;
use myxterm_screen_share::state::GUESTS;
use servers::{Door, Hub, Kind, Limits, Service, Serving, SignIn, Stream, Via};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::oneshot;
use tokio::task::JoinSet;
use tokio::time::{Instant, sleep, sleep_until, timeout};

use crate::keeper::Word;
use crate::limits::{Noes, Whole};
use crate::shown::{Shared, lock};

/// On this computer all guests have one address, so the limits for one are those for all.
const LIMITS: Limits = Limits {
    all: 10,
    each: 10,
    sign_in: Some(SignIn {
        time: Duration::from_secs(30),
        bytes: 128 * 1024,
        each: 7,
    }),
    silent: None,
    total: None,
};
/// Wrong passwords of all guests together. Then the password is worth nothing any more.
pub const WRONG: u32 = 20;
const AFTER_WRONG: Duration = Duration::from_secs(1);
/// The app says no after 60 s; this is for an app that doesn't.
const QUESTION: Duration = Duration::from_secs(70);
/// Nothing went out for so long although something waits.
const STUCK: Duration = Duration::from_secs(10);
/// What a guest may say while the person thinks.
const EARLY: usize = 1024;

struct Keys {
    /// `None`: used up.
    password: Option<Password>,
    wrong: u32,
    noes: Noes,
}

/// What the keeper and the connections share.
pub struct Common {
    keys: Mutex<Keys>,
    pub shown: Shared,
    pub to: SyncSender<Word>,
    /// The guest who has control; 0: nobody. Only spares the keeper what it would drop.
    pub control: AtomicU64,
    /// How many are in or ask.
    house: AtomicUsize,
    ids: AtomicU64,
}

impl Common {
    pub fn new(password: Password, shown: Shared, to: SyncSender<Word>) -> Common {
        Common {
            keys: Mutex::new(Keys {
                password: Some(password),
                wrong: 0,
                noes: Noes::default(),
            }),
            shown,
            to,
            control: AtomicU64::new(0),
            house: AtomicUsize::new(0),
            ids: AtomicU64::new(1),
        }
    }

    fn keys(&self) -> MutexGuard<'_, Keys> {
        self.keys.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn new_password(&self, password: Password) {
        let mut k = self.keys();
        k.password = Some(password);
        k.wrong = 0;
        k.noes.new_password();
    }

    pub fn house(&self, guests: usize) {
        self.house.store(guests, Ordering::Release);
    }

    fn full(&self) -> bool {
        self.house.load(Ordering::Acquire) >= GUESTS
    }

    pub fn no(&self, ip: IpAddr) {
        self.keys().noes.no(ip);
    }

    /// Whether the guest knows the password. The second: the password is used up now, by a right use or by too many
    /// wrong ones. `keep`: a right use doesn't use it up, as it leads nowhere.
    fn right(&self, hs: &Handshake, keep: bool) -> (bool, bool) {
        let mut k = self.keys();
        let Some(p) = &k.password else {
            return (false, false);
        };
        if hs.response_fits(p.bytes()) {
            if keep {
                return (true, false);
            }
            k.password = None;
            return (true, true);
        }
        k.wrong = k.wrong.saturating_add(1);
        let used = k.wrong >= WRONG;
        if used {
            k.password = None;
        }
        (false, used)
    }

    fn may_ask(&self, ip: IpAddr) -> bool {
        self.keys().noes.may_ask(ip)
    }

    /// Waits while the keeper is busy, and reads nothing from the guest meanwhile.
    async fn tell(&self, mut w: Word) -> io::Result<()> {
        loop {
            w = match self.to.try_send(w) {
                Ok(()) => return Ok(()),
                Err(TrySendError::Full(w)) => w,
                Err(TrySendError::Disconnected(_)) => return Err(io::ErrorKind::BrokenPipe.into()),
            };
            sleep(Duration::from_millis(5)).await;
        }
    }
}

pub struct Vnc {
    pub port: u16,
    pub common: Arc<Common>,
}

impl Service for Vnc {
    fn kind(&self) -> Kind {
        Kind::Vnc
    }

    fn wants(&self) -> Vec<(Via, u16)> {
        vec![(Via::Tcp, self.port)]
    }

    fn serve(self: Box<Self>, doors: Vec<Door>, hub: Arc<Hub>) -> Serving {
        Box::pin(async move {
            let Some(Door::Tcp(door)) = doors.into_iter().next() else {
                return io::ErrorKind::InvalidInput.into();
            };
            let mut guests = JoinSet::new();
            loop {
                tokio::select! {
                    g = door.accept(&hub, &LIMITS) => match g {
                        Ok(g) => {
                            let common = Arc::clone(&self.common);
                            guests.spawn(async move {
                                let servers::Guest { ip, stream, leash } = g;
                                let of = leash.clone();
                                leash.hold(guest(ip, stream, of, common)).await;
                            });
                        }
                        Err(e) => return e,
                    },
                    Some(_) = guests.join_next() => {}
                }
            }
        })
    }
}

/// However a connection ends, also when it is dropped in the middle: the keeper hears it, and lets go of what this
/// guest held down.
struct Here {
    id: u64,
    common: Arc<Common>,
}

impl Drop for Here {
    fn drop(&mut self) {
        lock(&self.common.shown).leave(self.id);
        // This word may not get lost. When there is no room now, somebody else waits: this thread serves the other guests.
        if let Err(TrySendError::Full(w)) = self.common.to.try_send(Word::Gone(self.id)) {
            let to = self.common.to.clone();
            let waits = std::thread::Builder::new().name("gone".into());
            if waits.spawn(move || to.send(w)).is_err() {
                let _ = self.common.to.send(Word::Gone(self.id));
            }
        }
    }
}

async fn guest(ip: IpAddr, stream: Stream, leash: servers::Leash, common: Arc<Common>) {
    // Every error means the same: this connection is over.
    let _ = serve(ip, stream, leash, common).await;
}

/// Feeds the sign-in until it wants something else than more bytes.
async fn until_step(
    stream: &mut Stream,
    hs: &mut Handshake,
    have: &mut Vec<u8>,
    out: &mut Vec<u8>,
) -> io::Result<Step> {
    loop {
        let fed = hs.feed(have, out);
        stream.write_all(&out[..]).await?;
        out.clear();
        let (taken, step) = fed.map_err(|_| io::ErrorKind::InvalidData)?;
        have.drain(..taken);
        if step != Step::NeedMore {
            return Ok(step);
        }
        let mut buf = [0u8; 256];
        let n = stream.read(&mut buf).await?;
        if n == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        have.extend_from_slice(&buf[..n]);
    }
}

/// Ends when the guest goes away, or talks too much, while the person thinks.
async fn gone(stream: &mut Stream, have: &mut Vec<u8>) {
    let mut buf = [0u8; 256];
    loop {
        match stream.read(&mut buf).await {
            Ok(n) if n > 0 && have.len() + n <= EARLY => have.extend_from_slice(&buf[..n]),
            _ => return,
        }
    }
}

async fn serve(
    ip: IpAddr,
    mut stream: Stream,
    leash: servers::Leash,
    common: Arc<Common>,
) -> io::Result<()> {
    let refused = || io::Error::from(io::ErrorKind::PermissionDenied);
    let from = stream.peer().map(|at| (at, SystemTime::now()));
    let mut challenge = [0u8; 16];
    getrandom::fill(&mut challenge).map_err(|e| io::Error::other(e.to_string()))?;
    let (mut have, mut out) = (Vec::new(), Vec::new());
    let mut hs = Handshake::new(Offer::Password, challenge, &mut out);
    if until_step(&mut stream, &mut hs, &mut have, &mut out).await? != Step::Check {
        return Err(refused());
    }
    let full = common.full();
    let (right, used) = common.right(&hs, full);
    if used {
        common.tell(Word::Used).await?;
    }
    if !right {
        sleep(AFTER_WRONG).await;
        let _ = hs.checked(false, &mut out);
        return stream.write_all(&out).await;
    }
    hs.checked(true, &mut out).map_err(|_| refused())?;
    leash.signed_in();

    let id = common.ids.fetch_add(1, Ordering::Relaxed);
    let mut cut = None;
    let mut here = None;
    if !full && common.may_ask(ip) {
        let (reply, answer) = oneshot::channel();
        // From here on the keeper knows this guest.
        here = Some(Here {
            id,
            common: Arc::clone(&common),
        });
        let knock = Word::Knock {
            id,
            ip,
            from,
            reply,
        };
        common.tell(knock).await?;
        cut = tokio::select! {
            a = timeout(QUESTION, answer) => a.ok().and_then(Result::ok).flatten(),
            () = gone(&mut stream, &mut have) => return Err(refused()),
        };
    }
    let (Some(cut), Some(_here)) = (cut, here) else {
        let _ = hs.answer(false, &mut out);
        return stream.write_all(&out).await;
    };
    hs.answer(true, &mut out).map_err(|_| refused())?;
    let step = timeout(STUCK, until_step(&mut stream, &mut hs, &mut have, &mut out));
    if step.await?? != Step::Init {
        return Err(refused());
    }
    let (news, (w, h)) = lock(&common.shown).join(id).ok_or_else(refused)?;
    hs.init(w, h, &mut out).map_err(|_| refused())?;
    let looking = Looking {
        id,
        common: &common,
        reader: Reader::new(),
        whole: Whole::default(),
        later: None,
    };
    tokio::select! {
        r = looking.run(stream, have, out, &news) => r,
        _ = cut => Ok(()),
    }
}

struct Looking<'a> {
    id: u64,
    common: &'a Common,
    reader: Reader,
    whole: Whole,
    /// A whole picture that must wait.
    later: Option<(Request, Instant)>,
}

impl Looking<'_> {
    async fn run(
        mut self,
        stream: Stream,
        early: Vec<u8>,
        mut out: Vec<u8>,
        news: &tokio::sync::Notify,
    ) -> io::Result<()> {
        let (mut from, mut to) = tokio::io::split(stream);
        self.said(&early).await?;
        drop(early);
        let mut buf = vec![0u8; 4096];
        let mut sent = 0;
        let mut moved = Instant::now();
        loop {
            if sent == out.len() {
                out.clear();
                sent = 0;
                lock(&self.common.shown)
                    .next(self.id, &mut out)
                    .map_err(|_| io::ErrorKind::BrokenPipe)?;
                moved = Instant::now();
            }
            let waits = sent < out.len();
            let later = self.later.as_ref().map(|l| l.1);
            tokio::select! {
                n = from.read(&mut buf) => match n? {
                    0 => return Ok(()),
                    n => self.said(&buf[..n]).await?,
                },
                n = to.write(&out[sent..]), if waits => {
                    match n? {
                        0 => return Err(io::ErrorKind::WriteZero.into()),
                        n => sent += n,
                    }
                    moved = Instant::now();
                    // One guest's large picture doesn't keep the others waiting.
                    tokio::task::yield_now().await;
                }
                () = sleep_until(moved + STUCK), if waits => return Err(io::ErrorKind::TimedOut.into()),
                () = news.notified(), if !waits => {}
                () = async { sleep_until(later.unwrap_or(moved)).await }, if later.is_some() => {
                    if let Some((r, _)) = self.later.take() {
                        self.ask(r);
                    }
                }
            }
        }
    }

    fn ask(&mut self, r: Request) {
        if r.whole
            && let Err(at) = self.whole.take(Instant::now().into_std())
        {
            self.later = Some((r, Instant::from_std(at)));
            return;
        }
        lock(&self.common.shown).of(self.id, |g| g.ask(r));
    }

    async fn said(&mut self, mut bytes: &[u8]) -> io::Result<()> {
        while !bytes.is_empty() {
            let fed = self
                .reader
                .feed(bytes)
                .map_err(|_| io::ErrorKind::InvalidData)?;
            bytes = &bytes[fed.consumed..];
            let id = self.id;
            let control = self.common.control.load(Ordering::Acquire) == id;
            match fed.said {
                None => {}
                Some(FromGuest::Format(f)) => lock(&self.common.shown).of(id, |g| g.format(f)),
                Some(FromGuest::Encodings(w)) => lock(&self.common.shown).of(id, |g| g.wants(w)),
                Some(FromGuest::Request(r)) => match &self.later {
                    // It waits for a whole picture already, which answers this, too.
                    Some(_) => {}
                    None => self.ask(r),
                },
                Some(FromGuest::Key { down, sym }) if control => {
                    self.common.tell(Word::Key { id, sym, down }).await?;
                }
                Some(FromGuest::Pointer { buttons, x, y }) if control => {
                    self.common
                        .tell(Word::Pointer {
                            id,
                            at: (x, y),
                            buttons,
                        })
                        .await?;
                }
                // The clipboard isn't shared.
                Some(
                    FromGuest::Key { .. } | FromGuest::Pointer { .. } | FromGuest::Text { .. },
                ) => {}
            }
        }
        Ok(())
    }
}
