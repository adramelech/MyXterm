//! A PTY wrapper that lets an [`Observer`] see every chunk of the child's output on its way to alacritty's VT parser.
//!
//! `alacritty_terminal` 0.26 ignores OSC 7 and exposes no hook for it, and its `EventLoop` is generic only over the
//! PTY. So the loop gets [`TapPty`] instead of the bare PTY: its reader owns the PTY and reads from the PTY's own
//! descriptor, handing each chunk to the observer before returning it, or letting it take them (see [`Observer`]): it
//! may parse them itself, or take protocol bytes out (in-band file transfers). Polling, writing, resizing and child
//! events go to the same PTY unchanged. No descriptor is duplicated: a tab costs no more descriptors than a bare
//! alacritty PTY (BUG-045; it used to read from a `dup` of the master, one more descriptor per tab). On Windows the
//! ConPTY reader can't be wrapped; there [`SettlePty`] only holds the child's exit back until its last output was read.
//!
//! This crate exists so that the `unsafe` items it needs, forwarding alacritty's `unsafe fn register` and one macOS
//! system call ([`folder_of`]), live in ~150 reviewed lines and `myxterm-terminal` stays `#![forbid(unsafe_code)]` (design review PTY_TAP_AND_FILES_R1,
//! minor 1). The long-term replacement is an own PTY loop (ADR-0001), which needs no `unsafe` at all.

#![deny(unsafe_code)]

mod folder;
pub use folder::folder_of;

