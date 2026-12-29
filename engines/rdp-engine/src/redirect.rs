//! Following a server handover: Server Redirection ([MS-RDPBCGR] 2.2.13) to the same computer, then RDSTLS
//! ([MS-RDPBCGR] 2.2.17, 5.4.5.3) with the one-time credentials it carried. GNOME Remote Desktop's remote-login mode
//! does this after the NLA sign-in: the system daemon hands the connection to the greeter, later to the user's
//! session, each with its own certificate (named in the PDU).
//!
//! What is followed (RDP_REDIRECT_R1): only during a connected session that signed in with NLA, at most
//! `myxterm_rdp::sequence::MAX_HANDOVERS` times, only a redirection of exactly GNOME's shape (load-balance info,
//! user name, one-time password marked for RDSTLS, redirection GUID, target certificate, nothing that names another
//! computer). The helper reconnects to the address it is already connected to (never re-resolved), asks for RDSTLS,
//! and accepts only the certificate the PDU named (handshake signature verified as for any pin). Nothing from it
//! reaches the app, the keychain, a log or the Client Info PDU.
//!
//! IronRDP decodes the PDU (`ironrdp_pdu::rdp::server_redirection`) and runs the connection after RDSTLS; it has no
//! RDSTLS, and it rejects the PDU when a FreeRDP-based server sets the Share Control PDU version (`0x001A`, which
//! GNOME's does). Both are here.
//!
//! [MS-RDPBCGR]: https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpbcgr/

use ironrdp_pdu::rdp::server_redirection::{
    ELEMENT_TYPE_CERTIFICATE, ENCODING_TYPE_ASN1_DER, ServerRedirectionFlags as F,
    ServerRedirectionPdu,
};
use zeroize::{Zeroize, Zeroizing};

/// Caps on what a redirection may carry (all far above what GNOME sends).
pub const MAX_PASSWORD: usize = 512;
pub const MAX_GUID: usize = 256;
pub const MAX_USERNAME_CHARS: usize = 256;
pub const MAX_CERTIFICATE: usize = 16 << 10;
/// IronRDP's limit for an opaque routing token.
pub const MAX_ROUTING_TOKEN: usize = 238;

/// The one-time credentials of a handover. Zeroized on drop; never printed.
pub struct Handover {
    pub session_id: u32,
    /// The X.224 routing token (the load-balance info without its CRLF), e.g. `Cookie: msts=1234`.
    pub routing_token: String,
    pub username: Zeroizing<String>,
    pub guid: Zeroizing<Vec<u8>>,
    pub password: Zeroizing<Vec<u8>>,
    /// SHA-256 of the target certificate (DER): the only certificate the second connection accepts.
    pub certificate_sha256: [u8; 32],
}

impl std::fmt::Debug for Handover {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Handover(<redacted>)")
    }
}

/// The redirection flags a followed handover must carry, and the only other ones it may.
const REQUIRED: F = F::LOAD_BALANCE_INFO
    .union(F::USERNAME)
    .union(F::PASSWORD)
    .union(F::PASSWORD_IS_PK_ENCRYPTED)
    .union(F::REDIRECTION_GUID)
    .union(F::TARGET_CERTIFICATE);
const ALLOWED: F = REQUIRED
    .union(F::DONT_STORE_USERNAME)
    .union(F::SERVER_TSV_CAPABLE);

/// Why a redirection isn't followed (shown under Details; never contains a secret).
#[derive(Debug, PartialEq, Eq)]
pub struct Refused(pub String);

