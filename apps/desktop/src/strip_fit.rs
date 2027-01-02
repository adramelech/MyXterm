//! What a terminal pane's identity strip shows at a given width (UI translations, APP-111 review M6; UI_SPEC §5).
//!
//! Every width here is the width of the string actually shown, shaped by the text system in its font and size: no
//! English pixel constants, no characters times an average (Cyrillic, Han, combining marks and font fallback all
//! change the advance). Widths are logical px: the interface size is applied by the platform decorator below GPUI
//! (`myxterm-ui-scale`), so it scales every width and the pane together and a fit decided here holds at 100 % and 200 %.
//!
//! **The order things give way**, narrowest last:
//!
//! 1. Never: the environment plate (PROD, STG, a label) and LOCAL / ADMIN / TELNET / DOCKER / PODMAN / LOCKED / REC. They
//!    lead the strip; a pane narrower than they and the host's floor clips the strip's right end. Nor, while
//!    multi-input is on, the pane's own control's mark and word ("● Receiving" / "○ Not receiving", or its armed
//!    question): only its reason goes.
//! 2. The reason after "Not receiving" ("· PROD", "· signing in") goes (MULTI_HOST_SPLIT.md §3b).
//!    2a. The explanation after the confidence word ("system OpenSSH") shrinks with an ellipsis before anything else
//!    (BUG-081). The word itself ("connecting", "reported", "new host key") stays to the last step: a strip without
//!    one means "host key verified" (TAB_LOOK_R1 M1).
//! 3. The pane's split buttons go.
//! 4. The note (PROD paste or Ctrl+C/V note) takes its short form: the reason on one line, the key on the next.
//! 5. The "Send saved password" and "Send BREAK" buttons go (their shortcuts still work).
//! 6. The LOG plate (and a failed log's buttons) goes.
//! 7. (Was: EXITED / DISCONNECTED. It goes after step 10 now, TAB_LOOK_R1 C2: an ended pane must not look verified.)
//! 8. The note keeps only its key ("use Ctrl+Shift+V"); the whole note stays on hover. A note without a key ("Link
//!    address copied", "BREAK failed: …") goes here: a passing message never costs the host anything (B45 review M3).
//!    A note whose words have gone leaves a small mark ([`NOTE_MARK`]) with the whole note on hover, so a refused
//!    paste is never silent (B45 review S2).
//!    8a. The close button goes (issue #457): a dense split keeps it, but it never costs the host anything. While a
//!    note with a key shows (a refused PROD paste) it goes with the split buttons, in step 3. Close is also in the pane's
//!    right-click menu, at every width.
//! 9. Who and where give way by their parts (B45 review M1): "via jump" goes, then "user@", then the host is cut from
//!    its end with an ellipsis, never below its floor ([`Widths::floor`]: its first label, or about 12 characters,
//!    whichever is shorter, never wider than 12 cells of the terminal font; an IPv4 address whole). The whole text is
//!    on hover, on the leading plates too, and the palette's "Show who and where" says it from the keyboard.
//! 10. LEGACY, LAN and AGENT take their short forms ("LEGACY", "LAN", "AGENT") and the connection kind goes, so the host keeps its floor
//!     (B45 review M2).
//!     10a. The EXITED / DISCONNECTED plate goes, only for the host's floor.
//! 11. The note's key goes when the host would otherwise go below its floor: who and where outranks a hint.
//! 12. The account an ADMIN shell runs as is cut too (after the shell text, which is at its floor). So is the name of
//!     the container a pane is in, but never below its first [`CONTAINER_CHARS`] characters: the host keeps its floor
//!     and the name keeps its own (CONTAINERS_R1 M2).
//! 13. The confidence word becomes a small mark with the whole of it on hover, only for the host's floor. Where a
//!     hidden note has left its mark already, that one mark says both: something is always there.
//!
//! A note's text is never cut with an ellipsis: it shows whole in one of its forms, or not at all. A longer
//! translation can push out a convenience item; it can never push out or cut a plate.

use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};

use crate::theme::{self, size};

/// A face of the strip's text.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Face {
    Ui,
    Semibold,
    Bold,
    Mono,
}

/// Something that knows how wide a string is.
pub(crate) trait Measure {
    /// The width of `text` on one line, in logical px, as the layout will place it.
    fn width(&mut self, text: &str, face: Face, size: f32) -> f32;
}

/// Measures with the window's text system. Shaped widths are kept (the language is fixed per process), keyed by a
/// hash of text, face and size: a frame that shapes nothing new allocates nothing here.
pub(crate) struct Shaper<'a> {
    pub window: &'a gpui::Window,
}

thread_local! {
    static WIDTHS: RefCell<HashMap<u64, f32>> = RefCell::new(HashMap::new());
}

/// Shaped widths kept at most (a strip has a dozen strings; hosts and labels vary per pane).
const MAX_KEPT: usize = 2048;

pub(crate) fn font(face: Face) -> gpui::Font {
    match face {
        Face::Mono => gpui::font(theme::MONO_FONT),
        Face::Ui => gpui::font(theme::UI_FONT),
        Face::Semibold => gpui::Font {
            weight: gpui::FontWeight::SEMIBOLD,
            ..gpui::font(theme::UI_FONT)
        },
        Face::Bold => gpui::Font {
            weight: gpui::FontWeight::BOLD,
            ..gpui::font(theme::UI_FONT)
        },
    }
}