#[cfg(unix)]
mod unix {
    use alacritty_terminal::event::{OnResize, WindowSize};
    use alacritty_terminal::tty::{ChildEvent, EventedPty, EventedReadWrite, Pty};
    use polling::{Event, PollMode, Poller};
    use rustix::process::{Pid, Signal, WaitId, WaitIdOptions, kill_process, waitid};
    use std::fs::File;
    use std::io::{self, Read};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    /// Sees the PTY output, chunk by chunk, in stream order, exactly once, before the VT parser does.
    ///
    /// Contract: runs on the PTY thread inside alacritty's `pty_read`, where alacritty holds only the terminal's
    /// *lease* (`FairMutex::lease`), never its data lock, until a read returns bytes. It must be cheap, must not block
    /// and must not allocate per byte.
    ///
    /// For each chunk the observer returns a [`Verdict`]:
    /// - [`Verdict::Pass`]`(n)`: alacritty's parser gets the first `n` bytes of the chunk, which the observer may have
    ///   rewritten in place (an in-band transfer takes its protocol bytes out); `bytes.len()` passes it unchanged.
    /// - [`Verdict::Parsed`]: the observer parsed the chunk itself, under `FairMutex::lock_unfair` (never `lock`, which
    ///   would wait for the lease held by this very thread). Parsed bytes are never returned to alacritty: after up to
    ///   [`CONSUME_BUDGET`] bytes the read reports `WouldBlock`, so alacritty's loop has nothing to parse and goes back
    ///   to polling (level-triggered: remaining bytes wake it again).
    /// - [`Verdict::Taken`] (or `Pass(0)`): the chunk held nothing for any parser (a transfer is running). The read
    ///   returns `WouldBlock` at once, so alacritty's loop gets to write the transfer's replies or a cancel before it
    ///   reads on.
    pub trait Observer: Send + 'static {
        fn observe(&mut self, bytes: &mut [u8]) -> Verdict;
        /// Called once per read call that parsed bytes, before it returns (e.g. to send one redraw wake-up).
        fn consumed(&mut self) {}
    }

    /// What became of one chunk (see [`Observer`]).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Verdict {
        Pass(usize),
        Parsed,
        Taken,
    }

    /// Bytes a consuming observer takes per read call (alacritty's own `MAX_LOCKED_READ` is 64 KiB too).
    pub const CONSUME_BUDGET: usize = 64 * 1024;

    /// Where a [`TapReader`] reads from: the PTY's own master descriptor (or, in tests, any file).
    pub trait Source: Send + 'static {
        fn file(&mut self) -> &mut File;
    }

    impl Source for Pty {
        fn file(&mut self) -> &mut File {
            self.reader()
        }
    }

    impl Source for File {
        fn file(&mut self) -> &mut File {
            self
        }
    }

    pub struct TapReader<O, S = Pty> {
        source: S,
        observer: O,
    }

    impl<O: Observer> TapReader<O, File> {
        #[cfg(test)]
        pub(crate) fn new_for_test(file: File, observer: O) -> Self {
            TapReader {
                source: file,
                observer,
            }
        }
    }

    impl<O: Observer, S: Source> Read for TapReader<O, S> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let mut consumed = 0usize;
            loop {
                match self.source.file().read(buf) {
                    // EOF / EAGAIN / Linux EIO after consuming: report "nothing more now"; the next call sees the
                    // condition again (it persists) and passes it through untouched.
                    Ok(0) | Err(_) if consumed > 0 => {
                        self.observer.consumed();
                        return Err(io::ErrorKind::WouldBlock.into());
                    }
                    // EOF and errors pass through untouched, before the observer sees anything.
                    Ok(0) => return Ok(0),
                    Err(e) => return Err(e),
                    Ok(n) => match self.observer.observe(&mut buf[..n]) {
                        Verdict::Pass(keep) if keep > 0 => {
                            if consumed > 0 {
                                self.observer.consumed();
                            }
                            return Ok(keep.min(n));
                        }
                        // The observer took the whole chunk. `Ok(0)` would mean end of file, and reading on here
                        // would keep alacritty's loop (and the terminal lease it holds) busy for as long as the remote
                        // keeps sending, with no chance to write a transfer's replies or a cancel. "Would block" hands
                        // control back to the loop; its poller is level-triggered, so pending data wakes it again.
                        Verdict::Pass(_) | Verdict::Taken => {
                            if consumed > 0 {
                                self.observer.consumed();
                            }
                            return Err(io::ErrorKind::WouldBlock.into());
                        }
                        Verdict::Parsed => {
                            consumed += n;
                            if consumed >= CONSUME_BUDGET {
                                self.observer.consumed();
                                return Err(io::ErrorKind::WouldBlock.into());
                            }
                        }
                    },
                }
            }
        }
    }

    /// The PTY lives inside the reader (`reader.source`), so the reader can read from the master descriptor itself
    /// while [`EventedReadWrite::reader`] hands out only the reader; every other call goes to the same PTY.
    pub struct TapPty<O> {
        reader: TapReader<O, Pty>,
    }

    impl<O: Observer> TapPty<O> {
        /// Wraps `pty`. Opens no descriptor (BUG-045).
        pub fn new(pty: Pty, observer: O) -> io::Result<TapPty<O>> {
            Ok(TapPty {
                reader: TapReader {
                    source: pty,
                    observer,
                },
            })
        }

        fn pty(&mut self) -> &mut Pty {
            &mut self.reader.source
        }
    }

    /// How long a child may take to end once it was hung up; then it is killed.
    pub const HANG_UP: Duration = Duration::from_secs(3);

    /// BUG-262: alacritty's `Pty` hangs its child up once and then waits for it without end, with the terminal still
    /// open, so a child that missed the signal (a bash that is starting up) or ignores it was waited for forever. Ended
    /// here, it is there to be collected when `Pty` waits.
    impl<O> Drop for TapPty<O> {
        fn drop(&mut self) {
            end(self.reader.source.child().id());
        }
    }

    fn end(pid: u32) {
        let Some(pid) = i32::try_from(pid).ok().and_then(Pid::from_raw) else {
            return;
        };
        // Asked before each signal: once it was collected, the number may belong to another program.
        let running = || {
            let how = WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT;
            matches!(waitid(WaitId::Pid(pid), how), Ok(None))
        };
        let start = Instant::now();
        let (mut pause, mut again) = (Duration::from_millis(1), Duration::ZERO);
        while running() {
            let past = start.elapsed();
            if past >= HANG_UP {
                let _ = kill_process(pid, Signal::KILL);
                return;
            }
            if past >= again {
                let _ = kill_process(pid, Signal::HUP);
                again = past * 2 + Duration::from_millis(100);
            }
            std::thread::sleep(pause);
            pause = (pause * 2).min(Duration::from_millis(50));
        }
    }

    impl<O: Observer> EventedReadWrite for TapPty<O> {
        type Reader = TapReader<O>;
        type Writer = File;

        /// # Safety
        ///
        /// Same contract as the wrapped PTY's `register`: the registered sources (the PTY's own descriptors, owned
        /// by `self.reader.source`) must outlive their registration. They live exactly as long as `self`, as for a
        /// bare `Pty`.
        #[expect(
            unsafe_code,
            reason = "forwards alacritty's unsafe trait method; contract unchanged"
        )]
        unsafe fn register(
            &mut self,
            poll: &Arc<Poller>,
            interest: Event,
            mode: PollMode,
        ) -> io::Result<()> {
            // SAFETY: forwarded verbatim; the caller upholds the trait's contract for `self`, which owns the PTY
            // (`self.reader.source`).
            unsafe { self.pty().register(poll, interest, mode) }
        }

        fn reregister(
            &mut self,
            poll: &Arc<Poller>,
            interest: Event,
            mode: PollMode,
        ) -> io::Result<()> {
            self.pty().reregister(poll, interest, mode)
        }

        fn deregister(&mut self, poll: &Arc<Poller>) -> io::Result<()> {
            self.pty().deregister(poll)
        }

        fn reader(&mut self) -> &mut TapReader<O> {
            &mut self.reader
        }

        fn writer(&mut self) -> &mut File {
            self.pty().writer()
        }
    }

    impl<O: Observer> EventedPty for TapPty<O> {
        fn next_child_event(&mut self) -> Option<ChildEvent> {
            self.pty().next_child_event()
        }
    }

    impl<O: Observer> OnResize for TapPty<O> {
        fn on_resize(&mut self, window_size: WindowSize) {
            self.pty().on_resize(window_size)
        }
    }
}

