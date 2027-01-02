//! Every file and folder MyXterm keeps, for the "Where is my data?" page (APP-011). No user interface text here: a
//! place has an id, and the app says it in the user's language.

use crate::Layout;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Root {
    Config,
    Logs,
    Cache,
}

/// Files or folders that belong together, by name inside their root.
#[derive(Clone, Copy, Debug)]
pub struct Place {
    pub id: &'static str,
    pub root: Root,
    pub names: &'static [&'static str],
}

const fn place(id: &'static str, root: Root, names: &'static [&'static str]) -> Place {
    Place { id, root, names }
}

/// Whether MyXterm was locked when it ended (APP-110), and what each locked one holds while it runs.
pub const APP_LOCK: &str = "app-lock.txt";
pub const APP_LOCK_HELD: &str = "app-lock.lock";

pub const PLACES: &[Place] = &[
    place(
        "sessions",
        Root::Config,
        &["sessions.toml", "removed-sessions.toml"],
    ),
    place("last-used", Root::Config, &["last-connections.toml"]),
    place("tunnels", Root::Config, &["tunnels.toml"]),
    place(
        "snippets",
        Root::Config,
        &["snippets.toml", "runbooks.toml"],
    ),
    place("icons", Root::Config, &["icons"]),
    place(
        "virtual-hosts",
        Root::Config,
        &["virtual-hosts.toml", "virtual-host-tokens.toml"],
    ),
    place("credentials", Root::Config, &["credentials.toml"]),
    place("one-time-codes", Root::Config, &["one-time-codes.toml"]),
    place("vault", Root::Config, &["vault"]),
    place("settings", Root::Config, &["settings.toml", "keys.toml"]),
    place("environments", Root::Config, &["environments.toml"]),
    place(
        "windows",
        Root::Config,
        &["workspaces.toml", "last-session.toml", "window.toml"],
    ),
    place("shell-history", Root::Config, &["shell-history"]),
    place(
        "trust",
        Root::Config,
        &["cert_pins.txt", "rdp_security.txt", "vnc_security.txt"],
    ),
    place(
        "agreements",
        Root::Config,
        &[
            "ftp-plain-consent.toml",
            "forward-consent.toml",
            "rdp_folders.txt",
        ],
    ),
    place(
        "agents",
        Root::Config,
        &["agent_clients.toml", "agent_grants.toml"],
    ),
    place("app-lock", Root::Config, &[APP_LOCK, APP_LOCK_HELD]),
    place("sync", Root::Config, &["sync-state.json", "sync.lock"]),
    place("teams", Root::Config, &["teams.json", "teams.lock"]),
    place("backups", Root::Config, &["history"]),
    place("fonts", Root::Config, &["fonts"]),
    place("updates", Root::Config, &["updates"]),
    place("x-server", Root::Config, &["xserver"]),
    place("screen-sharing", Root::Config, &["screen-sharing.txt"]),
    place("agent-log", Root::Logs, &["agents"]),
    place("run-on-log", Root::Logs, &["run-on-hosts"]),
    place("crash-reports", Root::Logs, &["crash-reports"]),
    place("recordings", Root::Logs, &[crate::RECORDINGS]),
    place("rdp-clipboard", Root::Cache, &["rdp-clipboard"]),
    place("temporary", Root::Cache, &["rdp", "cm", "tun"]),
];

/// Endings the settings store and the locks add to a file of a [`Place`]; they are said once for all, not one by one.
const BESIDE: &[&str] = &[".bak", ".lock", ".tmp"];

/// The place `name` (a file or folder directly inside `root`) belongs to.
pub fn place_of(root: Root, name: &str) -> Option<&'static Place> {
    let of = |n: &str| {
        PLACES
            .iter()
            .find(|p| p.root == root && p.names.contains(&n))
    };
    of(name).or_else(|| {
        BESIDE
            .iter()
            .find_map(|end| name.strip_suffix(end))
            .and_then(of)
    })
}

impl Layout {
    pub fn root_of(&self, root: Root) -> Option<&Path> {
        match root {
            Root::Config => self.config_dir(),
            Root::Logs => self.logs_dir(),
            Root::Cache => self.cache_dir(),
        }
    }

