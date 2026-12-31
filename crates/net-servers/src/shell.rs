//! A shell for a guest: the part that both ways to it (Telnet, SSH) share. Nothing is started here: [`Shells`] comes from
//! another crate.
//!
//! A guest's shell ends with its connection: [`Running`] is dropped, and with it every program of the shell.

use std::io;
use std::net::IpAddr;
use std::pin::Pin;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _};
use tokio::time::{Instant, sleep, timeout, timeout_at};

/// Without a key from the guest.
pub const IDLE: Duration = Duration::from_secs(15 * 60);
/// How long output may wait for a guest that takes nothing.
const PATIENCE: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 60 });
/// The shell is over: its last words come within this, one after another.
const LAST: Duration = Duration::from_millis(300);
const PIECE: usize = 16 << 10;

/// Columns and rows, as a guest says them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Size {
    pub cols: u16,
    pub rows: u16,
}

impl Size {
    /// Between 2 and 500; what a guest leaves open (0) is 80 by 24.
    pub fn of(cols: u32, rows: u32) -> Size {
        let fair = |n: u32, none: u16| match n {
            0 => none,
            n => u16::try_from(n.clamp(2, 500)).unwrap_or(none),
        };
        Size {
            cols: fair(cols, 80),
            rows: fair(rows, 24),
        }
    }
}

impl Default for Size {
    fn default() -> Size {
        Size { cols: 80, rows: 24 }
    }
}

/// The terminal type a guest names goes into the shell's environment, so only known ones do.
pub fn term(name: &str) -> &'static str {
    const KNOWN: [&str; 14] = [
        "xterm-256color",
        "xterm-color",
        "xterm",
        "vt100",
        "vt102",
        "vt220",
        "linux",
        "screen-256color",
        "screen",
        "tmux-256color",
        "tmux",
        "rxvt-unicode-256color",
        "rxvt",
        "ansi",
    ];
    (KNOWN.into_iter().find(|k| k.eq_ignore_ascii_case(name))).unwrap_or("xterm")
}

/// Why a guest got no shell.
#[derive(Debug)]
pub enum NoShell {
    /// As many as may be are open, or this guest has one.
    Taken,
    Failed(io::Error),
}

/// Starts shells for signed-in guests. Whoever makes one of these gives control of this computer away.
pub trait Shells: Send + Sync {
    fn start(&self, whom: IpAddr, term: &str, size: Size) -> Result<Running, NoShell>;
}

pub trait Both: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Both for T {}

/// A shell. Dropping it ends every program in it.
pub struct Running {
    /// Its output, and the keys for it.
    pub io: Box<dyn Both>,
    pub resize: Box<dyn Fn(Size) + Send + Sync>,
    /// Ends with the shell, and says its exit code.
    pub over: Pin<Box<dyn Future<Output = u32> + Send>>,
    /// Ends the rest when it is dropped, and frees the place.
    pub end: Box<dyn Send>,
}

/// What a guest sent: keys are put into `keys`.
pub trait Input: Send {
    /// An error: the guest is gone. Nothing may get lost when this is dropped halfway.
    fn next(&mut self, keys: &mut Vec<u8>)
    -> impl Future<Output = io::Result<Option<Size>>> + Send;
}

pub trait Output: Send {
    fn show(&mut self, text: &[u8]) -> impl Future<Output = io::Result<()>> + Send;
}

/// How a guest's shell ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Over {
    /// By itself, with this code.
    Exit(u32),
    /// The guest is gone, or takes nothing any more.
    Gone,
    /// No key for too long.
    Idle,
}

/// Carries keys and output until either side ends. The shell and everything in it is ended when this returns, and when
/// it is dropped.
pub async fn carry(
    shell: Running,
    from: &mut impl Input,
    to: &mut impl Output,
    idle: Duration,
) -> Over {
    let Running {
        io,
        resize,
        mut over,
        end,
    } = shell;
    let (mut out, mut keys) = tokio::io::split(io);
    let typed = async {
        let mut last = Instant::now();
        let mut some = Vec::new();
        loop {
            some.clear();
            let size = match timeout_at(last + idle, from.next(&mut some)).await {
                Err(_) => return Over::Idle,
                Ok(Err(_)) => return Over::Gone,
                Ok(Ok(size)) => size,
            };
            if let Some(s) = size {
                resize(s);
            }
            if some.is_empty() {
                continue;
            }
            last = Instant::now();
            match timeout(idle, keys.write_all(&some)).await {
                Err(_) => return Over::Idle,
                // The shell doesn't listen any more; its end comes by itself.
                Ok(Err(_)) => std::future::pending().await,
                Ok(Ok(())) => {}
            }
        }
    };
    let shown = async {
        let mut some = vec![0; PIECE];
        let mut code = None;
        loop {
            let n = tokio::select! {
                biased;
                r = out.read(&mut some) => r.unwrap_or(0),
                c = &mut over, if code.is_none() => {
                    code = Some(c);
                    continue;
                }
                // A program that it left behind may keep the terminal open.
                () = sleep(LAST), if code.is_some() => 0,
            };
            if n == 0 {
                let code = match code {
                    Some(c) => c,
                    None => timeout(LAST, &mut over).await.unwrap_or(0),
                };
                return Over::Exit(code);
            }
            if !matches!(timeout(PATIENCE, to.show(&some[..n])).await, Ok(Ok(()))) {
                return Over::Gone;
            }
        }
    };
    let how = tokio::select! {
        o = typed => o,
        o = shown => o,
    };
    drop(end);
    how
}
