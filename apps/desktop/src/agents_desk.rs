//! Where agent requests wait (MCP-001 step 3c, design `MCP_STEP3_UI.md` 1.5 and review M3, M9): one agent tab per
//! (client, profile), one card shown per tab, the rest queued behind it, and at most [`MAX_TABS`] agent tabs; requests
//! for other pairs wait unplaced (the Agents page lists them). Pure: the workspace feeds it service events and the
//! human's actions and carries out the [`Effect`]s; no GPUI, so every rule has a unit test.
//!
//! Rules that protect the human's decision:
//! - A card that was presented and then ended by anything but the human's own decision is not silently replaced:
//!   the tab says "The agent withdrew the request you were looking at" and the next card opens only with
//!   **Show next request** (review M3).
//! - A card's content never changes while it is shown; a newer request queues behind it.
//! - New tabs are opened in the background: the desk never selects a tab or moves focus (review M9, UI_SPEC §2).

// Until step 3d starts the agent service in the app, only the debug-build fake feeds the desk: release builds with the
// feature compile it unused.
#![cfg_attr(not(any(test, debug_assertions)), allow(dead_code))]

use myxterm_agent_service::{ApprovalCard, Event};
use std::collections::VecDeque;

/// The most agent tabs open at once (review M9).
pub(crate) const MAX_TABS: usize = 8;
/// Command blocks kept in an agent tab's log; older ones drop off the top (bounded, like every list).
pub(crate) const LOG_CAP: usize = 200;
/// Decisions remembered until their request's end arrives.
const DECIDED_CAP: usize = 64;

/// One agent tab: the requests of one client for one profile.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct PairKey {
    pub client: String,
    pub profile_id: String,
}

impl PairKey {
    pub(crate) fn of(card: &ApprovalCard) -> Self {
        Self {
            client: card.client.clone(),
            profile_id: card.profile_id.clone(),
        }
    }
}

/// What the bottom of an agent tab shows.
#[derive(Debug, Clone)]
pub(crate) enum Front {
    /// Nothing waits.
    Empty,
    /// This card, unchanged for as long as it is shown.
    Card(Box<ApprovalCard>),
    /// The card the human was looking at ended without their decision; the next one waits for **Show next request**.
    Withdrawn,
}

/// How a request in the log ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// Waiting for the human (the card is shown or queued).
    Waiting,
    ApprovedByYou,
    RejectedByYou,
    /// Ended by the agent or the service (withdrawn, expired, no longer allowed).
    EndedWithoutYou,
}

/// One command block in an agent tab's log (read-only).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LogBlock {
    pub request_id: String,
    pub command: String,
    pub outcome: Outcome,
}

/// One open agent tab.
#[derive(Debug, Clone)]
pub(crate) struct AgentTab {
    pub key: PairKey,
    /// The tab's identity strip: from the card shown now, or the last one shown (code review S8: never from a queued
    /// request, so the strip and the card always name the same destination).
    pub identity: Box<ApprovalCard>,
    pub front: Front,
    /// Whether the front card has been on screen at least once: its tab selected and the card drawn, in an active
    /// window or not (the M3 rule; code review M6: a card read beside the agent's own window counts).
    pub front_seen: bool,
    pub queue: VecDeque<Box<ApprovalCard>>,
    pub log: VecDeque<LogBlock>,
    /// Bumped on every change: the view re-renders and reports presentation again when it moves.
    pub revision: u64,
}

impl AgentTab {
    fn new(card: &ApprovalCard) -> Self {
        Self {
            key: PairKey::of(card),
            identity: Box::new(card.clone()),
            front: Front::Empty,
            front_seen: false,
            queue: VecDeque::new(),
            log: VecDeque::new(),
            revision: 0,
        }
    }

    /// The card shown now, if any.
    pub(crate) fn card(&self) -> Option<&ApprovalCard> {
        match &self.front {
            Front::Card(c) => Some(c),
            _ => None,
        }
    }

    /// Requests waiting in this tab, the shown one included.
    pub(crate) fn waiting(&self) -> usize {
        usize::from(matches!(self.front, Front::Card(_))) + self.queue.len()
    }

    fn log_push(&mut self, card: &ApprovalCard) {
        if self.log.len() == LOG_CAP {
            self.log.pop_front();
        }
        self.log.push_back(LogBlock {
            request_id: card.request_id.clone(),
            command: card.command.clone(),
            outcome: Outcome::Waiting,
        });
    }

