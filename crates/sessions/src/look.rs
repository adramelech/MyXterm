//! How a saved session or folder looks, never how it connects (issues #330, #343; review FABLE_TINT_ICONS_2026-12-19
//! B-S10): one table per session, `[session.look]`, and per folder record, `[folder.look]`, written only when
//! something in it is set.
//!
//! Every other table of the sessions file refuses a field it doesn't know, so an older MyXterm never drops data it
//! can't read. That also made every cosmetic field a reason for an older build to refuse the whole file. This table
//! is the exception, bounded: keys this build doesn't know (from a newer MyXterm) are kept exactly as read and written
//! back, as long as there are at most [`MAX_OTHER`] of them, each a short name holding a string (at most
//! [`MAX_VALUE`] bytes), a boolean or an integer. Anything else refuses the file, as before.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Most keys this build doesn't know, kept per table.
pub const MAX_OTHER: usize = 16;
/// Longest key name, in bytes.
pub const MAX_KEY: usize = 32;
/// Longest string value, in bytes.
pub const MAX_VALUE: usize = 256;

/// A value of a key this build doesn't know.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Kept {
    Bool(bool),
    Int(i64),
    Text(String),
}

/// `[session.look]` / `[folder.look]`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Default, Serialize, Deserialize)]
#[serde(try_from = "LookFile", into = "LookFile")]
pub struct Look {
    /// "Background tint" (issue #330): `Some("none")` = never tint this session's terminal. Absent = follow the
    /// environment. Any other value (from a newer MyXterm, or a hand edit) is kept as written and read as absent.
    pub tint: Option<String>,
    /// The icon id (issue #343): one of [`crate::icon::SessionIcon`] on a session, [`crate::icon::FolderIcon`] on a
    /// folder, or on both an own picture ([`crate::icon::OwnIcon`]). Absent = the default glyph. Any other value (a
    /// newer MyXterm's icon, a hand edit) is kept as written and shows the default glyph; it is never used as a path or
    /// a name.
    pub icon: Option<String>,
    /// Keys from a newer MyXterm, kept as read.
    pub other: BTreeMap<String, Kept>,
}

/// Keys of a folder's look since 1.0.0 (issue #448), held in [`Look::other`]: 0.1.5 keeps them as read, so a file
/// arranged here loses nothing there.
const ORDER: &str = "order";
const HEADING: &str = "heading";
/// Which note of `runbooks.toml` is this folder's (AUTO-106). It goes with the folder when that is renamed or moved.
const RUNBOOK: &str = "runbook";
/// Longest folder heading, in characters (so always within [`MAX_VALUE`]).
pub const MAX_HEADING: usize = 64;

/// Keys of a session's look since 1.0.0 (issue #442), held in [`Look::other`] for the same reason: `"#RRGGBB"`.
const BACKGROUND: &str = "background";
const CURSOR: &str = "cursor";

/// A colour as this table and the session editor write it: `#RRGGBB`, the `#` optional.
pub fn parse_colour(text: &str) -> Option<u32> {
    let t = text.trim();
    let t = t.strip_prefix('#').unwrap_or(t);
    (t.len() == 6 && t.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| u32::from_str_radix(t, 16).ok())
        .flatten()
}

/// The word [`Look::tint`] holds for "None".
pub const TINT_NONE: &str = "none";

impl Look {
    pub fn is_empty(&self) -> bool {
        self.tint.is_none() && self.icon.is_none() && self.other.is_empty()
    }

    /// "Background tint: None" is set.
    pub fn tint_off(&self) -> bool {
        self.tint.as_deref() == Some(TINT_NONE)
    }

    /// Sets or clears "Background tint: None"; a word this build doesn't know is replaced only when `off` changes
    /// what it means.
    pub fn set_tint_off(&mut self, off: bool) {
        if off {
            self.tint = Some(TINT_NONE.into());
        } else if self.tint_off() {
            self.tint = None;
        }
    }

    /// The session's own colour for the background tint (issue #442). A value that isn't a colour reads as absent.
    pub fn background(&self) -> Option<u32> {
        self.rgb(BACKGROUND)
    }

    pub fn set_background(&mut self, rgb: Option<u32>) {
        self.set_rgb(BACKGROUND, rgb);
    }

    /// The session's own cursor colour (issue #442).
    pub fn cursor(&self) -> Option<u32> {
        self.rgb(CURSOR)
    }

    pub fn set_cursor(&mut self, rgb: Option<u32>) {
        self.set_rgb(CURSOR, rgb);
    }

    fn rgb(&self, key: &str) -> Option<u32> {
        match self.other.get(key) {
            Some(Kept::Text(t)) => parse_colour(t),
            _ => None,
        }
    }