#[cfg(windows)]
mod windows {
    use crate::settle::{Settle, Step, TICK};
    use alacritty_terminal::event::{OnResize, WindowSize};
    use alacritty_terminal::tty::{
        ChildEvent, EventedPty, EventedReadWrite, PTY_CHILD_EVENT_TOKEN, Pty,
    };
    use polling::os::iocp::{CompletionPacket, PollerIocpExt};
    use polling::{Event, PollMode, Poller};
    use std::io;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Instant;

    /// A ConPTY that reports its child's exit only after the output went quiet.
    ///
    /// The child's exit and its last output arrive by different routes: a wait on the process handle, and the pseudo
    /// console, which passes text on up to a frame later. alacritty's loop reads once more at the exit and stops, so
    /// text that came after was lost: a program that printed an error and ended (`ssh` refusing a changed host key)
    /// showed one line of it, or none.
    pub struct SettlePty {
        pty: Pty,
        /// The exit, held back, and since when.
        exit: Option<(ChildEvent, Settle)>,
        /// An exit to report at the next look: no thread could be started to hold it back.
        ready: Option<ChildEvent>,
        poll: Option<(Arc<Poller>, Event)>,
        /// Tells the waking thread to stop.
        done: Arc<AtomicBool>,
    }

    impl SettlePty {
        pub fn new(pty: Pty) -> SettlePty {
            SettlePty {
                pty,
                exit: None,
                ready: None,
                poll: None,
                done: Arc::new(AtomicBool::new(false)),
            }
        }

        fn remember(&mut self, poll: &Arc<Poller>, mut interest: Event) {
            interest.key = PTY_CHILD_EVENT_TOKEN;
            self.poll = Some((poll.clone(), interest));
        }

        /// Holds the child's exit back until the output is quiet; without a thread to wake the loop it is reported at
        /// once.
        fn hold(&mut self, event: ChildEvent) {
            self.exit = Some((event, Settle::new(Instant::now())));
            if !self.wake_until_settled() {
                self.ready = self.exit.take().map(|(event, _)| event);
            }
        }

        /// The child may end before the loop registers. alacritty's watcher posts the exit only to a poller it
        /// already knows, so that exit was never seen and the tab stayed "running" for good (BUG-220). It sends the
        /// exit first and looks for the poller second: one sent before this look is taken here, one sent after it
        /// finds the poller.
        fn take_early_exit(&mut self) {
            if self.exit.is_some() || self.ready.is_some() {
                return;
            }
            let Some(event) = self.pty.next_child_event() else {
                return;
            };
            self.hold(event);
            if self.ready.is_some()
                && let Some((poller, event)) = &self.poll
            {
                let _ = poller.post(CompletionPacket::new(*event));
            }
        }

