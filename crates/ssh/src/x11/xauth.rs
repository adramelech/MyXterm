//! Xauthority files and the `xauth` program.
//!
//! - [`parse`]: the binary Xauthority format, read the way Xlib/libxcb read it (no subprocess). Bounded: files over
//!   [`MAX_FILE`] bytes or [`MAX_ENTRIES`] entries are refused, a truncated entry ends the list.
//! - [`find_cookie`]: the `MIT-MAGIC-COOKIE-1` cookie for a display (X11_R1 Q1/S5).
//! - [`generate_untrusted`]: `xauth generate … untrusted` into a private temporary file, as OpenSSH does for
//!   `ForwardX11Trusted no`. The program is found by absolute path (X11_R1 S1); no cookie is ever on a command line.

use super::display::{XDisplay, XTarget};
use myxterm_spawn_lock::SpawnAlone as _;
use std::path::{Path, PathBuf};
use std::time::Duration;
use zeroize::Zeroizing;

pub const MAX_FILE: u64 = 1024 * 1024;
pub const MAX_ENTRIES: usize = 4096;
pub const MIT_MAGIC_COOKIE: &[u8] = b"MIT-MAGIC-COOKIE-1";

pub const FAMILY_INTERNET: u16 = 0;
pub const FAMILY_INTERNET6: u16 = 6;
pub const FAMILY_LOCAL: u16 = 256;
pub const FAMILY_WILD: u16 = 65535;

/// One Xauthority entry. `data` is the secret: zeroed on drop, never printed.
#[derive(Clone, PartialEq, Eq)]
pub struct Entry {
    pub family: u16,
    pub address: Vec<u8>,
    /// Display number as ASCII digits; empty matches every display.
    pub number: Vec<u8>,
    pub name: Vec<u8>,
    pub data: Zeroizing<Vec<u8>>,
}

impl std::fmt::Debug for Entry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Entry")
            .field("family", &self.family)
            .field("address", &String::from_utf8_lossy(&self.address))
            .field("number", &String::from_utf8_lossy(&self.number))
            .field("name", &String::from_utf8_lossy(&self.name))
            .field("data", &format_args!("<{} bytes>", self.data.len()))
            .finish()
    }
}

/// Parses an Xauthority file. A truncated final entry is ignored (Xlib stops there too).
pub fn parse(bytes: &[u8]) -> Result<Vec<Entry>, String> {
    if bytes.len() as u64 > MAX_FILE {
        return Err("the Xauthority file is larger than 1 MiB".into());
    }
    let mut out = Vec::new();
    let mut p = bytes;
    fn take<'a>(p: &mut &'a [u8], n: usize) -> Option<&'a [u8]> {
        if p.len() < n {
            return None;
        }
        let (a, b) = p.split_at(n);
        *p = b;
        Some(a)
    }
    fn field(p: &mut &[u8]) -> Option<Vec<u8>> {
        let len = take(p, 2)?;
        let len = usize::from(u16::from_be_bytes([len[0], len[1]]));
        take(p, len).map(<[u8]>::to_vec)
    }
    while !p.is_empty() {
        if out.len() == MAX_ENTRIES {
            return Err(format!(
                "the Xauthority file has more than {MAX_ENTRIES} entries"
            ));
        }
        let mut q = p;
        let entry = (|| {
            let fam = take(&mut q, 2)?;
            Some(Entry {
                family: u16::from_be_bytes([fam[0], fam[1]]),
                address: field(&mut q)?,
                number: field(&mut q)?,
                name: field(&mut q)?,
                data: Zeroizing::new(field(&mut q)?),
            })
        })();
        match entry {
            Some(e) => out.push(e),
            None => break,
        }
        p = q;
    }
    Ok(out)
}

