//! About tab (DES-002 §9): program information and the developer credit. Zero network calls;
//! links open in the system browser only on an explicit click.

use crate::select_text::page_text;
use crate::theme::{c, color, size};
use gpui::{ClipboardItem, Context, FontWeight, Role, Window, div, img, prelude::*, px};
use myxterm_l10n::tr;

pub const NAME: &str = "MyXterm";
pub const DEVELOPER: &str = "Pavel Stegnii"; // l10n: not-ui developer identity (docs/PROJECT_INFO.md), never translated
pub const EMAIL: &str = "p.s.adramelech@gmail.com";
pub const WEBSITE: &str = "https://myxterm.org";
pub const REPOSITORY: &str = "https://github.com/adramelech/MyXterm";
pub const LICENSE: &str = "Apache-2.0";
/// The promise line of the About page.
pub fn statement() -> &'static str {
    tr!("Free and open source forever. No accounts. No telemetry.")
}
/// Desktop id: the Linux desktop file name, the Wayland app_id / X11 WM_CLASS and the macOS bundle id.
pub const APP_ID: &str = "org.myxterm.MyXterm";

/// The release workflow sets `MYXTERM_VERSION` from the tag (`v0.4.0` gives `0.4.0`, a branch build
/// `0.0.0-dev+<commit>`) so the binary reports the same version as its package; other builds use the crate version.
pub fn version() -> &'static str {
    option_env!("MYXTERM_VERSION").unwrap_or(env!("CARGO_PKG_VERSION"))
}

pub fn commit() -> &'static str {
    option_env!("MYXTERM_COMMIT").unwrap_or("dev")
}

/// What portable mode means for saved passwords (APP-101): shown in Settings › Security and on the Credentials page.
pub fn portable_passwords() -> &'static str {
    tr!(
        "Saved passwords stay on this computer: they are kept in its system keychain, never in the portable folder. The encrypted vault file (coming) will make them portable."
    )
}

/// "Installed" / "Microsoft Store" / "Portable" for the version info that "Copy version info" puts on the clipboard:
/// English in every language (it goes into bug reports).
pub fn install_kind() -> &'static str {
    let l = myxterm_paths::layout();
    match (l.is_portable(), l.read_only().is_some()) {
        (false, _) if l.is_store_build() => "Microsoft Store", // l10n: not-ui clipboard text
        (false, _) if crate::edition::STORE => "Mac App Store", // l10n: not-ui clipboard text
        (false, _) => "Installed",                             // l10n: not-ui clipboard text
        (true, false) => "Portable",                           // l10n: not-ui clipboard text
        (true, true) => "Portable (read-only)",                // l10n: not-ui clipboard text
    }
}

/// The same as [`install_kind`], in the language shown, for the About and Settings pages.
pub fn install_kind_label() -> &'static str {
    let l = myxterm_paths::layout();
    match (l.is_portable(), l.read_only().is_some()) {
        (false, _) if l.is_store_build() => tr!(ctx = "install kind", "Microsoft Store"),
        (false, _) if crate::edition::STORE => tr!(ctx = "install kind", "Mac App Store"),
        (false, _) => tr!(ctx = "install kind", "Installed"),
        (true, false) => tr!(ctx = "install kind", "Portable"),
        (true, true) => tr!(ctx = "install kind", "Portable (read-only)"),
    }
}

/// The About page's Updates row: the Store build is updated by the Store (ADR-0012).
pub fn updates_line() -> &'static str {
    if myxterm_paths::is_store_build() {
        myxterm_update::target::STORE_UPDATES
    } else if crate::edition::STORE {
        tr!("Updates come from the App Store.")
    } else if crate::offline::on() {
        tr!("Offline mode is on: MyXterm doesn't look for updates.")
    } else {
        tr!("From GitHub, signed, no tracking: Help > Updates")
    }
}

/// Where settings, sessions and logs are kept, for About and Settings › Security.
pub fn data_location() -> String {
    let l = myxterm_paths::layout();
    l.portable_root().or(l.config_dir()).map_or_else(
        || tr!("unavailable (no home folder)").into(),
        |p| p.display().to_string(),
    )
}

/// The colour of [`myxterm_paths::Layout::portable_note`] (macOS, BUG-071): a warning when a marker file was found
/// and ignored (the user asked for portable mode), plain secondary text when it is only information.
pub fn portable_note_color() -> u32 {
    if myxterm_paths::layout().marker_ignored() {
        color::WARN
    } else {
        color::TEXT_SECONDARY
    }
}