/// Takes the one-time credentials out of `pdu` (the PDU keeps no copy of the password or GUID) and checks it is a
/// handover MyXterm follows.
pub fn handover(mut pdu: ServerRedirectionPdu) -> Result<Handover, Refused> {
    // Move the secrets out first, so they are wiped whatever is refused below.
    let password = Zeroizing::new(pdu.password.take().unwrap_or_default());
    let guid = Zeroizing::new(pdu.redirection_guid.take().unwrap_or_default());
    let username = Zeroizing::new(match pdu.username.take() {
        Some(username) => username
            .into_native()
            .map_err(|_| Refused("the redirection user name isn't valid Unicode".into()))?,
        None => String::new(),
    });
    let flags = pdu.flags;
    let names_elsewhere = F::TARGET_NET_ADDRESS
        | F::TARGET_FQDN
        | F::TARGET_NETBIOS_NAME
        | F::TARGET_NET_ADDRESSES
        | F::CLIENT_TSV_URL;
    if flags.intersects(names_elsewhere) || pdu.target_net_address.is_some() {
        return Err(Refused(
            "the server asked to continue on another computer (it named a target address); MyXterm only follows \
             a handover to the computer it is connected to"
                .into(),
        ));
    }
    if flags.intersects(F::SMARTCARD_LOGON | F::DOMAIN) || pdu.domain.is_some() {
        return Err(Refused(
            "the redirection asks for a domain or smart-card sign-in, which MyXterm doesn't follow"
                .into(),
        ));
    }
    if !flags.contains(REQUIRED) {
        return Err(Refused(format!(
            "this kind of redirection isn't supported (only a same-computer handover with one-time RDSTLS \
             credentials; flags 0x{:08x})",
            flags.bits()
        )));
    }
    let unknown = flags.difference(ALLOWED);
    if !unknown.is_empty() {
        return Err(Refused(format!(
            "the redirection carries flags MyXterm doesn't know (0x{:08x})",
            unknown.bits()
        )));
    }
    if password.is_empty() || password.len() > MAX_PASSWORD {
        return Err(Refused(
            "the one-time password is missing or too long".into(),
        ));
    }
    if guid.is_empty() || guid.len() > MAX_GUID {
        return Err(Refused(
            "the redirection GUID is missing or too long".into(),
        ));
    }
    let chars = username.chars().count();
    if chars == 0 || chars > MAX_USERNAME_CHARS || username.chars().any(char::is_control) {
        return Err(Refused(
            "the user name is missing, too long or not printable".into(),
        ));
    }
    let lb = pdu.load_balance_info.take().unwrap_or_default();
    let lb = lb.strip_suffix(b"\r\n").unwrap_or(&lb);
    if lb.is_empty()
        || lb.len() > MAX_ROUTING_TOKEN
        || !lb.iter().all(|b| (0x20..=0x7E).contains(b))
    {
        return Err(Refused(
            "the routing token is missing, too long or not printable ASCII".into(),
        ));
    }
    let routing_token = String::from_utf8_lossy(lb).into_owned();
    let container = pdu
        .target_certificate
        .take()
        .ok_or_else(|| Refused("the redirection names no target certificate".into()))?;
    // Exactly one element, a DER certificate (IronRDP's accessor would silently take the first match).
    let [element] = container.elements.as_slice() else {
        return Err(Refused(format!(
            "the target certificate container holds {} elements, not one",
            container.elements.len()
        )));
    };
    if element.element_type != ELEMENT_TYPE_CERTIFICATE
        || element.encoding != ENCODING_TYPE_ASN1_DER
        || element.data.is_empty()
        || element.data.len() > MAX_CERTIFICATE
    {
        return Err(Refused(
            "the target certificate isn't one DER certificate of a sane size".into(),
        ));
    }
    if x509_parser::parse_x509_certificate(&element.data).is_err() {
        return Err(Refused("the target certificate doesn't parse".into()));
    }
    Ok(Handover {
        session_id: pdu.session_id,
        routing_token,
        username,
        guid,
        password,
        certificate_sha256: myxterm_tlstrust::sha256_fingerprint(&element.data),
    })
}

