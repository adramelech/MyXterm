//! Who may start a program now: ordinary starts side by side, the caged X server's start alone. No wait in here is
//! without an end, whatever hangs: an ordinary start that never returns costs the X server its start, and an X server's
//! start that never returns costs the others [`HURRY`], once.

use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// How long an ordinary start stands back for an X server that waits for its moment. Without it a steady flow of starts
/// would never leave a gap; with no end to it one hanging start would hold up all others through the X server's wait.
pub const STAND_BACK: Duration = Duration::from_millis(200);
/// How long an ordinary start waits for an X server's start that is going on. After that it takes the X server's handles
/// out of reach ([`Turns::alone`]'s `reach`) and goes.
pub const HURRY: Duration = Duration::from_secs(2);

/// Makes the X server's two handles inheritable (`true`) or not (`false`).
type Reach = Box<dyn Fn(bool) + Send>;

struct State {
    ordinary: usize,
    waiting: usize,
    /// The X server's start that is going on: what opens and closes its handles. `None` in it: somebody
    /// closed them.
    alone: Option<Option<Reach>>,
}

pub struct Turns {
    state: Mutex<State>,
    changed: Condvar,
}

/// The X server's start didn't get its moment: an ordinary start has been going on for the whole wait.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Busy;

impl Turns {
    pub const fn new() -> Turns {
        Turns {
            state: Mutex::new(State {
                ordinary: 0,
                waiting: 0,
                alone: None,
            }),
            changed: Condvar::new(),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// An ordinary start.
    pub fn beside<T>(&self, f: impl FnOnce() -> T) -> T {
        let come = Instant::now();
        let mut s = self.state();
        loop {
            let until = match &s.alone {
                Some(Some(_)) => come + HURRY,
                _ if s.waiting > 0 => come + STAND_BACK,
                _ => break,
            };
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                if let Some(reach) = &mut s.alone
                    && let Some(reach) = reach.take()
                {
                    reach(false);
                    self.changed.notify_all();
                }
                break;
            }
            s = self
                .changed
                .wait_timeout(s, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        s.ordinary += 1;
        drop(s);
        let _done = Done(self, |s| s.ordinary -= 1);
        f()
    }

    /// The X server's start: `f` runs while no other start does, after at most `wait`. `reach(true)` makes what `f` hands
    /// on inheritable, just before `f`; `reach(false)` takes it back, once: after `f`, or earlier when others can't wait
    /// any longer. The `bool` says that this happened: then `f`'s program may have been left without its handles. Both
    /// run under the lock, so they can't come in the wrong order.
    pub fn alone<T>(
        &self,
        wait: Duration,
        reach: impl Fn(bool) + Send + 'static,
        f: impl FnOnce() -> T,
    ) -> Result<(T, bool), Busy> {
        let end = Instant::now() + wait;
        let mut s = self.state();
        s.waiting += 1;
        while s.ordinary > 0 || s.alone.is_some() {
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                s.waiting -= 1;
                self.changed.notify_all();
                return Err(Busy);
            }
            s = self
                .changed
                .wait_timeout(s, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        s.waiting -= 1;
        reach(true);
        s.alone = Some(Some(Box::new(reach)));
        drop(s);
        let done = Done(self, |s| {
            if let Some(Some(reach)) = s.alone.take() {
                reach(false);
            }
        });
        let r = f();
        let cut = matches!(self.state().alone, Some(None));
        drop(done);
        Ok((r, cut))
    }
}

/// Ends a turn, a panic included.
struct Done<'a>(&'a Turns, fn(&mut State));

impl Drop for Done<'_> {
    fn drop(&mut self) {
        (self.1)(&mut self.0.state());
        self.0.changed.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::SeqCst};
    use std::sync::mpsc::channel;
    use std::thread::{scope, sleep};

    const MS: fn(u64) -> Duration = Duration::from_millis;

    #[test]
    fn the_x_server_starts_alone_and_the_others_side_by_side() {
        let t = Turns::new();
        let (ordinary, alone, most) =
            (AtomicU32::new(0), AtomicBool::new(false), AtomicU32::new(0));
        let over = AtomicBool::new(false);
        scope(|s| {
            for _ in 0..8 {
                s.spawn(|| {
                    while !over.load(SeqCst) {
                        t.beside(|| {
                            most.fetch_max(ordinary.fetch_add(1, SeqCst) + 1, SeqCst);
                            assert!(!alone.load(SeqCst));
                            sleep(MS(5));
                            assert!(!alone.load(SeqCst));
                            ordinary.fetch_sub(1, SeqCst);
                        });
                    }
                });
            }
            // Never starved, although some ordinary start is always going on.
            let got = (0..20).all(|_| {
                let r = t.alone(
                    Duration::from_secs(5),
                    |_| {},
                    || {
                        alone.store(true, SeqCst);
                        assert_eq!(ordinary.load(SeqCst), 0);
                        sleep(MS(1));
                        assert_eq!(ordinary.load(SeqCst), 0);
                        alone.store(false, SeqCst);
                    },
                );
                r == Ok(((), false))
            });
            over.store(true, SeqCst); // before a panic, so that the threads end
            assert!(got);
        });
        assert!(most.load(SeqCst) > 1, "side by side");
    }

    #[test]
    fn a_hanging_start_costs_the_x_server_its_start_and_nobody_else_anything() {
        let t = Arc::new(Turns::new());
        let (inside, is_in) = channel();
        let (go, wait) = channel::<()>();
        let t2 = t.clone();
        let hung = std::thread::spawn(move || {
            t2.beside(|| {
                inside.send(()).unwrap();
                let _ = wait.recv();
            })
        });
        is_in.recv().unwrap();
        let t2 = t.clone();
        let x = std::thread::spawn(move || {
            let come = Instant::now();
            let r = t2.alone(
                MS(1500),
                |_| panic!("nothing was opened"),
                || panic!("not alone"),
            );
            (r.map(|((), _)| ()), come.elapsed())
        });
        while t.state().waiting == 0 {
            sleep(MS(1));
        }
        // Eight others while the X server waits: each stands back once, none waits for the hanging one.
        let come = Instant::now();
        scope(|s| (0..8).for_each(|_| drop(s.spawn(|| t.beside(|| ())))));
        assert!(come.elapsed() < MS(1000), "{:?}", come.elapsed());
        let (r, took) = x.join().unwrap();
        assert_eq!(r, Err(Busy));
        assert!((MS(1500)..MS(3500)).contains(&took), "{took:?}");
        // Nobody waits any more, so nobody stands back.
        let come = Instant::now();
        t.beside(|| ());
        assert!(come.elapsed() < MS(100), "{:?}", come.elapsed());
        go.send(()).unwrap();
        hung.join().unwrap();
        assert_eq!(t.alone(MS(100), |_| {}, || 7), Ok((7, false)));
    }

    #[test]
    fn a_hanging_start_of_the_x_server_loses_its_handles_before_anybody_goes_on() {
        let t = Arc::new(Turns::new());
        let open = Arc::new(AtomicU32::new(0));
        let (inside, is_in) = channel();
        let (go, wait) = channel::<()>();
        let (t2, o) = (t.clone(), open.clone());
        let x = std::thread::spawn(move || {
            let reach =
                move |on: bool| assert_eq!(o.swap(on.into(), SeqCst), u32::from(!on), "once each");
            t2.alone(MS(100), reach, || {
                inside.send(()).unwrap();
                let _ = wait.recv();
            })
        });
        is_in.recv().unwrap();
        let come = Instant::now();
        assert_eq!(
            t.beside(|| open.load(SeqCst)),
            0,
            "not inheritable any more"
        );
        assert!((HURRY..HURRY + MS(1500)).contains(&come.elapsed()));
        // Only the first one waited.
        let come = Instant::now();
        t.beside(|| ());
        assert!(come.elapsed() < MS(100));
        go.send(()).unwrap();
        assert_eq!(x.join().unwrap(), Ok(((), true)), "and it is told");
        assert_eq!(open.load(SeqCst), 0);
    }

    #[test]
    fn a_panic_in_a_start_ends_its_turn() {
        let t = Arc::new(Turns::new());
        let closed = Arc::new(AtomicU32::new(9));
        let t2 = t.clone();
        assert!(
            std::thread::spawn(move || t2.beside(|| panic!("a start that fails")))
                .join()
                .is_err()
        );
        let (t2, c) = (t.clone(), closed.clone());
        let reach = move |on: bool| c.store(on.into(), SeqCst);
        let r = std::thread::spawn(move || {
            t2.alone(MS(100), reach, || panic!("too")).map(|((), _)| ())
        });
        assert!(r.join().is_err());
        assert_eq!(closed.load(SeqCst), 0);
        assert_eq!(t.alone(MS(0), |_| {}, || 1), Ok((1, false)));
    }
}
