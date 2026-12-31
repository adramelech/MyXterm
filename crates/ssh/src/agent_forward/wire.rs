//! Messages of the agent protocol (draft-ietf-sshm-ssh-agent) as a server sends them, and the answers.
//!
//! Everything here comes from an untrusted server: no length is believed before it is compared with what is there, and
//! a message that has a byte too many or too few is refused as a whole.

/// The longest message taken from a server or an agent, as OpenSSH's own agent (`AGENT_MAX_LEN`).
pub const MAX_MESSAGE: usize = 256 * 1024;
/// The largest number of keys a server is told about.
pub const MAX_KEYS: usize = 256;

const FAILURE: u8 = 5;
const REQUEST_IDENTITIES: u8 = 11;
const IDENTITIES_ANSWER: u8 = 12;
const SIGN_REQUEST: u8 = 13;
const SIGN_RESPONSE: u8 = 14;
const EXTENSION: u8 = 27;
/// OpenSSH's own `ssh` tells the agent with it which connection a socket is used for.
const SESSION_BIND: &[u8] = b"session-bind@openssh.com";

/// The two flags of a signing request that mean something (`rsa-sha2-256`, `rsa-sha2-512`); no other goes on.
pub const RSA_SHA2_256: u32 = 2;
pub const RSA_SHA2_512: u32 = 4;

/// Reads the SSH wire types from a slice. `None` as soon as something isn't there.
#[derive(Clone, Copy)]
pub(crate) struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    pub(crate) fn new(b: &'a [u8]) -> Reader<'a> {
        Reader(b)
    }

    pub(crate) fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let (head, rest) = self.0.split_at_checked(n)?;
        self.0 = rest;
        Some(head)
    }

    pub(crate) fn u8(&mut self) -> Option<u8> {
        self.take(1).map(|b| b[0])
    }

    pub(crate) fn u32(&mut self) -> Option<u32> {
        self.take(4)
            .and_then(|b| b.try_into().ok())
            .map(u32::from_be_bytes)
    }

    pub(crate) fn string(&mut self) -> Option<&'a [u8]> {
        let n = usize::try_from(self.u32()?).ok()?;
        self.take(n)
    }

    /// Nothing is left.
    pub(crate) fn done(self) -> Option<()> {
        self.0.is_empty().then_some(())
    }
}

pub(crate) fn put_string(out: &mut Vec<u8>, s: &[u8]) {
    // Longer than 4 GiB can't happen: every caller's data was in a message of at most `MAX_MESSAGE`.
    out.extend_from_slice(&u32::try_from(s.len()).unwrap_or(u32::MAX).to_be_bytes());
    out.extend_from_slice(s);
}

/// The length of the message after these four bytes; `None` ends the channel, before anything is allocated for it.
pub fn message_len(prefix: [u8; 4]) -> Option<usize> {
    let n = usize::try_from(u32::from_be_bytes(prefix)).ok()?;
    (1..=MAX_MESSAGE).contains(&n).then_some(n)
}

/// What a server asks for. The slices are parts of its message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Request<'a> {
    /// The list of keys.
    Keys,
    Sign {
        key: &'a [u8],
        data: &'a [u8],
        /// Only [`RSA_SHA2_256`] and [`RSA_SHA2_512`]; everything else the server set is gone.
        flags: u32,
    },
    /// The `ssh` on the server says where it goes on to. It can only narrow what the agent allows, so the agent gets it as
    /// it came: the whole message, without its length.
    Bind(&'a [u8]),
    /// Add, remove, lock, smart cards, other extensions, and what isn't well formed: answered with "failure", never
    /// shown to the agent.
    Refused,
}

/// Reads one message (without its length).
pub fn request(message: &[u8]) -> Request<'_> {
    parse(message).unwrap_or(Request::Refused)
}

