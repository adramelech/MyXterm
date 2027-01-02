//! The Settings tab (APP-007): every preference in one searchable page, grouped in sections, each with a reset to
//! its default and the "needs reconnect / restart" marker its schema says. Settings live in `settings.toml`
//! (`app_settings`, written atomically). A policy scope can lock a row (padlock, origin, reason); there is no
//! policy file yet (P1), so the lock path is exercised by tests.

use super::*;
use crate::app_settings::{LOG_ROTATE_MB, LogFormat, LogStamps, ThemeChoice};
use crate::remote_view::capture::RELEASE_CHORD;
use crate::select_text::{SelectText, list_text, page_text, select_text};
use myxterm_l10n::{tr, trn};

/// When a change takes effect.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Needs {
    Now,
    Reconnect,
    Restart,
}

/// "Command suggestions" (TERM-147), as a policy and the settings search name it.
pub(super) const SUGGESTIONS: &str = "command_suggestions";

/// Its choices, in [`crate::app_settings::CommandSuggestions::ALL`] order.
fn suggestion_labels() -> [&'static str; crate::app_settings::CommandSuggestions::ALL.len()] {
    [
        tr!(ctx = "setting value", "Off"),
        tr!(ctx = "command suggestions", "On a key only"),
        tr!(ctx = "command suggestions", "While typing"),
    ]
}

/// The "Paste with the mouse" choices, in [`crate::app_settings::MousePaste::ALL`] order (one per value: the length
/// is checked when compiling).
fn mouse_paste_labels() -> [&'static str; crate::app_settings::MousePaste::ALL.len()] {
    [
        tr!(ctx = "setting value", "Off"),
        tr!("Right click"),
        tr!("Middle click"),
        tr!(ctx = "paste with the mouse", "Both"),
        tr!("Right: copy or paste"),
    ]
}

/// The "Tab title" choices, in `TabTitle::ALL` order (checked when compiling).
fn tab_title_labels() -> [&'static str; myxterm_sessions::terminal::TabTitle::ALL.len()] {
    [
        tr!(ctx = "tab title setting", "Session name"),
        tr!(ctx = "tab title setting", "Program's title"),
        tr!(ctx = "tab title setting", "Both"),
    ]
}

/// The "Bell" choices, in `BellMode::ALL` order (checked when compiling); the session editor has them too.
pub(crate) fn bell_labels() -> [&'static str; myxterm_sessions::terminal::BellMode::ALL.len()] {
    [
        tr!(ctx = "setting value", "Off"),
        tr!(ctx = "bell", "Mark"),
        tr!(ctx = "bell", "Mark and flash"),
        tr!(ctx = "bell", "Mark and sound"),
    ]
}

/// The "Sharp RDP picture on scaled displays" choices, in [`crate::app_settings::RdpSharp::ALL`] order (checked when
/// compiling).
fn rdp_sharp_labels() -> [&'static str; crate::app_settings::RdpSharp::ALL.len()] {
    [
        tr!(ctx = "sharp rdp picture", "Automatic"),
        tr!(ctx = "sharp rdp picture", "Always"),
        tr!(ctx = "sharp rdp picture", "Never"),
    ]
}

/// The "Windows key, Alt+Tab" choices, in [`crate::app_settings::RdpSystemKeys::ALL`] order.
fn rdp_system_keys_labels() -> [&'static str; crate::app_settings::RdpSystemKeys::ALL.len()] {
    [
        tr!(ctx = "keys to the remote desktop", "To the RDP tab"),
        tr!(ctx = "keys to the remote desktop", "In full screen only"),
        tr!(ctx = "keys to the remote desktop", "Stay here"),
    ]
}

/// The "Tab width" choices, in [`crate::app_settings::TabWidth::ALL`] order (checked when compiling).
/// "SOCKS proxy on PROD" (issue #335): ask twice, or off.
fn prod_socks_labels() -> [&'static str; 2] {
    [
        tr!(ctx = "setting value", "Ask twice"),
        tr!(ctx = "setting value", "Off"),
    ]
}

fn tab_width_labels() -> [&'static str; crate::app_settings::TabWidth::ALL.len()] {
    [
        tr!(ctx = "tab width", "Compact"),
        tr!(ctx = "tab width", "Normal"),
        tr!(ctx = "tab width", "Wide"),
    ]
}

/// The "Session list" choices, in [`crate::app_settings::SessionList::ALL`] order (checked when compiling).
fn session_list_labels() -> [&'static str; crate::app_settings::SessionList::ALL.len()] {
    [
        tr!(ctx = "session list", "Roomy"),
        tr!(ctx = "session list", "Compact"),
    ]
}

/// The page's texts that can be selected belong together. For their order each setting has two rows, its name with the
/// help and its control ([`setting_text`], [`setting_value`]), behind the title of its section.
const TEXTS: &str = "settings";

/// The first row of section `section`: its title. Then two rows for each setting.
fn section_row(section: &str) -> usize {
    let at = SECTIONS.iter().position(|s| *s == section).unwrap_or(0);
    at * (1 + 2 * SETTINGS.len())
}

fn setting_text_row(id: &str) -> usize {
    let at = SETTINGS.iter().position(|d| d.id == id).unwrap_or(0);
    section_row(SETTINGS[at].section) + 1 + 2 * at
}

/// Name, help and notes of setting `id`.
#[track_caller]
fn setting_text(id: &str, text: impl Into<gpui::SharedString>) -> SelectText {
    list_text(TEXTS, setting_text_row(id), text)
}

/// A text of the control of setting `id`: a value that is only shown, or what is wrong with it.
#[track_caller]
pub(super) fn setting_value(id: &str, text: impl Into<gpui::SharedString>) -> SelectText {
    list_text(TEXTS, setting_text_row(id) + 1, text)
}

/// The least width of a setting's name and help beside its control (B45); narrower, the control goes under them.
pub(super) const SETTING_TEXT_MIN: f32 = 240.0;

/// The "Interface size" choices, in [`myxterm_ui_scale::STEPS`] order (checked when compiling).
const UI_SCALE_LABELS: [&str; myxterm_ui_scale::STEPS.len()] =
    ["100%", "110%", "125%", "150%", "175%", "200%"];

/// The "New tab button (+)" choices, in [`crate::app_settings::PlusOpens::ALL`] order (checked when compiling).
fn plus_opens_labels() -> [&'static str; crate::app_settings::PlusOpens::ALL.len()] {
    [
        tr!("Local terminal"),
        tr!(ctx = "new-tab button action", "New session\u{2026}"),
        tr!(ctx = "new-tab button action", "Connect\u{2026}"),
        tr!("Saved session"),
        tr!(ctx = "new-tab button action", "Menu"),
    ]
}

/// What a segment control does with the choice: set a field (then the settings are saved), or a choice that needs
/// the window and the app and saves itself.
type LivePick = fn(&mut Workspace, usize, &mut Window, &mut Context<Workspace>);

#[derive(Clone, Copy)]
enum Pick {
    Saved(fn(&mut Workspace, usize)),
    Live(LivePick),
}

/// The tokens a log file name template may hold (typed by the user as written; never translated).
const LOG_NAME_TOKENS: &str =
    "{folder} {session} {host} {user} {port} {date} {time} {year} {month} {day} {pid}";

/// One text of the schema table. A `const` cannot run a lookup, so the table holds a function that does: [`Msg::t`]
/// is the text in the language shown, [`Msg::en`] the English (ids, search and tests). The table is built with
/// `Msg(|| tr!("…").into())`, so every text is one `tr!` call the extractor finds (APP-111).
#[derive(Clone, Copy)]
pub(crate) struct Msg(fn() -> std::borrow::Cow<'static, str>);

impl Msg {
    /// The text in the language shown.
    pub fn t(self) -> std::borrow::Cow<'static, str> {
        (self.0)()
    }

    /// The English text, whatever the language.
    pub fn en(self) -> std::borrow::Cow<'static, str> {
        myxterm_l10n::english(self.0)
    }

    /// Whether the English text contains `pat`.
    #[cfg(test)]
    pub fn contains(self, pat: &str) -> bool {
        self.en().contains(pat)
    }
}

/// English, so tests and ids read as they always did.
impl std::fmt::Display for Msg {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.en())
    }
}

/// The search words of one setting: one translatable message, a comma-separated list. Translators write their own
/// words (free length, not one-to-one with the English); the English words always stay searchable.
#[derive(Clone, Copy)]
pub(crate) struct Syns(fn() -> &'static str);

impl Syns {
    /// The words in the language shown.
    pub fn t(self) -> &'static str {
        (self.0)()
    }

    /// The English words.
    pub fn en(self) -> &'static str {
        myxterm_l10n::english(self.0)
    }
}

impl IntoIterator for Syns {
    type Item = &'static str;
    type IntoIter = std::str::Split<'static, &'static str>;

    /// The English words, one by one.
    fn into_iter(self) -> Self::IntoIter {
        self.en().split(", ")
    }
}

/// One setting's schema row. `synonyms` make it findable by the words people actually type.
pub(crate) struct SettingDef {
    pub id: &'static str,
    /// The English section name: the key rows are grouped by. The title shown is [`section_title`].
    pub section: &'static str,
    pub label: Msg,
    pub help: Msg,
    pub synonyms: Syns,
    pub needs: Needs,
}

