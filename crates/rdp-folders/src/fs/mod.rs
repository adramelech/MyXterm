//! File access that starts at the shared folder's open handle, one implementation per system. No function here takes a path
//! of this computer; `names` are components that passed [`crate::names::split`].

use myxterm_rdp::folders::{Entry, Meta, Status};

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub use unix::Folder;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::Folder;

/// Windows' attribute bits this crate sets itself.
pub const READ_ONLY: u32 = 0x1;
pub const HIDDEN: u32 = 0x2;
pub const DIRECTORY: u32 = 0x10;
pub const NORMAL: u32 = 0x80;
/// The file's bytes aren't on this computer: Windows' "offline" and "recall on data access", which keep Explorer from
/// reading it for a preview.
pub const CLOUD: u32 = 0x1000 | 0x40_0000;

/// Space the server can never fill: growing a file stops there with "disk full".
pub const RESERVE: u64 = 1 << 30;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Any,
    File,
    Folder,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Make {
    /// Only what is there.
    Open,
    /// Only something new.
    New,
    OpenOrNew,
}

/// What an open wants: everything of the server's bits that can reach the file system.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Want {
    pub kind: Kind,
    pub make: Make,
    pub write: bool,
    pub delete: bool,
    pub times: bool,
    /// An existing file is emptied.
    pub empty: bool,
}

/// One shared folder. Errors are what the server is told.
pub trait Fs: Send + 'static {
    /// An open file or folder.
    type Node: Send;
    type Listing: Send;

    /// `true`: it is new. Follows no link; only ordinary files and folders on the shared folder's own file system.
    fn open(&self, names: &[String], want: Want) -> Result<(Self::Node, bool), Status>;
    fn meta(&self, node: &Self::Node) -> Result<Meta, Status>;
    /// Tells one file from another while both are open.
    fn id(&self, node: &Self::Node) -> Result<(u64, u64), Status>;
    /// 0: the end of the file.
    fn read(&self, node: &Self::Node, offset: u64, buf: &mut [u8]) -> Result<usize, Status>;
    /// All or an error; growing leaves [`RESERVE`] free.
    fn write(&self, node: &Self::Node, offset: u64, data: &[u8]) -> Result<(), Status>;
    fn set_end(&self, node: &Self::Node, size: u64) -> Result<(), Status>;
    /// 0: leave it.
    fn set_times(
        &self,
        node: &Self::Node,
        created: i64,
        accessed: i64,
        written: i64,
    ) -> Result<(), Status>;
    fn flush(&self, node: &Self::Node) -> Result<(), Status>;
    /// "Came from another computer". Best effort.
    fn mark(&self, node: &Self::Node);
    fn list(&self, node: &Self::Node) -> Result<Self::Listing, Status>;
    /// The next entry the server may see. Checks `go_on` now and then: a folder can be huge.
    fn next(
        &self,
        node: &Self::Node,
        listing: &mut Self::Listing,
        go_on: &dyn Fn() -> Result<(), Status>,
    ) -> Result<Option<Entry>, Status>;
    /// One name in an open folder; `None`: not there, or nothing the server may see.
    fn look_up(&self, node: &Self::Node, name: &str) -> Result<Option<Entry>, Status>;
    /// Whether an open folder has nothing at all in it, unlisted entries included.
    fn is_empty(&self, node: &Self::Node) -> Result<bool, Status>;
    /// Deletes what `node` is, last seen as `names`: this file or nothing.
    fn delete(&self, node: &Self::Node, names: &[String]) -> Result<(), Status>;
    fn rename(
        &self,
        node: &Self::Node,
        from: &[String],
        to: &[String],
        replace: bool,
    ) -> Result<(), Status>;
    /// `(total, free)` bytes.
    fn volume(&self) -> Result<(u64, u64), Status>;
    /// Whether two names are one file here.
    fn same_name(a: &str, b: &str) -> bool;
}

/// Growing from `now` to `end` bytes when `free` are left.
pub(crate) fn room(now: u64, end: u64, free: u64) -> Result<(), Status> {
    if end > now && end - now > free.saturating_sub(RESERVE) {
        return Err(Status::DISK_FULL);
    }
    Ok(())
}

/// Writing `len` bytes that end at `end`, when `free` are left. Also inside the file's size: it may have holes, so a server
/// could make big empty files first and fill the disk without growing one.
pub(crate) fn room_to_write(now: u64, end: u64, len: u64, free: u64) -> Result<(), Status> {
    room(now, end, free)?;
    room(0, len, free)
}

/// 100 ns since 1601 from a Unix time.
#[cfg(any(unix, test))]
pub(crate) fn file_time(secs: i64, nanos: i64) -> i64 {
    secs.saturating_add(11_644_473_600)
        .saturating_mul(10_000_000)
        .saturating_add(nanos / 100)
        .max(0)
}

#[cfg(unix)]
pub(crate) fn unix_time(t: i64) -> (i64, i64) {
    let t = t - 11_644_473_600 * 10_000_000;
    (t.div_euclid(10_000_000), t.rem_euclid(10_000_000) * 100)
}

#[cfg(test)]
pub mod steps {
    //! A place in the middle of a system-call sequence where a test can change the folder.
    use std::cell::{Cell, RefCell};

    type Hook = Box<dyn FnMut(&str)>;
    thread_local!(static HOOK: RefCell<Option<Hook>> = const { RefCell::new(None) });

    pub fn set(f: Option<Hook>) {
        HOOK.with(|h| *h.borrow_mut() = f);
    }

    thread_local!(static FREE: Cell<Option<u64>> = const { Cell::new(None) });

    /// The free space this thread's folders see from now on.
    pub fn set_free(bytes: Option<u64>) {
        FREE.set(bytes);
    }

    pub fn free(real: u64) -> u64 {
        FREE.get().unwrap_or(real)
    }

    pub fn reached(what: &str) {
        HOOK.with(|h| {
            if let Some(f) = h.borrow_mut().as_mut() {
                f(what);
            }
        });
    }
}

#[cfg(not(test))]
pub(crate) mod steps {
    #[inline(always)]
    pub fn reached(_: &str) {}
    #[inline(always)]
    pub fn free(real: u64) -> u64 {
        real
    }
}

#[cfg(test)]
#[path = "tests.rs"]
mod links;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_and_room() {
        assert_eq!(file_time(0, 0), 116_444_736_000_000_000);
        assert_eq!(file_time(-20_000_000_000, 0), 0);
        #[cfg(unix)]
        for (s, n) in [(0, 0), (1_800_000_000, 123_456_700), (-5, 100)] {
            assert_eq!(unix_time(file_time(s, n)), (s, n));
        }
        assert!(room(10, 5, 0).is_ok(), "shrinking");
        assert!(room(0, 1, RESERVE).is_err());
        assert!(room(0, 1, RESERVE + 1).is_ok());
        assert!(room(0, u64::MAX, u64::MAX).is_err());
    }
}
