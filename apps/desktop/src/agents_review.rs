//! What the start-up review counts and marks (MCP-001 step 3d, step-3 review M6, step-3d code review M3): the totals
//! and the loose items the human allows with one click, worked out without the UI so they can be tested.

use myxterm_agent_policy::EnvClass;
use myxterm_agent_policy::grants::{Grant, LegacyPin, ProfilePin};
use std::collections::HashSet;

/// The review's totals. A profile granted twice counts once; expired grants and suspended profiles reach nothing.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct Counts {
    pub lab: usize,
    pub stg: usize,
    /// Profiles that may sign in with a saved password.
    pub saved_password: usize,
    /// Profiles whose saved password may go to a port other than 22 (the human's tick, step-3 review M5).
    pub password_port: usize,
    /// Profiles that connect through a proxy or a proxy command.
    pub proxy: usize,
    /// Profiles with a legacy-algorithm switch on.
    pub legacy: usize,
    /// Grants that show host addresses to agents (the one field that changes `list_profiles` without a card).
    pub addresses: usize,
    pub expired: usize,
    pub suspended: usize,
}

/// The loose items of one profile, as tags on its row.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Loose {
    pub saved_password: bool,
    pub password_port: Option<u16>,
    pub proxy: bool,
    pub legacy: bool,
}

pub(crate) fn loose(p: &ProfilePin) -> Loose {
    let mut out = Loose {
        proxy: p.proxy.is_some() || !p.proxy_command.is_empty(),
        ..Loose::default()
    };
    for h in p.hops() {
        let password = h.credential.is_some() && h.methods.password;
        out.saved_password |= password;
        if password && h.port != 22 && h.password_to_port && out.password_port.is_none() {
            out.password_port = Some(h.port);
        }
        out.legacy |= h.legacy != LegacyPin::default();
    }
    out
}

/// The proxy of a pin as the row shows it: `socks5 host:port`, or the proxy command's words.
pub(crate) fn proxy_text(p: &ProfilePin) -> Option<String> {
    if let Some(x) = &p.proxy {
        return Some(format!("{} {}:{}", x.kind, x.host, x.port));
    }
    (!p.proxy_command.is_empty()).then(|| p.proxy_command.join(" "))
}

pub(crate) fn is_suspended(
    suspended: &[(String, String, bool)],
    grant: &str,
    profile: &str,
) -> bool {
    suspended.iter().any(|(g, p, _)| g == grant && p == profile)
}

pub(crate) fn counts(
    grants: &[Grant],
    suspended: &[(String, String, bool)],
    now: jiff::Timestamp,
) -> Counts {
    let mut c = Counts {
        suspended: suspended.len(),
        ..Counts::default()
    };
    let mut seen = HashSet::new();
    for g in grants {
        if g.is_expired(now) {
            c.expired += 1;
            continue;
        }
        if g.show_addresses {
            c.addresses += 1;
        }
        for p in &g.profiles {
            if is_suspended(suspended, &g.id, &p.profile_id) {
                continue;
            }
            // Reach: once per profile. Loose items: once per (grant, profile), since each grant pins its own path
            // and switches (step-3d recheck R1).
            if seen.insert(p.profile_id.as_str()) {
                match p.class() {
                    Some(EnvClass::Lab) => c.lab += 1,
                    Some(EnvClass::Stg) => c.stg += 1,
                    _ => {}
                }
            }
            let l = loose(p);
            c.saved_password += usize::from(l.saved_password);
            c.password_port += usize::from(l.password_port.is_some());
            c.proxy += usize::from(l.proxy);
            c.legacy += usize::from(l.legacy);
        }
    }
    c
}