pub(crate) const SETTINGS: [SettingDef; 99] = [
    SettingDef {
        id: "theme",
        section: "Appearance", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!("Theme").into()),
        help: Msg(|| {
            tr!("Follow the system, or always dark, graphite (softer greys), light or high contrast.").into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "color, colour, dark, light, mode, appearance, high contrast, night, graphite, grey, gray, dim, soft"
            )
        }),
        needs: Needs::Now,
    },
    // Issue #347.
    SettingDef {
        id: "ui_scale",
        section: "Appearance", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!("Interface size").into()),
        help: Msg(|| {
            tr!("Makes everything in the window larger: sidebar, tabs, menus, dialogs, settings and the terminal (its font size counts from here). Applies at once to every window. What the operating system draws keeps its size: the menu bar, file dialogs and the title bar. A window too small for the new size grows; how small you can make it by hand follows at the next start.").into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "zoom, scale, ui size, ui scale, dpi, hidpi, bigger, larger, smaller, small text, magnify, accessibility"
            )
        }),
        needs: Needs::Now,
    },
    // APP-111 (review M12): shown only while at least two languages are offered.
    SettingDef {
        id: "ui_language",
        section: "Appearance", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!("Language").into()),
        help: Msg(|| {
            tr!("The language of menus, buttons, dialogs and Settings. System follows the operating system's language when MyXterm has a translation a native speaker reviewed; otherwise English. Host names, commands, terminal output and the plates PROD, STG and ADMIN stay as they are. Applies at the next start. Native speakers who want to review a translation are welcome on GitHub.").into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "language, translation, locale, english, russian, german, spanish, french, portuguese, ukrainian, chinese"
            )
        }),
        needs: Needs::Restart,
    },
    SettingDef {
        id: "command_bar_pinned",
        section: "Appearance", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!("Pin the command bar").into()),
        help: Msg(|| tr!("Unpinned, it takes no space; ☰ in the tab bar shows it.").into()),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "toolbar, ribbon, menu bar, hide, buttons"
            )
        }),
        needs: Needs::Now,
    },
    // Windows only (`shown_in`).
    SettingDef {
        id: "own_title_bar",
        section: "Appearance", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!("Slim title bar").into()),
        help: Msg(|| {
            tr!("Menus, buttons and the window's own buttons share one row, and the system's title bar goes. While MyXterm runs as administrator the system's title bar stays, because it says so.").into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "title bar, caption, window buttons, minimize, maximize, close, menu, one row, compact, height"
            )
        }),
        needs: Needs::Restart,
    },
    SettingDef {
        id: "command_bar_labels",
        section: "Appearance", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!("Labels on command bar buttons").into()),
        help: Msg(|| tr!("Words beside the icons. Narrow windows drop them by themselves.").into()),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "toolbar text, icons only, captions"
            )
        }),
        needs: Needs::Now,
    },
    SettingDef {
        id: "session_list",
        section: "Appearance", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!("Session list").into()),
        help: Msg(|| {
            tr!("How close the rows in the sidebar are. Compact shows more sessions at once.")
                .into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "sidebar, tree, sessions, density, spacing, dense, tight, row height, roomy, cozy, compact"
            )
        }),
        needs: Needs::Now,
    },
    SettingDef {
        id: "ui_font",
        section: "Appearance", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!("Interface font").into()),
        help: Msg(|| tr!("The system font of this computer.").into()),
        synonyms: Syns(|| tr!(ctx = "setting search words", "font, typeface, text")),
        needs: Needs::Restart,
    },
    // MON-001: on, and still nothing is asked of a host before Start was pressed for it.
    SettingDef {
        id: status_monitor::SETTING,
        section: "Appearance", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!("Host load in the status bar").into()),
        help: Msg(|| {
            tr!("CPU, memory, fullest disk and network of the Linux host whose SSH tab is in front. MyXterm runs one read-only command there over the tab's own connection and asks it every two seconds while the window can be seen. Off: a host is asked only while the Monitor panel is open. A session has its own switch, and Stop in the panel sets it.").into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "monitoring, performance, load, cpu, memory, ram, disk, network, bottom, server status"
            )
        }),
        needs: Needs::Now,
    },
    SettingDef {
        id: snippet_bar::SETTING,
        section: "Appearance", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!(ctx = "snippets", "Snippet bar").into()),
        help: Msg(|| {
            tr!("A row of buttons above the status bar for the snippets you give one. A button puts its text into the terminal in front.").into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "quick commands, command buttons, macro, toolbar, bottom"
            )
        }),
        needs: Needs::Now,
    },
    SettingDef {
        id: "terminal_font",
        section: "Terminal", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!("Terminal font").into()),
        help: Msg(|| {
            tr!("Any fixed-width font installed on this computer. JetBrains Mono is built in (ligatures off). On Windows, Consolas and Cascadia Mono are drawn for ClearType and often look sharper on a light background.").into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "font, typeface, mono, monospace, consolas, cascadia, blurry, fuzzy, sharp, cleartype"
            )
        }),
        needs: Needs::Now,
    },
    // TERM-126: the base size every pane zooms from. The help shown is `term_settings::size_help`, built from the
    // bound shortcuts; this text is what search reads.
    SettingDef {
        id: "terminal_font_size",
        section: "Terminal", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!("Font size").into()),
        help: Msg(|| {
            tr!("Where every terminal pane starts, 8 to 32. Zooming changes only the pane you are in.").into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "font, size, zoom, bigger, smaller, text size, points"
            )
        }),
        needs: Needs::Now,
    },
    SettingDef {
        id: "terminal_scheme",
        section: "Terminal", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!("Colour scheme").into()),
        help: Msg(|| {
            tr!("The terminal's colours, separate from the app's theme. Automatic follows the theme. Session and production markings keep their colours whatever you choose.").into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "colours of all terminals, colour, color, colors, scheme, palette, background, foreground, ansi, light, dark, theme"
            )
        }),
        needs: Needs::Now,
    },
    // Issue #238.
    SettingDef {
        id: "terminal_colors",
        section: "Terminal", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!("Custom colours").into()),
        help: Msg(|| {
            tr!("Your own 16 ANSI colours over the scheme, for programs such as Midnight Commander. Paste #RRGGBB colours (16, then optionally foreground, background and cursor), or a script that sets them, and press Enter. Empty: the scheme's colours.").into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "colour, color, colors, palette, ansi, 16 colours, vga, classic, mc, midnight commander, contrast, custom"
            )
        }),
        needs: Needs::Now,
    },
    // Issue #330 (review FABLE_TINT_ICONS_2026-12-19 A-M1, A-M4): a scope, one strength; decoration only.
    SettingDef {
        id: "terminal_env_tint",
        section: "Terminal", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!("Tint the background by environment").into()),
        help: Msg(|| {
            tr!("A faint wash of the environment's colour behind the text of saved sessions: PROD red, STAGE amber, LAB teal, your own labels in their colour. Only where the text keeps its contrast; never in high contrast. Programs that paint their own background hide it, so the PROD plate and band are what mark production.").into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "tint, background, colour, color, environment, prod, production, staging, lab, red, wash"
            )
        }),
        needs: Needs::Now,
    },
    SettingDef {
        id: "terminal_image",
        section: "Terminal", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!("Background image").into()),
        help: Msg(|| {
            tr!("A picture behind the text of your terminals, held back so far that the text stays readable. Never behind production sessions, tinted panes or in high contrast. The file stays where it is; only its path is saved.").into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "wallpaper, picture, photo, background, image, transparency, opacity"
            )
        }),
        needs: Needs::Now,
    },
    SettingDef {
        id: "terminal_type",
        section: "Terminal", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!(ctx = "setting", "Terminal type").into()),
        help: Msg(|| {
            tr!("Set for each session: Edit session \u{2192} Terminal. xterm-256color unless an old device prints stray characters; then vt100.").into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "TERM, emulation, terminal type, vt100, vt220, xterm, xterm-256color"
            )
        }),
        needs: Needs::Reconnect,
    },
    // TERM-014 session logging.
    SettingDef {
        id: "log_sessions",
        section: "Logging", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!("Log sessions").into()),
        help: Msg(|| {
            tr!("Write what every new terminal pane receives to a file. Pane → Start or stop logging works any time.").into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "log, record, transcript, capture, save output, history"
            )
        }),
        needs: Needs::Reconnect,
    },
    SettingDef {
        id: "log_folder",
        section: "Logging", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!("Log folder").into()),
        help: Msg(|| {
            tr!("A full path, or ~/ for your home folder. Empty: the MyXterm data folder.").into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "log, directory, path, location"
            )
        }),
        needs: Needs::Reconnect,
    },
    SettingDef {
        id: "log_template",
        section: "Logging", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!("Log file name").into()),
        help: Msg(|| {
            tr!(
                "{tokens}; / makes sub-folders. Characters the OS can't use become _; names always end in .log or .txt. Each saved session can override this in its Logging tab.",
                tokens = LOG_NAME_TOKENS
            )
            .into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "log, template, file name, pattern, naming"
            )
        }),
        needs: Needs::Reconnect,
    },
    SettingDef {
        id: "log_format",
        section: "Logging", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!("Log format").into()),
        help: Msg(|| {
            tr!("Plain: the text as shown, colours and control codes removed. Raw: every byte as received (replay with cat).").into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "log, plain, raw, ansi, escape, text"
            )
        }),
        needs: Needs::Reconnect,
    },
    SettingDef {
        id: "log_timestamps",
        section: "Logging", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!("Timestamp each line").into()),
        help: Msg(|| tr!("ISO 8601 with milliseconds, local time or UTC. Plain logs only.").into()),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "log, time, timestamp, date, utc, iso"
            )
        }),
        needs: Needs::Reconnect,
    },
    SettingDef {
        id: "log_if_exists",
        section: "Logging", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!("If the log file exists").into()),
        help: Msg(|| {
            tr!("New file: a number is added (name-1.log). Append: continue your own private file, with a header line per connection; appended logs are never split by size.").into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "log, append, overwrite, exists, existing, putty"
            )
        }),
        needs: Needs::Reconnect,
    },
    SettingDef {
        id: "log_header",
        section: "Logging", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!("Header and footer lines").into()),
        help: Msg(|| {
            tr!("Plain logs: a line with the session, host and start time, and one with the end time, in new and appended logs. On by default; always on when appending. The remote host can print look-alike lines, so a log is a record, not evidence.").into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "log, header, footer, banner, start, end"
            )
        }),
        needs: Needs::Reconnect,
    },
    SettingDef {
        id: "log_rotate",
        section: "Logging", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!("New file after").into()),
        help: Msg(|| {
            tr!("Rotation never splits a line: a file ends at the first line end after the size.")
                .into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "log, rotate, rotation, size, split, limit"
            )
        }),
        needs: Needs::Reconnect,
    },
    SettingDef {
        id: "log_lock_input",
        section: "Logging", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!("Lock input if logging fails").into()),
        help: Msg(|| {
            tr!("When a log can't be written (disk full, folder removed), nothing you type reaches the session until you retry or stop logging.").into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "log, lock, audit, compliance, failure, block"
            )
        }),
        needs: Needs::Reconnect,
    },
    SettingDef {
        id: "highlight_output",
        section: "Terminal", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!("Highlight output").into()),
        help: Msg(|| {
            tr!("Colours errors, warnings and state changes (a link going down or up), and dims timestamps. Only text the server left uncoloured; off in full-screen apps; copied text and logs are unchanged.").into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "syntax, keywords, colour, color, errors, warnings, highlighting"
            )
        }),
        needs: Needs::Now,
    },
    SettingDef {
        id: "highlight_rich",
        section: "Terminal", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!("Rich colouring").into()),
        help: Msg(|| {
            tr!("Also colours IP and MAC addresses, interface names, URLs, words like ok or running, and the keywords in configurations of Cisco, Juniper and Huawei devices, as MobaXterm does. Busier: every line of network output gets several colours.").into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "rich, mobaxterm, addresses, interfaces, urls, colour, color, cisco, juniper, huawei, configuration, keywords"
            )
        }),
        needs: Needs::Now,
    },
    // TERM-124: PuTTY-style mouse clipboard, opt-in.
    SettingDef {
        id: "copy_on_select",
        section: "Terminal", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!("Copy on select").into()),
        help: Msg(|| {
            tr!(
                "Text you select with the mouse in a terminal goes to the clipboard as soon as you release the button, as in PuTTY. It replaces what the clipboard held. Off: copy with {key}.",
                key = crate::keybinds::how("copy"),
            ).into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "putty, copy, select, selection, clipboard, mouse, auto copy, highlight to copy"
            )
        }),
        needs: Needs::Now,
    },
    // TERM-152: the primary selection, Linux only.
    SettingDef {
        id: "primary_selection",
        section: "Terminal", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!("Middle click pastes the selection").into()),
        help: Msg(|| {
            tr!("As in other Linux programs: what you select with the mouse in a terminal can be pasted with a middle click, here and elsewhere, without touching the clipboard. Several lines or hidden characters still wait for Enter, and PROD sessions refuse it. If \"Paste with the mouse\" uses the middle click, that pastes the clipboard instead.").into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "primary, primary selection, x11, middle click, middle button, mouse, copy, paste, select"
            )
        }),
        needs: Needs::Now,
    },
    // Issue #391: the I-beam pointer over terminal text.
    SettingDef {
        id: "text_pointer",
        section: "Terminal", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!("Text pointer over the terminal").into()),
        help: Msg(|| {
            tr!("The mouse pointer over terminal text is the text (I-beam) pointer, as in MobaXterm and Linux terminals. It turns into the arrow while a program such as mc, htop or tmux uses the mouse, and into a hand over a link. Off: always the arrow.").into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "mouse, pointer, cursor, i-beam, ibeam, arrow, text cursor, mouse cursor"
            )
        }),
        needs: Needs::Now,
    },
    // TERM-146.
    SettingDef {
        id: "long_lines",
        section: "Terminal", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!("Do not wrap long lines").into()),
        help: Msg(|| {
            tr!("Shows a line that is longer than the terminal as one line, and you move sideways: with the trackpad, Shift and the wheel, or the bar at the bottom. Programs still see the same number of columns, and full-screen programs look as always. Each pane has its own switch in its right-click menu.").into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "wrap, word wrap, line wrap, long lines, horizontal scroll, sideways, wide table, truncate"
            )
        }),
        needs: Needs::Now,
    },
    SettingDef {
        id: "mouse_paste",
        section: "Terminal", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!("Paste with the mouse").into()),
        help: Msg(|| {
            tr!(
                "A right click, a middle click or either pastes the clipboard into the terminal, as in PuTTY. \"Right: copy or paste\" works as in Windows Terminal: a right click copies the selection and clears it, or pastes when nothing is selected; selecting alone copies nothing. Several lines or hidden characters still wait for Enter. In PROD sessions only a right click pastes, and only with \"Allow right-click paste in PROD tabs\" on; otherwise paste with {key}. Copying works there.",
                key = crate::keybinds::how("paste"),
            ).into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "putty, paste, copy, right click, middle click, mouse, clipboard, button, windows terminal"
            )
        }),
        needs: Needs::Now,
    },
    // Issue #467 (UI_SPEC §5): off by default, and turning it on asks first.
    SettingDef {
        id: "prod_right_paste",
        section: "Terminal", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!("Allow right-click paste in PROD tabs").into()),
        help: Msg(|| {
            tr!(safety, "Off: a right click never pastes in a PROD session. On: it does what \"Paste with the mouse\" says there too. The click that brings the terminal forward pastes nothing. Text with a line break or a hidden character is shown first, and so is every mouse paste while multi-input is on: Enter pastes, Esc cancels. A middle click never pastes in PROD.").into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "prod, production, paste, right click, mouse, clipboard, safety"
            )
        }),
        needs: Needs::Now,
    },
    SettingDef {
        id: snippet_bar::AT_PROMPT,
        section: "Terminal", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!("Press Enter only at an empty prompt").into()),
        help: Msg(|| {
            tr!("For the snippet buttons that press Enter: one line only, never in a PROD session or in a multi-input group, that always holds. Off: Enter also comes behind a half typed line, at a question for a password, in an editor, in an administrator shell, and on a computer you reached by ssh from here, which MyXterm doesn't know as PROD.").into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "snippet, button, run command, execute, return, auto enter, macro"
            )
        }),
        needs: Needs::Now,
    },
    // Issue #201: Windows and Linux only (on macOS tabs switch with ⌘⇧[ / ⌘⇧] and these keys always reach the program).
    SettingDef {
        id: "ctrl_page_tabs",
        section: "Terminal", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!("Ctrl+PgUp / Ctrl+PgDn switch tabs").into()),
        help: Msg(|| {
            tr!("On: Ctrl+PgUp and Ctrl+PgDn go to the previous and next tab. Off: in a terminal they go to the program (vim -p, tmux, mc), and tabs switch with the other shortcuts under Settings > Keyboard.").into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "page up, page down, pgup, pgdn, tabs, next tab, previous tab, vim, shortcut, keyboard"
            )
        }),
        needs: Needs::Now,
    },
    // Issue #463. Not on macOS (⌘1…⌘9 there).
    SettingDef {
        id: "alt_digit_tabs",
        section: "Terminal", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!("Alt+1 to Alt+9 switch tabs").into()),
        help: Msg(|| {
            tr!("On: Alt+1 to Alt+8 go to that tab, Alt+9 to the last one. Off: in a terminal they go to the program (nano, readline), and tabs switch with the other shortcuts under Settings > Keyboard. On Windows, Alt with the numeric keypad types a character by its code either way.").into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "alt, number, digit, tabs, go to tab, nano, emacs, shortcut, keyboard"
            )
        }),
        needs: Needs::Now,
    },
    SettingDef {
        id: "shift_arrows",
        section: "Terminal", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!("Shift+arrow keys switch tabs and scroll").into()),
        help: Msg(|| {
            tr!("As in Xshell: Shift+Left and Shift+Right go to the previous and next tab, Shift+Up and Shift+Down scroll the terminal by a line. Off, the keys go to the program in the terminal (vim, mc, tmux). In text fields they select text either way.").into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "arrow keys, cursor keys, tabs, next tab, previous tab, scroll, line, xshell, shortcut, keyboard"
            )
        }),
        needs: Needs::Now,
    },
    // Issue #227. PROD sessions always ask (UI_SPEC §5), whatever this says.
    SettingDef {
        id: "confirm_close",
        section: "Terminal", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!("Confirm closing live sessions").into()),
        help: Msg(|| {
            tr!("On: closing a tab or split pane with a connected session or a running program asks first. Off: it closes at once. PROD sessions, a running Run on hosts and quitting MyXterm always ask.").into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "close, close tab, confirm, confirmation, ask, don't ask, warning, disconnect, prompt"
            )
        }),
        needs: Needs::Now,
    },
    SettingDef {
        id: "close_on_exit",
        section: "Terminal", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!("Close the tab when you end the session").into()),
        help: Msg(|| {
            tr!("Ctrl+D, exit or logout in the last shell closes the tab (in a split, the pane). It stays open when the connection is lost, when the session ends without you, and if its files were being copied or edited. Off: the tab stays open with its output.").into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "ctrl+d, exit, logout, disconnect, ended, close, tab, shell, powershell"
            )
        }),
        needs: Needs::Now,
    },
    // TERM-127 (issue #302): Windows Terminal-style Ctrl+C / Ctrl+V, opt-in, Windows and Linux only (on macOS ⌘C / ⌘V
    // copy and paste, and Ctrl+C / Ctrl+V always reach the program).
    SettingDef {
        id: "ctrl_c_copies",
        section: "Terminal", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!("Ctrl+C copies the selection").into()),
        help: Msg(|| {
            tr!(
                "With text selected, Ctrl+C copies it instead of interrupting the program, and the selection goes away, so pressing Ctrl+C again interrupts. Never in PROD sessions: there Ctrl+C always interrupts; copy with {key}.",
                key = crate::keybinds::how("copy"),
            ).into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "ctrl+c, copy, interrupt, selection, clipboard, windows terminal, shortcut, keyboard"
            )
        }),
        needs: Needs::Now,
    },
    SettingDef {
        id: "ctrl_v_pastes",
        section: "Terminal", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!("Ctrl+V pastes").into()),
        help: Msg(|| {
            tr!(
                "Ctrl+V pastes the clipboard as {key} does; several lines or hidden characters still wait for Enter. Off by default: vim uses Ctrl+V for block selection and the shell for typing the next key as is. Never in PROD sessions: there Ctrl+V goes to the program; paste with {key}.",
                key = crate::keybinds::how("paste"),
            ).into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "ctrl+v, paste, clipboard, windows terminal, shortcut, keyboard"
            )
        }),
        needs: Needs::Now,
    },
    SettingDef {
        id: "option_as_meta",
        section: "Terminal", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| {
            if crate::platform::IS_MAC {
                tr!("Option as Meta").into()
            } else {
                tr!("Alt as Meta").into()
            }
        }),
        help: Msg(|| {
            if crate::platform::IS_MAC {
                tr!("Option+key sends ESC and the key (Option+B: ESC b, word back in a shell), as the remote program expects, instead of the character the layout gives (∫). Choose one side to keep the other for characters like @ or €. Off by default.").into()
            } else {
                tr!("Alt+key sends ESC and the key (Alt+B: ESC b, word back in a shell), as nano, emacs and shells expect. AltGr still types the layout's characters. On by default.").into()
            }
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "option, alt, meta, escape, esc, emacs, readline, word, modifier"
            )
        }),
        needs: Needs::Now,
    },
    // TERM-147. The words must say what it needs: without prompt marks nothing ever shows.
    SettingDef {
        id: SUGGESTIONS,
        section: "Terminal", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!(ctx = "setting name", "Command suggestions").into()),
        help: Msg(|| {
            tr!(
                "Offers commands you ran on this host since MyXterm started, and one-line snippets. While typing: the rest of the newest one in grey; Right or End takes it, {word} one word. {key} opens a list. Taking one never runs it. Needs a shell that marks its prompts: bash and zsh with the lines from the user guide, page Command suggestions; fish has suggestions of its own. PROD sessions only show the list.",
                key = crate::keybinds::how("suggest-command"),
                word = crate::platform::key("⌥→", "Ctrl+→"),
            ).into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "autocomplete, autosuggestion, complete, completion, history, snippet, grey text, ghost text, inline, prompt, predict"
            )
        }),
        needs: Needs::Now,
    },
    // TERM-109.
    SettingDef {
        id: "bell",
        section: "Terminal", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!(ctx = "setting name", "Bell").into()),
        help: Msg(|| {
            tr!("What a program's bell does: a mark on its tab while the tab is in the background; also the edge of the pane, lit for a second while you see it; or also your system's sound. At most once a second, however often it rings, and it never switches tabs or moves the keyboard. A session can have its own choice: Edit session > Terminal.").into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "bell, beep, sound, noise, mute, silent, visual bell, flash, BEL, alert"
            )
        }),
        needs: Needs::Now,
    },
    // TERM-145.
    SettingDef {
        id: "alert_mark",
        section: "Terminal", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!("Mark the tab when a long command ends").into()),
        help: Msg(|| {
            tr!("A tab in the background shows on its icon that a long command finished or failed, or that a program waits for you: it sent a message. The mark goes when you open the tab. Long commands need a shell that marks its prompts: fish does it by itself, bash and zsh with the lines from the user guide, page Alerts. For all others there is \"Tell me when it goes quiet\" in the command box.").into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "alert, done, finished, failed, badge, activity, waiting, notify"
            )
        }),
        needs: Needs::Now,
    },
    SettingDef {
        id: "alert_after",
        section: "Terminal", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!("Long means").into()),
        help: Msg(|| tr!("Commands that took less say nothing when they end.").into()),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "seconds, minute, duration, threshold, long command, alert"
            )
        }),
        needs: Needs::Now,
    },
    SettingDef {
        id: "alert_notify",
        section: "Terminal", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!("Also send a system notification").into()),
        help: Msg(|| {
            tr!("Only while no MyXterm window is in front. It names the session and says what happened; a program's message is quoted in it, so it can appear on a locked screen if your system shows notifications there. Switching this on shows one at once: if you see none, allow notifications for MyXterm in the system's settings.").into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "desktop notification, toast, banner, notification center, alert, popup"
            )
        }),
        needs: Needs::Now,
    },
    // TERM-101.
    SettingDef {
        id: drop_terminal::SETTING,
        section: "Terminal", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!("Drop-down terminal").into()),
        help: Msg(|| {
            tr!("A key that works in every program shows a terminal at the top of the screen with the pointer; the same key hides it. What runs in it goes on while it is hidden. As long as this is on, no other program gets the key. Turned off, the tabs move to the main window.").into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "quake, guake, dropdown, quick terminal, hotkey, global shortcut, system-wide key, slide down"
            )
        }),
        needs: Needs::Now,
    },
    SettingDef {
        id: "files_auto_open",
        section: "Files", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!("Open Files automatically").into()),
        help: Msg(|| {
            tr!("When an SSH session's server offers SFTP, the Files panel connects and opens by itself. A session can turn it off or on for itself in Edit session > Advanced SSH.").into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "sftp, browser, file manager, auto, panel, dock"
            )
        }),
        needs: Needs::Reconnect,
    },
    // Issue #448.
    SettingDef {
        id: "files_left",
        section: "Files", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!("Files panel position").into()),
        help: Msg(|| {
            tr!("Which side of the tab the Files panel is on. The Sessions sidebar has a setting of its own under Hosts.").into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "files, sftp, side, left, right, panel, dock, swap"
            )
        }),
        needs: Needs::Now,
    },
    // SFTP-111.
    SettingDef {
        id: "files_own_editor",
        section: "Files", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!("F4 opens files in").into()),
        help: Msg(|| {
            tr!("A tab: MyXterm's editor, and no copy of a server's file on this computer. My editor: the program under Edit with, on a private copy that MyXterm offers to upload when you save it. Files as root and tabs that have files only have one of the two.").into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "editor, f4, tab, built-in, internal, external, own"
            )
        }),
        needs: Needs::Now,
    },
    // EDIT-103.
    SettingDef {
        id: "editor_drafts",
        section: "Files", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!("Keep drafts of unsaved text").into()),
        help: Msg(|| {
            tr!("What you typed in an editor tab and didn't save is kept on this computer, so that a crash or a power cut doesn't lose it. It is encrypted, with the key in the system's keychain, and deleted when you save the file, close the tab or quit, and after 7 days. Not from PROD leaves out servers without an environment too. Files opened as root get none, and a file that looks like a secret only when you ask for it in its tab.").into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "editor, draft, autosave, recover, crash, unsaved, backup"
            )
        }),
        needs: Needs::Now,
    },
    SettingDef {
        id: "files_edit_with",
        section: "Files", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!("Edit with").into()),
        help: Msg(|| {
            tr!("The text editor that F4 (Edit) in the Files panel opens remote files in: a command, with {file} where the file goes (else it is added at the end), run without a shell. Empty: the default text editor (open -t) on macOS, Notepad on Windows, the plain-text editor on Linux. Programs that open files by type (open, xdg-open, start) are refused.", file = "{file}").into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "editor, text editor, vim, code, notepad, f4, file type, extension"
            )
        }),
        needs: Needs::Now,
    },
    // Issue #337: app-wide only, never from a session file or an import.
    SettingDef {
        id: "download_folder",
        section: "Files", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!("Download folder").into()),
        help: Msg(|| {
            tr!("Where downloads from the Files panel go: the full path of a folder. Empty: your Downloads folder (on Linux the one your desktop names, such as ~/Загрузки). A tab can still choose its own folder with Download to\u{2026} in the panel. If the folder is missing when a download starts (an unplugged drive), nothing is downloaded and the panel says so.").into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "download, folder, directory, save, path, sftp, files, location"
            )
        }),
        needs: Needs::Now,
    },
    SettingDef {
        id: "download_ask",
        section: "Files", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!("Ask where to save each download").into()),
        help: Msg(|| {
            tr!("Every download from the Files panel first opens the folder picker. A tab that chose its own folder with Download to\u{2026} uses it without asking.").into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "download, ask, folder, save as, picker, prompt, every time"
            )
        }),
        needs: Needs::Now,
    },
    // Issue #517.
    SettingDef {
        id: "files_click_shows",
        section: "Files", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!("Double-click on a file").into()),
        help: Msg(|| {
            tr!("In the Files panel. Preview shows the file in a tab, read into memory, as F3 does: nothing is saved on this computer. A file that can't be shown says so there. Enter downloads either way.").into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "double click, open, preview, view, download, picture, image, mouse"
            )
        }),
        needs: Needs::Now,
    },
    // Issue #434.
    SettingDef {
        id: "download_dates",
        section: "Files", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!("Keep the server's file date").into()),
        help: Msg(|| {
            tr!("A downloaded file shows when it was last changed on the server. Off: it shows when you downloaded it.").into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "download, date, time, modified, mtime, timestamp, server"
            )
        }),
        needs: Needs::Now,
    },
    // XFER-106.
    SettingDef {
        id: "files_one_stream",
        section: "Files", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!("Copy small files as one stream").into()),
        help: Msg(|| {
            tr!("Folders with many small files copy faster over SSH: tar packs them on the server. A server that logs SFTP then doesn't list these files one by one. Off: file by file, and no tar runs on the server. Applies to the next copy.").into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "tar, folder, many files, speed, fast, sftp, copy, upload, download, log, audit"
            )
        }),
        needs: Needs::Now,
    },
    SettingDef {
        id: "environment_labels",
        section: "Hosts", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!(ctx = "settings", "Environment labels").into()),
        help: Msg(|| {
            tr!("Your own environments beside PROD, STG and LAB: a name and a colour. Production-like ones get every PROD guard. Edited below.").into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "environment, label, tag, prod, production, colour, color, custom, qa, dev, dr"
            )
        }),
        needs: Needs::Now,
    },
    SettingDef {
        id: "recent",
        section: "Hosts", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!("Recent hosts").into()),
        help: Msg(|| {
            tr!("The last sessions you opened, shown at the top of Hosts, and the Kubernetes clusters you used last. Only their ids and names, kept on this computer.").into()
        }),
        synonyms: Syns(|| tr!(ctx = "setting search words", "history, recent, last used")),
        needs: Needs::Now,
    },
    // Discussion #464.
    SettingDef {
        id: "home_recent",
        section: "Hosts", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!("Recent hosts shown").into()),
        help: Msg(|| {
            tr!("How many recent hosts the Hosts page lists. None takes the group away. With few saved hosts the page never shows it: they are all in view.").into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "recent, number, count, home page, hide, last used"
            )
        }),
        needs: Needs::Now,
    },
    // Issue #466.
    SettingDef {
        id: "click_goes_to_tab",
        section: "Hosts", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!("Click an open session to go to its tab").into()),
        help: Msg(|| {
            tr!("On: one click in the Sessions sidebar on a session that is already open shows its tab, the last used one if there are several. It never connects, and the keyboard stays in the sidebar (Enter goes to the terminal). Off: one click only selects. A double-click on a connected terminal session opens another tab either way.").into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "single click, double click, sidebar, open tab, switch tab, focus, new tab, duplicate"
            )
        }),
        needs: Needs::Now,
    },
    SettingDef {
        id: "lock_arrangement",
        section: "Hosts", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!("Lock the session tree").into()),
        help: Msg(|| {
            tr!("No dragging, cut and paste, renaming or deleting in the Sessions sidebar. For shared consoles.").into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "arrangement, drag, drop, freeze, folders, read only"
            )
        }),
        needs: Needs::Now,
    },
    SettingDef {
        id: "show_ssh_config",
        section: "Hosts", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!("Show hosts from ~/.ssh/config").into()),
        help: Msg(|| {
            tr!("The read-only ~/.ssh/config group in the Sessions sidebar. Off: only your saved sessions are listed there; the command box and the palette still find those hosts.").into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "ssh config, openssh, imported hosts, hide group, sidebar"
            )
        }),
        needs: Needs::Now,
    },
    // Issue #335 (Fable M9, MUST 5): the PROD two-step can be turned off; an administrator can lock it.
    // Issue #448.
    SettingDef {
        id: "sidebar_right",
        section: "Hosts", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!("Sidebar position").into()),
        help: Msg(|| {
            tr!("Which side of the window the Sessions sidebar is on. Drag its edge to change its width; double-click the edge for the default width.").into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "sidebar, side, left, right, sessions, panel, width"
            )
        }),
        needs: Needs::Now,
    },
    SettingDef {
        id: "prod_socks_proxy",
        section: "Hosts", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!(ctx = "settings", "One-click SOCKS proxy on PROD").into()),
        help: Msg(|| {
            tr!(safety, ctx = "settings", "The tab menu > Forwards > \u{201c}Open a SOCKS proxy\u{201d} on a PROD session. Ask twice: the first press only says what a second press does, which opens a proxy on 127.0.0.1 that every program on this computer can use to reach the network behind that host. Off: the row is greyed on PROD. Other sessions open it with one press.").into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "socks, proxy, prod, production, forward, tunnel, one-click, dynamic"
            )
        }),
        needs: Needs::Now,
    },
    SettingDef {
        id: crate::rlogin::SETTING,
        section: "Hosts", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!(ctx = "settings", "Allow rlogin and rsh").into()),
        help: Msg(|| {
            tr!(safety, ctx = "settings", "For old Unix systems and console servers that offer nothing else; the session editor then shows both under Telnet. Nothing is encrypted and nothing proves the server: everything you type, passwords included, can be read and changed on the way. The server believes the address and the user name it is told, so a connection from this computer may sign in as any user the server trusts from here, without a password. Off: no such session opens. Telnet isn't changed by this.").into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "rlogin, rsh, remote shell, old, legacy, unix, telnet, unencrypted, plain text"
            )
        }),
        needs: Needs::Now,
    },
    SettingDef {
        id: "ask_quick_user",
        section: "Hosts", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!("Ask for the user name of a typed host").into()),
        help: Msg(|| {
            tr!("When you type a host without a user name, the tab asks who signs in before anything connects. Off: your local user name is used (with the system's OpenSSH, the one from your ssh config). A saved session has its own switch: \u{201c}Ask for credentials on connect\u{201d}.").into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "user, username, login, sign in, ask, quick connect, credentials"
            )
        }),
        needs: Needs::Now,
    },
    // SESS-002, design part 9.
    SettingDef {
        id: "new_session_login",
        section: "Hosts", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!("Login for new sessions").into()),
        help: Msg(|| {
            tr!("The saved login that a new SSH or RDP session starts with in the session window. You see it there and can change it before you save. In a folder that has its own sign-in, the folder\u{2019}s is shown instead. Quick connect, imports, sync and team folders never use it, and sessions you have already don\u{2019}t change.").into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "default login, credential, password, new session, sign in, user"
            )
        }),
        needs: Needs::Now,
    },
    SettingDef {
        id: "backups",
        section: "Backups", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!("Backup history").into()),
        help: Msg(|| {
            tr!("MyXterm keeps copies of your settings on this computer. Inside are sessions, folders, tunnels, snippets, workspaces, environment labels and settings; never passwords or keys. A copy is made after the start, before an import, and after changes at most every 30 minutes. The newest 20 stay, and one a day for 30 more days.").into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "backup, restore, history, export, undo, copy, save, recover, lost sessions, deleted, trash, undelete"
            )
        }),
        needs: Needs::Now,
    },
    SettingDef {
        id: crate::sync_disk::POLICY,
        section: "Sync", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!("Sync through a folder").into()),
        help: Msg(|| {
            tr!("Keeps sessions, folders, environment labels and snippets the same on all your computers, through a folder that you choose and a cloud app or a share carries. The files are encrypted before they are written. No account, no server of ours.").into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "sync, cloud, icloud, dropbox, onedrive, syncthing, share, other computer, laptop, devices, encrypted"
            )
        }),
        needs: Needs::Now,
    },
    SettingDef {
        id: crate::teams_disk::POLICY,
        section: "Teams", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!("Team folders").into()),
        help: Msg(|| {
            tr!("One list of servers for a whole team, in a folder the team already has. Passwords and keys are never shared: everybody signs in with their own. Every change is signed, and a session that is moved to another host asks before it connects. No account, no server of ours.").into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "team, share sessions, shared, colleagues, group, company, network share, nextcloud, dropbox, git, invite, editor"
            )
        }),
        needs: Needs::Now,
    },
    SettingDef {
        id: "rdp_client",
        section: "Remote desktop", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!("RDP client").into()),
        help: Msg(|| {
            tr!("Built-in: RDP sessions open in a MyXterm tab, with the identity strip and in-pane sign-in; no other app is needed. System app: they open in the RDP app of this computer (Windows App, Remote Desktop Connection, Remmina, FreeRDP). If the chosen one isn't available, the other opens and a note says so. A session's own \u{201c}Open in\u{201d} choice wins. Through a saved SSH session the tab signs in there by itself.").into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "rdp, remote desktop, windows, windows app, embedded, built-in, mstsc, tab"
            )
        }),
        needs: Needs::Reconnect,
    },
    SettingDef {
        id: "vnc_client",
        section: "Remote desktop", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!("VNC client").into()),
        help: Msg(|| {
            tr!("Built-in (default): VNC sessions open in a MyXterm tab, with the identity strip and in-pane sign-in; no other app is needed. The tab transfers no files. System app: they open in the VNC app of this computer (Screen Sharing, TigerVNC, Remmina). Where MyXterm\u{2019}s VNC engine isn\u{2019}t installed, the system app opens. A session\u{2019}s own \u{201c}Open in\u{201d} choice wins. Through a saved SSH session the tab signs in there by itself.").into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "vnc, remote desktop, screen sharing, tigervnc, built-in, embedded, tab"
            )
        }),
        needs: Needs::Reconnect,
    },
    // Issue #362 (Fable M10): app-wide only, never from a session file or an import.
    SettingDef {
        id: "vnc_viewer",
        section: "Remote desktop", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!("VNC viewer program").into()),
        help: Msg(|| {
            tr!("The full path of the VNC viewer that opens VNC sessions in the system app, for example TigerVNC unpacked from its .zip (on Windows an .exe; scripts and shortcuts are refused). For TurboVNC on Windows give its vncviewer.bat: MyXterm starts the Java viewer beside it, not the script. It comes before the viewers MyXterm looks for, gets only the address (no other options, never a password), and is checked again at every launch; the launch note names it. Empty: MyXterm looks for one. Connecting to macOS Screen Sharing: turn on \u{201c}VNC viewers may control screen with password\u{201d} on the Mac, or use a viewer that supports Apple\u{2019}s sign-in.").into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "vnc, viewer, tigervnc, path, program, exe, screen sharing, external"
            )
        }),
        needs: Needs::Reconnect,
    },
    SettingDef {
        id: "rdp_clipboard",
        section: "Remote desktop", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!("Clipboard in RDP and VNC tabs").into()),
        help: Msg(|| {
            tr!("Copy and paste text between this computer and the remote session. Your text goes to the remote only when it asks while you are working in that tab; text the remote copies reaches your clipboard only right after you used the tab (otherwise \u{201c}Copy remote text\u{201d} appears). PROD hosts get your text only when you paste, and multi-line text needs a second paste press. On macOS, \u{2318}C, \u{2318}X and \u{2318}V are sent as Ctrl. Files (not for PROD hosts): files the remote copies appear as \u{201c}Save N remote files\u{2026}\u{201d} and download only when you choose a folder, never replacing a file; your files go over with \u{201c}Send files\u{2026}\u{201d}, by dropping them on the desktop, or by pasting files copied in Finder or Explorer, and are taken off the remote clipboard when you leave the tab. Folders: not yet. VNC: text only, for each session as its settings say (PROD: off); an older server, which can't ask, gets your text only when you paste or choose \u{201c}Send clipboard\u{201d}, unless the session says \u{201c}sent when I click in\u{201d}.").into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "clipboard, copy, paste, rdp, vnc, remote desktop"
            )
        }),
        needs: Needs::Reconnect,
    },
    // Issue #462.
    SettingDef {
        id: "rdp_win_key",
        section: "Remote desktop", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!("Windows key, Alt+Tab").into()),
        help: Msg(|| {
            if cfg!(windows) {
                tr!("The Windows key, Win+R, Win+E, Alt+Tab, Alt+Esc, Ctrl+Esc and Ctrl+Shift+Esc work on the remote computer while an RDP tab has the keyboard, always or only in full screen. {keys} gives the keyboard back. Win+L and Ctrl+Alt+Del always stay here. Win+Space switches this computer's input language when it has several, and goes to the remote computer when it has one. Applies the next time you click into a desktop.", keys = RELEASE_CHORD).into()
            } else {
                tr!("The Super key, Alt+Tab and the desktop's other shortcuts work on the remote computer while an RDP tab has the keyboard, always or only in full screen. {keys} gives the keyboard back. Super+L and Ctrl+Alt+L always lock this computer; a lock shortcut you chose yourself goes to the remote computer. With Wayland your desktop may ask you first, and some shortcuts may stay here. Applies the next time you click into a desktop.", keys = RELEASE_CHORD).into()
            }
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "rdp, remote desktop, windows key, win, super, start menu, win+r, alt+tab, ctrl+esc, shortcut, keyboard, full screen"
            )
        }),
        needs: Needs::Now,
    },
    // Issue #354.
    SettingDef {
        id: "rdp_sharp",
        section: "Remote desktop", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!("Sharp RDP picture on scaled displays").into()),
        help: Msg(|| {
            tr!("When your display is scaled, the remote desktop can get all of its pixels and the same scale, so text is as sharp as local text; otherwise a smaller desktop is stretched. Automatic does it at scales such as 125 % and 150 %, Always also at 200 % (Retina), which takes more memory and network. Choose Never if text on an old server is too small. After moving the window to a display with another scale, some remote programs stay blurred until you sign in again.").into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "rdp, remote desktop, dpi, scaling, scale, blurry, sharp, retina, hidpi, resolution"
            )
        }),
        needs: Needs::Reconnect,
    },
    // Issue #539.
    SettingDef {
        id: "rdp_remember",
        section: "Remote desktop", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!("Remember RDP passwords").into()),
        help: Msg(|| {
            tr!(
                "The box \u{201c}Remember this password\u{201d} starts ticked when you sign in to a saved RDP session. The password is stored in the {store} once the sign-in has worked, and you can untick the box each time. The box never starts ticked for PROD, for a gateway's password, or on a computer without a keychain.",
                store = crate::credentials_view::store_name()
            ).into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "rdp, remote desktop, password, remember, save, store, keychain, credentials, sign in"
            )
        }),
        needs: Needs::Now,
    },
    // Issue #356.
    SettingDef {
        id: "plus_opens",
        section: "Workspaces", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!("New tab button (+)").into()),
        help: Msg(|| {
            tr!("What a click on \u{201c}+\u{201d} in the tab strip opens: a local terminal, New session\u{2026}, Connect\u{2026} (pick a host), one saved session, chosen below from the sessions you opened recently (an open one is shown, not opened twice), or a menu with all of these and your recent saved sessions. A right click on \u{201c}+\u{201d}, or the arrow next to it, always opens that menu.").into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "plus, +, new tab, tab strip, button, default, open, saved session, menu, drop-down"
            )
        }),
        needs: Needs::Now,
    },
    // APP-107.
    SettingDef {
        id: tray_view::SETTING,
        section: "Workspaces", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tray_view::setting_label().into()),
        help: Msg(|| tray_view::setting_help().into()),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "tray, system tray, notification area, menu bar, panel, icon, hide, minimize, background, status icon"
            )
        }),
        needs: Needs::Now,
    },
    // APP-126.
    SettingDef {
        id: "tabs_side",
        section: "Workspaces", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!("Tabs as a list at the side").into()),
        help: Msg(|| {
            tr!("The open tabs of every window stand in a list beside the terminal instead of in a bar above it: more of them fit, with longer names. Drag its edge for the width.").into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "tabs, vertical, side, list, left, sidebar, tab bar, position"
            )
        }),
        needs: Needs::Now,
    },
    // Issue #358.
    SettingDef {
        id: "tab_width",
        section: "Workspaces", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!("Tab width").into()),
        help: Msg(|| {
            tr!("How wide a tab in the strip can be. A longer name gets more while the strip has room, except in Compact. Wide fits long session names; Compact fits more tabs and shows the PROD label as a coloured dot (the tab\u{2019}s PROD colour and the identity strip above the terminal stay as they are). Hover a tab for its full name.").into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "tab, width, narrow, wide, compact, long names, dot, label, environment"
            )
        }),
        needs: Needs::Now,
    },
    // TERM-110.
    SettingDef {
        id: "tab_title",
        section: "Workspaces", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!(ctx = "setting name", "Tab title").into()),
        help: Msg(|| {
            tr!("What a terminal tab is called: the session's name, the title that the program or the server sets, or both. A server can set any title, so the strip above the terminal and the tab's tooltip always say where you really are. One tab can keep its title: \"Lock tab title\" in the command box.").into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "tab, title, name, rename, OSC, window title, program, lock, host"
            )
        }),
        needs: Needs::Now,
    },
    // WS-001 / SESS-102 (WORKSPACES_R1): PROD never connects by itself; that is not a setting.
    SettingDef {
        id: "restore_last_session",
        section: "Workspaces", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!("Restore last session on start").into()),
        help: Msg(|| {
            tr!("Reopens the tabs you had open, in their windows, without connecting: each waits for Connect. Remembers open tabs, including unsaved hosts and folders, in last-session.toml; turning this off deletes it.").into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "reopen, startup, tabs, resume, session restore"
            )
        }),
        needs: Needs::Now,
    },
    // Discussion #473 (TAB_HISTORY_473_R1 M7: the limits are said here).
    SettingDef {
        id: tab_history::SETTING,
        section: "Workspaces", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!("Own command history per local tab").into()),
        help: Msg(|| {
            tr!("Each local tab keeps its own commands for the arrow-up key, and a workspace or the restored last session brings them back. New tabs only. bash works at once, unless your .bashrc sets HISTFILE; zsh and tcsh need a few lines in their start file, copied here. Other shells keep one history. The commands are plain text in the data folder and may contain passwords you typed. Shells started from the tab with su, sudo -E, tmux or screen can write to the same file.").into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "shell history, commands, bash, zsh, tcsh, arrow up, HISTFILE, per tab"
            )
        }),
        needs: Needs::Now,
    },
    SettingDef {
        id: "connect_restored",
        section: "Workspaces", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!("Connect restored tabs automatically").into()),
        help: Msg(|| {
            tr!("Restored and opened-in-bulk tabs connect by themselves, four at a time. Never PROD, sessions with a startup command or unsaved hosts: those wait for Connect.").into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "auto connect, reconnect, cold tabs, startup"
            )
        }),
        needs: Needs::Now,
    },
    SettingDef {
        id: "auto_reconnect",
        section: "Workspaces", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!("Reconnect lost sessions automatically").into()),
        help: Msg(|| {
            tr!("When the network drops a saved SSH session (built-in engine, key or agent sign-in), it reconnects by itself: first after 5 seconds, then less often, for up to 10 minutes. A dropped network is noticed within about 90 seconds (keepalives). Never PROD, sessions with a startup command, a proxy command or older algorithms, agents that ask you to confirm each use, or sign-ins that need you. When it comes back, keys are dropped until you press Enter in the pane.").into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "auto reconnect, reconnect, dropped, connection lost, network, retry"
            )
        }),
        needs: Needs::Now,
    },
    SettingDef {
        id: "open_many_cold",
        section: "Workspaces", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!("Open folders and selections without connecting").into()),
        help: Msg(|| {
            tr!("\u{201c}Open all\u{201d} and \u{201c}Open selected\u{201d} add the tabs and wait for Connect in each. Off: they connect four at a time (PROD always waits).").into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "open all, folder, bulk, cold tabs, many"
            )
        }),
        needs: Needs::Now,
    },
    // HOST_KEY_REPLACE_R1 M5: off by default; a policy that locks it turns it on (host_key_rule.rs).
    SettingDef {
        id: "always_type_fingerprint",
        section: "Security", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!("Always type the fingerprint").into()),
        help: Msg(|| {
            tr!("To replace a changed host key, or to remove one from known hosts, type the end of its fingerprint on every host. Off: only for PROD hosts and lines with wildcards; elsewhere a tick or a button after 5 seconds.").into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "host key, fingerprint, known hosts, known_hosts, changed key, replace key, confirm"
            )
        }),
        needs: Needs::Now,
    },
    // APP-011: a policy that locks it turns it on (offline.rs).
    SettingDef {
        id: crate::offline::SETTING,
        section: "Security", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!("Offline mode").into()),
        help: Msg(|| crate::offline::help(crate::edition::STORE).into()),
        synonyms: Syns(|| crate::offline::words(crate::edition::STORE)),
        needs: Needs::Now,
    },
    // APP-110: a policy that locks it turns it on, with a short time (app_lock.rs).
    SettingDef {
        id: app_lock::SETTING,
        section: "Security", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!("Lock after a time without input").into()),
        help: Msg(|| {
            tr!("Covers all windows of MyXterm, notifications included, until the system says it is you; also when the computer goes to sleep. Connections go on. It keeps out somebody who passes by, not somebody who can use your account: lock the computer for that.").into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "lock, screen lock, inactivity, idle, timeout, away, touch id, windows hello, password, privacy"
            )
        }),
        needs: Needs::Now,
    },
    // MON-001: each PROD tab asks; off = never. A policy lock means off.
    SettingDef {
        id: sidebar_monitor::SETTING,
        section: "Security", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!("Host monitor on PROD hosts").into()),
        help: Msg(|| {
            tr!("The status bar and the Monitor panel read a host's load with one read-only shell command of their own. Off: never on PROD hosts.").into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "monitoring, load, cpu, memory, disk, production, watch host"
            )
        }),
        needs: Needs::Now,
    },
    // APP-101: where everything is kept, and what portable mode means for passwords. Information rows, no control.
    SettingDef {
        id: "data_location",
        section: "Security", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!("Where MyXterm keeps its files").into()),
        help: Msg(|| {
            tr!("Settings, saved sessions, tunnels, logs and known hosts. Never passwords.").into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "portable, usb, data folder, profile, appdata, location, config"
            )
        }),
        needs: Needs::Now,
    },
    SettingDef {
        id: "saved_passwords",
        section: "Security", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!("Saved passwords").into()),
        help: Msg(|| {
            tr!("Kept only in this computer's system keychain, never in a file of MyXterm's.")
                .into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "password, keychain, credential manager, secrets, vault, portable"
            )
        }),
        needs: Needs::Now,
    },
    // UPD-001: the full page is Tools → Updates; this row is how Settings finds it.
    SettingDef {
        id: "updates",
        section: "Updates", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!("Check for updates").into()),
        help: Msg(|| {
            tr!("Off until you choose. One small signed file from github.com, no identifiers. Settings, previews, skipped versions and revert are on the Updates page.").into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "update, upgrade, new version, release, preview, beta, auto update"
            )
        }),
        needs: Needs::Now,
    },
    // MCP-001: the AI agents master switch (design 5.5, MCP_STEP3_UI.md 1.1). Shown only with the `agents` feature.
    SettingDef {
        id: "agents_enabled",
        section: "AI agents", // l10n: not-ui section key; shown through section_title()
        label: Msg(|| tr!("Allow AI agents to use MyXterm").into()),
        help: Msg(|| {
            tr!("Agents such as Claude Code or OpenCode can run commands on LAB and STG sessions you grant. Every command needs your approval on its card, and nothing runs until you review what agents can reach. Off: no agent can reach MyXterm.").into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "ai, agent, agents, mcp, claude, opencode, llm, assistant, automation"
            )
        }),
        needs: Needs::Now,
    },
    // APP-009: the list itself is `keys_page`.
    SettingDef {
        id: keys_page::SETTING,
        section: keys_page::SECTION,
        label: Msg(|| tr!(ctx = "setting", "Keyboard shortcuts").into()),
        help: Msg(|| {
            tr!("Which keys run which command. A change works at once in every window.").into()
        }),
        synonyms: Syns(|| {
            tr!(
                ctx = "setting search words",
                "keys, hotkey, key binding, keymap, keyboard, change shortcut, remap"
            )
        }),
        needs: Needs::Now,
    },
];