impl Measure for Shaper<'_> {
    fn width(&mut self, text: &str, face: Face, size: f32) -> f32 {
        if text.is_empty() {
            return 0.0;
        }
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (text, face, size.to_bits()).hash(&mut h);
        let key = h.finish();
        if let Some(w) = WIDTHS.with(|c| c.borrow().get(&key).copied()) {
            return w;
        }
        let run = gpui::TextRun {
            len: text.len(),
            font: font(face),
            color: gpui::Hsla::default(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let line = self.window.text_system().shape_line(
            text.to_string().into(),
            gpui::px(size),
            &[run],
            None,
        );
        let w = f32::from(line.width);
        WIDTHS.with(|c| {
            let mut c = c.borrow_mut();
            if c.len() >= MAX_KEPT {
                c.clear();
            }
            c.insert(key, w);
        });
        w
    }
}

// ---------- What the strip is made of ----------

/// The strip row's gap between items, its side padding and the keyboard-focus slot at its right end.
pub(crate) const GAP: f32 = 8.0;
const PADDING: f32 = 16.0;
const FOCUS_SLOT: f32 = 14.0;
/// A plate: 5 px each side, and a 2 px border when it is outlined (no tints: high contrast).
const PLATE_PAD: f32 = 10.0;
const PLATE_BORDER: f32 = 4.0;
/// A strip button: 8 px each side and a 1 px border.
const BUTTON_PAD: f32 = 16.0 + 2.0;
/// The icon in the BREAK and saved-password buttons, and their inner gap.
const BUTTON_ICON: f32 = 11.0;
const BUTTON_GAP: f32 = 4.0;
/// The close button (20 px) with the gap before it.
pub(crate) const CLOSE_BUTTON: f32 = 20.0 + GAP;
/// The two split buttons with their gaps.
pub(crate) const SPLIT_BUTTONS: f32 = 2.0 * 20.0 + 2.0 * 2.0;
/// All three.
#[cfg(test)]
pub(crate) const PANE_BUTTONS: f32 = SPLIT_BUTTONS + CLOSE_BUTTON;

/// Characters of the host kept at most by its floor (with the ellipsis), when its first label is longer.
pub(crate) const FLOOR_CHARS: usize = 12;
/// Characters of a container's name kept at least.
pub(crate) const CONTAINER_CHARS: usize = 8;
/// [`FLOOR_CHARS`] cells of the terminal font: the widest the host's floor gets (a wide character takes two).
const FLOOR_CELLS: &str = "000000000000";
const _: () = assert!(FLOOR_CELLS.len() == FLOOR_CHARS);
/// LEGACY ALLOWED / LEGACY IN USE and "LAN :port" in a narrow strip (the tooltip keeps the whole).
pub(crate) const LEGACY_SHORT: &str = "LEGACY";
pub(crate) const LAN_SHORT: &str = "LAN";
/// "AGENT 12" without its number of signatures.
pub(crate) const AGENT_SHORT: &str = "AGENT";

/// The mark drawn where a note's words gave way (B45 review S2), whole note on hover: never a silent refusal.
pub(crate) const NOTE_MARK: f32 = 12.0;
/// A note's text size, and what wrapping at a word break can leave unused on the first of its two lines.
pub(crate) const NOTE_TEXT: f32 = 11.0;
pub(crate) const NOTE_WRAP_SLACK: f32 = 48.0;
/// Text size of the strip's buttons.
const BUTTON_TEXT: f32 = 11.0;

/// The words on the strip besides the host, as drawn (the render takes them from here, so what is measured is what
/// is shown). The strip is a space-limited safety surface (review M7): a draft shows English, only a reviewed
/// translation shows. LOG and LOG FAILED are plates and stay English in every language (owner decision 2026-12-17).
pub(crate) mod words {
    use myxterm_l10n::tr;

    pub(crate) fn log() -> &'static str {
        "LOG" // l10n: not-ui a plate: English in every language
    }
    /// The pane is recorded (REC-001); the tab shows the same.
    pub(crate) fn recording() -> &'static str {
        "REC" // l10n: not-ui a plate: English in every language
    }
    pub(crate) fn log_failed() -> &'static str {
        "LOG FAILED" // l10n: not-ui a plate: English in every language
    }
    pub(crate) fn input_locked() -> &'static str {
        tr!(
            safety,
            ctx = "identity strip, after LOG FAILED",
            "input locked"
        )
    }
    pub(crate) fn retry() -> &'static str {
        tr!(
            safety,
            ctx = "identity strip: try the session log again",
            "Retry"
        )
    }
    pub(crate) fn stop_logging() -> &'static str {
        tr!(safety, ctx = "identity strip", "Stop logging")
    }
    pub(crate) fn send_break() -> &'static str {
        tr!(
            safety,
            ctx = "identity strip: serial BREAK signal (keep BREAK)",
            "Send BREAK"
        )
    }
    pub(crate) fn unencrypted() -> &'static str {
        tr!(
            safety,
            ctx = "identity strip: a saved password sent over telnet or serial",
            "unencrypted"
        )
    }
    pub(crate) fn send_saved(label: &str) -> String {
        tr!(
            safety,
            ctx = "identity strip",
            "Send saved password \u{201c}{label}\u{201d}",
            label = label
        )
    }
    /// The first press of an unlock (SAFE-002) of a PROD or ADMIN pane stands.
    pub(crate) fn unlock_armed(host: &str, tag: &str) -> String {
        tr!(
            safety,
            ctx = "identity strip: second press that unlocks a watch-only pane",
            "Unlock {host} ({tag})? Press again",
            host = host,
            tag = tag
        )
    }
    /// Multi-input (MULTI_HOST_SPLIT.md §3b): what the pane's own control says.
    pub(crate) fn receiving() -> &'static str {
        tr!(
            safety,
            ctx = "identity strip: this pane gets what is typed in the multi-input group",
            "\u{25cf} Receiving"
        )
    }
    pub(crate) fn not_receiving() -> &'static str {
        tr!(
            safety,
            ctx = "identity strip: this pane does not get multi-input",
            "\u{25cb} Not receiving"
        )
    }
    /// The first press of a two-step include of a PROD or ADMIN pane stands: `host` and its tag, named.
    pub(crate) fn include_armed(host: &str, tag: &str) -> String {
        tr!(
            safety,
            ctx = "identity strip: second press of a two-step include",
            "Include {host} ({tag})? Press again",
            host = host,
            tag = tag
        )
    }
}

/// What a strip shows, as strings.
#[derive(Clone, Debug, Default)]
pub(crate) struct Parts<'a> {
    /// The environment plate's label (`PROD`, `STG`, a custom label).
    pub env: Option<&'a str>,
    pub local: bool,
    pub admin: bool,
    /// The engine's plate of a pane that is in a container ("DOCKER"): never cut. Its name is then in `account`.
    pub container: Option<&'a str>,
    /// The plate of a pane that is watch only ("LOCKED", or the question before it is unlocked): never cut.
    pub locked: Option<&'a str>,
    /// The pane is recorded (REC-001): never cut.
    pub recording: bool,
    /// Who and where: the host (or the shell, the port, the line settings), in the terminal font.
    pub text: &'a str,
    /// "user@" before the host; it goes before the host is cut.
    pub user: Option<&'a str>,
    /// "  ·  via jump" after the host; it goes first.
    pub via: Option<&'a str>,
    /// The account an ADMIN shell runs as ("  ·  as PC\user") or the container the pane is in ("  ›  nginx"), drawn
    /// right after the text and cut after it.
    pub account: Option<&'a str>,
    /// How sure the host is, with its separator ("  ·  reported"): never cut, a mark at the very least (`strip_trust`).
    pub trust: Option<&'a str>,
    /// The connection kind as plain text ("SERIAL").
    pub kind: Option<&'a str>,
    /// TELNET: the plate, a dot and its warning word.
    pub telnet: bool,
    pub legacy: Option<&'a str>,
    pub lan: Option<&'a str>,
    /// The server can use the SSH agent (SSH-017).
    pub agent: Option<&'a str>,
    /// EXITED / DISCONNECTED.
    pub state: Option<&'a str>,
    /// `Some(failed, input locked)` while logging.
    pub log: Option<(bool, bool)>,
    /// The note: its whole text as drawn, its short form, and the part never cut (the key).
    pub note: Option<NoteText<'a>>,
    /// The BREAK button's key text (serial, live).
    pub serial: Option<&'a str>,
    /// The saved-password button: the credential's label and the key text.
    pub saved: Option<(&'a str, &'a str)>,
    /// The pane's multi-input control, while the tab's multi-input is on.
    pub mi: Option<MiText<'a>>,
}

/// The multi-input control's strings: its word (with its mark, or the armed question) is never dropped; its reason
/// is.
#[derive(Clone, Copy, Debug)]
pub(crate) struct MiText<'a> {
    pub word: &'a str,
    pub why: Option<&'a str>,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct NoteText<'a> {
    pub long: &'a str,
    pub short: Option<&'a str>,
    pub key: &'a str,
}

/// The widths of a strip's parts. `base` is what never goes: padding, plates, host, kind, the spacer and the focus
/// slot, with their gaps; the host text in it (`text`, the account included) is cut last. Each optional width
/// includes its gap.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Widths {
    pub base: f32,
    /// Who and where whole: user, host, via and account (part of `base`).
    pub text: f32,
    /// The parts of `text` that give way first; 0 when absent.
    pub user: f32,
    pub via: f32,
    /// The account of an ADMIN shell, or the container (part of `text`); 0 without one.
    pub account: f32,
    /// The least a container's name is drawn in once cut: its first [`CONTAINER_CHARS`] characters. 0 for an account.
    pub account_floor: f32,
    /// The least the host is drawn in once cut: its first label (an IP address whole) or [`FLOOR_CHARS`]
    /// characters, whichever is shorter, with the ellipsis; never more than the host itself.
    pub floor: f32,
    /// The side padding and the leading plates (environment, LOCAL, ADMIN) with their gaps: what is left of the
    /// host, and what a pane must hold for the host's floor to show.
    pub lead: f32,
    /// What compacting saves: LEGACY and LAN in their short forms, the connection kind gone.
    pub compact: f32,
    /// The confidence word (part of `base`); 0 without one.
    pub trust: f32,
    pub state: f32,
    pub log: f32,
    pub serial: f32,
    pub saved: f32,
    /// The multi-input control's reason, with its separator (the control itself is in `base`).
    pub mi_why: f32,
    pub note: Option<NoteWidths>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct NoteWidths {
    /// The whole note on one line.
    pub long: f32,
    pub short: Option<f32>,
    /// The part never cut; 0 for a note without one.
    pub key: f32,
}

