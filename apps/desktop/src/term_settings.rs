//! Settings → Terminal: font, font size and colour scheme (TERM-126), applied live to every terminal pane through the
//! [`crate::theme::TerminalLook`] global. Design review: docs/reviews/ui/FABLE_2026-12-12_terminal-settings.md (local).

use super::settings_page::setting_value;
use super::*;
use crate::app_settings::TerminalScheme;
use crate::list_picker::{ListPicker, PickItem, PickerEvent, Swatch};
use gpui::{SharedString, Task};
use myxterm_terminal::Scheme;

/// The stored Terminal settings (settings.toml `terminal_font`, `terminal_font_size`, `terminal_scheme`).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct TermLook {
    /// `None` = the bundled JetBrains Mono.
    pub font: Option<String>,
    pub size: u8,
    pub scheme: TerminalScheme,
    /// Custom colours over the scheme (issue #238); `None`: the scheme's own. A stored list that doesn't read as
    /// 16 to 19 colours counts as none (the row shows the stored text so it can be fixed).
    pub colors: Option<myxterm_terminal::ColorOverrides>,
    /// "Tint the background by environment" (issue #330).
    pub tint: crate::env_tint::TintScope,
    /// Background image (APP-123).
    pub picture: crate::term_picture::Choice,
}

impl TermLook {
    pub fn from_settings(s: &crate::app_settings::Settings) -> TermLook {
        TermLook {
            font: s.terminal_font.clone().filter(|f| !f.trim().is_empty()),
            size: s.terminal_font_size,
            scheme: s.terminal_scheme,
            colors: myxterm_terminal::ColorOverrides::parse(&s.terminal_colors.join(" "))
                .ok()
                .flatten(),
            tint: s.terminal_env_tint,
            picture: crate::term_picture::Choice {
                file: s.terminal_image.clone(),
                fit: s.terminal_image_fit,
                strength: s.terminal_image_strength,
            },
        }
    }

