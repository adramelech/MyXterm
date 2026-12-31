//! The RFB handshake, from the server's version line to ServerInit, as an explicit state machine (ADR-0014 points
//! 6-9, VNC-ARCH-R2 B1/B2/M5).
//!
//! Wire format: rfbproto.rst ("ProtocolVersion", "Security", "SecurityResult", "VeNCrypt", "ClientInit",
//! "ServerInit"), read 2026-12-11; integers are big-endian.
//!
//! How the engine drives it:
//!
//! ```text
//! loop {
//!     read a chunk from the socket (no read-ahead buffer)
//!     while bytes are left in the chunk:
//!         n = hs.receive(&chunk[off..])?; off += n          // takes at most the current message
//!         match hs.step(&mut out)? {                          // `out` = bytes to write now, then out.clear()
//!             NeedMore => continue (or read more),
//!             Chose {..}      => tell the app; on its Go: hs.proceed(&mut out)
//!             NeedPassword(k) => ask the app; then hs.password(&secret, &mut out)
//!             StartTls {..}   => hs.start_tls(chunk.len() - off)?; run TLS; on a good certificate: hs.tls_done()
//!             Done(init)      => the rest of the chunk belongs to the update decoder
//!         }
//! }
//! ```
//!
//! Rules this module enforces itself, rather than leaving them to the engine:
//!
//! - **The client's policy picks**, at both levels (outer type, then VeNCrypt subtype), and **nothing is sent after
//!   the version line until the app said Go** ([`Step::Chose`], [`Handshake::proceed`]). A refusal sends nothing
//!   more; a version that can't carry anything the policy allows is refused before our version line.
//! - **Three waits** (Go, TLS, password): any server byte offered while waiting is an error.
//! - **STARTTLS**: [`Handshake::start_tls`] fails unless the engine holds zero unread bytes after the subtype
//!   acknowledgement, so nothing that arrived in clear is ever parsed as if it came through TLS.
//! - **One message at a time**: [`Handshake::receive`] takes only the bytes of the message it is waiting for and says
//!   how many; after [`Step::Done`] it takes none, so no byte meant for the update decoder is lost.
//! - **Bounded**: one fixed 4 KiB buffer for the longest message (a reason or the desktop name), allocated in
//!   [`Handshake::new`]; nothing allocates afterwards. Sizes are checked against the session's cap before anything
//!   is allocated for them.
//! - **Poisoned on error**: after any `Err`, every call returns the same error, and a failing call leaves `out` as it
//!   found it.
//! - Secrets: the password is only borrowed, the DES key schedule is wiped, the challenge is wiped after use, and
//!   `out` ([`Outbound`]) is a fixed buffer wiped on clear and drop. `Debug` never prints a secret.

use crate::{appledh, vncauth};
use zeroize::Zeroize;

/// Longest server string read (a failure reason or the desktop name). Longer ones end the connection.
pub const MAX_TEXT: usize = 4096;
/// Longest user name or password sent with X509Plain. Longer ones are refused, never cut.
pub const MAX_CREDENTIAL: usize = 1024;
/// Capacity of [`Outbound`]: the largest single send is X509Plain, 8 bytes of lengths plus two credentials.
pub const OUT_CAP: usize = 2056;

const VERSION_LEN: usize = 12;
const SERVER_INIT_LEN: usize = 24;

/// The RFB version both sides use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Version {
    V3_3,
    V3_7,
    V3_8,
}

impl Version {
    /// Our version line: always one of the three published strings, never an echo of the server's.
    pub fn line(self) -> &'static [u8; VERSION_LEN] {
        match self {
            Version::V3_3 => b"RFB 003.003\n",
            Version::V3_7 => b"RFB 003.007\n",
            Version::V3_8 => b"RFB 003.008\n",
        }
    }

    /// What this version can negotiate. VeNCrypt only with 3.8 (VNC-ARCH-R2 M5: whether a SecurityResult follows
    /// X509None under 3.7 differs between implementations); 3.3 lets the server dictate None or VNC auth only.
    fn can_carry(self) -> AllowedSet {
        let plain = AllowedSet::EMPTY.with(Choice::None).with(Choice::VncAuth);
        match self {
            Version::V3_3 | Version::V3_7 => plain,
            Version::V3_8 => AllowedSet::ALL,
        }
    }
}

/// A security type and subtype this client can use (phase 1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    /// Type 1: no authentication, no encryption.
    None,
    /// Type 2: DES challenge, no encryption.
    VncAuth,
    /// VeNCrypt (19) subtype 260: TLS with a verified certificate, no authentication.
    X509None,
    /// VeNCrypt subtype 261: TLS, then VNC authentication inside it.
    X509Vnc,
    /// VeNCrypt subtype 262: TLS, then user name and password inside it.
    X509Plain,
    /// Type 30: name and password of a Mac account under Apple's Diffie-Hellman ([`appledh`]). No encryption after it, and
    /// whoever answers can read both.
    MacAccount,
}

impl Choice {
    const fn bit(self) -> u8 {
        match self {
            Choice::None => 1,
            Choice::VncAuth => 2,
            Choice::X509None => 4,
            Choice::X509Vnc => 8,
            Choice::X509Plain => 16,
            Choice::MacAccount => 32,
        }
    }

    /// The VeNCrypt subtype number, for the X.509 choices.
    pub fn subtype(self) -> Option<u32> {
        match self {
            Choice::X509None => Some(260),
            Choice::X509Vnc => Some(261),
            Choice::X509Plain => Some(262),
            Choice::None | Choice::VncAuth | Choice::MacAccount => None,
        }
    }

    pub fn is_tls(self) -> bool {
        self.subtype().is_some()
    }
}

/// The choices a connection may use: the session's policy intersected with the host's downgrade record (ADR-0014
/// point 7). The app computes it; this core enforces it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AllowedSet(u8);

