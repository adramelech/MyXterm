//! Structured OpenSSH argument vectors for tunnels, and the private control-socket directory.

use crate::{Kind, SshVia, Tunnel, ValidationError, host_port};
use std::path::{Path, PathBuf};

/// Private directory for the tunnels' OpenSSH control sockets: owned by the user, mode 0700, short enough for the
/// 104-byte Unix-socket limit. `None` (no control socket) if any check fails; never an unsafe shared location.
/// Same checks as the desktop app's `connect::control_dir()`, in a separate `tun` directory.
#[cfg(unix)]
pub fn control_dir() -> Option<PathBuf> {
    use std::sync::OnceLock;
    static DIR: OnceLock<Option<PathBuf>> = OnceLock::new();
    DIR.get_or_init(|| {
        use std::os::unix::fs::MetadataExt;
        let home = myxterm_paths::home_dir()?;
        let layout = myxterm_paths::layout();
        // Sockets are runtime files: a portable copy keeps them out of its data folder and out of the profile, in
        // $XDG_RUNTIME_DIR or the temp directory (APP-101).
        let cache = layout
            .cache_dir()
            .filter(|_| !layout.is_portable())
            .map(|c| c.join("tun"));
        let runtime = std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .filter(|r| r.is_absolute())
            .map(|r| r.join("myxterm-tun"));
        let preferred = match (cfg!(target_os = "macos"), cache, runtime) {
            (true, Some(c), _) => c,
            (_, _, Some(r)) => r,
            (_, Some(c), None) => c,
            (_, None, None) => {
                let uid = std::fs::metadata(&home).ok()?.uid();
                std::env::temp_dir().join(format!("myxterm-tun-{uid}"))
            }
        };
        secure_dir(&home, preferred)
    })
    .clone()
}

/// Creates `preferred` (or a per-uid temp fallback when it is too long for a socket path) and checks it is a real
/// directory owned by the owner of `home` with no group/other permissions.
#[cfg(unix)]
pub(crate) fn secure_dir(home: &Path, preferred: PathBuf) -> Option<PathBuf> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let uid = std::fs::metadata(home).ok()?.uid();
    // 17 = "/" + 16-char socket name; keep well under the 104-byte sun_path limit.
    let dir = if preferred.as_os_str().len() + 17 < 100 {
        preferred
    } else {
        std::env::temp_dir().join(format!("myxterm-tun-{uid}"))
    };
    std::fs::create_dir_all(&dir).ok()?;
    let m = std::fs::symlink_metadata(&dir).ok()?;
    if !m.is_dir() || m.uid() != uid {
        return None;
    }
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).ok()?;
    let m = std::fs::symlink_metadata(&dir).ok()?;
    (m.is_dir() && m.uid() == uid && m.mode() & 0o077 == 0).then_some(dir)
}

#[cfg(not(unix))]
pub fn control_dir() -> Option<PathBuf> {
    None // Windows OpenSSH has no ControlMaster.
}

/// The tunnel's own control socket in `dir`: a 16-hex-digit hash of the tunnel id (any id is safe in a path).
pub fn control_path(dir: &Path, tunnel_id: &str) -> PathBuf {
    // FNV-1a 64: stable across runs and releases (std's hasher isn't), so a crashed run's socket is found again.
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in tunnel_id.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    dir.join(format!("{h:016x}"))
}

/// Options that tune the generated command (defaults match [`crate::RunOptions`]).
pub(crate) struct ArgOptions<'a> {
    pub control_path: Option<&'a Path>,
    pub keepalive_secs: u32,
    pub connect_timeout_secs: u32,
}

/// The `-L/-R/-D` specification. IPv6 addresses are bracketed, as OpenSSH requires.
fn forward_spec(t: &Tunnel) -> Option<(&'static str, String)> {
    let bind = host_port(&t.bind_host, t.bind_port);
    match t.kind {
        Kind::Dynamic => Some(("-D", bind)),
        Kind::Local | Kind::Remote => {
            let target = host_port(t.target_host.as_deref()?, t.target_port?);
            let flag = if t.kind == Kind::Local { "-L" } else { "-R" };
            Some((flag, format!("{bind}:{target}")))
        }
    }
}