/// A plate's width; `filled` as `workspace::plate` draws it (an outline only when not filled and without tints).
fn plate(m: &mut impl Measure, label: &str, face: Face, filled: bool) -> f32 {
    let border = if !filled && !theme::tints() {
        PLATE_BORDER
    } else {
        0.0
    };
    m.width(label, face, size::TAG) + PLATE_PAD + border
}

fn button(m: &mut impl Measure, label: &str) -> f32 {
    m.width(label, Face::Ui, BUTTON_TEXT) + BUTTON_PAD
}

/// Measures every part of a strip.
pub(crate) fn measure(m: &mut impl Measure, p: &Parts<'_>) -> Widths {
    // Padding, the focus slot, the spacer before the note (no width, one gap) and who and where.
    let mut mono = |t: Option<&str>| t.map_or(0.0, |t| m.width(t, Face::Mono, size::UI_SECONDARY));
    let (user, via, account, host, trust) = (
        mono(p.user),
        mono(p.via),
        mono(p.account),
        mono(Some(p.text)),
        mono(p.trust),
    );
    let account_floor = match (p.container, p.account) {
        (Some(_), Some(a)) => {
            let lead = a.len() - a.trim_start_matches([' ', '\u{203a}']).len();
            let end = a[lead..]
                .char_indices()
                .nth(CONTAINER_CHARS)
                .map_or(a.len(), |(i, _)| lead + i);
            let cut = format!("{}\u{2026}", &a[..end]);
            (m.width(&cut, Face::Mono, size::UI_SECONDARY) + 1.0).min(account)
        }
        _ => 0.0,
    };
    // One px of slack: the ellipsis cut drops a character when the room equals the shaped width exactly.
    let floor = (host_floor(m, p.text) + 1.0).min(host);
    let text = user + host + via + account;
    let mut base = PADDING + FOCUS_SLOT + GAP + text + trust + GAP;
    let mut lead = PADDING / 2.0;
    let mut compact = 0.0;
    let mut item = |w: f32| base += w + GAP;
    for (on, label, face, filled) in [
        (p.env, p.env.unwrap_or_default(), Face::Semibold, true),
        (p.local.then_some(""), "LOCAL", Face::Semibold, false),
        (p.admin.then_some(""), crate::admin::TAG, Face::Bold, true),
        (
            p.container,
            p.container.unwrap_or_default(),
            Face::Semibold,
            false,
        ),
        (p.locked, p.locked.unwrap_or_default(), Face::Semibold, true),
        // REC-001: never gives way, at any width.
        (
            p.recording.then_some(""),
            words::recording(),
            Face::Semibold,
            true,
        ),
    ] {
        if on.is_some() {
            let w = plate(m, label, face, filled);
            item(w);
            lead += w + GAP;
        }
    }
    if let Some(k) = p.kind {
        let w = m.width(k, Face::Ui, 12.0);
        item(w);
        compact += w + GAP;
    }
    if p.telnet {
        item(plate(m, "TELNET", Face::Semibold, true));
        item(m.width("\u{b7}", Face::Ui, size::UI_SECONDARY));
        item(m.width(words::unencrypted(), Face::Semibold, size::UI_SECONDARY));
    }
    for (l, short) in [
        (p.legacy, LEGACY_SHORT),
        (p.lan, LAN_SHORT),
        (p.agent, AGENT_SHORT),
    ] {
        if let Some(l) = l {
            let w = plate(m, l, Face::Semibold, true);
            item(w);
            compact += (w - plate(m, short, Face::Semibold, true)).max(0.0);
        }
    }
    let state = p
        .state
        .map_or(0.0, |s| plate(m, s, Face::Semibold, false) + GAP);
    let log = match p.log {
        None => 0.0,
        Some((false, _)) => plate(m, words::log(), Face::Semibold, false) + GAP,
        Some((true, locked)) => {
            let mut w = plate(m, words::log_failed(), Face::Semibold, true)
                + GAP
                + button(m, words::retry())
                + GAP
                + button(m, words::stop_logging())
                + GAP;
            if locked {
                w += m.width(words::input_locked(), Face::Semibold, size::UI_SECONDARY) + GAP;
            }
            w
        }
    };
    let serial = p.serial.map_or(0.0, |key| {
        BUTTON_PAD
            + BUTTON_ICON
            + BUTTON_GAP
            + m.width(words::send_break(), Face::Ui, BUTTON_TEXT)
            + BUTTON_GAP
            + m.width(key, Face::Ui, BUTTON_TEXT)
            + GAP
    });
    let saved = p.saved.map_or(0.0, |(label, key)| {
        BUTTON_PAD
            + BUTTON_ICON
            + BUTTON_GAP
            + m.width(&words::send_saved(label), Face::Ui, BUTTON_TEXT)
            + BUTTON_GAP
            + m.width(words::unencrypted(), Face::Ui, BUTTON_TEXT)
            + BUTTON_GAP
            + m.width(key, Face::Ui, BUTTON_TEXT)
            + GAP
    });
    let mut mi_why = 0.0;
    if let Some(mi) = p.mi {
        base += button(m, mi.word) + GAP;
        mi_why = mi.why.map_or(0.0, |w| {
            BUTTON_GAP + m.width(&mi_why_text(w), Face::Ui, BUTTON_TEXT)
        });
    }
    let note = p.note.map(|n| NoteWidths {
        long: m.width(n.long, Face::Ui, NOTE_TEXT),
        short: n.short.map(|s| m.width(s, Face::Ui, NOTE_TEXT)),
        key: m.width(n.key, Face::Ui, NOTE_TEXT),
    });
    Widths {
        base,
        text,
        user,
        via,
        account,
        account_floor,
        floor,
        lead,
        compact,
        trust,
        state,
        log,
        serial,
        saved,
        mi_why,
        note,
    }
}

/// The multi-input control's reason as drawn after its word.
pub(crate) fn mi_why_text(why: &str) -> String {
    format!("\u{b7} {why}")
}

/// The host's floor (B45 review M1, S4): an IPv4 address whole (a cut one reads as another address), else its first
/// label (a shell's or a port's first word) or [`FLOOR_CHARS`] characters, whichever is shorter, and never wider
/// than [`FLOOR_CHARS`] cells of the terminal font; with the ellipsis.
fn host_floor(m: &mut impl Measure, host: &str) -> f32 {
    let ellipsis = m.width("\u{2026}", Face::Mono, size::UI_SECONDARY);
    let v4 = host.split(':').next().unwrap_or(host);
    if v4.parse::<std::net::Ipv4Addr>().is_ok() {
        return m.width(v4, Face::Mono, size::UI_SECONDARY) + ellipsis;
    }
    // A host's first label; a local shell's or a serial port's first word.
    let first = host
        .split(|c: char| c == '.' || c.is_whitespace())
        .next()
        .unwrap_or(host);
    let chars = host
        .char_indices()
        .nth(FLOOR_CHARS)
        .map_or(host, |(i, _)| &host[..i]);
    // Wide characters (Han, kana, Hangul) take two cells each: the floor is never wider than twelve cells of the
    // terminal font, so a CJK host keeps about six characters, not twelve (B45 review S4).
    let cells = m.width(FLOOR_CELLS, Face::Mono, size::UI_SECONDARY);
    m.width(first, Face::Mono, size::UI_SECONDARY)
        .min(m.width(chars, Face::Mono, size::UI_SECONDARY))
        .min(cells)
        + ellipsis
}

// ---------- The fit ----------