impl AllowedSet {
    pub const EMPTY: AllowedSet = AllowedSet(0);
    pub const ALL: AllowedSet = AllowedSet(63);
    /// TLS required: only the X.509 subtypes.
    pub const TLS_ONLY: AllowedSet = AllowedSet(4 | 8 | 16);

    #[must_use]
    pub const fn with(self, c: Choice) -> AllowedSet {
        AllowedSet(self.0 | c.bit())
    }
    #[must_use]
    pub const fn without(self, c: Choice) -> AllowedSet {
        AllowedSet(self.0 & !c.bit())
    }
    pub const fn contains(self, c: Choice) -> bool {
        self.0 & c.bit() != 0
    }
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }
    #[must_use]
    pub const fn intersect(self, o: AllowedSet) -> AllowedSet {
        AllowedSet(self.0 & o.0)
    }
    fn any_tls(self) -> bool {
        !self.intersect(AllowedSet::TLS_ONLY).is_empty()
    }
}

/// The outer security type chosen from the server's list (before VeNCrypt's subtypes are known).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outer {
    None,
    VncAuth,
    VeNCrypt,
    MacAccount,
}

impl Outer {
    pub fn number(self) -> u8 {
        match self {
            Outer::None => 1,
            Outer::VncAuth => 2,
            Outer::VeNCrypt => 19,
            Outer::MacAccount => 30,
        }
    }
}

/// The security type numbers (0-255) a server offered, as a bitmap: numeric only, never server text.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct Offered([u64; 4]);

impl Offered {
    fn insert(&mut self, t: u8) {
        let (word, bit) = (usize::from(t >> 6), t & 63);
        if let Some(w) = self.0.get_mut(word) {
            *w |= 1u64 << bit;
        }
    }
    pub fn contains(&self, t: u8) -> bool {
        let (word, bit) = (usize::from(t >> 6), t & 63);
        self.0.get(word).is_some_and(|w| w & (1u64 << bit) != 0)
    }
    /// The offered numbers, ascending.
    pub fn iter(&self) -> impl Iterator<Item = u8> + '_ {
        (0..=u8::MAX).filter(|t| self.contains(*t))
    }
    pub fn is_empty(&self) -> bool {
        self.0 == [0; 4]
    }
}

impl std::fmt::Debug for Offered {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list().entries(self.iter()).finish()
    }
}

/// The VeNCrypt subtypes a server offered: the registered ones (256-271) as bits, and how many others.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Subtypes {
    known: u16,
    /// Offered numbers outside 256-271 (counted, saturating).
    pub other: u8,
}

impl Subtypes {
    fn insert(&mut self, s: u32) {
        match s.checked_sub(256) {
            Some(i) if i < 16 => self.known |= 1u16 << i,
            _ => self.other = self.other.saturating_add(1),
        }
    }
    pub fn contains(&self, s: u32) -> bool {
        match s.checked_sub(256) {
            Some(i) if i < 16 => self.known & (1u16 << i) != 0,
            _ => false,
        }
    }
    /// The registered subtypes offered, ascending.
    pub fn iter(&self) -> impl Iterator<Item = u32> + '_ {
        (256u32..272).filter(|s| self.contains(*s))
    }
}

/// What the password card asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PasswordKind {
    /// VNC authentication: only the first 8 bytes count.
    VncPassword,
    /// X509Plain: user name and password, sent inside TLS.
    UserPassword,
    /// Type 30: name and password of a Mac account; the answer needs [`Secret::MacAccount`]'s random bytes.
    MacAccount,
}

/// A borrowed secret for [`Handshake::password`]. The caller owns (and wipes) the storage.
pub enum Secret<'a> {
    Password(&'a [u8]),
    UserPassword {
        user: &'a [u8],
        password: &'a [u8],
    },
    MacAccount {
        user: &'a [u8],
        password: &'a [u8],
        /// Fresh from the system's random source, for this answer alone.
        entropy: &'a [u8; appledh::ENTROPY],
    },
}

impl std::fmt::Debug for Secret<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Secret::Password(_) => "Secret::Password(..)",
            Secret::UserPassword { .. } => "Secret::UserPassword(..)",
            Secret::MacAccount { .. } => "Secret::MacAccount(..)",
        })
    }
}

/// A pixel format as RFB encodes it (16 bytes).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PixelFormat {
    pub bits_per_pixel: u8,
    pub depth: u8,
    pub big_endian: bool,
    pub true_colour: bool,
    pub red_max: u16,
    pub green_max: u16,
    pub blue_max: u16,
    pub red_shift: u8,
    pub green_shift: u8,
    pub blue_shift: u8,
}

impl PixelFormat {
    /// The one format this client asks every server for (SetPixelFormat): 32 bpp, depth 24, little-endian, true
    /// colour, red at bit 16. In memory that is B, G, R, X per pixel, the framebuffer's BGRA order.
    pub const BGRX32: PixelFormat = PixelFormat {
        bits_per_pixel: 32,
        depth: 24,
        big_endian: false,
        true_colour: true,
        red_max: 255,
        green_max: 255,
        blue_max: 255,
        red_shift: 16,
        green_shift: 8,
        blue_shift: 0,
    };

    pub fn encode(&self) -> [u8; 16] {
        let mut b = [0u8; 16];
        b[0] = self.bits_per_pixel;
        b[1] = self.depth;
        b[2] = u8::from(self.big_endian);
        b[3] = u8::from(self.true_colour);
        b[4..6].copy_from_slice(&self.red_max.to_be_bytes());
        b[6..8].copy_from_slice(&self.green_max.to_be_bytes());
        b[8..10].copy_from_slice(&self.blue_max.to_be_bytes());
        b[10] = self.red_shift;
        b[11] = self.green_shift;
        b[12] = self.blue_shift;
        b
    }

