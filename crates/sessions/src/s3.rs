//! S3 sessions (PROTO-007, ADR-0017): files in the buckets of AWS or of an S3-compatible server.
//!
//! Which service it is and how the connection is protected are stored, explicit words, never guessed from what else
//! is there: a record that lost its server name must not turn into one for AWS. No key is here: `credential` names
//! one in the vault, and [`crate::Entry::user`] is the access key ID.

use serde::{Deserialize, Serialize};
use std::net::Ipv4Addr;

/// The longest key S3 has, in bytes.
pub const MAX_FOLDER_LEN: usize = 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum S3Service {
    /// AWS in [`S3Options::region`]: always HTTPS, `host` and `port` are empty.
    #[default]
    Aws,
    /// An S3-compatible server at [`crate::Entry::host`] and `port`.
    Custom,
}

/// How the connection to an S3-compatible server is protected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum S3Security {
    #[default]
    Https,
    /// `http://`: the files, their names and a session token cross the network unencrypted.
    Plain,
}

impl S3Security {
    /// The port when none is given.
    pub fn default_port(self) -> u16 {
        match self {
            S3Security::Https => 443,
            S3Security::Plain => 80,
        }
    }
}

/// Where the bucket's name goes with an S3-compatible server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum S3Addressing {
    /// `https://server/bucket/…`
    #[default]
    Path,
    /// `https://bucket.server/…`
    VirtualHost,
}

fn is_default<T: Default + PartialEq>(v: &T) -> bool {
    *v == T::default()
}

/// An S3 session's own settings, the `[session.s3]` table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct S3Options {
    pub service: S3Service,
    /// Part of every signature. S3-compatible servers mostly say `us-east-1`; others have a word of their own.
    pub region: String,
    #[serde(default, skip_serializing_if = "is_default")]
    pub security: S3Security,
    #[serde(default, skip_serializing_if = "is_default")]
    pub addressing: S3Addressing,
    /// Needed for keys that may not list the buckets.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bucket: Option<String>,
    /// The folder shown first, inside `bucket`: `backups/2026`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
}

/// What is wrong with an S3 session ([`S3Options::check`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum S3Problem {
    Region,
    /// No server name for an S3-compatible server, or one with AWS.
    Host,
    Port,
    /// Protection or addressing chosen for AWS, or a bucket in the name of a server that is an IP address.
    Addressing,
    Bucket,
    /// Not a folder path, or one without a bucket.
    Folder,
}

impl S3Options {
    pub fn is_default(&self) -> bool {
        is_default(self)
    }

    /// Whether this can be connected to, with the session's `host` and `port`. What passes is only well-formed: that
    /// the region exists is for the connection to find out.
    pub fn check(&self, host: &str, port: Option<u16>) -> Result<(), S3Problem> {
        let region = (1..=64).contains(&self.region.len())
            && (self.region.bytes()).all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
        if !region {
            return Err(S3Problem::Region);
        }
        match self.service {
            S3Service::Aws => {
                if !host.is_empty() {
                    return Err(S3Problem::Host);
                }
                if port.is_some() {
                    return Err(S3Problem::Port);
                }
                if !is_default(&self.security) || !is_default(&self.addressing) {
                    return Err(S3Problem::Addressing);
                }
            }
            S3Service::Custom => {
                let ip = host.trim_matches(['[', ']']).parse::<std::net::IpAddr>();
                if ip.is_err() && !valid_name(host) {
                    return Err(S3Problem::Host);
                }
                if port == Some(0) {
                    return Err(S3Problem::Port);
                }
                if ip.is_ok() && self.addressing == S3Addressing::VirtualHost {
                    return Err(S3Problem::Addressing);
                }
            }
        }
        if self.bucket.as_deref().is_some_and(|b| !valid_bucket(b)) {
            return Err(S3Problem::Bucket);
        }
        match &self.folder {
            Some(f) if self.bucket.is_none() || !valid_folder(f) => Err(S3Problem::Folder),
            _ => Ok(()),
        }
    }

    /// `s3 AWS eu-central-1/bucket`, `s3 files.example:9000/bucket`. Plain http is said.
    pub(crate) fn label(&self, host: &str, port: Option<u16>) -> String {
        let bucket = (self.bucket.as_ref()).map_or(String::new(), |b| format!("/{b}"));
        match self.service {
            S3Service::Aws => format!("s3 AWS {}{bucket}", self.region),
            S3Service::Custom => {
                let scheme = match self.security {
                    S3Security::Https => "s3",
                    S3Security::Plain => "s3 http",
                };
                let port = port.unwrap_or(self.security.default_port());
                format!("{scheme} {host}:{port}{bucket}")
            }
        }
    }
}

fn valid_name(host: &str) -> bool {
    let label = |l: &str| {
        (1..=63).contains(&l.len())
            && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            && !l.starts_with('-')
            && !l.ends_with('-')
    };
    let digits = |l: &str| l.bytes().all(|b| b.is_ascii_digit());
    host.len() <= 253
        && host.split('.').all(label)
        && host.rsplit('.').next().is_some_and(|l| !digits(l))
}

/// AWS's rules, which S3-compatible servers share.
pub fn valid_bucket(name: &str) -> bool {
    let letter = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    let b = name.as_bytes();
    (3..=63).contains(&b.len())
        && b.iter().all(|&c| letter(c) || c == b'.' || c == b'-')
        && letter(b[0])
        && letter(b[b.len() - 1])
        && !name.contains("..")
        && name.parse::<Ipv4Addr>().is_err()
}