/// The cookie to present to the local X server for `display`: the first `MIT-MAGIC-COOKIE-1` entry, in file order,
/// whose number matches (empty = any) and whose address fits the target, with exactly 16 bytes of data:
/// - families Wild and Local fit only a local target (Unix socket or loopback): Local first with this machine's
///   `hostname`, then with any host name. A cookie for this machine never goes to a remote TCP display (X11_R2 N1);
/// - Internet/Internet6 fit a TCP display whose host is that address literal (loopback for `localhost`); a display
///   named by any other host name gets no Internet entry.
pub fn find_cookie(
    entries: &[Entry],
    display: &XDisplay,
    hostname: Option<&str>,
) -> Option<Zeroizing<Vec<u8>>> {
    let num = display.number.to_string();
    let usable = |e: &&Entry| {
        e.name == MIT_MAGIC_COOKIE
            && e.data.len() == 16
            && (e.number.is_empty() || e.number == num.as_bytes())
    };
    let tcp_addr = match &display.target {
        XTarget::Tcp { host, .. } => Some(host.as_str()),
        XTarget::Unix { .. } => None,
    };
    let local = display.target.is_local();
    // Which addresses an Internet entry must have: loopback for `localhost`, the literal for an IP, and nothing
    // for any other host name (X11_R2 N1: a name is never assumed to be loopback).
    enum Want {
        Loopback,
        Ip(std::net::IpAddr),
        Nothing,
    }
    let want = match tcp_addr {
        None => Want::Nothing,
        Some(h) if h.eq_ignore_ascii_case("localhost") => Want::Loopback,
        Some(h) => h.parse().map_or(Want::Nothing, Want::Ip),
    };
    let ip_fits = |e: &Entry| -> bool {
        let ip = match (e.family, e.address.len()) {
            (FAMILY_INTERNET, 4) => {
                std::net::IpAddr::from([e.address[0], e.address[1], e.address[2], e.address[3]])
            }
            (FAMILY_INTERNET6, 16) => {
                let mut a = [0u8; 16];
                a.copy_from_slice(&e.address);
                std::net::IpAddr::from(a)
            }
            _ => return false,
        };
        match want {
            Want::Loopback => ip.is_loopback(),
            Want::Ip(w) => w == ip,
            Want::Nothing => false,
        }
    };
    let pick = |pred: &dyn Fn(&Entry) -> bool| {
        entries
            .iter()
            .filter(usable)
            .find(|e| pred(e))
            .map(|e| e.data.clone())
    };
    // Wild and Local entries are this machine's cookies: only for a display on this machine (X11_R2 N1).
    pick(&|e| {
        (local
            && (e.family == FAMILY_WILD
                || (e.family == FAMILY_LOCAL
                    && hostname.is_some_and(|h| e.address == h.as_bytes()))))
            || ip_fits(e)
    })
    .or_else(|| {
        if local {
            pick(&|e| e.family == FAMILY_LOCAL)
        } else {
            None
        }
    })
}

/// The Xauthority file Xlib would read: `$XAUTHORITY`, else `~/.Xauthority`.
pub fn default_file() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("XAUTHORITY").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(p));
    }
    // The real home in both modes (myxterm_paths, APP-101): Xauthority is the X server's file, read-only here.
    Some(myxterm_paths::home_dir()?.join(".Xauthority"))
}

/// Reads and parses `path` (bounded). A missing file is "no entries".
pub fn read_file(path: &Path) -> Result<Vec<Entry>, String> {
    use std::io::Read;
    let f = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("can't read {}: {e}", path.display())),
    };
    let mut buf = Zeroizing::new(Vec::new());
    f.take(MAX_FILE + 1)
        .read_to_end(&mut buf)
        .map_err(|e| format!("can't read {}: {e}", path.display()))?;
    parse(&buf)
}

/// Where `xauth` is looked for, in order, before `PATH`. A bare name is never run (on Windows it would also search the
/// current directory).
pub fn xauth_candidates() -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = Vec::new();
    if cfg!(windows) {
        for var in ["ProgramFiles", "ProgramFiles(x86)"] {
            if let Some(pf) = std::env::var_os(var) {
                v.push(PathBuf::from(&pf).join("VcXsrv").join("xauth.exe"));
            }
        }
    } else {
        for d in [
            "/opt/X11/bin",
            "/usr/bin",
            "/usr/X11R6/bin",
            "/usr/local/bin",
            "/opt/homebrew/bin",
        ] {
            v.push(Path::new(d).join("xauth"));
        }
    }
    v
}