    pub fn paths_of(&self, place: &Place) -> Vec<PathBuf> {
        let Some(root) = self.root_of(place.root) else {
            return Vec::new();
        };
        // The vault has a folder of its own in portable mode, beside the settings.
        if place.id == "vault" {
            return self
                .vault_dir()
                .map(Path::to_path_buf)
                .into_iter()
                .collect();
        }
        place.names.iter().map(|n| root.join(n)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn every_name_is_listed_once() {
        let mut ids = HashSet::new();
        let mut names = HashSet::new();
        for p in PLACES {
            assert!(ids.insert(p.id), "{}", p.id);
            for n in p.names {
                assert!(names.insert((p.root as u8, *n)), "{n}");
            }
        }
        let of = |n| place_of(Root::Config, n).map(|p| p.id);
        assert_eq!(of("sessions.toml"), Some("sessions"));
        assert_eq!(of("sessions.toml.bak"), Some("sessions"));
        assert_eq!(of("sessions.toml.other"), None);
        assert_eq!(of("rdp"), None, "it is a folder of the cache");
    }

    /// A file name the program uses for its own data can't stay off the page: each `….toml`, `….txt` and `….json`
    /// in the sources is a place, or is named here with the reason.
    #[test]
    fn every_data_file_in_the_sources_is_a_place() {
        // Not a file of the profile, or inside a folder that is a place.
        const ELSEWHERE: &[(&str, &str)] = &[
            (
                "self-check.txt",
                "written where the user runs the self-check",
            ),
            ("job.json", "inside updates"),
            ("notice.json", "inside updates"),
            ("installed.json", "inside updates"),
            ("state.json", "inside updates"),
            ("keys.json", "inside updates"),
            ("swap.json", "inside updates"),
            ("pending.json", "inside updates"),
            ("manifest.json", "inside a downloaded update"),
            ("install.json", "read only: how a package was installed"),
            ("policy.toml", "read only: the organisation's"),
            ("restore.json", "inside history"),
            ("new.json", "inside history"),
            (
                "MyXtermSelfCheckChild.txt",
                "written by the self-check, then removed",
            ),
            ("agreed.txt", "tests only"),
            (
                "myxterm-demo-ws.toml",
                "demo mode, in the system's temporary folder",
            ),
            ("chain-head.json", "inside the agents log"),
            ("edit.json", "inside the edited files' folder"),
            ("team.toml", "in the team's own folder, wherever that is"),
        ];
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let mut unknown = Vec::new();
        let mut seen = HashSet::new();
        let mut folders = vec![root.join("apps/desktop/src")];
        for krate in std::fs::read_dir(root.join("crates")).expect("crates") {
            folders.push(krate.expect("entry").path().join("src"));
        }
        while let Some(dir) = folders.pop() {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for e in entries.flatten() {
                let path = e.path();
                if path.is_dir() {
                    folders.push(path);
                    continue;
                }
                let name = e.file_name().to_string_lossy().into_owned();
                if !name.ends_with(".rs") || name.contains("test") || name == "places.rs" {
                    continue;
                }
                let text = std::fs::read_to_string(&path).expect("source");
                let code = text.split("#[cfg(test)]\nmod ").next().unwrap_or_default();
                for line in code.lines().map(str::trim_start) {
                    // Where a name becomes a path of ours: a constant, or a join.
                    if line.starts_with("//")
                        || !(line.contains("const ") || line.contains("join("))
                    {
                        continue;
                    }
                    for word in line.split('"').skip(1).step_by(2) {
                        let data = [".toml", ".txt", ".json"].iter().any(|x| word.ends_with(x));
                        if !data || word.contains(['/', '{', ' ']) || word.starts_with('.') {
                            continue;
                        }
                        seen.insert(word.to_owned());
                        if place_of(Root::Config, word).is_none()
                            && !ELSEWHERE.iter().any(|(n, _)| *n == word)
                        {
                            unknown.push(format!("{word} in {}", path.display()));
                        }
                    }
                }
            }
        }
        assert!(unknown.is_empty(), "{unknown:#?}");
        assert!(seen.contains("sessions.toml"), "the scan sees the sources");
        for (name, _) in ELSEWHERE {
            assert!(seen.contains(*name), "{name} is gone: take it off");
        }
    }
}
