//! Edge-triggered, bounded notices from a session's I/O thread to the UI (TERM-002).
//!
//! The I/O thread never queues one notice per chunk of output. Every kind that a remote program can repeat is
//! edge-triggered: once a [`Notice`] of that kind was sent, no other follows until the UI took it
//! ([`crate::Session::take_damage`], [`crate::Session::take_title`], [`crate::Session::take_bell`],
//! [`crate::Session::take_clipboard_request`], [`crate::Session::take_cwd`], [`crate::alerts::AlertSlot::take`]). What they carry (title, clipboard text,
//! working directory) lives in latest-only slots, not in a queue. So however fast a program floods output, titles or
//! bells, at most one notice of each kind is in flight.
//!
//! On the UI side a [`NoticeInbox`] folds whatever arrives into one bit per kind and wakes the waiting task once, on
//! its empty → non-empty edge. Nothing on this path grows with what the remote sends: the inbox is one byte and one
//! waker, and it allocates nothing.

use std::future::Future;
use std::pin::Pin;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::task::{Context, Poll, Waker};
use std::time::Instant;

/// Notifications from the session's I/O thread. Delivered through the callback given to [`crate::Session::spawn`];
/// the callback must be cheap and non-blocking (it runs on the I/O thread). See the module docs: the callback runs at
/// most once per kind until the UI takes that kind (`Exited` is sent as it happens, a few times per session at most).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Notice {
    /// New output arrived; the UI should redraw. Not sent again until the UI took it with
    /// [`crate::Session::take_damage`] (right before it reads the screen for a frame), so a tab that isn't drawn wakes
    /// the UI once, not per chunk, and a drawn one at most once per frame.
    Damage,
    /// The window title changed (OSC 0/2, or a reset); read the latest with [`crate::Session::take_title`].
    /// Intermediate titles of a burst are dropped.
    Title,
    /// A remote program asked to set the clipboard (OSC 52); read it with
    /// [`crate::Session::take_clipboard_request`]. Its own notice, not tied to drawing: a tab that isn't shown still
    /// has its request judged when it arrives.
    Clipboard,
    /// The shell reported a new working directory with OSC 7; read it with [`crate::Session::take_cwd`] (validated:
    /// see [`crate::parse_osc7`]). Reports are coalesced: at most one of these is pending until it is taken. The host
    /// is what the shell claims; whoever acts on it must check it against the bound host ([`crate::same_host`]). PTY
    /// sessions on Unix only.
    Cwd,
    /// BEL; coalesced until [`crate::Session::take_bell`].
    Bell,
    /// A long command ended, a program sent a message for the user, or the first output came since "tell me when it goes
    /// quiet" was armed (TERM-145); coalesced until [`crate::alerts::AlertSlot::take`].
    Alert,
    /// The child exited (or the PTY closed); for a stream backend, the stream ended or failed to open
    /// ([`crate::Session::exit_reason`] says why). Never held back by another pending notice, never dropped.
    Exited,
}

impl Notice {
    /// Every kind.
    pub const ALL: [Notice; 7] = [
        Notice::Damage,
        Notice::Title,
        Notice::Clipboard,
        Notice::Cwd,
        Notice::Bell,
        Notice::Alert,
        Notice::Exited,
    ];

    fn bit(self) -> u8 {
        match self {
            Notice::Damage => 1,
            Notice::Title => 1 << 1,
            Notice::Clipboard => 1 << 2,
            Notice::Cwd => 1 << 3,
            Notice::Bell => 1 << 4,
            Notice::Exited => 1 << 5,
            Notice::Alert => 1 << 6,
        }
    }
}

/// Longest window title kept, in characters: a remote program can't make the UI carry megabytes of title.
pub const MAX_TITLE_CHARS: usize = 256;

/// Cuts `t` to [`MAX_TITLE_CHARS`] characters.
pub(crate) fn clip_title(mut t: String) -> String {
    if let Some((i, _)) = t.char_indices().nth(MAX_TITLE_CHARS) {
        t.truncate(i);
    }
    t
}

/// A remote program's OSC 52 clipboard write, held for the UI to judge ([`crate::Session::take_clipboard_request`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipboardRequest {
    pub text: String,
    /// When the terminal received it, so the UI can check that it came right after typing, not before it and not
    /// long after.
    pub at: Instant,
}

/// Edge flags and latest-only slots behind the [`Notice`]s. Writers (the I/O thread) fill the slot, then raise the
/// flag, and send a notice only on its false → true edge; readers (the UI) lower the flag first, then take the slot.
/// So an update that races a take is never lost: either the take sees it, or its raise sends a new notice.
#[derive(Default)]
pub(crate) struct Pending {
    pub(crate) damage: AtomicBool,
    /// Batches of output parsed; grows with every one, unlike the edge flags.
    pub(crate) outputs: AtomicU64,
    pub(crate) title: AtomicBool,
    pub(crate) title_text: Mutex<Option<String>>,
    pub(crate) bell: AtomicBool,
    pub(crate) clipboard: AtomicBool,
    pub(crate) clipboard_request: Mutex<Option<ClipboardRequest>>,
}

