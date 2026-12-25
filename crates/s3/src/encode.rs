//! Percent-encoding as SigV4 defines it, and the decoding of `encoding-type=url` listings.

const UPPER_HEX: &[u8; 16] = b"0123456789ABCDEF";
const LOWER_HEX: &[u8; 16] = b"0123456789abcdef";

/// AWS `UriEncode`: every byte except `A-Z a-z 0-9 - . _ ~` becomes `%XY` (upper case). `/` stays only in object
/// keys (`keep_slash`). The result is both what is signed and what is sent, so the two can't differ.
pub(crate) fn uri_encode(s: &str, keep_slash: bool) -> String {
    let mut out = String::with_capacity(s.len() + s.len() / 4);
    for &b in s.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(char::from(b));
            }
            b'/' if keep_slash => out.push('/'),
            _ => {
                out.push('%');
                out.push(char::from(UPPER_HEX[usize::from(b >> 4)]));
                out.push(char::from(UPPER_HEX[usize::from(b & 0xF)]));
            }
        }
    }
    out
}

/// Decodes a key of a listing sent with `encoding-type=url`: `%XY`, and `+` for a space (servers send a literal plus
/// as `%2B`). `None` when an escape is malformed: the key is then counted as unusable, never guessed.
pub(crate) fn url_decode(s: &str) -> Option<Vec<u8>> {
    let nibble = |b: u8| char::from(b).to_digit(16).map(|d| d as u8);
    let mut out = Vec::with_capacity(s.len());
    let mut it = s.bytes();
    while let Some(b) = it.next() {
        match b {
            b'%' => {
                let hi = nibble(it.next()?)?;
                let lo = nibble(it.next()?)?;
                out.push(hi << 4 | lo);
            }
            b'+' => out.push(b' '),
            _ => out.push(b),
        }
    }
    Some(out)
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push(char::from(LOWER_HEX[usize::from(b >> 4)]));
        s.push(char::from(LOWER_HEX[usize::from(b & 0xF)]));
    }
    s
}

pub(crate) fn base64(bytes: &[u8]) -> String {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

/// Text for an XML request body. Keys can't contain control characters ([`crate::Key`]), so the five markup
/// characters are all there is to escape.
pub(crate) fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn encodes_as_aws_documents_it() {
        assert_eq!(uri_encode("test$file.text", true), "test%24file.text");
        assert_eq!(uri_encode("a b+c/d~e", true), "a%20b%2Bc/d~e");
        assert_eq!(uri_encode("a/b", false), "a%2Fb");
        assert_eq!(uri_encode("é", true), "%C3%A9");
    }

    #[test]
    fn decodes_url_listings_and_refuses_broken_escapes() {
        // The documentation's example for encoding-type=url.
        assert_eq!(
            url_decode("test_file%283%29.png").unwrap(),
            b"test_file(3).png"
        );
        assert_eq!(url_decode("a+b%2Bc").unwrap(), b"a b+c");
        for bad in ["%", "%4", "%zz", "a%2"] {
            assert_eq!(url_decode(bad), None, "{bad}");
        }
    }

    proptest! {
        #[test]
        fn encoding_round_trips(s in "\\PC*") {
            prop_assert_eq!(url_decode(&uri_encode(&s, true)).unwrap(), s.as_bytes());
            prop_assert_eq!(url_decode(&uri_encode(&s, false)).unwrap(), s.as_bytes());
        }

        #[test]
        fn decoding_never_panics(s in any::<String>()) {
            let _ = url_decode(&s);
        }
    }
}
