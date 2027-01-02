//! What a server sends to a forwarded SSH agent, and what the agent answers. Must never panic; what is taken from a
//! message is a part of it, and only the two known kinds of data are ever signed.

#![no_main]

use libfuzzer_sys::fuzz_target;
use myxterm_ssh::agent_forward::sign_data::{self, Purpose};
use myxterm_ssh::agent_forward::wire::{self, Request};

fn inside(part: &[u8], whole: &[u8]) -> bool {
    whole.as_ptr_range().start <= part.as_ptr_range().start
        && part.as_ptr_range().end <= whole.as_ptr_range().end
}

/// Whether `part` is in `data` with its length in front, as every string of a request is.
fn named(part: &[u8], data: &[u8]) -> bool {
    let mut framed = (part.len() as u32).to_be_bytes().to_vec();
    framed.extend_from_slice(part);
    data.windows(framed.len()).any(|w| w == framed)
}

fuzz_target!(|data: &[u8]| {
    if let Some(prefix) = data.first_chunk::<4>()
        && let Some(n) = wire::message_len(*prefix)
    {
        assert!((1..=wire::MAX_MESSAGE).contains(&n));
    }
    match wire::request(data) {
        Request::Keys => assert_eq!(data, [11]),
        Request::Refused => {}
        Request::Bind(message) => assert_eq!(message, data),
        Request::Sign {
            key,
            data: signed,
            flags,
        } => {
            assert!(inside(key, data) && inside(signed, data));
            assert_eq!(flags & !(wire::RSA_SHA2_256 | wire::RSA_SHA2_512), 0);
            let _ = sign_data::is_sha1(key, flags);
            match sign_data::purpose(key, signed) {
                Some(Purpose::SignIn { user, host_key }) => {
                    assert!(user.len() <= 256 && named(user, signed));
                    assert!(host_key.is_none_or(|k| !k.is_empty() && named(k, signed)));
                    assert!(!signed.starts_with(b"SSHSIG"));
                }
                Some(Purpose::Signature { namespace }) => {
                    assert!((1..=256).contains(&namespace.len()) && named(namespace, signed));
                    assert!(signed.starts_with(b"SSHSIG"));
                }
                None => {}
            }
            // What goes on to the agent says the same.
            let on = wire::ask_signature(key, signed, flags);
            assert_eq!(wire::request(&on[4..]), wire::request(data));
        }
    }
    if let Some(keys) = wire::read_keys(data) {
        assert!(keys.len() <= wire::MAX_KEYS);
        assert!(keys.iter().all(|k| k.blob.len() + k.comment.len() <= data.len()));
    }
    if let Some(signature) = wire::read_signature(data) {
        assert!(signature.len() < data.len());
    }
});
