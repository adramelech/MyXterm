//! The command bar (DES-006): one 34 px row across the top of the window, the same on every OS.
//!
//! Left to right: the macOS traffic lights (macOS) or the menu titles Session · Edit · View · Pane · Tools · Help
//! (Windows/Linux; macOS has them in the native menu bar), ten labelled buttons in four groups, empty space that drags
//! the window, the command search, the pin button, and — only when the compositor wants client-side decorations
//! (GNOME Wayland) — minimize / maximize / close.
//!
//! Pinned, it is a layout row. Unpinned, it takes no space and appears as an overlay only on an explicit request
//! (☰ in the tab bar, the palette or the View menu): it never resizes a terminal and never takes focus on its own.
//! Narrow windows never wrap, clip or ellipsise it: [`fit`] drops the search text, then labels group by group, then
//! folds the menu titles into ☰, then moves buttons into "»".

use super::*;
use gpui::{CursorStyle, Decorations, ResizeEdge, SharedString};
use myxterm_l10n::{tr, trn};

/// Element ids of the menu titles (and of their rows in the folded ☰ list), in `palette::MENUS` order.
pub(super) const MENU_IDS: [&str; 6] = [
    "mb-session",
    "mb-edit",
    "mb-view",
    "mb-pane",
    "mb-tools",
    "mb-help",
];

/// A bar button: a command from the shared table (`palette::commands`) with a short label and its group.
struct Btn {
    cmd: &'static str,
    id: &'static str,
    /// The label in the UI language (a function: the table is a `const`, a lookup is not).
    label: fn() -> &'static str,
    group: usize,
}

/// One fewer in the App Store edition: it has no local terminal.
const BUTTON_COUNT: usize = if crate::edition::STORE { 9 } else { 10 };

const BUTTONS: [Btn; BUTTON_COUNT] = [
    Btn {
        cmd: "a-new",
        id: "cb-new",
        label: || tr!(ctx = "command bar button", "New session"),
        group: 0,
    },
    Btn {
        cmd: "a-connect",
        id: "cb-connect",
        label: || tr!(ctx = "command bar button", "Connect"),
        group: 0,
    },
    #[cfg(not(feature = "mac-app-store"))]
    Btn {
        cmd: "a-local",
        id: "cb-local",
        label: || tr!(ctx = "command bar button", "Local"),
        group: 0,
    },
    Btn {
        cmd: "a-split-r",
        id: "cb-split",
        label: || tr!(ctx = "command bar button", "Split"),
        group: 1,
    },
    Btn {
        cmd: "a-multi",
        id: "cb-multi",
        label: || tr!(ctx = "command bar button", "Multi-input"),
        group: 1,
    },
    Btn {
        cmd: "a-files",
        id: "cb-files",
        label: || tr!(ctx = "command bar button", "Files"),
        group: 2,
    },
    Btn {
        cmd: "a-find",
        id: "cb-find",
        label: || tr!(ctx = "command bar button", "Find"),
        group: 2,
    },
    Btn {
        cmd: "a-tunnels",
        id: "cb-tunnels",
        label: || tr!(ctx = "command bar button", "Tunnels"),
        group: 3,
    },
    Btn {
        cmd: "a-nettools",
        id: "cb-network",
        label: || tr!(ctx = "command bar button", "Network"),
        group: 3,
    },
    Btn {
        cmd: "a-creds",
        id: "cb-creds",
        label: || tr!(ctx = "command bar button", "Credentials"),
        group: 3,
    },
];
const GROUPS: usize = 4;

/// APP_REVIEW_R1 #7: the field names its scope; the tooltip adds "or type user@host to connect".
fn search_label() -> &'static str {
    tr!("Search tabs, hosts or commands")
}
/// Fixed sizes (logical px) used both to render and to decide what fits.
const PAD: f32 = 8.0; // row padding at each end
const ICON_BTN: f32 = 30.0; // icon-only button (16 px icon + padding)
const LABEL_GAP: f32 = 6.0; // icon → label
const SEP: f32 = 17.0; // group separator: 1 px line, 8 px margin each side (R3 C3)
const ROW_GAP: f32 = 2.0; // flex gap between the bar's items
const MENU_PAD: f32 = 16.0; // horizontal padding of a menu title
const CAPTION_BTN: f32 = 40.0; // a drawn window control
const CAPTION_H: f32 = 35.0; // the same with "Slim title bar": the whole row above its line
const MIN_DRAG: f32 = 48.0; // empty space always left for dragging the window
const SEARCH_W: f32 = 220.0; // the search field's minimum width with its text (DES-007 R2 #11)
const SEARCH_PAD: f32 = 7.0; // the field's horizontal padding
const SEARCH_ICON: f32 = 14.0;
/// Width of the shortcut keycaps at the field's right end (16 px caps, 2 px apart): "⌘ K" or "Ctrl ⇧ K".
fn search_caps_w(caps: &[&str]) -> f32 {
    let cap = |k: &&str| (8.0 + 6.5 * k.chars().count() as f32).max(16.0);
    caps.iter().map(|k| cap(k) + 2.0).sum::<f32>() - 2.0
}

/// Width of the search field showing its text and shortcut, so neither is ever clipped.
fn search_field_w(text_w: f32) -> f32 {
    let caps = search_caps_w(crate::keybinds::short_caps("a-palette")).max(0.0);
    (2.0 * SEARCH_PAD + SEARCH_ICON + LABEL_GAP + text_w + LABEL_GAP + caps).max(SEARCH_W)
}

/// Measured text widths (UI font, 12 px), computed once.
pub(super) struct Metrics {
    labels: [f32; BUTTONS.len()],
    menus: [f32; 6],
    search: f32,
}

/// What fits in the bar at a given width.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Fit {
    pub search_text: bool,
    /// Labels shown, per group.
    pub labels: [bool; GROUPS],
    /// Menu titles folded into ☰ (Windows/Linux only).
    pub menus_folded: bool,
    /// Buttons shown; the rest are in the "»" menu.
    pub visible: usize,
}

