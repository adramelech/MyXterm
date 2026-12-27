//! The question before a session of a team connects (TEAM-001, review M3 and Q4): where a new one leads, or where the team
//! has moved one that is known. Nothing is chosen for the person, the answer is for exactly what is shown, and an old place
//! that was preferred is asked about again the next time.

use super::*;
use crate::auth_card::TYPE_AHEAD_GRACE;
use crate::teams_config;
use gpui::EventEmitter;
use myxterm_sessions::Ask;
use myxterm_sync::item::Add;
use myxterm_team::plan::{Choice, Reason, Theirs};
use myxterm_team::state::Place;
use std::collections::HashSet;
use std::time::Instant;

const WIDTH: f32 = 560.0;

/// What goes on after the answer.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Resume {
    /// The session is opened; true: in a new tab in any case.
    Open(String, bool),
    /// The tab with this number connects.
    Cold(u64),
    /// This web tab loads its page.
    Web(gpui::EntityId),
    /// Nothing connects: asked from the page.
    Page,
}

pub(super) struct Open {
    pub(super) win: strips::WinId,
    pub(super) sheet: Entity<Sheet>,
    resume: Resume,
    /// What had the keyboard on the page.
    pub(super) back: Option<FocusHandle>,
    /// Other sessions of the same tab, answered just before.
    before: HashSet<String>,
    _sub: Subscription,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Press {
    /// It is new, and the person knows where it leads now.
    Connect,
    /// It goes where the team says.
    New,
    /// This time to where it led.
    Old,
    /// From now on to where it led; the team's version is refused.
    Keep,
    /// More than a place has changed: it is decided on the page.
    Page,
    Cancel,
}

impl Press {
    /// Not before everything is said; the way out is always open.
    fn connects(self) -> bool {
        !matches!(self, Press::Page | Press::Cancel)
    }
}

pub(super) struct Answer(pub Press);

/// One line of the comparison.
struct Fact {
    label: &'static str,
    now: String,
    /// What it would be, when that is something else.
    then: Option<String>,
}

pub(super) struct Sheet {
    /// The session as it was shown: the answer is for this one.
    entry: Entry,
    /// The version that waits, as it was shown.
    pub(super) seen: Option<String>,
    env: Option<String>,
    title: String,
    facts: Vec<Fact>,
    /// Sentences, each with whether it is a warning.
    says: Vec<(bool, String)>,
    /// What the ssh config makes of the names. `None`: it is being asked.
    config: Option<Vec<(bool, String)>>,
    buttons: Vec<Press>,
    /// The button Tab went to. Nothing at first.
    at: Option<usize>,
    shown: Instant,
    /// Why the last answer wasn't done.
    pub(super) failed: Option<String>,
    focus: FocusHandle,
    _ask: gpui::Task<()>,
}

impl EventEmitter<Answer> for Sheet {}

impl Focusable for Sheet {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// `e` where the team says it is.
fn moved(e: &Entry, to: &Place) -> Entry {
    Entry {
        kind: to.kind,
        host: to.host.clone(),
        port: to.port,
        jump: to.jump.clone(),
        ..e.clone()
    }
}

fn facts(old: &Place, new: Option<&Place>, user: Option<&str>, env: Option<&str>) -> Vec<Fact> {
    let dash = || "\u{2013}".to_owned();
    let port = |p: &Place| p.port.map_or_else(dash, |n| n.to_string());
    let text = |s: &Option<String>| s.as_deref().map_or_else(dash, teams_words::plain);
    let mut out = Vec::new();
    let mut add = |label, get: &dyn Fn(&Place) -> String| {
        let now = get(old);
        let then = new.map(get).filter(|t| *t != now);
        if now != dash() || then.is_some() {
            out.push(Fact { label, now, then });
        }
    };
    let shown = |s: &str| {
        if s.is_empty() {
            dash()
        } else {
            teams_words::plain(s)
        }
    };
    add(tr!(ctx = "session field", "Type"), &|p| {
        p.kind.name().to_owned()
    });
    add(tr!(ctx = "session field", "Address"), &|p| text(&p.url));
    add(tr!(ctx = "session field", "Host"), &|p| shown(&p.host));
    add(tr!(ctx = "session field", "Port"), &port);
    add(tr!(ctx = "session field", "Jump hosts"), &|p| text(&p.jump));
    let own = |label, v: Option<&str>| {
        v.map(|v| Fact {
            label,
            now: teams_words::plain(v),
            then: None,
        })
    };
    out.extend(own(tr!(ctx = "session field", "User"), user));
    out.extend(own(tr!(ctx = "session field", "Environment"), env));
    out
}

pub(super) fn days_ago(then: u64, now: u64) -> String {
    match now.saturating_sub(then) / 86_400 {
        0 => tr!(ctx = "when", "today").into(),
        n => trn!(
            ctx = "when",
            n = usize::try_from(n).unwrap_or(usize::MAX),
            one = "{n} day ago",
            other = "{n} days ago"
        ),
    }
}

/// What a question is made of.
#[derive(Default)]
struct About {
    team: Option<myxterm_team::state::Team>,
    /// The version that waits.
    waits: Option<myxterm_team::plan::Waiting>,
    /// "Use the team's" was pressed for a session that leads elsewhere here.
    theirs: Option<Theirs>,
    /// Tunnels of the Tunnels page that go through it.
    tunnels: usize,
    /// Names of the person's other sessions that lead to the same host.
    others: Vec<String>,
    now: u64,
}

/// A team from which nothing came for so long is worth a word: the entry may be out of date.
const LONG_AGO: u64 = 30 * 86_400;

/// What a person can compare the place with (review R2 S7).
fn known_as(others: &[String]) -> String {
    let names: Vec<String> = (others.iter().take(5))
        .map(|n| format!("\u{201c}{}\u{201d}", teams_words::plain(n)))
        .collect();
    match others.len() {
        0 => tr!(safety, "No other session of yours leads to this host.").into(),
        n if n > names.len() => tr!(
            safety,
            "Your sessions to this host: {names} and {n} more.",
            names = names.join(", "),
            n = n - names.len()
        ),
        _ => tr!(
            safety,
            "Your sessions to this host: {names}.",
            names = names.join(", ")
        ),
    }
}

impl About {
    fn is_new(&self, e: &Entry) -> bool {
        self.theirs.is_none() && e.team.as_ref().is_none_or(|m| m.ask == Ask::New)
    }

