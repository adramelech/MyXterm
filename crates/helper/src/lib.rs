//! The helper side of MyXterm's remote-desktop tabs: what every engine process (RDP, VNC) does to live exactly as
//! long as its tab, and no longer. Moved out of the RDP engine so a second engine cannot re-implement it
//! differently (VNC engine gate M5). The app side is `myxterm_remote_display::supervisor`.
//!
//! The contract, in the order an engine uses it:
//!
//! 1. [`start`] first thing in `main`: refuses to run unless started by the app (`--engine`, exit code
//!    [`exit_code::USAGE`]); turns core dumps off ([`harden`]: the process holds passwords, TLS keys and the remote
//!    screen, and an abort is a designed exit path); on Linux asks the kernel to kill it when the app's spawning
//!    thread exits and stops at once if it was already orphaned; installs a panic hook that prints only where the
//!    panic happened (never its message, which may hold server text) and ends the whole process, so a panicking
//!    thread cannot leave a live process with a dead session ([`contain`]: the one way around it).
//! 2. [`spawn_commands`]: the stdin thread. It reads commands unbuffered (no library buffer keeps a copy of a
//!    password frame) into a zeroizing scratch buffer, at most `max_frame` bytes each; sets the Disconnect flag
//!    *before* the Disconnect is offered to the session (so the session can drop what waits in front of it:
//!    BUG-070); never blocks on a full queue: it retries every 10 ms, 2 s of waiting in all (a time in which the
//!    computer slept doesn't count), then gives the session up (VNC-ARCH-R2 M3, RDP R2 N1). On end of stdin (the app closed the pipe or died), a bad frame or a given-up
//!    session it runs the exit sequence: the session's channel is closed, 500 ms later `gone` is called (the
//!    engine abandons a connect in progress), 2 s later the process exits with code 0.
//! 3. [`write_region`]: a damaged region of the engine's image, clamped to the image and cut into strips that fit
//!    one pipe message (index arithmetic on server-derived numbers, written once).
//! 4. [`nonce_from`]: password nonces, never predictable.
//!
//! What still covers the cases this crate cannot: Windows puts the helper in a job object that dies with the app
//! (`supervisor`); macOS has no parent-death signal and relies on stdin's end; everywhere the app kills a helper
//! that does not exit in time. After an abort or a kill no goodbye reaches the server (keys held down stay down
//! until the server notices the closed connection).

#![forbid(unsafe_code)]
#![deny(clippy::arithmetic_side_effects)]

#[cfg(feature = "wire")]
pub mod wire;

use std::cell::Cell;
use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use myxterm_remote_display::pipe::{self, DecodeError};
use zeroize::{Zeroize, Zeroizing};

/// Process exit codes, one table for every engine.
pub mod exit_code {
    /// Normal end (the app went away or the session ended).
    pub const OK: i32 = 0;
    /// Not started by the app.
    pub const USAGE: i32 = 2;
    /// The process could not set itself up (stdin, a thread, the runtime).
    pub const SETUP: i32 = 3;
    /// A panic, where the process cannot abort without risking a core dump.
    pub const PANIC: i32 = 70;
}

/// The stdin thread's timing (the contract in the crate doc).
#[derive(Clone, Copy, Debug)]
pub struct Timing {
    /// How long a full queue may stay full before the session is given up.
    pub stall: Duration,
    /// How often a full queue is retried.
    pub retry: Duration,
    /// From closing the session's channel to calling `gone`.
    pub goodbye: Duration,
    /// From `gone` to the process's exit.
    pub backstop: Duration,
}

/// The timing every engine uses.
pub const TIMING: Timing = Timing {
    stall: Duration::from_secs(2),
    retry: Duration::from_millis(10),
    goodbye: Duration::from_millis(500),
    backstop: Duration::from_secs(2),
};

/// Set by [`harden`] when core dumps are known to be off, so the panic hook may abort.
static DUMPS_OFF: AtomicBool = AtomicBool::new(false);

