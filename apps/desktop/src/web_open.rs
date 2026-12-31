//! Opening web sessions from the workspace (PROTO-008, issue #301): one press opens the session's web tab (a PROD
//! session over HTTP takes two), bulk open makes tabs that wait for their own press, Copy user, and the cap on live
//! pages. The rules live in [`crate::web_session`] and [`crate::web_tab`]; this is the wiring. Every note is a
//! toast: it takes no focus and resizes nothing (review M9). No other program is ever started (tab review S7).

use super::*;
use crate::web_session::{self, Press};
use crate::web_tab::{WebTab, WebTabEvent};

/// The setting's id (settings_page.rs): a policy that locks it turns web pages off, never on.
pub(super) const SETTING: &str = "web_pages";

/// Whether web sessions show pages at all: the user's setting, or a policy lock (which can only tighten).
pub(super) fn pages_allowed(setting: bool, locked: bool) -> bool {
    setting && !locked
}

impl Workspace {
    fn web_pages_allowed(&self) -> bool {
        let locked = settings_page::Policy::current().lock_of(SETTING).is_some();
        pages_allowed(self.web_pages, locked)
    }

    /// The switch in Settings was pressed or reset: open pages close, or can be loaded again.
    pub(super) fn sync_web_pages(&mut self, cx: &mut Context<Self>) {
        let allowed = self.web_pages_allowed();
        for t in &self.tabs {
            if let Tab::Web(v) = t {
                v.update(cx, |t, cx| t.allow(allowed, cx));
            }
        }
    }

    /// Opens a web session after one press of Open (double-click, Enter, the menu, the palette): its tab, loaded. A
    /// PROD session over HTTP arms on the first press.
    pub(crate) fn open_web(&mut self, entry: &Entry, window: &mut Window, cx: &mut Context<Self>) {
        match self.web.press(entry) {
            Press::Armed(text) | Press::Refused(text) => self.push_hint(text, cx),
            Press::Open(_) => {
                let tab = self.web_tab_for(entry, window, cx);
                tab.update(cx, |t, cx| {
                    // Opening asked already.
                    t.team_answered();
                    t.start(window, cx)
                });
            }
        }
    }

    /// Bulk open's web sessions (review S3): each gets a tab that waits for its own Load page (W13), except PROD,
    /// which is named in one note, and invalid addresses.
    pub(super) fn open_web_many(
        &mut self,
        entries: &[Entry],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (go, prod, bad) = web_session::bulk(entries);
        // Web tabs open in the main window (issue #342).
        let first = self.strip_range(MAIN_STRIP).end;
        for r in go {
            if !self.is_open(&r.id, cx)
                && let Some(e) = self.entry_by_id(&r.id).cloned()
            {
                self.web_tab_at_end(&e, window, cx);
            }
        }
        if self.strip_range(MAIN_STRIP).end > first {
            self.activate(first, window, cx);
        }
        if let Some(note) = web_session::bulk_note(&prod, &bad) {
            self.push_hint(note, cx);
        }
    }

