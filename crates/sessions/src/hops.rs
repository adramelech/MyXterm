//! A jump chain another program describes hop by hop, as MyXterm's `user@host:port,…`.

use crate::putty::{check_host, check_user};

pub(crate) const MAX_HOPS: usize = 8;

/// One hop, or `None` when it can't be used.
pub(crate) fn hop(user: &str, host: &str, port: Option<u16>) -> Option<String> {
    check_host(host).ok()?;
    check_user(user).ok()?;
    // A comma or `@` in a user name would read as another hop or host.
    if user.contains([',', '@', ':', ' ']) {
        return None;
    }
    let mut out = String::new();
    if !user.is_empty() {
        out = format!("{user}@");
    }
    if host.contains(':') {
        out.push_str(&format!("[{host}]"));
    } else {
        out.push_str(host);
    }
    if let Some(p) = port.filter(|p| *p != 22) {
        out.push_str(&format!(":{p}"));
    }
    Some(out)
}
