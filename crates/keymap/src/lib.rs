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

    fn character(&self) -> Option<char> {
        let mut c = self.key.chars();
        c.next().filter(|_| c.next().is_none())
    }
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

impl Serialize for Chord {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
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
}

/// Whether the app may take `c` on macOS (`mac`) or on Windows and Linux.
pub fn refused(c: &Chord, mac: bool) -> Option<Refused> {
    let f = function_key(&c.key);
    let ch = c.character();
    if mac {
        let system = c.cmd
            && match c.key.as_str() {
                "tab" | "space" | "escape" => true,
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
    /// Where it works; two commands with one chord are in each other's way only in the same place. `""` = everywhere.
    pub place: &'static str,
}

impl Command {
    fn defaults(&self) -> Vec<Chord> {
        self.default
            .iter()
            .filter_map(|t| Chord::parse(t))
            .collect()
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
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Keymap {
    changes: BTreeMap<String, Vec<Chord>>,
}

#[derive(Deserialize)]
struct FileIn {
    #[serde(default)]
    keys: BTreeMap<String, toml::Value>,
}

#[derive(Serialize)]
struct FileOut<'a> {
    keys: &'a BTreeMap<String, Vec<Chord>>,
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
            let list: Option<Vec<Chord>> = match value {
                toml::Value::String(s) => Chord::parse(&s).map(|c| vec![c]),
                toml::Value::Array(a) => a
                    .iter()
                    .map(|v| v.as_str().and_then(Chord::parse))
                    .collect(),
                _ => None,
            };
            let Some(list) = list else {
                problems.push(format!("{id}: not a shortcut"));
                continue;
            };
            let Some(cmd) = commands.iter().find(|c| c.id == id) else {
                map.changes.insert(id, list);
                continue;
            };
            // Typed by hand or from another system: the same rules as in the settings.
            let kept: Vec<Chord> = (list.iter())
                .filter(|c| cmd.defaults().contains(c) || refused(c, mac).is_none())
                .take(MAX_CHORDS)
                .cloned()
                .collect();
            if kept.len() < list.len() {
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
                if !overlap(a, b) || !(map.changed(a.id) || map.changed(b.id)) {
                    continue;
                }
                let ka = map.keys(a);
                let kb = map.keys(b);
                if kb.iter().any(|k| ka.contains(k)) {
                    problems.push(format!("{}: {} has one of its shortcuts", b.id, a.id));
                    map.changes.insert(
                        b.id.into(),
                        kb.into_iter().filter(|k| !ka.contains(k)).collect(),
                    );
                }
            }
        }
        Ok((map, problems))
    }

    pub fn write(&self) -> String {
        toml::to_string(&FileOut {
            keys: &self.changes,
        })
        .unwrap_or_default()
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

    /// Who has `chord` where `c` works.
    pub fn holder(&self, commands: &[Command], c: &Command, chord: &Chord) -> Option<&'static str> {
        commands
            .iter()
            .find(|o| o.id != c.id && overlap(o, c) && self.keys(o).contains(chord))
            .map(|o| o.id)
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

fn overlap(a: &Command, b: &Command) -> bool {
    a.place.is_empty() || b.place.is_empty() || a.place == b.place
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
        assert!(Keymap::read("[keys", &C, false).is_err());
        assert!(Keymap::read("", &C, false).unwrap().0.is_default());
        assert!(Keymap::read(&"#".repeat(MAX_FILE + 1), &C, false).is_err());
    }
}