impl Pending {
    /// Sets `flag`; true on the false → true edge (send the notice).
    pub(crate) fn raise(flag: &AtomicBool) -> bool {
        !flag.swap(true, Ordering::AcqRel)
    }

    /// Clears `flag`; whether it was set.
    pub(crate) fn lower(flag: &AtomicBool) -> bool {
        flag.swap(false, Ordering::AcqRel)
    }

    /// Fills `slot` (the latest wins), then raises `flag`; true on its edge.
    pub(crate) fn put<T>(slot: &Mutex<Option<T>>, flag: &AtomicBool, value: T) -> bool {
        *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(value);
        Pending::raise(flag)
    }

    /// Lowers `flag`, then takes `slot`.
    pub(crate) fn take<T>(slot: &Mutex<Option<T>>, flag: &AtomicBool) -> Option<T> {
        Pending::lower(flag);
        slot.lock().unwrap_or_else(|e| e.into_inner()).take()
    }
}

/// Kinds of [`Notice`] taken from a [`NoticeInbox`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NoticeSet(u8);

impl NoticeSet {
    pub fn contains(self, n: Notice) -> bool {
        self.0 & n.bit() != 0
    }

    pub fn is_empty(self) -> bool {
        self.0 == 0
    }
}

/// The UI's end of the notice path: one bit per [`Notice`] kind and the waker of the one task that waits for them.
/// However many notices are posted before that task runs, it holds at most one of each and wakes the task once. No
/// queue, no allocation; a posted kind stays until it is taken, so an exit can't be lost behind a flood.
///
/// The session's callback posts ([`NoticeInbox::post`], any thread); one UI task loops on [`NoticeInbox::recv`].
///
/// ```
/// use myxterm_terminal::{Notice, NoticeInbox};
/// let inbox = NoticeInbox::default();
/// inbox.post(Notice::Damage);
/// inbox.post(Notice::Damage);
/// inbox.post(Notice::Exited);
/// let got = inbox.take();
/// assert!(got.contains(Notice::Damage) && got.contains(Notice::Exited) && !got.contains(Notice::Title));
/// assert!(inbox.take().is_empty());
/// ```
#[derive(Debug, Default)]
pub struct NoticeInbox {
    bits: AtomicU8,
    /// The waiting task. Locked by the poster only on the empty → non-empty edge, by the task only when it is about
    /// to wait; never while waking.
    waker: Mutex<Option<Waker>>,
}

impl NoticeInbox {
    /// Records `n` and, if the inbox was empty, wakes the waiting task. Cheap and non-blocking: fit for the
    /// session's notice callback.
    pub fn post(&self, n: Notice) {
        if self.bits.fetch_or(n.bit(), Ordering::AcqRel) != 0 {
            // Not empty: whoever made it non-empty wakes the task, and that take will see this kind too.
            return;
        }
        let waker = self.waker.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(w) = waker {
            w.wake();
        }
    }

    /// Everything posted since the last take; empties the inbox.
    pub fn take(&self) -> NoticeSet {
        NoticeSet(self.bits.swap(0, Ordering::AcqRel))
    }

    /// Waits until something was posted, then takes it all. For one task at a time (a second waiter would replace
    /// the first one's waker).
    pub fn recv(&self) -> Recv<'_> {
        Recv(self)
    }
}

/// Future of [`NoticeInbox::recv`].
#[derive(Debug)]
#[must_use = "futures do nothing unless awaited"]
pub struct Recv<'a>(&'a NoticeInbox);

