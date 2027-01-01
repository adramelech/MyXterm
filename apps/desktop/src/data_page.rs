//! "Where is my data?" (APP-011), a page of the help tab: every file and folder MyXterm keeps with its real place on
//! this computer, where passwords are, and what leaves the computer. It reads names and sizes, never contents, and
//! connects to nothing. What is listed comes from `myxterm_paths::places`.

use super::{HelpView, c, color, column, focusable_flat, icon, px, size, theme, tr};
use gpui::{
    AnyElement, ClipboardItem, Context, FontWeight, Role, SharedString, Stateful, div, prelude::*,
};
use std::path::PathBuf;

/// One file or folder as it was when the page was opened.
pub(super) struct Item {
    pub(super) what: String,
    path: PathBuf,
    /// Bytes of a file; `None` for a folder.
    size: Option<u64>,
    there: bool,
}

/// What a place holds, in the user's words.
fn what(id: &str) -> &'static str {
    match id {
        "sessions" => tr!("Saved sessions; the ones deleted in the last 30 days"),
        "last-used" => tr!("When each saved session was last used"),
        "tunnels" => tr!("Tunnels you saved"),
        "snippets" => tr!("Snippets you saved"),
        "icons" => tr!("The pictures of your own icons"),
        "virtual-hosts" => tr!("Proxmox servers you added: addresses and token IDs, no secret"),
        "credentials" => tr!("The list of saved passwords: names only, no password"),
        "one-time-codes" => tr!("The list of one-time codes: names only, no key"),
        "vault" => tr!("The encrypted password file, if you made one"),
        "settings" => tr!("Settings, keyboard shortcuts"),
        "environments" => tr!("Environments and their colors"),
        "windows" => tr!("Workspaces, the last tabs, the window's place"),
        "shell-history" => tr!("Own command history of local tabs, if you turned it on"),
        "trust" => tr!("Certificates and desktops you agreed to"),
        "agreements" => tr!("Your answers to security questions"),
        "agents" => tr!("AI agents you allowed, and what they may do"),
        "app-lock" => tr!("Whether MyXterm is locked"),
        "sync" => tr!("What sync knows of your other computers; no passphrase and no key"),
        "teams" => tr!("What MyXterm knows of your teams: people and hosts, and no key"),
        "backups" => tr!("Automatic backups of these files, without passwords"),
        "fonts" => tr!("Fonts you added"),
        "updates" => tr!("Update checks and downloads"),
        "x-server" => tr!("What Windows keeps for MyXterm's own X server while it runs"),
        "agent-log" => tr!("What AI agents did"),
        "run-on-log" => tr!("Commands run on many hosts"),
        "crash-reports" => tr!("Reports of crashes; they are never sent"),
        "recordings" => tr!("Session recordings you made or imported"),
        "rdp-clipboard" => tr!("Files copied in a remote desktop, until MyXterm quits"),
        "temporary" => tr!("Temporary files of connections"),
        other => {
            debug_assert!(false, "no words for {other}");
            ""
        }
    }
}

fn item(what: String, path: PathBuf) -> Item {
    let meta = std::fs::symlink_metadata(&path).ok();
    Item {
        what,
        size: meta.as_ref().filter(|m| m.is_file()).map(|m| m.len()),
        there: meta.is_some(),
        path,
    }
}

/// The App Store edition has no updater and no AI agents, so it writes nothing there.
fn listed(store: bool, id: &str) -> bool {
    !(store && ["updates", "agents", "agent-log"].contains(&id))
}

/// Every place on this computer, in the order of the page.
pub(super) fn items() -> Vec<Item> {
    let l = myxterm_paths::layout();
    let mut out = Vec::new();
    for p in myxterm_paths::places::PLACES {
        if !listed(crate::edition::STORE, p.id) {
            continue;
        }
        for path in l.paths_of(p) {
            out.push(item(what(p.id).to_owned(), path));
        }
    }
    let logs = crate::app_settings::load().0.logging.root();
    if let Ok(dir) = logs {
        out.push(item(
            tr!("Session logs, if you turned them on").to_owned(),
            dir,
        ));
    }
    let known = (l.known_hosts().map(PathBuf::from))
        .or_else(|| Some(l.home_dir()?.join(".ssh").join("known_hosts")));
    if let Some(file) = known {
        out.push(item(
            tr!("Keys of SSH servers you agreed to").to_owned(),
            file,
        ));
    }
    let edits = [l.edit_dir().map(PathBuf::from), l.admin_edit_dir()];
    for dir in edits.into_iter().flatten() {
        out.push(item(
            tr!("Copies of remote files you are editing").to_owned(),
            dir,
        ));
    }
    if let Some(dir) = l.drafts_dir().filter(|_| !l.is_portable()) {
        out.push(item(
            tr!("Encrypted drafts of unsaved text, if you turned them on").to_owned(),
            dir,
        ));
    }
    out
}

