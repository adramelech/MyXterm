//! The AI agents page (MCP-001 step 3d, design 1.4): Stop all agents first, then the state of this run, the requests
//! waiting, the paired clients with their "Copy config" snippets, and the grants with **Add grant…**. The page never
//! approves anything (design 8.2). Agent events never move a control here: the Waiting list has a fixed height, rows
//! are not reordered, and no control changes its meaning under the pointer (step-3 review M7).
//!
//! Only the window that serves the agents (it holds the owner lock) may change the files: the page shows its controls
//! only while serving. The Add grant sheet lives in `agents_grant.rs`.

use super::*;
use crate::agents_config::{self as config, Program};
use crate::agents_profiles::ClientRecord;
use myxterm_agent_policy::EnvClass;
use myxterm_agent_policy::grants::{Grant, Grants, HopPin, PinChange};
use myxterm_agent_policy::text::sanitise_line;
use myxterm_agent_service::PauseReason;
use std::collections::HashMap;
use std::time::Instant;

/// The page's own state.
#[derive(Default)]
pub(crate) struct PageUi {
    pub(super) scroll: crate::page_scroll::PageScroll,
    /// The client whose snippet is shown.
    shown_client: Option<String>,
    /// The snippet just copied (its client id), for the "Copied" mark.
    copied: Option<String>,
    /// The last failed write, kept until a write succeeds (step-3d-2 review S2).
    pub(super) error: Option<String>,
    pub(super) draft: Option<super::agents_grant::GrantDraft>,
    /// Give the Add grant sheet the keyboard at its next draw (it opened on the human's click).
    pub(super) draft_focus: bool,
    /// The grants and suspensions as last read from the service: read again after the page's own changes and after
    /// any agent event (step-3d-2 review S12), never on every frame.
    pub(super) grants: Option<GrantsView>,
    /// When the page first saw each client paused: Resume ignores a click that comes sooner than the card's arming
    /// delay after it (an agent can cause an automatic pause on purpose; review S3).
    paused_seen: HashMap<String, Instant>,
    /// Remove asked a second time, in place, for this client (it has requests waiting or running; review S4).
    confirm_remove: Option<String>,
    /// Confirm's first step: what would be pinned now for one suspended (grant, profile) (review 3e M1).
    confirm_review: Option<ConfirmReview>,
    /// The last Verify chain result.
    verify: Option<(String, bool)>,
    /// Recent audit records, read when the human asks (never per frame), or why they could not be read.
    recent: Option<Result<Vec<String>, String>>,
    /// A Verify chain is running.
    verifying: bool,
}

impl PageUi {
    #[cfg(test)]
    pub(super) fn audit_state(&self) -> (Option<&(String, bool)>, Option<&Vec<String>>) {
        (
            self.verify.as_ref(),
            self.recent.as_ref().and_then(|r| r.as_ref().ok()),
        )
    }
}

/// The grants, for drawing.
pub(crate) struct GrantsView {
    pub grants: Grants,
    /// (grant, profile, caused by a host key).
    pub suspended: Vec<(String, String, bool)>,
    /// (grant, profile) whose notes for agents were withheld in this run: they hold a known secret (Fable 3d-2 Q8).
    pub notes_withheld: std::collections::HashSet<(String, String)>,
}

/// Grant profiles drawn per grant before "and N more" (the file allows 500).
const PROFILES_SHOWN: usize = 5;

/// An 8-hex-digit suffix: ids are not secrets, but one is never given out twice (review S9).
pub(super) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// A new client id for `program`: its key and 8 random hex digits, used by no client and no grant.
fn new_client_id(program: Program, taken: &[ClientRecord], grants: &Grants) -> Option<String> {
    for _ in 0..16 {
        let n = myxterm_mcp::handshake::nonce().ok()?;
        let id = format!("{}-{}", program.key(), hex(&n[..4]));
        if !taken.iter().any(|c| c.id == id) && !grants.list().iter().any(|g| g.client == id) {
            return Some(id);
        }
    }
    None
}

fn pause_text(r: &PauseReason) -> String {
    match r {
        PauseReason::ByUser => tr!("paused by you").to_string(),
        PauseReason::Withdrawals => {
            tr!("paused: it withdrew requests you were reading").to_string()
        }
        PauseReason::Rejections => tr!("paused: many rejections in a short time").to_string(),
        PauseReason::KnownSecret => {
            tr!("paused: a saved secret appeared in a command or its output").to_string()
        }
    }
}

impl Workspace {
    /// Opens the AI agents page, or goes to it.
    pub(crate) fn open_agents_page(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = None;
        if let Some(i) = self.tabs.iter().position(|t| matches!(t, Tab::AgentsPage)) {
            self.activate(i, window, cx);
            return;
        }
        // A page of the main window (issue #342).
        let i = self.push_tab(MAIN_STRIP, Tab::AgentsPage);
        self.activate(i, window, cx);
    }

    /// Serving from this window: it holds the owner lock, so it alone may change the agents files.
    pub(super) fn agents_page_live(&self) -> bool {
        self.agents.not_serving.is_none() && self.agents.host.as_ref().is_some_and(|h| h.serving())
    }

    /// The grants as drawn, read from the service when the cached copy was dropped.
    pub(super) fn agents_grants_view(&mut self) -> Option<&GrantsView> {
        if self.agents.page.grants.is_none() {
            let h = self.agents.host.as_ref()?;
            let r = h.service.review();
            self.agents.page.grants = Some(GrantsView {
                grants: r.grants,
                suspended: r.suspended,
                notes_withheld: h.service.notes_withheld(),
            });
        }
        self.agents.page.grants.as_ref()
    }

    /// Writes the grants file, then the clients file: a client without its grants is the safe half-state if the
    /// second write fails.
    pub(super) fn agents_write(grants: &Grants, clients: &[ClientRecord]) -> Result<(), String> {
        let data =
            myxterm_sessions::data_dir().ok_or_else(|| tr!("MyXterm has no data folder."))?;
        grants
            .save(&data.join(myxterm_agent_policy::grants::FILE_NAME))
            .and_then(|()| {
                crate::agents_profiles::save_clients(
                    &data.join(crate::agents_profiles::CLIENTS_FILE),
                    clients,
                )
            })
            .map_err(|e| e.to_string())
    }