    /// The session's open web tab, shown; or a new cold one at the end of the tab bar, shown.
    fn web_tab_for(
        &mut self,
        entry: &Entry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<WebTab> {
        if let Some((i, t)) = self.tabs.iter().enumerate().find_map(|(i, t)| match t {
            Tab::Web(v) if v.read(cx).entry_id == entry.id && self.tab_leads_to(t, entry, cx) => {
                Some((i, v.clone()))
            }
            _ => None,
        }) {
            self.activate(i, window, cx);
            return t;
        }
        let t = self.web_tab_at_end(entry, window, cx);
        self.activate(self.strip_range(MAIN_STRIP).end - 1, window, cx);
        t
    }

    /// A new cold web tab of `entry` at the end of the tab bar, not shown (restore and bulk open use it too).
    pub(super) fn web_tab_at_end(
        &mut self,
        entry: &Entry,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<WebTab> {
        let supported = self.web_supported;
        let allowed = self.web_pages_allowed();
        let view = cx.new(|cx| {
            let mut t = WebTab::new(entry, supported, cx);
            t.allow(allowed, cx);
            t
        });
        // Handled in the main window, where web tabs are drawn (issue #342, Fable M1).
        let sub = self.hub_subscribe(&view, cx, |ws, v, ev: &WebTabEvent, window, cx| match ev {
            WebTabEvent::Live => ws.web_went_live(v.entity_id().as_u64(), window, cx),
            WebTabEvent::CopyUser(id) => {
                if let Some(e) = ws.entry_by_id(id).cloned() {
                    ws.copy_web_user(e, window, cx);
                }
            }
            WebTabEvent::TeamAsks(id) => {
                let resume = teams_ask::Resume::Web(v.entity_id());
                ws.team_question(id, resume, window, cx);
            }
            WebTabEvent::Toast(text) => ws.push_toast(text.clone(), cx),
            WebTabEvent::EditSession(id) => {
                ws.open_editor(Some(id.clone()), Vec::new(), window, cx)
            }
        });
        self._subs.push(sub);
        self.web_ids.insert(view.entity_id(), entry.id.clone());
        self.push_tab(MAIN_STRIP, Tab::Web(view.clone()));
        view
    }

    /// A page went live: it counts against the cap; the oldest live page not on screen is unloaded (W14).
    fn web_went_live(&mut self, id: u64, _window: &mut Window, cx: &mut Context<Self>) {
        // Every window's shown tab (issue #342).
        let keep: Vec<u64> = std::iter::once(id)
            .chain(
                (0..self.strips.len())
                    .filter_map(|s| self.tabs.get(self.active_of(s)).map(|t| t.key())),
            )
            .collect();
        for gone in self.web_live.admit(id, &keep) {
            if let Some(v) = self.tabs.iter().find_map(|t| match t {
                Tab::Web(v) if v.entity_id().as_u64() == gone => Some(v.clone()),
                _ => None,
            }) {
                v.update(cx, |t, cx| t.unload(cx));
            }
        }
    }

    /// "Copy user" of a web session (review S4): its credential's user name when one is attached, else the session's
    /// own; an ordinary copy (no timer, no marks). A credential not read yet is read off the UI thread first.
    pub(super) fn copy_web_user(&mut self, e: Entry, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = e.credential.clone()
            && !crate::vault_io::is_cached(&id)
        {
            self.read_credentials_then(e, vec![id], window, cx, |ws, e, _, cx| {
                ws.copy_web_user_now(e, cx)
            });
            return;
        }
        self.copy_web_user_now(&e, cx);
    }

    fn copy_web_user_now(&mut self, e: &Entry, cx: &mut Context<Self>) {
        let from_credential = e
            .credential
            .as_deref()
            .and_then(crate::vault_io::cached)
            .and_then(|c| c.username);
        let name = e.name.clone();
        match web_session::user_to_copy(e, from_credential.as_deref()) {
            Ok(user) => {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(user));
                crate::web_clip::own_copy();
                self.push_toast(tr!("Copied the user name of \"{name}\".", name = name), cx);
            }
            // Nothing to copy, or a value that isn't safe to paste (code review C1): the clipboard is left alone.
            Err(text) => self.push_hint(text, cx),
        }
    }
}

/// PROTO-008 in the real workspace, in a throw-away profile. The test platform records any URL the app asks the
/// system to open: every step checks that nothing was.
#[cfg(test)]
mod web_ui_tests {
    use super::super::hosts_ui_tests::{in_profile, profile};
    use super::*;
    use crate::session_tree::Key;
    use gpui::{Entity, TestAppContext, VisualTestContext};

    fn add_web(name: &str, url: &str, env: Option<&str>) -> String {
        let data = myxterm_sessions::data_dir().expect("data dir");
        let mut store = Store::load(data.join("sessions.toml")).expect("store");
        let mut e = Entry {
            name: name.into(),
            kind: Kind::Web,
            user: Some("admin".into()),
            environment: env.map(str::to_string),
            folder: vec!["Web".into()],
            ..Entry::default()
        };
        // The store derives `host` from the address (code review S2); an invalid address is kept as typed.
        e.web.url = url.into();
        store.add(e).expect("add")
    }

