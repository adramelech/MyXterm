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

/// `[session.terminal]`. A field left out follows Settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct TerminalOptions {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bell: Option<BellMode>,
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
    }
}