        /// Wakes the loop every [`TICK`] for as long as an exit can be held back: it asks for child events only when
        /// one is posted. One short-lived thread per ended child; `false`: it could not start.
        fn wake_until_settled(&self) -> bool {
            let Some((poller, event)) = self.poll.clone() else {
                return false;
            };
            let done = self.done.clone();
            std::thread::Builder::new()
                .name("conpty-settle".into())
                .spawn(move || {
                    for _ in 0..Settle::TICKS {
                        std::thread::sleep(TICK);
                        if done.load(Ordering::Relaxed)
                            || poller.post(CompletionPacket::new(event)).is_err()
                        {
                            return;
                        }
                    }
                })
                .is_ok()
        }
    }

    impl Drop for SettlePty {
        fn drop(&mut self) {
            self.done.store(true, Ordering::Relaxed);
        }
    }

    impl EventedReadWrite for SettlePty {
        type Reader = <Pty as EventedReadWrite>::Reader;
        type Writer = <Pty as EventedReadWrite>::Writer;

        /// # Safety
        ///
        /// Same contract as the wrapped PTY's `register`: the sources live exactly as long as `self`, which owns the
        /// PTY.
        #[expect(
            unsafe_code,
            reason = "forwards alacritty's unsafe trait method; contract unchanged"
        )]
        unsafe fn register(
            &mut self,
            poll: &Arc<Poller>,
            interest: Event,
            mode: PollMode,
        ) -> io::Result<()> {
            self.remember(poll, interest);
            // SAFETY: forwarded verbatim; the caller upholds the trait's contract for `self`, which owns the PTY.
            unsafe { self.pty.register(poll, interest, mode) }?;
            self.take_early_exit();
            Ok(())
        }

        fn reregister(
            &mut self,
            poll: &Arc<Poller>,
            interest: Event,
            mode: PollMode,
        ) -> io::Result<()> {
            self.remember(poll, interest);
            self.pty.reregister(poll, interest, mode)
        }

        fn deregister(&mut self, poll: &Arc<Poller>) -> io::Result<()> {
            self.poll = None;
            self.done.store(true, Ordering::Relaxed);
            self.pty.deregister(poll)
        }

        /// The loop asks for the reader only when output is there to read (and on every read of it).
        fn reader(&mut self) -> &mut Self::Reader {
            if let Some((_, settle)) = &mut self.exit {
                settle.output(Instant::now());
            }
            self.pty.reader()
        }

        fn writer(&mut self) -> &mut Self::Writer {
            self.pty.writer()
        }
    }

    impl EventedPty for SettlePty {
        fn next_child_event(&mut self) -> Option<ChildEvent> {
            if self.ready.is_some() {
                return self.ready.take();
            }
            if self.exit.is_none() {
                let event = self.pty.next_child_event()?;
                self.hold(event);
                return self.ready.take();
            }
            match self.exit.as_ref().map(|(_, s)| s.step(Instant::now())) {
                Some(Step::Report) => {
                    self.done.store(true, Ordering::Relaxed);
                    self.exit.take().map(|(event, _)| event)
                }
                _ => None,
            }
        }
    }

    impl OnResize for SettlePty {
        fn on_resize(&mut self, window_size: WindowSize) {
            self.pty.on_resize(window_size)
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use alacritty_terminal::tty::{Options, Shell, new};
        use std::time::Duration;

        /// A child that has ended before anything watches it.
        fn ended() -> Pty {
            let options = Options {
                shell: Some(Shell::new(
                    "cmd.exe".into(),
                    vec!["/q".into(), "/c".into(), "exit 3".into()],
                )),
                ..Options::default()
            };
            let size = WindowSize {
                num_lines: 24,
                num_cols: 80,
                cell_width: 1,
                cell_height: 1,
            };
            let pty = new(&options, size, 0).expect("start cmd.exe");
            std::thread::sleep(Duration::from_secs(2));
            pty
        }

        /// The terminal loop's part: registers, then asks for a child event only when one is posted.
        fn reported<P: EventedPty>(mut pty: P, within: Duration) -> bool {
            let poller = Arc::new(Poller::new().expect("poller"));
            let interest = Event::readable(0);
            // SAFETY: the sources live in `pty`, which is deregistered below, before it is dropped.
            #[expect(unsafe_code, reason = "the trait's register is unsafe")]
            unsafe { pty.register(&poller, interest, PollMode::Level) }.expect("register");
            let deadline = Instant::now() + within;
            let mut seen = false;
            while !seen && Instant::now() < deadline {
                let mut events = polling::Events::new();
                poller
                    .wait(&mut events, Some(Duration::from_millis(100)))
                    .expect("wait");
                seen = events.iter().any(|e| e.key == PTY_CHILD_EVENT_TOKEN)
                    && pty.next_child_event().is_some();
            }
            pty.deregister(&poller).expect("deregister");
            seen
        }

        /// BUG-220. The bare PTY is here to show the cause; if this half fails after an update of
        /// alacritty_terminal, `take_early_exit` isn't needed any more.
        #[test]
        fn an_exit_before_the_loop_starts_is_reported() {
            assert!(
                !reported(ended(), Duration::from_secs(3)),
                "alacritty reports it by itself now"
            );
            assert!(reported(SettlePty::new(ended()), Duration::from_secs(10)));
        }
    }
}

