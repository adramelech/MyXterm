//! The packets of MS-TSGU's HTTP transport (sections 2.2.5.3 and 2.2.10): what is sent, and how an answer is read.
//!
//! Everything a gateway sends is untrusted: a length is checked against the bytes that are there before anything is taken
//! ([`Fields`]), and a packet against [`MAX_PACKET`] before it is collected.

/// Packet type, two reserved bytes, the length of the whole packet.
pub const HEADER: usize = 8;
/// The longest packet: a data packet with its two length bytes. (A tunnel answer is at most 65536 bytes.)
pub const MAX_PACKET: usize = HEADER + 2 + u16::MAX as usize;

pub mod kind {
    pub const HANDSHAKE_REQUEST: u16 = 0x1;
    pub const HANDSHAKE_RESPONSE: u16 = 0x2;
    pub const TUNNEL_CREATE: u16 = 0x4;
    pub const TUNNEL_RESPONSE: u16 = 0x5;
    pub const TUNNEL_AUTH: u16 = 0x6;
    pub const TUNNEL_AUTH_RESPONSE: u16 = 0x7;
    pub const CHANNEL_CREATE: u16 = 0x8;
    pub const CHANNEL_RESPONSE: u16 = 0x9;
    pub const DATA: u16 = 0xA;
    pub const KEEPALIVE: u16 = 0xD;
    pub const CLOSE_CHANNEL: u16 = 0x10;
    pub const CLOSE_CHANNEL_RESPONSE: u16 = 0x11;
}

/// What this client can do: honour an idle timeout, show a message to be accepted. Not: a health check (NAP), service
/// messages, signing in again, the UDP side transport.
pub const CAPABILITIES: u32 = CAP_IDLE_TIMEOUT | CAP_CONSENT;
const CAP_IDLE_TIMEOUT: u32 = 0x2;
const CAP_CONSENT: u32 = 0x4;

/// A packet that breaks the published layout; what is wrong with it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bad(pub &'static str);

/// A bounded little-endian reader.
pub struct Fields<'a>(&'a [u8]);

impl<'a> Fields<'a> {
    pub fn new(body: &'a [u8]) -> Fields<'a> {
        Fields(body)
    }
    fn take(&mut self, n: usize) -> Result<&'a [u8], Bad> {
        let (head, rest) = self
            .0
            .split_at_checked(n)
            .ok_or(Bad("a packet is shorter than its fields"))?;
        self.0 = rest;
        Ok(head)
    }
    fn array<const N: usize>(&mut self) -> Result<[u8; N], Bad> {
        let mut out = [0; N];
        out.copy_from_slice(self.take(N)?);
        Ok(out)
    }
    fn u8(&mut self) -> Result<u8, Bad> {
        Ok(self.array::<1>()?[0])
    }
    fn u16(&mut self) -> Result<u16, Bad> {
        Ok(u16::from_le_bytes(self.array()?))
    }
    fn u32(&mut self) -> Result<u32, Bad> {
        Ok(u32::from_le_bytes(self.array()?))
    }
    /// HTTP_UNICODE_STRING: a length in bytes, then UTF-16.
    fn unicode(&mut self) -> Result<String, Bad> {
        let n = usize::from(self.u16()?);
        if n % 2 != 0 {
            return Err(Bad("a text has an odd number of bytes"));
        }
        let units = self
            .take(n)?
            .as_chunks()
            .0
            .iter()
            .map(|b| u16::from_le_bytes(*b));
        let text: String = char::decode_utf16(units)
            .map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER))
            .collect();
        // Up to the terminating NUL, when there is one.
        Ok(text.split('\0').next().unwrap_or_default().to_string())
    }
}

/// A packet's type and length from its header.
pub fn header(h: &[u8; HEADER]) -> Result<(u16, usize), Bad> {
    let kind = u16::from_le_bytes([h[0], h[1]]);
    let len = u32::from_le_bytes([h[4], h[5], h[6], h[7]]) as usize;
    if len < HEADER {
        return Err(Bad("a packet is shorter than its header"));
    }
    if len > MAX_PACKET {
        return Err(Bad("a packet is longer than any packet can be"));
    }
    Ok((kind, len))
}

fn packet(kind: u16, body: &[u8]) -> Vec<u8> {
    let len = (HEADER + body.len()) as u32;
    let mut out = Vec::with_capacity(HEADER + body.len());
    out.extend_from_slice(&kind.to_le_bytes());
    out.extend_from_slice(&[0, 0]);
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(body);
    out
}

/// A string with its length in bytes, the terminating NUL included in both: how FreeRDP sends it and gateways take it.
/// (The published text says neither that the NUL belongs to it nor that it doesn't.) `None`: longer than the field.
fn unicode(text: &str) -> Option<Vec<u8>> {
    let units: Vec<u16> = text.encode_utf16().chain([0]).collect();
    let bytes = u16::try_from(units.len() * 2).ok()?;
    let mut out = bytes.to_le_bytes().to_vec();
    out.extend(units.iter().flat_map(|u| u.to_le_bytes()));
    Some(out)
}

/// Version 1.0, no extended sign-in: the HTTP request already signed in.
pub fn handshake_request() -> Vec<u8> {
    packet(kind::HANDSHAKE_REQUEST, &[1, 0, 0, 0, 0, 0])
}

pub fn tunnel_create() -> Vec<u8> {
    let mut body = CAPABILITIES.to_le_bytes().to_vec();
    // No optional fields (no cookie, no reauthentication), two reserved bytes.
    body.extend_from_slice(&[0, 0, 0, 0]);
    packet(kind::TUNNEL_CREATE, &body)
}

