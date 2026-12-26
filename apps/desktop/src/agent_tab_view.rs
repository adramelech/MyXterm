//! An agent tab (MCP-001 step 3c, design `MCP_STEP3_UI.md` 1.5, review M1–M3, M8, M9): the identity strip of the
//! pinned destination with an `AGENT` plate, a read-only log of the requests, and the approval card at the bottom.
//!
//! The card draws only what the service put on it and never changes while it is shown (a newer request queues behind
//! it). Whether it is *presented* is decided by [`crate::agents_card::presence`] from the bounds drawn in the last
//! frame and the workspace's overlays; each transition is reported to the service, which refuses a decision on a
//! hidden card, too early after presentation, or on an older render. Nothing here moves keyboard focus or selects a
//! tab: the workspace opens agent tabs in the background.

use crate::agents_backend::Backend;
use crate::agents_card::{Blocked, CardState, Focus, Hidden, KeyAct, Layout, key_act, presence};
use crate::agents_card_text::{self as card_text, Seg};
use crate::agents_desk::{AgentTab, Front, Outcome, PairKey};
use crate::text_input::TextInput;
use crate::theme::{self, c, color, size};
use crate::workspace::{ButtonKind, Workspace, plate};
use gpui::{
    App, Bounds, ClickEvent, Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight,
    KeyDownEvent, Pixels, ScrollHandle, Window, canvas, div, prelude::*, px,
};
use myxterm_agent_policy::EnvClass;
use myxterm_agent_policy::rules::limits;
use myxterm_agent_service::{ApprovalCard, DecideError, UserDecision};
use myxterm_l10n::{tr, trn};
use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

mod file_block;

/// The approve chord's key caps.
const APPROVE_KEYS: &[&str] = &[crate::platform::SECONDARY, "Enter"]; // l10n: not-ui key caps

/// The shortest time between the repeat choices appearing and a click on one counting (code review M5).
pub(crate) const MIN_SETTLE: Duration = Duration::from_millis(600);

/// The tallest the command block grows before it scrolls.
const COMMAND_MAX_H: f32 = 240.0;

/// Agent tab → workspace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum AgentTabEvent {
    /// The service accepted the human's decision on this request.
    Decided { request_id: String, approved: bool },
    /// **Show next request** after a withdrawn card.
    ShowNext,
}

/// The bounds the last frame drew, for the presentation predicate.
#[derive(Default)]
struct Drawn {
    pane: Cell<Option<Bounds<Pixels>>>,
    card: Cell<Option<Bounds<Pixels>>>,
    identity: Cell<Option<Bounds<Pixels>>>,
    command: Cell<Option<Bounds<Pixels>>>,
    /// The command text itself, inside its scrolling viewport.
    command_text: Cell<Option<Bounds<Pixels>>>,
    /// The file block, on a card that has one (`file_expected`).
    file: Cell<Option<Bounds<Pixels>>>,
    file_expected: Cell<bool>,
    buttons: Cell<Option<Bounds<Pixels>>>,
}

impl Drawn {
    fn layout(&self) -> Option<Layout> {
        let file = self.file.get().filter(|_| self.file_expected.get());
        if file.is_none() && self.file_expected.get() {
            return None;
        }
        Some(Layout {
            file,
            pane: self.pane.get()?,
            card: self.card.get()?,
            identity: self.identity.get()?,
            command: self.command.get()?,
            buttons: self.buttons.get()?,
        })
    }

    /// How far the command text reaches past its viewport (zero when it fits), and how far it is scrolled.
    fn command_overflow(&self) -> Option<(Pixels, Pixels)> {
        let view = self.command.get()?;
        let text = self.command_text.get()?;
        // The text starts below the viewport's 1 px top border; its furthest scroll is its height past the viewport's.
        let over = (text.size.height - view.size.height).max(px(0.0));
        let scrolled = (view.origin.y + px(1.0) - text.origin.y).max(px(0.0));
        Some((over, scrolled))
    }

    fn clear_card(&self) {
        self.card.set(None);
        self.identity.set(None);
        self.command.set(None);
        self.command_text.set(None);
        self.file.set(None);
        self.buttons.set(None);
    }
}

/// The shown card's view state.
#[derive(Clone)]
struct Shown {
    request_id: String,
    render: u64,
    text: Rc<card_text::CardText>,
    state: CardState,
    /// The agent's description is collapsed until the human opens it.
    reason_open: bool,
    /// When the "allow again for…" choices were opened: a click on one counts only after the arming delay from
    /// here (code review M5: the second click of a double click on the opener is not a choice).
    repeat_opened: Option<Instant>,
    /// The card has been on screen (tab selected, card drawn), reported to the desk once (code review M6).
    seen: bool,
    /// The decisive parts where the current presentation saw them: if they move, the presentation starts over
    /// (code review S4).
    presented_at: Option<Layout>,
}

pub struct AgentTabView {
    tab: AgentTab,
    backend: Rc<dyn Backend>,
    shown: Option<Shown>,
    /// The predicate's verdict this frame (`None` = presented).
    hidden: Option<Hidden>,
    drawn: Rc<Drawn>,
    command_scroll: ScrollHandle,
    log_scroll: ScrollHandle,
    note: Entity<TextInput>,
    focus: FocusHandle,
    /// The one one-shot timer that redraws when the card arms (M8: no countdown).
    arm_timer: Option<gpui::Task<()>>,
    /// The approve chord went down and has not been released since (recheck R1): a second key-down without a release
    /// in between is a repeat, whatever the platform reports (X11 never marks repeats as held).
    chord_down: bool,
    /// The checked file, open over the card.
    viewer: Option<file_block::Viewer>,
}

