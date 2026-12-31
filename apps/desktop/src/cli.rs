//! What to open, said on the command line (discussion #464): `myxterm --session "Folder/Name"` and
//! `myxterm --workspace "Name"`, each as often as needed. A MyXterm that is running gets the names and adds tabs that wait
//! for Connect (`handover`). Otherwise, or with `--new`, this start opens a window that neither restores nor remembers
//! the last session; there PROD sessions and a workspace's tabs wait for Connect, as everywhere.

use myxterm_sessions::Entry;
use std::sync::OnceLock;

/// What `--help` prints. Every other argument is for MyXterm's own helpers.
pub(crate) const HELP: &str = "\
Usage: myxterm --link <address>
       myxterm [--new] [--session <folder/name>]... [--workspace <name>]... [--folder <path>]...
               [--drop-terminal]

  --session <folder/name>  open a saved session; the name alone is enough if only one session has it.
                           For a name that starts with --, write --session=<name>.
  --workspace <name>       open a saved workspace
  --folder <path>          open a local terminal in that folder, always in a new window
  --link <address>         ask in MyXterm whether to open an ssh:// or telnet:// link: for programs that hand
                           over links. It counts only as the first option, and nothing after it is read.
  --new                    open them in a separate MyXterm, also when one is running
  --drop-terminal          show the drop-down terminal of the MyXterm that is running, or hide it: for a
                           shortcut of the desktop, where a program can't have a key of its own. It is
                           turned on in Settings, Terminal.

If MyXterm is running, it adds them as tabs that wait for Connect, behind the tab in front.
Otherwise a new window opens: sessions connect, except production sessions and those with
a startup command; the tabs of a workspace wait for Connect.

Exit codes, when a running MyXterm was asked:
  0  sent; a name it doesn't know is said in its window, and one that is just closing may not open it
  2  a name is missing after an option
  3  no confirmation (it may still open the tabs), or it takes no requests
  4  refused, for the reason printed
On Windows, use `start /wait myxterm ...` in a script to get the code.

  --version                print the version
  --paths                  print where MyXterm keeps its files
  --help                   print this text
