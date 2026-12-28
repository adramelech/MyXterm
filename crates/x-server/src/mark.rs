//! What every window title of the server begins with, so that a remote window says where it comes from.

/// UTF-16 units in the start block, the final zero included.
pub const MARK_UNITS: usize = 64;
const HOST_MAX: usize = 40;

/// "web01 [X11] | ", "PROD web01 [X11] | ". It stops a hostile remote program. It does not stop a taken-over server:
/// that one can drop it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mark {
    text: String,
    host: String,
    prod: bool,
}

impl Mark {
    /// `host` as the person wrote it in the session, never text from the server.
    pub fn new(host: &str, prod: bool) -> Mark {
        let host: String = host
            .chars()
            .filter(|c| c.is_ascii_graphic() || (c.is_alphanumeric() && !c.is_ascii()))
            .collect();
        let long = host.chars().count() > HOST_MAX;
        let mut host: String = host.chars().take(HOST_MAX).collect();
        if long {
            host.push_str("...");
        }
        if host.is_empty() {
            host.push_str("remote");
        }
        Mark {
            text: format!("{}{host} [X11] | ", if prod { "PROD " } else { "" }),
            host,
            prod,
        }
    }

    pub fn as_str(&self) -> &str {
        &self.text
    }

    /// The host alone, made harmless and cut like in the mark.
    pub fn host(&self) -> &str {
        &self.host
    }

    pub fn prod(&self) -> bool {
        self.prod
    }

    /// Zero-terminated; what does not fit is cut at the host, never at the end sign.
    pub(crate) fn units(&self) -> [u16; MARK_UNITS] {
        let mut out = [0u16; MARK_UNITS];
        let tail: Vec<u16> = " [X11] | ".encode_utf16().collect();
        let head = &self.text[..self.text.len() - tail.len()];
        let mut n = 0;
        for c in head.chars() {
            if n + c.len_utf16() > MARK_UNITS - 1 - tail.len() {
                break;
            }
            n += c.encode_utf16(&mut out[n..]).len();
        }
        out[n..n + tail.len()].copy_from_slice(&tail);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(m: &Mark) -> String {
        let u = m.units();
        let end = u.iter().position(|c| *c == 0).expect("a final zero");
        String::from_utf16(&u[..end]).unwrap()
    }

    #[test]
    fn the_mark_is_plain_and_always_ends_with_the_sign() {
        assert_eq!(
            text(&Mark::new("web01.example", false)),
            "web01.example [X11] | "
        );
        assert_eq!(text(&Mark::new("web01", true)), "PROD web01 [X11] | ");
        assert_eq!(
            text(&Mark::new("a\u{202e}b\n\u{200b}c d", false)),
            "abcd [X11] | "
        );
        assert_eq!(text(&Mark::new("\u{7}", false)), "remote [X11] | ");
        assert_eq!(text(&Mark::new("сервер", false)), "сервер [X11] | ");
        for host in ["x".repeat(300), "\u{20000}".repeat(300)] {
            let t = text(&Mark::new(&host, true));
            assert!(t.starts_with("PROD "), "{t}");
            assert!(t.ends_with(" [X11] | "), "{t}");
        }
    }
}