    fn log_end(&mut self, request_id: &str, outcome: Outcome) {
        if let Some(b) = self
            .log
            .iter_mut()
            .rev()
            .find(|b| b.request_id == request_id && b.outcome == Outcome::Waiting)
        {
            b.outcome = outcome;
        }
    }

    /// Show the next queued card (or nothing).
    fn advance(&mut self) {
        self.front = match self.queue.pop_front() {
            Some(c) => {
                *self.identity = (*c).clone();
                Front::Card(c)
            }
            None => Front::Empty,
        };
        self.front_seen = false;
    }
}

/// What the workspace must do after a change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Effect {
    /// Append an agent tab for this pair at the end of the tab bar, **in the background**: selection, recency, index
    /// shortcuts and the tab-bar scroll stay as they are, and focus does not move.
    Open(PairKey),
    /// This tab's content changed: re-render it.
    Changed(PairKey),
}

/// Every agent tab and every request that waits for one.
#[derive(Debug, Default)]
pub(crate) struct Desk {
    tabs: Vec<AgentTab>,
    /// Requests whose pair has no tab (all [`MAX_TABS`] are open, or the human closed it), oldest first.
    unplaced: VecDeque<Box<ApprovalCard>>,
    /// Pairs the human closed: they do not reopen by themselves until their next request.
    closed: Vec<PairKey>,
    /// The request the human just decided on (accepted by the service): its end is the human's own.
    decided: Vec<(String, Outcome)>,
}

impl Desk {
    pub(crate) fn tabs(&self) -> &[AgentTab] {
        &self.tabs
    }

    pub(crate) fn tab(&self, key: &PairKey) -> Option<&AgentTab> {
        self.tabs.iter().find(|t| &t.key == key)
    }

    fn tab_mut(&mut self, key: &PairKey) -> Option<&mut AgentTab> {
        self.tabs.iter_mut().find(|t| &t.key == key)
    }

    #[cfg(test)]
    pub(crate) fn unplaced(&self) -> impl Iterator<Item = &ApprovalCard> {
        self.unplaced.iter().map(|c| &**c)
    }

    /// Every request waiting for the human: the plate's count.
    pub(crate) fn waiting(&self) -> usize {
        self.tabs.iter().map(AgentTab::waiting).sum::<usize>() + self.unplaced.len()
    }

    /// One service event.
    pub(crate) fn apply(&mut self, event: &Event) -> Vec<Effect> {
        match event {
            Event::Approval(card) => self.arrive(card),
            Event::RequestEnded { request_id } => self.ended(request_id),
            Event::ClientPaused { .. }
            | Event::GrantSuspended { .. }
            | Event::AuditFailed
            | Event::NotesWithheld { .. } => Vec::new(),
        }
    }

    fn arrive(&mut self, card: &ApprovalCard) -> Vec<Effect> {
        let key = PairKey::of(card);
        self.closed.retain(|k| k != &key);
        let mut fx = Vec::new();
        if self.tab(&key).is_none() {
            if self.tabs.len() >= MAX_TABS {
                self.unplaced.push_back(Box::new(card.clone()));
                return fx;
            }
            self.tabs.push(AgentTab::new(card));
            fx.push(Effect::Open(key.clone()));
            // Older requests of this pair that waited unplaced come first, oldest first.
            let (mine, rest): (VecDeque<_>, VecDeque<_>) =
                self.unplaced.drain(..).partition(|c| PairKey::of(c) == key);
            self.unplaced = rest;
            for c in mine {
                self.enqueue(&c);
            }
        }
        self.enqueue(card);
        fx.push(Effect::Changed(key));
        fx
    }

    /// Put `card` into its pair's open tab: shown if nothing is, queued otherwise.
    fn enqueue(&mut self, card: &ApprovalCard) {
        let key = PairKey::of(card);
        let tab = self.tab_mut(&key).expect("the pair's tab is open");
        tab.log_push(card);
        match tab.front {
            Front::Empty => {
                *tab.identity = card.clone();
                tab.front = Front::Card(Box::new(card.clone()));
                tab.front_seen = false;
            }
            Front::Card(_) | Front::Withdrawn => tab.queue.push_back(Box::new(card.clone())),
        }
        tab.revision += 1;
    }