    /// The base size actually used (a hand-edited value out of range is clamped, not rejected).
    pub fn size_px(&self) -> f32 {
        crate::theme::TerminalLook::clamp_size(f32::from(self.size))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PickerFor {
    Font,
    Scheme,
    /// "Login for new sessions".
    Login,
}

/// The fixed-width font scan: started by the first open of the font picker, once per process.
pub(crate) enum FontScan {
    NotStarted,
    Running(#[allow(dead_code)] Task<()>),
    Done(Vec<String>),
}

pub(crate) struct TermUi {
    pub size_input: Option<Entity<TextInput>>,
    /// Custom colours (issue #238): the field, and why the last text was refused.
    pub colors_input: Option<Entity<TextInput>>,
    pub colors_error: Option<String>,
    pub picker: Option<(PickerFor, Entity<ListPicker>)>,
    /// The scheme list opened over a window (a pane's menu, the theme menu, the palette), and the window it is in.
    pub float: Option<(super::strips::WinId, Entity<ListPicker>, Subscription)>,
    pub scan: FontScan,
    /// The stored family as measured when applied: `None` = bundled; `Some(None)` = not installed here;
    /// `Some(Some(fixed))` = installed, fixed-width or not.
    pub font_state: Option<Option<bool>>,
    pub font_button: FocusHandle,
    pub scheme_button: FocusHandle,
    pub login_button: FocusHandle,
    pub generation: u32,
    /// The picker closed by a press outside it, and when: the press on its own button then doesn't reopen it.
    pub closed: Option<(PickerFor, std::time::Instant)>,
    pub subs: Vec<Subscription>,
}

impl TermUi {
    pub fn new(cx: &mut App) -> TermUi {
        TermUi {
            size_input: None,
            float: None,
            colors_input: None,
            colors_error: None,
            picker: None,
            scan: FontScan::NotStarted,
            font_state: None,
            font_button: cx.focus_handle(),
            scheme_button: cx.focus_handle(),
            login_button: cx.focus_handle(),
            generation: 0,
            closed: None,
            subs: Vec::new(),
        }
    }
}

/// The Font size row's help, with the zoom chords taken from the table the bindings are made from
/// (review M6), so the text can't drift from the bindings again.
pub(crate) fn size_help() -> String {
    let key = crate::keybinds::how;
    tr!(
        "Where every terminal pane starts, 8–32. {zoom_in} and {zoom_out} zoom only the pane you are in, and so does {wheel} + mouse wheel over a pane; {reset} brings it back to this size.",
        zoom_in = key("a-zoom-in"),
        zoom_out = key("a-zoom-out"),
        wheel = if crate::platform::IS_MAC {
            "Control" // l10n: not-ui key name
        } else {
            "Ctrl" // l10n: not-ui key name
        },
        reset = key("a-zoom-0")
    )
}

/// The scheme row's text for a choice under theme `t`: "Automatic · MyXterm Night" or the scheme's name.
pub(crate) fn scheme_label(choice: TerminalScheme, t: theme::Theme) -> String {
    match choice.fixed() {
        Some(s) => s.name().to_string(),
        None => tr!(
            "Automatic · {scheme}",
            scheme = theme::theme_scheme(t).name()
        ),
    }
}

/// A small square of a colour the user chose (never a theme role).
pub(crate) fn colour_sample(rgb: u32) -> gpui::Div {
    div()
        .flex_none()
        .size(px(16.0))
        .rounded(px(3.0))
        .border_1()
        .border_color(c(color::BORDER))
        .bg(gpui::rgb(rgb))
}

/// A scheme's sample for the picker and the row.
pub(crate) fn swatch(s: Scheme) -> Swatch {
    let p = s.palette();
    Swatch {
        bg: p.background,
        fg: p.foreground,
        colours: [
            p.ansi[1], p.ansi[2], p.ansi[3], p.ansi[4], p.ansi[5], p.ansi[6], p.ansi[7], p.ansi[8],
        ],
    }
}

/// The note under the scheme row: a non-HC scheme chosen while the High contrast theme is on.
pub(crate) fn scheme_note(choice: TerminalScheme, t: theme::Theme) -> Option<&'static str> {
    let s = choice.fixed()?;
    (t == theme::Theme::HighContrast && !s.is_high_contrast()).then_some(tr!(
        "High contrast is on. This scheme isn’t a high-contrast one."
    ))
}

/// The scheme picker's rows: Automatic, then every bundled scheme.
pub(crate) fn scheme_items(t: theme::Theme) -> Vec<PickItem> {
    let auto = theme::theme_scheme(t);
    let mut v = vec![PickItem {
        id: "auto".into(),
        label: tr!(ctx = "colour scheme", "Automatic").into(),
        detail: Some(
            tr!(
                "Now {scheme}",
                scheme = auto.name().trim_start_matches("MyXterm ")
            )
            .into(),
        ),
        swatch: Some(swatch(auto)),
        font: None,
        icon: None,
        words: None,
    }];
    for s in Scheme::ALL {
        v.push(PickItem {
            id: s.id().into(),
            label: s.name().into(),
            detail: Some(
                if s.is_high_contrast() {
                    tr!(ctx = "colour scheme kind", "High contrast")
                } else if s.is_light() {
                    tr!(ctx = "colour scheme kind", "Light")
                } else {
                    tr!(ctx = "colour scheme kind", "Dark")
                }
                .into(),
            ),
            swatch: Some(swatch(s)),
            font: None,
            icon: None,
            words: None,
        });
    }
    v
}

/// The id a picked scheme row reports, as a choice.
pub(crate) fn scheme_of_id(id: &str) -> TerminalScheme {
    TerminalScheme::ALL
        .into_iter()
        .find(|t| t.fixed().map(Scheme::id) == Some(id))
        .unwrap_or(TerminalScheme::Auto)
}

/// The font picker's rows from a finished scan (or none yet: just the bundled face).
pub(crate) fn font_items(found: &[String]) -> Vec<PickItem> {
    crate::term_fonts::rows(found, cfg!(windows))
        .into_iter()
        .map(|r| PickItem {
            id: r.family.clone().unwrap_or_default().into(),
            label: r.label.into(),
            detail: r.detail.map(Into::into),
            swatch: None,
            font: Some(theme::terminal_font(r.family.as_deref())),
            icon: None,
            words: None,
        })
        .collect()
}

/// Why the scheme can't be chosen here: an administrator's policy sets it.
pub(super) fn scheme_locked() -> Option<&'static str> {
    super::settings_page::Policy::current().lock_of("terminal_scheme")
}

/// In the order of `term_picture::Fit::ALL`; the session editor has them too.
pub(crate) fn picture_fit_labels() -> [&'static str; 3] {
    [
        tr!(ctx = "background image", "Fill"),
        tr!(ctx = "background image", "Fit"),
        tr!(ctx = "background image", "Tile"),
    ]
}

/// In the order of `term_picture::Strength::ALL`.
pub(crate) fn picture_strength_labels() -> [&'static str; 3] {
    [
        tr!(ctx = "background image", "Faint"),
        tr!(ctx = "background image", "Medium"),
        tr!(ctx = "background image", "Strong"),
    ]
}

impl Workspace {
    /// Builds the [`crate::theme::TerminalLook`] from the stored settings and installs it: every pane takes it on its
    /// next frame (visible ones now; background tabs when shown). A stored family that isn't installed draws the
    /// bundled face (the row says so) and stays stored.
    pub(super) fn apply_terminal_look(&mut self, cx: &mut Context<Self>) {
        let family = self.term_look.font.clone();
        let state = family.as_deref().map(|f| {
            let ts = cx.text_system().clone();
            crate::term_fonts::measure(&ts, f)
        });
        self.term_ui.font_state = state;
        let font = match (&family, state) {
            (Some(f), Some(Some(_))) => theme::terminal_font(Some(f)),
            _ => theme::mono_font(),
        };
        self.term_ui.generation = self.term_ui.generation.wrapping_add(1);
        cx.set_global(theme::TerminalLook {
            font,
            generation: self.term_ui.generation,
            size: self.term_look.size_px(),
            scheme: self.term_look.scheme.fixed(),
            colors: self.term_look.colors,
            tint: self.term_look.tint,
        });
        crate::term_picture::set(self.term_look.picture.clone(), cx);
        cx.refresh_windows();
    }

    /// Sets the custom colours (issue #238), every pane takes them on its next frame. `None`: the scheme's own.
    pub(super) fn set_term_colors(
        &mut self,
        colors: Option<myxterm_terminal::ColorOverrides>,
        cx: &mut Context<Self>,
    ) {
        self.term_ui.colors_error = None;
        let text = colors.map(|c| c.to_words().join(" ")).unwrap_or_default();
        if let Some(input) = self.term_ui.colors_input.clone()
            && input.read(cx).text() != text
        {
            input.update(cx, |i, cx| i.set_text(&text, cx));
        }
        if self.term_look.colors != colors {
            self.term_look.colors = colors;
            let mut look = theme::terminal_look(cx).clone();
            look.colors = colors;
            cx.set_global(look);
            cx.refresh_windows();
            self.save_settings();
        }
        cx.notify();
    }