    /// Any 16 bytes decode: the server's native format is information only, because the client always sends
    /// SetPixelFormat before it asks for pixels.
    pub fn decode(b: &[u8; 16]) -> PixelFormat {
        PixelFormat {
            bits_per_pixel: b[0],
            depth: b[1],
            big_endian: b[2] != 0,
            true_colour: b[3] != 0,
            red_max: u16::from_be_bytes([b[4], b[5]]),
            green_max: u16::from_be_bytes([b[6], b[7]]),
            blue_max: u16::from_be_bytes([b[8], b[9]]),
            red_shift: b[10],
            green_shift: b[11],
            blue_shift: b[12],
        }
    }
}

/// The server's ServerInit, without the name (read it with [`Handshake::desktop_name`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ServerInit {
    pub width: u16,
    pub height: u16,
    /// The server's native format (information only).
    pub pixel_format: PixelFormat,
}

/// The connection's policy: what may be chosen and the largest desktop accepted (each side, and in pixels: two
/// monitors side by side are wide but not large).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Policy {
    pub allowed: AllowedSet,
    pub max_width: u16,
    pub max_height: u16,
    pub max_pixels: u32,
    /// The session names a user: a server that offers both the Mac account (30) and the VNC password (2) is asked for the
    /// account. Never before TLS.
    pub account_first: bool,
}

/// Where the handshake is, for the engine's per-stage deadline and the Connecting card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Version,
    Security,
    VeNCrypt,
    Tls,
    Auth,
    Result,
    Init,
    Done,
}

/// What the engine does next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// Feed more server bytes.
    NeedMore,
    /// The outer security type was chosen by policy. **Nothing has been sent since the version line.** The engine
    /// reports this to the app and calls [`Handshake::proceed`] only on the app's Go. For RFB 3.3 the server dictated
    /// the type (and, for VNC authentication, has already sent its challenge).
    Chose {
        version: Version,
        offered: Offered,
        chosen: Outer,
    },
    /// The VeNCrypt subtype was accepted: the engine checks it has no unread bytes ([`Handshake::start_tls`]), runs
    /// the TLS handshake with MyXterm's verifier and, on a verified or accepted certificate, calls
    /// [`Handshake::tls_done`]. Everything after this goes through TLS.
    StartTls { subtype: Choice },
    /// Ask the app for the secret (once), then call [`Handshake::password`].
    NeedPassword(PasswordKind),
    /// The handshake is complete (ClientInit with shared = 1 was sent). The next server byte belongs to the update
    /// decoder.
    Done(ServerInit),
}

/// Why the handshake ended. Every error ends the connection; none carries server text (read it with
/// [`Handshake::reason`] where it applies).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// The first 12 bytes are not `RFB ddd.ddd\n`. `ssh` when they start with `SSH-` (a wrong port).
    NotRfb { ssh: bool },
    /// A version this client doesn't speak: below 3.3, major other than 3 (RealVNC 4.x/5.x), or `000.000` (an
    /// UltraVNC repeater).
    UnsupportedVersion { major: u16, minor: u16 },
    /// The server's version can't carry anything the policy allows (for example TLS required, server 3.3 or 3.7).
    /// Nothing but our fixed version line (3.3 only, to read a refusal); no security type was accepted and nothing
    /// secret was sent. Also the result when a 3.3 server closes or stalls before its type word.
    VersionCannotMeetPolicy { version: Version },
    /// RFB 3.3 below the policy, and the server refused (type 0) rather than offering anything: a lockout after
    /// failed attempts, for example. Reason in [`Handshake::reason`]. Still no TLS: the app must not treat it as a
    /// plain refusal that a weaker policy could pass.
    RefusedBelowPolicy { version: Version },
    /// The server refused before choosing (count 0, or 3.3 type 0), for example a lockout after failed passwords.
    /// Reason in [`Handshake::reason`]. No automatic retry; a remembered credential is not to blame.
    ServerRefused,
    /// Nothing the server offered is allowed. Nothing was sent after the version line.
    NoAllowedType { version: Version, offered: Offered },
    /// RFB 3.3 dictated a type other than 0, 1 or 2.
    InvalidType33,
    /// The server's VeNCrypt version is below 0.2.
    VeNCryptVersion { major: u8, minor: u8 },
    /// The server did not accept VeNCrypt 0.2.
    VeNCryptRefused,
    /// The server offered an empty VeNCrypt subtype list.
    VeNCryptNoSubtypes,
    /// VeNCrypt without any allowed X.509 subtype (only anonymous TLS or Plain, say). Nothing was sent after it.
    /// `outer` lets the card offer a new attempt without VeNCrypt when the policy allows it (never automatic).
    VeNCryptNoX509 { subtypes: Subtypes, outer: Offered },
    /// The server did not accept our VeNCrypt subtype. TurboVNC does this when it offers X.509 without having a
    /// certificate, and then sends a failed SecurityResult: its reason is in [`Handshake::reason`] (issue #445).
    VeNCryptSubtypeRefused,
    /// Type 30: the server's numbers can't be used ([`appledh`]), or its prime has fewer than 1024 bits. Nothing was sent.
    BadKeyExchange { length: u16 },
    /// Bytes arrived in clear after the subtype acknowledgement, before TLS.
    BytesBeforeTls,
    /// The server sent bytes while the handshake was waiting for the app (Go, TLS or the password).
    UnexpectedData { stage: Stage },
    /// SecurityResult said no. `too_many` = status 2. Reason (3.8 only) in [`Handshake::reason`].
    AuthFailed { too_many: bool },
    /// ServerInit announced a desktop larger than the session's cap.
    DesktopTooLarge { width: u16, height: u16 },
    /// ServerInit announced a zero width or height.
    DesktopEmpty,
    /// A desktop name longer than [`MAX_TEXT`].
    NameTooLong,
    /// A user name or password longer than [`MAX_CREDENTIAL`] (refused, never cut).
    CredentialTooLong,
    /// Type 30: the name or the password holds a zero byte, where the Mac would stop reading. Nothing was sent.
    CredentialZeroByte,
    /// The engine called a method in the wrong state, or with the wrong kind of secret.
    Misuse,
    /// The engine did not empty [`Outbound`] between steps.
    OutputFull,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for Error {}

