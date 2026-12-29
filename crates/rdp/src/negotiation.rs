//! X.224 security negotiation ([MS-RDPBCGR] 2.2.1.1.1 RDP Negotiation Request, 2.2.1.2.1 Response): what a session
//! asks for and whether the server's answer is acceptable. Pure functions on the raw `requestedProtocols` /
//! `selectedProtocol` bits, so the matrix is unit-tested here and the helper applies the same rules.
//!
//! The selection arrives in cleartext before TLS: anyone on the path can forge it. So a refusal never weakens a
//! setting by itself (the app words the advice, RDP_TLS_GFX_R1 A-3), and on the TLS path the app keeps a per-host
//! record of what the server did before ([`crate::host_security`]).
//!
//! Standard RDP Security (`PROTOCOL_RDP`, selected = 0) is refused by default. It is requested only when a profile
//! explicitly selects it; the caller uses IronRDP's legacy RC4 path and obtains per-connection consent because the
//! server is not authenticated and can choose no encryption.

/// `PROTOCOL_RDP`: Standard RDP Security (the empty set).
pub const PROTOCOL_RDP: u32 = 0x0000_0000;
/// TLS 1.0+ without CredSSP.
pub const PROTOCOL_SSL: u32 = 0x0000_0001;
/// CredSSP (NLA).
pub const PROTOCOL_HYBRID: u32 = 0x0000_0002;
pub const PROTOCOL_RDSTLS: u32 = 0x0000_0004;
/// CredSSP with the Early User Authorization Result PDU.
pub const PROTOCOL_HYBRID_EX: u32 = 0x0000_0008;
pub const PROTOCOL_RDSAAD: u32 = 0x0000_0010;

/// The per-session RDP security policy.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum NlaPolicy {
    /// Offer NLA and TLS; the server picks. NLA whenever the server can do it; TLS without NLA goes through the
    /// app's per-host consent ([`crate::host_security`]). The default (RDP_TLS_GFX_R1 Q1, with the host record).
    #[default]
    Prefer,
    /// Offer NLA only; anything else is refused before TLS.
    Require,
    /// Standard RDP Security only. The caller must explicitly opt in, use the RC4 path, and warn that the server
    /// isn't authenticated and may choose no encryption.
    Standard,
}

/// The `requestedProtocols` of the X.224 Connection Request for `policy`.
pub fn requested(policy: NlaPolicy) -> u32 {
    match policy {
        NlaPolicy::Require => PROTOCOL_HYBRID | PROTOCOL_HYBRID_EX,
        NlaPolicy::Prefer => PROTOCOL_SSL | PROTOCOL_HYBRID | PROTOCOL_HYBRID_EX,
        NlaPolicy::Standard => PROTOCOL_RDP,
    }
}

/// How the connection continues after the X.224 confirm.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Path {
    /// TLS, then CredSSP: the password goes to CredSSP.
    Nla,
    /// TLS only: the password (if any) goes into the Client Info PDU, after the app's consent for this host.
    Tls,
    /// Standard RDP Security with the legacy key exchange; server identity is not authenticated.
    Standard,
}

/// Why the server's selection is refused. Each carries the raw selected value so the card can name it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The server selected Standard RDP Security.
    StandardSecurity,
    /// NLA is required and the server selected TLS without it.
    NlaRequired { selected: u32 },
    /// Anything else: more than one protocol, RDSTLS, RDSAAD, an unknown bit, or a protocol not requested.
    NotRequested { selected: u32 },
}

/// Whether the server's `selected` protocol is acceptable under `policy`. The selected value must exactly match a
/// protocol that policy requested; Standard RDP Security is accepted only for the explicit Standard policy.
pub fn decide(policy: NlaPolicy, selected: u32) -> Result<Path, Refusal> {
    match selected {
        PROTOCOL_RDP if policy == NlaPolicy::Standard => Ok(Path::Standard),
        PROTOCOL_RDP => Err(Refusal::StandardSecurity),
        PROTOCOL_HYBRID | PROTOCOL_HYBRID_EX if policy != NlaPolicy::Standard => Ok(Path::Nla),
        PROTOCOL_HYBRID | PROTOCOL_HYBRID_EX => Err(Refusal::NotRequested { selected }),
        PROTOCOL_SSL => match policy {
            NlaPolicy::Prefer => Ok(Path::Tls),
            NlaPolicy::Require => Err(Refusal::NlaRequired { selected }),
            NlaPolicy::Standard => Err(Refusal::NotRequested { selected }),
        },
        _ => Err(Refusal::NotRequested { selected }),
    }
}

