//! The engine's decisions that need no network, so they are unit-tested on their own (design gate VNC-ENGINE-R3
//! §7 test 23): pull pacing ([`Pace`]), damage collection ([`Damage`]), held input ([`Held`]), the resize rate limit
//! ([`Resizes`]) and the mapping of the core's errors to the pipe's failure kinds.

use std::time::{Duration, Instant};

use myxterm_rfb::update::{DecodeError, Rect};
use myxterm_rfb::{Error, Stage as CoreStage, Version};
use myxterm_vnc::proto::{FailKind, FailPhase, timeout_at};

/// A shown tab's full update must bring its first byte within this time.
pub const REFRESH_TIMEOUT: Duration = Duration::from_secs(10);
/// The longest pause between incremental requests after empty updates.
pub const MAX_BACKOFF: Duration = Duration::from_secs(1);
/// The first pause after an empty update.
pub const MIN_BACKOFF: Duration = Duration::from_millis(20);
/// Requests outstanding at most: one incremental and one full (asked for by a re-show while the incremental waits).
pub const MAX_OUTSTANDING: u8 = 2;

/// A FramebufferUpdateRequest to send now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ask {
    pub incremental: bool,
}

/// Pull pacing (ADR-0014 point 12, point 15 "Pull pacing"). The tab's visibility and refresh epochs arrive from the
/// app before and after `Connected`; requests go out only once connected.
#[derive(Debug)]
pub struct Pace {
    connected: bool,
    visible: bool,
    /// Requests sent and not yet answered by an UpdateEnd.
    outstanding: u8,
    /// When the next incremental request is due (visible, nothing outstanding).
    next: Option<Instant>,
    delay: Duration,
    /// A re-show waits for its first byte: its epoch and, once a full request is out, the deadline.
    refresh: Option<Refresh>,
    /// The next request must be a full one (after a resize).
    full: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Refresh {
    epoch: u32,
    deadline: Option<Instant>,
}

impl Default for Pace {
    fn default() -> Self {
        Pace::new()
    }
}

impl Pace {
    /// A tab starts shown, epoch 0, with no refresh owed (the first full update is the connection's own).
    pub fn new() -> Pace {
        Pace {
            connected: false,
            visible: true,
            outstanding: 0,
            next: None,
            delay: Duration::ZERO,
            refresh: None,
            full: false,
        }
    }

    pub fn visible(&self) -> bool {
        self.visible
    }

    /// Whether the app is waiting for `Refreshed` (input is dropped meanwhile).
    pub fn refreshing(&self) -> bool {
        self.refresh.is_some()
    }

    /// `Connected`: the first, full request if the tab is shown.
    pub fn connected(&mut self, now: Instant) -> Option<Ask> {
        self.connected = true;
        if !self.visible {
            return None;
        }
        Some(self.ask_full(now))
    }

    fn ask_full(&mut self, now: Instant) -> Ask {
        self.outstanding = self.outstanding.saturating_add(1);
        self.next = None;
        self.full = false;
        if let Some(r) = &mut self.refresh
            && r.deadline.is_none()
        {
            r.deadline = now.checked_add(REFRESH_TIMEOUT);
        }
        Ask { incremental: false }
    }

    /// The app's `Visible`. Showing a hidden tab owes a refresh for `epoch`; a full request goes out unless both
    /// request slots are taken (then the second one already is a full request).
    pub fn set_visible(&mut self, shown: bool, epoch: u32, now: Instant) -> Option<Ask> {
        if shown == self.visible {
            return None;
        }
        self.visible = shown;
        if !shown {
            self.next = None;
            self.refresh = None;
            return None;
        }
        self.refresh = Some(Refresh {
            epoch,
            deadline: None,
        });
        if !self.connected {
            return None;
        }
        if self.outstanding >= MAX_OUTSTANDING {
            // The newest outstanding request is a full one (an incremental goes out only when none is).
            if let Some(r) = &mut self.refresh {
                r.deadline = now.checked_add(REFRESH_TIMEOUT);
            }
            return None;
        }
        Some(self.ask_full(now))
    }

