//! A shell for a guest: the part that both ways to it (Telnet, SSH) share. Nothing is started here: [`Shells`] comes from
//! another crate.
//!
//! A guest's shell ends with its connection: [`Running`] is dropped, and with it every program of the shell.

use std::fmt;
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
/// The shell is over: its last words come within this, one after another, and all of them within [`FAREWELL`].
const LAST: Duration = Duration::from_millis(300);
const FAREWELL: Duration = Duration::from_secs(2);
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

/// For the guest.
impl fmt::Display for NoShell {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            NoShell::Taken => f.write_str("No more shells may be open now."),
            NoShell::Failed(e) => write!(f, "The shell can't be started: {e}"),
        }
    }
}

/// What a guest hears after [`Over::Idle`].
pub fn farewell(idle: Duration) -> String {
    let minutes = idle.as_secs() / 60;
    format!("\r\nNo key for {minutes} minutes: this is the end.")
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
        // A program that it left behind may go on talking for ever.
        let mut end = None;
        loop {
            if end.is_some_and(|e| Instant::now() >= e) {
                return Over::Exit(code.unwrap_or(0));
            }
            let n = tokio::select! {
                biased;
                r = out.read(&mut some) => r.unwrap_or(0),
                c = &mut over, if code.is_none() => {
                    code = Some(c);
                    end = Some(Instant::now() + FAREWELL);
                    continue;
                }
                // Or keep the terminal open without a word.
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use tokio::io::{DuplexStream, duplex};
    use tokio::sync::oneshot;

    /// Says when it is dropped.
    struct Told(Arc<AtomicBool>);

    impl Drop for Told {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }

    struct Shell {
        inside: DuplexStream,
        exit: oneshot::Sender<u32>,
        ended: Arc<AtomicBool>,
    }

    fn shell() -> (Shell, Running) {
        let (inside, outside) = duplex(1 << 10);
        let (exit, over) = oneshot::channel();
        let ended = Arc::new(AtomicBool::new(false));
        let run = Running {
            io: Box::new(outside),
            resize: Box::new(|_| {}),
            over: Box::pin(async { over.await.unwrap_or(0) }),
            end: Box::new(Told(Arc::clone(&ended))),
        };
        (
            Shell {
                inside,
                exit,
                ended,
            },
            run,
        )
    }

    /// Presses a key every so often, or never.
    struct Guest(Option<Duration>);

    impl Input for Guest {
        async fn next(&mut self, keys: &mut Vec<u8>) -> io::Result<Option<Size>> {
            match self.0 {
                Some(d) => sleep(d).await,
                None => std::future::pending().await,
            }
            keys.push(b'x');
            Ok(None)
        }
    }

    /// Takes everything, or nothing.
    struct Screen(bool, Vec<u8>);

    impl Output for Screen {
        async fn show(&mut self, text: &[u8]) -> io::Result<()> {
            if !self.0 {
                std::future::pending::<()>().await;
            }
            self.1.extend_from_slice(text);
            Ok(())
        }
    }

    const LONG: Duration = Duration::from_secs(600);

    #[tokio::test(start_paused = true)]
    async fn the_last_words_come_before_the_end() {
        let (mut s, run) = shell();
        s.inside.write_all(b"bye").await.expect("write");
        s.exit.send(3).expect("exit");
        let mut screen = Screen(true, Vec::new());
        // The terminal stays open: something was left behind in it.
        let how = carry(run, &mut Guest(None), &mut screen, LONG).await;
        assert_eq!((how, &screen.1[..]), (Over::Exit(3), &b"bye"[..]));
        assert!(s.ended.load(Ordering::SeqCst));
    }

    #[tokio::test(start_paused = true)]
    async fn what_is_left_behind_and_talks_ends_too() {
        let (
            Shell {
                mut inside,
                exit,
                ended,
            },
            run,
        ) = shell();
        exit.send(0).expect("exit");
        let talk = tokio::spawn(async move {
            while inside.write_all(b"still here\n").await.is_ok() {
                sleep(Duration::from_millis(50)).await;
            }
        });
        let began = Instant::now();
        let how = carry(run, &mut Guest(None), &mut Screen(true, Vec::new()), LONG).await;
        assert_eq!(how, Over::Exit(0));
        assert!(began.elapsed() < FAREWELL * 2 && ended.load(Ordering::SeqCst));
        talk.await.expect("it hears of the end");
    }

    #[tokio::test(start_paused = true)]
    async fn output_is_no_key() {
        let (mut s, run) = shell();
        let talk = tokio::spawn(async move {
            while s.inside.write_all(b".").await.is_ok() {
                sleep(Duration::from_secs(1)).await;
            }
        });
        let idle = Duration::from_secs(20);
        let how = carry(run, &mut Guest(None), &mut Screen(true, Vec::new()), idle).await;
        assert_eq!(how, Over::Idle);
        talk.await.expect("end");
        // A key does count.
        let (s, run) = shell();
        let key = Duration::from_secs(15);
        let (mut guest, mut screen) = (Guest(Some(key)), Screen(true, Vec::new()));
        let long = carry(run, &mut guest, &mut screen, idle);
        let long = timeout(Duration::from_secs(100), long);
        assert!(long.await.is_err(), "it goes on");
        assert!(s.ended.load(Ordering::SeqCst), "dropped is ended");
    }

    #[tokio::test(start_paused = true)]
    async fn a_guest_that_takes_nothing_is_cut() {
        let (mut s, run) = shell();
        s.inside.write_all(b"text").await.expect("write");
        let mut screen = Screen(false, Vec::new());
        // Its keys don't keep it.
        let mut guest = Guest(Some(Duration::from_millis(100)));
        let began = Instant::now();
        assert_eq!(carry(run, &mut guest, &mut screen, LONG).await, Over::Gone);
        assert!(began.elapsed() < PATIENCE * 2);
    }

    #[test]
    fn sizes_and_types_from_outside_are_bounded() {
        let of = |c, r| {
            let s = Size::of(c, r);
            (s.cols, s.rows)
        };
        assert_eq!(of(0, 0), (80, 24));
        assert_eq!(of(1, u32::MAX), (2, 500));
        assert_eq!(term("XTERM-256color"), "xterm-256color");
        assert_eq!(term("$(id)"), "xterm");
    }
}
