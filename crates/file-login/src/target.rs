//! Where a files-only session goes: the saved session's own values, checked, never anything read from a server.

use myxterm_sessions::ftp::{DEFAULT_PORT, FtpMode};
use myxterm_sessions::s3::{S3Addressing, S3Options, S3Problem, S3Security, S3Service};
use myxterm_sessions::{Entry, Kind};
use myxterm_vault::remember::{self, Channel, Offer};

const AMAZON: &str = "Amazon S3";

/// Where and how, without who.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Place {
    Ftp {
        host: String,
        port: u16,
        mode: FtpMode,
        anonymous: bool,
        /// The folder shown first.
        folder: Option<String>,
    },
    S3 {
        /// Built from the checked options; says which host the certificate and the consent are for.
        endpoint: myxterm_s3::Endpoint,
        bucket: Option<myxterm_s3::BucketName>,
        /// Inside `bucket`.
        folder: myxterm_s3::Prefix,
    },
}

/// Where a connection goes and who signs in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    /// The saved session's id (`None`: not saved, so nothing is remembered).
    pub session: Option<String>,
    /// The login name; for S3 the access key ID.
    pub user: Option<String>,
    /// The session's saved credential, by id.
    pub credential: Option<String>,
    pub place: Place,
}

/// The protocol, and whether it runs without encryption: what labels and texts depend on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Transport {
    pub s3: bool,
    pub plain: bool,
}

/// Why a saved session can't be opened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Problem {
    /// Not a kind this crate signs in to.
    Kind,
    NoHost,
    /// Letters outside ASCII: a look-alike must not make another host of it than the one the user reads.
    HostNotAscii,
    HostCharacters,
    S3(S3Problem),
}