    /// Where the team says it is, when that isn't where it leads.
    fn to(&self, e: &Entry) -> Option<Place> {
        match &self.theirs {
            Some(t) => Some(t.new.clone()),
            None if self.is_new(e) => None,
            None => self.waits.as_ref()?.new.clone(),
        }
    }

    fn off(&self) -> &[myxterm_sync::item::Add] {
        match (&self.theirs, &self.waits) {
            (Some(t), _) => &t.off,
            (None, Some(w)) => &w.off,
            (None, None) => &[],
        }
    }

    /// The answers that are offered: a new place only when this question shows everything that comes with it (review R2 N2).
    fn buttons(&self, e: &Entry) -> Vec<Press> {
        if self.theirs.is_some() {
            return vec![Press::New, Press::Cancel];
        }
        if self.is_new(e) {
            return vec![Press::Connect, Press::Cancel];
        }
        match &self.waits {
            Some(w) if w.is_place_only() => {
                vec![Press::New, Press::Old, Press::Keep, Press::Cancel]
            }
            _ => vec![Press::Old, Press::Page, Press::Cancel],
        }
    }

    fn says(&self, e: &Entry) -> Vec<(bool, String)> {
        let new = self.is_new(e);
        let to = self.to(e);
        let mut says = Vec::new();
        if let Some(t) = &self.team {
            let held = e.team.as_ref().and_then(|m| t.sessions.get(&m.id));
            let by = match (&self.theirs, &self.waits) {
                (Some(t), _) => t.by,
                (None, Some(w)) if !new => Some(w.doc.by),
                _ => held.and_then(|h| h.by),
            };
            // The name comes from the list of people, never from the file.
            let stranger = by.filter(|k| t.person(k).is_none());
            let by = by.and_then(|k| t.person(&k)).map(teams_words::plain);
            let team_name = teams_words::plain(&t.name);
            says.push((
                false,
                match by {
                    Some(p) => tr!(
                        "From the team \u{201c}{team}\u{201d}, signed by {person}.",
                        team = team_name,
                        person = p
                    ),
                    None => tr!("From the team \u{201c}{team}\u{201d}.", team = team_name),
                },
            ));
            // Somebody taken off the team since, for one.
            if let Some(k) = stranger {
                says.push((
                    true,
                    tr!(
                        "Signed by somebody who isn't in the team, key {code}.",
                        code = k.code()
                    ),
                ));
            }
            if let Some(h) = held.filter(|h| new && h.at > 0) {
                says.push((
                    false,
                    tr!(
                        "It came to this computer: {when}.",
                        when = days_ago(h.at, self.now)
                    ),
                ));
            }
            if self.now.saturating_sub(t.moved) >= LONG_AGO {
                says.push((
                    false,
                    tr!(
                        "Last change from the team: {when}.",
                        when = days_ago(t.moved, self.now)
                    ),
                ));
            }
            if !t.checked {
                says.push((
                    true,
                    tr!(safety, "Nobody has compared this team's code on this computer, so the names may be anybody's. Settings > Teams.").into(),
                ));
            }
            if t.notes_of(e).is_some_and(|n| n.changed) {
                says.push((
                    true,
                    tr!(
                        safety,
                        "The team has changed its notes since you looked at them last."
                    )
                    .into(),
                ));
            }
        } else {
            says.push((
                true,
                tr!(
                    safety,
                    "It came from a team folder that this computer doesn't know any more."
                )
                .into(),
            ));
        }
        let old = Place::of(e);
        if teams_words::open_to_all(to.as_ref().unwrap_or(&old)) {
            says.push((
                true,
                tr!(
                    safety,
                    "This connection isn't encrypted: what you type there can be read on the way."
                )
                .into(),
            ));
        }
        // "Use the team's" takes all of it, so all of it is shown.
        for s in self.theirs.iter().flat_map(|t| &t.sides) {
            says.push((true, teams_words::side(s)));
        }
        says.push((false, known_as(&self.others)));
        let off = self.off();
        if to.is_some() && !off.is_empty() {
            let what: Vec<String> = off.iter().map(sync_page::add_text).collect();
            says.push((
                false,
                tr!(
                    safety,
                    "With the new place this goes off here: {what}.",
                    what = what.join(", ")
                ),
            ));
            if off.contains(&Add::Credential) {
                says.push((
                    false,
                    tr!(
                        safety,
                        "Your saved password won't be used there until you choose it again."
                    )
                    .into(),
                ));
            }
        }
        if !new && self.tunnels > 0 {
            says.push((
                false,
                trn!(
                    safety,
                    n = self.tunnels,
                    one = "{n} tunnel goes through it; it stays at the old place until you take the new one.",
                    other = "{n} tunnels go through it; they stay at the old place until you take the new one."
                ),
            ));
        }
        // What this question can't show old and new of is only named, and decided where all of it stands.
        let more = (self.waits.as_ref()).filter(|w| self.theirs.is_none() && !w.is_place_only());
        if let Some(w) = more.filter(|_| !new) {
            says.push((
                true,
                tr!(
                    safety,
                    "More changes with it than the place, so it is decided in Settings > Teams:"
                )
                .into(),
            ));
            let other = w.reasons.iter().filter(|r| **r != Reason::Place);
            says.extend(other.map(|r| (true, teams_words::reason(r))));
        }
        if new {
            says.push((
                true,
                tr!(
                    safety,
                    "Check that this is the host you mean before you sign in."
                )
                .into(),
            ));
        } else if to.is_some() {
            says.push((
                true,
                tr!(safety, "Ask the person who changed it if you didn't expect this. A password typed at the wrong host is lost.").into(),
            ));
        }
        says
    }
}

/// What this computer's ssh makes of the names, and whether it has a key of the host.
fn config_says(asked: Option<&teams_config::Asked>, key: Option<bool>) -> Vec<(bool, String)> {
    let mut out: Vec<(bool, String)> = match asked {
        Some(a) => (a.names.iter().map(teams_config::words))
            .chain(teams_config::adds_words(&a.adds))
            .map(|t| (true, t))
            .collect(),
        None => vec![(
            true,
            tr!(safety, "Your ssh config couldn't be asked about this name.").into(),
        )],
    };
    out.extend(key.map(|k| {
        let text = if k {
            tr!(safety, "This computer has a host key for it.")
        } else {
            tr!(safety, "This computer has no host key for it yet.")
        };
        (false, text.to_owned())
    }));
    out
}

impl Sheet {
    fn new(e: &Entry, about: &About, cx: &mut Context<Self>) -> Sheet {
        let name = teams_words::plain(&e.name);
        let title = if about.theirs.is_some() {
            tr!(
                safety,
                "The team leads \u{201c}{name}\u{201d} to another place than you do",
                name = name
            )
        } else if about.is_new(e) {
            tr!("First connection to \u{201c}{name}\u{201d}", name = name)
        } else {
            tr!(
                safety,
                "Your team has moved \u{201c}{name}\u{201d}",
                name = name
            )
        };
        let to = about.to(e);
        let target = to.as_ref().map_or_else(|| e.clone(), |p| moved(e, p));
        let asked = cx.background_spawn(async move {
            let a = teams_config::asked(&target);
            let known = crate::keys_view::known_hosts_path();
            let key = teams_config::has_key(&target, a.as_ref(), known.as_deref());
            config_says(a.as_ref(), key)
        });
        let task = cx.spawn(async move |s, cx| {
            let found = asked.await;
            let _ = s.update(cx, |s: &mut Sheet, cx| {
                s.config = Some(found);
                cx.notify();
            });
        });
        let seen = match (&about.theirs, &about.waits) {
            (Some(t), _) => Some(t.seen.clone()),
            (None, w) => w.as_ref().map(|w| w.doc.hash.clone()),
        };
        Sheet {
            facts: facts(&Place::of(e), to.as_ref(), e.user.as_deref(), None),
            buttons: about.buttons(e),
            says: about.says(e),
            seen,
            env: e.environment.clone(),
            entry: e.clone(),
            title,
            config: None,
            at: None,
            shown: cx.background_executor().now(),
            failed: None,
            focus: cx.focus_handle(),
            _ask: task,
        }
    }