/// Bytes the engine must write to the server now: a fixed buffer, wiped on [`Outbound::clear`] and on drop (it may
/// hold X509Plain credentials).
pub struct Outbound {
    buf: Box<[u8; OUT_CAP]>,
    len: usize,
}

impl Default for Outbound {
    fn default() -> Self {
        Outbound::new()
    }
}

impl Outbound {
    pub fn new() -> Outbound {
        Outbound {
            buf: Box::new([0u8; OUT_CAP]),
            len: 0,
        }
    }
    pub fn as_slice(&self) -> &[u8] {
        self.buf.get(..self.len).unwrap_or(&[])
    }
    pub fn len(&self) -> usize {
        self.len
    }
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
    /// Wipes what was written and empties the buffer.
    pub fn clear(&mut self) {
        self.truncate(0);
    }
    fn truncate(&mut self, len: usize) {
        if len < self.len {
            if let Some(tail) = self.buf.get_mut(len..self.len) {
                tail.zeroize();
            }
            self.len = len;
        }
    }
    /// Appends all of `parts` or nothing.
    fn push(&mut self, parts: &[&[u8]]) -> Result<(), Error> {
        let total = parts
            .iter()
            .try_fold(0usize, |n, p| n.checked_add(p.len()))
            .ok_or(Error::OutputFull)?;
        let end = self.len.checked_add(total).ok_or(Error::OutputFull)?;
        if end > OUT_CAP {
            return Err(Error::OutputFull);
        }
        let mut at = self.len;
        for p in parts {
            let next = at.checked_add(p.len()).ok_or(Error::OutputFull)?;
            self.buf
                .get_mut(at..next)
                .ok_or(Error::OutputFull)?
                .copy_from_slice(p);
            at = next;
        }
        self.len = end;
        Ok(())
    }
}

impl Drop for Outbound {
    fn drop(&mut self) {
        self.buf.zeroize();
    }
}

impl std::fmt::Debug for Outbound {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Outbound({} bytes)", self.len)
    }
}

/// Why a reason string is being read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Why {
    Refused,
    /// 3.3 below the policy refused (type 0).
    RefusedBelowPolicy,
    /// The VeNCrypt subtype was refused.
    SubtypeRefused,
    AuthFailed {
        too_many: bool,
    },
}

impl Why {
    fn error(self, version: Version) -> Error {
        match self {
            Why::Refused => Error::ServerRefused,
            Why::RefusedBelowPolicy => Error::RefusedBelowPolicy { version },
            Why::SubtypeRefused => Error::VeNCryptSubtypeRefused,
            Why::AuthFailed { too_many } => Error::AuthFailed { too_many },
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Version,
    Type33,
    /// 3.3 below the policy: only the type word is read, to tell a refusal from a server that can't meet it.
    BelowPolicy33,
    /// 3.3 dictated VNC authentication: its challenge follows at once.
    Challenge33,
    SecCount,
    SecTypes,
    ReasonLen(Why),
    Reason(Why),
    AwaitGo(Outer),
    VencVersion,
    VencAck,
    VencCount,
    VencTypes,
    VencSubAck(Choice),
    /// The subtype was refused: a SecurityResult may follow.
    VencSubRefused,
    AwaitTlsStart(Choice),
    AwaitTlsDone(Choice),
    Challenge,
    /// Type 30: generator and length, then prime and public key, which stay in `buf` for the answer.
    MacHead,
    MacNumbers {
        g: u16,
        len: usize,
    },
    AwaitMac {
        g: u16,
        len: usize,
    },
    AwaitPassword(PasswordKind),
    SecResult,
    ServerInit,
    Name(ServerInit),
    Done(ServerInit),
    Failed(Error),
}

/// The client side of one RFB handshake. See the module documentation for how the engine drives it.
pub struct Handshake {
    policy: Policy,
    state: State,
    version: Version,
    offered: Offered,
    /// The current message: `buf[..have]` of `need` bytes.
    buf: Box<[u8; MAX_TEXT]>,
    have: usize,
    need: usize,
    /// The VNC authentication challenge, wiped after the response.
    challenge: [u8; 16],
    /// Length of the reason or desktop name kept in `buf`.
    text_len: usize,
}

impl std::fmt::Debug for Handshake {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Handshake({:?})", self.stage())
    }
}

impl Drop for Handshake {
    fn drop(&mut self) {
        self.challenge.zeroize();
    }
}

fn be16(b: &[u8], at: usize) -> u16 {
    match b.get(at..at.saturating_add(2)) {
        Some(&[x, y]) => u16::from_be_bytes([x, y]),
        _ => 0,
    }
}

fn be32(b: &[u8], at: usize) -> u32 {
    match b.get(at..at.saturating_add(4)) {
        Some(&[a, c, d, e]) => u32::from_be_bytes([a, c, d, e]),
        _ => 0,
    }
}

/// Parses `RFB ddd.ddd\n` strictly.
fn parse_version(line: &[u8]) -> Result<(u16, u16), Error> {
    let ssh = line.starts_with(b"SSH-");
    let not_rfb = Error::NotRfb { ssh };
    if line.len() != VERSION_LEN || !line.starts_with(b"RFB ") || line.get(7) != Some(&b'.') {
        return Err(not_rfb);
    }
    if line.get(11) != Some(&b'\n') {
        return Err(not_rfb);
    }
    let num = |r: std::ops::Range<usize>| -> Result<u16, Error> {
        let digits = line.get(r).ok_or(not_rfb)?;
        digits.iter().try_fold(0u16, |n, d| {
            if !d.is_ascii_digit() {
                return Err(not_rfb);
            }
            n.checked_mul(10)
                .and_then(|n| n.checked_add(u16::from(d.saturating_sub(b'0'))))
                .ok_or(not_rfb)
        })
    };
    Ok((num(4..7)?, num(8..11)?))
}

/// The version both sides use (rfbproto: "3.5 … should be interpreted as 3.3"; Apple's 3.889 is 3.8).
fn negotiate(major: u16, minor: u16) -> Result<Version, Error> {
    match (major, minor) {
        (3, 3..=6) => Ok(Version::V3_3),
        (3, 7) => Ok(Version::V3_7),
        (3, m) if m >= 8 => Ok(Version::V3_8),
        _ => Err(Error::UnsupportedVersion { major, minor }),
    }
}

impl Handshake {
    /// A handshake under `policy`. The only allocation of the whole handshake happens here.
    pub fn new(policy: Policy) -> Handshake {
        Handshake {
            policy,
            state: State::Version,
            version: Version::V3_8,
            offered: Offered::default(),
            buf: Box::new([0u8; MAX_TEXT]),
            have: 0,
            need: VERSION_LEN,
            challenge: [0; 16],
            text_len: 0,
        }
    }

