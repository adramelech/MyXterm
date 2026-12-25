//! OpenSSH certificates (SSH-006, SSH_CERTIFICATES_R1): what is checked in one, and what is said about it.
//!
//! Nothing here does I/O except [`load_user_certificate`], and nothing reads the clock: the time is a parameter.
//!
//! - **Host certificates**: [`check_host_certificate`] holds the checks of OpenSSH's `sshkey_cert_check_host` plus the
//!   signature. Which authority may vouch for which host, and what is revoked, is decided by known_hosts
//!   ([`crate::KnownHosts::check_certificate`]), which calls it only for a certificate of an authority it names.
//! - **User certificates** are only described: the server decides whether one is good (its clock, its principals), so an
//!   expired one is still offered, and [`CertDoubt`] says after a refusal what is wrong with it as far as we can see.
//!
//! Every string that came out of a certificate is display-safe and bounded before it leaves this module.

use crate::keys::{MAX_KEY_FILE_BYTES, display_safe, read_small_file};
use russh::keys::ssh_key::certificate::CertType;
use russh::keys::ssh_key::public::KeyData;
use russh::keys::ssh_key::{Algorithm, Certificate, HashAlg};
use std::fmt;
use std::path::{Path, PathBuf};

/// A certificate with more principals than this is not searched for a host name (OpenSSH's own limit is 256).
const MAX_PRINCIPALS: usize = 256;
/// Principals named in a message; the rest is counted.
const SHOWN_PRINCIPALS: usize = 8;
/// The last second that is shown as a date (9999-12-31): anything later means "no end".
const LAST_DATE: u64 = 253_402_300_799;

/// `2026-12-31 10:00 UTC`, or `None` for a time that means "no end".
pub fn utc_minute(secs: u64) -> Option<String> {
    if secs > LAST_DATE {
        return None;
    }
    // Days to a civil date (proleptic Gregorian, era arithmetic).
    let (days, rest) = (secs / 86_400, secs % 86_400);
    let z = days + 719_468;
    let (era, doe) = (z / 146_097, z % 146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + u64::from(month <= 2);
    Some(format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02} UTC",
        rest / 3600,
        rest % 3600 / 60
    ))
}

fn when(secs: u64) -> String {
    utc_minute(secs).unwrap_or_else(|| "a time without a date".into())
}

/// What a certificate says about itself, for display. Not a statement that any of it is true.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CertSummary {
    /// The key ID its authority gave it.
    pub key_id: String,
    /// Sites revoke by serial number.
    pub serial: u64,
    /// The names it is for (at most eight); `more_principals` counts the rest.
    pub principals: Vec<String>,
    pub more_principals: usize,
    /// Seconds since 1970.
    pub valid_after: u64,
    pub valid_before: u64,
    /// SHA-256 fingerprint of the authority's key.
    pub authority: String,
}

impl CertSummary {
    pub(crate) fn of(cert: &Certificate) -> CertSummary {
        let names = cert.valid_principals();
        CertSummary {
            key_id: display_safe(cert.key_id()),
            serial: cert.serial(),
            principals: names
                .iter()
                .take(SHOWN_PRINCIPALS)
                .map(|p| display_safe(p))
                .collect(),
            more_principals: names.len().saturating_sub(SHOWN_PRINCIPALS),
            valid_after: cert.valid_after(),
            valid_before: cert.valid_before(),
            authority: fingerprint(cert.signature_key()),
        }
    }

    /// `alice, ops and 3 more`; empty for a certificate that names nobody.
    pub fn names(&self) -> String {
        let mut s = self.principals.join(", ");
        if self.more_principals > 0 {
            s.push_str(&format!(" and {} more", self.more_principals));
        }
        s
    }

    /// `valid until 2026-12-31 10:00 UTC`, or `without an end date`.
    pub fn validity(&self) -> String {
        match utc_minute(self.valid_before) {
            Some(t) => format!("valid until {t}"),
            None => "without an end date".into(),
        }
    }
}

pub(crate) fn fingerprint(key: &KeyData) -> String {
    key.fingerprint(HashAlg::Sha256).to_string()
}

// ---------------------------------------------------------------------------------------------------------------------
// Host certificates

/// A line of a known_hosts file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostsLine {
    pub path: PathBuf,
    /// 1-based.
    pub line: usize,
}

