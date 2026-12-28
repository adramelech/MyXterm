//! How much memory a server uses, seen from outside, and word from the system when memory gets short. macOS has no limit that
//! the kernel would keep for all kinds of memory, and a server that a remote program has taken over would not keep one itself.

#![allow(unsafe_code)]

use std::ffi::{c_int, c_void};
use std::mem::MaybeUninit;
use std::sync::Once;

/// What the system counts for the process as "memory" in Activity Monitor. `None`: there is no such process of ours.
pub(super) fn used(pid: i32) -> Option<u64> {
    let mut info = MaybeUninit::<libc::rusage_info_v0>::zeroed();
    // SAFETY: flavour 0 fills exactly this structure of integers, for which zero is a valid value.
    let r = unsafe { libc::proc_pid_rusage(pid, libc::RUSAGE_INFO_V0, info.as_mut_ptr().cast()) };
    // SAFETY: zeroed above, so initialised in every case.
    (r == 0).then(|| unsafe { info.assume_init() }.ri_phys_footprint)
}

/// Whether this is the Intel MyXterm on Apple silicon.
pub(super) fn translated() -> bool {
    let (mut yes, mut size) = (0 as c_int, size_of::<c_int>());
    // SAFETY: the name ends with a zero, and the system writes at most `size` bytes into an integer of that size.
    let r = unsafe {
        libc::sysctlbyname(
            c"sysctl.proc_translated".as_ptr(),
            (&raw mut yes).cast(),
            &raw mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    // An Intel Mac doesn't know the name.
    r == 0 && yes == 1
}

/// What the server may have open: 64 programs and a few of its own. Set before the cage starts, so also for a server that
/// doesn't do as it should; it can't be raised again.
pub(super) const OPEN: u64 = 96;

pub(super) fn few_descriptors(c: &mut std::process::Command) {
    use rustix::process::{Resource, Rlimit, setrlimit};
    use std::os::unix::process::CommandExt as _;
    let few = || {
        let limit = Rlimit {
            current: Some(OPEN),
            maximum: Some(OPEN),
        };
        Ok(setrlimit(Resource::Nofile, limit)?)
    };
    // SAFETY: between fork and exec it makes one system call and allocates nothing.
    unsafe { c.pre_exec(few) };
}

#[repr(C)]
struct Opaque([u8; 0]);

unsafe extern "C" {
    static _dispatch_source_type_memorypressure: Opaque;
    fn dispatch_source_create(
        kind: *const Opaque,
        handle: usize,
        mask: usize,
        queue: *mut c_void,
    ) -> *mut c_void;
    fn dispatch_source_set_event_handler_f(
        source: *mut c_void,
        handler: extern "C" fn(*mut c_void),
    );
    fn dispatch_resume(object: *mut c_void);
}

const WARN: usize = 2;
const CRITICAL: usize = 4;

static F: std::sync::OnceLock<fn()> = std::sync::OnceLock::new();

extern "C" fn handler(_: *mut c_void) {
    if let Some(f) = F.get() {
        // A panic must not run into the system's code.
        let _ = std::panic::catch_unwind(f);
    }
}

/// The call that the system makes.
#[cfg(feature = "lab")]
pub(super) fn say_short() {
    handler(std::ptr::null_mut());
}

/// Runs `f` on a thread of the system each time it says that memory is short. Only the first call counts. Costs nothing
/// until then.
pub(super) fn when_short(f: fn()) {
    static ONCE: Once = Once::new();
    let _ = F.set(f);
    ONCE.call_once(|| {
        // SAFETY: the documented calls of libdispatch with a constant of its own; a null queue means the default one. The
        // source is never released, and its handler uses nothing but the two statics above.
        unsafe {
            let s = dispatch_source_create(
                &raw const _dispatch_source_type_memorypressure,
                0,
                WARN | CRITICAL,
                std::ptr::null_mut(),
            );
            if !s.is_null() {
                dispatch_source_set_event_handler_f(s, handler);
                dispatch_resume(s);
            }
        }
    });
}

const _: () = assert!(size_of::<c_int>() == size_of::<i32>());

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_memory_of_a_process_is_seen_from_outside() {
        let me = std::process::id() as i32;
        let before = used(me).unwrap();
        let block = std::hint::black_box(vec![1u8; 100 << 20]);
        let after = used(me).unwrap();
        assert!(after > before + (90 << 20), "{before} -> {after}");
        drop(block);
        let mut child = std::process::Command::new("/bin/sleep")
            .arg("9")
            .spawn()
            .unwrap();
        assert!(used(child.id() as i32).unwrap() > 0);
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!(used(child.id() as i32), None);
        when_short(|| {});
    }
}