    pub fn stage(&self) -> Stage {
        match self.state {
            State::Version => Stage::Version,
            State::Type33
            | State::BelowPolicy33
            | State::ReasonLen(Why::RefusedBelowPolicy)
            | State::Reason(Why::RefusedBelowPolicy)
            | State::SecCount
            | State::SecTypes
            | State::ReasonLen(Why::Refused)
            | State::Reason(Why::Refused)
            | State::AwaitGo(_) => Stage::Security,
            State::VencVersion
            | State::VencAck
            | State::VencCount
            | State::VencTypes
            | State::VencSubAck(_)
            | State::VencSubRefused
            | State::ReasonLen(Why::SubtypeRefused)
            | State::Reason(Why::SubtypeRefused) => Stage::VeNCrypt,
            State::AwaitTlsStart(_) | State::AwaitTlsDone(_) => Stage::Tls,
            State::Challenge33
            | State::Challenge
            | State::MacHead
            | State::MacNumbers { .. }
            | State::AwaitMac { .. }
            | State::AwaitPassword(_) => Stage::Auth,
            State::SecResult
            | State::ReasonLen(Why::AuthFailed { .. })
            | State::Reason(Why::AuthFailed { .. }) => Stage::Result,
            State::ServerInit | State::Name(_) => Stage::Init,
            State::Done(_) => Stage::Done,
            State::Failed(_) => Stage::Done,
        }
    }

    /// The negotiated version (meaningful once [`Step::Chose`] was returned).
    pub fn version(&self) -> Version {
        self.version
    }

    /// The server's failure reason after [`Error::ServerRefused`], [`Error::VeNCryptSubtypeRefused`] or
    /// [`Error::AuthFailed`] (3.8): raw bytes, at most
    /// [`MAX_TEXT`], empty when the server sent a longer one. Server text: the app escapes and caps it, and shows it
    /// only under Details.
    pub fn reason(&self) -> &[u8] {
        match self.state {
            State::Failed(Error::ServerRefused)
            | State::Failed(Error::RefusedBelowPolicy { .. })
            | State::Failed(Error::VeNCryptSubtypeRefused)
            | State::Failed(Error::AuthFailed { .. }) => {
                self.buf.get(..self.text_len).unwrap_or(&[])
            }
            _ => &[],
        }
    }

    /// The desktop name after [`Step::Done`]: raw bytes (not necessarily UTF-8), at most [`MAX_TEXT`]. Server text:
    /// never shown in the strip, the tab title or anywhere a server could impersonate a host.
    pub fn desktop_name(&self) -> &[u8] {
        match self.state {
            State::Done(_) => self.buf.get(..self.text_len).unwrap_or(&[]),
            _ => &[],
        }
    }

    /// What a stream end, read error or timeout means now: while a 3.3 server below the policy owes its type word
    /// (or its refusal reason), it is the policy failure, never a network one, so a close can't hide a downgrade.
    /// After a refused VeNCrypt subtype it stays that refusal: the reason that may follow is optional.
    pub fn cut_off(&self) -> Option<Error> {
        match self.state {
            State::BelowPolicy33
            | State::ReasonLen(Why::RefusedBelowPolicy)
            | State::Reason(Why::RefusedBelowPolicy) => Some(Error::VersionCannotMeetPolicy {
                version: self.version,
            }),
            State::VencSubRefused
            | State::ReasonLen(Why::SubtypeRefused)
            | State::Reason(Why::SubtypeRefused) => Some(Error::VeNCryptSubtypeRefused),
            _ => None,
        }
    }

    fn check(&self) -> Result<(), Error> {
        match self.state {
            State::Failed(e) => Err(e),
            _ => Ok(()),
        }
    }

    fn fail(&mut self, e: Error) -> Error {
        self.challenge.zeroize();
        // Keep a reason (or nothing) in the buffer; wipe the rest.
        let keep = match e {
            Error::ServerRefused
            | Error::RefusedBelowPolicy { .. }
            | Error::VeNCryptSubtypeRefused
            | Error::AuthFailed { .. } => self.text_len,
            _ => 0,
        };
        if let Some(rest) = self.buf.get_mut(keep..) {
            rest.zeroize();
        }
        self.text_len = keep;
        self.state = State::Failed(e);
        e
    }

    /// Runs `f`; on error the machine is poisoned and `out` is put back as it was.
    fn guarded<T>(
        &mut self,
        out: &mut Outbound,
        f: impl FnOnce(&mut Handshake, &mut Outbound) -> Result<T, Error>,
    ) -> Result<T, Error> {
        self.check()?;
        let mark = out.len();
        match f(self, out) {
            Ok(v) => Ok(v),
            Err(e) => {
                out.truncate(mark);
                Err(self.fail(e))
            }
        }
    }

    fn expect(&mut self, state: State, need: usize) {
        self.state = state;
        self.need = need;
        self.have = 0;
    }

