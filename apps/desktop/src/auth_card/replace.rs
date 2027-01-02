//! The host-key hard stop and, for a changed key, "Replace key…" (HOST_KEY_REPLACE.md, HOST_KEY_REPLACE_R1; UI_SPEC §5,
//! §11). The way to trust a changed key is three acts on the card that compared the two keys, and nothing shorter:
//!
//! 1. **Replace key…** (never the default; Disconnect is) reads what is recorded for the host. A replace that isn't
//!    possible (a marker line, a wildcard line, a read-only file) is refused here, with the reason.
//! 2. The confirm step shows both keys and every line of known_hosts that goes, changes or stays, and asks for the last
//!    6 characters of the presented fingerprint (PROD, or the setting "Always type the fingerprint"), or else for a tick.
//! 3. **Replace key and connect**, not before the warning has been visible in the focused window for [`MIN_CONFIRM`]:
//!    counted from the step itself where the characters are typed, elsewhere from the stop, plus [`MIN_STEP`] of the step
//!    (FEWER_STEPS_R1, P2).
//!
//! No key does act 3 by itself: Enter and Space act only on a button that Tab focused, never repeated, never in the
//! field. Each failure starts over ([`Stop::new`]): nothing typed, ticked or waited for carries over (M4). Only the key
//! of the failed handshake can be written, and the engine gives none for pinned connections (M2), so there is no button
//! there. File reads and writes run off the UI thread.

use super::*;
use crate::host_key_rule::HostKeyRule;
use myxterm_ssh::{
    HostKey, KnownHosts, ReplaceError, ReplaceLine, ReplaceOutcome, ReplacePlan, ReplaceRefusal,
};

/// UI_SPEC §5: act 3 is refused until the confirm step (PROD, "Always type the fingerprint") or this failure's stop
/// (every other host) has been visible in the focused window this long.
pub(super) const MIN_CONFIRM: Duration = Duration::from_secs(5);
/// And in every case until the confirm step has been visible there this long.
const MIN_STEP: Duration = Duration::from_secs(1);
/// How much of the fingerprint's end is typed.
const TYPED: usize = 6;

/// Why act 3 was refused (rendered when drawn).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Why {
    TooSoon,
    Mismatch,
    NotTicked,
}

/// The confirm step.
pub(super) struct Confirm {
    pub(super) plan: ReplacePlan,
    /// The field for the end of the fingerprint; `None`: the tick is asked for.
    pub(super) typed: Option<Entity<TextInput>>,
    pub(super) ticked: bool,
    /// When the step was first drawn in the focused window.
    pub(super) seen: Option<Instant>,
    pub(super) why: Option<Why>,
    _ready: Option<Task<()>>,
}

pub(super) enum Stage {
    /// Step 1: the stop itself.
    Stop,
    /// Act 1 was done: known_hosts is being read.
    Reading,
    Confirm(Confirm),
    /// Act 3 was done: known_hosts is being written.
    Writing,
}

/// The state of a hard stop's card, one per failure.
pub(super) struct Stop {
    pub(super) stage: Stage,
    /// Type-ahead protection (BUG-066), new with every step.
    pub(super) guard: KeyGuard,
    /// The keyboard focus is where Tab put it (not a click, not the app).
    tabbed: bool,
    pub(super) refused: Option<ReplaceErrorText>,
    /// When this failure's stop was first drawn in the focused window.
    seen: Option<Instant>,
    tick_focus: FocusHandle,
    _task: Option<Task<()>>,
}

/// Why known_hosts can't be changed: the reason, and whether trying again can help.
pub(super) struct ReplaceErrorText {
    reason: Box<dyn Fn() -> String>,
    pub(super) retry: bool,
}

impl ReplaceErrorText {
    fn new(e: ReplaceError) -> ReplaceErrorText {
        let retry = matches!(
            e,
            ReplaceError::Io(_)
                | ReplaceError::Refused(ReplaceRefusal::FileChanged | ReplaceRefusal::NotChanged)
        );
        ReplaceErrorText {
            reason: Box::new(move || refusal_text(&e)),
            retry,
        }
    }

    pub(super) fn text(&self) -> String {
        (self.reason)()
    }
}

/// The reason on the card, naming the file and the line in plain text (M8).
fn refusal_text(e: &ReplaceError) -> String {
    let e = match e {
        ReplaceError::Refused(r) => r,
        ReplaceError::Io(e) => {
            return tr!(
                safety,
                "The key wasn't replaced: {why}",
                why = e.to_string()
            );
        }
    };
    match e {
        ReplaceRefusal::Marker { path, line } => tr!(
            safety,
            "The key can't be replaced here: {path} line {line} is a @cert-authority or @revoked line for this host.",
            path = path.display().to_string(),
            line = line
        ),
        ReplaceRefusal::Pattern { path, line } => tr!(
            safety,
            "The key can't be replaced here: {path} line {line} has a wildcard or a negation, so it can cover other hosts too.",
            path = path.display().to_string(),
            line = line
        ),
        ReplaceRefusal::OtherFile { path, line } => tr!(
            safety,
            "The key can't be replaced here: {path} line {line} also records this host, and MyXterm doesn't write that file.",
            path = path.display().to_string(),
            line = line
        ),
        ReplaceRefusal::ReadOnly { path } => tr!(
            safety,
            "The key can't be replaced here: {path} can't be written.",
            path = path.display().to_string()
        ),
        ReplaceRefusal::InvalidHost => tr!(
            safety,
            "The key can't be replaced here: the host's name can't be written into known_hosts."
        )
        .into(),
        ReplaceRefusal::FileChanged => tr!(
            safety,
            "Nothing was replaced: known_hosts changed since it was shown. Start again to see it as it is now."
        )
        .into(),
        ReplaceRefusal::NotChanged => tr!(
            safety,
            "Nothing was replaced: what known_hosts records for this host is different now. Connect again to check it."
        )
        .into(),
    }
}

/// The recorded key in step 1: its type, fingerprint and line.
fn recorded_key(algorithm: &str, fingerprint: &str, line: usize) -> String {
    tr!(
        safety,
        "{expected}  (known_hosts line {line})",
        expected = format!("{algorithm} {fingerprint}"),
        line = line
    )
}

/// The last characters of a fingerprint, as typed in act 2.
pub(super) fn end_of(fingerprint: &str) -> String {
    let n = fingerprint.chars().count();
    fingerprint.chars().skip(n.saturating_sub(TYPED)).collect()
}

fn host_port(hop: &HopLabel) -> String {
    if hop.host.contains(':') {
        format!("[{}]:{}", hop.host, hop.port)
    } else {
        format!("{}:{}", hop.host, hop.port)
    }
}

/// Which host the card is about (M7): its key, and no other hop's, is replaced.
fn hop_text(hop: &HopLabel) -> String {
    if hop.is_target() {
        tr!(safety, "Host: {address}", address = host_port(hop))
    } else {
        tr!(
            safety,
            "Jump {n} of {total}: {address}",
            n = hop.index + 1,
            total = hop.count - 1,
            address = host_port(hop)
        )
    }
}

fn key_text(l: &ReplaceLine) -> String {
    match &l.key {
        Ok((alg, fp)) => format!("{alg} {fp}"),
        Err(why) => why.clone(),
    }
}

/// What happens to each recorded line (M8): every one that goes, is rewritten or stays.
fn line_texts(plan: &ReplacePlan) -> Vec<String> {
    let removed = plan.removed.iter().map(|l| {
        if l.hashed {
            tr!(
                safety,
                "Line {line} goes (hashed name): {key}",
                line = l.line,
                key = key_text(l)
            )
        } else {
            tr!(
                safety,
                "Line {line} goes: {key}",
                line = l.line,
                key = key_text(l)
            )
        }
    });
    let rewritten = plan.rewritten.iter().map(|l| {
        tr!(
            safety,
            "Line {line} loses this name and stays for {names}: {key}",
            line = l.line,
            names = l.others.join(", "),
            key = key_text(l)
        )
    });
    let kept = plan.kept.iter().map(|l| {
        tr!(
            safety,
            "Line {line} stays as it is, its key can't be read: {why}",
            line = l.line,
            why = key_text(l)
        )
    });
    removed.chain(rewritten).chain(kept).collect()
}

/// The recorded keys (type and fingerprint), each once.
fn recorded(plan: &ReplacePlan) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for l in plan.removed.iter().chain(&plan.rewritten) {
        if let Ok(k) = &l.key
            && !out.contains(k)
        {
            out.push(k.clone());
        }
    }
    out
}

/// S1: what was replaced, for the app log. No secret: a host, its old and new public-key fingerprints, the time.
fn log_line(when: &str, hop: &HopLabel, plan: &ReplacePlan, key: &HostKey) -> String {
    let old: Vec<String> = recorded(plan)
        .iter()
        .map(|(alg, fp)| format!("{alg} {fp}"))
        .collect();
    format!(
        // l10n: not-ui log text
        "myxterm: {when} host key of {} replaced by the user: {} -> {} {}",
        host_port(hop),
        old.join(", "),
        key.algorithm(),
        key.fingerprint()
    )
}

