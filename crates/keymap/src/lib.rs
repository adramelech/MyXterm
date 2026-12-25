//! Changed keyboard shortcuts (APP-009): a [`Chord`], the ones an app may not take ([`refused`]), and the user's changes
//! to the app's table of commands ([`Keymap`]) with their file, `keys.toml`.
//!
//! The rule behind [`refused`]: in a terminal the keyboard belongs to the program. An app shortcut on Ctrl+C or Alt+F
//! would break every shell, so those can't be chosen at all, and what a system or an input method uses can't either.
//!
//! No interface types: the app hands over its table ([`Command`]) and turns the result into bindings.

#![forbid(unsafe_code)]

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;

/// Most chords one command may have.
pub const MAX_CHORDS: usize = 4;
/// Largest `keys.toml` read.
pub const MAX_FILE: usize = 256 * 1024;

/// One key with its modifiers, written as GPUI writes it: `ctrl-shift-k`, `cmd-pageup`, `ctrl--`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Chord {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    /// Command on macOS, the Windows key or Super elsewhere.
    pub cmd: bool,
    /// Lower case: a character, or a name such as `f5`, `enter`, `pagedown`.
    pub key: String,
}

/// The keys that have a name instead of a character.
const NAMED: [&str; 16] = [
    "enter",
    "tab",
    "space",
    "escape",
    "backspace",
    "delete",
    "insert",
    "home",
    "end",
    "pageup",
    "pagedown",
    "up",
    "down",
    "left",
    "right",
    "menu",
];

fn function_key(key: &str) -> Option<u8> {
    let n: u8 = key.strip_prefix('f')?.parse().ok()?;
    ((1..=24).contains(&n) && key == format!("f{n}")).then_some(n)
}

impl Chord {
    pub fn parse(text: &str) -> Option<Chord> {
        let mut c = Chord {
            ctrl: false,
            alt: false,
            shift: false,
            cmd: false,
            key: String::new(),
        };
        let mut rest = text;
        // A modifier needs something after it: in `ctrl--` the last `-` is the key.
        while let Some((head, tail)) = rest
            .split_once('-')
            .filter(|(h, t)| !h.is_empty() && !t.is_empty())
        {
            let slot = match head {
                "ctrl" => &mut c.ctrl,
                "alt" => &mut c.alt,
                "shift" => &mut c.shift,
                "cmd" | "super" | "win" => &mut c.cmd,
                _ => return None,
            };
            if std::mem::replace(slot, true) {
                return None;
            }
            rest = tail;
        }
        let one = rest.chars().count() == 1 && !rest.chars().any(|k| k.is_control() || k == ' ');
        if !(one || NAMED.contains(&rest) || function_key(rest).is_some()) {
            return None;
        }
        c.key = rest.to_lowercase();
        // A capital letter is the letter with Shift.
        c.shift |= one && rest != c.key;
        Some(c)
    }

    /// `self` as it is kept and compared. Windows and Linux report Shift with a punctuation or digit key as the character
    /// it gives, without Shift (Ctrl+Shift+, arrives as `ctrl-<`, see [`us_shifted`]): here it is Ctrl+Shift+, again. `+`
    /// stays: it is a key of its own on many keyboards, and the zoom key on all of them.
    pub fn canonical(mut self, mac: bool) -> Chord {
        if mac {
            return self;
        }
        if self.shift && self.key == "=" {
            self.shift = false;
            self.key = "+".into();
        } else if !self.shift
            && let Some(base) = (self.character().filter(|c| *c != '+'))
                .and_then(|c| US_KEYS.chars().find(|b| us_shifted(*b) == Some(c)))
        {
            self.shift = true;
            self.key = base.into();
        }
        self
    }

    /// Every way the system may report this chord: what has to be bound.
    pub fn reported(&self, mac: bool) -> Vec<Chord> {
        let mut out = vec![self.clone()];
        if !mac
            && self.shift
            && let Some(c) = self.character().and_then(us_shifted)
        {
            out.push(Chord {
                shift: false,
                key: c.into(),
                ..self.clone()
            });
        }
        out
    }

