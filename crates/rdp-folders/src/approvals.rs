//! Which folders the person agreed to share, with which computer: kept on this computer, outside the sessions file
//! (review RDP_FOLDERS_GATEWAY_R1 M4). A sessions file can come from anybody; this file is only ever written after a
//! "Connect and share" in a tab. Not a secret, but it decides about access: MyXterm's own folder, where it lies, can't be
//! shared ([`crate::Place::Own`]).
//!
//! One line per session, fields separated by tabs: session, host, port, certificate pin or `-`, then for each folder `r`
//! or `w` and its real path. What doesn't parse is no agreement.

// MyXterm's own file, not one in a shared folder: ordinary paths are right here.
#![allow(clippy::disallowed_methods)]

use std::io::Write as _;
use std::path::Path;

const MAX_FILE: u64 = 4 << 20;
const MAX_LINES: usize = 20_000;
const HEAD: &str = "# MyXterm: folders you agreed to share with a remote desktop, per session. Remove a line to be asked again.\n";

/// What was agreed, or what is about to be shared.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Agreement {
    pub session: String,
    pub host: String,
    pub port: u16,
    /// The certificate the person trusted for this host; `None`: the system trusts it.
    pub pin: Option<[u8; 32]>,
    /// Real path and "changes allowed".
    pub folders: Vec<(String, bool)>,
}

impl Agreement {
    /// Whether `wanted` asks for nothing beyond this: the same session, computer and certificate, no other folder, no
    /// more rights.
    pub fn covers(&self, wanted: &Agreement) -> bool {
        self.session == wanted.session
            && self.host.eq_ignore_ascii_case(&wanted.host)
            && self.port == wanted.port
            && self.pin == wanted.pin
            && wanted
                .folders
                .iter()
                .all(|(p, w)| self.folders.iter().any(|(q, v)| p == q && (*v || !*w)))
    }
}

fn escape(s: &str, out: &mut String) {
    for c in s.chars() {
        if c == '%' || c.is_control() {
            let mut b = [0; 4];
            for b in c.encode_utf8(&mut b).bytes() {
                out.push_str(&format!("%{b:02x}"));
            }
        } else {
            out.push(c);
        }
    }
}

