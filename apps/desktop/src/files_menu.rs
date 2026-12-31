//! The right-click menu of the Files list (usability review 2026-12-25): what its keys and buttons do, by name.
//!
//! The menu acts on the names that were selected when it opened ([`MenuFor`]), never on "whatever is selected now": a
//! listing that changed under it can't make Delete or Rename hit another file. Every row runs the same code as its key,
//! so every question (delete, overwrite, PROD) is still asked.

use crate::files_panel::keys;
use myxterm_l10n::tr;

/// What a row does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FileAct {
    Open,
    Preview,
    EditTab,
    Edit,
    Download,
    DownloadTo,
    Rename,
    Permissions,
    CopyPath,
    TerminalHere,
    NewFolder,
    Upload,
    Refresh,
    Delete,
}

/// What the menu was opened on: the folder and the selected names (none: the folder itself).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MenuFor {
    pub dir: String,
    pub names: Vec<String>,
}

/// One row. `blocked` rows are greyed and say why.
#[derive(Debug, Clone)]
pub(crate) struct FileRow {
    pub act: FileAct,
    pub id: &'static str,
    pub icon: &'static str,
    pub label: &'static str,
    pub keys: &'static str,
    pub blocked: Option<String>,
    /// A line above it.
    pub sep: bool,
}

/// The facts the rows depend on.
pub(crate) struct Facts {
    pub selected: usize,
    /// The one selected item is a folder.
    pub folder: bool,
    pub preview_blocked: Option<String>,
    pub edit_blocked: Option<String>,
    pub edit_tab_blocked: Option<String>,
    /// F4 opens the user's own editor.
    pub own_editor: bool,
    /// Files as root (SFTP-101): only what opens, lists and names.
    pub only_edits: bool,
}

pub(crate) fn rows(f: &Facts) -> Vec<FileRow> {
    let row = |act, id, icon, label, keys, sep| FileRow {
        act,
        id,
        icon,
        label,
        keys,
        blocked: None,
        sep,
    };
    let mut v = Vec::new();
    if f.selected > 0 {
        let one = f.selected == 1;
        let single = || (!one).then(|| tr!("Works on one item: select just that one").to_string());
        if f.folder {
            v.push(row(
                FileAct::Open,
                "fm-open",
                "folder",
                tr!(ctx = "files menu", "Open"),
                "",
                false,
            ));
        } else {
            v.push(FileRow {
                blocked: f.preview_blocked.clone(),
                ..row(
                    FileAct::Preview,
                    "fm-preview",
                    "eye",
                    tr!(ctx = "files menu", "Preview"),
                    "F3",
                    false,
                )
            });
            v.push(FileRow {
                blocked: f.edit_tab_blocked.clone(),
                ..row(
                    FileAct::EditTab,
                    "fm-edit-tab",
                    "pencil",
                    tr!(ctx = "files menu", "Edit in a tab"),
                    if f.own_editor { "" } else { "F4" },
                    false,
                )
            });
            v.push(FileRow {
                blocked: f.edit_blocked.clone(),
                ..row(
                    FileAct::Edit,
                    "fm-edit",
                    "file",
                    tr!("Edit in local editor"),
                    if f.own_editor { "F4" } else { "" },
                    false,
                )
            });
        }
        v.push(row(
            FileAct::Download,
            "fm-download",
            "download",
            tr!(ctx = "files menu", "Download"),
            "",
            true,
        ));
        v.push(row(
            FileAct::DownloadTo,
            "fm-download-to",
            "",
            tr!(ctx = "files menu", "Download to…"),
            keys::DOWNLOAD_TO_TEXT,
            false,
        ));
        v.push(FileRow {
            blocked: single(),
            ..row(
                FileAct::Rename,
                "fm-rename",
                "",
                tr!(ctx = "files menu", "Rename…"),
                "F2",
                true,
            )
        });
        v.push(FileRow {
            blocked: single(),
            ..row(
                FileAct::Permissions,
                "fm-perms",
                "",
                tr!(ctx = "files menu", "Permissions…"),
                keys::PERMISSIONS_TEXT,
                false,
            )
        });
    }
    v.push(row(
        FileAct::CopyPath,
        "fm-copy-path",
        "copy",
        if f.selected > 1 {
            tr!(ctx = "files menu", "Copy paths")
        } else {
            tr!(ctx = "files menu", "Copy path")
        },
        keys::COPY_TEXT,
        false,
    ));
    if f.selected == 0 || f.folder {
        v.push(row(
            FileAct::TerminalHere,
            "fm-term",
            "terminal",
            tr!(ctx = "files menu", "Open a terminal here"),
            "",
            false,
        ));
    }
    v.push(row(
        FileAct::NewFolder,
        "fm-new-folder",
        "folder-plus",
        tr!(ctx = "files menu", "New folder…"),
        keys::NEW_FOLDER_TEXT,
        true,
    ));
    v.push(row(
        FileAct::Upload,
        "fm-upload",
        "upload",
        tr!(ctx = "files menu", "Upload files…"),
        "",
        false,
    ));
    if f.selected == 0 {
        v.push(row(
            FileAct::Refresh,
            "fm-refresh",
            "refresh",
            tr!(ctx = "files menu", "Refresh"),
            keys::REFRESH_TEXT,
            false,
        ));
    } else {
        v.push(row(
            FileAct::Delete,
            "fm-delete",
            "trash",
            tr!(ctx = "files menu", "Delete…"),
            keys::DELETE_TEXT,
            true,
        ));
    }
    if f.only_edits {
        v.retain(|r| {
            matches!(
                r.act,
                FileAct::Open | FileAct::Edit | FileAct::CopyPath | FileAct::Refresh
            )
        });
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    fn acts(selected: usize, folder: bool) -> Vec<FileAct> {
        let f = Facts {
            selected,
            folder,
            preview_blocked: (selected > 1).then(|| "several".into()),
            edit_blocked: None,
            edit_tab_blocked: None,
            own_editor: false,
            only_edits: false,
        };
        let v = rows(&f);
        assert!(v.len() <= 12, "a menu has at most 12 rows");
        v.iter().map(|r| r.act).collect()
    }

    #[test]
    fn the_rows_fit_what_was_clicked() {
        let file = acts(1, false);
        assert!(file.contains(&FileAct::Preview) && file.contains(&FileAct::Rename));
        assert!(file.contains(&FileAct::Permissions) && !file.contains(&FileAct::Open));
        assert_eq!(file.last(), Some(&FileAct::Delete), "Delete is last, apart");
        let folder = acts(1, true);
        assert_eq!(folder[0], FileAct::Open);
        assert!(folder.contains(&FileAct::TerminalHere) && !folder.contains(&FileAct::Edit));
        let none = acts(0, false);
        assert!(!none.contains(&FileAct::Delete) && !none.contains(&FileAct::Download));
        assert!(none.contains(&FileAct::Refresh) && none.contains(&FileAct::Upload));
    }

    #[test]
    fn several_items_grey_what_works_on_one() {
        let f = Facts {
            selected: 3,
            folder: false,
            preview_blocked: Some("several".into()),
            edit_blocked: Some("several".into()),
            edit_tab_blocked: Some("several".into()),
            own_editor: false,
            only_edits: false,
        };
        for r in rows(&f) {
            let one_only = matches!(
                r.act,
                FileAct::Preview
                    | FileAct::EditTab
                    | FileAct::Edit
                    | FileAct::Rename
                    | FileAct::Permissions
            );
            assert_eq!(r.blocked.is_some(), one_only, "{:?}", r.act);
        }
    }
}