/// How the note is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NoteForm {
    /// The whole note, on one line or wrapped onto two inside the strip.
    Long,
    /// The short form on the first line, the key on the second.
    Short,
    /// The key alone.
    Key,
    /// Not drawn: a note without a key once who and where give way; a key when the host would go below its floor.
    Hidden,
}

/// How who and where is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TextForm {
    /// Whole, never shrunk.
    Whole,
    /// Without "via jump".
    NoVia,
    /// Without "via jump" and "user@".
    NoUser,
    /// The host (or shell) cut with an ellipsis, never below its floor; the account (if any) whole.
    Cut,
    /// The account cut too.
    CutAll,
}

impl TextForm {
    pub(crate) fn user(self) -> bool {
        matches!(self, TextForm::Whole | TextForm::NoVia)
    }
    pub(crate) fn via(self) -> bool {
        self == TextForm::Whole
    }
    pub(crate) fn cut(self) -> bool {
        matches!(self, TextForm::Cut | TextForm::CutAll)
    }
}

/// What a strip shows at a width.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Fit {
    /// The split buttons.
    pub buttons: bool,
    pub close: bool,
    pub saved: bool,
    pub serial: bool,
    pub log: bool,
    pub state: bool,
    pub note: NoteForm,
    pub text: TextForm,
    /// The multi-input control's reason drawn.
    pub mi_why: bool,
    /// LEGACY and LAN in their short forms, the connection kind not drawn.
    pub compact: bool,
    /// The confidence word is drawn; else a mark in its place ([`Fit::trust_mark`]).
    pub trust: bool,
}

impl Fit {
    const ALL: Fit = Fit {
        buttons: true,
        close: true,
        saved: true,
        serial: true,
        log: true,
        state: true,
        note: NoteForm::Long,
        text: TextForm::Whole,
        mi_why: true,
        compact: false,
        trust: true,
    };

    /// Whether the confidence word's mark is drawn: not where a hidden note's mark says both.
    pub(crate) fn trust_mark(&self) -> bool {
        !self.trust && self.note != NoteForm::Hidden
    }

    /// Who and where as drawn in this form; a cut host counts nothing (it takes what is left, [`Fit::text_room`]).
    fn text_used(&self, w: &Widths) -> f32 {
        let on = |b: bool, x: f32| if b { x } else { 0.0 };
        if self.text.cut() {
            return 0.0;
        }
        w.text - on(!self.text.via(), w.via) - on(!self.text.user(), w.user)
    }

    /// What the chosen parts take.
    fn used(&self, w: &Widths) -> f32 {
        let on = |b: bool, x: f32| if b { x } else { 0.0 };
        let mark = on(self.trust_mark(), GAP + NOTE_MARK);
        w.base - w.text + self.text_used(w) - on(self.compact, w.compact) - on(!self.trust, w.trust)
            + mark
            + on(self.buttons, SPLIT_BUTTONS)
            + on(self.close, CLOSE_BUTTON)
            + on(self.saved, w.saved)
            + on(self.serial, w.serial)
            + on(self.log, w.log)
            + on(self.state, w.state)
            + on(self.mi_why, w.mi_why)
    }

    /// Whether everything chosen fits in `width`, the note in its form.
    fn fits(&self, width: f32, w: &Widths) -> bool {
        match self.text {
            TextForm::Cut => return self.text_room(width, w) >= w.floor + w.account,
            TextForm::CutAll => return self.text_room(width, w) >= w.floor + w.account_floor,
            _ => {}
        }
        let used = self.used(w);
        let Some(n) = w.note else {
            return used <= width;
        };
        // The note is one more item (one more gap) and takes the room left.
        let room = width - used - GAP;
        match self.note {
            NoteForm::Long => n.long <= room || n.long + NOTE_WRAP_SLACK <= 2.0 * room,
            NoteForm::Short => n.short.is_some_and(|s| s.max(n.key) <= room),
            NoteForm::Key => n.key <= room,
            NoteForm::Hidden => NOTE_MARK <= room,
        }
    }

    /// The width who and where is drawn in at `width`: as the form draws it, or once cut what the plates, the kind and
    /// the note leave it (host and account; the layout keeps the host at least at its floor).
    pub(crate) fn text_room(&self, width: f32, w: &Widths) -> f32 {
        if !self.text.cut() {
            return self.text_used(w);
        }
        let note = w.note.map_or(0.0, |n| match self.note {
            NoteForm::Long => GAP + n.long,
            NoteForm::Short => GAP + n.short.unwrap_or(n.long).max(n.key),
            NoteForm::Key => GAP + n.key,
            NoteForm::Hidden => GAP + NOTE_MARK,
        });
        (width - self.used(w) - note).clamp(0.0, w.text - w.via - w.user)
    }
}

/// The steps of the order in the module notes, from everything shown to the least.
fn steps(w: &Widths) -> impl Iterator<Item = Fit> + '_ {
    let short = w.note.is_some_and(|n| n.short.is_some());
    let key = w.note.is_some_and(|n| n.key > 0.0);
    let mut f = Fit::ALL;
    let mut out = vec![f];
    let mut step = |f: &mut Fit, change: fn(&mut Fit)| {
        change(f);
        out.push(*f);
    };
    if w.mi_why > 0.0 {
        step(&mut f, |f| f.mi_why = false);
    }
    if key {
        // For as long as a refused PROD paste says why, its words need the room (the pane menu has Close too).
        step(&mut f, |f| (f.buttons, f.close) = (false, false));
    } else {
        step(&mut f, |f| f.buttons = false);
    }
    if short {
        step(&mut f, |f| f.note = NoteForm::Short);
    }
    step(&mut f, |f| f.saved = false);
    step(&mut f, |f| f.serial = false);
    step(&mut f, |f| f.log = false);
    if key {
        step(&mut f, |f| f.note = NoteForm::Key);
    } else if w.note.is_some() {
        // A note without a key is a passing message: it goes before who and where give anything (review M3).
        step(&mut f, |f| f.note = NoteForm::Hidden);
    }
    if !key {
        step(&mut f, |f| f.close = false);
    }
    if w.via > 0.0 {
        step(&mut f, |f| f.text = TextForm::NoVia);
    }
    if w.user > 0.0 {
        step(&mut f, |f| f.text = TextForm::NoUser);
    }
    step(&mut f, |f| f.text = TextForm::Cut);
    if w.compact > 0.0 {
        step(&mut f, |f| f.compact = true);
    }
    if w.state > 0.0 {
        step(&mut f, |f| f.state = false);
    }
    if key {
        step(&mut f, |f| f.note = NoteForm::Hidden);
    }
    if w.account > 0.0 {
        step(&mut f, |f| f.text = TextForm::CutAll);
    }
    if w.trust > 0.0 {
        step(&mut f, |f| f.trust = false);
    }
    out.into_iter()
}