#[cfg(windows)]
pub use windows::SettlePty;

/// When a held-back exit is reported: once the output was quiet for [`settle::QUIET`], at the latest
/// [`settle::CAP`] after the exit.
#[cfg(any(windows, test))]
mod settle {
    use std::time::{Duration, Instant};

    /// How often the loop looks.
    pub const TICK: Duration = Duration::from_millis(40);
    /// Several console frames (16 ms each) without output.
    pub const QUIET: Duration = Duration::from_millis(120);
    /// A background process that keeps printing into the console can't keep the tab "running".
    pub const CAP: Duration = Duration::from_secs(1);

    #[derive(Debug, PartialEq, Eq)]
    pub enum Step {
        Wait,
        Report,
    }

    pub struct Settle {
        exited: Instant,
        last_output: Instant,
    }

    impl Settle {
        /// Enough ticks to reach [`CAP`], and one more in case the last one comes early.
        pub const TICKS: u32 = (CAP.as_millis() / TICK.as_millis()) as u32 + 1;

        pub fn new(now: Instant) -> Settle {
            Settle {
                exited: now,
                last_output: now,
            }
        }

        pub fn output(&mut self, now: Instant) {
            self.last_output = now;
        }

        pub fn step(&self, now: Instant) -> Step {
            if now.duration_since(self.last_output) >= QUIET
                || now.duration_since(self.exited) >= CAP
            {
                Step::Report
            } else {
                Step::Wait
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn an_exit_is_reported_once_the_output_is_quiet() {
            let t = Instant::now();
            let mut s = Settle::new(t);
            assert_eq!(s.step(t), Step::Wait);
            assert_eq!(s.step(t + QUIET), Step::Report);
            s.output(t + TICK);
            assert_eq!(s.step(t + QUIET), Step::Wait, "output came after the exit");
            assert_eq!(s.step(t + TICK + QUIET), Step::Report);
        }

        #[test]
        fn endless_output_cannot_hold_an_exit_back() {
            let t = Instant::now();
            let mut s = Settle::new(t);
            for n in 1..=Settle::TICKS {
                s.output(t + TICK * n);
            }
            assert!(
                TICK * Settle::TICKS >= CAP,
                "the loop is woken until the cap"
            );
            assert_eq!(s.step(t + TICK * Settle::TICKS), Step::Report);
        }
    }
}

#[cfg(unix)]
pub use unix::{CONSUME_BUDGET, HANG_UP, Observer, Source, TapPty, TapReader, Verdict};

#[cfg(all(test, unix))]
mod tests {
    use super::unix::*;
    use std::io::{ErrorKind, Read, Write};
    use std::os::fd::OwnedFd;
    use std::os::unix::net::UnixStream;
    use std::sync::{Arc, Mutex};

    #[derive(Clone, Default)]
    struct Seen(Arc<Mutex<(Vec<u8>, usize)>>);

    struct Consume(Seen);
    impl Observer for Consume {
        fn observe(&mut self, bytes: &mut [u8]) -> Verdict {
            self.0.0.lock().unwrap().0.extend_from_slice(bytes);
            Verdict::Parsed
        }
        fn consumed(&mut self) {
            self.0.0.lock().unwrap().1 += 1;
        }
    }

