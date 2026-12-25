//! Where requests go. A host name in this crate comes from the user's endpoint (or, for AWS, is composed here from a
//! validated region code) and from nowhere else: not from a redirect, not from an error body.

use crate::error::Error;
use std::fmt;
use std::net::{Ipv4Addr, Ipv6Addr};

/// How the connection is protected. There is deliberately no "TLS if available".
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Security {
    #[default]
    Tls,
    /// `http://`. Only ever an explicit choice the app asked consent for; see [`UNENCRYPTED_WARNING`].
    Unencrypted,
}

/// What the app says before an unencrypted endpoint is used.
pub const UNENCRYPTED_WARNING: &str = "Unencrypted: your files, their names and any session token cross the network in \
     clear text, and someone on the way can change what you see. The secret key itself is not sent.";

/// Where the bucket name goes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Addressing {
    /// `https://host/bucket/key`: works everywhere, the default for S3-compatible servers.
    #[default]
    Path,
    /// `https://bucket.host/key`: needs wildcard DNS and a wildcard certificate.
    VirtualHost,
}

/// A region code. It is part of the signature's scope, so it can't contain a slash.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Region(String);

impl Region {
    /// `us-east-1`; S3-compatible servers also use words such as `auto` or `garage`.
    pub fn new(region: &str) -> Result<Region, Error> {
        let ok = (1..=64).contains(&region.len())
            && region
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
        if ok {
            Ok(Region(region.to_string()))
        } else {
            Err(Error::Config(
                "the region isn't valid (letters, digits and \"-\" only)",
            ))
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// `aa-word-1`, the shape of every AWS region code.
    fn has_aws_shape(&self) -> bool {
        let parts: Vec<&str> = self.0.split('-').collect();
        let lower = |p: &str| !p.is_empty() && p.bytes().all(|b| b.is_ascii_lowercase());
        let [first, middle @ .., last] = parts.as_slice() else {
            return false;
        };
        lower(first)
            && !middle.is_empty()
            && middle.iter().all(|p| lower(p))
            && (1..=2).contains(&last.len())
            && last.bytes().all(|b| b.is_ascii_digit())
    }

    /// The DNS suffix of the partition the region is in. Only partitions whose suffix was checked in the AWS
    /// documentation; the others can be entered as a custom endpoint.
    fn aws_suffix(&self) -> Result<&'static str, Error> {
        if !self.has_aws_shape() {
            return Err(Error::Config("that isn't an AWS region code"));
        }
        if self.0.starts_with("cn-") {
            Ok("amazonaws.com.cn")
        } else if self.0.starts_with("us-iso")
            || self.0.starts_with("eu-iso")
            || self.0.starts_with("eusc-")
        {
            Err(Error::Config(
                "this AWS partition isn't known here: enter its endpoint as an S3-compatible server",
            ))
        } else {
            Ok("amazonaws.com")
        }
    }
}

/// A bucket name by the current AWS rules, which S3-compatible servers share. It can become a DNS label or a path
/// segment, so nothing else gets through.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct BucketName(String);

impl BucketName {
    pub fn new(name: &str) -> Result<BucketName, Error> {
        let b = name.as_bytes();
        let edge = |c: Option<&u8>| c.is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit());
        let ok = (3..=63).contains(&b.len())
            && b.iter()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'.' | b'-'))
            && edge(b.first())
            && edge(b.last())
            && !name.contains("..")
            && name.parse::<Ipv4Addr>().is_err();
        if ok {
            Ok(BucketName(name.to_string()))
        } else {
            Err(Error::Config(
                "the bucket name isn't valid (3 to 63 lower-case letters, digits, \".\" and \"-\")",
            ))
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for BucketName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A validated server name: an IP literal or ASCII DNS labels, lower case. Names with other letters are refused, so
/// what the user consented to, what a pin is stored under and what is resolved can't differ by look-alikes.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Host {
    V4(Ipv4Addr),
    V6(Ipv6Addr),
    Name(String),
}

