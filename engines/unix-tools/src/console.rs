//! The Windows console: Ctrl+C and UTF-8. The only unsafe code of our own in this program.

#[cfg(windows)]
mod imp {
    use windows_sys::Win32::System::Console::{
        CTRL_C_EVENT, GetConsoleOutputCP, SetConsoleCtrlHandler, SetConsoleOutputCP,
    };
    use windows_sys::core::BOOL;

    const UTF8: u32 = 65001;

    /// Windows calls this on a thread of its own, in every process of the console.
    unsafe extern "system" fn on_control(event: u32) -> BOOL {
        if event != CTRL_C_EVENT {
            // Ctrl+Break, or the console closes: the default, the process ends.
            return 0;
        }
        brush_core::interrupt::pressed();
        1
    }

    pub fn keep_shell_alive_on_ctrl_c() {
        // SAFETY: a null handler with FALSE only clears the "ignore Ctrl+C" mark that a process may inherit, and
        // `on_control` has the signature Windows asks for, never unwinds and lives as long as the program.
        unsafe {
            SetConsoleCtrlHandler(None, 0);
            SetConsoleCtrlHandler(Some(on_control), 1);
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

    pub struct Utf8Output;

    impl Utf8Output {
        pub fn new() -> Self {
            Self
        }
    }
}

pub use imp::{Utf8Output, keep_shell_alive_on_ctrl_c};