/// Sections in page order (the English names are the keys; the titles shown are [`section_title`]).
const SECTIONS: [&str; 14] = [
    "Appearance", // l10n: not-ui section key
    "Terminal",   // l10n: not-ui section key
    keys_page::SECTION,
    "Logging",        // l10n: not-ui section key
    "Files",          // l10n: not-ui section key
    "Hosts",          // l10n: not-ui section key
    "Workspaces",     // l10n: not-ui section key
    "Backups",        // l10n: not-ui section key
    "Sync",           // l10n: not-ui section key
    "Teams",          // l10n: not-ui section key
    "Remote desktop", // l10n: not-ui section key
    "Security",       // l10n: not-ui section key
    "Updates",        // l10n: not-ui section key
    "AI agents",      // l10n: not-ui section key
];

/// The key of the list's first entry while a policy is loaded: every setting it locks, whatever its section.
pub(super) const POLICY: &str = "Policy"; // l10n: not-ui section key

/// The rows of a section (of [`POLICY`]: those `policy` locks) on this computer, in order.
pub(super) fn section_rows(section: &str, policy: &Policy) -> Vec<&'static SettingDef> {
    SETTINGS
        .iter()
        .filter(|d| shown_here(d))
        .filter(|d| {
            if section == POLICY {
                policy.lock_of(d.id).is_some()
            } else {
                d.section == section
            }
        })
        .collect()
}

/// The sections with at least one row on this computer.
pub(super) fn sections_here() -> Vec<&'static str> {
    SECTIONS
        .into_iter()
        .filter(|s| SETTINGS.iter().any(|d| d.section == *s && shown_here(d)))
        .collect()
}