impl fmt::Display for HostsLine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} line {}", self.path.display(), self.line)
    }
}

/// Why a host that known_hosts puts under a certificate authority isn't trusted through it. Never a trusted host: what
/// follows is the ordinary check of its plain key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CertProblem {
    /// The server presented a plain key.
    NotPresented,
    /// The `@cert-authority` line's own key can't be read here, so no certificate was asked for (R1 C1).
    AuthorityUnreadable,
    /// Signed by an authority known_hosts doesn't name for this host.
    OtherAuthority {
        fingerprint: String,
    },
    /// The authority's signature uses an algorithm that isn't allowed (SHA-1 RSA).
    SignatureAlgorithm {
        algorithm: String,
    },
    /// A user certificate, or an unknown type.
    NotAHostCertificate,
    NotYetValid {
        from: u64,
    },
    Expired {
        on: u64,
    },
    /// A condition this client doesn't know; OpenSSH knows none for hosts either.
    CriticalOption {
        name: String,
    },
    /// Names no host (OpenSSH 10.3: matches nothing).
    NoPrincipals,
    /// For other hosts than the one asked for.
    OtherName {
        names: String,
    },
}

impl CertProblem {
    /// The certificate came from the very authority known_hosts names, and failed. The key it certifies belongs to
    /// somebody that authority knows, so it must not become a permanent pin (R1 M6): the cure is a good certificate.
    pub fn from_named_authority(&self) -> bool {
        match self {
            CertProblem::NotPresented
            | CertProblem::AuthorityUnreadable
            | CertProblem::OtherAuthority { .. } => false,
            CertProblem::SignatureAlgorithm { .. }
            | CertProblem::NotAHostCertificate
            | CertProblem::NotYetValid { .. }
            | CertProblem::Expired { .. }
            | CertProblem::CriticalOption { .. }
            | CertProblem::NoPrincipals
            | CertProblem::OtherName { .. } => true,
        }
    }
}

/// The reason as the end of a sentence ("… wasn't used: it is signed by another authority").
impl fmt::Display for CertProblem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CertProblem::NotPresented => write!(f, "the server didn't present a certificate"),
            CertProblem::AuthorityUnreadable => {
                write!(f, "MyXterm can't read the authority's key in known_hosts")
            }
            CertProblem::OtherAuthority { fingerprint } => {
                write!(f, "it is signed by another authority ({fingerprint})")
            }
            CertProblem::SignatureAlgorithm { algorithm } => write!(
                f,
                "its signature uses an algorithm that isn't allowed ({algorithm})"
            ),
            CertProblem::NotAHostCertificate => write!(f, "it isn't a host certificate"),
            CertProblem::NotYetValid { from } => write!(
                f,
                "by this computer's clock it is valid only from {}",
                when(*from)
            ),
            CertProblem::Expired { on } => {
                write!(f, "by this computer's clock it expired on {}", when(*on))
            }
            CertProblem::CriticalOption { name } => {
                write!(f, "it has a condition MyXterm doesn't know ({name})")
            }
            CertProblem::NoPrincipals => write!(f, "it names no host"),
            CertProblem::OtherName { names } => write!(f, "it is for {names}, not for this name"),
        }
    }
}

/// A certificate of the named authority whose signature gives no answer to build on. Always refused, without a question.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum BadCertificate {
    WrongSignature,
    /// This build has no way to check it (the authority's key type or size).
    CannotCheck(String),
}

impl fmt::Display for BadCertificate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BadCertificate::WrongSignature => {
                write!(f, "the signature on its certificate doesn't verify")
            }
            BadCertificate::CannotCheck(why) => {
                write!(
                    f,
                    "this version of MyXterm can't check its certificate ({why})"
                )
            }
        }
    }
}

/// What known_hosts and the certificate say together ([`crate::KnownHosts::check_certificate`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum HostCertCheck {
    /// Every check passed.
    Trusted {
        /// The `@cert-authority` line.
        line: HostsLine,
        /// A principal is exactly the host's name, not a pattern: only then may a stored secret follow (R1 S2).
        exact_name: bool,
    },
    /// Doesn't count; the certified key goes through the ordinary check.
    Unusable(CertProblem),
    /// The certified key or the authority's key (this fingerprint) is `@revoked`. Always refused.
    Revoked(String),
    /// An `@revoked` line for the host can't be read. Always refused.
    Unverifiable { line: usize, reason: String },
    /// Always refused.
    Bad(BadCertificate),
}