    fn answer(&mut self, p: Press, window: &mut Window, cx: &mut Context<Self>) {
        // A click takes the keyboard to its button: back.
        window.focus(&self.focus, cx);
        // Not by the click or key that was on its way when the question appeared, and not before everything is said.
        let now = cx.background_executor().now();
        let early = now.saturating_duration_since(self.shown) < TYPE_AHEAD_GRACE;
        if p.connects() && (early || self.config.is_none()) {
            return;
        }
        cx.emit(Answer(p));
    }

    fn key_down(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let m = &ev.keystroke.modifiers;
        if m.control || m.alt || m.platform {
            return;
        }
        let n = self.buttons.len();
        match ev.keystroke.key.as_str() {
            "escape" => cx.emit(Answer(Press::Cancel)),
            "tab" | "right" | "left" => {
                let back = m.shift || ev.keystroke.key == "left";
                self.at = Some(match self.at {
                    None if back => n - 1,
                    None => 0,
                    Some(i) => (i + if back { n - 1 } else { 1 }) % n,
                });
                cx.notify();
            }
            // A held key's repeats answer nothing: the Enter that opened the session must not say yes.
            "enter" | "space" if !ev.is_held => {
                if let Some(p) = self.at.and_then(|i| self.buttons.get(i)).copied() {
                    self.answer(p, window, cx);
                }
            }
            "enter" | "space" => {}
            _ => return,
        }
        cx.stop_propagation();
    }