/// The protocol names for a card, e.g. "PROTOCOL_SSL (TLS without NLA)". Unknown bits are shown in hex.
pub fn describe(selected: u32) -> String {
    if selected == PROTOCOL_RDP {
        return "PROTOCOL_RDP (Standard RDP Security)".into();
    }
    const NAMES: &[(u32, &str)] = &[
        (PROTOCOL_SSL, "PROTOCOL_SSL (TLS without NLA)"),
        (PROTOCOL_HYBRID, "PROTOCOL_HYBRID (NLA)"),
        (PROTOCOL_RDSTLS, "PROTOCOL_RDSTLS"),
        (PROTOCOL_HYBRID_EX, "PROTOCOL_HYBRID_EX (NLA)"),
        (PROTOCOL_RDSAAD, "PROTOCOL_RDSAAD"),
    ];
    let mut parts: Vec<String> = NAMES
        .iter()
        .filter(|(bit, _)| selected & bit != 0)
        .map(|(_, n)| (*n).to_string())
        .collect();
    let known = NAMES.iter().fold(0, |a, (b, _)| a | b);
    if selected & !known != 0 {
        parts.push(format!("unknown 0x{:08x}", selected & !known));
    }
    parts.join(" + ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secure_defaults_never_include_standard_security() {
        assert_eq!(
            requested(NlaPolicy::Require),
            PROTOCOL_HYBRID | PROTOCOL_HYBRID_EX
        );
        assert_eq!(
            requested(NlaPolicy::Prefer),
            PROTOCOL_SSL | PROTOCOL_HYBRID | PROTOCOL_HYBRID_EX
        );
        assert_ne!(requested(NlaPolicy::Prefer), PROTOCOL_RDP);
        assert_eq!(NlaPolicy::default(), NlaPolicy::Prefer);
    }

    #[test]
    fn standard_security_requires_explicit_policy() {
        assert_eq!(requested(NlaPolicy::Standard), PROTOCOL_RDP);
        assert_eq!(
            decide(NlaPolicy::Standard, PROTOCOL_RDP),
            Ok(Path::Standard)
        );
        for policy in [NlaPolicy::Require, NlaPolicy::Prefer] {
            assert_eq!(decide(policy, PROTOCOL_RDP), Err(Refusal::StandardSecurity));
        }
        for selected in [PROTOCOL_SSL, PROTOCOL_HYBRID, PROTOCOL_HYBRID_EX] {
            assert!(matches!(
                decide(NlaPolicy::Standard, selected),
                Err(Refusal::NotRequested { .. })
            ));
        }
    }

    /// Negotiation matrix for the normal secure policies.
    #[test]
    fn negotiation_matrix() {
        use NlaPolicy::*;
        use Path::*;
        type Outcome = Result<Path, Refusal>;
        let rows: &[(u32, Outcome, Outcome)] = &[
            // selected, Require, Prefer
            (
                PROTOCOL_RDP,
                Err(Refusal::StandardSecurity),
                Err(Refusal::StandardSecurity),
            ),
            (
                PROTOCOL_SSL,
                Err(Refusal::NlaRequired {
                    selected: PROTOCOL_SSL,
                }),
                Ok(Tls),
            ),
            (PROTOCOL_HYBRID, Ok(Nla), Ok(Nla)),
            (PROTOCOL_HYBRID_EX, Ok(Nla), Ok(Nla)),
        ];
        for (sel, req, pre) in rows {
            assert_eq!(decide(Require, *sel), *req, "require, selected {sel:#x}");
            assert_eq!(decide(Prefer, *sel), *pre, "prefer, selected {sel:#x}");
        }
        // Two bits, protocols never requested, unknown bits: refused under both, naming the raw value.
        for sel in [
            PROTOCOL_HYBRID | PROTOCOL_HYBRID_EX,
            PROTOCOL_SSL | PROTOCOL_HYBRID,
            PROTOCOL_SSL | PROTOCOL_HYBRID_EX,
            PROTOCOL_RDSTLS,
            PROTOCOL_RDSAAD,
            0x0000_0020,
            0x8000_0000,
            PROTOCOL_HYBRID | 0x0100_0000,
        ] {
            for p in [Require, Prefer] {
                assert_eq!(
                    decide(p, sel),
                    Err(Refusal::NotRequested { selected: sel }),
                    "{p:?} {sel:#x}"
                );
            }
        }
    }

    #[test]
    fn descriptions_name_the_protocol_and_keep_unknown_bits() {
        assert_eq!(describe(PROTOCOL_SSL), "PROTOCOL_SSL (TLS without NLA)");
        assert_eq!(
            describe(PROTOCOL_RDP),
            "PROTOCOL_RDP (Standard RDP Security)"
        );
        assert_eq!(
            describe(PROTOCOL_SSL | PROTOCOL_HYBRID),
            "PROTOCOL_SSL (TLS without NLA) + PROTOCOL_HYBRID (NLA)"
        );
        assert_eq!(describe(0x8000_0000), "unknown 0x80000000");
    }
}
