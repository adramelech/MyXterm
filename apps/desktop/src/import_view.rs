//! Session > Import from MobaXterm / PuTTY / SecureCRT (REG-025, MOBA-129): read and parse the chosen file or folder,
//! show what would be saved (counts, folders, what is skipped and why), and write only after Import (RC1 S12.01: the
//! import used to be saved as soon as the file was chosen, with the counts only in a toast afterwards). Passwords are
//! never read from the import file; imported log settings can't point outside the app's log folder.

use super::*;
use myxterm_l10n::{tr, trn};
use myxterm_sessions::code_page::{self, CodePage};
use myxterm_sessions::mobaxterm::{self, Skipped};
use std::sync::Arc;

/// A parsed import waiting for Import / Cancel. Nothing of it is saved until then.
#[derive(Clone)]
pub(super) struct PendingImport {
    pub source: ImportSource,
    pub entries: Vec<Entry>,
    pub skipped: Vec<Skipped>,
    pub unsupported: Vec<String>,
    pub passwords: usize,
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
        PendingImport {
            source: ImportSource::MobaXterm,
            entries: p.entries,
            skipped: p.skipped,
            unsupported: p.unsupported_fields,
            passwords: 0,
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
    let dup = preview.counts.duplicates;
    if dup > 0 {
        lines.push(trn!(
            n = dup,
            one = "{n} already saved: left as it is.",
            other = "{n} already saved: left as they are."
        ));
    }
    if !p.skipped.is_empty() {
        // "2 Serial, 1 Telnet, 1 malformed", most first, then by name.
        let mut kinds: std::collections::BTreeMap<&str, usize> = Default::default();
        for s in &p.skipped {
            *kinds.entry(s.kind.as_str()).or_default() += 1;
        }
        let mut kinds: Vec<(&str, usize)> = kinds.into_iter().collect();
        kinds.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
        let list: Vec<String> = kinds.iter().map(|(k, c)| format!("{c} {k}")).collect();
        lines.push(trn!(
            n = p.skipped.len(),
            one = "{n} skipped ({kinds}): these session types aren't imported yet.",
            other = "{n} skipped ({kinds}): these session types aren't imported yet.",
            kinds = list.join(", ")
        ));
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
    lines.push(if p.passwords > 0 {
        trn!(
            n = p.passwords,
            one = "{n} saved password in the file was not read: add them as credentials.",
            other = "{n} saved passwords in the file were not read: add them as credentials."
        )
    } else {
        tr!("Passwords are never imported.").to_string()
    });
    lines
}

impl Workspace {
    pub(super) fn import_mobaxterm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.import_sessions(ImportSource::MobaXterm, window, cx)
    }

    /// File > Import: MobaXterm (.mxtsessions / MobaXterm.ini), PuTTY (registry export .reg, or the ~/.putty
    /// sessions folder), SecureCRT (XML export, or its Config folder), Xshell (.xsh or its Sessions folder), WindTerm
    /// (user.sessions). Parsed off the UI thread, then summarised.
    pub(super) fn import_sessions(
        &mut self,
        source: ImportSource,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.menu = None;
        if let Some(page) = myxterm_package_identity::ansi_code_page().and_then(CodePage::new) {
            code_page::set_system(page);
        }
        let (files, directories, prompt) = match source {
            ImportSource::MobaXterm => (true, false, tr!("Import MobaXterm sessions")),
            ImportSource::Putty => (
                true,
                true,
                tr!("Import PuTTY sessions (.reg or sessions folder)"),
            ),
            ImportSource::SecureCrt => (
                true,
                true,
                tr!("Import SecureCRT sessions (XML or Config folder)"),
            ),
            ImportSource::Xshell => (
                true,
                true,
                tr!("Import Xshell sessions (.xsh or Sessions folder)"),
            ),
            ImportSource::WindTerm => {
                (true, false, tr!("Import WindTerm sessions (user.sessions)"))
            }
        };
        let rx = cx.prompt_for_paths(gpui::PathPromptOptions {
            files,
            directories,
            multiple: false,
            prompt: Some(gpui::SharedString::new_static(prompt)),
        });
        // The import's question is the main window's (issue #342, Fable M-5: not tied to the window that asked).
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            use myxterm_sessions::{putty, securecrt, windterm, xshell};
            let parsed: Result<PendingImport, String> = match source {
                ImportSource::MobaXterm => std::fs::read(&path)
                    .map_err(|e| tr!("Couldn't read {path}: {e}", path = path.display(), e = e))
                    .map(|bytes| {
                        PendingImport::mobaxterm(bytes.into(), None, path.as_path().into())
                    }),
                _ => {
                    let result = if path.is_dir() {
                        match source {
                            ImportSource::Putty => putty::parse_unix_dir(&path),
                            ImportSource::Xshell => xshell::parse_dir(&path),
                            _ => securecrt::parse_ini_dir(&path),
                        }
                    } else {
                        match std::fs::read(&path) {
                            Err(e) => {
                                let _ = this.update(cx, |ws, cx| {
                                    ws.banner = Some(tr!(
                                        "Couldn't read {path}: {e}",
                                        path = path.display(),
                                        e = e
                                    ));
                                    cx.notify();
                                });
                                return;
                            }
                            Ok(bytes) => match source {
                                ImportSource::Putty => putty::parse_reg(&bytes),
                                ImportSource::Xshell => {
                                    let name = path.file_stem().unwrap_or_default();
                                    xshell::parse_session(&name.to_string_lossy(), &bytes)
                                }
                                ImportSource::WindTerm => windterm::parse(&bytes),
                                _ => securecrt::parse_xml(&bytes),
                            },
                        }
                    };
                    result
                        .map(|p| PendingImport {
                            source,
                            entries: p.entries,
                            skipped: p.skipped,
                            unsupported: p.unsupported_fields,
                            passwords: p.saved_passwords,
                            legacy: None,
                        })
                        .map_err(|e| {
                            tr!("Couldn't import {path}: {e}", path = path.display(), e = e)
                        })
                }
            };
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
    fn ask_import(&mut self, p: PendingImport, window: &mut Window, cx: &mut Context<Self>) {
        let Some(store) = self.store.as_ref() else {
            self.banner = Some(tr!("Saved sessions are unavailable.").into());
            cx.notify();
            return;
        };
        let preview = store.import_preview(&p.entries);
        let n = preview.counts.added;
        if n == 0 {
            let m = tr!(
                "{source} import: nothing new to save ({dup} already saved, {skipped} skipped).",
                source = p.source.name(),
                dup = preview.counts.duplicates,
                skipped = p.skipped.len()
            );
            self.info = Some(if p.passwords > 0 {
                tr!(
                    ctx = "import summary",
                    "{summary} Passwords are never imported.",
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
                button: tr!(button, "Import {n}", n = n),
                alt: p
                    .encoding_line()
                    .map(|_| tr!(button, "Another encoding").to_string()),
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
            legacy: _,
        } = p;
        let (skipped, unsupported) = (skipped.len(), unsupported.len());
        let (message, warning) = match self.store.as_mut().map(|s| s.import(entries)) {
            Some(Ok((added, dup))) => {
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
                let counts = tr!(
                    "{source} import: {sessions}, {dup} already present, {skipped} skipped (session types not imported yet), {unsupported}.",
                    source = source.name(),
                    sessions = added_text,
                    dup = dup,
                    skipped = skipped,
                    unsupported = unsupported_text
                );
                let tail = if passwords > 0 {
                    trn!(
                        n = passwords,
                        one = "{n} saved password(s) were not imported: add them as credentials.",
                        other = "{n} saved password(s) were not imported: add them as credentials."
                    )
                } else {
                    tr!("Passwords are never imported.").to_string()
                };
                (
                    tr!(
                        ctx = "import result",
                        "{counts} {tail}",
                        counts = counts,
                        tail = tail
                    ),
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
            folders: Vec::new(),
        };
        assert_eq!(
            summary_lines(&plain, &one),
            [
                "1 new session, at the top level.",
                "Passwords are never imported.",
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
        for f in ["import_sessions", "ask_import"] {
            let b = body(f);
            assert!(
                !b.contains(".import(") && !b.contains("import_counting"),
                "{f}"
            );
        }
        assert!(body("ask_import").contains("ConfirmAction::Import(Box::new(p))"));
        assert!(body("finish_import").contains("s.import(entries)"));
        let tree = include_str!("sidebar_tree.rs");
        assert!(tree.contains("ConfirmAction::Import(p) => self.finish_import(*p, cx),"));
    }
}