impl HelpView {
    fn data_row(&self, i: usize, d: &Item, cx: &mut Context<Self>) -> AnyElement {
        let button =
            |id: &'static str, label: &'static str, glyph: &'static str| -> Stateful<gpui::Div> {
                focusable_flat(div().id((id, i)))
                    .role(Role::Button)
                    .aria_label(label)
                    .p_1()
                    .flex_none()
                    .rounded(px(size::R_SM))
                    .cursor_pointer()
                    .hover(|s| s.bg(c(color::HOVER)))
                    .tooltip(crate::files_panel::tip(label, &[]))
                    .child(icon(glyph, 14.0, color::TEXT_SECONDARY))
            };
        let state: SharedString = match (d.there, d.size) {
            (false, _) => tr!("not there").into(),
            (true, Some(n)) => crate::file_list::human_size(n).into(),
            (true, None) => tr!(ctx = "data page", "folder").into(),
        };
        let (show, copy) = (d.path.clone(), d.path.display().to_string());
        let copied = self.copied == Some(i);
        column()
            .child(
                div()
                    .flex()
                    // In a narrow tab a path keeps the whole line.
                    .flex_wrap()
                    .items_start()
                    .gap_2()
                    .py_1()
                    .border_b_1()
                    .border_color(c(color::BORDER))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(240.0))
                            // Said once for the files of one kind.
                            .when(i == 0 || self.data[i - 1].what != d.what, |r| {
                                r.child(d.what.clone())
                            })
                            .child(
                                div()
                                    .font_family(theme::MONO_FONT)
                                    .text_size(px(size::UI_SECONDARY))
                                    .text_color(c(color::TEXT_SECONDARY))
                                    .child(copy.clone()),
                            ),
                    )
                    .child(
                        div()
                            .flex_none()
                            .pt_1()
                            .text_size(px(size::UI_SECONDARY))
                            .text_color(c(color::TEXT_TERTIARY))
                            .child(state),
                    )
                    .child(
                        button(
                            "data-copy",
                            tr!("Copy the path"),
                            if copied { "check" } else { "copy" },
                        )
                        .on_click(cx.listener(move |v, _, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()));
                            v.copied = Some(i);
                            cx.notify();
                        })),
                    )
                    .child(if d.there {
                        button("data-show", tr!("Show in the file manager"), "folder")
                            .on_click(move |_, _, cx| cx.reveal_path(&show))
                            .into_any_element()
                    } else {
                        // Its place stays empty, so the rows line up.
                        div().w(px(22.0)).flex_none().into_any_element()
                    }),
            )
            .into_any_element()
    }

    pub(super) fn data_rows(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let title = |text: &'static str, level: f32| {
            column()
                .pt(px(if level > 16.0 { 4.0 } else { 16.0 }))
                .pb_1()
                .text_size(px(level))
                .font_weight(FontWeight::SEMIBOLD)
                .child(text)
                .into_any_element()
        };
        let text = |t: String| column().py_1().child(t).into_any_element();
        let mut out = vec![
            title(tr!("Where is my data?"), 20.0),
            text(
                tr!("On this computer, in the places below. MyXterm has no account and no server of its own, and it sends no statistics.")
                    .to_owned(),
            ),
            title(tr!("Passwords and keys"), 15.0),
            text(tr!(
                "Saved passwords are in {store}, or in your encrypted password file if you chose one; never in a readable file. Private SSH keys stay where you keep them.",
                store = crate::credentials_view::store_name()
            )),
            title(tr!("What leaves this computer"), 15.0),
            text(
                tr!("What you type, send and share goes to the hosts you connect to, and to nobody else.")
                    .to_owned(),
            ),
            text(if crate::edition::STORE {
                tr!("Updates come from the App Store.").to_owned()
            } else if crate::offline::on() {
                tr!("Offline mode is on: MyXterm doesn't look for updates.").to_owned()
            } else {
                tr!("The update check reads a file from GitHub or your organization's mirror. It says nothing about you; as with any download, the server sees your internet address. Help > Updates or offline mode turns it off.")
                    .to_owned()
            }),
            text(
                tr!("Sync, once you turn it on, puts your sessions and snippets into the folder you chose, encrypted. Whoever keeps that folder can't read them.")
                    .to_owned(),
            ),
            text(
                tr!("Windows and macOS may ask a certificate's issuer whether it is still valid when you connect to a server with a certificate.")
                    .to_owned(),
            ),
            title(tr!("Files and folders"), 15.0),
            text(
                tr!("Beside some of these files are two more with the same name: one ending in .bak, the version before the last change, and one ending in .lock, which is empty and keeps two windows from writing at once.")
                    .to_owned(),
            ),
        ];
        if !crate::edition::STORE {
            // Before "Files and folders": the App Store edition has no AI agents.
            let at = out.len() - 2;
            out.insert(at, text(
                tr!("An AI agent sees only the sessions you allow it to, once you turn agents on. What it reads goes to the company that runs it.")
                    .to_owned(),
            ));
        }
        out.extend((self.data.iter().enumerate()).map(|(i, d)| self.data_row(i, d, cx)));
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What the App Store edition doesn't have isn't among its data; every other place is, in both editions.
    #[test]
    fn the_store_edition_lists_no_updater_and_no_agents() {
        let left_out: Vec<_> = (myxterm_paths::places::PLACES.iter())
            .filter(|p| !listed(true, p.id))
            .map(|p| p.id)
            .collect();
        assert_eq!(left_out.len(), 3, "{left_out:?}");
        assert!(
            myxterm_paths::places::PLACES
                .iter()
                .all(|p| listed(false, p.id))
        );
        let words = [what("updates"), what("agents"), what("agent-log")];
        let shown = items();
        for w in words {
            assert_eq!(
                shown.iter().any(|i| i.what == w),
                !crate::edition::STORE,
                "{w}"
            );
        }
    }
}