    fn character(&self) -> Option<char> {
        let mut c = self.key.chars();
        c.next().filter(|_| c.next().is_none())
    }
}

/// The keys [`us_shifted`] knows.
const US_KEYS: &str = "`1234567890-=[]\\;',./";

/// The character Shift gives on a US key, for the punctuation and digit keys that have one.
pub const fn us_shifted(c: char) -> Option<char> {
    Some(match c {
        '`' => '~',
        '1' => '!',
        '2' => '@',
        '3' => '#',
        '4' => '$',
        '5' => '%',
        '6' => '^',
        '7' => '&',
        '8' => '*',
        '9' => '(',
        '0' => ')',
        '-' => '_',
        '=' => '+',
        '[' => '{',
        ']' => '}',
        '\\' => '|',
        ';' => ':',
        '\'' => '"',
        ',' => '<',
        '.' => '>',
        '/' => '?',
        _ => return None,
    })
}

impl fmt::Display for Chord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (on, name) in [
            (self.ctrl, "ctrl-"),
            (self.alt, "alt-"),
            (self.shift, "shift-"),
            (self.cmd, "cmd-"),
        ] {
            if on {
                f.write_str(name)?;
            }
        }
        f.write_str(&self.key)
    }
}

/// Why a chord can't be a shortcut of the app.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    /// A plain key, or one with Shift only: it types.
    Types,
    /// The program in the terminal needs it (Ctrl+letter, Alt+key, F1 to F12, Esc …).
    Program,
    /// Ctrl+Alt is AltGr on many keyboards: it types characters.
    AltGr,
    /// The system or an input method uses it.
    System,
    /// MyXterm's own forms, file lists and remote desktops use it themselves: [`OWN_MAC`], [`OWN_OTHER`].
    Own,
}

/// Keys that forms, the file lists and the remote desktops take themselves, not through the table of commands. An app
/// shortcut runs before them, so one on such a key would switch off what the screen beside it says the key does.
const OWN_MAC: [&str; 15] = [
    "cmd-enter",
    "shift-cmd-enter",
    "cmd-;",
    "cmd-r",
    "cmd-i",
    "cmd-l",
    "shift-cmd-.",
    "shift-cmd-c",
    "shift-cmd-x",
    "shift-cmd-n",
    "cmd-backspace",
    "cmd-a",
    "cmd-x",
    "cmd-up",
    "cmd-down",
];
const OWN_OTHER: [&str; 4] = [
    "ctrl-enter",
    "ctrl-shift-enter",
    "ctrl-shift-space",
    "ctrl-shift-.",
];