/// The status bar PORTABLE plate's tooltip.
pub fn portable_tooltip() -> String {
    let l = myxterm_paths::layout();
    let mut t = tr!(
        "Portable mode: settings, sessions, logs and known hosts are kept in {location}. Nothing is written to this computer's profile. {passwords}",
        location = data_location(),
        passwords = portable_passwords()
    );
    if let Some(why) = l.read_only() {
        t = format!("{why} {t}");
    }
    t
}

/// The GPU backend GPUI draws with on this OS, for version info. It was "Metal" everywhere, so Windows and Linux
/// bug reports named the wrong renderer.
const RENDERER: &str = if cfg!(target_os = "macos") {
    "Metal, runtime shaders" // l10n: not-ui renderer name in the version info
} else if cfg!(target_os = "windows") {
    "Direct3D 11"
} else {
    "wgpu"
};

/// Exactly what "Copy version info" puts on the clipboard: no hostnames, usernames or locale.
pub fn version_info() -> String {
    format!(
        // l10n: not-ui clipboard text for bug reports, English in every language
        "{NAME} {} ({}, {})\nOS: {} {}\nArch: {}\nRenderer: GPUI ({RENDERER})\nEngine: alacritty_terminal 0.26 (interim, ADR-0002)",
        version(),
        commit(),
        install_kind(),
        std::env::consts::OS,
        macos_version(),
        std::env::consts::ARCH
    )
}

/// macOS's own file about itself, without starting a program (the App Store edition starts none).
#[cfg(feature = "mac-app-store")]
fn macos_version() -> String {
    std::fs::read_to_string("/System/Library/CoreServices/SystemVersion.plist")
        .ok()
        .and_then(|t| {
            let after = t.split_once("<key>ProductVersion</key>")?.1;
            let v = after.split_once("<string>")?.1.split_once("</string>")?.0;
            Some(v.trim().to_owned())
        })
        .unwrap_or_default()
}

#[cfg(not(feature = "mac-app-store"))]
fn macos_version() -> String {
    use myxterm_spawn_lock::RunElsewhere as _;
    std::process::Command::new("sw_vers")
        .arg("-productVersion")
        .env_remove("BW_SESSION")
        .output_elsewhere()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default()
}

pub struct AboutView {
    copied: bool,
    ws: gpui::WeakEntity<crate::workspace::Workspace>,
    pub(crate) scroll: crate::page_scroll::PageScroll,
}

impl AboutView {
    pub fn new(ws: gpui::WeakEntity<crate::workspace::Workspace>) -> AboutView {
        AboutView {
            ws,
            copied: false,
            scroll: crate::page_scroll::PageScroll::new(),
        }
    }
}

/// One row of the details card: label column, value, hairline below (DES-007 page conventions).
#[track_caller]
fn row(label: &'static str, value: impl IntoElement, last: bool) -> impl IntoElement {
    div()
        .min_h(px(40.0))
        .px_4()
        .py_2()
        .flex()
        .items_center()
        .gap_4()
        .when(!last, |d| d.border_b_1().border_color(c(color::SEPARATOR)))
        .child(
            div()
                .w(px(120.0))
                .flex_none()
                .text_color(c(color::TEXT_TERTIARY))
                .child(page_text(PAGE, label)),
        )
        .child(div().flex_1().min_w_0().child(value))
}

pub(crate) const ISSUES: &str = "https://github.com/adramelech/MyXterm/issues";

/// All texts of the page belong together; the card's rows come after what is above them in the source.
const PAGE: &str = "about";

#[track_caller]
fn link(id: &'static str, text: &'static str, url: &'static str) -> impl IntoElement {
    crate::workspace::focusable_flat(div().id(id))
        .px(px(4.0))
        .mx(px(-4.0))
        .debug_selector(move || id.into())
        .rounded(px(size::R_SM))
        .text_color(c(color::ACCENT))
        .cursor_pointer()
        .hover(|s| s.underline())
        .tooltip(crate::files_panel::tip(
            crate::offline::own_link_tip(url),
            &[],
        ))
        .on_click(move |_, _, cx| {
            // A drag over it selects.
            if !crate::select_text::in_use(PAGE, cx) {
                crate::offline::open_own(url, cx)
            }
        })
        .child(page_text(PAGE, text).link())
}