fn filled(s: &Option<String>) -> Option<String> {
    (s.as_deref().map(str::trim))
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

impl Target {
    pub fn of(e: &Entry) -> Result<Target, Problem> {
        let place = match e.kind {
            Kind::Ftp => ftp_place(e)?,
            Kind::S3 => s3_place(e).map_err(Problem::S3)?,
            Kind::Ssh
            | Kind::Local
            | Kind::Serial
            | Kind::Telnet
            | Kind::Rlogin
            | Kind::Mosh
            | Kind::Rdp
            | Kind::Vnc
            | Kind::Web => return Err(Problem::Kind),
        };
        let anonymous = matches!(
            place,
            Place::Ftp {
                anonymous: true,
                ..
            }
        );
        Ok(Target {
            session: (!e.id.is_empty()).then(|| e.id.clone()),
            user: filled(&e.user),
            credential: (!anonymous).then(|| filled(&e.credential)).flatten(),
            place,
        })
    }

    pub fn is_s3(&self) -> bool {
        matches!(self.place, Place::S3 { .. })
    }

    pub fn anonymous(&self) -> bool {
        matches!(
            self.place,
            Place::Ftp {
                anonymous: true,
                ..
            }
        )
    }

    /// Nothing on the way is encrypted: plain FTP, or S3 over http.
    pub fn plain(&self) -> bool {
        match &self.place {
            Place::Ftp { mode, .. } => *mode == FtpMode::Plain,
            Place::S3 { endpoint, .. } => !endpoint.is_encrypted(),
        }
    }

    pub fn transport(&self) -> Transport {
        Transport {
            s3: self.is_s3(),
            plain: self.plain(),
        }
    }

    /// Whether `other` shows the same files, as far as the session says: the same server, bucket and login name. A name
    /// typed on the card is not in it, so whoever keeps a folder on screen by this lists it anew.
    pub fn same_files(&self, other: &Target) -> bool {
        self.is_s3() == other.is_s3()
            && self.host_port() == other.host_port()
            && self.user == other.user
            && self.anonymous() == other.anonymous()
            && self.bucket() == other.bucket()
    }

    /// Whether `other` leads to the same server the same way: address, encryption, for S3 region and addressing too. Who
    /// signs in and the bucket are the caller's; the folder shown first is no part of it.
    pub(crate) fn same_way(&self, other: &Target) -> bool {
        match (&self.place, &other.place) {
            (
                Place::Ftp {
                    host,
                    port,
                    mode,
                    anonymous,
                    folder: _,
                },
                Place::Ftp {
                    host: h,
                    port: p,
                    mode: m,
                    anonymous: a,
                    folder: _,
                },
            ) => host.eq_ignore_ascii_case(h) && (port, mode, anonymous) == (p, m, a),
            (Place::S3 { endpoint: a, .. }, Place::S3 { endpoint: b, .. }) => a == b,
            (Place::Ftp { .. }, Place::S3 { .. }) | (Place::S3 { .. }, Place::Ftp { .. }) => false,
        }
    }

    /// The host and port that a certificate pin and a consent belong to.
    pub fn host_port(&self) -> (String, u16) {
        match &self.place {
            Place::Ftp { host, port, .. } => (host.clone(), *port),
            Place::S3 { endpoint, .. } => endpoint.host_port(),
        }
    }

    /// `host:port`. Amazon's host names are made of regions, and the one in use may not be the session's: the region
    /// is told apart ([`crate::SignIn::region`]), never as part of a host that isn't asked.
    pub fn address(&self) -> String {
        let (host, port) = self.host_port();
        match &self.place {
            Place::S3 { endpoint, .. } if endpoint.is_aws() => AMAZON.into(),
            _ if host.contains(':') => format!("[{host}]:{port}"),
            _ => format!("{host}:{port}"),
        }
    }

    /// The server is one the session names, not AWS.
    pub fn port_is_chosen(&self) -> bool {
        !matches!(&self.place, Place::S3 { endpoint, .. } if endpoint.is_aws())
    }

    /// The S3 bucket the session names.
    pub fn bucket(&self) -> Option<&str> {
        match &self.place {
            Place::S3 { bucket, .. } => bucket.as_ref().map(|b| b.as_str()),
            Place::Ftp { .. } => None,
        }
    }

    /// The identity strip's text: `user@host:port`, for S3 `key ID@host:port/bucket`, with nothing left out: two
    /// accounts never read the same ([`fit_label`] is for where it doesn't fit). `user`: who really signed in, once
    /// known.
    pub fn label(&self, user: Option<&str>) -> String {
        self.label_of(user.or(self.user.as_deref()))
    }

    /// [`Target::label`] for exactly `user`; `None`: nobody known.
    pub(crate) fn label_of(&self, user: Option<&str>) -> String {
        let who = if self.anonymous() {
            Some("anonymous")
        } else {
            user
        };
        let bucket = self.bucket().map_or(String::new(), |b| format!("/{b}"));
        match who {
            Some(u) => format!("{u}@{}{bucket}", self.address()),
            None => format!("{}{bucket}", self.address()),
        }
    }

    /// The scope of this protocol's pins in the shared pin file: a certificate trusted for one protocol is not
    /// trusted for another.
    pub fn pin_scope(&self) -> &'static str {
        match self.place {
            Place::Ftp { .. } => "ftps",
            Place::S3 { .. } => "s3",
        }
    }

    /// Whether the user can decide to trust this server's certificate. Not for AWS, whose certificates every computer
    /// knows, and not with the bucket in the host name: every bucket would be another host.
    pub fn can_pin(&self) -> bool {
        match &self.place {
            Place::Ftp { mode, .. } => *mode == FtpMode::ExplicitTls,
            Place::S3 { endpoint, .. } => {
                endpoint.is_encrypted() && endpoint.addressing() == myxterm_s3::Addressing::Path
            }
        }
    }

    /// This server's line in the pin file, without the fingerprint: the key as the store writes it.
    pub fn pin_line(&self) -> String {
        let (host, port) = self.host_port();
        format!("{} {}:{port}", self.pin_scope(), host.to_ascii_lowercase())
    }

    /// The key of "going on without encryption was agreed to on this computer": the session, the protocol and where it
    /// goes. Another host or port is another question.
    pub(crate) fn plain_key(&self) -> Option<String> {
        let id = self.session.as_deref()?;
        let s3 = if self.is_s3() { "s3:" } else { "" };
        Some(format!("{s3}{id}|{}", self.address().to_ascii_lowercase()))
    }

    /// Whether the sign-in card offers "Remember". Not for a session that has a saved credential already (that one is
    /// updated in Credentials, so there is never a second one for the same login).
    pub fn remember_offer(&self, prod: bool) -> Offer {
        let channel = match self.plain() {
            true => Channel::Unencrypted,
            false => Channel::Authenticated,
        };
        let saved = self.session.is_some() && self.credential.is_none();
        remember::offer(channel, saved, prod)
    }

    /// The folder to show first, if the session has one of its own that isn't where the server puts the login. (S3:
    /// the engine starts in the bucket and folder by itself.)
    pub fn start_folder(&self) -> Option<&str> {
        match &self.place {
            Place::Ftp { folder, .. } => folder.as_deref(),
            Place::S3 { .. } => None,
        }
    }
}

