//! Small servers for the network at hand, started by a person for an hour: files by TFTP and HTTP (SRV-001). They hand
//! out files, numbers and messages.
//!
//! - Nothing listens until [`start`], on one address of this computer that a person chose. [`Run`] stops everything,
//!   also when it is dropped, and so do the time in [`Common::stop_after`], a lost address and sleep.
//! - The servers in this crate never run anything and never connect to anybody but the client that asked
//!   (the speed test's client is no server: a person starts it, [`speed::client`]). They read and
//!   write only inside one folder a person chose; writing is off until asked, replacing is asked apart. Text from the
//!   network is shown as text. (`clippy.toml` forbids to start programs.) A server that gives control of this computer
//!   is a [`Service`] of another crate and says so in plain words before it starts.
//! - Most of these protocols don't know who asks. So only near clients are answered unless others are named
//!   ([`clients`]), and the folder must be an ordinary one: no disk, no home folder, nothing of a program's settings.
//! - Every file is opened from the folder's own handle, one name at a time, and no link is followed ([`share`]).
//! - Everything has a limit: transfers at once, per client, their time, their size, the events for the page.
//!
//! One thread with a current-thread runtime for each run; disk work goes to the blocking pool.

#![forbid(unsafe_code)]

mod bind;
pub mod clients;
pub mod doors;
mod files;
pub mod ftp;
mod guest;
pub mod http;
mod hub;
mod inbox;
pub mod listing;
pub mod login;
pub mod share;
pub mod speed;
pub mod syslog;
pub mod tftp;

pub use bind::{Door, Limits, SignIn, TcpDoor, UdpDoor, Via};
pub use clients::Clients;
pub use files::{Files, Tftp};
pub use guest::{Guest, GuestNews, Leash, Left, Present, Stream};
pub use hub::{Follow, Hub};
pub use inbox::Inbox;
pub use myxterm_rdp_folders::places::{Env, Place};
pub use share::{MAX_BYTES, MAX_FILES, Refusal};

pub use doors::Tunnel;
use doors::Tunnels;
use guest::Guests;
use hub::Notify;
use std::net::{IpAddr, SocketAddr};
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, SystemTime};
use tokio::sync::watch;
use tokio::task::JoinSet;
use tokio::time::Instant;

/// Transfers at once, all servers of a run together.
pub const MAX_TRANSFERS: usize = 32;
/// Transfers at once with one client.
pub const MAX_PER_CLIENT: usize = 8;
/// No transfer goes on longer.
pub const MAX_TIME: Duration = Duration::from_secs(4 * 3600);
/// The longest name kept for the page.
const MAX_SHOWN: usize = 160;
/// Refused requests told per second, and as many new transfers; more refused ones are only counted.
const TOLD_PER_SECOND: u32 = 10;

/// The longest run on a network address of a server without a safe sign-in: the same address may be in another network
/// tomorrow.
pub const MAX_OPEN_TIME: Duration = Duration::from_secs(8 * 3600);
/// So long before its end a run says so.
pub const SOON: Duration = Duration::from_secs(5 * 60);

pub const TFTP_PORT: u16 = 69;
/// What the page offers when the system keeps port 69 for itself.
pub const OTHER_TFTP_PORT: u16 = 6969;
pub const HTTP_PORT: u16 = 8080;

/// What a server speaks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Tftp,
    Http,
    Ftp,
    Ssh,
    Telnet,
    Vnc,
    Syslog,
    Iperf,
}

impl Kind {
    pub const fn name(self) -> &'static str {
        match self {
            Kind::Tftp => "TFTP",
            Kind::Http => "HTTP",
            Kind::Ftp => "FTP",
            Kind::Ssh => "SSH",
            Kind::Telnet => "Telnet",
            Kind::Vnc => "VNC",
            Kind::Syslog => "Syslog",
            Kind::Iperf => "iperf3",
        }
    }
}

/// What every server needs to know, whatever it speaks.
#[derive(Clone, Debug)]
pub struct Common {
    pub ip: IpAddr,
    /// The network card `ip` belongs to, by the system's name (macOS needs it for a port below 1024).
    pub card: String,
    pub clients: Clients,
    /// `None`: until it is stopped, but on a network address mostly not longer than [`MAX_OPEN_TIME`]: see
    /// [`Service::may_stay_open`].
    pub stop_after: Option<Duration>,
}

