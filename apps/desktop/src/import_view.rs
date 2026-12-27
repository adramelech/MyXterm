//! Session > Import from MobaXterm / PuTTY / SecureCRT (REG-025, MOBA-129): read and parse the chosen file or folder,
//! show what would be saved (counts, folders, what is skipped and why), and write only after Import (RC1 S12.01: the
//! import used to be saved as soon as the file was chosen, with the counts only in a toast afterwards). Passwords are
//! never taken here; those of a MobaXterm file are offered in a step of their own ([`crate::moba_passwords`]).
//! Imported log settings can't point outside the app's log folder.

use super::*;
use myxterm_l10n::{tr, trn};
use myxterm_sessions::code_page::{self, CodePage};
use myxterm_sessions::mobaxterm::{self, Skipped};
use std::sync::Arc;

use crate::moba_passwords::Offer;
use myxterm_sessions::moba_saved;

/// A parsed import waiting for Import / Cancel. Nothing of it is saved until then.
#[derive(Clone)]
pub(super) struct PendingImport {
    pub source: ImportSource,
    pub entries: Vec<Entry>,
    pub skipped: Vec<Skipped>,
    pub unsupported: Vec<String>,
    pub passwords: usize,
    /// Left out already: sessions of a table that are saved under another ID.
    pub known: usize,
    /// Passwords that "Passwords from MobaXterm" can offer after the sessions are saved (VAULT-103).
    pub offer: Option<Arc<Offer>>,
    /// The file wasn't Unicode (issue #431): it can be read again with another code page.
    pub legacy: Option<Legacy>,
}

/// A MobaXterm file in a Windows code page, as read from disk, and the one its names are read with now.
#[derive(Clone)]
pub(super) struct Legacy {
    bytes: Arc<[u8]>,
    page: CodePage,
    /// Where the file is: MobaXterm's key paths can be relative to its drive.
    from: Arc<std::path::Path>,
}

/// The key file behind a path as MobaXterm writes it, if this computer has it. Only on Windows, where such a path means
/// something, and only on a drive letter: asking for a file on `\\server\share` would sign in to a server that the
/// imported file names. The key itself isn't read.
fn moba_key(
    raw: &str,
    windows: bool,
    file: &std::path::Path,
    home: Option<&std::path::Path>,
    exists: &dyn Fn(&str) -> bool,
) -> Option<String> {
    if !windows {
        return None;
    }
    let home = || home.and_then(|h| h.to_str());
    let path = if let Some(rest) = raw.strip_prefix("_CurrentDrive_") {
        let drive = file.to_str()?.get(..1)?;
        format!("{drive}{rest}")
    } else if let Some(rest) = raw.strip_prefix("_ProfileDir_") {
        format!("{}{rest}", home()?)
    } else if let Some(rest) = raw.strip_prefix("_MyDocuments_") {
        format!("{}\\Documents{rest}", home()?)
    } else {
        raw.to_string()
    };
    let b = path.as_bytes();
    let on_a_drive = b.len() > 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'\\';
    (on_a_drive && exists(&path)).then_some(path)
}

/// The settings file of an installed MobaXterm (Home and Professional installer editions keep it in the roaming
/// profile; seen with 26.7). A portable one keeps it next to its program, which can be anywhere.
fn installed_moba_ini(
    appdata: Option<std::path::PathBuf>,
    is_file: &dyn Fn(&std::path::Path) -> bool,
) -> Option<std::path::PathBuf> {
    let p = appdata?.join("MobaXterm").join("MobaXterm.ini");
    is_file(&p).then_some(p)
}

/// Where a program keeps what MyXterm can import, in a sentence or two.
fn where_to_find(source: ImportSource) -> Vec<String> {
    let lines: &[&str] = match source {
        ImportSource::MobaXterm => &[
            tr!(
                "Choose MobaXterm.ini. The portable edition keeps it next to MobaXterm.exe, an installed one in %APPDATA%\\MobaXterm."
            ),
            tr!(
                "Or, in MobaXterm, right-click User sessions, export the sessions and choose that .mxtsessions file."
            ),
        ],
        ImportSource::Putty => &[
            tr!(
                "On Windows PuTTY keeps its sessions in the registry. This command saves them to a file you can choose here:"
            ),
            // l10n: not-ui a command
            r"reg export HKCU\Software\SimonTatham\PuTTY\Sessions putty.reg",
            tr!("On Linux and macOS choose the folder ~/.putty/sessions."),
        ],
        ImportSource::SecureCrt => &[tr!(
            "In SecureCRT, Tools > Export Settings… saves an XML file. Or choose SecureCRT's Config folder."
        )],
        ImportSource::Xshell => &[tr!(
            "Choose a .xsh file or Xshell's Sessions folder, in your Documents under NetSarang Computer."
        )],
        ImportSource::WindTerm => &[tr!(
            "Choose the file user.sessions in WindTerm's folder, under .wind/profiles."
        )],
        ImportSource::Other => &[
            tr!("Choose a file or folder of one of these programs; MyXterm sees which it is."),
            tr!("mRemoteNG: confCons.xml, in %APPDATA%\\mRemoteNG (Windows)."),
            tr!("Remmina: the folder ~/.local/share/remmina (Linux)."),
            tr!(
                "Tabby: config.yaml, in %APPDATA%\\tabby, ~/.config/tabby or ~/Library/Application Support/tabby."
            ),
            tr!("electerm: the file made by exporting the bookmarks."),
            tr!("Remote Desktop: one .rdp file, or a folder of them."),
            tr!("Remote Desktop Connection Manager: its .rdg file."),
            tr!("KiTTY: its Sessions folder, or a registry export. SuperPuTTY: Sessions.XML."),
            tr!("Termius and other lists: save them as a CSV table."),
        ],
        // Recognised in "Other programs…", which has the card.
        ImportSource::Kitty
        | ImportSource::SuperPutty
        | ImportSource::MRemoteNg
        | ImportSource::Remmina
        | ImportSource::Tabby
        | ImportSource::Electerm
        | ImportSource::Rdp
        | ImportSource::RdcMan => &[],
        ImportSource::Csv => &[
            tr!(
                "Any table saved as CSV, one session a line. The first line names the columns; only host is needed."
            ),
            // l10n: not-ui column names of the file
            "name, folder, type, host, port, user, jump, key, environment, notes",
        ],
    };
    lines.iter().map(|l| l.to_string()).collect()
}

/// The program keeps its sessions in a folder, and can export them to a file.
fn file_or_folder(source: ImportSource) -> bool {
    matches!(
        source,
        ImportSource::Putty | ImportSource::SecureCrt | ImportSource::Xshell | ImportSource::Other
    )
}

/// What the file dialog offers: (files, folders). Windows and Linux have no dialog for both (`mixed`): asked for both,
/// it shows folders only, so there the card has a button for each (BUG-235).
fn pick_kinds(source: ImportSource, second: bool, mixed: bool) -> (bool, bool) {
    match (file_or_folder(source), mixed) {
        (true, true) => (true, true),
        (true, false) => (!second, second),
        (false, _) => (true, false),
    }
}

/// The first card of an import: where the file is, and a button to choose it.
fn pick_card(
    source: ImportSource,
    found: Option<std::path::PathBuf>,
    mixed: bool,
) -> sidebar_tree::Confirm {
    let lines = match &found {
        Some(p) => vec![
            tr!("MobaXterm on this computer keeps its sessions here:").to_string(),
            p.display().to_string(),
        ],
        None => where_to_find(source),
    };
    let alt = if matches!(source, ImportSource::Csv) {
        Some(tr!("Save a template…"))
    } else if file_or_folder(source) && !mixed {
        Some(tr!("Choose folder…"))
    } else {
        found.is_some().then(|| tr!("Another file…"))
    };
    sidebar_tree::Confirm {
        title: match source {
            ImportSource::Other => tr!("Import from another program").into(),
            _ => tr!("Import from {source}", source = source.name()),
        },
        lines,
        prod: 0,
        button: if found.is_some() {
            tr!("Read this file").into()
        } else {
            tr!("Choose file…").into()
        },
        alt: alt.map(Into::into),
        action: sidebar_tree::ConfirmAction::PickImport(source, found),
        // Reading saves nothing: the summary asks before anything is written.
        at: sidebar_tree::Stop::Confirm,
    }
}

