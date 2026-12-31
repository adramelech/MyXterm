//! One speed limit for the transfers of all connections together (XFER-001).
//!
//! Whoever has moved some bytes waits until they are paid for ([`Limiter::paid`]). No timer runs without a limit or
//! without a transfer. A new limit counts at once, also for what is waiting.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tokio::time::Instant;

/// Time that passed unused counts for so long: a timer that rings a little late costs no speed.
const CREDIT: Duration = Duration::from_millis(100);
/// Up to this limit a file is read from the server without reading ahead: what was asked for ahead arrives at full
/// speed, up to 16 MiB for each of two files. Above it that is under 6 % of a minute.
const ONE_AHEAD: u64 = 10 << 20;
/// An upload is read in pieces of so much time.
const PIECES_A_SECOND: u64 = 5;
const SMALLEST: usize = 4 * 1024;

/// Bytes a second for all transfers that share it, in both directions together. 0: no limit.
#[derive(Debug)]
pub struct Limiter {
    rate: AtomicU64,
    /// When the bytes moved so far are paid for.
    free: Mutex<Option<Instant>>,
    changed: tokio::sync::Notify,
}

impl Limiter {
    pub fn new(rate: u64) -> Limiter {
        Limiter {
            rate: AtomicU64::new(rate),
            free: Mutex::new(None),
            changed: tokio::sync::Notify::new(),
        }
    }

    pub fn rate(&self) -> u64 {
        self.rate.load(Ordering::Relaxed)
    }

    /// The new limit counts from now on; what is waiting under the old one goes on.
    pub fn set(&self, rate: u64) {
        let Ok(mut free) = self.free.lock() else {
            return;
        };
        // Under the lock, as in `paid`: nobody writes a debt at the old rate after this.
        if self.rate.swap(rate, Ordering::Relaxed) != rate {
            *free = None;
            drop(free);
            self.changed.notify_waiters();
        }
    }

    /// How many bytes to read at once of a local file, at most `most`.
    pub(crate) fn piece(&self, most: usize) -> usize {
        match self.rate() {
            0 => most,
            rate => usize::try_from(rate / PIECES_A_SECOND)
                .unwrap_or(most)
                .clamp(SMALLEST.min(most), most),
        }
    }

    /// Nothing may be read ahead: the limit would only show much later.
    pub(crate) fn one_ahead(&self) -> bool {
        (1..=ONE_AHEAD).contains(&self.rate())
    }

    /// Waits until `bytes`, which were just moved, are paid for.
    pub(crate) async fn paid(&self, bytes: usize) {
        let changed = self.changed.notified();
        tokio::pin!(changed);
        // Registered before the look: a change between the two isn't missed.
        changed.as_mut().enable();
        if self.rate() == 0 {
            return;
        }
        let until = {
            let Ok(mut free) = self.free.lock() else {
                return;
            };
            let rate = self.rate();
            if rate == 0 {
                return;
            }
            let now = Instant::now();
            let from = now.checked_sub(CREDIT).unwrap_or(now);
            let from = free.map_or(now, |f| f.max(from));
            let until = from + Duration::from_secs_f64(bytes as f64 / rate as f64);
            *free = Some(until);
            until
        };
        tokio::select! {
            () = tokio::time::sleep_until(until) => {}
            () = changed => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn run(f: impl Future<Output = ()>) {
        (tokio::runtime::Builder::new_current_thread().enable_time())
            .start_paused(true)
            .build()
            .expect("runtime")
            .block_on(f);
    }

    /// Acceptance 2: over a minute, at most 5 % more than the limit, also with several transfers.
    #[test]
    fn all_together_stay_at_the_limit() {
        run(async {
            let l = Arc::new(Limiter::new(1 << 20));
            let moved = Arc::new(AtomicU64::new(0));
            let begun = Instant::now();
            let tasks: Vec<_> = [256 * 1024, 100_000, 7]
                .into_iter()
                .map(|piece| {
                    let (l, moved) = (l.clone(), moved.clone());
                    tokio::spawn(async move {
                        while begun.elapsed() < Duration::from_secs(60) {
                            moved.fetch_add(piece as u64, Ordering::Relaxed);
                            l.paid(piece).await;
                        }
                    })
                })
                .collect();
            for t in tasks {
                t.await.expect("ends");
            }
            let rate = moved.load(Ordering::Relaxed) as f64 / 60.0 / f64::from(1 << 20);
            assert!((0.95..=1.05).contains(&rate), "{rate}");
        });
    }

    #[test]
    fn a_new_limit_counts_at_once_and_none_costs_nothing() {
        run(async {
            let l = Arc::new(Limiter::new(1000));
            let waits = tokio::spawn({
                let l = l.clone();
                async move { l.paid(1_000_000).await }
            });
            tokio::time::sleep(Duration::from_secs(1)).await;
            assert!(!waits.is_finished());
            let now = Instant::now();
            l.set(0);
            waits.await.expect("ends");
            l.paid(usize::MAX).await;
            assert_eq!(now.elapsed(), Duration::ZERO);
            // The debt of the old limit is gone too.
            l.set(1000);
            l.paid(1000).await;
            assert!(now.elapsed() <= Duration::from_secs(1));
        });
    }

    #[test]
    fn pieces_and_reading_ahead_follow_the_limit() {
        let l = Limiter::new(0);
        assert_eq!((l.piece(256 << 10), l.one_ahead()), (256 << 10, false));
        l.set(100_000);
        assert_eq!((l.piece(256 << 10), l.one_ahead()), (20_000, true));
        l.set(10);
        assert_eq!(l.piece(256 << 10), SMALLEST);
        l.set(100 << 20);
        assert_eq!((l.piece(256 << 10), l.one_ahead()), (256 << 10, false));
    }
}