impl EventEmitter<AgentTabEvent> for AgentTabView {}

impl Focusable for AgentTabView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl AgentTabView {
    pub(crate) fn new(tab: AgentTab, backend: Rc<dyn Backend>, cx: &mut Context<Self>) -> Self {
        let note = cx.new(|cx| TextInput::new(tr!("Note for the agent (optional)"), "", cx));
        let mut v = Self {
            tab,
            backend,
            shown: None,
            hidden: Some(Hidden::NotLaidOut),
            drawn: Rc::new(Drawn::default()),
            command_scroll: ScrollHandle::new(),
            log_scroll: ScrollHandle::new(),
            note,
            focus: cx.focus_handle(),
            arm_timer: None,
            chord_down: false,
            viewer: None,
        };
        v.sync_front(cx);
        // Code review M8: a view that goes away (its tab closed) while its card is presented tells the service.
        cx.on_release(|v: &mut Self, _| {
            if let Some(s) = v.shown.as_ref()
                && s.state.is_presented()
            {
                v.backend.card_hidden(&s.request_id);
            }
        })
        .detach();
        v
    }

    pub(crate) fn key(&self) -> &PairKey {
        &self.tab.key
    }

    /// The tab title: the profile's name and the client.
    pub(crate) fn title(&self) -> String {
        format!(
            "{} · {}",
            self.tab.identity.profile_name, self.tab.key.client
        )
    }

    /// Where the tab's content starts in the window (last frame): the toast stack goes below its identity strip.
    pub(crate) fn top(&self) -> Option<Pixels> {
        self.drawn.pane.get().map(|b| b.origin.y)
    }

    /// The command block's viewport and its text, as last drawn (tests).
    #[cfg(test)]
    pub(crate) fn command_bounds(&self) -> Option<(Bounds<Pixels>, Bounds<Pixels>)> {
        Some((self.drawn.command.get()?, self.drawn.command_text.get()?))
    }

    /// Where the card's top was drawn (last frame).
    pub(crate) fn card_top(&self) -> Option<Pixels> {
        self.drawn.card.get().map(|b| b.origin.y)
    }

    /// Requests waiting in this tab: the tab's `WAITING` plate.
    pub(crate) fn waiting(&self) -> usize {
        self.tab.waiting()
    }

    /// The desk changed this tab.
    pub(crate) fn set_tab(&mut self, tab: AgentTab, cx: &mut Context<Self>) {
        if tab.revision == self.tab.revision {
            return;
        }
        self.tab = tab;
        self.sync_front(cx);
        cx.notify();
    }

    /// A new front card gets fresh view state; the same card keeps its own (it never changes while shown).
    fn sync_front(&mut self, cx: &mut Context<Self>) {
        let same = matches!((&self.shown, self.tab.card()), (Some(s), Some(c)) if s.request_id == c.request_id && s.render == c.render);
        if same {
            return;
        }
        let old = self.shown.take();
        if let Some(old) = &old
            && old.state.is_presented()
        {
            self.backend.card_hidden(&old.request_id);
        }
        // The same request on a new render (its file was read): what the human typed and opened stays, the command
        // has to be read to its end again.
        let kept = old.filter(|o| {
            self.tab
                .card()
                .is_some_and(|c| c.request_id == o.request_id)
        });
        self.viewer = None;
        self.drawn.clear_card();
        self.drawn.file_expected.set(
            self.tab
                .card()
                .is_some_and(|c| c.file != myxterm_agent_service::CardFile::NotDetected),
        );
        self.arm_timer = None;
        self.command_scroll = ScrollHandle::new();
        if kept.is_none() {
            self.note.update(cx, |n, cx| n.set_text("", cx));
        }
        self.shown = self.tab.card().map(|c| Shown {
            request_id: c.request_id.clone(),
            render: c.render,
            text: Rc::new(card_text::layout(&c.command)),
            // 3c recheck (S2): never sooner than the policy's own arming delay, whatever the service sent.
            state: CardState::new(c.armed_after.max(limits::ARMING)),
            reason_open: kept.as_ref().is_some_and(|o| o.reason_open),
            repeat_opened: None,
            seen: kept.as_ref().is_some_and(|o| o.seen),
            presented_at: None,
        });
    }

    /// Whether the workspace must call [`Self::observe`] this frame although the tab is not selected: only while its
    /// card counts as presented (it has to report the transition out).
    pub(crate) fn needs_observe(&self) -> bool {
        self.shown.as_ref().is_some_and(|s| s.state.is_presented())
    }