"; // l10n: not-ui command line output

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Open {
    Session(String),
    Workspace(String),
    /// A local terminal in this folder (APP-109). Never handed to a running MyXterm.
    Folder(String),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Request {
    pub open: Vec<Open>,
    /// `--new`: never in the MyXterm that is running.
    pub new: bool,
    /// Options without a name after them.
    pub incomplete: Vec<&'static str>,
    /// `--drop-terminal`: what the drop-down terminal's key does (TERM-101).
    pub drop_terminal: bool,
    /// `--link`: the link as `link_card::clean` left it, empty if it can't be read.
    pub link: Option<String>,
}

impl Request {
    pub fn is_empty(&self) -> bool {
        !self.names() && !self.drop_terminal && self.link.is_none()
    }

    /// Whether this start needs a window of its own: `--new`, or a folder.
    pub fn own_window(&self) -> bool {
        self.new || self.open.iter().any(|o| matches!(o, Open::Folder(_)))
    }

    /// Whether sessions, workspaces or folders are asked for.
    fn names(&self) -> bool {
        !(self.open.is_empty() && self.incomplete.is_empty())
    }
}

/// Reads the arguments (without the program's own name). Others are skipped, as before: the OS adds some of its own.
pub(crate) fn parse(args: impl IntoIterator<Item = String>) -> Request {
    type Make = fn(String) -> Open;
    const OPTIONS: [(&str, Make); 3] = [
        ("--session", Open::Session),
        ("--workspace", Open::Workspace),
        (myxterm_shortcut::explorer::OPTION, Open::Folder),
    ];
    let mut out = Request::default();
    let mut args = args.into_iter().peekable();
    // A stranger wrote the link: whatever follows it is no option of the user's.
    if args.next_if(|a| a == myxterm_links::OPTION).is_some() {
        out.link = args.next().map(|l| crate::workspace::link_card::clean(&l));
        return out;
    }
    while let Some(a) = args.next() {
        if a == "--new" {
            out.new = true;
            continue;
        }
        if a == crate::workspace::DROP_SWITCH {
            out.drop_terminal = true;
            continue;
        }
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
    REQUEST.get().filter(|r| r.names())
}

/// Whether this process was started to show the drop-down terminal, with no MyXterm running that could.
pub(crate) fn drop_asked() -> bool {
    REQUEST.get().is_some_and(|r| r.drop_terminal)
}

/// The link this process was started with, with no MyXterm running that took it.
pub(crate) fn link_asked() -> Option<String> {
    REQUEST.get().and_then(|r| r.link.clone())
}

/// `Folder/Sub/Name`, how a session is written on the command line.
pub(crate) fn path_of(e: &Entry) -> String {
    let mut parts: Vec<&str> = e.folder.iter().map(String::as_str).collect();
    parts.push(&e.name);
    parts.join("/")
}

/// Before a session's id, in a shortcut MyXterm made (SESS-103).
pub(crate) const BY_ID: &str = "id:"; // l10n: not-ui command line

/// The saved sessions `wanted` means: the one with that id ([`BY_ID`]), else those at exactly that path, else those with
/// exactly that name. Letter case counts, and nothing similar is ever taken instead. After [`BY_ID`] a name never counts:
/// a session named like another one's id would take over its shortcut.
pub(crate) fn sessions<'a>(entries: &'a [Entry], wanted: &str) -> Vec<&'a Entry> {
    if let Some(id) = wanted.strip_prefix(BY_ID) {
        return (entries.iter())
            .filter(|e| !id.is_empty() && e.id == id)
            .collect();
    }
    let at: Vec<&Entry> = entries.iter().filter(|e| path_of(e) == wanted).collect();
    if !at.is_empty() {
        return at;
    }
    entries.iter().filter(|e| e.name == wanted).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What Explorer's entry starts (APP-109), and that it never goes to a MyXterm that is running.
    #[test]
    fn a_folder_gets_a_window_of_its_own() {
        let r = read(&["--folder", r"C:\Lab 1\."]);
        assert_eq!(r.open, [Open::Folder(r"C:\Lab 1\.".into())]);
        assert!(r.own_window() && !r.new && !r.is_empty());
        assert_eq!(read(&["--folder"]).incomplete, ["--folder"]);
        assert!(!read(&["--session", "a"]).own_window());
    }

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
        assert!(read(&["x", "--other", "--new"]).is_empty());
        assert!(read(&["--session", "a", "--new"]).new && !r.new);
        // A missing name is said, and never taken from the next option.
        let r = read(&["--session", "--workspace", "w", "--workspace="]);
        assert_eq!(r.open, [Open::Workspace("w".into())]);
        assert_eq!(r.incomplete, ["--session", "--workspace"]);
        // TERM-101: handed over on its own, and no session's or workspace's start.
        let r = read(&["--drop-terminal"]);
        assert!(r.drop_terminal && !r.is_empty() && !r.names());
        assert!(!read(&["--new"]).drop_terminal);
    }

    /// SESS-004: whoever wrote the link gives MyXterm no other option, whatever Windows makes of its quotes.
    #[test]
    fn after_a_link_nothing_is_read() {
        let r = read(&[
            "--link",
            "ssh://ops:pw@web.example/",
            "--folder",
            "x",
            "--new",
        ]);
        assert_eq!(r.link.as_deref(), Some("ssh://ops:@web.example:22"));
        let only = Request {
            link: r.link.clone(),
            ..Request::default()
        };
        assert_eq!(r, only);
        assert!(!r.is_empty() && !r.names() && !r.own_window());
        assert_eq!(read(&["--link", "file:///x"]).link.as_deref(), Some(""));
        assert_eq!(read(&["--link"]), Request::default(), "a start without one");
        let r = read(&["--session", "a", "--link", "ssh://web.example"]);
        assert_eq!((r.link, r.open.len()), (None, 1));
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
