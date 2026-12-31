//! When the Files dock opens by itself (owner request: "sftp have to open automatically when its a linux").
//!
//! With "Open Files automatically" on, every SSH pane quietly tries SFTP on its own connection once its shell is up
//! (built-in engine: after the shell opens; system ssh: after the terminal's first frame, then the engine waits for
//! the signed-in control master). SFTP availability is the only signal: nothing is inferred from prompt or banner
//! text (ENGINEERING_RULES §5).
//!
//! **The dock never appears or disappears behind a running program (BUG-075, UI_SPEC §2).** The answer to "does
//! this server have SFTP" arrives a moment *after* the shell started, and the dock is a layout column: showing it
//! then made the terminal narrower under whatever was already running (vim, top, a router's pager) and sent it a
//! window-size change. So the automatic rule is read only at moments the user acts, never when SFTP answers:
//! - **At tab open the column is reserved** if this saved session had SFTP the last time it answered
//!   ([`seen_after`]). The terminal gets its final width before the shell exists; Files fills in beside it
//!   ("Waiting for the terminal to sign in", then the listing).
//! - A session that never answered, or answered "no SFTP" (switch, router, firewall), opens with **no column**, so a
//!   device never shows an empty one. If SFTP then comes up (a server's first connection), the status bar says
//!   "Files ready" and the dock opens the next time the user comes to the tab, or at once with the Files shortcut.
//! - A reserved column whose SFTP turns out missing or failed stays (it says why, with Try again) until the user
//!   comes to the tab again; then it closes.
//!
//! "The user acts" = the tab is activated, another pane of a split takes the keyboard, or the setting is switched
//! ([`decide`]). The dock still follows the active tab: closed on local, telnet, serial and tool tabs, unless the
//! user toggled it on that tab.

/// A pane's SFTP, as far as the dock is concerned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sftp {
    /// No Files panel for this pane (not SSH, or not started).
    None,
    /// Waiting for the terminal's sign-in or the SFTP handshake.
    Pending,
    Up,
    /// Was up, then the connection or channel went: the dock stays so the user sees why and can reconnect.
    Lost,
    /// Never came up (not signed in in time, channel failure): quiet, like `Missing`.
    Failed,
    /// The server has no SFTP subsystem or refused it (switch, router, firewall).
    Missing,
}

/// What the dock rule knows about the active tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActiveTab {
    /// Home, credentials, tunnels, network tools, about.
    Other,
    Terminal {
        /// The user toggled the dock on this pane (wins over the automatic rule).
        choice: Option<bool>,
        /// What the automatic rule said the last time the user acted on this pane ([`decide`]). SFTP's own state
        /// is deliberately not here: it changes in the background, and the dock must not.
        decided: bool,
    },
}

/// The automatic rule, read when a pane opens (`sftp` is [`Sftp::None`]) and whenever the user acts on it (module
/// docs). `had_sftp`: the pane's saved session had SFTP the last time it answered.
pub fn decide(sftp: Sftp, had_sftp: bool) -> bool {
    match sftp {
        Sftp::Up | Sftp::Lost => true,
        // Not known yet: the column is kept for a server that had it, so the answer changes nothing.
        Sftp::None | Sftp::Pending => had_sftp,
        Sftp::Failed | Sftp::Missing => false,
    }
}

/// SFTP is up on a pane whose dock is closed only because the rule hasn't been read since, or because the user
/// closed the dock last time (`hidden`): the status bar says "Files ready" (a text change in a fixed row, no
/// layout change).
pub fn ready_hint(auto: bool, hidden: bool, tab: ActiveTab, sftp: Sftp) -> bool {
    auto && sftp == Sftp::Up
        && matches!(
            tab,
            ActiveTab::Terminal {
                choice: None,
                decided,
            } if !decided || hidden
        )
}

/// The least a user can make the dock, the most of the row it gets, and what the terminals beside it keep.
const DOCK_MIN: f32 = 240.0;
const DOCK_SHARE: f32 = 0.6;
const TERMINAL_MIN: f32 = 320.0;

/// The open dock's width in a row `area` px wide, for the width the user `set` (SESS-136). The set width is kept when a
/// narrow row can't give it, so it comes back with the room.
pub fn dock_width(area: f32, set: Option<f32>) -> f32 {
    match set {
        None => (area * 0.45).min(380.0),
        Some(w) => {
            let least = dock_least(area);
            let most = (area * DOCK_SHARE).min(area - TERMINAL_MIN);
            w.clamp(least, most.max(least))
        }
    }
}

