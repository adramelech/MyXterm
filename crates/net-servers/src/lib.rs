//! A TFTP server and a read-only HTTP file server (SRV-001), for firmware and configuration files of switches, routers
//! and other devices. Design and threats: docs/design/NET_SERVERS.md.
//!
//! - Nothing listens until [`start`]; one folder, one address of this computer, chosen by a person. [`Run`] stops
//!   everything, also when it is dropped, and so does the time in [`Config::stop_after`].
//! - Neither protocol knows who asks. So the folder must be an ordinary one (no disk, no home folder, nothing of a
//!   program's settings), only near clients are answered unless others are named ([`clients`]), names that start with a
//!   dot don't exist, and nothing is written unless uploads were switched on.
//! - Every file is opened from the folder's own handle, one name at a time, and no link is followed ([`share`]).
//! - Everything has a limit: transfers at once, per client, their time, their size, the events for the page.
//!
//! One thread with a current-thread runtime, as in `myxterm-nettools`; disk work goes to the blocking pool.

#![forbid(unsafe_code)]

mod bind;
pub mod clients;
pub mod http;
mod inbox;
pub mod share;
pub mod tftp;

pub use clients::Clients;
pub use inbox::Inbox;
pub use myxterm_rdp_folders::places::{Env, Place};
pub use share::{MAX_BYTES, MAX_FILES, Refusal};

use share::Share;
use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};
use tokio::sync::watch;

/// Transfers at once, both servers together.
pub const MAX_TRANSFERS: usize = 32;
/// Transfers at once with one client.
pub const MAX_PER_CLIENT: usize = 8;
/// No transfer goes on longer.
pub const MAX_TIME: Duration = Duration::from_secs(4 * 3600);
/// The longest name kept for the page.
const MAX_SHOWN: usize = 160;
/// Refused requests told per second, and as many new transfers; more refused ones are only counted.
const TOLD_PER_SECOND: u32 = 10;

pub const TFTP_PORT: u16 = 69;
/// What the page offers when the system keeps port 69 for itself.
pub const OTHER_TFTP_PORT: u16 = 6969;
pub const HTTP_PORT: u16 = 8080;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Proto {
    Tftp,
    Http,
}