/// Inputs of [`fit`], so it can be tested without a window.
pub(crate) struct FitInput<'a> {
    pub avail: f32,
    /// Fixed width on the left (traffic lights on macOS, 0 elsewhere).
    pub lead: f32,
    /// Width of the menu titles, or `None` when there are none (macOS).
    pub menus: Option<f32>,
    pub label_w: &'a [f32],
    pub groups: &'a [usize],
    pub search_text_w: f32,
    /// Pin button, drawn window controls: always shown.
    pub trailing: f32,
    pub labels_on: bool,
}

/// Decides what the bar shows at `avail` px: drop the labels group by group from the right, then the search text (the
/// only words that say where every command is found), then
/// fold the menu titles, then move buttons into "»" from the right. Never wraps or clips.
pub(crate) fn fit(i: &FitInput) -> Fit {
    let n = i.label_w.len();
    let mut f = Fit {
        search_text: true,
        labels: [i.labels_on; GROUPS],
        menus_folded: false,
        visible: n,
    };
    let width = |f: &Fit| -> f32 {
        let mut w = PAD * 2.0 + i.lead + i.trailing + MIN_DRAG;
        // The gaps between the bar's items count too: drag space, search, gear, theme, pin, and what is before them.
        let mut items = 6;
        w += match (i.menus, f.menus_folded) {
            (None, _) => 0.0,
            (Some(_), true) => {
                items += 1;
                ICON_BTN + SEP - ROW_GAP
            }
            (Some(m), false) => {
                items += crate::palette::MENUS.len();
                m + SEP - ROW_GAP
            }
        };
        for b in 0..f.visible {
            w += ICON_BTN;
            items += 1;
            if f.labels[i.groups[b]] {
                w += LABEL_GAP + i.label_w[b];
            }
            if b > 0 && i.groups[b] != i.groups[b - 1] {
                w += SEP - ROW_GAP; // it has a gap on each side, in place of one
            }
        }
        if f.visible < n {
            w += ICON_BTN; // »
            items += 1;
        }
        w += if f.search_text {
            search_field_w(i.search_text_w)
        } else {
            ICON_BTN
        };
        // One more item for drawn window controls; there are gaps only between the items.
        w + items as f32 * ROW_GAP
    };
    if width(&f) <= i.avail {
        return f;
    }
    for g in (0..GROUPS).rev() {
        f.labels[g] = false;
        if width(&f) <= i.avail {
            return f;
        }
    }
    f.search_text = false;
    if width(&f) <= i.avail {
        return f;
    }
    if i.menus.is_some() {
        f.menus_folded = true;
    }
    while f.visible > 0 && width(&f) > i.avail {
        f.visible -= 1;
    }
    f
}

/// Why the Files button is greyed (and the menus' / palette's reason for the same command).
pub(crate) fn files_needs_ssh() -> &'static str {
    tr!("Select an SSH pane to open its files")
}

/// The Files button's state (APP_REVIEW_R1 #11): enabled and naming the bound target when the focused pane is an
/// SSH pane; greyed with the reason otherwise. An open panel can always be closed, so the button stays enabled
/// while the dock shows even without an SSH pane. `target`: the focused pane's `user@host` (and hop chain) and
/// whether it is PROD (UI_SPEC §5: PROD is named wherever the target is).
pub(crate) fn files_button(
    target: Option<(&str, bool)>,
    dock_open: bool,
    keys: &str,
) -> (bool, String) {
    match (target, dock_open) {
        (Some((label, true)), _) => (
            true,
            tr!(
                "Files for {label} (PROD)  {keys}",
                label = label,
                keys = keys
            ),
        ),
        (Some((label, false)), _) => (
            true,
            tr!("Files for {label}  {keys}", label = label, keys = keys),
        ),
        (None, true) => (
            true,
            tr!(
                "Hide the Files panel. {why}  {keys}",
                why = files_needs_ssh(),
                keys = keys
            ),
        ),
        (None, false) => (false, files_needs_ssh().to_string()),
    }
}

/// Whether the main window's tab bar draws the Settings gear: only while no command bar, pinned or peeking, does.
fn gear_in_tail(pinned: bool, peek: bool) -> bool {
    !pinned && !peek
}

impl Workspace {
    /// The focused pane's SSH target as shown to the user (`user@host[:port]`, plus `via jump`), and whether that
    /// pane is PROD; `None` when the active tab isn't a terminal or its focused pane isn't SSH.
    pub(super) fn focused_ssh_target(&self, s: usize, cx: &App) -> Option<(String, bool)> {
        let Some(Tab::Terminal(t)) = self.tabs.get(self.active_of(s)) else {
            return None;
        };
        let pane = t.pane();
        match pane.view.read(cx).identity() {
            Identity::Ssh(target) => {
                let label = match &target.jump {
                    Some(j) => tr!("{target} via {jump}", target = target.label(), jump = j),
                    None => target.label(),
                };
                Some((label, self.pane_is_prod(pane, cx)))
            }
            _ => None,
        }
    }
    /// Height of the pinned bar (0 when unpinned).
    pub(super) fn bar_height(&self) -> f32 {
        if self.bar_pinned {
            size::COMMAND_BAR
        } else {
            0.0
        }
    }

    /// Left padding the top row of the sidebar / tab bar needs for the macOS traffic lights: none while the bar
    /// (which then holds them) is pinned.
    pub(super) fn top_inset(&self) -> f32 {
        if crate::platform::IS_MAC && !self.bar_pinned {
            TRAFFIC_LIGHTS_W
        } else {
            0.0
        }
    }