/// The least it is dragged to there; less than that is closed.
pub fn dock_least(area: f32) -> f32 {
    (area * 0.45).min(DOCK_MIN)
}

/// At most this many sessions are remembered as having SFTP (ids only; the oldest is forgotten first).
pub const SEEN_MAX: usize = 4096;

/// What an SFTP answer teaches about saved session `id`: up = it has SFTP, refused = it doesn't; anything else
/// (pending, a failed sign-in, a lost connection) says nothing. Returns whether `seen` changed (then it is saved).
pub fn seen_after(seen: &mut Vec<String>, id: &str, sftp: Sftp) -> bool {
    let known = seen.iter().any(|s| s == id);
    match sftp {
        Sftp::Up if !known => {
            seen.push(id.to_string());
            if seen.len() > SEEN_MAX {
                let extra = seen.len() - SEEN_MAX;
                seen.drain(..extra);
            }
            true
        }
        Sftp::Missing if known => {
            seen.retain(|s| s != id);
            true
        }
        _ => false,
    }
}

/// Whether the dock is shown. `auto` = the "Open Files automatically" setting; `manual` = the user's global toggle,
/// used for every tab when `auto` is off and for non-terminal tabs when it is on. `hidden`: the user closed the dock
/// by hand the last time (issue #212 item 5), so a pane without its own choice keeps it closed instead of
/// following the automatic rule, in every tab and after a restart, until the user opens it again.
pub fn dock_open(auto: bool, manual: bool, hidden: bool, tab: ActiveTab) -> bool {
    if !auto {
        return manual;
    }
    match tab {
        ActiveTab::Other => manual,
        ActiveTab::Terminal {
            choice: Some(open), ..
        } => open,
        ActiveTab::Terminal {
            choice: None,
            decided,
        } => decided && !hidden,
    }
}

/// "Open Files automatically" for one saved session (issue #348): its own choice when it has one (a switch without
/// SFTP: off; one server among devices: on), else the Settings value. Panes without a saved session follow Settings.
pub fn for_session(global: bool, session: Option<bool>) -> bool {
    session.unwrap_or(global)
}