/// FreeRDP-based servers (GNOME Remote Desktop) send the Enhanced Security Server Redirection PDU with the Share
/// Control PDU version set (`pduType` `0x001A`), which MS-RDPBCGR 2.2.13.3.1 says must be zero and IronRDP refuses.
/// Called only after IronRDP failed on a slow-path frame (never on the hot path): if `frame` is an MCS Send Data
/// Indication whose user data is exactly that PDU, decodes a copy with the version cleared. The copy (it holds the
/// one-time password) is wiped.
pub fn decode_versioned_redirection(frame: &[u8]) -> Option<ServerRedirectionPdu> {
    let ctx = ironrdp_pdu::mcs::decode_send_data_indication(frame).ok()?;
    let data = ctx.user_data;
    if data.len() < 6 || u16::from_le_bytes([data[2], data[3]]) != 0x001A {
        return None;
    }
    let mut copy = Zeroizing::new(data.to_vec());
    copy[2] = 0x0A;
    copy[3] = 0x00;
    let pdu = ironrdp_pdu::rdp::server_redirection::decode_server_redirection(&copy)
        .ok()
        .flatten();
    copy.zeroize();
    pdu.map(|pdu| *pdu)
}

/// A PDU that arrived during the handover connection's licensing phase and isn't a licensing PDU (no
/// `SEC_LICENSE_PKT`), which IronRDP's licensing decoder would refuse ("invalid securityHeaderFlags").
#[derive(Debug)]
pub enum Stray {
    /// A licensing PDU, or something IronRDP handles in this phase (auto-detect, heartbeat, multitransport): left to
    /// IronRDP.
    Licensing,
    /// Another Server Redirection (any Share Control version).
    Redirect(Box<ServerRedirectionPdu>),
    /// Set Error Info: `None` for "no error" (skipped), else the error's description.
    ErrorInfo(Option<String>),
    /// A connect-time Auto-Detect Request on a channel IronRDP doesn't take for the message channel (a FreeRDP-based
    /// server without a message channel sends it anyway); answered by the caller on the same channel.
    AutoDetect {
        channel: u16,
        request: ironrdp_pdu::rdp::autodetect::AutoDetectRequest,
    },
    /// Heartbeat (SEC_HEARTBEAT): nothing to answer.
    Heartbeat,
    /// Deactivate All (Share Control pduType 6): the server tore the share down.
    DeactivateAll,
    /// Something else: its channel and first bytes, for the details (no secret: not a redirection).
    Other(String),
}

/// Classifies a licensing-phase frame (see [`Stray`]). Never panics on hostile input.
pub fn stray_during_licensing(frame: &[u8]) -> Stray {
    use ironrdp_pdu::rdp::headers::{ShareControlHeader, ShareControlPdu, ShareDataPdu};
    let Ok(ctx) = ironrdp_pdu::mcs::decode_send_data_indication(frame) else {
        return Stray::Licensing;
    };
    let d = ctx.user_data;
    if d.len() < 4 {
        return Stray::Licensing;
    }
    let flags = u16::from_le_bytes([d[0], d[1]]);
    let flags_hi = u16::from_le_bytes([d[2], d[3]]);
    if let Some(p) = decode_versioned_redirection(frame) {
        return Stray::Redirect(Box::new(p));
    }
    if let Ok(Some(p)) = ironrdp_pdu::rdp::server_redirection::decode_server_redirection(d) {
        return Stray::Redirect(p);
    }
    if let Ok(h) = ironrdp_core::decode::<ShareControlHeader>(d)
        && let ShareControlPdu::Data(data) = h.share_control_pdu
        && let ShareDataPdu::ServerSetErrorInfo(e) = data.share_data_pdu
    {
        use ironrdp_pdu::rdp::server_error_info::{ErrorInfo, ProtocolIndependentCode};
        return Stray::ErrorInfo(match e.0 {
            ErrorInfo::ProtocolIndependentCode(ProtocolIndependentCode::None) => None,
            other => Some(other.description()),
        });
    }
    // SEC_LICENSE_PKT (IronRDP ignores flagsHi): a licensing PDU, IronRDP's.
    if flags & 0x0080 != 0 {
        return Stray::Licensing;
    }
    // Deactivate All: Share Control totalLength, then pduType 6 (any version).
    if usize::from(flags) == d.len() && flags_hi & 0x000F == 0x0006 {
        return Stray::DeactivateAll;
    }
    // Auto-detect and heartbeat (Basic Security Header): IronRDP only takes them on its message channel, before
    // licensing; here they would reach the licensing decoder.
    if flags & 0x1000 != 0
        && let Ok(req) = ironrdp_core::decode::<ironrdp_pdu::rdp::autodetect::AutoDetectReqPdu>(d)
    {
        return Stray::AutoDetect {
            channel: ctx.channel_id,
            request: req.request,
        };
    }
    if flags & 0x4000 != 0 && d.len() == 8 {
        return Stray::Heartbeat;
    }
    // Multitransport (SEC_TRANSPORT_REQ): IronRDP's.
    if flags_hi == 0 && flags & 0x0002 != 0 {
        return Stray::Licensing;
    }
    let head: Vec<String> = d.iter().take(32).map(|b| format!("{b:02x}")).collect();
    Stray::Other(format!("channel {}: {}", ctx.channel_id, head.join(" ")))
}