    /// The user asked for a full update.
    pub fn refresh(&mut self, now: Instant) -> Option<Ask> {
        (self.connected && self.visible && self.outstanding < MAX_OUTSTANDING)
            .then(|| self.ask_full(now))
    }

    /// Server bytes arrived: the epoch to report as refreshed, once its full request is out.
    pub fn bytes(&mut self) -> Option<u32> {
        match self.refresh {
            Some(Refresh {
                epoch,
                deadline: Some(_),
            }) => {
                self.refresh = None;
                Some(epoch)
            }
            _ => None,
        }
    }

    /// The desktop size changed inside an update: the next request is a full one.
    pub fn resized(&mut self) {
        self.full = true;
    }

    /// An update ended; `painted` when it changed anything. Empty updates back off, up to [`MAX_BACKOFF`].
    pub fn update_end(&mut self, painted: bool, now: Instant) {
        self.outstanding = self.outstanding.saturating_sub(1);
        self.delay = if painted || self.full {
            Duration::ZERO
        } else {
            (self.delay.saturating_mul(2)).clamp(MIN_BACKOFF, MAX_BACKOFF)
        };
        if self.visible && self.outstanding == 0 {
            self.next = now.checked_add(self.delay);
        }
    }

    /// The request due now, if any.
    pub fn due(&mut self, now: Instant) -> Option<Ask> {
        if !self.connected || !self.visible || self.outstanding > 0 {
            return None;
        }
        let at = self.next?;
        if now < at {
            return None;
        }
        if self.full {
            return Some(self.ask_full(now));
        }
        self.next = None;
        self.outstanding = 1;
        Some(Ask { incremental: true })
    }

    /// When the loop must wake up next for pacing (a due request or a refresh deadline).
    pub fn wake(&self) -> Option<Instant> {
        let refresh = self.refresh.and_then(|r| r.deadline);
        match (
            self.next.filter(|_| self.outstanding == 0 && self.visible),
            refresh,
        ) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    /// The refresh deadline passed without a byte.
    pub fn refresh_expired(&self, now: Instant) -> bool {
        self.refresh
            .and_then(|r| r.deadline)
            .is_some_and(|d| now >= d)
    }

    #[cfg(test)]
    pub fn outstanding(&self) -> u8 {
        self.outstanding
    }
}

/// Damage collected during one update, sent at its end: at most [`Damage::SLOTS`] rects, merged into their bounding
/// box beyond that, and the whole canvas once the rects cover as much as it (bytes per update never exceed one
/// canvas). Fixed size: nothing is allocated after `Connected`.
#[derive(Debug)]
pub struct Damage {
    rects: [Rect; Damage::SLOTS],
    len: usize,
    /// Sum of the collected rects' areas.
    area: u64,
    painted: bool,
}

/// What to send at an update's end.
#[derive(Debug, PartialEq, Eq)]
pub enum Send<'a> {
    Nothing,
    Rects(&'a [Rect]),
    Whole,
}

impl Default for Damage {
    fn default() -> Self {
        Damage::new()
    }
}

impl Damage {
    pub const SLOTS: usize = 32;

    pub fn new() -> Damage {
        Damage {
            rects: [Rect::default(); Damage::SLOTS],
            len: 0,
            area: 0,
            painted: false,
        }
    }

    pub fn add(&mut self, r: Rect) {
        if r.width == 0 || r.height == 0 {
            return;
        }
        self.painted = true;
        if self.len < Damage::SLOTS {
            if let Some(slot) = self.rects.get_mut(self.len) {
                *slot = r;
                self.len = self.len.saturating_add(1);
                self.area = self.area.saturating_add(area(r));
            }
            return;
        }
        // Full: everything becomes one bounding box.
        let all = self
            .rects
            .iter()
            .take(self.len)
            .fold(r, |acc, &x| union(acc, x));
        self.rects[0] = all;
        self.len = 1;
        self.area = area(all);
    }

    /// The whole canvas is damaged (a resize).
    pub fn all(&mut self) {
        self.painted = true;
        self.len = 0;
        self.area = u64::MAX;
    }

