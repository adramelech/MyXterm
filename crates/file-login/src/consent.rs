//! Which saved sessions the user agreed to use without encryption on this computer: a file of its own in MyXterm's
//! config folder, never the sessions file, because an imported or shared session brings no agreement.

use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::Path;

/// Most records kept.
const MAX: usize = 4096;

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Consent {
    #[serde(default)]
    agreed: BTreeSet<String>,
}

impl Consent {
    /// Nothing agreed to when the file is missing or unreadable.
    fn load(path: &Path) -> Consent {
        (myxterm_paths::store::read(path).ok().flatten())
            .and_then(|b| String::from_utf8(b).ok())
            .and_then(|t| toml::from_str(&t).ok())
            .unwrap_or_default()
    }

    pub(crate) fn has(path: &Path, key: &str) -> bool {
        Consent::load(path).agreed.contains(key)
    }

    /// Records `key`. A record that can't be written only means being asked again.
    pub(crate) fn agree(path: &Path, key: String) {
        let mut c = Consent::load(path);
        if c.agreed.len() >= MAX || !c.agreed.insert(key) {
            return;
        }
        let Ok(text) = toml::to_string(&c) else {
            return;
        };
        if let Some(dir) = path.parent()
            && myxterm_paths::store::ensure_private_dir(dir).is_ok()
        {
            let _ = myxterm_paths::store::write_atomic(path, text.as_bytes(), false);
        }
    }
}