    /// After a change already in effect (Remove, Revoke, Pause): the files follow, or the page says what the next
    /// start will bring back.
    fn agents_write_after(&mut self) {
        let Some(h) = self.agents.host.as_ref() else {
            return;
        };
        self.agents.page.error = Self::agents_write(&h.service.grants(), &h.clients)
            .err()
            .map(|e| {
                tr!(
                    "This change is in effect now but could not be saved: what was removed is still in the files and comes back at the next start. {e}",
                    e = e
                )
            });
    }

    fn agents_add_client(&mut self, program: Program, cx: &mut Context<Self>) {
        let Some(h) = self.agents.host.as_mut() else {
            return;
        };
        if self.agents.not_serving.is_some() || !h.serving() {
            return;
        }
        let grants = h.service.grants();
        let Some(id) = new_client_id(program, &h.clients, &grants) else {
            self.agents.page.error =
                Some(tr!("No new client id could be made. Try again.").to_string());
            cx.notify();
            return;
        };
        let mut clients = h.clients.clone();
        clients.push(ClientRecord {
            id: id.clone(),
            name: program.name().into(),
            program: Some(program.key().into()),
            created: jiff::Timestamp::now().to_string(),
        });
        // Written first: a client the file does not have is never paired (review S2).
        if let Err(e) = Self::agents_write(&grants, &clients) {
            self.agents.page.error = Some(tr!(
                "The agents files could not be saved, so nothing was changed: {e}",
                e = e
            ));
            cx.notify();
            return;
        }
        h.clients = clients;
        h.service.add_client(&id);
        self.agents.page.error = None;
        self.agents.page.shown_client = Some(id);
        cx.notify();
    }

    fn agents_remove_client(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(h) = self.agents.host.as_mut() else {
            return;
        };
        // Its grants go and every request of it ends at once.
        h.service.remove_client(id);
        h.clients.retain(|c| c.id != id);
        if self.agents.page.shown_client.as_deref() == Some(id) {
            self.agents.page.shown_client = None;
        }
        self.agents.page.confirm_remove = None;
        self.agents.page.grants = None;
        self.agents_write_after();
        self.agents_sync_profiles(cx);
        cx.notify();
    }

    fn agents_revoke_grant(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(h) = self.agents.host.as_ref() else {
            return;
        };
        if !h.service.revoke_grant(id) {
            return;
        }
        self.agents.page.grants = None;
        self.agents_write_after();
        self.agents_sync_profiles(cx);
        cx.notify();
    }

    fn agents_pause(&mut self, id: &str, pause: bool, cx: &mut Context<Self>) {
        let Some(h) = self.agents.host.as_ref() else {
            return;
        };
        if pause {
            h.service.pause_client(id);
        } else {
            // Review S3: never lift a pause that appeared under the pointer.
            let fresh = self
                .agents
                .page
                .paused_seen
                .get(id)
                .is_some_and(|t| t.elapsed() < myxterm_agent_policy::rules::limits::ARMING);
            if fresh {
                return;
            }
            h.service.resume_client(id);
            self.agents.page.paused_seen.remove(id);
        }
        cx.notify();
    }

