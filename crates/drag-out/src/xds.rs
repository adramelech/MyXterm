//! The address in an XDS answer (`file://host/folder/name`). Another program wrote it: anything unclear is refused.

use std::path::PathBuf;

/// This computer's name, as a file manager may write it into the address.
#[cfg(all(unix, not(target_os = "macos")))]
pub(crate) fn host_name() -> Option<String> {
    let name = std::fs::read_to_string("/proc/sys/kernel/hostname").ok()?;
    Some(name.trim().to_string()).filter(|n| !n.is_empty())
}

/// The path of a `file:` address on this computer (`host`: its name). Other schemes and hosts, a query, a fragment, a
/// bad escape and a NUL are refused.
#[cfg_attr(not(all(unix, not(target_os = "macos"))), allow(dead_code))]
pub(crate) fn local_path(uri: &[u8], host: Option<&str>) -> Option<PathBuf> {
    // Some targets write the final zero or a line end as well.
    let end = uri.iter().rposition(|b| !matches!(b, 0 | b'\r' | b'\n'))? + 1;
    let uri = std::str::from_utf8(&uri[..end]).ok()?;
    let rest = uri.strip_prefix("file:")?;
    let path = match rest.strip_prefix("//") {
        Some(r) => {
            let (at, path) = r.split_at(r.find('/')?);
            let here = at.is_empty()
                || at.eq_ignore_ascii_case("localhost")
                || host.is_some_and(|h| at.eq_ignore_ascii_case(h));
            here.then_some(path)?
        }
        None => rest,
    };
    if !path.starts_with('/') || path.contains(['?', '#']) {
        return None;
    }
    let mut out = Vec::with_capacity(path.len());
    let mut bytes = path.bytes();
    while let Some(b) = bytes.next() {
        out.push(match b {
            b'%' => {
                let hex = |b: Option<u8>| char::from(b?).to_digit(16);
                let (high, low) = (hex(bytes.next())?, hex(bytes.next())?);
                u8::try_from(high * 16 + low).ok()?
            }
            b => b,
        });
    }
    if out.contains(&0) {
        return None;
    }
    #[cfg(unix)]
    return Some(<std::ffi::OsString as std::os::unix::ffi::OsStringExt>::from_vec(out).into());
    #[cfg(not(unix))]
    String::from_utf8(out).ok().map(PathBuf::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_files_of_this_computer_are_taken() {
        let path = |uri: &str| local_path(uri.as_bytes(), Some("desk"));
        let ok = |p: &str| Some(PathBuf::from(p));
        assert_eq!(path("file:///home/x/a.txt"), ok("/home/x/a.txt"));
        assert_eq!(path("file://desk/home/x/a.txt"), ok("/home/x/a.txt"));
        assert_eq!(path("file://localhost/a"), ok("/a"));
        assert_eq!(path("file:/home/x/a"), ok("/home/x/a"));
        assert_eq!(path("file:///My%20files/%D0%B0\0"), ok("/My files/а"));
        for bad in [
            "",
            "a.txt",
            "sftp://desk/home/x/a.txt",
            "file://other/home/x/a.txt",
            "file://desk",
            "file:a.txt",
            "file:///a%0",
            "file:///a%zz",
            "file:///a%00b",
            "file:///a?b",
            "file:///a#b",
        ] {
            assert_eq!(path(bad), None, "{bad}");
        }
        assert_eq!(local_path(b"file://desk/a", None), None);
        assert_eq!(local_path(b"file:///\xff", None), None);
    }
}