pub type Serving = Pin<Box<dyn Future<Output = std::io::Error> + Send>>;

/// One kind of server. It gets open ports and never opens a listening one by itself.
pub trait Service: Send {
    fn kind(&self) -> Kind;
    /// The ports it needs; [`Service::serve`] gets them in this order.
    fn wants(&self) -> Vec<(Via, u16)>;
    /// Whether it may be open on a network address for longer than [`MAX_OPEN_TIME`]: only with a sign-in that nobody
    /// on the way can read.
    fn may_stay_open(&self) -> bool {
        false
    }
    /// It may run on "this computer only" and on no other address.
    fn only_here(&self) -> bool {
        false
    }
    /// Runs until it is dropped, and with it everything it started. It ends by itself only when it can't go on.
    fn serve(self: Box<Self>, doors: Vec<Door>, hub: Arc<Hub>) -> Serving;
}

pub type Services = Vec<Box<dyn Service>>;

/// An open port.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct At {
    pub kind: Kind,
    pub via: Via,
    pub addr: SocketAddr,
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
    pub kind: Kind,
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
    /// No server is switched on.
    Nothing,
    FolderNotFound,
    FolderDenied,
    FolderNoAnswer,
    /// The folder is one that nobody should hand out over the network.
    FolderKind(Place),
    /// The system keeps this port for administrators.
    PortReserved(Kind, u16),
    PortTaken(Kind, u16),
    /// [`Service::only_here`].
    OnlyHere(Kind),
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
    Listening(Vec<At>),
    /// New, or changed since the last one with its number.
    Transfer(Transfer),
    /// Somebody signed in or left.
    Guest(GuestNews),
    /// So many refused requests were not told one by one.
    Quiet(u64),
    /// There is something new to look at: messages, a test, a tunnel.
    Fresh,
    /// [`SOON`] is left. [`Run::longer`] gives more.
    EndsSoon,
    /// Always the last one.
    Ended(End),
}

/// Running servers. Dropping it stops them.
pub struct Run {
    tell: watch::Sender<Asked>,
    guests: Arc<Guests>,
    tunnels: Arc<Tunnels>,
}

#[derive(Clone, Copy, Default)]
struct Asked {
    stop: bool,
    /// All the time that was added.
    more: Duration,
}

impl Run {
    pub fn stop(&self) {
        self.tell.send_modify(|a| a.stop = true);
    }

    /// Ends the connection of one client ([`Present::id`]), or of all with `None`. The servers go on.
    pub fn disconnect(&self, id: Option<u64>) {
        self.guests.cut(id);
    }

    /// Who is signed in now.
    pub fn present(&self) -> Vec<Present> {
        self.guests.present()
    }

    /// Far hosts whose tunnels ended at these servers.
    pub fn tunnels(&self) -> Vec<Tunnel> {
        self.tunnels.list()
    }

    /// A person says yes to one of them, until the servers stop.
    pub fn allow_tunnel(&self, host: &str, port: u16) {
        self.tunnels.allow(host, port);
    }

    /// Puts the end off.
    pub fn longer(&self, by: Duration) {
        self.tell
            .send_modify(|a| a.more = a.more.saturating_add(by));
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        self.stop();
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

/// Runs disk work beside the servers' thread.
pub async fn disk<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Result<T, Refusal> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|_| Refusal::Disk)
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

/// Starts servers for one address. `services` runs on their own thread and may wait for a disk. Everything that can go
/// wrong comes as [`Event::Ended`].
///
/// Only a person's press on Start may lead here: no saved session, command line, link, script or agent.
pub fn start(
    common: Common,
    services: impl FnOnce() -> Result<Services, StartError> + Send + 'static,
    notify: impl Fn(Event) + Send + Sync + 'static,
) -> std::io::Result<Run> {
    let notify: Notify = Arc::new(notify);
    let (tell, asked) = watch::channel(Asked::default());
    let guests = Arc::new(Guests::default());
    let here = Arc::clone(&guests);
    let page = Arc::clone(&notify);
    let tunnels = Arc::new(Tunnels::new(move || page(Event::Fresh)));
    let known = Arc::clone(&tunnels);
    std::thread::Builder::new()
        .name("servers".into())
        .spawn(move || {
            let news = Arc::clone(&notify);
            // A bug here costs the servers, never the app.
            let end = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                run(common, services()?, notify, asked, here, known)
            }))
            .unwrap_or_else(|_| Err(StartError::Other("internal error in the server".into())))
            .unwrap_or_else(End::Failed);
            news(Event::Ended(end));
        })?;
    Ok(Run {
        tell,
        guests,
        tunnels,
    })
}

