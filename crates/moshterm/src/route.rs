//! Says when this computer's addresses change (another Wi-Fi, a cable, a VPN, a wake from sleep), so that a silent host
//! is asked at once. The system tells us; nothing is polled. One for the program, begun with its first session. If the
//! system refuses, sessions still come back with their next packet, at most a minute later.

use std::sync::Once;
use std::time::Duration;
use tokio::sync::Notify;

/// One change comes as several messages, and a new address needs a moment until it can be used.
const TOGETHER: Duration = Duration::from_millis(500);

static CHANGED: Notify = Notify::const_new();

/// Calls `then` after each change, from the runtime.
pub(crate) fn watch(rt: &tokio::runtime::Handle, then: fn()) {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        rt.spawn(async move {
            loop {
                CHANGED.notified().await;
                tokio::time::sleep(TOGETHER).await;
                then();
            }
        });
        let _guard = rt.enter();
        // Nobody can do anything about an error: see above.
        let _ = system::begin(rt);
    });
}

#[cfg(unix)]
mod system {
    use super::CHANGED;
    use std::io;
    use std::os::fd::OwnedFd;
    use tokio::io::unix::AsyncFd;

    #[allow(unsafe_code)]
    pub(super) fn begin(rt: &tokio::runtime::Handle) -> io::Result<()> {
        let source = source()?;
        rustix::io::ioctl_fionbio(&source, true)?;
        // SAFETY: it owns the descriptor, which stays open and the same one until the registration is dropped with it.
        let source = unsafe { AsyncFd::register(source) }?;
        rt.spawn(async move {
            let mut buffer = [0u8; 4096];
            while let Ok(mut ready) = source.readable().await {
                // What it says doesn't matter, only that it says something.
                match ready.try_io(|s| Ok(rustix::io::read(s, &mut buffer)?)) {
                    Ok(Ok(0)) => return,
                    // The system had more to say than there was room.
                    Ok(Err(e)) if e.raw_os_error() != Some(NO_ROOM) => return,
                    Ok(_) => CHANGED.notify_one(),
                    Err(_would_block) => {}
                }
            }
        });
        Ok(())
    }

    const NO_ROOM: i32 = rustix::io::Errno::NOBUFS.raw_os_error();

    #[cfg(any(target_os = "linux", target_os = "android"))]
    fn source() -> io::Result<OwnedFd> {
        use rustix::net::netlink::SocketAddrNetlink;
        use rustix::net::{AddressFamily, SocketFlags, SocketType, bind, socket_with};
        /// RTMGRP_IPV4_IFADDR and RTMGRP_IPV6_IFADDR of `linux/rtnetlink.h`.
        const ADDRESSES: u32 = 0x10 | 0x100;
        let s = socket_with(
            AddressFamily::NETLINK,
            SocketType::RAW,
            SocketFlags::CLOEXEC,
            // NETLINK_ROUTE, which is 0.
            None,
        )?;
        bind(&s, &SocketAddrNetlink::new(0, ADDRESSES))?;
        Ok(s)
    }

    /// notify(3): a pipe that the system writes to when addresses, routes or DNS change. Also works in the sandbox.
    #[cfg(target_vendor = "apple")]
    #[allow(unsafe_code)]
    fn source() -> io::Result<OwnedFd> {
        use std::ffi::{CStr, c_char, c_int};
        use std::os::fd::FromRawFd;
        unsafe extern "C" {
            fn notify_register_file_descriptor(
                name: *const c_char,
                fd: *mut c_int,
                flags: c_int,
                token: *mut c_int,
            ) -> u32;
        }
        const NAME: &CStr = c"com.apple.system.config.network_change";
        let (mut fd, mut token) = (-1, 0);
        // SAFETY: the name ends with NUL, both pointers are to live integers, and 0 asks for a new descriptor.
        let status =
            unsafe { notify_register_file_descriptor(NAME.as_ptr(), &mut fd, 0, &mut token) };
        if status != 0 || fd < 0 {
            return Err(io::Error::other("notify_register_file_descriptor"));
        }
        // SAFETY: the call made it for us, and nothing else closes it: the registration is never cancelled.
        Ok(unsafe { OwnedFd::from_raw_fd(fd) })
    }

    #[cfg(not(any(target_os = "linux", target_os = "android", target_vendor = "apple")))]
    fn source() -> io::Result<OwnedFd> {
        Err(io::ErrorKind::Unsupported.into())
    }
}

#[cfg(windows)]
mod system {
    use super::CHANGED;
    use std::ffi::c_void;
    use std::io;
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        MIB_NOTIFICATION_TYPE, MIB_UNICASTIPADDRESS_ROW, NotifyUnicastIpAddressChange,
    };
    use windows_sys::Win32::Networking::WinSock::AF_UNSPEC;

    #[allow(unsafe_code)]
    unsafe extern "system" fn changed(
        _: *const c_void,
        _: *const MIB_UNICASTIPADDRESS_ROW,
        _: MIB_NOTIFICATION_TYPE,
    ) {
        CHANGED.notify_one();
    }

    #[allow(unsafe_code)]
    pub(super) fn begin(_: &tokio::runtime::Handle) -> io::Result<()> {
        let mut handle: HANDLE = std::ptr::null_mut();
        // SAFETY: the callback reads none of its arguments and lives as long as the program; the handle is a live
        // variable. The registration is never cancelled.
        let status = unsafe {
            NotifyUnicastIpAddressChange(
                AF_UNSPEC,
                Some(changed),
                std::ptr::null(),
                false,
                &mut handle,
            )
        };
        match status {
            0 => Ok(()),
            e => Err(io::Error::from_raw_os_error(e as i32)),
        }
    }
}

#[cfg(test)]
mod tests {
    /// Only that the system takes the request; a change of network is a test by hand.
    #[tokio::test]
    async fn the_system_takes_it() {
        super::system::begin(&tokio::runtime::Handle::current()).unwrap();
    }
}