    /// The page.
    pub(super) fn agents_page(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let mut page = div()
            .w(px(size::TOOL_PAGE))
            .max_w_full()
            .px_6()
            .pt_8()
            .pb_8()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(20.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c(color::TEXT))
                            .child(tr!(ctx = "agents page", "AI agents")),
                    )
                    // Stop all agents comes first (step-3 review M10).
                    .child(
                        Workspace::button_kind(
                            "agents-page-stop",
                            "close",
                            tr!(ctx = "palette command", "Stop all agents"),
                            ButtonKind::Danger,
                        )
                        .debug_selector(|| "agents-page-stop".into())
                        .on_click(cx.listener(|ws, _, window, cx| ws.agents_stop_all(window, cx))),
                    ),
            );
        if !self.agents_page_live() {
            page = page.child(small(self.agents_not_serving_text().unwrap_or_else(|| {
                tr!("AI agents are off. Turn them on in Settings › AI agents.").to_string()
            })));
            return self.agents_page_wrap(page);
        }
        page = page.child(self.agents_page_status(cx));
        if let Some(e) = &self.agents.page.error {
            page = page.child(
                div()
                    .debug_selector(|| "agents-page-error".into())
                    .flex()
                    .gap_2()
                    .items_center()
                    .p_2()
                    .rounded(px(size::R_SM))
                    .border_1()
                    .border_color(c(color::ERROR))
                    // A long message wraps; it never pushes Try again off the page.
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_color(c(color::ERROR))
                            .child(myxterm_agent_policy::text::sanitise_line(e, 600)),
                    )
                    .child(
                        Workspace::button_kind(
                            "agents-page-retry",
                            "",
                            tr!(button, ctx = "agents page", "Try again"),
                            ButtonKind::Secondary,
                        )
                        .debug_selector(|| "agents-page-retry".into())
                        .on_click(cx.listener(|ws, _, _, cx| {
                            ws.agents_write_after();
                            cx.notify();
                        })),
                    ),
            );
        }
        page = page.child(small(
            tr!("Any program running as you can use any paired client. Agents together can reach everything granted below."),
        ));
        // Design 2: what this does not contain, said once.
        page = page.child(small(tr!(
            "MyXterm controls what agents do through MyXterm. It cannot stop a program running as you from using your SSH keys directly."
        )));
        page = page.child(self.agents_page_waiting(cx));
        page = page.child(self.agents_page_suspended(cx));
        page = page.child(self.agents_page_clients(cx));
        page = page.child(self.agents_page_grants(cx));
        page = page.child(self.agents_page_audit(cx));
        self.agents_page_wrap(page)
    }

    /// One line on the state of this run (review S11).
    fn agents_page_status(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let Some(h) = self.agents.host.as_ref() else {
            return div().into_any_element();
        };
        let s = h.service.status();
        let (text, review) = if s.stopped {
            (
                tr!(
                    "The audit log could not be written, so the agents were stopped. Restart MyXterm to use them again."
                ),
                false,
            )
        } else if s.stopped_by_user {
            (
                tr!("Stopped: agents get no answer until you allow them again."),
                true,
            )
        } else if !s.allowed {
            (tr!("Waiting for your permission for this run."), true)
        } else {
            (
                tr!("Serving: every command still needs your approval on its card."),
                false,
            )
        };
        div()
            .debug_selector(|| "agents-page-status".into())
            .flex()
            .gap_2()
            .items_center()
            .child(
                div()
                    .text_color(c(if s.allowed { color::TEXT } else { color::WARN }))
                    .child(text),
            )
            .when(review, |d| {
                d.child(
                    Workspace::button_kind(
                        "agents-page-review",
                        "",
                        tr!(button, ctx = "agents page", "Review…"),
                        ButtonKind::Secondary,
                    )
                    .on_click(cx.listener(|ws, _, _, cx| ws.agents_open_review(cx))),
                )
            })
            .into_any_element()
    }

    /// Waiting: fixed height, rows appended (M7).
    fn agents_page_waiting(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let mut waiting = div()
            .id("agents-page-waiting")
            .h(px(120.0))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_1();
        let mut any = false;
        for t in self.agents.desk.tabs() {
            let n = t.waiting();
            if n == 0 {
                continue;
            }
            any = true;
            let key = t.key.clone();
            let id = t.identity.as_ref();
            waiting =
                waiting.child(
                    div()
                        .id(gpui::SharedString::from(format!(
                            "agents-wait-{}-{}",
                            key.client, key.profile_id
                        )))
                        .flex()
                        .gap_2()
                        .items_center()
                        .cursor_pointer()
                        .hover(|s| s.bg(c(color::HOVER)))
                        .child(plate(
                            id.class.as_str().into(),
                            class_colour(Some(id.class)),
                            true,
                        ))
                        .child(myxterm_agent_policy::text::sanitise_line(
                            &id.profile_name,
                            60,
                        ))
                        .child(small(format!(
                            "{}  ·  {}",
                            key.client,
                            trn!(n = n, one = "{n} waiting", other = "{n} waiting")
                        )))
                        .on_click(cx.listener(move |ws, _, window, cx| {
                            if let Some(i) = ws.tabs.iter().position(
                                |t| matches!(t, Tab::Agent(v) if *v.read(cx).key() == key),
                            ) {
                                ws.activate(i, window, cx);
                            }
                        })),
                );
        }
        if !any {
            waiting = waiting.child(small(tr!("Nothing is waiting.")));
        }
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(heading(tr!(ctx = "agents page", "Waiting")))
            .child(crate::page_scroll::block(
                "agents-waiting-bar",
                div().w_full().flex_none().flex().flex_col(),
                waiting,
            ))
            .into_any_element()
    }

    fn agents_page_clients(&mut self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let mut out = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(heading(tr!(ctx = "agents page", "Clients")));
        let Some(h) = self.agents.host.as_ref() else {
            return out.into_any_element();
        };
        let paused: HashMap<String, PauseReason> = h.service.paused_clients().into_iter().collect();
        // Review S3: when each pause was first seen, so a Resume click right after it is ignored.
        let now = Instant::now();
        self.agents
            .page
            .paused_seen
            .retain(|c, _| paused.contains_key(c));
        for c in paused.keys() {
            self.agents.page.paused_seen.entry(c.clone()).or_insert(now);
        }
        let Some(h) = self.agents.host.as_ref() else {
            return out.into_any_element();
        };
        if h.clients.is_empty() {
            out = out.child(small(tr!(
                "No clients yet. Add one for the program your agent runs in."
            )));
        }
        for client in &h.clients {
            let id = client.id.clone();
            let reason = paused.get(&client.id);
            let shown = self.agents.page.shown_client.as_deref() == Some(client.id.as_str());
            let confirming = self.agents.page.confirm_remove.as_deref() == Some(client.id.as_str());
            let (id1, id2, id3, id4) = (id.clone(), id.clone(), id.clone(), id.clone());
            let mut row = div()
                .flex()
                .gap_2()
                .items_center()
                .child(div().font_family(theme::MONO_FONT).child(client.id.clone()))
                .child(small(myxterm_agent_policy::text::sanitise_line(
                    &client.name,
                    64,
                )));
            // The reason, and Resume in its own place: Pause never turns into Resume under the pointer (S3).
            if let Some(r) = reason {
                row = row
                    .child(div().text_color(c(color::WARN)).child(pause_text(r)))
                    .child(
                        Workspace::button_kind(
                            gpui::SharedString::from(format!("agents-resume-{id}")),
                            "",
                            tr!(button, ctx = "agents page", "Resume"),
                            ButtonKind::Secondary,
                        )
                        .on_click(
                            cx.listener(move |ws, _, _, cx| ws.agents_pause(&id2, false, cx)),
                        ),
                    );
            }
            row = row
                .child(div().flex_1())
                .child(
                    Workspace::button_kind(
                        gpui::SharedString::from(format!("agents-config-{id}")),
                        "copy",
                        tr!(button, ctx = "agents page", "Config"),
                        ButtonKind::Secondary,
                    )
                    .on_click(cx.listener(move |ws, _, _, cx| {
                        ws.agents.page.shown_client =
                            if ws.agents.page.shown_client.as_deref() == Some(id1.as_str()) {
                                None
                            } else {
                                Some(id1.clone())
                            };
                        cx.notify();
                    })),
                )
                .child(
                    Workspace::button_kind(
                        gpui::SharedString::from(format!("agents-pause-{id}")),
                        "",
                        tr!(button, ctx = "agents page", "Pause"),
                        ButtonKind::Secondary,
                    )
                    .when(reason.is_some(), |b| b.opacity(0.45).cursor_default())
                    .when(reason.is_none(), |b| {
                        b.on_click(cx.listener(move |ws, _, _, cx| ws.agents_pause(&id3, true, cx)))
                    }),
                )
                // Danger style, apart from Pause (review S4).
                .child(div().w(px(12.0)))
                .child(
                    Workspace::button_kind(
                        gpui::SharedString::from(format!("agents-remove-{id}")),
                        "",
                        tr!(button, ctx = "agents page", "Remove"),
                        ButtonKind::Danger,
                    )
                    .debug_selector({
                        let s = format!("agents-remove-{id}");
                        move || s.clone()
                    })
                    .on_click(cx.listener(move |ws, _, _, cx| {
                        if ws
                            .agents
                            .host
                            .as_ref()
                            .is_some_and(|h| h.service.busy(&id4))
                        {
                            ws.agents.page.confirm_remove = Some(id4.clone());
                            cx.notify();
                        } else {
                            ws.agents_remove_client(&id4, cx);
                        }
                    })),
                );
            out = out.child(row);
            out = out.child(small(tr!(
                "Remove takes its grants with it; each grant needs a human connection again to be made again."
            )));
            if confirming {
                let ya = id.clone();
                out = out.child(
                    div()
                        .debug_selector(|| "agents-remove-confirm".into())
                        .flex()
                        .gap_2()
                        .items_center()
                        .pl_4()
                        .child(div().text_color(c(color::WARN)).child(tr!(
                            "This client has requests waiting or running. Remove it and end them?"
                        )))
                        .child(
                            Workspace::button_kind(
                                "agents-remove-yes",
                                "",
                                tr!(button, ctx = "agents page", "Remove and end them"),
                                ButtonKind::Danger,
                            )
                            .debug_selector(|| "agents-remove-yes".into())
                            .on_click(
                                cx.listener(move |ws, _, _, cx| ws.agents_remove_client(&ya, cx)),
                            ),
                        )
                        .child(
                            Workspace::button_kind(
                                "agents-remove-no",
                                "",
                                tr!(button, ctx = "agents page", "Keep"),
                                ButtonKind::Secondary,
                            )
                            .on_click(cx.listener(|ws, _, _, cx| {
                                ws.agents.page.confirm_remove = None;
                                cx.notify();
                            })),
                        ),
                );
            }
            if shown {
                out = out.child(self.agents_snippet(client, cx));
            }
        }
        // One client per program (design 1.4): its snippet uses the one server name `myxterm` (review S10).
        let mut add = div()
            .flex()
            .gap_2()
            .items_center()
            .child(small(tr!("Add a client for:")));
        let full = h.clients.len() >= crate::agents_profiles::MAX_CLIENTS;
        for p in Program::ALL {
            let has = h
                .clients
                .iter()
                .any(|c| c.program.as_deref() == Some(p.key()));
            if has || full {
                continue;
            }
            add = add.child(
                Workspace::button_kind(
                    gpui::SharedString::from(format!("agents-add-{}", p.key())),
                    "plus",
                    p.name(),
                    ButtonKind::Secondary,
                )
                .debug_selector(move || format!("agents-add-{}", p.key()))
                .on_click(cx.listener(move |ws, _, _, cx| ws.agents_add_client(p, cx))),
            );
        }
        if Program::ALL.iter().all(|p| {
            h.clients
                .iter()
                .any(|c| c.program.as_deref() == Some(p.key()))
        }) {
            add = add.child(small(tr!("Every program has its client.")));
        }
        out.child(add).into_any_element()
    }

    fn agents_page_grants(&mut self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let mut out = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(heading(tr!(ctx = "agents page", "Grants")));
        let now = jiff::Timestamp::now();
        let labels = myxterm_sessions::env_labels::installed();
        let state = myxterm_sessions::LabelState::of(
            &labels,
            myxterm_sessions::env_labels::failed_closed(),
        );
        // The class now of each profile drawn below (gone, or now PROD): only those, never every saved session per
        // frame (step-3d-2 recheck R-S3).
        let ids: Vec<String> = match self.agents_grants_view() {
            Some(v) => v
                .grants
                .list()
                .iter()
                .flat_map(|g| g.profiles.iter().take(PROFILES_SHOWN))
                .map(|p| p.profile_id.clone())
                .collect(),
            None => return out.into_any_element(),
        };
        // With each, the session's notes for agents now, to say when a grant serves an older copy (review 3e S1).
        let classes: HashMap<String, (EnvClass, String)> = ids
            .into_iter()
            .filter_map(|id| {
                let e = self.agents_entry(&id)?;
                let c = myxterm_sessions::agent_class(e.environment.as_deref(), state);
                let notes = myxterm_agent_policy::text::sanitise_notes(
                    e.agent_notes.as_deref().unwrap_or(""),
                    myxterm_agent_policy::grants::MAX_AGENT_NOTES,
                );
                Some((id, (c, notes)))
            })
            .collect();
        let Some(view) = self.agents.page.grants.as_ref() else {
            return out.into_any_element();
        };
        let mut rows: Vec<gpui::AnyElement> = Vec::new();
        if view.grants.list().is_empty() {
            rows.push(small(tr!("No grants: agents can reach no profile.")).into_any_element());
        }
        for g in view.grants.list() {
            rows.push(grant_row(g, view, &classes, now, cx));
        }
        out = out.children(rows);
        out.child(
            div().flex().child(
                Workspace::button_kind(
                    "agents-add-grant",
                    "plus",
                    tr!(button, ctx = "agents page", "Add grant…"),
                    ButtonKind::Secondary,
                )
                .debug_selector(|| "agents-add-grant".into())
                .on_click(cx.listener(|ws, _, window, cx| ws.agents_open_draft(window, cx))),
            ),
        )
        .into_any_element()
    }

    /// What Confirm would pin for a suspended (grant, profile), resolved now: the live profile with this run's
    /// verified keys, which must be the keys pinned before for every host:port already pinned (a different key needs
    /// a new grant after a human connection checked it); a password tick stays only for the same hop with the same
    /// saved credential; the notes stay the copy the human saw (Fable 3d-2 Q8). With the differences from the grant.
    fn agents_confirm_resolve(&self, grant: &str, profile: &str) -> Result<ConfirmReview, String> {
        let gone = || tr!("This grant or its session no longer exists.").to_string();
        let h = self.agents.host.as_ref().ok_or_else(gone)?;
        let all = h.service.grants();
        let old = all
            .get(grant)
            .and_then(|g| g.profiles.iter().find(|p| p.profile_id == profile))
            .cloned()
            .ok_or_else(gone)?;
        let entry = self.agents_entry(profile).ok_or_else(gone)?;
        let (mut new, class) = super::agents_grant::draft_pin(entry)?;
        new.notes = old.notes.clone();
        let old_hops: Vec<HopPin> = old.hops().cloned().collect();
        let same =
            |a: &HopPin, b: &HopPin| a.host.eq_ignore_ascii_case(&b.host) && a.port == b.port;
        let mut added = Vec::new();
        for h in std::iter::once(&mut new.target).chain(new.jumps.iter_mut()) {
            match old_hops.iter().find(|o| same(o, h)) {
                Some(o) if o.host_key != h.host_key => {
                    return Err(tr!(
                        "The host key of {host}:{port} is not the one pinned. Revoke this grant and make a new one.",
                        host = sanitise_line(&h.host, 120),
                        port = h.port
                    ));
                }
                Some(o) => h.password_to_port = o.password_to_port && o.credential == h.credential,
                None => {
                    h.password_to_port = false;
                    added.push(PinChange {
                        field: format!("host key of {}:{}", h.host, h.port),
                        old: "-".into(),
                        new: myxterm_ssh::HostKey::from_openssh(&h.host_key)
                            .map(|k| k.fingerprint())
                            .unwrap_or_else(|_| h.host_key.clone()),
                    });
                }
            }
        }
        let mut cleared = new.clone();
        for h in std::iter::once(&mut cleared.target).chain(cleared.jumps.iter_mut()) {
            h.host_key.clear();
        }
        let mut changes = match myxterm_agent_policy::grants::check_pin(&old, &cleared, class) {
            myxterm_agent_policy::grants::PinCheck::Suspend(c) => c,
            _ => Vec::new(),
        };
        if old.class != new.class && !changes.iter().any(|c| c.field == "class") {
            changes.push(PinChange {
                field: "class".into(),
                old: old.class.clone(),
                new: new.class.clone(),
            });
        }
        changes.extend(added);
        Ok(ConfirmReview {
            grant: grant.to_string(),
            profile: profile.to_string(),
            pin: new,
            class,
            changes,
        })
    }

    /// First step of Confirm (review 3e M1): resolve and show in full what would be pinned, with the differences.
    fn agents_confirm_review(&mut self, grant: &str, profile: &str, cx: &mut Context<Self>) {
        match self.agents_confirm_resolve(grant, profile) {
            Ok(r) => {
                self.agents.page.confirm_review = Some(r);
                self.agents.page.error = None;
            }
            Err(why) => {
                self.agents.page.confirm_review = None;
                self.agents.page.error = Some(why);
            }
        }
        cx.notify();
    }

    /// Second step: resolve again and refuse if anything differs from what was shown; then the file first, then the
    /// service, and the file put back if the service refuses (review S2, 3e S3).
    fn agents_confirm(&mut self, cx: &mut Context<Self>) {
        if !self.agents_page_live() {
            return;
        }
        let fail = |ws: &mut Self, t: String, cx: &mut Context<Self>| {
            ws.agents.page.error = Some(t);
            cx.notify();
        };
        let Some(shown) = self.agents.page.confirm_review.clone() else {
            return;
        };
        // Recheck R-S5: the service compares with its own copy of the profiles; bring it up to date first.
        self.agents_sync_profiles(cx);
        let now = match self.agents_confirm_resolve(&shown.grant, &shown.profile) {
            Ok(r) => r,
            Err(why) => {
                self.agents.page.confirm_review = None;
                return fail(self, why, cx);
            }
        };
        if now.pin != shown.pin || now.class != shown.class {
            self.agents.page.confirm_review = Some(now);
            return fail(
                self,
                tr!("The session changed again. Check the new pins.").to_string(),
                cx,
            );
        }
        if shown.changes.is_empty() {
            return;
        }
        let Some(h) = self.agents.host.as_ref() else {
            return;
        };
        let all = h.service.grants();
        let mut next = all.clone();
        let Some(mut g) = next.remove(&shown.grant) else {
            return fail(
                self,
                tr!("This grant or its session no longer exists.").to_string(),
                cx,
            );
        };
        if let Some(slot) = g
            .profiles
            .iter_mut()
            .find(|p| p.profile_id == shown.profile)
        {
            *slot = shown.pin.clone();
        }
        if let Err(e) = g.validate().and_then(|()| next.add(g)) {
            return fail(
                self,
                tr!(
                    "This grant breaks a rule and was not saved: {why}",
                    why = sanitise_line(&e.to_string(), 300)
                ),
                cx,
            );
        }
        if let Err(e) = Self::agents_write(&next, &h.clients) {
            return fail(
                self,
                tr!(
                    "The agents files could not be saved, so nothing was changed: {e}",
                    e = e
                ),
                cx,
            );
        }
        if !h
            .service
            .confirm_suspension(&shown.grant, &shown.profile, shown.pin.clone())
        {
            // Put the file back as the service still has it; a failed write says so, and Try again rewrites it.
            let back = Self::agents_write(&all, &h.clients);
            let msg = match back {
                Ok(()) => {
                    tr!("This suspension can't be confirmed. Revoke the grant and make a new one.")
                        .to_string()
                }
                Err(e) => tr!(
                    "This suspension can't be confirmed, and the agents files could not be put back: {e}. Try again rewrites them.",
                    e = e
                ),
            };
            self.agents.page.confirm_review = None;
            return fail(self, msg, cx);
        }
        self.agents.page.confirm_review = None;
        self.agents.page.error = None;
        self.agents.page.grants = None;
        self.agents_sync_profiles(cx);
        cx.notify();
    }

    /// Suspended grants (design 7.3). Review new pins… resolves and shows in full what would be pinned now, with the
    /// differences from the grant; only then can it be confirmed (review 3e M1).
    fn agents_page_suspended(&mut self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let Some(view) = self.agents_grants_view() else {
            return div().into_any_element();
        };
        let items: Vec<(String, String, bool, String, String)> = view
            .suspended
            .iter()
            .filter_map(|(g, p, hk)| {
                let grant = view.grants.get(g)?;
                let pin = grant.profiles.iter().find(|x| x.profile_id == *p)?;
                Some((
                    g.clone(),
                    p.clone(),
                    *hk,
                    grant.client.clone(),
                    pin.name.clone(),
                ))
            })
            .collect();
        if items.is_empty() {
            return div().into_any_element();
        }
        let mut out = div()
            .debug_selector(|| "agents-page-suspended".into())
            .flex()
            .flex_col()
            .gap_2()
            .child(heading(tr!(ctx = "agents page", "Suspended")));
        for (g, p, host_key, client, name) in items {
            let mut row = div()
                .flex()
                .gap_2()
                .items_center()
                .child(sanitise_line(&name, 80))
                .child(small(client));
            let mut details = div().pl_4().flex().flex_col().gap_1();
            if host_key {
                row = row.child(warn(tr!("suspended: a host key changed")));
                details = details.child(small(tr!(
                    "A different host key was presented. Revoke this grant, connect in a normal tab to check the new key, and grant again."
                )));
            } else {
                let review = self
                    .agents
                    .page
                    .confirm_review
                    .as_ref()
                    .filter(|r| r.grant == g && r.profile == p);
                match review {
                    None => {
                        details =
                            details.child(small(tr!("The session changed since it was granted.")));
                        let (g2, p2) = (g.clone(), p.clone());
                        row = row.child(div().flex_1()).child(
                            Workspace::button_kind(
                                gpui::SharedString::from(format!("agents-confirm-{g}-{p}")),
                                "",
                                tr!(button, ctx = "agents page", "Review new pins…"),
                                ButtonKind::Secondary,
                            )
                            .debug_selector({
                                let sel = format!("agents-confirm-{g}-{p}");
                                move || sel.clone()
                            })
                            .on_click(cx.listener(
                                move |ws, _, _, cx| ws.agents_confirm_review(&g2, &p2, cx),
                            )),
                        );
                    }
                    Some(r) => {
                        details = details.child(confirm_block(r, cx));
                    }
                }
            }
            out = out.child(row).child(details);
        }
        out.into_any_element()
    }

    /// The audit log (design 12): Verify chain, and the latest records, read only when asked.
    fn agents_page_audit(&mut self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let mut out = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(heading(tr!(ctx = "agents page", "Audit log")))
            .child(small(tr!(
                "Commands are kept in the audit log as plain text for 90 days, and commands can carry secrets."
            )))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(
                        Workspace::button_kind(
                            "agents-audit-verify",
                            "",
                            if self.agents.page.verifying {
                                tr!("Verifying…")
                            } else {
                                tr!(button, ctx = "agents page", "Verify chain")
                            },
                            ButtonKind::Secondary,
                        )
                        .debug_selector(|| "agents-audit-verify".into())
                        .on_click(cx.listener(|ws, _, _, cx| ws.agents_verify(cx))),
                    )
                    .child(
                        Workspace::button_kind(
                            "agents-audit-recent",
                            "",
                            tr!(button, ctx = "agents page", "Show recent events"),
                            ButtonKind::Secondary,
                        )
                        .debug_selector(|| "agents-audit-recent".into())
                        .on_click(cx.listener(|ws, _, _, cx| ws.agents_recent(cx))),
                    ),
            );
        if let Some((t, ok)) = &self.agents.page.verify {
            out = out.child(
                div()
                    .text_color(c(if *ok { color::TEXT } else { color::ERROR }))
                    .child(t.clone()),
            );
        }
        if let Some(Err(e)) = &self.agents.page.recent {
            out = out.child(div().text_color(c(color::ERROR)).child(tr!(
                "The audit log could not be read: {e}",
                e = sanitise_line(e, 300)
            )));
        }
        if let Some(Ok(lines)) = &self.agents.page.recent {
            let mut list = div()
                .debug_selector(|| "agents-audit-list".into())
                .flex()
                .flex_col()
                .font_family(theme::MONO_FONT)
                .text_size(px(size::UI_SECONDARY));
            if lines.is_empty() {
                list = list.child(small(tr!("No records yet.")));
            }
            for l in lines.iter().rev() {
                list = list.child(div().child(l.clone()));
            }
            out = out.child(list);
        }
        out.into_any_element()
    }

    /// The latest records, read off the UI thread (review 3e S7).
    fn agents_recent(&mut self, cx: &mut Context<Self>) {
        let Some(dir) = agents_audit_dir() else {
            return;
        };
        // Review 3e recheck R-S1: parsed and shortened once, here, never per frame.
        let task = cx.background_spawn(async move {
            myxterm_agent_policy::audit::recent(&dir, 30)
                .map(|lines| lines.iter().map(|l| audit_line(l)).collect::<Vec<String>>())
        });
        cx.spawn(async move |ws, cx| {
            let r = task.await;
            let _ = ws.update(cx, |ws, cx| {
                ws.agents.page.recent = Some(r.map_err(|e| e.to_string()));
                cx.notify();
            });
        })
        .detach();
    }

    /// One Verify at a time; the button says it is running (review 3e S9).
    fn agents_verify(&mut self, cx: &mut Context<Self>) {
        if self.agents.page.verifying {
            return;
        }
        let Some(dir) = agents_audit_dir() else {
            return;
        };
        self.agents.page.verifying = true;
        cx.notify();
        let task = cx.background_spawn(async move { myxterm_agent_policy::audit::verify(&dir) });
        cx.spawn(async move |ws, cx| {
            let r = task.await;
            let _ = ws.update(cx, |ws, cx| {
                ws.agents.page.verifying = false;
                use myxterm_agent_policy::audit::Verdict;
                ws.agents.page.verify = Some(match r {
                    Ok(r) => match r.verdict {
                        Verdict::Consistent => (
                            tr!(
                                "The chain is consistent: {records} records in {files} files.",
                                records = r.records,
                                files = r.files
                            ),
                            true,
                        ),
                        Verdict::Broken { file, line, reason } => (
                            tr!(
                                "The chain is broken in {file} at line {line}: {reason}",
                                file = sanitise_line(&file, 200),
                                line = line,
                                reason = myxterm_agent_policy::text::sanitise_line(&reason, 300)
                            ),
                            false,
                        ),
                        Verdict::Truncated { reason } => (
                            tr!(
                                "Records were removed from the end: {reason}",
                                reason = myxterm_agent_policy::text::sanitise_line(&reason, 300)
                            ),
                            false,
                        ),
                    },
                    Err(e) => (tr!("The audit log could not be read: {e}", e = e), false),
                });
                cx.notify();
            });
        })
        .detach();
    }

    fn agents_page_wrap(&self, page: gpui::Div) -> gpui::AnyElement {
        self.agents.page.scroll.wrap(
            div()
                .id("agents-page")
                .size_full()
                .overflow_y_scroll()
                .bg(c(color::TERMINAL))
                .flex()
                .justify_center()
                .items_start()
                .text_size(px(size::UI_TEXT))
                .child(page),
        )
    }

    /// The configuration for one client (design addendum 7.5).
    fn agents_snippet(&self, client: &ClientRecord, cx: &mut Context<Self>) -> gpui::AnyElement {
        let Some(program) = client.program.as_deref().and_then(Program::from_key) else {
            return small(tr!(
                "This client was added without a program: no configuration to show."
            ))
            .into_any_element();
        };
        let exe = match config::launcher() {
            Ok(exe) => exe,
            Err(config::NoSnippet::MoveToApplications) => {
                return small(tr!(
                    "Move MyXterm to the Applications folder first: this copy's path changes on every start."
                ))
                .into_any_element();
            }
            Err(config::NoSnippet::Flatpak) => {
                return small(tr!(
                    "The Flatpak build can't be started by an agent program yet: use another MyXterm package for agents."
                ))
                .into_any_element();
            }
            Err(_) => {
                return small(tr!(
                    "MyXterm's own path can't be written into a configuration."
                ))
                .into_any_element();
            }
        };
        let s = config::snippet(program, &exe, &client.id);
        let place = match s.kind {
            config::SnippetKind::PosixCommand => {
                tr!("Run this once in a terminal (it adds MyXterm for all your projects):")
            }
            config::SnippetKind::CodexToml => {
                tr!(
                    "Add this to ~/.codex/config.toml (add to the existing file; do not replace it):"
                )
            }
            config::SnippetKind::OpenCodeJson => {
                tr!(
                    "Merge this into ~/.config/opencode/opencode.json (add to the existing file; do not replace it):"
                )
            }
        };
        let text = s.text.clone();
        let copied = self.agents.page.copied.as_deref() == Some(client.id.as_str());
        let id = client.id.clone();
        div()
            .pl_4()
            .flex()
            .flex_col()
            .gap_1()
            .child(small(place))
            .child(
                div()
                    .debug_selector(|| "agents-snippet".into())
                    .p_2()
                    .rounded(px(size::R_SM))
                    .bg(c(color::RAISED))
                    .font_family(theme::MONO_FONT)
                    .text_size(px(size::UI_SECONDARY))
                    // Line by line, each with control and direction characters made visible; copied exactly (review
                    // S10, recheck R-S2).
                    .children(
                        s.text
                            .lines()
                            .map(|l| {
                                div().child(myxterm_agent_policy::text::sanitise_line(l, 8192))
                            })
                            .collect::<Vec<_>>(),
                    ),
            )
            .child(
                div()
                    .flex()
                    .gap_2()
                    .items_center()
                    .child(
                        Workspace::button_kind(
                            gpui::SharedString::from(format!("agents-copy-{id}")),
                            "copy",
                            if copied {
                                tr!(button, ctx = "agents page", "Copied")
                            } else {
                                tr!(ctx = "agents page", "Copy")
                            },
                            ButtonKind::Secondary,
                        )
                        .on_click(cx.listener(move |ws, _, _, cx| {
                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.clone()));
                            ws.agents.page.copied = Some(id.clone());
                            cx.notify();
                        })),
                    )
                    .child(small(tr!(
                        "Not verified with {client} on {os} yet.",
                        client = program.name(),
                        os = os_name()
                    ))),
            )
            .into_any_element()
    }
}