impl Render for AboutView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        use crate::workspace::{ButtonKind, Workspace};
        let page = div()
            .id("about-page")
            .size_full()
            .overflow_y_scroll()
            .bg(c(color::TERMINAL))
            .flex()
            .justify_center()
            .items_start() // BUG-098: the page keeps its own height, so it scrolls
            .text_size(px(size::UI_TEXT))
            .text_color(c(color::TEXT))
            .child(
                div()
                    .w(px(600.0))
                    .max_w_full()
                    .px_6()
                    .pt(px(48.0))
                    .pb_8()
                    .flex()
                    .flex_col()
                    .gap_5()
                    // Header: mark, name, tagline, version tag.
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_4()
                            // The app icon (APP-102) as drawn: it has its own rounded tile and shading, so no
                            // background, corners or shadow here. Dark in every theme by design.
                            .child(
                                div()
                                    .id("about-icon")
                                    .role(Role::Image)
                                    .aria_label(NAME)
                                    .size(px(56.0))
                                    .flex_none()
                                    .child(img(crate::assets::APP_ICON).size_full()),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_2()
                                            .child(
                                                div()
                                                    .text_size(px(24.0))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .child(page_text(PAGE, NAME)),
                                            )
                                            .child(crate::workspace::plate(
                                                format!("v{}", version()),
                                                color::ACCENT,
                                                false,
                                            )),
                                    )
                                    .child(
                                        div()
                                            .text_color(c(color::TEXT_SECONDARY))
                                            .child(page_text(PAGE, tr!("Remote infrastructure workstation for macOS, Windows and Linux"))),
                                    ),
                            ),
                    )
                    // The promise.
                    .child(
                        div()
                            .px_4()
                            .py_3()
                            .rounded(px(size::R_LG))
                            .bg(crate::theme::tint(color::OK))
                            .flex()
                            .items_center()
                            .gap_2()
                            .text_color(c(color::OK))
                            .font_weight(FontWeight::MEDIUM)
                            .child(crate::assets::icon("check", 16.0, color::OK))
                            .child(page_text(PAGE, statement())),
                    )
                    // The App Store edition: what it is, and the page that compares the two.
                    .when(crate::edition::STORE, |d| {
                        d.child(
                            div()
                                .id("about-edition")
                                .flex()
                                .flex_col()
                                .items_start()
                                .gap_2()
                                .text_color(c(color::TEXT_SECONDARY))
                                .child(page_text(PAGE, crate::edition::about()))
                                .children(crate::edition::COMPARE.map(|url| {
                                    link("about-compare", crate::edition::compare(), url)
                                }))
                                .child(link(
                                    "about-privacy",
                                    crate::edition::privacy(),
                                    crate::edition::PRIVACY,
                                )),
                        )
                    })
                    // Details card.
                    .child(
                        div()
                            .rounded(px(size::R_LG))
                            .bg(c(color::SURFACE))
                            .border_1()
                            .border_color(c(color::BORDER))
                            .shadow(crate::theme::elevation(1))
                            .flex()
                            .flex_col()
                            .child(row(tr!(ctx = "about row", "Version"),
                                div()
                                    .font_family(crate::theme::MONO_FONT)
                                    .debug_selector(|| "about-version".into())
                                    .child(page_text(PAGE, format!("{} ({})", version(), commit()))),
                                false,
                            ))
                            .child(row(tr!(ctx = "about row", "Data"),
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_2()
                                            .child(page_text(PAGE, install_kind_label()))
                                            .when(myxterm_paths::is_portable(), |d| {
                                                d.child(crate::workspace::plate(
                                                    "PORTABLE".into(),
                                                    if myxterm_paths::layout().read_only().is_some() {
                                                        color::WARN
                                                    } else {
                                                        color::LOCAL
                                                    },
                                                    false,
                                                ))
                                            }),
                                    )
                                    .child(
                                        div()
                                            .font_family(crate::theme::MONO_FONT)
                                            .text_size(px(size::UI_SECONDARY))
                                            .text_color(c(color::TEXT_SECONDARY))
                                            .child(page_text(PAGE, data_location())),
                                    )
                                    .when_some(myxterm_paths::layout().read_only(), |d, why| {
                                        d.child(
                                            div()
                                                .text_size(px(size::UI_SECONDARY))
                                                .text_color(c(color::WARN))
                                                .child(page_text(PAGE, why.to_string())),
                                        )
                                    })
                                    .when_some(myxterm_paths::layout().portable_note(), |d, note| {
                                        d.child(
                                            div()
                                                .text_size(px(size::UI_SECONDARY))
                                                .text_color(c(portable_note_color()))
                                                .child(page_text(PAGE, note.to_string())),
                                        )
                                    }),
                                false,
                            ))
                            .child(row(tr!(ctx = "about row", "Updates"),
                                div()
                                    .text_color(c(color::TEXT_SECONDARY))
                                    .child(page_text(PAGE, updates_line())),
                                false,
                            ))
                            .child(row(tr!(ctx = "about row", "Developed by"), div().font_weight(FontWeight::MEDIUM).child(page_text(PAGE, DEVELOPER)), false))
                            .child(row(tr!(ctx = "about row", "Contact"), link("about-mail", EMAIL, "mailto:p.s.adramelech@gmail.com"), false))
                            .child(row(tr!(ctx = "about row", "Website"), link("about-web", WEBSITE, WEBSITE), false))
                            .child(row(tr!(ctx = "about row", "Source code"), link("about-repo", REPOSITORY, REPOSITORY), false))
                            .child(row(tr!(ctx = "about row", "License"), div().child(page_text(PAGE, LICENSE)), true)),
                    )
                    // Actions.
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_2()
                            .child(
                                Workspace::button_kind(
                                    "copy-version",
                                    if self.copied { "check" } else { "copy" },
                                    gpui::SharedString::new_static(if self.copied {
                                        tr!(ctx = "version info", "Copied")
                                    } else {
                                        tr!("Copy version info")
                                    }),
                                    ButtonKind::Secondary,
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(version_info()));
                                    this.copied = true;
                                    cx.notify();
                                })),
                            )
                            .child(
                                Workspace::button_kind("about-licences", "file", gpui::SharedString::new_static(tr!("Third-party licenses")), ButtonKind::Ghost)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        // The workspace draws this page: it opens the other one once that is done.
                                        let ws = this.ws.clone();
                                        window.defer(cx, move |window, cx| {
                                            let _ = ws.update(cx, |ws, cx| ws.open_help(crate::help_view::HelpAt::Licences, window, cx));
                                        });
                                    })),
                            )
                            .child(
                                Workspace::button_kind("about-issues", "status-error", gpui::SharedString::new_static(tr!("Report an issue")), ButtonKind::Ghost)
                                    .tooltip(crate::files_panel::tip(crate::offline::own_link_tip(ISSUES), &[]))
                                    .on_click(|_, _, cx| crate::offline::open_own(ISSUES, cx)),
                            ),
                    )
                    // What "Copy version info" copied, shown once it has (R2 #17): a plain mono paragraph, no third
                    // container treatment, and no repeat of the table above until it is asked for.
                    .when(self.copied, |d| {
                        d.child(
                            div()
                                .font_family(crate::theme::MONO_FONT)
                                .text_size(px(size::UI_SECONDARY))
                                .text_color(c(color::TEXT_TERTIARY))
                                .child(page_text(PAGE, version_info())),
                        )
                    })
                    .child(
                        div()
                            .text_size(px(size::UI_SECONDARY))
                            .text_color(c(color::TEXT_TERTIARY))
                            .child(page_text(PAGE, tr!("Security issues: SECURITY.md (private advisories). Third-party licences: THIRD_PARTY_LICENSES.md (JetBrains Mono, OFL-1.1; russh, Apache-2.0, modified copy in third_party/russh)."))),
                    ),
            );
        // BUG-110: the scroll position and the scrollbar.
        self.scroll.wrap(page)
    }
}