impl PendingImport {
    /// The sessions of a MobaXterm file. `chosen`: the code page the user picked; otherwise the likeliest one.
    fn mobaxterm(
        bytes: Arc<[u8]>,
        chosen: Option<CodePage>,
        from: Arc<std::path::Path>,
    ) -> PendingImport {
        let (text, page) = code_page::read(&bytes, chosen, code_page::system());
        // Many sessions share one key: each path is looked up once.
        let seen = std::cell::RefCell::new(std::collections::HashMap::new());
        let home = crate::platform::home_dir();
        let p = mobaxterm::parse_with_keys(&text, &|raw| {
            seen.borrow_mut()
                .entry(raw.to_string())
                .or_insert_with(|| {
                    moba_key(raw, cfg!(windows), &from, home.as_deref(), &|p| {
                        std::fs::metadata(p).is_ok_and(|m| m.is_file())
                    })
                })
                .clone()
        });
        let saved = moba_saved::from_ini(&text);
        let count = saved.credentials.len() + saved.passwords;
        let offer = Offer::new(saved, p.refs, &p.entries).map(Arc::new);
        PendingImport {
            source: ImportSource::MobaXterm,
            entries: p.entries,
            skipped: p.skipped,
            unsupported: p.unsupported_fields,
            passwords: count,
            known: 0,
            offer,
            legacy: page.map(|page| Legacy { bytes, page, from }),
        }
    }

    /// The line that says how the names were read, with a few of them to judge by. Nothing when the file is Unicode or
    /// every name is plain ASCII, which all code pages read alike.
    fn encoding_line(&self) -> Option<String> {
        let page = self.legacy.as_ref()?.page;
        let mut names: Vec<&str> = Vec::new();
        for n in self
            .entries
            .iter()
            .flat_map(|e| std::iter::once(&e.name).chain(&e.folder))
        {
            if !n.is_ascii() && !names.contains(&n.as_str()) {
                names.push(n);
                if names.len() == 3 {
                    break;
                }
            }
        }
        (!names.is_empty()).then(|| {
            tr!(
                "Names are read as {encoding}: {names}. If they look wrong, try another encoding.",
                encoding = page_name(page),
                names = names.join(", ")
            )
        })
    }
}

/// A code page as people know it: the languages, then Windows' number.
fn page_name(page: CodePage) -> String {
    let what = match page.number() {
        1250 => tr!(ctx = "text encoding", "Central European"),
        1251 => tr!(ctx = "text encoding", "Cyrillic"),
        1253 => tr!(ctx = "text encoding", "Greek"),
        1254 => tr!(ctx = "text encoding", "Turkish"),
        1255 => tr!(ctx = "text encoding", "Hebrew"),
        1256 => tr!(ctx = "text encoding", "Arabic"),
        1257 => tr!(ctx = "text encoding", "Baltic"),
        1258 => tr!(ctx = "text encoding", "Vietnamese"),
        874 => tr!(ctx = "text encoding", "Thai"),
        932 => tr!(ctx = "text encoding", "Japanese"),
        936 => tr!(ctx = "text encoding", "Simplified Chinese"),
        949 => tr!(ctx = "text encoding", "Korean"),
        950 => tr!(ctx = "text encoding", "Traditional Chinese"),
        _ => tr!(ctx = "text encoding", "Western European"),
    };
    format!("{what} ({})", page.number())
}

/// The new sessions that open ports when they connect, and which.
fn forwards_line(new: &[(String, Vec<myxterm_sessions::SessionForward>)]) -> Option<String> {
    const SHOWN: usize = 3;
    let some = |all: Vec<String>, between: &str| {
        let more = all.len().saturating_sub(SHOWN);
        let shown = all[..all.len() - more].join(between);
        if more > 0 {
            tr!("{names} and {more} more", names = shown, more = more)
        } else {
            shown
        }
    };
    let one = |(name, rules): &(String, Vec<myxterm_sessions::SessionForward>)| {
        let rules = rules.iter().map(|r| r.label()).collect();
        let name = myxterm_ssh::keys::display_safe(name);
        format!("{name} ({})", some(rules, ", "))
    };
    (!new.is_empty()).then(|| {
        trn!(
            n = new.len(),
            one = "{n} new session brings port forwardings: {list}. They start when it connects and listen on this computer only. Check that you want them.",
            other = "{n} new sessions bring port forwardings: {list}. They start when a session connects and listen on this computer only. Check that you want them.",
            list = some(new.iter().map(one).collect(), "; ")
        )
    })
}

/// The summary's lines, before anything is saved. `preview`: what the store would do with the entries.
pub(super) fn summary_lines(
    p: &PendingImport,
    preview: &myxterm_sessions::ImportPreview,
) -> Vec<String> {
    let n = preview.counts.added;
    let mut lines = Vec::new();
    let folders = &preview.folders;
    let sessions = trn!(
        ctx = "import summary",
        n = n,
        one = "{n} new session",
        other = "{n} new sessions"
    );
    let first = if folders.is_empty() {
        tr!("{sessions}, at the top level.", sessions = sessions)
    } else {
        let names: Vec<String> = folders.iter().take(3).map(|f| f.join(" / ")).collect();
        let more = folders.len().saturating_sub(3);
        let names = names.join(", ");
        let names = if more > 0 {
            tr!("{names} and {more} more", names = names, more = more)
        } else {
            names
        };
        let place = trn!(
            n = folders.len(),
            one = "in {n} folder: {names}.",
            other = "in {n} folders: {names}.",
            names = names
        );
        tr!(
            ctx = "import summary",
            "{sessions} {place}",
            sessions = sessions,
            place = place
        )
    };
    lines.push(first);
    lines.extend(p.encoding_line());
    lines.extend(forwards_line(&preview.forwards));
    let dup = preview.counts.duplicates + p.known;
    if dup > 0 {
        lines.push(trn!(
            n = dup,
            one = "{n} already saved: left as it is.",
            other = "{n} already saved: left as they are."
        ));
    }
    if matches!(p.source, ImportSource::Csv) {
        lines.extend(skipped_lines(&p.skipped));
    } else if !p.skipped.is_empty() {
        lines.extend(unreadable_line(&p.skipped));
        // "2 Serial, 1 Telnet, 1 malformed", most first, then by name.
        let mut kinds: std::collections::BTreeMap<&str, usize> = Default::default();
        for s in p.skipped.iter().filter(|s| !unreadable(s)) {
            *kinds.entry(s.kind.as_str()).or_default() += 1;
        }
        let mut kinds: Vec<(&str, usize)> = kinds.into_iter().collect();
        kinds.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
        let list: Vec<String> = kinds.iter().map(|(k, c)| format!("{c} {k}")).collect();
        let n: usize = kinds.iter().map(|(_, c)| c).sum();
        if n > 0 {
            lines.push(trn!(
                n = n,
                one = "{n} skipped ({kinds}): these session types aren't imported yet.",
                other = "{n} skipped ({kinds}): these session types aren't imported yet.",
                kinds = list.join(", ")
            ));
        }
    }
    if !p.unsupported.is_empty() {
        let shown: Vec<&str> = p.unsupported.iter().take(3).map(String::as_str).collect();
        let more = p.unsupported.len().saturating_sub(3);
        let shown = shown.join("; ");
        let list = if more > 0 {
            tr!("{shown}; and {more} more", shown = shown, more = more)
        } else {
            shown
        };
        lines.push(tr!("Not applied: {list}.", list = list));
    }
    let logs = preview.counts.log_reset;
    if logs > 0 {
        lines.push(trn!(
            n = logs,
            one = "{n} log setting pointed outside the app's log folder: reset to it.",
            other = "{n} log settings pointed outside the app's log folder: reset to it."
        ));
    }
    lines.push(if p.offer.is_some() {
        tr!("Saved passwords: MyXterm asks about them in the next step.").to_string()
    } else if p.passwords > 0 {
        trn!(
            n = p.passwords,
            one = "{n} saved password in the file was not read: add it as a credential.",
            other = "{n} saved passwords in the file were not read: add them as credentials."
        )
    } else {
        tr!("No saved passwords were read.").to_string()
    });
    lines
}