    fn metrics(&mut self, window: &Window) -> &Metrics {
        self.bar_metrics.get_or_insert_with(|| {
            let measure = |t: &str, weight: FontWeight| -> f32 {
                let mut font = gpui::font(theme::UI_FONT);
                font.weight = weight;
                let run = gpui::TextRun {
                    len: t.len(),
                    font,
                    color: c(color::TEXT),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                let line = window.text_system().shape_line(
                    t.to_string().into(),
                    px(size::UI_SECONDARY),
                    &[run],
                    None,
                );
                // Round up and add a pixel: never cut the last glyph.
                f32::from(line.width).ceil() + 1.0
            };
            let multi_widest = tr!("Multi-input · {receiving}", receiving = 99);
            Metrics {
                labels: std::array::from_fn(|i| {
                    if BUTTONS[i].cmd == "a-multi" {
                        measure(&multi_widest, FontWeight::SEMIBOLD)
                    } else {
                        measure((BUTTONS[i].label)(), FontWeight::MEDIUM)
                    }
                }),
                menus: std::array::from_fn(|i| {
                    measure(
                        crate::palette::menu_title(crate::palette::MENUS[i]),
                        FontWeight::NORMAL,
                    )
                }),
                search: measure(search_label(), FontWeight::NORMAL),
            }
        })
    }

    /// Whether this window's own top row draws the window controls: client-side decorations (Linux), or "Slim title bar"
    /// on Windows, whose full screen has none.
    pub(super) fn csd(window: &Window) -> bool {
        matches!(window.window_decorations(), Decorations::Client { .. })
            || (crate::platform::own_title_bar() && !window.is_fullscreen())
    }

    /// The command bar row. `overlay`: drawn over the window top while unpinned (peek).
    pub(super) fn command_bar(
        &mut self,
        overlay: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let mac = crate::platform::IS_MAC;
        let csd = Self::csd(window);
        let avail = f32::from(window.viewport_size().width);
        let labels_on = self.bar_labels;
        let m = self.metrics(window);
        let label_w = m.labels;
        let menu_w: f32 = m.menus.iter().map(|w| w + MENU_PAD).sum();
        let search_w = m.search;
        let groups: Vec<usize> = BUTTONS.iter().map(|b| b.group).collect();
        let controls = if csd { self.caption_count(window) } else { 0 };
        let f = fit(&FitInput {
            avail,
            lead: if mac { TRAFFIC_LIGHTS_W } else { 0.0 },
            menus: (!mac).then_some(menu_w),
            label_w: &label_w,
            groups: &groups,
            search_text_w: search_w,
            trailing: 3.0 * ICON_BTN + controls as f32 * CAPTION_BTN, // settings + theme + pin
            labels_on,
        });

        let cmds = crate::palette::commands();
        let find = |id: &str| cmds.iter().find(|c| c.id == id);
        let strip = self.strip_in(window);
        let term = match self.tabs.get(self.active_of(strip)) {
            Some(Tab::Terminal(t)) => Some(t),
            _ => None,
        };
        let panes = term.map_or(0, |t| t.panes.len());
        let receiving = term.map_or(0, |t| {
            t.panes
                .iter()
                .filter(|p| self.pane_receives(t, p, cx))
                .count()
        });
        let broadcast = term.is_some_and(|t| t.broadcast == crate::multi_input::Broadcast::On);
        let focused_label = term.map(|t| t.pane().view.read(cx).title().to_string());
        let focused_prod = term.is_some_and(|t| self.pane_is_prod(t.pane(), cx));

        let mut row = div()
            .id(if overlay {
                "command-bar-peek"
            } else {
                "command-bar"
            })
            .h(px(size::COMMAND_BAR))
            .flex_none()
            .w_full()
            .px(px(PAD))
            .flex()
            .items_center()
            .gap(px(ROW_GAP))
            .bg(c(color::APP))
            .border_b_1()
            .border_color(c(color::SEPARATOR))
            .text_size(px(size::UI_SECONDARY))
            .when(overlay, |d| {
                d.absolute()
                    .top_0()
                    .left_0()
                    .right_0()
                    .shadow(theme::elevation(2))
                    .occlude()
                    .on_mouse_down_out(cx.listener(|ws, _, _, cx| {
                        if ws.menu.is_none() {
                            ws.bar_peek = false;
                            cx.notify();
                        }
                    }))
            })
            .when(mac, |d| d.child(div().w(px(TRAFFIC_LIGHTS_W)).flex_none()));

        // Menu titles (Windows/Linux).
        if !mac {
            if f.menus_folded {
                row = row.child(
                    Self::bar_icon_button("mb-fold", "menu", tr!("Menus"), cx).on_click(
                        cx.listener(|ws, ev: &gpui::ClickEvent, _, cx| {
                            ws.open_menu(MenuTarget::Menus, menu_anchor(ev), cx)
                        }),
                    ),
                );
            } else {
                for (i, name) in crate::palette::MENUS.iter().enumerate() {
                    let open = matches!(self.menu.as_ref().map(|m| &m.target), Some(MenuTarget::Menu(j)) if *j == i);
                    row = row.child(
                        focusable_flat(div().id(MENU_IDS[i]))
                            .h(px(26.0))
                            .px(px(MENU_PAD / 2.0))
                            .flex()
                            .flex_none()
                            .items_center()
                            .rounded(px(size::R_MD))
                            .cursor_pointer()
                            // R3 M1 / DES-007 §5.2: 12/400 secondary; open = HOVER, never the accent fill.
                            .text_size(px(size::UI_SECONDARY))
                            .font_weight(FontWeight::NORMAL)
                            .text_color(c(color::TEXT_SECONDARY))
                            .when(open, |d| d.bg(c(color::HOVER)).text_color(c(color::TEXT)))
                            .hover(|s| s.bg(c(color::HOVER)).text_color(c(color::TEXT)))
                            .child(crate::palette::menu_title(name))
                            .on_click(cx.listener(move |ws, ev: &gpui::ClickEvent, _, cx| {
                                ws.open_menu(MenuTarget::Menu(i), menu_anchor(ev), cx)
                            })),
                    );
                }
            }
            row = row.child(Self::bar_sep());
        }

        // Buttons.
        for (i, b) in BUTTONS.iter().enumerate().take(f.visible) {
            if i > 0 && BUTTONS[i - 1].group != b.group {
                row = row.child(Self::bar_sep());
            }
            let Some(cmd) = find(b.cmd) else { continue };
            // One rule for "can't act now" with the menus and the palette (command_blocked), and its reason is the
            // tooltip (R3 C4). Files (APP_REVIEW_R1 #11) is greyed unless the focused pane is SSH or the panel is
            // open (so it can always be closed); its tooltip names the focused pane's own target.
            let blocked = self.command_blocked(strip, b.cmd, cx);
            let dock_open = b.cmd == "a-files" && self.dock_visible(strip, cx);
            let files = (b.cmd == "a-files").then(|| {
                let target = self.focused_ssh_target(strip, cx);
                files_button(
                    target.as_ref().map(|(l, prod)| (l.as_str(), *prod)),
                    dock_open,
                    cmd.shortcut,
                )
            });
            let enabled = match &files {
                Some((on, _)) => *on,
                None => blocked.is_none(),
            };
            let multi_on = b.cmd == "a-multi" && broadcast;
            let active = dock_open;
            let label: SharedString = if multi_on {
                tr!("Multi-input · {receiving}", receiving = receiving).into()
            } else {
                SharedString::new_static((b.label)())
            };
            // Tooltips name what the button acts on (DES-006 Q7).
            let tip_text: SharedString = match (b.cmd, blocked) {
                ("a-files", _) => files.map(|(_, tip)| tip).unwrap_or_default(),
                (_, Some(why)) => tr!(
                    "{name}: {why}",
                    name = (b.label)(),
                    why = why.to_lowercase()
                ),
                ("a-connect", _) => tr!(
                    "Connect: user@host, an ssh command, or a saved name  {keys}",
                    keys = crate::keybinds::label("a-palette")
                ),
                ("a-split-r", _) => match &focused_label {
                    Some(l) if focused_prod => tr!(
                        "Split right: a new connection to {target} (PROD)  {keys}",
                        target = l,
                        keys = cmd.shortcut
                    ),
                    Some(l) => tr!(
                        "Split right: a new connection to {target}  {keys}",
                        target = l,
                        keys = cmd.shortcut
                    ),
                    None => tr!("Split right: open a terminal first").to_string(),
                },
                ("a-multi", _) if multi_on => trn!(
                    n = panes,
                    one = "Multi-input is on: typing goes to {receiving} of {n} pane in this tab. PROD panes are \
                           left out unless you include them in the strip. Click to turn off.  {keys}",
                    other = "Multi-input is on: typing goes to {receiving} of {n} panes in this tab. PROD panes are \
                             left out unless you include them in the strip. Click to turn off.  {keys}",
                    receiving = receiving,
                    keys = cmd.shortcut
                ),
                ("a-multi", _) => tr!(
                    "Multi-input: type in every pane of this tab (PROD panes left out)  {keys}",
                    keys = cmd.shortcut
                ),
                _ => crate::keybinds::with_key(cmd.label, b.cmd),
            }
            .trim_end() // no shortcut: no gap for one
            .to_string()
            .into();
            let action = cmd.action;
            let show_label = f.labels[b.group];
            // DES-007 §5.2: ghost buttons. Labels secondary, icons tertiary; a checked toggle is an accent tint;
            // multi-input on stays loud.
            let fg = match (enabled, multi_on, active) {
                (false, _, _) => color::TEXT_TERTIARY,
                (true, true, _) => color::ON_FILL,
                (true, false, true) => color::ACCENT,
                (true, false, false) => color::TEXT_SECONDARY,
            };
            // The accent ring is invisible on the multi-input fill (1.1:1): outside it while that is on.
            let base = div().id(b.id);
            let base = if multi_on {
                focusable(base)
            } else {
                focusable_flat(base)
            };
            row = row.child(
                base.h(px(26.0))
                    .px(px(7.0))
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(LABEL_GAP))
                    .rounded(px(size::R_MD))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(c(fg))
                    // Disabled must read as disabled in every theme (HC tertiary is near white).
                    .when(!enabled, |d| d.opacity(0.45))
                    .when(multi_on, |d| {
                        d.bg(c(color::BROADCAST)).font_weight(FontWeight::SEMIBOLD)
                    })
                    .when(active, |d| d.bg(c(color::SELECTED)))
                    .when(enabled, |d| {
                        d.cursor_pointer()
                            .when(!multi_on && !active, |d| {
                                d.hover(|s| s.bg(c(color::HOVER)).text_color(c(color::TEXT)))
                            })
                            .on_click(cx.listener(move |ws, _, window, cx| {
                                ws.bar_peek = false;
                                // A bar click never leaves the keyboard nowhere: back to the pane, then act.
                                ws.refocus_active(window, cx);
                                window.dispatch_action(action(), cx);
                                cx.notify();
                            }))
                    })
                    .tooltip(crate::files_panel::tip(tip_text, &[]))
                    .child(icon(
                        cmd.icon,
                        16.0,
                        if multi_on {
                            color::ON_FILL
                        } else if active {
                            color::ACCENT
                        } else {
                            color::TEXT_TERTIARY
                        },
                    ))
                    .when(show_label, |d| d.child(label)),
            );
        }
        if f.visible < BUTTONS.len() {
            let hidden = f.visible;
            row = row.child(
                Self::bar_icon_button("cb-more", "chevron-right", tr!("More commands"), cx)
                    .on_click(cx.listener(move |ws, ev: &gpui::ClickEvent, _, cx| {
                        ws.open_menu(MenuTarget::Overflow(hidden), menu_anchor(ev), cx)
                    })),
            );
        }

        // Empty space: drags the window; double-click zooms (macOS title-bar setting) or maximizes (Linux).
        row = row.child(Self::window_drag_area(
            div()
                .id("cb-drag")
                .debug_selector(|| "cb-drag".into())
                .flex_1()
                .min_w(px(MIN_DRAG))
                .h_full(),
            cx,
        ));

        // Command search (opens the one box, ⌘K: R3 P4).
        let palette = find("a-palette").map(|c| c.shortcut).unwrap_or("");
        row = row.child(
            focusable(div().id("cb-search"))
                .h(px(26.0))
                .px(px(7.0))
                .flex()
                .flex_none()
                .items_center()
                .gap(px(LABEL_GAP))
                .rounded(px(size::R_MD))
                .cursor_pointer()
                .bg(c(color::SURFACE))
                .border_1()
                .border_color(c(color::BORDER))
                .text_color(c(color::TEXT_TERTIARY))
                .hover(|s| s.bg(c(color::HOVER)))
                .tooltip(crate::files_panel::tip(
                    tr!(
                        "Search tabs, hosts and commands, or type user@host to connect  {keys}",
                        keys = palette
                    )
                    .trim_end()
                    .to_string(),
                    &[],
                ))
                .when(f.search_text, |d| d.w(px(search_field_w(search_w))))
                .child(icon("search", 14.0, color::TEXT_TERTIARY))
                .when(f.search_text, |d| {
                    let mut caps = div().ml_auto().flex().items_center().gap(px(2.0));
                    for k in crate::keybinds::short_caps("a-palette") {
                        caps = caps.child(keycap(k));
                    }
                    d.child(SharedString::new_static(search_label()))
                        .child(caps)
                })
                .on_click(cx.listener(|ws, _, window, cx| {
                    ws.bar_peek = false;
                    ws.refocus_active(window, cx);
                    window.dispatch_action(Box::new(OpenPalette), cx);
                })),
        );

        row = row.child(Self::settings_gear(cx));

        // The theme button is after the gear: were this end ever too narrow, it goes first (themes are in Settings).
        // Theme picker (owner request 2026-11-28: light/dark one click away; overrides DES-006 "Theme not a button").
        row = row.child(
            Self::bar_icon_button(
                "cb-theme",
                "theme",
                tr!("Theme: follow system, dark, graphite, light, high contrast"),
                cx,
            )
            .on_click(cx.listener(|ws, ev: &gpui::ClickEvent, _, cx| {
                let mut at = menu_anchor(ev);
                at.x -= px(160.0); // right end of the window: open leftwards
                ws.open_menu(MenuTarget::Theme, at, cx)
            })),
        );

        // Pin / unpin.
        let pinned = self.bar_pinned;
        row = row.child(
            Self::bar_icon_button(
                "cb-pin",
                "pin",
                if pinned {
                    tr!("Unpin the command bar (☰ in the tab bar brings it back)")
                } else {
                    tr!("Pin the command bar")
                },
                cx,
            )
            .debug_selector(|| "cb-pin".into())
            .on_click(cx.listener(|_, _, window, cx| {
                window.dispatch_action(Box::new(ToggleCommandBar), cx)
            })),
        );

        if csd {
            row = row.child(self.caption_controls(window, cx));
        }
        row
    }

