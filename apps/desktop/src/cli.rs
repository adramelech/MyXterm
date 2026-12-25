//! What to open, said on the command line (discussion #464): `myxterm --session "Folder/Name"` and
//! `myxterm --workspace "Name"`, each as often as needed. It opens a MyXterm of its own: that one neither restores
//! nor remembers the last session. PROD sessions and a workspace's tabs wait for Connect, as everywhere.

use myxterm_sessions::Entry;
use std::sync::OnceLock;

/// What `--help` prints. Every other argument is for MyXterm's own helpers.
pub(crate) const HELP: &str = "\
Usage: myxterm [--session <folder/name>]... [--workspace <name>]...

  --session <folder/name>  open a saved session; the name alone is enough if only one session has it.
                           Production sessions and those with a startup command wait for Connect.
  --workspace <name>       open a saved workspace; its tabs wait for Connect
  --version                print the version
  --paths                  print where MyXterm keeps its files
  --help                   print this text
"; // l10n: not-ui command line output

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Open {
    Session(String),
    Workspace(String),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Request {
    pub open: Vec<Open>,
    /// Options without a name after them.
    pub incomplete: Vec<&'static str>,
}

impl Request {
    pub fn is_empty(&self) -> bool {
        self.open.is_empty() && self.incomplete.is_empty()
    }
}

/// Reads the arguments (without the program's own name). Others are skipped, as before: the OS adds some of its own.
pub(crate) fn parse(args: impl IntoIterator<Item = String>) -> Request {
    type Make = fn(String) -> Open;
    const OPTIONS: [(&str, Make); 2] = [
        ("--session", Open::Session),
        ("--workspace", Open::Workspace),
    ];
    let mut out = Request::default();
    let mut args = args.into_iter().peekable();
    while let Some(a) = args.next() {
        for (option, make) in OPTIONS {
            let Some(rest) = a.strip_prefix(option) else {
                continue;
            };
            let value = match rest.strip_prefix('=') {
                Some(v) => Some(v.to_owned()),
                None if rest.is_empty() => args.next_if(|v| !v.starts_with("--")),
                None => continue,
            };
            match value.filter(|v| !v.trim().is_empty()) {
                Some(v) => out.open.push(make(v)),
                None => out.incomplete.push(option),
            }
            break;
        }
    }
    out
}

static REQUEST: OnceLock<Request> = OnceLock::new();

/// Keeps this start's request for the window. Called once, before it opens.
pub(crate) fn keep(r: Request) {
    let _ = REQUEST.set(r);
}

/// What this start was asked to open, if anything.
pub(crate) fn asked() -> Option<&'static Request> {
    REQUEST.get().filter(|r| !r.is_empty())
}

/// `Folder/Sub/Name`, how a session is written on the command line.
pub(crate) fn path_of(e: &Entry) -> String {
    let mut parts: Vec<&str> = e.folder.iter().map(String::as_str).collect();
    parts.push(&e.name);
    parts.join("/")
}

/// The saved sessions `wanted` means: those at exactly that path, else those with exactly that name. Letter case
/// counts, and nothing similar is ever taken instead.
pub(crate) fn sessions<'a>(entries: &'a [Entry], wanted: &str) -> Vec<&'a Entry> {
    let at: Vec<&Entry> = entries.iter().filter(|e| path_of(e) == wanted).collect();
    if at.is_empty() {
        entries.iter().filter(|e| e.name == wanted).collect()
    } else {
        at
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(args: &[&str]) -> Request {
        parse(args.iter().map(|s| s.to_string()))
    }

    #[test]
    fn options_are_read_in_order_and_others_skipped() {
        let r = read(&[
            "-psn_0_1",
            "--session",
            "Lab/web 01",
            "--workspace=Night shift",
            "--sessions",
            "x",
            "--session=a=b",
        ]);
        assert_eq!(
            r.open,
            [
                Open::Session("Lab/web 01".into()),
                Open::Workspace("Night shift".into()),
                Open::Session("a=b".into()),
            ]
        );
        assert!(r.incomplete.is_empty() && !r.is_empty());
        assert!(read(&["x", "--other"]).is_empty());
        // A missing name is said, and never taken from the next option.
        let r = read(&["--session", "--workspace", "w", "--workspace="]);
        assert_eq!(r.open, [Open::Workspace("w".into())]);
        assert_eq!(r.incomplete, ["--session", "--workspace"]);
    }

    #[test]
    fn a_session_is_its_path_or_a_name_only_it_has() {
        let entry = |folder: &[&str], name: &str| Entry {
            name: name.into(),
            folder: folder.iter().map(|s| s.to_string()).collect(),
            ..Entry::default()
        };
        let all = [
            entry(&["Lab"], "web"),
            entry(&["Prod", "EU"], "web"),
            entry(&[], "web"),
            entry(&["Lab"], "db"),
        ];
        let found = |w: &str| {
            sessions(&all, w)
                .into_iter()
                .map(path_of)
                .collect::<Vec<_>>()
        };
        assert_eq!(found("Prod/EU/web"), ["Prod/EU/web"]);
        assert_eq!(found("web"), ["web"], "the one outside folders");
        assert_eq!(found("db"), ["Lab/db"]);
        assert_eq!(sessions(&all[..2], "web").len(), 2, "both, so the app asks");
        assert!(found("Web").is_empty() && found("EU/web").is_empty());
    }
}