/// What was written, how much isn't in it, and that it holds no passwords.
fn exported_text(n: usize, left_out: usize, path: &std::path::Path) -> String {
    let done = trn!(
        n = n,
        one = "{n} session exported to {path}. No passwords are in it.",
        other = "{n} sessions exported to {path}. No passwords are in it.",
        path = path.display()
    );
    if left_out == 0 {
        return done;
    }
    let left = trn!(
        n = left_out,
        one = "{n} left out: a table can't hold local shells, serial ports, web pages, FTP or S3.",
        other =
            "{n} left out: a table can't hold local shells, serial ports, web pages, FTP or S3."
    );
    format!("{done} {left}")
}

/// The first three with the reason, and how many more.
fn named<'a>(skipped: impl ExactSizeIterator<Item = &'a Skipped>) -> String {
    let more = skipped.len().saturating_sub(3);
    let shown: Vec<String> = skipped
        .take(3)
        .map(|s| format!("{} ({})", s.name, s.reason))
        .collect();
    let shown = shown.join("; ");
    if more > 0 {
        tr!("{shown}; and {more} more", shown = shown, more = more)
    } else {
        shown
    }
}

fn unreadable(s: &Skipped) -> bool {
    s.kind == myxterm_sessions::putty::UNREADABLE
}

/// Files and folders this computer wouldn't let us read (BUG-236): the rest of the folder came in.
fn unreadable_line(skipped: &[Skipped]) -> Option<String> {
    let bad: Vec<&Skipped> = skipped.iter().filter(|s| unreadable(s)).collect();
    (!bad.is_empty()).then(|| {
        trn!(
            n = bad.len(),
            one = "{n} couldn't be read: {list}.",
            other = "{n} couldn't be read: {list}.",
            list = named(bad.iter().copied())
        )
    })
}

/// The lines of a table that were left out, with the reason: the user can put them right and import again.
fn skipped_lines(skipped: &[Skipped]) -> Option<String> {
    let list = named(skipped.iter());
    (!skipped.is_empty()).then(|| {
        trn!(
            n = skipped.len(),
            one = "{n} line left out: {list}.",
            other = "{n} lines left out: {list}.",
            list = list
        )
    })
}

/// The chosen file or folder, read and parsed. Nothing is saved.
fn parse_import(source: ImportSource, path: &std::path::Path) -> Result<PendingImport, String> {
    use myxterm_sessions::detect::{self, Program, Read};
    use myxterm_sessions::{csv, putty, securecrt, windterm, xshell};
    let unread = |e: std::io::Error| tr!("Couldn't read {path}: {e}", path = path.display(), e = e);
    let moba = |bytes: Vec<u8>| PendingImport::mobaxterm(bytes.into(), None, path.into());
    let failed =
        |e: putty::ImportError| tr!("Couldn't import {path}: {e}", path = path.display(), e = e);
    let mut source = source;
    let result = match source {
        ImportSource::MobaXterm => return std::fs::read(path).map_err(unread).map(moba),
        ImportSource::Other => match detect::read(path).map_err(failed)? {
            Read::MobaXterm(bytes) => return Ok(moba(bytes)),
            Read::Sessions(program, import) => {
                source = match program {
                    Program::MobaXterm => ImportSource::MobaXterm,
                    Program::Putty => ImportSource::Putty,
                    Program::Kitty => ImportSource::Kitty,
                    Program::SuperPutty => ImportSource::SuperPutty,
                    Program::SecureCrt => ImportSource::SecureCrt,
                    Program::Xshell => ImportSource::Xshell,
                    Program::WindTerm => ImportSource::WindTerm,
                    Program::MRemoteNg => ImportSource::MRemoteNg,
                    Program::Remmina => ImportSource::Remmina,
                    Program::Tabby => ImportSource::Tabby,
                    Program::Electerm => ImportSource::Electerm,
                    Program::Rdp => ImportSource::Rdp,
                    Program::RdcMan => ImportSource::RdcMan,
                    Program::Csv => ImportSource::Csv,
                };
                Ok(import)
            }
        },
        _ if path.is_dir() => match source {
            ImportSource::Putty => putty::parse_unix_dir(path),
            ImportSource::Xshell => xshell::parse_dir(path),
            _ => securecrt::parse_ini_dir(path),
        },
        _ => {
            let bytes = std::fs::read(path).map_err(unread)?;
            match source {
                ImportSource::Putty => putty::parse_reg(&bytes),
                ImportSource::Xshell => {
                    let name = path.file_stem().unwrap_or_default();
                    xshell::parse_session(&name.to_string_lossy(), &bytes)
                }
                ImportSource::WindTerm => windterm::parse(&bytes),
                ImportSource::Csv => csv::parse(&bytes),
                _ => securecrt::parse_xml(&bytes),
            }
        }
    };
    let p = result.map_err(failed)?;
    Ok(PendingImport {
        source,
        entries: p.entries,
        skipped: p.skipped,
        unsupported: p.unsupported_fields,
        passwords: p.saved_passwords,
        known: 0,
        offer: None,
        legacy: None,
    })
}

/// Writes a file the user picked a place for: a new one beside it first, then its name.
async fn save_file(path: std::path::PathBuf, bytes: Vec<u8>) -> Result<(), String> {
    use std::io::Write as _;
    myxterm_sessionlog::save_atomic(&path, |w| w.write_all(&bytes))
        .map_err(|e| tr!("Couldn't write {path}: {e}", path = path.display(), e = e))
}