    /// Forgets what was collected (a resize inside an update: the old rects point into a canvas that is gone).
    pub fn reset(&mut self) {
        self.len = 0;
        self.area = 0;
        self.painted = false;
    }

    pub fn painted(&self) -> bool {
        self.painted
    }

    /// What to send for a `width` x `height` canvas; then call [`Damage::reset`].
    pub fn take(&self, width: u16, height: u16) -> Send<'_> {
        if !self.painted {
            return Send::Nothing;
        }
        let canvas = u64::from(width).saturating_mul(u64::from(height));
        if self.area >= canvas {
            return Send::Whole;
        }
        Send::Rects(self.rects.get(..self.len).unwrap_or(&[]))
    }
}

fn area(r: Rect) -> u64 {
    u64::from(r.width).saturating_mul(u64::from(r.height))
}

fn union(a: Rect, b: Rect) -> Rect {
    let x0 = a.x.min(b.x);
    let y0 = a.y.min(b.y);
    let x1 = (u32::from(a.x) + u32::from(a.width)).max(u32::from(b.x) + u32::from(b.width));
    let y1 = (u32::from(a.y) + u32::from(a.height)).max(u32::from(b.y) + u32::from(b.height));
    Rect {
        x: x0,
        y: y0,
        width: u16::try_from(x1.saturating_sub(u32::from(x0))).unwrap_or(u16::MAX),
        height: u16::try_from(y1.saturating_sub(u32::from(y0))).unwrap_or(u16::MAX),
    }
}

/// Keys and pointer buttons held on the server, so they can be released (ADR-0014 point 11).
#[derive(Debug)]
pub struct Held {
    keys: [u32; Held::MAX_KEYS],
    len: usize,
    pub buttons: u8,
    pub x: u16,
    pub y: u16,
}

impl Default for Held {
    fn default() -> Self {
        Held::new()
    }
}

impl Held {
    /// A 65th held key is not sent.
    pub const MAX_KEYS: usize = 64;

    pub fn new() -> Held {
        Held {
            keys: [0; Held::MAX_KEYS],
            len: 0,
            buttons: 0,
            x: 0,
            y: 0,
        }
    }

    fn position(&self, keysym: u32) -> Option<usize> {
        self.keys.iter().take(self.len).position(|&k| k == keysym)
    }

    /// Whether a key event goes to the server: a press of a key not yet held needs a free slot (repeats of a held key
    /// go through); a release goes only for a held key.
    pub fn key(&mut self, keysym: u32, down: bool) -> bool {
        match (down, self.position(keysym)) {
            (true, Some(_)) => true,
            (true, None) => {
                let Some(slot) = self.keys.get_mut(self.len) else {
                    return false;
                };
                *slot = keysym;
                self.len = self.len.saturating_add(1);
                true
            }
            (false, Some(i)) => {
                let last = self.len.saturating_sub(1);
                self.keys.swap(i, last);
                self.len = last;
                true
            }
            (false, None) => false,
        }
    }

    /// Every held key, newest first, emptied.
    pub fn release_keys(&mut self) -> impl Iterator<Item = u32> + '_ {
        let n = std::mem::take(&mut self.len);
        self.keys.iter().take(n).rev().copied()
    }

    #[cfg(test)]
    pub fn keys_held(&self) -> usize {
        self.len
    }
}

/// At most [`Resizes::MAX`] desktop size changes per [`Resizes::WINDOW`] (the core has no clock).
#[derive(Debug, Default)]
pub struct Resizes {
    times: [Option<Instant>; Resizes::MAX],
    next: usize,
}

impl Resizes {
    pub const MAX: usize = 8;
    pub const WINDOW: Duration = Duration::from_secs(1);

    /// Records a resize; `false` when it is one too many.
    pub fn allow(&mut self, now: Instant) -> bool {
        let slot = self.next % Resizes::MAX;
        let ok = match self.times.get(slot).copied().flatten() {
            Some(oldest) => now.saturating_duration_since(oldest) >= Resizes::WINDOW,
            None => true,
        };
        if ok {
            if let Some(t) = self.times.get_mut(slot) {
                *t = Some(now);
            }
            self.next = self.next.wrapping_add(1);
        }
        ok
    }
}