impl Future for Recv<'_> {
    type Output = NoticeSet;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<NoticeSet> {
        let inbox = self.0;
        let got = inbox.take();
        if !got.is_empty() {
            return Poll::Ready(got);
        }
        {
            let mut slot = inbox.waker.lock().unwrap_or_else(|e| e.into_inner());
            if !slot.as_ref().is_some_and(|w| w.will_wake(cx.waker())) {
                *slot = Some(cx.waker().clone());
            }
        }
        // Look again now that the waker is in place: a post between the first look and the registration found no
        // waker to wake. (A post after this look finds it.)
        let got = inbox.take();
        if got.is_empty() {
            Poll::Pending
        } else {
            Poll::Ready(got)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::AtomicUsize;
    use std::task::Wake;

    /// Counts wake-ups and unparks the thread that waits.
    struct CountingWaker {
        wakes: AtomicUsize,
        thread: std::thread::Thread,
    }

    impl Wake for CountingWaker {
        fn wake(self: Arc<Self>) {
            self.wakes.fetch_add(1, Ordering::SeqCst);
            self.thread.unpark();
        }
    }

    fn counting_waker() -> (Arc<CountingWaker>, Waker) {
        let w = Arc::new(CountingWaker {
            wakes: AtomicUsize::new(0),
            thread: std::thread::current(),
        });
        (w.clone(), Waker::from(w))
    }

    fn poll(inbox: &NoticeInbox, waker: &Waker) -> Poll<NoticeSet> {
        let mut recv = inbox.recv();
        Pin::new(&mut recv).poll(&mut Context::from_waker(waker))
    }

    #[test]
    fn bits_are_distinct() {
        let mut seen = 0u8;
        for n in Notice::ALL {
            assert_eq!(seen & n.bit(), 0, "{n:?}");
            seen |= n.bit();
        }
    }

    #[test]
    fn many_posts_are_one_wake_and_one_of_each_kind() {
        let inbox = NoticeInbox::default();
        let (count, waker) = counting_waker();
        assert_eq!(poll(&inbox, &waker), Poll::Pending);
        for i in 0..100_000 {
            inbox.post(Notice::ALL[i % Notice::ALL.len()]);
        }
        assert_eq!(count.wakes.load(Ordering::SeqCst), 1, "one wake for 100k");
        let Poll::Ready(got) = poll(&inbox, &waker) else {
            panic!("ready after a post");
        };
        for n in Notice::ALL {
            assert!(got.contains(n), "{n:?}");
        }
        assert!(inbox.take().is_empty(), "taken");
        // Waiting again, the next post wakes again.
        assert_eq!(poll(&inbox, &waker), Poll::Pending);
        inbox.post(Notice::Exited);
        assert_eq!(count.wakes.load(Ordering::SeqCst), 2);
        assert_eq!(
            poll(&inbox, &waker).map(|s| s.contains(Notice::Exited)),
            Poll::Ready(true)
        );
    }

    #[test]
    fn a_post_before_the_first_poll_is_ready_at_once() {
        let inbox = NoticeInbox::default();
        let (count, waker) = counting_waker();
        inbox.post(Notice::Title);
        assert_eq!(
            poll(&inbox, &waker).map(|s| s.contains(Notice::Title)),
            Poll::Ready(true)
        );
        assert_eq!(count.wakes.load(Ordering::SeqCst), 0, "nobody was waiting");
    }

    /// A poster thread floods while this thread waits like an executor would (park until woken, then poll): the
    /// waiter never sleeps through a post, and the exit posted last is seen.
    #[test]
    fn nothing_is_lost_and_no_wake_is_missed_under_contention() {
        for _ in 0..20 {
            let inbox = Arc::new(NoticeInbox::default());
            let (count, waker) = counting_waker();
            const POSTS: usize = 200_000;
            let poster = {
                let inbox = inbox.clone();
                std::thread::spawn(move || {
                    for i in 0..POSTS {
                        inbox.post(if i % 7 == 0 {
                            Notice::Title
                        } else {
                            Notice::Damage
                        });
                    }
                    inbox.post(Notice::Exited);
                })
            };
            let deadline = Instant::now() + std::time::Duration::from_secs(30);
            let mut takes = 0usize;
            loop {
                let woken = count.wakes.load(Ordering::SeqCst);
                match poll(&inbox, &waker) {
                    Poll::Ready(got) => {
                        takes += 1;
                        if got.contains(Notice::Exited) {
                            break;
                        }
                    }
                    // Like an executor: sleep until woken. A missed wake-up would leave something posted and this
                    // thread asleep; after 5 s that is a failure.
                    Poll::Pending => {
                        let parked = Instant::now();
                        while count.wakes.load(Ordering::SeqCst) == woken {
                            std::thread::park_timeout(std::time::Duration::from_millis(100));
                            if parked.elapsed() > std::time::Duration::from_secs(5) {
                                assert!(
                                    inbox.take().is_empty(),
                                    "posted, but the waiter wasn't woken"
                                );
                                break;
                            }
                        }
                    }
                }
                assert!(Instant::now() < deadline, "the exit never arrived");
            }
            poster.join().expect("poster");
            let wakes = count.wakes.load(Ordering::SeqCst);
            assert!(wakes <= takes + 1, "{wakes} wakes for {takes} takes");
        }
    }

    #[test]
    fn a_slot_keeps_the_latest_and_notifies_once_until_taken() {
        let p = Pending::default();
        assert!(Pending::put(&p.title_text, &p.title, "a".to_string()));
        assert!(
            !Pending::put(&p.title_text, &p.title, "b".to_string()),
            "no second notice"
        );
        assert_eq!(Pending::take(&p.title_text, &p.title).as_deref(), Some("b"));
        assert!(
            Pending::put(&p.title_text, &p.title, "c".to_string()),
            "taken: notifies again"
        );
        assert_eq!(Pending::take(&p.title_text, &p.title).as_deref(), Some("c"));
        assert_eq!(Pending::take(&p.title_text, &p.title), None);
    }

    #[test]
    fn titles_are_clipped_on_a_char_boundary() {
        assert_eq!(clip_title("short".into()), "short");
        let clipped = clip_title("é".repeat(MAX_TITLE_CHARS + 10));
        assert_eq!(clipped.chars().count(), MAX_TITLE_CHARS);
    }
}