/// The algorithms an authority may sign with: OpenSSH's default `CASignatureAlgorithms`. Never SHA-1, whatever legacy
/// switch a session has.
fn signature_allowed(alg: &Algorithm) -> bool {
    matches!(
        alg,
        Algorithm::Ed25519
            | Algorithm::Ecdsa { .. }
            | Algorithm::SkEd25519
            | Algorithm::SkEcdsaSha2NistP256
            | Algorithm::Rsa { hash: Some(_) }
    )
}

/// The authority's signature over the certificate.
fn check_signature(cert: &Certificate) -> Result<(), BadCertificate> {
    let ca = cert.signature_key();
    match (ca.algorithm(), ca) {
        (
            Algorithm::Ed25519
            | Algorithm::Ecdsa { .. }
            | Algorithm::SkEd25519
            | Algorithm::SkEcdsaSha2NistP256,
            _,
        ) => {}
        // The sizes the RSA verifier takes; anything else would look like a wrong signature.
        (Algorithm::Rsa { .. }, KeyData::Rsa(k)) if (1024..=8192).contains(&k.key_size()) => {}
        (Algorithm::Rsa { .. }, KeyData::Rsa(k)) => {
            return Err(BadCertificate::CannotCheck(format!(
                "{}-bit RSA authority key",
                k.key_size()
            )));
        }
        (other, _) => {
            return Err(BadCertificate::CannotCheck(format!(
                "{} authority key",
                display_safe(other.as_str())
            )));
        }
    }
    // The crate's public check, asked about a second at which the certificate is valid, for the authority it names: what
    // is left to fail is the signature. The caller has compared the authority's key and refuses an empty validity.
    cert.validate_at(cert.valid_after(), &[ca.fingerprint(HashAlg::Sha256)])
        .map_err(|_| BadCertificate::WrongSignature)
}

/// The certificate's own checks, for one that names an authority that may vouch for `host`. The algorithm and an empty
/// validity are judged before the signature, so such a certificate may not come from that authority at all; it opens
/// nothing either way. `Ok(exact)`: good; `exact` when
/// a principal is the literal name.
pub(crate) fn check_host_certificate(
    cert: &Certificate,
    host: &str,
    now: u64,
) -> Result<bool, HostCertCheck> {
    let no = |p| Err(HostCertCheck::Unusable(p));
    let alg = cert.signature().algorithm();
    if !signature_allowed(&alg) {
        return no(CertProblem::SignatureAlgorithm {
            algorithm: display_safe(alg.as_str()),
        });
    }
    let time = || {
        if now < cert.valid_after() {
            Some(CertProblem::NotYetValid {
                from: cert.valid_after(),
            })
        } else if now >= cert.valid_before() {
            Some(CertProblem::Expired {
                on: cert.valid_before(),
            })
        } else {
            None
        }
    };
    if cert.valid_after() >= cert.valid_before() {
        // Never valid at any time, so one of the two always applies.
        return no(time().unwrap_or(CertProblem::Expired {
            on: cert.valid_before(),
        }));
    }
    check_signature(cert).map_err(HostCertCheck::Bad)?;
    if cert.cert_type() != CertType::Host {
        return no(CertProblem::NotAHostCertificate);
    }
    if let Some(p) = time() {
        return no(p);
    }
    if let Some(name) = cert.critical_options().keys().next() {
        return no(CertProblem::CriticalOption {
            name: display_safe(name),
        });
    }
    let names = cert.valid_principals();
    if names.is_empty() {
        return no(CertProblem::NoPrincipals);
    }
    // The name asked for, lower-cased, without the port; the certificate's names as they are (OpenSSH).
    let host = host.to_ascii_lowercase();
    let mut matched = false;
    for p in names.iter().take(MAX_PRINCIPALS) {
        if *p == host && !p.contains(['*', '?']) {
            return Ok(true);
        }
        matched |= crate::known_hosts::wildcard_match(host.as_bytes(), p.as_bytes());
    }
    if matched {
        Ok(false)
    } else {
        no(CertProblem::OtherName {
            names: CertSummary::of(cert).names(),
        })
    }
}