    struct Watch(Seen);
    impl Observer for Watch {
        fn observe(&mut self, bytes: &mut [u8]) -> Verdict {
            self.0.0.lock().unwrap().0.extend_from_slice(bytes);
            Verdict::Pass(bytes.len())
        }
    }

    /// An in-band transfer: drops every `#` and moves what is left to the front; takes chunks of `#` only.
    struct Transfer(Seen);
    impl Observer for Transfer {
        fn observe(&mut self, bytes: &mut [u8]) -> Verdict {
            self.0.0.lock().unwrap().0.extend_from_slice(bytes);
            let mut keep = 0;
            for i in 0..bytes.len() {
                if bytes[i] != b'#' {
                    bytes[keep] = bytes[i];
                    keep += 1;
                }
            }
            if keep == 0 {
                Verdict::Taken
            } else {
                Verdict::Pass(keep)
            }
        }
        fn consumed(&mut self) {
            self.0.0.lock().unwrap().1 += 1;
        }
    }

    fn pair() -> (UnixStream, std::fs::File) {
        let (a, b) = UnixStream::pair().unwrap();
        b.set_nonblocking(true).unwrap();
        (a, std::fs::File::from(OwnedFd::from(b)))
    }

    #[test]
    fn a_consuming_observer_never_hands_bytes_to_the_caller() {
        let (mut w, file) = pair();
        let seen = Seen::default();
        let mut r = TapReader::new_for_test(file, Consume(seen.clone()));
        let data = vec![b'x'; 3 * CONSUME_BUDGET + 17];
        let writer = {
            let d = data.clone();
            std::thread::spawn(move || {
                w.write_all(&d).unwrap();
                w
            })
        };
        let mut buf = vec![0u8; 1 << 20];
        let mut calls = 0;
        loop {
            calls += 1;
            match r.read(&mut buf) {
                Ok(n) => panic!("returned {n} bytes to the parser"),
                Err(e) if e.kind() == ErrorKind::WouldBlock => {
                    if seen.0.lock().unwrap().0.len() == data.len() {
                        break;
                    }
                    std::thread::yield_now();
                }
                Err(e) => panic!("{e}"),
            }
            assert!(calls < 10_000_000);
        }
        let (bytes, wakeups) = seen.0.lock().unwrap().clone();
        assert_eq!(bytes, data);
        assert!(wakeups >= 1 && wakeups <= calls);
        // End of stream passes through as Ok(0) once nothing was consumed in that call.
        drop(writer.join().unwrap());
        assert_eq!(r.read(&mut buf).unwrap(), 0);
    }

    #[test]
    fn a_watching_observer_passes_bytes_on_unchanged() {
        let (mut w, file) = pair();
        let seen = Seen::default();
        let mut r = TapReader::new_for_test(file, Watch(seen.clone()));
        w.write_all(b"hello").unwrap();
        let mut buf = [0u8; 64];
        let n = r.read(&mut buf).unwrap();
        assert_eq!(&buf[..n], b"hello");
        assert_eq!(seen.0.lock().unwrap().0, b"hello");
        assert_eq!(r.read(&mut buf).unwrap_err().kind(), ErrorKind::WouldBlock);
    }

    #[test]
    fn a_transfer_observer_rewrites_or_takes_chunks_and_yields_at_once() {
        let (mut w, file) = pair();
        let seen = Seen::default();
        let mut r = TapReader::new_for_test(file, Transfer(seen.clone()));
        let mut buf = [0u8; 64];
        // Protocol bytes only: nothing for the parser, and the read yields after this one chunk (no EOF, no loop).
        w.write_all(b"####").unwrap();
        assert_eq!(r.read(&mut buf).unwrap_err().kind(), ErrorKind::WouldBlock);
        assert_eq!(seen.0.lock().unwrap().0, b"####");
        // A chunk that ends a transfer: the text after it is moved to the front and only it reaches the parser.
        w.write_all(b"##$ ").unwrap();
        let n = r.read(&mut buf).unwrap();
        assert_eq!(&buf[..n], b"$ ");
        // Nothing was parsed by the observer, so no wake-up.
        assert_eq!(seen.0.lock().unwrap().1, 0);
        drop(w);
        assert_eq!(r.read(&mut buf).unwrap(), 0);
    }
}