fn parse(message: &[u8]) -> Option<Request<'_>> {
    let mut r = Reader::new(message);
    Some(match r.u8()? {
        REQUEST_IDENTITIES => {
            r.done()?;
            Request::Keys
        }
        SIGN_REQUEST => {
            let (key, data, flags) = (r.string()?, r.string()?, r.u32()?);
            r.done()?;
            Request::Sign {
                key,
                data,
                flags: flags & (RSA_SHA2_256 | RSA_SHA2_512),
            }
        }
        EXTENSION if r.string()? == SESSION_BIND => {
            // Host key, session id, signature, "this is a forwarding".
            let (host, session, signature) = (r.string()?, r.string()?, r.string()?);
            let whole = !host.is_empty() && !signature.is_empty() && r.u8()? <= 1;
            // OpenSSH's agent takes no longer one either; a key exchange makes 20 to 64 bytes.
            if !whole || !(1..=128).contains(&session.len()) {
                return None;
            }
            r.done()?;
            Request::Bind(message)
        }
        _ => return None,
    })
}

/// One message with its length in front.
fn framed(body: Vec<u8>) -> Vec<u8> {
    let mut out = Vec::with_capacity(body.len() + 4);
    put_string(&mut out, &body);
    out
}

pub fn failure() -> Vec<u8> {
    framed(vec![FAILURE])
}

/// The list for the server. The comments are left out: they hold user names, computer names and addresses, and nothing
/// on the server needs them.
pub fn keys_answer<'a>(keys: impl IntoIterator<Item = &'a [u8]>) -> Vec<u8> {
    let (mut n, mut list) = (0u32, Vec::new());
    for k in keys.into_iter().take(MAX_KEYS) {
        if list.len() + k.len() + 16 > MAX_MESSAGE {
            break;
        }
        n += 1;
        put_string(&mut list, k);
        put_string(&mut list, b"");
    }
    let mut body = vec![IDENTITIES_ANSWER];
    body.extend_from_slice(&n.to_be_bytes());
    body.extend_from_slice(&list);
    framed(body)
}

pub fn signature_answer(signature: &[u8]) -> Vec<u8> {
    let mut body = vec![SIGN_RESPONSE];
    put_string(&mut body, signature);
    framed(body)
}

/// Our own questions to the agent.
pub fn ask_keys() -> Vec<u8> {
    framed(vec![REQUEST_IDENTITIES])
}

pub fn ask_signature(key: &[u8], data: &[u8], flags: u32) -> Vec<u8> {
    let mut body = vec![SIGN_REQUEST];
    put_string(&mut body, key);
    put_string(&mut body, data);
    body.extend_from_slice(&(flags & (RSA_SHA2_256 | RSA_SHA2_512)).to_be_bytes());
    framed(body)
}

/// Tells the agent for which connection its socket is used, and that it is a server that asks (`forwarding`).
pub fn ask_bind(host_key: &[u8], session_id: &[u8], signature: &[u8], forwarding: bool) -> Vec<u8> {
    let mut body = vec![EXTENSION];
    put_string(&mut body, SESSION_BIND);
    put_string(&mut body, host_key);
    put_string(&mut body, session_id);
    put_string(&mut body, signature);
    body.push(u8::from(forwarding));
    framed(body)
}

/// A key of the agent: its blob and its comment, which only the person sees.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentKey {
    pub blob: Vec<u8>,
    pub comment: Vec<u8>,
}

/// Reads the agent's list. The agent is the person's own program, but its answer is checked like any other.
pub fn read_keys(answer: &[u8]) -> Option<Vec<AgentKey>> {
    let mut r = Reader::new(answer);
    if r.u8()? != IDENTITIES_ANSWER {
        return None;
    }
    let n = usize::try_from(r.u32()?).ok()?;
    let mut keys = Vec::new();
    for i in 0..n {
        let (blob, comment) = (r.string()?, r.string()?);
        if i < MAX_KEYS {
            keys.push(AgentKey {
                blob: blob.to_vec(),
                comment: comment.to_vec(),
            });
        }
    }
    r.done()?;
    Some(keys)
}