/// Hex of `bytes` (at most `max`), for debug details and the debug log.
pub fn hex(bytes: &[u8], max: usize) -> String {
    let mut s: Vec<String> = bytes.iter().take(max).map(|b| format!("{b:02x}")).collect();
    if bytes.len() > max {
        s.push(format!("(+{} bytes)", bytes.len() - max));
    }
    s.join(" ")
}

/// Debug builds only: appends one line to the RDP debug log (`<temp dir>/myxterm-rdp-debug.log`; the helper's
/// environment is allow-listed, so the temp dir is the system default). Called only for frames that carry no secret
/// (licensing-phase frames that are not a redirection). Failures are ignored.
pub fn debug_log(line: &str) {
    if !cfg!(debug_assertions) {
        return;
    }
    use std::io::Write as _;
    let path = std::env::temp_dir().join("myxterm-rdp-debug.log");
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = writeln!(f, "{line}");
    }
}

/// An MCS Send Data Request carrying `user_data` from `initiator` on `channel` (a reply to an auto-detect request).
pub fn send_data_request(initiator: u16, channel: u16, user_data: &[u8]) -> Option<Vec<u8>> {
    use ironrdp_pdu::mcs::{McsMessage, SendDataRequest};
    ironrdp_core::encode_vec(&ironrdp_pdu::x224::X224(McsMessage::SendDataRequest(
        SendDataRequest {
            initiator_id: initiator,
            channel_id: channel,
            user_data: std::borrow::Cow::Borrowed(user_data),
        },
    )))
    .ok()
}

/// RDSTLS ([MS-RDPBCGR] 2.2.17): version 1.
const VERSION_1: u16 = 0x0001;
const TYPE_CAPABILITIES: u16 = 0x0001;
const TYPE_AUTHREQ: u16 = 0x0002;
const TYPE_AUTHRSP: u16 = 0x0004;
const DATA_CAPABILITIES: u16 = 0x0001;
const DATA_PASSWORD_CREDS: u16 = 0x0001;
const DATA_RESULT_CODE: u16 = 0x0001;
pub const CAPABILITIES_LEN: usize = 8;
pub const AUTH_RESPONSE_LEN: usize = 10;

fn u16_at(b: &[u8], i: usize) -> u16 {
    u16::from_le_bytes([b[i], b[i + 1]])
}

/// The server's RDSTLS Capabilities PDU (2.2.17.1): it must support version 1.
pub fn check_capabilities(b: &[u8; CAPABILITIES_LEN]) -> Result<(), String> {
    if u16_at(b, 0) != VERSION_1
        || u16_at(b, 2) != TYPE_CAPABILITIES
        || u16_at(b, 4) != DATA_CAPABILITIES
    {
        return Err("the server's first RDSTLS message isn't a capabilities PDU".into());
    }
    if u16_at(b, 6) & VERSION_1 == 0 {
        return Err("the server doesn't support RDSTLS version 1".into());
    }
    Ok(())
}

/// UTF-16LE with a NUL terminator, as RDSTLS strings are (2.2.17.2).
fn utf16z(s: &str) -> Zeroizing<Vec<u8>> {
    let mut v = Zeroizing::new(Vec::with_capacity((s.len() + 1) * 2));
    for u in s.encode_utf16().chain(std::iter::once(0)) {
        v.extend_from_slice(&u.to_le_bytes());
    }
    v
}