/// The write of act 3 (blocking: off the UI thread). The host counts as just replaced before the file changes, so no
/// connection started meanwhile sends it a stored secret (M3). One at a time: a replace refused in one tab must not
/// withdraw the mark of the same host replaced in another.
fn write(plan: &ReplacePlan, hop: &HopLabel, key: &HostKey) -> Result<(), ReplaceError> {
    static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(|p| p.into_inner());
    let new = myxterm_sshterm::replaced::note(&hop.host, hop.port);
    // MyXterm has no "hash names" setting: a hashed line is replaced by a hashed one, a plain one by a plain one.
    match KnownHosts::replace(&plan.path, &hop.host, hop.port, &plan.seen, key, false) {
        Ok(ReplaceOutcome::Replaced) => {
            // Again, in case a connection that was through meanwhile used the mark up.
            myxterm_sshterm::replaced::note(&hop.host, hop.port);
            let when = jiff::ZonedDateTime::now().strftime("%Y-%m-%d %H:%M:%S%:z"); // l10n: not-ui log time
            eprintln!("{}", log_line(&when.to_string(), hop, plan, key)); // l10n: not-ui log text
            Ok(())
        }
        // Another tab replaced it with this very key.
        Ok(ReplaceOutcome::AlreadyKnown) => Ok(()),
        Err(e) => {
            if new {
                myxterm_sshterm::replaced::withdraw(&hop.host, hop.port);
            }
            Err(e)
        }
    }
}

impl Stop {
    pub(super) fn new(cx: &mut Context<AuthPane>) -> Stop {
        Stop {
            stage: Stage::Stop,
            guard: KeyGuard::new(cx.background_executor().now()),
            tabbed: false,
            refused: None,
            seen: None,
            tick_focus: cx.focus_handle(),
            _task: None,
        }
    }

    pub(super) fn confirm(&self) -> Option<&Confirm> {
        match &self.stage {
            Stage::Confirm(c) => Some(c),
            _ => None,
        }
    }

    /// Shows `stage` as a new step: its own first moment, nobody tabbed to anything yet.
    fn go(&mut self, stage: Stage, now: Instant) {
        self.stage = stage;
        self.guard = KeyGuard::new(now);
        self.tabbed = false;
    }
}

impl AuthPane {
    /// The host whose key changed, the key it presented and the files it was checked against: what "Replace key…"
    /// needs. `None` for every other stop, and when the engine gave no key (pinned connections, M2).
    fn replaceable(&self) -> Option<(&HopLabel, &HostKey, &[std::path::PathBuf])> {
        match &self.failure {
            Some(Failure::HostKey {
                hop,
                stop:
                    HardStop::Changed {
                        presented: Some(key),
                        files,
                        ..
                    },
            }) => Some((hop, key, files)),
            _ => None,
        }
    }

    pub(super) fn offers_replace(&self) -> bool {
        self.replaceable().is_some() && self.stop.refused.as_ref().is_none_or(|r| r.retry)
    }

    /// The tab's session is PROD, or some PROD session uses the stopped host (M5).
    fn stop_is_prod(&self, cx: &App) -> bool {
        let rule = HostKeyRule::of(cx);
        self.prod
            || matches!(&self.failure, Some(Failure::HostKey { hop, .. }) if rule.is_prod(&hop.host, hop.port))
    }

    /// Act 2 is typing the end of the fingerprint, not a tick.
    fn stop_types(&self, cx: &App) -> bool {
        let rule = HostKeyRule::of(cx);
        self.prod
            || matches!(&self.failure, Some(Failure::HostKey { hop, .. }) if rule.types(&hop.host, hop.port))
    }

