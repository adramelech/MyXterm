//! Session > Import from MobaXterm / PuTTY / SecureCRT (REG-025, MOBA-129): read and parse the chosen file or folder,
//! show what would be saved (counts, folders, what is skipped and why), and write only after Import (RC1 S12.01: the
//! import used to be saved as soon as the file was chosen, with the counts only in a toast afterwards). Passwords are
//! never read from the import file; imported log settings can't point outside the app's log folder.

use super::*;
use myxterm_l10n::{tr, trn};
use myxterm_sessions::mobaxterm::Skipped;

/// A parsed import waiting for Import / Cancel. Nothing of it is saved until then.
#[derive(Clone)]
pub(super) struct PendingImport {
    pub source: ImportSource,
    pub entries: Vec<Entry>,
    pub skipped: Vec<Skipped>,
    pub unsupported: Vec<String>,
    pub passwords: usize,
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
    /// sessions folder), SecureCRT (XML export, or its Config folder). Parsed off the UI thread, then summarised.
    pub(super) fn import_sessions(
        &mut self,
        source: ImportSource,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.menu = None;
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
            use myxterm_sessions::{mobaxterm, putty, securecrt};
            let parsed: Result<PendingImport, String> = match source {
                ImportSource::MobaXterm => std::fs::read(&path)
                    .map_err(|e| tr!("Couldn't read {path}: {e}", path = path.display(), e = e))
                    .map(|bytes| {
                        let p = mobaxterm::parse(&mobaxterm::decode_bytes(&bytes));
                        PendingImport {
                            source,
                            entries: p.entries,
                            skipped: p.skipped,
                            unsupported: p.unsupported_fields,
                            passwords: 0,
                        }
                    }),
                ImportSource::Putty | ImportSource::SecureCrt => {
                    let result = if path.is_dir() {
                        match source {
                            ImportSource::Putty => putty::parse_unix_dir(&path),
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
                action: sidebar_tree::ConfirmAction::Import(Box::new(p)),
                on_confirm: false,
            },
            window,
            cx,
        );
    }

    /// Import pressed: one write, then the counts as a toast (or the error as a banner).
    pub(super) fn finish_import(&mut self, p: PendingImport, cx: &mut Context<Self>) {
        let PendingImport {
            source,
            entries,
            skipped,
            unsupported,
            passwords,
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