    fn fact(f: &Fact) -> gpui::Div {
        let value = |text: &str, col: u32| {
            div()
                .min_w_0()
                .font_family(theme::MONO_FONT)
                .text_color(c(col))
                .child(text.to_owned())
        };
        let row = div().flex().gap_3().child(
            div()
                .w(px(110.0))
                .flex_none()
                .text_color(c(color::TEXT_SECONDARY))
                .child(f.label),
        );
        match &f.then {
            None => row.child(value(&f.now, color::TEXT)),
            // Marked with words and an arrow, not only by colour.
            Some(t) => row.child(
                div()
                    .min_w_0()
                    .flex()
                    .flex_wrap()
                    .gap_x_2()
                    .child(value(&f.now, color::TEXT_SECONDARY))
                    .child(value("\u{2192}", color::TEXT_SECONDARY))
                    .child(value(t, color::WARN).font_weight(FontWeight::SEMIBOLD)),
            ),
        }
    }
}

/// The ring of the button that Enter presses, inside a button without a fill of its own (BUG-212).
fn marked<E: Styled>(mut button: E) -> E {
    let ring = theme::focus_ring_for(&mut button);
    button.shadow(ring)
}

impl Render for Sheet {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let wide = f32::from(window.viewport_size().width);
        let high = f32::from(window.viewport_size().height);
        let line = |(warn, text): &(bool, String)| {
            div()
                .text_color(c(if *warn {
                    color::WARN
                } else {
                    color::TEXT_SECONDARY
                }))
                .child(text.clone())
        };
        let asking = [(false, tr!("Looking at your ssh config\u{2026}").to_owned())];
        let config = self.config.as_deref().unwrap_or(&asking);
        let ready = self.config.is_some();
        let mut buttons = div()
            .flex()
            .flex_wrap()
            .justify_end()
            .items_center()
            .gap_3();
        for (i, p) in self.buttons.iter().copied().enumerate() {
            let (id, label, kind) = match p {
                Press::Connect => (
                    "team-ask-connect",
                    tr!(button, ctx = "question about a team's session", "Connect"),
                    ButtonKind::Secondary,
                ),
                Press::New => (
                    "team-ask-new",
                    tr!(button, "Use the new place"),
                    ButtonKind::Secondary,
                ),
                Press::Old => (
                    "team-ask-old",
                    tr!(button, "Connect to the old one"),
                    ButtonKind::Secondary,
                ),
                Press::Keep => (
                    "team-ask-keep",
                    tr!(button, "Keep the old place"),
                    ButtonKind::Secondary,
                ),
                Press::Page => (
                    "team-ask-page",
                    tr!(button, "Decide in Settings > Teams"),
                    ButtonKind::Secondary,
                ),
                Press::Cancel => (
                    "team-ask-cancel",
                    tr!(button, ctx = "session tree", "Cancel"),
                    ButtonKind::Ghost,
                ),
            };
            buttons = buttons.child(
                Workspace::button_kind(id, "", label, kind)
                    .debug_selector(move || id.into())
                    .when(p.connects() && !ready, |d| d.opacity(0.45))
                    .when(self.at == Some(i), marked)
                    .on_click(cx.listener(move |s, ev: &gpui::ClickEvent, window, cx| {
                        // The keyboard answers through `key_down`, which knows a held key.
                        if !ev.is_keyboard() {
                            s.answer(p, window, cx);
                        }
                    })),
            );
        }
        let prod = self.entry.is_prod();
        div()
            .id("team-ask")
            .debug_selector(|| "team-ask".into())
            .track_focus(&self.focus)
            .key_context("TeamAsk")
            .role(gpui::Role::Dialog)
            .aria_label(self.title.clone())
            .on_key_down(cx.listener(Self::key_down))
            .occlude()
            .w(px(WIDTH.min(wide * 0.92)))
            .max_h(px((high - 40.0).max(120.0)))
            .overflow_y_scroll()
            .p_4()
            .flex()
            .flex_col()
            .gap_3()
            .rounded(px(size::R_LG))
            .bg(c(color::RAISED))
            .border_1()
            .border_color(c(if prod { color::PROD } else { color::BORDER }))
            .shadow(theme::elevation(2))
            .text_size(px(size::UI_TEXT))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_size(px(14.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(c(color::TEXT))
                    .children(self.env.as_deref().map(|e| env_plate(e, true)))
                    .child(div().min_w_0().child(self.title.clone())),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .children(self.facts.iter().map(Self::fact)),
            )
            .children(self.says.iter().map(line))
            .children(config.iter().map(line))
            .children(self.failed.iter().map(|t| line(&(true, t.clone()))))
            .child(buttons)
    }
}

impl Workspace {
    /// Asks about session `id` when there is something to ask; the action goes on after the answer. Returns whether it
    /// waits. The person is there and wants to connect: nothing in the background may call this.
    pub(super) fn team_question(
        &mut self,
        id: &str,
        resume: Resume,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if resume == Resume::Page {
            return self.team_theirs(id, window, cx);
        }
        let asks = |e: &&Entry| e.team.as_ref().is_some_and(|m| m.ask != Ask::No);
        if self.teams.permit.contains(id) {
            return false;
        }
        let Some(e) = self.entry_by_id(id).filter(asks).cloned() else {
            return false;
        };
        // Known before the first look, when somebody is fast; without it the question says that the team isn't known.
        let _ = self.teams_fresh();
        let about = self.team_about(&e, false);
        self.team_open(&e, &about, resume, window, cx);
        true
    }