    /// Offers server bytes. Takes at most the rest of the message being read and returns how many it took: the
    /// engine feeds the remainder after the next [`Handshake::step`]. While waiting for the app (Go, TLS, password)
    /// any byte is an error; after [`Step::Done`] none is taken (they belong to the update decoder).
    pub fn receive(&mut self, data: &[u8]) -> Result<usize, Error> {
        self.check()?;
        match self.state {
            State::AwaitGo(_)
            | State::AwaitTlsStart(_)
            | State::AwaitTlsDone(_)
            | State::AwaitMac { .. }
            | State::AwaitPassword(_) => {
                if data.is_empty() {
                    Ok(0)
                } else {
                    let stage = self.stage();
                    Err(self.fail(Error::UnexpectedData { stage }))
                }
            }
            State::Done(_) | State::Failed(_) => Ok(0),
            _ => {
                let room = self.need.saturating_sub(self.have);
                let take = room.min(data.len());
                let end = self.have.saturating_add(take);
                match (self.buf.get_mut(self.have..end), data.get(..take)) {
                    (Some(dst), Some(src)) => dst.copy_from_slice(src),
                    _ => return Err(self.fail(Error::Misuse)),
                }
                self.have = end;
                Ok(take)
            }
        }
    }

    /// Advances as far as the bytes received allow. Bytes to send are appended to `out`. In a wait it returns the
    /// pending step again and sends nothing.
    pub fn step(&mut self, out: &mut Outbound) -> Result<Step, Error> {
        self.guarded(out, |hs, out| hs.advance(out))
    }

    /// The app said Go after [`Step::Chose`]: sends the choice (3.7/3.8) and continues.
    pub fn proceed(&mut self, out: &mut Outbound) -> Result<(), Error> {
        self.guarded(out, |hs, out| {
            let State::AwaitGo(outer) = hs.state else {
                return Err(Error::Misuse);
            };
            if hs.version != Version::V3_3 {
                out.push(&[&[outer.number()]])?;
            }
            match outer {
                Outer::VeNCrypt => hs.expect(State::VencVersion, 2),
                Outer::VncAuth if hs.version == Version::V3_3 => {
                    // The challenge was read with the type word.
                    hs.expect(State::AwaitPassword(PasswordKind::VncPassword), 0);
                }
                Outer::VncAuth => hs.expect(State::Challenge, 16),
                Outer::MacAccount => hs.expect(State::MacHead, 4),
                Outer::None if hs.version == Version::V3_8 => hs.expect(State::SecResult, 4),
                Outer::None => hs.client_init(out)?,
            }
            Ok(())
        })
    }

    /// The engine checked it holds `pending` unread bytes after [`Step::StartTls`]: anything but zero is
    /// [`Error::BytesBeforeTls`]. Then it runs the TLS handshake.
    pub fn start_tls(&mut self, pending: usize) -> Result<(), Error> {
        self.check()?;
        let State::AwaitTlsStart(subtype) = self.state else {
            return Err(self.fail(Error::Misuse));
        };
        if pending != 0 {
            return Err(self.fail(Error::BytesBeforeTls));
        }
        self.expect(State::AwaitTlsDone(subtype), 0);
        Ok(())
    }

    /// TLS is up and the certificate was accepted (OS trust or pin): the handshake continues inside TLS.
    pub fn tls_done(&mut self) -> Result<(), Error> {
        self.check()?;
        let State::AwaitTlsDone(subtype) = self.state else {
            return Err(self.fail(Error::Misuse));
        };
        match subtype {
            Choice::X509None => self.expect(State::SecResult, 4),
            Choice::X509Vnc => self.expect(State::Challenge, 16),
            Choice::X509Plain => self.expect(State::AwaitPassword(PasswordKind::UserPassword), 0),
            Choice::None | Choice::VncAuth | Choice::MacAccount => {
                return Err(self.fail(Error::Misuse));
            }
        }
        Ok(())
    }

    /// Answers [`Step::NeedPassword`] once. The secret is only borrowed; the DES response or the credentials go to
    /// `out`.
    pub fn password(&mut self, secret: &Secret<'_>, out: &mut Outbound) -> Result<(), Error> {
        self.guarded(out, |hs, out| {
            if let State::AwaitMac { g, len } = hs.state {
                return hs.mac_answer(g, len, secret, out);
            }
            let State::AwaitPassword(kind) = hs.state else {
                return Err(Error::Misuse);
            };
            match (kind, secret) {
                (PasswordKind::VncPassword, Secret::Password(p)) => {
                    let mut r = vncauth::response(p, &hs.challenge);
                    hs.challenge.zeroize();
                    let pushed = out.push(&[&r]);
                    r.zeroize();
                    pushed?;
                }
                (PasswordKind::UserPassword, Secret::UserPassword { user, password }) => {
                    if user.len() > MAX_CREDENTIAL || password.len() > MAX_CREDENTIAL {
                        return Err(Error::CredentialTooLong);
                    }
                    let ulen = u32::try_from(user.len()).map_err(|_| Error::CredentialTooLong)?;
                    let plen =
                        u32::try_from(password.len()).map_err(|_| Error::CredentialTooLong)?;
                    out.push(&[&ulen.to_be_bytes(), &plen.to_be_bytes(), user, password])?;
                }
                _ => return Err(Error::Misuse),
            }
            hs.expect(State::SecResult, 4);
            Ok(())
        })
    }

