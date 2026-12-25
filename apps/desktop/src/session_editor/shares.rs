//! "Shared folders" of an RDP session (PROTO-107). Off until a folder is added; each is read-only until "Allow changes"
//! is ticked. Nothing here reads the disk: the tab opens the folders, judges them again and asks.

use super::*;
use crate::rdp_shares;
use myxterm_rdp_folders::Place;
use myxterm_sessions::{MAX_SHARED_FOLDERS, SharedFolder};

const CHANGES: [&str; MAX_SHARED_FOLDERS] = [
    "o-share-0",
    "o-share-1",
    "o-share-2",
    "o-share-3",
    "o-share-4",
    "o-share-5",
    "o-share-6",
    "o-share-7",
];
const REMOVE: [&str; MAX_SHARED_FOLDERS] = [
    "share-remove-0",
    "share-remove-1",
    "share-remove-2",
    "share-remove-3",
    "share-remove-4",
    "share-remove-5",
    "share-remove-6",
    "share-remove-7",
];

pub(super) fn changes_id(i: u8) -> &'static str {
    CHANGES[usize::from(i) % CHANGES.len()]
}

pub(super) struct Shares {
    list: Vec<(SharedFolder, Place)>,
    /// Why the last chosen folder wasn't added.
    refused: Option<&'static str>,
}

impl Shares {
    pub(super) fn new(saved: &[SharedFolder]) -> Shares {
        let mut s = Shares {
            list: Vec::new(),
            refused: None,
        };
        for f in saved {
            let place = rdp_shares::place_by_name(&f.path);
            s.list.push((f.clone(), place));
        }
        s.list.truncate(MAX_SHARED_FOLDERS);
        s
    }

    pub(super) fn add(&mut self, path: &str) {
        self.refused = None;
        let place = rdp_shares::place_by_name(path);
        if place == Place::Own {
            self.refused = rdp_shares::place_text(place);
        } else if !self.list.iter().any(|(f, _)| f.path == path)
            && self.list.len() < MAX_SHARED_FOLDERS
        {
            let f = SharedFolder {
                path: path.into(),
                changes: false,
            };
            self.list.push((f, place));
        }
    }

    pub(super) fn saved(&self) -> Vec<SharedFolder> {
        self.list
            .iter()
            .map(|(f, p)| SharedFolder {
                path: f.path.clone(),
                changes: f.changes && p.may_change(),
            })
            .collect()
    }

    pub(super) fn shape(&self) -> (u8, u8) {
        let mut s = (0, 0);
        if !myxterm_rdp_folders::SUPPORTED {
            return s;
        }
        for (i, (_, p)) in self.list.iter().enumerate() {
            s.0 |= 1 << i;
            if p.may_change() {
                s.1 |= 1 << i;
            }
        }
        s
    }
}

impl SessionEditor {
    fn add_shared_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(tr!("Share folder").into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            // A name that isn't text can't be written to the sessions file.
            let Some(text) = path.to_str() else {
                return;
            };
            let home = crate::platform::home_dir();
            let shown = match home.as_deref().and_then(|h| path.strip_prefix(h).ok()) {
                Some(rest) if rest.as_os_str().is_empty() => "~".to_string(),
                Some(rest) => format!("~{}{}", std::path::MAIN_SEPARATOR, rest.to_string_lossy()),
                None => text.to_string(),
            };
            let _ = this.update(cx, |this, cx| {
                this.shares.add(&shown);
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn shared_folders(&self, cx: &mut Context<Self>) -> gpui::Div {
        let small = |text: &'static str, col: u32| {
            div()
                .text_size(px(size::UI_SECONDARY))
                .text_color(c(col))
                .child(text)
        };
        let mut d = div()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .pt_1()
            .child(Self::label(tr!("Shared folders")))
            .child(small(
                tr!(
                    "Folders on this computer that the remote computer can open as drives, in a MyXterm tab. Off until you add one."
                ),
                color::TEXT_TERTIARY,
            ));
        for (i, (f, place)) in self.shares.list.iter().enumerate() {
            let n = i as u8;
            let remove = self
                .stop(
                    Button::ShareRemove(n).into(),
                    Workspace::button(
                        REMOVE[i],
                        "",
                        tr!(button, ctx = "session editor", "Remove"),
                        false,
                    ),
                    cx,
                )
                .h(px(28.0))
                .aria_label(tr!("Remove the shared folder {path}", path = f.path))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if i < this.shares.list.len() {
                        this.shares.list.remove(i);
                    }
                    cx.notify();
                }));
            d = d.child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(size::UI_TEXT))
                            .child(f.path.clone()),
                    )
                    .when(place.may_change(), |d| {
                        d.child(self.checkbox(
                            Check::ShareChanges(n),
                            f.changes,
                            tr!("Allow changes"),
                            None,
                            move |t| {
                                if let Some((f, _)) = t.shares.list.get_mut(i) {
                                    f.changes = !f.changes;
                                }
                            },
                            cx,
                        ))
                    })
                    .child(remove),
            );
            if f.changes && place.may_change() {
                d = d.child(small(
                    tr!(
                        safety,
                        "The remote computer can create, change and delete files here."
                    ),
                    color::WARN,
                ));
            }
            for t in [
                rdp_shares::place_text(*place),
                rdp_shares::no_changes_text(*place),
            ]
            .into_iter()
            .flatten()
            {
                d = d.child(small(t, color::WARN));
            }
        }
        d.when_some(self.shares.refused, |d, t| d.child(small(t, color::ERROR)))
            .when(self.shares.list.len() < MAX_SHARED_FOLDERS, |d| {
                d.child(
                    div().flex().child(
                        self.stop(
                            Button::ShareAdd.into(),
                            Workspace::button(
                                "share-add",
                                "folder",
                                tr!(button, "Add folder…"),
                                false,
                            ),
                            cx,
                        )
                        .h(px(28.0))
                        .on_click(
                            cx.listener(|this, _, window, cx| this.add_shared_folder(window, cx)),
                        ),
                    ),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_is_read_only_until_ticked_and_a_wide_one_stays_so() {
        let mut s = Shares::new(&[]);
        assert!(s.saved().is_empty(), "off by default");
        s.add("~/Reports");
        s.add("~/Reports");
        s.add("~");
        assert_eq!(s.shape(), (0b11, 0b01));
        assert!(s.saved().iter().all(|f| !f.changes));
        for (f, _) in &mut s.list {
            f.changes = true;
        }
        let saved: Vec<bool> = s.saved().iter().map(|f| f.changes).collect();
        assert_eq!(saved, [true, false]);
        // A hand-edited file doesn't get around it either.
        let again = Shares::new(&[SharedFolder {
            path: "~".into(),
            changes: true,
        }]);
        assert!(!again.saved()[0].changes);
        if let Some(own) = myxterm_sessions::data_dir() {
            s.add(&own.to_string_lossy());
            assert_eq!(s.list.len(), 2);
            assert!(s.refused.is_some());
        }
        for i in 0..20 {
            s.add(&format!("~/f{i}"));
        }
        assert_eq!(s.list.len(), MAX_SHARED_FOLDERS);
    }
}