impl Host {
    fn parse(s: &str) -> Result<Host, Error> {
        let bad = Error::Config("the server name isn't valid");
        if let Some(v6) = s.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            return v6.parse().map(Host::V6).map_err(|_| bad);
        }
        if let Ok(v6) = s.parse::<Ipv6Addr>() {
            return Ok(Host::V6(v6));
        }
        if let Ok(v4) = s.parse::<Ipv4Addr>() {
            return Ok(Host::V4(v4));
        }
        let label = |l: &str| {
            (1..=63).contains(&l.len())
                && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                && !l.starts_with('-')
                && !l.ends_with('-')
        };
        // A last label of digits only would be read as a (short) IPv4 form by some resolvers.
        let last_ok = s
            .rsplit('.')
            .next()
            .is_some_and(|l| !l.bytes().all(|b| b.is_ascii_digit()));
        if s.len() <= 253 && s.split('.').all(label) && last_ok {
            Ok(Host::Name(s.to_ascii_lowercase()))
        } else {
            Err(bad)
        }
    }

    /// For the resolver, the TLS name and the pin key: no brackets.
    fn plain(&self) -> String {
        match self {
            Host::V4(a) => a.to_string(),
            Host::V6(a) => a.to_string(),
            Host::Name(n) => n.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Kind {
    Aws { suffix: &'static str },
    Custom { host: Host, port: u16 },
}

/// One S3 service: AWS in a region, or an S3-compatible server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Endpoint {
    kind: Kind,
    region: Region,
    addressing: Addressing,
    security: Security,
}

/// Where one request goes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Target {
    /// Resolved, checked against the certificate.
    pub host: String,
    pub port: u16,
    /// The `Host` header, which is signed.
    pub host_header: String,
    /// `/` or `/bucket`; the encoded key follows.
    pub base_path: String,
}

impl Endpoint {
    /// AWS: always TLS, bucket in the host name.
    pub fn aws(region: Region) -> Result<Endpoint, Error> {
        let suffix = region.aws_suffix()?;
        Ok(Endpoint {
            kind: Kind::Aws { suffix },
            region,
            addressing: Addressing::VirtualHost,
            security: Security::Tls,
        })
    }

    /// An S3-compatible server (MinIO, Ceph, Wasabi, R2, B2 …). `port`: `None` is 443, or 80 when unencrypted.
    pub fn custom(
        host: &str,
        port: Option<u16>,
        region: Region,
        addressing: Addressing,
        security: Security,
    ) -> Result<Endpoint, Error> {
        let host = Host::parse(host)?;
        if addressing == Addressing::VirtualHost && !matches!(host, Host::Name(_)) {
            return Err(Error::Config(
                "a server given by its IP address needs path-style addressing",
            ));
        }
        let port = port.unwrap_or(match security {
            Security::Tls => 443,
            Security::Unencrypted => 80,
        });
        if port == 0 {
            return Err(Error::Config("the port isn't valid"));
        }
        Ok(Endpoint {
            kind: Kind::Custom { host, port },
            region,
            addressing,
            security,
        })
    }

    /// `https://host[:port]` as people paste it. An `http://` URL is refused unless `security` says
    /// [`Security::Unencrypted`]: typing a URL isn't the consent. Credentials, paths and queries are refused.
    pub fn from_url(
        url: &str,
        region: Region,
        addressing: Addressing,
        security: Security,
    ) -> Result<Endpoint, Error> {
        let url = url.trim();
        let (scheme, rest) = url
            .split_once("://")
            .ok_or(Error::Config("the address must start with https://"))?;
        match (scheme.to_ascii_lowercase().as_str(), security) {
            ("https", Security::Tls) | ("http", Security::Unencrypted) => {}
            ("http", Security::Tls) => return Err(Error::UnencryptedNotAllowed),
            ("https", Security::Unencrypted) => {
                return Err(Error::Config(
                    "the address says https:// but unencrypted was chosen",
                ));
            }
            _ => return Err(Error::Config("the address must start with https://")),
        }
        let auth = rest.strip_suffix('/').unwrap_or(rest);
        if auth.contains(['/', '?', '#', '@']) {
            return Err(Error::Config(
                "the address can only be a server name and a port (no path, no user name)",
            ));
        }
        let (host, port) = match auth.rsplit_once(':') {
            // `[::1]:9000`, `host:9000`; a bare `::1` has a colon left in the host part.
            Some((h, p)) if h.ends_with(']') || !h.contains(':') => {
                if p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()) {
                    return Err(Error::Config("the port isn't valid"));
                }
                let p = p
                    .parse()
                    .map_err(|_| Error::Config("the port isn't valid"))?;
                (h, Some(p))
            }
            _ => (auth, None),
        };
        Endpoint::custom(host, port, region, addressing, security)
    }

    pub fn is_aws(&self) -> bool {
        matches!(self.kind, Kind::Aws { .. })
    }

    pub fn is_encrypted(&self) -> bool {
        self.security == Security::Tls
    }

    pub fn addressing(&self) -> Addressing {
        self.addressing
    }

    pub fn region(&self) -> &Region {
        &self.region
    }

    /// The host and port a certificate pin and a consent are stored under.
    pub fn host_port(&self) -> (String, u16) {
        let t = self.target(None, &self.region);
        (t.host, t.port)
    }

    /// Checks a region a server named in an error. For AWS it must be an AWS region of the same partition, because
    /// the next request's host is composed from it; elsewhere the host stays and only the signature changes.
    pub(crate) fn region_hint(&self, hint: &str) -> Option<Region> {
        let r = Region::new(hint).ok()?;
        match self.kind {
            Kind::Aws { suffix } => (r.aws_suffix().ok()? == suffix).then_some(r),
            Kind::Custom { .. } => Some(r),
        }
    }

    pub(crate) fn target(&self, bucket: Option<&BucketName>, region: &Region) -> Target {
        let (host, port) = match &self.kind {
            Kind::Aws { suffix } => (Host::Name(format!("s3.{}.{suffix}", region.as_str())), 443),
            Kind::Custom { host, port } => (host.clone(), *port),
        };
        let default_port = match self.security {
            Security::Tls => 443,
            Security::Unencrypted => 80,
        };
        let suffix = if port == default_port {
            String::new()
        } else {
            format!(":{port}")
        };
        // A wildcard certificate covers one label, so a bucket name with dots is addressed by path (as AWS advises).
        let in_host = bucket
            .filter(|b| self.addressing == Addressing::VirtualHost && !b.as_str().contains('.'));
        match (in_host, bucket) {
            (Some(b), _) => {
                let host = format!("{b}.{}", host.plain());
                Target {
                    host_header: format!("{host}{suffix}"),
                    host,
                    port,
                    base_path: "/".into(),
                }
            }
            (None, bucket) => Target {
                host_header: match &host {
                    Host::V6(a) => format!("[{a}]{suffix}"),
                    h => format!("{}{suffix}", h.plain()),
                },
                host: host.plain(),
                port,
                base_path: bucket.map_or_else(|| "/".into(), |b| format!("/{b}")),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn region(s: &str) -> Region {
        Region::new(s).unwrap()
    }

    fn url(u: &str) -> Result<Endpoint, Error> {
        Endpoint::from_url(u, region("us-east-1"), Addressing::Path, Security::Tls)
    }

    #[test]
    fn aws_hosts_come_from_the_region() {
        let e = Endpoint::aws(region("eu-central-1")).unwrap();
        let b = BucketName::new("my-bucket").unwrap();
        let t = e.target(Some(&b), e.region());
        assert_eq!(t.host, "my-bucket.s3.eu-central-1.amazonaws.com");
        assert_eq!(t.host_header, t.host);
        assert_eq!((t.port, t.base_path.as_str()), (443, "/"));
        let dotted = BucketName::new("my.bucket").unwrap();
        let t = e.target(Some(&dotted), e.region());
        assert_eq!(t.host, "s3.eu-central-1.amazonaws.com");
        assert_eq!(t.base_path, "/my.bucket");
        let cn = Endpoint::aws(region("cn-north-1")).unwrap();
        assert_eq!(cn.host_port().0, "s3.cn-north-1.amazonaws.com.cn");
        for bad in [
            "auto",
            "us-east",
            "US-EAST-1",
            "us--1",
            "eusc-de-east-1",
            "us-iso-east-1",
            "us-east-123",
        ] {
            assert!(Endpoint::aws(region(bad)).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_region_hint_can_not_choose_another_partition_or_host() {
        let e = Endpoint::aws(region("us-east-1")).unwrap();
        assert!(e.region_hint("eu-west-1").is_some());
        for bad in [
            "cn-north-1",
            "evil.example.test/x",
            "auto",
            "",
            "us-east-1.evil",
            "eusc-de-east-1",
        ] {
            assert!(e.region_hint(bad).is_none(), "{bad}");
        }
        let c = url("https://s3.example.test").unwrap();
        let hinted = c.region_hint("garage").unwrap();
        assert_eq!(c.target(None, &hinted).host, "s3.example.test");
    }

    #[test]
    fn urls() {
        let e = url("https://S3.Example.test:9000/").unwrap();
        assert_eq!(e.host_port(), ("s3.example.test".into(), 9000));
        assert_eq!(
            e.target(None, e.region()).host_header,
            "s3.example.test:9000"
        );
        assert_eq!(
            url("https://[2001:db8::1]:9000")
                .unwrap()
                .target(None, e.region())
                .host_header,
            "[2001:db8::1]:9000"
        );
        assert_eq!(
            url("https://192.0.2.7").unwrap().host_port(),
            ("192.0.2.7".into(), 443)
        );
        assert!(matches!(
            url("http://s3.example.test"),
            Err(Error::UnencryptedNotAllowed)
        ));
        for bad in [
            "s3.example.test",
            "ftp://x.test",
            "https://",
            "https://u:p@x.test",
            "https://x.test/path",
            "https://x.test?a=b",
            "https://x.test:0",
            "https://x.test:99999",
            "https://x.test:",
            "https://x_y.test",
            "https://exämple.test",
            "https://-x.test",
            "https://x..test",
            "https://x.test:+1",
            "https://1.2.3",
            "https://x.test\r\nHost: y",
        ] {
            assert!(url(bad).is_err(), "{bad:?}");
        }
        let http = Endpoint::from_url(
            "http://127.0.0.1:9000",
            region("r"),
            Addressing::Path,
            Security::Unencrypted,
        );
        assert!(!http.unwrap().is_encrypted());
        assert!(
            Endpoint::from_url(
                "https://x.test",
                region("r"),
                Addressing::Path,
                Security::Unencrypted
            )
            .is_err()
        );
        assert!(
            Endpoint::custom(
                "192.0.2.7",
                None,
                region("r"),
                Addressing::VirtualHost,
                Security::Tls
            )
            .is_err()
        );
    }

    #[test]
    fn bucket_names() {
        for ok in ["abc", "a-b.c1", "0ab"] {
            assert!(BucketName::new(ok).is_ok(), "{ok}");
        }
        for bad in [
            "",
            "ab",
            "Abc",
            "a_b",
            "a..b",
            "-ab",
            "ab-",
            ".ab",
            "192.168.5.4",
            "a/b",
            "a b",
            "a%2f",
            "a\nb",
        ] {
            assert!(BucketName::new(bad).is_err(), "{bad:?}");
        }
        assert!(BucketName::new(&"a".repeat(64)).is_err());
    }

    proptest! {
        #[test]
        fn a_target_never_carries_anything_but_host_characters(host in any::<String>(), bucket in "[a-z0-9.-]{3,63}") {
            if let (Ok(e), Ok(b)) = (
                Endpoint::custom(&host, None, region("r"), Addressing::VirtualHost, Security::Tls),
                BucketName::new(&bucket),
            ) {
                let t = e.target(Some(&b), e.region());
                prop_assert!(t.host_header.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-'));
            }
        }
    }
}