/// Which panes try SFTP by themselves: SSH only (either engine). Local shells, Mosh, telnet and serial never do.
pub fn tries_sftp(identity: &crate::terminal_view::Identity) -> bool {
    matches!(identity, crate::terminal_view::Identity::Ssh(_))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A pane the user is looking at for the first time since `sftp` became what it is.
    fn term(sftp: Sftp) -> ActiveTab {
        ActiveTab::Terminal {
            choice: None,
            decided: decide(sftp, false),
        }
    }

    const ALL: [Sftp; 6] = [
        Sftp::None,
        Sftp::Pending,
        Sftp::Up,
        Sftp::Lost,
        Sftp::Failed,
        Sftp::Missing,
    ];

    /// The terminal's columns in a 1440 px window with the sidebar closed and 8 px cells, from the width
    /// `Workspace::main_width` leaves it.
    fn cols(dock: bool) -> u32 {
        let taken = if dock { dock_width(1440.0, None) } else { 0.0 };
        ((1440.0 - taken) / 8.0) as u32
    }

    /// One SSH pane as the workspace keeps it: `decided` is written when the pane opens and when the user acts,
    /// never when SFTP answers.
    struct PaneModel {
        had_sftp: bool,
        decided: bool,
        sftp: Sftp,
    }

    impl PaneModel {
        /// `Workspace::wire_pane`.
        fn open(had_sftp: bool) -> PaneModel {
            PaneModel {
                had_sftp,
                decided: decide(Sftp::None, had_sftp),
                sftp: Sftp::None,
            }
        }
        /// `FilesEvent::SftpChanged`: the workspace only learns from it (`Workspace::sftp_changed`).
        fn sftp_answers(&mut self, sftp: Sftp) {
            self.sftp = sftp;
        }
        /// `Workspace::settle_dock`: the user came to this tab.
        fn user_acts(&mut self) {
            self.decided = decide(self.sftp, self.had_sftp);
        }
        fn dock(&self) -> bool {
            dock_open(
                true,
                false,
                false,
                ActiveTab::Terminal {
                    choice: None,
                    decided: self.decided,
                },
            )
        }
    }

    #[test]
    fn the_dock_keeps_the_users_width_and_leaves_the_terminal_room() {
        assert_eq!(dock_width(1440.0, None), 380.0, "as before");
        assert_eq!(dock_width(800.0, None), 360.0);
        assert_eq!(dock_width(1440.0, Some(500.0)), 500.0);
        assert_eq!(dock_width(1440.0, Some(5000.0)).round(), 864.0, "60 %");
        assert_eq!(dock_width(1440.0, Some(10.0)), 240.0);
        assert_eq!(dock_width(700.0, Some(500.0)), 380.0, "320 px stay");
        // Too narrow for both: never more than it would take by itself.
        assert_eq!(dock_width(400.0, Some(500.0)), 180.0);
        assert_eq!(dock_width(400.0, None), 180.0);
    }

    /// BUG-075: the dock used to open by itself a moment after the shell started, which made the terminal narrower
    /// under vim, top or a router's pager. Whatever SFTP answers, in whatever order, the terminal keeps the columns
    /// it had when the tab opened, until the user acts.
    #[test]
    fn auto_open_never_changes_the_terminal_size_after_the_shell_starts() {
        for had_sftp in [false, true] {
            // Every chain of three background answers after the shell is up (216 per case).
            for a in ALL {
                for b in ALL {
                    for c in ALL {
                        let mut pane = PaneModel::open(had_sftp);
                        let at_open = cols(pane.dock());
                        for answer in [Sftp::Pending, a, b, c] {
                            pane.sftp_answers(answer);
                            assert_eq!(
                                cols(pane.dock()),
                                at_open,
                                "had_sftp={had_sftp}: {answer:?} (of {a:?}, {b:?}, {c:?}) resized the terminal"
                            );
                        }
                    }
                }
            }
        }
        assert_ne!(cols(true), cols(false), "the dock does take columns");
    }

    #[test]
    fn a_session_that_had_sftp_gets_its_column_when_the_tab_opens() {
        // A Linux server opened before: the dock is there from the first frame, and SFTP coming up changes nothing.
        let mut pane = PaneModel::open(true);
        assert!(pane.dock());
        pane.sftp_answers(Sftp::Up);
        assert!(pane.dock());
        pane.user_acts();
        assert!(pane.dock());
        // It lost SFTP since (rebuilt as an appliance): the column stays, saying why, until the user comes back.
        let mut pane = PaneModel::open(true);
        pane.sftp_answers(Sftp::Missing);
        assert!(pane.dock());
        pane.user_acts();
        assert!(!pane.dock());
    }

    #[test]
    fn a_device_never_gets_an_empty_column_and_a_new_server_gets_files_on_the_next_visit() {
        // A switch, first connection or tenth: no column at open, none after it refused SFTP, none on a later visit.
        let mut pane = PaneModel::open(false);
        assert!(!pane.dock());
        pane.sftp_answers(Sftp::Missing);
        pane.user_acts();
        assert!(!pane.dock());
        // A server's first connection: nothing moves when SFTP comes up; the status bar says Files are ready...
        let mut pane = PaneModel::open(false);
        pane.sftp_answers(Sftp::Up);
        assert!(!pane.dock());
        let tab = ActiveTab::Terminal {
            choice: None,
            decided: pane.decided,
        };
        assert!(ready_hint(true, false, tab, pane.sftp));
        // ...and the dock opens when the user comes to the tab again.
        pane.user_acts();
        assert!(pane.dock());
        let tab = ActiveTab::Terminal {
            choice: None,
            decided: pane.decided,
        };
        assert!(
            !ready_hint(true, false, tab, pane.sftp),
            "open: nothing to hint"
        );
        // No hint with the setting off, where the user closed the dock on this tab, or before SFTP is up.
        let closed = ActiveTab::Terminal {
            choice: None,
            decided: false,
        };
        assert!(!ready_hint(false, false, closed, Sftp::Up));
        assert!(!ready_hint(true, false, closed, Sftp::Pending));
        assert!(!ready_hint(true, false, ActiveTab::Other, Sftp::Up));
        let by_hand = ActiveTab::Terminal {
            choice: Some(false),
            decided: false,
        };
        assert!(!ready_hint(true, false, by_hand, Sftp::Up));
    }

    #[test]
    fn sessions_with_sftp_are_remembered_by_id_and_capped() {
        let mut seen = Vec::new();
        for quiet in [Sftp::None, Sftp::Pending, Sftp::Failed, Sftp::Lost] {
            assert!(!seen_after(&mut seen, "web01", quiet), "{quiet:?}");
        }
        assert!(seen.is_empty());
        assert!(seen_after(&mut seen, "web01", Sftp::Up));
        assert!(!seen_after(&mut seen, "web01", Sftp::Up), "known: no write");
        // A failed sign-in or a dropped connection is not "no SFTP".
        assert!(!seen_after(&mut seen, "web01", Sftp::Failed));
        assert!(!seen_after(&mut seen, "web01", Sftp::Lost));
        assert_eq!(seen, ["web01"]);
        // The server refused the subsystem: forgotten, so the next tab opens without a column.
        assert!(seen_after(&mut seen, "web01", Sftp::Missing));
        assert!(seen.is_empty());
        assert!(!seen_after(&mut seen, "sw01", Sftp::Missing), "never known");
        for i in 0..SEEN_MAX + 3 {
            seen_after(&mut seen, &format!("s{i}"), Sftp::Up);
        }
        assert_eq!(seen.len(), SEEN_MAX);
        assert_eq!(seen[0], "s3", "the oldest go first");
    }

    /// The workspace's part of BUG-075: an SFTP answer only teaches the session and repaints; the automatic rule is
    /// written where the user acts.
    #[test]
    fn the_workspace_reads_the_rule_only_when_the_user_acts() {
        let ws = include_str!("workspace.rs");
        let body = |name: &str| {
            ws.split(&format!("fn {name}("))
                .nth(1)
                .and_then(|b| b.split("\n    fn ").next())
                .unwrap_or_else(|| panic!("fn {name}"))
                .to_string()
        };
        assert!(body("wire_files").contains("FilesEvent::SftpChanged => ws.sftp_changed("));
        let changed = body("sftp_changed");
        assert!(
            !changed.contains("auto_dock"),
            "an answer never moves the dock"
        );
        assert!(!changed.contains("settle_dock"));
        assert!(body("settle_dock").contains("crate::files_auto::decide("));
        assert_eq!(
            ws.matches("crate::files_auto::decide(").count(),
            2,
            "the rule is read when a pane opens (wire_pane) and when the user acts (settle_dock)"
        );
        assert!(body("wire_pane").contains("crate::files_auto::decide("));
        assert!(body("activate").contains("self.settle_dock(s, cx);"));
        assert!(body("focus_pane").contains("self.settle_dock(s, cx);"));
        assert!(
            body("main_width").contains("self.dock_space(")
                && include_str!("side_handle.rs").contains("files_auto::dock_width("),
            "the terminal's width is the one the test measures"
        );
    }

    /// Issue #348: a session's own choice wins over Settings both ways; without one, Settings decides. The workspace
    /// reads it for the pane's session wherever it used to read the global setting alone.
    #[test]
    fn a_sessions_own_choice_wins_over_settings() {
        assert!(!for_session(true, Some(false)), "a switch with Files off");
        assert!(for_session(false, Some(true)), "a server with Files on");
        assert!(for_session(true, None) && !for_session(false, None));
        let ws = include_str!("workspace.rs");
        let body = |name: &str| {
            ws.split(&format!("fn {name}("))
                .nth(1)
                .and_then(|b| b.split("\n    fn ").next())
                .unwrap_or_else(|| panic!("fn {name}"))
                .to_string()
        };
        assert!(body("auto_files").contains("if !auto ||"));
        assert!(body("dock_visible").contains("self.active_files_auto(s)"));
        assert!(body("files_ready").contains("self.active_files_auto(s)"));
        assert_eq!(
            ws.matches("self.auto_files(").count(),
            ws.matches("self.session_files_auto(").count() - 1,
            "every automatic SFTP start reads the pane's session (and active_files_auto reads it once)"
        );
    }

    #[test]
    fn the_dock_opens_only_where_sftp_is_up() {
        assert!(
            dock_open(true, false, false, term(Sftp::Up)),
            "Linux/Unix server: opens"
        );
        assert!(
            dock_open(true, false, false, term(Sftp::Lost)),
            "stays to show the disconnect"
        );
        for quiet in [Sftp::None, Sftp::Pending, Sftp::Failed, Sftp::Missing] {
            assert!(
                !dock_open(true, false, false, term(quiet)),
                "{quiet:?} keeps it closed"
            );
        }
        // A server that had SFTP last time keeps its column while the answer is on its way, and only then.
        for (sftp, open) in [
            (Sftp::None, true),
            (Sftp::Pending, true),
            (Sftp::Up, true),
            (Sftp::Lost, true),
            (Sftp::Failed, false),
            (Sftp::Missing, false),
        ] {
            assert_eq!(decide(sftp, true), open, "{sftp:?}");
        }
        assert!(
            !dock_open(true, false, false, ActiveTab::Other),
            "tool tabs: closed"
        );
    }

    #[test]
    fn a_refused_subsystem_keeps_the_dock_closed_without_an_error() {
        // A switch: SFTP refused. No dock, so no error state is ever shown by itself...
        assert!(!dock_open(true, false, false, term(Sftp::Missing)));
        // ...even if the global toggle was left on in another mode: the automatic rule decides per tab.
        assert!(!dock_open(true, true, false, term(Sftp::Missing)));
        // Only an explicit toggle on that tab opens it (and then the panel shows its calm "no SFTP" state).
        let chosen = ActiveTab::Terminal {
            choice: Some(true),
            decided: false,
        };
        assert!(dock_open(true, false, false, chosen));
    }

    /// REG-192 (BUG-134, issue #212 item 5): closed by hand, the dock stays closed on every pane without a choice of
    /// its own (other tabs, new tabs, after a restart: the flag is saved), though their servers have SFTP; the status
    /// bar still says "Files ready". A pane's own choice still wins, and with the flag cleared (opened by hand) the
    /// automatic rule is back.
    #[test]
    fn closed_by_hand_the_dock_stays_closed_on_other_tabs() {
        let sftp_tab = term(Sftp::Up);
        assert!(dock_open(true, false, false, sftp_tab), "the rule opens it");
        assert!(
            !dock_open(true, false, true, sftp_tab),
            "closed by hand last time"
        );
        assert!(!dock_open(true, false, true, term(Sftp::Pending)));
        assert!(ready_hint(true, true, sftp_tab, Sftp::Up), "Files ready");
        assert!(!ready_hint(true, true, sftp_tab, Sftp::Pending));
        let chosen = ActiveTab::Terminal {
            choice: Some(true),
            decided: true,
        };
        assert!(
            dock_open(true, false, true, chosen),
            "a pane's own choice wins"
        );
        assert!(
            !ready_hint(true, true, chosen, Sftp::Up),
            "open: nothing to hint"
        );
        // With "Open Files automatically" off the flag means nothing: the global toggle rules.
        assert!(dock_open(false, true, true, sftp_tab));
        assert!(!dock_open(false, false, true, sftp_tab));
    }

    #[test]
    fn an_explicit_choice_on_a_tab_wins() {
        let closed = ActiveTab::Terminal {
            choice: Some(false),
            decided: true,
        };
        assert!(
            !dock_open(true, false, false, closed),
            "closed by hand on a Linux tab"
        );
        let open_local = ActiveTab::Terminal {
            choice: Some(true),
            decided: false,
        };
        assert!(
            dock_open(true, false, false, open_local),
            "opened by hand on a local tab"
        );
        assert!(
            dock_open(true, true, false, ActiveTab::Other),
            "opened by hand on a tool tab"
        );
    }

    #[test]
    fn with_auto_off_the_global_toggle_rules() {
        for tab in [term(Sftp::Up), term(Sftp::Missing), ActiveTab::Other] {
            assert!(!dock_open(false, false, false, tab));
            assert!(dock_open(false, true, false, tab));
        }
        let chosen = ActiveTab::Terminal {
            choice: Some(true),
            decided: true,
        };
        assert!(
            !dock_open(false, false, false, chosen),
            "per-tab choices only apply in auto mode"
        );
    }

    #[test]
    fn only_ssh_tabs_try_sftp() {
        use crate::terminal_view::Identity;
        let ssh = crate::connect::parse("alice@db01").expect("target");
        assert!(tries_sftp(&Identity::Ssh(ssh)));
        let others = [
            Identity::Local {
                shell: "zsh".into(),
            },
            Identity::Telnet {
                host: "sw01".into(),
                port: 23,
                via: None,
            },
            Identity::Serial {
                port: "/dev/cu.usbserial".into(),
                settings: "9600 8N1".into(),
                break_len: std::time::Duration::from_millis(250),
            },
        ];
        for id in &others {
            assert!(!tries_sftp(id), "{id:?}");
        }
    }
}
