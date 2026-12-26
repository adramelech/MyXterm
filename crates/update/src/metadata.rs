//! `latest.json`: the release metadata, schema 1. Parsed strictly and bounded; unknown fields are ignored so a newer
//! publisher can add fields, but a different `schema` number, an unknown channel or a malformed known field rejects
//! the whole file. Parsing never trusts anything: [`crate::verify`] checks the signature over the same bytes first.
//!
//! ```json
//! {
//!   "schema": 1,
//!   "channel": "stable",                      // or "preview"
//!   "version": "1.3.0",
//!   "date": "2026-12-01T10:00:00Z",
//!   "expires": "2027-03-31T10:00:00Z",        // date + 120 days
//!   "notes": "Plain text, at most 16 KB.",
//!   "notes_url": "https://github.com/adramelech/MyXterm/releases/tag/v1.3.0",
//!   "security": { "severity": "high", "advisories": ["GHSA-xxxx: agent forwarding"] },
//!   "min_safe_version": "1.2.0",              // advisory only: never blocks or degrades anything
//!   "x_server": { "stop_up_to": 3 },          // only when needed: these builds of our X server must not start
//!   "targets": {
//!     "macos-arm64-app": { "url": "https://github.com/…/myxterm-macos-arm64-v1.3.0.zip", "sha256": "…", "size": 1234 }
//!   },
//!   "provenance": "https://github.com/adramelech/MyXterm/attestations/…",
//!   "key_rotations": [ { "statement": "…", "signature": "…" } ]
//! }
//! ```

use crate::url::HttpsUrl;
use crate::version::{self, Version};
use crate::{METADATA_MAX, Secs};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;

/// The only schema this client understands.
pub const SCHEMA: u32 = 1;
/// Longest release notes text.
pub const NOTES_MAX: usize = 16 * 1024;
/// Most targets in one file.
pub const TARGETS_MAX: usize = 32;
/// Largest artifact accepted (a release package is ~30 MB today).
pub const ARTIFACT_MAX: u64 = 2 * 1024 * 1024 * 1024;
/// Most advisories listed.
pub const ADVISORIES_MAX: usize = 16;

/// Release channel. Stable clients accept only `stable`; with "Include preview builds" on, `preview` too.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Channel {
    Stable,
    Preview,
}

/// Security severity of a release (CVSS-style words).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    #[default]
    None,
    Low,
    Medium,
    High,
    Critical,
}

impl Severity {
    /// "High" and "Critical" releases can't be skipped for good (owner decision 1).
    pub fn is_high(self) -> bool {
        self >= Severity::High
    }

    pub fn word(self) -> &'static str {
        match self {
            Severity::None => "none",
            Severity::Low => "low",
            Severity::Medium => "medium",
            Severity::High => "high",
            Severity::Critical => "critical",
        }
    }
}

#[derive(Deserialize)]
struct RawSecurity {
    #[serde(default)]
    severity: Severity,
    #[serde(default)]
    advisories: Vec<String>,
}

#[derive(Deserialize)]
struct RawXServer {
    stop_up_to: u32,
}

#[derive(Deserialize)]
struct RawTarget {
    url: String,
    sha256: String,
    size: u64,
}

/// A key-rotation statement carried in the metadata (see [`crate::verify`]).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct RawRotation {
    pub statement: String,
    pub signature: String,
}

#[derive(Deserialize)]
struct Raw {
    schema: u32,
    channel: Channel,
    version: String,
    date: String,
    expires: String,
    #[serde(default)]
    notes: String,
    #[serde(default)]
    notes_url: Option<String>,
    #[serde(default)]
    security: Option<RawSecurity>,
    #[serde(default)]
    min_safe_version: Option<String>,
    #[serde(default)]
    x_server: Option<RawXServer>,
    targets: BTreeMap<String, RawTarget>,
    #[serde(default)]
    provenance: Option<String>,
    // `key_rotations` is read by [`rotations`] (before the signature check), not here.
}

#[derive(Deserialize)]
struct Probe {
    schema: u32,
}

/// One downloadable artifact.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub url: HttpsUrl,
    pub sha256: [u8; 32],
    pub size: u64,
}

/// Validated release metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub channel: Channel,
    pub version: Version,
    /// Signing date (Unix seconds).
    pub date: Secs,
    /// After this the metadata can't confirm it is the newest information.
    pub expires: Secs,
    /// Plain text (validated: no control characters but newline and tab, no bidi overrides).
    pub notes: String,
    pub notes_url: Option<HttpsUrl>,
    pub severity: Severity,
    pub advisories: Vec<String>,
    /// Advisory only: the app never blocks, disables or degrades anything because of it.
    pub min_safe_version: Option<Version>,
    /// MyXterm's own X server up to this build must not start any more ([`crate::xserver`]).
    pub x_server_stop: Option<u32>,
    pub targets: BTreeMap<String, Target>,
    pub provenance: Option<HttpsUrl>,
}

