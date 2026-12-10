//! Settings > Hosts > Environment labels (discussion #86): the user's own environments beside the built-in PROD,
//! STG and LAB. Each has a name, a colour and a "production-like" switch that gives its sessions every PROD guard.
//!
//! Every change is validated, written atomically to `environments.toml` and only then installed, so what is on
//! disk, what is drawn and what is enforced never disagree. A change that takes the PROD guards away from sessions
//! that use the label (switching production-like off, deleting a production-like label, importing over it) waits
//! for a second press within [`ARM`] that names how many sessions it affects.

use super::*;
use myxterm_sessions::env_labels::{self, EnvColour, EnvLabel, EnvLabels};
use std::time::{Duration, Instant};

/// How long a guarded change stays armed after its first press.
const ARM: Duration = Duration::from_secs(5);

/// The editor's own state (the labels themselves are the installed ones).
#[derive(Default)]
pub(crate) struct EnvLabelsState {
    pub name: Option<Entity<TextInput>>,
    pub new_color: Option<Entity<TextInput>>,
    pub colors: std::collections::HashMap<String, Entity<TextInput>>,
    pub picker: Option<String>,
    pub colour: Option<EnvColour>,
    pub production_like: bool,
    /// The last outcome: (text, is an error).
    pub notice: Option<(String, bool)>,
    /// A change waiting for its confirming second press: (what it is, when it was armed).
    pub armed: Option<(String, Instant)>,
}

/// Whether two tags name the same label (trimmed, case ignored).
fn same(a: &str, b: &str) -> bool {
    a.trim().to_lowercase() == b.trim().to_lowercase()
}

/// The sessions a change of `name` would take PROD guards from: those tagged with it.
pub(crate) fn usage(entries: &[Entry], name: &str) -> usize {
    entries
        .iter()
        .filter(|e| e.environment.as_deref().is_some_and(|t| same(t, name)))
        .count()
}

/// The labels whose PROD guards `next` would take away from sessions that use them, compared with `now`.
pub(crate) fn guards_lost(now: &EnvLabels, next: &EnvLabels) -> Vec<String> {
    now.labels()
        .iter()
        .filter(|l| l.production_like && !next.is_production_like(&l.name))
        .map(|l| l.name.clone())
        .collect()
}

/// The confirmation line for a change that drops PROD guards from `n` sessions labelled `names`.
pub(crate) fn arm_text(names: &[String], n: usize) -> String {
    let what = names
        .iter()
        .map(|n| format!("\u{201c}{n}\u{201d}"))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "{n} session{} labelled {what} would lose the PROD guards. Press again within {} s to confirm.",
        if n == 1 { "" } else { "s" },
        ARM.as_secs()
    )
}

impl Workspace {
    /// Creates the name field the first time Settings opens.
    pub(super) fn env_labels_init(&mut self, cx: &mut Context<Self>) {
        if self.envl.name.is_none() {
            let input = cx.new(|cx| {
                TextInput::new("New label, e.g. QA or Acme DR", "", cx)
                    .first_line_paste()
                    .max_len(env_labels::MAX_NAME)
            });
            self._subs.push(
                cx.subscribe(&input, |_, _, _: &crate::text_input::InputEvent, cx| {
                    cx.notify()
                }),
            );
            self.envl.name = Some(input);
        }
        if self.envl.new_color.is_none() {
            let input = cx.new(|cx| {
                TextInput::new("#RRGGBB (optional)", "", cx)
                    .mono()
                    .first_line_paste()
                    .max_len(7)
            });
            self._subs.push(
                cx.subscribe(&input, |_, _, _: &crate::text_input::InputEvent, cx| {
                    cx.notify()
                }),
            );
            self.envl.new_color = Some(input);
        }
        let labels = env_labels::installed();
        for label in labels.labels() {
            if self.envl.colors.contains_key(&label.name) {
                continue;
            }
            let name = label.name.clone();
            let initial = label.custom_color.clone().unwrap_or_default();
            let input = cx.new(|cx| {
                TextInput::new("#RRGGBB", &initial, cx)
                    .mono()
                    .first_line_paste()
                    .max_len(7)
            });
            let input_name = name.clone();
            self._subs.push(cx.subscribe(
                &input,
                move |ws, field, _: &crate::text_input::InputEvent, cx| {
                    let value = field.read(cx).text();
                    let Some(value) = valid_hex(&value) else {
                        return;
                    };
                    ws.env_label_change(input_name.clone(), |label| label.custom_color = value, cx);
                },
            ));
            self.envl.colors.insert(name, input);
        }
    }