/// Ends when it is told to, and when the time is over.
async fn clock(
    mut asked: watch::Receiver<Asked>,
    stop_after: Option<Duration>,
    short: bool,
    notify: &Notify,
) -> End {
    let most = |until: Option<Instant>| match short {
        true => {
            let last = Instant::now() + MAX_OPEN_TIME;
            Some(until.map_or(last, |u| u.min(last)))
        }
        false => until,
    };
    let mut until = most(stop_after.map(|t| Instant::now() + t));
    let mut more = Duration::ZERO;
    loop {
        let now = *asked.borrow_and_update();
        if now.stop {
            return End::Stopped;
        }
        if now.more > more {
            until = most(until.map(|u| u + (now.more - more)));
            more = now.more;
        }
        let left = until.map(|u| u.saturating_duration_since(Instant::now()));
        let warn = left.filter(|l| *l > SOON);
        let time = async {
            match (warn, left) {
                (Some(l), _) => tokio::time::sleep(l - SOON).await,
                (None, Some(l)) => tokio::time::sleep(l).await,
                (None, None) => std::future::pending().await,
            }
        };
        tokio::select! {
            r = asked.changed() => if r.is_err() {
                return End::Stopped;
            },
            () = time => match warn {
                Some(_) => notify(Event::EndsSoon),
                None => return End::TimeUp,
            },
        }
    }
}

fn run(
    common: Common,
    services: Services,
    notify: Notify,
    asked: watch::Receiver<Asked>,
    guests: Arc<Guests>,
    tunnels: Arc<Tunnels>,
) -> Result<End, StartError> {
    if services.is_empty() {
        return Err(StartError::Nothing);
    }
    if let Some(s) = services.iter().find(|s| s.only_here())
        && !common.ip.is_loopback()
    {
        return Err(StartError::OnlyHere(s.kind()));
    }
    let short = !common.ip.is_loopback() && !services.iter().all(|s| s.may_stay_open());
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(8)
        .build()
        .map_err(|e| StartError::Other(e.to_string()))?;
    let end = rt.block_on(async {
        // All ports or none: nobody is served by half of what was asked for.
        let (mut ready, mut open, mut listed) = (Vec::new(), Vec::new(), Vec::new());
        for s in services {
            let kind = s.kind();
            let mut doors = Vec::new();
            for (via, port) in s.wants() {
                let door = bind::open(common.ip, &common.card, kind, via, port)?;
                let port = door
                    .local_addr()
                    .map_err(|e| StartError::Other(e.to_string()))?
                    .port();
                let addr = SocketAddr::new(common.ip, port);
                open.push(At { kind, via, addr });
                listed.push(doors::list(kind, addr, &tunnels));
                doors.push(door);
            }
            ready.push((s, doors));
        }
        let hub = Arc::new(Hub::new(
            Arc::clone(&notify),
            common.clients,
            common.ip,
            guests,
            tunnels,
        ));
        notify(Event::Listening(open));
        // What the servers started ends with them: each holds its transfers.
        let mut serving = JoinSet::new();
        for (s, doors) in ready {
            let (kind, work) = (s.kind(), s.serve(doors, Arc::clone(&hub)));
            serving.spawn(async move { format!("{}: {}", kind.name(), work.await) });
        }
        let end = tokio::select! {
            e = clock(asked, common.stop_after, short, &notify) => Ok(e),
            e = place_lost(common.ip, LOOK) => Ok(e),
            e = serving.join_next() => Err(StartError::Other(match e {
                Some(Ok(e)) => e,
                _ => "internal error in the server".into(),
            })),
        };
        serving.shutdown().await;
        drop(listed);
        let quiet = hub.rest();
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