/// For a carrier whose host a team has chosen (TEAM-001). The config's forwards can't be cleared here without the
/// tunnel's own: [`crate::config_check`] looks for them before ssh starts.
const TEAM_OPTIONS: &[&str] = &[
    "ForwardAgent=no",
    "ForwardX11=no",
    "GSSAPIDelegateCredentials=no",
    "Tunnel=no",
];

/// What of a tunnel [`crate::config_check`] accepts in ssh's answer: its own forward, nothing else.
pub(crate) fn allowed(t: &Tunnel) -> crate::config_check::Allowed {
    crate::config_check::Allowed {
        forwards: forward_spec(t)
            .map(|(flag, spec)| vec![flag.to_string(), spec])
            .unwrap_or_default(),
        ..Default::default()
    }
}

/// Full `ssh` argument vector for a validated tunnel over `via` (the program is [`crate::RunOptions::ssh_program`]).
/// No shell is involved: every element is one argv entry, and `--` ends the options before the destination.
pub fn ssh_args(
    t: &Tunnel,
    via: &SshVia,
    control_path: Option<&Path>,
) -> Result<Vec<String>, ValidationError> {
    build(
        t,
        via,
        &ArgOptions {
            control_path,
            keepalive_secs: 30,
            connect_timeout_secs: 15,
        },
    )
}

pub(crate) fn build(
    t: &Tunnel,
    via: &SshVia,
    o: &ArgOptions,
) -> Result<Vec<String>, ValidationError> {
    // Validate the tunnel together with the carrier it will really use.
    let mut probe = t.clone();
    probe.via = crate::Via::Ssh(via.clone());
    probe.validate()?;
    let (user, host, port) = via.parts()?;
    let mut args: Vec<String> = vec!["-N".into()];
    let mut opt = |kv: String| args.extend(["-o".to_string(), kv]);
    opt("ExitOnForwardFailure=yes".into());
    opt(format!("ServerAliveInterval={}", o.keepalive_secs));
    opt("ServerAliveCountMax=3".into());
    opt(format!("ConnectTimeout={}", o.connect_timeout_secs));
    // No password, passphrase or host-key prompts: key/agent auth only for now.
    opt("BatchMode=yes".into());
    if let Some(cp) = o.control_path {
        // ssh expands `%` tokens in ControlPath; a literal `%` in the home path must be doubled.
        opt(format!(
            "ControlPath={}",
            cp.to_string_lossy().replace('%', "%%")
        ));
        // Foreground master (never forks into the background, so stop() reaches it); the socket only lets a
        // later run find and close an orphan left by a crash.
        opt("ControlMaster=yes".into());
        opt("ControlPersist=no".into());
    }
    // Portable layout: MyXterm's own known_hosts, never the host computer's (review VNC-TUNNEL-R1 M5).
    if let Some(k) = crate::stdio::known_hosts_option()? {
        opt(k);
    }
    if let Some(p) = port {
        args.extend(["-p".to_string(), p.to_string()]);
    }
    if let Some(j) = &via.jump {
        let chain = j.split(',').map(str::trim).collect::<Vec<_>>().join(",");
        args.extend(["-J".to_string(), chain]);
    }
    if let Some(i) = &via.identity_file {
        args.extend(["-i".to_string(), i.clone()]);
    }
    if let Some(c) = &via.certificate_file {
        args.extend(["-o".to_string(), crate::certificate_option(c)?]);
    }
    let team: &[&str] = if via.team { TEAM_OPTIONS } else { &[] };
    for o in team {
        args.extend(["-o".to_string(), (*o).to_string()]);
    }
    if let Some((flag, spec)) = forward_spec(t) {
        args.extend([flag.to_string(), spec]);
    }
    args.push("--".into());
    args.push(match user {
        Some(u) => format!("{u}@{host}"),
        None => host,
    });
    Ok(args)
}