/// The pipe's minor version for the core's version.
pub fn minor(v: Version) -> u8 {
    match v {
        Version::V3_3 => 3,
        Version::V3_7 => 7,
        Version::V3_8 => 8,
    }
}

/// The failure phase for where the handshake is.
pub fn phase(stage: CoreStage) -> FailPhase {
    match stage {
        CoreStage::Version => FailPhase::Version,
        CoreStage::Security | CoreStage::VeNCrypt => FailPhase::Negotiate,
        CoreStage::Tls => FailPhase::Tls,
        CoreStage::Auth | CoreStage::Result => FailPhase::Auth,
        CoreStage::Init | CoreStage::Done => FailPhase::Init,
    }
}

/// The deadline that applies at this stage (also: which wait got unexpected bytes).
pub fn timeout_code(stage: CoreStage) -> u32 {
    match stage {
        CoreStage::Version => timeout_at::VERSION,
        CoreStage::Security | CoreStage::VeNCrypt => timeout_at::NEGOTIATE,
        CoreStage::Tls => timeout_at::TLS,
        CoreStage::Auth | CoreStage::Result => timeout_at::AUTH,
        CoreStage::Init | CoreStage::Done => timeout_at::INIT,
    }
}

/// A failure as the pipe carries it, without text (server text is added where the kind allows it).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fail {
    pub phase: FailPhase,
    pub kind: FailKind,
    pub numbers: [u32; 10],
}

impl Fail {
    pub fn new(phase: FailPhase, kind: FailKind, n: &[u32]) -> Fail {
        let mut numbers = [0u32; 10];
        for (slot, v) in numbers.iter_mut().zip(n) {
            *slot = *v;
        }
        Fail {
            phase,
            kind,
            numbers,
        }
    }
}

/// Core error codes carried in `Protocol` failures (n0). Stable: the app's Details show them.
pub mod core_code {
    pub const INVALID_TYPE_33: u32 = 1;
    pub const VENCRYPT_VERSION: u32 = 2;
    pub const VENCRYPT_REFUSED: u32 = 3;
    pub const VENCRYPT_SUBTYPE_REFUSED: u32 = 4;
    pub const NAME_TOO_LONG: u32 = 5;
    pub const UNKNOWN_MESSAGE: u32 = 10;
    pub const CUT_TEXT_TOO_LONG: u32 = 11;
    pub const UNREQUESTED_ENCODING: u32 = 12;
    pub const OUT_OF_BOUNDS: u32 = 13;
    pub const SUBRECT_OUT_OF_BOUNDS: u32 = 14;
    pub const HEXTILE_NO_COLOUR: u32 = 15;
    pub const ZRLE: u32 = 16;
    pub const INFLATE: u32 = 17;
    pub const WORK_BUDGET: u32 = 18;
    pub const AREA_BUDGET: u32 = 19;
    pub const UPDATE_BEFORE_REQUEST: u32 = 20;
    /// An extended clipboard message that cannot be read; n1 says why (1 length, 2 caps, 3 truncated, 4 inflate).
    pub const EXT_CLIPBOARD: u32 = 21;
    pub const INTERNAL: u32 = 99;
}

fn bits(words: impl Iterator<Item = u16>) -> [u32; 8] {
    let mut out = [0u32; 8];
    for w in words {
        let (i, b) = (usize::from(w / 32), w % 32);
        if let Some(slot) = out.get_mut(i) {
            *slot |= 1 << b;
        }
    }
    out
}

