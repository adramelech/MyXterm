//! What a user types or pastes as an S3 server: a name, `name:port`, or the address its documentation shows.

use myxterm_sessions::s3::S3Security;

/// A typed server, taken apart. Whether the parts are valid is for `S3Options::check` to say.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypedServer {
    /// `https://` or `http://` was typed. The caller compares it with what is chosen: it never chooses by itself.
    pub security: Option<S3Security>,
    /// Without the brackets of an IPv6 address.
    pub host: String,
    pub port: Option<u16>,
}

/// `None`: an address with more in it than a server (a path, a login), or a port that is none.
pub fn typed_server(text: &str) -> Option<TypedServer> {
    let text = text.trim();
    let (security, rest) = match text.split_once("://") {
        Some((s, rest)) if s.eq_ignore_ascii_case("https") => (Some(S3Security::Https), rest),
        Some((s, rest)) if s.eq_ignore_ascii_case("http") => (Some(S3Security::Plain), rest),
        Some(_) => return None,
        None => (None, text),
    };
    let rest = rest.strip_suffix('/').unwrap_or(rest);
    if rest.contains(['/', '?', '#', '@', '\\']) {
        return None;
    }
    let (host, port) = match rest.strip_prefix('[') {
        Some(v6) => {
            let (host, after) = v6.split_once(']')?;
            match after {
                "" => (host, None),
                _ => (host, Some(after.strip_prefix(':')?)),
            }
        }
        None => match rest.split_once(':') {
            // More than one colon: an IPv6 address without brackets.
            Some((_, p)) if p.contains(':') => (rest, None),
            Some((host, p)) => (host, Some(p)),
            None => (rest, None),
        },
    };
    let port = match port {
        Some(p) if !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) => Some(p.parse().ok()?),
        Some(_) => return None,
        None => None,
    };
    Some(TypedServer {
        security,
        host: host.to_string(),
        port,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_or_a_pasted_address() {
        let of = |security, host: &str, port| {
            Some(TypedServer {
                security,
                host: host.into(),
                port,
            })
        };
        let (https, http) = (Some(S3Security::Https), Some(S3Security::Plain));
        for (text, want) in [
            (" nas.example ", of(None, "nas.example", None)),
            ("nas.example:9000", of(None, "nas.example", Some(9000))),
            ("https://nas.example/", of(https, "nas.example", None)),
            ("HTTP://192.0.2.7:9000", of(http, "192.0.2.7", Some(9000))),
            ("2001:db8::1", of(None, "2001:db8::1", None)),
            ("[2001:db8::1]:9000", of(None, "2001:db8::1", Some(9000))),
            ("http://[::1]", of(http, "::1", None)),
            ("", of(None, "", None)),
            ("ftp://nas.example", None),
            ("https://nas.example/bucket", None),
            ("key@nas.example", None),
            ("nas.example:", None),
            ("nas.example:99999", None),
            ("[::1]9000", None),
        ] {
            assert_eq!(typed_server(text), want, "{text}");
        }
    }
}