    fn mac_answer(
        &mut self,
        g: u16,
        len: usize,
        secret: &Secret<'_>,
        out: &mut Outbound,
    ) -> Result<(), Error> {
        let Secret::MacAccount {
            user,
            password,
            entropy,
        } = secret
        else {
            return Err(Error::Misuse);
        };
        if [user, password]
            .iter()
            .any(|t| t.len() > appledh::MAX_FIELD)
        {
            return Err(Error::CredentialTooLong);
        }
        if !appledh::fits(user) || !appledh::fits(password) {
            return Err(Error::CredentialZeroByte);
        }
        let end = len.checked_mul(2).ok_or(Error::Misuse)?;
        let (p, y) = (self.buf.get(..end))
            .and_then(|b| b.split_at_checked(len))
            .ok_or(Error::Misuse)?;
        let mut answer = Box::new([0u8; appledh::MAX_ANSWER]);
        let made = appledh::answer(g, p, y, user, password, entropy, &mut answer);
        let pushed = match made.and_then(|n| answer.get(..n)) {
            Some(a) => out.push(&[a]),
            None => Err(Error::BadKeyExchange {
                length: u16::try_from(len).unwrap_or(u16::MAX),
            }),
        };
        answer.zeroize();
        pushed?;
        self.expect(State::SecResult, 4);
        Ok(())
    }

    /// ClientInit, always shared (ADR-0014 point 11), then wait for ServerInit.
    fn client_init(&mut self, out: &mut Outbound) -> Result<(), Error> {
        out.push(&[&[1u8]])?;
        self.expect(State::ServerInit, SERVER_INIT_LEN);
        Ok(())
    }

    /// The pending step of a wait, without sending anything.
    fn waiting(&self) -> Option<Step> {
        match self.state {
            State::AwaitGo(chosen) => Some(Step::Chose {
                version: self.version,
                offered: self.offered,
                chosen,
            }),
            State::AwaitTlsStart(subtype) | State::AwaitTlsDone(subtype) => {
                Some(Step::StartTls { subtype })
            }
            State::AwaitPassword(kind) => Some(Step::NeedPassword(kind)),
            State::AwaitMac { .. } => Some(Step::NeedPassword(PasswordKind::MacAccount)),
            State::Done(init) => Some(Step::Done(init)),
            _ => None,
        }
    }