    fn env_entries(&self) -> Vec<Entry> {
        self.store
            .as_ref()
            .map(|s| s.entries().to_vec())
            .unwrap_or_default()
    }

    /// Writes `next` and installs it; on failure nothing changes. A change that drops PROD guards from sessions in
    /// use goes through only on its second press (`key` names the change).
    fn env_labels_commit(
        &mut self,
        key: String,
        next: EnvLabels,
        done: String,
        cx: &mut Context<Self>,
    ) -> bool {
        let now = env_labels::installed();
        let lost = guards_lost(&now, &next);
        let entries = self.env_entries();
        let affected: usize = lost.iter().map(|n| usage(&entries, n)).sum();
        if affected > 0 {
            let armed = self
                .envl
                .armed
                .as_ref()
                .is_some_and(|(k, at)| *k == key && at.elapsed() <= ARM);
            if !armed {
                self.envl.armed = Some((key, Instant::now()));
                self.envl.notice = Some((arm_text(&lost, affected), true));
                cx.notify();
                return false;
            }
        }
        self.envl.armed = None;
        let result = match (env_labels::path(), myxterm_sessions::data_writable()) {
            (_, Err(why)) => Err(why),
            (None, _) => Err("no data folder".to_string()),
            (Some(p), Ok(())) => next.save(&p).map_err(|e| e.to_string()),
        };
        match result {
            Ok(()) => {
                env_labels::install(next);
                self.envl.notice = Some((done, false));
                // Plates, bands and guards everywhere follow at once; open panes re-read their PROD state (BUG-072).
                self.sync_safety(cx);
                cx.refresh_windows();
                true
            }
            Err(e) => {
                self.envl.notice = Some((
                    format!("The labels couldn't be saved ({e}); nothing changed."),
                    true,
                ));
                cx.notify();
                false
            }
        }
    }

    fn env_label_add(&mut self, cx: &mut Context<Self>) {
        let Some(input) = self.envl.name.clone() else {
            return;
        };
        let name = input.read(cx).text();
        let colour = self.envl.colour.unwrap_or(EnvColour::Blue);
        let raw_color = self
            .envl
            .new_color
            .as_ref()
            .map(|field| field.read(cx).text())
            .unwrap_or_default();
        let Some(custom_color) = valid_hex(&raw_color) else {
            self.envl.notice = Some((
                "Not added: colour must be a #RRGGBB hex value.".into(),
                true,
            ));
            cx.notify();
            return;
        };
        let mut next = (*env_labels::installed()).clone();
        let label = EnvLabel {
            name,
            colour,
            custom_color: custom_color.clone(),
            production_like: self.envl.production_like,
        };
        if let Err(e) = next.add(label) {
            self.envl.notice = Some((format!("Not added: {e}."), true));
            cx.notify();
            return;
        }
        let added = next
            .labels()
            .last()
            .map(|l| l.name.clone())
            .unwrap_or_default();
        let done = format!("Added \u{201c}{added}\u{201d}. Pick it in a session's Environment.");
        if self.env_labels_commit(format!("add {added}"), next, done, cx) {
            input.update(cx, |i, cx| i.set_text("", cx));
            if let Some(color) = self.envl.new_color.as_ref() {
                color.update(cx, |i, cx| i.set_text("", cx));
            }
            self.envl.production_like = false;
            let field = cx.new(|cx| {
                TextInput::new("#RRGGBB", custom_color.as_deref().unwrap_or_default(), cx)
                    .mono()
                    .first_line_paste()
                    .max_len(7)
            });
            let label_name = added.clone();
            self._subs.push(cx.subscribe(
                &field,
                move |ws, field, _: &crate::text_input::InputEvent, cx| {
                    if let Some(value) = valid_hex(&field.read(cx).text()) {
                        ws.env_label_change(label_name.clone(), |l| l.custom_color = value, cx);
                    }
                },
            ));
            self.envl.colors.insert(added, field);
        }
    }

