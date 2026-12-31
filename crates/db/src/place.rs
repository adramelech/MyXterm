//! Where a database is, for what is remembered about it: `localhost:5432` behind one host is another server than behind
//! the next. A saved login or a trusted certificate belongs to the whole way.

use sha2::{Digest, Sha256};

/// One host of the way, as the SSH connection really has it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hop {
    pub user: String,
    pub host: String,
    pub port: u16,
    /// The host key it was verified with. Another key is another host: nothing saved is offered.
    pub key: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    /// From this computer on, the session's host last.
    pub way: Vec<Hop>,
    pub host: String,
    pub port: u16,
}

fn put(h: &mut Sha256, s: &str) {
    h.update((s.len() as u64).to_be_bytes());
    h.update(s.as_bytes());
}

fn word(h: Sha256) -> String {
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

impl Place {
    fn hash(&self, what: &str) -> Sha256 {
        let mut h = Sha256::new();
        put(&mut h, what);
        h.update((self.way.len() as u64).to_be_bytes());
        for hop in &self.way {
            put(&mut h, &hop.user);
            put(&mut h, &hop.host.to_ascii_lowercase());
            h.update(hop.port.to_be_bytes());
            put(&mut h, &hop.key);
        }
        h
    }

    /// The scope of a trusted certificate (`tlstrust::pins`), which adds host and port itself.
    pub fn pin_scope(&self) -> String {
        format!("db-{}", word(self.hash("pin")))
    }

    /// The name of a saved login.
    pub fn login(&self, user: &str) -> String {
        let mut h = self.hash("postgresql");
        put(&mut h, &self.host.to_ascii_lowercase());
        h.update(self.port.to_be_bytes());
        put(&mut h, user);
        format!("db-{}", word(h))
    }

    /// The database runs on the session's host itself: the way there is inside that computer.
    pub fn is_on_the_host(&self) -> bool {
        let h = self.host.trim_start_matches('[').trim_end_matches(']');
        h.eq_ignore_ascii_case("localhost")
            || h.parse::<std::net::IpAddr>().is_ok_and(|a| a.is_loopback())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn place() -> Place {
        let hop = |host: &str| Hop {
            user: "ops".into(),
            host: host.into(),
            port: 22,
            key: "SHA256:a".into(),
        };
        Place {
            way: vec![hop("bastion.example"), hop("web-1.example")],
            host: "localhost".into(),
            port: 5432,
        }
    }

    #[test]
    fn every_part_of_the_way_counts() {
        let all = |p: &Place| (p.pin_scope(), p.login("app"));
        let one = place();
        let same = Place {
            host: "LocalHost".into(),
            ..place()
        };
        assert_eq!(all(&one), all(&same));
        let mut others = vec![];
        let changes: [fn(&mut Place); 6] = [
            |p| p.way[1].host = "web-2.example".into(),
            |p| p.way[1].key = "SHA256:b".into(),
            |p| p.way[0].key = "SHA256:b".into(),
            |p| p.way[1].user = "root".into(),
            |p| p.way[0].port = 2222,
            |p| drop(p.way.remove(0)),
        ];
        for f in changes {
            let mut p = place();
            f(&mut p);
            assert_ne!(p.pin_scope(), one.pin_scope());
            assert_ne!(p.login("app"), one.login("app"));
            others.push(p.login("app"));
        }
        others.sort();
        others.dedup();
        assert_eq!(others.len(), 6);
        assert_ne!(one.login("app"), one.login("admin"));
        let other = Place {
            port: 5433,
            ..place()
        };
        assert_ne!(one.login("app"), other.login("app"));
        // Usable as one word of the file of trusted certificates.
        assert!(!one.pin_scope().contains(char::is_whitespace));
    }

    #[test]
    fn only_loopback_is_on_the_host() {
        for (h, on) in [
            ("localhost", true),
            ("127.0.0.1", true),
            ("127.8.8.8", true),
            ("::1", true),
            ("[::1]", true),
            ("10.0.0.5", false),
            ("localhost.example", false),
            ("0.0.0.0", false),
        ] {
            let p = Place {
                host: h.into(),
                ..place()
            };
            assert_eq!(p.is_on_the_host(), on, "{h}");
        }
    }
}