impl Proto {
    pub const fn name(self) -> &'static str {
        match self {
            Proto::Tftp => "TFTP",
            Proto::Http => "HTTP",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tftp {
    pub port: u16,
    pub uploads: bool,
    /// An upload may take the place of a file that is there.
    pub overwrite: bool,
}

#[derive(Clone, Debug)]
pub struct Config {
    pub folder: PathBuf,
    /// This person's places, for the check of the folder.
    pub env: Env,
    pub ip: IpAddr,
    /// The network card `ip` belongs to, by the system's name (macOS needs it for a port below 1024).
    pub card: String,
    pub tftp: Option<Tftp>,
    pub http: Option<u16>,
    pub clients: Clients,
    pub stop_after: Option<Duration>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    Running,
    Done,
    Failed(Refusal),
}

/// One file on its way, or one request that was refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Transfer {
    pub id: u64,
    pub proto: Proto,
    pub client: IpAddr,
    /// As the client wrote it: without control characters and cut.
    pub name: String,
    /// From the client to this computer.
    pub upload: bool,
    pub done: u64,
    pub total: Option<u64>,
    pub state: State,
}

/// Why nothing listens.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StartError {
    /// Neither server is switched on.
    Nothing,
    FolderNotFound,
    FolderDenied,
    FolderNoAnswer,
    /// The folder is one that nobody should hand out over the network.
    FolderKind(Place),
    /// The system keeps this port for administrators.
    PortReserved(Proto, u16),
    PortTaken(Proto, u16),
    /// This computer doesn't have the address (any more).
    NoAddress(IpAddr),
    Other(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum End {
    Stopped,
    TimeUp,
    /// The chosen address left this computer: with it the network that was meant.
    AddressGone(IpAddr),
    /// The computer slept: nobody knows in which network it woke up.
    Slept,
    Failed(StartError),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    Listening(Vec<(Proto, SocketAddr)>),
    /// New, or changed since the last one with its number.
    Transfer(Transfer),
    /// So many refused requests were not told one by one.
    Quiet(u64),
    /// Always the last one.
    Ended(End),
}

/// Running servers. Dropping it stops them.
pub struct Run {
    stop: watch::Sender<bool>,
}

impl Run {
    pub fn stop(&self) {
        let _ = self.stop.send(true);
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        self.stop();
    }
}

type Notify = Arc<dyn Fn(Event) + Send + Sync>;

/// What both servers share.
struct Hub {
    notify: Notify,
    share: Arc<Share>,
    clients: Clients,
    /// The server's own address and its network.
    ip: IpAddr,
    next: AtomicU64,
    /// Transfers now, by client.
    now: Mutex<HashMap<IpAddr, usize>>,
    told: Mutex<Told>,
}

struct Told {
    since: Instant,
    /// New ones and refused ones in this second.
    count: [u32; 2],
    quiet: u64,
}

/// A transfer's place among [`MAX_TRANSFERS`]; dropping it gives the place back.
struct Seat {
    hub: Arc<Hub>,
    client: IpAddr,
}

impl Drop for Seat {
    fn drop(&mut self) {
        let mut now = self.hub.now.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(n) = now.get_mut(&self.client) {
            *n -= 1;
            if *n == 0 {
                now.remove(&self.client);
            }
        }
    }
}

impl Hub {
    fn seat(self: &Arc<Self>, client: IpAddr) -> Option<Seat> {
        let mut now = self.now.lock().unwrap_or_else(|p| p.into_inner());
        if now.values().sum::<usize>() >= MAX_TRANSFERS {
            return None;
        }
        let n = now.entry(client).or_insert(0);
        if *n >= MAX_PER_CLIENT {
            return None;
        }
        *n += 1;
        Some(Seat {
            hub: Arc::clone(self),
            client,
        })
    }

    fn follow(self: &Arc<Self>, proto: Proto, client: IpAddr, name: &str, upload: bool) -> Follow {
        Follow {
            t: Transfer {
                id: self.next.fetch_add(1, Ordering::Relaxed),
                proto,
                client,
                name: shown(name),
                upload,
                done: 0,
                total: None,
                state: State::Running,
            },
            hub: Arc::clone(self),
            last: None,
        }
    }

    /// Whether the page hears of one more transfer; it is counted if it was refused and doesn't.
    fn may_tell(&self, refused: bool) -> bool {
        let quiet = {
            let mut t = self.told.lock().unwrap_or_else(|p| p.into_inner());
            if t.since.elapsed() >= Duration::from_secs(1) {
                t.since = Instant::now();
                t.count = [0; 2];
            }
            let n = &mut t.count[usize::from(refused)];
            if *n >= TOLD_PER_SECOND {
                t.quiet += u64::from(refused);
                return false;
            }
            *n += 1;
            std::mem::take(&mut t.quiet)
        };
        if quiet > 0 {
            (self.notify)(Event::Quiet(quiet));
        }
        true
    }

    /// A request that got nothing.
    fn refused(
        self: &Arc<Self>,
        proto: Proto,
        client: IpAddr,
        name: &str,
        upload: bool,
        why: Refusal,
    ) {
        self.follow(proto, client, name, upload)
            .end(State::Failed(why));
    }
}

/// Tells the page how one transfer goes, four times a second at most. A sender's address can be made up, so what never
/// got anywhere is told only as far as [`Hub::may_tell`] allows.
struct Follow {
    hub: Arc<Hub>,
    t: Transfer,
    last: Option<Instant>,
}

impl Follow {
    fn tell(&mut self) {
        self.last = Some(Instant::now());
        (self.hub.notify)(Event::Transfer(self.t.clone()));
    }

    /// It began, but the client has not said anything after its request.
    fn begin(&mut self) {
        if self.hub.may_tell(false) {
            self.tell();
        }
    }

    fn at(&mut self, done: u64) {
        self.t.done = done;
        if self
            .last
            .is_none_or(|l| l.elapsed() >= Duration::from_millis(250))
        {
            self.tell();
        }
    }

    fn end(mut self, state: State) {
        self.t.state = state;
        let nothing = self.last.is_none() && matches!(self.t.state, State::Failed(_));
        if !nothing || self.hub.may_tell(true) {
            self.tell();
        }
    }
}

impl Drop for Follow {
    fn drop(&mut self) {
        // The servers stopped in the middle of it.
        if self.t.state == State::Running {
            self.t.state = State::Failed(Refusal::Stopped);
            if self.last.is_some() {
                self.tell();
            }
        }
    }
}

/// Characters that show nothing, or change what is shown around them.
fn unseen(c: char) -> bool {
    matches!(c, '\u{00AD}' | '\u{061C}' | '\u{200B}'..='\u{200F}' | '\u{2028}'..='\u{202E}'
        | '\u{2060}'..='\u{206F}' | '\u{FEFF}' | '\u{E0000}'..='\u{E007F}')
}

/// A name from the network as the page may show it.
pub fn shown(name: &str) -> String {
    let mut out: String = name
        .chars()
        .take(MAX_SHOWN)
        .map(|c| match c.is_control() || unseen(c) {
            true => '\u{FFFD}',
            false => c,
        })
        .collect();
    if name.chars().nth(MAX_SHOWN).is_some() {
        out.push('\u{2026}');
    }
    out
}

/// How often the chosen address is looked for while the servers run.
const LOOK: Duration = Duration::from_secs(5);
/// The clock went on by so much more between two looks: the computer slept.
const ASLEEP: Duration = Duration::from_secs(60);

/// Ends when the network that was meant may be gone. "This computer only" is the same in every network.
async fn place_lost(ip: IpAddr, look: Duration) -> End {
    if ip.is_loopback() {
        return std::future::pending().await;
    }
    let mut then = SystemTime::now();
    loop {
        tokio::time::sleep(look).await;
        let now = SystemTime::now();
        if now.duration_since(then).is_ok_and(|t| t >= look + ASLEEP) {
            return End::Slept;
        }
        then = now;
        // Any free port: the system gives one only on an address it has.
        let here = std::net::UdpSocket::bind((ip, 0));
        if here.is_err_and(|e| e.kind() == std::io::ErrorKind::AddrNotAvailable) {
            return End::AddressGone(ip);
        }
    }
}

/// Starts the servers of `config`. Everything that can go wrong comes as [`Event::Ended`], from the servers' own thread.
pub fn start(
    config: Config,
    notify: impl Fn(Event) + Send + Sync + 'static,
) -> std::io::Result<Run> {
    let notify: Notify = Arc::new(notify);
    let (stop, rx) = watch::channel(false);
    std::thread::Builder::new()
        .name("file servers".into())
        .spawn(move || {
            let tell = Arc::clone(&notify);
            // A bug here costs the servers, never the app.
            let end =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(config, notify, rx)))
                    .unwrap_or_else(|_| {
                        Err(StartError::Other(
                            "internal error in the file server".into(),
                        ))
                    })
                    .unwrap_or_else(End::Failed);
            tell(Event::Ended(end));
        })?;
    Ok(Run { stop })
}