/// Whether the app may take `c` on macOS (`mac`) or on Windows and Linux.
pub fn refused(c: &Chord, mac: bool) -> Option<Refused> {
    let f = function_key(&c.key);
    let ch = c.character();
    let own: &[&str] = if mac { &OWN_MAC } else { &OWN_OTHER };
    if own.contains(&c.to_string().as_str()) {
        return Some(Refused::Own);
    }
    if mac {
        let system = c.cmd
            && match c.key.as_str() {
                "tab" | "space" | "escape" | "`" => true,
                "h" | "m" => !c.shift && !c.ctrl,
                "3" | "4" | "5" | "6" => c.shift,
                "q" => c.ctrl || c.shift,
                "d" => c.alt,
                _ => false,
            };
        if system {
            return Some(Refused::System);
        }
        if c.cmd {
            return None;
        }
        // Full screen in many apps; nothing a terminal program is known for.
        if c.ctrl && c.key == "tab" {
            return None;
        }
    } else {
        // The Windows key and Super belong to the desktop.
        if c.cmd {
            return Some(Refused::System);
        }
        if c.alt && matches!(c.key.as_str(), "tab" | "f4" | "space" | "escape") {
            return Some(Refused::System);
        }
        if c.ctrl && c.alt {
            return Some(if c.key == "delete" {
                Refused::System
            } else {
                Refused::AltGr
            });
        }
        // Alt+Shift switches the keyboard layout (BUG-048); Ctrl+Shift+U starts a Unicode input, Ctrl+Shift+Esc the
        // task manager.
        if c.alt && c.shift
            || c.ctrl && c.shift && matches!(c.key.as_str(), "u" | "escape")
            || c.ctrl && c.key == "escape"
        {
            return Some(Refused::System);
        }
        // Shift makes these the control characters ^@, ^^ (Cisco's break, vim's other file), ^_ (undo) and ^?.
        if c.ctrl && c.shift && matches!(c.key.as_str(), "2" | "6" | "-" | "/") {
            return Some(Refused::Program);
        }
        if c.ctrl && c.shift && ch.is_some() {
            return None;
        }
        if c.ctrl && !c.alt {
            return match c.key.as_str() {
                "tab" | "pageup" | "pagedown" | "enter" | "insert" => None,
                // Zoom, as everywhere. The others are control characters (Ctrl+2 is NUL, Ctrl+- in some shells undo).
                "=" | "+" | "-" | "0" => None,
                _ if f.is_some() => None,
                _ if c.shift => None,
                _ => Some(Refused::Program),
            };
        }
        if c.key == "f11" && !c.shift && !c.alt {
            return None;
        }
    }
    if c.ctrl || c.alt || f.is_some() || ch.is_none() {
        Some(Refused::Program)
    } else {
        Some(Refused::Types)
    }
}

/// One command of the app.
#[derive(Debug, Clone, Copy)]
pub struct Command {
    /// Its name in the file; never changed once released.
    pub id: &'static str,
    /// Its shortcuts on this system.
    pub default: &'static [&'static str],
    /// Where it works; two commands with one chord are in each other's way only in the same place. `""` = everywhere. Where
    /// two defaults share a chord, the one with the narrower place is meant to win there: that is no conflict.
    pub place: &'static str,
}

impl Command {
    fn defaults(&self) -> Vec<Chord> {
        self.default
            .iter()
            .filter_map(|t| Chord::parse(t))
            .collect()
    }

    /// Whether `self` and `other` can't both have `chord`.
    fn clash(&self, other: &Command, chord: &Chord) -> bool {
        let overlap = self.place.is_empty() || other.place.is_empty() || self.place == other.place;
        overlap && !(self.defaults().contains(chord) && other.defaults().contains(chord))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    Refused(Refused),
    /// Another command has it: its ID.
    Taken(&'static str),
    TooMany,
    Unknown,
}

/// The user's changes. A command that isn't here has its defaults; an empty list = no shortcut.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Keymap {
    changes: BTreeMap<String, Vec<Chord>>,
    /// Lines of commands this version doesn't know, written in a way it doesn't know: they go back as they came.
    foreign: BTreeMap<String, toml::Value>,
}

#[derive(Deserialize)]
struct FileIn {
    #[serde(default)]
    keys: BTreeMap<String, toml::Value>,
}

#[derive(Serialize)]
struct FileOut<'a> {
    keys: BTreeMap<&'a str, toml::Value>,
}