/// A [`Target::label`] for a strip with room for `chars` characters: when it doesn't fit, a long name is cut in its
/// middle, down to its first and last eight characters, because names of keys often differ only in the middle or at
/// the end. The whole one belongs on the tooltip.
pub fn fit_label(label: &str, chars: usize) -> String {
    const END: usize = 8;
    let over = label.chars().count().saturating_sub(chars);
    let Some((user, at)) = label.rsplit_once('@').filter(|_| over > 0) else {
        return label.to_string();
    };
    let c: Vec<char> = user.chars().collect();
    // What is cut makes room for the ellipsis too.
    let keep = c.len().saturating_sub(over + 1).max(2 * END);
    if keep + 1 >= c.len() {
        return label.to_string();
    }
    let part = |s: &[char]| s.iter().collect::<String>();
    let (head, tail) = (&c[..keep - keep / 2], &c[c.len() - keep / 2..]);
    format!("{}\u{2026}{}@{at}", part(head), part(tail))
}

fn ftp_place(e: &Entry) -> Result<Place, Problem> {
    let host = e.host.trim();
    if host.is_empty() {
        return Err(Problem::NoHost);
    }
    // The host goes into a pin line and a credential scope: a name or an address, nothing else.
    if !host.is_ascii() {
        return Err(Problem::HostNotAscii);
    }
    if !host
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ':'))
    {
        return Err(Problem::HostCharacters);
    }
    Ok(Place::Ftp {
        host: host.to_string(),
        port: e.port.unwrap_or(DEFAULT_PORT),
        mode: e.ftp.mode,
        anonymous: e.ftp.anonymous,
        folder: filled(&e.ftp.folder).filter(|f| myxterm_sessions::ftp::valid_folder(f)),
    })
}