/// The `xauth` program as an absolute path: the fixed list first, then absolute `PATH` entries.
pub fn find_xauth() -> Option<PathBuf> {
    let exe = if cfg!(windows) { "xauth.exe" } else { "xauth" };
    let from_path = std::env::var_os("PATH")
        .map(|p| {
            std::env::split_paths(&p)
                .filter(|d| d.is_absolute())
                .map(|d| d.join(exe))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    xauth_candidates()
        .into_iter()
        .chain(from_path)
        .find(|p| p.is_file())
}

/// How long `xauth generate` may take. XQuartz is socket-activated: the first `xauth` after login waits for it to
/// start, which can take well over 5 s (X11_R1 S2).
pub fn generate_timeout() -> Duration {
    if cfg!(target_os = "macos") {
        Duration::from_secs(20)
    } else {
        Duration::from_secs(8)
    }
}

/// Asks the local X server (through `xauth`) for an *untrusted* cookie valid `lifetime`: X clients that use it are
/// restricted by the SECURITY extension. The cookie is written to a file in a new private temporary directory, read
/// back with [`parse`], and the directory removed. `XAUTHORITY`/`HOME` stay in xauth's environment: it authenticates
/// to the X server with the user's normal file.
pub async fn generate_untrusted(
    xauth: &Path,
    display: &XDisplay,
    lifetime: Duration,
    timeout: Duration,
) -> Result<Zeroizing<Vec<u8>>, String> {
    let dir = tempfile::Builder::new()
        .prefix("myxterm-x11-")
        .tempdir()
        .map_err(|e| format!("can't create a private temporary folder: {e}"))?;
    let file = dir.path().join("xauthfile");
    let mut cmd = tokio::process::Command::new(xauth);
    cmd.arg("-q")
        .arg("-f")
        .arg(&file)
        .arg("generate")
        .arg(&display.raw)
        .arg("MIT-MAGIC-COOKIE-1")
        .arg("untrusted")
        .arg("timeout")
        .arg(lifetime.as_secs().max(1).to_string())
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    let child = cmd
        .spawn_alone()
        .map_err(|e| format!("can't run {}: {e}", xauth.display()))?;
    let out = tokio::time::timeout(timeout, child.wait_with_output())
        .await
        .map_err(|_| format!("xauth didn't finish within {} s", timeout.as_secs()))?
        .map_err(|e| format!("xauth failed: {e}"))?;
    if !out.status.success() {
        let msg = String::from_utf8_lossy(&out.stderr);
        let line: String = msg
            .lines()
            .next()
            .unwrap_or("")
            .chars()
            .filter(|c| !c.is_control())
            .take(200)
            .collect();
        // xauth's own words when the X server has no SECURITY extension (Xvnc, X.Org's own default build).
        if line.contains("couldn't query Security extension") {
            return Err(
                "the X server of this computer can't limit remote programs (it has no SECURITY extension)"
                    .into(),
            );
        }
        return Err(format!(
            "xauth couldn't create an untrusted cookie ({})",
            if line.is_empty() {
                "no message".into()
            } else {
                line
            }
        ));
    }
    let entries = tokio::task::spawn_blocking(move || read_file(&file))
        .await
        .map_err(|e| e.to_string())??;
    drop(dir);
    entries
        .into_iter()
        .find(|e| e.name == MIT_MAGIC_COOKIE && e.data.len() == 16)
        .map(|e| e.data)
        .ok_or_else(|| "xauth created no cookie".to_string())
}

/// (family, address, number, name, data) of a test entry.
#[cfg(test)]
pub(crate) type RawEntry<'a> = (u16, &'a [u8], &'a [u8], &'a [u8], &'a [u8]);

#[cfg(test)]
pub(crate) fn encode(entries: &[RawEntry<'_>]) -> Vec<u8> {
    let mut v = Vec::new();
    for (fam, addr, num, name, data) in entries {
        v.extend_from_slice(&fam.to_be_bytes());
        for f in [addr, num, name, data] {
            v.extend_from_slice(&(f.len() as u16).to_be_bytes());
            v.extend_from_slice(f);
        }
    }
    v
}

#[cfg(test)]
mod tests {
    use super::super::display::Os;
    use super::*;

    const C1: &[u8] = &[1; 16];
    const C2: &[u8] = &[2; 16];
    const C3: &[u8] = &[3; 16];

    fn d(raw: &str) -> XDisplay {
        XDisplay::parse(raw, Os::Linux).unwrap()
    }

    #[test]
    fn parses_and_redacts() {
        let bytes = encode(&[(FAMILY_LOCAL, b"box", b"0", MIT_MAGIC_COOKIE, C1)]);
        let e = parse(&bytes).unwrap();
        assert_eq!(e.len(), 1);
        assert_eq!(e[0].family, FAMILY_LOCAL);
        assert_eq!(&e[0].data[..], C1);
        let dbg = format!("{:?}", e[0]);
        assert!(
            dbg.contains("<16 bytes>") && !dbg.contains("[1, 1"),
            "{dbg}"
        );
    }

    #[test]
    fn truncation_and_limits() {
        let mut bytes = encode(&[
            (FAMILY_LOCAL, b"box", b"0", MIT_MAGIC_COOKIE, C1),
            (FAMILY_LOCAL, b"box", b"1", MIT_MAGIC_COOKIE, C2),
        ]);
        let full = bytes.len();
        for cut in 0..full {
            let e = parse(&bytes[..cut]).unwrap();
            assert!(e.len() <= 1, "cut {cut}");
        }
        // A huge length field just runs off the end: no allocation of 64 KiB per field from a tiny file.
        bytes.extend_from_slice(&[0, 0, 0xff, 0xff, 1]);
        assert_eq!(parse(&bytes).unwrap().len(), 2);
        assert!(parse(&vec![0u8; MAX_FILE as usize + 1]).is_err());
        let one = encode(&[(FAMILY_WILD, b"", b"", b"", b"")]);
        assert_eq!(one.len(), 10);
        assert!(parse(&one.repeat(MAX_ENTRIES)).is_ok());
        assert!(parse(&one.repeat(MAX_ENTRIES + 1)).is_err());
    }

    #[test]
    fn matching_rules() {
        let file = encode(&[
            (FAMILY_LOCAL, b"other", b"0", MIT_MAGIC_COOKIE, C3),
            (FAMILY_LOCAL, b"box", b"1", MIT_MAGIC_COOKIE, C2),
            (FAMILY_LOCAL, b"box", b"0", b"XDM-AUTHORIZATION-1", C2),
            (FAMILY_LOCAL, b"box", b"0", MIT_MAGIC_COOKIE, &[9; 8]),
            (FAMILY_LOCAL, b"box", b"0", MIT_MAGIC_COOKIE, C1),
        ]);
        let e = parse(&file).unwrap();
        // Exact host name wins over an earlier entry for another machine.
        assert_eq!(
            find_cookie(&e, &d(":0"), Some("box"))
                .as_deref()
                .map(|v| &v[..]),
            Some(C1)
        );
        assert_eq!(
            find_cookie(&e, &d(":1"), Some("box"))
                .as_deref()
                .map(|v| &v[..]),
            Some(C2)
        );
        // Unknown host name: any Local entry for a local target, in file order.
        assert_eq!(
            find_cookie(&e, &d(":0"), Some("nope"))
                .as_deref()
                .map(|v| &v[..]),
            Some(C3)
        );
        assert_eq!(
            find_cookie(&e, &d(":0"), None).as_deref().map(|v| &v[..]),
            Some(C3)
        );
        // Never a Local cookie (ours or another machine's) to a remote TCP display.
        assert!(find_cookie(&e, &d("far.example:0"), Some("nope")).is_none());
        assert!(find_cookie(&e, &d("far.example:0"), Some("box")).is_none());
        assert!(find_cookie(&e, &d("192.0.2.9:0"), Some("box")).is_none());
        assert!(find_cookie(&e, &d(":7"), Some("box")).is_none());
    }

    #[test]
    fn wildcard_number_and_families() {
        let file = encode(&[
            (FAMILY_INTERNET, &[10, 0, 0, 1], b"0", MIT_MAGIC_COOKIE, C3),
            (FAMILY_INTERNET, &[127, 0, 0, 1], b"0", MIT_MAGIC_COOKIE, C1),
            (FAMILY_WILD, b"", b"", MIT_MAGIC_COOKIE, C2),
        ]);
        let e = parse(&file).unwrap();
        assert_eq!(
            find_cookie(&e, &d("localhost:0"), None)
                .as_deref()
                .map(|v| &v[..]),
            Some(C1)
        );
        assert_eq!(
            find_cookie(&e, &d("10.0.0.1:0"), None)
                .as_deref()
                .map(|v| &v[..]),
            Some(C3)
        );
        // Wild with an empty number fits every display.
        assert_eq!(
            find_cookie(&e, &d(":5"), None).as_deref().map(|v| &v[..]),
            Some(C2)
        );
        // A host name is never taken for loopback, and Wild never goes to a remote display.
        assert!(find_cookie(&e, &d("far.example:0"), None).is_none());
        let mut v6 = [0u8; 16];
        v6[15] = 1;
        let e6 = parse(&encode(&[(
            FAMILY_INTERNET6,
            &v6,
            b"3",
            MIT_MAGIC_COOKIE,
            C1,
        )]))
        .unwrap();
        assert_eq!(
            find_cookie(&e6, &d("[::1]:3"), None)
                .as_deref()
                .map(|v| &v[..]),
            Some(C1)
        );
        assert!(find_cookie(&e6, &d(":3"), None).is_none());
    }

    #[test]
    fn missing_file_is_empty() {
        let dir = tempfile::tempdir().unwrap();
        assert!(read_file(&dir.path().join("none")).unwrap().is_empty());
    }
}