impl Keymap {
    /// Reads `keys.toml`. A line that can't be used is reported and left out; its command keeps its defaults. Commands this
    /// version doesn't know stay in the file.
    pub fn read(
        text: &str,
        commands: &[Command],
        mac: bool,
    ) -> Result<(Keymap, Vec<String>), String> {
        if text.len() > MAX_FILE {
            return Err("keys.toml is too large".into());
        }
        let file: FileIn = toml::from_str(text).map_err(|e| e.message().to_string())?;
        let mut map = Keymap::default();
        let mut problems = Vec::new();
        for (id, value) in file.keys {
            let known = commands.iter().find(|c| c.id == id);
            let list: Option<Vec<Chord>> = match &value {
                toml::Value::String(s) => Chord::parse(s).map(|c| vec![c]),
                toml::Value::Array(a) => a
                    .iter()
                    .map(|v| v.as_str().and_then(Chord::parse))
                    .collect(),
                _ => None,
            };
            let Some(cmd) = known else {
                map.foreign.insert(id, value);
                continue;
            };
            let Some(list) = list else {
                problems.push(format!("{id}: not a shortcut"));
                continue;
            };
            // Typed by hand or from another system: the same rules as in the settings.
            let mut kept: Vec<Chord> = Vec::new();
            let mut lost = false;
            for c in list.into_iter().map(|c| c.canonical(mac)) {
                if kept.contains(&c) {
                    continue;
                }
                if kept.len() < MAX_CHORDS
                    && (cmd.defaults().contains(&c) || refused(&c, mac).is_none())
                {
                    kept.push(c);
                } else {
                    lost = true;
                }
            }
            if lost {
                problems.push(format!("{id}: a shortcut that MyXterm can't use"));
                if kept.is_empty() {
                    continue;
                }
            }
            map.changes.insert(id, kept);
        }
        // Two commands on one chord: which one ran would be chance. The later ID gives way.
        for (i, a) in commands.iter().enumerate() {
            for b in &commands[i + 1..] {
                if !(map.changed(a.id) || map.changed(b.id)) {
                    continue;
                }
                let ka = map.keys(a);
                let (lost, kept): (Vec<_>, Vec<_>) =
                    (map.keys(b).into_iter()).partition(|k| ka.contains(k) && a.clash(b, k));
                if !lost.is_empty() {
                    problems.push(format!("{}: {} has one of its shortcuts", b.id, a.id));
                    map.changes.insert(b.id.into(), kept);
                }
            }
        }
        Ok((map, problems))
    }

    pub fn write(&self) -> String {
        let list = |v: &Vec<Chord>| {
            toml::Value::Array((v.iter().map(|c| toml::Value::String(c.to_string()))).collect())
        };
        let keys = (self.changes.iter())
            .map(|(id, v)| (id.as_str(), list(v)))
            .chain(self.foreign.iter().map(|(id, v)| (id.as_str(), v.clone())))
            .collect();
        toml::to_string(&FileOut { keys }).unwrap_or_default()
    }

    pub fn changed(&self, id: &str) -> bool {
        self.changes.contains_key(id)
    }

    pub fn is_default(&self) -> bool {
        self.changes.is_empty()
    }

    /// The chords of `c` now.
    pub fn keys(&self, c: &Command) -> Vec<Chord> {
        (self.changes.get(c.id).cloned()).unwrap_or_else(|| c.defaults())
    }