    fn env_label_change(
        &mut self,
        name: String,
        change: impl FnOnce(&mut EnvLabel),
        cx: &mut Context<Self>,
    ) {
        let mut next = (*env_labels::installed()).clone();
        let Some(mut l) = next.get(&name).cloned() else {
            return;
        };
        let before = l.clone();
        change(&mut l);
        if l == before {
            return;
        }
        let done = format!(
            "\u{201c}{}\u{201d}: {}, {}.",
            l.name,
            l.colour.name().to_lowercase(),
            if l.production_like {
                "production-like (PROD guards)"
            } else {
                "not production-like"
            }
        );
        let key = format!("change {name} {} {}", l.colour.name(), l.production_like);
        if let Err(e) = next.update(&name, l) {
            self.envl.notice = Some((format!("Not changed: {e}."), true));
            cx.notify();
            return;
        }
        self.env_labels_commit(key, next, done, cx);
    }

    fn env_label_delete(&mut self, name: String, cx: &mut Context<Self>) {
        let mut next = (*env_labels::installed()).clone();
        if !next.remove(&name) {
            return;
        }
        let n = usage(&self.env_entries(), &name);
        let done = if n == 0 {
            format!("Deleted \u{201c}{name}\u{201d}.")
        } else {
            format!(
                "Deleted \u{201c}{name}\u{201d}. {n} session{} keep the tag as plain text.",
                if n == 1 { "" } else { "s" }
            )
        };
        self.env_labels_commit(format!("delete {name}"), next, done, cx);
    }