/// A handshake error as a failure. `waiting` is the wait the bytes arrived in, for `UnexpectedData`.
pub fn handshake_fail(e: Error, stage: CoreStage) -> Fail {
    use FailKind as K;
    let ph = phase(stage);
    match e {
        Error::NotRfb { ssh } => Fail::new(FailPhase::Version, K::NotRfb, &[u32::from(ssh)]),
        Error::UnsupportedVersion { major, minor } => Fail::new(
            FailPhase::Version,
            K::UnsupportedVersion,
            &[u32::from(major), u32::from(minor)],
        ),
        Error::VersionCannotMeetPolicy { version } => Fail::new(
            FailPhase::Version,
            K::VersionCannotMeetPolicy,
            &[u32::from(minor(version))],
        ),
        Error::ServerRefused => Fail::new(FailPhase::Negotiate, K::Refused, &[]),
        // Review F2: a refusal on a version below the policy (numbers[0] = 1, numbers[1] = minor).
        Error::RefusedBelowPolicy { version } => Fail::new(
            FailPhase::Negotiate,
            K::Refused,
            &[1, u32::from(minor(version))],
        ),
        Error::NoAllowedType { version, offered } => {
            let mut n = [0u32; 9];
            n[..8].copy_from_slice(&bits(offered.iter().map(u16::from)));
            n[8] = u32::from(minor(version));
            Fail::new(FailPhase::Negotiate, K::NoAllowedType, &n)
        }
        Error::InvalidType33 => Fail::new(
            FailPhase::Negotiate,
            K::Protocol,
            &[core_code::INVALID_TYPE_33],
        ),
        Error::VeNCryptVersion { major, minor } => Fail::new(
            FailPhase::Negotiate,
            K::Protocol,
            &[
                core_code::VENCRYPT_VERSION,
                u32::from(major),
                u32::from(minor),
            ],
        ),
        Error::VeNCryptRefused => Fail::new(
            FailPhase::Negotiate,
            K::Protocol,
            &[core_code::VENCRYPT_REFUSED],
        ),
        Error::VeNCryptNoSubtypes => {
            let mut n = [0u32; 9];
            n[8] = 1;
            Fail::new(FailPhase::Negotiate, K::VeNCryptNoX509, &n)
        }
        Error::VeNCryptNoX509 { subtypes, .. } => {
            let words = subtypes
                .iter()
                .filter_map(|s| s.checked_sub(256).and_then(|v| u16::try_from(v).ok()))
                .filter(|&v| v < 256);
            Fail::new(FailPhase::Negotiate, K::VeNCryptNoX509, &bits(words))
        }
        Error::VeNCryptSubtypeRefused => Fail::new(
            FailPhase::Negotiate,
            K::Protocol,
            &[core_code::VENCRYPT_SUBTYPE_REFUSED],
        ),
        Error::BytesBeforeTls => Fail::new(FailPhase::Tls, K::BytesBeforeTls, &[]),
        Error::UnexpectedData { stage } => {
            let wait = match stage {
                CoreStage::Security => timeout_at::GO_WAIT,
                CoreStage::Auth => timeout_at::PASSWORD_WAIT,
                other => timeout_code(other),
            };
            Fail::new(phase(stage), K::UnexpectedData, &[wait])
        }
        Error::AuthFailed { too_many } => {
            Fail::new(FailPhase::Auth, K::AuthFailed, &[u32::from(too_many)])
        }
        Error::DesktopTooLarge { width, height } => Fail::new(
            FailPhase::Init,
            K::DesktopTooLarge,
            &[u32::from(width), u32::from(height)],
        ),
        Error::DesktopEmpty => Fail::new(FailPhase::Init, K::DesktopEmpty, &[]),
        Error::NameTooLong => Fail::new(FailPhase::Init, K::Protocol, &[core_code::NAME_TOO_LONG]),
        Error::CredentialTooLong => Fail::new(FailPhase::Auth, K::CredentialShape, &[]),
        Error::Misuse | Error::OutputFull => Fail::new(ph, K::Engine, &[0]),
    }
}