    /// The workspace's verdict inputs for this frame. Reports each presented/hidden transition to the service exactly
    /// once. Returns `true` the first time the card is on screen (tab selected and card drawn, whether or not the
    /// window is active): the desk records it for the withdrawn-card rule.
    pub(crate) fn observe(
        &mut self,
        window_active: bool,
        selected: bool,
        viewport: Bounds<Pixels>,
        covers: &[Bounds<Pixels>],
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(s) = self.shown.as_mut() else {
            self.hidden = None;
            return false;
        };
        // The part of the pane inside the window: a card pushed past the window's edge is not on screen.
        let layout = self.drawn.layout().map(|mut l| {
            l.pane = l.pane.intersect(&viewport);
            l
        });
        let verdict = if self.viewer.is_some() {
            Err(Hidden::Covered)
        } else {
            presence(window_active, selected, layout.as_ref(), covers)
        };
        self.hidden = verdict.err();
        let newly_seen = selected && layout.is_some() && !s.seen;
        s.seen |= newly_seen;
        // The command block overflows when its content is taller than its viewport (measured in the last frame).
        if let Some((over, scrolled)) = self.drawn.command_overflow() {
            s.state.measured(over > px(0.5));
            // Only a human scroll moves the command block (nothing here sets its offset).
            if over > px(0.5) && scrolled >= over - px(1.0) {
                s.state.scrolled(true);
            }
        }
        let now = Instant::now();
        // S4: the identity, the command or the buttons moved while presented: hidden, then presented again, so the
        // arming delay starts over and nothing is decided on a control that just moved under the pointer.
        let moved = s.state.is_presented()
            && verdict.is_ok()
            && match (s.presented_at, layout) {
                (Some(a), Some(b)) => {
                    a.identity != b.identity
                        || a.command != b.command
                        || a.file != b.file
                        || a.buttons != b.buttons
                }
                _ => false,
            };
        if moved {
            s.state.observe(false, now);
            self.backend.card_hidden(&s.request_id);
        }
        match s.state.observe(verdict.is_ok(), now) {
            Some(true) => {
                s.presented_at = layout;
                self.backend.card_presented(&s.request_id, s.render);
                if let Some(at) = s.state.armed_at() {
                    let wait = at.saturating_duration_since(now) + Duration::from_millis(15);
                    self.arm_timer = Some(cx.spawn(async move |this, cx| {
                        cx.background_executor().timer(wait).await;
                        let _ = this.update(cx, |_, cx| cx.notify());
                    }));
                }
                cx.notify();
            }
            Some(false) => {
                s.presented_at = None;
                self.backend.card_hidden(&s.request_id);
                self.arm_timer = None;
                cx.notify();
            }
            None => {}
        }
        newly_seen
    }

    fn focus_now(&self, window: &Window, cx: &App) -> Focus {
        if self.note.focus_handle(cx).is_focused(window) {
            Focus::Note
        } else if self.focus.contains_focused(window, cx) {
            Focus::Card
        } else {
            Focus::Elsewhere
        }
    }

    fn decide(&mut self, decision: UserDecision, pause: bool, cx: &mut Context<Self>) {
        // A key or click handled before the frame that draws the viewer (code review R2 S2).
        if self.viewer.is_some() {
            return;
        }
        let Some(s) = self.shown.as_mut() else {
            return;
        };
        let approve = matches!(decision, UserDecision::Approve { .. });
        let now = Instant::now();
        if approve
            && (s.state.approve_ready(self.hidden, now).is_err()
                || self.tab.card().is_some_and(crate::agents_file::reading))
        {
            return;
        }
        if let UserDecision::Approve { repeat: Some(_) } = decision {
            let offered = self
                .tab
                .card()
                .is_some_and(|c| s.state.offers_repeat(c.repeat_allowed, s.text.non_ascii));
            // M5: a choice counts only once the arming delay has passed since the choices appeared.
            let settled = s
                .repeat_opened
                .is_some_and(|t| now >= t + s.state.armed_after.max(MIN_SETTLE));
            if !offered || !settled {
                return;
            }
        }
        // S11: pausing is the safe direction; it happens whether or not the service still takes the reject.
        if pause {
            self.backend.pause_client(&self.tab.key.client);
        }
        match self.backend.decide(&s.request_id, s.render, decision) {
            Ok(()) => {
                s.state.refusal = None;
                cx.emit(AgentTabEvent::Decided {
                    request_id: s.request_id.clone(),
                    approved: approve,
                });
            }
            Err(e) => s.state.refusal = Some(refusal_text(&e)),
        }
        cx.notify();
    }