    /// Commits what the colours field holds (Enter, leaving the field): 16 to 19 colours apply, an empty field goes
    /// back to the scheme's colours, anything else keeps the colours in use and says what is wrong.
    pub(super) fn commit_term_colors(&mut self, cx: &mut Context<Self>) {
        let Some(input) = self.term_ui.colors_input.clone() else {
            return;
        };
        let text = input.read(cx).text();
        match myxterm_terminal::ColorOverrides::parse(&text) {
            Ok(colors) => self.set_term_colors(colors, cx),
            Err(e) => {
                self.term_ui.colors_error = Some(e);
                cx.notify();
            }
        }
    }

    pub(super) fn set_term_font(&mut self, family: Option<String>, cx: &mut Context<Self>) {
        self.term_look.font = family.filter(|f| !f.trim().is_empty());
        self.apply_terminal_look(cx);
        self.save_settings();
        cx.notify();
    }

    pub(super) fn set_term_size(&mut self, size: u8, cx: &mut Context<Self>) {
        let size = (size as f32).clamp(size::TERMINAL_FONT_MIN, size::TERMINAL_FONT_MAX) as u8;
        if let Some(input) = self.term_ui.size_input.clone() {
            input.update(cx, |i, cx| i.set_text(&size.to_string(), cx));
        }
        if size == self.term_look.size {
            return;
        }
        self.term_look.size = size;
        self.apply_terminal_look(cx);
        self.save_settings();
        cx.notify();
    }

    /// "Tint the background by environment" (issue #330): every pane rebuilds its palette on its next frame.
    pub(super) fn set_term_tint(
        &mut self,
        tint: crate::env_tint::TintScope,
        cx: &mut Context<Self>,
    ) {
        if self.term_look.tint == tint {
            return;
        }
        self.term_look.tint = tint;
        let mut look = theme::terminal_look(cx).clone();
        look.tint = tint;
        cx.set_global(look);
        cx.refresh_windows();
        self.save_settings();
        cx.notify();
    }

    pub(super) fn set_term_picture(
        &mut self,
        choice: crate::term_picture::Choice,
        cx: &mut Context<Self>,
    ) {
        self.term_look.picture = choice.clone();
        crate::term_picture::set(choice, cx);
        self.save_settings();
        cx.notify();
    }