    /// Makes `area` act like a title bar: a left-button drag moves the window, a double-click zooms (macOS, per the
    /// system title-bar setting) or maximizes (Windows, Linux). Used by the command bar's empty space and by the tab
    /// bar's empty end, so the window can still be moved while the command bar is unpinned (BUG-129).
    ///
    /// How depends on the platform ([`DragAreaBehaviour`], BUG-130): GPUI's Windows backend has no
    /// `start_window_move` (it does nothing), so on Windows the area is marked as a caption instead
    /// (`WindowControlArea::Drag`, answered as `HTCAPTION` to `WM_NCHITTEST`) and Windows itself moves the window,
    /// snaps it, maximizes it on a double-click and shows the system menu on a right-click. The marking is ignored by
    /// the macOS and Linux backends, which use the mouse handlers instead.
    pub(super) fn window_drag_area(
        area: gpui::Stateful<gpui::Div>,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let how = DragAreaBehaviour::for_platform(crate::platform::IS_WINDOWS);
        let area = area.when(how.native_caption, |d| {
            d.window_control_area(gpui::WindowControlArea::Drag)
        });
        if !how.start_move {
            return area;
        }
        area.on_mouse_down(
            MouseButton::Left,
            cx.listener(|ws, _: &MouseDownEvent, _, _| ws.drag_armed = true),
        )
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(|ws, _: &gpui::MouseUpEvent, _, _| ws.drag_armed = false),
        )
        .on_mouse_move(cx.listener(|ws, _: &gpui::MouseMoveEvent, window, _| {
            if std::mem::take(&mut ws.drag_armed) {
                window.start_window_move();
            }
        }))
        .on_click(|ev: &gpui::ClickEvent, window, _| {
            if ev.click_count() == 2 {
                if crate::platform::IS_MAC {
                    window.titlebar_double_click();
                } else {
                    window.zoom_window();
                }
            }
        })
    }

    /// The tab bar's right end: ☰ (shows the bar) while unpinned, and the drawn window controls when the bar that
    /// would hold them is unpinned.
    /// The least width [`Self::tab_bar_tail`] takes (its 8 px minimum, the ☰ button while unpinned, drawn window
    /// controls), so the tab bar knows how many tabs fit (APP_REVIEW_R1 #6).
    pub(super) fn tab_bar_tail_w(&self, window: &Window) -> f32 {
        let mut w = 8.0 + 4.0; // min width + right padding
        if self.strip_in(window) != MAIN_STRIP {
            // A detached window has no command bar: its tab bar is its title bar (issue #342, Fable M-6).
            w += MIN_DRAG - 8.0;
            if Self::csd(window) {
                w += self.caption_count(window) as f32 * CAPTION_BTN;
            }
        } else if !self.bar_pinned {
            // Without the command bar the tab bar's empty end is the only place to grab the window (BUG-129).
            // ☰ and the gear.
            w += MIN_DRAG - 8.0 + 2.0 * ICON_BTN;
            if Self::csd(window) {
                w += self.caption_count(window) as f32 * CAPTION_BTN;
            }
        }
        w
    }

    pub(super) fn tab_bar_tail(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        // A detached window has no command bar: the empty end of its tab bar moves the window, and with client-side
        // decorations it draws the window controls (issue #342, Fable M-6). No ☰: the command bar is the main
        // window's.
        let detached = self.strip_in(window) != MAIN_STRIP;
        let unpinned = !self.bar_pinned || detached;
        div()
            .flex_1()
            .min_w(px(8.0))
            .h_full()
            // A tab dropped on the strip's empty end goes last (a drop outside the strip does nothing).
            .drag_over::<super::tab_menu_view::DraggedTab>(|style, _, _, _| {
                style.border_l_2().border_color(c(color::ACCENT))
            })
            .on_drop(
                cx.listener(|ws, d: &super::tab_menu_view::DraggedTab, window, cx| {
                    // The end of this window's strip.
                    let n = ws.strip_range(ws.strip_in(window)).end;
                    ws.drop_tab(d, n, cx);
                }),
            )
            .on_drop(
                cx.listener(|ws, d: &super::tab_groups_view::DraggedGroup, _, cx| {
                    ws.drop_group(d, None, cx);
                }),
            )
            // The strip's empty area: New local terminal / New session… / Connect… (TAB_MENU_R1).
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|ws, ev: &MouseDownEvent, window, cx| {
                    ws.open_tab_menu(MenuTarget::Strip, ev.position, false, window, cx);
                }),
            )
            .flex()
            .items_center()
            .justify_end()
            .pr_1()
            // The empty end moves the window like a title bar; a spacer of its own, so a press on ☰ or a drawn
            // window control never arms a window drag. Kept at least MIN_DRAG wide while the command bar (the
            // usual place to grab the window) is unpinned (BUG-129).
            .child(Self::window_drag_area(
                div()
                    .id("tb-drag")
                    .debug_selector(|| "tb-drag".into())
                    .flex_1()
                    .h_full()
                    .min_w(px(if unpinned { MIN_DRAG } else { 0.0 })),
                cx,
            ))
            .when(unpinned, |d| {
                d.when(!detached, |d| {
                    // One gear on screen: the peeking bar covers this row and draws its own.
                    d.map(|d| {
                        if gear_in_tail(self.bar_pinned, self.bar_peek) {
                            d.child(Self::settings_gear(cx))
                        } else {
                            d.child(div().w(px(ICON_BTN)).flex_none())
                        }
                    })
                    .child(
                        Self::bar_icon_button("tb-show-bar", "menu", tr!("Menus and commands"), cx)
                            .when(self.bar_peek, |d| d.bg(c(color::SELECTED)))
                            .on_click(cx.listener(|_, _, window, cx| {
                                window.dispatch_action(Box::new(ShowCommandBar), cx)
                            })),
                    )
                })
                .when(Self::csd(window), |d| {
                    d.child(self.caption_controls(window, cx))
                })
            })
    }

    fn caption_count(&self, window: &Window) -> usize {
        let wc = window.window_controls();
        1 + usize::from(wc.minimize) + usize::from(wc.maximize)
    }

    /// Minimize / maximize / close, drawn only when [`Self::csd`].
    ///
    /// Windows ("Slim title bar"): the buttons are marked as the system's own (`WindowControlArea`), so Windows runs them,
    /// shows its snap layouts on the maximize button and closes through `WM_CLOSE` and the same guard as ever. A mouse
    /// click must do nothing here then, or it would count twice; the keyboard still presses them.
    pub(super) fn caption_controls(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let native = crate::platform::own_title_bar();
        let wc = window.window_controls();
        let maximized = window.is_maximized();
        let ink = if native && !window.is_window_active() {
            color::TEXT_TERTIARY
        } else {
            color::TEXT_SECONDARY
        };
        let btn = |id: &'static str,
                   icon_name: &'static str,
                   tip: &'static str,
                   area: gpui::WindowControlArea| {
            let danger = area == gpui::WindowControlArea::Close;
            focusable_flat(div().id(id))
                .debug_selector(move || id.into())
                .w(px(CAPTION_BTN))
                .h(px(if native { CAPTION_H } else { 26.0 }))
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .when(!native, |d| d.rounded(px(size::R_MD)).cursor_pointer())
                .when(native, |d| d.occlude().window_control_area(area))
                .hover(move |s| s.bg(c(if danger { color::PROD } else { color::HOVER })))
                // Windows 11 opens its snap layouts there.
                .when(!native || area != gpui::WindowControlArea::Max, |d| {
                    d.tooltip(crate::files_panel::tip(tip, &[]))
                })
                .child(icon(icon_name, 14.0, ink))
        };
        // The close button reaches the window's corner: what holds the controls has this much room after them.
        let edge = if self.strip_in(window) == MAIN_STRIP && (self.bar_pinned || self.bar_peek) {
            PAD
        } else {
            // The tab bar's own 4 px and its end's.
            8.0
        };
        div()
            .flex()
            .flex_none()
            .items_center()
            .ml_1()
            .when(native, |d| d.mr(px(-edge)))
            .when(wc.minimize, |d| {
                d.child(
                    btn(
                        "wc-min",
                        "minus",
                        tr!(ctx = "window control", "Minimize"),
                        gpui::WindowControlArea::Min,
                    )
                    .on_click(move |ev, window, _| {
                        if !native || ev.is_keyboard() {
                            window.minimize_window();
                        }
                    }),
                )
            })
            .when(wc.maximize, |d| {
                d.child(
                    btn(
                        "wc-max",
                        "maximize",
                        if maximized {
                            tr!(ctx = "window control", "Restore")
                        } else {
                            tr!(ctx = "window control", "Maximize")
                        },
                        gpui::WindowControlArea::Max,
                    )
                    .on_click(move |ev, window, _| {
                        if !native || ev.is_keyboard() {
                            window.zoom_window();
                        }
                    }),
                )
            })
            .child(
                // Same live-session guard as Quit: a drawn close button is still the window's close button.
                btn(
                    "wc-close",
                    "close",
                    tr!(ctx = "window control", "Close"),
                    gpui::WindowControlArea::Close,
                )
                .on_click(cx.listener(
                    move |ws, ev: &gpui::ClickEvent, window, cx| {
                        if native && !ev.is_keyboard() {
                            return;
                        }
                        // A detached window's drawn close button is its close button (issue #342, Fable M-6).
                        let s = ws.strip_in(window);
                        if s != MAIN_STRIP {
                            let win = ws.strips[s].win;
                            if ws.detached_should_close(win, window, cx) {
                                window.remove_window();
                            }
                        } else if ws.request_quit(window, cx) {
                            quit_app(cx);
                        }
                    },
                )),
            )
    }

    /// Invisible 5 px handles on the window edges for resizing, only with client-side decorations.
    pub(super) fn csd_resize_edges(
        &self,
        win: strips::WinId,
        window: &Window,
    ) -> Option<impl IntoElement + use<>> {
        // Windows resizes a window without its title bar by itself.
        if !matches!(window.window_decorations(), Decorations::Client { .. })
            || window.is_maximized()
        {
            return None;
        }
        const E: f32 = 5.0;
        let edge = |id: &'static str, e: ResizeEdge, cursor: CursorStyle| {
            let arrows = self.arrows_at.clone();
            div().id(id).absolute().cursor(cursor).on_mouse_down(
                MouseButton::Left,
                move |ev, window, cx| {
                    // The arrow of a hidden panel is at the window's edge, too.
                    if Self::on_arrow(&arrows, win, ev.position) {
                        return;
                    }
                    cx.stop_propagation();
                    window.start_window_resize(e);
                },
            )
        };
        Some(
            div()
                .absolute()
                .inset_0()
                .child(
                    edge("rz-t", ResizeEdge::Top, CursorStyle::ResizeUpDown)
                        .top_0()
                        .left(px(E))
                        .right(px(E))
                        .h(px(E)),
                )
                .child(
                    edge("rz-b", ResizeEdge::Bottom, CursorStyle::ResizeUpDown)
                        .bottom_0()
                        .left(px(E))
                        .right(px(E))
                        .h(px(E)),
                )
                .child(
                    edge("rz-l", ResizeEdge::Left, CursorStyle::ResizeLeftRight)
                        .left_0()
                        .top(px(E))
                        .bottom(px(E))
                        .w(px(E)),
                )
                .child(
                    edge("rz-r", ResizeEdge::Right, CursorStyle::ResizeLeftRight)
                        .right_0()
                        .top(px(E))
                        .bottom(px(E))
                        .w(px(E)),
                )
                .child(
                    edge(
                        "rz-tl",
                        ResizeEdge::TopLeft,
                        CursorStyle::ResizeUpLeftDownRight,
                    )
                    .top_0()
                    .left_0()
                    .size(px(E)),
                )
                .child(
                    edge(
                        "rz-tr",
                        ResizeEdge::TopRight,
                        CursorStyle::ResizeUpRightDownLeft,
                    )
                    .top_0()
                    .right_0()
                    .size(px(E)),
                )
                .child(
                    edge(
                        "rz-bl",
                        ResizeEdge::BottomLeft,
                        CursorStyle::ResizeUpRightDownLeft,
                    )
                    .bottom_0()
                    .left_0()
                    .size(px(E)),
                )
                .child(
                    edge(
                        "rz-br",
                        ResizeEdge::BottomRight,
                        CursorStyle::ResizeUpLeftDownRight,
                    )
                    .bottom_0()
                    .right_0()
                    .size(px(E)),
                ),
        )
    }

    /// The "»" menu: the buttons that didn't fit, in bar order.
    pub(super) fn overflow_items(&self, from: usize) -> Vec<&'static str> {
        BUTTONS.iter().skip(from).map(|b| b.cmd).collect()
    }

    /// Settings, in sight in every state of the command bar: in the Tools menu alone people don't find it (a user's
    /// remark, 2026-12-25).
    fn settings_gear(cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let keys = crate::palette::commands()
            .into_iter()
            .find(|c| c.id == "a-settings")
            .map_or("", |c| c.shortcut);
        Self::bar_icon_button(
            "settings-gear",
            "gear",
            tr!("Settings  {keys}", keys = keys),
            cx,
        )
        .debug_selector(|| "settings-gear".into())
        .role(gpui::Role::Button)
        .aria_label(tr!(ctx = "button that opens the Settings tab", "Settings"))
        .on_click(cx.listener(|ws, _, window, cx| {
            ws.bar_peek = false;
            ws.open_settings(window, cx);
        }))
    }

    fn bar_icon_button(
        id: &'static str,
        icon_name: &'static str,
        tip: impl Into<gpui::SharedString>,
        _cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        focusable_flat(div().id(id))
            .w(px(ICON_BTN))
            .h(px(26.0))
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .rounded(px(size::R_MD))
            .cursor_pointer()
            .hover(|s| s.bg(c(color::HOVER)))
            .tooltip(crate::files_panel::tip(tip, &[]))
            .child(icon(icon_name, 16.0, color::TEXT_SECONDARY))
    }

    fn bar_sep() -> impl IntoElement {
        // R3 C3: in BORDER (SEPARATOR vanished on APP), 8 px clear each side: the row's 2 px gap + 6 px margin.
        div()
            .w(px(1.0))
            .h(px(16.0))
            .mx(px((SEP - 1.0) / 2.0 - ROW_GAP))
            .flex_none()
            .bg(c(color::BORDER))
    }
}