/// The equivalent command line for display and "Copy as ssh command" (we never run it through a shell). The
/// private control-socket plumbing is left out; arguments with spaces or shell characters are single-quoted.
pub fn command_line(t: &Tunnel, via: &SshVia) -> Result<String, ValidationError> {
    let args = ssh_args(t, via, None)?;
    let mut out = String::from("ssh");
    for a in &args {
        out.push(' ');
        if a.is_empty()
            || a.chars()
                .any(|c| c.is_whitespace() || "'\"$`\\;&|<>()*?!#~[]".contains(c))
        {
            out.push('\'');
            out.push_str(&a.replace('\'', r"'\''"));
            out.push('\'');
        } else {
            out.push_str(a);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Via, tests::local};

    fn via(dest: &str) -> SshVia {
        SshVia {
            destination: dest.into(),
            ..SshVia::default()
        }
    }

    fn has_opt(args: &[String], kv: &str) -> bool {
        args.windows(2).any(|w| w[0] == "-o" && w[1] == kv)
    }

    #[test]
    fn local_forward_args_end_with_double_dash_and_destination() {
        let t = local("a", 8080);
        let v = SshVia {
            destination: "ops@bastion.example:2222".into(),
            jump: Some("j1@a.example, j2@b.example:2206".into()),
            identity_file: Some("/Users/me/My Keys/id_ed25519".into()),
            certificate_file: None,
            team: false,
        };
        let a = ssh_args(&t, &v, None).expect("valid");
        assert_eq!(a[0], "-N");
        let n = a.len();
        assert_eq!(&a[n - 2..], ["--", "ops@bastion.example"]);
        for kv in [
            "ExitOnForwardFailure=yes",
            "ServerAliveInterval=30",
            "BatchMode=yes",
        ] {
            assert!(has_opt(&a, kv), "{kv}");
        }
        assert!(
            a.windows(2)
                .any(|w| w == ["-L", "127.0.0.1:8080:10.0.0.5:80"])
        );
        assert!(a.windows(2).any(|w| w == ["-p", "2222"]));
        assert!(
            a.windows(2)
                .any(|w| w == ["-J", "j1@a.example,j2@b.example:2206"])
        );
        // A path with a space stays one argv element: there is no shell to split it.
        assert!(
            a.windows(2)
                .any(|w| w == ["-i", "/Users/me/My Keys/id_ed25519"])
        );
        assert!(!a.iter().any(|x| x.contains("Control")));
        // Everything after `--` is the destination only.
        assert_eq!(a.iter().filter(|x| *x == "--").count(), 1);
    }

    /// REG-296, review R2 N1: a tunnel through a team's session hands the host nothing of the ssh config.
    #[test]
    fn a_teams_carrier_gets_the_switches_by_name() {
        let t = local("a", 8080);
        let team = SshVia {
            team: true,
            ..via("ops@db1")
        };
        let a = ssh_args(&t, &team, None).unwrap();
        let own = ssh_args(&t, &via("ops@db1"), None).unwrap();
        for o in TEAM_OPTIONS {
            assert!(has_opt(&a, o), "{o}");
            assert!(!has_opt(&own, o), "{o}");
        }
        // It would clear the tunnel's own forward too.
        assert!(!a.iter().any(|x| x.contains("ClearAllForwardings")));
        assert_eq!(allowed(&t).forwards, ["-L", "127.0.0.1:8080:10.0.0.5:80"]);
        assert!(a.windows(2).any(|w| w == allowed(&t).forwards));
    }

    #[test]
    fn a_certificate_is_one_quoted_option_everywhere() {
        let mut v = via("h");
        v.certificate_file = Some("~/my keys/100%-cert.pub".into());
        let want = "CertificateFile=\"~/my keys/100%%-cert.pub\"";
        assert!(has_opt(
            &ssh_args(&local("a", 8080), &v, None).unwrap(),
            want
        ));
        let a = crate::stdio::stdio_args(&v, "10.0.0.5", 80, None).unwrap();
        assert!(has_opt(&a, want));
        // Read back with `ssh -G` (OpenSSH 10.3): each is the path on the left again.
        for (path, said) in [
            (r"\\srv\share\c.pub", r"\\\srv\share\c.pub"),
            (r"C:\Users\me\c.pub", r"C:\Users\me\c.pub"),
            (r"/a\'b.pub", r"/a\\'b.pub"),
            (r"C:\certs\", r"C:\certs\\"),
        ] {
            let o = crate::certificate_option(path).unwrap();
            assert_eq!(o, format!("CertificateFile=\"{said}\""));
        }
        for bad in ["", " ", "a\"b", "a\nb", "${HOME}/c.pub"] {
            v.certificate_file = Some(bad.into());
            assert!(ssh_args(&local("a", 8080), &v, None).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn remote_dynamic_and_ipv6_specs() {
        let mut r = local("r", 9000);
        r.kind = Kind::Remote;
        r.bind_host = "::1".into();
        r.target_host = Some("2001:db8::5".into());
        r.target_port = Some(443);
        let a = ssh_args(&r, &via("[2001:db8::1]"), None).expect("valid");
        assert!(
            a.windows(2)
                .any(|w| w == ["-R", "[::1]:9000:[2001:db8::5]:443"])
        );
        assert_eq!(a.last().map(String::as_str), Some("2001:db8::1"));
        let d = Tunnel::new("s", Kind::Dynamic, 1080, Via::Session("x".into()));
        let a = ssh_args(&d, &via("h"), None).expect("valid");
        assert!(a.windows(2).any(|w| w == ["-D", "127.0.0.1:1080"]));
        assert!(!a.iter().any(|x| x == "-L" || x == "-R"));
    }

    #[test]
    fn control_socket_options_are_private_and_foreground() {
        let t = local("a", 8080);
        let dir = PathBuf::from("/tmp/odd%dir");
        let cp = control_path(&dir, &t.id);
        let a = ssh_args(&t, &via("h"), Some(&cp)).expect("valid");
        // The literal `%` is doubled for ssh; the separator is the platform's (`\\` on Windows, CI windows-latest).
        assert!(cp.starts_with(&dir));
        assert!(has_opt(
            &a,
            &format!(
                "ControlPath={}",
                cp.display().to_string().replace('%', "%%")
            )
        ));
        assert!(has_opt(&a, "ControlMaster=yes"));
        assert!(has_opt(&a, "ControlPersist=no"));
        // Stable, short, path-safe and distinct per tunnel.
        assert_eq!(control_path(&dir, "t-1"), control_path(&dir, "t-1"));
        assert_ne!(control_path(&dir, "t-1"), control_path(&dir, "t-2"));
        assert_eq!(
            control_path(&dir, "../../etc/passwd").parent(),
            Some(dir.as_path())
        );
        assert_eq!(cp.file_name().map(|f| f.len()), Some(16));
    }

    #[test]
    fn invalid_input_never_becomes_args() {
        let mut t = local("a", 8080);
        assert!(ssh_args(&t, &via("-oProxyCommand=evil"), None).is_err());
        assert!(ssh_args(&t, &via("host;reboot"), None).is_err());
        t.target_host = Some("-oProxyCommand=x".into());
        assert!(ssh_args(&t, &via("h"), None).is_err());
    }

    #[test]
    fn display_command_quotes_but_is_never_executed() {
        let mut v = via("ops@bastion.example");
        v.identity_file = Some("~/my key".into());
        let s = command_line(&local("a", 8080), &v).expect("valid");
        assert!(s.starts_with("ssh -N "), "{s}");
        assert!(s.contains("'~/my key'"), "{s}");
        assert!(
            s.ends_with("-L 127.0.0.1:8080:10.0.0.5:80 -- ops@bastion.example"),
            "{s}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn control_dir_is_private() {
        use std::os::unix::fs::PermissionsExt;
        if let Some(dir) = control_dir() {
            let mode = std::fs::metadata(&dir).expect("dir").permissions().mode();
            assert_eq!(mode & 0o777, 0o700);
            assert!(control_path(&dir, "t-x").as_os_str().len() < 104);
        }
        // A world-writable or foreign location is refused, never used.
        let home = std::env::temp_dir().join(format!("myxterm-tun-home-{}", std::process::id()));
        std::fs::create_dir_all(&home).expect("home");
        let target = home.join("elsewhere");
        std::fs::create_dir_all(&target).expect("target");
        let link = home.join("link");
        let _ = std::os::unix::fs::symlink(&target, &link);
        assert_eq!(secure_dir(&home, link), None, "symlinks are refused");
        let ok = secure_dir(&home, home.join("tun")).expect("plain dir");
        assert_eq!(
            std::fs::metadata(&ok).expect("ok").permissions().mode() & 0o777,
            0o700
        );
        let _ = std::fs::remove_dir_all(&home);
    }
}