fn grant_row(
    g: &Grant,
    view: &GrantsView,
    classes: &HashMap<String, (EnvClass, String)>,
    now: jiff::Timestamp,
    cx: &mut Context<Workspace>,
) -> gpui::AnyElement {
    let gid = g.id.clone();
    let mut row = div()
        .flex()
        .gap_2()
        .items_center()
        .child(div().font_family(theme::MONO_FONT).child(g.client.clone()))
        .child(small(tr!(
            "until {until}",
            until = crate::agents_review::when(&g.expires)
        )));
    if g.is_expired(now) {
        row = row.child(warn(tr!(ctx = "agents review", "expired")));
    }
    if g.show_addresses {
        row = row.child(warn(tr!(ctx = "agents review", "addresses shown")));
    }
    row = row.child(div().flex_1()).child(
        Workspace::button_kind(
            gpui::SharedString::from(format!("agents-revoke-{gid}")),
            "",
            tr!(button, ctx = "agents page", "Revoke"),
            ButtonKind::Secondary,
        )
        .on_click(cx.listener(move |ws, _, _, cx| ws.agents_revoke_grant(&gid, cx))),
    );
    let mut out = div().flex().flex_col().gap_1().child(row);
    for p in g.profiles.iter().take(PROFILES_SHOWN) {
        let mut line = div()
            .pl_4()
            .flex()
            .flex_wrap()
            .gap_2()
            .items_center()
            .child(plate(p.class.clone(), class_colour(p.class()), true))
            .child(myxterm_agent_policy::text::sanitise_line(&p.name, 80))
            .child(small(myxterm_agent_policy::text::sanitise_line(
                &format!("{}@{}:{}", p.target.user, p.target.host, p.target.port),
                200,
            )));
        match view
            .suspended
            .iter()
            .find(|(gr, pr, _)| *gr == g.id && *pr == p.profile_id)
        {
            Some((_, _, true)) => line = line.child(warn(tr!("suspended: a host key changed"))),
            Some(_) => line = line.child(warn(tr!(ctx = "agents review", "suspended"))),
            None => {}
        }
        match classes.get(&p.profile_id) {
            None => line = line.child(warn(tr!("the session is gone"))),
            Some((c, _)) if !crate::agents_profiles::grantable(*c) => {
                line = line.child(warn(tr!("the session is now {class}", class = c.as_str())));
            }
            _ => {}
        }
        for h in p.hops().filter(|h| h.password_to_port) {
            line = line.child(warn(tr!(
                ctx = "agents review",
                "password to port {port}",
                port = h.port
            )));
        }
        // Review 3e S1: the served text is readable here, and a grant that serves an older copy than the session
        // now has says so.
        let current = classes.get(&p.profile_id).map(|(_, n)| n.as_str());
        if current.is_some_and(|n| n != p.notes) {
            line = line.child(warn(tr!(
                "serves older notes for agents than the session has; revoke and grant again to change them"
            )));
        }
        out = out.child(line);
        let mut line = div();
        if !p.notes.is_empty() {
            line = div()
                .pl(px(40.0))
                .flex()
                .flex_col()
                .text_size(px(size::UI_SECONDARY))
                .text_color(c(color::TEXT_SECONDARY))
                .child(tr!(ctx = "agents review", "Notes for agents:").to_string())
                .children(
                    p.notes
                        .lines()
                        .map(|l| div().pl_2().child(sanitise_line(l, 600))),
                );
        }
        if view
            .notes_withheld
            .contains(&(g.id.clone(), p.profile_id.clone()))
        {
            line = line.child(warn(tr!(
                "notes withheld: they hold a secret or a private key"
            )));
        }
        out = out.child(line);
    }
    if g.profiles.len() > PROFILES_SHOWN {
        out = out.child(div().pl_4().child(small(tr!(
            "and {n} more",
            n = g.profiles.len() - PROFILES_SHOWN
        ))));
    }
    out.into_any_element()
}