    fn on_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let m = &ev.keystroke.modifiers;
        if self.viewer.is_some() && !m.modified() && self.viewer_key(&ev.keystroke.key, cx) {
            cx.stop_propagation();
            return;
        }
        let act = key_act(&ev.keystroke.key, m.platform, m.control, m.shift, m.alt);
        if act == KeyAct::Nothing {
            return;
        }
        let focus = self.focus_now(window, cx);
        // ⌘/Ctrl+Backspace in the note field is the field's own delete-to-start (step-3d review N3): not a Reject, and
        // not swallowed.
        if act == KeyAct::Reject && focus != Focus::Card {
            return;
        }
        // Handled here whatever happens next: the chord never reaches anything else from inside an agent tab.
        cx.stop_propagation();
        // M2 (code review), R1 (recheck): a key held down repeats; only a fresh press approves, never the repeat that
        // arrives after the next card arms. Fresh means: the chord was released since the last one.
        if ev.is_held || std::mem::replace(&mut self.chord_down, true) {
            return;
        }
        if act == KeyAct::File {
            if focus == Focus::Card && self.viewer.is_none() {
                self.file_act(window, cx);
            }
            return;
        }
        if act == KeyAct::Reject {
            // The keyboard path to Reject (3c recheck): from the card only, never from the note field (the note is
            // sent with a click on Reject), and only while the card is on screen.
            if focus == Focus::Card && self.hidden.is_none() {
                self.decide(UserDecision::Reject { note: None }, false, cx);
            }
            return;
        }
        let ok = self
            .shown
            .as_ref()
            .is_some_and(|s| s.state.chord_approves(focus, self.hidden, Instant::now()));
        if ok {
            self.decide(UserDecision::Approve { repeat: None }, false, cx);
        }
    }

    fn strip(&self) -> impl IntoElement {
        let id = &self.tab.identity;
        let root = id
            .destination
            .split_once('@')
            .is_some_and(|(u, _)| u == "root");
        let (col, _) = class_style(id.class);
        div()
            .flex_none()
            .flex()
            .flex_col()
            .child(div().h(px(size::BAND)).w_full().bg(c(col)))
            .child(
                div()
                    .debug_selector(|| "agent-strip".into())
                    .h(px(size::IDENTITY_STRIP))
                    .px_2()
                    .flex()
                    .items_center()
                    .gap_2()
                    .bg(c(color::APP))
                    .border_b_1()
                    .border_color(c(color::SEPARATOR))
                    .child(plate(id.class.plate().into(), col, true))
                    // l10n: not-ui plate
                    .child(plate(
                        format!("AGENT · {}", id.client),
                        color::ACCENT,
                        false,
                    ))
                    .when(root, |d| d.child(plate("ROOT".into(), color::PROD, true))) // l10n: not-ui plate
                    .child(
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .font_family(theme::MONO_FONT)
                            .text_size(px(size::UI_SECONDARY))
                            .child(id.destination.clone()),
                    )
                    .children((!id.via.is_empty()).then(|| {
                        div()
                            .flex_none()
                            .text_size(px(size::UI_SECONDARY))
                            .text_color(c(color::TEXT_SECONDARY))
                            .child(tr!(
                                ctx = "identity strip",
                                "via {jump}",
                                jump = id.via.join(", ")
                            ))
                    })),
            )
    }

    fn log(&self) -> impl IntoElement {
        let mut list = div()
            .id("agent-log")
            .debug_selector(|| "agent-log".into())
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.log_scroll)
            .px_3()
            .py_2()
            .flex()
            .flex_col()
            .gap_2();
        if self.tab.log.is_empty() {
            list = list.child(
                div()
                    .text_color(c(color::TEXT_TERTIARY))
                    .child(tr!("Requests from this agent on this host appear here.")),
            );
        }
        for b in &self.tab.log {
            let (word, col) = match b.outcome {
                Outcome::Waiting => (tr!(ctx = "agent log", "Waiting for you"), color::WARN),
                Outcome::ApprovedByYou => (tr!(ctx = "agent log", "Approved by you"), color::OK),
                Outcome::RejectedByYou => (
                    tr!(ctx = "agent log", "Rejected by you"),
                    color::TEXT_SECONDARY,
                ),
                Outcome::EndedWithoutYou => (
                    tr!(ctx = "agent log", "Ended without your decision"),
                    color::TEXT_TERTIARY,
                ),
                Outcome::InWindow => (
                    tr!(ctx = "agent log", "Repeat you allowed"),
                    color::TEXT_SECONDARY,
                ),
            };
            // S9: agent text, cleaned of controls and invisible characters before it is drawn.
            let first = myxterm_agent_policy::text::sanitise_line(
                b.command.lines().next().unwrap_or_default(),
                200,
            );
            let more = b.command.lines().count().saturating_sub(1);
            list = list.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .px_2()
                    .py_1()
                    .rounded(px(size::R_SM))
                    .bg(c(color::SURFACE))
                    .child(
                        div()
                            .font_family(theme::MONO_FONT)
                            .text_size(px(size::UI_SECONDARY))
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .child(first),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .text_size(px(size::CAPTION))
                            .child(div().text_color(c(col)).child(word))
                            .when(more > 0, |d| {
                                d.child(div().text_color(c(color::TEXT_TERTIARY)).child(trn!(
                                    n = more,
                                    one = "and {n} more line",
                                    other = "and {n} more lines"
                                )))
                            }),
                    )
                    .children(b.note.as_ref().map(|n| {
                        div()
                            .text_size(px(size::UI_SECONDARY))
                            .text_color(c(color::WARN))
                            .child(file_block::note(n))
                    })),
            );
        }
        crate::page_scroll::tracked(
            "agent-log-bar",
            div().flex_1().min_h_0().flex().flex_col(),
            &self.log_scroll,
            list,
        )
    }

    /// The command, every character drawn (M1): line numbers, soft wraps, blanks and markers.
    fn command_block(&self, s: &Shown) -> impl IntoElement {
        let drawn = self.drawn.clone();
        let digits = s.text.lines.len().to_string().len();
        // The padding is inside the scrolled content: the viewport's scroll extent is the text's own overflow.
        let mut lines = div()
            .relative()
            .flex()
            .flex_col()
            .px_2()
            .py_1()
            .child(capture(self.drawn.clone(), |d| &d.command_text));
        for l in &s.text.lines {
            let mut row = div().flex().flex_wrap().items_start();
            for seg in &l.segs {
                row = row.children(segment(seg));
            }
            // M4: the CR of a CRLF line end is shown, like any other control.
            if l.ending == card_text::Ending::CrLf {
                row = row.children(segment(&Seg::Control(0x0D)));
            }
            lines = lines.child(
                div()
                    .flex()
                    .gap_2()
                    .child(
                        div()
                            .flex_none()
                            .w(px(8.0 * digits as f32 + 4.0))
                            .text_color(c(color::TEXT_TERTIARY))
                            .child(format!("{:>digits$}", l.number)),
                    )
                    .child(div().flex_1().min_w_0().child(row)),
            );
        }
        // The viewport's bounds come from a wrapper that does not scroll (a child of the scroll container moves).
        div()
            .relative()
            .flex_none()
            .child(
                div()
                    .id("agent-command")
                    .debug_selector(|| "agent-command".into())
                    .max_h(px(COMMAND_MAX_H))
                    .overflow_y_scroll()
                    .track_scroll(&self.command_scroll)
                    .rounded(px(size::R_SM))
                    .bg(c(color::TERMINAL))
                    .border_1()
                    .border_color(c(color::BORDER))
                    .font_family(theme::MONO_FONT)
                    .text_size(px(size::TERMINAL_FONT))
                    .child(lines),
            )
            .child(capture(drawn, |d| &d.command))
    }

    fn card(&self, card: &ApprovalCard, s: &Shown, cx: &mut Context<Self>) -> impl IntoElement {
        let now = Instant::now();
        let ready = s.state.approve_ready(self.hidden, now);
        let reading = crate::agents_file::reading(card);
        let (col, _) = class_style(card.class);
        let drawn_id = self.drawn.clone();
        let drawn_btn = self.drawn.clone();
        let drawn_card = self.drawn.clone();
        let small = |d: gpui::Div| d.w_full().text_size(px(size::UI_SECONDARY));
        let mut facts = div()
            .flex()
            .flex_col()
            .gap_1()
            .text_size(px(size::UI_SECONDARY));
        // 3. New or repeated.
        facts = facts.child(if card.new_command {
            div()
                .text_color(c(color::WARN))
                .child(tr!("New command on this host"))
        } else {
            div().child(trn!(
                n = card.times_approved as usize,
                one = "Approved {n} time in this grant since MyXterm started",
                other = "Approved {n} times in this grant since MyXterm started"
            ))
        });
        // 4. Saved passwords (and, in words, a port other than 22 the human allowed: S12) and legacy algorithms.
        for r in &card.releases {
            facts = facts.child(
                small(div())
                    .when(r.other_port, |d| d.text_color(c(color::WARN)))
                    .child(tr!(
                        safety,
                        "MyXterm may send the saved password ‘{credential}’ to {destination}",
                        credential = r.credential,
                        destination = r.destination
                    )),
            );
            if r.other_port {
                let port = r.destination.rsplit(':').next().unwrap_or_default();
                facts = facts.child(small(div()).text_color(c(color::WARN)).child(tr!(
                    safety,
                    "Port {port} is not 22: you allowed sending the password there in this grant.",
                    port = port
                )));
            }
        }
        for l in &card.legacy {
            facts = facts.child(small(div()).text_color(c(color::WARN)).child(tr!(
                safety,
                "Legacy algorithms on: {what}",
                what = l
            )));
        }
        // 5. Who receives the output.
        facts = facts.child(small(div()).child(tr!(
            safety,
            "{client} and its model provider will receive the output.",
            client = card.client
        )));
        if let Some(t) = card.grant_expires {
            facts = facts.child(
                small(div())
                    .text_color(c(color::TEXT_SECONDARY))
                    .child(tr!("Grant ends at {time}", time = when(t))),
            );
        }
        // 7. The velocity brake.
        if card.recent_approvals as usize > limits::VELOCITY_APPROVALS {
            facts = facts.child(div().text_color(c(color::WARN)).child(trn!(
                n = card.recent_approvals as usize,
                one = "{n} approved in the last 5 minutes",
                other = "{n} approved in the last 5 minutes"
            )));
        }
        let marks = s.text.has_marks().then(|| {
            let mut parts = Vec::new();
            if s.text.non_ascii > 0 {
                parts.push(trn!(
                    n = s.text.non_ascii,
                    one = "Contains {n} character outside ASCII",
                    other = "Contains {n} characters outside ASCII"
                ));
            }
            if s.text.controls > 0 {
                parts.push(trn!(
                    n = s.text.controls,
                    one = "{n} control character",
                    other = "{n} control characters"
                ));
            }
            div()
                .text_size(px(size::UI_SECONDARY))
                .text_color(c(color::WARN))
                .child(parts.join(" · "))
        });
        // The agent's words, apart from MyXterm's own facts (MCP_SCRIPT_FILES R1 M6).
        let words = card.reason.is_some() || card.expected.is_some();
        let reason = words.then(|| {
            let open = s.reason_open;
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .id("agent-reason-toggle")
                        .cursor_pointer()
                        .text_size(px(size::UI_SECONDARY))
                        .text_color(c(color::TEXT_SECONDARY))
                        // l10n: not-ui disclosure arrow after the label
                        .child(format!(
                            "{} {}",
                            if card.expected.is_some() {
                                tr!("Agent's description and expectation (unverified)")
                            } else {
                                tr!("Agent's description (unverified)")
                            },
                            if open { "▾" } else { "▸" }
                        ))
                        .on_click(cx.listener(|v, _, _, cx| {
                            if let Some(s) = v.shown.as_mut() {
                                s.reason_open = !s.reason_open;
                            }
                            cx.notify();
                        })),
                )
                .when(open, |d| {
                    let said = |t: &str| {
                        small(div())
                            .px_2()
                            .text_color(c(color::TEXT_SECONDARY))
                            .child(myxterm_agent_policy::text::sanitise_line(t, 2000))
                    };
                    d.children(card.reason.as_deref().map(said)).children(
                        card.expected
                            .as_deref()
                            .map(|e| said(&tr!("The agent expects: {expected}", expected = e))),
                    )
                })
        });
        // S4/S12: one line of fixed height above the buttons says why Approve is off; it never moves the buttons.
        let status: Option<&'static str> = match ready {
            Ok(()) | Err(Blocked::Arming(_)) => None,
            Err(Blocked::Hidden(Hidden::TooSmall)) => Some(tr!("Make the window larger to decide")),
            Err(Blocked::Hidden(Hidden::Covered)) => {
                Some(tr!("Something covers this card: close it to decide"))
            }
            Err(Blocked::Hidden(Hidden::WindowInactive)) => {
                Some(tr!("Click into MyXterm to decide"))
            }
            Err(Blocked::Hidden(_)) => None,
            Err(Blocked::ReadToEnd) => Some(tr!("Scroll to the end of the command to approve it")),
        };
        let repeat_offered = s.state.offers_repeat(card.repeat_allowed, s.text.non_ascii);
        let approve_enabled = ready.is_ok() && !reading;
        let approve = disabled_unless(
            Workspace::button_kind(
                "agent-approve",
                "check",
                tr!(button, ctx = "agent card", "Approve"),
                ButtonKind::Primary,
            )
            .debug_selector(|| "agent-approve".into()),
            approve_enabled,
        )
        .when(approve_enabled, |d| {
            d.on_click(cx.listener(|v, ev: &ClickEvent, _, cx| {
                if aimed(ev) {
                    v.decide(UserDecision::Approve { repeat: None }, false, cx)
                }
            }))
        });
        let file_path = match &card.file {
            myxterm_agent_service::CardFile::File { path, .. } => Some(path.as_str()),
            _ => None,
        };
        // M5: the repeat choices get a row of their own, above the buttons and never under the opener.
        let repeat_row = (repeat_offered && s.repeat_opened.is_some()).then(|| {
            let mut row = div()
                .debug_selector(|| "agent-repeat-row".into())
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .child(
                    small(div())
                        .w_auto()
                        .text_color(c(color::TEXT_SECONDARY))
                        .child(match file_path {
                            Some(path) => tr!(
                                safety,
                                "Approve this command, and the same command again without a card while {path} is unchanged when each run starts, for:",
                                path = path
                            ),
                            None => tr!(
                                "Approve this command, and the same command again without a card for:"
                            )
                            .into(),
                        }),
                );
            for (i, d) in limits::REPEAT_WINDOWS.iter().copied().enumerate() {
                let label = tr!(
                    button,
                    ctx = "agent card",
                    "{minutes} min",
                    minutes = d.as_secs() / 60
                );
                row = row.child(
                    disabled_unless(
                        Workspace::button_kind(
                            ("agent-repeat", i),
                            "",
                            label,
                            ButtonKind::Secondary,
                        )
                        .debug_selector(move || format!("agent-repeat-{i}")),
                        approve_enabled,
                    )
                    .when(approve_enabled, |b| {
                        b.on_click(cx.listener(move |v, ev: &ClickEvent, _, cx| {
                            if aimed(ev) {
                                v.decide(UserDecision::Approve { repeat: Some(d) }, false, cx)
                            }
                        }))
                    }),
                );
            }
            // MCP_SCRIPT_FILES R1 S10: what a window means for the saved sign-in.
            row.child(
                small(div())
                    .text_color(c(color::TEXT_SECONDARY))
                    .child(trn!(
                        n = limits::REPEAT_RUNS as usize,
                        one = "At most {n} more run. It signs in to the host again.",
                        other = "At most {n} more runs. Each one signs in to the host again."
                    )),
            )
        });
        let mut buttons = div()
            .debug_selector(|| "agent-buttons".into())
            .relative()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(
                Workspace::button_kind(
                    "agent-reject",
                    "",
                    tr!(button, ctx = "agent card", "Reject"),
                    ButtonKind::Secondary,
                )
                .debug_selector(|| "agent-reject".into())
                .on_click(cx.listener(|v, ev: &ClickEvent, _, cx| {
                    if !aimed(ev) {
                        return;
                    }
                    let note = v.note.read(cx).text();
                    let note = (!note.trim().is_empty()).then_some(note);
                    v.decide(UserDecision::Reject { note }, false, cx)
                })),
            )
            .child(
                div()
                    .debug_selector(|| "agent-note".into())
                    .w(px(220.0))
                    .child(self.note.clone()),
            )
            .child(
                Workspace::button_kind(
                    "agent-reject-pause",
                    "",
                    tr!(button, ctx = "agent card", "Reject and pause client"),
                    ButtonKind::Danger,
                )
                .on_click(cx.listener(|v, ev: &ClickEvent, _, cx| {
                    if aimed(ev) {
                        v.decide(UserDecision::Reject { note: None }, true, cx)
                    }
                })),
            )
            .child(div().flex_1());
        if repeat_offered && !reading && s.repeat_opened.is_none() {
            buttons = buttons.child(
                Workspace::button_kind(
                    "agent-repeat-open",
                    "",
                    tr!(button, ctx = "agent card", "Approve and allow again…"),
                    ButtonKind::Ghost,
                )
                .debug_selector(|| "agent-repeat-open".into())
                .on_click(cx.listener(|v, ev: &ClickEvent, _, cx| {
                    if !aimed(ev) {
                        return;
                    }
                    if let Some(s) = v.shown.as_mut() {
                        s.repeat_opened = Some(Instant::now());
                    }
                    cx.notify();
                })),
            );
        }
        buttons = buttons
            // The keyboard path, in words beside the button (no tooltip over the card: review S3).
            .child(
                div()
                    .text_size(px(size::CAPTION))
                    .text_color(c(color::TEXT_TERTIARY))
                    .child(APPROVE_KEYS.join(" ")), // l10n: not-ui key caps
            )
            .child(approve)
            .child(capture(drawn_btn, |d| &d.buttons));
        let queued = self.tab.queue.len();
        let root = card
            .destination
            .split_once('@')
            .is_some_and(|(u, _)| u == "root");
        div()
            .debug_selector(|| "agent-card".into())
            .relative()
            .flex_none()
            .m_2()
            .p_3()
            .flex()
            .flex_col()
            .gap_2()
            .rounded(px(size::R_LG))
            .bg(c(color::RAISED))
            .border_1()
            .border_color(c(col))
            .shadow(theme::elevation(2))
            // 1. Identity. Every value wraps (S7): nothing of it is cut at the edge.
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .flex()
                            .items_start()
                            .gap_2()
                            .child(plate(card.class.plate().into(), col, true))
                            .when(root, |d| d.child(plate("ROOT".into(), color::PROD, true))) // l10n: not-ui plate
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .font_family(theme::MONO_FONT)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(card.destination.clone()),
                            )
                            // S4: the queue count sits in the header, where it moves nothing under the pointer.
                            .when(queued > 0, |d| {
                                d.child(
                                    div()
                                        .flex_none()
                                        .text_size(px(size::UI_SECONDARY))
                                        .text_color(c(color::TEXT_SECONDARY))
                                        .child(trn!(
                                            n = queued,
                                            one = "{n} more waiting",
                                            other = "{n} more waiting"
                                        )),
                                )
                            }),
                    )
                    .children(card.via.iter().map(|v| {
                        small(div()).text_color(c(color::TEXT_SECONDARY)).child(tr!(
                            ctx = "identity strip",
                            "via {jump}",
                            jump = v
                        ))
                    }))
                    .children(card.proxy.iter().map(|p| {
                        small(div()).text_color(c(color::WARN)).child(tr!(
                            safety,
                            "proxy {proxy}",
                            proxy = p
                        ))
                    }))
                    .when(!card.proxy_command.is_empty(), |d| {
                        d.child(small(div()).text_color(c(color::WARN)).child(tr!(
                            safety,
                            "ProxyCommand {command}",
                            command = card.proxy_command.join(" ")
                        )))
                    })
                    .when(!card.host_keys.is_empty(), |d| {
                        d.child(
                            small(div())
                                .text_color(c(color::OK))
                                .child(tr!(safety, "Host keys must match the grant:")),
                        )
                        .children(card.host_keys.iter().map(|k| {
                            div()
                                .w_full()
                                .pl_2()
                                .font_family(theme::MONO_FONT)
                                .text_size(px(size::CAPTION))
                                .text_color(c(color::TEXT_SECONDARY))
                                .child(format!("{}  {}", k.hop, k.fingerprint))
                        }))
                    })
                    .child(capture(drawn_id, |d| &d.identity)),
            )
            // 2. The exact command.
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(tr!(ctx = "agent card", "Run command")),
                    )
                    .children(marks),
            )
            .child(self.command_block(s))
            .children(self.file_block(card, s, cx))
            .child(facts)
            .children(reason)
            .children(repeat_row)
            .child(
                div()
                    .debug_selector(|| "agent-status".into())
                    .h(px(18.0))
                    .text_size(px(size::UI_SECONDARY))
                    .text_color(c(color::WARN))
                    .children(
                        status.map(|t| div().debug_selector(|| "agent-blocked".into()).child(t)),
                    ),
            )
            .children(s.state.refusal.clone().map(|t| {
                div()
                    .debug_selector(|| "agent-refusal".into())
                    .text_size(px(size::UI_SECONDARY))
                    .text_color(c(color::ERROR))
                    .child(t)
            }))
            .child(buttons)
            .child(capture(drawn_card, |d| &d.card))
    }

    fn withdrawn(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .debug_selector(|| "agent-withdrawn".into())
            .flex_none()
            .m_2()
            .p_3()
            .flex()
            .items_center()
            .gap_3()
            .rounded(px(size::R_LG))
            .bg(c(color::RAISED))
            .border_1()
            .border_color(c(color::BORDER))
            // Away from where Approve was: the next card opens only on purpose (M3).
            .when(!self.tab.queue.is_empty(), |d| {
                d.child(
                    Workspace::button_kind(
                        "agent-show-next",
                        "",
                        tr!(button, ctx = "agent card", "Show next request"),
                        ButtonKind::Secondary,
                    )
                    .debug_selector(|| "agent-show-next".into())
                    .on_click(cx.listener(|_, ev: &ClickEvent, _, cx| {
                        if aimed(ev) {
                            cx.emit(AgentTabEvent::ShowNext)
                        }
                    })),
                )
            })
            .child(
                div()
                    .flex_1()
                    .text_color(c(color::WARN))
                    .child(tr!("The agent withdrew the request you were looking at.")),
            )
    }
}

