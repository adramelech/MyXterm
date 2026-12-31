//! The Windows console: Ctrl+C and UTF-8. Unsafe code of our own is here, in `files.rs` (one call) and in `start.rs` (one
//! call), nowhere else in `src/`.

#[cfg(windows)]
mod imp {
    use std::os::windows::io::AsRawHandle as _;
    use std::sync::atomic::{AtomicU32, Ordering};
    use windows_sys::Win32::System::Console::{
        CTRL_C_EVENT, GenerateConsoleCtrlEvent, GetConsoleOutputCP, GetConsoleProcessList,
        SetConsoleCtrlHandler, SetConsoleOutputCP,
    };
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject,
    };
    use windows_sys::core::BOOL;

    const UTF8: u32 = 65001;

    /// How many Ctrl+C of our own are on the way to us.
    static OURS: AtomicU32 = AtomicU32::new(0);

    /// Tells every process of the console of Ctrl+C once more.
    fn send_ctrl_c_again() {
        OURS.fetch_add(1, Ordering::SeqCst);
        // SAFETY: no pointers; 0 stands for all processes of this console.
        if unsafe { GenerateConsoleCtrlEvent(CTRL_C_EVENT, 0) } == 0 {
            OURS.fetch_sub(1, Ordering::SeqCst);
        }
    }

    /// Windows calls this on a thread of its own, in every process of the console.
    unsafe extern "system" fn on_control(event: u32) -> BOOL {
        if event != CTRL_C_EVENT {
            // Ctrl+Break, or the console closes: the default, the process ends.
            return 0;
        }
        let left = |n: u32| n.checked_sub(1);
        if OURS
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, left)
            .is_ok()
        {
            return 1;
        }
        let mut attached = [0; 256];
        // SAFETY: the list and its length belong together.
        let count = unsafe { GetConsoleProcessList(attached.as_mut_ptr(), 256) };
        // `None`, nobody knows: 0 is a failure (this process is always one of them), and when there are more than there is
        // room for, Windows has written none.
        let known = attached
            .get(..count as usize)
            .filter(|list| !list.is_empty());
        brush_core::interrupt::pressed(known);
        1
    }

    pub fn keep_shell_alive_on_ctrl_c() {
        let _ = brush_core::interrupt::SEND_AGAIN.set(send_ctrl_c_again);
        // SAFETY: a null handler with FALSE only clears the "ignore Ctrl+C" mark that a process may inherit, and
        // `on_control` has the signature Windows asks for, never unwinds and lives as long as the program.
        unsafe {
            SetConsoleCtrlHandler(None, 0);
            SetConsoleCtrlHandler(Some(on_control), 1);
        }
    }

    /// Leaves Ctrl+C to the program that this one has started and waits for.
    pub fn leave_ctrl_c_to_child() {
        unsafe extern "system" fn stay(event: u32) -> BOOL {
            i32::from(event == CTRL_C_EVENT)
        }
        // SAFETY: as above. A handler, unlike the "ignore" mark, isn't inherited: the child gets the key.
        unsafe { SetConsoleCtrlHandler(Some(stay), 1) };
    }

    /// Ends `child` when this process ends, however it ends (`timeout 5 awk …` ends only this one).
    pub fn end_with_us(child: &std::process::Child) {
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: the job has no name and no security attributes; `limits` is the structure that the class names, with
        // its size; the child's handle is open as long as `child`. The job's handle is left open on purpose: Windows
        // closes it with this process, and that ends the child. Without a job the child only lives longer.
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if !job.is_null() {
                SetInformationJobObject(
                    job,
                    JobObjectExtendedLimitInformation,
                    (&raw const limits).cast(),
                    size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                );
                AssignProcessToJobObject(job, child.as_raw_handle());
            }
        }
    }

    /// Shows UTF-8 from every program until it is dropped.
    pub struct Utf8Output(u32);

    impl Utf8Output {
        pub fn new() -> Self {
            // SAFETY: two calls without pointers; without a console they fail and change nothing.
            unsafe {
                let before = GetConsoleOutputCP();
                SetConsoleOutputCP(UTF8);
                Self(before)
            }
        }
    }

    impl Drop for Utf8Output {
        fn drop(&mut self) {
            if self.0 != 0 {
                // SAFETY: as above; the value came from GetConsoleOutputCP.
                unsafe { SetConsoleOutputCP(self.0) };
            }
        }
    }
}

#[cfg(not(windows))]
mod imp {
    pub fn keep_shell_alive_on_ctrl_c() {}

    pub fn leave_ctrl_c_to_child() {}

    pub fn end_with_us(_: &std::process::Child) {}

    pub struct Utf8Output;

    impl Utf8Output {
        pub fn new() -> Self {
            Self
        }
    }
}

pub use imp::{Utf8Output, end_with_us, keep_shell_alive_on_ctrl_c, leave_ctrl_c_to_child};