/// Why a metadata file was rejected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MetaError {
    TooLarge,
    /// HTML or other non-JSON: usually a proxy or captive portal page.
    NotMetadata,
    UnknownSchema(u32),
    Invalid(String),
}

impl fmt::Display for MetaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MetaError::TooLarge => write!(f, "update data is larger than 64 KB"),
            MetaError::NotMetadata => write!(
                f,
                "received a web page instead of update data: proxy or captive portal?"
            ),
            MetaError::UnknownSchema(n) => write!(
                f,
                "update data uses schema {n}, which this version doesn't understand"
            ),
            MetaError::Invalid(why) => write!(f, "update data is malformed: {why}"),
        }
    }
}

impl std::error::Error for MetaError {}

fn invalid(why: impl Into<String>) -> MetaError {
    MetaError::Invalid(why.into())
}

/// Bytes → JSON value checks shared by [`parse`] and [`rotations`]: size, UTF-8, not HTML, schema 1.
fn precheck(bytes: &[u8]) -> Result<(), MetaError> {
    if bytes.len() > METADATA_MAX {
        return Err(MetaError::TooLarge);
    }
    let text = std::str::from_utf8(bytes).map_err(|_| MetaError::NotMetadata)?;
    if !text.trim_start().starts_with('{') {
        return Err(MetaError::NotMetadata);
    }
    let probe: Probe = serde_json::from_str(text).map_err(|e| invalid(e.to_string()))?;
    if probe.schema != SCHEMA {
        return Err(MetaError::UnknownSchema(probe.schema));
    }
    Ok(())
}

/// The key-rotation statements in a metadata file, read before its signature can be checked (the signature may be by
/// a rotated key). Bounded like [`parse`]; nothing in them is trusted until [`crate::verify`] checks the root signature.
pub fn rotations(bytes: &[u8]) -> Result<Vec<RawRotation>, MetaError> {
    precheck(bytes)?;
    #[derive(Deserialize)]
    struct OnlyRotations {
        #[serde(default)]
        key_rotations: Vec<RawRotation>,
    }
    let r: OnlyRotations = serde_json::from_slice(bytes).map_err(|e| invalid(e.to_string()))?;
    if r.key_rotations.len() > 8 {
        return Err(invalid("more than 8 key rotations"));
    }
    Ok(r.key_rotations)
}

/// Parses and validates `latest.json`. Call only on bytes whose signature [`crate::verify`] has accepted.
pub fn parse(bytes: &[u8]) -> Result<Release, MetaError> {
    precheck(bytes)?;
    let raw: Raw = serde_json::from_slice(bytes).map_err(|e| invalid(e.to_string()))?;
    debug_assert_eq!(raw.schema, SCHEMA);
    let version = version::parse(&raw.version).map_err(|e| invalid(format!("version: {e}")))?;
    let date = timestamp(&raw.date).map_err(|e| invalid(format!("date: {e}")))?;
    let expires = timestamp(&raw.expires).map_err(|e| invalid(format!("expires: {e}")))?;
    if expires <= date {
        return Err(invalid("expires is not after date"));
    }
    if expires - date > 400 * 86_400 {
        return Err(invalid("expires is more than 400 days after date"));
    }
    let notes = plain_text(&raw.notes, NOTES_MAX).map_err(|e| invalid(format!("notes: {e}")))?;
    let notes_url = raw
        .notes_url
        .as_deref()
        .map(HttpsUrl::parse)
        .transpose()
        .map_err(|e| invalid(format!("notes_url: {e}")))?;
    let provenance = raw
        .provenance
        .as_deref()
        .map(HttpsUrl::parse)
        .transpose()
        .map_err(|e| invalid(format!("provenance: {e}")))?;
    let (severity, advisories) = match raw.security {
        None => (Severity::None, Vec::new()),
        Some(s) => {
            if s.advisories.len() > ADVISORIES_MAX {
                return Err(invalid("too many advisories"));
            }
            let advisories = s
                .advisories
                .iter()
                .map(|a| plain_text(a, 512).map(|t| t.replace('\n', " ")))
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| invalid(format!("advisory: {e}")))?;
            (s.severity, advisories)
        }
    };
    let min_safe_version = raw
        .min_safe_version
        .as_deref()
        .map(version::parse)
        .transpose()
        .map_err(|e| invalid(format!("min_safe_version: {e}")))?;
    if raw.targets.len() > TARGETS_MAX {
        return Err(invalid("too many targets"));
    }
    let mut targets = BTreeMap::new();
    for (id, t) in raw.targets {
        if !target_id_ok(&id) {
            return Err(invalid(format!("target id {id:?}")));
        }
        let url = HttpsUrl::parse(&t.url).map_err(|e| invalid(format!("target {id}: {e}")))?;
        if url.has_query() || url.file_name().is_none() {
            return Err(invalid(format!(
                "target {id}: the URL must end in a plain file name, without a query"
            )));
        }
        let sha256 = hex32(&t.sha256).ok_or_else(|| invalid(format!("target {id}: sha256")))?;
        if t.size == 0 || t.size > ARTIFACT_MAX {
            return Err(invalid(format!("target {id}: size")));
        }
        targets.insert(
            id,
            Target {
                url,
                sha256,
                size: t.size,
            },
        );
    }
    Ok(Release {
        channel: raw.channel,
        version,
        date,
        expires,
        notes,
        notes_url,
        severity,
        advisories,
        min_safe_version,
        x_server_stop: raw.x_server.map(|x| x.stop_up_to),
        targets,
        provenance,
    })
}