    /// Focus goes back to the card itself when what had it is about to go (never into the card from elsewhere).
    fn keep_card_focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        if self.focus.contains_focused(window, cx) {
            window.focus(&self.focus, cx);
        }
    }

    /// Act 1: reads what a replace would change. Nothing is written.
    fn open_replace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !matches!(self.stop.stage, Stage::Stop) || !self.offers_replace() {
            return;
        }
        let Some((hop, key, files)) = self.replaceable() else {
            return;
        };
        let (host, port, key, files) = (hop.host.clone(), hop.port, key.clone(), files.to_vec());
        let work =
            cx.background_spawn(async move { KnownHosts::plan_replace(&files, &host, port, &key) });
        self.stop.refused = None;
        self.stop.stage = Stage::Reading;
        self.stop._task = Some(cx.spawn_in(window, async move |this, cx| {
            let plan = work.await;
            let _ = this.update_in(cx, |p, window, cx| {
                p.keep_card_focus(window, cx);
                match plan {
                    Ok(plan) => p.show_confirm(plan, cx),
                    Err(e) => p.refuse(e, cx),
                }
            });
        }));
        cx.notify();
    }

    fn show_confirm(&mut self, plan: ReplacePlan, cx: &mut Context<Self>) {
        let typed = self.stop_types(cx).then(|| {
            cx.new(|cx| {
                TextInput::new(tr!("type the characters shown"), "", cx)
                    .mono()
                    .max_len(16)
            })
        });
        let now = cx.background_executor().now();
        self.stop.go(
            Stage::Confirm(Confirm {
                plan,
                typed,
                ticked: false,
                seen: None,
                why: None,
                _ready: None,
            }),
            now,
        );
        self.card_scroll
            .handle
            .set_offset(gpui::point(px(0.0), px(0.0)));
        cx.notify();
    }

    /// Back to step 1 with the reason.
    fn refuse(&mut self, e: ReplaceError, cx: &mut Context<Self>) {
        self.stop.refused = Some(ReplaceErrorText::new(e));
        self.back_to_stop(cx);
    }

    fn back_to_stop(&mut self, cx: &mut Context<Self>) {
        let now = cx.background_executor().now();
        self.stop.go(Stage::Stop, now);
        cx.notify();
    }

    fn leave_confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.stop.stage, Stage::Confirm(_) | Stage::Reading) {
            self.keep_card_focus(window, cx);
            self.stop._task = None;
            self.back_to_stop(cx);
        }
    }

    fn toggle_tick(&mut self, cx: &mut Context<Self>) {
        if let Stage::Confirm(c) = &mut self.stop.stage
            && c.typed.is_none()
        {
            c.ticked = !c.ticked;
            c.why = None;
            cx.notify();
        }
    }

    /// From when on act 3 may run; `None`: the step or the stop hasn't been seen yet.
    fn confirm_from(&self, c: &Confirm, cx: &App) -> Option<Instant> {
        let step = c.seen?;
        if self.stop_types(cx) {
            return Some(step + MIN_CONFIRM);
        }
        Some((step + MIN_STEP).max(self.stop.seen? + MIN_CONFIRM))
    }

    /// Whether act 3 may run now, or why not.
    fn check_confirm(&self, cx: &App) -> Result<(), Why> {
        let (Some(c), Some((_, key, _))) = (self.stop.confirm(), self.replaceable()) else {
            return Err(Why::TooSoon);
        };
        let now = cx.background_executor().now();
        if self.confirm_from(c, cx).is_none_or(|t| now < t) {
            return Err(Why::TooSoon);
        }
        match &c.typed {
            // Exactly: no trimming, no other case.
            Some(t) if t.read(cx).text() == end_of(&key.fingerprint()) => Ok(()),
            Some(_) => Err(Why::Mismatch),
            None if self.stop_types(cx) => Err(Why::Mismatch),
            None if c.ticked => Ok(()),
            None => Err(Why::NotTicked),
        }
    }

    /// Act 3: writes the presented key in place of the recorded ones, then asks for a new connection.
    fn confirm_replace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let check = self.check_confirm(cx);
        let Stage::Confirm(c) = &mut self.stop.stage else {
            return;
        };
        if let Err(why) = check {
            c.why = Some(why);
            cx.notify();
            return;
        }
        let plan = c.plan.clone();
        let Some((hop, key, _)) = self.replaceable() else {
            return;
        };
        let (hop, key) = (hop.clone(), key.clone());
        self.keep_card_focus(window, cx);
        let work = cx.background_spawn(async move { write(&plan, &hop, &key) });
        let now = cx.background_executor().now();
        self.stop.go(Stage::Writing, now);
        self.stop._task = Some(cx.spawn_in(window, async move |this, cx| {
            let done = work.await;
            let _ = this.update_in(cx, |p, window, cx| match done {
                Ok(()) => {
                    // The card goes; the keyboard goes back to this pane if the card had it.
                    if p.focus.contains_focused(window, cx) {
                        window.focus(&p.terminal_focus, cx);
                    }
                    p.failure = None;
                    p.stop = Stop::new(cx);
                    cx.emit(AuthEvent::KeyReplaced);
                    cx.notify();
                }
                Err(e) => p.refuse(e, cx),
            });
        }));
        cx.notify();
    }

    // ---- keys and clicks --------------------------------------------------------------------------------------------

    fn stop_key_at(&self, window: &Window, cx: &App) -> KeyAt {
        let field = self
            .stop
            .confirm()
            .and_then(|c| c.typed.as_ref())
            .is_some_and(|t| t.focus_handle(cx).is_focused(window));
        if field {
            KeyAt::Field
        } else if self.stop.tick_focus.is_focused(window)
            || self.button_focus.iter().any(|h| h.is_focused(window))
        {
            KeyAt::Control
        } else {
            KeyAt::Card
        }
    }

    /// Capture phase: whether the card's controls may see this key.
    pub(super) fn guard_stop_key(
        &mut self,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let k = &ev.keystroke;
        if k.modifiers.platform || k.modifiers.control {
            self.stop.guard.armed = false;
            return;
        }
        let now = cx.background_executor().now();
        let at = self.stop_key_at(window, cx);
        let key = k.key.as_str();
        let g = &mut self.stop.guard;
        let was = g.paused;
        // Step 1 has a default: Enter disconnects (UI_SPEC §5), unless it ends something typed for the terminal.
        let disconnects = key == "enter"
            && at == KeyAt::Card
            && matches!(self.stop.stage, Stage::Stop)
            && !ev.is_held
            && g.quiet(now);
        let mut pass = g.key(now, key, ev.is_held, at != KeyAt::Field, at);
        if disconnects {
            pass = true;
            g.paused = was;
        } else if at == KeyAt::Control && matches!(key, "enter" | "space") && !self.stop.tabbed {
            // M5: only Tab makes a button the keyboard's, not a click that was refused or missed.
            pass = false;
            g.armed = false;
        }
        if !pass {
            window.prevent_default();
            cx.stop_propagation();
        }
        if self.stop.guard.paused != was {
            cx.notify();
        }
    }

    fn stop_tab_stops(&self, cx: &App) -> Vec<FocusHandle> {
        let mut v = Vec::new();
        let n = match &self.stop.stage {
            Stage::Confirm(c) => {
                v.push(match &c.typed {
                    Some(t) => t.focus_handle(cx),
                    None => self.stop.tick_focus.clone(),
                });
                3
            }
            Stage::Stop if self.offers_replace() => 2,
            _ => 1,
        };
        v.extend(self.button_focus.iter().take(n).cloned());
        v
    }

    /// Keys on the card that passed [`Self::guard_stop_key`].
    pub(super) fn stop_key_down(
        &mut self,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let at = self.stop_key_at(window, cx);
        let k = &ev.keystroke;
        match k.key.as_str() {
            "pageup" | "pagedown" => self.scroll_card(k.key == "pagedown", true, cx),
            "up" | "down" if at != KeyAt::Field => self.scroll_card(k.key == "down", false, cx),
            // The focused button's own click, on key up.
            "enter" | "space" if at == KeyAt::Control => return,
            "enter" => {
                if matches!(self.stop.stage, Stage::Stop) {
                    cx.emit(AuthEvent::CloseRequested);
                }
            }
            "escape" => match self.stop.stage {
                Stage::Stop => cx.emit(AuthEvent::CloseRequested),
                Stage::Writing => {}
                Stage::Reading | Stage::Confirm(_) => self.leave_confirm(window, cx),
            },
            "tab" => {
                let stops = self.stop_tab_stops(cx);
                let n = stops.len();
                let next = match stops.iter().position(|h| h.is_focused(window)) {
                    Some(i) if k.modifiers.shift => (i + n - 1) % n,
                    Some(i) => (i + 1) % n,
                    // Step 1: Disconnect, its last button. The confirm step: the field or the tick.
                    None if matches!(self.stop.stage, Stage::Confirm(_)) => 0,
                    None => n - 1,
                };
                window.focus(&stops[next], cx);
                self.stop.tabbed = true;
                if next == 0 && self.stop.confirm().is_some() {
                    self.scroll_field_into_view(0, cx);
                }
                cx.notify();
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    /// A mouse press anywhere on the card: the keyboard is not where Tab put it any more.
    pub(super) fn stop_mouse_down(&mut self) {
        self.stop.tabbed = false;
    }

    /// Whether a click may act: not the card's first moment, not the second click of a double-click, and from the
    /// keyboard only a press that passed the guard. `safe` (Disconnect, Back): a mouse click acts from the first moment
    /// (HOST_KEY_REPLACE_R2 F3).
    fn stop_click(&mut self, ev: &ClickEvent, safe: bool, cx: &mut Context<Self>) -> bool {
        let now = cx.background_executor().now();
        let keyboard = ev.is_keyboard();
        ev.click_count() <= 1 && ((safe && !keyboard) || self.stop.guard.click(now, keyboard))
    }

    // ---- drawing ----------------------------------------------------------------------------------------------------

    /// Act 3 needs the step to have been visible in the focused window: this is where that starts. A host that became
    /// PROD meanwhile (or the setting) asks for the stricter step, from its start.
    pub(super) fn stop_drawn(&mut self, window: &Window, cx: &mut Context<Self>) {
        let types = self.stop_types(cx);
        let now = cx.background_executor().now();
        let active = window.is_window_active();
        if active {
            self.stop.seen.get_or_insert(now);
        }
        let Stage::Confirm(c) = &mut self.stop.stage else {
            return;
        };
        if types && c.typed.is_none() {
            let plan = c.plan.clone();
            self.show_confirm(plan, cx);
            return self.stop_drawn(window, cx);
        }
        if c.seen.is_some() || !active {
            return;
        }
        c.seen = Some(now);
        let from = self.stop.confirm().and_then(|c| self.confirm_from(c, cx));
        // One repaint when the button becomes usable.
        let wait = from.map_or(MIN_CONFIRM, |t| t.saturating_duration_since(now));
        let timer = cx.background_executor().timer(wait);
        let ready = cx.spawn(async move |this, cx| {
            timer.await;
            let _ = this.update(cx, |_, cx| cx.notify());
        });
        if let Stage::Confirm(c) = &mut self.stop.stage {
            c._ready = Some(ready);
        }
    }

    fn stop_button(
        &self,
        i: usize,
        id: &'static str,
        label: &'static str,
        kind: crate::workspace::ButtonKind,
        cx: &mut Context<Self>,
        f: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> gpui::Stateful<gpui::Div> {
        let safe = matches!(id, "hk-disconnect" | "hk-back");
        Workspace::button_kind(id, "", label, kind)
            .h(px(26.0))
            .role(Role::Button)
            .aria_label(label)
            .track_focus(&self.button_focus[i])
            .debug_selector(move || id.to_string())
            .on_click(cx.listener(move |p, ev: &ClickEvent, window, cx| {
                if p.stop_click(ev, safe, cx) {
                    f(p, window, cx)
                }
            }))
    }

    fn disconnect_button(
        &self,
        i: usize,
        default: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        use crate::workspace::ButtonKind;
        self.stop_button(
            i,
            "hk-disconnect",
            tr!(button, ctx = "host key stop", "Disconnect"),
            if default {
                ButtonKind::Primary
            } else {
                ButtonKind::Secondary
            },
            cx,
            |_, _, cx| cx.emit(AuthEvent::CloseRequested),
        )
    }

    /// The card of a hard stop, and whether it carries the PROD plate and band.
    pub(super) fn stop_parts(&self, cx: &mut Context<Self>) -> Option<(CardParts, bool)> {
        let Some(Failure::HostKey { hop, stop }) = &self.failure else {
            return None;
        };
        let prod = self.stop_is_prod(cx);
        let parts = match &self.stop.stage {
            Stage::Confirm(c) => self.confirm_parts(hop, c, prod, cx)?,
            _ => self.first_parts(hop, stop, prod, cx),
        };
        let paused = self.stop.guard.paused.then(|| {
            note_line(tr!(
                safety,
                "Typing was paused while this host key is unconfirmed: nothing typed was sent."
            ))
        });
        Some((parts.footer_some(paused), prod))
    }

    fn first_parts(
        &self,
        hop: &HopLabel,
        stop: &HardStop,
        prod: bool,
        cx: &mut Context<Self>,
    ) -> CardParts {
        let presented = |text: String| {
            kv(
                31,
                tr!(ctx = "host key card", "Presented"),
                text,
                color::ERROR,
            )
        };
        let (title, lead, rows): (&str, String, Vec<gpui::Div>) = match stop {
            HardStop::Changed {
                expected,
                algorithm,
                got,
                line,
                presented: key,
                certificate,
                ..
            } => (
                tr!(safety, "Host key changed: not connecting"),
                tr!(safety, "This host's key changed. This can mean an attack. Verify with the host owner.").into(),
                vec![
                    kv(
                        30,
                        tr!(ctx = "host key card", "Expected"),
                        recorded_key(algorithm, expected, *line),
                        color::TEXT,
                    ),
                    presented(match key {
                        Some(k) => format!("{} {got}", k.algorithm()),
                        None => got.clone(),
                    }),
                ]
                .into_iter()
                .chain(certificate.as_ref().map(|p| {
                    note_line(&super::authority::problem_text(p))
                        .debug_selector(|| "stop-certificate".into())
                }))
                .collect(),
            ),
            HardStop::Revoked { fingerprint } => (
                tr!(safety, "Host key revoked: not connecting"),
                tr!(safety, "known_hosts marks the key this host presented as @revoked. This can mean an attack. Verify with the host owner.").into(),
                vec![presented(fingerprint.clone())],
            ),
            HardStop::Unverifiable { got, line, reason } => (
                tr!(safety, "Host key can't be checked: not connecting"),
                tr!(
                    safety,
                    "known_hosts line {line} pins this host but can't be read ({reason}), so the presented key can't be compared with it. Verify with the host owner.",
                    line = line,
                    reason = reason
                ),
                vec![presented(got.clone())],
            ),
            HardStop::Unsupported { fingerprint, reason } => (
                tr!(safety, "Host key can't be verified: not connecting"),
                tr!(
                    safety,
                    "{reason}. The built-in engine can't validate this host's key yet; the system ssh may.",
                    reason = reason
                ),
                vec![presented(fingerprint.clone())],
            ),
        };
        let mut parts = CardParts::new(header("status-error", title.into(), Some(hop), prod))
            .body(div().text_color(c(color::TEXT)).child(lead));
        for r in rows {
            parts = parts.body(r);
        }
        let offered = self.offers_replace();
        let row = div()
            .flex()
            .flex_wrap()
            .justify_end()
            .gap_2()
            .pt_1()
            .when(offered, |d| {
                d.child(self.stop_button(
                    0,
                    "hk-replace",
                    tr!(button, ctx = "host key stop", "Replace key…"),
                    crate::workspace::ButtonKind::Secondary,
                    cx,
                    Self::open_replace,
                ))
            })
            .child(self.disconnect_button(usize::from(offered), true, cx));
        parts
            .body(div().text_color(c(color::TEXT_SECONDARY)).child(tr!(
                safety,
                "Nothing was sent to this host: no password, no key signature."
            )))
            .body_some(
                self.stop
                    .refused
                    .as_ref()
                    .map(|r| note_line(&r.text()).debug_selector(|| "hk-refused".into())),
            )
            .footer(row)
            .footer(hint(match self.stop.stage {
                Stage::Reading => tr!(ctx = "host key stop", "Reading known_hosts…").into(),
                Stage::Writing => tr!("Writing known_hosts…").into(),
                _ => tr!("Enter: disconnect and close this tab").into(),
            }))
    }

    fn confirm_parts(
        &self,
        hop: &HopLabel,
        confirm: &Confirm,
        prod: bool,
        cx: &mut Context<Self>,
    ) -> Option<CardParts> {
        let (_, key, _) = self.replaceable()?;
        let (alg, fingerprint) = (key.algorithm(), key.fingerprint());
        let plan = &confirm.plan;
        let old = recorded(plan);
        let new_type = !old.iter().any(|(a, _)| *a == alg);
        let path = plan.path.display().to_string();
        let kept_as = format!(
            "{}.old",
            plan.path.file_name().unwrap_or_default().to_string_lossy()
        );
        let expected = end_of(&fingerprint);
        let typing = confirm.typed.is_some();
        // Why the button can't be used yet, said before it is pressed (usability review 2026-12-25, finding 6).
        let why = self.check_confirm(cx).err().map(|w| {
            // The line under the field also says what to type into it, until something is typed.
            let empty = (confirm.typed.as_ref()).is_some_and(|t| t.read(cx).text().is_empty());
            if empty && confirm.why.is_none() {
                Why::Mismatch
            } else {
                w
            }
        });
        // A confirmation: an unreviewed translation shows with its English original under it (l10n/README.md).
        let m = myxterm_l10n::modal(|| {
            (
                tr!(safety, "Replace the recorded host key?"),
                [
                    tr!(
                        safety,
                        "MyXterm will trust the presented key for {address} from now on. Go on only if the host's owner confirmed the change and the presented fingerprint is theirs.",
                        address = host_port(hop)
                    ),
                    if new_type {
                        tr!(
                            safety,
                            "The presented key is of a type never recorded for this host: {alg}.",
                            alg = alg.as_str()
                        )
                    } else {
                        String::new()
                    },
                    tr!(safety, "What changes in {path}:", path = path.as_str()),
                    tr!(
                        safety,
                        "One line is added for the presented key. The previous file is kept next to it as {name}. No saved password is sent to this host by itself until you have answered a sign-in question for it."
,
                        name = kept_as.as_str()
                    ),
                    if typing {
                        tr!(
                            safety,
                            "Type {expected} (the end of the presented fingerprint) to confirm:",
                            expected = expected.as_str()
                        )
                    } else {
                        tr!(safety, "I know why this host's key changed").into()
                    },
                ],
                match why {
                    None => String::new(),
                    Some(Why::TooSoon) if self.stop_types(cx) => tr!(
                        safety,
                        "Read the card first: the key can be replaced 5 seconds after this step is shown."
                    )
                    .into(),
                    Some(Why::TooSoon) => tr!(
                        safety,
                        "Read the card first: the key can be replaced 5 seconds after the warning appeared."
                    )
                    .into(),
                    Some(Why::Mismatch) => tr!(
                        safety,
                        "Type {expected} exactly as shown, capitals included.",
                        expected = expected.as_str()
                    ),
                    Some(Why::NotTicked) => tr!(
                        safety,
                        "Tick the box first, if you know why the key changed."
                    )
                    .into(),
                },
                hop_text(hop),
                line_texts(plan),
            )
        });
        let (title, [lead, type_warning, changes, after, prompt], error, which, lines) = m.text;
        let mut parts = CardParts::new(header("warning", title.into(), Some(hop), prod))
            .body(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .debug_selector(|| "hk-which".into())
                    .child(which),
            )
            .body(div().child(lead));
        for (i, (alg, fp)) in old.iter().enumerate() {
            let label = if i == 0 {
                tr!(ctx = "host key card", "Expected")
            } else {
                ""
            };
            parts = parts.body(kv(40 + i, label, format!("{alg} {fp}"), color::TEXT));
        }
        parts = parts.body(
            kv(
                40 + old.len(),
                tr!(ctx = "host key card", "Presented"),
                format!("{alg} {fingerprint}"),
                color::ERROR,
            )
            .debug_selector(|| "hk-presented".into()),
        );
        if new_type {
            parts = parts.body(note_line(&type_warning).debug_selector(|| "hk-new-type".into()));
        }
        parts = parts.body(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .text_size(px(size::UI_SECONDARY))
                .text_color(c(color::TEXT_SECONDARY))
                .child(changes)
                .children(lines.into_iter().map(|l| {
                    div()
                        .font_family(theme::MONO_FONT)
                        .text_size(px(size::CAPTION))
                        .child(l)
                }))
                .debug_selector(|| "hk-lines".into()),
        );
        parts = parts.body(div().text_color(c(color::TEXT_SECONDARY)).child(after));
        if let Some((title, texts, error, which, lines)) = m.original {
            let mut all = vec![which];
            all.extend(texts);
            all.extend(lines);
            all.push(error);
            parts = parts.body(crate::lang::original_block(Some(title.into()), all));
        }
        // Next to the buttons, outside the part that scrolls: in a low window the act was below the fold.
        parts = match &confirm.typed {
            Some(t) => parts
                .body(div().child(super::mono_part(prompt, &expected)))
                .footer(div().child(t.clone()).debug_selector(|| "hk-typed".into())),
            None => parts.footer(self.tick_row(confirm.ticked, prompt, cx)),
        };
        let ready = why.is_none();
        let pressed = confirm.why.is_some();
        use crate::workspace::ButtonKind;
        Some(
            parts
                .footer(
                    div()
                        .flex()
                        .flex_wrap()
                        .justify_end()
                        .gap_2()
                        .pt_1()
                        .child(self.stop_button(
                            0,
                            "hk-back",
                            tr!(button, ctx = "host key stop", "Back"),
                            ButtonKind::Secondary,
                            cx,
                            Self::leave_confirm,
                        ))
                        .child(self.disconnect_button(1, false, cx))
                        .child(
                            self.stop_button(
                                2,
                                "hk-confirm",
                                tr!(button, ctx = "host key stop", "Replace key and connect"),
                                ButtonKind::Danger,
                                cx,
                                Self::confirm_replace,
                            )
                            .when(!ready, |d| d.opacity(0.6)),
                        ),
                )
                .footer(if error.is_empty() {
                    hint(
                        tr!(
                            safety,
                            "No default: no key replaces the host key by itself · Esc: back"
                        )
                        .into(),
                    )
                    .into_any_element()
                } else {
                    div()
                        .id("hk-why")
                        .role(Role::Status)
                        .text_size(px(size::UI_SECONDARY))
                        .text_color(c(if pressed {
                            color::ERROR
                        } else {
                            color::TEXT_SECONDARY
                        }))
                        .child(error)
                        .debug_selector(|| "hk-why".into())
                        .into_any_element()
                }),
        )
    }

    /// Act 2 outside PROD: a real checkbox, never ticked by itself.
    fn tick_row(&self, on: bool, label: String, cx: &mut Context<Self>) -> gpui::AnyElement {
        crate::workspace::focusable_flat(div().id("hk-tick"))
            .debug_selector(|| "hk-tick".into())
            .track_focus(&self.stop.tick_focus)
            .role(Role::CheckBox)
            .aria_label(label.clone())
            .aria_toggled(if on { Toggled::True } else { Toggled::False })
            .flex()
            .items_center()
            .gap_2()
            .min_h(px(24.0))
            .px_1()
            .rounded(px(size::R_SM))
            .cursor_pointer()
            .on_click(cx.listener(|p, ev: &ClickEvent, _, cx| {
                // Enter ticks nothing; Space and clicks do.
                if let ClickEvent::Keyboard(k) = ev
                    && k.button == KeyboardButton::Enter
                {
                    return;
                }
                if p.stop_click(ev, false, cx) {
                    p.toggle_tick(cx);
                }
            }))
            .child(check_mark(on))
            .child(div().min_w_0().child(label))
            .into_any_element()
    }
}

/// HOST_KEY_REPLACE_R1 tests 11–16, on GPUI's test platform: a real window, real known_hosts files in a temporary
/// folder, simulated keys and clicks, a fake clock. "Never replaces" is checked on the file itself.
#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{KeyUpEvent, Keystroke, Modifiers, MouseUpEvent, TestAppContext, VisualTestContext};
    use myxterm_sessions::Entry;
    use std::cell::RefCell;
    use std::path::PathBuf;
    use std::rc::Rc;

    const OLD: &str =
        "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIIM8/1OxuVJfoJwfOegTJmVYKog1p11Ojnp0PmCJDhdF";
    const NEW: &str =
        "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl";
    const HOST: &str = "db1.lab.example";

    /// The terminal view's part: the card over a focusable terminal, and a second focusable place in the window.
    struct Term {
        pane: Entity<AuthPane>,
        focus: FocusHandle,
        elsewhere: FocusHandle,
        said: Rc<RefCell<Vec<&'static str>>>,
        _events: gpui::Subscription,
    }

    impl Render for Term {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .child(div().track_focus(&self.elsewhere))
                .child(
                    div()
                        .relative()
                        .size_full()
                        .track_focus(&self.focus)
                        .child(self.pane.clone()),
                )
        }
    }

    struct Setup<'a> {
        term: Entity<Term>,
        pane: Entity<AuthPane>,
        file: PathBuf,
        before: String,
        tx: mpsc::Sender<Request>,
        cx: &'a mut VisualTestContext,
        _dir: crate::host_key_rule::TestDir,
    }

    fn hop() -> HopLabel {
        HopLabel {
            index: 0,
            count: 1,
            host: HOST.into(),
            port: 22,
            user: "ops".into(),
        }
    }

    fn key(text: &str) -> HostKey {
        HostKey::from_openssh(text).expect("test key")
    }

    fn changed(hop: HopLabel, file: &std::path::Path, presented: Option<&str>) -> Failure {
        Failure::HostKey {
            hop,
            stop: HardStop::Changed {
                expected: key(OLD).fingerprint(),
                algorithm: key(OLD).algorithm(),
                got: key(NEW).fingerprint(),
                line: 1,
                presented: presented.map(|k| Box::new(key(k))),
                certificate: None,
                files: vec![file.to_path_buf()],
            },
        }
    }

    fn session(host: &str, env: Option<&str>) -> Entry {
        Entry {
            id: format!("s-{host}"),
            host: host.into(),
            environment: env.map(str::to_string),
            ..Entry::default()
        }
    }

    fn rule(cx: &mut TestAppContext, sessions: &[Entry], always: bool) {
        let sessions: Vec<&Entry> = sessions.iter().collect();
        cx.update(|cx| cx.set_global(HostKeyRule::new(Some(&sessions), always)));
    }

    /// A pane whose connection just stopped at a changed key recorded by `lines`, the keyboard on the card.
    fn stopped<'a>(
        cx: &'a mut TestAppContext,
        prod: bool,
        lines: &str,
        failure: impl FnOnce(&std::path::Path) -> Failure,
    ) -> Setup<'a> {
        let dir = crate::host_key_rule::TestDir::new();
        let file = dir.known_hosts(lines);
        let failure = failure(&file);
        let (tx, rx) = mpsc::channel(8);
        let (term, cx) = cx.add_window_view(|window, cx| {
            let focus = cx.focus_handle();
            let pane = cx.new(|cx| AuthPane::new(rx, prod, false, focus.clone(), cx));
            let said = Rc::new(RefCell::new(Vec::new()));
            let log = said.clone();
            let events = cx.subscribe(&pane, move |_, _, ev: &AuthEvent, _| match ev {
                AuthEvent::CloseRequested => log.borrow_mut().push("close"),
                AuthEvent::KeyReplaced => log.borrow_mut().push("replaced"),
                _ => {}
            });
            window.focus(&focus, cx);
            Term {
                pane,
                focus,
                elsewhere: cx.focus_handle(),
                said,
                _events: events,
            }
        });
        cx.update(|window, _| window.activate_window());
        tx.try_send(Request::Failed(failure)).expect("queue");
        cx.run_until_parked();
        let pane = term.read_with(cx, |t, _| t.pane.clone());
        cx.update(|window, cx| {
            let target = pane.read(cx).focus_target(cx).expect("the stop is up");
            window.focus(&target, cx);
        });
        cx.run_until_parked();
        Setup {
            term,
            pane,
            file,
            before: lines.to_string(),
            tx,
            cx,
            _dir: dir,
        }
    }

    fn plain_line() -> String {
        format!("{HOST} {OLD}\n")
    }

    impl Setup<'_> {
        fn wait(&mut self, ms: u64) {
            self.cx.executor().advance_clock(Duration::from_millis(ms));
            self.cx.run_until_parked();
        }

        fn draw(&mut self) {
            self.cx
                .simulate_mouse_move(gpui::point(px(1.0), px(1.0)), None, Modifiers::none());
        }

        fn bounds(&mut self, id: &'static str) -> Option<gpui::Bounds<gpui::Pixels>> {
            self.draw();
            self.cx.debug_bounds(id)
        }

        fn click(&mut self, id: &'static str) {
            self.click_nth(id, 1);
        }

        fn click_nth(&mut self, id: &'static str, count: usize) {
            let at = self
                .bounds(id)
                .unwrap_or_else(|| panic!("{id} drawn"))
                .center();
            self.cx.simulate_event(gpui::MouseDownEvent {
                button: MouseButton::Left,
                position: at,
                modifiers: Modifiers::none(),
                click_count: count,
                first_mouse: false,
            });
            self.cx.simulate_event(MouseUpEvent {
                button: MouseButton::Left,
                position: at,
                modifiers: Modifiers::none(),
                click_count: count,
            });
            self.cx.run_until_parked();
        }

        /// Pressed and released (GPUI clicks a focused button on key up).
        fn press(&mut self, key: &'static str) {
            self.key(key, false);
        }

        fn key(&mut self, key: &'static str, held: bool) {
            let keystroke = Keystroke::parse(key).expect("key");
            self.cx.simulate_event(KeyDownEvent {
                keystroke: keystroke.clone(),
                is_held: held,
                prefer_character_input: false,
            });
            self.cx.simulate_event(KeyUpEvent { keystroke });
            self.cx.run_until_parked();
        }

        fn stage(&self) -> &'static str {
            self.pane.read_with(self.cx, |p, _| match p.stop.stage {
                Stage::Stop => "stop",
                Stage::Reading => "reading",
                Stage::Confirm(_) => "confirm",
                Stage::Writing => "writing",
            })
        }

        fn why(&self) -> Option<Why> {
            self.pane
                .read_with(self.cx, |p, _| p.stop.confirm().and_then(|c| c.why))
        }

        fn typed_step(&self) -> bool {
            self.pane.read_with(self.cx, |p, _| {
                p.stop.confirm().expect("confirm step").typed.is_some()
            })
        }

        fn type_text(&mut self, text: &str) {
            let field = self.pane.read_with(self.cx, |p, _| {
                p.stop
                    .confirm()
                    .and_then(|c| c.typed.clone())
                    .expect("field")
            });
            field.update(self.cx, |f, cx| f.set_text(text, cx));
            self.cx.run_until_parked();
        }

        fn said(&self) -> Vec<&'static str> {
            self.term.read_with(self.cx, |t, _| t.said.borrow().clone())
        }

        fn untouched(&self, what: &str) {
            assert_eq!(
                std::fs::read_to_string(&self.file).expect("known_hosts"),
                self.before,
                "{what}: known_hosts changed"
            );
            assert!(!self.said().contains(&"replaced"), "{what}");
        }

        /// Act 1, and the confirm step up.
        fn open_step(&mut self) {
            self.wait(600);
            self.click("hk-replace");
            assert_eq!(self.stage(), "confirm");
            self.draw();
            // Past the moment in which a click is taken for the rest of a double-click.
            self.wait(600);
        }

        /// Tab, with a pause after each, until the keyboard is on "Replace key and connect".
        fn tab_to_confirm(&mut self) {
            for _ in 0..6 {
                self.press("tab");
                self.wait(600);
                let pane = self.pane.clone();
                if self
                    .cx
                    .update(|w, cx| pane.read(cx).button_focus[2].is_focused(w))
                {
                    return;
                }
            }
            panic!("Tab never reached the button");
        }
    }

    fn end() -> String {
        end_of(&key(NEW).fingerprint())
    }

    /// The whole way outside PROD: act 1, a tick, 5 seconds, act 3. The presented key is recorded, the previous file is
    /// kept, and the pane is asked to connect again.
    #[gpui::test]
    fn three_acts_replace_the_key_and_ask_to_connect(cx: &mut TestAppContext) {
        rule(cx, &[session(HOST, None)], false);
        let mut s = stopped(cx, false, &plain_line(), |f| changed(hop(), f, Some(NEW)));
        s.open_step();
        assert!(!s.typed_step());
        s.wait(5_100);
        s.click("hk-tick");
        s.untouched("ticking");
        s.click("hk-confirm");
        assert_eq!(s.said(), ["replaced"]);
        assert_eq!(
            std::fs::read_to_string(&s.file).unwrap(),
            format!("{HOST} {NEW}\n")
        );
        assert_eq!(
            std::fs::read_to_string(s.file.with_file_name("known_hosts.old")).unwrap(),
            s.before
        );
        assert!(!s.pane.read_with(s.cx, |p, _| p.shows_hard_stop()));
        let term = s.term.clone();
        assert!(
            s.cx.update(|w, cx| term.read(cx).focus.is_focused(w)),
            "the keyboard is the terminal's again"
        );
        // M3: the next connection to this host treats its key as trusted just now.
        assert!(!myxterm_sshterm::replaced::note(HOST, 22));
        myxterm_sshterm::replaced::withdraw(HOST, 22);
    }

    /// Test 11: Enter, Space, the primary chord, held keys and a double-click never replace, in either step; Esc goes
    /// back and Enter in step 1 disconnects.
    #[gpui::test]
    fn no_replayed_key_or_double_click_replaces(cx: &mut TestAppContext) {
        rule(cx, &[], false);
        let mut s = stopped(cx, false, &plain_line(), |f| changed(hop(), f, Some(NEW)));
        // Step 1, type-ahead in the card's first moment.
        for k in ["enter", "space", "escape", "tab"] {
            s.press(k);
        }
        assert!(s.said().is_empty(), "{:?}", s.said());
        s.wait(600);
        for k in ["space", "cmd-enter", "ctrl-enter", "cmd-r"] {
            s.press(k);
            s.wait(600);
        }
        s.key("enter", true);
        s.key("space", true);
        assert_eq!(s.stage(), "stop");
        assert!(s.said().is_empty());
        // A double-click on "Replace key…": its second click does nothing in the step that opened under it.
        s.click("hk-replace");
        s.click_nth("hk-confirm", 2);
        s.click_nth("hk-tick", 2);
        assert_eq!((s.stage(), s.why()), ("confirm", None));
        // The step is ready to be confirmed, and no key does it.
        s.wait(600);
        s.click("hk-tick");
        s.wait(6_000);
        for k in ["enter", "space", "cmd-enter", "ctrl-enter", "alt-enter"] {
            s.press(k);
            s.wait(600);
            s.key(k, true);
            s.wait(600);
        }
        assert_eq!(s.stage(), "confirm");
        s.untouched("keys on the card");
        s.click_nth("hk-confirm", 2);
        s.untouched("second click of a double-click");
        // That click put focus on the button; it is still not the keyboard's (Tab never put it there).
        s.wait(600);
        s.press("enter");
        s.wait(600);
        s.press("space");
        s.untouched("Enter on a button that was clicked");
        s.press("escape");
        assert_eq!(s.stage(), "stop");
        s.press("escape");
        assert!(s.said().is_empty(), "a second Esc in the same moment");
        s.wait(600);
        s.press("enter");
        assert_eq!(s.said(), ["close"], "Disconnect is step 1's default");
        s.untouched("all of it");
    }

    /// HOST_KEY_REPLACE_R2 F3: a mouse click on Disconnect or Back acts from a step's first moment; the ones that lead to
    /// the replace don't, and neither does a key.
    #[gpui::test]
    fn only_the_left_button_gives_a_button_the_keyboard(cx: &mut TestAppContext) {
        let mut s = stopped(cx, false, &plain_line(), |f| changed(hop(), f, Some(NEW)));
        s.wait(3_000);
        let elsewhere = s.term.read_with(s.cx, |t, _| t.elsewhere.clone());
        s.cx.update(|window, cx| window.focus(&elsewhere, cx));
        for id in ["hk-disconnect", "hk-replace"] {
            for button in [MouseButton::Right, MouseButton::Middle] {
                s.draw();
                let at = s.cx.debug_bounds(id).expect(id).center();
                s.cx.simulate_mouse_down(at, button, Modifiers::none());
                s.cx.simulate_mouse_up(at, button, Modifiers::none());
                let stays = s.cx.update(|window, _| elsewhere.is_focused(window));
                assert!(stays, "{button:?} on {id}");
            }
        }
    }

    #[gpui::test]
    fn the_safe_buttons_take_a_click_at_once(cx: &mut TestAppContext) {
        rule(cx, &[], false);
        let mut s = stopped(cx, false, &plain_line(), |f| changed(hop(), f, Some(NEW)));
        s.click("hk-replace");
        assert_eq!(s.stage(), "stop", "too early for Replace key…");
        s.wait(600);
        s.click("hk-replace");
        s.click("hk-tick");
        assert!(
            s.pane
                .read_with(s.cx, |p, _| !p.stop.confirm().expect("step").ticked)
        );
        s.press("tab");
        s.press("enter");
        assert_eq!(s.stage(), "confirm");
        s.click("hk-back");
        assert_eq!(s.stage(), "stop", "Back at once");
        // The second click of a double-click on Back isn't a click on Disconnect.
        s.click_nth("hk-disconnect", 2);
        assert!(s.said().is_empty());
        s.click("hk-disconnect");
        assert_eq!(s.said(), ["close"], "Disconnect at once");
        s.untouched("clicks in the first moment");
    }

    /// HOST_KEY_REPLACE_R2 F6: step 1 names the type of the recorded key, as it does for the presented one.
    #[test]
    fn the_recorded_key_is_shown_with_its_type() {
        let text = recorded_key(&key(OLD).algorithm(), &key(OLD).fingerprint(), 7);
        assert!(text.starts_with("ssh-ed25519 SHA256:"), "{text}");
        assert!(text.contains('7'), "{text}");
    }

    /// A keyboard user can do it: Tab to the tick (Space), Tab to the button, Enter after a pause; Enter at once after
    /// the Tab, or held, does nothing.
    #[gpui::test]
    fn the_keyboard_can_replace_through_tab_only(cx: &mut TestAppContext) {
        rule(cx, &[], false);
        let mut s = stopped(cx, false, &plain_line(), |f| changed(hop(), f, Some(NEW)));
        s.wait(600);
        s.press("tab"); // Disconnect first
        s.wait(600);
        s.press("tab"); // Replace key…
        s.wait(600);
        s.press("enter");
        assert_eq!(s.stage(), "confirm");
        s.wait(600);
        s.press("tab");
        s.wait(600);
        s.press("enter");
        s.wait(600);
        assert!(
            !s.pane
                .read_with(s.cx, |p, _| p.stop.confirm().unwrap().ticked),
            "Enter ticks nothing"
        );
        s.press("space");
        assert!(
            s.pane
                .read_with(s.cx, |p, _| p.stop.confirm().unwrap().ticked)
        );
        s.wait(5_000);
        s.tab_to_confirm();
        s.key("enter", true);
        s.untouched("held Enter");
        s.wait(600);
        s.press("x");
        s.press("enter");
        s.untouched("Enter in the middle of typing");
        s.wait(600);
        s.tab_to_confirm();
        s.press("enter");
        assert_eq!(s.said(), ["replaced"]);
    }

    /// FEWER_STEPS_R1 P2: outside PROD the 5 s count from when the stop was first seen, plus 1 s of the step; where the
    /// characters are typed, from the step. A new failure starts over.
    #[gpui::test]
    fn outside_prod_the_time_counts_from_the_stop(cx: &mut TestAppContext) {
        // The stop on screen for `read` ms, then act 1 and the tick; act 3 `step` ms after the step came up.
        for (read, step, replaced) in [
            (5_000, 700, false),
            (5_000, 1_000, true),
            (2_000, 2_900, false),
            (2_000, 3_000, true),
        ] {
            rule(cx, &[], false);
            let mut s = stopped(cx, false, &plain_line(), |f| changed(hop(), f, Some(NEW)));
            s.draw();
            s.wait(read);
            s.click("hk-replace");
            assert_eq!(s.stage(), "confirm");
            s.draw();
            s.wait(600);
            s.click("hk-tick");
            s.wait(step - 600);
            s.click("hk-confirm");
            if replaced {
                assert_eq!(s.said(), ["replaced"], "{read} + {step}");
            } else {
                s.untouched("too soon");
                assert_eq!(s.why(), Some(Why::TooSoon), "{read} + {step}");
            }
        }
        for (prod, always) in [(true, false), (false, true)] {
            rule(cx, &[], always);
            let mut s = stopped(cx, prod, &plain_line(), |f| changed(hop(), f, Some(NEW)));
            s.draw();
            s.wait(10_000);
            s.click("hk-replace");
            s.draw();
            s.type_text(&end());
            s.wait(4_900);
            s.click("hk-confirm");
            s.untouched("5 s from the step");
            s.wait(100);
            s.click("hk-confirm");
            assert_eq!(s.said(), ["replaced"]);
        }
    }

    /// The same, for a second failure under the card, and for a stop that came up in a window without the focus.
    #[gpui::test]
    fn the_stops_time_starts_when_it_is_seen_and_with_each_failure(cx: &mut TestAppContext) {
        rule(cx, &[], false);
        let mut s = stopped(cx, false, &plain_line(), |f| changed(hop(), f, Some(NEW)));
        s.draw();
        s.wait(10_000);
        s.cx.deactivate_window();
        let again = changed(hop(), &s.file.clone(), Some(NEW));
        s.tx.try_send(Request::Failed(again)).expect("queue");
        s.wait(10_000);
        let seen = |s: &Setup| s.pane.read_with(s.cx, |p, _| p.stop.seen);
        assert_eq!(seen(&s), None, "not in the focused window");
        s.cx.update(|window, _| window.activate_window());
        s.cx.run_until_parked();
        s.draw();
        assert!(seen(&s).is_some());
        s.wait(600);
        s.click("hk-replace");
        s.draw();
        s.wait(600);
        s.click("hk-tick");
        s.wait(1_000);
        s.click("hk-confirm");
        s.untouched("the first failure's time doesn't count");
        s.wait(3_000);
        s.click("hk-confirm");
        assert_eq!(s.said(), ["replaced"]);
    }

    /// Test 12: before 5 s, or with anything but the exact characters, act 3 is refused with its reason. The time
    /// counts only from when the step is visible in the focused window.
    #[gpui::test]
    fn too_soon_or_mistyped_is_refused_with_the_reason(cx: &mut TestAppContext) {
        rule(cx, &[session(HOST, Some("prod"))], false);
        let mut s = stopped(cx, false, &plain_line(), |f| changed(hop(), f, Some(NEW)));
        s.open_step();
        assert!(s.typed_step());
        s.type_text(&end());
        s.wait(4_000);
        s.click("hk-confirm");
        assert_eq!(s.why(), Some(Why::TooSoon));
        assert!(s.bounds("hk-why").is_some(), "the reason is shown");
        s.untouched("too soon");
        s.wait(500);
        let right = end();
        assert_ne!(right.to_lowercase(), right, "the test key has a capital");
        for wrong in [
            String::new(),
            "abcdef".into(),
            right.to_lowercase(),
            format!("{right} "),
            format!(" {right}"),
            right[1..].to_string(),
            end_of(&key(OLD).fingerprint()),
        ] {
            s.type_text(&wrong);
            s.click("hk-confirm");
            assert_eq!(s.why(), Some(Why::Mismatch), "{wrong:?}");
            s.untouched(&wrong);
        }
        // Enter in the field never submits.
        s.type_text(&right);
        s.click("hk-typed");
        s.wait(600);
        s.press("enter");
        s.untouched("Enter in the field");
        s.click("hk-confirm");
        assert_eq!(s.said(), ["replaced"]);
    }

    /// The stop was seen, then the window lost the focus before the step came up: the step's own second still counts from
    /// when it is seen.
    #[gpui::test]
    fn the_steps_time_starts_when_the_window_is_focused(cx: &mut TestAppContext) {
        rule(cx, &[], false);
        let mut s = stopped(cx, false, &plain_line(), |f| changed(hop(), f, Some(NEW)));
        s.wait(600);
        s.cx.deactivate_window();
        s.click("hk-replace");
        s.wait(600);
        s.click("hk-tick");
        s.wait(20_000);
        s.click("hk-confirm");
        assert_eq!(s.why(), Some(Why::TooSoon));
        s.untouched("in a window without focus");
        s.cx.update(|window, _| window.activate_window());
        s.cx.run_until_parked();
        s.draw();
        s.wait(900);
        s.click("hk-confirm");
        s.untouched("0.9 seconds after the window got the focus");
        s.wait(100);
        s.click("hk-confirm");
        assert_eq!(s.said(), ["replaced"]);
    }

    /// Not ticked: refused with the reason.
    #[gpui::test]
    fn an_unticked_box_refuses(cx: &mut TestAppContext) {
        rule(cx, &[], false);
        let mut s = stopped(cx, false, &plain_line(), |f| changed(hop(), f, Some(NEW)));
        s.open_step();
        s.wait(5_100);
        s.click("hk-confirm");
        assert_eq!(s.why(), Some(Why::NotTicked));
        s.untouched("unticked");
    }

    /// Test 13: the button exists only for a changed key the engine handed over; Disconnect is there and default on
    /// every stop.
    #[gpui::test]
    fn only_a_changed_key_from_the_engine_can_be_replaced(cx: &mut TestAppContext) {
        rule(cx, &[], false);
        let fp = || key(NEW).fingerprint();
        let stops: Vec<Failure> = [
            HardStop::Revoked { fingerprint: fp() },
            HardStop::Unverifiable {
                got: fp(),
                line: 3,
                reason: "bad base64".into(),
            },
            HardStop::Unsupported {
                fingerprint: fp(),
                reason: "host certificate".into(),
            },
        ]
        .into_iter()
        .map(|stop| Failure::HostKey { hop: hop(), stop })
        .chain([changed(hop(), std::path::Path::new("unused"), None)])
        .collect();
        for failure in stops {
            let what = format!("{failure:?}");
            let mut s = stopped(cx, false, &plain_line(), |_| failure);
            assert!(s.bounds("hk-replace").is_none(), "{what}");
            assert!(s.bounds("hk-disconnect").is_some(), "{what}");
            // Nor does the code path behind the button do anything.
            let pane = s.pane.clone();
            s.cx.update(|w, cx| pane.update(cx, |p, cx| p.open_replace(w, cx)));
            s.cx.run_until_parked();
            assert_eq!(s.stage(), "stop", "{what}");
            s.wait(600);
            s.press("enter");
            assert_eq!(s.said(), ["close"], "{what}");
        }
        let mut s = stopped(cx, false, &plain_line(), |f| changed(hop(), f, Some(NEW)));
        assert!(s.bounds("hk-replace").is_some());
    }

    /// Test 14: typed for a PROD tab, a host another PROD session uses as its target or jump, and with the setting;
    /// a tick otherwise (untagged and unsaved hosts included). The PROD plate follows the host, not the tab.
    #[gpui::test]
    fn prod_by_any_session_types_the_fingerprint(cx: &mut TestAppContext) {
        let mut via = session("app1.lab.example", Some("prod"));
        via.jump = Some(format!("ops@{HOST}"));
        for (tab_prod, sessions, always, typed, plate) in [
            (false, vec![], false, false, false),
            (false, vec![session(HOST, None)], false, false, false),
            (false, vec![session(HOST, Some("lab"))], false, false, false),
            (true, vec![], false, true, true),
            (
                false,
                vec![session(HOST, Some("lab")), session(HOST, Some("prod"))],
                false,
                true,
                true,
            ),
            (false, vec![via], false, true, true),
            (false, vec![session(HOST, None)], true, true, false),
        ] {
            rule(cx, &sessions, always);
            let mut s = stopped(cx, tab_prod, &plain_line(), |f| {
                changed(hop(), f, Some(NEW))
            });
            assert_eq!(s.bounds("auth-card-prod").is_some(), plate, "{sessions:?}");
            s.open_step();
            assert_eq!(s.typed_step(), typed, "{sessions:?}");
            assert_eq!(s.bounds("auth-card-prod").is_some(), plate, "{sessions:?}");
        }
    }

    /// A host that becomes PROD while the tick step is open asks for the typed one, from its start.
    #[gpui::test]
    fn a_host_that_becomes_prod_meanwhile_must_be_typed(cx: &mut TestAppContext) {
        rule(cx, &[], false);
        let mut s = stopped(cx, false, &plain_line(), |f| changed(hop(), f, Some(NEW)));
        s.open_step();
        s.click("hk-tick");
        assert!(
            s.pane
                .read_with(s.cx, |p, _| p.stop.confirm().unwrap().ticked)
        );
        s.wait(6_000);
        let prod = session(HOST, Some("prod"));
        s.cx.update(|_, cx| cx.set_global(HostKeyRule::new(Some(&[&prod]), false)));
        s.click("hk-confirm");
        s.untouched("ticked before it was PROD");
        s.pane.update(s.cx, |_, cx| cx.notify());
        s.cx.run_until_parked();
        assert!(s.typed_step());
        s.wait(600);
        s.type_text(&end());
        s.click("hk-confirm");
        assert_eq!(s.why(), Some(Why::TooSoon), "the time starts again");
        s.untouched("too soon after the change");
    }

    /// Test 15 (M4): another failure under the open step discards it, with what was typed and the time waited.
    #[gpui::test]
    fn a_new_failure_discards_the_confirm_step(cx: &mut TestAppContext) {
        rule(cx, &[], true);
        let mut s = stopped(cx, false, &plain_line(), |f| changed(hop(), f, Some(NEW)));
        s.open_step();
        s.type_text(&end());
        s.wait(6_000);
        let other = changed(hop(), &s.file, Some(OLD));
        s.tx.try_send(Request::Failed(other)).expect("queue");
        s.cx.run_until_parked();
        assert_eq!(s.stage(), "stop");
        // The recorded key itself now: there is nothing to replace, said on the card.
        s.wait(600);
        s.click("hk-replace");
        assert_eq!(s.stage(), "stop");
        assert!(s.bounds("hk-refused").is_some());
        s.tx.try_send(Request::Failed(changed(hop(), &s.file, Some(NEW))))
            .expect("queue");
        s.cx.run_until_parked();
        s.open_step();
        s.click("hk-confirm");
        assert_eq!(s.why(), Some(Why::TooSoon));
        let empty = s.pane.read_with(s.cx, |p, cx| {
            p.stop
                .confirm()
                .unwrap()
                .typed
                .as_ref()
                .unwrap()
                .read(cx)
                .text()
                .is_empty()
        });
        assert!(empty, "nothing typed carries over");
        s.untouched("all of it");
    }

    /// The file changed after the step was shown: refused, back to step 1 with the reason, and the next look shows the
    /// file as it is now.
    #[gpui::test]
    fn a_file_changed_meanwhile_is_refused_on_the_card(cx: &mut TestAppContext) {
        rule(cx, &[], false);
        let mut s = stopped(cx, false, &plain_line(), |f| changed(hop(), f, Some(NEW)));
        s.open_step();
        s.click("hk-tick");
        s.wait(5_100);
        s.before = format!("{}{HOST} {OLD} added meanwhile\n", plain_line());
        std::fs::write(&s.file, &s.before).unwrap();
        s.click("hk-confirm");
        assert_eq!(s.stage(), "stop");
        assert!(s.bounds("hk-refused").is_some());
        s.untouched("changed file");
        assert!(s.bounds("hk-replace").is_some(), "it can be tried again");
        s.open_step();
        let n = s
            .pane
            .read_with(s.cx, |p, _| p.stop.confirm().unwrap().plan.removed.len());
        assert_eq!(n, 2);
    }

    /// M8: what can't be replaced is said at act 1 with the file and line, and the button goes.
    #[gpui::test]
    fn refusals_come_at_act_one_with_the_reason(cx: &mut TestAppContext) {
        rule(cx, &[], false);
        for (extra, line, word) in [
            (
                format!("@cert-authority *.lab.example {OLD}\n"),
                2,
                "@cert-authority",
            ),
            (format!("*.lab.example {OLD}\n"), 2, "wildcard"),
        ] {
            let lines = format!("{}{extra}", plain_line());
            let mut s = stopped(cx, false, &lines, |f| changed(hop(), f, Some(NEW)));
            s.wait(600);
            s.click("hk-replace");
            assert_eq!(s.stage(), "stop");
            let text = s
                .pane
                .read_with(s.cx, |p, _| p.stop.refused.as_ref().unwrap().text());
            assert!(text.contains(&format!("line {line} ")), "{text}");
            assert!(text.contains(word), "{text}");
            assert!(text.contains(&s.file.display().to_string()), "{text}");
            assert!(s.bounds("hk-refused").is_some());
            assert!(s.bounds("hk-replace").is_none());
            s.untouched(word);
        }
    }

    /// M7: the card names the jump and only that hop's line goes.
    #[gpui::test]
    fn a_changed_jump_replaces_only_the_jumps_key(cx: &mut TestAppContext) {
        rule(cx, &[], false);
        let jump = HopLabel {
            index: 0,
            count: 3,
            host: "bastion.lab.example".into(),
            port: 2222,
            user: "ops".into(),
        };
        assert_eq!(hop_text(&jump), "Jump 1 of 2: bastion.lab.example:2222");
        let lines = format!("{}[bastion.lab.example]:2222 {OLD}\n", plain_line());
        let mut s = stopped(cx, false, &lines, |f| changed(jump, f, Some(NEW)));
        s.open_step();
        assert!(s.bounds("hk-which").is_some());
        s.click("hk-tick");
        s.wait(5_100);
        s.click("hk-confirm");
        assert_eq!(s.said(), ["replaced"]);
        assert_eq!(
            std::fs::read_to_string(&s.file).unwrap(),
            format!("{}[bastion.lab.example]:2222 {NEW}\n", plain_line())
        );
        myxterm_sshterm::replaced::withdraw("bastion.lab.example", 2222);
    }

    /// M8: every line that goes, is rewritten or stays is listed; an unknown key type is said.
    #[test]
    fn the_card_lists_every_line() {
        let dir = crate::host_key_rule::TestDir::new();
        let file = dir.known_hosts(&format!(
            "{HOST} {OLD}\n# note\n{HOST},[db2.lab.example]:22 {OLD}\n{HOST} ssh-ed25519 AAAA\n"
        ));
        let plan = KnownHosts::plan_replace(&[file], HOST, 22, &key(NEW)).unwrap();
        let lines = line_texts(&plan);
        let fp = key(OLD).fingerprint();
        assert_eq!(lines.len(), 3, "{lines:?}");
        assert_eq!(lines[0], format!("Line 1 goes: ssh-ed25519 {fp}"));
        assert!(
            lines[1].starts_with("Line 3 loses this name and stays for ")
                && lines[1].contains("db2.lab.example")
                && lines[1].ends_with(&fp),
            "{}",
            lines[1]
        );
        assert!(
            lines[2].starts_with("Line 4 stays as it is"),
            "{}",
            lines[2]
        );
        assert_eq!(recorded(&plan), [("ssh-ed25519".to_string(), fp.clone())]);
        // S1: the log line has the host, both fingerprints and the time, nothing else.
        assert_eq!(
            log_line("2026-01-02 14:02:03+01:00", &hop(), &plan, &key(NEW)),
            format!(
                "myxterm: 2026-01-02 14:02:03+01:00 host key of {HOST}:22 replaced by the user: ssh-ed25519 {fp} -> \
                 ssh-ed25519 {}",
                key(NEW).fingerprint()
            )
        );
    }

    /// Test 16: both steps stay inside the pane, with their buttons, in a small split and in what 150 % leaves of a
    /// small window, in every UI language; the rest scrolls.
    #[gpui::test]
    fn both_steps_fit_small_panes_in_every_language(cx: &mut TestAppContext) {
        use myxterm_l10n::Lang;
        rule(cx, &[session(HOST, Some("prod"))], false);
        let lines = format!(
            "{}{HOST},db2.lab.example,db3.lab.example,[db4.lab.example]:2222 {OLD}\n",
            plain_line()
        );
        let langs = [
            Lang::En,
            Lang::De,
            Lang::Es,
            Lang::Fr,
            Lang::PtBr,
            Lang::Ru,
            Lang::Uk,
            Lang::ZhCn,
        ];
        for lang in langs {
            myxterm_l10n::with_lang(lang, || {
                let mut s = stopped(cx, false, &lines, |f| changed(hop(), f, Some(NEW)));
                s.wait(600);
                for step in ["stop", "confirm"] {
                    if step == "confirm" {
                        s.click("hk-replace");
                    }
                    assert_eq!(s.stage(), step);
                    for (w, h) in [(1200.0, 800.0), (533.0, 320.0), (400.0, 260.0)] {
                        s.cx.simulate_resize(gpui::size(px(w), px(h)));
                        s.cx.run_until_parked();
                        let what = format!("{lang:?} {step} {w}x{h}");
                        let card = s.bounds("auth-card-frame").expect("card");
                        assert!(card.right() <= px(w + 0.5), "{what}: {card:?}");
                        assert!(card.bottom() <= px(h + 0.5), "{what}: {card:?}");
                        let mut ids = vec!["auth-card-header", "auth-card-footer", "hk-disconnect"];
                        ids.extend(if step == "stop" {
                            vec!["hk-replace"]
                        } else {
                            // The act itself too: it was below the fold in a low window.
                            vec!["hk-back", "hk-confirm", "hk-typed", "hk-why"]
                        });
                        for id in ids {
                            let b = s.bounds(id).unwrap_or_else(|| panic!("{what}: {id}"));
                            assert!(
                                b.left() >= card.left() - px(0.5)
                                    && b.right() <= card.right() + px(0.5)
                                    && b.top() >= card.top() - px(0.5)
                                    && b.bottom() <= card.bottom() + px(0.5),
                                "{what}: {id} {b:?} in {card:?}"
                            );
                        }
                    }
                    s.cx.simulate_resize(gpui::size(px(1200.0), px(800.0)));
                    s.cx.run_until_parked();
                }
            });
        }
    }

    /// Usability review 2026-12-25, finding 6: the tick is in view with the buttons in a low window, and the reason
    /// why the button can't be used yet is there before anyone presses it.
    #[gpui::test]
    fn the_tick_and_the_reason_are_in_view_before_a_press(cx: &mut TestAppContext) {
        rule(cx, &[], false);
        let mut s = stopped(cx, false, &plain_line(), |f| changed(hop(), f, Some(NEW)));
        s.cx.simulate_resize(gpui::size(px(533.0), px(320.0)));
        s.open_step();
        let card = s.bounds("auth-card-frame").expect("card");
        for id in ["hk-tick", "hk-why", "hk-confirm"] {
            let b = s.bounds(id).unwrap_or_else(|| panic!("{id}"));
            assert!(
                b.top() >= card.top() && b.bottom() <= card.bottom() + px(0.5),
                "{id}: {b:?}"
            );
        }
        assert_eq!(s.why(), None, "nothing was pressed yet");
        s.click("hk-tick");
        s.wait(5_100);
        assert!(s.bounds("hk-why").is_none(), "ready: no reason left");
        s.click("hk-confirm");
        assert_eq!(s.said(), ["replaced"]);
    }

    /// Test 16: both steps draw in every theme, with colours of the theme only.
    #[gpui::test]
    fn both_steps_draw_in_every_theme(cx: &mut TestAppContext) {
        use crate::theme::{Theme, set_theme};
        for theme in [
            Theme::Light,
            Theme::HighContrast,
            Theme::Graphite,
            Theme::Dark,
        ] {
            set_theme(theme);
            for env in [None, Some("prod")] {
                rule(cx, &[session(HOST, env)], false);
                let mut s = stopped(cx, false, &plain_line(), |f| changed(hop(), f, Some(NEW)));
                assert!(s.bounds("hk-replace").is_some());
                s.open_step();
                for id in [
                    "hk-presented",
                    "hk-lines",
                    "hk-back",
                    "hk-disconnect",
                    "hk-confirm",
                ] {
                    assert!(s.bounds(id).is_some(), "{id}");
                }
            }
        }
        let src = include_str!("replace.rs");
        let code = src.split("#[cfg(test)]\nmod tests").next().unwrap();
        for literal in ["rgb(", "rgba(", "hsla(", "0x"] {
            assert!(
                !code.contains(literal),
                "{literal}: a colour outside the theme"
            );
        }
    }

    /// Test 16: opening a step moves the keyboard only inside this card; with the keyboard elsewhere in the window it
    /// stays there.
    #[gpui::test]
    fn opening_a_step_takes_no_focus_from_elsewhere(cx: &mut TestAppContext) {
        rule(cx, &[session(HOST, Some("prod"))], false);
        let mut s = stopped(cx, false, &plain_line(), |f| changed(hop(), f, Some(NEW)));
        s.wait(600);
        let (pane, term) = (s.pane.clone(), s.term.clone());
        s.cx.update(|w, cx| {
            let elsewhere = term.read(cx).elsewhere.clone();
            w.focus(&elsewhere, cx);
            pane.update(cx, |p, cx| p.open_replace(w, cx));
        });
        s.cx.run_until_parked();
        s.draw();
        assert_eq!(s.stage(), "confirm");
        assert!(s.cx.update(|w, cx| term.read(cx).elsewhere.is_focused(w)));
        s.cx.update(|w, cx| pane.update(cx, |p, cx| p.leave_confirm(w, cx)));
        s.draw();
        assert_eq!(s.stage(), "stop");
        assert!(s.cx.update(|w, cx| term.read(cx).elsewhere.is_focused(w)));
    }
}