    fn advance(&mut self, out: &mut Outbound) -> Result<Step, Error> {
        loop {
            if let Some(step) = self.waiting() {
                return Ok(step);
            }
            if self.have < self.need {
                return Ok(Step::NeedMore);
            }
            let msg = self.buf.get(..self.need).ok_or(Error::Misuse)?;
            match self.state {
                State::Version => {
                    let (major, minor) = parse_version(msg)?;
                    let version = negotiate(major, minor)?;
                    // Refuse when this version can't meet the policy (M5): before our version line, except for 3.3,
                    // where the version line alone lets us read whether the server is refusing (a lockout answers
                    // 3.3 whatever it speaks otherwise). Nothing else is ever sent from there (review F2).
                    let below = version
                        .can_carry()
                        .intersect(self.policy.allowed)
                        .is_empty();
                    if below && version != Version::V3_3 {
                        return Err(Error::VersionCannotMeetPolicy { version });
                    }
                    self.version = version;
                    out.push(&[version.line()])?;
                    if below {
                        self.expect(State::BelowPolicy33, 4);
                    } else if version == Version::V3_3 {
                        self.expect(State::Type33, 4);
                    } else {
                        self.expect(State::SecCount, 1);
                    }
                }
                State::BelowPolicy33 => {
                    if be32(msg, 0) == 0 {
                        self.expect(State::ReasonLen(Why::RefusedBelowPolicy), 4);
                    } else {
                        return Err(Error::VersionCannotMeetPolicy {
                            version: self.version,
                        });
                    }
                }
                State::Type33 => {
                    let t = be32(msg, 0);
                    let allowed = self.policy.allowed;
                    match t {
                        0 => self.expect(State::ReasonLen(Why::Refused), 4),
                        1 | 2 => {
                            let t8 = u8::try_from(t).map_err(|_| Error::InvalidType33)?;
                            self.offered.insert(t8);
                            let (choice, outer) = if t8 == 1 {
                                (Choice::None, Outer::None)
                            } else {
                                (Choice::VncAuth, Outer::VncAuth)
                            };
                            if !allowed.contains(choice) {
                                return Err(Error::NoAllowedType {
                                    version: self.version,
                                    offered: self.offered,
                                });
                            }
                            if outer == Outer::VncAuth {
                                self.expect(State::Challenge33, 16);
                            } else {
                                self.expect(State::AwaitGo(outer), 0);
                            }
                        }
                        _ => return Err(Error::InvalidType33),
                    }
                }
                State::Challenge33 => {
                    self.challenge
                        .copy_from_slice(msg.get(..16).ok_or(Error::Misuse)?);
                    self.expect(State::AwaitGo(Outer::VncAuth), 0);
                }
                State::SecCount => {
                    let n = msg.first().copied().unwrap_or(0);
                    if n == 0 {
                        self.expect(State::ReasonLen(Why::Refused), 4);
                    } else {
                        self.expect(State::SecTypes, usize::from(n));
                    }
                }
                State::SecTypes => {
                    for t in msg {
                        self.offered.insert(*t);
                    }
                    let a = self.policy.allowed;
                    let o = self.offered;
                    // TLS first, whatever else is offered. The Mac account only where the session names a user, or where the
                    // server takes nothing that sends less.
                    let mac = self.version == Version::V3_8
                        && a.contains(Choice::MacAccount)
                        && o.contains(30);
                    let chosen = if self.version == Version::V3_8 && a.any_tls() && o.contains(19) {
                        Some(Outer::VeNCrypt)
                    } else if mac && self.policy.account_first {
                        Some(Outer::MacAccount)
                    } else if a.contains(Choice::VncAuth) && o.contains(2) {
                        Some(Outer::VncAuth)
                    } else if a.contains(Choice::None) && o.contains(1) {
                        Some(Outer::None)
                    } else if mac {
                        Some(Outer::MacAccount)
                    } else {
                        None
                    };
                    let Some(chosen) = chosen else {
                        return Err(Error::NoAllowedType {
                            version: self.version,
                            offered: o,
                        });
                    };
                    self.expect(State::AwaitGo(chosen), 0);
                }
                State::ReasonLen(why) => {
                    let n = usize::try_from(be32(msg, 0)).unwrap_or(usize::MAX);
                    if n > MAX_TEXT {
                        // Too long to keep: end with no reason rather than read it.
                        self.text_len = 0;
                        return Err(why.error(self.version));
                    }
                    self.expect(State::Reason(why), n);
                }
                State::Reason(why) => {
                    self.text_len = self.need;
                    return Err(why.error(self.version));
                }
                State::VencVersion => {
                    let (major, minor) = (
                        msg.first().copied().unwrap_or(0),
                        msg.get(1).copied().unwrap_or(0),
                    );
                    if major == 0 && minor < 2 {
                        return Err(Error::VeNCryptVersion { major, minor });
                    }
                    // The highest version we support, up to the server's: 0.2.
                    out.push(&[&[0u8, 2u8]])?;
                    self.expect(State::VencAck, 1);
                }
                State::VencAck => {
                    // Version acknowledgement: 0 = accepted (rfbproto "VeNCrypt").
                    if msg.first() != Some(&0) {
                        return Err(Error::VeNCryptRefused);
                    }
                    self.expect(State::VencCount, 1);
                }
                State::VencCount => {
                    let n = msg.first().copied().unwrap_or(0);
                    if n == 0 {
                        return Err(Error::VeNCryptNoSubtypes);
                    }
                    let len = usize::from(n).checked_mul(4).ok_or(Error::Misuse)?;
                    self.expect(State::VencTypes, len);
                }
                State::VencTypes => {
                    let mut subtypes = Subtypes::default();
                    let (words, _) = msg.as_chunks::<4>();
                    for w in words {
                        subtypes.insert(u32::from_be_bytes(*w));
                    }
                    let a = self.policy.allowed;
                    let chosen = [Choice::X509Plain, Choice::X509Vnc, Choice::X509None]
                        .into_iter()
                        .find(|c| {
                            a.contains(*c) && c.subtype().is_some_and(|s| subtypes.contains(s))
                        });
                    let Some(chosen) = chosen else {
                        return Err(Error::VeNCryptNoX509 {
                            subtypes,
                            outer: self.offered,
                        });
                    };
                    let number = chosen.subtype().ok_or(Error::Misuse)?;
                    out.push(&[&number.to_be_bytes()])?;
                    self.expect(State::VencSubAck(chosen), 1);
                }
                State::VencSubAck(chosen) => {
                    // Subtype acknowledgement: 1 = accepted (rfbproto "VeNCrypt": "Non-one value means failure").
                    if msg.first() == Some(&1) {
                        self.expect(State::AwaitTlsStart(chosen), 0);
                    } else {
                        // Over either way: only a failed SecurityResult with its reason is still read, and nothing is
                        // sent. A server that leaves the acknowledgement out is read one byte out of step here: still
                        // the refusal, with no reason.
                        self.expect(State::VencSubRefused, 4);
                    }
                }
                State::VencSubRefused => {
                    if be32(msg, 0) == 0 {
                        return Err(Error::VeNCryptSubtypeRefused);
                    }
                    self.expect(State::ReasonLen(Why::SubtypeRefused), 4);
                }
                State::Challenge => {
                    self.challenge
                        .copy_from_slice(msg.get(..16).ok_or(Error::Misuse)?);
                    self.expect(State::AwaitPassword(PasswordKind::VncPassword), 0);
                }
                State::MacHead => {
                    let (g, length) = (be16(msg, 0), be16(msg, 2));
                    let len = appledh::length(length).ok_or(Error::BadKeyExchange { length })?;
                    let both = len.checked_mul(2).ok_or(Error::Misuse)?;
                    self.expect(State::MacNumbers { g, len }, both);
                }
                State::MacNumbers { g, len } => {
                    let (p, y) = msg.split_at_checked(len).ok_or(Error::Misuse)?;
                    // Before anybody is asked for a password.
                    if !appledh::usable(g, p, y) {
                        return Err(Error::BadKeyExchange {
                            length: u16::try_from(len).unwrap_or(u16::MAX),
                        });
                    }
                    self.expect(State::AwaitMac { g, len }, 0);
                }
                State::SecResult => {
                    let status = be32(msg, 0);
                    if status == 0 {
                        self.client_init(out)?;
                    } else {
                        let why = Why::AuthFailed {
                            too_many: status == 2,
                        };
                        if self.version == Version::V3_8 {
                            self.expect(State::ReasonLen(why), 4);
                        } else {
                            self.text_len = 0;
                            return Err(why.error(self.version));
                        }
                    }
                }
                State::ServerInit => {
                    let width = be16(msg, 0);
                    let height = be16(msg, 2);
                    let mut pf = [0u8; 16];
                    pf.copy_from_slice(msg.get(4..20).ok_or(Error::Misuse)?);
                    let name_len = usize::try_from(be32(msg, 20)).unwrap_or(usize::MAX);
                    if width == 0 || height == 0 {
                        return Err(Error::DesktopEmpty);
                    }
                    let pixels = u32::from(width).checked_mul(u32::from(height));
                    if width > self.policy.max_width
                        || height > self.policy.max_height
                        || pixels.is_none_or(|p| p > self.policy.max_pixels)
                    {
                        return Err(Error::DesktopTooLarge { width, height });
                    }
                    if name_len > MAX_TEXT {
                        return Err(Error::NameTooLong);
                    }
                    let init = ServerInit {
                        width,
                        height,
                        pixel_format: PixelFormat::decode(&pf),
                    };
                    self.expect(State::Name(init), name_len);
                }
                State::Name(init) => {
                    self.text_len = self.need;
                    self.state = State::Done(init);
                    self.need = 0;
                    self.have = 0;
                }
                State::AwaitGo(_)
                | State::AwaitTlsStart(_)
                | State::AwaitTlsDone(_)
                | State::AwaitMac { .. }
                | State::AwaitPassword(_)
                | State::Done(_)
                | State::Failed(_) => return Err(Error::Misuse),
            }
        }
    }
}