fn s3_place(e: &Entry) -> Result<Place, S3Problem> {
    use myxterm_s3::{Addressing, BucketName, Endpoint, Prefix, Region, Security};
    let o: &S3Options = &e.s3;
    let host = e.host.trim();
    o.check(host, e.port)?;
    let region = Region::new(&o.region).map_err(|_| S3Problem::Region)?;
    let endpoint = match o.service {
        // Well-formed, but no AWS region: the host name would be made of it.
        S3Service::Aws => Endpoint::aws(region).map_err(|_| S3Problem::Region)?,
        S3Service::Custom => {
            let addressing = match o.addressing {
                S3Addressing::Path => Addressing::Path,
                S3Addressing::VirtualHost => Addressing::VirtualHost,
            };
            let security = match o.security {
                S3Security::Https => Security::Tls,
                S3Security::Plain => Security::Unencrypted,
            };
            Endpoint::custom(host, e.port, region, addressing, security)
                .map_err(|_| S3Problem::Host)?
        }
    };
    let bucket = (o.bucket.as_deref().map(BucketName::new))
        .transpose()
        .map_err(|_| S3Problem::Bucket)?;
    let folder = Prefix::new(o.folder.as_deref().unwrap_or("")).map_err(|_| S3Problem::Folder)?;
    Ok(Place::S3 {
        endpoint,
        bucket,
        folder,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ftp(host: &str) -> Result<Target, Problem> {
        Target::of(&Entry {
            id: "a".into(),
            host: host.into(),
            kind: Kind::Ftp,
            ..Entry::default()
        })
    }

    fn s3(f: impl FnOnce(&mut Entry)) -> Result<Target, Problem> {
        let mut e = Entry {
            id: "a".into(),
            host: "nas.example".into(),
            port: Some(9000),
            user: Some("AKIAIOSFODNN7EXAMPLE".into()),
            kind: Kind::S3,
            ..Entry::default()
        };
        e.s3.service = S3Service::Custom;
        e.s3.region = "us-east-1".into();
        f(&mut e);
        Target::of(&e)
    }

    /// The changed-certificate card names the line to remove as the store writes it, IPv6 (no brackets) included.
    #[test]
    fn the_pin_line_on_the_card_is_the_one_in_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cert_pins.txt");
        let hosts = ["2001:db8::1", "Files.Example.net", "192.0.2.7"];
        let all = (hosts.map(|h| ftp(h).unwrap()).into_iter())
            .chain(hosts.map(|h| s3(|e| e.host = h.into()).unwrap()));
        for t in all {
            let (host, port) = t.host_port();
            myxterm_tlstrust::pins::PinStore::open(&path)
                .unwrap()
                .insert_new(
                    t.pin_scope(),
                    &host,
                    port,
                    myxterm_tlstrust::CertPin([7; 32]),
                )
                .unwrap();
            let text = std::fs::read_to_string(&path).unwrap();
            let line = t.pin_line();
            assert!(
                text.lines().any(|l| l.starts_with(&format!("{line} "))),
                "{line}: {text}"
            );
        }
    }

    #[test]
    fn a_host_is_ascii_only() {
        assert!(ftp("ftp.example.net").is_ok());
        assert!(ftp("xn--mller-kva.example").is_ok());
        for bad in [
            "m\u{fc}ller.example",
            "\u{430}pple.example",
            "a b",
            "a/b",
            "",
        ] {
            assert!(ftp(bad).is_err(), "{bad}");
            assert_eq!(
                s3(|e| e.host = bad.into()),
                Err(Problem::S3(S3Problem::Host)),
                "{bad}"
            );
        }
    }

    #[test]
    fn the_strip_names_key_server_and_bucket() {
        let t = s3(|e| e.s3.bucket = Some("backups".into())).unwrap();
        assert_eq!(
            t.label(None),
            "AKIAIOSFODNN7EXAMPLE@nas.example:9000/backups"
        );
        assert_eq!(
            t.label(Some("minioadmin")),
            "minioadmin@nas.example:9000/backups"
        );
        let aws = s3(|e| {
            e.host.clear();
            e.port = None;
            e.user = None;
            e.s3.service = S3Service::Aws;
            e.s3.region = "eu-central-1".into();
        })
        .unwrap();
        assert_eq!(aws.label(None), "Amazon S3");
        assert_eq!(aws.label(Some("AKIA")), "AKIA@Amazon S3");
        assert!(!aws.plain() && !aws.can_pin());
    }

    /// Accounts that differ in one character, wherever it is, are never the same words; cut only where there is no room.
    #[test]
    fn two_key_ids_never_read_the_same() {
        let t = s3(|_| {}).unwrap();
        let id = "svc-prod-eu-uploader";
        for i in 0..id.len() {
            let mut other = id.as_bytes().to_vec();
            other[i] = b'#';
            let other = String::from_utf8(other).unwrap();
            assert_ne!(t.label(Some(id)), t.label(Some(&other)), "{i}");
        }
        let label = "backup-operator-eu-prod-uploader@nas:9000/b";
        let n = label.chars().count();
        assert_eq!(fit_label(label, n), label);
        let near = fit_label(label, n - 3);
        assert_eq!(near.chars().count(), n - 3, "{near}");
        assert_eq!(fit_label(label, 10), "backup-o\u{2026}uploader@nas:9000/b");
        assert_eq!(
            fit_label("tester@files.example:21", 5),
            "tester@files.example:21"
        );
        assert_eq!(fit_label("nas:9000", 2), "nas:9000");
    }

    /// `check` in the sessions crate knows words, not AWS: a word that is no region stops here, before a host name is
    /// made of it.
    #[test]
    fn an_aws_region_is_one() {
        let r = s3(|e| {
            e.host.clear();
            e.port = None;
            e.s3.service = S3Service::Aws;
            e.s3.region = "garage".into();
        });
        assert_eq!(r, Err(Problem::S3(S3Problem::Region)));
    }

    #[test]
    fn a_pin_needs_a_host_of_its_own_and_tls() {
        assert!(s3(|_| {}).unwrap().can_pin());
        assert!(!s3(|e| e.s3.security = S3Security::Plain).unwrap().can_pin());
        let vhost = s3(|e| e.s3.addressing = S3Addressing::VirtualHost).unwrap();
        assert!(!vhost.can_pin());
    }

    #[test]
    fn consent_is_per_session_protocol_and_address() {
        let keys = [
            ftp("nas.example").unwrap(),
            s3(|e| e.port = Some(21)).unwrap(),
            s3(|e| e.port = Some(22)).unwrap(),
            s3(|e| e.id = "b".into()).unwrap(),
        ]
        .map(|t| t.plain_key().unwrap());
        let unique: std::collections::BTreeSet<_> = keys.iter().collect();
        assert_eq!(unique.len(), keys.len(), "{keys:?}");
        assert_eq!(s3(|e| e.id.clear()).unwrap().plain_key(), None);
    }
}