/// The title of a section in the language shown. `section` is one of [`SECTIONS`] (anything else shows as it is).
pub(super) fn section_title(section: &'static str) -> &'static str {
    match section {
        "Appearance" => tr!(ctx = "settings section", "Appearance"), // l10n: not-ui key
        "Terminal" => tr!(ctx = "settings section", "Terminal"),     // l10n: not-ui key
        keys_page::SECTION => tr!(ctx = "settings section", "Keyboard"),
        "Logging" => tr!(ctx = "settings section", "Logging"), // l10n: not-ui key
        "Files" => tr!(ctx = "settings section", "Files"),     // l10n: not-ui key
        "Hosts" => tr!(ctx = "settings section", "Hosts"),     // l10n: not-ui key
        "Workspaces" => tr!(ctx = "settings section", "Workspaces"), // l10n: not-ui key
        "Backups" => tr!(ctx = "settings section", "Backups"), // l10n: not-ui key
        "Sync" => tr!(ctx = "settings section", "Sync"),       // l10n: not-ui key
        "Teams" => tr!(ctx = "settings section", "Teams"),     // l10n: not-ui key
        "Remote desktop" => tr!(ctx = "settings section", "Remote desktop"), // l10n: not-ui key
        "Security" => tr!(ctx = "settings section", "Security"), // l10n: not-ui key
        "Updates" => tr!(ctx = "settings section", "Updates"), // l10n: not-ui key
        "AI agents" => tr!(ctx = "settings section", "AI agents"), // l10n: not-ui key
        POLICY => tr!(ctx = "settings section", "Policy"),
        other => other,
    }
}

/// Whether `def` matches the search: every word must appear in its label, section, help or synonyms, in English or
/// in the language shown (a German user finds a setting by "settings" or by the German word; the Language row's
/// words are English in every language).
pub(crate) fn matches(def: &SettingDef, query: impl std::fmt::Display) -> bool {
    use std::fmt::Write as _;
    let mut hay = String::new();
    let _ = write!(
        hay,
        "{} {} {} {}",
        def.label.en(),
        def.section,
        def.help.en(),
        def.synonyms.en()
    );
    let (label, help, words) = (def.label.t(), def.help.t(), def.synonyms.t());
    if label != def.label.en() || help != def.help.en() || words != def.synonyms.en() {
        let _ = write!(
            hay,
            " {label} {} {help} {words}",
            section_title(def.section)
        );
    }
    let hay = hay.to_lowercase();
    query
        .to_string()
        .to_lowercase()
        .split_whitespace()
        .all(|w| hay.contains(w))
}

/// Settings locked by an administrator policy: id → reason. Empty until policy files exist (P1).
#[derive(Default)]
pub(crate) struct Policy {
    pub origin: &'static str,
    pub locked: Vec<(&'static str, &'static str)>,
}

/// Tests: a policy as a file would give it, for this thread (a GPUI test runs on one).
#[cfg(test)]
type TestPolicy = Option<(&'static str, Vec<(&'static str, &'static str)>)>;
#[cfg(test)]
thread_local! {
    pub(crate) static TEST_POLICY: std::cell::RefCell<TestPolicy> = const { std::cell::RefCell::new(None) };
}

impl Policy {
    /// The policy in force: the one place settings and the rows they govern read it (empty until policy files exist).
    pub fn current() -> Policy {
        #[cfg(test)]
        if let Some((origin, locked)) = TEST_POLICY.with(|p| p.borrow().clone()) {
            return Policy { origin, locked };
        }
        Policy::default()
    }

    pub fn lock_of(&self, id: &str) -> Option<&'static str> {
        self.locked.iter().find(|(i, _)| *i == id).map(|(_, r)| *r)
    }
}

/// Issue #467: what the panes follow, with a policy lock counted as off.
pub(super) fn apply_prod_right_paste(setting: bool) {
    let locked = Policy::current().lock_of("prod_right_paste").is_some();
    crate::terminal_view::set_right_paste_in_prod(crate::admin::prod_right_paste_allowed(
        setting, locked,
    ));
}

impl Workspace {
    pub(super) fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = None;
        self.login_names = Default::default();
        self.prod_right_paste_ask = None;
        self.env_labels_init(cx);
        self.backups_refresh(cx);
        self.removed_refresh(cx);
        self.sync_page_init(cx);
        self.teams_page_init(cx);
        self.lock_page_init(cx);
        self.keys_page_init(cx);
        self.term_settings_init(window, cx);
        if self.settings_search.is_none() {
            let input = cx.new(|cx| TextInput::new(tr!("Search settings"), "", cx).max_len(80));
            self._subs.push(
                cx.subscribe(&input, |ws, _, _: &crate::text_input::InputEvent, cx| {
                    ws.settings_query_changed(cx)
                }),
            );
            self.settings_search = Some(input);
        }
        // The section that was shown last, whole.
        self.show_settings_section(self.settings_nav.section, cx);
        self.ensure_edit_with_input(cx);
        self.ensure_download_folder_input(cx);
        self.ensure_vnc_viewer_input(cx);
        if self.log_inputs.is_none() {
            let placeholder = crate::app_settings::default_log_folder()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| tr!("Full path of the log folder").into());
            let folder = cx.new(|cx| {
                TextInput::new(&placeholder, &self.log_settings.folder, cx)
                    .mono()
                    .first_line_paste()
                    .max_len(1024)
            });
            let template = cx.new(|cx| {
                TextInput::new(
                    myxterm_sessionlog::DEFAULT_TEMPLATE,
                    &self.log_settings.template,
                    cx,
                )
                .mono()
                .first_line_paste()
                .max_len(256)
            });
            self._subs.push(cx.subscribe(
                &folder,
                |ws, input, _: &crate::text_input::InputEvent, cx| {
                    ws.log_settings.folder = input.read(cx).text();
                    ws.save_settings();
                    cx.notify();
                },
            ));
            self._subs.push(cx.subscribe(
                &template,
                |ws, input, _: &crate::text_input::InputEvent, cx| {
                    // Only a valid template is saved; the row shows why another isn't.
                    let t = input.read(cx).text();
                    if myxterm_sessionlog::validate(&t).is_ok() {
                        ws.log_settings.template = t;
                        ws.save_settings();
                    }
                    cx.notify();
                },
            ));
            self.log_inputs = Some((folder, template));
        }
        let i = match self.tabs.iter().position(|t| matches!(t, Tab::Settings)) {
            Some(i) => i,
            None => self.push_tab(MAIN_STRIP, Tab::Settings),
        };
        self.activate(i, window, cx);
        if let Some(s) = &self.settings_search {
            window.focus(&s.focus_handle(cx), cx);
        }
    }

    /// Whether a setting differs from its default (shows the Reset button).
    pub(super) fn setting_changed(&self, id: &str) -> bool {
        let d = crate::app_settings::Settings::default();
        match id {
            "theme" => self.theme_choice != d.theme,
            "ui_scale" => self.ui_scale != d.ui_scale,
            "ui_language" => self.ui_language != d.ui_language,
            "command_bar_pinned" => self.bar_pinned != d.command_bar_pinned,
            "command_bar_labels" => self.bar_labels != d.command_bar_labels,
            "files_auto_open" => self.files_auto != d.files_auto_open,
            "files_edit_with" => {
                crate::edit_copy::edit_with() != d.files_edit_with
                    || crate::edit_copy::edit_rule_lines() != d.files_edit_rules
            }
            "files_own_editor" => crate::edit_copy::own_editor(),
            "editor_drafts" => self.editor_drafts != d.editor_drafts,
            "download_folder" => crate::downloads::folder() != d.download_folder,
            "download_ask" => crate::downloads::ask() != d.download_ask,
            "files_click_shows" => crate::downloads::click_shows() != d.files_click_shows,
            "download_dates" => crate::downloads::keep_dates() != d.download_keep_dates,
            "files_one_stream" => crate::downloads::one_stream() != d.files_one_stream,
            "highlight_output" => self.highlight != d.highlight_output,
            "highlight_rich" => self.highlight_rich != d.highlight_rich,
            "copy_on_select" => self.copy_on_select != d.copy_on_select,
            "text_pointer" => self.text_pointer != d.text_pointer,
            "long_lines" => self.long_lines != d.long_lines,
            "agents_enabled" => self.agents_enabled != d.agents_enabled,
            "primary_selection" => self.primary_selection != d.primary_selection,
            "mouse_paste" => self.mouse_paste != d.mouse_paste,
            SUGGESTIONS => self.suggestions != d.command_suggestions,
            "prod_right_paste" => self.prod_right_paste != d.prod_right_paste,
            "ctrl_page_tabs" => self.ctrl_page_tabs != d.ctrl_page_switches_tabs,
            "alt_digit_tabs" => self.alt_digit_tabs != d.alt_digits_switch_tabs,
            "shift_arrows" => self.shift_arrows != d.shift_arrows,
            "confirm_close" => self.confirm_close != d.confirm_close_live,
            "close_on_exit" => self.close_on_exit != d.close_tab_on_exit,
            "click_goes_to_tab" => self.click_goes_to_tab != d.click_goes_to_tab,
            "ctrl_c_copies" => self.ctrl_c_copies != d.ctrl_c_copies,
            "ctrl_v_pastes" => self.ctrl_v_pastes != d.ctrl_v_pastes,
            "recent" => !(self.recent.is_empty() && self.recent_clusters.is_empty()),
            "home_recent" => self.home_recent != d.home_recent,
            "log_sessions" => self.log_settings.enabled != d.logging.enabled,
            "log_folder" => self.log_settings.folder != d.logging.folder,
            "log_template" => self.log_settings.template != d.logging.template,
            "log_format" => self.log_settings.format != d.logging.format,
            "log_timestamps" => self.log_settings.timestamps != d.logging.timestamps,
            "log_rotate" => self.log_settings.rotate_mb != d.logging.rotate_mb,
            "log_if_exists" => self.log_settings.if_exists != d.logging.if_exists,
            "log_header" => self.log_settings.header != d.logging.header,
            "log_lock_input" => self.log_settings.lock_input != d.logging.lock_input,
            "lock_arrangement" => self.tree.locked != d.lock_arrangement,
            "show_ssh_config" => self.tree.show_ssh_config != d.show_ssh_config,
            "sidebar_right" => self.sidebar_right != d.sidebar_right,
            "files_left" => self.files_left != d.files_left,
            "own_title_bar" => self.own_title_bar != d.own_title_bar,
            "prod_socks_proxy" => self.prod_socks_proxy != d.prod_socks_proxy,
            "rlogin_rsh_allowed" => self.rlogin_rsh != d.rlogin_rsh_allowed,
            "rdp_client" => self.rdp_client != d.rdp_client,
            "vnc_client" => self.vnc_client != d.vnc_client,
            "vnc_viewer" => crate::remote_desktop::vnc_viewer() != d.vnc_viewer,
            "rdp_clipboard" => self.rdp_clipboard != d.rdp_clipboard,
            "rdp_win_key" => self.rdp_system_keys != d.system_keys(),
            "rdp_sharp" => self.rdp_sharp != d.rdp_sharp,
            "rdp_remember" => self.rdp_remember != d.rdp_remember,
            "restore_last_session" => self.restore_last != d.restore_last_session,
            "plus_opens" => self.plus_opens != d.plus_opens || self.plus_session != d.plus_session,
            "tab_width" => self.tab_width != d.tab_width,
            tray_view::SETTING => self.tray.on != d.tray_icon,
            "tabs_side" => {
                self.tabs_side != d.tabs_side || self.tabs_width != d.tabs_width.map(f32::from)
            }
            "session_list" => self.session_list != d.session_list,
            "tab_title" => self.title_from != d.tab_title,
            "option_as_meta" => self.option_as_meta != d.option_as_meta,
            "connect_restored" => self.connect_restored != d.connect_restored,
            tab_history::SETTING => self.tab_history != d.tab_history,
            drop_terminal::SETTING => self.drop_changed(&d),
            "bell" => self.bell != d.bell,
            "alert_mark" => self.alert_mark != d.alert_mark,
            "alert_after" => self.alert_after != d.alert_after,
            "alert_notify" => self.alert_notify != d.alert_notify,
            "open_many_cold" => self.open_many_cold != d.open_many_cold,
            "ask_quick_user" => self.ask_quick_user != d.ask_quick_user,
            "new_session_login" => self.new_session_login != d.new_session_login,
            "auto_reconnect" => self.auto_reconnect != d.auto_reconnect,
            crate::host_key_rule::SETTING => {
                self.always_type_fingerprint != d.always_type_fingerprint
            }
            crate::offline::SETTING => self.offline != d.offline,
            app_lock::SETTING => self.lock.minutes != d.app_lock_minutes,
            sidebar_monitor::SETTING => self.monitor_prod != d.monitor_prod,
            status_monitor::SETTING => self.monitor_bar != d.monitor_bar,
            snippet_bar::SETTING => self.snippet_bar.on != d.snippet_bar,
            snippet_bar::AT_PROMPT => self.enter_at_prompt() != d.snippet_enter_prompt,
            "terminal_font" => self.term_look.font != d.terminal_font,
            "terminal_font_size" => self.term_look.size != d.terminal_font_size,
            "terminal_scheme" => self.term_look.scheme != d.terminal_scheme,
            "terminal_colors" => self.term_look.colors.is_some(),
            "terminal_env_tint" => self.term_look.tint != d.terminal_env_tint,
            "terminal_image" => self.term_look.picture != crate::term_picture::Choice::default(),
            _ => false,
        }
    }

    pub(super) fn set_shift_arrows(&mut self, on: bool, cx: &mut Context<Self>) {
        self.shift_arrows = on;
        crate::terminal_view::set_shift_arrows(on);
        self.save_settings();
        // The key context of every window.
        cx.refresh_windows();
    }

    pub(super) fn reset_setting(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let d = crate::app_settings::Settings::default();
        match id {
            "theme" => return self.set_theme_choice(d.theme, window, cx),
            "ui_scale" => return self.set_ui_scale(d.ui_scale, cx),
            "ui_language" => return self.choose_language(&d.ui_language, cx),
            "command_bar_pinned" => self.bar_pinned = d.command_bar_pinned,
            "command_bar_labels" => self.bar_labels = d.command_bar_labels,
            "files_auto_open" => self.set_files_auto(d.files_auto_open, cx),
            "files_edit_with" => self.reset_edit_with(&d.files_edit_with, cx),
            "files_own_editor" => crate::edit_copy::set_own_editor(false),
            "editor_drafts" => self.choose_drafts(d.editor_drafts, cx),
            "download_folder" => self.reset_download_folder(&d.download_folder, cx),
            "download_ask" => crate::downloads::set_ask(d.download_ask),
            "files_click_shows" => crate::downloads::set_click_shows(d.files_click_shows),
            "download_dates" => crate::downloads::set_keep_dates(d.download_keep_dates),
            "files_one_stream" => crate::downloads::set_one_stream(d.files_one_stream),
            "rdp_client" => self.rdp_client = d.rdp_client,
            "vnc_client" => self.vnc_client = d.vnc_client,
            "vnc_viewer" => {
                crate::remote_desktop::set_vnc_viewer(&d.vnc_viewer);
                self.vnc_viewer_changed();
                if let Some(i) = self.vnc_viewer_input.clone() {
                    i.update(cx, |i, cx| i.set_text(&d.vnc_viewer, cx));
                }
            }
            "agents_enabled" => {
                self.agents_enabled = d.agents_enabled;
                #[cfg(feature = "agents")]
                self.agents_switch_changed(cx);
            }
            "copy_on_select" => {
                self.copy_on_select = d.copy_on_select;
                crate::terminal_view::set_copy_on_select(self.copy_on_select);
            }
            "primary_selection" => {
                self.primary_selection = d.primary_selection;
                crate::terminal_view::set_primary_selection(self.primary_selection);
            }
            "text_pointer" => {
                self.text_pointer = d.text_pointer;
                crate::terminal_view::set_text_pointer(self.text_pointer);
            }
            "long_lines" => {
                self.long_lines = d.long_lines;
                crate::terminal_view::long_lines::set_default(self.long_lines);
                cx.refresh_windows();
            }
            "prod_right_paste" => self.set_prod_right_paste(d.prod_right_paste),
            SUGGESTIONS => {
                self.suggestions = d.command_suggestions;
                self.sync_suggestions(cx);
                window.refresh();
            }
            "mouse_paste" => {
                self.mouse_paste = d.mouse_paste;
                crate::terminal_view::set_mouse_paste(self.mouse_paste);
            }
            "ctrl_page_tabs" => {
                self.ctrl_page_tabs = d.ctrl_page_switches_tabs;
                crate::terminal_view::set_ctrl_page_tabs(self.ctrl_page_tabs);
                window.refresh();
            }
            "shift_arrows" => self.set_shift_arrows(d.shift_arrows, cx),
            "alt_digit_tabs" => {
                self.alt_digit_tabs = d.alt_digits_switch_tabs;
                crate::terminal_view::set_alt_digit_tabs(self.alt_digit_tabs);
                window.refresh();
            }
            "confirm_close" => self.confirm_close = d.confirm_close_live,
            "close_on_exit" => self.close_on_exit = d.close_tab_on_exit,
            "click_goes_to_tab" => self.click_goes_to_tab = d.click_goes_to_tab,
            "ctrl_c_copies" => {
                self.ctrl_c_copies = d.ctrl_c_copies;
                crate::terminal_view::set_ctrl_c_copies(self.ctrl_c_copies);
            }
            "ctrl_v_pastes" => {
                self.ctrl_v_pastes = d.ctrl_v_pastes;
                crate::terminal_view::set_ctrl_v_pastes(self.ctrl_v_pastes);
            }
            "rdp_clipboard" => {
                self.rdp_clipboard = d.rdp_clipboard;
                crate::rdp_view::set_clipboard_allowed(self.rdp_clipboard);
            }
            "rdp_win_key" => {
                self.rdp_system_keys = d.system_keys();
                crate::rdp_view::set_system_keys(self.rdp_system_keys);
            }
            "rdp_sharp" => {
                self.rdp_sharp = d.rdp_sharp;
                crate::rdp_view::set_sharp(self.rdp_sharp);
            }
            "rdp_remember" => {
                self.rdp_remember = d.rdp_remember;
                crate::rdp_view::set_remember(self.rdp_remember);
            }
            "restore_last_session" => {
                self.set_restore_last(d.restore_last_session);
                self.tabs_changed(cx);
            }
            "option_as_meta" => {
                self.option_as_meta = d.option_as_meta;
                crate::terminal_view::set_option_as_meta(self.option_as_meta);
            }
            "connect_restored" => self.connect_restored = d.connect_restored,
            drop_terminal::SETTING => self.drop_reset(&d, cx),
            tab_history::SETTING => {
                self.tab_history = d.tab_history;
                self.sync_tab_history(cx);
            }
            "bell" => self.set_bell(d.bell, cx),
            "alert_mark" => {
                self.alert_mark = d.alert_mark;
                self.alert_mark_changed();
            }
            "alert_after" => self.alert_after = d.alert_after,
            "alert_notify" => self.set_alert_notify(d.alert_notify, cx),
            "open_many_cold" => self.open_many_cold = d.open_many_cold,
            "ask_quick_user" => self.ask_quick_user = d.ask_quick_user,
            "new_session_login" => self.new_session_login = d.new_session_login,
            "auto_reconnect" => self.auto_reconnect = d.auto_reconnect,
            sidebar_monitor::SETTING => self.monitor_prod = d.monitor_prod,
            status_monitor::SETTING => self.monitor_bar = d.monitor_bar,
            snippet_bar::SETTING => self.snippet_bar.on = d.snippet_bar,
            snippet_bar::AT_PROMPT => self.set_enter_at_prompt(d.snippet_enter_prompt, cx),
            crate::host_key_rule::SETTING => {
                self.always_type_fingerprint = d.always_type_fingerprint;
                self.sync_host_key_rule(cx);
            }
            crate::offline::SETTING => {
                self.offline = d.offline;
                crate::offline::apply(self.offline);
            }
            app_lock::SETTING => self.lock_reset(d.app_lock_minutes, cx),
            // These save and apply themselves.
            "terminal_font" => return self.set_term_font(d.terminal_font, cx),
            "terminal_font_size" => return self.set_term_size(d.terminal_font_size, cx),
            "terminal_scheme" => return self.set_term_scheme(d.terminal_scheme, cx),
            "terminal_colors" => return self.set_term_colors(None, cx),
            "terminal_env_tint" => return self.set_term_tint(d.terminal_env_tint, cx),
            "terminal_image" => return self.set_term_picture(Default::default(), cx),
            "highlight_output" => {
                self.highlight = d.highlight_output;
                crate::terminal_view::set_highlight(self.highlight);
                window.refresh();
            }
            "highlight_rich" => {
                self.highlight_rich = d.highlight_rich;
                crate::terminal_view::set_highlight_rich(self.highlight_rich);
                window.refresh();
            }
            "recent" => {
                self.recent.clear();
                self.recent_clusters.clear();
            }
            "home_recent" => self.home_recent = d.home_recent,
            "plus_opens" => {
                self.plus_opens = d.plus_opens;
                self.plus_session = d.plus_session;
            }
            "tab_width" => self.tab_width = d.tab_width,
            tray_view::SETTING => {
                self.tray.on = d.tray_icon;
                self.sync_tray(cx);
            }
            "tabs_side" => {
                self.tabs_side = d.tabs_side;
                self.tabs_width = d.tabs_width.map(f32::from);
            }
            "session_list" => self.session_list = d.session_list,
            "tab_title" => self.title_from = d.tab_title,
            "log_sessions" => self.log_settings.enabled = d.logging.enabled,
            "log_folder" | "log_template" => {
                let folder = id == "log_folder";
                let value = if folder {
                    d.logging.folder.clone()
                } else {
                    d.logging.template.clone()
                };
                if let Some((f, t)) = self.log_inputs.clone() {
                    let input = if folder { f } else { t };
                    input.update(cx, |i, cx| i.set_text(&value, cx));
                }
                if folder {
                    self.log_settings.folder = value;
                } else {
                    self.log_settings.template = value;
                }
            }
            "log_format" => self.log_settings.format = d.logging.format,
            "log_timestamps" => self.log_settings.timestamps = d.logging.timestamps,
            "log_rotate" => self.log_settings.rotate_mb = d.logging.rotate_mb,
            "log_if_exists" => self.log_settings.if_exists = d.logging.if_exists,
            "log_header" => self.log_settings.header = d.logging.header,
            "log_lock_input" => self.log_settings.lock_input = d.logging.lock_input,
            "show_ssh_config" => self.tree.show_ssh_config = d.show_ssh_config,
            "sidebar_right" => self.sidebar_right = d.sidebar_right,
            "files_left" => self.files_left = d.files_left,
            "own_title_bar" => self.own_title_bar = d.own_title_bar,
            "prod_socks_proxy" => self.prod_socks_proxy = d.prod_socks_proxy,
            "rlogin_rsh_allowed" => self.set_rlogin_rsh(d.rlogin_rsh_allowed),
            "lock_arrangement" => {
                if self.tree.locked != d.lock_arrangement {
                    self.toggle_tree_lock(cx);
                }
                return;
            }
            _ => return,
        }
        self.save_settings();
        cx.notify();
    }

    pub(super) fn settings_page(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        use super::settings_nav::{LIST_GAP, LIST_W, list_fits, nav_sections};
        let query = self.settings_query(cx);
        let policy = Policy::current();
        let wide = list_fits(self.main_width(window, cx));
        let mut page = div()
            .w(px(
                size::TOOL_PAGE + if wide { LIST_W + LIST_GAP } else { 0.0 }
            ))
            .max_w_full()
            .px_6()
            .pt_8()
            .pb_8()
            .flex()
            .flex_col()
            .gap_5()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_baseline()
                            .gap_x_3()
                            .child(
                                div()
                                    .text_size(px(20.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(c(color::TEXT))
                                    .child(page_text(TEXTS, tr!("Settings"))),
                            )
                            // People who look for OK or Apply (user remark 2026-12-25).
                            .child(
                                div()
                                    .id("settings-saved-caption")
                                    .debug_selector(|| "settings-saved-caption".into())
                                    .role(gpui::Role::Label)
                                    .aria_label(tr!("Changes are saved as you make them."))
                                    .text_color(c(color::TEXT_SECONDARY))
                                    .child(page_text(
                                        TEXTS,
                                        tr!("Changes are saved as you make them."),
                                    )),
                            ),
                    )
                    .child(div().text_color(c(color::TEXT_SECONDARY)).child(page_text(
                        TEXTS,
                        tr!("Saved on this computer in settings.toml. No account needed."),
                    ))),
            )
            .children(self.settings_search.clone().map(|s| {
                div()
                    .max_w(px(420.0))
                    .on_key_down(cx.listener(Self::settings_search_key))
                    .child(s)
            }));
        let searching = !query.trim().is_empty();
        let sections = nav_sections(&policy);
        // One section at a time; a search looks in all of them and names each, and none is selected meanwhile.
        let at = (!searching).then(|| self.settings_section(&sections));
        let shown = match at {
            Some(i) => sections[i..=i].to_vec(),
            None => sections_here(),
        };
        let mut body = div().flex().flex_col().gap_5();
        let mut any = false;
        for section in shown {
            let mut rows = section_rows(section, &policy);
            rows.retain(|d| matches(d, &query));
            if rows.is_empty() {
                continue;
            }
            any = true;
            let n = rows.len();
            let mut card = div()
                .rounded(px(size::R_LG))
                .bg(c(color::SURFACE))
                .border_1()
                .border_color(c(color::BORDER))
                .shadow(theme::elevation(1))
                .flex()
                .flex_col();
            let backups_row = section != POLICY && rows.iter().any(|d| d.id == "backups");
            let sync_row =
                section != POLICY && rows.iter().any(|d| d.id == crate::sync_disk::POLICY);
            let teams_row =
                section != POLICY && rows.iter().any(|d| d.id == crate::teams_disk::POLICY);
            let labels_row = section != POLICY && rows.iter().any(|d| d.id == "environment_labels");
            for (i, def) in rows.into_iter().enumerate() {
                let row = self.setting_row(def, i + 1 == n, searching, &policy, cx);
                card = card.child(self.settings_row_place(def.id, row));
            }
            body = body.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .debug_selector(move || format!("settings-title-{section}"))
                            .text_size(px(size::UI_TEXT))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c(color::TEXT))
                            .child(list_text(
                                TEXTS,
                                section_row(section),
                                section_title(section),
                            )),
                    )
                    .child(card)
                    .when(labels_row, |d| {
                        d.child(
                            div()
                                .pt_2()
                                .text_size(px(size::UI_TEXT))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(c(color::TEXT))
                                .child(select_text(
                                    super::env_labels_page::CARD,
                                    0,
                                    tr!(ctx = "settings", "Environment labels"),
                                )),
                        )
                        .child(self.env_labels_card(cx))
                    })
                    .when(backups_row, |d| {
                        d.child(self.backups_card(cx))
                            .when_some(self.removed_card(cx), |d, r| {
                                d.child(
                                    div()
                                        .pt_2()
                                        .text_size(px(size::UI_TEXT))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(c(color::TEXT))
                                        .child(tr!(ctx = "settings", "Recently deleted")),
                                )
                                .child(r)
                            })
                    })
                    .when(sync_row, |d| d.child(self.sync_card(cx)))
                    .when(teams_row, |d| d.child(self.teams_card(cx)))
                    .when(section == keys_page::SECTION && self.keys_shown(cx), |d| {
                        d.child(self.keys_card(cx))
                    }),
            );
        }
        if !any {
            body = body.child(
                div()
                    .pt_8()
                    .flex()
                    .justify_center()
                    .text_color(c(color::TEXT_SECONDARY))
                    .child(page_text(
                        TEXTS,
                        tr!("No setting matches “{query}”.", query = query.trim()),
                    )),
            );
        }
        page = if wide {
            page.child(
                div()
                    .flex()
                    .gap(px(LIST_GAP))
                    .child(self.settings_list(&sections, at, cx))
                    .child(body.flex_1().min_w_0()),
            )
        } else {
            page.child(self.settings_chips(&sections, at, cx))
                .child(body)
        };
        // BUG-110: the scroll position lives in `settings_scroll`, which also draws the page's scrollbar.
        self.settings_scroll.wrap(
            div()
                .id("settings-page")
                .size_full()
                .overflow_y_scroll()
                .bg(c(color::TERMINAL))
                .flex()
                .justify_center()
                // BUG-098: the page keeps its own height; stretched to the window's, it left nothing to scroll.
                .items_start()
                .text_size(px(size::UI_TEXT))
                .child(page),
        )
    }

    /// Issue #467. Turning it on is the "Allow" button's alone.
    fn set_prod_right_paste(&mut self, on: bool) {
        self.prod_right_paste = on;
        self.prod_right_paste_ask = None;
        apply_prod_right_paste(on);
    }

    /// The switch only asks (issue #467); the question goes away by itself, so no stray click answers it later.
    fn ask_prod_right_paste(&mut self, cx: &mut Context<Self>) {
        let asked = cx.background_executor().now();
        self.prod_right_paste_ask = Some(asked);
        cx.spawn(async move |ws, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_secs(30))
                .await;
            let _ = ws.update(cx, |ws, cx| {
                if ws.prod_right_paste_ask == Some(asked) {
                    ws.prod_right_paste_ask = None;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn setting_row(
        &self,
        def: &SettingDef,
        last: bool,
        searching: bool,
        policy: &Policy,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let id = def.id;
        let locked = policy.lock_of(id);
        let changed = self.setting_changed(id);
        let control: gpui::AnyElement = match id {
            "theme" => self.theme_segments(locked.is_none(), cx).into_any_element(),
            "ui_scale" => {
                let choice = myxterm_ui_scale::STEPS
                    .iter()
                    .position(|s| *s == self.ui_scale)
                    .unwrap_or(0);
                self.segments_live(
                    "set-ui-scale",
                    &UI_SCALE_LABELS,
                    choice,
                    locked.is_none(),
                    cx,
                    |ws, i, _, cx| {
                        let percent = myxterm_ui_scale::STEPS
                            .get(i)
                            .copied()
                            .unwrap_or(myxterm_ui_scale::DEFAULT_PERCENT);
                        ws.set_ui_scale(percent, cx);
                    },
                )
                .into_any_element()
            }
            "ui_language" => {
                let choices = crate::lang::choices_here();
                let labels: Vec<&'static str> = choices.iter().map(|c| c.label.as_str()).collect();
                let choice = choices
                    .iter()
                    .position(|c| c.code == self.ui_language)
                    .unwrap_or(0);
                self.segments_live(
                    "set-ui-language",
                    &labels,
                    choice,
                    locked.is_none(),
                    cx,
                    |ws, i, _, cx| {
                        if let Some(c) = crate::lang::choices_here().get(i) {
                            ws.choose_language(c.code, cx);
                        }
                    },
                )
                .into_any_element()
            }
            "command_bar_pinned" => self
                .switch(
                    "set-pin",
                    self.bar_pinned,
                    locked.is_none(),
                    cx,
                    |ws, w, cx| {
                        w.dispatch_action(Box::new(ToggleCommandBar), cx);
                        let _ = ws;
                    },
                )
                .into_any_element(),
            "own_title_bar" => self
                .switch(
                    "set-own-title-bar",
                    self.own_title_bar,
                    locked.is_none(),
                    cx,
                    |ws, _, cx| {
                        ws.own_title_bar = !ws.own_title_bar;
                        ws.save_settings();
                        cx.notify();
                    },
                )
                .into_any_element(),
            "command_bar_labels" => self
                .switch(
                    "set-labels",
                    self.bar_labels,
                    locked.is_none(),
                    cx,
                    |ws, w, cx| {
                        w.dispatch_action(Box::new(ToggleCommandBarLabels), cx);
                        let _ = ws;
                    },
                )
                .into_any_element(),
            "highlight_output" => {
                let switch = self.switch(
                    "set-highlight",
                    self.highlight,
                    locked.is_none(),
                    cx,
                    |ws, w, cx| {
                        ws.highlight = !ws.highlight;
                        crate::terminal_view::set_highlight(ws.highlight);
                        ws.save_settings();
                        w.refresh();
                        cx.notify();
                    },
                );
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        Self::button("own-highlighting", "", tr!("Your own words…"), false)
                            .debug_selector(|| "own-highlighting".into())
                            .on_click(
                                cx.listener(|ws, _, window, cx| ws.open_own_rules(window, cx)),
                            ),
                    )
                    .child(switch)
                    .into_any_element()
            }
            "highlight_rich" => self
                .switch(
                    "set-highlight-rich",
                    self.highlight_rich,
                    locked.is_none() && self.highlight,
                    cx,
                    |ws, w, cx| {
                        ws.highlight_rich = !ws.highlight_rich;
                        crate::terminal_view::set_highlight_rich(ws.highlight_rich);
                        ws.save_settings();
                        w.refresh();
                        cx.notify();
                    },
                )
                .into_any_element(),
            "agents_enabled" => {
                let switch = self
                    .switch(
                        "set-agents-enabled",
                        self.agents_enabled,
                        locked.is_none() && (self.agents_enabled || agents_switch_works(self.demo)),
                        cx,
                        |ws, _, cx| {
                            ws.agents_enabled = !ws.agents_enabled;
                            ws.save_settings();
                            #[cfg(feature = "agents")]
                            ws.agents_switch_changed(cx);
                            cx.notify();
                        },
                    )
                    .into_any_element();
                // Why the switch is on but nothing is served (the ERROR / OTHER WINDOW / STOPPED plates point here).
                #[cfg(feature = "agents")]
                let why: Option<String> = self.agents_not_serving_text();
                #[cfg(not(feature = "agents"))]
                let why: Option<String> = None;
                div()
                    .flex()
                    .flex_col()
                    .items_end()
                    .gap_1()
                    .child(switch)
                    .children(why.filter(|_| self.agents_enabled).map(|w| {
                        div()
                            .debug_selector(|| "agents-not-serving".into())
                            .max_w(px(360.0))
                            .text_size(px(size::UI_SECONDARY))
                            .text_color(c(color::WARN))
                            .child(setting_value(id, w))
                    }))
                    .into_any_element()
            }
            "copy_on_select" => self
                .switch(
                    "set-copy-on-select",
                    self.copy_on_select,
                    locked.is_none(),
                    cx,
                    |ws, _, cx| {
                        ws.copy_on_select = !ws.copy_on_select;
                        crate::terminal_view::set_copy_on_select(ws.copy_on_select);
                        ws.save_settings();
                        cx.notify();
                    },
                )
                .into_any_element(),
            "primary_selection" => self
                .switch(
                    "set-primary-selection",
                    self.primary_selection,
                    locked.is_none(),
                    cx,
                    |ws, _, cx| {
                        ws.primary_selection = !ws.primary_selection;
                        crate::terminal_view::set_primary_selection(ws.primary_selection);
                        ws.save_settings();
                        cx.notify();
                    },
                )
                .into_any_element(),
            "text_pointer" => self
                .switch(
                    "set-text-pointer",
                    self.text_pointer,
                    locked.is_none(),
                    cx,
                    |ws, _, cx| {
                        ws.text_pointer = !ws.text_pointer;
                        crate::terminal_view::set_text_pointer(ws.text_pointer);
                        ws.save_settings();
                        cx.notify();
                    },
                )
                .into_any_element(),
            "long_lines" => self
                .switch(
                    "set-long-lines",
                    self.long_lines,
                    locked.is_none(),
                    cx,
                    |ws, _, cx| {
                        ws.long_lines = !ws.long_lines;
                        crate::terminal_view::long_lines::set_default(ws.long_lines);
                        ws.save_settings();
                        cx.refresh_windows();
                        cx.notify();
                    },
                )
                .into_any_element(),
            "ctrl_c_copies" => self
                .switch(
                    "set-ctrl-c-copies",
                    self.ctrl_c_copies,
                    locked.is_none(),
                    cx,
                    |ws, _, cx| {
                        ws.ctrl_c_copies = !ws.ctrl_c_copies;
                        crate::terminal_view::set_ctrl_c_copies(ws.ctrl_c_copies);
                        ws.save_settings();
                        cx.notify();
                    },
                )
                .into_any_element(),
            "ctrl_v_pastes" => self
                .switch(
                    "set-ctrl-v-pastes",
                    self.ctrl_v_pastes,
                    locked.is_none(),
                    cx,
                    |ws, _, cx| {
                        ws.ctrl_v_pastes = !ws.ctrl_v_pastes;
                        crate::terminal_view::set_ctrl_v_pastes(ws.ctrl_v_pastes);
                        ws.save_settings();
                        cx.notify();
                    },
                )
                .into_any_element(),
            "ctrl_page_tabs" => self
                .switch(
                    "set-ctrl-page-tabs",
                    self.ctrl_page_tabs,
                    locked.is_none(),
                    cx,
                    |ws, w, cx| {
                        ws.ctrl_page_tabs = !ws.ctrl_page_tabs;
                        crate::terminal_view::set_ctrl_page_tabs(ws.ctrl_page_tabs);
                        ws.save_settings();
                        w.refresh();
                        cx.notify();
                    },
                )
                .into_any_element(),
            "shift_arrows" => self
                .switch(
                    "set-shift-arrows",
                    self.shift_arrows,
                    locked.is_none(),
                    cx,
                    |ws, _, cx| ws.set_shift_arrows(!ws.shift_arrows, cx),
                )
                .into_any_element(),
            "alt_digit_tabs" => self
                .switch(
                    "set-alt-digit-tabs",
                    self.alt_digit_tabs,
                    locked.is_none(),
                    cx,
                    |ws, w, cx| {
                        ws.alt_digit_tabs = !ws.alt_digit_tabs;
                        crate::terminal_view::set_alt_digit_tabs(ws.alt_digit_tabs);
                        ws.save_settings();
                        w.refresh();
                        cx.notify();
                    },
                )
                .into_any_element(),
            "confirm_close" => self
                .switch(
                    "set-confirm-close",
                    self.confirm_close,
                    locked.is_none(),
                    cx,
                    |ws, _, cx| {
                        ws.confirm_close = !ws.confirm_close;
                        ws.save_settings();
                        cx.notify();
                    },
                )
                .into_any_element(),
            "close_on_exit" => self
                .switch(
                    "set-close-on-exit",
                    self.close_on_exit,
                    locked.is_none(),
                    cx,
                    |ws, _, cx| {
                        ws.close_on_exit = !ws.close_on_exit;
                        ws.save_settings();
                        cx.notify();
                    },
                )
                .into_any_element(),
            "click_goes_to_tab" => self
                .switch(
                    "set-click-goes-to-tab",
                    self.click_goes_to_tab,
                    locked.is_none(),
                    cx,
                    |ws, _, cx| {
                        ws.click_goes_to_tab = !ws.click_goes_to_tab;
                        ws.save_settings();
                        cx.notify();
                    },
                )
                .into_any_element(),
            SUGGESTIONS => self
                .segments_live(
                    "set-suggestions",
                    &suggestion_labels(),
                    crate::app_settings::CommandSuggestions::ALL
                        .iter()
                        .position(|m| *m == self.suggestions)
                        .unwrap_or(0),
                    locked.is_none(),
                    cx,
                    |ws, i, window, cx| {
                        ws.suggestions = crate::app_settings::CommandSuggestions::ALL
                            .get(i)
                            .copied()
                            .unwrap_or_default();
                        ws.sync_suggestions(cx);
                        ws.save_settings();
                        window.refresh();
                    },
                )
                .into_any_element(),
            "mouse_paste" => self
                .segments(
                    "set-mouse-paste",
                    &mouse_paste_labels(),
                    crate::app_settings::MousePaste::ALL
                        .iter()
                        .position(|c| *c == self.mouse_paste)
                        .unwrap_or(0),
                    locked.is_none(),
                    cx,
                    |ws, i| {
                        ws.mouse_paste = crate::app_settings::MousePaste::ALL
                            .get(i)
                            .copied()
                            .unwrap_or_default();
                        crate::terminal_view::set_mouse_paste(ws.mouse_paste);
                    },
                )
                .into_any_element(),
            "prod_right_paste" if self.prod_right_paste_ask.is_some() && locked.is_none() => div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .text_color(c(color::WARN))
                        .child(tr!(safety, "Let a right click type into production?")),
                )
                .child(
                    Self::button_kind(
                        "prod-right-paste-allow",
                        "check",
                        tr!(button, ctx = "settings", "Allow"),
                        ButtonKind::Ghost,
                    )
                    .debug_selector(|| "prod-right-paste-allow".into())
                    .on_click(cx.listener(
                        |ws, ev: &gpui::ClickEvent, window, cx| {
                            let now = cx.background_executor().now();
                            let settled = ws.prod_right_paste_ask.is_some_and(|t| {
                                now.duration_since(t) >= std::time::Duration::from_millis(500)
                            });
                            if ev.click_count() > 1 || !settled {
                                return; // still the gesture that opened the question
                            }
                            ws.set_prod_right_paste(true);
                            ws.save_settings();
                            window.focus(&ws.prod_right_paste_focus, cx);
                            cx.notify();
                        },
                    )),
                )
                // Last, where the switch was: a double click on the switch cancels.
                .child(
                    Self::button_kind(
                        "prod-right-paste-cancel",
                        "close",
                        tr!(button, ctx = "settings", "Cancel"),
                        ButtonKind::Ghost,
                    )
                    .track_focus(&self.prod_right_paste_focus)
                    .debug_selector(|| "prod-right-paste-cancel".into())
                    .on_click(cx.listener(|ws, _, _, cx| {
                        ws.prod_right_paste_ask = None;
                        cx.notify();
                    })),
                )
                .into_any_element(),
            "prod_right_paste" => self
                .switch(
                    "set-prod-right-paste",
                    crate::admin::prod_right_paste_allowed(self.prod_right_paste, locked.is_some()),
                    locked.is_none(),
                    cx,
                    |ws, window, cx| {
                        window.focus(&ws.prod_right_paste_focus, cx);
                        if ws.prod_right_paste {
                            ws.set_prod_right_paste(false);
                            ws.save_settings();
                        } else {
                            // Only "Allow" turns it on (issue #467).
                            ws.ask_prod_right_paste(cx);
                        }
                        cx.notify();
                    },
                )
                .track_focus(&self.prod_right_paste_focus)
                .into_any_element(),
            "files_auto_open" => self
                .switch(
                    "set-files",
                    self.files_auto,
                    locked.is_none(),
                    cx,
                    |ws, _, cx| ws.set_files_auto(!ws.files_auto, cx),
                )
                .into_any_element(),
            "option_as_meta" => {
                use crate::app_settings::OptionAsMeta as O;
                // Left and Right only where the sides can be told apart (macOS); elsewhere Off or On (both Alts).
                if crate::platform::IS_MAC {
                    let at = [O::Off, O::Left, O::Right, O::Both]
                        .iter()
                        .position(|o| *o == self.option_as_meta)
                        .unwrap_or(0);
                    self.segments(
                        "set-option-meta",
                        &[
                            tr!(ctx = "setting value", "Off"),
                            tr!("Left"),
                            tr!("Right"),
                            tr!("Both"),
                        ],
                        at,
                        locked.is_none(),
                        cx,
                        |ws, i| {
                            ws.option_as_meta = [O::Off, O::Left, O::Right, O::Both][i.min(3)];
                            crate::terminal_view::set_option_as_meta(ws.option_as_meta);
                        },
                    )
                    .into_any_element()
                } else {
                    self.segments(
                        "set-option-meta",
                        &[tr!(ctx = "setting value", "Off"), tr!("On")],
                        usize::from(self.option_as_meta != O::Off),
                        locked.is_none(),
                        cx,
                        |ws, i| {
                            ws.option_as_meta = if i == 1 { O::Both } else { O::Off };
                            crate::terminal_view::set_option_as_meta(ws.option_as_meta);
                        },
                    )
                    .into_any_element()
                }
            }
            "rdp_client" => self
                .segments(
                    "set-rdp-client",
                    &[
                        tr!(ctx = "remote desktop client", "Built-in"),
                        tr!(ctx = "remote desktop client", "System app"),
                    ],
                    usize::from(self.rdp_client == crate::app_settings::RdpClient::System),
                    locked.is_none(),
                    cx,
                    |ws, i| {
                        ws.rdp_client = if i == 1 {
                            crate::app_settings::RdpClient::System
                        } else {
                            crate::app_settings::RdpClient::Builtin
                        };
                    },
                )
                .into_any_element(),
            // Built-in is offered only where the engine is installed (VNC-UI-R4 M7); without it the segment says
            // why (review VNC-VIEW-R1 wording).
            "vnc_client" => {
                let row = vnc_client_row(
                    self.vnc_client,
                    myxterm_vnc::engine_path().is_some(),
                    locked.is_none(),
                );
                self.segments(
                    "set-vnc-client",
                    &row.labels,
                    row.selected,
                    row.enabled,
                    cx,
                    |ws, i| {
                        ws.vnc_client = if i == 0 {
                            crate::app_settings::VncClient::Builtin
                        } else {
                            crate::app_settings::VncClient::System
                        };
                    },
                )
                .into_any_element()
            }
            "rdp_win_key" => self
                .segments(
                    "set-rdp-win-key",
                    &rdp_system_keys_labels(),
                    crate::app_settings::RdpSystemKeys::ALL
                        .iter()
                        .position(|c| *c == self.rdp_system_keys)
                        .unwrap_or(0),
                    locked.is_none(),
                    cx,
                    |ws, i| {
                        ws.rdp_system_keys = crate::app_settings::RdpSystemKeys::ALL
                            .get(i)
                            .copied()
                            .unwrap_or_default();
                        crate::rdp_view::set_system_keys(ws.rdp_system_keys);
                    },
                )
                .into_any_element(),
            "rdp_remember" => self
                .switch(
                    "set-rdp-remember",
                    self.rdp_remember,
                    locked.is_none(),
                    cx,
                    |ws, _, cx| {
                        ws.rdp_remember = !ws.rdp_remember;
                        crate::rdp_view::set_remember(ws.rdp_remember);
                        ws.save_settings();
                        cx.notify();
                    },
                )
                .into_any_element(),
            "rdp_sharp" => self
                .segments(
                    "set-rdp-sharp",
                    &rdp_sharp_labels(),
                    crate::app_settings::RdpSharp::ALL
                        .iter()
                        .position(|c| *c == self.rdp_sharp)
                        .unwrap_or(0),
                    locked.is_none(),
                    cx,
                    |ws, i| {
                        ws.rdp_sharp = crate::app_settings::RdpSharp::ALL
                            .get(i)
                            .copied()
                            .unwrap_or_default();
                        crate::rdp_view::set_sharp(ws.rdp_sharp);
                    },
                )
                .into_any_element(),
            "rdp_clipboard" => self
                .switch(
                    "set-rdp-clipboard",
                    self.rdp_clipboard,
                    locked.is_none(),
                    cx,
                    |ws, _, cx| {
                        ws.rdp_clipboard = !ws.rdp_clipboard;
                        crate::rdp_view::set_clipboard_allowed(ws.rdp_clipboard);
                        ws.save_settings();
                        cx.notify();
                    },
                )
                .into_any_element(),
            tray_view::SETTING => self.tray_control(locked.is_none(), cx),
            "tabs_side" => self
                .switch(
                    "set-tabs-side",
                    self.tabs_side,
                    locked.is_none(),
                    cx,
                    |ws, _, cx| ws.set_tabs_side(!ws.tabs_side, cx),
                )
                .into_any_element(),
            "restore_last_session" => self
                .switch(
                    "set-restore-last",
                    self.restore_last,
                    locked.is_none(),
                    cx,
                    |ws, _, cx| {
                        let on = !ws.restore_last;
                        ws.set_restore_last(on);
                        ws.tabs_changed(cx);
                        ws.save_settings();
                        cx.notify();
                    },
                )
                .into_any_element(),
            "connect_restored" => self
                .switch(
                    "set-connect-restored",
                    self.connect_restored,
                    locked.is_none(),
                    cx,
                    |ws, _, cx| {
                        ws.connect_restored = !ws.connect_restored;
                        ws.save_settings();
                        cx.notify();
                    },
                )
                .into_any_element(),
            tab_history::SETTING => self.tab_history_control(locked.is_none(), cx),
            drop_terminal::SETTING => self.drop_control(locked.is_none(), cx),
            "bell" => {
                use myxterm_sessions::terminal::BellMode;
                self.segments_live(
                    "set-bell",
                    &bell_labels(),
                    (BellMode::ALL.iter())
                        .position(|m| *m == self.bell)
                        .unwrap_or(1),
                    locked.is_none(),
                    cx,
                    |ws, i, _, cx| {
                        ws.set_bell(BellMode::ALL.get(i).copied().unwrap_or_default(), cx);
                        ws.save_settings();
                        cx.notify();
                    },
                )
                .into_any_element()
            }
            "alert_mark" => self
                .switch(
                    "set-alert-mark",
                    self.alert_mark,
                    locked.is_none(),
                    cx,
                    |ws, _, cx| {
                        ws.alert_mark = !ws.alert_mark;
                        ws.alert_mark_changed();
                        ws.save_settings();
                        cx.notify();
                    },
                )
                .into_any_element(),
            "alert_after" => {
                use pane_alerts::LONG_CHOICES;
                // Another number (a hand-edited file) works too; then no choice is marked.
                let choice = LONG_CHOICES
                    .iter()
                    .position(|n| *n == self.alert_after)
                    .unwrap_or(LONG_CHOICES.len());
                let labels = (LONG_CHOICES.iter())
                    .map(|s| tr!(ctx = "duration", "{s} s", s = s).into())
                    .collect();
                self.segments_of(
                    "set-alert-after",
                    labels,
                    choice,
                    locked.is_none() && self.alert_mark,
                    cx,
                    |ws, i| ws.alert_after = LONG_CHOICES.get(i).copied().unwrap_or(10),
                )
                .into_any_element()
            }
            "alert_notify" => self.alert_notify_control(locked.is_none(), cx),
            "new_session_login" => self.new_login_control(locked.is_none(), cx),
            "ask_quick_user" => self
                .switch(
                    "set-ask-quick-user",
                    self.ask_quick_user,
                    locked.is_none(),
                    cx,
                    |ws, _, cx| {
                        ws.ask_quick_user = !ws.ask_quick_user;
                        ws.save_settings();
                        cx.notify();
                    },
                )
                .into_any_element(),
            "auto_reconnect" => self
                .switch(
                    "set-auto-reconnect",
                    self.auto_reconnect,
                    locked.is_none(),
                    cx,
                    |ws, _, cx| {
                        ws.auto_reconnect = !ws.auto_reconnect;
                        ws.save_settings();
                        cx.notify();
                    },
                )
                .into_any_element(),
            crate::host_key_rule::SETTING => self
                .switch(
                    "set-always-type-fingerprint",
                    crate::host_key_rule::always_types(
                        self.always_type_fingerprint,
                        locked.is_some(),
                    ),
                    locked.is_none(),
                    cx,
                    |ws, _, cx| {
                        ws.always_type_fingerprint = !ws.always_type_fingerprint;
                        ws.sync_host_key_rule(cx);
                        ws.save_settings();
                        cx.notify();
                    },
                )
                .into_any_element(),
            app_lock::SETTING => self.lock_control(locked.is_none(), cx),
            crate::offline::SETTING => self
                .switch(
                    "set-offline",
                    crate::offline::on(),
                    locked.is_none(),
                    cx,
                    |ws, _, cx| {
                        ws.offline = !ws.offline;
                        crate::offline::apply(ws.offline);
                        if ws.offline {
                            // A check or download under way ends too.
                            (ws.upd.cancel).store(true, std::sync::atomic::Ordering::SeqCst);
                        }
                        ws.save_settings();
                        cx.notify();
                    },
                )
                .into_any_element(),
            status_monitor::SETTING => self
                .switch(
                    "set-monitor-bar",
                    self.monitor_bar,
                    locked.is_none(),
                    cx,
                    |ws, _, cx| ws.toggle_monitor_bar(cx),
                )
                .into_any_element(),
            snippet_bar::SETTING => self
                .switch(
                    "set-snippet-bar",
                    self.snippet_bar.on,
                    locked.is_none(),
                    cx,
                    |ws, _, cx| ws.toggle_snippet_bar(cx),
                )
                .into_any_element(),
            snippet_bar::AT_PROMPT => self
                .switch(
                    "set-snippet-enter-prompt",
                    snippet_bar::only_at_prompt(),
                    locked.is_none(),
                    cx,
                    |ws, _, cx| ws.set_enter_at_prompt(!ws.enter_at_prompt(), cx),
                )
                .into_any_element(),
            sidebar_monitor::SETTING => self
                .switch(
                    "set-monitor-prod",
                    sidebar_monitor::prod_allowed(self.monitor_prod, locked.is_some()),
                    locked.is_none(),
                    cx,
                    |ws, _, cx| {
                        ws.monitor_prod = !ws.monitor_prod;
                        ws.save_settings();
                        cx.notify();
                    },
                )
                .into_any_element(),
            "open_many_cold" => self
                .switch(
                    "set-open-cold",
                    self.open_many_cold,
                    locked.is_none(),
                    cx,
                    |ws, _, cx| {
                        ws.open_many_cold = !ws.open_many_cold;
                        ws.save_settings();
                        cx.notify();
                    },
                )
                .into_any_element(),
            "show_ssh_config" => self
                .switch(
                    "set-ssh-config",
                    self.tree.show_ssh_config,
                    locked.is_none(),
                    cx,
                    |ws, _, cx| ws.toggle_ssh_config(cx),
                )
                .into_any_element(),
            "sidebar_right" => self
                .segments(
                    "set-sidebar-side",
                    &[
                        tr!(ctx = "sidebar position", "Left"),
                        tr!(ctx = "sidebar position", "Right"),
                    ],
                    usize::from(self.sidebar_right),
                    locked.is_none(),
                    cx,
                    |ws, i| ws.sidebar_right = i == 1,
                )
                .into_any_element(),
            "files_left" => self
                .segments(
                    "set-files-side",
                    &[
                        tr!(ctx = "sidebar position", "Left"),
                        tr!(ctx = "sidebar position", "Right"),
                    ],
                    usize::from(!self.files_left),
                    locked.is_none(),
                    cx,
                    |ws, i| ws.files_left = i == 0,
                )
                .into_any_element(),
            "prod_socks_proxy" => self
                .segments(
                    "set-prod-socks",
                    &prod_socks_labels(),
                    usize::from(!self.prod_socks_proxy),
                    locked.is_none(),
                    cx,
                    |ws, i| ws.prod_socks_proxy = i == 0,
                )
                .into_any_element(),
            "rlogin_rsh_allowed" => self
                .switch(
                    "set-rlogin-rsh",
                    self.rlogin_rsh,
                    locked.is_none(),
                    cx,
                    |ws, _, cx| {
                        ws.set_rlogin_rsh(!ws.rlogin_rsh);
                        ws.save_settings();
                        cx.notify();
                    },
                )
                .into_any_element(),
            "lock_arrangement" => self
                .switch(
                    "set-tree-lock",
                    self.tree.locked,
                    locked.is_none(),
                    cx,
                    |ws, _, cx| ws.toggle_tree_lock(cx),
                )
                .into_any_element(),
            "plus_opens" => self
                .plus_opens_control(locked.is_none(), cx)
                .into_any_element(),
            "vnc_viewer" => self.vnc_viewer_control(locked.is_none(), cx),
            "session_list" => {
                use crate::app_settings::SessionList;
                let choice = SessionList::ALL
                    .iter()
                    .position(|l| *l == self.session_list)
                    .unwrap_or(0);
                self.segments(
                    "set-session-list",
                    &session_list_labels(),
                    choice,
                    locked.is_none(),
                    cx,
                    |ws, i| {
                        ws.session_list = SessionList::ALL.get(i).copied().unwrap_or_default();
                    },
                )
                .into_any_element()
            }
            "tab_width" => {
                use crate::app_settings::TabWidth;
                let choice = TabWidth::ALL
                    .iter()
                    .position(|w| *w == self.tab_width)
                    .unwrap_or(1);
                self.segments(
                    "set-tab-width",
                    &tab_width_labels(),
                    choice,
                    locked.is_none(),
                    cx,
                    |ws, i| ws.tab_width = TabWidth::ALL.get(i).copied().unwrap_or_default(),
                )
                .into_any_element()
            }
            "tab_title" => {
                use myxterm_sessions::terminal::TabTitle;
                let choice = (TabTitle::ALL.iter())
                    .position(|t| *t == self.title_from)
                    .unwrap_or(0);
                self.segments(
                    "set-tab-title",
                    &tab_title_labels(),
                    choice,
                    locked.is_none(),
                    cx,
                    |ws, i| ws.title_from = TabTitle::ALL.get(i).copied().unwrap_or_default(),
                )
                .into_any_element()
            }
            "home_recent" => {
                use crate::app_settings::HOME_RECENT;
                // Another number (a hand-edited file) works too; then no choice is marked.
                let choice = HOME_RECENT
                    .iter()
                    .position(|n| *n == self.home_recent)
                    .unwrap_or(HOME_RECENT.len());
                self.segments(
                    "set-home-recent",
                    &[tr!(ctx = "number of recent hosts", "None"), "4", "8", "16"],
                    choice,
                    locked.is_none(),
                    cx,
                    |ws, i| ws.home_recent = HOME_RECENT.get(i).copied().unwrap_or(8),
                )
                .into_any_element()
            }
            "recent" => div()
                .text_color(c(color::TEXT_SECONDARY))
                .child(setting_value(id, tr!(
                        "{n} saved",
                        n = self.recent.len() + self.recent_clusters.len()
                    )))
                .into_any_element(),
            "log_sessions" => self
                .switch(
                    "set-log",
                    self.log_settings.enabled,
                    locked.is_none(),
                    cx,
                    |ws, _, cx| {
                        ws.log_settings.enabled = !ws.log_settings.enabled;
                        ws.save_settings();
                        cx.notify();
                    },
                )
                .into_any_element(),
            "log_lock_input" => self
                .switch(
                    "set-log-lock",
                    self.log_settings.lock_input,
                    locked.is_none(),
                    cx,
                    |ws, _, cx| {
                        ws.log_settings.lock_input = !ws.log_settings.lock_input;
                        ws.save_settings();
                        cx.notify();
                    },
                )
                .into_any_element(),
            "files_edit_with" => self.edit_with_control(cx),
            "files_own_editor" => self
                .segments(
                    "set-own-editor",
                    &[
                        tr!(ctx = "f4 opens files in", "A tab"),
                        tr!(ctx = "f4 opens files in", "My editor"),
                    ],
                    usize::from(crate::edit_copy::own_editor()),
                    locked.is_none(),
                    cx,
                    |_, i| crate::edit_copy::set_own_editor(i == 1),
                )
                .into_any_element(),
            "editor_drafts" => self.drafts_control(locked.is_none(), cx),
            "download_folder" => self.download_folder_control(locked.is_none(), cx),
            "download_dates" => self
                .switch(
                    "set-download-dates",
                    crate::downloads::keep_dates(),
                    locked.is_none(),
                    cx,
                    |ws, _, cx| {
                        crate::downloads::set_keep_dates(!crate::downloads::keep_dates());
                        ws.save_settings();
                        cx.notify();
                    },
                )
                .into_any_element(),
            "files_one_stream" => self
                .switch(
                    "set-one-stream",
                    crate::downloads::one_stream(),
                    locked.is_none(),
                    cx,
                    |ws, _, cx| {
                        crate::downloads::set_one_stream(!crate::downloads::one_stream());
                        ws.save_settings();
                        cx.notify();
                    },
                )
                .debug_selector(|| "set-one-stream".into())
                .into_any_element(),
            "files_click_shows" => self
                .segments(
                    "set-files-click",
                    &[
                        tr!(ctx = "double-click on a file", "Download"),
                        tr!(ctx = "double-click on a file", "Preview"),
                    ],
                    usize::from(crate::downloads::click_shows()),
                    locked.is_none(),
                    cx,
                    |_, i| crate::downloads::set_click_shows(i == 1),
                )
                .into_any_element(),
            "download_ask" => self
                .switch(
                    "set-download-ask",
                    crate::downloads::ask(),
                    locked.is_none(),
                    cx,
                    |ws, _, cx| {
                        crate::downloads::set_ask(!crate::downloads::ask());
                        ws.save_settings();
                        cx.notify();
                    },
                )
                .into_any_element(),
            "log_folder" | "log_template" => {
                let input = self.log_inputs.as_ref().map(|(f, t)| {
                    if id == "log_folder" {
                        f.clone()
                    } else {
                        t.clone()
                    }
                });
                let error = match (id, &input) {
                    ("log_template", Some(t)) => myxterm_sessionlog::validate(&t.read(cx).text())
                        .err()
                        .map(|e| e.to_string()),
                    ("log_folder", _) => self.log_settings.root().err(),
                    _ => None,
                };
                div()
                    .w(px(300.0))
                    .max_w_full()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .children(input)
                    .when_some(error, |d, e| {
                        d.child(
                            div()
                                .text_size(px(size::UI_SECONDARY))
                                .text_color(c(color::ERROR))
                                .child(setting_value(id, e)),
                        )
                    })
                    .into_any_element()
            }
            "log_format" => self
                .segments(
                    "set-log-format",
                    &[tr!("Plain"), tr!("Raw")],
                    usize::from(self.log_settings.format == LogFormat::Raw),
                    locked.is_none(),
                    cx,
                    |ws, i| {
                        ws.log_settings.format = if i == 1 {
                            LogFormat::Raw
                        } else {
                            LogFormat::Plain
                        };
                    },
                )
                .into_any_element(),
            "log_timestamps" => self
                .segments(
                    "set-log-time",
                    &[
                        tr!(ctx = "setting value", "Off"),
                        tr!(ctx = "log timestamps", "Local"),
                        "UTC",
                    ],
                    match self.log_settings.timestamps {
                        LogStamps::Off => 0,
                        LogStamps::Local => 1,
                        LogStamps::Utc => 2,
                    },
                    locked.is_none(),
                    cx,
                    |ws, i| {
                        ws.log_settings.timestamps = match i {
                            1 => LogStamps::Local,
                            2 => LogStamps::Utc,
                            _ => LogStamps::Off,
                        };
                    },
                )
                .into_any_element(),
            "log_if_exists" => self
                .segments(
                    "set-log-exists",
                    &[tr!("New file"), tr!(ctx = "log if exists", "Append")],
                    usize::from(
                        self.log_settings.if_exists == myxterm_sessions::LogIfExists::Append,
                    ),
                    locked.is_none(),
                    cx,
                    |ws, i| {
                        ws.log_settings.if_exists = if i == 1 {
                            myxterm_sessions::LogIfExists::Append
                        } else {
                            myxterm_sessions::LogIfExists::New
                        };
                    },
                )
                .into_any_element(),
            "log_header" => self
                .switch(
                    "set-log-header",
                    self.log_settings.header,
                    locked.is_none(),
                    cx,
                    |ws, _, cx| {
                        ws.log_settings.header = !ws.log_settings.header;
                        ws.save_settings();
                        cx.notify();
                    },
                )
                .into_any_element(),
            "log_rotate" => self
                .segments(
                    "set-log-rotate",
                    &[
                        tr!(ctx = "log rotation", "Never"),
                        "10 MB",
                        "100 MB",
                        "1 GB",
                    ],
                    LOG_ROTATE_MB
                        .iter()
                        .position(|m| *m == self.log_settings.rotate_mb)
                        .unwrap_or(0),
                    locked.is_none(),
                    cx,
                    |ws, i| {
                        ws.log_settings.rotate_mb = LOG_ROTATE_MB[i.min(LOG_ROTATE_MB.len() - 1)]
                    },
                )
                .into_any_element(),
            "data_location" => div()
                .w(px(300.0))
                .max_w_full()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .items_center()
                        .text_color(c(color::TEXT))
                        .child(setting_value(id, crate::about::install_kind_label())),
                )
                .child(
                    div()
                        .font_family(theme::MONO_FONT)
                        .text_size(px(size::UI_SECONDARY))
                        .text_color(c(color::TEXT_SECONDARY))
                        .child(setting_value(id, crate::about::data_location())),
                )
                .when(crate::edition::STORE, |d| {
                    d.child(
                        div()
                            .text_size(px(size::UI_SECONDARY))
                            .text_color(c(color::TEXT_SECONDARY))
                            .child(page_text(TEXTS, crate::edition::about())),
                    )
                    .child(
                        Self::button("set-edition", "", tr!("About this edition"), false).on_click(
                            cx.listener(|ws, _, window, cx| ws.open_edition(None, window, cx)),
                        ),
                    )
                    .child(
                        Self::button("set-privacy", "", crate::edition::privacy(), false)
                            .debug_selector(|| "set-privacy".into())
                            .on_click(cx.listener(|_, _, _, cx| {
                                crate::offline::open_own(crate::edition::PRIVACY, cx)
                            })),
                    )
                    .child(
                        div()
                            .text_size(px(size::UI_SECONDARY))
                            .text_color(c(color::TEXT_SECONDARY))
                            .child(page_text(TEXTS, crate::edition::moving())),
                    )
                    .child(
                        Self::button(
                            "set-bring-hosts",
                            "",
                            tr!(button, "Add SSH server keys from a file…"),
                            false,
                        )
                        .on_click(cx.listener(|ws, _, _, cx| ws.bring_known_hosts(cx))),
                    )
                    .when(crate::grants::count() > 0, |d| {
                        d.child(
                            div()
                                .text_size(px(size::UI_SECONDARY))
                                .text_color(c(color::TEXT_SECONDARY))
                                .child(page_text(TEXTS, trn!(
                                    n = crate::grants::count(),
                                    one = "{n} file or folder you chose is remembered. If you forget it, MyXterm asks again after the next start.",
                                    other = "{n} files and folders you chose are remembered. If you forget them, MyXterm asks again after the next start."
                                ))),
                        )
                        .child(
                            Self::button(
                                "set-forget-folders",
                                "",
                                tr!(button, ctx = "folders the user chose", "Forget them"),
                                false,
                            )
                            .on_click(cx.listener(|_, _, _, cx| {
                                crate::grants::forget_all();
                                cx.notify();
                            })),
                        )
                    })
                })
                .when_some(myxterm_paths::layout().read_only(), |d, why| {
                    d.child(
                        div()
                            .text_size(px(size::UI_SECONDARY))
                            .text_color(c(color::WARN))
                            .child(setting_value(id, why.to_string())),
                    )
                })
                .when_some(myxterm_paths::layout().portable_note(), |d, note| {
                    d.child(
                        div()
                            .text_size(px(size::UI_SECONDARY))
                            .text_color(c(crate::about::portable_note_color()))
                            .child(setting_value(id, note.to_string())),
                    )
                })
                .into_any_element(),
            "saved_passwords" => div()
                .w(px(300.0))
                .max_w_full()
                .text_size(px(size::UI_SECONDARY))
                .when(myxterm_paths::is_portable(), |d| {
                    d.text_color(c(color::WARN))
                        .child(setting_value(id, crate::about::portable_passwords()))
                })
                .when(!myxterm_paths::is_portable(), |d| {
                    d.text_color(c(color::TEXT_SECONDARY)).child(setting_value(
                        id,
                        crate::credentials_view::store_name_title(),
                    ))
                })
                .into_any_element(),
            "updates" => div()
                .flex()
                .items_center()
                .gap_3()
                .child(
                    div()
                        .text_color(c(color::TEXT_SECONDARY))
                        .child(setting_value(
                            id,
                            match self.upd.consent() {
                                myxterm_update::schedule::Consent::Undecided => {
                                    tr!("Not chosen").to_string()
                                }
                                myxterm_update::schedule::Consent::Off => {
                                    tr!(ctx = "setting value", "Off").to_string()
                                }
                                myxterm_update::schedule::Consent::On
                                    if self.upd.on_by_default() =>
                                {
                                    tr!(
                                        "{frequency} (default)",
                                        frequency = crate::workspace::update_view::frequency_label(
                                            self.upd.state.frequency
                                        )
                                    )
                                }
                                myxterm_update::schedule::Consent::On => {
                                    crate::workspace::update_view::frequency_label(
                                        self.upd.state.frequency,
                                    )
                                    .to_string()
                                }
                            },
                        )),
                )
                .child(
                    Self::button_kind(
                        "set-updates",
                        "",
                        tr!("Open Updates"),
                        ButtonKind::Secondary,
                    )
                    .on_click(cx.listener(|ws, _, window, cx| ws.open_updates(window, cx))),
                )
                .into_any_element(),
            keys_page::SETTING => self.keys_control(cx),
            "environment_labels" => div()
                .text_color(c(color::TEXT_SECONDARY))
                .child(setting_value(
                    id,
                    match myxterm_sessions::env_labels::installed().labels().len() {
                        0 => tr!("None of your own").to_string(),
                        n => trn!(n = n, one = "{n} label", other = "{n} labels"),
                    },
                ))
                .into_any_element(),
            "backups" => div()
                .text_color(c(color::TEXT_SECONDARY))
                .child(self.backups_status())
                .into_any_element(),
            crate::sync_disk::POLICY => div()
                .text_color(c(color::TEXT_SECONDARY))
                .child(self.sync_status())
                .into_any_element(),
            crate::teams_disk::POLICY => div()
                .text_color(c(color::TEXT_SECONDARY))
                .child(self.teams_status())
                .into_any_element(),
            "terminal_font" => self.term_font_control(locked.is_none(), cx),
            "terminal_font_size" => self.term_size_control(locked.is_none(), cx),
            "terminal_scheme" => self.term_scheme_control(locked.is_none(), cx),
            "terminal_colors" => self.term_colors_control(locked.is_none(), cx),
            "terminal_env_tint" => self.term_tint_control(locked.is_none(), cx),
            "terminal_image" => self.term_picture_control(locked.is_none(), cx),
            "terminal_type" => div()
                .font_family(theme::MONO_FONT)
                .text_color(c(color::TEXT_SECONDARY))
                .child(setting_value(id, myxterm_sessions::DEFAULT_TERM))
                .into_any_element(),
            _ => div()
                .text_color(c(color::TEXT_SECONDARY))
                .child(setting_value(id, tr!(ctx = "theme", "System")))
                .into_any_element(),
        };
        let marker = match def.needs {
            Needs::Now => None,
            Needs::Reconnect if changed => Some(tr!("saved \u{b7} applies to new sessions")),
            Needs::Reconnect => Some(tr!("applies to new sessions")),
            // The row says it in a whole sentence below.
            Needs::Restart if self.waits_for_restart(id) => None,
            Needs::Restart => Some(tr!("needs a restart")),
        };
        let help = match id {
            "terminal_font_size" => gpui::SharedString::from(super::term_settings::size_help()),
            _ => gpui::SharedString::from(def.help.t()),
        };
        // A search may have found a word in the part that is folded away.
        let cut = crate::setting_help::first_sentence(&help)
            .filter(|_| !searching && crate::setting_help::may_fold(def.section));
        let whole = self.settings_help.contains(id);
        let more = SETTINGS.iter().position(|s| s.id == id).unwrap_or(0);
        let help = match cut {
            Some(end) if !whole => gpui::SharedString::from(help[..end].to_string()),
            _ => help,
        };
        // B45: the text and the control share a line while the text keeps [`SETTING_TEXT_MIN`]; narrower (a long
        // control such as Interface size or Language, at 125 % and up, or a small window) the control goes under the
        // text instead of squeezing it to one character a line, and its segments wrap within the row.
        div()
            .debug_selector(move || format!("setting-row-{id}"))
            .min_h(px(56.0))
            .px_4()
            .py_3()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x_4()
            .gap_y_2()
            .when(!last, |d| d.border_b_1().border_color(c(color::SEPARATOR)))
            .child(
                div()
                    .debug_selector(move || format!("setting-text-{id}"))
                    .flex_grow(1.0)
                    .flex_basis(px(SETTING_TEXT_MIN))
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_x_2()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(c(color::TEXT))
                            .child(setting_text(id, gpui::SharedString::from(def.label.t())))
                            .when_some(marker, |d, m| {
                                d.child(
                                    div()
                                        .text_size(px(size::UI_SECONDARY))
                                        .font_weight(FontWeight::NORMAL)
                                        .text_color(c(color::TEXT_TERTIARY))
                                        .child(setting_text(id, m)),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_x_2()
                            .text_size(px(size::UI_SECONDARY))
                            .text_color(c(color::TEXT_SECONDARY))
                            .child(div().min_w_0().child(setting_text(id, help)))
                            .when(cut.is_some(), |d| {
                                d.child(
                                    focusable_flat(div().id(("setting-more", more)))
                                        .debug_selector(move || format!("setting-more-{id}"))
                                        .rounded(px(size::R_SM))
                                        .cursor_pointer()
                                        .text_color(c(color::ACCENT))
                                        .on_click(cx.listener(move |ws, _, _, cx| {
                                            if !ws.settings_help.remove(id) {
                                                ws.settings_help.insert(id);
                                            }
                                            cx.notify();
                                        }))
                                        .child(if whole {
                                            tr!(ctx = "setting help", "Less")
                                        } else {
                                            tr!(ctx = "setting help", "More")
                                        }),
                                )
                            }),
                    )
                    .when_some(locked, |d, why| {
                        d.child(
                            div()
                                .flex()
                                .items_center()
                                .gap_1()
                                .text_size(px(size::UI_SECONDARY))
                                .text_color(c(color::WARN))
                                .child(icon("lock", 12.0, color::WARN))
                                .child(div().flex_1().min_w_0().child(setting_text(
                                    id,
                                    tr!(
                                        "Locked by {origin}: {why}",
                                        origin = policy.origin,
                                        why = why
                                    ),
                                ))),
                        )
                    }),
            )
            .when(changed && locked.is_none(), |d| {
                d.child(
                    Self::button_kind(
                        SETTING_RESET_IDS[SETTINGS.iter().position(|s| s.id == id).unwrap_or(0)],
                        "refresh",
                        if id == "recent" {
                            tr!("Clear")
                        } else {
                            tr!("Reset")
                        },
                        ButtonKind::Ghost,
                    )
                    .on_click(
                        cx.listener(move |ws, _, window, cx| ws.reset_setting(id, window, cx)),
                    ),
                )
            })
            .child(
                div()
                    .debug_selector(move || format!("setting-control-{id}"))
                    .flex_none()
                    .max_w_full()
                    .child(control),
            )
            .children(self.restart_note(id, locked.is_some(), cx))
    }

    fn theme_segments(&self, enabled: bool, cx: &mut Context<Self>) -> impl IntoElement {
        // Wraps in a narrow row, like every segmented choice (B45: High contrast ran past the card at 200 %).
        let mut track = div()
            .flex()
            .flex_wrap()
            .p(px(2.0))
            .gap(px(2.0))
            .rounded(px(size::R_LG))
            .bg(c(theme::segment_track()))
            .when(!enabled, |d| d.opacity(0.45));
        for (sid, choice, ic, label) in [
            (
                "set-theme-system",
                ThemeChoice::System,
                "monitor",
                tr!(ctx = "theme", "System"),
            ),
            ("set-theme-dark", ThemeChoice::Dark, "moon", tr!("Dark")),
            (
                "set-theme-graphite",
                ThemeChoice::Graphite,
                "eye",
                tr!(ctx = "theme", "Graphite"),
            ),
            ("set-theme-light", ThemeChoice::Light, "sun", tr!("Light")),
            (
                "set-theme-hc",
                ThemeChoice::HighContrast,
                "contrast",
                tr!(ctx = "setting value", "High contrast"),
            ),
        ] {
            let on = self.theme_choice == choice;
            track = track.child(
                focusable_flat(div().id(sid))
                    .debug_selector(move || format!("segment-{sid}"))
                    .h(px(26.0))
                    .px(px(10.0))
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .rounded(px(size::R_MD))
                    .cursor_pointer()
                    .text_size(px(size::UI_SECONDARY))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(c(if on {
                        color::TEXT
                    } else {
                        color::TEXT_SECONDARY
                    }))
                    .when(on, |d| {
                        d.bg(c(color::RAISED))
                            .border_1()
                            .border_color(c(color::BORDER))
                            .shadow(theme::elevation(1))
                    })
                    .when(enabled, |d| {
                        d.on_click(cx.listener(move |ws, _, window, cx| {
                            ws.set_theme_choice(choice, window, cx)
                        }))
                    })
                    .child(icon(
                        ic,
                        14.0,
                        if on {
                            color::ACCENT
                        } else {
                            color::TEXT_TERTIARY
                        },
                    ))
                    .child(label),
            );
        }
        track
    }

    /// The VNC viewer program field (issue #362). Only a path that passes [`crate::remote_desktop::check_viewer`]
    /// (or empty) is used and saved; while the text doesn't, the last good one stays and the row says why.
    /// The banner that no VNC viewer could be started is about the setting as it was: it goes (issue #422). Any other
    /// banner stays.
    pub(crate) fn vnc_viewer_changed(&mut self) {
        if let Some(old) = self.viewer_banner.take()
            && self.banner.as_ref() == Some(&old)
        {
            self.banner = None;
        }
    }

    fn ensure_vnc_viewer_input(&mut self, cx: &mut Context<Self>) {
        if self.vnc_viewer_input.is_some() {
            return;
        }
        let placeholder = crate::platform::key(
            tr!("Empty: Screen Sharing"),
            if crate::platform::IS_WINDOWS {
                tr!("Empty: TigerVNC, RealVNC, TightVNC, UltraVNC or TurboVNC if installed")
            } else {
                tr!("Empty: vncviewer or Remmina from PATH")
            },
        );
        let input = cx.new(|cx| {
            TextInput::new(placeholder, &crate::remote_desktop::vnc_viewer(), cx)
                .mono()
                .first_line_paste()
                .max_len(1024)
        });
        self._subs.push(cx.subscribe(
            &input,
            |ws, input, _: &crate::text_input::InputEvent, cx| {
                let text = input.read(cx).text();
                if crate::remote_desktop::check_viewer(
                    &text,
                    crate::remote_desktop::Os::current(),
                    &crate::remote_desktop::is_regular_file,
                )
                .is_ok()
                {
                    if crate::remote_desktop::vnc_viewer() != text.trim() {
                        ws.vnc_viewer_changed();
                    }
                    crate::remote_desktop::set_vnc_viewer(&text);
                    ws.save_settings();
                }
                cx.notify();
            },
        ));
        self.vnc_viewer_input = Some(input);
    }

    /// The field and, below it, why the typed path isn't used. Locked by policy: the path as text, no field.
    fn vnc_viewer_control(&self, enabled: bool, cx: &App) -> gpui::AnyElement {
        let saved = crate::remote_desktop::vnc_viewer();
        if !enabled {
            return div()
                .w(px(300.0))
                .max_w_full()
                .font_family(theme::MONO_FONT)
                .text_color(c(color::TEXT_SECONDARY))
                .child(setting_value(
                    "vnc_viewer",
                    if saved.is_empty() {
                        tr!("Not set").to_string()
                    } else {
                        saved
                    },
                ))
                .into_any_element();
        }
        let typed = self
            .vnc_viewer_input
            .as_ref()
            .map(|i| i.read(cx).text())
            .unwrap_or_default();
        let error = crate::remote_desktop::check_viewer(
            &typed,
            crate::remote_desktop::Os::current(),
            &crate::remote_desktop::is_regular_file,
        )
        .err()
        .map(|why| {
            if saved.is_empty() {
                tr!("Not used: {why}.", why = why)
            } else {
                tr!(
                    "Not used: {why}. Still using {saved}.",
                    why = why,
                    saved = saved
                )
            }
        });
        div()
            .w(px(300.0))
            .max_w_full()
            .flex()
            .flex_col()
            .gap_1()
            .children(self.vnc_viewer_input.clone())
            .when_some(error, |d, e| {
                d.child(
                    div()
                        .text_size(px(size::UI_SECONDARY))
                        .text_color(c(color::ERROR))
                        .child(setting_value("vnc_viewer", e)),
                )
            })
            .into_any_element()
    }

    /// The "New tab button (+)" row (issue #356): what "+" opens and, for a saved session, which one (from the
    /// recent saved sessions, plus the chosen one if it isn't among them).
    fn plus_opens_control(&self, enabled: bool, cx: &mut Context<Self>) -> impl IntoElement {
        use crate::app_settings::PlusOpens;
        // The App Store edition has no local terminal to open: its first choice is left out.
        let from = usize::from(crate::edition::STORE);
        let choice = (PlusOpens::ALL[from..].iter())
            .position(|c| *c == self.plus_opens)
            .unwrap_or(0);
        let mut col = div()
            .flex()
            .flex_col()
            .items_end()
            .gap(px(6.0))
            .child(self.segments(
                "set-plus",
                &plus_opens_labels()[from..],
                choice,
                enabled,
                cx,
                |ws, i| {
                    let i = i + usize::from(crate::edition::STORE);
                    ws.plus_opens = PlusOpens::ALL.get(i).copied().unwrap_or_default();
                    // Choosing "Saved session" takes the newest recent one until another is picked.
                    if ws.plus_opens == PlusOpens::Saved && ws.plus_session.is_none() {
                        ws.plus_session = ws.plus_choices().first().cloned();
                    }
                },
            ));
        if self.plus_opens == PlusOpens::Saved {
            let ids = self.plus_choices();
            if ids.is_empty() {
                col = col.child(
                    div()
                        .text_size(px(size::CAPTION))
                        .text_color(c(color::TEXT_SECONDARY))
                        .child(setting_value("plus_opens", tr!("Open a saved session once to choose it here. Until then \u{201c}+\u{201d} opens Connect\u{2026}."))),
                );
            } else {
                let names: Vec<gpui::SharedString> = ids
                    .iter()
                    .filter_map(|id| self.stored_session(id).map(|e| e.name.clone().into()))
                    .collect();
                let selected = ids
                    .iter()
                    .position(|id| self.plus_session.as_deref() == Some(id.as_str()))
                    .unwrap_or(usize::MAX);
                col = col.child(self.segments_of(
                    "set-plus-session",
                    names,
                    selected,
                    enabled,
                    cx,
                    |ws, i| ws.plus_session = ws.plus_choices().get(i).cloned(),
                ));
            }
        }
        col
    }

    /// The sessions the "+" setting can pick: the chosen one first when it is still saved but no longer recent, then
    /// the recent saved sessions.
    fn plus_choices(&self) -> Vec<String> {
        let mut ids = self.plus_sessions();
        if let Some(id) = self.plus_session.as_deref()
            && self.stored_session(id).is_some()
            && !ids.iter().any(|i| i == id)
        {
            ids.insert(0, id.to_string());
        }
        ids
    }

    /// A segmented choice (like the theme picker); `pick` sets the setting, which is then saved.
    pub(super) fn segments(
        &self,
        group: &'static str,
        labels: &[&'static str],
        selected: usize,
        enabled: bool,
        cx: &mut Context<Self>,
        pick: fn(&mut Workspace, usize),
    ) -> impl IntoElement {
        let labels: Vec<gpui::SharedString> = labels
            .iter()
            // Borrowed, never copied (review M5).
            .map(|l| gpui::SharedString::new_static(l))
            .collect();
        self.segments_of(group, labels, selected, enabled, cx, pick)
    }

    /// [`Self::segments`] with labels made at run time (session names). `selected` past the end: none is.
    pub(super) fn segments_of(
        &self,
        group: &'static str,
        labels: Vec<gpui::SharedString>,
        selected: usize,
        enabled: bool,
        cx: &mut Context<Self>,
        pick: fn(&mut Workspace, usize),
    ) -> impl IntoElement {
        self.segment_track(group, labels, selected, enabled, cx, Pick::Saved(pick))
    }

    /// [`Self::segments`] whose choice needs the window and the app to take effect (Interface size, issue #347):
    /// `pick` applies and saves it itself.
    pub(super) fn segments_live(
        &self,
        group: &'static str,
        labels: &[&'static str],
        selected: usize,
        enabled: bool,
        cx: &mut Context<Self>,
        pick: LivePick,
    ) -> impl IntoElement {
        let labels: Vec<gpui::SharedString> = labels
            .iter()
            // Borrowed, never copied (review M5).
            .map(|l| gpui::SharedString::new_static(l))
            .collect();
        self.segment_track(group, labels, selected, enabled, cx, Pick::Live(pick))
    }

    /// [`Self::segments_live`] with labels made for this frame, always in use.
    pub(super) fn segments_shown(
        &self,
        group: &'static str,
        labels: Vec<gpui::SharedString>,
        selected: usize,
        cx: &mut Context<Self>,
        pick: LivePick,
    ) -> impl IntoElement + use<> {
        self.segment_track(group, labels, selected, true, cx, Pick::Live(pick))
    }

    /// [`Self::segments_live`] with labels made for this frame.
    pub(super) fn segments_with(
        &self,
        group: &'static str,
        labels: Vec<gpui::SharedString>,
        selected: usize,
        enabled: bool,
        cx: &mut Context<Self>,
        pick: LivePick,
    ) -> impl IntoElement + use<> {
        self.segment_track(group, labels, selected, enabled, cx, Pick::Live(pick))
    }

    fn segment_track(
        &self,
        group: &'static str,
        labels: Vec<gpui::SharedString>,
        selected: usize,
        enabled: bool,
        cx: &mut Context<Self>,
        pick: Pick,
    ) -> impl IntoElement + use<> {
        // Wraps instead of running past its card in narrow windows (five update frequencies, owner report).
        let mut track = div()
            .flex()
            .flex_wrap()
            .p(px(2.0))
            .gap(px(2.0))
            .rounded(px(size::R_LG))
            .bg(c(theme::segment_track()))
            .when(!enabled, |d| d.opacity(0.45));
        for (i, label) in labels.into_iter().enumerate() {
            let on = i == selected;
            track = track.child(
                focusable_flat(div().id((group, i)))
                    .debug_selector(move || format!("segment-{group}-{i}"))
                    .h(px(26.0))
                    // A label longer than the row (a language name with its draft note at 200 %) is cut with an
                    // ellipsis instead of running past the card (B45); the whole label is on hover.
                    .max_w_full()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .tooltip(crate::files_panel::tip(label.to_string(), &[]))
                    .px(px(10.0))
                    .flex()
                    .items_center()
                    .rounded(px(size::R_MD))
                    .cursor_pointer()
                    .text_size(px(size::UI_SECONDARY))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(c(if on {
                        color::TEXT
                    } else {
                        color::TEXT_SECONDARY
                    }))
                    .when(on, |d| {
                        d.bg(c(color::RAISED))
                            .border_1()
                            .border_color(c(color::BORDER))
                            .shadow(theme::elevation(1))
                    })
                    .when(enabled, |d| {
                        d.on_click(cx.listener(move |ws, _, window, cx| {
                            match pick {
                                Pick::Saved(pick) => {
                                    pick(ws, i);
                                    ws.save_settings();
                                }
                                Pick::Live(pick) => pick(ws, i, window, cx),
                            }
                            cx.notify();
                        }))
                    })
                    .child(label),
            );
        }
        track
    }

    /// An on/off switch: 36 × 20 track, accent fill when on (DES-007 accent discipline: checked = accent).
    pub(super) fn switch(
        &self,
        id: &'static str,
        on: bool,
        enabled: bool,
        cx: &mut Context<Self>,
        toggle: fn(&mut Workspace, &mut Window, &mut Context<Workspace>),
    ) -> gpui::Stateful<gpui::Div> {
        focusable(div().id(id))
            .w(px(36.0))
            .h(px(20.0))
            .flex_none()
            .rounded_full()
            .p(px(2.0))
            .flex()
            .bg(c(if on { color::ACCENT_FILL } else { color::HOVER }))
            .when(on, |d| d.justify_end())
            .when(!on, |d| d.border_1().border_color(c(color::CONTROL_BORDER)))
            .when(!enabled, |d| d.opacity(0.45))
            .when(enabled, |d| {
                d.cursor_pointer()
                    .on_click(cx.listener(move |ws, _, window, cx| toggle(ws, window, cx)))
            })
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
}

/// Rows that mean nothing on this platform stay out of the page: on macOS Ctrl+PgUp / Ctrl+PgDn switch no tabs, and
/// ⌘C / ⌘V copy and paste while Ctrl+C / Ctrl+V always reach the program (TERM-127).
pub(crate) fn shown_here(d: &SettingDef) -> bool {
    shown_in(crate::edition::STORE, d)
}

pub(crate) fn shown_in(store: bool, d: &SettingDef) -> bool {
    if !crate::edition::has_setting(store, d.id) {
        return false;
    }
    if d.id == "agents_enabled" {
        return cfg!(feature = "agents");
    }
    if d.id == "own_title_bar" {
        return crate::platform::IS_WINDOWS;
    }
    if d.id == "rdp_win_key" {
        return myxterm_win_key::SUPPORTED;
    }
    if d.id == "primary_selection" {
        return cfg!(target_os = "linux");
    }
    if d.id == "ui_language" {
        return crate::lang::row_shown(myxterm_l10n::catalog);
    }
    !(crate::platform::IS_MAC
        && matches!(
            d.id,
            "ctrl_page_tabs" | "alt_digit_tabs" | "ctrl_c_copies" | "ctrl_v_pastes"
        ))
}

/// Whether the agents switch can be turned on in this run (it can always be turned off). Without the `agents` feature
/// the row is not shown at all.
fn agents_switch_works(demo: bool) -> bool {
    #[cfg(feature = "agents")]
    {
        crate::agents_ui::Unavailable::here(demo).is_none()
    }
    #[cfg(not(feature = "agents"))]
    {
        let _ = demo;
        false
    }
}

/// Element ids of the per-row Reset buttons, in [`SETTINGS`] order.
const SETTING_RESET_IDS: [&str; 99] = [
    "reset-theme",
    "reset-ui-scale",
    "reset-ui-language",
    "reset-pin",
    "reset-own-title-bar",
    "reset-labels",
    "reset-session-list",
    "reset-ui-font",
    "reset-monitor-bar",
    "reset-snippet-bar",
    "reset-term-font",
    "reset-term-size",
    "reset-term-scheme",
    "reset-term-colors",
    "reset-term-tint",
    "reset-term-image",
    "reset-term-type",
    "reset-log",
    "reset-log-folder",
    "reset-log-template",
    "reset-log-format",
    "reset-log-time",
    "reset-log-exists",
    "reset-log-header",
    "reset-log-rotate",
    "reset-log-lock",
    "reset-highlight",
    "reset-highlight-rich",
    "reset-copy-on-select",
    "reset-primary-selection",
    "reset-text-pointer",
    "reset-long-lines",
    "reset-mouse-paste",
    "reset-prod-right-paste",
    "reset-snippet-enter-prompt",
    "reset-ctrl-page-tabs",
    "reset-alt-digit-tabs",
    "reset-shift-arrows",
    "reset-confirm-close",
    "reset-close-on-exit",
    "reset-ctrl-c-copies",
    "reset-ctrl-v-pastes",
    "reset-option-meta",
    "reset-command-suggestions",
    "reset-bell",
    "reset-alert-mark",
    "reset-alert-after",
    "reset-alert-notify",
    "reset-drop-terminal",
    "reset-files",
    "reset-files-side",
    "reset-own-editor",
    "reset-editor-drafts",
    "reset-edit-with",
    "reset-download-folder",
    "reset-download-ask",
    "reset-files-click-shows",
    "reset-download-dates",
    "reset-files-one-stream",
    "reset-env-labels",
    "reset-recent",
    "reset-home-recent",
    "reset-click-goes-to-tab",
    "reset-tree-lock",
    "reset-ssh-config",
    "reset-sidebar-side",
    "reset-prod-socks",
    "reset-rlogin-rsh",
    "reset-ask-quick-user",
    "reset-new-session-login",
    "reset-backups",
    "reset-sync",
    "reset-teams",
    "reset-rdp-tab",
    "reset-vnc-client",
    "reset-vnc-viewer",
    "reset-rdp-clipboard",
    "reset-rdp-win-key",
    "reset-rdp-sharp",
    "reset-rdp-remember",
    "reset-plus",
    "reset-tray-icon",
    "reset-tabs-side",
    "reset-tab-width",
    "reset-tab-title",
    "reset-restore-last",
    "reset-tab-history",
    "reset-connect-restored",
    "reset-auto-reconnect",
    "reset-open-cold",
    "reset-always-type-fingerprint",
    "reset-offline",
    "reset-app-lock",
    "reset-monitor-prod",
    "reset-data-location",
    "reset-saved-passwords",
    "reset-updates",
    "reset-agents",
    "reset-keyboard-shortcuts",
];

/// What the "VNC client" row shows. Without the engine the row is disabled and shows System app (what will open),
/// while the stored value stays the default: the row is not "modified", Reset changes nothing and nothing is written
/// (VNC-DEFAULT B5).
struct VncClientRow {
    labels: [&'static str; 2],
    selected: usize,
    enabled: bool,
}

fn vnc_client_row(
    value: crate::app_settings::VncClient,
    engine: bool,
    unlocked: bool,
) -> VncClientRow {
    VncClientRow {
        labels: if engine {
            [
                tr!(ctx = "remote desktop client", "Built-in"),
                tr!(ctx = "remote desktop client", "System app"),
            ]
        } else {
            [
                tr!("Built-in: not included in this build"),
                tr!(ctx = "remote desktop client", "System app"),
            ]
        },
        selected: usize::from(value == crate::app_settings::VncClient::System || !engine),
        enabled: unlocked && engine,
    }
}

#[cfg(test)]
mod tests {
    use super::super::hosts_ui_tests::{in_profile, open};
    use super::*;

    #[test]
    fn the_vnc_client_row_without_the_engine_is_disabled_on_the_system_app_and_stays_default() {
        use crate::app_settings::{Settings, VncClient};
        let d = Settings::default();
        assert_eq!(d.vnc_client, VncClient::Builtin);
        let row = vnc_client_row(d.vnc_client, false, true);
        assert_eq!(row.selected, 1, "shows System app, which is what opens");
        assert!(!row.enabled);
        assert_eq!(row.labels[0], "Built-in: not included in this build");
        // The value behind the row is untouched: not modified, Reset is a no-op, nothing is written.
        assert_eq!(d.vnc_client, Settings::default().vnc_client);
        let written = toml::to_string(&d).expect("write");
        assert!(!written.contains("vnc_client"), "{written}");
        // With the engine: Built-in selected and enabled; locked by policy: disabled.
        let row = vnc_client_row(VncClient::Builtin, true, true);
        assert_eq!((row.selected, row.enabled), (0, true));
        assert_eq!(row.labels, ["Built-in", "System app"]);
        assert_eq!(vnc_client_row(VncClient::System, true, true).selected, 1);
        assert!(!vnc_client_row(VncClient::Builtin, true, false).enabled);
    }

    #[test]
    fn every_setting_is_findable_by_its_label_and_each_synonym() {
        for d in &SETTINGS {
            assert!(matches(d, d.label), "{} by its label", d.id);
            for s in d.synonyms {
                assert!(matches(d, s), "{} by synonym {s}", d.id);
            }
        }
    }

    /// APP-111: in another language a setting is found by the translated words and still by the English ones, its
    /// section and its synonyms; the English text and the ids never change with the language.
    #[test]
    fn search_matches_the_translation_and_the_english() {
        myxterm_l10n::with_lang(myxterm_l10n::Lang::Pseudo, || {
            for d in &SETTINGS {
                // The pseudo-locale rewrites every text, so the shown label differs from the English one.
                assert_ne!(&*d.label.t(), &*d.label.en(), "{} is translated", d.id);
                assert!(matches(d, &*d.label.t()), "{} by the shown label", d.id);
                assert!(matches(d, d.label), "{} by the English label", d.id);
                assert!(matches(d, d.section), "{} by the English section", d.id);
                for s in d.synonyms {
                    assert!(matches(d, s), "{} by the English synonym {s}", d.id);
                }
            }
            let theme = SETTINGS.iter().find(|d| d.id == "theme").expect("theme");
            assert!(!section_title(theme.section).is_empty());
            assert_ne!(section_title("Terminal"), "Terminal");
        });
        // English: the table reads as it always did.
        let theme = SETTINGS.iter().find(|d| d.id == "theme").expect("theme");
        assert_eq!(&*theme.label.t(), "Theme");
        assert_eq!(section_title("Remote desktop"), "Remote desktop");
    }

    #[test]
    fn font_finds_both_the_interface_and_the_terminal_font() {
        let hits: Vec<&str> = SETTINGS
            .iter()
            .filter(|d| matches(d, "font"))
            .map(|d| d.id)
            .collect();
        assert!(
            hits.contains(&"ui_font") && hits.contains(&"terminal_font"),
            "{hits:?}"
        );
    }

    #[test]
    fn search_is_word_wise_and_case_insensitive() {
        let d = SETTINGS
            .iter()
            .find(|d| d.id == "files_auto_open")
            .expect("row");
        assert!(matches(d, "SFTP auto"));
        assert!(!matches(d, "sftp zzz"));
        assert!(matches(d, ""), "empty query shows everything");
    }

    #[test]
    fn ids_are_unique_and_every_section_is_listed() {
        let mut ids: Vec<&str> = SETTINGS.iter().map(|d| d.id).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), SETTINGS.len());
        for d in &SETTINGS {
            assert!(
                SECTIONS.contains(&d.section),
                "{} in unknown section {}",
                d.id,
                d.section
            );
        }
        assert_eq!(SETTING_RESET_IDS.len(), SETTINGS.len());
    }

    #[test]
    fn a_policy_lock_names_its_setting_and_reason() {
        let p = Policy {
            origin: "policy test",
            locked: vec![("files_auto_open", "set by your administrator")],
        };
        assert_eq!(
            p.lock_of("files_auto_open"),
            Some("set by your administrator")
        );
        assert_eq!(p.lock_of("theme"), None);
    }

    /// TERM-014: every logging option has a row in its own section, findable by "log".
    #[test]
    fn logging_rows_are_in_the_logging_section_and_found_by_log() {
        let rows: Vec<&str> = SETTINGS
            .iter()
            .filter(|d| d.section == "Logging")
            .map(|d| d.id)
            .collect();
        assert_eq!(
            rows,
            [
                "log_sessions",
                "log_folder",
                "log_template",
                "log_format",
                "log_timestamps",
                "log_if_exists",
                "log_header",
                "log_rotate",
                "log_lock_input"
            ]
        );
        for id in rows {
            let d = SETTINGS.iter().find(|d| d.id == id).expect("row");
            assert!(matches(d, "log"), "{id}");
            assert_eq!(d.needs, Needs::Reconnect, "{id} applies to new logs");
        }
    }

    /// TERM-126: the Terminal section in order, findable by the words of the Pikabu report and the TERM names.
    #[test]
    fn terminal_rows_are_in_order_and_found_by_what_people_type() {
        let rows: Vec<&str> = SETTINGS
            .iter()
            .filter(|d| d.section == "Terminal")
            .map(|d| d.id)
            .take(7)
            .collect();
        assert_eq!(
            rows,
            [
                "terminal_font",
                "terminal_font_size",
                "terminal_scheme",
                "terminal_colors",
                "terminal_env_tint",
                "terminal_image",
                "terminal_type"
            ]
        );
        let hits = |q: &str| -> Vec<&str> {
            SETTINGS
                .iter()
                .filter(|d| matches(d, q))
                .map(|d| d.id)
                .collect()
        };
        for (q, id) in [
            ("blurry", "terminal_font"),
            ("midnight commander", "terminal_colors"),
            ("vga", "terminal_colors"),
            ("Consolas", "terminal_font"),
            ("ClearType", "terminal_font"),
            ("zoom", "terminal_font_size"),
            ("colour scheme", "terminal_scheme"),
            ("color", "terminal_scheme"),
            ("palette", "terminal_scheme"),
            ("TERM", "terminal_type"),
            ("tint", "terminal_env_tint"),
            ("wallpaper", "terminal_image"),
            ("production", "terminal_env_tint"),
            ("emulation", "terminal_type"),
            ("vt100", "terminal_type"),
            ("xterm", "terminal_type"),
        ] {
            assert!(hits(q).contains(&id), "{q} finds {id}: {:?}", hits(q));
        }
        // The old help promised Ctrl+Shift zoom, which was never bound (review M6).
        assert!(
            SETTINGS
                .iter()
                .all(|d| !d.help.contains("Ctrl+Shift on Windows"))
        );
    }

    /// A lock on a Terminal row names it and leaves the others alone (review S9).
    #[test]
    fn terminal_rows_can_be_locked_by_policy() {
        let p = Policy {
            origin: "policy test",
            locked: vec![
                ("terminal_font", "set by your administrator"),
                ("terminal_scheme", "set by your administrator"),
            ],
        };
        assert!(p.lock_of("terminal_font").is_some());
        assert!(p.lock_of("terminal_scheme").is_some());
        assert_eq!(p.lock_of("terminal_font_size"), None);
    }

    /// APP-111 review M8: error texts name the Edit with setting by its path; the path is the row's own section and
    /// label, so a renamed (or, later, translated) row can't leave the errors pointing at a place that isn't there.
    #[test]
    fn the_edit_with_path_is_the_rows_own() {
        let d = SETTINGS
            .iter()
            .find(|d| d.id == "files_edit_with")
            .expect("row");
        assert_eq!(
            crate::platform::edit_with_setting(),
            format!("Settings \u{203a} {} \u{203a} {}", d.section, d.label)
        );
    }

    #[test]
    fn only_rows_whose_change_waits_say_so() {
        let restart: Vec<&str> = SETTINGS
            .iter()
            .filter(|d| d.needs == Needs::Restart)
            .map(|d| d.id)
            .collect();
        assert_eq!(restart, ["ui_language", "own_title_bar", "ui_font"]);
    }

    /// Issue #362 (Fable M10.1, M10.6): the VNC viewer program is one app-wide row that policy can lock, and it is set
    /// only from Settings: no session file, import or other module calls `set_vnc_viewer`.
    #[test]
    fn the_vnc_viewer_program_is_app_wide_lockable_and_set_only_from_settings() {
        let i = SETTINGS
            .iter()
            .position(|d| d.id == "vnc_viewer")
            .expect("row");
        assert_eq!(SETTINGS[i].section, "Remote desktop");
        assert_eq!(SETTING_RESET_IDS[i], "reset-vnc-viewer");
        let p = Policy {
            origin: "policy test",
            locked: vec![("vnc_viewer", "set by your administrator")],
        };
        assert!(p.lock_of("vnc_viewer").is_some());
        let mut dirs = vec![std::path::PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src"
        ))];
        let mut callers = Vec::new();
        while let Some(dir) = dirs.pop() {
            for f in std::fs::read_dir(dir).expect("src").flatten() {
                let path = f.path();
                if path.is_dir() {
                    dirs.push(path);
                } else if path.extension().is_some_and(|e| e == "rs")
                    && std::fs::read_to_string(&path)
                        .unwrap_or_default()
                        .contains("set_vnc_viewer(")
                {
                    callers.push(path.file_name().unwrap().to_string_lossy().into_owned());
                }
            }
        }
        callers.sort();
        assert_eq!(
            callers,
            ["remote_desktop.rs", "settings_page.rs", "workspace.rs"]
        );
    }

    /// APP-101: where the data is and what happens to passwords are found by what people type.
    #[test]
    fn portable_and_password_questions_find_the_security_rows() {
        let hits = |q: &str| -> Vec<&str> {
            SETTINGS
                .iter()
                .filter(|d| matches(d, q))
                .map(|d| d.id)
                .collect()
        };
        assert_eq!(hits("portable"), ["data_location", "saved_passwords"]);
        assert!(hits("usb").contains(&"data_location"));
        assert!(hits("password").contains(&"saved_passwords"));
        assert!(hits("keychain").contains(&"saved_passwords"));
    }

    #[test]
    fn texts_of_the_page_can_be_selected_and_copied() {
        in_profile("workspace::settings_page::tests::selected_child");
    }

    /// An explanation, a value that is only shown, a line of the terminal's rows and the labels' card. What the
    /// order of a longer selection rests on: the settings' rows go on from section to section.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by texts_of_the_page_can_be_selected_and_copied"]
    fn selected_child(cx: &mut gpui::TestAppContext) {
        use crate::select_text::testing::mark_and_copy;
        let (ws, cx) = open(cx, 0);
        cx.simulate_resize(gpui::size(px(1300.0), px(9000.0)));
        ws.update_in(cx, |ws, window, cx| ws.open_settings(window, cx));
        let data = crate::about::data_location();
        let help = SETTINGS[0].help.t();
        let texts = [
            ("theme", help.as_ref()),
            ("data_location", data.as_str()),
            (
                "terminal_font",
                "Font files (.ttf, .otf) in MyXterm's fonts folder are loaded at the next start, without installing them.",
            ),
            (
                "environment_labels",
                "No labels of your own yet. Add DEV, QA, DR, a customer name\u{2026}",
            ),
        ];
        for (id, text) in texts {
            let def = SETTINGS.iter().find(|d| d.id == id).expect(id);
            ws.update(cx, |ws, cx| ws.show_settings_section(def.section, cx));
            assert_eq!(mark_and_copy(text, cx), text);
        }
        let rows: Vec<usize> = ["theme", "log_folder", "data_location"]
            .map(setting_text_row)
            .to_vec();
        assert!(rows.is_sorted(), "in the order of the page: {rows:?}");
        for w in SECTIONS.windows(2) {
            let last = SETTINGS
                .iter()
                .rfind(|d| d.section == w[0])
                .expect("a setting");
            assert!(setting_text_row(last.id) + 1 < section_row(w[1]), "{w:?}");
        }
    }
}