/// A grant's expiry in the local time zone, minutes only; the stored text if it does not parse.
pub(crate) fn when(expires: &str) -> String {
    match expires.parse::<jiff::Timestamp>() {
        Ok(t) => t
            .to_zoned_datetime(jiff::tz::TimeZone::system())
            .strftime("%Y-%m-%d %H:%M")
            .to_string(),
        Err(_) => myxterm_agent_policy::text::sanitise_line(expires, 40),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use myxterm_agent_policy::grants::{
        AgentPin, Capability, HopPin, LabelPin, MethodsPin, ProxyPin, Scope,
    };

    fn hop(host: &str) -> HopPin {
        HopPin {
            host: host.into(),
            port: 22,
            user: "agent".into(),
            credential: None,
            identity_files: vec![],
            certificate_files: vec![],
            default_identities: true,
            identity_fingerprints: vec![],
            methods: MethodsPin {
                key_files: true,
                ..MethodsPin::default()
            },
            legacy: LegacyPin::default(),
            host_key: "ssh-ed25519 AAAA".into(),
            password_to_port: false,
        }
    }

    fn pin(id: &str, class: EnvClass) -> ProfilePin {
        ProfilePin {
            profile_id: id.into(),
            name: format!("web-{id}"),
            class: class.as_str().into(),
            label: LabelPin {
                tag: Some("lab".into()),
                production_like: false,
                lab_class: class == EnvClass::Lab,
            },
            engine: "builtin".into(),
            target: hop("web.example.test"),
            jumps: vec![],
            proxy: None,
            proxy_command: vec![],
            agent: AgentPin::Disabled,
            notes: String::new(),
        }
    }

    fn grant(id: &str, expires: &str, profiles: Vec<ProfilePin>) -> Grant {
        Grant {
            id: id.into(),
            client: "opencode-7f3a".into(),
            created: "2026-12-19T10:00:00Z".into(),
            expires: expires.into(),
            scope: Scope::Profile,
            capabilities: vec![Capability::Exec],
            show_addresses: false,
            max_output_bytes: None,
            timeout_s: None,
            profiles,
        }
    }

    const NOW: &str = "2026-12-19T10:30:00Z";
    const LATER: &str = "2026-12-19T11:00:00Z";
    const EARLIER: &str = "2026-12-19T10:00:00Z";

    #[test]
    fn expired_and_suspended_grants_reach_nothing_and_a_profile_counts_once() {
        let now: jiff::Timestamp = NOW.parse().unwrap();
        let mut shown = grant(
            "g1",
            LATER,
            vec![pin("p1", EnvClass::Lab), pin("p2", EnvClass::Stg)],
        );
        shown.show_addresses = true;
        let again = grant(
            "g2",
            LATER,
            vec![pin("p1", EnvClass::Lab), pin("p3", EnvClass::Lab)],
        );
        let old = grant("g3", EARLIER, vec![pin("p4", EnvClass::Stg)]);
        let suspended = vec![("g2".to_string(), "p3".to_string(), false)];
        let c = counts(&[shown, again, old], &suspended, now);
        assert_eq!(
            c,
            Counts {
                lab: 1,
                stg: 1,
                addresses: 1,
                expired: 1,
                suspended: 1,
                ..Counts::default()
            }
        );
    }

    /// Recheck R1: a second grant pinning the same profile with a proxy command counts as a loose item, while the
    /// profile is reached once.
    #[test]
    fn loose_items_count_per_grant_and_reach_per_profile() {
        let now: jiff::Timestamp = NOW.parse().unwrap();
        let plain = grant("g1", LATER, vec![pin("p1", EnvClass::Lab)]);
        let mut via = pin("p1", EnvClass::Lab);
        via.proxy_command = vec!["nc".into(), "%h".into(), "%p".into()];
        let second = grant("g2", LATER, vec![via.clone()]);
        let c = counts(&[plain, second], &[], now);
        assert_eq!((c.lab + c.stg, c.proxy), (1, 1));
        assert_eq!(proxy_text(&via).as_deref(), Some("nc %h %p"));
    }

    #[test]
    fn loose_items_are_found_on_any_hop() {
        let mut p = pin("p1", EnvClass::Lab);
        assert_eq!(loose(&p), Loose::default());
        let mut jump = hop("bastion.example.test");
        jump.port = 2222;
        jump.credential = Some("c1".into());
        jump.methods.password = true;
        jump.password_to_port = true;
        jump.legacy.sha1_kex = true;
        p.jumps.push(jump);
        p.proxy = Some(ProxyPin {
            kind: "socks5".into(),
            host: "proxy.example.test".into(),
            port: 1080,
            username: None,
            credential: None,
        });
        assert_eq!(
            loose(&p),
            Loose {
                saved_password: true,
                password_port: Some(2222),
                proxy: true,
                legacy: true,
            }
        );
        // A saved credential without the password method sends no password.
        let mut q = pin("p2", EnvClass::Lab);
        q.target.credential = Some("c2".into());
        assert!(!loose(&q).saved_password);
    }

    #[test]
    fn expiry_reads_as_local_minutes() {
        let s = when(LATER);
        assert_eq!(s.len(), "2026-12-19 11:00".len(), "{s}");
        assert!(
            s.starts_with("2026-12-19")
                || s.starts_with("2026-12-18")
                || s.starts_with("2026-12-20")
        );
        assert_eq!(when("not a time\u{1b}[2J"), "not a time");
    }
}