    fn env_labels_export(&mut self, cx: &mut Context<Self>) {
        let body = env_labels::installed().to_toml();
        let dir = crate::platform::home_dir().unwrap_or_else(std::env::temp_dir);
        let rx = cx.prompt_for_new_path(&dir, Some("myxterm-environment-labels.toml"));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(path))) = rx.await else { return };
            let msg = match myxterm_paths::store::write_atomic(&path, body.as_bytes(), false) {
                Ok(()) => (format!("Exported to {}.", path.display()), false),
                Err(e) => (format!("Couldn't export to {}: {e}.", path.display()), true),
            };
            let _ = this.update(cx, |ws, cx| {
                ws.envl.notice = Some(msg);
                cx.notify();
            });
        })
        .detach();
    }

    fn env_labels_import(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Import labels".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let read = EnvLabels::load(&path);
            let _ = this.update(cx, |ws, cx| ws.env_labels_merge(path, read, cx));
        })
        .detach();
    }

    /// An imported file: merged by name (same name replaced, new ones added), all or nothing.
    fn env_labels_merge(
        &mut self,
        path: std::path::PathBuf,
        read: Result<EnvLabels, env_labels::LabelError>,
        cx: &mut Context<Self>,
    ) {
        let imported = match read {
            Ok(l) if l.is_empty() => {
                self.envl.notice = Some((format!("{} has no labels.", path.display()), true));
                cx.notify();
                return;
            }
            Ok(l) => l,
            Err(e) => {
                self.envl.notice =
                    Some((format!("Not imported from {}: {e}.", path.display()), true));
                cx.notify();
                return;
            }
        };
        let mut next = (*env_labels::installed()).clone();
        match next.merge(&imported) {
            Ok((added, replaced)) => {
                let done = format!(
                    "Imported from {}: {added} added, {replaced} updated.",
                    path.display()
                );
                self.env_labels_commit(format!("import {}", path.display()), next, done, cx);
            }
            Err(e) => {
                self.envl.notice =
                    Some((format!("Not imported from {}: {e}.", path.display()), true));
                cx.notify();
            }
        }
    }

    /// A small on/off switch for one label (the settings rows' switch takes no captures).
    fn env_switch(
        id: impl Into<gpui::ElementId>,
        on: bool,
        cx: &mut Context<Self>,
        toggle: impl Fn(&mut Workspace, &mut Context<Workspace>) + 'static,
    ) -> gpui::Stateful<gpui::Div> {
        focusable(div().id(id))
            .w(px(36.0))
            .h(px(20.0))
            .flex_none()
            .rounded_full()
            .p(px(2.0))
            .flex()
            .cursor_pointer()
            .when(on, |d| d.justify_end().bg(c(color::ACCENT_FILL)))
            .when(!on, |d| {
                d.bg(c(color::HOVER))
                    .border_1()
                    .border_color(c(color::CONTROL_BORDER))
            })
            .on_click(cx.listener(move |ws, _, _, cx| toggle(ws, cx)))
            .child(
                div()
                    .size(px(if on { 16.0 } else { 14.0 }))
                    .rounded_full()
                    .bg(c(if on {
                        color::ON_ACCENT
                    } else {
                        color::TEXT_SECONDARY
                    })),
            )
    }

    /// The card under the Hosts settings.
    pub(super) fn env_labels_card(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let labels = env_labels::installed();
        let entries = self.env_entries();
        let mut card = div()
            .rounded(px(size::R_LG))
            .bg(c(color::SURFACE))
            .border_1()
            .border_color(c(color::BORDER))
            .shadow(theme::elevation(1))
            .flex()
            .flex_col();
        let row = || {
            div()
                .px_4()
                .py_3()
                .flex()
                .items_center()
                .gap_3()
                .border_b_1()
                .border_color(c(color::SEPARATOR))
        };
        if env_labels::failed_closed() {
            card = card.child(row().child(div().text_color(c(color::PROD_TEXT)).child(
                "environments.toml couldn't be read: every custom-labelled session is treated as PROD until it is fixed or replaced here.",
            )));
        }
        for (i, l) in labels.labels().iter().enumerate() {
            let name = l.name.clone();
            let n = usage(&entries, &name);
            let (n2, n3) = (name.clone(), name.clone());
            let prod = l.production_like;
            let builtin = ["PROD", "STG", "STAND", "TEST"]
                .iter()
                .any(|b| same(b, &name));
            let color_input = self.envl.colors.get(&name).cloned();
            let picker_name = name.clone();
            let picker_color = l.custom_color.as_deref().and_then(parse_hex);
            card = card.child(
                row()
                    .child(
                        div()
                            .w(px(150.0))
                            .flex_none()
                            .child(env_plate(&name, false)),
                    )
                    .children(color_input.map(|field| div().w(px(100.0)).flex_none().child(field)))
                    .child(
                        Self::button_kind(("envl-pick", i), "", "Pick…", ButtonKind::Ghost)
                            .on_click(cx.listener(move |ws, _, _, cx| {
                                ws.envl.picker =
                                    if ws.envl.picker.as_deref() == Some(picker_name.as_str()) {
                                        None
                                    } else {
                                        Some(picker_name.clone())
                                    };
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .items_center()
                            .gap_2()
                            .when(!builtin, |d| {
                                d.child(Self::env_switch(
                                    ("envl-prod", i),
                                    prod,
                                    cx,
                                    move |ws, cx| {
                                        ws.env_label_change(
                                            n2.clone(),
                                            |l| l.production_like = !l.production_like,
                                            cx,
                                        )
                                    },
                                ))
                            })
                            .child(div().text_color(c(color::TEXT_SECONDARY)).child(
                                if builtin && prod {
                                    "Production · protected"
                                } else if same(&name, "STG") {
                                    "Staging"
                                } else if same(&name, "STAND") {
                                    "Stand"
                                } else if same(&name, "TEST") {
                                    "Test"
                                } else if prod {
                                    "Production-like: PROD guards"
                                } else {
                                    "Production-like"
                                },
                            )),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_color(c(color::TEXT_SECONDARY))
                            .child(match n {
                                0 => "unused".to_string(),
                                1 => "1 session".to_string(),
                                n => format!("{n} sessions"),
                            }),
                    )
                    .when(!builtin, |d| {
                        d.child(
                            Self::button_kind(("envl-del", i), "", "Delete", ButtonKind::Ghost)
                                .on_click(cx.listener(move |ws, _, _, cx| {
                                    ws.env_label_delete(n3.clone(), cx)
                                })),
                        )
                    }),
            );
            if self.envl.picker.as_deref() == Some(name.as_str()) {
                let picker_name = name.clone();
                card = card.child(
                    row()
                        .child(
                            div()
                                .flex_1()
                                .child(color_spectrum(&picker_name, picker_color, cx)),
                        )
                        .child(
                            div()
                                .text_color(c(color::TEXT_SECONDARY))
                                .child("Drag across the spectrum; the label updates as you move."),
                        ),
                );
            }
        }
        if labels.is_empty() {
            card = card.child(
                row().child(
                    div()
                        .text_color(c(color::TEXT_SECONDARY))
                        .child("No labels of your own yet. Add DEV, QA, DR, a customer name…"),
                ),
            );
        }
        // The add row.
        let prod = self.envl.production_like;
        card = card.child(
            row()
                .children(
                    self.envl
                        .name
                        .clone()
                        .map(|i| div().w(px(220.0)).flex_none().child(i)),
                )
                .children(
                    self.envl
                        .new_color
                        .clone()
                        .map(|field| div().w(px(120.0)).flex_none().child(field)),
                )
                .child(
                    Self::button_kind("envl-new-pick", "", "Pick…", ButtonKind::Ghost).on_click(
                        cx.listener(|ws, _, _, cx| {
                            ws.envl.picker = if ws.envl.picker.as_deref() == Some("__new__") {
                                None
                            } else {
                                Some("__new__".into())
                            };
                            cx.notify();
                        }),
                    ),
                )
                .child(
                    div()
                        .flex_1()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(Self::env_switch("envl-new-prod", prod, cx, |ws, cx| {
                            ws.envl.production_like = !ws.envl.production_like;
                            cx.notify();
                        }))
                        .child(
                            div()
                                .text_color(c(color::TEXT_SECONDARY))
                                .child("Production-like"),
                        ),
                )
                .child(
                    Self::button_kind("envl-add", "plus", "Add", ButtonKind::Primary)
                        .on_click(cx.listener(|ws, _, _, cx| ws.env_label_add(cx))),
                ),
        );
        if self.envl.picker.as_deref() == Some("__new__") {
            let selected = self
                .envl
                .new_color
                .as_ref()
                .and_then(|field| parse_hex(&field.read(cx).text()));
            card = card.child(
                row().child(
                    div()
                        .flex_1()
                        .child(color_spectrum("__new__", selected, cx)),
                ),
            );
        }
        let mut footer = div()
            .px_4()
            .py_3()
            .flex()
            .items_center()
            .gap_3()
            .child(
                Self::button_kind("envl-import", "", "Import…", ButtonKind::Secondary)
                    .on_click(cx.listener(|ws, _, _, cx| ws.env_labels_import(cx))),
            )
            .child(
                Self::button_kind("envl-export", "", "Export…", ButtonKind::Secondary)
                    .on_click(cx.listener(|ws, _, _, cx| ws.env_labels_export(cx))),
            );
        if let Some((text, err)) = &self.envl.notice {
            footer = footer.child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_color(c(if *err {
                        color::PROD_TEXT
                    } else {
                        color::TEXT_SECONDARY
                    }))
                    .child(text.clone()),
            );
        }
        card.child(footer).into_any_element()
    }
}

fn valid_hex(value: &str) -> Option<Option<String>> {
    let value = value.trim();
    if value.is_empty() {
        return Some(None);
    }
    let hex = value.strip_prefix('#')?;
    (hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| Some(format!("#{hex}").to_ascii_uppercase()))
}

fn parse_hex(value: &str) -> Option<u32> {
    let value = value.strip_prefix('#').unwrap_or(value);
    (value.len() == 6)
        .then(|| u32::from_str_radix(value, 16).ok())
        .flatten()
}

#[derive(Clone)]
struct ColorDrag {
    name: String,
}

fn color_spectrum(
    name: &str,
    selected_color: Option<u32>,
    cx: &mut Context<Workspace>,
) -> gpui::Stateful<gpui::Div> {
    let drag_name = name.to_string();
    let paint_id = name.to_string();
    let marker = selected_color.map(picker_marker);
    div()
        .id(gpui::SharedString::from(format!(
            "env-color-spectrum-{paint_id}"
        )))
        .relative()
        .w(px(240.0))
        .h(px(64.0))
        .rounded(px(size::R_SM))
        .overflow_hidden()
        .cursor(gpui::CursorStyle::Crosshair)
        .on_drag(ColorDrag { name: drag_name }, |_, _, _, cx| {
            cx.new(|_| super::pane_split::NoPreview)
        })
        .on_drag_move(
            cx.listener(|ws, ev: &gpui::DragMoveEvent<ColorDrag>, _, cx| {
                let bounds = ev.bounds;
                let width = f32::from(bounds.size.width).max(1.0);
                let height = f32::from(bounds.size.height).max(1.0);
                let dx = f32::from(ev.event.position.x - bounds.origin.x);
                let dy = f32::from(ev.event.position.y - bounds.origin.y);
                if dx < 0.0 || dy < 0.0 || dx >= width || dy >= height {
                    return;
                }
                let x = dx / width;
                let y = dy / height;
                let color = hsv_rgb(x * 360.0, 0.88, 1.0 - y * 0.68);
                let hex = format!("#{color:06X}");
                let name = ev.drag(cx).name.clone();
                if name == "__new__" {
                    if let Some(field) = ws.envl.new_color.clone() {
                        field.update(cx, |input, cx| input.set_text(&hex, cx));
                    }
                    cx.notify();
                } else {
                    ws.env_label_change(
                        name.clone(),
                        |label| label.custom_color = Some(hex.clone()),
                        cx,
                    );
                    if let Some(field) = ws.envl.colors.get(&name).cloned() {
                        field.update(cx, |input, cx| input.set_text(&hex, cx));
                    }
                }
            }),
        )
        .child(
            gpui::canvas(
                |_, _, _| {},
                move |bounds, (), window, _| {
                    let width = f32::from(bounds.size.width);
                    let height = f32::from(bounds.size.height);
                    let columns = 48;
                    let rows = 12;
                    for x in 0..columns {
                        for y in 0..rows {
                            let hue = x as f32 / columns as f32 * 360.0;
                            let value = 1.0 - y as f32 / rows as f32 * 0.68;
                            let color = hsv_rgb(hue, 0.88, value);
                            let left = width * x as f32 / columns as f32;
                            let top = height * y as f32 / rows as f32;
                            let rect = gpui::Bounds::new(
                                gpui::point(bounds.origin.x + px(left), bounds.origin.y + px(top)),
                                gpui::size(
                                    px(width / columns as f32 + 0.5),
                                    px(height / rows as f32 + 0.5),
                                ),
                            );
                            window.paint_quad(gpui::fill(rect, theme::lit(color)));
                        }
                    }
                },
            )
            .absolute()
            .size_full(),
        )
        .when_some(marker, |picker, (x, y)| {
            picker.child(
                div()
                    .absolute()
                    .left(px(x * 240.0 - 6.0))
                    .top(px(y * 64.0 - 6.0))
                    .w(px(12.0))
                    .h(px(12.0))
                    .rounded_full()
                    .border_2()
                    .border_color(gpui::white()),
            )
        })
}

/// Approximate the current RGB color on this picker (the picker fixes saturation to 88%).
fn picker_marker(rgb: u32) -> (f32, f32) {
    let r = ((rgb >> 16) & 0xff) as f32 / 255.0;
    let g = ((rgb >> 8) & 0xff) as f32 / 255.0;
    let b = (rgb & 0xff) as f32 / 255.0;
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let delta = max - min;
    let hue = if delta == 0.0 {
        0.0
    } else if max == r {
        60.0 * (((g - b) / delta).rem_euclid(6.0))
    } else if max == g {
        60.0 * ((b - r) / delta + 2.0)
    } else {
        60.0 * ((r - g) / delta + 4.0)
    };
    let x = (hue / 360.0).clamp(0.0, 1.0);
    let y = ((1.0 - max) / 0.68).clamp(0.0, 1.0);
    (x, y)
}

fn hsv_rgb(hue: f32, saturation: f32, value: f32) -> u32 {
    let chroma = value * saturation;
    let h = hue.rem_euclid(360.0) / 60.0;
    let x = chroma * (1.0 - (h.rem_euclid(2.0) - 1.0).abs());
    let (r, g, b) = match h as u32 {
        0 => (chroma, x, 0.0),
        1 => (x, chroma, 0.0),
        2 => (0.0, chroma, x),
        3 => (0.0, x, chroma),
        4 => (x, 0.0, chroma),
        _ => (chroma, 0.0, x),
    };
    let m = value - chroma;
    let channel = |v: f32| ((v + m) * 255.0).round() as u32;
    (channel(r) << 16) | (channel(g) << 8) | channel(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn label(name: &str, production_like: bool) -> EnvLabel {
        EnvLabel {
            name: name.into(),
            colour: EnvColour::Slate,
            custom_color: None,
            production_like,
        }
    }

    #[test]
    fn a_change_that_drops_prod_guards_names_the_labels_and_the_sessions() {
        let now = EnvLabels::new(vec![
            label("QA", false),
            label("Acme DR", true),
            label("DR2", true),
        ])
        .unwrap();
        // Switching one off, deleting another: both lose guards; adding or keeping doesn't.
        let mut next = now.clone();
        next.update("acme dr", label("Acme DR", false)).unwrap();
        next.remove("DR2");
        next.add(label("New", true)).unwrap();
        assert_eq!(
            guards_lost(&now, &next),
            vec!["Acme DR".to_string(), "DR2".to_string()]
        );
        assert!(guards_lost(&next, &now).is_empty() || guards_lost(&next, &now) == vec!["New"]);
        assert!(guards_lost(&now, &now).is_empty());

        let mut a = myxterm_sessions::entry("a", "h1", None, None);
        a.environment = Some(" acme dr ".into());
        let mut b = myxterm_sessions::entry("b", "h2", None, None);
        b.environment = Some("ACME DR".into());
        let c = myxterm_sessions::entry("c", "h3", None, None);
        assert_eq!(usage(&[a, b, c], "Acme DR"), 2);
        let t = arm_text(&["Acme DR".into()], 2);
        assert!(
            t.starts_with(
                "2 sessions labelled \u{201c}Acme DR\u{201d} would lose the PROD guards."
            ),
            "{t}"
        );
        assert!(arm_text(&["X".into()], 1).starts_with("1 session labelled"));
    }
}