    /// Who has `chord` where `c` works. More than one only when they are in different places.
    pub fn holders(&self, commands: &[Command], c: &Command, chord: &Chord) -> Vec<&'static str> {
        (commands.iter())
            .filter(|o| o.id != c.id && o.clash(c, chord) && self.keys(o).contains(chord))
            .map(|o| o.id)
            .collect()
    }

    /// The first of [`Keymap::holders`].
    pub fn holder(&self, commands: &[Command], c: &Command, chord: &Chord) -> Option<&'static str> {
        self.holders(commands, c, chord).first().copied()
    }

    /// Gives `chord` to the command `id`, beside the ones it has. `take`: away from the command that has it now, which
    /// the user has confirmed. Changes nothing on an error.
    pub fn add(
        &mut self,
        commands: &[Command],
        id: &str,
        chord: Chord,
        take: bool,
        mac: bool,
    ) -> Result<(), Error> {
        let cmd = commands.iter().find(|c| c.id == id).ok_or(Error::Unknown)?;
        let chord = chord.canonical(mac);
        let mut keys = self.keys(cmd);
        if keys.contains(&chord) {
            return Ok(());
        }
        if !cmd.defaults().contains(&chord)
            && let Some(why) = refused(&chord, mac)
        {
            return Err(Error::Refused(why));
        }
        if keys.len() >= MAX_CHORDS {
            return Err(Error::TooMany);
        }
        while let Some(other) = self.holder(commands, cmd, &chord) {
            if !take {
                return Err(Error::Taken(other));
            }
            self.remove(commands, other, &chord);
        }
        keys.push(chord);
        self.set(cmd, keys);
        Ok(())
    }

    pub fn remove(&mut self, commands: &[Command], id: &str, chord: &Chord) {
        if let Some(cmd) = commands.iter().find(|c| c.id == id) {
            let mut keys = self.keys(cmd);
            keys.retain(|k| k != chord);
            self.set(cmd, keys);
        }
    }

    /// Back to the defaults of `id`. A default another command was given meanwhile stays with that one and is returned.
    pub fn reset(&mut self, commands: &[Command], id: &str) -> Vec<Chord> {
        let Some(cmd) = commands.iter().find(|c| c.id == id) else {
            return Vec::new();
        };
        let (kept, lost): (Vec<_>, Vec<_>) = cmd
            .defaults()
            .into_iter()
            .partition(|k| self.holder(commands, cmd, k).is_none());
        self.set(cmd, kept);
        lost
    }

    /// Back to the defaults of every command. What a newer version's file says about its own stays.
    pub fn reset_all(&mut self) {
        self.changes.clear();
    }

    fn set(&mut self, cmd: &Command, keys: Vec<Chord>) {
        if keys == cmd.defaults() {
            self.changes.remove(cmd.id);
        } else {
            self.changes.insert(cmd.id.into(), keys);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const C: [Command; 4] = [
        Command {
            id: "new-tab",
            default: &["ctrl-shift-t"],
            place: "",
        },
        Command {
            id: "close-tab",
            default: &["ctrl-shift-w"],
            place: "",
        },
        Command {
            id: "tree-rename",
            default: &["f2"],
            place: "tree",
        },
        Command {
            id: "files-rename",
            default: &["f2"],
            place: "files",
        },
    ];

    fn k(s: &str) -> Chord {
        Chord::parse(s).unwrap_or_else(|| panic!("{s}"))
    }

    #[test]
    fn chords_are_read_and_written() {
        for s in [
            "ctrl-shift-k",
            "cmd-pagedown",
            "ctrl--",
            "ctrl-+",
            "f12",
            "alt-[",
            "ctrl-alt-shift-cmd-f24",
            "-",
            "ctrl-ф",
        ] {
            assert_eq!(k(s).to_string(), s);
        }
        assert_eq!(k("shift-ctrl-K").to_string(), "ctrl-shift-k");
        assert_eq!(k("ctrl-K"), k("ctrl-shift-k"));
        for s in [
            "",
            "ctrl-",
            "ctrl-ctrl-a",
            "hyper-a",
            "f0",
            "f25",
            "f05",
            "ctrl-ab",
            "a-b",
            " ",
            "ctrl-\n",
            "ctrl",
        ] {
            assert_eq!(Chord::parse(s), None, "{s:?}");
        }
    }

    #[test]
    fn what_a_terminal_needs_cannot_be_taken() {
        use Refused::*;
        for (s, why) in [
            ("a", Types),
            ("shift-a", Types),
            ("ctrl-c", Program),
            ("ctrl-[", Program),
            ("ctrl-2", Program),
            ("alt-f", Program),
            ("alt-1", Program),
            ("f5", Program),
            ("shift-f5", Program),
            ("escape", Program),
            ("up", Program),
            ("ctrl-alt-e", AltGr),
            ("alt-shift-x", System),
            ("ctrl-shift-u", System),
            ("cmd-e", System),
            ("alt-f4", System),
            ("ctrl-alt-delete", System),
            ("ctrl-left", Program),
            // Ctrl+Shift+6 breaks out of a command on a Cisco device.
            ("ctrl-shift-6", Program),
            ("ctrl-^", Program),
            ("ctrl-shift--", Program),
            ("ctrl-shift-space", Own),
            ("ctrl-enter", Own),
        ] {
            assert_eq!(refused(&k(s), false), Some(why), "{s}");
        }
        for s in [
            "ctrl-shift-a",
            "ctrl-tab",
            "ctrl-shift-tab",
            "ctrl-pageup",
            "f11",
            "ctrl-=",
            "ctrl-f5",
            "ctrl-shift-left",
        ] {
            assert_eq!(refused(&k(s), false), None, "{s}");
        }
        for (s, why) in [
            ("a", Types),
            ("ctrl-c", Program),
            ("alt-f", Program),
            ("ctrl-alt-a", Program),
            ("f5", Program),
            ("cmd-tab", System),
            ("cmd-h", System),
            ("cmd-space", System),
            ("shift-cmd-4", System),
            ("ctrl-cmd-q", System),
            ("cmd-`", System),
            ("cmd-enter", Own),
            ("shift-cmd-.", Own),
        ] {
            assert_eq!(refused(&k(s), true), Some(why), "mac {s}");
        }
        for s in [
            "cmd-k",
            "ctrl-cmd-f",
            "alt-cmd-i",
            "ctrl-tab",
            "cmd-q",
            "shift-cmd-h",
        ] {
            assert_eq!(refused(&k(s), true), None, "mac {s}");
        }
    }

    #[test]
    fn a_taken_chord_is_said_and_moves_only_when_confirmed() {
        let mut m = Keymap::default();
        let w = k("ctrl-shift-w");
        assert_eq!(
            m.add(&C, "new-tab", w.clone(), false, false),
            Err(Error::Taken("close-tab"))
        );
        assert!(m.is_default(), "nothing changed");
        m.add(&C, "new-tab", w.clone(), true, false).unwrap();
        assert_eq!(m.keys(&C[0]), [k("ctrl-shift-t"), w.clone()]);
        assert_eq!(m.keys(&C[1]), []);
        assert_eq!(m.reset(&C, "close-tab"), [w], "still taken");
        m.reset(&C, "new-tab");
        assert!(m.reset(&C, "close-tab").is_empty());
        assert!(m.is_default());
    }

    #[test]
    fn the_same_chord_in_two_places_is_no_conflict() {
        let mut m = Keymap::default();
        assert_eq!(m.holder(&C, &C[2], &k("f2")), None);
        m.add(&C, "tree-rename", k("ctrl-shift-r"), false, false)
            .unwrap();
        m.add(&C, "files-rename", k("ctrl-shift-r"), false, false)
            .unwrap();
        assert_eq!(
            m.add(&C, "new-tab", k("ctrl-shift-r"), false, false),
            Err(Error::Taken("tree-rename"))
        );
        m.add(&C, "new-tab", k("ctrl-shift-r"), true, false)
            .unwrap();
        assert_eq!(
            (m.keys(&C[2]).len(), m.keys(&C[3]).len()),
            (1, 1),
            "taken from both"
        );
        assert_eq!(
            m.add(&C, "new-tab", k("ctrl-c"), true, false),
            Err(Error::Refused(Refused::Program))
        );
        assert_eq!(
            m.add(&C, "x", k("ctrl-shift-c"), true, false),
            Err(Error::Unknown)
        );
        for i in 1..=2 {
            m.add(&C, "new-tab", k(&format!("ctrl-f{i}")), false, false)
                .unwrap();
        }
        assert_eq!(
            m.add(&C, "new-tab", k("ctrl-f9"), false, false),
            Err(Error::TooMany)
        );
    }

    #[test]
    fn the_file_comes_back_the_same_and_bad_lines_do_no_harm() {
        let mut m = Keymap::default();
        m.add(&C, "new-tab", k("ctrl-shift-n"), false, false)
            .unwrap();
        m.remove(&C, "close-tab", &k("ctrl-shift-w"));
        let (back, problems) = Keymap::read(&m.write(), &C, false).unwrap();
        assert_eq!((back, problems), (m, vec![]));

        let text = "[keys]\nnew-tab = \"ctrl-c\"\nclose-tab = 5\nfuture = [\"ctrl-shift-y\"]\nfiles-rename = [\"f2\", \"nonsense\"]\n";
        let (m, problems) = Keymap::read(text, &C, false).unwrap();
        assert_eq!(problems.len(), 3, "{problems:?}");
        assert_eq!(m.keys(&C[0]), [k("ctrl-shift-t")], "the default stays");
        assert!(
            m.write().contains("future"),
            "a newer version's command is kept"
        );

        let twice = "[keys]\nclose-tab = \"ctrl-shift-t\"\n";
        let (m, problems) = Keymap::read(twice, &C, false).unwrap();
        assert_eq!(
            (m.keys(&C[1]).len(), problems.len()),
            (0, 1),
            "one chord, one command"
        );
        let (mut m, _) = Keymap::read(text, &C, false).unwrap();
        m.reset_all();
        assert!(!m.changed("files-rename") && m.write().contains("future"));
        assert!(Keymap::read("[keys", &C, false).is_err());
        assert!(Keymap::read("", &C, false).unwrap().0.is_default());
        assert!(Keymap::read(&"#".repeat(MAX_FILE + 1), &C, false).is_err());
    }

    /// Ctrl+Shift+, arrives as `ctrl-<` on Windows and Linux: one chord however it is written, bound in both forms.
    #[test]
    fn shift_with_a_punctuation_key_is_one_chord_in_two_forms() {
        let c = |s: &str, mac| k(s).canonical(mac).to_string();
        assert_eq!(c("ctrl-<", false), "ctrl-shift-,");
        assert_eq!(c("ctrl-shift-,", false), "ctrl-shift-,");
        assert_eq!(c("ctrl-shift-=", false), "ctrl-+");
        assert_eq!(c("ctrl-+", false), "ctrl-+");
        assert_eq!(c("ctrl-shift-a", false), "ctrl-shift-a");
        assert_eq!(c("shift-cmd-,", true), "shift-cmd-,");
        let forms = |s: &str, mac| -> Vec<String> {
            (k(s).reported(mac).iter()).map(|c| c.to_string()).collect()
        };
        assert_eq!(forms("ctrl-shift-,", false), ["ctrl-shift-,", "ctrl-<"]);
        assert_eq!(forms("ctrl-shift-a", false), ["ctrl-shift-a"]);
        assert_eq!(forms("shift-cmd-,", true), ["shift-cmd-,"]);
        let mut m = Keymap::default();
        m.add(&C, "new-tab", k("ctrl-<"), false, false).unwrap();
        assert_eq!(
            m.add(&C, "close-tab", k("ctrl-shift-,"), false, false),
            Err(Error::Taken("new-tab"))
        );
    }

    /// Find everywhere and "filter the sessions" in the tree have one key by design. A change to either, a reset and
    /// the file must not take it from the other.
    #[test]
    fn a_key_two_defaults_share_is_no_conflict() {
        const S: [Command; 3] = [
            Command {
                id: "find",
                default: &["ctrl-shift-f"],
                place: "",
            },
            Command {
                id: "tree-filter",
                default: &["ctrl-shift-f"],
                place: "tree",
            },
            Command {
                id: "new-tab",
                default: &["ctrl-shift-t"],
                place: "",
            },
        ];
        let f = k("ctrl-shift-f");
        let mut m = Keymap::default();
        m.add(&S, "find", k("ctrl-shift-y"), false, false).unwrap();
        let (mut m, problems) = Keymap::read(&m.write(), &S, false).unwrap();
        assert_eq!((m.keys(&S[1]), problems), (vec![f.clone()], vec![]));
        assert_eq!(m.reset(&S, "find"), []);
        assert!(m.is_default());
        // Anybody else is told about both.
        assert_eq!(m.holders(&S, &S[2], &f), ["find", "tree-filter"]);
        m.add(&S, "new-tab", f, true, false).unwrap();
        assert!(m.keys(&S[0]).is_empty() && m.keys(&S[1]).is_empty());
    }
}