/// Records where an element was drawn. A change asks for one more frame, so the presentation predicate sees the new
/// layout (nothing is redrawn while the layout stays put: idle stays at 0 %).
fn capture(
    drawn: Rc<Drawn>,
    pick: fn(&Drawn) -> &Cell<Option<Bounds<Pixels>>>,
) -> impl IntoElement {
    canvas(
        move |b, window, cx| {
            if pick(&drawn).replace(Some(b)) != Some(b) {
                // After this frame: a refresh requested while drawing would be dropped.
                let handle = window.window_handle();
                cx.defer(move |cx| {
                    let _ = handle.update(cx, |_, window, _| window.refresh());
                });
            }
        },
        |_, _, _, _| {},
    )
    // Pinned to the corner: an absolute child without insets sits where it would flow, after the content.
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

fn disabled_unless(b: gpui::Stateful<gpui::Div>, enabled: bool) -> gpui::Stateful<gpui::Div> {
    if enabled {
        b
    } else {
        b.opacity(0.45).cursor_default()
    }
}

/// A class's colour and band.
fn class_style(class: EnvClass) -> (u32, ()) {
    match class {
        EnvClass::Lab => (color::LAB, ()),
        EnvClass::Stg => (color::STG, ()),
        EnvClass::Prod => (color::PROD, ()),
    }
}

/// A decision click: one mouse click, not the click that brought the window to the front, not a double click, not
/// Enter or Space on a focused button (code review M1, M5, S5). The keyboard path is the approve chord alone.
fn aimed(ev: &ClickEvent) -> bool {
    match ev {
        ClickEvent::Mouse(m) => m.up.click_count == 1 && !m.down.first_mouse,
        ClickEvent::Keyboard(_) | ClickEvent::Touch(_) => false,
    }
}

/// One segment of a command line as drawn: plain text and blanks in pieces of at most
/// [`card_text::PIECE`] characters, so a line wraps between any two pieces (code review M3); everything not plain
/// ASCII in the marker style with its code (S6: the glyph alone may be blank, or missing from the font).
fn segment(seg: &Seg) -> Vec<gpui::AnyElement> {
    let marker = |text: String| {
        div()
            .px(px(2.0))
            .mx(px(1.0))
            .rounded(px(2.0))
            .border_1()
            .border_color(c(color::WARN))
            .text_color(c(color::WARN))
            .child(text)
            .into_any_element()
    };
    let plain = |t: &str, col: Option<u32>| {
        card_text::pieces(t)
            .map(|p| {
                div()
                    .when_some(col, |d, col| d.text_color(c(col)))
                    .child(p.to_owned())
                    .into_any_element()
            })
            .collect::<Vec<_>>()
    };
    match seg {
        Seg::Text(t) => plain(t, None),
        Seg::Blanks(n) => {
            // One visible glyph per space; the count from BLANK_COUNT_FROM on, as a chip of its own.
            let mut out = plain(&"·".repeat(*n), Some(color::TEXT_TERTIARY));
            if *n >= card_text::BLANK_COUNT_FROM {
                out.push(marker(format!("{n}×␠"))); // l10n: not-ui blank count chip
            }
            out
        }
        Seg::Tab => vec![
            div()
                .text_color(c(color::TEXT_TERTIARY))
                .child("→\u{2003}")
                .into_any_element(),
        ],
        Seg::Control(code) => vec![marker(card_text::code(*code))],
        Seg::Invisible(ch) => vec![marker(card_text::code(u32::from(*ch)))],
        Seg::Byte(b) => vec![marker(format!("0x{b:02X}"))], // l10n: not-ui a byte's value
        Seg::NonAscii(ch) => vec![marker(format!("{ch} {}", card_text::code(u32::from(*ch))))],
    }
}

/// When a grant ends, in the local time zone.
fn when(t: jiff::Timestamp) -> String {
    t.to_zoned_datetime(jiff::tz::TimeZone::system())
        .strftime("%Y-%m-%d %H:%M")
        .to_string()
}

fn refusal_text(e: &DecideError) -> String {
    match e {
        DecideError::UnknownRequest | DecideError::NotPending => {
            tr!("This request is no longer waiting.").into()
        }
        DecideError::NotArmed => tr!(
            "Not accepted: the card was not on screen long enough. Look at it again, then decide."
        )
        .into(),
        DecideError::StaleRender => {
            tr!("Not accepted: the card changed since it was drawn. Look at it again, then decide.")
                .into()
        }
        DecideError::RepeatNotAllowed => {
            tr!("Not accepted: repeating is not allowed for this host.").into()
        }
        DecideError::Busy => {
            tr!("Not accepted yet: another command of this agent is still running. The card stays.")
                .into()
        }
        DecideError::NoFile => tr!("MyXterm can't tell which file this command runs.").into(),
        DecideError::TooManyChecks => {
            tr!("Not checked: too many checks in the last 5 minutes. You can still decide.").into()
        }
        DecideError::NoLongerAllowed(code) => tr!(
            "Withdrawn: the client, grant or host changed since the card was shown ({code}).",
            code = format!("{code:?}")
        ),
    }
}

impl Render for AgentTabView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let drawn = self.drawn.clone();
        let bottom: Option<gpui::AnyElement> =
            match (&self.tab.front, self.tab.card(), self.shown.as_ref()) {
                (Front::Withdrawn, _, _) => Some(self.withdrawn(cx).into_any_element()),
                (Front::Card(_), Some(card), Some(s)) => {
                    let card = card.clone();
                    // A borrow of `self.shown` can't cross `cx.listener`; the view state is cheap to clone (the
                    // command's layout is shared).
                    let s = s.clone();
                    Some(self.card(&card, &s, cx).into_any_element())
                }
                _ => None,
            };
        div()
            .id("agent-tab")
            .debug_selector(|| "agent-tab".into())
            .track_focus(&self.focus)
            .key_context("AgentTab")
            .on_key_down(cx.listener(Self::on_key))
            // The chord counts as released only when its modifier goes up: on X11 a held key repeats as release and
            // press pairs, so an Enter key-up proves nothing (step-3d recheck R3).
            .on_modifiers_changed(cx.listener(|v, ev: &gpui::ModifiersChangedEvent, _, _| {
                let m = &ev.modifiers;
                if !(if cfg!(target_os = "macos") {
                    m.platform
                } else {
                    m.control
                }) {
                    v.chord_down = false;
                }
            }))
            .on_scroll(cx.listener(|_, _, _, cx| {
                // A human scroll: the command's end counts as read once its last line was in view. The new position
                // is drawn in the next frame, where `observe` checks it; this frame only asks for that frame.
                cx.notify();
            }))
            .relative()
            .size_full()
            .overflow_hidden()
            .flex()
            .flex_col()
            .bg(c(color::TERMINAL))
            .child(self.strip())
            .child(self.log())
            .children(bottom)
            .children(self.viewer(cx))
            .child(capture(drawn, |d| &d.pane))
    }
}