#[cfg(test)]
mod tests {
    /// Text on the page is marked with the mouse and copied, the version first of all; a link still opens by a click,
    /// but not at the end of a drag over it.
    #[gpui::test]
    fn the_version_can_be_selected_and_copied(cx: &mut gpui::TestAppContext) {
        use gpui::{Modifiers, MouseButton, point, px};
        cx.update(crate::select_text::init);
        let (_, cx) =
            cx.add_window_view(|_, _| super::AboutView::new(gpui::WeakEntity::new_invalid()));
        cx.simulate_resize(gpui::size(px(900.0), px(1000.0)));
        cx.run_until_parked();
        let drag = |what: &'static str, cx: &mut gpui::VisualTestContext| {
            let b = cx.debug_bounds(what).expect(what);
            let (from, to) = (b.left() + px(1.0), b.right() - px(1.0));
            let none = Modifiers::none();
            cx.simulate_mouse_down(point(from, b.center().y), MouseButton::Left, none);
            cx.simulate_mouse_move(point(to, b.center().y), MouseButton::Left, none);
            cx.simulate_mouse_up(point(to, b.center().y), MouseButton::Left, none);
            cx.run_until_parked();
        };
        let copied = |cx: &mut gpui::VisualTestContext| {
            cx.read_from_clipboard()
                .and_then(|c| c.text())
                .unwrap_or_default()
        };
        drag("about-version", cx);
        assert_eq!(copied(cx), "", "marked only");
        cx.simulate_keystrokes(crate::platform::key("cmd-c", "ctrl-c"));
        let version = format!("{} ({})", super::version(), super::commit());
        assert_eq!(copied(cx), version);
        cx.update(|_, cx| crate::select_text::key_up(cx));
        // Nobody starts exactly on the first letter, or stops on the last.
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(String::new()));
        let b = cx.debug_bounds("about-version").expect("version");
        let none = Modifiers::none();
        for (from, to) in [(-14.0, 30.0), (-3.0, 4.0)] {
            let y = b.center().y;
            let (from, to) = (b.left() + px(from), b.right() + px(to));
            cx.simulate_mouse_down(point(from, y), MouseButton::Left, none);
            cx.simulate_mouse_move(point(to, y), MouseButton::Left, none);
            cx.simulate_mouse_up(point(to, y), MouseButton::Left, none);
            cx.run_until_parked();
            cx.simulate_keystrokes(crate::platform::key("cmd-c", "ctrl-c"));
            cx.update(|_, cx| crate::select_text::key_up(cx));
            let version = format!("{} ({})", super::version(), super::commit());
            assert_eq!(copied(cx), version);
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(String::new()));
        }
        // Label and value of a row, over a link too, and all rows in their order.
        let (top, web) = ("about-version", "about-web");
        let (top, web) = (cx.debug_bounds(top), cx.debug_bounds(web));
        let (top, web) = (top.expect("version"), web.expect("link"));
        let left = top.left() - px(140.0);
        for (from, want) in [
            (web.center().y, format!("Website {}", super::WEBSITE)),
            (
                top.center().y,
                format!("Version {} ({})\n", super::version(), super::commit()),
            ),
        ] {
            let to = point(web.right() + px(8.0), web.center().y);
            cx.simulate_mouse_down(point(left, from), MouseButton::Left, none);
            cx.simulate_mouse_move(to, MouseButton::Left, none);
            cx.simulate_mouse_up(to, MouseButton::Left, none);
            cx.run_until_parked();
            cx.simulate_keystrokes(crate::platform::key("cmd-c", "ctrl-c"));
            cx.update(|_, cx| crate::select_text::key_up(cx));
            let got = copied(cx);
            assert!(got.starts_with(&want), "{got}");
            assert!(
                got.ends_with(&format!("Website {}", super::WEBSITE)),
                "{got}"
            );
        }
        assert_eq!(
            copied(cx)
                .lines()
                .filter(|l| l.contains("Contact "))
                .count(),
            1
        );
        assert_eq!(cx.opened_url(), None);
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(String::new()));
        // With the terminal's "Copy on select" the mouse is enough.
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(String::new()));
        crate::terminal_view::set_copy_on_select(true);
        drag("about-version", cx);
        crate::terminal_view::set_copy_on_select(false);
        assert_eq!(copied(cx), version);
        drag("about-web", cx);
        assert_eq!(cx.opened_url(), None);
        let link = cx.debug_bounds("about-web").expect("link").center();
        cx.simulate_click(link, Modifiers::none());
        assert_eq!(cx.opened_url().as_deref(), Some(super::WEBSITE));
    }

    /// APP-101: "Copy version info" says installed or portable, but never the data path (it can contain a user name).
    #[test]
    fn version_info_names_the_mode_but_not_the_data_path() {
        let v = super::version_info();
        let modes = ["Installed", "Portable", "Mac App Store"];
        assert!(modes.iter().any(|m| v.contains(m)), "{v}");
        assert_eq!(v.contains(modes[2]), crate::edition::STORE, "{v}");
        assert!(!v.contains(&super::data_location()), "{v}");
        assert!(super::portable_tooltip().contains(super::portable_passwords()));
    }
}
