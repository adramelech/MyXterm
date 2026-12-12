//! A memory ceiling for a whole helper process (RDP_TLS_GFX_R1 B-1, VNC engine gate M5).
//!
//! One helper serves one tab, so a hostile or broken server can only hurt that tab, but on a 16 GB machine with many
//! tabs a gigabyte per helper is an availability problem. So each helper process gets a ceiling:
//!
//! - the global allocator counts every live byte; an allocation that would pass the hard limit is refused, which
//!   aborts the helper (Rust's allocation-failure handler) and the app shows that the engine stopped;
//! - the session loop checks the high-water mark ([`Budget::peak`]) after every server message against its own soft
//!   limit and ends the session with a clear message first, which is what normally happens.
//!
//! The limit is given to the constructor, so it is in force from the process's first allocation:
//!
//! ```ignore
//! #[global_allocator]
//! static ALLOC: myxterm_alloc_cap::Capped = myxterm_alloc_cap::Capped::new(768 << 20);
//! ```
//!
//! The only `unsafe` in the helpers: the `GlobalAlloc` impl, which forwards to the system allocator unchanged.
//! Helpers turn core dumps off before they read anything (`myxterm-helper`), because an abort here is a designed exit.

#![allow(unsafe_code)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};

/// Live and peak byte counts with a limit. Each [`Capped`] allocator has one; tests make their own.
pub struct Budget {
    in_use: AtomicUsize,
    peak: AtomicUsize,
    limit: AtomicUsize,
    refused: AtomicBool,
}

impl Budget {
    /// A budget that refuses to go past `limit` bytes.
    pub const fn new(limit: usize) -> Budget {
        Budget {
            in_use: AtomicUsize::new(0),
            peak: AtomicUsize::new(0),
            limit: AtomicUsize::new(limit),
            refused: AtomicBool::new(false),
        }
    }

    /// Lowers the limit (a raise is ignored: the ceiling a helper starts with is the most it ever gets).
    pub fn lower_limit(&self, bytes: usize) {
        self.limit.fetch_min(bytes, Relaxed);
    }

    /// The current limit.
    pub fn limit(&self) -> usize {
        self.limit.load(Relaxed)
    }

    /// Takes `n` bytes from the budget; `false` (nothing taken) when that would pass the limit.
    pub fn reserve(&self, n: usize) -> bool {
        let now = self.in_use.fetch_add(n, Relaxed).saturating_add(n);
        if now > self.limit.load(Relaxed) {
            self.in_use.fetch_sub(n, Relaxed);
            self.refused.store(true, Relaxed);
            return false;
        }
        self.peak.fetch_max(now, Relaxed);
        true
    }

    /// Gives `n` bytes back.
    pub fn release(&self, n: usize) {
        self.in_use.fetch_sub(n, Relaxed);
    }

    /// Bytes live now.
    pub fn in_use(&self) -> usize {
        self.in_use.load(Relaxed)
    }

    /// The most bytes that were ever live at once.
    pub fn peak(&self) -> usize {
        self.peak.load(Relaxed)
    }

    /// Whether a reservation was ever refused.
    pub fn refused(&self) -> bool {
        self.refused.load(Relaxed)
    }
}

/// The system allocator, counted against its own [`Budget`].
pub struct Capped {
    budget: Budget,
}

impl Capped {
    /// An allocator whose process may hold at most `hard_limit` bytes.
    pub const fn new(hard_limit: usize) -> Capped {
        Capped {
            budget: Budget::new(hard_limit),
        }
    }

    pub fn budget(&self) -> &Budget {
        &self.budget
    }
}

// SAFETY: every method forwards to `System` with the caller's arguments unchanged, and returns null (which the
// `GlobalAlloc` contract allows) only without having allocated. The counters are plain atomics.
unsafe impl GlobalAlloc for Capped {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if !self.budget.reserve(layout.size()) {
            return std::ptr::null_mut();
        }
        // SAFETY: forwarded unchanged (the caller upholds `alloc`'s contract).
        let p = unsafe { System.alloc(layout) };
        if p.is_null() {
            self.budget.release(layout.size());
        }
        p
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        if !self.budget.reserve(layout.size()) {
            return std::ptr::null_mut();
        }
        // SAFETY: forwarded unchanged.
        let p = unsafe { System.alloc_zeroed(layout) };
        if p.is_null() {
            self.budget.release(layout.size());
        }
        p
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: forwarded unchanged (`ptr` came from this allocator with `layout`).
        unsafe { System.dealloc(ptr, layout) };
        self.budget.release(layout.size());
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let old = layout.size();
        if new_size > old && !self.budget.reserve(new_size - old) {
            return std::ptr::null_mut();
        }
        // SAFETY: forwarded unchanged.
        let p = unsafe { System.realloc(ptr, layout, new_size) };
        if p.is_null() {
            if new_size > old {
                self.budget.release(new_size - old);
            }
        } else if new_size < old {
            self.budget.release(old - new_size);
        }
        p
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_budget_refuses_past_its_limit_and_keeps_the_peak() {
        let b = Budget::new(100);
        assert!(b.reserve(60));
        assert!(b.reserve(40));
        assert!(!b.reserve(1), "101 > 100");
        assert_eq!(b.in_use(), 100, "a refused reservation takes nothing");
        assert!(b.refused());
        b.release(70);
        assert!(b.reserve(50));
        assert_eq!(b.in_use(), 80);
        assert_eq!(b.peak(), 100);
        // A huge request can't wrap the counter around into "fits".
        assert!(!b.reserve(usize::MAX));
        assert_eq!(b.in_use(), 80);
    }

    #[test]
    fn the_limit_can_only_go_down() {
        let b = Budget::new(100);
        b.lower_limit(50);
        assert_eq!(b.limit(), 50);
        b.lower_limit(200);
        assert_eq!(b.limit(), 50);
        assert!(!b.reserve(51));
    }
}