    /// "Use the team's" for a session that leads elsewhere here: it may be the very place the person has refused, so it is
    /// shown first (review R2 N5). Returns whether there is something to ask.
    pub(super) fn team_theirs(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(e) = self.entry_by_id(id).cloned() else {
            return false;
        };
        let about = self.team_about(&e, true);
        if about.theirs.is_none() {
            return false;
        }
        self.team_open(&e, &about, Resume::Page, window, cx);
        true
    }

    fn team_open(
        &mut self,
        e: &Entry,
        about: &About,
        resume: Resume,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let win = self.strips[self.strip_in(window)].win;
        self.drop_floating_elsewhere(win, cx);
        let sheet = cx.new(|cx| Sheet::new(e, about, cx));
        let sub = self.hub_subscribe(&sheet, cx, |ws, _, a: &Answer, window, cx| {
            ws.team_answered(a.0, window, cx);
        });
        let back = window.focused(cx).filter(|_| resume == Resume::Page);
        window.focus(&sheet.focus_handle(cx), cx);
        self.teams.ask = Some(Open {
            win,
            sheet,
            resume,
            back,
            before: self.teams.permit.clone(),
            _sub: sub,
        });
        cx.notify();
    }

    /// `theirs`: the person wants the team's place, whatever they have refused before.
    fn team_about(&self, e: &Entry, theirs: bool) -> About {
        let host = |p: &Place| match &p.url {
            Some(u) => myxterm_sessions::web::parse_url(u).map_or(String::new(), |u| u.host),
            None => p.host.trim().to_lowercase(),
        };
        let mut about = About {
            team: self.team_of(e).cloned(),
            now: crate::file_list::now_secs(),
            ..About::default()
        };
        // Without them nothing is said of what waits, and then no new place is offered either.
        let tunnels = teams_disk::Disk::here().and_then(|d| d.tunnels());
        if let (Some(m), Ok(tunnels)) = (&e.team, &tunnels) {
            let labels = myxterm_sessions::env_labels::installed();
            let ctx = myxterm_team::plan::Ctx {
                sessions: self.saved_entries(),
                labels: &labels,
                tunnels,
                now: 0,
            };
            about.tunnels = tunnels.get(&e.id).copied().unwrap_or(0);
            if theirs {
                about.theirs = self.teams.state.theirs(&m.team, &m.id, &ctx);
            } else {
                about.waits = (self.teams.state.waiting(&m.team, &ctx))
                    .into_iter()
                    .find(|w| w.id == m.id);
            }
        }
        let at = host(&about.to(e).unwrap_or_else(|| Place::of(e)));
        about.others = (self.saved_entries().iter())
            .filter(|o| o.id != e.id && o.team.as_ref().is_none_or(|m| m.ask != Ask::New))
            .filter(|o| !at.is_empty() && host(&Place::of(o)) == at)
            .map(|o| o.name.clone())
            .collect();
        about
    }