/// Asks for the tunnel's authorisation. The gateway logs `client`: a fixed name, never this computer's.
pub fn tunnel_auth(client: &str) -> Option<Vec<u8>> {
    let mut body = vec![0, 0];
    body.extend(unicode(client)?);
    Some(packet(kind::TUNNEL_AUTH, &body))
}

/// The connection to `host`:`port`, one name and no alternatives.
pub fn channel_create(host: &str, port: u16) -> Option<Vec<u8>> {
    let mut body = vec![1, 0];
    body.extend_from_slice(&port.to_le_bytes());
    // Protocol 3: RDP over TCP.
    body.extend_from_slice(&3u16.to_le_bytes());
    body.extend(unicode(host)?);
    Some(packet(kind::CHANNEL_CREATE, &body))
}

/// The ten bytes in front of `n` data bytes.
pub fn data_head(n: u16) -> [u8; HEADER + 2] {
    let mut h = [0; HEADER + 2];
    h[..2].copy_from_slice(&kind::DATA.to_le_bytes());
    h[4..8].copy_from_slice(&((HEADER + 2) as u32 + u32::from(n)).to_le_bytes());
    h[8..].copy_from_slice(&n.to_le_bytes());
    h
}

pub fn keepalive() -> Vec<u8> {
    packet(kind::KEEPALIVE, &[])
}

pub fn close(kind: u16, status: u32) -> Vec<u8> {
    packet(kind, &status.to_le_bytes())
}

/// The answer to the handshake: its error code.
pub fn handshake_response(body: &[u8]) -> Result<u32, Bad> {
    let mut f = Fields::new(body);
    let error = f.u32()?;
    let (_major, _minor) = (f.u8()?, f.u8()?);
    let (_server, _extended_auth) = (f.u16()?, f.u16()?);
    Ok(error)
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct TunnelResponse {
    pub status: u32,
    /// What the gateway can do; 0 when it doesn't say.
    pub capabilities: u32,
    pub consent: Option<String>,
}

impl TunnelResponse {
    /// MS-TSGU 3.3.5: the idle limit counts only for a gateway that says it has one.
    pub fn has_idle_limit(&self) -> bool {
        self.capabilities & CAP_IDLE_TIMEOUT != 0
    }
}

/// The nonce of a health check. Microsoft's page gives it 16 bytes, FreeRDP skips 20.
const NONCES: [usize; 2] = [16, 20];

/// The message behind the health check's nonce and certificate, which are skipped: no health report was offered, and a
/// gateway that insists on one says so in its next answer. Of the two layouts, the one that fits the packet exactly.
fn behind_health(rest: &[u8], consent: bool) -> Result<Option<String>, Bad> {
    let read = |nonce: usize| {
        let mut f = Fields::new(rest);
        f.take(nonce)?;
        let n = usize::from(f.u16()?);
        f.take(n)?;
        let text = consent.then(|| f.unicode()).transpose()?;
        Ok((text, f.0.is_empty()))
    };
    let mut first = Err(Bad("a packet is shorter than its fields"));
    for nonce in NONCES {
        match read(nonce) {
            Ok((text, true)) => return Ok(text),
            r if first.is_err() => first = r.map(|(text, _)| text),
            _ => {}
        }
    }
    // Without a message nothing behind the flag is of use, whatever its layout.
    if consent { first } else { Ok(None) }
}

pub fn tunnel_response(body: &[u8]) -> Result<TunnelResponse, Bad> {
    let mut f = Fields::new(body);
    let _server = f.u16()?;
    let status = f.u32()?;
    let present = f.u16()?;
    let _reserved = f.u16()?;
    let mut out = TunnelResponse {
        status,
        ..Default::default()
    };
    if status != 0 {
        return Ok(out);
    }
    if present & 0x1 != 0 {
        f.u32()?;
    }
    if present & 0x2 != 0 {
        out.capabilities = f.u32()?;
    }
    let consent = present & 0x10 != 0;
    if present & 0x4 != 0 {
        out.consent = behind_health(f.0, consent)?;
    } else if consent {
        out.consent = Some(f.unicode()?);
    }
    Ok(out)
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct TunnelAuthResponse {
    pub error: u32,
    pub redirection: u32,
    /// Minutes; 0: none.
    pub idle: u32,
}

pub fn tunnel_auth_response(body: &[u8]) -> Result<TunnelAuthResponse, Bad> {
    let mut f = Fields::new(body);
    let error = f.u32()?;
    let present = f.u16()?;
    let _reserved = f.u16()?;
    let mut out = TunnelAuthResponse {
        error,
        ..Default::default()
    };
    if error != 0 {
        return Ok(out);
    }
    if present & 0x1 != 0 {
        out.redirection = f.u32()?;
    }
    if present & 0x2 != 0 {
        out.idle = f.u32()?;
    }
    Ok(out)
}

/// The error code of a channel answer. What else it carries (its number, the UDP cookie) isn't used.
pub fn channel_response(body: &[u8]) -> Result<u32, Bad> {
    let mut f = Fields::new(body);
    let error = f.u32()?;
    let (_present, _reserved) = (f.u16()?, f.u16()?);
    Ok(error)
}

pub fn close_status(body: &[u8]) -> Result<u32, Bad> {
    Fields::new(body).u32()
}

/// TSG_REDIRECTION_FLAGS / HTTP_TUNNEL_REDIR: (no clipboard, no folders). "Enable all" beside a flag that forbids
/// something doesn't lift it.
pub fn redirection_limits(flags: u32) -> (bool, bool) {
    const DISABLE_ALL: u32 = 0x4000_0000;
    const DISABLE_DRIVE: u32 = 0x1;
    const DISABLE_CLIPBOARD: u32 = 0x8;
    (
        flags & (DISABLE_ALL | DISABLE_CLIPBOARD) != 0,
        flags & (DISABLE_ALL | DISABLE_DRIVE) != 0,
    )
}