    /// Writes only a change of meaning: a value this build can't read stays until a colour replaces it.
    fn set_rgb(&mut self, key: &str, rgb: Option<u32>) {
        if self.rgb(key) != rgb {
            self.set(key, rgb.map(|v| Kept::Text(format!("#{v:06X}"))));
        }
    }

    /// This session's icon, if it is one this build draws.
    pub fn session_icon(&self) -> Option<crate::icon::SessionIcon> {
        self.icon
            .as_deref()
            .and_then(crate::icon::SessionIcon::parse)
    }

    /// This folder's icon, if it is one this build draws.
    pub fn folder_icon(&self) -> Option<crate::icon::FolderIcon> {
        self.icon
            .as_deref()
            .and_then(crate::icon::FolderIcon::parse)
    }

    /// The folder's place among its sibling folders when they are arranged by hand (issue #448). A value that isn't a
    /// place reads as absent.
    pub fn order(&self) -> Option<u32> {
        match self.other.get(ORDER) {
            Some(Kept::Int(n)) => u32::try_from(*n).ok(),
            _ => None,
        }
    }

    pub fn set_order(&mut self, at: Option<u32>) {
        self.set(ORDER, at.map(|n| Kept::Int(n.into())));
    }

    /// The heading shown above the folder (issue #448). One that couldn't have been typed reads as absent.
    pub fn heading(&self) -> Option<&str> {
        match self.other.get(HEADING) {
            Some(Kept::Text(t)) if valid_heading(t).is_ok_and(|v| v == *t) => Some(t),
            _ => None,
        }
    }

    /// `text` as [`valid_heading`] returned it.
    pub fn set_heading(&mut self, text: Option<String>) {
        self.set(HEADING, text.map(Kept::Text));
    }

    /// The id of the folder's runbook (AUTO-106). Only one as they are made: another would be a session's note, or
    /// another folder's.
    pub fn runbook(&self) -> Option<&str> {
        match self.other.get(RUNBOOK) {
            Some(Kept::Text(t)) if runbook_id(t) => Some(t),
            _ => None,
        }
    }

    pub(crate) fn set_runbook(&mut self, id: Option<String>) {
        self.set(RUNBOOK, id.map(Kept::Text));
    }

    fn set(&mut self, key: &str, value: Option<Kept>) {
        match value {
            Some(v) => {
                self.other.insert(key.into(), v);
            }
            None => {
                self.other.remove(key);
            }
        }
    }

    /// Three-way merge, key by key: what this window changed since `base` wins, everything else is `theirs`. An icon
    /// set in one window and a place or heading set in another are both kept (review SIDEBAR_448 M2).
    pub fn merge(base: &Look, ours: &Look, theirs: &Look) -> Look {
        fn pick<T: Clone + PartialEq>(base: &T, ours: &T, theirs: &T) -> T {
            if ours == base { theirs } else { ours }.clone()
        }
        let keys: std::collections::BTreeSet<&String> =
            ours.other.keys().chain(theirs.other.keys()).collect();
        let other: BTreeMap<String, Kept> = keys
            .into_iter()
            .filter_map(|k| {
                let v = pick(&base.other.get(k), &ours.other.get(k), &theirs.other.get(k));
                v.map(|v| (k.clone(), v.clone()))
            })
            .collect();
        Look {
            tint: pick(&base.tint, &ours.tint, &theirs.tint),
            icon: pick(&base.icon, &ours.icon, &theirs.icon),
            // Never more keys than a file may hold: that would lock the user out of it.
            other: if unknown(&other) > MAX_OTHER {
                theirs.other.clone()
            } else {
                other
            },
        }
    }

    /// The user's own picture, on a session or a folder.
    pub fn own_icon(&self) -> Option<crate::icon::OwnIcon> {
        self.icon.as_deref().and_then(crate::icon::OwnIcon::parse)
    }

    /// Sets the icon id (`None` = the default glyph).
    pub fn set_icon(&mut self, id: Option<&str>) {
        self.icon = id.map(str::to_string);
    }
}

/// A folder heading, trimmed; or why it is refused.
pub fn valid_heading(text: &str) -> Result<String, String> {
    let t = text.trim();
    if t.is_empty() {
        return Err("A heading needs some text.".into());
    }
    if t.chars().count() > MAX_HEADING {
        return Err(format!("Headings are at most {MAX_HEADING} characters."));
    }
    if t.chars()
        .any(|c| c.is_control() || crate::workspaces::is_bidi_control(c))
    {
        return Err("Headings can't contain control characters.".into());
    }
    Ok(t.to_string())
}