    fn team_focus_back(&mut self, open: &Open, window: &mut Window, cx: &mut Context<Self>) {
        match &open.back {
            Some(h) => window.focus(h, cx),
            None => self.refocus_active(window, cx),
        }
    }

    fn team_answered(&mut self, p: Press, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = self.teams.ask.take() else {
            return;
        };
        cx.notify();
        let (e, seen) = {
            let s = open.sheet.read(cx);
            (s.entry.clone(), s.seen.clone())
        };
        if matches!(p, Press::Cancel | Press::Page) {
            self.team_focus_back(&open, window, cx);
            if p == Press::Page {
                self.teams_page_of(e.team.as_ref().map(|m| m.team.clone()), cx);
            }
            return;
        }
        let page = open.resume == Resume::Page;
        let done = match p {
            // Not what was shown any more: it is asked again.
            _ if self.entry_by_id(&e.id) != Some(&e) => Err(teams_run::stale()),
            Press::Connect => self.team_say(&e, Choice::Seen, None, cx),
            Press::New if page => self.team_say(&e, Choice::Team, seen, cx),
            // Refused when more than the place has come to wait meanwhile.
            Press::New => self.team_say(&e, Choice::Place, seen, cx),
            Press::Keep => self.team_say(&e, Choice::Keep, seen, cx),
            Press::Old | Press::Page | Press::Cancel => Ok(()),
        };
        if let Err(why) = done {
            let resume = open.resume.clone();
            self.teams.permit.clone_from(&open.before);
            self.team_focus_back(&open, window, cx);
            let asked = self.team_question(&e.id, resume, window, cx);
            self.teams.permit.clear();
            match self.teams.ask.as_ref().filter(|_| asked) {
                Some(o) => o.sheet.update(cx, |s, _| s.failed = Some(why)),
                None => self.push_toast(why, cx),
            }
            return;
        }
        self.team_focus_back(&open, window, cx);
        self.teams.permit = open.before;
        self.teams.permit.insert(e.id.clone());
        self.team_resume(&e.id, open.resume, window, cx);
        self.teams.permit.clear();
    }