/// Everything an engine does before it reads anything (step 1 of the crate doc). `name` is the binary's name, for
/// the usage message and the panic hook.
pub fn start(name: &'static str) {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args != ["--engine"] {
        eprintln!("{name} {}", myxterm_remote_display::ENGINE_USAGE_MARKER);
        std::process::exit(exit_code::USAGE);
    }
    harden();
    die_with_parent();
    install_panic_hook(name);
}

/// Turns core dumps off: `RLIMIT_CORE = 0` on Unix, and on Linux `PR_SET_DUMPABLE = 0` (which also stops another
/// process of the same user from attaching a debugger). Returns whether dumps are known to be off; on Windows it
/// is `false` (Windows Error Reporting is not configured from here) and the panic hook then exits instead of
/// aborting. An allocation refused by the memory ceiling still aborts there.
pub fn harden() -> bool {
    #[cfg(unix)]
    let off = {
        use nix::sys::resource::{Resource, setrlimit};
        let core = setrlimit(Resource::RLIMIT_CORE, 0, 0).is_ok();
        #[cfg(target_os = "linux")]
        let core = nix::sys::prctl::set_dumpable(false).is_ok() && core;
        core
    };
    #[cfg(not(unix))]
    let off = false;
    DUMPS_OFF.store(off, Ordering::Release);
    off
}

/// Linux: die with the app even if it is killed (the kernel sends SIGKILL when the thread that spawned this
/// process exits: the app spawns helpers from a long-lived thread). If the app is already gone (re-parented to
/// init) stop now. A user session's subreaper is not init: stdin's end covers that case. Elsewhere: nothing.
pub fn die_with_parent() {
    #[cfg(target_os = "linux")]
    {
        let _ = nix::sys::prctl::set_pdeathsig(nix::sys::signal::Signal::SIGKILL);
        if nix::unistd::getppid() == nix::unistd::Pid::from_raw(1) {
            std::process::exit(exit_code::OK);
        }
    }
}

thread_local! {
    /// Whether this thread is inside [`contain`].
    static CONTAINED: Cell<bool> = const { Cell::new(false) };
}

/// Runs `f`; `None` if it panicked. The process goes on then, so only for a part it can do without (sound), which the
/// caller switches off: whatever `f` had in its hands may be half done.
pub fn contain<T>(f: impl FnOnce() -> T) -> Option<T> {
    let outer = CONTAINED.replace(true);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
    CONTAINED.set(outer);
    result.ok()
}

/// A panic on any thread ends the whole process, except inside [`contain`]. Prints the location only: a panic message
/// may hold server text.
pub fn install_panic_hook(name: &'static str) {
    std::panic::set_hook(Box::new(move |info| {
        match info.location() {
            Some(l) => eprintln!("{name}: internal error at {}:{}", l.file(), l.line()),
            None => eprintln!("{name}: internal error"),
        }
        if CONTAINED.try_with(Cell::get).unwrap_or(false) {
            return;
        }
        if DUMPS_OFF.load(Ordering::Acquire) {
            std::process::abort();
        }
        std::process::exit(exit_code::PANIC);
    }));
}

/// stdin without the standard library's buffer (whose copy of a password frame would never be wiped).
pub fn unbuffered_stdin() -> io::Result<std::fs::File> {
    #[cfg(unix)]
    let owned = {
        use std::os::fd::AsFd;
        io::stdin().as_fd().try_clone_to_owned()
    };
    #[cfg(windows)]
    let owned = {
        use std::os::windows::io::AsHandle;
        io::stdin().as_handle().try_clone_to_owned()
    };
    owned.map(std::fs::File::from)
}

/// The app's Disconnect has been read from stdin (one process serves one session). It may still be behind other
/// commands in the session's queue: the session drops those instead of acting on them ([`superseded`]).
static DISCONNECTING: AtomicBool = AtomicBool::new(false);

/// Whether the stdin thread has read a Disconnect.
pub fn disconnecting() -> bool {
    DISCONNECTING.load(Ordering::Acquire)
}

/// Marks the Disconnect as read (the stdin thread does this before offering it; tests may too).
pub fn note_disconnect() {
    DISCONNECTING.store(true, Ordering::Release);
}