fn agents_audit_dir() -> Option<std::path::PathBuf> {
    myxterm_paths::logs_dir().map(|d| d.join("agents"))
}

/// One record as inert text: time, event, client and the ids it names (design 12: never markup, never links).
fn audit_line(line: &str) -> String {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
        return myxterm_agent_policy::text::sanitise_line(line, 300);
    };
    let s = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("");
    let client = v
        .get("client")
        .and_then(|c| c.as_str().or_else(|| c.get("id").and_then(|i| i.as_str())))
        .unwrap_or("");
    let mut t = format!("{}  {}  {}", s("ts"), s("event"), client);
    for k in [
        "request",
        "request_id",
        "grant",
        "profile",
        "decision",
        "status",
        "exit_code",
    ] {
        match v.get(k) {
            Some(serde_json::Value::String(x)) => t.push_str(&format!("  {k}={x}")),
            Some(serde_json::Value::Number(x)) => t.push_str(&format!("  {k}={x}")),
            _ => {}
        }
    }
    myxterm_agent_policy::text::sanitise_line(&t, 400)
}

/// Confirm's first step, shown in full before anything is pinned (review 3e M1).
#[derive(Clone, Debug)]
pub(super) struct ConfirmReview {
    grant: String,
    profile: String,
    pin: myxterm_agent_policy::grants::ProfilePin,
    class: EnvClass,
    changes: Vec<PinChange>,
}