/// Why a certified host still gets no stored secret on this connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CertifiedHold {
    /// known_hosts records another key for this host, on this line (R1 M2).
    KeyDiffers { line: usize },
    /// This line may record a key for the host, but it can't be read.
    LineUnreadable { line: usize },
    /// The certificate names the host only through a pattern: any host of that authority could hold one (R1 S2).
    PatternName,
}

impl fmt::Display for CertifiedHold {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CertifiedHold::KeyDiffers { line } => {
                write!(
                    f,
                    "known_hosts line {line} records another key for this host"
                )
            }
            CertifiedHold::LineUnreadable { line } => write!(
                f,
                "known_hosts line {line} names this host and its key can't be read"
            ),
            CertifiedHold::PatternName => write!(
                f,
                "its certificate names this host only through a pattern, so other hosts could hold the same one"
            ),
        }
    }
}

/// How a hop was trusted through its certificate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostCertificate {
    pub summary: CertSummary,
    /// The `@cert-authority` line it was trusted through.
    pub line: HostsLine,
    /// `Some`: connected, but not a host known before ([`crate::HostKeyStatus::CertifiedUnproven`]).
    pub hold: Option<CertifiedHold>,
}

impl fmt::Display for HostCertificate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "host certificate \"{}\" from the authority {}, {}, trusted through {}",
            self.summary.key_id,
            self.summary.authority,
            self.summary.validity(),
            self.line
        )
    }
}

/// A host under a certificate authority that didn't prove itself with a certificate: what its first-use question must say.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthorityGap {
    /// The `@cert-authority` line that covers the host.
    pub line: HostsLine,
    pub problem: CertProblem,
}

impl AuthorityGap {
    /// Whether the plain key may be saved. Not when the named authority's own certificate failed (R1 M6).
    pub fn may_save(&self) -> bool {
        !self.problem.from_named_authority()
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// User certificates

/// Why a certificate file was never offered to the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CertFileProblem {
    NotFound,
    /// Not readable, too large, or not a certificate this build reads and writes back unchanged (R1 S9).
    Unreadable,
    /// It certifies a server.
    HostCertificate,
    /// Beside a key it doesn't belong to.
    OtherKey,
    /// Chosen for the session, but no key file or agent key belongs to it.
    NoKey,
    /// The server would take it, but its private key gave no signature.
    CannotSign,
}

impl CertFileProblem {
    /// The end of "The certificate … wasn't used: …".
    pub fn phrase(self) -> &'static str {
        match self {
            CertFileProblem::NotFound => "file not found",
            CertFileProblem::Unreadable => "it can't be read",
            CertFileProblem::HostCertificate => "it is a host certificate",
            CertFileProblem::OtherKey => "it is for another key",
            CertFileProblem::CannotSign => "its private key couldn't sign",
            CertFileProblem::NoKey => "none of the keys this session uses belongs to it",
        }
    }
}

/// Reads a user certificate (`<key>-cert.pub`): a regular file of at most 64 KiB. Blocking.
pub(crate) fn load_user_certificate(path: &Path) -> Result<Certificate, CertFileProblem> {
    let bytes = read_small_file(path, MAX_KEY_FILE_BYTES).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            CertFileProblem::NotFound
        } else {
            CertFileProblem::Unreadable
        }
    })?;
    let text = std::str::from_utf8(&bytes).map_err(|_| CertFileProblem::Unreadable)?;
    parse_user_certificate(text)
}

fn parse_user_certificate(text: &str) -> Result<Certificate, CertFileProblem> {
    let text = text.trim_start_matches('\u{feff}').trim();
    let cert = Certificate::from_openssh(text).map_err(|_| CertFileProblem::Unreadable)?;
    // It is sent re-encoded, so it must come out as it went in, or the server would refuse it without a reason.
    let same = text
        .split_whitespace()
        .nth(1)
        .and_then(|b| data_encoding::BASE64.decode(b.as_bytes()).ok())
        .is_some_and(|raw| cert.to_bytes().is_ok_and(|ours| ours == raw));
    if !same {
        return Err(CertFileProblem::Unreadable);
    }
    if cert.cert_type() != CertType::User {
        return Err(CertFileProblem::HostCertificate);
    }
    Ok(cert)
}

/// What looks wrong with a user certificate from here. The server decides; this only explains a refusal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CertDoubt {
    Expired,
    NotYetValid,
    /// The user name isn't among its principals. A server can map principals to accounts, so this may be fine.
    OtherPrincipal,
    NoPrincipals,
}