/// Whether `f` can be a start folder: names between single slashes, none in front. A name can't be `.` or `..` and has
/// no backslash or control character; such keys exist, but a path to them would be ambiguous.
pub fn valid_folder(f: &str) -> bool {
    let f = f.strip_suffix('/').unwrap_or(f);
    let name =
        |n: &str| !matches!(n, "" | "." | "..") && !n.chars().any(|c| c == '\\' || c.is_control());
    f.len() < MAX_FOLDER_LEN && f.split('/').all(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use myxterm_s3::{Addressing, BucketName, Endpoint, Prefix, Region, Security};

    fn custom() -> S3Options {
        S3Options {
            service: S3Service::Custom,
            region: "us-east-1".into(),
            ..S3Options::default()
        }
    }

    /// The protocol crate has the last word when connecting; here it must not disagree.
    fn agrees(o: &S3Options, host: &str, port: Option<u16>) -> bool {
        let ok = || {
            let region = Region::new(&o.region).ok()?;
            match o.service {
                S3Service::Aws => Endpoint::aws(region).ok()?,
                S3Service::Custom => {
                    let addressing = match o.addressing {
                        S3Addressing::Path => Addressing::Path,
                        S3Addressing::VirtualHost => Addressing::VirtualHost,
                    };
                    let security = match o.security {
                        S3Security::Https => Security::Tls,
                        S3Security::Plain => Security::Unencrypted,
                    };
                    let e = Endpoint::custom(host, port, region, addressing, security).ok()?;
                    assert_eq!(e.host_port().1, port.unwrap_or(o.security.default_port()));
                    e
                }
            };
            if let Some(b) = &o.bucket {
                BucketName::new(b).ok()?;
            }
            Prefix::new(o.folder.as_deref().unwrap_or("")).ok()
        };
        ok().is_some()
    }

    #[test]
    fn the_server_is_named_as_the_service_says() {
        let aws = S3Options {
            region: "eu-central-1".into(),
            ..S3Options::default()
        };
        assert_eq!(aws.check("", None), Ok(()));
        assert!(agrees(&aws, "", None));
        assert_eq!(aws.check("files.example", None), Err(S3Problem::Host));
        assert_eq!(aws.check("", Some(9000)), Err(S3Problem::Port));
        let mut plain = aws.clone();
        plain.security = S3Security::Plain;
        assert_eq!(plain.check("", None), Err(S3Problem::Addressing));
        assert_eq!(S3Options::default().check("", None), Err(S3Problem::Region));

        let mut c = custom();
        for ok in ["files.example", "nas", "192.0.2.7", "2001:db8::1", "[::1]"] {
            assert_eq!(c.check(ok, Some(9000)), Ok(()), "{ok}");
            assert!(agrees(&c, ok, Some(9000)) && agrees(&c, ok, None), "{ok}");
        }
        for bad in [
            "",
            "a b",
            "-a",
            "a..b",
            "h/x",
            "u@h",
            "http://h",
            "1.2.3",
            "ü.example",
        ] {
            assert_eq!(c.check(bad, None), Err(S3Problem::Host), "{bad:?}");
            assert!(!agrees(&c, bad, None), "{bad:?}");
        }
        assert_eq!(c.check("h.example", Some(0)), Err(S3Problem::Port));
        c.addressing = S3Addressing::VirtualHost;
        assert_eq!(c.check("h.example", None), Ok(()));
        assert_eq!(c.check("192.0.2.7", None), Err(S3Problem::Addressing));
        assert!(!agrees(&c, "192.0.2.7", None));
        for bad in ["", "eu/west", "a b", "ü"] {
            c.region = bad.into();
            assert_eq!(c.check("h.example", None), Err(S3Problem::Region));
            assert!(!agrees(&c, "h.example", None));
        }
    }

    #[test]
    fn buckets_and_folders_are_what_a_path_can_name() {
        let mut o = custom();
        for ok in ["abc", "my-bucket.v2", "123"] {
            o.bucket = Some(ok.into());
            assert_eq!(o.check("h.example", None), Ok(()), "{ok}");
            assert!(agrees(&o, "h.example", None), "{ok}");
        }
        for bad in [
            "",
            "ab",
            "Abc",
            "a_b",
            "-ab",
            "ab-",
            "a..b",
            "192.0.2.7",
            "a/b",
        ] {
            o.bucket = Some(bad.into());
            assert_eq!(o.check("h.example", None), Err(S3Problem::Bucket), "{bad}");
            assert!(!agrees(&o, "h.example", None), "{bad}");
        }
        o.bucket = Some("abc".into());
        for ok in ["backups", "backups/", "a b/ü/c"] {
            o.folder = Some(ok.into());
            assert_eq!(o.check("h.example", None), Ok(()), "{ok}");
            assert!(agrees(&o, "h.example", None), "{ok}");
        }
        let long = "a".repeat(MAX_FOLDER_LEN + 1);
        for bad in [
            "/", "/a", "a//b", "a/../b", ".", "a\\b", "a\nb", "a//", &long,
        ] {
            o.folder = Some(bad.into());
            assert_eq!(o.check("h.example", None), Err(S3Problem::Folder), "{bad}");
            assert!(!agrees(&o, "h.example", None), "{bad}");
        }
        o.folder = Some("backups".into());
        o.bucket = None;
        assert_eq!(o.check("h.example", None), Err(S3Problem::Folder));
    }
}