/// Where a menu opens: under the element for a keyboard click, under the pointer for a mouse click.
fn menu_anchor(ev: &gpui::ClickEvent) -> gpui::Point<gpui::Pixels> {
    match ev {
        gpui::ClickEvent::Keyboard(k) => k.bounds.bottom_left(),
        _ => gpui::point(ev.position().x - px(10.0), px(size::COMMAND_BAR)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// TAB_LOOK_R1 M6: every state of the bar has exactly one gear: the bar's (pinned or peeking) or the tab bar's.
    #[test]
    fn exactly_one_settings_gear_is_drawn() {
        for (pinned, peek) in [(true, false), (false, false), (false, true)] {
            let bar = usize::from(pinned || peek);
            assert_eq!(bar + usize::from(gear_in_tail(pinned, peek)), 1);
        }
    }

    fn input(avail: f32, menus: Option<f32>) -> (Vec<f32>, Vec<usize>, f32, Option<f32>) {
        let labels: Vec<f32> = BUTTONS
            .iter()
            .map(|b| (b.label)().len() as f32 * 7.0)
            .collect();
        let groups: Vec<usize> = BUTTONS.iter().map(|b| b.group).collect();
        (labels, groups, avail, menus)
    }

    fn run(avail: f32, menus: Option<f32>, labels_on: bool) -> Fit {
        let (l, g, avail, menus) = input(avail, menus);
        fit(&FitInput {
            avail,
            lead: if menus.is_none() {
                TRAFFIC_LIGHTS_W
            } else {
                0.0
            },
            menus,
            label_w: &l,
            groups: &g,
            search_text_w: 100.0,
            trailing: ICON_BTN,
            labels_on,
        })
    }

    #[test]
    fn wide_windows_show_everything() {
        let f = run(2400.0, Some(300.0), true);
        assert_eq!(
            f,
            Fit {
                search_text: true,
                labels: [true; GROUPS],
                menus_folded: false,
                visible: BUTTONS.len()
            }
        );
    }

    #[test]
    fn narrowing_drops_labels_from_the_right_then_search_text_then_menus_then_buttons() {
        let mut last = run(4000.0, Some(300.0), true);
        let rank = |f: &Fit| {
            (
                f.search_text as u32,
                f.labels.iter().filter(|l| **l).count() as u32,
                (!f.menus_folded) as u32,
                f.visible as u32,
            )
        };
        for w in (300..4000).rev().step_by(10) {
            let f = run(w as f32, Some(300.0), true);
            assert!(rank(&f) <= rank(&last), "{w}: {f:?} after {last:?}");
            // Labels always drop from the right: a group never shows a label when a group to its left lost it.
            for g in 1..GROUPS {
                assert!(!f.labels[g] || f.labels[g - 1], "{w}: {f:?}");
            }
            assert!(
                f.search_text || f.labels == [false; GROUPS],
                "{w}: the search text goes after the labels: {f:?}"
            );
            if f.visible < BUTTONS.len() {
                assert!(
                    f.menus_folded && !f.search_text && f.labels == [false; GROUPS],
                    "{w}: {f:?}"
                );
            }
            last = f;
        }
    }

    #[test]
    fn labels_off_is_honoured_at_any_width() {
        assert_eq!(run(4000.0, None, false).labels, [false; GROUPS]);
    }

    #[test]
    fn at_the_minimum_window_width_something_always_fits() {
        // 480 px is the minimum window width; the bar must still offer the menus (☰) and the palette.
        let f = run(480.0, Some(300.0), true);
        assert!(f.menus_folded);
        let f = run(480.0, None, true);
        assert!(!f.search_text);
    }

    #[test]
    fn search_field_names_its_scope_and_fits_text_and_shortcut() {
        assert_eq!(search_label(), "Search tabs, hosts or commands");
        assert_eq!(search_field_w(10.0), SEARCH_W);
        // A long label widens the field: padding, icon, text and keycaps all inside it.
        let caps = search_caps_w(crate::platform::keys(&["⌘", "K"], &["Ctrl", "⇧", "K"]));
        assert_eq!(caps, if crate::platform::IS_MAC { 34.0 } else { 70.0 });
        let w = search_field_w(200.0);
        assert!(w >= 2.0 * SEARCH_PAD + SEARCH_ICON + 200.0 + caps + 2.0 * LABEL_GAP);
    }

    #[test]
    fn files_button_names_the_focused_ssh_target() {
        let (on, tip) = files_button(Some(("admin@192.0.2.1", false)), false, "⌘⇧L");
        assert!(on);
        assert_eq!(tip, "Files for admin@192.0.2.1  ⌘⇧L");
        let (on, tip) = files_button(Some(("admin@fw via bastion", true)), true, "⌘⇧L");
        assert!(on);
        assert_eq!(tip, "Files for admin@fw via bastion (PROD)  ⌘⇧L");
    }

    #[test]
    fn files_button_is_greyed_without_an_ssh_pane_unless_the_panel_is_open() {
        let (on, tip) = files_button(None, false, "⌘⇧L");
        assert!(!on);
        assert_eq!(tip, "Select an SSH pane to open its files");
        // An open panel can always be closed.
        let (on, tip) = files_button(None, true, "⌘⇧L");
        assert!(on);
        assert!(tip.starts_with("Hide the Files panel. Select an SSH pane"));
    }

    #[test]
    fn every_button_is_a_known_command_and_ids_are_unique() {
        let cmds = crate::palette::commands();
        let mut ids: Vec<&str> = BUTTONS.iter().map(|b| b.id).collect();
        ids.extend(MENU_IDS);
        let n = ids.len();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), n);
        for b in &BUTTONS {
            assert!(
                cmds.iter().any(|c| c.id == b.cmd),
                "{} is not in the command table",
                b.cmd
            );
        }
    }
}