/// The review block: each difference as field, was, now (whole values, wrapped), everything that would be pinned,
/// and the buttons. With no difference there is nothing to confirm.
fn confirm_block(r: &ConfirmReview, cx: &mut Context<Workspace>) -> gpui::Div {
    let mut b = div()
        .debug_selector(|| "agents-confirm-review".into())
        .flex()
        .flex_col()
        .gap_1();
    if r.changes.is_empty() {
        return b.child(small(tr!(
            "Nothing differs from the grant now. If it stays suspended, revoke it and grant again."
        )));
    }
    b = b.child(small(tr!("What changed:")));
    for ch in &r.changes {
        b = b.child(
            div()
                .pl_2()
                .flex()
                .flex_col()
                .font_family(theme::MONO_FONT)
                .text_size(px(size::UI_SECONDARY))
                .child(
                    div()
                        .font_weight(FontWeight::MEDIUM)
                        .child(sanitise_line(&ch.field, 4096)),
                )
                .child(tr!("was: {old}", old = sanitise_line(&ch.old, 4096)))
                .child(tr!("now: {new}", new = sanitise_line(&ch.new, 4096))),
        );
    }
    b = b.child(small(tr!("What will be pinned")));
    let mut lines = div()
        .pl_2()
        .flex()
        .flex_col()
        .font_family(theme::MONO_FONT)
        .text_size(px(size::UI_SECONDARY));
    for (t, w) in super::agents_grant::pin_lines(&r.pin, r.class) {
        lines = lines.child(
            div()
                .text_color(c(if w { color::WARN } else { color::TEXT }))
                .child(t),
        );
    }
    b.child(lines).child(
        div()
            .flex()
            .gap_2()
            .child(
                Workspace::button_kind(
                    "agents-confirm-ok",
                    "check",
                    tr!(button, ctx = "agents page", "Confirm these pins"),
                    ButtonKind::Secondary,
                )
                .debug_selector(|| "agents-confirm-ok".into())
                .on_click(cx.listener(|ws, _, _, cx| ws.agents_confirm(cx))),
            )
            .child(
                Workspace::button_kind(
                    "agents-confirm-cancel",
                    "",
                    tr!(button, ctx = "agents page", "Cancel"),
                    ButtonKind::Ghost,
                )
                .on_click(cx.listener(|ws, _, _, cx| {
                    ws.agents.page.confirm_review = None;
                    cx.notify();
                })),
            ),
    )
}

pub(super) fn small(t: impl Into<gpui::SharedString>) -> gpui::Div {
    div()
        .text_size(px(size::UI_SECONDARY))
        .text_color(c(color::TEXT_SECONDARY))
        .child(t.into())
}

pub(super) fn warn(t: impl Into<gpui::SharedString>) -> gpui::Div {
    div()
        .text_size(px(size::UI_SECONDARY))
        .text_color(c(color::WARN))
        .child(t.into())
}

fn heading(t: impl Into<gpui::SharedString>) -> gpui::Div {
    div()
        .pt_2()
        .text_size(px(15.0))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(c(color::TEXT))
        .child(t.into())
}

/// Product names of the systems, never translated.
fn os_name() -> &'static str {
    if cfg!(target_os = "macos") {
        "macOS" // l10n: not-ui product name
    } else if cfg!(windows) {
        "Windows" // l10n: not-ui product name
    } else {
        "Linux" // l10n: not-ui product name
    }
}

pub(super) fn class_colour(class: Option<EnvClass>) -> u32 {
    match class {
        Some(EnvClass::Lab) => color::LAB,
        Some(EnvClass::Stg) => color::STG,
        _ => color::PROD,
    }
}
