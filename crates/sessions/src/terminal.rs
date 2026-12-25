//! How a saved session's terminal behaves, where that differs from Settings: the `[session.terminal]` table, written
//! only when something in it is set.

use serde::{Deserialize, Serialize};

/// What a program's bell (BEL) does (TERM-109). Whatever is chosen, it never moves the keyboard, the tab shown or a
/// window, and rings at most once a second.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum BellMode {
    Off,
    /// A mark on the tab, while it is in the background.
    #[default]
    Mark,
    /// The mark, and the edge of the pane while it is shown.
    Flash,
    /// The mark and the system's sound.
    Sound,
}

impl BellMode {
    pub const ALL: [BellMode; 4] = [
        BellMode::Off,
        BellMode::Mark,
        BellMode::Flash,
        BellMode::Sound,
    ];
}

/// What a tab is called (TERM-110). The program's title comes from the other side: the strip over the terminal and the
/// tab's tooltip say where it really is, whatever this is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum TabTitle {
    #[default]
    Session,
    Program,
    Both,
}

impl TabTitle {
    pub const ALL: [TabTitle; 3] = [TabTitle::Session, TabTitle::Program, TabTitle::Both];

    /// `program`: the title the program set, if any. With both the session's name is first: a narrow tab cuts the rest.
    pub fn of(self, session: String, program: Option<&str>) -> String {
        match (self, program) {
            (TabTitle::Session, _) | (_, None) => session,
            (TabTitle::Program, Some(p)) => p.into(),
            (TabTitle::Both, Some(p)) if p == session => session,
            (TabTitle::Both, Some(p)) => format!("{session} \u{2014} {p}"),
        }
    }
}

/// What each pasted line waits for on a slow device (TERM-104).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum PasteWait {
    #[default]
    Nothing,
    /// The device shows the line.
    Echo,
    /// The device shows its prompt again.
    Prompt,
}

/// The longest pause of a slow paste, in milliseconds.
pub const PASTE_PAUSE_MAX: u32 = 10_000;
/// The most characters of a slow paste sent at once.
pub const PASTE_BLOCK_MAX: u32 = 1000;

/// `[session.terminal]`. A field left out follows Settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct TerminalOptions {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bell: Option<BellMode>,
    /// A slow paste (TERM-104): the pause after each line in milliseconds, at most [`PASTE_PAUSE_MAX`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paste_line_ms: Option<u32>,
    /// Characters sent at once, at most [`PASTE_BLOCK_MAX`]; a whole line if left out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paste_block: Option<u32>,
    /// The pause after each block.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paste_block_ms: Option<u32>,
    #[serde(default, skip_serializing_if = "is_nothing")]
    pub paste_wait: PasteWait,
}

fn is_nothing(w: &PasteWait) -> bool {
    *w == PasteWait::Nothing
}

impl TerminalOptions {
    pub fn is_default(&self) -> bool {
        *self == TerminalOptions::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Entry;

    #[test]
    fn written_only_when_set() {
        let mut e = Entry {
            id: "1".into(),
            name: "sw1".into(),
            host: "192.0.2.7".into(),
            ..Entry::default()
        };
        assert!(!toml::to_string(&e).expect("write").contains("terminal"));
        for mode in BellMode::ALL {
            e.terminal.bell = Some(mode);
            let text = toml::to_string(&e).expect("write");
            assert!(text.contains("[terminal]\nbell = "), "{text}");
            assert_eq!(toml::from_str::<Entry>(&text).expect("read"), e);
        }
        assert!(toml::from_str::<TerminalOptions>("bell = \"gong\"").is_err());
        let text =
            "paste_line_ms = 200\npaste_block = 16\npaste_block_ms = 20\npaste_wait = \"prompt\"\n";
        let o: TerminalOptions = toml::from_str(text).expect("read");
        assert_eq!(
            (o.paste_line_ms, o.paste_wait),
            (Some(200), PasteWait::Prompt)
        );
        assert_eq!(toml::to_string(&o).expect("write"), text);
    }

    #[test]
    fn a_tab_is_called_what_was_chosen() {
        let of = |t: TabTitle, p| t.of("web-1".into(), p);
        let own = Some("vim notes");
        assert_eq!(of(TabTitle::default(), own), "web-1");
        assert_eq!(of(TabTitle::Program, own), "vim notes");
        assert_eq!(of(TabTitle::Both, own), "web-1 \u{2014} vim notes");
        for t in TabTitle::ALL {
            assert_eq!(of(t, None), "web-1");
        }
        assert_eq!(of(TabTitle::Both, Some("web-1")), "web-1");
    }
}