    fn ended(&mut self, request_id: &str) -> Vec<Effect> {
        let by_human = self
            .decided
            .iter()
            .position(|(id, _)| id == request_id)
            .map(|i| self.decided.swap_remove(i).1);
        self.unplaced.retain(|c| c.request_id != request_id);
        let Some(tab) = self.tabs.iter_mut().find(|t| {
            t.card().is_some_and(|c| c.request_id == request_id)
                || t.queue.iter().any(|c| c.request_id == request_id)
        }) else {
            return Vec::new();
        };
        tab.log_end(request_id, by_human.unwrap_or(Outcome::EndedWithoutYou));
        if tab.card().is_some_and(|c| c.request_id == request_id) {
            if by_human.is_none() && tab.front_seen {
                // M3: the human was looking at it; never put another card in its place unasked.
                tab.front = Front::Withdrawn;
                tab.front_seen = false;
            } else {
                tab.advance();
            }
        } else {
            tab.queue.retain(|c| c.request_id != request_id);
        }
        tab.revision += 1;
        vec![Effect::Changed(tab.key.clone())]
    }

    /// The card of `key` was on screen (its tab selected and the card drawn).
    pub(crate) fn seen(&mut self, key: &PairKey) {
        if let Some(t) = self.tab_mut(key)
            && matches!(t.front, Front::Card(_))
        {
            t.front_seen = true;
        }
    }

    /// The service accepted the human's decision on `request_id`; its end is the human's own.
    pub(crate) fn decided(&mut self, request_id: &str, approved: bool) {
        let outcome = if approved {
            Outcome::ApprovedByYou
        } else {
            Outcome::RejectedByYou
        };
        self.decided.retain(|(id, _)| id != request_id);
        // Bounded: an end that never comes must not grow the list (a decided request ends within the service's
        // limits; the oldest are dropped first).
        if self.decided.len() >= DECIDED_CAP {
            self.decided.remove(0);
        }
        self.decided.push((request_id.to_string(), outcome));
    }

    /// **Show next request** on a tab that says its card was withdrawn.
    pub(crate) fn show_next(&mut self, key: &PairKey) -> Vec<Effect> {
        let Some(t) = self.tab_mut(key) else {
            return Vec::new();
        };
        if !matches!(t.front, Front::Withdrawn) {
            return Vec::new();
        }
        t.advance();
        t.revision += 1;
        vec![Effect::Changed(key.clone())]
    }

    /// The human closed the agent tab of `key`. Its requests keep waiting (unplaced, still counted on the plate);
    /// the tab reopens on the pair's next request. A free slot goes to the oldest unplaced pair.
    pub(crate) fn close(&mut self, key: &PairKey) -> Vec<Effect> {
        let Some(i) = self.tabs.iter().position(|t| &t.key == key) else {
            return Vec::new();
        };
        let mut t = self.tabs.remove(i);
        if let Front::Card(c) = std::mem::replace(&mut t.front, Front::Empty) {
            self.unplaced.push_back(c);
        }
        self.unplaced.extend(t.queue.drain(..));
        self.closed.push(key.clone());
        self.place()
    }