fn run(config: Config, notify: Notify, mut stop: watch::Receiver<bool>) -> Result<End, StartError> {
    if config.tftp.is_none() && config.http.is_none() {
        return Err(StartError::Nothing);
    }
    let up = config.tftp.is_some_and(|t| t.uploads);
    let share = Share::open(
        &config.folder,
        &config.env,
        up,
        config.tftp.is_some_and(|t| t.overwrite),
    )?;
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(8)
        .build()
        .map_err(|e| StartError::Other(e.to_string()))?;
    let end = rt.block_on(async {
        let mut open = Vec::new();
        let udp = match config.tftp {
            Some(t) => Some(bind::udp(config.ip, t.port, &config.card)?),
            None => None,
        };
        let tcp = match config.http {
            Some(p) => Some(bind::tcp(config.ip, p, &config.card)?),
            None => None,
        };
        for (proto, addr) in [
            (Proto::Tftp, udp.as_ref().map(|s| s.local_addr())),
            (Proto::Http, tcp.as_ref().map(|s| s.local_addr())),
        ] {
            if let Some(Ok(a)) = addr {
                open.push((proto, SocketAddr::new(config.ip, a.port())));
            }
        }
        let hub = Arc::new(Hub {
            notify: Arc::clone(&notify),
            share: Arc::new(share),
            clients: config.clients.clone(),
            ip: config.ip,
            next: AtomicU64::new(1),
            now: Mutex::default(),
            told: Mutex::new(Told {
                since: Instant::now(),
                count: [0; 2],
                quiet: 0,
            }),
        });
        notify(Event::Listening(open));
        let files = async {
            match udp {
                Some(s) => tftp::serve(s, Arc::clone(&hub)).await,
                None => std::future::pending().await,
            }
        };
        let pages = async {
            match tcp {
                Some(s) => http::serve(s, Arc::clone(&hub)).await,
                None => std::future::pending().await,
            }
        };
        let time = async {
            match config.stop_after {
                Some(t) => tokio::time::sleep(t).await,
                None => std::future::pending().await,
            }
        };
        // What the servers started ends with them: each holds its transfers.
        let end = tokio::select! {
            _ = stop.wait_for(|&v| v) => Ok(End::Stopped),
            () = time => Ok(End::TimeUp),
            e = place_lost(config.ip, LOOK) => Ok(e),
            e = files => Err(StartError::Other(e)),
            e = pages => Err(StartError::Other(e)),
        };
        let quiet = std::mem::take(&mut hub.told.lock().unwrap_or_else(|p| p.into_inner()).quiet);
        if quiet > 0 {
            notify(Event::Quiet(quiet));
        }
        end
    });
    // A read of a dead network folder can't be interrupted; nobody waits for it.
    rt.shutdown_timeout(Duration::from_millis(500));
    end
}

#[cfg(test)]
mod tests;
