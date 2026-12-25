//! AWS Signature Version 4 for S3, header form, whole payload in one hash. A documented construction over
//! HMAC-SHA256 (the RustCrypto `hmac` and `sha2` crates); checked against the published examples below.
//!
//! What is signed: the method, the path and query exactly as sent, `host`, every header this crate adds, and the
//! SHA-256 of the body. The server recomputes the body's hash, so a changed or cut upload is refused before it
//! becomes an object.

use crate::encode::hex;
use hmac::{Hmac, KeyInit, Mac};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

/// SHA-256 of nothing: the payload hash of a request without a body.
pub(crate) fn empty_hash() -> [u8; 32] {
    Sha256::digest(b"").into()
}

pub(crate) struct ToSign<'a> {
    pub method: &'a str,
    /// Encoded, as sent.
    pub path: &'a str,
    /// Encoded and sorted, as sent.
    pub query: &'a str,
    /// Lower-case names, sorted, values without surrounding or doubled spaces.
    pub headers: &'a [(String, String)],
    pub payload_sha256: &'a [u8; 32],
    /// `YYYYMMDDTHHMMSSZ`
    pub date: &'a str,
    pub region: &'a str,
}

fn mac(key: &[u8], data: &[u8]) -> Zeroizing<[u8; 32]> {
    let mut m = <Hmac<Sha256> as KeyInit>::new_from_slice(key)
        .unwrap_or_else(|_| unreachable!("HMAC takes a key of any length"));
    m.update(data);
    Zeroizing::new(m.finalize().into_bytes().into())
}

fn signing_key(secret: &str, day: &str, region: &str) -> Zeroizing<[u8; 32]> {
    let seed = Zeroizing::new([b"AWS4", secret.as_bytes()].concat());
    let k = mac(&seed, day.as_bytes());
    let k = mac(&*k, region.as_bytes());
    let k = mac(&*k, b"s3");
    mac(&*k, b"aws4_request")
}

/// Holds the session token among the headers, hence zeroed.
fn canonical_request(r: &ToSign<'_>) -> (Zeroizing<String>, String) {
    let names: Vec<&str> = r.headers.iter().map(|(n, _)| n.as_str()).collect();
    let signed = names.join(";");
    let size: usize = r.headers.iter().map(|(n, v)| n.len() + v.len() + 2).sum();
    // Sized up front: growing would leave copies behind that nobody zeroes.
    let mut c = Zeroizing::new(String::with_capacity(
        r.method.len() + r.path.len() + r.query.len() + size + signed.len() + 80,
    ));
    for line in [r.method, r.path, r.query] {
        c.push_str(line);
        c.push('\n');
    }
    for (n, v) in r.headers {
        c.push_str(n);
        c.push(':');
        c.push_str(v);
        c.push('\n');
    }
    c.push('\n');
    c.push_str(&signed);
    c.push('\n');
    c.push_str(&hex(r.payload_sha256));
    (c, signed)
}

/// The `Authorization` header's value.
pub(crate) fn authorization(r: &ToSign<'_>, access_key_id: &str, secret: &str) -> String {
    let (canonical, signed) = canonical_request(r);
    let day = r.date.get(..8).unwrap_or_default();
    let scope = format!("{day}/{}/s3/aws4_request", r.region);
    let to_sign = format!(
        "AWS4-HMAC-SHA256\n{}\n{scope}\n{}",
        r.date,
        hex(&Sha256::digest(canonical.as_bytes()))
    );
    let signature = mac(&*signing_key(secret, day, r.region), to_sign.as_bytes());
    // ", " between the fields, as the AWS SDKs send it: the form every compatible server has seen.
    format!(
        "AWS4-HMAC-SHA256 Credential={access_key_id}/{scope}, SignedHeaders={signed}, Signature={}",
        hex(&*signature)
    )
}

#[cfg(test)]
mod tests {
    //! The four worked examples of the Amazon S3 documentation, "Signature Calculations for the Authorization Header:
    //! Transferring Payload in a Single Chunk", read on 2026-12-25. The key pair is AWS's published example.
    use super::*;

    const ID: &str = "AKIAIOSFODNN7EXAMPLE";
    const SECRET: &str = "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY";

    fn check(
        method: &str,
        path: &str,
        query: &str,
        extra: &[(&str, &str)],
        body: &[u8],
        want: (&str, &str),
    ) {
        let hash: [u8; 32] = Sha256::digest(body).into();
        let mut headers: Vec<(String, String)> = extra
            .iter()
            .chain(&[
                ("host", "examplebucket.s3.amazonaws.com"),
                ("x-amz-content-sha256", hex(&hash).as_str()),
                ("x-amz-date", "20130524T000000Z"),
            ])
            .map(|(n, v)| (n.to_string(), v.to_string()))
            .collect();
        headers.sort();
        let r = ToSign {
            method,
            path,
            query,
            headers: &headers,
            payload_sha256: &hash,
            date: "20130524T000000Z",
            region: "us-east-1",
        };
        let (canonical, signed) = canonical_request(&r);
        assert_eq!(hex(&Sha256::digest(canonical.as_bytes())), want.0);
        assert_eq!(
            authorization(&r, ID, SECRET),
            format!(
                "AWS4-HMAC-SHA256 Credential={ID}/20130524/us-east-1/s3/aws4_request, SignedHeaders={signed}, Signature={}",
                want.1
            )
        );
    }

    #[test]
    fn aws_example_get_object() {
        check(
            "GET",
            "/test.txt",
            "",
            &[("range", "bytes=0-9")],
            b"",
            (
                "7344ae5b7ee6c3e7e6b0fe0640412a37625d1fbfff95c48bbb2dc43964946972",
                "f0e8bdb87c964420e857bd35b5d6ed310bd44f0170aba48dd91039c6036bdb41",
            ),
        );
    }

    #[test]
    fn aws_example_put_object() {
        check(
            "PUT",
            &format!("/{}", crate::encode::uri_encode("test$file.text", true)),
            "",
            &[
                ("date", "Fri, 24 May 2013 00:00:00 GMT"),
                ("x-amz-storage-class", "REDUCED_REDUNDANCY"),
            ],
            b"Welcome to Amazon S3.",
            (
                "9e0e90d9c76de8fa5b200d8c849cd5b8dc7a3be3951ddb7f6a76b4158342019d",
                "98ad721746da40c64f1a55b78f14c238d841ea1380cd77a1b5971af0ece108bd",
            ),
        );
    }

    #[test]
    fn aws_example_get_bucket_lifecycle() {
        check(
            "GET",
            "/",
            "lifecycle=",
            &[],
            b"",
            (
                "9766c798316ff2757b517bc739a67f6213b4ab36dd5da2f94eaebf79c77395ca",
                "fea454ca298b7da1c68078a5d1bdbfbbe0d65c699e0f91ac7a200a0136783543",
            ),
        );
    }

    #[test]
    fn aws_example_list_objects() {
        check(
            "GET",
            "/",
            "max-keys=2&prefix=J",
            &[],
            b"",
            (
                "df57d21db20da04d7fa30298dd4488ba3a2b47ca3a489c74750e0f1e7df1b9b7",
                "34b48302e7b5fa45bde8084f4b7868a86f0a534bc59db6670ed5711ef69dc6f7",
            ),
        );
    }
}