impl Workspace {
    /// Asks for a place and writes `bytes` there; then says `done`.
    pub(super) fn save_as(
        &mut self,
        name: &str,
        bytes: Vec<u8>,
        done: impl FnOnce(&std::path::Path) -> String + 'static,
        cx: &mut Context<Self>,
    ) {
        let dir = crate::platform::home_dir().unwrap_or_else(std::env::temp_dir);
        let rx = cx.prompt_for_new_path(&dir, Some(name));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(path))) = rx.await else { return };
            let written = cx.background_spawn(save_file(path.clone(), bytes)).await;
            let _ = this.update(cx, |ws, cx| {
                match written {
                    Ok(()) => ws.info = Some(done(&path)),
                    Err(e) => ws.banner = Some(e),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// "Save a template…": the header and one example line.
    pub(super) fn save_csv_template(&mut self, cx: &mut Context<Self>) {
        self.save_as(
            "myxterm-sessions-template.csv", // l10n: not-ui file name
            myxterm_sessions::csv::template().into_bytes(),
            |p| {
                tr!(
                    "Template saved to {path}. Fill it in, then import it here.",
                    path = p.display()
                )
            },
            cx,
        );
    }

    /// The saved sessions as a table. Never a password: sessions don't hold any.
    pub(super) fn export_csv(&mut self, cx: &mut Context<Self>) {
        self.menu = None;
        let entries = self.store.as_ref().map_or(&[][..], |s| s.entries());
        let (text, left_out) = myxterm_sessions::csv::export(entries);
        let n = entries.len() - left_out;
        if n == 0 {
            self.info = Some(tr!("There are no saved sessions to export as a table.").into());
            cx.notify();
            return;
        }
        self.save_as(
            "myxterm-sessions.csv", // l10n: not-ui file name
            text.into_bytes(),
            move |p| exported_text(n, left_out, p),
            cx,
        );
    }

    pub(super) fn import_mobaxterm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.import_sessions(ImportSource::MobaXterm, window, cx)
    }

    /// File > Import: MobaXterm (.mxtsessions / MobaXterm.ini), PuTTY (registry export .reg, or the ~/.putty
    /// sessions folder), SecureCRT (XML export, or its Config folder), Xshell (.xsh or its Sessions folder), WindTerm
    /// (user.sessions), a CSV table. First a card that says where the file is; an installed MobaXterm's own file is offered.
    pub(super) fn import_sessions(
        &mut self,
        source: ImportSource,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.menu = None;
        if let Some(page) = myxterm_package_identity::ansi_code_page().and_then(CodePage::new) {
            code_page::set_system(page);
        }
        let found = match source {
            ImportSource::MobaXterm if cfg!(windows) => {
                installed_moba_ini(std::env::var_os("APPDATA").map(Into::into), &|p| {
                    p.is_file()
                })
            }
            _ => None,
        };
        let card = pick_card(source, found, cx.can_select_mixed_files_and_dirs());
        self.ask(card, window, cx);
    }

    /// The system's file dialog for an import. `second`: the card's other button asked for it.
    pub(super) fn pick_import(
        &mut self,
        source: ImportSource,
        second: bool,
        cx: &mut Context<Self>,
    ) {
        let prompt = match source {
            ImportSource::MobaXterm => tr!("Import MobaXterm sessions"),
            ImportSource::Putty => tr!("Import PuTTY sessions (.reg or sessions folder)"),
            ImportSource::SecureCrt => tr!("Import SecureCRT sessions (XML or Config folder)"),
            ImportSource::Xshell => tr!("Import Xshell sessions (.xsh or Sessions folder)"),
            ImportSource::WindTerm => tr!("Import WindTerm sessions (user.sessions)"),
            ImportSource::Csv => tr!("Import a CSV table"),
            _ => tr!("Import from another program"),
        };
        let (files, directories) = pick_kinds(source, second, cx.can_select_mixed_files_and_dirs());
        let rx = cx.prompt_for_paths(gpui::PathPromptOptions {
            files,
            directories,
            multiple: false,
            prompt: Some(gpui::SharedString::new_static(prompt)),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            if let Some(path) = paths.into_iter().next() {
                let _ = this.update(cx, |ws, cx| ws.read_import(source, path, cx));
            }
        })
        .detach();
    }

    /// Reads and parses the file or folder off the UI thread, then shows the summary.
    pub(super) fn read_import(
        &mut self,
        source: ImportSource,
        path: std::path::PathBuf,
        cx: &mut Context<Self>,
    ) {
        // The import's question is the main window's (issue #342, Fable M-5: not tied to the window that asked).
        cx.spawn(async move |this, cx| {
            let parsed = cx
                .background_spawn(async move { parse_import(source, &path) })
                .await;
            let _ = this.update(cx, |ws, cx| {
                ws.in_main(cx, move |ws, window, cx| match parsed {
                    Ok(p) => ws.ask_import(p, window, cx),
                    Err(e) => {
                        ws.banner = Some(e);
                        cx.notify();
                    }
                })
            });
        })
        .detach();
    }

    /// Shows what the import would save, with Import / Cancel (Cancel has the keyboard). Nothing new to save: says
    /// so and asks nothing.
    fn ask_import(&mut self, mut p: PendingImport, window: &mut Window, cx: &mut Context<Self>) {
        let Some(store) = self.store.as_ref() else {
            self.banner = Some(tr!("Saved sessions are unavailable.").into());
            cx.notify();
            return;
        };
        // A table has no IDs: the same session is known by its name, folder, host, user and port.
        if matches!(p.source, ImportSource::Csv) {
            p.known += myxterm_sessions::csv::drop_known(&mut p.entries, store.entries());
        }
        let preview = store.import_preview(&p.entries);
        let n = preview.counts.added;
        if n == 0 {
            let m = tr!(
                "{source} import: nothing new to save ({dup} already saved, {skipped} skipped).",
                source = p.source.name(),
                dup = preview.counts.duplicates + p.known,
                skipped = p.skipped.len()
            );
            let why = match p.source {
                ImportSource::Csv => skipped_lines(&p.skipped),
                _ => unreadable_line(&p.skipped),
            };
            let m = match why {
                Some(why) => format!("{m} {why}"),
                None => m,
            };
            let offered = self.offer_moba_passwords(p.offer.as_ref(), cx);
            self.info = Some(if offered {
                m
            } else if p.passwords > 0 {
                tr!(
                    ctx = "import summary",
                    "{summary} Its saved passwords were not imported.",
                    summary = m
                )
            } else {
                m
            });
            cx.notify();
            return;
        }
        self.ask(
            sidebar_tree::Confirm {
                title: trn!(
                    n = n,
                    one = "Import {n} session from {source}?",
                    other = "Import {n} sessions from {source}?",
                    source = p.source.name()
                ),
                lines: summary_lines(&p, &preview),
                prod: 0,
                button: tr!("Import {n}", n = n),
                alt: p
                    .encoding_line()
                    .map(|_| tr!("Another encoding").to_string()),
                action: sidebar_tree::ConfirmAction::Import(Box::new(p)),
                at: sidebar_tree::Stop::Cancel,
            },
            window,
            cx,
        );
    }

    /// "Another encoding": the same file read with the next code page, on the same card. The keyboard stays on the
    /// button, so pressing it again goes on through the list and round. A code page that gives only sessions already
    /// saved (an earlier import) is passed over: there would be nothing to ask.
    pub(super) fn import_next_encoding(
        &mut self,
        p: PendingImport,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(Legacy { bytes, page, from }), Some(store)) = (p.legacy, self.store.as_ref())
        else {
            return;
        };
        let mut next = page;
        let p = loop {
            next = next.next();
            let p = PendingImport::mobaxterm(bytes.clone(), Some(next), from.clone());
            if next == page || store.import_preview(&p.entries).counts.added > 0 {
                break p;
            }
        };
        self.ask_import(p, window, cx);
        if let Some(c) = self.tree.confirm.as_mut().filter(|c| c.alt.is_some()) {
            c.at = sidebar_tree::Stop::Alt;
        }
    }

    /// Import pressed: one write, then the counts as a toast (or the error as a banner).
    pub(super) fn finish_import(&mut self, p: PendingImport, cx: &mut Context<Self>) {
        let PendingImport {
            source,
            entries,
            skipped,
            unsupported,
            passwords,
            known,
            offer,
            legacy: _,
        } = p;
        let (skipped, unsupported) = (skipped.len(), unsupported.len());
        let (message, warning) = match self.store.as_mut().map(|s| s.import(entries)) {
            Some(Ok((added, dup))) => {
                let offered = self.offer_moba_passwords(offer.as_ref(), cx);
                if !offered {
                    self.in_main(cx, move |ws, window, cx| {
                        ws.offer_mouse_habits(source, window, cx)
                    });
                }
                let added_text = trn!(
                    ctx = "import result",
                    n = added,
                    one = "{n} session added",
                    other = "{n} sessions added"
                );
                let unsupported_text = trn!(
                    ctx = "import result",
                    n = unsupported,
                    one = "{n} unsupported setting not applied",
                    other = "{n} unsupported settings not applied"
                );
                let counts = if matches!(source, ImportSource::Csv) {
                    tr!(
                        "{source} import: {sessions}, {dup} already present, {skipped} left out, {unsupported}.",
                        source = source.name(),
                        sessions = added_text,
                        dup = dup + known,
                        skipped = skipped,
                        unsupported = unsupported_text
                    )
                } else {
                    tr!(
                        "{source} import: {sessions}, {dup} already present, {skipped} skipped (session types not imported yet), {unsupported}.",
                        source = source.name(),
                        sessions = added_text,
                        dup = dup,
                        skipped = skipped,
                        unsupported = unsupported_text
                    )
                };
                let tail = if offered {
                    String::new()
                } else if passwords > 0 {
                    trn!(
                        n = passwords,
                        one = "{n} saved password was not imported: add it as a credential.",
                        other = "{n} saved passwords were not imported: add them as credentials."
                    )
                } else {
                    tr!("No saved passwords were read.").to_string()
                };
                (
                    if tail.is_empty() {
                        counts
                    } else {
                        tr!(
                            ctx = "import result",
                            "{counts} {tail}",
                            counts = counts,
                            tail = tail
                        )
                    },
                    false,
                )
            }
            Some(Err(e)) => (tr!("Couldn't save imported sessions: {e}", e = e), true),
            None => (tr!("Saved sessions are unavailable.").to_string(), true),
        };
        if warning {
            self.banner = Some(message);
        } else {
            self.info = Some(message);
        }
        cx.notify();
    }

    /// Opens "Passwords from MobaXterm" when a saved session can take one of the file's passwords. Whether it does.
    fn offer_moba_passwords(&mut self, offer: Option<&Arc<Offer>>, cx: &mut Context<Self>) -> bool {
        let (Some(offer), Some(store)) = (offer.cloned(), self.store.as_ref()) else {
            return false;
        };
        let targets = offer.targets(store);
        // One at a time: a second sheet would end with the first one's answer.
        if targets.is_empty() || self.moba_sheet.is_some() {
            return false;
        }
        self.in_main(cx, move |ws, window, cx| {
            let ret = window.focused(cx).filter(|h| *h != ws.menu_focus);
            let sheet =
                cx.new(|cx| crate::moba_passwords::MobaSheet::new(&offer, targets, window, cx));
            let sub = ws.hub_subscribe(&sheet, cx, |ws, sheet, ev, window, cx| {
                if let crate::moba_passwords::SheetEvent::Stored(s) = ev {
                    let from_reg = sheet.read(cx).used_reg_file();
                    ws.moba_stored(s, from_reg, cx);
                }
                if let Some((_, ret)) = ws.moba_sheet.take() {
                    match ret {
                        Some(f) => window.focus(&f, cx),
                        None => ws.refocus_active(window, cx),
                    }
                }
                ws.offer_mouse_habits(ImportSource::MobaXterm, window, cx);
                cx.notify();
            });
            ws._subs.push(sub);
            ws.moba_sheet = Some((sheet, ret));
            cx.notify();
        });
        true
    }

    /// Usability review 2026-12-25, finding 4: people who come from MobaXterm or PuTTY copy by selecting and paste
    /// with a right click. Asked once, after their sessions are in, and only while both are as MyXterm ships them.
    fn offer_mouse_habits(
        &mut self,
        source: ImportSource,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let policy = super::settings_page::Policy::current();
        let untouched = !self.copy_on_select
            && self.mouse_paste == crate::app_settings::MousePaste::Off
            && ["copy_on_select", "mouse_paste"]
                .iter()
                .all(|id| policy.lock_of(id).is_none());
        if !untouched
            || !matches!(
                source,
                ImportSource::MobaXterm
                    | ImportSource::Putty
                    | ImportSource::Kitty
                    | ImportSource::SuperPutty
            )
            || self.tree.confirm.is_some()
        {
            return;
        }
        self.ask(
            sidebar_tree::Confirm {
                title: tr!(
                    "Copy and paste with the mouse as in {source}?",
                    source = source.name()
                ),
                lines: vec![
                    tr!("Selecting text in a terminal copies it, and a right click pastes. Text of several lines is still shown first.").into(),
                    if crate::platform::IS_MAC {
                        tr!("PROD tabs don't paste with a right click. ⌘ with a right click still opens the menu. Settings > Terminal changes this at any time.")
                    } else {
                        tr!("PROD tabs don't paste with a right click. Ctrl with a right click still opens the menu. Settings > Terminal changes this at any time.")
                    }
                    .into(),
                ],
                prod: 0,
                button: tr!("Turn on").into(),
                alt: None,
                action: sidebar_tree::ConfirmAction::MouseHabits,
                at: sidebar_tree::Stop::Cancel,
            },
            window,
            cx,
        );
    }

    pub(super) fn use_mouse_habits(&mut self, cx: &mut Context<Self>) {
        self.copy_on_select = true;
        self.mouse_paste = crate::app_settings::MousePaste::RightClick;
        crate::terminal_view::set_copy_on_select(true);
        crate::terminal_view::set_mouse_paste(self.mouse_paste);
        self.save_settings();
        cx.notify();
    }

    /// The passwords are in the keychain: the sessions get them, with one write.
    fn moba_stored(
        &mut self,
        s: &crate::moba_passwords::Stored,
        from_reg: bool,
        cx: &mut Context<Self>,
    ) {
        let (linked, unused) = match self.store.as_mut() {
            Some(store) => crate::moba_passwords::link(store, &s.links),
            None => (
                Err(tr!("saved sessions are unavailable").to_owned()),
                s.credentials(),
            ),
        };
        if !unused.is_empty() {
            // Without a session they would only lie in the keychain.
            drop(crate::vault_io::spawn(move || {
                let _one_at_a_time = crate::vault_io::write_lock();
                let mut store = crate::credentials_view::open_store()?;
                for id in &unused {
                    let _ = store.delete(id);
                    crate::vault_io::forget_details(id);
                }
                Ok::<_, String>(())
            }));
        }
        match linked {
            Ok(n) => {
                let mut text = tr!(
                    "Sessions that have a password from MobaXterm now: {n}.",
                    n = n
                );
                if from_reg {
                    text.push(' ');
                    text.push_str(tr!("Delete the .reg file: your passwords are in it."));
                }
                self.info = Some(text);
            }
            Err(e) => {
                self.banner = Some(tr!(
                    "The passwords weren't imported, because the sessions couldn't be saved: {e}",
                    e = e
                ));
                self.credentials_changed(cx);
                return;
            }
        }
        if let Some((stored, of, e)) = &s.failed {
            self.banner = Some(tr!(
                "The {store} took {stored} of {of} passwords: {e}. Import the file again for the rest.",
                store = crate::credentials_view::store_name(),
                stored = stored,
                of = of,
                e = e
            ));
        }
        self.credentials_changed(cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn skipped(kind: &str) -> Skipped {
        Skipped {
            name: "x".into(),
            kind: kind.into(),
            reason: "not SSH".into(),
        }
    }

    /// RC1 S12.01: before anything is saved the user reads what will happen: counts, folders, what is skipped and
    /// why, settings not applied, log folders reset and passwords not read.
    #[test]
    fn the_summary_says_what_will_be_saved_and_what_not() {
        let p = PendingImport {
            source: ImportSource::MobaXterm,
            entries: Vec::new(),
            skipped: vec![skipped("Serial"), skipped("Telnet"), skipped("Serial")],
            unsupported: vec![
                "X11 forwarding (2 sessions)".into(),
                "Compression (1 session)".into(),
                "Keepalive (4 sessions)".into(),
                "Font (5 sessions)".into(),
            ],
            passwords: 2,
            known: 0,
            offer: None,
            legacy: None,
        };
        let preview = myxterm_sessions::ImportPreview {
            counts: myxterm_sessions::Imported {
                added: 5,
                duplicates: 1,
                log_reset: 1,
            },
            folders: vec![
                vec!["DC".into(), "Core".into()],
                vec!["Lab".into()],
                vec!["Lab".into(), "Old".into()],
                vec!["Z".into()],
            ],
            forwards: Vec::new(),
        };
        assert_eq!(
            summary_lines(&p, &preview),
            [
                "5 new sessions in 4 folders: DC / Core, Lab, Lab / Old and 1 more.",
                "1 already saved: left as it is.",
                "3 skipped (2 Serial, 1 Telnet): these session types aren't imported yet.",
                "Not applied: X11 forwarding (2 sessions); Compression (1 session); Keepalive (4 sessions); and 1 more.",
                "1 log setting pointed outside the app's log folder: reset to it.",
                "2 saved passwords in the file were not read: add them as credentials.",
            ]
        );
        let plain = PendingImport {
            skipped: Vec::new(),
            unsupported: Vec::new(),
            passwords: 0,
            ..p
        };
        let one = myxterm_sessions::ImportPreview {
            counts: myxterm_sessions::Imported {
                added: 1,
                ..Default::default()
            },
            ..Default::default()
        };
        assert_eq!(
            summary_lines(&plain, &one),
            [
                "1 new session, at the top level.",
                "No saved passwords were read.",
            ]
        );
    }

    #[test]
    fn a_mobaxterm_key_path_is_found_only_where_it_means_something() {
        use std::path::Path;
        let asked = std::cell::RefCell::new(Vec::new());
        let key = |raw: &str, windows: bool| {
            moba_key(
                raw,
                windows,
                Path::new("D:\\Tools\\MobaXterm.ini"),
                Some(Path::new("C:\\Users\\u")),
                &|p| {
                    asked.borrow_mut().push(p.to_string());
                    !p.contains("missing")
                },
            )
        };
        for (raw, file) in [
            ("_CurrentDrive_:\\keys\\id", "D:\\keys\\id"),
            ("_ProfileDir_\\.ssh\\id", "C:\\Users\\u\\.ssh\\id"),
            ("_MyDocuments_\\k.ppk", "C:\\Users\\u\\Documents\\k.ppk"),
            ("E:\\k.ppk", "E:\\k.ppk"),
        ] {
            assert_eq!(key(raw, true).as_deref(), Some(file), "{raw}");
            assert_eq!(key(raw, false), None, "{raw} on macOS and Linux");
        }
        assert_eq!(key("C:\\missing", true), None);
        // Never a question to another computer, or to a folder nobody meant.
        asked.borrow_mut().clear();
        for raw in [
            "\\\\evil.example\\share\\id",
            "//evil.example/share/id",
            "\\\\?\\UNC\\evil.example\\s\\id",
            "_CurrentDrive_\\\\evil.example\\id",
            "id_rsa",
            "C:id",
            "",
        ] {
            assert_eq!(key(raw, true), None, "{raw}");
        }
        assert!(asked.borrow().is_empty(), "{asked:?}");
    }

    #[test]
    fn the_import_card_reads_cyrillic_and_offers_other_encodings() {
        super::hosts_ui_tests::in_profile("workspace::import_view::tests::encoding_child");
    }

    /// Issue #431: names from a Russian Windows are Cyrillic on the card and in the saved sessions; "Another encoding"
    /// reads the same file again and comes round; a Unicode or plain ASCII file has neither the line nor the button.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by the_import_card_reads_cyrillic_and_offers_other_encodings"]
    fn encoding_child(cx: &mut gpui::TestAppContext) {
        let file = |folder: &[u8], name: &[u8]| -> Arc<[u8]> {
            let mut b = b"[Bookmarks]\r\nSubRep=".to_vec();
            b.extend_from_slice(folder);
            b.extend_from_slice(b"\r\n");
            b.extend_from_slice(name);
            b.extend_from_slice(
                b"= #109#0%192.0.2.1%22%admin%%-1%-1%%%22%%0%0%0%%%-1%0%0%0%%1080%%0%0%1#Font\r\n",
            );
            b.into()
        };
        // "Серверы" and "Шлюз" in Windows-1251.
        let bytes = file(b"\xD1\xE5\xF0\xE2\xE5\xF0\xFB", b"\xD8\xEB\xFE\xE7");
        let from: Arc<std::path::Path> = std::path::Path::new("MobaXterm.ini").into();
        let (ws, cx) = super::hosts_ui_tests::open(cx, 0);
        ws.update_in(cx, |ws, window, cx| {
            for ascii in [
                file(b"Servers", b"gw"),
                file("Серверы".as_bytes(), "Шлюз".as_bytes()),
            ] {
                ws.ask_import(
                    PendingImport::mobaxterm(ascii, None, from.clone()),
                    window,
                    cx,
                );
                let c = ws.tree.confirm.take().expect("card");
                assert_eq!(c.alt, None);
                assert!(!c.lines.iter().any(|l| l.contains("Names are read as")));
            }
            ws.ask_import(
                PendingImport::mobaxterm(bytes, None, from.clone()),
                window,
                cx,
            );
            let line = |ws: &Workspace| {
                let c = ws.tree.confirm.as_ref().expect("card");
                assert_eq!(c.alt.as_deref(), Some("Another encoding"));
                c.lines
                    .iter()
                    .find(|l| l.contains("Names are read as"))
                    .cloned()
                    .expect("line")
            };
            let first = line(ws);
            assert!(first.contains("Cyrillic (1251): Шлюз, Серверы."), "{first}");
            for i in 1..=code_page::ALL.len() {
                ws.close_confirm(sidebar_tree::Stop::Alt, window, cx);
                assert_eq!(line(ws) == first, i == code_page::ALL.len(), "{i}");
                assert!(
                    ws.tree
                        .confirm
                        .as_ref()
                        .is_some_and(|c| c.at == sidebar_tree::Stop::Alt)
                );
            }
            assert!(
                ws.store.as_ref().expect("store").entries().is_empty(),
                "nothing saved yet"
            );
            ws.close_confirm(sidebar_tree::Stop::Confirm, window, cx);
        });
        cx.run_until_parked();
        ws.read_with(cx, |ws, _| {
            let store = ws.store.as_ref().expect("store");
            assert_eq!(store.entries()[0].name, "Шлюз");
            assert_eq!(store.entries()[0].folder, ["Серверы"]);
        });
    }

    /// The file is only parsed when chosen; the write happens in `finish_import`, run only by the confirmation's
    /// Import button (fails while choosing the file saved the sessions straight away).
    #[test]
    fn choosing_a_file_saves_nothing_until_import_is_pressed() {
        let src = include_str!("import_view.rs");
        let body = |name: &str| {
            let at = src.find(&format!("fn {name}(")).expect(name);
            &src[at..at + src[at..].find("\n    }\n").unwrap()]
        };
        let parse = &src[src.find("\nfn parse_import(").expect("parse_import")..];
        assert!(!parse[..parse.find("\n}\n").unwrap()].contains(".import("));
        for f in [
            "import_sessions",
            "pick_import",
            "read_import",
            "ask_import",
        ] {
            let b = body(f);
            assert!(
                !b.contains(".import(") && !b.contains("import_counting"),
                "{f}"
            );
        }
        assert!(body("ask_import").contains("ConfirmAction::Import(Box::new(p))"));
        assert!(body("finish_import").contains("s.import(entries)"));
        let tree = include_str!("sidebar_tree.rs");
        assert!(tree.contains(
            "ConfirmAction::Import(p) => {
                    self.backup_before_import(cx, move |ws, cx| ws.finish_import(*p, cx))"
        ));
    }
}

#[cfg(test)]
mod start_tests {
    use super::*;
    use crate::app_settings::MousePaste;
    use gpui::TestAppContext;
    use std::path::{Path, PathBuf};

    #[test]
    fn an_installed_mobaxterm_is_found_only_where_it_is() {
        let base = PathBuf::from("roaming");
        let ini = base.join("MobaXterm").join("MobaXterm.ini");
        let there = |p: &Path| p == ini;
        assert_eq!(
            installed_moba_ini(Some(base.clone()), &there),
            Some(ini.clone())
        );
        assert_eq!(installed_moba_ini(Some(base), &|_| false), None);
        assert_eq!(installed_moba_ini(None, &|_| true), None);
        for s in [
            ImportSource::MobaXterm,
            ImportSource::Putty,
            ImportSource::SecureCrt,
            ImportSource::Xshell,
            ImportSource::WindTerm,
            ImportSource::Csv,
            ImportSource::Other,
        ] {
            assert!(!where_to_find(s).is_empty(), "{}", s.name());
        }
    }

    /// BUG-235: where the system's dialog shows either files or folders, the card has a button for each.
    #[test]
    fn a_file_and_a_folder_can_both_be_chosen_everywhere() {
        for s in [
            ImportSource::Putty,
            ImportSource::SecureCrt,
            ImportSource::Xshell,
        ] {
            let card = pick_card(s, None, false);
            assert_eq!(card.button, "Choose file\u{2026}", "{}", s.name());
            assert_eq!(card.alt.as_deref(), Some("Choose folder\u{2026}"));
            assert_eq!(pick_kinds(s, false, false), (true, false));
            assert_eq!(pick_kinds(s, true, false), (false, true));
            assert_eq!(pick_card(s, None, true).alt, None, "one dialog for both");
            assert_eq!(pick_kinds(s, false, true), (true, true));
        }
        for mixed in [true, false] {
            assert_eq!(pick_card(ImportSource::WindTerm, None, mixed).alt, None);
            assert_eq!(
                pick_kinds(ImportSource::MobaXterm, true, mixed),
                (true, false)
            );
        }
    }

    /// BUG-236: what couldn't be read is named with its reason, apart from the session types nobody imports yet.
    #[test]
    fn unreadable_files_are_named() {
        let skip = |name: &str, kind: &str| Skipped {
            name: name.into(),
            kind: kind.into(),
            reason: "Permission denied".into(),
        };
        let bad = myxterm_sessions::putty::UNREADABLE;
        let all = [skip("DC/a.ini", bad), skip("con", "Serial")];
        assert_eq!(
            unreadable_line(&all).as_deref(),
            Some("1 couldn't be read: DC/a.ini (Permission denied).")
        );
        assert_eq!(unreadable_line(&all[1..]), None);
    }

    /// "Other programs…": the content of the chosen file says whose it is, and the card names that program.
    #[test]
    fn another_programs_file_is_told_by_its_content() {
        let dir = std::env::temp_dir().join(format!("myxterm-other-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let path = dir.join("anything.dat");
        std::fs::write(&path, "full address:s:192.0.2.80\r\n").expect("write");
        let p = parse_import(ImportSource::Other, &path);
        std::fs::write(&path, "nothing known").expect("write");
        let none = parse_import(ImportSource::Other, &path);
        std::fs::remove_dir_all(&dir).ok();
        let Ok(p) = p else {
            panic!("an .rdp file under another name");
        };
        assert_eq!(
            (p.source.name(), p.entries.len()),
            ("Remote Desktop files", 1)
        );
        assert!(none.is_err_and(|e| e.contains("doesn't recognise")));
    }

    #[test]
    fn import_says_where_the_file_is_and_asks_about_the_mouse() {
        super::hosts_ui_tests::in_profile("workspace::import_view::start_tests::start_child");
    }

    /// BUG-269: no question of an import destroys anything, so none has the red button; and its two or three buttons
    /// are always in one language.
    #[test]
    fn import_questions_look_harmless_and_speak_one_language() {
        use super::ButtonKind;
        use myxterm_l10n::{Lang, with_lang};
        for (source, found, mixed) in [
            (ImportSource::Other, None, false),
            (ImportSource::Other, None, true),
            (ImportSource::Csv, None, false),
            (ImportSource::MobaXterm, Some("MobaXterm.ini".into()), false),
        ] {
            let card = || {
                let c = pick_card(source, found.clone(), mixed);
                let kind = c.action.ok_kind();
                assert!(kind == ButtonKind::Primary, "{}", c.button);
                (c.button, c.alt, c.action.cancel_label())
            };
            let (ok, alt, cancel) = card();
            for lang in Lang::SHIPPED.into_iter().filter(|l| *l != Lang::En) {
                let there = with_lang(lang, card);
                assert_ne!(there.0, ok, "{lang:?}");
                assert!(alt.is_none() || there.1 != alt, "{lang:?}");
                assert_ne!(there.2, cancel, "{lang:?}");
            }
        }
    }

    /// The first card saves nothing; after the import the mouse question comes, changes nothing on Cancel, sets both
    /// habits on Turn on, and isn't asked again once they are set.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by import_says_where_the_file_is_and_asks_about_the_mouse"]
    fn start_child(cx: &mut TestAppContext) {
        use sidebar_tree::{ConfirmAction, Stop};
        let (ws, cx) = super::hosts_ui_tests::open(cx, 0);
        let file = |n: usize| {
            format!(
                "[Bookmarks]\r\nSubRep=\r\nImgNum=42\r\nsw{n}= #109#0%192.0.2.{n}%22%admin%%-1%-1%%%22%%0%0%0%%%-1%0%0%0%%1080%%0%0%1#F\r\n"
            )
        };
        ws.update_in(cx, |ws, window, cx| {
            ws.import_sessions(ImportSource::Putty, window, cx);
            let card = ws.tree.confirm.as_ref().expect("the first card");
            assert!(matches!(card.action, ConfirmAction::PickImport(_, None)));
            assert!(card.lines.iter().any(|l| l.contains("reg export")));
            ws.close_confirm(Stop::Cancel, window, cx);
            assert!(ws.tree.confirm.is_none());
            // BUG-234: Tab walks the question's buttons.
            crate::bindings(cx);
            ws.import_sessions(ImportSource::Csv, window, cx);
        });
        cx.run_until_parked();
        let at = |cx: &mut gpui::VisualTestContext| {
            ws.read_with(cx, |ws, _| ws.tree.confirm.as_ref().map(|c| c.at))
        };
        assert_eq!(at(cx), Some(Stop::Confirm));
        cx.simulate_keystrokes("tab");
        assert_eq!(at(cx), Some(Stop::Cancel));
        cx.simulate_keystrokes("shift-tab");
        assert_eq!(at(cx), Some(Stop::Confirm));
        cx.simulate_keystrokes("shift-tab");
        assert_eq!(at(cx), Some(Stop::Alt));
        cx.simulate_keystrokes("escape");
        assert_eq!(at(cx), None);
        // The longest question in the smallest window: its text scrolls, the sheet and its buttons stay inside.
        cx.simulate_resize(gpui::size(px(600.0), px(300.0)));
        ws.update_in(cx, |ws, window, cx| {
            ws.import_sessions(ImportSource::Other, window, cx)
        });
        cx.run_until_parked();
        let sheet = cx.debug_bounds("tree-confirm-sheet").expect("the sheet");
        let lines = cx.debug_bounds("tree-confirm-lines").expect("its text");
        let ok = cx.debug_bounds("tree-confirm-ok").expect("its button");
        assert!(
            sheet.top() >= px(0.0) && sheet.bottom() <= px(300.0),
            "{sheet:?}"
        );
        assert!(lines.size.height > px(40.0), "{lines:?}");
        assert!(ok.top() >= lines.bottom() && ok.bottom() <= sheet.bottom());
        cx.simulate_resize(gpui::size(px(1100.0), px(720.0)));
        cx.simulate_keystrokes("escape");
        let import = |n: usize, cx: &mut gpui::VisualTestContext| {
            let p = PendingImport::mobaxterm(
                file(n).into_bytes().into(),
                None,
                Path::new("MobaXterm.ini").into(),
            );
            ws.update(cx, |ws, cx| ws.finish_import(p, cx));
            cx.run_until_parked();
        };
        let asked = |cx: &mut gpui::VisualTestContext| {
            ws.read_with(cx, |ws, _| {
                matches!(
                    ws.tree.confirm.as_ref().map(|c| &c.action),
                    Some(ConfirmAction::MouseHabits)
                )
            })
        };
        let answer = |stop: Stop, cx: &mut gpui::VisualTestContext| {
            ws.update_in(cx, |ws, window, cx| ws.close_confirm(stop, window, cx));
            ws.read_with(cx, |ws, _| (ws.copy_on_select, ws.mouse_paste))
        };
        import(1, cx);
        assert!(asked(cx));
        assert_eq!(answer(Stop::Cancel, cx), (false, MousePaste::Off));
        import(2, cx);
        assert!(asked(cx));
        assert_eq!(answer(Stop::Confirm, cx), (true, MousePaste::RightClick));
        import(3, cx);
        assert!(!asked(cx), "already on");
        let store = ws.read_with(cx, |ws, _| ws.store.as_ref().map(|s| s.entries().len()));
        assert_eq!(store, Some(3), "the question never holds an import back");
    }
}

#[cfg(test)]
mod forwards_ui_tests {
    use super::sidebar_tree::Stop;
    use super::*;
    use gpui::TestAppContext;

    #[test]
    fn imported_forwards_are_named_before_they_are_saved() {
        super::hosts_ui_tests::in_profile(
            "workspace::import_view::forwards_ui_tests::forwards_child",
        );
    }

    /// SESS-133: a file that wants to listen on every address. The card names session and ports while nothing is saved
    /// yet, what is saved listens on this computer only, and a session that is there already isn't counted again.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by imported_forwards_are_named_before_they_are_saved"]
    fn forwards_child(cx: &mut TestAppContext) {
        let (ws, cx) = super::hosts_ui_tests::open(cx, 0);
        let dir = std::env::temp_dir().join(format!("myxterm-xsh-fwd-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("folder");
        let write = |name: &str, port: u16| {
            let text = format!(
                "[CONNECTION]\nProtocol=SSH\nHost=192.0.2.7\nPort=22\n[CONNECTION:SSH]\nFwdReqCount=2\n\
                 FwdReq_0_Incoming=0\nFwdReq_0_LocalOnly=0\nFwdReq_0_Source=0.0.0.0\nFwdReq_0_Port={port}\n\
                 FwdReq_0_Host=db\nFwdReq_0_HostPort=443\nFwdReq_1_Incoming=2\nFwdReq_1_Port=1080\n"
            );
            std::fs::write(dir.join(format!("{name}.xsh")), text).expect("a session");
        };
        let ask = |cx: &mut gpui::VisualTestContext| {
            let p = parse_import(ImportSource::Xshell, &dir).unwrap_or_else(|e| panic!("{e}"));
            ws.update_in(cx, |ws, window, cx| {
                ws.ask_import(p, window, cx);
                let card = ws.tree.confirm.as_ref().expect("the card");
                let named: Vec<String> = (card.lines.iter())
                    .filter(|l| l.contains("port forwardings"))
                    .cloned()
                    .collect();
                let saved = ws.store.as_ref().expect("store").entries().len();
                (named, saved)
            })
        };
        write("gw", 8443);
        let (named, saved) = ask(cx);
        assert_eq!(saved, 0, "nothing yet");
        assert_eq!(named.len(), 1);
        let list =
            "1 new session brings port forwardings: gw (L 8443 \u{2192} db:443, D 1080 (SOCKS)).";
        assert!(named[0].starts_with(list), "{named:?}");
        ws.update_in(cx, |ws, window, cx| {
            ws.close_confirm(Stop::Confirm, window, cx)
        });
        cx.run_until_parked();
        ws.read_with(cx, |ws, _| {
            let store = ws.store.as_ref().expect("store");
            let rules = &store.entries()[0].ssh.forwards;
            assert_eq!(rules.len(), 2);
            assert!(
                rules.iter().all(|r| r.loopback() && !r.network),
                "{rules:?}"
            );
        });

        write("gw", 9999);
        write("db", 5432);
        let (named, saved) = ask(cx);
        assert_eq!(saved, 1);
        assert!(named[0].starts_with("1 new session brings"), "{named:?}");
        assert!(named[0].contains("db (L 5432") && !named[0].contains("gw"));
        std::fs::remove_dir_all(&dir).expect("clean up");
    }

    #[test]
    fn a_long_list_of_forwards_is_cut() {
        let rule = |port| myxterm_sessions::SessionForward {
            kind: myxterm_sessions::ForwardKind::Dynamic,
            bind: "127.0.0.1".into(),
            port,
            to_host: String::new(),
            to_port: 0,
            network: false,
        };
        assert_eq!(forwards_line(&[]), None);
        let rules: Vec<_> = (1..=5).map(rule).collect();
        let new: Vec<_> = (0..5)
            .map(|i| (format!("s{i}\u{202e}"), rules.clone()))
            .collect();
        let line = forwards_line(&new).expect("a line");
        let one = "(D 1 (SOCKS), D 2 (SOCKS), D 3 (SOCKS) and 2 more)";
        assert_eq!(line.matches(one).count(), 3, "{line}");
        assert!(line.starts_with("5 new sessions bring") && line.contains("; s2"));
        assert!(!line.contains("s3") && !line.contains('\u{202e}'), "{line}");
    }
}

#[cfg(test)]
mod password_ui_tests {
    use super::*;
    use gpui::{TestAppContext, VisualTestContext};
    use std::time::Duration;

    // Made up, written by MobaXterm Home 26.7 (see crates/moba-secrets/tests).
    const MASTER: &str = "QA317f75939e97d94fd9ad06ac";
    const PLAIN: &str = "QA21262b9ee4a029de";
    const FILE: &str = "[Bookmarks]\r\nSubRep=\r\nImgNum=42\r\n\
        sw1= #109#0%192.0.2.1%22%[switches]%%-1%-1%%%22%%0%0%0%%%-1%0%0%0%%1080%%0%0%1#F\r\n\
        sw2= #109#0%192.0.2.2%22%[switches]%%-1%-1%%%22%%0%0%0%%%-1%0%0%0%%1080%%0%0%1#F\r\n\
        own= #109#0%192.0.2.3%22%root%%-1%-1%%%22%%0%0%0%%%-1%0%0%0%%1080%%0%0%1#F\r\n\
        [Passwords]\r\nmobauser@mobaserver=_@wcU0YKY+IiMtxEFWBMSQOCgU5eNlnZRzud3ERl4Q2q/XaGZcXdu6M=\r\n\
        [Credentials]\r\nswitches=admin:_@J2wN0TuZSV+zcGVRxY4M99ineXDc4tr4dtR5GsFPsS\r\n";

    #[test]
    fn mobaxterm_passwords_follow_their_sessions() {
        super::hosts_ui_tests::in_profile_with(
            "workspace::import_view::password_ui_tests::passwords_child",
            &[("MYXTERM_DEMO", "1")],
        );
    }

    fn until(
        cx: &mut VisualTestContext,
        what: &str,
        mut ok: impl FnMut(&mut VisualTestContext) -> bool,
    ) {
        let start = std::time::Instant::now();
        loop {
            cx.run_until_parked();
            if ok(cx) {
                return;
            }
            assert!(start.elapsed() < Duration::from_secs(20), "{what}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// VAULT-103: the sheet opens after the sessions are saved, a wrong master password changes nothing, a right one
    /// gives each session its own credential, marked as imported. Doing it all again offers nothing.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by mobaxterm_passwords_follow_their_sessions"]
    fn passwords_child(cx: &mut TestAppContext) {
        let (ws, cx) = super::hosts_ui_tests::open(cx, 0);
        cx.executor().allow_parking();
        cx.update(|window, cx| {
            crate::bindings(cx);
            window.activate_window();
        });
        let import = |cx: &mut VisualTestContext| {
            let p = PendingImport::mobaxterm(
                FILE.as_bytes().to_vec().into(),
                None,
                std::path::Path::new("MobaXterm.ini").into(),
            );
            ws.update(cx, |ws, cx| ws.finish_import(p, cx));
            cx.run_until_parked();
        };
        let named = |ws: &Workspace, name: &str| {
            let s = ws.store.as_ref().expect("store");
            let mut all = s
                .entries()
                .iter()
                .filter(|e| e.host.starts_with("192.0.2."));
            all.find(|e| e.name == name).expect("session").clone()
        };
        let creds = || crate::credentials_view::open_store().expect("store");

        // Esc: the sessions stay, nothing else happened.
        import(cx);
        assert!(cx.debug_bounds("moba-main").is_some(), "the sheet is drawn");
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        ws.read_with(cx, |ws, _| {
            assert!(ws.moba_sheet.is_none());
            assert!(named(ws, "sw1").credential.is_none());
        });

        // Again: the same sessions are there already, and still without a password.
        import(cx);
        assert!(ws.read_with(cx, |ws, _| ws.moba_sheet.is_some()));
        cx.simulate_input("wrong");
        cx.simulate_keystrokes("enter");
        let sheet = ws.read_with(cx, |ws, _| ws.moba_sheet.as_ref().expect("sheet").0.clone());
        until(cx, "refused", |cx| {
            sheet.read_with(cx, |s, _| s.problem().is_some())
        });
        assert!(creds().list().is_empty());

        cx.simulate_input(MASTER);
        cx.simulate_keystrokes("enter");
        until(cx, "the report", |cx| {
            sheet.read_with(cx, |s, _| s.at_report())
        });
        assert!(creds().list().is_empty(), "not before Import");
        // A second Enter meant for the step before: the report stays.
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert!(sheet.read_with(cx, |s, _| s.at_report() && !s.is_busy()));
        cx.executor()
            .advance_clock(crate::auth_card::TYPE_AHEAD_GRACE * 2);
        cx.simulate_keystrokes("enter");
        until(cx, "imported", |cx| {
            ws.read_with(cx, |ws, _| ws.moba_sheet.is_none())
        });

        let s = creds();
        let [row] = s.list() else {
            panic!("{:?}", s.list())
        };
        assert!(row.asks_first(), "{row:?}");
        let c = s.details(&row.id).expect("read");
        assert_eq!(c.hosts, ["192.0.2.1", "192.0.2.2"]);
        assert_eq!(c.username.as_deref(), Some("admin"));
        ws.read_with(cx, |ws, _| {
            for name in ["sw1", "sw2"] {
                let e = named(ws, name);
                assert_eq!(e.credential.as_ref(), Some(&row.id), "{name}");
                assert_eq!(e.user.as_deref(), Some("admin"));
            }
            assert!(named(ws, "own").credential.is_none());
        });
        import(cx);
        assert!(
            ws.read_with(cx, |ws, _| ws.moba_sheet.is_none()),
            "nothing left to offer"
        );

        // Neither secret in any file of the profile.
        let mut dirs =
            vec![std::env::temp_dir().join(format!("myxterm-demo-{}", std::process::id()))];
        dirs.extend(myxterm_sessions::data_dir());
        let mut files = 0;
        while let Some(d) = dirs.pop() {
            for f in std::fs::read_dir(d).into_iter().flatten().flatten() {
                if f.path().is_dir() {
                    dirs.push(f.path());
                } else if let Ok(b) = std::fs::read(f.path()) {
                    files += 1;
                    let text = String::from_utf8_lossy(&b);
                    assert!(
                        !text.contains(PLAIN) && !text.contains(MASTER),
                        "{:?}",
                        f.path()
                    );
                }
            }
        }
        assert!(files > 0);
    }
}