/// A user certificate that was offered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserCertificate {
    /// The file's name, or `SSH agent`.
    pub source: String,
    pub summary: CertSummary,
    /// The user name it was offered for.
    pub user: String,
    pub doubt: Option<CertDoubt>,
    /// What the certificate limits, in words ("only the command …").
    pub limits: Vec<String>,
}

/// Critical options of a user certificate that are named one by one.
const MAX_LIMITS: usize = 4;

impl UserCertificate {
    pub(crate) fn of(cert: &Certificate, source: String, user: &str, now: u64) -> UserCertificate {
        let doubt = if now >= cert.valid_before() {
            Some(CertDoubt::Expired)
        } else if now < cert.valid_after() {
            Some(CertDoubt::NotYetValid)
        } else if cert.valid_principals().is_empty() {
            Some(CertDoubt::NoPrincipals)
        } else if !cert.valid_principals().iter().any(|p| p == user) {
            Some(CertDoubt::OtherPrincipal)
        } else {
            None
        };
        // The two that matter most first, then a few of the rest: a certificate can carry thousands (CODE_R1 S4).
        let options = cert.critical_options();
        let told = |n: &str| matches!(n, "force-command" | "source-address");
        let mut limits = Vec::new();
        for (name, value) in options
            .iter()
            .filter(|(n, _)| told(n))
            .chain(options.iter().filter(|(n, _)| !told(n)))
            .take(MAX_LIMITS)
        {
            limits.push(match name.as_str() {
                "force-command" => format!("it runs only the command {}", display_safe(value)),
                "source-address" => format!("it works only from {}", display_safe(value)),
                "verify-required" => "the security key asks for its PIN".into(),
                _ => format!("it has the condition {}", display_safe(name)),
            });
        }
        if options.len() > MAX_LIMITS {
            limits.push(format!(
                "and {} more conditions",
                options.len() - MAX_LIMITS
            ));
        }
        for (ext, words) in [
            ("permit-pty", "it allows no terminal"),
            ("permit-port-forwarding", "it allows no port forwarding"),
        ] {
            if !cert.extensions().contains_key(ext) {
                limits.push(words.into());
            }
        }
        UserCertificate {
            source: display_safe(&source),
            summary: CertSummary::of(cert),
            user: user.to_string(),
            doubt,
            limits,
        }
    }

    fn title(&self) -> String {
        format!("\"{}\" ({})", self.summary.key_id, self.source)
    }

    /// "Signed in with the certificate …": which one, for whom, until when, and what it limits.
    pub fn used_text(&self) -> String {
        let names = self.summary.names();
        let mut s = format!(
            "Signed in with the certificate {}, for {}, {}",
            self.title(),
            if names.is_empty() { "nobody" } else { &names },
            self.summary.validity()
        );
        if !self.limits.is_empty() {
            s.push_str("; ");
            s.push_str(&self.limits.join("; "));
        }
        s.push('.');
        s
    }

    /// The server refused it. It never says why; this says what can be seen from here (R1 S7).
    pub fn refused_text(&self) -> String {
        let s = format!("The server refused the certificate {}. ", self.title());
        s + &match self.doubt {
            Some(CertDoubt::Expired) => format!(
                "By this computer's clock it expired on {}: get a new one from whoever signs your certificates.",
                when(self.summary.valid_before)
            ),
            Some(CertDoubt::NotYetValid) => format!(
                "By this computer's clock it is valid only from {}: check the clock.",
                when(self.summary.valid_after)
            ),
            Some(CertDoubt::OtherPrincipal) => format!(
                "It is for {} and you sign in as {}: this may be why.",
                self.summary.names(),
                display_safe(&self.user)
            ),
            Some(CertDoubt::NoPrincipals) => {
                "It names nobody it is for: this may be why.".to_string()
            }
            None => {
                let mut t = format!(
                    "The server may not trust the authority that signed it ({}).",
                    self.summary.authority
                );
                if let Some(l) = self
                    .limits
                    .iter()
                    .find(|l| l.starts_with("it works only from"))
                {
                    t.push_str(&format!(" Or your address isn't allowed: {l}."));
                }
                t
            }
        }
    }
}

#[cfg(test)]
mod tests;
