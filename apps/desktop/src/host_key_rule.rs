//! When replacing or removing a recorded host key needs its fingerprint typed (UI_SPEC §5, HOST_KEY_REPLACE_R1 M5,
//! M6): the host is PROD for somebody (a PROD session has this host and port as its target or goes through it as a
//! jump), or "Always type the fingerprint" is on. The workspace keeps the rule current with the saved sessions, the
//! environment labels and the setting; the sign-in card and the known-hosts page read it. Without a rule (no sessions
//! file could be read) every host counts as PROD.

use gpui::App;
use myxterm_sessions::{Entry, Kind};
use myxterm_ssh::{HostsView, KnownHostLine};
use std::collections::HashSet;

/// The setting's id (settings_page.rs): a policy that locks it turns it on, never off.
pub(crate) const SETTING: &str = "always_type_fingerprint";

/// Hashed names tested against PROD hosts at most (one HMAC each) on the UI thread; beyond that the line counts as PROD.
const MAX_HASH_TESTS: usize = 20_000;

/// Whether the fingerprint is typed everywhere: the user's setting, or a policy lock (which can only tighten).
pub(crate) fn always_types(setting: bool, locked: bool) -> bool {
    setting || locked
}

#[derive(Default, Clone)]
pub(crate) struct HostKeyRule {
    /// Host (lower case) and SSH port of every PROD session's target and jumps. `None`: not known.
    prod: Option<HashSet<(String, u16)>>,
    /// The same for the certificates of PROD desktops, the gateways in front of them, and file servers.
    certificates: HashSet<(String, u16)>,
    /// Every host of a PROD session, whatever it speaks and on whatever port.
    names: HashSet<String>,
    always: bool,
}

impl gpui::Global for HostKeyRule {}

fn at(host: &str, port: u16) -> (String, u16) {
    (host.trim().to_ascii_lowercase(), port)
}

/// The SSH hosts `e` signs in to: its target and its jumps.
fn ssh_hosts(e: &Entry, out: &mut HashSet<(String, u16)>) {
    if matches!(e.kind, Kind::Ssh | Kind::Mosh) && !e.host.trim().is_empty() {
        out.insert(at(&e.host, e.port.unwrap_or(22)));
    }
    for hop in e.jump.iter().flat_map(|j| j.split(',')) {
        if let Ok((_, host, port)) = crate::connect::parse_destination(hop.trim()) {
            out.insert(at(&host, port.unwrap_or(22)));
        }
    }
}

/// Where the certificate of `e` is pinned: the server itself, and the Remote Desktop gateway in front of it.
fn certificate_hosts(e: &Entry, out: &mut HashSet<(String, u16)>) {
    match e.kind {
        Kind::Rdp => {}
        // The pin's own host and port, as the sign-in makes them. A session it can't use signs in nowhere, so it has none.
        Kind::Ftp | Kind::S3 => {
            if let Ok(t) = myxterm_file_login::Target::of(e) {
                let (host, port) = t.host_port();
                out.insert(at(&host, port));
            }
            return;
        }
        Kind::Ssh
        | Kind::Mosh
        | Kind::Local
        | Kind::Serial
        | Kind::Telnet
        | Kind::Rlogin
        | Kind::Vnc
        | Kind::Web => return,
    }
    if !e.host.trim().is_empty() {
        out.insert(at(&e.host, e.port.unwrap_or(myxterm_sessions::RDP_PORT)));
    }
    if let Some(g) = &e.desktop.gateway
        && !g.host.trim().is_empty()
    {
        out.insert(at(&g.host, g.port.unwrap_or(443)));
    }
}

impl HostKeyRule {
    /// The rule for `sessions` (`None`: they couldn't be read, so every host counts as PROD).
    pub fn new(sessions: Option<&[&Entry]>, always: bool) -> HostKeyRule {
        let prod = sessions.map(|sessions| {
            let mut out = HashSet::new();
            for e in sessions.iter().filter(|e| e.is_prod()) {
                ssh_hosts(e, &mut out);
                // A PROD desktop reached through a saved SSH session goes through that session's hosts.
                if let Some(via) = &e.desktop.tunnel_via
                    && let Some(via) = sessions.iter().find(|v| v.id == *via)
                {
                    ssh_hosts(via, &mut out);
                }
            }
            out
        });
        let mut certificates = HashSet::new();
        for e in sessions
            .iter()
            .flat_map(|s| s.iter())
            .filter(|e| e.is_prod())
        {
            certificate_hosts(e, &mut certificates);
        }
        let names = (prod.iter().flatten().chain(&certificates))
            .map(|(host, _)| host.clone())
            .chain(
                (sessions.iter().flat_map(|s| s.iter()))
                    .filter(|e| e.is_prod() && !e.host.trim().is_empty())
                    .map(|e| at(&e.host, 0).0),
            )
            .collect();
        HostKeyRule {
            prod,
            names,
            certificates,
            always,
        }
    }

    pub fn of(cx: &App) -> HostKeyRule {
        cx.try_global::<HostKeyRule>().cloned().unwrap_or_default()
    }

    /// A PROD session has `host:port` as its target or as a jump.
    pub fn is_prod(&self, host: &str, port: u16) -> bool {
        self.prod
            .as_ref()
            .is_none_or(|p| p.contains(&at(host, port)))
    }

    /// A PROD session goes to `host` or through it, on any port.
    pub fn is_prod_name(&self, host: &str) -> bool {
        self.prod.is_none() || self.names.contains(&at(host, 0).0)
    }