/// Whether a queued command is dropped unacted: everything that waits in front of a Disconnect already read.
pub fn superseded(is_disconnect: bool, disconnecting: bool) -> bool {
    disconnecting && !is_disconnect
}

/// What the session's queue did with an offered command.
pub enum Offer<C> {
    Sent,
    /// No room now: the command comes back to be offered again.
    Full(C),
    /// The session is gone.
    Closed,
}

/// Why the stdin thread stopped reading.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    /// The app closed the pipe or died.
    Eof,
    /// A frame that could not be read or decoded (too long, bad length, unknown command).
    BadFrame,
    /// The session's queue is closed.
    Gone,
    /// The session's queue stayed full for the stall time.
    Stalled,
}

/// Offers `c` until it is taken, the session is gone, or it was full for `stall` (retrying every `retry`).
///
/// Counts its own waits, not the clock: when the computer slept, or was so busy that nobody ran, the clock goes on but
/// the session had no time to make room. Each wait counts for what it really took, as macOS stretches the short ones of a
/// process in the background to several times what was asked; but for ten times `retry` at most, and then the session is
/// asked again. `wait` waits and says how long it took: [`sleep`].
pub fn offer_within<C>(
    offer: &mut impl FnMut(C) -> Offer<C>,
    mut c: C,
    stall: Duration,
    retry: Duration,
    wait: &mut impl FnMut(Duration) -> Duration,
) -> Result<(), End> {
    // Zero would never add up to `stall`.
    let retry = retry.max(Duration::from_millis(1));
    let mut waited = Duration::ZERO;
    loop {
        match offer(c) {
            Offer::Sent => return Ok(()),
            Offer::Closed => return Err(End::Gone),
            Offer::Full(back) => {
                if waited >= stall {
                    return Err(End::Stalled);
                }
                c = back;
                let took = wait(retry).clamp(retry, retry.saturating_mul(10));
                waited = waited.saturating_add(took);
            }
        }
    }
}

/// Sleeps for at least `d`, and says how long it was.
pub fn sleep(d: Duration) -> Duration {
    let start = Instant::now();
    std::thread::sleep(d);
    start.elapsed()
}

/// Reads one frame of at most `max_frame` payload bytes and decodes it. `Ok(None)` at end of stream. The scratch
/// buffer is wiped before and after use: a password frame's bytes never stay in it.
pub fn read_frame<T>(
    r: &mut impl Read,
    scratch: &mut Zeroizing<Vec<u8>>,
    max_frame: usize,
    decode: impl FnOnce(u8, &[u8]) -> Result<T, DecodeError>,
) -> io::Result<Option<T>> {
    let Some((tag, len)) = pipe::read_header(r)? else {
        return Ok(None);
    };
    if len > max_frame {
        return Err(DecodeError("command too long").into());
    }
    scratch.zeroize();
    scratch.resize(len, 0);
    let read = r.read_exact(&mut scratch[..]);
    let decoded = read.map(|()| decode(tag, &scratch[..]));
    scratch.zeroize();
    Ok(Some(decoded??))
}

/// The stdin thread's loop without the exit sequence (testable): reads commands from `r` and offers them until one
/// of the [`End`]s.
pub fn serve<C>(
    r: &mut impl Read,
    max_frame: usize,
    mut decode: impl FnMut(u8, &[u8]) -> Result<C, DecodeError>,
    is_disconnect: impl Fn(&C) -> bool,
    offer: &mut impl FnMut(C) -> Offer<C>,
    timing: Timing,
) -> End {
    let mut scratch = Zeroizing::new(Vec::new());
    loop {
        let c = match read_frame(r, &mut scratch, max_frame, &mut decode) {
            Ok(Some(c)) => c,
            Ok(None) => return End::Eof,
            Err(_) => return End::BadFrame,
        };
        if is_disconnect(&c) {
            note_disconnect();
        }
        if let Err(end) = offer_within(offer, c, timing.stall, timing.retry, &mut sleep) {
            return end;
        }
    }
}

