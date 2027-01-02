//! Time that also passes while the computer sleeps: how long ago the host was heard, and whether typed keys are late,
//! must count a night with the lid closed.

use myxterm_mosh::Millis;

/// Milliseconds since some moment before the program started.
pub fn now() -> Millis {
    #[cfg(windows)]
    {
        // Counts sleep and hibernation; steps of 10 to 16 ms.
        // SAFETY: no arguments and no preconditions.
        #[allow(unsafe_code)]
        Millis(unsafe { windows_sys::Win32::System::SystemInformation::GetTickCount64() })
    }
    #[cfg(unix)]
    {
        use rustix::time::{ClockId, clock_gettime};
        // Linux stops CLOCK_MONOTONIC in sleep, macOS doesn't.
        #[cfg(any(target_os = "linux", target_os = "android"))]
        let clock = ClockId::Boottime;
        #[cfg(not(any(target_os = "linux", target_os = "android")))]
        let clock = ClockId::Monotonic;
        let t = clock_gettime(clock);
        let ms = |n: i64, per: i64| u64::try_from(n / per).unwrap_or(0);
        // Seconds and nanoseconds are never negative here.
        #[allow(clippy::unnecessary_cast)]
        Millis(ms(t.tv_sec as i64, 1).saturating_mul(1_000) + ms(t.tv_nsec as i64, 1_000_000))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn it_runs() {
        let a = super::now();
        std::thread::sleep(std::time::Duration::from_millis(60));
        let gone = super::now().0 - a.0;
        assert!((40..5_000).contains(&gone), "{gone}");
    }
}