/// What the strip shows at `width`: the first step of the order that fits, else the last (the plates, the kind and
/// the note's key whole, the host text cut with an ellipsis in what they leave; a pane narrower than the plates
/// clips its right end).
pub(crate) fn fit(width: f32, w: &Widths) -> Fit {
    let mut last = Fit::ALL;
    for f in steps(w) {
        if f.fits(width, w) {
            return f;
        }
        last = f;
    }
    last
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A fixed-advance face, for tests of the order (not of any language): `per` px per character at 12 px.
    pub(crate) struct Fixed;

    impl Measure for Fixed {
        fn width(&mut self, text: &str, face: Face, size: f32) -> f32 {
            let per = match face {
                Face::Mono => 0.6,
                Face::Ui => 0.56,
                Face::Semibold | Face::Bold => 0.6,
            };
            if text.is_empty() {
                return 0.0;
            }
            (text.chars().count() as f32 * per * size).ceil() + 1.0
        }
    }

    fn prod_ssh<'a>(host: &'a str, note: Option<NoteText<'a>>) -> Parts<'a> {
        let (user, host) = host
            .split_once('@')
            .map_or((None, host), |(u, h)| (Some(&host[..=u.len()]), h));
        Parts {
            env: Some("PROD"),
            user,
            text: host,
            kind: Some("SSH"),
            note,
            ..Parts::default()
        }
    }

    const NOTE: NoteText<'static> = NoteText {
        long: "Mouse paste is off in PROD sessions: use\u{a0}Ctrl+Shift+V",
        short: Some("Mouse paste off in PROD:"),
        key: "use Ctrl+Shift+V",
    };

    /// SAFE-002: the plate counts like the environment's, so nothing else is squeezed out by it unseen.
    #[test]
    fn a_locked_pane_keeps_room_for_its_plate() {
        let open = measure(&mut Fixed, &prod_ssh("ops@db-01", None));
        let locked = measure(
            &mut Fixed,
            &Parts {
                locked: Some("LOCKED"),
                ..prod_ssh("ops@db-01", None)
            },
        );
        let w = plate(&mut Fixed, "LOCKED", Face::Semibold, true) + GAP;
        assert_eq!(locked.base - open.base, w);
        assert_eq!(locked.lead - open.lead, w);
    }

    /// REC-001: the mark of a pane that records is never cut and never squeezes anything out unseen.
    #[test]
    fn a_recording_pane_keeps_room_for_its_mark() {
        let quiet = measure(&mut Fixed, &prod_ssh("ops@db-01", None));
        let recording = measure(
            &mut Fixed,
            &Parts {
                recording: true,
                ..prod_ssh("ops@db-01", None)
            },
        );
        let w = plate(&mut Fixed, words::recording(), Face::Semibold, true) + GAP;
        assert_eq!(recording.base - quiet.base, w);
        assert_eq!(recording.lead - quiet.lead, w);
    }

    #[test]
    fn the_order_gives_way_from_the_buttons_to_the_note_key_and_the_host() {
        let w = measure(
            &mut Fixed,
            &Parts {
                state: None,
                log: Some((true, true)),
                saved: Some(("ops", "Ctrl+Shift+F8")),
                via: Some("  \u{b7}  via bastion-01"),
                ..prod_ssh("ops@db-01.dc2.example.net", Some(NOTE))
            },
        );
        let mut seen = Vec::new();
        for width in (100..2400).rev() {
            let f = fit(width as f32, &w);
            if seen.last() != Some(&f) {
                seen.push(f);
            }
        }
        // While a note with a key shows, the close button goes with the split buttons (issue #457).
        assert!(seen.iter().all(|f| f.close == f.buttons));
        let forms: Vec<(bool, NoteForm, bool, bool, TextForm, bool)> = seen
            .iter()
            .map(|f| (f.buttons, f.note, f.saved, f.log, f.text, f.compact))
            .collect();
        use {NoteForm as N, TextForm as T};
        assert_eq!(
            forms,
            [
                (true, N::Long, true, true, T::Whole, false),
                (false, N::Long, true, true, T::Whole, false),
                (false, N::Short, true, true, T::Whole, false),
                (false, N::Short, false, true, T::Whole, false),
                (false, N::Short, false, false, T::Whole, false),
                (false, N::Key, false, false, T::Whole, false),
                (false, N::Key, false, false, T::NoVia, false),
                (false, N::Key, false, false, T::NoUser, false),
                (false, N::Key, false, false, T::Cut, false),
                (false, N::Key, false, false, T::Cut, true),
                (false, N::Hidden, false, false, T::Cut, true),
            ]
        );
    }

    /// MULTI_HOST_SPLIT.md §3b: the multi-input control's reason goes first, before the pane buttons; its mark and
    /// word stay at every width (they are in the width that never goes), and an armed question has no reason.
    #[test]
    fn the_multi_input_reason_goes_first_and_the_control_never_goes() {
        let mi = MiText {
            word: "\u{25cb} Not receiving",
            why: Some("signing in"),
        };
        let w = measure(
            &mut Fixed,
            &Parts {
                mi: Some(mi),
                ..prod_ssh("ops@db-01.dc2.example.net", Some(NOTE))
            },
        );
        let bare = measure(
            &mut Fixed,
            &prod_ssh("ops@db-01.dc2.example.net", Some(NOTE)),
        );
        assert!(w.mi_why > 0.0);
        assert!(
            w.base > bare.base,
            "the control's word counts in the width that never goes"
        );
        let mut seen = Vec::new();
        for width in (100..2400).rev() {
            let f = fit(width as f32, &w);
            if seen.last() != Some(&f) {
                seen.push(f);
            }
        }
        assert!(seen[0].mi_why && seen[0].buttons);
        assert!(
            !seen[1].mi_why && seen[1].buttons,
            "the reason goes before the buttons"
        );
        assert!(seen[1..].iter().all(|f| !f.mi_why));
        let armed = measure(
            &mut Fixed,
            &Parts {
                mi: Some(MiText {
                    word: "Include db-01 (PROD)? Press again",
                    why: None,
                }),
                ..prod_ssh("ops@db-01.dc2.example.net", Some(NOTE))
            },
        );
        assert_eq!(armed.mi_why, 0.0);
    }

    /// B45 review M3: a note without a key ("Link address copied", "BREAK failed: …") goes before who and where give
    /// anything; then "via", "user@" and the host's end, in that order, and the host never below its floor.
    #[test]
    fn a_note_without_a_key_goes_before_the_host_gives_anything() {
        let note = NoteText {
            long: "BREAK failed: the port is closed",
            short: None,
            key: "",
        };
        let w = measure(
            &mut Fixed,
            &Parts {
                via: Some("  \u{b7}  via bastion-01"),
                ..prod_ssh("admin@fw-edge-01.dc2.example.net", Some(note))
            },
        );
        let mut seen = Vec::new();
        for width in (100..2400).rev() {
            let width = width as f32;
            let f = fit(width, &w);
            if f.text != TextForm::Whole {
                assert_eq!(f.note, NoteForm::Hidden, "{width}: {f:?}");
            }
            if f.text.cut() && f.fits(width, &w) {
                assert!(f.text_room(width, &w) >= w.floor, "{width}");
            }
            if seen.last() != Some(&(f.note, f.text, f.compact)) {
                seen.push((f.note, f.text, f.compact));
            }
        }
        use {NoteForm as N, TextForm as T};
        assert_eq!(
            seen[seen.len() - 5..],
            [
                (N::Hidden, T::Whole, false),
                (N::Hidden, T::NoVia, false),
                (N::Hidden, T::NoUser, false),
                (N::Hidden, T::Cut, false),
                (N::Hidden, T::Cut, true),
            ]
        );
    }

    /// TAB_LOOK_R1 M1: a strip without a confidence word means "host key verified", so the word stays, whole, at every
    /// width where the host's floor and it fit; its room is counted. Below that a mark stands for it: its own, or the
    /// one of a note that has no room either. Never nothing.
    #[test]
    fn the_confidence_word_never_goes_silently() {
        for word in [
            "  \u{b7}  reported",
            "  \u{b7}  connecting",
            "  \u{b7}  new host key",
        ] {
            let parts = |trust| Parts {
                trust,
                kind: None,
                legacy: Some("LEGACY IN USE"),
                lan: Some("LAN :8080"),
                via: Some("  \u{b7}  via bastion-01"),
                ..prod_ssh("ops@db-01.dc2.example.net", Some(NOTE))
            };
            let (with, without) = (
                measure(&mut Fixed, &parts(Some(word))),
                measure(&mut Fixed, &parts(None)),
            );
            let mono = Fixed.width(word, Face::Mono, size::UI_SECONDARY);
            assert_eq!(with.base, without.base + mono, "{word}: its room is kept");
            // The narrowest pane the host's floor still fits in: LEGACY and LAN are short by then, the word is whole.
            let least = (100..2400)
                .map(|x| x as f32)
                .find(|x| fit(*x, &with).trust)
                .expect("fits somewhere");
            let f = fit(least, &with);
            assert!(f.compact && f.text.cut(), "{word}: {f:?}");
            assert_eq!(f.note, NoteForm::Hidden, "{word}: a hint goes first");
            let room = f.text_room(least, &with);
            assert!(
                room >= with.floor && room < with.floor + 1.5,
                "{word}: {room}"
            );
            assert!((least as u32..2400).all(|x| fit(x as f32, &with).trust));
            for x in 100..least as u32 {
                let f = fit(x as f32, &with);
                assert!(
                    f.trust_mark() || f.note == NoteForm::Hidden,
                    "{word} at {x}"
                );
            }
            // Without a note the mark is its own, and its room is counted.
            let quiet = measure(
                &mut Fixed,
                &Parts {
                    note: None,
                    ..parts(Some(word))
                },
            );
            let marked = (100..2400)
                .map(|x| x as f32)
                .find(|x| fit(*x, &quiet).fits(*x, &quiet))
                .expect("fits somewhere");
            let f = fit(marked, &quiet);
            assert!(f.trust_mark(), "{word}: {f:?}");
            assert!(f.text_room(marked, &quiet) >= quiet.floor);
            assert!(marked < least, "the mark is narrower than the word");
        }
    }

    /// TAB_LOOK_R1 C2: DISCONNECTED outlasts "via", "user@" and the short forms; only the host's floor outranks it.
    #[test]
    fn disconnected_stays_after_the_user_is_gone() {
        let w = measure(
            &mut Fixed,
            &Parts {
                state: Some("DISCONNECTED"),
                kind: None,
                legacy: Some("LEGACY IN USE"),
                via: Some("  \u{b7}  via bastion-01"),
                ..prod_ssh("ops@db-01.dc2.example.net", None)
            },
        );
        let fits: Vec<Fit> = (100..2400).map(|x| fit(x as f32, &w)).collect();
        assert!(fits.iter().any(|f| f.state && f.text == TextForm::NoUser));
        assert!(fits.iter().any(|f| f.state && f.text.cut() && f.compact));
        assert!(
            fits.iter().all(|f| f.state || (f.text.cut() && f.compact)),
            "it goes last"
        );
    }

    /// B45 review M1: the floor names the host: its first label, an IP address whole, or 12 characters.
    #[test]
    fn the_host_s_floor_is_its_first_label_or_twelve_characters() {
        let floor = |h: &str| measure(&mut Fixed, &prod_ssh(h, None)).floor - 1.0;
        let mono = |t: &str| Fixed.width(t, Face::Mono, size::UI_SECONDARY);
        let e = mono("\u{2026}");
        assert_eq!(
            floor("ops@fw-edge-01.dc2.example.net"),
            mono("fw-edge-01") + e
        );
        assert_eq!(floor("10.20.30.40") + 1.0, mono("10.20.30.40"));
        assert_eq!(floor("192.168.100.200:2222"), mono("192.168.100.200") + e);
        assert_eq!(
            floor("a-very-long-first-label.example"),
            mono("a-very-long-") + e
        );
        assert_eq!(floor("db-01") + 1.0, mono("db-01"));
    }

    /// B45: the host text is the last to give way, cut with an ellipsis in what the plates, the kind and the note's
    /// key leave it, so a plate after it is never pushed out; an ADMIN shell's account goes after the shell or host.
    #[test]
    fn the_host_text_is_cut_last_and_the_account_after_the_shell() {
        let p = Parts {
            local: true,
            admin: true,
            text: "powershell on this PC",
            account: Some("  \u{b7}  as WIN10-1809\\Administrator"),
            ..Parts::default()
        };
        let w = measure(&mut Fixed, &p);
        assert!(w.account > 0.0 && w.text > w.account);
        let whole = (100..2000)
            .map(|x| x as f32)
            .find(|x| fit(*x, &w).text == TextForm::Whole)
            .expect("whole somewhere");
        // Just narrower: everything else has gone already, and the text takes all that is left.
        let f = fit(whole - 1.0, &w);
        assert_eq!(f.text, TextForm::Cut);
        assert!(!f.buttons);
        let room = f.text_room(whole - 1.0, &w);
        assert!(room < w.text && room >= w.text - 1.5, "{room}");
        // Narrower still: the account is cut too once the shell keeps less than its floor beside it.
        let plates = w.base - w.text;
        assert_eq!(
            fit(plates + w.account + w.floor + 1.0, &w).text,
            TextForm::Cut
        );
        assert_eq!(
            fit(plates + w.account + w.floor - 1.0, &w).text,
            TextForm::CutAll
        );
        // A plate after the text (LEGACY, LAN, a telnet warning) is counted in what never goes: the text makes room.
        let legacy = measure(
            &mut Fixed,
            &Parts {
                env: Some("PROD"),
                user: Some("admin@"),
                text: "fw-edge-01.dc2.example.net",
                kind: Some("SSH"),
                legacy: Some("LEGACY IN USE"),
                lan: Some("LAN :8080"),
                ..Parts::default()
            },
        );
        let x = legacy.base - legacy.text + legacy.floor + 40.0;
        let f = fit(x, &legacy);
        assert_eq!((f.text, f.compact), (TextForm::Cut, false));
        assert!((f.text_room(x, &legacy) - legacy.floor - 40.0).abs() < 0.01);
        // B45 review M2: below that, LEGACY and LAN take their short forms and the kind goes before the host goes
        // below its floor.
        let x = legacy.base - legacy.text + legacy.floor - 1.0;
        let f = fit(x, &legacy);
        assert_eq!((f.text, f.compact), (TextForm::Cut, true));
        assert!(f.text_room(x, &legacy) >= legacy.floor);
    }

    /// B45 review S4: hosts, users and accounts in Cyrillic and Han (a Russian Windows names its administrator
    /// "Администратор"): the floor is counted in characters, never bytes, and at every width the order holds: the
    /// host keeps its floor once cut, the account goes after it, and nothing panics on a multi-byte boundary.
    #[test]
    fn cyrillic_and_cjk_names_keep_the_order_and_the_floor() {
        let mono = |t: &str| Fixed.width(t, Face::Mono, size::UI_SECONDARY);
        let e = mono("\u{2026}");
        for (who, first) in [
            ("админ@сервер-бд-01.пример.рф", "сервер-бд-01"),
            ("管理员@数据库服务器一号.例子.中国", "数据库服务器一号"),
            ("оператор@очень-длинное-имя-узла.пример", "очень-длинно"),
            (
                "ops@一二三四五六七八九十一二三四五",
                "一二三四五六七八九十一二",
            ),
        ] {
            let w = measure(&mut Fixed, &prod_ssh(who, Some(NOTE)));
            assert_eq!(w.floor - 1.0, mono(first) + e, "{who}: the floor");
            let mut least = f32::MAX;
            for width in (100..2000).rev() {
                let width = width as f32;
                let f = fit(width, &w);
                if f.text.cut() && f.fits(width, &w) {
                    let room = f.text_room(width, &w);
                    assert!(room >= w.floor, "{who} at {width}: {room}");
                    least = least.min(room);
                }
            }
            assert!(least < f32::MAX, "{who}: cut somewhere");
        }
        // A local ADMIN shell on a Russian Windows: the account is cut only after the shell is at its floor.
        let account = format!("  \u{b7}  as {}", "ПК-БУХГАЛТЕРИЯ\\Администратор");
        let p = Parts {
            local: true,
            admin: true,
            text: "powershell on этот компьютер",
            account: Some(&account),
            ..Parts::default()
        };
        let w = measure(&mut Fixed, &p);
        let plates = w.base - w.text;
        assert_eq!(
            fit(plates + w.account + w.floor + 1.0, &w).text,
            TextForm::Cut
        );
        assert_eq!(
            fit(plates + w.account + w.floor - 1.0, &w).text,
            TextForm::CutAll
        );
    }

    /// Issue #457: five panes side by side in a 1440 px window (about 280 px each) had no close button.
    #[test]
    fn a_dense_split_keeps_its_close_buttons() {
        for (host, env) in [("root@db-01", None), ("ops@db-01", Some("PROD"))] {
            let w = measure(
                &mut Fixed,
                &Parts {
                    env,
                    ..prod_ssh(host, None)
                },
            );
            let f = fit(280.0, &w);
            assert!(f.close, "{host}: {f:?}");
            assert_eq!(f.text, TextForm::Whole, "{host}: who and where stay whole");
            // Narrower still, the split buttons go first and close stays until the host would have to give.
            let last = (100..280)
                .map(|x| fit(x as f32, &w))
                .find(|f| f.close)
                .expect("close fits");
            assert!(!last.buttons && last.text == TextForm::Whole, "{last:?}");
        }
    }

    #[test]
    fn without_a_note_only_what_does_not_fit_goes() {
        let w = measure(&mut Fixed, &prod_ssh("ops@db-01", None));
        assert_eq!(fit(2000.0, &w), Fit::ALL);
        let f = fit(w.base + 1.0, &w);
        assert!(!f.buttons && f.note == NoteForm::Long);
        // Narrower than the plate and the host's floor: nothing more to give; they are drawn and clipped, never
        // dropped.
        assert_eq!(fit(10.0, &w), fit(w.lead + w.floor - 1.0, &w));
    }

    /// Measures with the platform's own text system: real fonts (the app's JetBrains Mono added as the app adds it),
    /// real shaping and fallback. Widths at `scale` × the size, in logical px (what the interface size does).
    #[cfg(target_os = "macos")]
    struct Real {
        ts: std::sync::Arc<dyn gpui::PlatformTextSystem>,
        ids: HashMap<Face, gpui::FontId>,
        scale: f32,
    }

    #[cfg(target_os = "macos")]
    impl Measure for Real {
        fn width(&mut self, text: &str, face: Face, size: f32) -> f32 {
            let ts = &self.ts;
            let id = *self
                .ids
                .entry(face)
                .or_insert_with(|| ts.font_id(&font(face)).expect("the font resolves"));
            let line = self.ts.layout_line(
                text,
                gpui::px(size * self.scale),
                &[gpui::FontRun {
                    len: text.len(),
                    font_id: id,
                }],
            );
            f32::from(line.width) / self.scale
        }
    }

    /// The pane width a strip needs to show its note whole in some form other than the key alone.
    #[cfg(target_os = "macos")]
    fn needs(m: &mut Real, p: &Parts<'_>) -> f32 {
        let w = measure(m, p);
        (100..4000)
            .map(|w| w as f32)
            .find(|x| !matches!(fit(*x, &w).note, NoteForm::Key | NoteForm::Hidden))
            .expect("fits somewhere")
    }

    /// B45 (QA, Windows 10 at 1024 × 768): the pane a 1024 px window leaves the terminal, in OS px.
    #[cfg(target_os = "macos")]
    const NARROW_PANE: f32 = 700.0;

    /// B45: every strip kind (an ADMIN shell with its account; PROD SSH with LEGACY, LAN and the paste note; PROD
    /// Telnet with its saved-password button; a PROD serial console with BREAK, a failed log and the Ctrl+C/V note), in
    /// every shipped language and the pseudo-locale, in a [`NARROW_PANE`] at 100 %, 125 %, 150 % and 200 % interface
    /// size, shaped by the platform's real text system: everything chosen fits, the host keeps at least its floor and
    /// the note's key stays up to 125 %; an ADMIN shell's account stays whole up to 125 %. In a 200 px and a 160 px
    /// pane (the splits' minimum, B45 review M5) the leading plates and the host's floor always fit (but for a local
    /// ADMIN shell at 160 px, where LOCAL ADMIN says where), and the host is cut only after the note's key.
    #[cfg(target_os = "macos")]
    #[test]
    fn every_plate_stays_whole_in_a_narrow_pane_at_every_interface_size() {
        let ts: std::sync::Arc<dyn gpui::PlatformTextSystem> =
            std::sync::Arc::new(gpui_apple::AppleTextSystem::new());
        ts.add_fonts(crate::assets::fonts())
            .expect("the app's fonts");
        let mut langs: Vec<myxterm_l10n::Lang> = myxterm_l10n::Lang::SHIPPED.to_vec();
        langs.push(myxterm_l10n::Lang::Pseudo);
        let mut least = (f32::MAX, String::new());
        let mut hidden = Vec::new();
        let mut clipped = Vec::new();
        for scale in [1.0, 1.25, 1.5, 2.0] {
            let mut m = Real {
                ts: ts.clone(),
                ids: HashMap::new(),
                scale,
            };
            for lang in &langs {
                // As the strip of an elevated PowerShell on Windows shows it (the strip's words are drawn in the
                // pane's language; the account is the longest a Windows 10 QA box showed).
                let (paste, ctrl, local_text, account, account_ru) =
                    myxterm_l10n::with_lang(*lang, || {
                        myxterm_l10n::modal(|| {
                            (
                                crate::terminal_view::prod_paste_note(false),
                                crate::terminal_view::prod_ctrl_note(true),
                                format!(
                                    "powershell · {}",
                                    myxterm_l10n::tr!(ctx = "this machine", "this PC")
                                ),
                                crate::terminal_view::admin_account("WIN10-1809\\Administrator"),
                                crate::terminal_view::admin_account("WIN10-1809\\Администратор"),
                            )
                        })
                        .text
                    });
                let (paste_long, ctrl_long) = (paste.display(), ctrl.display());
                let paste_note = Some(NoteText {
                    long: &paste_long,
                    short: paste.short.as_deref(),
                    key: paste.parts().1,
                });
                let ctrl_note = Some(NoteText {
                    long: &ctrl_long,
                    short: ctrl.short.as_deref(),
                    key: ctrl.parts().1,
                });
                for (kind, p) in [
                    (
                        "admin",
                        Parts {
                            local: true,
                            admin: true,
                            text: &local_text,
                            account: Some(&account),
                            ..Parts::default()
                        },
                    ),
                    (
                        "ssh",
                        Parts {
                            env: Some("PROD"),
                            user: Some("admin@"),
                            text: "fw-edge-01.dc2.example.net",
                            via: Some("  \u{b7}  via bastion-01.dc2"),
                            kind: Some("SSH"),
                            legacy: Some("LEGACY IN USE"),
                            lan: Some("LAN :8080"),
                            agent: Some("AGENT 12"),
                            note: paste_note,
                            ..Parts::default()
                        },
                    ),
                    (
                        "telnet",
                        Parts {
                            env: Some("PROD"),
                            text: "core-sw-01.dc2.example.net:2323",
                            telnet: true,
                            saved: Some(("console", "Ctrl+Shift+F8")),
                            note: paste_note,
                            ..Parts::default()
                        },
                    ),
                    (
                        "serial",
                        Parts {
                            env: Some("PROD"),
                            text: "/dev/ttyUSB0  9600 8N1",
                            kind: Some("SERIAL"),
                            serial: Some("Ctrl+Shift+F9"),
                            saved: Some(("console", "Ctrl+Shift+F8")),
                            log: Some((true, true)),
                            state: None,
                            note: ctrl_note,
                            ..Parts::default()
                        },
                    ),
                    // B45 review S4: Cyrillic and Han hosts, users and accounts, shaped with the real fallback fonts.
                    (
                        "ssh-cyrillic",
                        Parts {
                            env: Some("PROD"),
                            user: Some("администратор@"),
                            text: "сервер-бд-01.филиал.пример.рф",
                            kind: Some("SSH"),
                            legacy: Some("LEGACY IN USE"),
                            note: paste_note,
                            ..Parts::default()
                        },
                    ),
                    (
                        "ssh-han",
                        Parts {
                            env: Some("PROD"),
                            user: Some("管理员@"),
                            text: "数据库服务器一号.分公司.例子.中国",
                            kind: Some("SSH"),
                            note: paste_note,
                            ..Parts::default()
                        },
                    ),
                    (
                        "admin-cyrillic",
                        Parts {
                            local: true,
                            admin: true,
                            text: &local_text,
                            account: Some(&account_ru),
                            ..Parts::default()
                        },
                    ),
                ] {
                    let w = measure(&mut m, &p);
                    // The 160 px (the splits' minimum) and 200 px panes are logical px: the same at every size.
                    let panes: &[f32] = if scale == 1.0 {
                        &[NARROW_PANE, 200.0, 160.0]
                    } else {
                        &[NARROW_PANE / scale]
                    };
                    for &width in panes {
                        let f = fit(width, &w);
                        let room = f.text_room(width, &w);
                        let what = format!("{lang:?} {kind} {scale}x in {width} px: {f:?}");
                        // The host's floor always shows: the leading plates and the floor fit even the splits'
                        // 160 px minimum (the layout holds the host at its floor; what follows it may clip).
                        // A local ADMIN shell in a 160 px split is the exception: LOCAL and ADMIN say where, and
                        // its shell name is held at its floor while the account clips at the right end.
                        if !(kind.starts_with("admin") && width < 200.0) {
                            assert!(w.lead + w.floor <= width, "{what}: the host's floor");
                        }
                        assert!(
                            w.note.is_none()
                                || matches!(f.note, NoteForm::Key | NoteForm::Hidden)
                                || !f.text.cut(),
                            "{what}: the host is cut only after the note is down to its key"
                        );
                        if width == NARROW_PANE / scale {
                            // QA's pane: everything chosen fits, every plate and the kind whole (compact only if
                            // needed), and the host keeps at least its floor.
                            assert!(f.fits(width, &w), "{what}: clipped");
                            assert!(room >= w.floor.min(room.max(w.floor)), "{what}");
                            if scale <= 1.25 {
                                assert_ne!(f.note, NoteForm::Hidden, "{what}: the note's key");
                            }
                            if kind.starts_with("admin") && scale <= 1.25 {
                                assert_ne!(f.text, TextForm::CutAll, "{what}: the account");
                            }
                        } else if !f.fits(width, &w) {
                            clipped.push(format!("{kind} in {width} px"));
                        }
                        if f.note == NoteForm::Hidden {
                            hidden.push(what.clone());
                        }
                        if f.text.cut() && f.fits(width, &w) && room < least.0 {
                            least = (room, what);
                        }
                    }
                }
            }
        }
        eprintln!("least host room once cut: {} px for {}", least.0, least.1);
        clipped.sort();
        clipped.dedup();
        eprintln!("clip at their right end, the host at its floor: {clipped:?}");
        eprintln!(
            "the note's key gives way in {} strips: {hidden:#?}",
            hidden.len()
        );
    }

    /// The pane width in which every language's PROD note must show whole (long, or short over its key), for each
    /// strip that can carry one. APP-111 review M6.4: a translation that needs more fails here. Measured on macOS
    /// 2026-12-17: English needs at most 531 px (a PROD Telnet strip, "use Ctrl+Shift+V"), the pseudo-locale 561.
    #[cfg(target_os = "macos")]
    const NOTE_PANE: f32 = 600.0;

    /// Review M6.4 (macOS: the platform text system there is CoreText, made here without the Mac platform, which
    /// needs the main thread; the Windows and Linux shapers are not measured by this test): every shipped language and the pseudo-locale, every strip kind that shows a PROD note (SSH,
    /// Telnet, serial with its buttons), the paste and Ctrl+C/V notes on both platforms' keys, at 100 %, 125 %, 150 %
    /// and 200 % interface size, shaped by the platform's real text system: the note fits whole in [`NOTE_PANE`]. A draft
    /// translation is measured too (it shows once reviewed). Below that width the note keeps its key, whole; the
    /// plate and host never give way at any width (they are not in the fit at all).
    #[cfg(target_os = "macos")]
    #[test]
    fn every_language_s_prod_note_fits_whole_with_real_shaping() {
        let ts: std::sync::Arc<dyn gpui::PlatformTextSystem> =
            std::sync::Arc::new(gpui_apple::AppleTextSystem::new());
        ts.add_fonts(crate::assets::fonts())
            .expect("the app's fonts");
        let mut langs: Vec<myxterm_l10n::Lang> = myxterm_l10n::Lang::SHIPPED.to_vec();
        langs.push(myxterm_l10n::Lang::Pseudo);
        let mut worst = (0.0_f32, String::new());
        for scale in [1.0, 1.25, 1.5, 2.0] {
            let mut m = Real {
                ts: ts.clone(),
                ids: HashMap::new(),
                scale,
            };
            for lang in &langs {
                let notes = myxterm_l10n::with_lang(*lang, || {
                    myxterm_l10n::modal(|| {
                        let mut v = Vec::new();
                        for mac in [false, true] {
                            v.push(crate::terminal_view::prod_paste_note(mac));
                        }
                        for paste in [false, true] {
                            v.push(crate::terminal_view::prod_ctrl_note(paste));
                        }
                        v
                    })
                    .text
                });
                for n in &notes {
                    let long = n.display();
                    let note = Some(NoteText {
                        long: &long,
                        short: n.short.as_deref(),
                        key: n.parts().1,
                    });
                    for (kind, p) in [
                        (
                            "ssh",
                            Parts {
                                env: Some("PROD"),
                                user: Some("admin@"),
                                text: "fw-edge-01.dc2",
                                kind: Some("SSH"),
                                note,
                                ..Parts::default()
                            },
                        ),
                        (
                            "telnet",
                            Parts {
                                env: Some("PROD"),
                                text: "core-sw-01.dc2:2323",
                                telnet: true,
                                note,
                                ..Parts::default()
                            },
                        ),
                        (
                            "serial",
                            Parts {
                                env: Some("PROD"),
                                text: "/dev/ttyUSB0  9600 8N1",
                                kind: Some("SERIAL"),
                                serial: Some("Ctrl+Shift+F9"),
                                saved: Some(("console", "Ctrl+Shift+F8")),
                                note,
                                ..Parts::default()
                            },
                        ),
                    ] {
                        let w = needs(&mut m, &p);
                        let what = format!("{lang:?} {kind} {scale}x {:?}", n.text);
                        assert!(w <= NOTE_PANE, "{what}: needs {w} px");
                        // At the splits' minimum pane width: the key alone, or nothing once the host is down to its
                        // least; never cut by the fit's own choice.
                        assert!(
                            matches!(
                                fit(160.0, &measure(&mut m, &p)).note,
                                NoteForm::Key | NoteForm::Hidden
                            ),
                            "{what}"
                        );
                        if w > worst.0 {
                            worst = (w, what);
                        }
                    }
                }
            }
        }
        eprintln!("widest: {} px for {}", worst.0, worst.1);
    }

    #[test]
    fn a_note_is_never_cut_while_a_form_of_it_fits() {
        let w = measure(
            &mut Fixed,
            &prod_ssh("admin@fw-edge-01.dc2.example.net", Some(NOTE)),
        );
        let n = w.note.expect("note");
        for width in 200..1600 {
            let width = width as f32;
            let f = fit(width, &w);
            let room = width - f.used(&w) - GAP;
            match f.note {
                NoteForm::Long => assert!(n.long + NOTE_WRAP_SLACK <= 2.0 * room || n.long <= room),
                NoteForm::Short => assert!(n.short.expect("short").max(n.key) <= room),
                // The last steps: the key alone, or nothing once the host is down to its least.
                NoteForm::Key | NoteForm::Hidden => {}
            }
        }
    }
}