/// `[a-z0-9][a-z0-9_-]{0,47}` (`macos-arm64-app`, `linux-x86_64-deb`).
pub fn target_id_ok(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 48
        && id.as_bytes()[0].is_ascii_alphanumeric()
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
}

/// RFC 3339 → Unix seconds.
pub fn timestamp(s: &str) -> Result<Secs, String> {
    if s.len() > 40 {
        return Err("too long".into());
    }
    s.parse::<jiff::Timestamp>()
        .map(|t| t.as_second())
        .map_err(|e| e.to_string())
}

/// Unix seconds → RFC 3339 (`2026-12-01T10:00:00Z`).
pub fn rfc3339(secs: Secs) -> String {
    jiff::Timestamp::from_second(secs)
        .map(|t| t.to_string())
        .unwrap_or_else(|_| secs.to_string())
}

/// 64 hex digits as 32 bytes.
pub fn hex32(s: &str) -> Option<[u8; 32]> {
    if s.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, chunk) in s.as_bytes().chunks(2).enumerate() {
        let hi = (chunk[0] as char).to_digit(16)?;
        let lo = (chunk[1] as char).to_digit(16)?;
        out[i] = u8::try_from(hi * 16 + lo).ok()?;
    }
    Some(out)
}

/// Lower-case hex of a SHA-256.
pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The release-notes subset: at most `max` bytes, CRLF → LF, no control characters other than newline and tab, no
/// bidirectional overrides or zero-width tricks (they make text say something other than what it shows).
pub fn plain_text(s: &str, max: usize) -> Result<String, String> {
    if s.len() > max {
        return Err(format!("longer than {max} bytes"));
    }
    let s = s.replace("\r\n", "\n");
    for ch in s.chars() {
        let bad = match ch {
            '\n' | '\t' => false,
            c if c.is_control() => true,
            '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' => true,
            '\u{feff}' | '\u{fff9}'..='\u{fffb}' => true,
            _ => false,
        };
        if bad {
            return Err(format!("character U+{:04X} is not allowed", ch as u32));
        }
    }
    Ok(s.trim_end().to_string())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A valid metadata document for tests (`expires` = `date` + 120 days).
    pub(crate) fn sample(version: &str, channel: &str) -> String {
        format!(
            r#"{{
  "schema": 1,
  "channel": "{channel}",
  "version": "{version}",
  "date": "2026-12-01T10:00:00Z",
  "expires": "2027-03-31T10:00:00Z",
  "notes": "Faster SFTP.\nFixes a crash.",
  "notes_url": "https://github.com/adramelech/MyXterm/releases/tag/v{version}",
  "security": {{ "severity": "none", "advisories": [] }},
  "targets": {{
    "macos-arm64-app": {{ "url": "https://github.com/adramelech/MyXterm/releases/download/v{version}/myxterm-macos-arm64-v{version}.zip", "sha256": "{h}", "size": 1000 }},
    "linux-x86_64-deb": {{ "url": "https://github.com/adramelech/MyXterm/releases/download/v{version}/myxterm_{version}_amd64.deb", "sha256": "{h}", "size": 2000 }}
  }},
  "future_field": {{ "ignored": true }}
}}"#,
            h = "ab".repeat(32)
        )
    }

    #[test]
    fn a_valid_file_parses_and_unknown_fields_are_ignored() {
        let r = parse(sample("1.3.0", "stable").as_bytes()).expect("parse");
        assert_eq!(r.version.to_string(), "1.3.0");
        assert_eq!(r.channel, Channel::Stable);
        assert_eq!(r.expires - r.date, 120 * 86_400);
        assert_eq!(r.notes, "Faster SFTP.\nFixes a crash.");
        assert_eq!(r.targets.len(), 2);
        assert_eq!(r.targets["macos-arm64-app"].sha256, [0xab; 32]);
        assert_eq!(r.severity, Severity::None);
        assert_eq!(rfc3339(r.date), "2026-12-01T10:00:00Z");
    }

    #[test]
    fn size_html_schema_and_channel_are_checked_first() {
        let big = format!("{{\"schema\":1,\"pad\":\"{}\"}}", "x".repeat(METADATA_MAX));
        assert_eq!(parse(big.as_bytes()), Err(MetaError::TooLarge));
        assert_eq!(
            parse(b"<!doctype html><html>Sign in to the Wi-Fi</html>"),
            Err(MetaError::NotMetadata)
        );
        assert_eq!(parse(&[0xff, 0xfe, 0x00]), Err(MetaError::NotMetadata));
        let v2 = sample("1.3.0", "stable").replace("\"schema\": 1", "\"schema\": 2");
        assert_eq!(parse(v2.as_bytes()), Err(MetaError::UnknownSchema(2)));
        let beta = sample("1.3.0", "beta");
        assert!(matches!(parse(beta.as_bytes()), Err(MetaError::Invalid(_))));
        assert_eq!(
            parse(sample("1.3.0-rc.1", "preview").as_bytes())
                .expect("preview")
                .channel,
            Channel::Preview
        );
    }

    #[test]
    fn malformed_known_fields_reject_the_file() {
        let base = sample("1.3.0", "stable");
        let cases = [
            base.replace("\"1.3.0\"", "\"v1.3.0\""),
            base.replace("2027-03-31T10:00:00Z", "2026-11-30T10:00:00Z"),
            base.replace("2027-03-31T10:00:00Z", "2028-12-31T10:00:00Z"),
            base.replace("2026-12-01T10:00:00Z", "yesterday"),
            base.replace(&"ab".repeat(32), &"zz".repeat(32)),
            base.replace("\"size\": 1000", "\"size\": 0"),
            base.replace("\"size\": 1000", "\"size\": 99999999999"),
            base.replace(
                "https://github.com/adramelech/MyXterm/releases/download",
                "http://github.com/x",
            ),
            base.replace("myxterm_1.3.0_amd64.deb", "x;id.deb"),
            base.replace("myxterm_1.3.0_amd64.deb", "x.deb?a=1"),
            base.replace("macos-arm64-app", "macOS app"),
            base.replace("Faster SFTP.", "Faster \u{202e}PTFS"),
            base.replace("Faster SFTP.", "Bell\u{7}"),
            base.replace("\"targets\"", "\"min_safe_version\": \"1.2\", \"targets\""),
        ];
        for (i, c) in cases.iter().enumerate() {
            assert!(
                matches!(parse(c.as_bytes()), Err(MetaError::Invalid(_))),
                "case {i}"
            );
        }
        let long_notes = base.replace("Faster SFTP.", &"n".repeat(NOTES_MAX + 1));
        assert!(parse(long_notes.as_bytes()).is_err());
    }

    #[test]
    fn notes_are_plain_text_with_newlines() {
        assert_eq!(plain_text("a\r\nb\t c  \n", 100).as_deref(), Ok("a\nb\t c"));
        assert!(plain_text("zero\u{200b}width", 100).is_err());
        assert!(plain_text("esc \u{1b}[31m", 100).is_err());
        assert!(plain_text("12345", 4).is_err());
        assert_eq!(
            plain_text("Привет, 世界", 100).as_deref(),
            Ok("Привет, 世界")
        );
    }

    #[test]
    fn severity_orders_and_high_means_high_or_critical() {
        assert!(Severity::Critical.is_high() && Severity::High.is_high());
        assert!(!Severity::Medium.is_high() && !Severity::None.is_high());
        let s = sample("1.3.1", "stable").replace(
            "\"severity\": \"none\", \"advisories\": []",
            "\"severity\": \"high\", \"advisories\": [\"GHSA-1: agent forwarding\"]",
        );
        let r = parse(s.as_bytes()).expect("security");
        assert_eq!(r.severity, Severity::High);
        assert_eq!(r.advisories, ["GHSA-1: agent forwarding"]);
    }
}
