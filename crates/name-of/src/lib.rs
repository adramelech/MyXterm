//! The name behind an IPv4 address, from the system's own resolver (`getnameinfo`: DNS, the hosts file, and whatever
//! else this computer is set up to ask). The standard library has only the other direction.
//!
//! The rest of the app stays `#![forbid(unsafe_code)]`; the one `unsafe` call lives here.
//!
//! The call blocks for as long as the resolver likes (half a minute without a DNS server) and can't be interrupted:
//! callers run it on a thread they can leave behind and bound how many there are.

#![deny(unsafe_code)]

use std::net::Ipv4Addr;

/// Room for the longest name (`NI_MAXHOST`).
const ROOM: usize = 1025;

/// The name, if the resolver has one that looks like a host name. It comes from whoever runs the DNS zone: anything
/// with other characters than a host name's is dropped, not repaired.
pub fn name_of(ip: Ipv4Addr) -> Option<String> {
    let mut buf = [0u8; ROOM];
    ask(ip, &mut buf)?;
    let end = buf.iter().position(|b| *b == 0)?;
    host_name(&buf[..end], ip)
}

fn host_name(raw: &[u8], ip: Ipv4Addr) -> Option<String> {
    let s = std::str::from_utf8(raw).ok()?.trim_end_matches('.');
    let fine = !s.is_empty()
        && s.len() <= 253
        && !s.starts_with('-')
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'));
    (fine && s != ip.to_string()).then(|| s.to_string())
}

#[cfg(unix)]
#[allow(unsafe_code)]
fn ask(ip: Ipv4Addr, buf: &mut [u8; ROOM]) -> Option<()> {
    use libc::{AF_INET, NI_NAMEREQD, getnameinfo, sockaddr, sockaddr_in, socklen_t};
    // SAFETY: `sockaddr_in` is a plain C structure of integers; all zeroes is a valid value of it.
    let mut a: sockaddr_in = unsafe { std::mem::zeroed() };
    a.sin_family = AF_INET as _;
    a.sin_addr.s_addr = u32::from(ip).to_be();
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    {
        a.sin_len = size_of::<sockaddr_in>() as u8;
    }
    // SAFETY: `a` is a filled-in IPv4 address of exactly the size given and outlives the call. `buf` is writable for
    // the length given. No service name is asked for: a null pointer with length 0, as the function allows. It keeps
    // no pointer.
    let r = unsafe {
        getnameinfo(
            (&raw const a).cast::<sockaddr>(),
            size_of::<sockaddr_in>() as socklen_t,
            buf.as_mut_ptr().cast(),
            (ROOM - 1) as _,
            std::ptr::null_mut(),
            0,
            NI_NAMEREQD,
        )
    };
    (r == 0).then_some(())
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn ask(ip: Ipv4Addr, buf: &mut [u8; ROOM]) -> Option<()> {
    use windows_sys::Win32::Networking::WinSock::{
        AF_INET, NI_NAMEREQD, SOCKADDR, SOCKADDR_IN, getnameinfo,
    };
    // Winsock is started by the standard library with the first socket of this process, and never stopped.
    std::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).ok()?;
    // SAFETY: `SOCKADDR_IN` is a plain C structure of integers; all zeroes is a valid value of it.
    let mut a: SOCKADDR_IN = unsafe { std::mem::zeroed() };
    a.sin_family = AF_INET;
    a.sin_addr.S_un.S_addr = u32::from(ip).to_be();
    // SAFETY: as in the Unix variant: an address of the size given that outlives the call, a buffer writable for the
    // length given, no service name.
    let r = unsafe {
        getnameinfo(
            (&raw const a).cast::<SOCKADDR>(),
            size_of::<SOCKADDR_IN>() as i32,
            buf.as_mut_ptr(),
            (ROOM - 1) as u32,
            std::ptr::null_mut(),
            0,
            NI_NAMEREQD as i32,
        )
    };
    (r == 0).then_some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn this_computer_has_a_name() {
        // Every system's hosts file, or its resolver, knows the loopback address; what it is called differs.
        let n = name_of(Ipv4Addr::LOCALHOST);
        assert!(n.is_none_or(|n| !n.is_empty() && n != "127.0.0.1"));
        if cfg!(target_os = "macos") {
            assert_eq!(name_of(Ipv4Addr::LOCALHOST).as_deref(), Some("localhost"));
        }
    }

    #[test]
    fn only_host_names_come_out() {
        let ip = Ipv4Addr::new(192, 0, 2, 1);
        assert_eq!(
            host_name(b"sw-1.lab_a.example.", ip).as_deref(),
            Some("sw-1.lab_a.example")
        );
        for bad in [
            &b""[..],
            b"192.0.2.1",
            b"-oProxyCommand=x",
            b"a b",
            b"a\x1b[31m",
            b"=cmd()",
            b"\xff\xfe",
            "\u{202e}abc".as_bytes(),
            &[b'a'; 254],
        ] {
            assert_eq!(host_name(bad, ip), None, "{bad:?}");
        }
    }
}