/// Reads the agent's signature; `None` when it refused.
pub fn read_signature(answer: &[u8]) -> Option<Vec<u8>> {
    let mut r = Reader::new(answer);
    if r.u8()? != SIGN_RESPONSE {
        return None;
    }
    let s = r.string()?;
    r.done()?;
    Some(s.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The message without its length, which has to be right.
    fn body(framed: &[u8]) -> &[u8] {
        let n = message_len(framed[..4].try_into().expect("four")).expect("a length");
        assert_eq!(framed.len(), n + 4);
        &framed[4..]
    }

    #[test]
    fn a_length_is_checked_before_anything_is_read() {
        assert_eq!(message_len([0, 0, 0, 0]), None);
        assert_eq!(message_len([0xff; 4]), None);
        assert_eq!(message_len([0, 0, 0, 1]), Some(1));
        let most = u32::try_from(MAX_MESSAGE).expect("small");
        assert_eq!(message_len(most.to_be_bytes()), Some(MAX_MESSAGE));
        assert_eq!(message_len((most + 1).to_be_bytes()), None);
    }

    #[test]
    fn a_server_can_ask_for_the_list_and_a_signature() {
        assert_eq!(request(body(&ask_keys())), Request::Keys);
        let m = ask_signature(b"key", b"data", RSA_SHA2_512);
        assert_eq!(
            request(body(&m)),
            Request::Sign {
                key: b"key",
                data: b"data",
                flags: RSA_SHA2_512
            }
        );
        // Flags nobody knows don't reach the agent.
        let mut m = body(&m).to_vec();
        let at = m.len() - 4;
        m[at..].copy_from_slice(&[0xff; 4]);
        assert!(matches!(request(&m), Request::Sign { flags: 6, .. }));
    }

    /// Everything that changes the agent, every other extension, and what isn't exactly one message.
    #[test]
    fn everything_else_is_refused() {
        for kind in (0..=u8::MAX).filter(|k| ![11, 13, 27].contains(k)) {
            assert_eq!(request(&[kind]), Request::Refused, "{kind}");
            assert_eq!(request(&[kind, 0, 0, 0, 0]), Request::Refused, "{kind}");
        }
        assert_eq!(request(b""), Request::Refused);
        let mut other = vec![27];
        put_string(&mut other, b"restrict-destination-v00@openssh.com");
        assert_eq!(request(&other), Request::Refused);
        for m in [
            ask_keys(),
            ask_signature(b"key", b"data", 0),
            ask_bind(b"host", &[7; 32], b"signature", true),
        ] {
            let m = body(&m);
            assert_ne!(request(m), Request::Refused);
            let long = [m, b"\0"].concat();
            assert_eq!(request(&long), Request::Refused, "a byte too many: {m:?}");
            for cut in 0..m.len() {
                assert_eq!(request(&m[..cut]), Request::Refused, "cut at {cut}: {m:?}");
            }
        }
    }

    #[test]
    fn a_bind_of_the_servers_own_ssh_goes_on_as_it_came() {
        let m = ask_bind(b"host", &[7; 32], b"signature", false);
        assert_eq!(request(body(&m)), Request::Bind(body(&m)));
        for bad in [
            ask_bind(b"", &[7; 32], b"signature", false),
            ask_bind(b"host", b"", b"signature", false),
            ask_bind(b"host", &[7; 129], b"signature", false),
            ask_bind(b"host", &[7; 32], b"", false),
        ] {
            assert_eq!(request(body(&bad)), Request::Refused);
        }
        let mut two = body(&m).to_vec();
        *two.last_mut().expect("a byte") = 2;
        assert_eq!(request(&two), Request::Refused);
    }

    #[test]
    fn the_list_has_no_comments_and_an_end() {
        let keys: Vec<Vec<u8>> = (0..300u32).map(|i| i.to_be_bytes().to_vec()).collect();
        let a = keys_answer(keys.iter().map(Vec::as_slice));
        let read = read_keys(body(&a)).expect("a list");
        assert_eq!(read.len(), MAX_KEYS);
        assert!(read.iter().zip(&keys).all(|(r, k)| &r.blob == k));
        assert!(read.iter().all(|k| k.comment.is_empty()));
        let big = vec![0u8; MAX_MESSAGE / 2];
        let a = keys_answer([big.as_slice(), &big, &big]);
        assert_eq!(read_keys(body(&a)).expect("a list").len(), 1);
    }

    #[test]
    fn an_agents_answer_is_read_or_refused_as_a_whole() {
        let s = signature_answer(b"signature");
        assert_eq!(read_signature(body(&s)).as_deref(), Some(&b"signature"[..]));
        assert_eq!(read_signature(body(&failure())), None);
        assert_eq!(read_keys(body(&failure())), None);
        // A number of keys that isn't there costs nothing.
        assert_eq!(read_keys(&[12, 0xff, 0xff, 0xff, 0xff]), None);
        for cut in 0..body(&s).len() {
            assert_eq!(read_signature(&body(&s)[..cut]), None);
        }
    }
}