    fn choose_term_picture(&mut self, cx: &mut Context<Self>) {
        let rx = crate::grants::pick(
            gpui::PathPromptOptions {
                files: true,
                directories: false,
                multiple: false,
                prompt: Some(tr!(ctx = "file dialog", "Use this image").into()),
            },
            cx,
        );
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(mut paths))) = rx.await
                && !paths.is_empty()
            {
                let file = paths.swap_remove(0).display().to_string();
                let _ = this.update(cx, |ws, cx| {
                    let choice = crate::term_picture::Choice {
                        file,
                        ..ws.term_look.picture.clone()
                    };
                    ws.set_term_picture(choice, cx);
                });
            }
        })
        .detach();
    }

    /// The file with Choose and Remove; with a file, how it fills the pane and how strong it is.
    pub(super) fn term_picture_control(
        &self,
        enabled: bool,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        use crate::term_picture::{Fit, Strength};
        let now = &self.term_look.picture;
        let name = std::path::Path::new(&now.file)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| tr!(ctx = "background image", "None").to_string());
        let t = theme::theme();
        let hc = theme::terminal_look(cx).scheme_for(t).is_high_contrast();
        let note = if now.file.is_empty() {
            None
        } else if let Some(p) = crate::term_picture::problem(cx) {
            Some((crate::term_picture::problem_text(p), color::ERROR))
        } else if !crate::env_tint::allowed(t, hc) {
            let text = tr!("High contrast never shows the background image.");
            Some((text, color::TEXT_TERTIARY))
        } else {
            None
        };
        let fit = Fit::ALL.iter().position(|f| *f == now.fit).unwrap_or(0);
        let strength = (Strength::ALL.iter())
            .position(|s| *s == now.strength)
            .unwrap_or(1);
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .max_w(px(180.0))
                            .truncate()
                            .text_color(c(color::TEXT_SECONDARY))
                            .child(name),
                    )
                    .when(enabled, |d| {
                        d.child(
                            Workspace::button(
                                "set-term-picture",
                                "folder",
                                tr!(ctx = "folder picker button", "Choose\u{2026}"),
                                false,
                            )
                            .h(px(26.0))
                            .on_click(cx.listener(|ws, _, _, cx| ws.choose_term_picture(cx))),
                        )
                        .when(!now.file.is_empty(), |d| {
                            d.child(
                                Workspace::button(
                                    "clear-term-picture",
                                    "close",
                                    tr!(ctx = "background image", "Remove"),
                                    false,
                                )
                                .h(px(26.0))
                                .on_click(cx.listener(
                                    |ws, _, _, cx| {
                                        let choice = crate::term_picture::Choice {
                                            file: String::new(),
                                            ..ws.term_look.picture.clone()
                                        };
                                        ws.set_term_picture(choice, cx);
                                    },
                                )),
                            )
                        })
                    }),
            )
            .when(!now.file.is_empty(), |d| {
                d.child(self.segments_live(
                    "set-term-picture-fit",
                    &picture_fit_labels(),
                    fit,
                    enabled,
                    cx,
                    |ws, i, _, cx| {
                        let choice = crate::term_picture::Choice {
                            fit: Fit::ALL[i.min(2)],
                            ..ws.term_look.picture.clone()
                        };
                        ws.set_term_picture(choice, cx);
                    },
                ))
                .child(self.segments_live(
                    "set-term-picture-strength",
                    &picture_strength_labels(),
                    strength,
                    enabled,
                    cx,
                    |ws, i, _, cx| {
                        let choice = crate::term_picture::Choice {
                            strength: Strength::ALL[i.min(2)],
                            ..ws.term_look.picture.clone()
                        };
                        ws.set_term_picture(choice, cx);
                    },
                ))
            })
            .when_some(note, |d, (text, col)| {
                d.child(
                    div()
                        .max_w(px(300.0))
                        .text_size(px(size::UI_SECONDARY))
                        .text_color(c(col))
                        .child(text),
                )
            })
            .into_any_element()
    }

    pub(super) fn set_term_scheme(&mut self, scheme: TerminalScheme, cx: &mut Context<Self>) {
        self.term_look.scheme = scheme;
        // The scheme needs no new font metrics: only the palette changes (panes compare it every frame).
        let mut look = theme::terminal_look(cx).clone();
        look.scheme = scheme.fixed();
        cx.set_global(look);
        cx.refresh_windows();
        self.save_settings();
        cx.notify();
    }

    /// Commits what the size field holds (Enter, leaving the field): a number is clamped to 8–32, anything else
    /// puts the current size back.
    pub(super) fn commit_term_size(&mut self, cx: &mut Context<Self>) {
        let Some(input) = self.term_ui.size_input.clone() else {
            return;
        };
        let text = input.read(cx).text();
        match text.trim().parse::<u16>() {
            Ok(n) => self.set_term_size(n.min(255) as u8, cx),
            Err(_) => {
                let now = self.term_look.size.to_string();
                input.update(cx, |i, cx| i.set_text(&now, cx));
            }
        }
    }

    /// The size field, made with the Settings page.
    pub(super) fn term_settings_init(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.term_ui.size_input.is_some() {
            return;
        }
        let input = cx.new(|cx| {
            TextInput::new("13", &self.term_look.size.to_string(), cx)
                .mono()
                .first_line_paste()
                .max_len(3)
        });
        let focus = input.read(cx).focus_handle(cx);
        // Committed when the field loses focus, never per keystroke (typing 14 must not pass through 1).
        self.term_ui
            .subs
            .push(cx.on_blur(&focus, window, |ws, _, cx| ws.commit_term_size(cx)));
        self.term_ui.size_input = Some(input);
        let now = self
            .term_look
            .colors
            .map(|c| c.to_words().join(" "))
            .unwrap_or_default();
        let colors = cx.new(|cx| {
            TextInput::new(
                tr!("#000000 #BB0000 #00BB00 … (16 colours, then foreground, background, cursor)"),
                &now,
                cx,
            )
            .mono()
            .max_len(8192)
        });
        let focus = colors.read(cx).focus_handle(cx);
        self.term_ui
            .subs
            .push(cx.on_blur(&focus, window, |ws, _, cx| ws.commit_term_colors(cx)));
        self.term_ui.colors_input = Some(colors);
    }

    pub(super) fn open_term_picker(
        &mut self,
        which: PickerFor,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .term_ui
            .picker
            .as_ref()
            .is_some_and(|(w, _)| *w == which)
        {
            return;
        }
        let picker = match which {
            PickerFor::Font => {
                let found = match &self.term_ui.scan {
                    FontScan::Done(f) => Some(f.clone()),
                    _ => None,
                };
                let selected: SharedString = self.term_look.font.clone().unwrap_or_default().into();
                let items = font_items(found.as_deref().unwrap_or_default());
                let picker = cx.new(|cx| {
                    let mut p =
                        ListPicker::new(tr!(ctx = "list name", "Font"), items, selected, true, cx);
                    p.set_footer(Some(
                        tr!("Installed a font just now? Restart MyXterm to see it.").into(),
                    ));
                    p
                });
                match found {
                    Some(f) => self.font_scan_done_note(&picker, &f, cx),
                    None => {
                        picker.update(cx, |p, cx| {
                            p.set_status(Some(tr!("Looking for fixed-width fonts…").into()), cx)
                        });
                        self.start_font_scan(cx);
                    }
                }
                picker
            }
            PickerFor::Scheme => {
                self.scheme_picker(tr!(ctx = "list name", "Colour scheme"), false, cx)
            }
            PickerFor::Login => {
                let row = |id: &str, label: &str, icon| crate::list_picker::PickItem {
                    id: id.to_owned().into(),
                    label: label.to_owned().into(),
                    detail: None,
                    swatch: None,
                    font: None,
                    icon,
                    words: None,
                };
                let mut logins = crate::credentials_view::labels();
                logins.sort_by_key(|(_, label)| label.to_lowercase());
                let mut items = vec![row("", tr!(ctx = "login for new sessions", "None"), None)];
                items.extend(logins.iter().map(|(id, l)| row(id, l, Some("key".into()))));
                let now = self.new_session_login.clone().unwrap_or_default();
                let name = tr!(ctx = "list name", "Login");
                cx.new(|cx| ListPicker::new(name, items, now.into(), true, cx))
            }
        };
        let sub = self.hub_subscribe(&picker, cx, move |ws, _, ev: &PickerEvent, window, cx| {
            if let PickerEvent::Picked(id) = ev {
                match which {
                    PickerFor::Font => {
                        let family = (!id.is_empty()).then(|| id.to_string());
                        ws.set_term_font(family, cx);
                    }
                    PickerFor::Scheme => ws.set_term_scheme(scheme_of_id(id), cx),
                    PickerFor::Login => {
                        ws.new_session_login = (!id.is_empty()).then(|| id.to_string());
                        ws.save_settings();
                    }
                }
            }
            ws.close_term_picker(window, cx);
        });
        self.term_ui.subs.push(sub);
        window.focus(&picker.read(cx).focus_handle(cx), cx);
        self.term_ui.picker = Some((which, picker));
        cx.notify();
    }

    /// `titled`: over the window, not under the Settings button, so it says what it is.
    fn scheme_picker(
        &self,
        name: &'static str,
        titled: bool,
        cx: &mut Context<Self>,
    ) -> Entity<ListPicker> {
        let selected: SharedString = (self.term_look.scheme.fixed())
            .map_or("auto", Scheme::id)
            .into();
        let items = scheme_items(theme::theme());
        cx.new(|cx| {
            let p = ListPicker::new(name, items, selected, false, cx);
            if titled { p.titled() } else { p }
        })
    }

    /// "Colours of all terminals…": the scheme list over the window the user is in; it says that it is for all of them,
    /// whichever pane's menu it was opened from (TAB_LOOK_R1 M9). An overlay: no terminal changes its size.
    pub(super) fn open_scheme_float(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(why) = scheme_locked() {
            return self.push_hint(why.to_string(), cx);
        }
        let win = self.strips[self.strip_in(window)].win;
        self.drop_floating_elsewhere(win, cx);
        let picker =
            self.scheme_picker(tr!(ctx = "list name", "Colours of all terminals"), true, cx);
        let sub = self.hub_subscribe(&picker, cx, |ws, _, ev: &PickerEvent, window, cx| {
            let float = ws.term_ui.float.take();
            if let PickerEvent::Picked(id) = ev {
                ws.set_term_scheme(scheme_of_id(id), cx);
            }
            // Back to the pane it was opened from, unless the click that closed it has gone to another control.
            if float.is_none_or(|(_, p, _)| p.read(cx).focus_handle(cx).is_focused(window)) {
                ws.refocus_active(window, cx);
            }
            cx.notify();
        });
        window.focus(&picker.read(cx).focus_handle(cx), cx);
        self.term_ui.float = Some((win, picker, sub));
        cx.notify();
    }

    pub(super) fn scheme_float_box(
        &self,
        win: super::strips::WinId,
        window: &Window,
    ) -> Option<impl IntoElement + use<>> {
        let (_, picker, _) = self.term_ui.float.as_ref().filter(|f| f.0 == win)?;
        let x = (window.viewport_size().width - px(crate::list_picker::WIDTH)) / 2.0;
        Some(
            gpui::deferred(
                gpui::anchored()
                    .position(gpui::point(x, px(96.0)))
                    .snap_to_window_with_margin(px(8.0))
                    .child(picker.clone()),
            )
            .with_priority(2),
        )
    }

    /// Closes the picker and gives the keyboard back to the button it opened from.
    pub(super) fn close_term_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((which, _)) = self.term_ui.picker.take() {
            self.term_ui.closed = Some((which, std::time::Instant::now()));
            let button = match which {
                PickerFor::Font => self.term_ui.font_button.clone(),
                PickerFor::Scheme => self.term_ui.scheme_button.clone(),
                PickerFor::Login => self.term_ui.login_button.clone(),
            };
            window.focus(&button, cx);
            cx.notify();
        }
    }

    fn start_font_scan(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.term_ui.scan, FontScan::NotStarted) {
            return;
        }
        let ts = cx.text_system().clone();
        let work = cx
            .background_executor()
            .spawn(async move { crate::term_fonts::scan(ts) });
        let task = cx.spawn(async move |ws, cx| {
            let found = work.await;
            let _ = ws.update(cx, |ws, cx| {
                if let Some((PickerFor::Font, picker)) = ws.term_ui.picker.clone() {
                    let items = font_items(&found);
                    picker.update(cx, |p, cx| {
                        p.set_items(items, cx);
                        p.set_status(None, cx);
                    });
                    ws.font_scan_done_note(&picker, &found, cx);
                }
                ws.term_ui.scan = FontScan::Done(found);
                cx.notify();
            });
        });
        self.term_ui.scan = FontScan::Running(task);
    }

    fn font_scan_done_note(&self, picker: &Entity<ListPicker>, found: &[String], cx: &mut App) {
        let only_bundled = font_items(found).len() == 1;
        picker.update(cx, |p, cx| {
            p.set_only_note(
                only_bundled.then(|| {
                    tr!(
                        "No other fixed-width fonts found on this computer. {font} is built in.",
                        font = theme::MONO_FONT
                    )
                    .into()
                }),
                cx,
            )
        });
    }

    /// A button that opens a picker: the current value and a chevron, with the picker anchored under it.
    fn picker_button(
        &self,
        which: PickerFor,
        face: Option<gpui::Font>,
        sample: Option<Swatch>,
        label: String,
        enabled: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let (id, focus) = match which {
            PickerFor::Font => ("set-term-font", self.term_ui.font_button.clone()),
            PickerFor::Scheme => ("set-term-scheme", self.term_ui.scheme_button.clone()),
            PickerFor::Login => ("set-new-login", self.term_ui.login_button.clone()),
        };
        let open = self
            .term_ui
            .picker
            .as_ref()
            .filter(|(w, _)| *w == which)
            .map(|(_, p)| p.clone());
        let swatch = sample.map(|s| {
            let mut strip = div()
                .flex()
                .flex_none()
                .gap(px(1.0))
                .p(px(2.0))
                .rounded(px(size::R_SM))
                .bg(theme::lit(s.bg))
                .border_1()
                .border_color(c(color::SEPARATOR_STRONG));
            for col in s.colours.iter().take(6) {
                strip = strip.child(div().size(px(7.0)).rounded(px(2.0)).bg(theme::lit(*col)));
            }
            strip
        });
        let button = focusable(div().id(id))
            .track_focus(&focus)
            .h(px(28.0))
            .w(px(crate::list_picker::WIDTH - 40.0))
            .max_w_full()
            .px(px(10.0))
            .flex()
            .items_center()
            .gap_2()
            .rounded(px(size::R_MD))
            .bg(c(color::RAISED))
            .border_1()
            .border_color(c(color::CONTROL_BORDER))
            .text_color(c(color::TEXT))
            .when(!enabled, |d| d.opacity(0.45))
            .when(enabled, |d| {
                d.cursor_pointer()
                    .on_click(cx.listener(move |ws, _, window, cx| {
                        let just_closed = ws.term_ui.closed.is_some_and(|(w, at)| {
                            w == which && at.elapsed() < std::time::Duration::from_millis(300)
                        });
                        if ws.term_ui.picker.as_ref().is_some_and(|(w, _)| *w == which) {
                            ws.close_term_picker(window, cx);
                        } else if !just_closed {
                            ws.open_term_picker(which, window, cx);
                        }
                    }))
                    .on_key_down(cx.listener(move |ws, ev: &KeyDownEvent, window, cx| {
                        if ev.keystroke.key == "down" {
                            ws.open_term_picker(which, window, cx);
                            cx.stop_propagation();
                        }
                    }))
            })
            .children(swatch)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .when_some(face, |d, f| d.font(f))
                    .child(label),
            )
            .child(icon("chevron-down", 14.0, color::TEXT_SECONDARY));
        div().relative().child(button).when_some(open, |d, picker| {
            d.child(
                div().absolute().top_full().right_0().child(
                    gpui::deferred(
                        gpui::anchored()
                            .anchor(gpui::Anchor::TopRight)
                            .snap_to_window_with_margin(px(8.0))
                            .child(div().pt(px(4.0)).child(picker)),
                    )
                    .with_priority(2),
                ),
            )
        })
    }

    /// "Login for new sessions" (SESS-002): one of the saved logins. A deleted one is said, and counts as none.
    pub(super) fn new_login_control(
        &self,
        enabled: bool,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let none = tr!(ctx = "login for new sessions", "None");
        let login = self.new_session_login.as_deref();
        let name = login.and_then(super::folder_login::login_name);
        let gone = login.is_some() && name.is_none();
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(self.picker_button(
                PickerFor::Login,
                None,
                None,
                name.unwrap_or_else(|| none.to_owned()),
                enabled,
                cx,
            ))
            .when(gone, |d| {
                d.child(
                    div()
                        .max_w(px(crate::list_picker::WIDTH - 40.0))
                        .text_size(px(size::UI_SECONDARY))
                        .text_color(c(color::WARN))
                        .child(setting_value(
                            "new_session_login",
                            tr!("The login you chose here was deleted, so new sessions start without one."),
                        )),
                )
            })
            .into_any_element()
    }

    pub(super) fn term_font_control(
        &self,
        enabled: bool,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let look_font = theme::terminal_look(cx).font.clone();
        let label = match &self.term_look.font {
            None => tr!("{font} (bundled)", font = theme::MONO_FONT),
            Some(f) => f.clone(),
        };
        let note = crate::term_fonts::note(self.term_look.font.as_deref(), self.term_ui.font_state);
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(self.picker_button(PickerFor::Font, Some(look_font), None, label, enabled, cx))
            .when_some(note, |d, n| {
                d.child(
                    div()
                        .max_w(px(crate::list_picker::WIDTH - 40.0))
                        .text_size(px(size::UI_SECONDARY))
                        .text_color(c(color::TEXT_SECONDARY))
                        .child(setting_value("terminal_font", n)),
                )
            })
            .when_some(crate::assets::user_fonts_dir(), |d, dir| {
                // Issue #391: fonts without installing them (a portable copy): the folder, created on first use.
                let loaded = crate::assets::USER_FONTS_LOADED.load(std::sync::atomic::Ordering::Relaxed);
                let text = if loaded == 0 {
                    tr!("Font files (.ttf, .otf) in MyXterm's fonts folder are loaded at the next start, without installing them.").to_string()
                } else {
                    trn!(
                        n = loaded,
                        one = "{n} font file loaded from MyXterm's fonts folder.",
                        other = "{n} font files loaded from MyXterm's fonts folder."
                    )
                };
                d.child(
                    div()
                        .max_w(px(crate::list_picker::WIDTH - 40.0))
                        .flex()
                        .flex_col()
                        .items_start()
                        .gap(px(2.0))
                        .text_size(px(size::UI_SECONDARY))
                        .text_color(c(color::TEXT_SECONDARY))
                        // Its own block, so the hint wraps inside the card (issue #391 follow-up):
                        // as a bare flex item it kept one line and ran past the card's edge.
                        .child(div().w_full().child(setting_value("terminal_font", text)))
                        .child(
                            focusable_flat(div().id("open-fonts-folder"))
.px(px(4.0))
.mx(px(-4.0))
                                .role(gpui::Role::Link)
                                .text_color(c(color::ACCENT))
                                .cursor_pointer()
                                .hover(|s| s.underline())
                                .child(tr!("Open the fonts folder"))
                                .on_click(move |_, _, cx| {
                                    if std::fs::create_dir_all(&dir).is_ok() {
                                        cx.open_with_system(&dir);
                                    }
                                }),
                        ),
                )
            })
            .into_any_element()
    }

    pub(super) fn term_size_control(
        &self,
        enabled: bool,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let size = self.term_look.size;
        let step = |id: &'static str, ic: &'static str, delta: i8, on: bool| {
            focusable(div().id(id))
                .size(px(28.0))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(size::R_MD))
                .bg(c(color::RAISED))
                .border_1()
                .border_color(c(color::BORDER))
                .when(!on, |d| d.opacity(0.45))
                .when(on, |d| {
                    d.cursor_pointer()
                        .on_click(cx.listener(move |ws, _, _, cx| {
                            let now = i16::from(ws.term_look.size);
                            ws.set_term_size((now + i16::from(delta)).clamp(0, 255) as u8, cx);
                        }))
                })
                .child(icon(ic, 14.0, color::TEXT_SECONDARY))
        };
        let min = size::TERMINAL_FONT_MIN as u8;
        let max = size::TERMINAL_FONT_MAX as u8;
        div()
            .flex()
            .items_center()
            .gap_1()
            .when(!enabled, |d| d.opacity(0.45))
            .child(step(
                "set-term-size-down",
                "minus",
                -1,
                enabled && size > min,
            ))
            .child(
                div()
                    .id("set-term-size")
                    .w(px(48.0))
                    // Enter commits; ↑ ↓ step by one while the field has focus (review S5).
                    .on_key_down(cx.listener(|ws, ev: &KeyDownEvent, _, cx| {
                        match ev.keystroke.key.as_str() {
                            "enter" => ws.commit_term_size(cx),
                            "up" | "down" => {
                                let up = ev.keystroke.key == "up";
                                let now = i16::from(ws.term_look.size);
                                ws.set_term_size(
                                    (now + if up { 1 } else { -1 }).clamp(0, 255) as u8,
                                    cx,
                                );
                            }
                            _ => return,
                        }
                        cx.stop_propagation();
                    }))
                    .when(enabled, |d| d.children(self.term_ui.size_input.clone()))
                    .when(!enabled, |d| {
                        d.child(setting_value("terminal_font_size", size.to_string()))
                    }),
            )
            .child(step("set-term-size-up", "plus", 1, enabled && size < max))
            .child(
                div()
                    .pl_1()
                    .text_size(px(size::UI_SECONDARY))
                    .text_color(c(color::TEXT_SECONDARY))
                    .child(setting_value("terminal_font_size", "px")),
            )
            .into_any_element()
    }

    pub(super) fn term_scheme_control(
        &self,
        enabled: bool,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let t = theme::theme();
        let choice = self.term_look.scheme;
        let now = choice.fixed().unwrap_or_else(|| theme::theme_scheme(t));
        let note = scheme_note(choice, t);
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(self.picker_button(
                PickerFor::Scheme,
                None,
                Some(swatch(now)),
                scheme_label(choice, t),
                enabled,
                cx,
            ))
            .when_some(note, |d, n| {
                d.child(
                    div()
                        .max_w(px(crate::list_picker::WIDTH - 40.0))
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .text_size(px(size::UI_SECONDARY))
                                .text_color(c(color::TEXT_SECONDARY))
                                .child(setting_value("terminal_scheme", n)),
                        )
                        .when(enabled, |d| {
                            d.child(
                                Self::button_kind(
                                    "set-term-scheme-hc",
                                    "contrast",
                                    tr!("Use MyXterm Night HC"),
                                    ButtonKind::Secondary,
                                )
                                .on_click(cx.listener(
                                    |ws, _, _, cx| ws.set_term_scheme(TerminalScheme::NightHc, cx),
                                )),
                            )
                        }),
                )
            })
            .into_any_element()
    }
}