    /// Settings > Teams with `team` open, in the main window: settings are nowhere else.
    fn teams_page_of(&mut self, team: Option<String>, cx: &mut Context<Self>) {
        self.in_main(cx, move |ws, window, cx| {
            ws.teams_page.open_team(team);
            window.activate_window();
            ws.open_settings(window, cx);
            ws.show_settings_section("Teams", cx); // l10n: not-ui key
        });
    }

    /// The answer, as `teams.json` and the sessions have it from now on.
    fn team_say(
        &mut self,
        e: &Entry,
        choice: Choice,
        seen: Option<String>,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let m = e.team.as_ref().ok_or_else(teams_run::stale)?;
        if self.team_of(e).is_some() && self.teams_fresh().is_ok() {
            return self.teams_decide(&[(m.team.clone(), m.id.clone(), choice, seen)], cx);
        }
        // The team isn't known any more: only the mark in the session is left.
        if choice != Choice::Seen {
            return Err(teams_run::stale());
        }
        let store = self.store.as_mut().ok_or_else(teams_run::stale)?;
        let same = store.rewrite(|s, _, _| {
            let there = s.iter_mut().find(|x| x.id == e.id && *x == e);
            (there.and_then(|x| x.team.as_mut()))
                .map(|m| m.ask = Ask::No)
                .is_some()
        });
        match same {
            Ok(true) => Ok(()),
            Ok(false) => Err(teams_run::stale()),
            Err(e) => Err(e.to_string()),
        }
    }

    fn team_resume(
        &mut self,
        id: &str,
        resume: Resume,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Web tabs of it that show no page yet go where it leads now; one with a page stays with what it was opened with.
        let webs: Vec<_> = (self.tabs.iter())
            .filter_map(|t| match t {
                Tab::Web(v) if v.read(cx).entry_id == id && !v.read(cx).is_live() => {
                    Some(v.clone())
                }
                _ => None,
            })
            .collect();
        if let Some(e) = self.entry_by_id(id).cloned() {
            for v in &webs {
                self.sync_unbind_tab(v.entity_id());
                v.update(cx, |v, cx| v.rebind(&e, cx));
            }
        }
        match resume {
            Resume::Page => {}
            Resume::Open(id, force_new) => {
                if let Some(e) = self.entry_by_id(&id).cloned() {
                    self.open_entry(&e, force_new, window, cx);
                }
            }
            Resume::Cold(uid) => {
                let at = |t: &Tab| matches!(t, Tab::Cold(c) if c.uid == uid);
                if let Some(i) = self.tabs.iter().position(at) {
                    self.connect_cold(i, workspaces_view::Why::Asked, window, cx);
                }
            }
            Resume::Web(view) => {
                if let Some(v) = webs.iter().find(|v| v.entity_id() == view) {
                    v.update(cx, |v, cx| {
                        v.team_answered();
                        v.start(window, cx);
                    });
                }
            }
        }
    }

    pub(super) fn team_question_box(
        &self,
        win: strips::WinId,
        window: &Window,
    ) -> Option<impl IntoElement + use<>> {
        let p = self.teams.ask.as_ref().filter(|p| p.win == win)?;
        let wide = f32::from(window.viewport_size().width);
        let x = (wide - WIDTH.min(wide * 0.92)) / 2.0;
        Some(
            gpui::deferred(
                gpui::anchored()
                    .position(gpui::point(px(x), px(96.0)))
                    .snap_to_window_with_margin(px(8.0))
                    .child(p.sheet.clone()),
            )
            .with_priority(3),
        )
    }
}

#[cfg(test)]
#[path = "teams_tests.rs"]
mod tests;