/// An update decoder error as a failure (the session is connected).
pub fn decode_fail(e: DecodeError) -> Fail {
    use FailKind as K;
    let s = FailPhase::Session;
    let code = match e {
        DecodeError::DesktopTooLarge { width, height } => {
            return Fail::new(
                s,
                K::DesktopTooLarge,
                &[u32::from(width), u32::from(height)],
            );
        }
        DecodeError::DesktopEmpty => return Fail::new(s, K::DesktopEmpty, &[]),
        DecodeError::UnknownMessage(t) => {
            return Fail::new(s, K::Protocol, &[core_code::UNKNOWN_MESSAGE, u32::from(t)]);
        }
        DecodeError::CutTextTooLong(n) => {
            return Fail::new(s, K::Protocol, &[core_code::CUT_TEXT_TOO_LONG, n]);
        }
        DecodeError::UnrequestedEncoding(enc) => {
            return Fail::new(
                s,
                K::Protocol,
                &[core_code::UNREQUESTED_ENCODING, enc as u32],
            );
        }
        DecodeError::OutOfBounds(_) => core_code::OUT_OF_BOUNDS,
        DecodeError::SubrectOutOfBounds => core_code::SUBRECT_OUT_OF_BOUNDS,
        DecodeError::HextileNoColour => core_code::HEXTILE_NO_COLOUR,
        DecodeError::ZrleSubencoding(_)
        | DecodeError::ZrlePaletteIndex
        | DecodeError::ZrleRunTooLong
        | DecodeError::ZrleTileTooLarge
        | DecodeError::ZrleTrailingData
        | DecodeError::ZrleTruncated => core_code::ZRLE,
        DecodeError::Inflate => core_code::INFLATE,
        DecodeError::WorkBudget => core_code::WORK_BUDGET,
        DecodeError::AreaBudget => core_code::AREA_BUDGET,
        DecodeError::UpdateBeforeRequest => core_code::UPDATE_BEFORE_REQUEST,
        DecodeError::ExtClipboard(why) => {
            use myxterm_rfb::update::ExtClipError as X;
            let why = match why {
                X::Length => 1,
                X::Caps => 2,
                X::Truncated => 3,
                X::Inflate => 4,
            };
            return Fail::new(s, K::Protocol, &[core_code::EXT_CLIPBOARD, why]);
        }
        DecodeError::CanvasMismatch | DecodeError::Internal => core_code::INTERNAL,
    };
    Fail::new(s, K::Protocol, &[code])
}