impl Workspace {
    /// Settings → Terminal → "Tint the background by environment" (issue #330): Off / Production only / All
    /// environments, and a line when nothing will show (high contrast, or a scheme with no contrast to spare; review
    /// A-M5: a silent no-op would teach "no red = not PROD").
    pub(super) fn term_tint_control(
        &self,
        enabled: bool,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        use crate::env_tint::TintScope;
        let at = TintScope::ALL
            .iter()
            .position(|s| *s == self.term_look.tint)
            .unwrap_or(0);
        let t = theme::theme();
        let look = theme::terminal_look(cx);
        let note = if self.term_look.tint == TintScope::Off {
            None
        } else if !crate::env_tint::allowed(t, look.scheme_for(t).is_high_contrast()) {
            Some(tr!("High contrast never tints the background."))
        } else if !crate::env_tint::has_room(&look.palette_for(t)) {
            Some(tr!(
                "This colour scheme leaves no room for a tint: the text would lose contrast. Nothing is tinted."
            ))
        } else {
            None
        };
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(self.segments_live(
                "set-term-tint",
                &[
                    tr!(ctx = "setting value", "Off"),
                    tr!(ctx = "environment tint", "Production only"),
                    tr!(ctx = "environment tint", "All environments"),
                ],
                at,
                enabled,
                cx,
                |ws, i, _, cx| ws.set_term_tint(TintScope::ALL[i.min(2)], cx),
            ))
            .when_some(note, |d, n| {
                d.child(
                    div()
                        .max_w(px(crate::list_picker::WIDTH))
                        .text_size(px(size::UI_SECONDARY))
                        .text_color(c(color::TEXT_SECONDARY))
                        .child(setting_value("terminal_env_tint", n)),
                )
            })
            .into_any_element()
    }