fn unescape(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            out.push(u8::from_str_radix(s.get(i + 1..i + 3)?, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn line(a: &Agreement) -> String {
    let mut s = String::new();
    escape(&a.session, &mut s);
    s.push('\t');
    escape(&a.host, &mut s);
    s.push_str(&format!("\t{}\t", a.port));
    match &a.pin {
        Some(p) => p.iter().for_each(|b| s.push_str(&format!("{b:02x}"))),
        None => s.push('-'),
    }
    for (path, changes) in &a.folders {
        s.push_str(if *changes { "\tw" } else { "\tr" });
        escape(path, &mut s);
    }
    s.push('\n');
    s
}

fn parse(line: &str) -> Option<Agreement> {
    if line.starts_with('#') {
        return None;
    }
    let mut f = line.split('\t');
    let session = unescape(f.next()?)?;
    let host = unescape(f.next()?)?;
    let port = f.next()?.parse().ok()?;
    let pin = match f.next()? {
        "-" => None,
        hex if hex.len() == 64 && hex.is_ascii() => {
            let mut p = [0; 32];
            for (i, b) in p.iter_mut().enumerate() {
                *b = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).ok()?;
            }
            Some(p)
        }
        _ => return None,
    };
    let folders = f
        .map(|f| {
            let changes = match f.as_bytes().first()? {
                b'r' => false,
                b'w' => true,
                _ => return None,
            };
            Some((unescape(&f[1..])?, changes))
        })
        .collect::<Option<Vec<_>>>()?;
    (!session.is_empty() && !folders.is_empty()).then_some(Agreement {
        session,
        host,
        port,
        pin,
        folders,
    })
}

fn read(path: &Path) -> std::io::Result<Vec<Agreement>> {
    match std::fs::metadata(path) {
        Ok(m) if m.len() > MAX_FILE => return Err(std::io::Error::other("the file is too large")),
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    }
    let text = std::fs::read_to_string(path)?;
    Ok(text.lines().take(MAX_LINES).filter_map(parse).collect())
}

/// Whether the person agreed to `wanted` before. A file that can't be read is no agreement.
pub fn agreed(path: &Path, wanted: &Agreement) -> bool {
    !wanted.session.is_empty() && read(path).is_ok_and(|all| all.iter().any(|a| a.covers(wanted)))
}

/// Remembers `a` in place of what was agreed for its session.
pub fn remember(path: &Path, a: &Agreement) -> std::io::Result<()> {
    if a.session.is_empty() || a.folders.is_empty() {
        return Ok(());
    }
    static ONE: std::sync::Mutex<u64> = std::sync::Mutex::new(0);
    let mut n = ONE.lock().unwrap_or_else(|p| p.into_inner());
    *n += 1;
    // Read again: another tab may have written.
    let mut all = read(path)?;
    if all.contains(a) {
        return Ok(());
    }
    all.retain(|x| x.session != a.session);
    all.push(a.clone());
    let from = all.len().saturating_sub(MAX_LINES - 1);
    let text = all[from..]
        .iter()
        .fold(HEAD.to_string(), |t, a| t + &line(a));
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension(format!("tmp.{}.{n}", std::process::id()));
    let written = (|| {
        let mut o = std::fs::OpenOptions::new();
        o.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
        let mut f = o.open(&tmp)?;
        f.write_all(text.as_bytes())?;
        f.sync_all()?;
        std::fs::rename(&tmp, path)
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    written
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a() -> Agreement {
        Agreement {
            session: "s-1".into(),
            host: "desk.example.test".into(),
            port: 3389,
            pin: Some([7; 32]),
            folders: vec![
                ("/Users/me/Work\t%41\nx".into(), true),
                ("/Users/me/Отчёты".into(), false),
            ],
        }
    }

    #[test]
    fn an_agreement_comes_back_as_it_was() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("sub").join("rdp_folders.txt");
        assert!(!agreed(&p, &a()));
        remember(&p, &a()).unwrap();
        assert!(agreed(&p, &a()));
        assert_eq!(read(&p).unwrap(), [a()]);
        // One per session: the last one.
        let mut b = a();
        b.folders.pop();
        remember(&p, &b).unwrap();
        assert!(agreed(&p, &b) && !agreed(&p, &a()));
        let mut other = a();
        other.session = "s-2".into();
        remember(&p, &other).unwrap();
        assert!(agreed(&p, &b) && agreed(&p, &other));
        assert_eq!(std::fs::read_dir(p.parent().unwrap()).unwrap().count(), 1);
    }

    #[test]
    fn anything_else_or_more_is_asked_again() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("f");
        remember(&p, &a()).unwrap();
        type Change = fn(&mut Agreement);
        let more: [(&str, Change); 7] = [
            ("another session", |a| a.session = "s-2".into()),
            ("another computer", |a| a.host = "evil.example.test".into()),
            ("another port", |a| a.port = 3390),
            ("another certificate", |a| a.pin = Some([8; 32])),
            ("no certificate of its own", |a| a.pin = None),
            ("another folder", |a| a.folders[1].0 = "/Users/me".into()),
            ("more rights", |a| a.folders[1].1 = true),
        ];
        for (why, change) in more {
            let mut w = a();
            change(&mut w);
            assert!(!agreed(&p, &w), "{why}");
        }
        let mut less = a();
        less.folders[0].1 = false;
        less.folders.pop();
        assert!(agreed(&p, &less), "fewer folders, fewer rights");
        // An unsaved session has no name to agree under.
        let mut none = a();
        none.session.clear();
        remember(&p, &none).unwrap();
        assert!(!agreed(&p, &none));
    }

    #[test]
    fn a_damaged_line_agrees_to_nothing() {
        let good = line(&a());
        assert_eq!(parse(good.trim_end_matches('\n')), Some(a()));
        for bad in [
            "",
            "# s\th\t1\t-\tr/x",
            "s\th\t1\t-",
            "s\th\tx\t-\tr/x",
            "s\th\t1\tzz\tr/x",
            "s\th\t1\t-\tx/x",
            "s\th\t1\t-\t",
            "s\th\t1\t-\tr%4",
            "s\th\t1\t-\tr%ff",
        ] {
            assert_eq!(parse(bad), None, "{bad:?}");
        }
        let long = format!("s\th\t1\t{}\tr/x", "é".repeat(32));
        assert_eq!(parse(&long), None);
    }
}