/// Whether a server's request is answered from an offer (text announced by notify, kept until `deadline`): only a
/// request for text, and only before the deadline, even when the timer that withdraws the offer has not run yet.
pub fn answers_request(text: bool, deadline: Option<Instant>, now: Instant) -> bool {
    text && deadline.is_some_and(|at| at > now)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_is_answered_only_for_text_before_the_deadline() {
        let now = Instant::now();
        let later = now + Duration::from_secs(1);
        assert!(answers_request(true, Some(later), now));
        assert!(!answers_request(false, Some(later), now), "no text bit");
        assert!(!answers_request(true, None, now), "no offer");
        assert!(!answers_request(true, Some(now), now), "at the deadline");
        assert!(!answers_request(true, Some(now), later), "after it");
    }

    fn at(t0: Instant, ms: u64) -> Instant {
        t0 + Duration::from_millis(ms)
    }

    #[test]
    fn a_shown_tab_keeps_one_request_outstanding_a_hidden_one_none() {
        let t0 = Instant::now();
        let mut p = Pace::new();
        assert_eq!(p.connected(t0), Some(Ask { incremental: false }));
        assert_eq!(p.due(t0), None, "one outstanding");
        p.update_end(true, t0);
        assert_eq!(p.due(t0), Some(Ask { incremental: true }));
        assert_eq!(p.due(t0), None);
        assert_eq!(p.outstanding(), 1);
        // Hidden: the answer is still read, no new request.
        p.set_visible(false, 0, t0);
        p.update_end(true, t0);
        assert_eq!(p.due(at(t0, 5000)), None);
        assert_eq!(p.outstanding(), 0);
        assert_eq!(p.wake(), None, "a hidden idle tab never wakes");
    }

    #[test]
    fn a_reshow_sends_one_full_request_and_reports_its_epoch_at_the_first_byte() {
        let t0 = Instant::now();
        let mut p = Pace::new();
        p.connected(t0);
        p.set_visible(false, 0, t0);
        assert_eq!(p.bytes(), None);
        assert_eq!(p.set_visible(true, 1, t0), Some(Ask { incremental: false }));
        assert!(p.refreshing());
        assert_eq!(p.bytes(), Some(1));
        assert!(!p.refreshing());
        assert_eq!(p.bytes(), None);
    }

    #[test]
    fn hide_and_show_ten_times_never_has_more_than_two_requests_out() {
        let t0 = Instant::now();
        let mut p = Pace::new();
        p.connected(t0);
        let mut sent = 1;
        for i in 1..=10 {
            p.set_visible(false, i - 1, t0);
            if p.set_visible(true, i, t0).is_some() {
                sent += 1;
            }
            assert!(p.outstanding() <= MAX_OUTSTANDING);
        }
        assert_eq!(sent, 2);
        assert_eq!(p.bytes(), Some(10), "the newest epoch");
    }

    #[test]
    fn a_silent_server_expires_the_refresh_a_sending_one_does_not() {
        let t0 = Instant::now();
        let mut p = Pace::new();
        p.connected(t0);
        p.set_visible(false, 0, t0);
        p.set_visible(true, 1, t0);
        assert!(!p.refresh_expired(at(t0, 9_999)));
        assert!(p.refresh_expired(at(t0, 10_000)));
        assert_eq!(p.wake(), Some(at(t0, 10_000)));
        let mut q = Pace::new();
        q.connected(t0);
        q.set_visible(false, 0, t0);
        q.set_visible(true, 1, t0);
        assert_eq!(q.bytes(), Some(1));
        assert!(!q.refresh_expired(at(t0, 60_000)));
    }

    #[test]
    fn visibility_before_connected_is_kept() {
        let t0 = Instant::now();
        let mut p = Pace::new();
        p.set_visible(false, 0, t0);
        assert_eq!(p.connected(t0), None, "hidden: no request");
        assert_eq!(p.set_visible(true, 1, t0), Some(Ask { incremental: false }));
        assert_eq!(p.bytes(), Some(1));
        let mut q = Pace::new();
        q.set_visible(false, 0, t0);
        q.set_visible(true, 1, t0);
        assert_eq!(q.connected(t0), Some(Ask { incremental: false }));
        assert_eq!(
            q.bytes(),
            Some(1),
            "the re-show during the handshake is answered"
        );
    }

    #[test]
    fn empty_updates_back_off_to_the_ceiling() {
        let t0 = Instant::now();
        let mut p = Pace::new();
        p.connected(t0);
        let mut now = t0;
        let mut requests = 0;
        let end = at(t0, 5_000);
        p.update_end(false, now);
        while now < end {
            if p.due(now).is_some() {
                requests += 1;
                p.update_end(false, now);
            }
            now = p.wake().unwrap();
        }
        // 20, 40, ... 640 ms, then 1 s each: about a dozen requests in 5 s, never a busy loop.
        assert!((8..=14).contains(&requests), "{requests}");
        // A painted update resets the delay.
        p.due(now);
        p.update_end(true, now);
        assert_eq!(p.due(now), Some(Ask { incremental: true }));
    }

    #[test]
    fn a_resize_makes_the_next_request_full() {
        let t0 = Instant::now();
        let mut p = Pace::new();
        p.connected(t0);
        p.resized();
        p.update_end(false, t0);
        assert_eq!(p.due(t0), Some(Ask { incremental: false }));
    }

    #[test]
    fn damage_never_sends_more_than_one_canvas() {
        let mut d = Damage::new();
        assert_eq!(d.take(100, 100), Send::Nothing);
        d.add(Rect {
            x: 0,
            y: 0,
            width: 10,
            height: 10,
        });
        d.add(Rect {
            x: 0,
            y: 0,
            width: 0,
            height: 10,
        });
        assert_eq!(
            d.take(100, 100),
            Send::Rects(&[Rect {
                x: 0,
                y: 0,
                width: 10,
                height: 10
            }])
        );
        // Rects adding up to a canvas' worth (overlapping or not): the whole canvas once.
        d.reset();
        for _ in 0..3 {
            d.add(Rect {
                x: 0,
                y: 0,
                width: 60,
                height: 60,
            });
        }
        assert_eq!(d.take(100, 100), Send::Whole);
        d.reset();
        // Past the slots: merged into a bounding box, never more than SLOTS rects, all inside what was damaged.
        for i in 0..40u16 {
            d.add(Rect {
                x: i,
                y: i,
                width: 1,
                height: 1,
            });
        }
        let Send::Rects(rs) = d.take(1000, 1000) else {
            panic!("rects expected")
        };
        assert!(rs.len() <= Damage::SLOTS);
        assert_eq!(
            rs[0],
            Rect {
                x: 0,
                y: 0,
                width: 33,
                height: 33
            }
        );
        assert!(
            rs.iter()
                .all(|r| r.x + r.width <= 40 && r.y + r.height <= 40)
        );
    }

    #[test]
    fn random_damage_stays_inside_the_canvas_and_one_canvas_of_bytes() {
        let mut rng: u64 = 0x2545_F491_4F6C_DD1D;
        let mut next = |m: u64| {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            rng % m
        };
        for _ in 0..2_000 {
            let (w, h) = (1 + next(300) as u16, 1 + next(300) as u16);
            let mut d = Damage::new();
            for _ in 0..next(80) {
                let x = next(u64::from(w)) as u16;
                let y = next(u64::from(h)) as u16;
                let rw = 1 + next(u64::from(w - x)) as u16;
                let rh = 1 + next(u64::from(h - y)) as u16;
                d.add(Rect {
                    x,
                    y,
                    width: rw,
                    height: rh,
                });
            }
            match d.take(w, h) {
                Send::Nothing | Send::Whole => {}
                Send::Rects(rs) => {
                    let total: u64 = rs.iter().map(|r| area(*r)).sum();
                    assert!(total < u64::from(w) * u64::from(h));
                    for r in rs {
                        assert!(u32::from(r.x) + u32::from(r.width) <= u32::from(w));
                        assert!(u32::from(r.y) + u32::from(r.height) <= u32::from(h));
                    }
                }
            }
        }
    }

    #[test]
    fn held_keys_are_capped_and_released_newest_first() {
        let mut h = Held::new();
        for k in 0..Held::MAX_KEYS as u32 {
            assert!(h.key(k, true));
        }
        assert!(!h.key(1000, true), "a 65th key is not sent");
        assert!(h.key(5, true), "a repeat of a held key is");
        assert!(!h.key(1000, false), "nor the release of a key never sent");
        assert!(h.key(5, false));
        assert_eq!(h.keys_held(), Held::MAX_KEYS - 1);
        let released: Vec<u32> = h.release_keys().collect();
        assert_eq!(released.len(), Held::MAX_KEYS - 1);
        assert_eq!(h.keys_held(), 0);
        assert!(!h.key(7, false));
    }

    #[test]
    fn resizes_are_rate_limited() {
        let t0 = Instant::now();
        let mut r = Resizes::default();
        for _ in 0..Resizes::MAX {
            assert!(r.allow(t0));
        }
        assert!(!r.allow(at(t0, 500)));
        assert!(r.allow(at(t0, 1_000)));
    }

    #[test]
    fn handshake_errors_map_to_phases_the_app_accepts() {
        use myxterm_rfb::Stage as S;
        let f = handshake_fail(Error::UnexpectedData { stage: S::Security }, S::Done);
        assert_eq!(
            (f.phase, f.kind, f.numbers[0]),
            (
                FailPhase::Negotiate,
                FailKind::UnexpectedData,
                timeout_at::GO_WAIT
            )
        );
        let f = handshake_fail(Error::UnexpectedData { stage: S::Auth }, S::Done);
        assert_eq!(
            (f.phase, f.numbers[0]),
            (FailPhase::Auth, timeout_at::PASSWORD_WAIT)
        );
        let f = handshake_fail(Error::AuthFailed { too_many: true }, S::Done);
        assert_eq!(
            (f.phase, f.kind, f.numbers[0]),
            (FailPhase::Auth, FailKind::AuthFailed, 1)
        );
        let f = handshake_fail(
            Error::DesktopTooLarge {
                width: 9000,
                height: 10,
            },
            S::Done,
        );
        assert_eq!(&f.numbers[..2], &[9000, 10]);
        assert_eq!(
            bits([0u16, 31, 32, 255].into_iter())[..],
            [0x8000_0001, 1, 0, 0, 0, 0, 0, 0x8000_0000]
        );
    }
}