/// Starts the stdin thread (step 2 of the crate doc). `offer` owns the sending side of the session's queue: it is
/// dropped when reading ends, which closes the queue. `gone` is called after the goodbye time; the process exits
/// after the backstop time whatever the session is doing. Exits with [`exit_code::SETUP`] if the thread or stdin
/// cannot be set up.
pub fn spawn_commands<C, D, I, O, G>(
    max_frame: usize,
    decode: D,
    is_disconnect: I,
    offer: O,
    gone: G,
) where
    C: 'static,
    D: FnMut(u8, &[u8]) -> Result<C, DecodeError> + Send + 'static,
    I: Fn(&C) -> bool + Send + 'static,
    O: FnMut(C) -> Offer<C> + Send + 'static,
    G: FnOnce() + Send + 'static,
{
    let spawned = std::thread::Builder::new()
        .name("commands".into())
        .spawn(move || {
            let mut offer = offer;
            match unbuffered_stdin() {
                Ok(mut stdin) => {
                    let _ = serve(
                        &mut stdin,
                        max_frame,
                        decode,
                        is_disconnect,
                        &mut offer,
                        TIMING,
                    );
                }
                Err(_) => std::process::exit(exit_code::SETUP),
            }
            drop(offer);
            std::thread::sleep(TIMING.goodbye);
            gone();
            std::thread::sleep(TIMING.backstop);
            std::process::exit(exit_code::OK);
        });
    if spawned.is_err() {
        std::process::exit(exit_code::SETUP);
    }
}

/// A region of an image, in pixels; may reach past the image (it is clamped).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Region {
    pub x: u16,
    pub y: u16,
    pub width: u32,
    pub height: u32,
}

/// Writes the part of `region` inside a `width` x `height` image (4 bytes per pixel, rows `stride` bytes apart in
/// `pixels`) as rect frames with tag `tag`, each a strip that fits one pipe message. Nothing is written for a region
/// outside the image or an empty one; pixels shorter than the image claims is an error, never a panic.
#[allow(clippy::too_many_arguments)]
pub fn write_region(
    out: &mut impl Write,
    tag: u8,
    pixels: &[u8],
    stride: usize,
    width: u16,
    height: u16,
    region: Region,
) -> io::Result<()> {
    if region.x >= width || region.y >= height || region.width == 0 || region.height == 0 {
        return Ok(());
    }
    let right = u32::from(region.x)
        .saturating_add(region.width)
        .min(u32::from(width));
    let bottom = u32::from(region.y)
        .saturating_add(region.height)
        .min(u32::from(height));
    // Both fit u16: clamped to the image, whose sides are u16.
    let w = right
        .checked_sub(u32::from(region.x))
        .and_then(|w| u16::try_from(w).ok())
        .ok_or_else(|| io::Error::other("region width"))?;
    let bottom = u16::try_from(bottom).map_err(|_| io::Error::other("region height"))?;
    let strip = pipe::strip_rows(w).max(1);
    let mut y = region.y;
    while let Some(left) = bottom.checked_sub(y).filter(|&l| l > 0) {
        let rows = strip.min(left);
        let start = usize::from(y)
            .checked_mul(stride)
            .and_then(|s| s.checked_add(usize::from(region.x).checked_mul(4)?))
            .ok_or_else(|| io::Error::other("region offset"))?;
        let rest = pixels
            .get(start..)
            .ok_or_else(|| io::Error::other("region outside the pixels"))?;
        pipe::write_rect(out, tag, region.x, y, w, rows, rest, stride)?;
        y = y
            .checked_add(rows)
            .ok_or_else(|| io::Error::other("region rows"))?;
    }
    Ok(())
}

/// A password nonce from `fill` (the engine's secure random source). `None` when the source fails: the engine then
/// ends the connection, never using a predictable nonce such as 0.
pub fn nonce_from(fill: impl FnOnce(&mut [u8]) -> Result<(), ()>) -> Option<u64> {
    let mut b = [0u8; 8];
    fill(&mut b).ok()?;
    Some(u64::from_le_bytes(b))
}