    /// Whether the fingerprint is typed to replace the key of `host:port`.
    pub fn types(&self, host: &str, port: u16) -> bool {
        self.always || self.is_prod(host, port)
    }

    /// A PROD session checks the certificate of `host:port`.
    pub fn is_prod_certificate(&self, host: &str, port: u16) -> bool {
        self.prod.is_none() || self.certificates.contains(&at(host, port))
    }

    /// Whether the end of the fingerprint is typed to replace the trusted certificate of `host:port`.
    pub fn types_certificate(&self, host: &str, port: u16) -> bool {
        self.always || self.is_prod_certificate(host, port)
    }

    /// Whether the fingerprint is typed to remove `lines` (M6): one is for a PROD host, or has a wildcard or a negation
    /// (it may cover hosts no session names).
    pub fn types_to_remove(&self, lines: &[KnownHostLine]) -> bool {
        let Some(prod) = &self.prod else {
            return true;
        };
        let hashed = lines
            .iter()
            .filter(|l| matches!(l.hosts, HostsView::Hashed))
            .count();
        self.always
            || hashed.saturating_mul(prod.len()) > MAX_HASH_TESTS
            || lines.iter().any(|l| {
                let pattern = match &l.hosts {
                    HostsView::Hashed => false,
                    HostsView::Names(n) => n
                        .iter()
                        .any(|n| n.starts_with('!') || n.contains(['*', '?'])),
                };
                pattern || prod.iter().any(|(h, p)| l.matches(h, *p))
            })
    }
}

/// A folder for one test's known_hosts files, removed at its end.
#[cfg(test)]
pub(crate) struct TestDir(pub std::path::PathBuf);

#[cfg(test)]
impl TestDir {
    pub fn new() -> TestDir {
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let d = std::env::temp_dir().join(format!("myxterm-hostkey-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&d).expect("test folder");
        TestDir(d)
    }

    /// `known_hosts` in it, holding `text`.
    pub fn known_hosts(&self, text: &str) -> std::path::PathBuf {
        let p = self.0.join("known_hosts");
        std::fs::write(&p, text).expect("known_hosts");
        p
    }
}

#[cfg(test)]
impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(id: &str, host: &str, env: Option<&str>) -> Entry {
        Entry {
            id: id.into(),
            host: host.into(),
            environment: env.map(str::to_string),
            ..Entry::default()
        }
    }

    /// HOST_KEY_REPLACE_R1 test 14: PROD by another saved session on the same host and port, by a PROD session that
    /// uses the host as a jump, and by the setting; the port counts, and untagged is not PROD.
    #[test]
    fn a_host_is_prod_when_any_prod_session_uses_it() {
        let mut via = session("a", "app1.lab.example", Some("prod"));
        via.jump = Some("ops@Bastion.lab.example:2222, gw.lab.example".into());
        let mut other = session("b", "DB1.lab.example", Some("prod"));
        other.port = Some(2200);
        let plain = session("c", "plain.lab.example", None);
        let mut desktop = session("d", "win1.lab.example", Some("prod"));
        desktop.kind = Kind::Vnc;
        desktop.desktop.tunnel_via = Some("e".into());
        let carrier = session("e", "carrier.lab.example", Some("lab"));
        let rule = HostKeyRule::new(Some(&[&via, &other, &plain, &desktop, &carrier]), false);
        for (host, port, typed) in [
            ("app1.lab.example", 22, true),
            ("bastion.lab.example", 2222, true),
            ("bastion.lab.example", 22, false),
            ("GW.lab.example", 22, true),
            ("db1.lab.example", 2200, true),
            ("db1.lab.example", 22, false),
            ("plain.lab.example", 22, false),
            ("quick-connect.lab.example", 22, false),
            ("carrier.lab.example", 22, true),
            ("win1.lab.example", 22, false),
        ] {
            assert_eq!(rule.types(host, port), typed, "{host}:{port}");
        }
    }

    /// A PROD file server is found under the host and port its certificate is pinned with.
    #[test]
    fn the_certificate_of_a_prod_file_server_is_prod() {
        let mut ftp = session("a", "Files.lab.example", Some("prod"));
        ftp.kind = Kind::Ftp;
        let mut s3 = session("b", "s3.lab.example", Some("prod"));
        s3.kind = Kind::S3;
        s3.s3.service = myxterm_sessions::s3::S3Service::Custom;
        s3.s3.region = "us-east-1".into();
        s3.port = Some(9000);
        let rule = HostKeyRule::new(Some(&[&ftp, &s3]), false);
        for e in [&ftp, &s3] {
            let (host, port) = myxterm_file_login::Target::of(e).unwrap().host_port();
            assert!(rule.types_certificate(&host, port), "{host}:{port}");
            assert!(!rule.types_certificate(&host, 1), "{host}");
        }
    }

    /// The setting types everywhere; a policy lock turns it on and never off; unknown sessions count as PROD.
    #[test]
    fn the_setting_and_a_lock_only_tighten() {
        assert!(HostKeyRule::new(Some(&[]), true).types("a.lab.example", 22));
        assert!(!HostKeyRule::new(Some(&[]), true).is_prod("a.lab.example", 22));
        assert!(HostKeyRule::new(None, false).types("a.lab.example", 22));
        assert!(HostKeyRule::default().types("a.lab.example", 22));
        assert!(!always_types(false, false) && always_types(true, false));
        assert!(always_types(false, true) && always_types(true, true));
    }
}