    /// Open tabs for unplaced pairs while there is room, oldest first, skipping pairs the human closed.
    fn place(&mut self) -> Vec<Effect> {
        let mut fx = Vec::new();
        while self.tabs.len() < MAX_TABS {
            let Some(i) = self
                .unplaced
                .iter()
                .position(|c| !self.closed.contains(&PairKey::of(c)))
            else {
                break;
            };
            // `arrive` opens the tab and takes the pair's other unplaced requests in order.
            let first = self.unplaced.remove(i).expect("found");
            let key = PairKey::of(&first);
            self.tabs.push(AgentTab::new(&first));
            fx.push(Effect::Open(key.clone()));
            let (mine, rest): (VecDeque<_>, VecDeque<_>) =
                self.unplaced.drain(..).partition(|c| PairKey::of(c) == key);
            self.unplaced = rest;
            self.enqueue(&first);
            for c in mine {
                self.enqueue(&c);
            }
            fx.push(Effect::Changed(key));
        }
        fx
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use myxterm_agent_policy::EnvClass;
    use std::time::Duration;

    pub(crate) fn card(id: &str, client: &str, profile: &str, command: &str) -> ApprovalCard {
        ApprovalCard {
            request_id: id.into(),
            render: 1,
            client: client.into(),
            grant: "g1".into(),
            profile_id: profile.into(),
            profile_name: format!("{profile}-name"),
            class: EnvClass::Lab,
            destination: format!("tester@{profile}.lab.example:22"),
            via: Vec::new(),
            proxy: None,
            proxy_command: Vec::new(),
            releases: Vec::new(),
            legacy: Vec::new(),
            host_keys: Vec::new(),
            grant_expires: None,
            times_approved: 0,
            recent_approvals: 0,
            command: command.into(),
            reason: None,
            new_command: true,
            repeat_allowed: true,
            armed_after: Duration::from_millis(800),
        }
    }

    fn approval(id: &str, client: &str, profile: &str) -> Event {
        Event::Approval(Box::new(card(id, client, profile, "uptime")))
    }

    fn ended(id: &str) -> Event {
        Event::RequestEnded {
            request_id: id.into(),
        }
    }

    fn key(client: &str, profile: &str) -> PairKey {
        PairKey {
            client: client.into(),
            profile_id: profile.into(),
        }
    }

    fn front_id(d: &Desk, k: &PairKey) -> Option<String> {
        d.tab(k)
            .and_then(|t| t.card())
            .map(|c| c.request_id.clone())
    }

    #[test]
    fn the_first_request_opens_one_tab_in_the_background_and_later_ones_queue() {
        let mut d = Desk::default();
        let k = key("oc", "p1");
        assert_eq!(
            d.apply(&approval("r1", "oc", "p1")),
            vec![Effect::Open(k.clone()), Effect::Changed(k.clone())]
        );
        assert_eq!(
            d.apply(&approval("r2", "oc", "p1")),
            vec![Effect::Changed(k.clone())],
            "same pair: no second tab"
        );
        assert_eq!(
            front_id(&d, &k).as_deref(),
            Some("r1"),
            "the shown card never changes"
        );
        assert_eq!(d.tab(&k).map(|t| t.queue.len()), Some(1));
        assert_eq!(d.waiting(), 2);
        // Another client on the same profile, or the same client on another profile: its own tab.
        assert!(
            d.apply(&approval("r3", "cc", "p1"))
                .contains(&Effect::Open(key("cc", "p1")))
        );
        assert!(
            d.apply(&approval("r4", "oc", "p2"))
                .contains(&Effect::Open(key("oc", "p2")))
        );
        assert_eq!(d.tabs().len(), 3);
    }

    #[test]
    fn a_human_decision_moves_on_to_the_next_card() {
        let mut d = Desk::default();
        let k = key("oc", "p1");
        d.apply(&approval("r1", "oc", "p1"));
        d.apply(&approval("r2", "oc", "p1"));
        d.seen(&k);
        d.decided("r1", true);
        d.apply(&ended("r1"));
        assert_eq!(front_id(&d, &k).as_deref(), Some("r2"));
        let t = d.tab(&k).expect("tab");
        assert!(!t.front_seen, "the new card has not been on screen yet");
        assert_eq!(t.log[0].outcome, Outcome::ApprovedByYou);
        assert_eq!(t.log[1].outcome, Outcome::Waiting);
    }

    #[test]
    fn a_presented_card_withdrawn_by_the_agent_is_not_replaced_unasked() {
        let mut d = Desk::default();
        let k = key("oc", "p1");
        d.apply(&approval("r1", "oc", "p1"));
        d.apply(&approval("r2", "oc", "p1"));
        d.seen(&k);
        d.apply(&ended("r1"));
        let t = d.tab(&k).expect("tab");
        assert!(
            matches!(t.front, Front::Withdrawn),
            "M3: the notice, not r2"
        );
        assert_eq!(t.log[0].outcome, Outcome::EndedWithoutYou);
        assert_eq!(d.waiting(), 1, "r2 still waits and is counted");
        // A new request does not take the notice's place either.
        d.apply(&approval("r3", "oc", "p1"));
        assert!(matches!(d.tab(&k).expect("tab").front, Front::Withdrawn));
        assert_eq!(d.show_next(&k), vec![Effect::Changed(k.clone())]);
        assert_eq!(front_id(&d, &k).as_deref(), Some("r2"));
        assert!(d.show_next(&k).is_empty(), "only from the notice");
    }

    #[test]
    fn a_card_never_presented_is_replaced_quietly_when_the_agent_withdraws_it() {
        let mut d = Desk::default();
        let k = key("oc", "p1");
        d.apply(&approval("r1", "oc", "p1"));
        d.apply(&approval("r2", "oc", "p1"));
        d.apply(&ended("r1"));
        assert_eq!(front_id(&d, &k).as_deref(), Some("r2"));
        d.apply(&ended("r2"));
        assert!(matches!(d.tab(&k).expect("tab").front, Front::Empty));
        assert_eq!(d.waiting(), 0);
    }

    #[test]
    fn a_queued_request_that_ends_leaves_the_shown_card_alone() {
        let mut d = Desk::default();
        let k = key("oc", "p1");
        d.apply(&approval("r1", "oc", "p1"));
        d.apply(&approval("r2", "oc", "p1"));
        d.seen(&k);
        d.apply(&ended("r2"));
        assert_eq!(front_id(&d, &k).as_deref(), Some("r1"));
        assert!(d.tab(&k).expect("tab").queue.is_empty());
        assert!(d.apply(&ended("unknown")).is_empty());
    }

    #[test]
    fn at_most_eight_agent_tabs_and_the_rest_wait_unplaced() {
        let mut d = Desk::default();
        for i in 0..MAX_TABS {
            d.apply(&approval(&format!("r{i}"), "oc", &format!("p{i}")));
        }
        assert_eq!(d.tabs().len(), MAX_TABS);
        assert!(
            d.apply(&approval("r9", "oc", "p9")).is_empty(),
            "no ninth tab"
        );
        assert_eq!(d.unplaced().count(), 1);
        assert_eq!(d.waiting(), MAX_TABS + 1);
        // Closing a tab frees the slot for the waiting pair; the closed pair's request keeps waiting, unplaced.
        let fx = d.close(&key("oc", "p0"));
        assert!(fx.contains(&Effect::Open(key("oc", "p9"))));
        assert_eq!(d.tabs().len(), MAX_TABS);
        assert_eq!(
            d.unplaced()
                .map(|c| c.request_id.as_str())
                .collect::<Vec<_>>(),
            vec!["r0"]
        );
        assert_eq!(d.waiting(), MAX_TABS + 1, "nothing is dropped");
    }

    #[test]
    fn a_closed_tab_reopens_only_on_its_next_request() {
        let mut d = Desk::default();
        let k = key("oc", "p1");
        d.apply(&approval("r1", "oc", "p1"));
        assert!(d.close(&k).is_empty(), "not reopened right away");
        assert!(d.tab(&k).is_none());
        assert_eq!(d.waiting(), 1);
        let fx = d.apply(&approval("r2", "oc", "p1"));
        assert!(fx.contains(&Effect::Open(k.clone())));
        // The reopened tab shows the older request first; the new one queues behind it.
        assert_eq!(front_id(&d, &k).as_deref(), Some("r1"));
        assert_eq!(d.unplaced().count(), 0);
        assert_eq!(d.waiting(), 2);
        d.apply(&ended("r1"));
        assert_eq!(
            front_id(&d, &k).as_deref(),
            Some("r2"),
            "never presented: replaced quietly"
        );
        assert_eq!(d.waiting(), 1);
    }

    #[test]
    fn the_strip_names_the_shown_card_not_a_queued_one() {
        let mut d = Desk::default();
        let k = key("oc", "p1");
        d.apply(&approval("r1", "oc", "p1"));
        let mut later = card("r2", "oc", "p1", "uptime");
        later.destination = "tester@other.lab.example:22".into();
        d.apply(&Event::Approval(Box::new(later)));
        let t = d.tab(&k).expect("tab");
        assert_eq!(
            t.identity.request_id, "r1",
            "the queued r2 does not change the strip"
        );
        d.decided("r1", true);
        d.apply(&ended("r1"));
        let t = d.tab(&k).expect("tab");
        assert_eq!(t.identity.destination, "tester@other.lab.example:22");
    }

    #[test]
    fn the_log_is_bounded() {
        let mut d = Desk::default();
        let k = key("oc", "p1");
        for i in 0..(LOG_CAP + 5) {
            d.apply(&approval(&format!("r{i}"), "oc", "p1"));
            d.decided(&format!("r{i}"), false);
            d.apply(&ended(&format!("r{i}")));
        }
        let t = d.tab(&k).expect("tab");
        assert_eq!(t.log.len(), LOG_CAP);
        assert_eq!(t.log[0].request_id, "r5");
        assert!(t.log.iter().all(|b| b.outcome == Outcome::RejectedByYou));
    }
}