    fn open(cx: &mut TestAppContext) -> (Entity<Workspace>, &mut VisualTestContext) {
        let (ws, cx) = cx.add_window_view(Workspace::new);
        cx.simulate_resize(gpui::size(px(1024.0), px(700.0)));
        cx.run_until_parked();
        (ws, cx)
    }

    fn enter_on(ws: &Entity<Workspace>, id: &str, cx: &mut VisualTestContext) {
        ws.update_in(cx, |ws, window, cx| {
            ws.refresh_tree();
            ws.set_cursor(Some(Key::Session(id.to_string())));
            window.focus(&ws.tree.focus, cx);
        });
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
    }

    fn toasts(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<String> {
        ws.read_with(cx, |ws, _| {
            ws.toasts.iter().map(|t| t.text.clone()).collect()
        })
    }

    /// A terminal pane with the keyboard (a Telnet view that never connects), as in the disclosure tests.
    fn terminal_tab(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Entity<TerminalView> {
        let term = ws.update_in(cx, |ws, window, cx| {
            let spec = StreamSpec {
                connecting: None,
                connect: Box::new(|| {
                    loop {
                        std::thread::park();
                    }
                }),
            };
            let view = TerminalView::open_stream_seeded(
                spec,
                Identity::Telnet {
                    host: "127.0.0.1".into(),
                    port: 23,
                    via: None,
                },
                b"",
                cx,
            )
            .expect("view");
            let pane = Pane {
                view: view.clone(),
                session: None,
                files: None,
                conn: None,
                link: None,
                dock: Some(false),
                auto_dock: false,
                member: Member::IDLE,
                guard: Guard::None,
                prod_cluster: false,
            };
            ws.push_tab(MAIN_STRIP, Tab::Terminal(TermTab::single(pane, cx)));
            let i = ws.tabs.len() - 1;
            ws.activate(i, window, cx);
            view
        });
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        term
    }

    fn web_tabs(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<Entity<WebTab>> {
        ws.read_with(cx, |ws, _| {
            ws.tabs
                .iter()
                .filter_map(|t| match t {
                    Tab::Web(v) => Some(v.clone()),
                    _ => None,
                })
                .collect()
        })
    }

    fn loads(t: &Entity<WebTab>, cx: &mut VisualTestContext) -> Vec<String> {
        t.read_with(cx, |t, _| {
            t.log
                .as_ref()
                .map_or(Vec::new(), |l| l.borrow().loads.clone())
        })
    }

    #[test]
    fn enter_opens_a_web_session_in_its_tab_and_prod_http_takes_two_presses() {
        in_profile("workspace::web_open::web_ui_tests::web_child");
    }

    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by enter_opens_a_web_session_in_its_tab_and_prod_http_takes_two_presses"]
    fn web_child(cx: &mut TestAppContext) {
        profile(0);
        let lab = add_web(
            "switch-web",
            "https://192.0.2.30:8443/ui?tab=1",
            Some("lab"),
        );
        let prod = add_web("core-web", "http://192.0.2.31/", Some("prod"));
        let bulk_lab = add_web("bulk-lab", "https://192.0.2.40/", Some("lab"));
        let bulk_prod_http = add_web("bulk-prod-http", "http://192.0.2.41/", Some("prod"));
        let bulk_prod_https = add_web("bulk-prod-https", "https://192.0.2.42/", Some("prod"));
        let bulk_bad = add_web("bulk-bad", "javascript:alert(1)", None);
        let eleven: Vec<String> = (0..11)
            .map(|i| {
                add_web(
                    &format!("many-{i:02}"),
                    &format!("https://192.0.2.{}/", 100 + i),
                    None,
                )
            })
            .collect();
        let (ws, cx) = open(cx);

        // Restore never loads a page (W13): the terminal pane plan refuses a web session, and a saved web tab comes
        // back as a cold web tab that loads nothing until its own Load page.
        let saved = myxterm_sessions::workspaces::SavedWorkspace {
            tabs: vec![myxterm_sessions::workspaces::SavedTab {
                panes: vec![myxterm_sessions::workspaces::SavedPane {
                    kind: myxterm_sessions::workspaces::PaneKind::Session,
                    session: Some(lab.clone()),
                    name: Some("switch-web".into()),
                    ..Default::default()
                }],
                ..Default::default()
            }],
            ..Default::default()
        };
        ws.update_in(cx, |ws, window, cx| {
            let pane = &saved.tabs[0].panes[0];
            assert!(
                matches!(ws.plan_pane(pane), Err(t) if t.contains("web tab")),
                "plan_pane refuses a web session as a terminal pane"
            );
            let e = ws.entry_by_id(&lab).cloned().expect("lab");
            assert!(
                ws.entry_pane(&e, window, cx).is_err(),
                "entry_pane refuses it"
            );
            ws.add_cold_tabs(&saved, true, true, window, cx);
        });
        cx.run_until_parked();
        let restored = web_tabs(&ws, cx);
        assert_eq!(restored.len(), 1, "one web tab");
        restored[0].read_with(cx, |t, _| {
            assert!(!t.is_live(), "cold");
            assert!(matches!(t.page, crate::web_tab::Page::Cold));
            assert!(t.log.is_none(), "no engine made");
        });
        // A saved workspace keeps it as the session's tab.
        ws.read_with(cx, |ws, cx| {
            let tab = ws.tabs.last().expect("tab");
            let st = ws.saved_tab_of(tab, false, cx).expect("saved");
            assert_eq!(st.panes[0].session.as_deref(), Some(lab.as_str()));
        });
        assert_eq!(cx.opened_url(), None, "no other program");
        ws.update_in(cx, |ws, window, cx| {
            let i = ws.tabs.len() - 1;
            ws.close_now(vec![i], window, cx);
        });
        cx.run_until_parked();

        // Enter opens the session's tab and loads the saved address in it; nothing is copied, nothing else starts.
        enter_on(&ws, &lab, cx);
        let w = web_tabs(&ws, cx);
        assert_eq!(w.len(), 1);
        assert_eq!(loads(&w[0], cx), ["https://192.0.2.30:8443/ui?tab=1"]);
        assert!(cx.read_from_clipboard().is_none(), "Enter never copies");
        assert_eq!(cx.opened_url(), None, "no browser");
        ws.read_with(cx, |ws, _| {
            assert!(
                matches!(ws.tabs.get(ws.active_of(MAIN_STRIP)), Some(Tab::Web(_))),
                "shown"
            );
        });
        // Multi-input mirrors terminal panes only: with the web tab in front it turns nothing on (review M11; MCP
        // and Run on N work from SSH sessions, never from tabs, and run_on's own test excludes web sessions).
        ws.update_in(cx, |ws, window, cx| {
            window.dispatch_action(Box::new(crate::ToggleMultiInput), cx);
            let _ = ws;
        });
        cx.run_until_parked();
        ws.read_with(cx, |ws, _| {
            assert!(matches!(
                ws.tabs.get(ws.active_of(MAIN_STRIP)),
                Some(Tab::Web(_))
            ));
            assert!(
                ws.tabs
                    .iter()
                    .all(|t| !matches!(t, Tab::Terminal(t) if t.broadcast == Broadcast::On))
            );
        });
        // Again: the same tab is shown, nothing is loaded twice.
        enter_on(&ws, &lab, cx);
        assert_eq!(web_tabs(&ws, cx).len(), 1);
        assert_eq!(loads(&w[0], cx).len(), 1);

        // PROD over HTTP: the first press only arms and says so; the second opens and loads.
        enter_on(&ws, &prod, cx);
        assert_eq!(web_tabs(&ws, cx).len(), 1, "not opened on the first press");
        assert!(
            toasts(&ws, cx)
                .iter()
                .any(|t| t.contains("PROD") && t.contains("Open it again")),
            "{:?}",
            toasts(&ws, cx)
        );
        enter_on(&ws, &prod, cx);
        let w = web_tabs(&ws, cx);
        assert_eq!(w.len(), 2);
        assert_eq!(loads(&w[1], cx), ["http://192.0.2.31/"]);
        assert!(cx.read_from_clipboard().is_none(), "still nothing copied");

        // Copy user is a separate, deliberate act: the session's user name.
        let e = ws.read_with(cx, |ws, _| ws.entry_by_id(&lab).cloned().expect("lab"));
        ws.update_in(cx, |ws, window, cx| ws.copy_web_user(e, window, cx));
        assert_eq!(
            cx.read_from_clipboard().and_then(|c| c.text()).as_deref(),
            Some("admin")
        );

        // Bulk open: the lab session gets a cold tab; every PROD one and the invalid one are skipped and named.
        let clear = |ws: &Entity<Workspace>, cx: &mut VisualTestContext| {
            ws.update(cx, |ws, _| ws.toasts.clear());
        };
        clear(&ws, cx);
        ws.update_in(cx, |ws, window, cx| {
            ws.request_open_many(
                vec![
                    bulk_prod_http.clone(),
                    bulk_lab.clone(),
                    bulk_prod_https.clone(),
                    bulk_bad.clone(),
                ],
                String::new(),
                window,
                cx,
            )
        });
        cx.run_until_parked();
        let w = web_tabs(&ws, cx);
        assert_eq!(w.len(), 3, "one more tab");
        w[2].read_with(cx, |t, _| {
            assert_eq!(t.entry_id, bulk_lab);
            assert!(!t.is_live(), "bulk open never loads (W13)");
        });
        let t = toasts(&ws, cx);
        assert!(
            t.iter().any(|t| t.contains("bulk-prod-http")
                && t.contains("bulk-prod-https")
                && t.contains("PROD")
                && t.contains("bulk-bad")),
            "{t:?}"
        );

        // Eleven: one confirm with the count, no tab before it; confirming makes eleven cold tabs.
        ws.update_in(cx, |ws, window, cx| {
            ws.request_open_many(eleven.clone(), String::new(), window, cx)
        });
        cx.run_until_parked();
        ws.read_with(cx, |ws, _| {
            let c = ws.tree.confirm.as_ref().expect("one confirm");
            assert!(c.title.contains("11"), "{}", c.title);
            assert!(
                matches!(&c.action, sidebar_tree::ConfirmAction::OpenAll(ids) if ids.len() == 11)
            );
        });
        assert_eq!(web_tabs(&ws, cx).len(), 3, "no tab before the confirm");
        ws.update_in(cx, |ws, window, cx| {
            ws.close_confirm(sidebar_tree::Stop::Confirm, window, cx)
        });
        cx.run_until_parked();
        let w = web_tabs(&ws, cx);
        assert_eq!(w.len(), 14);
        assert!(
            w.iter()
                .skip(3)
                .all(|t| t.read_with(cx, |t, _| !t.is_live()))
        );

        // The cap (W14): loading more than MAX_LIVE pages unloads the oldest hidden one.
        let n = myxterm_webview::MAX_LIVE;
        for t in w.iter().skip(3).take(n) {
            let t = t.clone();
            cx.update(|window, cx| t.update(cx, |t, cx| t.press_load(window, cx)));
            cx.run_until_parked();
        }
        let live = w
            .iter()
            .filter(|t| t.read_with(cx, |t, _| t.is_live()))
            .count();
        assert_eq!(live, n, "at most {n} live");
        assert!(
            !w[0].read_with(cx, |t, _| t.is_live()),
            "the oldest was unloaded"
        );
        assert!(
            w[0].read_with(cx, |t, _| t.notes().iter().any(
                |n| matches!(n, crate::web_tab::Note::Text(s) if s.contains("Unloaded"))
            )),
            "and says why"
        );

        // The note takes no focus (review M9): a terminal pane keeps the keyboard when a PROD web session is pressed
        // from the palette and its arming toast appears.
        let term = terminal_tab(&ws, cx);
        let focused = |cx: &mut VisualTestContext| {
            cx.update(|window, cx| term.focus_handle(cx).is_focused(window))
        };
        assert!(focused(cx), "the terminal has the keyboard");
        clear(&ws, cx);
        ws.update_in(cx, |ws, window, cx| {
            ws.run_palette_item(
                PaletteItem::Host(bulk_prod_http.clone()),
                false,
                false,
                window,
                cx,
            )
        });
        cx.run_until_parked();
        assert!(!toasts(&ws, cx).is_empty(), "the note is shown");
        assert!(focused(cx), "the note never moves keyboard focus");
        assert_eq!(cx.opened_url(), None, "no other program, ever");
    }

    #[test]
    fn a_policy_can_only_switch_pages_off() {
        assert!(pages_allowed(true, false));
        assert!(!pages_allowed(true, true) && !pages_allowed(false, false));
    }

    /// The switch in Settings: the page closes, nothing starts while it is off, and on again loads nothing by itself.
    #[test]
    fn switched_off_in_settings_no_page_is_shown() {
        in_profile("workspace::web_open::web_ui_tests::switched_off_child");
    }

    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by switched_off_in_settings_no_page_is_shown"]
    fn switched_off_child(cx: &mut TestAppContext) {
        profile(0);
        let lab = add_web("switch-web", "https://192.0.2.30/", Some("lab"));
        let other = add_web("other-web", "https://192.0.2.31/", Some("lab"));
        let (ws, cx) = open(cx);
        enter_on(&ws, &lab, cx);
        let t = web_tabs(&ws, cx).remove(0);
        assert!(t.read_with(cx, |t, _| t.is_live()));
        let switch = |on: bool, cx: &mut VisualTestContext| {
            ws.update(cx, |ws, cx| {
                ws.web_pages = on;
                ws.sync_web_pages(cx);
            });
            cx.run_until_parked();
        };
        let off = |t: &Entity<WebTab>, cx: &mut VisualTestContext| {
            t.read_with(cx, |t, _| {
                matches!(&t.page, crate::web_tab::Page::Unsupported(s) if s.contains("switched off in Settings"))
            })
        };
        switch(false, cx);
        assert!(off(&t, cx), "the page is closed");
        t.update_in(cx, |t, window, cx| t.start(window, cx));
        assert!(off(&t, cx), "and doesn't load");
        enter_on(&ws, &other, cx);
        let second = web_tabs(&ws, cx).remove(1);
        assert!(off(&second, cx));
        assert!(second.read_with(cx, |t, _| t.log.is_none()), "no engine");
        switch(true, cx);
        for t in [&t, &second] {
            t.read_with(cx, |t, _| {
                assert!(matches!(t.page, crate::web_tab::Page::Cold));
            });
        }
        t.update_in(cx, |t, window, cx| t.start(window, cx));
        assert!(t.read_with(cx, |t, _| t.is_live()));
    }

    /// W12: where there is no engine the tab says so, offers Copy address, and starts nothing.
    #[test]
    fn without_an_engine_a_web_tab_says_so() {
        in_profile("workspace::web_open::web_ui_tests::unsupported_child");
    }

    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by without_an_engine_a_web_tab_says_so"]
    fn unsupported_child(cx: &mut TestAppContext) {
        profile(0);
        let lab = add_web("switch-web", "https://192.0.2.30/", Some("lab"));
        let (ws, cx) = open(cx);
        ws.update(cx, |ws, _| ws.web_supported = false);
        enter_on(&ws, &lab, cx);
        let w = web_tabs(&ws, cx);
        assert_eq!(w.len(), 1);
        w[0].read_with(cx, |t, _| {
            assert!(
                matches!(&t.page, crate::web_tab::Page::Unsupported(s) if s.contains("aren't available on this system")),
            );
            assert!(t.log.is_none(), "no engine");
        });
        assert_eq!(cx.opened_url(), None, "no browser started");
        cx.update(|_, cx| w[0].update(cx, |t, cx| t.copy_address(cx)));
        assert_eq!(
            cx.read_from_clipboard().and_then(|c| c.text()).as_deref(),
            Some("https://192.0.2.30/")
        );
    }
}