#[derive(Serialize, Deserialize)]
struct LookFile {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    icon: Option<String>,
    #[serde(flatten)]
    other: BTreeMap<String, Kept>,
}

/// How many of the keys this build doesn't know.
fn unknown(other: &BTreeMap<String, Kept>) -> usize {
    other
        .keys()
        .filter(|k| ![ORDER, HEADING, RUNBOOK].contains(&k.as_str()))
        .count()
}

/// A short word: ASCII letters, digits, `-` and `_`, 1 to [`MAX_KEY`] bytes.
fn runbook_id(s: &str) -> bool {
    let hex = |b: u8| b.is_ascii_digit() || (b'a'..=b'f').contains(&b);
    (s.strip_prefix("f-")).is_some_and(|h| h.len() == 16 && h.bytes().all(hex))
}

fn short_word(s: &str) -> bool {
    (1..=MAX_KEY).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

impl TryFrom<LookFile> for Look {
    type Error = String;

    fn try_from(f: LookFile) -> Result<Look, String> {
        if unknown(&f.other) > MAX_OTHER {
            return Err(format!(
                "look: more than {MAX_OTHER} settings this MyXterm doesn't know"
            ));
        }
        for (k, v) in &f.other {
            if !short_word(k) {
                return Err(format!("look: `{}` isn't a setting name", k.escape_debug()));
            }
            if let Kept::Text(t) = v
                && t.len() > MAX_VALUE
            {
                return Err(format!("look: `{k}` is longer than {MAX_VALUE} bytes"));
            }
        }
        // A value this build can't use is kept and ignored (it reads as absent), never refused: a hand edit must not
        // lock the user out of every saved session. Bounded like any kept value.
        if f.tint.as_ref().is_some_and(|t| t.len() > MAX_VALUE) {
            return Err(format!("look: tint is longer than {MAX_VALUE} bytes"));
        }
        if f.icon.as_ref().is_some_and(|t| t.len() > MAX_VALUE) {
            return Err(format!("look: icon is longer than {MAX_VALUE} bytes"));
        }
        Ok(Look {
            tint: f.tint,
            icon: f.icon,
            other: f.other,
        })
    }
}

impl From<Look> for LookFile {
    fn from(l: Look) -> LookFile {
        LookFile {
            tint: l.tint,
            icon: l.icon,
            other: l.other,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, Serialize, Deserialize, PartialEq)]
    struct Holder {
        #[serde(default, skip_serializing_if = "Look::is_empty")]
        look: Look,
    }

    #[test]
    fn an_empty_look_is_not_written() {
        let text = toml::to_string(&Holder {
            look: Look::default(),
        })
        .expect("write");
        assert!(!text.contains("look"), "{text}");
        let back: Holder = toml::from_str("").expect("read");
        assert!(back.look.is_empty());
    }

    /// AUTO-106: a shared folder must not show, or write into, the note of a session or of another folder.
    #[test]
    fn only_a_folders_own_runbook_id_counts() {
        let read = |id: &str| {
            let mut l = Look::default();
            l.set_runbook(Some(id.into()));
            l.runbook().map(str::to_owned)
        };
        let good = "f-0123456789abcdef";
        assert_eq!(read(good).as_deref(), Some(good));
        for bad in [
            "",
            "f-",
            "f-1",
            "s-0123456789abcdef",
            "0123456789abcdef",
            "f-0123456789ABCDEF",
            "f-0123456789abcdeg",
            "f-0123456789abcdef0",
        ] {
            assert_eq!(read(bad), None, "{bad}");
        }
    }

    #[test]
    fn looks_merge_key_by_key() {
        let look = |icon: Option<&str>, order: Option<u32>, heading: Option<&str>| {
            let mut l = Look::default();
            l.set_icon(icon);
            l.set_order(order);
            l.set_heading(heading.map(str::to_string));
            l
        };
        let none = Look::default();
        let m = |b: &Look, o: &Look, t: &Look| Look::merge(b, o, t);
        let (icon, place) = (look(Some("dc"), None, None), look(None, Some(1), None));
        let both = look(Some("dc"), Some(1), None);
        assert_eq!(m(&none, &place, &icon), both);
        assert_eq!(m(&none, &icon, &place), both);
        // Cleared here, changed there; and the same key changed on both sides: this window's.
        assert_eq!(m(&both, &icon, &look(Some("lab"), Some(1), None)), {
            look(Some("lab"), None, None)
        });
        assert_eq!(
            m(
                &both,
                &look(None, Some(4), None),
                &look(Some("lab"), Some(9), None)
            ),
            { look(None, Some(4), None) }
        );
        // Too many keys of newer versions together: theirs, never a file that can't be read back.
        let many = |c: char| Look {
            other: (0..MAX_OTHER)
                .map(|i| (format!("{c}{i}"), Kept::Bool(true)))
                .collect(),
            ..Look::default()
        };
        assert_eq!(m(&none, &many('a'), &many('b')), many('b'));
    }

    #[test]
    fn tint_none_round_trips_and_clears() {
        let mut l = Look::default();
        l.set_tint_off(true);
        assert!(l.tint_off());
        let text = toml::to_string(&Holder { look: l.clone() }).expect("write");
        assert!(text.contains("tint = \"none\""), "{text}");
        let back: Holder = toml::from_str(&text).expect("read");
        assert_eq!(back.look, l);
        l.set_tint_off(false);
        assert!(l.is_empty());
    }

    /// A newer build's keys are kept as read, and a tint word this build doesn't know reads as "follow".
    #[test]
    fn newer_keys_are_kept_and_written_back() {
        let text = "[look]\ntint = \"blue\"\nshape = \"round\"\nbadge = true\nrank = 3\n";
        let h: Holder = toml::from_str(text).expect("read");
        assert!(!h.look.tint_off());
        assert_eq!(h.look.tint.as_deref(), Some("blue"));
        assert_eq!(h.look.other.get("shape"), Some(&Kept::Text("round".into())));
        assert_eq!(h.look.other.get("badge"), Some(&Kept::Bool(true)));
        assert_eq!(h.look.other.get("rank"), Some(&Kept::Int(3)));
        let back: Holder = toml::from_str(&toml::to_string(&h).expect("write")).expect("again");
        assert_eq!(back, h);
        // Turning the tint off and on again forgets the unknown word only when the meaning changes.
        let mut l = h.look.clone();
        l.set_tint_off(false);
        assert_eq!(l.tint.as_deref(), Some("blue"));
    }

    #[test]
    fn unbounded_or_odd_tables_are_refused() {
        let many: String = (0..=MAX_OTHER).map(|i| format!("k{i} = 1\n")).collect();
        assert!(toml::from_str::<Holder>(&format!("[look]\n{many}")).is_err());
        let long = "x".repeat(MAX_VALUE + 1);
        assert!(toml::from_str::<Holder>(&format!("[look]\nk = \"{long}\"\n")).is_err());
        for bad in [
            "[look]\nk = 1.5\n",
            "[look]\nk = [1]\n",
            "[look.k]\nx = 1\n",
            "[look]\n\"../x\" = 1\n",
        ] {
            assert!(toml::from_str::<Holder>(bad).is_err(), "{bad}");
        }
        assert!(toml::from_str::<Holder>(&format!("[look]\ntint = \"{long}\"\n")).is_err());
        assert!(toml::from_str::<Holder>(&format!("[look]\nicon = \"{long}\"\n")).is_err());
    }

    /// Acceptance check 7 (FABLE_TINT_ICONS B-M3): an unknown or hostile icon value loads, shows the default glyph
    /// (no icon of this build), and is written back byte for byte.
    #[test]
    fn odd_icon_values_are_kept_and_draw_the_default() {
        let near_limit = "a".repeat(MAX_VALUE);
        for odd in [
            "../../etc/passwd",
            "",
            "Router",
            "router ",
            "icons/router",
            "\\u0007bell\\u001b[31m",
            "satellite",
            near_limit.as_str(),
        ] {
            let text = format!("[look]\nicon = \"{odd}\"\n");
            let h: Holder = toml::from_str(&text).expect("kept");
            assert_eq!(h.look.session_icon(), None, "{odd:?}");
            assert_eq!(h.look.folder_icon(), None, "{odd:?}");
            assert!(!h.look.is_empty());
            let back: Holder = toml::from_str(&toml::to_string(&h).expect("write")).expect("again");
            assert_eq!(back, h);
        }
        let h: Holder = toml::from_str("[look]\nicon = \"router\"\n").expect("read");
        assert_eq!(
            h.look.session_icon(),
            Some(crate::icon::SessionIcon::Router)
        );
        assert_eq!(h.look.folder_icon(), None);
    }

    /// A value this build can't use is kept byte for byte and ignored, not refused (one hand edit must not lock the
    /// user out of every saved session).
    #[test]
    fn odd_tint_values_are_kept_and_ignored() {
        for odd in ["../../etc", "", "NONE", "\\u0007bell"] {
            let text = format!("[look]\ntint = \"{odd}\"\n");
            let h: Holder = toml::from_str(&text).expect("kept");
            assert!(!h.look.tint_off(), "{odd:?}");
            let back: Holder = toml::from_str(&toml::to_string(&h).expect("write")).expect("again");
            assert_eq!(back, h);
        }
    }
}