fn push_field(out: &mut Vec<u8>, field: &[u8]) -> Result<(), String> {
    let n = u16::try_from(field.len()).map_err(|_| "an RDSTLS field is too long".to_string())?;
    out.extend_from_slice(&n.to_le_bytes());
    out.extend_from_slice(field);
    Ok(())
}

/// The client's RDSTLS Authentication Request with Password Credentials (2.2.17.2): the GUID and password blob as
/// the redirection carried them, the user name, an empty domain. A zeroizing buffer.
pub fn auth_request(h: &Handover) -> Result<Zeroizing<Vec<u8>>, String> {
    let mut out = Zeroizing::new(Vec::with_capacity(
        16 + h.guid.len() + h.password.len() + 64,
    ));
    for v in [VERSION_1, TYPE_AUTHREQ, DATA_PASSWORD_CREDS] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    push_field(&mut out, &h.guid)?;
    push_field(&mut out, &utf16z(&h.username))?;
    push_field(&mut out, &utf16z(""))?;
    push_field(&mut out, &h.password)?;
    Ok(out)
}

/// The server's RDSTLS Authentication Response (2.2.17.4): `Ok` for RDSTLS_RESULT_SUCCESS, else the result code.
pub fn check_auth_response(b: &[u8; AUTH_RESPONSE_LEN]) -> Result<(), AuthFailure> {
    if u16_at(b, 0) != VERSION_1 || u16_at(b, 2) != TYPE_AUTHRSP || u16_at(b, 4) != DATA_RESULT_CODE
    {
        return Err(AuthFailure::Malformed);
    }
    match u32::from_le_bytes([b[6], b[7], b[8], b[9]]) {
        0 => Ok(()),
        code => Err(AuthFailure::Refused(code)),
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum AuthFailure {
    Malformed,
    Refused(u32),
}

/// A plain name for an RDSTLS result code.
pub fn result_name(code: u32) -> &'static str {
    match code {
        0x0000_0005 => "access denied",
        0x0000_052e => "logon failure",
        0x0000_0530 => "invalid logon hours",
        0x0000_0532 => "password expired",
        0x0000_0533 => "account disabled",
        0x0000_0773 => "password must change",
        0x0000_0775 => "account locked out",
        _ => "unknown result",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ironrdp_pdu::rdp::server_redirection::TargetCertificateContainer;

    fn cert_der() -> Vec<u8> {
        let key = rcgen::KeyPair::generate().unwrap();
        rcgen::CertificateParams::new(vec!["target.example.test".to_string()])
            .unwrap()
            .self_signed(&key)
            .unwrap()
            .der()
            .to_vec()
    }

    /// What GNOME Remote Desktop sends (its flags and field shapes; values made up).
    pub(crate) fn gnome_like(cert: Vec<u8>) -> ServerRedirectionPdu {
        let mut p = ServerRedirectionPdu {
            session_id: 7,
            ..Default::default()
        };
        p.flags = REQUIRED;
        p.load_balance_info = Some(b"Cookie: msts=3141592\r\n".to_vec());
        p.username = Some("someone".into());
        p.password = Some(utf16z("one-time-0123456789").to_vec());
        p.redirection_guid = Some(utf16z("q83vEjRWeJCrze8SNFZ4kA==").to_vec());
        p.target_certificate = Some(TargetCertificateContainer::from_certificate_der(cert));
        p
    }

    #[test]
    fn a_gnome_handover_is_followed_with_its_one_time_credentials() {
        let der = cert_der();
        let h = handover(gnome_like(der.clone())).unwrap();
        assert_eq!(h.session_id, 7);
        assert_eq!(h.routing_token, "Cookie: msts=3141592");
        assert_eq!(h.username.as_str(), "someone");
        assert_eq!(
            h.certificate_sha256,
            myxterm_tlstrust::sha256_fingerprint(&der)
        );
        assert!(!format!("{h:?}").contains("one-time"));
    }

    #[test]
    fn anything_else_is_refused() {
        let der = cert_der();
        type Mutate = fn(&mut ServerRedirectionPdu);
        let cases: &[(&str, Mutate)] = &[
            ("target address", |p| {
                p.flags |= F::TARGET_NET_ADDRESS;
                p.target_net_address = Some("192.0.2.9".into());
            }),
            ("fqdn", |p| p.flags |= F::TARGET_FQDN),
            ("netbios", |p| p.flags |= F::TARGET_NETBIOS_NAME),
            ("address list", |p| p.flags |= F::TARGET_NET_ADDRESSES),
            ("tsv url", |p| p.flags |= F::CLIENT_TSV_URL),
            ("domain", |p| {
                p.flags |= F::DOMAIN;
                p.domain = Some("LAB".into());
            }),
            ("smart card", |p| p.flags |= F::SMARTCARD_LOGON),
            ("no rdstls marker", |p| {
                p.flags.remove(F::PASSWORD_IS_PK_ENCRYPTED)
            }),
            ("no certificate", |p| {
                p.flags.remove(F::TARGET_CERTIFICATE);
                p.target_certificate = None;
            }),
            ("unknown flag", |p| {
                p.flags |= F::from_bits_retain(0x8000_0000);
            }),
            ("empty password", |p| p.password = Some(Vec::new())),
            ("huge password", |p| {
                p.password = Some(vec![1; MAX_PASSWORD + 1])
            }),
            ("huge guid", |p| {
                p.redirection_guid = Some(vec![1; MAX_GUID + 1])
            }),
            ("control char in user", |p| {
                p.username = Some("a\u{1b}[2J".into())
            }),
            ("long user", |p| {
                p.username = Some("u".repeat(MAX_USERNAME_CHARS + 1).into())
            }),
            ("binary routing token", |p| {
                p.load_balance_info = Some(vec![0x01, 0x02])
            }),
            ("long routing token", |p| {
                p.load_balance_info = Some(vec![b'a'; MAX_ROUTING_TOKEN + 1])
            }),
            ("two certificate elements", |p| {
                let c = p.target_certificate.as_mut().unwrap();
                let first = c.elements[0].clone();
                c.elements.push(first);
            }),
            ("not a certificate", |p| {
                p.target_certificate = Some(TargetCertificateContainer::from_certificate_der(vec![
                    1, 2, 3,
                ]))
            }),
        ];
        for (name, mutate) in cases {
            let mut p = gnome_like(der.clone());
            mutate(&mut p);
            assert!(handover(p).is_err(), "{name} must be refused");
        }
    }

    #[test]
    fn rdstls_messages_match_the_spec_layout() {
        // 2.2.17.1: version 1, capabilities, supports version 1.
        assert!(check_capabilities(&[1, 0, 1, 0, 1, 0, 1, 0]).is_ok());
        assert!(
            check_capabilities(&[1, 0, 1, 0, 1, 0, 2, 0]).is_err(),
            "no v1"
        );
        assert!(
            check_capabilities(&[1, 0, 4, 0, 1, 0, 1, 0]).is_err(),
            "wrong type"
        );
        // 2.2.17.4: result codes.
        assert_eq!(check_auth_response(&[1, 0, 4, 0, 1, 0, 0, 0, 0, 0]), Ok(()));
        assert_eq!(
            check_auth_response(&[1, 0, 4, 0, 1, 0, 0x2e, 0x05, 0, 0]),
            Err(AuthFailure::Refused(0x052e))
        );
        assert_eq!(result_name(0x052e), "logon failure");
        assert_eq!(
            check_auth_response(&[1, 0, 1, 0, 1, 0, 0, 0, 0, 0]),
            Err(AuthFailure::Malformed)
        );
        // 2.2.17.2: header, then length-prefixed GUID, user (UTF-16LE + NUL), domain (just NUL), password blob.
        let h = Handover {
            session_id: 1,
            routing_token: "Cookie: msts=1".into(),
            username: Zeroizing::new("ab".into()),
            guid: Zeroizing::new(vec![0xAA, 0xBB]),
            password: Zeroizing::new(vec![0x11, 0x22, 0x33]),
            certificate_sha256: [0; 32],
        };
        let req = auth_request(&h).unwrap();
        assert_eq!(
            req.as_slice(),
            &[
                1, 0, 2, 0, 1, 0, // version, AUTHREQ, PASSWORD_CREDS
                2, 0, 0xAA, 0xBB, // GUID
                6, 0, b'a', 0, b'b', 0, 0, 0, // user
                2, 0, 0, 0, // domain
                3, 0, 0x11, 0x22, 0x33, // password blob as received
            ]
        );
    }

    /// The PDU as GNOME's FreeRDP server frames it: X.224 + MCS Send Data Indication + Share Control Header with
    /// pduType 0x001A (version 1) + pad2 + the redirection packet + pad1.
    pub(crate) fn versioned_frame(pdu: &ServerRedirectionPdu) -> Vec<u8> {
        use ironrdp_pdu::mcs::{McsMessage, SendDataIndication};
        use ironrdp_pdu::x224::X224;
        let packet = ironrdp_core::encode_vec(pdu).unwrap();
        let mut user = Vec::new();
        let total = 6 + 2 + packet.len() + 1;
        user.extend_from_slice(&(total as u16).to_le_bytes());
        user.extend_from_slice(&0x001Au16.to_le_bytes());
        user.extend_from_slice(&1002u16.to_le_bytes());
        user.extend_from_slice(&[0, 0]);
        user.extend_from_slice(&packet);
        user.push(0);
        ironrdp_core::encode_vec(&X224(McsMessage::SendDataIndication(SendDataIndication {
            initiator_id: 1002,
            channel_id: 1003,
            user_data: std::borrow::Cow::Owned(user),
        })))
        .unwrap()
    }

    #[test]
    fn a_versioned_share_control_header_is_decoded_by_the_shim() {
        let der = cert_der();
        let pdu = gnome_like(der.clone());
        let frame = versioned_frame(&pdu);
        // IronRDP 0.15 now decodes the versioned frame itself; the compatibility shim must still preserve it.
        let ctx = ironrdp_pdu::mcs::decode_send_data_indication(&frame).unwrap();
        assert!(
            ironrdp_pdu::rdp::server_redirection::decode_server_redirection(ctx.user_data).is_ok()
        );
        let back = decode_versioned_redirection(&frame).expect("decoded");
        assert_eq!(back.session_id, 7);
        assert_eq!(
            back.username.as_ref().unwrap().to_native().unwrap(),
            "someone"
        );
        assert!(handover(back).is_ok());
        // Anything but exactly 0x001A is left alone.
        let mut other = frame.clone();
        let user_len = 6 + 2 + ironrdp_core::encode_vec(&pdu).unwrap().len() + 1;
        let start = other.len() - user_len;
        other[start + 2] = 0x17; // pduType 0x0017: a Data PDU
        assert!(decode_versioned_redirection(&other).is_none());
        assert!(decode_versioned_redirection(&[0x03, 0, 0, 4]).is_none());
    }

    /// An MCS Send Data Indication on `channel` with `user` as user data.
    fn sdi(channel: u16, user: Vec<u8>) -> Vec<u8> {
        use ironrdp_pdu::mcs::{McsMessage, SendDataIndication};
        use ironrdp_pdu::x224::X224;
        ironrdp_core::encode_vec(&X224(McsMessage::SendDataIndication(SendDataIndication {
            initiator_id: 1002,
            channel_id: channel,
            user_data: std::borrow::Cow::Owned(user),
        })))
        .unwrap()
    }

    #[test]
    fn non_licensing_pdus_during_licensing_are_recognised() {
        // A licensing PDU (SEC_LICENSE_PKT 0x0080, here with SEC_LICENSE_ENCRYPT_CS too): IronRDP's.
        let license = sdi(
            1003,
            vec![0x80, 0x02, 0, 0, 0xFF, 0x03, 0x10, 0x00, 7, 0, 0, 0],
        );
        assert!(matches!(stray_during_licensing(&license), Stray::Licensing));
        // Another handover, framed the FreeRDP way.
        let redirect = versioned_frame(&gnome_like(cert_der()));
        assert!(matches!(
            stray_during_licensing(&redirect),
            Stray::Redirect(_)
        ));
        // Set Error Info (Share Control Data PDU, pduType2 0x2F): 0 = no error, else named.
        let error_info = |code: u32| {
            let mut u = Vec::new();
            u.extend_from_slice(&22u16.to_le_bytes()); // totalLength
            u.extend_from_slice(&0x0017u16.to_le_bytes()); // Data PDU, version 1
            u.extend_from_slice(&1002u16.to_le_bytes()); // pduSource
            u.extend_from_slice(&0x0001_03EAu32.to_le_bytes()); // shareId
            u.push(0); // pad1
            u.push(1); // streamId
            u.extend_from_slice(&4u16.to_le_bytes()); // uncompressedLength
            u.push(0x2F); // pduType2: Set Error Info
            u.push(0); // compressedType
            u.extend_from_slice(&0u16.to_le_bytes()); // compressedLength
            u.extend_from_slice(&code.to_le_bytes());
            sdi(1003, u)
        };
        assert!(matches!(
            stray_during_licensing(&error_info(0)),
            Stray::ErrorInfo(None)
        ));
        match stray_during_licensing(&error_info(0x0000_0003)) {
            Stray::ErrorInfo(Some(text)) => assert!(!text.is_empty()),
            other => panic!("{other:?}"),
        }
        // A connect-time RTT request on channel 0 (no message channel), and a heartbeat.
        let rtt = sdi(
            0,
            vec![0x00, 0x10, 0, 0, 0x06, 0x00, 0x05, 0x00, 0x01, 0x10],
        );
        match stray_during_licensing(&rtt) {
            Stray::AutoDetect { channel, request } => {
                assert_eq!(channel, 0);
                assert_eq!(
                    request,
                    ironrdp_pdu::rdp::autodetect::AutoDetectRequest::RttRequest {
                        sequence_number: 5,
                        request_type: 0x1001
                    }
                );
            }
            other => panic!("{other:?}"),
        }
        let heartbeat = sdi(1004, vec![0x00, 0x40, 0, 0, 0, 30, 3, 6]);
        assert!(matches!(
            stray_during_licensing(&heartbeat),
            Stray::Heartbeat
        ));
        // The lab's Deactivate All (13 bytes, pduType 0x0016, shareId 0).
        let deactivate = sdi(
            1003,
            vec![
                0x0d, 0x00, 0x16, 0x00, 0xed, 0x03, 0, 0, 0, 0, 0x01, 0x00, 0x00,
            ],
        );
        assert!(matches!(
            stray_during_licensing(&deactivate),
            Stray::DeactivateAll
        ));
        // Anything else: named with its first bytes.
        match stray_during_licensing(&sdi(1003, vec![0x12, 0x00, 0x99, 0x00, 1, 2])) {
            Stray::Other(s) => assert!(s.starts_with("channel 1003: 12 00 99 00"), "{s}"),
            other => panic!("{other:?}"),
        }
        assert!(matches!(
            stray_during_licensing(&[1, 2, 3]),
            Stray::Licensing
        ));
    }

    #[test]
    fn hostile_redirection_bytes_never_panic() {
        let frame = versioned_frame(&gnome_like(cert_der()));
        let mut s: u64 = 0x2545_F491_4F6C_DD1D;
        let mut next = move || {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            s
        };
        for _ in 0..3000 {
            let mut m = frame.clone();
            for _ in 0..(next() % 6 + 1) {
                let i = (next() as usize) % m.len();
                m[i] = next() as u8;
            }
            if next() % 3 == 0 {
                m.truncate((next() as usize) % m.len());
            }
            if let Some(p) = decode_versioned_redirection(&m) {
                let _ = handover(p);
            }
            let _ = stray_during_licensing(&m);
        }
    }
}