/// How a title-bar-like area ([`Workspace::window_drag_area`]) moves the window (BUG-130, issue #287).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DragAreaBehaviour {
    /// Marked as the window's caption (`WindowControlArea::Drag`): the OS runs the move, the double-click and the
    /// system menu itself. Only the Windows backend reads the marking.
    pub(crate) native_caption: bool,
    /// The app's own mouse handlers: a press then a move calls `start_window_move`, a double-click zooms. GPUI's
    /// Windows backend does nothing on `start_window_move`, and handling the double-click there too would maximize
    /// the window and restore it again at once.
    pub(crate) start_move: bool,
}

impl DragAreaBehaviour {
    pub(crate) const fn for_platform(windows: bool) -> Self {
        Self {
            native_caption: windows,
            start_move: !windows,
        }
    }
}

#[cfg(test)]
mod drag_area_tests {
    use super::DragAreaBehaviour;

    /// REG-187 (BUG-130, issue #287): on Windows the drag areas are the OS caption, so a press there starts Windows'
    /// own move (GPUI has no `start_window_move` on Windows) and a double-click maximizes once; on macOS and Linux
    /// the app's handlers move and zoom the window, as before.
    #[test]
    fn windows_moves_the_window_by_the_native_caption() {
        let win = DragAreaBehaviour::for_platform(true);
        assert!(win.native_caption, "Windows: HTCAPTION hit test");
        assert!(
            !win.start_move,
            "Windows: no start_window_move / double-click handler"
        );
        let other = DragAreaBehaviour::for_platform(false);
        assert!(
            other.start_move && !other.native_caption,
            "macOS/Linux: {other:?}"
        );
        assert_eq!(
            DragAreaBehaviour::for_platform(crate::platform::IS_WINDOWS),
            if cfg!(target_os = "windows") {
                win
            } else {
                other
            },
        );
    }
}