    /// Settings → Terminal → Custom colours (issue #238): the field (paste a list of colours or a palette script),
    /// the 16 colours in use as swatches, and a Classic VGA button.
    pub(super) fn term_colors_control(
        &self,
        enabled: bool,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let in_use = self.term_look.colors;
        let swatches = in_use.map(|o| {
            let mut row = div().flex().flex_wrap().gap(px(2.0));
            for (i, col) in o.ansi.iter().enumerate() {
                row = row.child(colour_sample(*col).id(("term-color-swatch", i)).tooltip(
                    crate::files_panel::tip(
                        tr!("ANSI {i}: #{hex}", i = i, hex = format!("{col:06X}")),
                        &[],
                    ),
                ));
            }
            row
        });
        div()
            .flex()
            .flex_col()
            .gap_1()
            .w(px(crate::list_picker::WIDTH))
            .max_w_full()
            .when(!enabled, |d| d.opacity(0.45))
            .child(
                div()
                    .id("set-term-colors")
                    .on_key_down(cx.listener(|ws, ev: &KeyDownEvent, _, cx| {
                        if ev.keystroke.key == "enter" {
                            ws.commit_term_colors(cx);
                            cx.stop_propagation();
                        }
                    }))
                    .when(enabled, |d| d.children(self.term_ui.colors_input.clone())),
            )
            .when_some(self.term_ui.colors_error.clone(), |d, e| {
                d.child(
                    div()
                        .text_size(px(size::UI_SECONDARY))
                        .text_color(c(color::ERROR))
                        .child(setting_value("terminal_colors", e)),
                )
            })
            .children(swatches)
            .when(enabled, |d| {
                d.child(
                    div().flex().child(
                        Self::button_kind(
                            "set-term-colors-classic",
                            "contrast",
                            tr!("Classic VGA colours"),
                            ButtonKind::Secondary,
                        )
                        .on_click(cx.listener(|ws, _, _, cx| {
                            ws.set_term_colors(
                                Some(myxterm_terminal::ColorOverrides::from_list(
                                    &myxterm_terminal::CLASSIC_COLORS,
                                )),
                                cx,
                            )
                        })),
                    ),
                )
            })
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_size_help_names_the_bound_zoom_chords() {
        let help = size_help();
        if crate::platform::IS_MAC {
            assert!(
                help.contains("⌘=") && help.contains("⌘-") && help.contains("⌘0"),
                "{help}"
            );
        } else {
            assert!(
                help.contains("Ctrl+=") && help.contains("Ctrl+-") && help.contains("Ctrl+0"),
                "{help}"
            );
            assert!(!help.contains("Ctrl+Shift"), "{help}");
        }
        let wheel = if crate::platform::IS_MAC {
            "Control + mouse wheel"
        } else {
            "Ctrl + mouse wheel"
        };
        assert!(help.contains(wheel), "issue #278: {help}");
    }

    #[test]
    fn scheme_rows_round_trip_to_choices() {
        let items = scheme_items(theme::Theme::Light);
        assert_eq!(items.len(), 1 + Scheme::ALL.len());
        assert_eq!(items[0].id.as_ref(), "auto");
        assert!(
            items[0].detail.as_deref().unwrap().contains("Day"),
            "Automatic says what it is now"
        );
        assert_eq!(scheme_of_id("auto"), TerminalScheme::Auto);
        for it in &items[1..] {
            let choice = scheme_of_id(&it.id);
            assert_eq!(choice.fixed().map(Scheme::id), Some(it.id.as_ref()));
        }
        assert_eq!(scheme_of_id("neon"), TerminalScheme::Auto);
        assert_eq!(
            scheme_label(TerminalScheme::Auto, theme::Theme::Dark),
            "Automatic \u{b7} MyXterm Night"
        );
        assert_eq!(
            scheme_label(TerminalScheme::Sand, theme::Theme::Dark),
            "MyXterm Sand"
        );
    }

    /// Review S1: the user's scheme is kept in High contrast, with a note only when it isn't a high-contrast one.
    #[test]
    fn high_contrast_notes_a_chosen_scheme_but_never_replaces_it() {
        use theme::Theme as T;
        assert!(scheme_note(TerminalScheme::Slate, T::HighContrast).is_some());
        assert!(scheme_note(TerminalScheme::NightHc, T::HighContrast).is_none());
        assert!(scheme_note(TerminalScheme::Auto, T::HighContrast).is_none());
        assert!(scheme_note(TerminalScheme::Slate, T::Dark).is_none());
        let look = theme::TerminalLook {
            scheme: TerminalScheme::Sand.fixed(),
            ..theme::TerminalLook::default()
        };
        assert_eq!(look.scheme_for(T::HighContrast), Scheme::Sand);
        assert_eq!(
            theme::TerminalLook::default().scheme_for(T::HighContrast),
            Scheme::NightHc
        );
    }

    #[test]
    fn font_rows_draw_each_family_in_its_own_face_with_the_bundled_one_first() {
        let items = font_items(&["Courier New".to_string()]);
        assert_eq!(items[0].id.as_ref(), "", "the bundled face");
        assert_eq!(
            items[0].font.as_ref().map(|f| f.family.as_ref()),
            Some(theme::MONO_FONT)
        );
        assert_eq!(
            items[1].font.as_ref().map(|f| f.family.as_ref()),
            Some("Courier New")
        );
        // A chosen family falls back to the bundled face for glyphs it lacks.
        let f = theme::terminal_font(Some("Courier New"));
        assert!(format!("{:?}", f.fallbacks).contains(theme::MONO_FONT));
    }
}

#[cfg(test)]
#[path = "menu_look_tests.rs"]
mod menu_look_tests;
