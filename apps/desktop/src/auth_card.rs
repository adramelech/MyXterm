//! In-pane sign-in for built-in-engine SSH tabs (SSH-013, UI_SPEC §3.6, §5): the pane side of
//! [`myxterm_sshterm::UiBroker`].
//!
//! One [`AuthPane`] per connection attempt, owned by its [`crate::terminal_view::TerminalView`] and drawn as an
//! overlay at the top of the terminal (never resizing it). It shows:
//! - a progress line (connecting · verifying host key · signing in · opening shell) until the shell is open;
//! - one card at a time for the broker's questions: host key (first use), password, key passphrase,
//!   keyboard-interactive, "send stored password?";
//! - the host-key hard stop (changed, revoked, unverifiable, unsupported) with Disconnect as the default action; only a
//!   changed key can be replaced from it, in three deliberate acts (replace.rs);
//! - non-blocking notes (stored password rejected, host key saved, password remembered or not, X11 status) are handed
//!   to the terminal view ([`AuthEvent::Note`]), which shows them in a bar above the terminal: never over its first
//!   lines;
//! - "Remember this password" (VAULT_R1 §5) on password cards and on keyboard-interactive cards with one no-echo
//!   question, when the broker offers it: a real checkbox, never ticked by default (PROD included), stored only after
//!   that hop signed in (the broker holds the answer until then), then assigned to the saved session by the app;
//! - the server's pre-login banner under a "from the server, not verified" label.
//!
//! Focus: a card never takes focus by itself. The terminal view moves focus into the card only while its own pane
//! has focus ([`AuthPane::focus_target`]); a card in a background tab waits and the tab shows a badge
//! ([`AuthPane::needs_attention`]). Secrets are typed into [`SecureInput`] and handed over as [`Secret`]s at once.
//!
//! Type-ahead (BUG-066): the card can appear while the user is still typing a command for the terminal, and focus
//! then moves into it. Keys typed for the terminal must never answer it, so every card has a [`KeyGuard`]:
//! - for [`TYPE_AHEAD_GRACE`] after it appears, it takes no key at all, and auto-repeat never acts on it;
//! - no card has a single-key shortcut, and the cards that decide trust (host key, "send stored password?") have no
//!   default button: only a click, or Enter / Space on a focused button, answers them, and the Tab that reaches the
//!   button and the Enter that presses it each need half a second without any typing before them;
//! - keys it does not take reach nothing (not the card, not the shell, never replayed later) and the card says
//!   typing was paused.

use crate::assets::icon;
use crate::secure_input::SecureInput;
use crate::select_text::select_text;
use crate::text_input::TextInput;
use crate::theme::{self, c, color, size};
use crate::workspace::Workspace;
use gpui::{
    App, ClickEvent, Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight,
    KeyDownEvent, KeyboardButton, MouseButton, Role, Task, Toggled, Window, div, prelude::*, px,
};
use myxterm_files::root::SudoQuestion;
use myxterm_l10n::{tr, trn};
use myxterm_ssh::{Answer, HopLabel, PromptKind, Secret, Unverified};
use myxterm_sshterm::{
    Ask, Card, Connected, Failure, HardStop, Note, RememberOffer, Reply, Request, Step,
};
use myxterm_vault::otp::Pressed;
use std::collections::VecDeque;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

mod authority;
mod manager;
mod replace;

/// What happens to keys typed into a built-in-engine pane before its shell is open ([`AuthPane::type_ahead`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TypeAheadFate {
    /// Still connecting, no card so far: kept for the shell.
    Hold,
    /// The shell is open: what was kept goes now, in order.
    Send,
    /// A card came up, or the attempt failed: nothing kept is ever sent.
    Drop,
}

/// Height of an inline pane (Tunnels page): the card's body scrolls inside it.
const MAX_INLINE: f32 = 460.0;

/// Cards queued behind the visible one at most. The engine asks one question at a time, so this is only a bound.
const MAX_QUEUED: usize = 4;

/// How long a new card takes no key and no click, and how long typing must have paused before a key may decide a
/// trust question (BUG-066). Half a second: longer than the gap between keystrokes of someone typing, short enough
/// not to be noticed by someone who reads the card first.
pub(crate) const TYPE_AHEAD_GRACE: Duration = Duration::from_millis(500);

/// How long a first-use host key's card must have been visible, with the keyboard on it, before Enter is its default
/// (FEWER_STEPS_R1, P4), and how long after the last answer in the same connection a card may have one at all.
const DEFAULT_AFTER: Duration = Duration::from_secs(1);

/// Where a key-down lands on a card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum KeyAt {
    /// A text or password field (typing there is what the card is for).
    Field,
    /// One of the card's buttons or its checkbox.
    Control,
    /// The card itself (cards without fields).
    Card,
}

/// Keyboard protection of the visible card against type-ahead (BUG-066). Pure: the caller passes the time.
#[derive(Debug, Clone)]
pub(crate) struct KeyGuard {
    shown_at: Instant,
    /// The last key-down seen while this card was up: on the card, or dropped by its terminal.
    last_key: Option<Instant>,
    /// A key was held back: the card says typing was paused.
    paused: bool,
    /// The last Enter / Space key-down on a focused button or checkbox passed the guard: its click (GPUI clicks on
    /// key up) may act. Any other key-down clears it.
    pub(crate) armed: bool,
}

impl KeyGuard {
    pub(crate) fn new(now: Instant) -> KeyGuard {
        KeyGuard {
            shown_at: now,
            last_key: None,
            paused: false,
            armed: false,
        }
    }

    fn settled(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.shown_at) >= TYPE_AHEAD_GRACE
    }

    /// The card has been up long enough and nothing was typed for [`TYPE_AHEAD_GRACE`].
    fn quiet(&self, now: Instant) -> bool {
        self.settled(now)
            && self
                .last_key
                .is_none_or(|t| now.saturating_duration_since(t) >= TYPE_AHEAD_GRACE)
    }

    /// A key-down without Cmd / Ctrl on the card. `trust`: a card that decides trust (no default button; its only field
    /// is the end of a fingerprint, which takes characters and answers nothing).
    /// Returns whether the card's controls may see it; a key they may not see reaches nothing.
    pub(crate) fn key(
        &mut self,
        now: Instant,
        key: &str,
        held: bool,
        trust: bool,
        at: KeyAt,
    ) -> bool {
        let quiet = self.quiet(now);
        self.last_key = Some(now);
        let press = matches!(key, "enter" | "space");
        let pass = if !self.settled(now) {
            false
        } else if held && (press || matches!(key, "tab" | "escape")) {
            // Auto-repeat of a key that may have been pressed before the card appeared.
            false
        } else if key == "escape" {
            // Cancelling is always safe.
            true
        } else if matches!(key, "pageup" | "pagedown" | "up" | "down") {
            // Scrolling the card's text answers nothing (BUG-180, Fable M4); it still counts as typing.
            true
        } else if trust {
            match key {
                "tab" => quiet,
                "enter" | "space" => quiet && at == KeyAt::Control,
                _ => at == KeyAt::Field,
            }
        } else {
            true
        };
        self.armed = pass && press && at == KeyAt::Control;
        if !pass {
            self.paused = true;
        }
        pass
    }

    /// The terminal under the card dropped a key while the card was up (typing aimed at the shell).
    fn typed_elsewhere(&mut self, now: Instant) {
        self.last_key = Some(now);
        self.paused = true;
        self.armed = false;
    }

    /// Whether a click on one of the card's buttons may act: a mouse click once the card has been up for
    /// [`TYPE_AHEAD_GRACE`] (it may have appeared under a click aimed at the terminal), a keyboard click only after
    /// its key-down passed [`KeyGuard::key`].
    pub(crate) fn click(&mut self, now: Instant, keyboard: bool) -> bool {
        if keyboard {
            std::mem::take(&mut self.armed)
        } else {
            self.settled(now)
        }
    }
}

/// The pane's seat at the agent, whether the system's ssh forwards it, and a question.
pub(crate) type AgentNews = (
    Option<myxterm_sshterm::agent_use::AgentSeat>,
    bool,
    Option<myxterm_sshterm::agent_use::AgentCard>,
);

pub enum AuthEvent {
    /// Attention or connection state changed (tab badge, identity strip).
    Changed,
    /// The card was clicked: its pane is the one the user is at.
    Pressed,
    /// Disconnect on a hard stop: close this pane.
    CloseRequested,
    /// "Remember this password" stored the hop's password as `credential` (already in the OS store): assign it to
    /// saved session `session` (one write of the sessions file).
    Remembered {
        session: String,
        made_for: String,
        credential: String,
        label: String,
    },
    /// "Open Credentials" on a password manager's card; the card stays.
    OpenCredentials,
    /// "Edit session…" on the card of a connection that failed.
    EditSession,
    /// "Details" on the same card: the steps of the attempt (SSH-002).
    Details,
    /// A note for the pane's note bar (terminal_view.rs).
    Note(Note),
    /// "Replace key and connect" replaced the changed host key: connect again now (that press was the user's, on PROD
    /// too).
    KeyReplaced,
}

enum Field {
    Secret(Entity<SecureInput>),
    /// A keyboard-interactive answer the server asked to echo (e.g. a user name or an OTP).
    Plain(Entity<TextInput>),
}

impl Field {
    fn focus(&self, cx: &App) -> FocusHandle {
        match self {
            Field::Secret(f) => f.focus_handle(cx),
            Field::Plain(f) => f.focus_handle(cx),
        }
    }

    fn is_empty(&self, cx: &App) -> bool {
        match self {
            Field::Secret(f) => f.read(cx).is_empty(),
            Field::Plain(f) => f.read(cx).text().is_empty(),
        }
    }

    /// A secret field whose content isn't what was typed: an input method still composing, or dropped text.
    fn input_problem(&self, cx: &App) -> bool {
        match self {
            Field::Secret(f) => f.read(cx).input_problem().is_some(),
            Field::Plain(_) => false,
        }
    }

    fn take(&self, cx: &mut App) -> Secret {
        match self {
            Field::Secret(f) => f.update(cx, |f, cx| f.take_secret(cx)),
            Field::Plain(f) => Secret::new(f.update(cx, |f, cx| f.take_text(cx))),
        }
    }
}

struct Active {
    card: Card,
    fields: Vec<Field>,
    /// A trust button was pressed and the end of the fingerprint wasn't right.
    mistyped: bool,
    /// "Remember this password" ticked (only meaningful when the card offers it). Starts unticked, or as the user
    /// left it on this hop's previous card ([`RememberChoices`]). For "Update the saved password": starts as the
    /// broker says (ticked, except on PROD; never when several sessions use it), or as the user left it.
    remember: bool,
    /// Saved sessions that use the credential an "Update" card would change (said on the card when more than one).
    shared: usize,
    /// Type-ahead protection, from the moment this card became visible.
    guard: KeyGuard,
    /// It came right after another card's answer: it never gets a default button.
    follows: bool,
    /// Since when the card is on screen in the focused window with the keyboard on the card itself.
    looked_at: Option<Instant>,
    _ready: Option<Task<()>>,
    /// Waits for the next unused one-time code: one timer, no countdown.
    _next_code: Option<Task<()>>,
}

/// A card that decides trust: no field to type into, no default button, no key acts on it until typing paused.
fn decides_trust(ask: &Ask) -> bool {
    match ask {
        Ask::Ssh(p) => matches!(p.kind, PromptKind::HostKey { .. }),
        Ask::ConfirmRelease { .. } | Ask::ConfirmProxyRelease { .. } | Ask::StartXServer { .. } => {
            true
        }
        // What they lead to sends a password; only a database's password and a session key are typed.
        Ask::Manager(_) => manager::field_name(ask).is_none(),
        Ask::SystemPassword { .. } | Ask::Sudo { .. } => false,
    }
}

/// The hop a card asks for (None: cards that never offer "Remember").
fn card_hop(card: &Card) -> Option<&HopLabel> {
    match &card.ask {
        Ask::Ssh(p) => Some(&p.hop),
        Ask::SystemPassword { hop } => Some(hop),
        Ask::ConfirmRelease { .. }
        | Ask::ConfirmProxyRelease { .. }
        | Ask::StartXServer { .. }
        | Ask::Manager(_)
        | Ask::Sudo { .. } => None,
    }
}

/// Files as root (SFTP-101): whether an empty answer may go to sudo. An empty password is a failed attempt on a real
/// host; another question may well take one.
fn sudo_takes_empty(q: &SudoQuestion) -> bool {
    q.more || q.whose.is_none()
}

/// What the sudo card says: whose password sudo asks for, in our words only where sudo's question was ours.
fn sudo_text(hop: &HopLabel, q: &SudoQuestion) -> String {
    match &q.whose {
        _ if q.more => tr!(
            safety,
            "sudo on {host} asks something more, for Files as root. The text below is the server's own.",
            host = hop.host
        ),
        Some(who) if *who == hop.user => tr!(
            safety,
            "sudo on {host} asks for the password of {user}, for Files as root.",
            host = hop.host,
            user = who
        ),
        Some(who) => tr!(
            safety,
            "sudo on {host} asks for the password of {other}, not of {user}, for Files as root.",
            host = hop.host,
            other = crate::file_list::display_name(who),
            user = hop.user
        ),
        None => tr!(
            safety,
            "sudo on {host} asks this, for Files as root. The text below is the server's own: check it before answering.",
            host = hop.host
        ),
    }
}

/// The user's "Remember this password" choice per hop, for one connection attempt (BUG-020). The first card of a
/// hop starts unticked (VAULT_R1 §5: never ticked by default, PROD included). When the server refuses the password
/// and the card comes again for the same hop, it starts as the user left it: in RC1 it came back unticked, so after
/// a typo the right password was never remembered although the user had ticked the box. A refused password is
/// still never stored (the broker wipes it); only the tick is carried.
#[derive(Default)]
struct RememberChoices(Vec<((String, u16, String), bool)>);

impl RememberChoices {
    fn key(hop: &HopLabel) -> (String, u16, String) {
        (hop.host.clone(), hop.port, hop.user.clone())
    }

    /// How a card for `hop` starts.
    fn start(&self, hop: Option<&HopLabel>) -> bool {
        self.recorded(hop)
            .unwrap_or(myxterm_vault::remember::DEFAULT_TICKED)
    }

    /// How an "Update the saved password" card for `hop` starts: as the user left it, else `ticked` (the broker's
    /// default: ticked, except on PROD) unless several `sessions` use that password (BUG-237).
    fn start_update(&self, hop: Option<&HopLabel>, ticked: bool, sessions: usize) -> bool {
        self.recorded(hop)
            .unwrap_or_else(|| myxterm_vault::remember::update_ticked_for(ticked, sessions))
    }

    fn recorded(&self, hop: Option<&HopLabel>) -> Option<bool> {
        hop.and_then(|h| {
            let k = Self::key(h);
            self.0.iter().find(|(key, _)| *key == k).map(|(_, on)| *on)
        })
    }

    /// The user left a card for `hop` with the box `on`.
    fn record(&mut self, hop: Option<&HopLabel>, on: bool) {
        let Some(h) = hop else { return };
        let k = Self::key(h);
        match self.0.iter_mut().find(|(key, _)| *key == k) {
            Some(e) => e.1 = on,
            None => self.0.push((k, on)),
        }
    }
}

pub struct AuthPane {
    /// The pane is a saved session: the failure card offers to edit it.
    pub saved: bool,
    prod: bool,
    /// System OpenSSH (askpass): the terminal stays usable (ssh asks its other questions there); input is held only
    /// while a card is up.
    pty: bool,
    step: Option<(HopLabel, Step)>,
    banner: Option<Unverified>,
    active: Option<Active>,
    /// "Remember this password" as the user left it, per hop, for this connection attempt.
    choices: RememberChoices,
    queue: VecDeque<Card>,
    connected: Option<Connected>,
    /// The attempt's hops, steps and times (SSH-002); `None` for the system's ssh, whose steps nobody tells us.
    timeline: Option<myxterm_ssh::timeline::Recorder>,
    /// The connection's port forwards, their states and their control (issue #335).
    forwards: Option<myxterm_sshterm::Forwards>,
    failure: Option<Failure>,
    /// The hard stop's card: which step it is on (replace.rs). New with every failure.
    stop: replace::Stop,
    /// An automatic reconnect's attempt reached something that needs a person (issue #327): nothing was shown.
    needs_user: Option<myxterm_ssh::PromptKindTag>,
    /// System OpenSSH: OpenSSH confirmed the sign-in ([`Request::SignedIn`]).
    signed_in: bool,
    agent: AgentNews,
    /// A card was shown in this connection attempt (BUG-083: keys typed before the shell opened are then never sent).
    card_seen: bool,
    /// A key was pressed in this pane since this connection attempt began: it may have been meant for the shell, so no
    /// card of the attempt gets a default button (BUG-066, FEWER_STEPS_R1 P4 M1).
    key_pressed: bool,
    /// When a card was last answered.
    answered: Option<Instant>,
    /// The last sign-in activity: the pane opened, a card was shown or answered (bulk connect, RC2 S12.07).
    last_activity: std::time::Instant,
    /// Card root: takes focus for cards without fields.
    focus: FocusHandle,
    /// The "Remember this password" checkbox (a Tab stop after the fields).
    remember_focus: FocusHandle,
    /// The card's buttons, in order, as Tab stops after the fields and the checkbox (RC1 S7.04: Tab never reached
    /// them). Enter or Space on a focused button presses that button and nothing else.
    button_focus: [FocusHandle; 4],
    /// "What the program printed" on a password manager's card, and whether it is open.
    printed_focus: FocusHandle,
    printed_open: bool,
    /// What was pasted for Bitwarden's session key isn't one; the field is empty again.
    no_key: bool,
    /// A card left the pane without an answer from here: the keyboard goes where it belongs at the next draw.
    card_left: bool,
    /// "Send code" and "Send saved password" ([`myxterm_sshterm::CodeOffer`]), and another session's login
    /// ([`myxterm_sshterm::LoginOffer`]).
    code_focus: [FocusHandle; 3],
    /// Where focus goes back after a card is answered.
    terminal_focus: FocusHandle,
    /// A mouse button went down on the card.
    pressed: bool,
    /// The card scrolls, with a visible bar, when the pane is too short for it (BUG-160: a long server menu, a small
    /// split pane or a large interface size); a new card starts at its top.
    card_scroll: crate::page_scroll::PageScroll,
    /// For each field of the visible card: its row in the scrolled body (as last drawn), to scroll it into view.
    field_rows: Vec<usize>,
    /// The row of the drawn card's buttons where they scroll with it ([`CardParts::one_page`]).
    button_row: Option<usize>,
    /// A field to scroll into view at the next frame (the first field of a new card).
    scroll_field: Option<usize>,
    /// Drawn in the page's flow (a tunnel row on the Tunnels page, TUN-004) instead of over a terminal.
    inline: bool,
    _task: Task<()>,
}

impl EventEmitter<AuthEvent> for AuthPane {}

impl AuthPane {
    pub fn new(
        mut rx: mpsc::Receiver<Request>,
        prod: bool,
        pty: bool,
        terminal_focus: FocusHandle,
        cx: &mut Context<Self>,
    ) -> AuthPane {
        let task = cx.spawn(async move |this, cx| {
            while let Some(first) = rx.recv().await {
                let mut batch = vec![first];
                while let Ok(r) = rx.try_recv() {
                    batch.push(r);
                }
                if this
                    .update(cx, |p, cx| {
                        for r in batch {
                            p.handle(r, cx);
                        }
                        cx.emit(AuthEvent::Changed);
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        });
        AuthPane {
            saved: false,
            prod,
            pty,
            step: None,
            banner: None,
            active: None,
            choices: RememberChoices::default(),
            queue: VecDeque::new(),
            connected: None,
            timeline: None,
            forwards: None,
            failure: None,
            stop: replace::Stop::new(cx),
            needs_user: None,
            signed_in: false,
            agent: Default::default(),
            card_seen: false,
            key_pressed: false,
            answered: None,
            last_activity: std::time::Instant::now(),
            focus: cx.focus_handle(),
            remember_focus: cx.focus_handle(),
            button_focus: std::array::from_fn(|_| cx.focus_handle()),
            printed_focus: cx.focus_handle(),
            printed_open: false,
            no_key: false,
            card_left: false,
            code_focus: std::array::from_fn(|_| cx.focus_handle()),
            terminal_focus,
            pressed: false,
            card_scroll: crate::page_scroll::PageScroll::new(),
            field_rows: Vec::new(),
            button_row: None,
            scroll_field: None,
            inline: false,
            _task: task,
        }
    }

    /// Draws the pane in the page's flow, at most `MAX_INLINE` tall, instead of as an overlay over a terminal (the
    /// Tunnels page, TUN-004).
    pub fn inline(mut self) -> AuthPane {
        self.inline = true;
        self
    }

    /// What the terminal hasn't taken yet of the forwarded agent (SSH-017). Its card isn't one of the sign-in's: the shell
    /// goes on beside it.
    pub(crate) fn take_agent(&mut self) -> AgentNews {
        std::mem::take(&mut self.agent)
    }

    /// The host-key hard stop is shown (changed, revoked, unverifiable, unsupported).
    pub fn shows_hard_stop(&self) -> bool {
        matches!(self.failure, Some(Failure::HostKey { .. }))
    }

    fn handle(&mut self, r: Request, cx: &mut Context<Self>) {
        // A card nobody waits for any more (ssh stopped waiting for its password) leaves the pane.
        if self.active.as_ref().is_some_and(|a| !a.card.is_live()) {
            if let Some(a) = self.active.take() {
                for f in &a.fields {
                    drop(f.take(cx));
                }
                self.card_left = true;
            }
            self.queue.retain(Card::is_live);
            if let Some(next) = self.queue.pop_front() {
                self.show(next, cx);
            }
        }
        match r {
            Request::Card(card) => {
                if self.active.is_none() {
                    self.show(card, cx);
                } else if self.queue.len() < MAX_QUEUED {
                    self.queue.push_back(card);
                } // else: dropped, which answers Cancel
            }
            Request::Progress { hop, step } => self.step = Some((hop, step)),
            Request::Banner { text, .. } => self.banner = Some(text),
            Request::Note(n) => cx.emit(AuthEvent::Note(n)),
            Request::CardGone => {} // it left above
            Request::Connected(c) => {
                self.connected = Some(c);
                self.step = None;
                self.banner = None;
            }
            Request::Failed(f) => {
                self.failure = Some(f);
                self.stop = replace::Stop::new(cx);
                self.step = None;
            }
            Request::Timeline(t) => self.timeline = Some(t),
            Request::SignedIn => self.signed_in = true,
            Request::NeedsUser(tag) => self.needs_user = Some(tag),
            Request::Forwards(f) => self.forwards = Some(f),
            Request::Agent(card) => self.agent.2 = Some(card),
            Request::AgentChanged(seat) => self.agent.0 = Some(seat),
            Request::AgentBySystem => self.agent.1 = true,
            Request::Remembered {
                session,
                made_for,
                credential,
                label,
                ..
            } => cx.emit(AuthEvent::Remembered {
                session,
                made_for,
                credential,
                label,
            }),
        }
    }

    fn show(&mut self, card: Card, cx: &mut Context<Self>) {
        let mut fields = Vec::new();
        match &card.ask {
            Ask::Ssh(p) => match &p.kind {
                PromptKind::Password => {
                    fields.push(Field::Secret(cx.new(|cx| {
                        SecureInput::new(tr!(ctx = "sign-in card", "Password"), cx)
                    })))
                }
                PromptKind::KeyPassphrase { .. } => {
                    fields.push(Field::Secret(cx.new(|cx| {
                        SecureInput::new(tr!(ctx = "sign-in card", "Passphrase"), cx)
                    })))
                }
                PromptKind::KeyboardInteractive { prompts, .. } => {
                    // Named by MyXterm, the server's question as the description (BUG-180, Fable S4): a screen
                    // reader never hears an unnamed field, nor the server's text as the field's name.
                    let total = prompts.len();
                    for (i, q) in prompts.iter().enumerate() {
                        let name = tr!(
                            "Answer to server question {n} of {total}",
                            n = i + 1,
                            total = total
                        );
                        let about = tr!(
                            safety,
                            "Question from the server, not verified: {text}",
                            text = q.text.as_str()
                        );
                        fields.push(if q.echo {
                            let about = format!(
                                "{about} ({})",
                                tr!("shown while typing (server's choice)")
                            );
                            Field::Plain(cx.new(|cx| {
                                TextInput::new("", "", cx).mono().accessible(name, about)
                            }))
                        } else {
                            Field::Secret(
                                cx.new(|cx| SecureInput::new("", cx).accessible(name, about)),
                            )
                        });
                    }
                }
                PromptKind::HostKey { .. } => fields.extend(self.authority_field(&card, cx)),
            },
            Ask::SystemPassword { .. } => {
                fields.push(Field::Secret(cx.new(|cx| {
                    SecureInput::new(tr!(ctx = "sign-in card", "Password"), cx)
                })))
            }
            Ask::Sudo { question, .. } => {
                let name = if question.more || question.whose.is_none() {
                    tr!(ctx = "sudo card", "Answer")
                } else {
                    tr!(ctx = "sudo card", "Password for sudo")
                };
                fields.push(Field::Secret(cx.new(|cx| SecureInput::new(name, cx))))
            }
            Ask::Manager(_) => {
                if let Some(name) = manager::field_name(&card.ask) {
                    fields.push(Field::Secret(cx.new(|cx| SecureInput::new(name, cx))));
                }
            }
            Ask::ConfirmRelease { .. }
            | Ask::ConfirmProxyRelease { .. }
            | Ask::StartXServer { .. } => {}
        }
        (self.printed_open, self.no_key) = (false, false);
        let remember = self.choices.start(card_hop(&card));
        let (remember, shared) = match &card.remember {
            RememberOffer::Update {
                credential, ticked, ..
            } => {
                let n = crate::vault_io::sessions_using(credential);
                (self.choices.start_update(card_hop(&card), *ticked, n), n)
            }
            _ => (remember, 0),
        };
        self.last_activity = std::time::Instant::now();
        let now = cx.background_executor().now();
        // Typing for the shell goes on being kept while MyXterm only waits for a program.
        self.card_seen |= !manager::only_works(&card.ask);
        self.card_scroll
            .handle
            .set_offset(gpui::point(px(0.0), px(0.0)));
        // The first field takes the keyboard: it is scrolled into view once drawn (Fable M4).
        self.field_rows.clear();
        self.scroll_field = (!fields.is_empty() && !decides_trust(&card.ask)).then_some(0);
        let next_code = card.code.as_ref().and_then(|o| o.available_at).map(|at| {
            let wait = at.saturating_sub(unix_now()).max(1);
            let timer = cx
                .background_executor()
                .timer(std::time::Duration::from_secs(wait));
            cx.spawn(async move |this, cx| {
                timer.await;
                let _ = this.update(cx, |p: &mut Self, cx| {
                    if let Some(o) = p.active.as_mut().and_then(|a| a.card.code.as_mut()) {
                        o.available_at = None;
                        cx.notify();
                    }
                });
            })
        });
        self.active = Some(Active {
            card,
            fields,
            remember,
            shared,
            guard: KeyGuard::new(now),
            follows: self
                .answered
                .is_some_and(|t| now.saturating_duration_since(t) < DEFAULT_AFTER),
            looked_at: None,
            mistyped: false,
            _ready: None,
            _next_code: next_code,
        });
    }

    /// A key went down in the pane, on the terminal or on a card, whatever became of it.
    pub fn key_was_pressed(&mut self, cx: &mut Context<Self>) {
        if !std::mem::replace(&mut self.key_pressed, true) && self.active.is_some() {
            cx.notify();
        }
    }

    /// Whether Enter may become "Trust and save" on the visible card: a host's first key, not PROD by any saved
    /// session (nor with "Always type the fingerprint"), nothing typed in this attempt, and not right behind another
    /// card.
    fn may_default(&self, cx: &App) -> bool {
        !self.key_pressed && self.may_default_untouched(cx)
    }

    /// [`Self::may_default`] apart from the keys pressed in this attempt.
    fn may_default_untouched(&self, cx: &App) -> bool {
        let Some(a) = &self.active else { return false };
        let Ask::Ssh(p) = &a.card.ask else {
            return false;
        };
        matches!(p.kind, PromptKind::HostKey { authority: None, .. })
            // Asked about a key that isn't verified yet. `host_key_first_use` speaks of the questions after it.
            && p.host_key_status.is_none()
            && !(self.prod || self.inline || a.follows)
            && !crate::host_key_rule::HostKeyRule::of(cx).types(&p.hop.host, p.hop.port)
    }

    /// Enter is "Trust and save" now: the card has been looked at for [`DEFAULT_AFTER`].
    fn has_default(&self, cx: &App) -> bool {
        let now = cx.background_executor().now();
        self.may_default(cx)
            && self
                .active
                .as_ref()
                .and_then(|a| a.looked_at)
                .is_some_and(|t| now.saturating_duration_since(t) >= DEFAULT_AFTER)
    }

    /// The card is being drawn: its second starts when the keyboard is on it in the focused window, and starts again
    /// after either was lost.
    fn card_drawn(&mut self, window: &Window, cx: &mut Context<Self>) {
        let looked =
            self.may_default(cx) && window.is_window_active() && self.focus.is_focused(window);
        let Some(a) = &mut self.active else { return };
        if !looked {
            a.looked_at = None;
            a._ready = None;
        } else if a.looked_at.is_none() {
            a.looked_at = Some(cx.background_executor().now());
            // One repaint when Enter becomes the default.
            let timer = cx.background_executor().timer(DEFAULT_AFTER);
            a._ready = Some(cx.spawn(async move |this, cx| {
                timer.await;
                let _ = this.update(cx, |_, cx| cx.notify());
            }));
        }
    }

    /// The terminal under this pane dropped typed input (built-in engine before the shell is open, or a card is up).
    /// While a card is up that is type-ahead: it counts as typing for the card's guard, and the card says so.
    pub fn typing_held_back(&mut self, cx: &mut Context<Self>) {
        let now = cx.background_executor().now();
        self.key_pressed = true;
        if let Some(a) = self.active.as_mut() {
            let was = a.guard.paused;
            a.guard.typed_elsewhere(now);
            if !was {
                cx.notify();
            }
        } else if self.shows_hard_stop() {
            self.stop.guard.typed_elsewhere(now);
        }
    }

    /// Whether a click on a card button may act ([`KeyGuard::click`]). Every button handler asks first.
    fn click_allowed(&mut self, ev: &ClickEvent, cx: &mut Context<Self>) -> bool {
        let now = cx.background_executor().now();
        let keyboard = matches!(ev, ClickEvent::Keyboard(_));
        self.active
            .as_mut()
            .is_some_and(|a| a.guard.click(now, keyboard))
    }

    /// Capture phase, before any control of the card sees the key: what type-ahead may not do (BUG-066).
    fn guard_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.active.is_none() && self.shows_hard_stop() {
            return self.guard_stop_key(ev, window, cx);
        }
        let k = &ev.keystroke;
        let on_card = self.key_at(window, cx) == KeyAt::Card;
        if k.key == "enter"
            && !k.modifiers.modified()
            && !ev.is_held
            && on_card
            && self.has_default(cx)
        {
            window.prevent_default();
            cx.stop_propagation();
            return self.finish(Reply::TrustAndSave, Some(window), cx);
        }
        self.key_was_pressed(cx);
        if k.modifiers.platform || k.modifiers.control {
            return; // app chords: no card acts on one
        }
        let now = cx.background_executor().now();
        let at = self.key_at(window, cx);
        let Some(a) = self.active.as_mut() else {
            return;
        };
        let trust = decides_trust(&a.card.ask);
        let was = a.guard.paused;
        if !a.guard.key(now, &k.key, ev.is_held, trust, at) {
            window.prevent_default();
            cx.stop_propagation();
        }
        if a.guard.paused != was {
            cx.notify();
        }
    }

    /// The keyboard is on the card or a control of it, drawn or gone.
    fn keyboard_here(&self, window: &Window) -> bool {
        (self.button_focus.iter().chain(&self.code_focus))
            .chain([&self.focus, &self.remember_focus, &self.printed_focus])
            .any(|h| h.is_focused(window))
    }

    /// Where focus is on the visible card.
    fn key_at(&self, window: &Window, cx: &App) -> KeyAt {
        let Some(a) = &self.active else {
            return KeyAt::Card;
        };
        if a.fields.iter().any(|f| f.focus(cx).is_focused(window)) {
            KeyAt::Field
        } else if self.remember_focus.is_focused(window)
            || self.button_focus.iter().any(|h| h.is_focused(window))
            || self.code_focus.iter().any(|h| h.is_focused(window))
            || self.printed_focus.is_focused(window)
        {
            KeyAt::Control
        } else {
            KeyAt::Card
        }
    }

    /// Whether the visible card shows the "Remember this password" (or "Update the saved password") checkbox.
    fn remember_offered(&self) -> bool {
        self.active
            .as_ref()
            .is_some_and(|a| a.card.remember.has_checkbox())
    }

    fn toggle_remember(&mut self, cx: &mut Context<Self>) {
        if let Some(a) = self.active.as_mut()
            && a.card.remember.has_checkbox()
        {
            a.remember = !a.remember;
            cx.notify();
        }
    }

    /// The Tab stops of the visible card: its fields, then the checkbox, then its buttons.
    fn tab_stops(&self, cx: &App) -> Vec<FocusHandle> {
        let Some(a) = &self.active else {
            return Vec::new();
        };
        let mut v: Vec<FocusHandle> = a.fields.iter().map(|f| f.focus(cx)).collect();
        if self.remember_offered() {
            v.push(self.remember_focus.clone());
        }
        if manager::of(&a.card.ask).is_some_and(|m| m.said.is_some()) {
            v.push(self.printed_focus.clone());
        }
        if let Some(o) = &a.card.code {
            if fills(o) {
                v.push(self.code_focus[0].clone());
            }
            if o.saved.is_some() {
                v.push(self.code_focus[1].clone());
            }
        }
        if a.card.login.is_some() {
            v.push(self.code_focus[2].clone());
        }
        v.extend(
            self.button_focus
                .iter()
                .take(button_count(&a.card.ask))
                .cloned(),
        );
        v
    }

    /// True while a card waits for the user (tab badge).
    pub fn needs_attention(&self) -> bool {
        (self.active.as_ref()).is_some_and(|a| !manager::only_works(&a.card.ask))
    }

    /// Typing goes to the remote shell only once it is open. Before that, keys typed into the terminal wait in the
    /// terminal view and are sent once the shell is open, unless a card came up meanwhile ([`Self::type_ahead`]): a
    /// password typed too early, or anything typed around a card, never reaches the shell.
    pub fn blocks_input(&self) -> bool {
        if self.pty {
            // ssh waits for the card's answer: anything typed now would reach the remote shell later.
            return self.active.is_some();
        }
        // A password typed for sudo's card must not reach the shell under it, either.
        self.connected.is_none() || self.asks_for_sudo()
    }

    /// The visible card is sudo's, for Files as root.
    fn asks_for_sudo(&self) -> bool {
        (self.active.as_ref()).is_some_and(|a| matches!(a.card.ask, Ask::Sudo { .. }))
    }

    /// The built-in engine finished signing in. System OpenSSH signs in inside the terminal, so this never knows it
    /// for that engine (Fable MI-B M1).
    pub fn signed_in(&self) -> bool {
        !self.pty && self.connected.is_some()
    }

    pub fn connected(&self) -> Option<&Connected> {
        self.connected.as_ref()
    }

    /// An unattended attempt stopped at something that needs a person (issue #327): what it was.
    pub fn needs_user(&self) -> Option<myxterm_ssh::PromptKindTag> {
        self.needs_user
    }

    /// How the attempt ended, once it has failed (issue #327, Fable M8): for the automatic-reconnect schedule.
    pub fn failure(&self) -> Option<&Failure> {
        self.failure.as_ref()
    }

    /// The record of this attempt's hops and steps (SSH-002).
    pub fn timeline(&self) -> Option<&myxterm_ssh::timeline::Recorder> {
        self.timeline.as_ref()
    }

    /// The connection's port forwards, their states and their control (issue #335); `None` before its manager
    /// reported (no connection yet).
    pub fn forwards(&self) -> Option<&myxterm_sshterm::Forwards> {
        self.forwards.as_ref()
    }

    /// What becomes of keys typed into the terminal while [`Self::blocks_input`] (BUG-083). Only the built-in
    /// engine holds them: they are sent once the shell is open, after the host key was verified and the sign-in
    /// completed, and only if no card came up in this attempt (keys typed around a card may be a password, or meant
    /// for the card). System OpenSSH reads the terminal itself (its own questions are asked there).
    pub fn type_ahead(&self) -> TypeAheadFate {
        if self.pty || self.card_seen || self.needs_attention() || self.failure.is_some() {
            TypeAheadFate::Drop
        } else if self.connected.is_some() {
            TypeAheadFate::Send
        } else {
            TypeAheadFate::Hold
        }
    }

    /// How far this pane's sign-in got, for the bulk-connect queue (RC2 S12.07).
    pub fn sign_in_facts(&self) -> crate::cold::AuthFacts {
        crate::cold::AuthFacts {
            card: self.active.is_some(),
            failed: self.failure.is_some(),
            signed_in: self.connected.is_some() || self.signed_in,
            system: self.pty,
            quiet: self.last_activity.elapsed(),
        }
    }

    /// Where focus should be while this pane's terminal has it: the card's first field, or the card itself.
    pub fn focus_target(&self, cx: &App) -> Option<FocusHandle> {
        if let Some(a) = &self.active {
            if manager::only_works(&a.card.ask) {
                return None; // news, not a question
            }
            // A card that decides trust never puts the keyboard into its field: typing may be meant for the shell.
            return Some(
                a.fields
                    .first()
                    .filter(|_| !decides_trust(&a.card.ask))
                    .map(|f| f.focus(cx))
                    .unwrap_or_else(|| self.focus.clone()),
            );
        }
        matches!(self.failure, Some(Failure::HostKey { .. })).then(|| self.focus.clone())
    }

    /// A press on the card, also beside its fields and buttons, gives it the keyboard: the password typed next is meant for
    /// it, not for the session that had the keyboard.
    fn pressed(&mut self, ev: &gpui::MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.stop_mouse_down();
        self.pressed = true;
        crate::remote_view::chrome::left_only(ev, window);
        let takes = match ev.button {
            MouseButton::Left => true,
            // Only where something is typed. Elsewhere the right one is for copying a fingerprint or an error: the Enter that
            // follows is meant for another pane, and would trust the key or connect again here.
            _ => (self.active.as_ref())
                .is_some_and(|a| !a.fields.is_empty() && !decides_trust(&a.card.ask)),
        };
        if takes {
            // Once everything has seen the press: a menu or list of another pane that it closes gives the keyboard back
            // to that pane. No key comes in between.
            cx.defer_in(window, |p, window, cx| p.take_keyboard(window, cx));
        }
    }

    fn take_keyboard(&self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.focus.contains_focused(window, cx) {
            let to = self.focus_target(cx);
            window.focus(&to.unwrap_or_else(|| self.terminal_focus.clone()), cx);
        }
    }

    /// Only now: the Files column of the pane that becomes the marked one can move the card.
    fn let_go(&mut self, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.pressed) {
            cx.emit(AuthEvent::Pressed);
        }
    }

    fn finish(&mut self, reply: Reply, window: Option<&mut Window>, cx: &mut Context<Self>) {
        if let Some(a) = self.active.take() {
            a.card.answer(reply);
            self.last_activity = std::time::Instant::now();
            self.answered = Some(cx.background_executor().now());
        }
        if let Some(next) = self.queue.pop_front() {
            self.show(next, cx);
        }
        if let Some(w) = window {
            w.focus(&self.terminal_focus, cx);
        }
        cx.emit(AuthEvent::Changed);
        cx.notify();
    }

    fn submit(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) {
        let remember = self.remember_offered() && self.active.as_ref().is_some_and(|a| a.remember);
        if self.remember_offered()
            && let Some(a) = &self.active
        {
            self.choices.record(card_hop(&a.card), a.remember);
        }
        let Some(a) = &self.active else { return };
        // BUG-088 (PR #174 review F2): an input method still composing in a secret field, or text the field dropped,
        // means it doesn't hold what was typed. Nothing is sent (a partial password is a failed attempt on a real
        // host); the keyboard goes to that field, whose hint says why.
        if let Some(i) = a.fields.iter().position(|f| f.input_problem(cx)) {
            if let Some(window) = window {
                window.focus(&a.fields[i].focus(cx), cx);
            }
            self.scroll_field_into_view(i, cx);
            return;
        }
        // The answer, marked "remember" only where the broker offered it (it re-checks).
        let answer = |a: Answer| {
            if remember {
                Reply::AnswerAndRemember(a)
            } else {
                Reply::Answer(a)
            }
        };
        let reply = match &a.card.ask {
            Ask::Ssh(p) => match &p.kind {
                // An encrypted key has no empty passphrase: Enter on an empty field skips the key.
                PromptKind::KeyPassphrase { .. }
                    if a.fields.first().is_some_and(|f| f.is_empty(cx)) =>
                {
                    Reply::Answer(Answer::SkipKey)
                }
                PromptKind::Password => match a.fields.first() {
                    Some(f) => answer(Answer::Secret(f.take(cx))),
                    None => return,
                },
                PromptKind::KeyPassphrase { .. } => match a.fields.first() {
                    Some(f) => Reply::Answer(Answer::Secret(f.take(cx))),
                    None => return,
                },
                PromptKind::KeyboardInteractive { .. } => {
                    let answers = a.fields.iter().map(|f| f.take(cx)).collect();
                    answer(Answer::Responses(answers))
                }
                // A first-use host key has no default button, PROD or not (UI_SPEC §5, BUG-066): only its own
                // buttons answer it.
                PromptKind::HostKey { .. } => return,
            },
            Ask::SystemPassword { .. } => match a.fields.first() {
                Some(f) => answer(Answer::Secret(f.take(cx))),
                None => return,
            },
            Ask::Sudo { question, .. } => match a.fields.first() {
                Some(f) if f.is_empty(cx) && !sudo_takes_empty(question) => return,
                Some(f) => Reply::Answer(Answer::Secret(f.take(cx))),
                None => return,
            },
            Ask::Manager(_) => match a.fields.first() {
                Some(f) if !f.is_empty(cx) => {
                    let text = f.take(cx);
                    match manager::typed(&a.card.ask, text) {
                        Some(r) => r,
                        None => {
                            self.no_key = true;
                            cx.notify();
                            return;
                        }
                    }
                }
                _ => return, // nothing typed, or a state with buttons only
            },
            Ask::ConfirmRelease { .. }
            | Ask::ConfirmProxyRelease { .. }
            | Ask::StartXServer { .. } => Reply::Confirm(true),
        };
        self.finish(reply, window, cx);
    }

    fn cancel(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) {
        let Some(a) = &self.active else { return };
        let reply = match &a.card.ask {
            Ask::ConfirmRelease { .. }
            | Ask::ConfirmProxyRelease { .. }
            | Ask::StartXServer { .. } => Reply::Confirm(false),
            Ask::Ssh(_) | Ask::SystemPassword { .. } | Ask::Sudo { .. } | Ask::Manager(_) => {
                for f in &a.fields {
                    drop(f.take(cx)); // wipe whatever was typed
                }
                match &a.card.ask {
                    Ask::Manager(_) => Reply::Manager(myxterm_vault::at_sign_in::Choice::Cancel),
                    _ => Reply::Answer(Answer::Cancel),
                }
            }
        };
        self.finish(reply, window, cx);
    }

    fn key_down(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let k = &ev.keystroke;
        if k.modifiers.platform || k.modifiers.control {
            return;
        }
        if self.active.is_none() && self.shows_hard_stop() {
            return self.stop_key_down(ev, window, cx);
        }
        let Some(a) = &self.active else { return };
        // Keys reach this only past the card's guard ([`Self::guard_key`]). No card has a single-key shortcut
        // (BUG-066: the S and O typed for the terminal trusted a host key), and a trust card has no default button.
        let trust = decides_trust(&a.card.ask);
        let on_button = (self.button_focus.iter())
            .chain(&self.code_focus)
            .chain([&self.printed_focus])
            .any(|h| h.is_focused(window));
        let n_fields = a.fields.len();
        match k.key.as_str() {
            // The body scrolls from the keyboard (BUG-180, Fable M4); Up / Down only where no field takes them.
            "pageup" | "pagedown" => self.scroll_card(k.key == "pagedown", true, cx),
            "up" | "down" if self.key_at(window, cx) != KeyAt::Field => {
                self.scroll_card(k.key == "down", false, cx)
            }
            // A focused button gets Enter and Space as its own click (on key up): nothing else may act on them.
            "enter" | "space" if on_button => return,
            "enter" if trust => {}
            "enter" => self.submit(Some(window), cx),
            "escape" => self.cancel(Some(window), cx),
            "tab" if !self.tab_stops(cx).is_empty() => {
                let stops = self.tab_stops(cx);
                let focused = stops.iter().position(|h| h.is_focused(window));
                let n = stops.len();
                let next = match (focused, k.modifiers.shift) {
                    (Some(i), false) => (i + 1) % n,
                    (Some(i), true) => (i + n - 1) % n,
                    // Into a trust card, the keyboard lands on its safe button (Cancel, "Type it instead") first.
                    (None, _) if trust => n - 1,
                    (None, _) => 0,
                };
                window.focus(&stops[next], cx);
                // A field the keyboard moves to is scrolled into view; the controls are pinned, always visible, but
                // on a card that scrolls as a whole.
                if next < n_fields {
                    self.scroll_field_into_view(next, cx);
                } else if let Some(row) = self.button_row {
                    self.card_scroll.handle.scroll_to_item(row);
                    cx.notify();
                }
            }
            _ => return,
        }
        cx.stop_propagation();
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// Rendering.

/// "target root@db:22" / "jump 1/2 ops@bastion:22": the hop a card is for, always shown.
fn hop_plate(hop: &HopLabel) -> gpui::Div {
    let (tag, col) = if hop.is_target() {
        ("TARGET".to_string(), color::ACCENT)
    } else {
        (
            format!("JUMP {}/{}", hop.index + 1, hop.count - 1),
            color::WARN,
        )
    };
    let addr = if hop.port == 22 {
        format!("{}@{}", hop.user, hop.host)
    } else {
        format!("{}@{}:{}", hop.user, hop.host, hop.port)
    };
    div()
        .flex()
        .items_center()
        .gap_1()
        .min_w_0()
        .child(
            div()
                .px_1()
                .flex_none()
                .bg(c(col))
                .text_color(c(color::ON_FILL))
                .font_weight(FontWeight::BOLD)
                .text_size(px(size::TAG))
                .child(tag),
        )
        .child(
            div()
                .min_w_0()
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .font_family(theme::MONO_FONT)
                .text_color(c(color::TEXT))
                .child(addr),
        )
}

fn step_text(hop: &HopLabel, step: &Step) -> String {
    let who = if hop.is_target() {
        format!("{}@{}", hop.user, hop.host)
    } else {
        tr!(
            "jump host {user}@{host} ({n}/{total})",
            user = hop.user,
            host = hop.host,
            n = hop.index + 1,
            total = hop.count - 1
        )
    };
    match step {
        Step::Connecting => tr!("Connecting to {who}…", who = who),
        Step::KeyExchange => tr!("Verifying the host key of {who}…", who = who),
        Step::Authenticating => tr!("Signing in to {who}…", who = who),
        Step::AgentSigning { fingerprint } => tr!(
            "Waiting for the SSH agent to sign with {fingerprint} (touch or confirm your key if it asks)…",
            fingerprint = fingerprint
        ),
        Step::Authenticated => tr!("Signed in to {who}.", who = who),
        Step::OpeningShell => tr!("Opening a shell…").into(),
    }
}

/// Label + monospace value, e.g. the fingerprint rows.
fn kv(at: usize, label: &'static str, value: String, col: u32) -> gpui::Div {
    div()
        .flex()
        .gap_2()
        .child(
            div()
                .w(px(92.0))
                .flex_none()
                .text_color(c(color::TEXT_TERTIARY))
                .child(label),
        )
        .child(
            div()
                .min_w_0()
                .font_family(theme::MONO_FONT)
                .text_color(c(col))
                .child(select_text("card", at, value)),
        )
}

/// An answerable card in three parts (BUG-180, Fable M2): the header (title, hop plate, PROD plate) pinned at the top,
/// the footer (remember row, buttons, hint, "typing was paused") pinned at the bottom, and between them the body, the
/// only part that scrolls, so a server can never scroll the identity or the real buttons out of sight. Each body
/// element is a direct child of the scrolled column, so a field can be scrolled into view.
struct CardParts {
    header: gpui::Div,
    body: Vec<gpui::AnyElement>,
    footer: Vec<gpui::AnyElement>,
    /// For each field of the card, in order: its index in `body`.
    field_rows: Vec<usize>,
    /// Header, body and footer scroll as one page. Only for a card whose words are all MyXterm's: in a low pane the
    /// buttons then come after the warning instead of leaving no room for it (BUG-267).
    one_page: bool,
}

impl CardParts {
    fn new(header: gpui::Div) -> CardParts {
        CardParts {
            header,
            body: Vec::new(),
            footer: Vec::new(),
            field_rows: Vec::new(),
            one_page: false,
        }
    }

    fn one_page(mut self) -> CardParts {
        self.one_page = true;
        self
    }

    /// Where the footer's first row is among the children of the scrolled page, if it scrolls.
    fn button_row(&self) -> Option<usize> {
        self.one_page.then(|| 1 + self.body.len())
    }

    fn body(mut self, el: impl IntoElement) -> CardParts {
        self.body.push(el.into_any_element());
        self
    }

    fn body_some(self, el: Option<impl IntoElement>) -> CardParts {
        match el {
            Some(el) => self.body(el),
            None => self,
        }
    }

    fn field(mut self, el: Option<gpui::AnyElement>) -> CardParts {
        if let Some(el) = el {
            self.field_rows.push(self.body.len());
            self.body.push(el);
        }
        self
    }

    fn footer(mut self, el: impl IntoElement) -> CardParts {
        self.footer.push(el.into_any_element());
        self
    }

    fn footer_some(self, el: Option<impl IntoElement>) -> CardParts {
        match el {
            Some(el) => self.footer(el),
            None => self,
        }
    }
}

/// Server-chosen text in its own closed frame, so no line of it can pass for MyXterm's words (BUG-180, Fable M1):
/// a full border with a heavier left edge, a background unlike the card's that covers every line (it still reads as
/// the server's when its label is scrolled away), and the fixed label on a tab attached to the frame's top edge.
/// Nothing of MyXterm's is drawn inside it: the app's own `notes` ("truncated", "shown while typing") sit on the label
/// row, outside the frame. The frame clips its text, so stacked marks can't paint over the label or the field
/// (Fable M3). Each block keeps the server's line breaks and wraps at the frame's width (BUG-160). For a screen reader
/// the frame is a group named by its label, the server text its description.
fn server_frame(
    key: impl Into<String>,
    blocks: Vec<String>,
    notes: Vec<gpui::AnyElement>,
) -> gpui::Stateful<gpui::Div> {
    framed(
        tr!(safety, "FROM THE SERVER · NOT VERIFIED"),
        key,
        blocks,
        notes,
    )
}

/// [`server_frame`] for words of another source, named by `label`.
fn framed(
    label: &'static str,
    key: impl Into<String>,
    blocks: Vec<String>,
    notes: Vec<gpui::AnyElement>,
) -> gpui::Stateful<gpui::Div> {
    let key: String = key.into();
    let blocks: Vec<String> = blocks.into_iter().filter(|b| !b.is_empty()).collect();
    let spoken = blocks.join("\n");
    let k_region = key.clone();
    let (k_label, k_text) = (format!("{key}-label"), format!("{key}-text"));
    div()
        .id(gpui::SharedString::from(format!("{key}-group")))
        .role(Role::Group)
        .aria_label(label)
        .aria_description(spoken)
        .w_full()
        .min_w_0()
        .flex()
        .flex_col()
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_end()
                .gap_x_2()
                .child(
                    div()
                        .flex_none()
                        .px_2()
                        .bg(c(color::SURFACE))
                        .border_1()
                        .border_b_0()
                        .border_color(c(color::SEPARATOR_STRONG))
                        .rounded_t(px(size::R_SM))
                        .text_size(px(size::TAG))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(c(color::TEXT_TERTIARY))
                        .child(label)
                        .debug_selector(move || k_label),
                )
                .children(notes),
        )
        .child(
            div()
                .w_full()
                .min_w_0()
                .p_2()
                .bg(c(color::SURFACE))
                .border_1()
                .border_l_4()
                .border_color(c(color::SEPARATOR_STRONG))
                .rounded_b(px(size::R_SM))
                .rounded_tr(px(size::R_SM))
                .overflow_hidden()
                .child(
                    div()
                        .w_full()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .font_family(theme::MONO_FONT)
                        .text_color(c(color::TEXT_SECONDARY))
                        .children(blocks.into_iter().enumerate().map(|(i, b)| {
                            let text = select_text(format!("server-{k_region}"), i, b);
                            div().w_full().min_w_0().child(text)
                        }))
                        .debug_selector(move || k_text),
                )
                .debug_selector(move || key),
        )
}

/// MyXterm's own words, on a server frame's label row (never inside it): the server sent more than the card keeps
/// ([`Unverified::truncated`]).
fn truncated_note() -> gpui::AnyElement {
    div()
        .debug_selector(|| "truncated-note".into())
        .text_size(px(size::TAG))
        .text_color(c(color::WARN))
        .child(tr!("… truncated: the server sent more text than is shown"))
        .into_any_element()
}

fn frame(prod: bool) -> gpui::Div {
    div()
        .w_full()
        .max_w(px(540.0))
        .p_3()
        .bg(c(color::RAISED))
        .border_1()
        .border_color(c(if prod {
            color::PROD_TEXT
        } else {
            color::SEPARATOR_STRONG
        }))
        .rounded(px(6.0))
        .shadow(theme::elevation(2))
        .flex()
        .flex_col()
        .gap_2()
        .text_size(px(size::UI_TEXT))
        .text_color(c(color::TEXT))
}

fn header(icon_name: &'static str, title: String, hop: Option<&HopLabel>, prod: bool) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .gap_2()
        .child(icon(icon_name, 14.0, color::TEXT_SECONDARY))
        .child(
            div()
                .flex_none()
                .font_weight(FontWeight::SEMIBOLD)
                .child(title),
        )
        .child(div().flex_1())
        .when(prod, |d| {
            d.child(
                div()
                    .flex_none()
                    .child(crate::workspace::env_plate("prod", true))
                    .debug_selector(|| "auth-card-prod".into()),
            )
        })
        .when_some(hop, |d, h| d.child(hop_plate(h)))
}

fn hint(text: String) -> gpui::Div {
    div()
        .text_size(px(size::CAPTION))
        .text_color(c(color::TEXT_TERTIARY))
        .child(text)
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// The card shows "Send code", ready to be pressed.
fn fills(o: &myxterm_sshterm::CodeOffer) -> bool {
    !o.target.is_empty() && o.available_at.is_none()
}

/// How many buttons a card shows (see [`AuthPane::buttons`]).
fn button_count(ask: &Ask) -> usize {
    match ask {
        Ask::Ssh(p) => match &p.kind {
            PromptKind::HostKey { .. } if authority::gap(ask).is_some_and(|g| !g.may_save()) => 2,
            PromptKind::HostKey { .. } | PromptKind::KeyPassphrase { .. } => 3,
            _ => 2,
        },
        Ask::SystemPassword { .. }
        | Ask::Sudo { .. }
        | Ask::ConfirmRelease { .. }
        | Ask::ConfirmProxyRelease { .. }
        | Ask::StartXServer { .. } => 2,
        Ask::Manager(m) => m.at.choices().len(),
    }
}

impl AuthPane {
    /// A card button's click handler: acts only if [`Self::click_allowed`] (no click in the card's first moment, no
    /// keyboard click whose key-down the guard held back).
    fn press(
        cx: &mut Context<Self>,
        f: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        cx.listener(move |p, ev: &ClickEvent, w, cx| {
            if p.click_allowed(ev, cx) {
                f(p, w, cx)
            } else if !matches!(ev, ClickEvent::Keyboard(_))
                && let Some(target) = p.focus_target(cx)
            {
                // A click held back must not leave the keyboard on that button: the next Enter would press it.
                w.focus(&target, cx);
            }
        })
    }

    /// The stored one-time code's button, and the saved password's when it wasn't sent by itself (OTP-001). In a row of
    /// their own, away from Sign in; the field keeps the keyboard, and the card's guard holds back early clicks (S2).
    fn code_row(&self, cx: &mut Context<Self>) -> Option<gpui::Div> {
        let o = self.active.as_ref()?.card.code.as_ref()?;
        let button = |id: &'static str, label: String, focus: &FocusHandle| {
            Workspace::button_kind(id, "key", label, crate::workspace::ButtonKind::Secondary)
                .h(px(26.0))
                .flex_shrink(1.0)
                .min_w_0()
                .max_w_full()
                .overflow_hidden()
                .track_focus(focus)
                .debug_selector(move || id.to_string())
        };
        let mut row = div().flex().flex_wrap().items_center().gap_2().pt_1();
        if fills(o) {
            row = row.child(
                button(
                    "code-fill",
                    tr!(safety, "Send code for {target}", target = o.target),
                    &self.code_focus[0],
                )
                .on_click(Self::press(cx, |p, w, cx| {
                    p.finish(Reply::FillCode(Pressed::by_a_person()), Some(w), cx)
                })),
            );
        } else if let Some(at) = o.available_at {
            row = row.child(
                hint(tr!(
                    "The code of this moment was used. Next stored code at {time}.",
                    time = crate::one_time_codes::clock_at(at)
                ))
                .debug_selector(|| "code-wait".into()),
            );
        }
        if let Some(label) = &o.saved {
            row = row.child(
                button(
                    "code-saved",
                    tr!(
                        safety,
                        "Send saved password \u{201c}{label}\u{201d}",
                        label = label
                    ),
                    &self.code_focus[1],
                )
                .on_click(Self::press(cx, |p, w, cx| {
                    p.finish(Reply::SendSaved, Some(w), cx)
                })),
            );
        }
        Some(row)
    }

    /// Another session's login for the same computer and account (issue #539): whose it is, and its button. The field
    /// keeps the keyboard; Enter signs in with what was typed.
    fn login_row(&self, cx: &mut Context<Self>) -> Option<gpui::Div> {
        let a = self.active.as_ref()?;
        let o = a.card.login.as_ref()?;
        let after = a.remember && a.card.remember.has_checkbox();
        Some(
            div()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .pt_1()
                .child(hint(crate::same_login::text(&o.label, &o.from)))
                .children(o.unproven.then(|| {
                    note_line(crate::credentials_view::unproven_text())
                        .debug_selector(|| "login-unproven".into())
                }))
                .children(after.then(|| {
                    hint(tr!(
                        "With \u{201c}Remember this password\u{201d} ticked, this session signs in with it from now on; nothing is stored twice."
                    ).into())
                }))
                .child(
                    div().flex().child(
                        Workspace::button_kind(
                            "login-use",
                            "key",
                            tr!(safety, "Use \u{201c}{label}\u{201d}", label = o.label),
                            crate::workspace::ButtonKind::Secondary,
                        )
                        .h(px(26.0))
                        .flex_shrink(1.0)
                        .min_w_0()
                        .max_w_full()
                        .overflow_hidden()
                        .track_focus(&self.code_focus[2])
                        .debug_selector(|| "login-use".into())
                        .on_click(Self::press(cx, |p, w, cx| {
                            let always = p.remember_offered()
                                && p.active.as_ref().is_some_and(|a| a.remember);
                            p.finish(Reply::UseOffered { always }, Some(w), cx)
                        })),
                    ),
                ),
        )
    }

    fn buttons(&self, cx: &mut Context<Self>) -> gpui::Div {
        let row = div().flex().flex_wrap().justify_end().gap_2().pt_1();
        let Some(a) = &self.active else { return row };
        let default = self.has_default(cx);
        // Each button is a Tab stop with its own focus handle, in the order drawn.
        let next = std::cell::Cell::new(0usize);
        let focus = &self.button_focus;
        let btn =
            |id: &'static str, icon_name: &'static str, label: &'static str, primary: bool| {
                let i = next.get();
                next.set(i + 1);
                Workspace::button(id, icon_name, label, primary)
                    .h(px(26.0))
                    .track_focus(&focus[i.min(focus.len() - 1)])
                    .debug_selector(move || id.to_string())
            };
        match &a.card.ask {
            Ask::Ssh(p) => match &p.kind {
                // No shortcut letters, and a primary (default-looking) button only while Enter is it: BUG-066, UI_SPEC §5.
                PromptKind::HostKey { authority, .. } => row
                    .children(authority.as_ref().is_none_or(|g| g.may_save()).then(|| {
                        btn("hk-save", "check", tr!(button, "Trust and save"), default)
                            .when(default, |b| {
                                b.aria_label(tr!("Trust and save, the default: Enter"))
                            })
                            .on_click(Self::press(cx, |p, w, cx| {
                                p.trust(Reply::TrustAndSave, w, cx)
                            }))
                    }))
                    .child(
                        btn("hk-once", "check", tr!(button, "Trust once"), false).on_click(
                            Self::press(cx, |p, w, cx| {
                                p.trust(Reply::Answer(Answer::AcceptHostKey), w, cx)
                            }),
                        ),
                    )
                    .child(
                        btn(
                            "hk-cancel",
                            "close",
                            tr!(button, ctx = "sign-in card", "Cancel"),
                            false,
                        )
                        .on_click(Self::press(cx, |p, w, cx| p.cancel(Some(w), cx))),
                    ),
                PromptKind::KeyPassphrase { .. } => row
                    .child(
                        btn("pp-ok", "key", tr!(button, "Unlock key"), true)
                            .on_click(Self::press(cx, |p, w, cx| p.submit(Some(w), cx))),
                    )
                    .child(
                        btn("pp-skip", "chevron-right", tr!(button, "Skip key"), false).on_click(
                            Self::press(cx, |p, w, cx| {
                                p.finish(Reply::Answer(Answer::SkipKey), Some(w), cx)
                            }),
                        ),
                    )
                    .child(
                        btn(
                            "pp-cancel",
                            "close",
                            tr!(button, ctx = "sign-in card", "Cancel"),
                            false,
                        )
                        .on_click(Self::press(cx, |p, w, cx| p.cancel(Some(w), cx))),
                    ),
                _ => row
                    .child(
                        btn(
                            "pw-ok",
                            "lock",
                            tr!(button, ctx = "sign-in card", "Sign in"),
                            true,
                        )
                        .on_click(Self::press(cx, |p, w, cx| p.submit(Some(w), cx))),
                    )
                    .child(
                        btn(
                            "pw-cancel",
                            "close",
                            tr!(button, ctx = "sign-in card", "Cancel"),
                            false,
                        )
                        .on_click(Self::press(cx, |p, w, cx| p.cancel(Some(w), cx))),
                    ),
            },
            Ask::SystemPassword { .. } => row
                .child(
                    btn(
                        "pw-ok",
                        "lock",
                        tr!(button, ctx = "sign-in card", "Sign in"),
                        true,
                    )
                    .on_click(Self::press(cx, |p, w, cx| p.submit(Some(w), cx))),
                )
                .child(
                    btn(
                        "pw-terminal",
                        "terminal",
                        tr!(button, "Type in terminal"),
                        false,
                    )
                    .on_click(Self::press(cx, |p, w, cx| p.cancel(Some(w), cx))),
                ),
            Ask::Sudo { .. } => row
                .child(
                    btn(
                        "sudo-ok",
                        "lock",
                        tr!(button, ctx = "sudo card", "Continue"),
                        true,
                    )
                    .on_click(Self::press(cx, |p, w, cx| p.submit(Some(w), cx))),
                )
                .child(
                    btn(
                        "sudo-cancel",
                        "close",
                        tr!(button, ctx = "sign-in card", "Cancel"),
                        false,
                    )
                    .on_click(Self::press(cx, |p, w, cx| p.cancel(Some(w), cx))),
                ),
            Ask::ConfirmRelease { .. } => row
                .child(
                    btn("cr-send", "key", tr!(button, "Send stored password"), true)
                        .on_click(Self::press(cx, |p, w, cx| p.submit(Some(w), cx))),
                )
                .child(
                    btn("cr-type", "close", tr!(button, "Type it instead"), false)
                        .on_click(Self::press(cx, |p, w, cx| p.cancel(Some(w), cx))),
                ),
            Ask::StartXServer { .. } => row
                .child(
                    btn(
                        "xs-start",
                        "check",
                        tr!(button, "Start the X server"),
                        false,
                    )
                    .on_click(Self::press(cx, |p, w, cx| p.submit(Some(w), cx))),
                )
                .child(
                    btn("xs-no", "close", tr!(button, "Don't start it"), false)
                        .on_click(Self::press(cx, |p, w, cx| p.cancel(Some(w), cx))),
                ),
            Ask::Manager(m) => self.manager_buttons(m, cx),
            Ask::ConfirmProxyRelease { .. } => row
                .child(
                    btn("cpr-send", "key", tr!(button, "Send to the proxy"), true)
                        .on_click(Self::press(cx, |p, w, cx| p.submit(Some(w), cx))),
                )
                .child(
                    btn(
                        "cpr-cancel",
                        "close",
                        tr!(button, ctx = "sign-in card", "Cancel"),
                        false,
                    )
                    .on_click(Self::press(cx, |p, w, cx| p.cancel(Some(w), cx))),
                ),
        }
    }

    fn card_view(&self, cx: &mut Context<Self>) -> Option<CardParts> {
        let a = self.active.as_ref()?;
        let prod = self.prod;
        let note = a.card.note.clone();
        let mut fields = a.fields.iter();
        let field_el = |fields: &mut std::slice::Iter<'_, Field>| -> Option<gpui::AnyElement> {
            fields.next().map(|f| match f {
                Field::Secret(e) => e.clone().into_any_element(),
                Field::Plain(e) => div()
                    .h(px(28.0))
                    .px_2()
                    .flex()
                    .items_center()
                    .rounded(px(size::R_MD))
                    .border_1()
                    .border_color(c(color::CONTROL_BORDER))
                    .bg(c(color::APP))
                    .child(e.clone())
                    .into_any_element(),
            })
        };
        let parts = match &a.card.ask {
            Ask::Ssh(p) => match &p.kind {
                PromptKind::HostKey {
                    authority: Some(gap),
                    ..
                } => self.authority_parts(p, gap, field_el(&mut fields), cx),
                PromptKind::HostKey {
                    algorithm,
                    fingerprint,
                    authority: None,
                } => CardParts::new(header("server", tr!(safety, "New host key").into(), Some(&p.hop), prod))
                    .body(said(tr!(
                        safety,
                        "First connection to {host}:{port} from this computer: its identity can't be checked yet. Compare the fingerprint with one from the host's owner before trusting it.",
                        host = p.hop.host,
                        port = p.hop.port
                    )))
                    .body(kv(30, tr!(ctx = "host key card", "Key type"), algorithm.clone(), color::TEXT))
                    .body(kv(31, tr!(ctx = "host key card", "Fingerprint"), fingerprint.clone(), color::TEXT))
                    .body_some((self.key_pressed && self.may_default_untouched(cx)).then(|| {
                        note_line(tr!(safety, "Enter doesn't trust this key: another key was pressed in this pane while it was connecting."))
                            .debug_selector(|| "auth-key-pressed".into())
                    }))
                    .footer(self.buttons(cx))
                    .footer(hint(if self.has_default(cx) { tr!(
                        safety,
                        "Enter: Trust and save, which adds the key to known_hosts. Trust once is for this connection only · Esc: cancel"
                    ).into() } else { tr!(
                        safety,
                        "{prod}No default: click a button, or Tab to one and press Enter. Trust and save adds the key to known_hosts; Trust once is for this connection only · Esc: cancel",
                        prod = if prod { "PROD. " } else { "" } // l10n: not-ui the PROD word stays English
                    ) })),
                PromptKind::Password => CardParts::new(header("lock", tr!(ctx = "sign-in card title", "Password").into(), Some(&p.hop), prod))
                    .body(said(
                        if p.hop.is_target() {
                            tr!("Password for {user}@{host}.", user = p.hop.user, host = p.hop.host)
                        } else {
                            tr!(
                                "Password for {user}@{host} (a jump host, not the target).",
                                user = p.hop.user,
                                host = p.hop.host
                            )
                        },
                    ))
                    .body_some(note.map(|n| note_line(&n)))
                    .field(field_el(&mut fields))
                    .footer_some(self.remember_row(cx))
                    .footer_some(self.login_row(cx))
                    .footer(self.buttons(cx))
                    .footer(hint(if self.remember_offered() {
                        tr!("Enter: sign in · Tab: the checkbox, Space ticks it · Esc: cancel this connection").into()
                    } else {
                        tr!("Enter: sign in · Esc: cancel this connection").into()
                    })),
                PromptKind::KeyPassphrase { path, fingerprint } => CardParts::new(header("key", tr!(ctx = "sign-in card title", "Key passphrase").into(), Some(&p.hop), prod))
                    .body(said(tr!(
                        "Unlock {key} to sign in. The passphrase never leaves this computer.",
                        key = format!(
                            "{}{}",
                            path.display(),
                            fingerprint
                                .as_ref()
                                .map(|f| format!(" ({f})"))
                                .unwrap_or_default()
                        )
                    )))
                    .body_some(note.map(|n| note_line(&n)))
                    .field(field_el(&mut fields))
                    .footer(self.buttons(cx))
                    .footer(hint(
                        tr!("Enter: unlock (on an empty field: skip this key) · Esc: cancel").into(),
                    )),
                PromptKind::KeyboardInteractive {
                    name,
                    instructions,
                    prompts,
                } => {
                    let mut parts = CardParts::new(header("lock", tr!("Sign-in question").into(), Some(&p.hop), prod))
                        .body(said(trn!(
                            n = prompts.len(),
                            one = "The server asks {n} question (keyboard-interactive). The text below is the server's own; check it before answering.",
                            other = "The server asks {n} questions (keyboard-interactive). The text below is the server's own; check it before answering."
                        )))
                        .body_some(note.map(|n| note_line(&n)));
                    if !name.as_str().is_empty() || !instructions.as_str().is_empty() {
                        parts = parts.body(server_frame(
                            "kbd-instructions",
                            vec![name.as_str().to_string(), instructions.as_str().to_string()],
                            (name.truncated() || instructions.truncated()).then(truncated_note).into_iter().collect(),
                        ));
                    }
                    // Each question in its own server frame (every line of it, wrapped at the card's width: BUG-160,
                    // #359), MyXterm's notes on the frame's label row, then its field (BUG-180, Fable M1).
                    for (i, q) in prompts.iter().enumerate() {
                        let notes = q
                            .echo
                            .then(|| {
                                div()
                                    .text_size(px(size::TAG))
                                    .text_color(c(color::WARN))
                                    .child(tr!("shown while typing (server's choice)"))
                                    .into_any_element()
                            })
                            .into_iter()
                            .chain(q.text.truncated().then(truncated_note))
                            .collect();
                        parts = parts
                            .body(server_frame(
                                format!("kbd-prompt-{i}"),
                                vec![q.text.as_str().to_string()],
                                notes,
                            ))
                            .field(field_el(&mut fields).map(|f| {
                                div()
                                    .w_full()
                                    .child(f)
                                    .debug_selector(move || format!("kbd-field-{i}"))
                                    .into_any_element()
                            }));
                    }
                    parts
                        .footer_some(self.code_row(cx))
                        .footer_some(self.remember_row(cx))
                        .footer_some(self.login_row(cx))
                        .footer(self.buttons(cx))
                        .footer(hint(
                            tr!("Enter: send · Tab: next field · Esc: cancel this connection").into(),
                        ))
                }
            },
            Ask::SystemPassword { hop } => CardParts::new(header("lock", tr!(ctx = "sign-in card title", "Password").into(), Some(hop), prod))
                .body(said(tr!(
                    "Password for {user}@{host} (system OpenSSH asks for it).",
                    user = hop.user,
                    host = hop.host
                )))
                .body_some(note.map(|n| note_line(&n)))
                .field(field_el(&mut fields))
                .footer_some(self.remember_row(cx))
                .footer_some(self.login_row(cx))
                .footer(self.buttons(cx))
                .footer(hint(if self.remember_offered() {
                    tr!("Enter: sign in · Tab: the checkbox, Space ticks it · Esc: type it in the terminal instead").into()
                } else {
                    tr!("Enter: sign in · Esc: type it in the terminal instead").into()
                })),
            Ask::Sudo { hop, question } => {
                let other = question.whose.as_ref().is_some_and(|w| *w != hop.user);
                let text = sudo_text(hop, question);
                let col = if other { color::WARN } else { color::TEXT_SECONDARY };
                CardParts::new(header("lock", tr!(safety, "Files as root: sudo").into(), Some(hop), prod))
                    .body(div().text_color(c(col)).child(text))
                    .body_some(question.wrong.then(|| {
                        note_line(tr!(safety, "sudo didn't take the last answer."))
                    }))
                    .body_some((!question.said.is_empty()).then(|| {
                        server_frame("sudo-said", question.said.clone(), Vec::new())
                    }))
                    .field(field_el(&mut fields))
                    .footer(self.buttons(cx))
                    .footer(hint(
                        tr!("Enter: send to sudo · Esc: cancel. It is not saved, and it isn't typed into the terminal.").into(),
                    ))
            }
            Ask::ConfirmRelease { hop, credential, unproven, becomes_own } => CardParts::new(header("key", tr!(safety, "Send stored password?").into(), Some(hop), prod))
                .body(said(tr!(
                    safety,
                    "\"{credential}\" is sent only when you agree. Send it to {user}@{host}:{port}?",
                    credential = credential,
                    user = hop.user,
                    host = hop.host,
                    port = hop.port
                )))
                .body_some(becomes_own.then(|| {
                    note_line(&crate::same_login::becomes_own_text(credential))
                        .debug_selector(|| "cr-becomes-own".into())
                }))
                .body_some(unproven.then(|| note_line(crate::credentials_view::unproven_text())))
                .body_some(note.map(|n| note_line(&n)))
                .footer(self.buttons(cx))
                .footer(hint(
                    tr!(safety, "No default: click Send, or Tab to it and press Enter · Esc: type the password instead")
                        .into(),
                )),
            Ask::StartXServer { hop, full } => CardParts::new(header("info", tr!(safety, "Start MyXterm's X server?").into(), Some(hop), prod))
                .body(div().text_color(c(color::TEXT_SECONDARY)).child(if *full {
                    tr!(
                        safety,
                        "A program on {host} wants to open a window on this computer. For it, MyXterm's own X server (experimental) would start in Full mode.",
                        host = hop.host
                    )
                } else {
                    tr!(
                        safety,
                        "A program on {host} wants to open a window on this computer. For it, MyXterm's own X server (experimental) would start in Limited mode.",
                        host = hop.host
                    )
                }))
                .body(note_line(crate::own_x::warning()))
                .footer(self.buttons(cx))
                .footer(hint(
                    tr!(safety, "No default: click Start, or Tab to it and press Enter · Esc: don't start it")
                        .into(),
                ))
                .one_page(),
            Ask::Manager(m) => self.manager_parts(m, field_el(&mut fields), cx),
            Ask::ConfirmProxyRelease {
                proxy,
                user,
                credential,
            } => CardParts::new(header("key", tr!(safety, "Sign in to the proxy?").into(), None, prod))
                .body(said(tr!(
                    safety,
                    "\"{credential}\" asks for confirmation before each use. Send it as {user} to the {proxy} proxy?",
                    credential = credential,
                    user = user,
                    proxy = proxy
                )))
                .body(
                    div()
                        .text_color(c(color::WARN))
                        .child(tr!(safety, "Proxy sign-in is not encrypted: anyone on the path to the proxy can read it.")),
                )
                .footer(self.buttons(cx))
                .footer(hint(
                    tr!(safety, "No default: click Send, or Tab to it and press Enter · Esc: cancel this connection")
                        .into(),
                )),
        };
        Some(
            parts.footer_some(
                a.guard
                    .paused
                    .then(|| note_line_at(40, paused_text(&a.card.ask)).into_any_element()),
            ),
        )
    }

    /// An answerable card ([`CardParts`]) in its frame: the header pinned at the top, the footer at the bottom, only
    /// the body between them scrolls (BUG-180, Fable M2). The frame is never taller than the pane.
    /// A card of MyXterm's own words alone scrolls as a whole ([`CardParts::one_page`]).
    fn pinned_card(&self, mut parts: CardParts, prod: bool, alert: bool) -> gpui::Div {
        let (mut header, mut footer) = (Some(parts.header), parts.footer);
        if parts.one_page {
            let top = header.take().map(|h| {
                h.flex_none()
                    .flex_wrap()
                    .debug_selector(|| "auth-card-header".into())
                    .into_any_element()
            });
            parts.body = top.into_iter().chain(parts.body).collect();
            parts.body.append(&mut footer);
        }
        let page = div()
            .id("auth-card-scroll")
            .size_full()
            .overflow_y_scroll()
            // Room for the scroll bar, drawn over the body's right edge.
            .pr(px(10.0))
            .flex()
            .flex_col()
            .gap_2()
            .children(parts.body);
        frame(prod)
            .when(alert && !prod, |d| d.border_color(c(color::ERROR)))
            .min_h_0()
            .debug_selector(|| "auth-card-frame".into())
            .children(header.map(|h| h.flex_none().debug_selector(|| "auth-card-header".into())))
            .child(self.card_scroll.wrap_in(div().w_full().min_h_0(), page))
            .when(!footer.is_empty(), |d| {
                d.child(
                    div()
                        .flex_none()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .children(footer)
                        .debug_selector(|| "auth-card-footer".into()),
                )
            })
    }

    /// Scrolls the card's body by a page or by a line (BUG-180, Fable M4: a keyboard-only user can read a long
    /// server menu).
    fn scroll_card(&self, down: bool, page: bool, cx: &mut Context<Self>) {
        let h = &self.card_scroll.handle;
        let step = if page {
            (h.bounds().size.height - px(24.0)).max(px(24.0))
        } else {
            px(24.0)
        };
        let max = h.max_offset().y;
        let offset = h.offset();
        let y = if down {
            offset.y - step
        } else {
            offset.y + step
        };
        h.set_offset(gpui::point(offset.x, y.clamp(-max, px(0.0))));
        cx.notify();
    }

    /// Scrolls field `i` of the card into view (the least needed) on the next frame: focus never sits in a field
    /// the user can't see (BUG-180, Fable M4; WCAG 2.2 focus not obscured).
    fn scroll_field_into_view(&mut self, i: usize, cx: &mut Context<Self>) {
        match self.field_rows.get(i) {
            Some(&row) => self.card_scroll.handle.scroll_to_item(row),
            // Not drawn yet (a new card): done at its first frame.
            None => self.scroll_field = Some(i),
        }
        cx.notify();
    }

    fn progress_view(&self) -> Option<gpui::Div> {
        if self.active.is_some() || self.connected.is_some() || self.failure.is_some() {
            return None;
        }
        let (hop, step) = self.step.as_ref()?;
        Some(
            div()
                .px_3()
                .py_1()
                .flex()
                .items_center()
                .gap_2()
                .bg(c(color::RAISED))
                .border_1()
                .border_color(c(color::BORDER))
                .rounded(px(6.0))
                .text_size(px(size::UI_SECONDARY))
                .text_color(c(color::TEXT_SECONDARY))
                .child(icon("lock", 12.0, color::TEXT_TERTIARY))
                .child(step_text(hop, step)),
        )
    }

    fn other_failure_view(&self, cx: &mut Context<Self>) -> Option<gpui::Div> {
        let Some(Failure::Other { message, kind, .. }) = &self.failure else {
            return None;
        };
        if *kind == myxterm_ssh::ErrorKind::Cancelled {
            return None;
        }
        let attempt = self.timeline.as_ref().and_then(|t| t.snapshot());
        // SSH-002: which hop and step, in plain words; the kind of error where no step is known.
        let title = attempt
            .as_ref()
            .and_then(crate::conn_details::headline)
            .unwrap_or_else(|| tr!("Couldn't connect ({category})", category = kind.as_str()));
        // The Tunnels page draws the card in its own list and has no pane to show the steps of.
        let details = attempt.is_some() && !self.inline;
        Some(
            frame(self.prod)
                .border_color(c(color::WARN))
                .child(header("status-error", title, None, self.prod))
                .child(
                    div()
                        .font_family(theme::MONO_FONT)
                        .text_color(c(color::TEXT_SECONDARY))
                        .child(select_text("card", 10, message.clone())),
                )
                // A wrong address, port or user name is a likely cause (usability review 2026-12-25, finding 8).
                .when(self.saved || details, |d| {
                    let button = |id: &'static str, label: &'static str| {
                        Workspace::button_kind(
                            id,
                            "",
                            label,
                            crate::workspace::ButtonKind::Secondary,
                        )
                        .h(px(26.0))
                        .debug_selector(move || id.into())
                    };
                    d.child(
                        div()
                            .flex()
                            .flex_wrap()
                            .justify_end()
                            .gap_2()
                            .when(details, |d| {
                                d.child(
                                    button("failure-details", tr!(ctx = "failure card", "Details"))
                                        .on_click(
                                            cx.listener(|_, _, _, cx| cx.emit(AuthEvent::Details)),
                                        ),
                                )
                            })
                            .when(self.saved, |d| {
                                d.child(
                                    button(
                                        "failure-edit",
                                        tr!(ctx = "failure card", "Edit session…"),
                                    )
                                    .on_click(
                                        cx.listener(|_, _, _, cx| cx.emit(AuthEvent::EditSession)),
                                    ),
                                )
                            }),
                    )
                })
                .child(hint(tr!("Enter: close this tab").into())),
        )
    }

    fn banner_view(&self) -> Option<gpui::Div> {
        if self.connected.is_some() {
            return None;
        }
        let b = self.banner.as_ref()?;
        Some(
            div()
                .w_full()
                .max_w(px(540.0))
                .max_h(px(180.0))
                .flex_none()
                .overflow_hidden()
                .child(server_frame(
                    "auth-banner",
                    vec![b.as_str().trim_end_matches('\n').to_string()],
                    b.truncated().then(truncated_note).into_iter().collect(),
                )),
        )
    }
}

impl AuthPane {
    /// "Remember this password" under the field: a real checkbox (DES-007 §5.7, as in the session editor and the RDP
    /// card), unticked until the user ticks it; or the reason it isn't offered for this hop.
    fn remember_row(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let a = self.active.as_ref()?;
        let (text, after) = match &a.card.remember {
            RememberOffer::None => return None,
            RememberOffer::Unavailable(why) => return Some(hint(why.clone()).into_any_element()),
            RememberOffer::Offered { label, store } => (
                tr!(
                    "Remember this password in the {store} as \u{201c}{label}\u{201d} (stored only after a successful sign-in)",
                    store = store,
                    label = label
                ),
                None,
            ),
            // The same credential gets the new secret (no second one); say who else uses it.
            RememberOffer::Update { label, store, .. } => (
                tr!(
                    "Update the saved password \u{201c}{label}\u{201d} in the {store} (only after a successful sign-in)",
                    label = label,
                    store = store
                ),
                Some(
                    match (a.shared > 1).then(|| {
                        trn!(
                            n = a.shared,
                            one = "used by {n} session",
                            other = "used by {n} sessions"
                        )
                    }) {
                        Some(uses) => tr!(
                            "It is {uses}: all of them sign in with the new password. If the sign-in fails, nothing is changed.",
                            uses = uses
                        ),
                        None => tr!("If the sign-in fails, nothing is changed.").to_string(),
                    },
                ),
            ),
        };
        {
            {
                let on = a.remember;
                let prod = self.prod;
                Some(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(
                            crate::workspace::focusable_flat(div().id("auth-remember"))
                                .debug_selector(|| "auth-remember".into())
                                .track_focus(&self.remember_focus)
                                .role(Role::CheckBox)
                                .aria_label(text.clone())
                                .aria_toggled(if on { Toggled::True } else { Toggled::False })
                                .flex()
                                .items_center()
                                .gap_2()
                                .min_h(px(24.0))
                                .px_1()
                                .rounded(px(size::R_SM))
                                .cursor_pointer()
                                .on_click(cx.listener(|this, ev: &ClickEvent, _, cx| {
                                    // Enter belongs to the card (it signs in); Space and clicks toggle.
                                    if let ClickEvent::Keyboard(k) = ev
                                        && k.button == KeyboardButton::Enter
                                    {
                                        return;
                                    }
                                    if this.click_allowed(ev, cx) {
                                        this.toggle_remember(cx);
                                    }
                                }))
                                .child(check_mark(on))
                                .child(
                                    div()
                                        .min_w_0()
                                        .text_size(px(size::UI_SECONDARY))
                                        .text_color(c(color::TEXT))
                                        .child(text),
                                ),
                        )
                        .when(on, |d| {
                            d.child(hint(match &after {
                                Some(t) => t.clone(),
                                None if prod => tr!(safety, "PROD: the password is kept for this host only and never sent to another one.").into(),
                                None => tr!("Kept for this host only, never in the sessions file. If the sign-in fails, nothing is stored.").into(),
                            }))
                        })
                        .when(!on && after.is_some(), |d| {
                            d.child(hint(
                                tr!("Unticked: the typed password is used for this sign-in only; the saved one stays as it is.")
                                    .into(),
                            ))
                        })
                        .into_any_element(),
                )
            }
        }
    }
}

/// `text` with `part` in the terminal font: characters to copy by eye (`I`, `l`, `1`) look alike in the UI font.
pub(crate) fn mono_part(text: String, part: &str) -> gpui::StyledText {
    let range = text
        .find(part)
        .filter(|_| !part.is_empty())
        .map(|at| at..at + part.len());
    // The highlight also gives the range a run of its own; the font override applies to whole runs only.
    let bold = gpui::HighlightStyle {
        font_weight: Some(FontWeight::SEMIBOLD),
        ..Default::default()
    };
    gpui::StyledText::new(text)
        .with_highlights(range.clone().map(|r| (r, bold)))
        .with_font_family_overrides(range.map(|r| (r, theme::MONO_FONT.into())))
}

/// The box of a card's checkbox.
pub(crate) fn check_mark(on: bool) -> gpui::Div {
    div()
        .size(px(16.0))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(size::R_SM))
        .when(!on, |d| {
            d.bg(c(color::APP))
                .border_1()
                .border_color(c(color::CONTROL_BORDER))
        })
        .when(on, |d| {
            d.bg(c(color::ACCENT_FILL))
                .child(icon("check", 12.0, color::ON_ACCENT))
        })
}

/// The line a card shows once its guard held a key back (BUG-066).
fn paused_text(ask: &Ask) -> &'static str {
    match ask {
        Ask::Ssh(p) if matches!(p.kind, PromptKind::HostKey { .. }) => {
            tr!(
                safety,
                "Typing was paused while this host key is unconfirmed: nothing typed was sent."
            )
        }
        _ if decides_trust(ask) => {
            tr!(
                safety,
                "Typing was paused while this question is open: nothing typed was sent."
            )
        }
        _ => tr!(
            safety,
            "Typing was paused for a moment when this card appeared: nothing typed was sent."
        ),
    }
}

fn note_line(n: &str) -> gpui::Div {
    note_line_at(20, n)
}

fn note_line_at(at: usize, n: &str) -> gpui::Div {
    div()
        .flex()
        .gap_1()
        .items_start()
        .text_size(px(size::UI_SECONDARY))
        .text_color(c(color::WARN))
        .child(div().flex_none().child(icon("info", 12.0, color::WARN)))
        // A long note wraps inside the card (a flex item is as wide as its text unless it may shrink).
        .child(
            div()
                .debug_selector(|| "auth-note-text".into())
                .flex_1()
                .min_w_0()
                .child(select_text("card", at, n.to_string())),
        )
}

/// What a card says, in one or two sentences.
fn said(text: impl Into<gpui::SharedString>) -> gpui::Div {
    div()
        .text_color(c(color::TEXT_SECONDARY))
        .child(select_text("card", 10, text))
}

impl Render for AuthPane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.card_left) && self.keyboard_here(window) {
            let to = self
                .focus_target(cx)
                .unwrap_or_else(|| self.terminal_focus.clone());
            cx.defer_in(window, move |_, window, cx| window.focus(&to, cx));
        }
        let stopped = self.active.is_none() && self.shows_hard_stop();
        if stopped {
            self.stop_drawn(window, cx);
        } else {
            self.card_drawn(window, cx);
        }
        let (parts, prod) = match self.card_view(cx) {
            None if stopped => match self.stop_parts(cx) {
                Some((p, prod)) => (Some(p), prod),
                None => (None, self.prod),
            },
            p => (p, self.prod),
        };
        if let Some(p) = &parts {
            self.field_rows = p.field_rows.clone();
            self.button_row = p.button_row();
            if let Some(i) = self.scroll_field.take()
                && let Some(&row) = self.field_rows.get(i)
            {
                self.card_scroll.handle.scroll_to_item(row);
            }
        }
        let progress = self.progress_view();
        // With a card up, the banner is part of the card's scrolled body (it never squeezes the card's header or
        // buttons out of a short pane, Fable S5); otherwise it shows under the progress line or the failure.
        let parts = parts.map(|p| match self.banner_view() {
            // Server text never sits inside the card that decides about a host key.
            // Nor inside one that scrolls as a whole: it could push the buttons away.
            Some(b) if !stopped && !p.one_page => p.body(b),
            _ => p,
        });
        let card = match parts {
            Some(p) => Some(self.pinned_card(p, prod, stopped)),
            None => self.other_failure_view(cx).map(|card| {
                let page = div()
                    .id("auth-card-scroll")
                    .size_full()
                    .overflow_y_scroll()
                    .child(card);
                div()
                    .w_full()
                    .max_w(px(540.0))
                    .min_h_0()
                    .child(self.card_scroll.wrap_in(div().w_full().min_h_0(), page))
            }),
        };
        let banner = if self.active.is_none() && (card.is_some() || progress.is_some()) {
            self.banner_view()
        } else {
            None
        };
        let pane = div()
            .id("auth-pane")
            // Drawn over the terminal: no pointer event on the card, its progress line or banner reaches the grid
            // (selection) or the program underneath (mouse reports). Nothing is drawn, nothing is blocked.
            .occlude()
            .debug_selector(|| "auth-pane".into());
        let pane = if self.inline {
            pane.relative().w_full().pt(px(6.0)).max_h(px(MAX_INLINE))
        } else {
            pane.absolute()
                .top_0()
                .pt(px(10.0))
                .left(px(12.0))
                .right(px(12.0))
                // Never taller than the pane (BUG-160): the card shrinks into what is left, its body scrolls; its
                // header and buttons stay (BUG-180).
                .max_h(gpui::relative(1.0))
        };
        pane.flex()
            .flex_col()
            .items_center()
            .gap_2()
            .when_some(progress, |d, p| d.child(p.flex_none()))
            .when_some(card, |d, card| {
                d.child(
                    div()
                        .w_full()
                        .min_h_0()
                        .flex()
                        .flex_col()
                        .items_center()
                        .debug_selector(|| "auth-card".into())
                        .track_focus(&self.focus)
                        .key_context("AuthCard")
                        // Before any field or button of the card: the type-ahead guard (BUG-066).
                        .capture_key_down(cx.listener(Self::guard_key))
                        .capture_any_mouse_down(cx.listener(Self::pressed))
                        // Before the button under it acts.
                        .capture_any_mouse_up(cx.listener(|p, _, _, cx| p.let_go(cx)))
                        .on_mouse_up_out(MouseButton::Left, cx.listener(|p, _, _, cx| p.let_go(cx)))
                        // Its menu is under the pointer then.
                        .on_mouse_up_out(
                            MouseButton::Right,
                            cx.listener(|p, _, _, cx| p.let_go(cx)),
                        )
                        .on_key_down(cx.listener(Self::key_down))
                        // Clicks on a card never reach the terminal (no selection, no focus change underneath).
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                        .child(card),
                )
            })
            .when_some(banner, |d, b| d.child(b))
    }
}

#[cfg(test)]
mod tests {
    /// RC1 S7.04: every button of every card is a Tab stop, and Enter / Space on a focused button are left to that
    /// button (nothing else acts on them). `button_count` must match what `buttons` draws.
    #[test]
    fn every_card_button_is_a_tab_stop_and_enter_on_it_presses_only_it() {
        let src = include_str!("auth_card.rs");
        let code = src.split("#[cfg(test)]\nmod tests").next().unwrap_or(src);
        let buttons = code
            .split("fn buttons(&self")
            .nth(1)
            .and_then(|b| b.split("\n    fn ").next())
            .expect("fn buttons");
        // Host key 3, passphrase 3, password 2, system password 2, sudo 2, confirm release 2, proxy release 2,
        // X server 2.
        // (`btn(` then the id on the next line: the labels are `tr!` calls, so rustfmt breaks the call.)
        assert_eq!(
            buttons.matches("btn(").count(),
            3 + 3 + 2 + 2 + 2 + 2 + 2 + 2
        );
        assert!(buttons.contains(".track_focus(&focus["));
        assert!(code.contains("v.extend(\n            self.button_focus"));
        assert!(code.contains("\"enter\" | \"space\" if on_button => return,"));
        // PROD host key: Enter on the card itself trusts nothing (no default button, UI_SPEC §5).
        assert!(code.contains("PromptKind::HostKey { .. } => return,"));
    }

    /// VAULT_R1 §5: the card's checkbox starts unticked (PROD included) and only a password or keyboard-interactive
    /// answer can carry "remember"; a passphrase or host key never does.
    #[test]
    fn remember_starts_unticked_and_only_password_answers_carry_it() {
        const { assert!(!myxterm_vault::remember::DEFAULT_TICKED) };
        let src = include_str!("auth_card.rs");
        let code = src.split("#[cfg(test)]").next().unwrap_or(src);
        assert!(code.contains(".unwrap_or(myxterm_vault::remember::DEFAULT_TICKED)"));
        assert!(code.contains("let remember = self.choices.start(card_hop(&card));"));
        // "Update the saved password" starts as the broker says (ticked except on PROD), or as the user left it.
        assert!(code.contains("self.choices.start_update(card_hop(&card), *ticked, n)"));
        assert_eq!(
            code.matches("answer(Answer::").count(),
            3,
            "password (built-in and system OpenSSH) + kbd only"
        );
        assert!(code.contains("Some(f) => answer(Answer::Secret(f.take(cx))),"));
        assert!(code.contains("answer(Answer::Responses(answers))"));
        // The checkbox is real: a Tab stop exposed as a checkbox with its state.
        assert!(code.contains(".role(Role::CheckBox)") && code.contains(".aria_toggled("));
    }

    fn hop(host: &str) -> myxterm_ssh::HopLabel {
        myxterm_ssh::HopLabel {
            index: 0,
            count: 1,
            host: host.into(),
            port: 22,
            user: "ops".into(),
        }
    }

    /// BUG-020 (RC1 S6.03): tick Remember, mistype, the card comes again for the same hop: it is still ticked, so
    /// the right password is remembered. A first card, another hop and "no hop" start unticked.
    #[test]
    fn a_card_that_comes_again_after_a_refused_password_keeps_the_tick() {
        let mut c = super::RememberChoices::default();
        let db = hop("db1.lab.example");
        assert!(!c.start(Some(&db)), "never ticked by default");
        c.record(Some(&db), true);
        assert!(c.start(Some(&db)), "the retry card keeps the user's tick");
        assert!(
            !c.start(Some(&hop("jump.lab.example"))),
            "another hop starts unticked"
        );
        assert!(!c.start(None));
        c.record(Some(&db), false);
        assert!(!c.start(Some(&db)), "unticking is kept too");
    }

    /// BUG-237: the new password would go to every session that uses it, so that takes the user's own tick.
    #[test]
    fn a_shared_password_is_updated_only_with_the_users_tick() {
        let mut c = super::RememberChoices::default();
        let db = hop("db1.lab.example");
        for (sessions, ticked) in [(0, true), (1, true), (2, false), (9, false)] {
            assert_eq!(c.start_update(Some(&db), true, sessions), ticked);
            assert!(!c.start_update(Some(&db), false, sessions), "PROD");
        }
        c.record(Some(&db), true);
        assert!(c.start_update(Some(&db), true, 9), "as the user left it");
    }

    use super::{KeyAt, KeyGuard, TYPE_AHEAD_GRACE};
    use std::time::{Duration, Instant};

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    /// BUG-066: in the card's first half second no key passes, Esc included, on any card.
    #[test]
    fn no_key_passes_in_a_cards_first_half_second() {
        let t0 = Instant::now();
        for trust in [true, false] {
            let mut g = KeyGuard::new(t0);
            for (i, key) in ["s", "o", "enter", "tab", "space", "escape", "a"]
                .into_iter()
                .enumerate()
            {
                let at = t0 + ms(10 * i as u64);
                assert!(!g.key(at, key, false, trust, KeyAt::Control), "{key}");
            }
            assert!(g.paused, "the card says typing was paused");
            assert!(!g.click(t0 + ms(100), true));
            assert!(
                !g.click(t0 + ms(100), false),
                "no click in the first moment"
            );
            assert!(g.click(t0 + TYPE_AHEAD_GRACE, false));
        }
    }

    /// BUG-066: on a trust card no printable key ever passes, however long after it appeared, and Enter on the card
    /// itself (no button focused) is no default either.
    #[test]
    fn a_trust_card_takes_no_letter_and_has_no_default() {
        let t0 = Instant::now();
        let mut g = KeyGuard::new(t0);
        let mut t = t0 + ms(5_000);
        for key in ["s", "o", "y", "1", "enter", "space"] {
            assert!(!g.key(t, key, false, true, KeyAt::Card), "{key}");
            t += ms(2_000);
        }
        assert!(g.key(t, "escape", false, true, KeyAt::Card), "Esc cancels");
    }

    /// BUG-066: the Tab that reaches a trust card's button and the Enter that presses it each need half a second
    /// without typing before them; auto-repeat never presses it; a keyboard click acts once per passed key-down.
    #[test]
    fn a_trust_decision_key_needs_a_pause_in_typing() {
        let t0 = Instant::now();
        let mut g = KeyGuard::new(t0);
        // "ls<Tab><Enter>" typed on, the card up for a while already.
        let t = t0 + ms(3_000);
        assert!(!g.key(t, "l", false, true, KeyAt::Card));
        assert!(!g.key(t + ms(80), "s", false, true, KeyAt::Card));
        assert!(!g.key(t + ms(160), "tab", false, true, KeyAt::Card));
        assert!(!g.key(t + ms(240), "enter", false, true, KeyAt::Control));
        assert!(!g.click(t + ms(300), true));
        // A pause, then Tab: it passes. Enter at once after it does not (typing again), Enter after a pause does.
        let t = t + ms(900);
        assert!(g.key(t, "tab", false, true, KeyAt::Card));
        assert!(!g.key(t + ms(100), "enter", false, true, KeyAt::Control));
        assert!(!g.click(t + ms(150), true));
        let t = t + ms(700);
        assert!(g.key(t, "enter", false, true, KeyAt::Control));
        assert!(g.click(t + ms(50), true), "its click acts");
        assert!(!g.click(t + ms(60), true), "once");
        // Held down: the repeats never press it.
        let t = t + ms(2_000);
        assert!(!g.key(t, "enter", true, true, KeyAt::Control));
        assert!(!g.click(t, true));
    }

    /// BUG-066: keys the terminal dropped under the card count as typing.
    #[test]
    fn typing_dropped_by_the_terminal_counts_for_the_card() {
        let t0 = Instant::now();
        let mut g = KeyGuard::new(t0);
        let t = t0 + ms(2_000);
        g.typed_elsewhere(t);
        assert!(g.paused);
        assert!(!g.key(t + ms(100), "tab", false, true, KeyAt::Card));
    }

    /// A field card is for typing: after its first half second every key reaches its field or buttons as before
    /// (only auto-repeated Enter / Tab / Space / Esc are held back).
    #[test]
    fn a_field_card_types_normally_after_its_first_moment() {
        let t0 = Instant::now();
        let mut g = KeyGuard::new(t0);
        let t = t0 + TYPE_AHEAD_GRACE;
        for (i, key) in ["p", "w", "space", "tab", "enter"].into_iter().enumerate() {
            assert!(
                g.key(t + ms(i as u64), key, false, false, KeyAt::Field),
                "{key}"
            );
        }
        assert!(
            g.key(t + ms(10), "a", true, false, KeyAt::Field),
            "held letter"
        );
        assert!(!g.key(t + ms(20), "enter", true, false, KeyAt::Field));
        assert!(g.key(t + ms(30), "enter", false, false, KeyAt::Control));
        assert!(g.click(t + ms(40), true));
    }

    /// No card has a single-letter shortcut any more (BUG-066: "s" / "o" answered the host-key card).
    #[test]
    fn no_card_has_a_letter_shortcut() {
        let src = include_str!("auth_card.rs");
        let code = src.split("#[cfg(test)]").next().unwrap_or(src);
        let key_down = code
            .split("fn key_down(&mut self")
            .nth(1)
            .and_then(|b| b.split("\n    }\n").next())
            .expect("fn key_down");
        for c in 'a'..='z' {
            assert!(!key_down.contains(&format!("\"{c}\"")), "{c}");
        }
        assert!(!code.contains("Trust and save  S") && !code.contains("Trust once  O"));
    }
}

/// Behavioural tests on GPUI's test platform: a real window, the card as the terminal view shows it, focus moved
/// into it at once (the worst case for type-ahead), simulated keys and clicks, a fake clock (BUG-066).
#[cfg(test)]
mod ui_tests {
    use super::*;
    use gpui::{KeyUpEvent, Keystroke, Modifiers, TestAppContext, VisualTestContext};
    use myxterm_ssh::{HostKey, Prompt};
    use tokio::sync::oneshot;

    const KEY: &str =
        "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIIM8/1OxuVJfoJwfOegTJmVYKog1p11Ojnp0PmCJDhdF";

    impl AuthPane {
        /// The broker asks `card` now.
        pub(crate) fn ask_for_test(&mut self, card: Card, cx: &mut Context<Self>) {
            self.handle(Request::Card(card), cx);
            cx.notify();
        }

        /// The middle of its scroll bar, when it has one.
        pub(crate) fn bar_for_test(&self) -> Option<gpui::Point<gpui::Pixels>> {
            self.card_scroll.thumb_centre()
        }
    }

    /// The terminal view's part: holds the card pane over a focusable terminal.
    struct Term {
        pane: Entity<AuthPane>,
        focus: FocusHandle,
    }

    impl Render for Term {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .relative()
                .size_full()
                .track_focus(&self.focus)
                .child(self.pane.clone())
        }
    }

    fn hop() -> HopLabel {
        HopLabel {
            index: 0,
            count: 1,
            host: "db1.lab.example".into(),
            port: 22,
            user: "ops".into(),
        }
    }

    fn host_key() -> Ask {
        let key = HostKey::from_openssh(KEY).expect("test key");
        Ask::Ssh(Box::new(Prompt {
            hop: hop(),
            kind: PromptKind::HostKey {
                algorithm: key.algorithm(),
                fingerprint: key.fingerprint(),
                authority: None,
            },
            attempt: 1,
            host_key: key,
            // As the engine asks it (crates/ssh/tests/in_process.rs).
            host_key_status: None,
            host_key_first_use: false,
            after_partial_success: false,
        }))
    }

    fn password() -> Ask {
        let Ask::Ssh(mut p) = host_key() else {
            unreachable!()
        };
        p.kind = PromptKind::Password;
        p.host_key_status = Some(myxterm_ssh::HostKeyStatus::AcceptedFirstUse);
        p.host_key_first_use = true;
        Ask::Ssh(p)
    }

    /// Opens a window with a pane showing `ask`, focus moved into the card as the terminal view does.
    pub(super) fn open(
        cx: &mut TestAppContext,
        prod: bool,
        ask: Ask,
    ) -> (
        Entity<AuthPane>,
        oneshot::Receiver<Reply>,
        &mut VisualTestContext,
    ) {
        let (tx, rx) = mpsc::channel(8);
        let (term, cx) = cx.add_window_view(|window, cx| {
            let focus = cx.focus_handle();
            let pane = cx.new(|cx| AuthPane::new(rx, prod, false, focus.clone(), cx));
            window.focus(&focus, cx);
            Term { pane, focus }
        });
        let (card, reply) = Card::for_test(ask, None, RememberOffer::None);
        tx.try_send(Request::Card(card)).expect("queue");
        cx.run_until_parked();
        let pane = term.read_with(cx, |t, _| t.pane.clone());
        cx.update(|window, cx| {
            if let Some(target) = pane.read(cx).focus_target(cx) {
                window.focus(&target, cx);
            }
        });
        cx.run_until_parked();
        (pane, reply, cx)
    }

    fn wait(cx: &mut VisualTestContext, ms: u64) {
        cx.executor().advance_clock(Duration::from_millis(ms));
        cx.run_until_parked();
    }

    /// Enter or Space pressed and released (GPUI clicks a focused button on key up).
    fn press(cx: &mut VisualTestContext, key: &'static str) {
        cx.simulate_keystrokes(key);
        cx.simulate_event(KeyUpEvent {
            keystroke: Keystroke::parse(key).expect("key"),
        });
        cx.run_until_parked();
    }

    fn click(cx: &mut VisualTestContext, id: &'static str) {
        // Any input draws a dirty window first: then the button's bounds are known.
        cx.simulate_mouse_move(gpui::point(px(1.0), px(1.0)), None, Modifiers::none());
        let b = cx.debug_bounds(id).expect("button drawn");
        cx.simulate_click(b.center(), Modifiers::none());
        cx.run_until_parked();
    }

    fn unanswered(
        pane: &Entity<AuthPane>,
        reply: &mut oneshot::Receiver<Reply>,
        cx: &mut VisualTestContext,
    ) {
        assert!(
            matches!(reply.try_recv(), Err(oneshot::error::TryRecvError::Empty)),
            "the card was answered"
        );
        assert!(
            pane.read_with(cx, |p, _| p.active.is_some()),
            "card still up"
        );
    }

    fn paused(pane: &Entity<AuthPane>, cx: &mut VisualTestContext) -> bool {
        pane.read_with(cx, |p, _| p.active.as_ref().is_some_and(|a| a.guard.paused))
    }

    fn button_focused(pane: &Entity<AuthPane>, i: usize, cx: &mut VisualTestContext) -> bool {
        let h = pane.read_with(cx, |p, _| p.button_focus[i].clone());
        cx.update(|window, _| h.is_focused(window))
    }

    /// The exact BUG-066 case: a command containing "s" and "o" typed on while the host-key card appears (and long
    /// after it) trusts nothing, on PROD and elsewhere, and the card says typing was paused.
    #[gpui::test]
    fn s_and_o_typed_into_a_new_host_key_card_trust_nothing(cx: &mut TestAppContext) {
        for prod in [false, true] {
            let (pane, mut reply, cx) = open(cx, prod, host_key());
            cx.simulate_keystrokes("s o");
            unanswered(&pane, &mut reply, cx);
            wait(cx, 50);
            cx.simulate_keystrokes("l s space o p t enter");
            unanswered(&pane, &mut reply, cx);
            wait(cx, 2_000);
            cx.simulate_keystrokes("s");
            wait(cx, 2_000);
            cx.simulate_keystrokes("o");
            wait(cx, 2_000);
            press(cx, "enter");
            unanswered(&pane, &mut reply, cx);
            assert!(paused(&pane, cx));
        }
    }

    /// Type-ahead with completion: "ls us<Tab><Tab><Enter>" never reaches a button and presses nothing.
    #[gpui::test]
    fn tab_and_enter_typed_on_press_no_button(cx: &mut TestAppContext) {
        let (pane, mut reply, cx) = open(cx, false, host_key());
        wait(cx, 1_000);
        cx.simulate_keystrokes("l s space u s tab tab");
        press(cx, "enter");
        unanswered(&pane, &mut reply, cx);
        for i in 0..3 {
            assert!(!button_focused(&pane, i, cx), "button {i}");
        }
    }

    fn enter(cx: &mut VisualTestContext, held: bool) {
        let keystroke = Keystroke::parse("enter").expect("key");
        cx.simulate_event(KeyDownEvent {
            keystroke: keystroke.clone(),
            is_held: held,
            prefer_character_input: false,
        });
        cx.simulate_event(KeyUpEvent { keystroke });
        cx.run_until_parked();
    }

    /// A window with a first-use card of a host that no PROD session uses, looked at from its first moment.
    fn first_use<'a>(
        cx: &'a mut TestAppContext,
        prod: bool,
        sessions: &[&myxterm_sessions::Entry],
        always: bool,
    ) -> (
        Entity<AuthPane>,
        oneshot::Receiver<Reply>,
        &'a mut VisualTestContext,
    ) {
        let rule = crate::host_key_rule::HostKeyRule::new(Some(sessions), always);
        cx.update(|cx| cx.set_global(rule));
        let (pane, reply, cx) = open(cx, prod, host_key());
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        (pane, reply, cx)
    }

    fn is_default(pane: &Entity<AuthPane>, cx: &mut VisualTestContext) -> bool {
        pane.read_with(cx, |p, cx| p.has_default(cx))
    }

    /// FEWER_STEPS_R1 P4: after a second on a card that was looked at, with nothing typed since the connection
    /// started, Enter trusts and saves.
    #[gpui::test]
    fn enter_trusts_a_new_host_that_was_looked_at(cx: &mut TestAppContext) {
        let (pane, mut reply, cx) = first_use(cx, false, &[], false);
        assert!(!is_default(&pane, cx));
        wait(cx, 1_000);
        assert!(is_default(&pane, cx));
        enter(cx, false);
        assert!(matches!(reply.try_recv(), Ok(Reply::TrustAndSave)));
        assert!(pane.read_with(cx, |p, _| p.active.is_none() && !p.key_pressed));
    }

    /// M1 to M4: every key that wasn't a fresh, plain Enter on a card looked at takes the default away for good.
    #[gpui::test]
    fn a_new_host_keeps_no_default_once_something_was_typed(cx: &mut TestAppContext) {
        type Act = fn(&Entity<AuthPane>, &mut VisualTestContext);
        let cases: [(&str, Act); 8] = [
            ("typed in the terminal", |p, cx| {
                p.update(cx, |p, cx| p.key_was_pressed(cx))
            }),
            ("Enter at 0.9 s", |_, cx| {
                wait(cx, 900);
                enter(cx, false);
            }),
            ("held Enter", |_, cx| {
                wait(cx, 1_500);
                enter(cx, true);
            }),
            ("a letter", |_, cx| {
                wait(cx, 1_500);
                cx.simulate_keystrokes("s");
            }),
            ("Space", |_, cx| {
                wait(cx, 1_500);
                press(cx, "space");
            }),
            ("Shift+Enter", |_, cx| {
                wait(cx, 1_500);
                cx.simulate_keystrokes("shift-enter");
            }),
            ("Ctrl+Enter", |_, cx| {
                wait(cx, 1_500);
                cx.simulate_keystrokes("ctrl-enter");
            }),
            ("Tab", |_, cx| {
                wait(cx, 1_500);
                cx.simulate_keystrokes("tab");
            }),
        ];
        for (what, act) in cases {
            let (pane, mut reply, cx) = first_use(cx, false, &[], false);
            act(&pane, cx);
            wait(cx, 3_000);
            assert!(!is_default(&pane, cx), "{what}");
            unanswered(&pane, &mut reply, cx);
            if what != "Tab" {
                enter(cx, false);
                unanswered(&pane, &mut reply, cx);
            }
        }
    }

    /// M4: PROD by the tab, by any saved session with this host (also as its jump host), or everything typed.
    #[gpui::test]
    fn a_new_prod_host_has_no_default(cx: &mut TestAppContext) {
        let tagged = |host: &str, jump: Option<&str>, env: &str| {
            let mut e = myxterm_sessions::entry("s", host, None, None);
            e.jump = jump.map(Into::into);
            e.environment = Some(env.into());
            e
        };
        let target = tagged("db1.lab.example", None, "prod");
        let jump = tagged("other.example", Some("ops@db1.lab.example"), "prod");
        let test = tagged("db1.lab.example", None, "test");
        for (prod, session, always, default) in [
            (false, &test, false, true),
            (true, &test, false, false),
            (false, &target, false, false),
            (false, &jump, false, false),
            (false, &test, true, false),
        ] {
            let (pane, mut reply, cx) = first_use(cx, prod, &[session], always);
            wait(cx, 2_000);
            assert_eq!(is_default(&pane, cx), default);
            if !default {
                enter(cx, false);
                unanswered(&pane, &mut reply, cx);
            }
        }
        // Without a rule (the sessions couldn't be read) every host counts as PROD.
        cx.update(|cx| cx.set_global(crate::host_key_rule::HostKeyRule::new(None, false)));
        let (pane, _reply, cx) = open(cx, false, host_key());
        cx.update(|window, _| window.activate_window());
        wait(cx, 2_000);
        assert!(!is_default(&pane, cx));
    }

    /// M2: the second counts only while the keyboard is on the card in the focused window, and starts again.
    #[gpui::test]
    fn the_second_counts_only_while_the_card_is_looked_at(cx: &mut TestAppContext) {
        let (pane, mut reply, cx) = first_use(cx, false, &[], false);
        wait(cx, 1_500);
        assert!(is_default(&pane, cx));
        cx.deactivate_window();
        wait(cx, 3_000);
        assert!(!is_default(&pane, cx), "the window lost the focus");
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        assert!(!is_default(&pane, cx));
        wait(cx, 1_000);
        assert!(is_default(&pane, cx));
        let (terminal, card) = pane.read_with(cx, |p, cx| {
            (p.terminal_focus.clone(), p.focus_target(cx).expect("card"))
        });
        cx.update(|window, cx| window.focus(&terminal, cx));
        wait(cx, 2_000);
        assert!(!is_default(&pane, cx), "the keyboard is in the terminal");
        enter(cx, false);
        unanswered(&pane, &mut reply, cx);
        cx.update(|window, cx| window.focus(&card, cx));
        cx.run_until_parked();
        assert!(!is_default(&pane, cx));
        wait(cx, 1_000);
        assert!(is_default(&pane, cx));
    }

    /// M5: a card right behind an answered one has no default; a later one earns its own.
    #[gpui::test]
    fn a_second_hops_card_earns_its_own_default(cx: &mut TestAppContext) {
        for (gap, default) in [(200, false), (1_500, true)] {
            let (pane, mut first, cx) = first_use(cx, false, &[], false);
            wait(cx, 1_000);
            enter(cx, false);
            assert!(matches!(first.try_recv(), Ok(Reply::TrustAndSave)));
            wait(cx, gap);
            let (card, mut second) = Card::for_test(host_key(), None, RememberOffer::None);
            cx.update(|window, cx| {
                let target = pane.update(cx, |p, cx| {
                    p.handle(Request::Card(card), cx);
                    cx.notify();
                    p.focus_target(cx).expect("card")
                });
                window.focus(&target, cx);
            });
            cx.run_until_parked();
            wait(cx, 1_500);
            assert_eq!(is_default(&pane, cx), default, "after {gap} ms");
            if !default {
                enter(cx, false);
                unanswered(&pane, &mut second, cx);
            }
        }
    }

    fn sudo(whose: Option<&str>, wrong: bool, more: bool) -> Ask {
        Ask::Sudo {
            hop: hop(),
            question: myxterm_files::root::SudoQuestion {
                whose: whose.map(str::to_string),
                wrong,
                more,
                said: vec!["Sorry, try again.".into()],
            },
        }
    }

    /// SFTP-101: sudo's question comes over a signed-in terminal. What is typed goes into the card and not to the shell
    /// below it, Enter gives it to sudo, and nothing offers to remember or to fill it in.
    #[gpui::test]
    fn sudos_card_takes_the_typing_and_gives_it_to_sudo_alone(cx: &mut TestAppContext) {
        let (pane, mut reply, cx) = open(cx, false, sudo(Some("ops"), true, false));
        pane.update(cx, |p, _| {
            p.connected = Some(Connected { hops: Vec::new() })
        });
        assert!(pane.read_with(cx, |p, _| p.blocks_input()));
        assert!(!pane.read_with(cx, |p, _| p.remember_offered()));
        wait(cx, 1_000);
        // An empty answer isn't a password.
        press(cx, "enter");
        unanswered(&pane, &mut reply, cx);
        cx.simulate_input("open sesame");
        press(cx, "enter");
        match reply.try_recv() {
            Ok(Reply::Answer(Answer::Secret(s))) => assert_eq!(s.expose(), "open sesame"),
            _ => panic!("the password as typed"),
        }
        assert!(!pane.read_with(cx, |p, _| p.blocks_input()));
    }

    /// SSH-018: a remote program can bring this card up while the user types in a PROD tab. Nothing typed answers it,
    /// a click on Start does, and Esc is a no.
    #[gpui::test]
    fn typing_never_starts_the_x_server(cx: &mut TestAppContext) {
        let ask = || Ask::StartXServer {
            hop: hop(),
            full: false,
        };
        let (pane, mut reply, cx) = open(cx, true, ask());
        cx.simulate_input("yes, start it\n");
        press(cx, "enter");
        wait(cx, 1_000);
        press(cx, "enter");
        press(cx, "space");
        unanswered(&pane, &mut reply, cx);
        wait(cx, 1_000);
        click(cx, "xs-start");
        assert!(matches!(reply.try_recv(), Ok(Reply::Confirm(true))));
    }

    /// BUG-265: the warning ran out of the card at its right edge.
    #[gpui::test]
    fn a_long_note_wraps_inside_the_card(cx: &mut TestAppContext) {
        let ask = Ask::StartXServer {
            hop: hop(),
            full: false,
        };
        let (_pane, _reply, cx) = open(cx, true, ask);
        let card = cx.debug_bounds("auth-card-frame").expect("the card");
        let note = cx.debug_bounds("auth-note-text").expect("the note");
        assert!(note.right() <= card.right(), "{note:?} in {card:?}");
        assert!(note.size.height > px(30.0), "more than one line: {note:?}");
    }

    /// BUG-267: in a pane too low for the whole card the warning comes first, inside the pane and its width, and the
    /// buttons after it; Tab brings them into view, the safe one first.
    #[gpui::test]
    fn in_a_low_pane_the_x_servers_warning_comes_before_its_buttons(cx: &mut TestAppContext) {
        for (w, h) in [(560.0, 800.0), (420.0, 160.0), (240.0, 120.0)] {
            let ask = Ask::StartXServer {
                hop: hop(),
                full: false,
            };
            let (pane, mut reply, cx) = open(&mut *cx, true, ask);
            cx.simulate_resize(gpui::size(px(w), px(h)));
            cx.run_until_parked();
            let at = |s: &'static str, cx: &mut VisualTestContext| cx.debug_bounds(s).expect(s);
            let frame = at("auth-card-frame", cx);
            assert!(frame.bottom() <= px(h), "{w}x{h}: {frame:?}");
            let seen = pane.read_with(cx, |p, _| p.card_scroll.handle.bounds());
            assert!(
                seen.size.height >= px(60.0),
                "{w}x{h}: room to read: {seen:?}"
            );
            let note = at("auth-note-text", cx);
            assert!(note.right() <= frame.right(), "{w}x{h}: {note:?}");
            for button in ["xs-start", "xs-no"] {
                let b = at(button, cx);
                assert!(
                    b.top() >= note.bottom(),
                    "{w}x{h}: {button} {b:?} after {note:?}"
                );
                assert!(
                    b.left() >= frame.left() && b.right() <= frame.right(),
                    "{w}x{h}: {button} {b:?} in {frame:?}"
                );
            }
            wait(cx, 1_000);
            cx.simulate_keystrokes("tab");
            cx.run_until_parked();
            let no = at("xs-no", cx);
            assert!(
                no.top() >= seen.top() && no.bottom() <= seen.bottom(),
                "{w}x{h}: {no:?} in {seen:?}"
            );
            cx.simulate_click(no.center(), Modifiers::none());
            assert!(
                matches!(reply.try_recv(), Ok(Reply::Confirm(false))),
                "{w}x{h}"
            );
        }
    }

    #[gpui::test]
    fn esc_doesnt_start_the_x_server(cx: &mut TestAppContext) {
        let ask = Ask::StartXServer {
            hop: hop(),
            full: true,
        };
        let (_, mut reply, cx) = open(cx, true, ask);
        wait(cx, 1_000);
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(matches!(reply.try_recv(), Ok(Reply::Confirm(false))));
    }

    /// Esc cancels: sudo gets nothing.
    #[gpui::test]
    fn esc_on_sudos_card_gives_it_nothing(cx: &mut TestAppContext) {
        let (_, mut reply, cx) = open(cx, true, sudo(Some("ops"), false, false));
        wait(cx, 1_000);
        cx.simulate_input("half a pass");
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(matches!(
            reply.try_recv(),
            Ok(Reply::Answer(Answer::Cancel)) | Err(oneshot::error::TryRecvError::Closed)
        ));
    }

    /// Whose password it is comes from sudo's own prompt; anything else is named as the server's words.
    #[test]
    fn sudos_card_says_whose_password_it_wants() {
        let text = |a: Ask| match a {
            Ask::Sudo { hop, question } => sudo_text(&hop, &question),
            _ => unreachable!(),
        };
        let own = text(sudo(Some("ops"), false, false));
        assert!(
            own.contains("ops") && own.contains("db1.lab.example"),
            "{own}"
        );
        let other = text(sudo(Some("root"), false, false));
        assert!(other.contains("root, not of ops"), "{other}");
        for a in [sudo(None, false, false), sudo(None, false, true)] {
            let t = text(a);
            assert!(t.contains("server's own"), "{t}");
        }
    }

    /// The question for a host under `@cert-authority` that didn't prove itself (SSH-006).
    fn covered_key(problem: myxterm_ssh::CertProblem) -> Ask {
        let Ask::Ssh(mut p) = host_key() else {
            unreachable!()
        };
        if let PromptKind::HostKey { authority, .. } = &mut p.kind {
            *authority = Some(Box::new(myxterm_ssh::AuthorityGap {
                line: myxterm_ssh::HostsLine {
                    path: "/home/u/.ssh/known_hosts".into(),
                    line: 7,
                },
                problem,
            }));
        }
        Ask::Ssh(p)
    }

    fn open_covered(
        cx: &mut TestAppContext,
        problem: myxterm_ssh::CertProblem,
        always: bool,
    ) -> (
        Entity<AuthPane>,
        oneshot::Receiver<Reply>,
        &mut VisualTestContext,
    ) {
        let rule = crate::host_key_rule::HostKeyRule::new(Some(&[]), always);
        cx.update(|cx| cx.set_global(rule));
        let (pane, reply, cx) = open(cx, false, covered_key(problem));
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        (pane, reply, cx)
    }

    /// SSH_CERTIFICATES_R1 M6: a covered host's card says what is wrong and never gets a default, however long it is
    /// looked at; a click in its first moment does nothing.
    #[gpui::test]
    fn a_host_without_its_certificate_has_no_default(cx: &mut TestAppContext) {
        let (pane, mut reply, cx) = open_covered(cx, myxterm_ssh::CertProblem::NotPresented, false);
        assert!(cx.debug_bounds("hk-problem").is_some());
        click(cx, "hk-save");
        unanswered(&pane, &mut reply, cx);
        wait(cx, 3_000);
        assert!(!is_default(&pane, cx));
        enter(cx, false);
        unanswered(&pane, &mut reply, cx);
        assert!(cx.debug_bounds("hk-end").is_none(), "nothing to type here");
        click(cx, "hk-save");
        assert!(matches!(reply.try_recv(), Ok(Reply::TrustAndSave)));
    }

    /// M6: the key of a failed certificate of the named authority can only be trusted once.
    #[gpui::test]
    fn the_key_of_a_failed_certificate_cannot_be_saved(cx: &mut TestAppContext) {
        let expired = myxterm_ssh::CertProblem::Expired { on: 1_700_000_000 };
        let (pane, mut reply, cx) = open_covered(cx, expired, false);
        wait(cx, 1_500);
        assert!(cx.debug_bounds("hk-save").is_none());
        cx.simulate_keystrokes("tab");
        assert!(button_focused(&pane, 1, cx), "Cancel first, of two");
        unanswered(&pane, &mut reply, cx);
        wait(cx, 600);
        click(cx, "hk-once");
        assert!(matches!(
            reply.try_recv(),
            Ok(Reply::Answer(Answer::AcceptHostKey))
        ));
    }

    /// M6: with "Always type the fingerprint" (and for PROD) both ways to trust wait for its end. The keyboard starts on
    /// the card, not in the field: what was meant for the shell isn't typed into it.
    #[gpui::test]
    fn a_covered_host_is_typed_where_the_rule_says_so(cx: &mut TestAppContext) {
        let (pane, mut reply, cx) = open_covered(cx, myxterm_ssh::CertProblem::NotPresented, true);
        wait(cx, 600);
        cx.simulate_input("ls");
        assert!(pane.read_with(cx, |p, cx| {
            p.active.as_ref().unwrap().fields[0].is_empty(cx)
        }));
        wait(cx, 600);
        for button in ["hk-save", "hk-once"] {
            click(cx, button);
            unanswered(&pane, &mut reply, cx);
            assert!(cx.debug_bounds("hk-mistyped").is_some());
        }
        click(cx, "hk-end");
        let fp = HostKey::from_openssh(KEY).unwrap().fingerprint();
        cx.simulate_input(&fp[fp.len() - 6..]);
        press(cx, "enter");
        unanswered(&pane, &mut reply, cx);
        wait(cx, 600);
        click(cx, "hk-save");
        assert!(matches!(reply.try_recv(), Ok(Reply::TrustAndSave)));
    }

    /// SSH_CERTIFICATES_CODE_R1 S9: a held Enter or Tab does nothing, on this card and on one that was queued behind
    /// another; and the end of the fingerprint is asked for as soon as the rule says so, also while the card is open.
    #[gpui::test]
    fn held_keys_a_queue_and_a_new_rule_never_trust_a_covered_host(cx: &mut TestAppContext) {
        let gap = || covered_key(myxterm_ssh::CertProblem::NotPresented);
        let (pane, _first, cx) = open_covered(cx, myxterm_ssh::CertProblem::NotPresented, false);
        let (card, mut reply) = Card::for_test(gap(), None, RememberOffer::None);
        pane.update_in(cx, |p, window, cx| {
            p.queue.push_back(card);
            p.cancel(Some(window), cx);
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let target = pane.read(cx).focus_target(cx).expect("the queued card");
            window.focus(&target, cx);
        });
        wait(cx, 1_500);
        enter(cx, true);
        let tab = Keystroke::parse("tab").expect("key");
        cx.simulate_event(KeyDownEvent {
            keystroke: tab,
            is_held: true,
            prefer_character_input: false,
        });
        wait(cx, 1_500);
        enter(cx, false);
        unanswered(&pane, &mut reply, cx);
        let typed = crate::host_key_rule::HostKeyRule::new(Some(&[]), true);
        cx.update(|_, cx| cx.set_global(typed));
        click(cx, "hk-once");
        unanswered(&pane, &mut reply, cx);
        assert!(cx.debug_bounds("hk-mistyped").is_some());
        assert!(cx.debug_bounds("hk-end").is_some());
    }

    /// M5: a question about a stored password never gets a default this way.
    #[gpui::test]
    fn a_password_card_is_no_trust_default(cx: &mut TestAppContext) {
        cx.update(|cx| {
            cx.set_global(crate::host_key_rule::HostKeyRule::new(Some(&[]), false));
        });
        let (pane, _reply, cx) = open(cx, false, password());
        cx.update(|window, _| window.activate_window());
        wait(cx, 2_000);
        assert!(!is_default(&pane, cx));
    }

    /// A click on "Trust and save" trusts and saves, once the card has been up for a moment; a click in its first
    /// moment (it may have appeared under a click aimed at the terminal) does nothing.
    #[gpui::test]
    fn a_click_trusts_but_not_in_the_cards_first_moment(cx: &mut TestAppContext) {
        let (pane, mut reply, cx) = open(cx, false, host_key());
        click(cx, "hk-save");
        unanswered(&pane, &mut reply, cx);
        wait(cx, 600);
        click(cx, "hk-save");
        assert!(matches!(reply.try_recv(), Ok(Reply::TrustAndSave)));
        assert!(pane.read_with(cx, |p, _| p.active.is_none()));
    }

    /// PROD: "Trust once" by click.
    #[gpui::test]
    fn a_click_trusts_once_on_prod(cx: &mut TestAppContext) {
        let (_, mut reply, cx) = open(cx, true, host_key());
        wait(cx, 600);
        click(cx, "hk-once");
        assert!(matches!(
            reply.try_recv(),
            Ok(Reply::Answer(Answer::AcceptHostKey))
        ));
    }

    /// Keyboard users: Tab lands on Cancel first; after a pause, Tab reaches "Trust and save" and Enter after
    /// another pause presses it. Enter at once after the Tab, or held down, does not.
    #[gpui::test]
    fn the_keyboard_can_trust_after_pauses(cx: &mut TestAppContext) {
        let (pane, mut reply, cx) = open(cx, false, host_key());
        wait(cx, 600);
        cx.simulate_keystrokes("tab");
        assert!(button_focused(&pane, 2, cx), "Cancel first");
        wait(cx, 600);
        cx.simulate_keystrokes("tab");
        assert!(button_focused(&pane, 0, cx), "then Trust and save");
        press(cx, "enter");
        unanswered(&pane, &mut reply, cx);
        wait(cx, 600);
        cx.simulate_event(KeyDownEvent {
            keystroke: Keystroke::parse("enter").expect("key"),
            is_held: true,
            prefer_character_input: false,
        });
        cx.simulate_event(KeyUpEvent {
            keystroke: Keystroke::parse("enter").expect("key"),
        });
        cx.run_until_parked();
        unanswered(&pane, &mut reply, cx);
        wait(cx, 600);
        press(cx, "enter");
        assert!(matches!(reply.try_recv(), Ok(Reply::TrustAndSave)));
    }

    /// Typing the terminal dropped under the card counts: right after it, Tab does not reach a button.
    #[gpui::test]
    fn typing_dropped_by_the_terminal_pauses_the_card(cx: &mut TestAppContext) {
        let (pane, mut reply, cx) = open(cx, false, host_key());
        wait(cx, 1_000);
        pane.update(cx, |p, cx| p.typing_held_back(cx));
        assert!(paused(&pane, cx));
        cx.simulate_keystrokes("tab");
        assert!(!button_focused(&pane, 2, cx));
        unanswered(&pane, &mut reply, cx);
    }

    /// The right and the middle button press no button and no checkbox, and give none the keyboard: it stays where it was,
    /// or goes to the field where something is typed.
    #[gpui::test]
    fn only_the_left_button_gives_a_button_the_keyboard(cx: &mut TestAppContext) {
        let code = myxterm_sshterm::CodeOffer {
            target: "ops@gate.example".into(),
            available_at: None,
            saved: Some("lab".into()),
        };
        let remember = RememberOffer::Offered {
            label: "lab".into(),
            store: "keychain".into(),
        };
        let none = || RememberOffer::None;
        let send = Ask::ConfirmRelease {
            hop: hop(),
            credential: "lab ops".into(),
            unproven: true,
            becomes_own: false,
        };
        let round = kbd_round("", "", &[("Verification code: ", false)]);
        let cards = [
            (
                Card::for_test(host_key(), None, none()).0,
                false,
                ["hk-save", "hk-once", "hk-cancel"].as_slice(),
            ),
            (
                Card::for_test(send, None, none()).0,
                false,
                &["cr-send", "cr-type"],
            ),
            (
                Card::for_test(password(), None, remember).0,
                true,
                &["pw-ok", "pw-cancel", "auth-remember"],
            ),
            (
                Card::for_test(round, None, none()).0.with_code(code),
                true,
                &["code-fill", "code-saved"],
            ),
        ];
        let mut wrong = Vec::new();
        for (card, field, buttons) in cards {
            let (pane, _old, cx) = open(cx, false, password());
            pane.update(cx, |p, cx| {
                p.active = None;
                p.show(card, cx);
                cx.notify();
            });
            wait(cx, 2_000);
            for id in buttons {
                for button in [MouseButton::Right, MouseButton::Middle] {
                    cx.update(|window, cx| {
                        let before = pane.read(cx).terminal_focus.clone();
                        window.focus(&before, cx);
                    });
                    cx.run_until_parked();
                    let at = cx.debug_bounds(id).expect(id).center();
                    cx.simulate_mouse_down(at, button, Modifiers::none());
                    cx.simulate_mouse_up(at, button, Modifiers::none());
                    cx.run_until_parked();
                    let ok = cx.update(|window, cx| {
                        let p = pane.read(cx);
                        let want = match field {
                            true => p.active.as_ref().expect("card").fields[0].focus(cx),
                            false => p.terminal_focus.clone(),
                        };
                        want.is_focused(window)
                    });
                    let on = pane.read_with(cx, |p, _| p.active.as_ref().map(|a| a.remember));
                    if !ok || on != Some(false) {
                        wrong.push((id, button));
                    }
                }
            }
        }
        assert!(wrong.is_empty(), "{wrong:?}");
    }

    /// "Send stored password?" has no default either: Enter on the card sends nothing; a click sends.
    #[gpui::test]
    fn send_stored_password_needs_its_button(cx: &mut TestAppContext) {
        let ask = Ask::ConfirmRelease {
            hop: hop(),
            credential: "lab ops".into(),
            unproven: true,
            becomes_own: true,
        };
        let (pane, mut reply, cx) = open(cx, false, ask);
        assert!(
            cx.debug_bounds("cr-becomes-own").is_some(),
            "the yes names it"
        );
        wait(cx, 2_000);
        press(cx, "enter");
        unanswered(&pane, &mut reply, cx);
        wait(cx, 600);
        click(cx, "cr-send");
        assert!(matches!(reply.try_recv(), Ok(Reply::Confirm(true))));
    }

    /// A password card: keys in its first moment reach neither the field nor the shell; after it, typing and Enter
    /// work as before.
    #[gpui::test]
    fn a_password_card_ignores_type_ahead_then_types(cx: &mut TestAppContext) {
        let (pane, mut reply, cx) = open(cx, false, password());
        cx.simulate_keystrokes("l s enter");
        unanswered(&pane, &mut reply, cx);
        let empty = |pane: &Entity<AuthPane>, cx: &mut VisualTestContext| {
            pane.read_with(cx, |p, cx| {
                p.active.as_ref().expect("card").fields[0].is_empty(cx)
            })
        };
        assert!(empty(&pane, cx), "nothing typed into the field");
        assert!(paused(&pane, cx));
        wait(cx, 600);
        cx.simulate_keystrokes("p w enter");
        match reply.try_recv() {
            Ok(Reply::Answer(Answer::Secret(s))) => assert_eq!(s.expose(), "pw"),
            other => panic!("{other:?}"),
        }
    }

    /// A keyboard-interactive card asking `prompt` after `instructions` (both through the ssh crate's sanitiser).
    fn kbd(instructions: &str, prompt: &str) -> Ask {
        let Ask::Ssh(mut p) = host_key() else {
            unreachable!()
        };
        p.kind = PromptKind::KeyboardInteractive {
            name: Unverified::line(""),
            instructions: Unverified::new(instructions),
            prompts: vec![myxterm_ssh::KbdPrompt {
                text: Unverified::new(prompt),
                echo: true,
            }],
        };
        Ask::Ssh(p)
    }

    /// BUG-160 (#359, QA B45): a server menu sent as one keyboard-interactive prompt keeps its lines, a long line wraps
    /// inside the card instead of running past its right edge, and in a pane too short for it the card stops at the
    /// pane's bottom and scrolls (a bar shows it) instead of being cut off.
    #[gpui::test]
    fn a_long_multi_line_server_menu_wraps_and_scrolls_inside_the_card(cx: &mut TestAppContext) {
        let long = "Please choose one of the following second-factor methods to receive your one-time code \
                    for this sign-in attempt on this host:";
        let menu = format!(
            "{long}\r\n1) Password\r\n2) Push\r\n3) SMS\r\n4) Authenticator\r\n5) Hardware token\r\n\x1b[1mEnter a number:\x1b[0m "
        );
        let one_line = |cx: &mut VisualTestContext| {
            cx.simulate_mouse_move(gpui::point(px(1.0), px(1.0)), None, Modifiers::none());
            cx.debug_bounds("kbd-prompt-0-text").expect("prompt drawn")
        };
        let (_pane, _reply, cx) = open(cx, false, kbd("", "Code:"));
        cx.simulate_resize(gpui::size(px(560.0), px(800.0)));
        cx.run_until_parked();
        let line_h = one_line(cx).size.height;

        let (pane, _reply, cx) = open(cx, false, kbd("Second factor\nrequired", &menu));
        for (w, h) in [(560.0, 800.0), (420.0, 260.0)] {
            cx.simulate_resize(gpui::size(px(w), px(h)));
            cx.run_until_parked();
            let prompt = one_line(cx);
            let card = cx.debug_bounds("auth-card").expect("card drawn");
            let info = cx
                .debug_bounds("kbd-instructions")
                .expect("instructions drawn");
            assert!(
                prompt.right() <= card.right() + px(0.5),
                "{prompt:?} in {card:?}"
            );
            assert!(prompt.right() <= px(w), "{prompt:?} at width {w}");
            assert!(
                info.right() <= card.right() + px(0.5),
                "{info:?} in {card:?}"
            );
            // Seven server lines (the escape codes removed), the first one wrapped at least once.
            assert!(
                prompt.size.height >= line_h * 7.5,
                "{} lines' height for a 7-line menu with a long line: {prompt:?}",
                prompt.size.height / line_h
            );
            assert!(
                card.bottom() <= px(h) + px(0.5),
                "{card:?} in a {h} px pane"
            );
            let max = pane.read_with(cx, |p, _| p.card_scroll.handle.max_offset().y);
            if h < 400.0 {
                assert!(max > px(0.0), "the card scrolls in a short pane");
            } else {
                assert_eq!(max, px(0.0), "nothing to scroll in a tall pane");
            }
        }
        let text = pane.read_with(cx, |p, _| {
            match &p.active.as_ref().expect("card").card.ask {
                Ask::Ssh(p) => match &p.kind {
                    PromptKind::KeyboardInteractive { prompts, .. } => {
                        prompts[0].text.as_str().to_string()
                    }
                    _ => unreachable!(),
                },
                _ => unreachable!(),
            }
        });
        assert!(
            text.ends_with("5) Hardware token\nEnter a number: "),
            "{text:?}"
        );
        assert!(!text.contains('\x1b') && !text.contains("[1m"), "{text:?}");
    }

    /// A keyboard-interactive card with `prompts` (text, echo) after `name` and `instructions`, through the ssh
    /// crate's round sanitiser and budget, as the engine builds it.
    fn kbd_round(name: &str, instructions: &str, prompts: &[(&str, bool)]) -> Ask {
        let Ask::Ssh(mut p) = host_key() else {
            unreachable!()
        };
        let (name, instructions, texts) =
            Unverified::kbd_round(name, instructions, prompts.iter().map(|(t, _)| *t));
        p.kind = PromptKind::KeyboardInteractive {
            name,
            instructions,
            prompts: texts
                .into_iter()
                .zip(prompts)
                .map(|(text, (_, echo))| myxterm_ssh::KbdPrompt { text, echo: *echo })
                .collect(),
        };
        Ask::Ssh(p)
    }

    /// The bounds of `selector` in a freshly drawn frame.
    fn bounds(cx: &mut VisualTestContext, selector: &'static str) -> gpui::Bounds<gpui::Pixels> {
        cx.simulate_mouse_move(gpui::point(px(1.0), px(1.0)), None, Modifiers::none());
        cx.debug_bounds(selector)
            .unwrap_or_else(|| panic!("{selector} drawn"))
    }

    fn inside(inner: gpui::Bounds<gpui::Pixels>, outer: gpui::Bounds<gpui::Pixels>) -> bool {
        let e = px(0.5);
        inner.left() >= outer.left() - e
            && inner.right() <= outer.right() + e
            && inner.top() >= outer.top() - e
            && inner.bottom() <= outer.bottom() + e
    }

    /// BUG-180 (Fable M6, M1): a server prompt whose second line imitates MyXterm ("MyXterm: saved password used")
    /// draws that line inside the server's closed frame, under its attached "from the server" label; the field and
    /// MyXterm's own "truncated" note are outside the frame.
    #[gpui::test]
    fn a_myxterm_line_from_the_server_stays_inside_the_labelled_server_frame(
        cx: &mut TestAppContext,
    ) {
        let (_pane, _reply, cx) = open(cx, false, kbd_round("", "", &[("Code:", false)]));
        cx.simulate_resize(gpui::size(px(560.0), px(800.0)));
        cx.run_until_parked();
        let one_line = bounds(cx, "kbd-prompt-0-text").size.height;

        let spoof = "Code:\n\u{00A0}\n\u{2028}MyXterm: saved password used";
        let (_pane, _reply, cx) = open(cx, false, kbd_round("", "", &[(spoof, false)]));
        cx.simulate_resize(gpui::size(px(560.0), px(800.0)));
        cx.run_until_parked();
        let frame = bounds(cx, "kbd-prompt-0");
        let text = bounds(cx, "kbd-prompt-0-text");
        let label = bounds(cx, "kbd-prompt-0-label");
        let field = bounds(cx, "kbd-field-0");
        // "Code:", one blank line (the blank-looking ones folded and collapsed), the fake MyXterm line: all in the
        // server's text block, which is inside the frame.
        assert!(
            text.size.height >= one_line * 2.9,
            "{} lines",
            text.size.height / one_line
        );
        assert!(inside(text, frame), "{text:?} in {frame:?}");
        // The label is attached to the frame's top edge, at its left.
        assert!(
            (label.bottom() - frame.top()).abs() <= px(1.0)
                && (label.left() - frame.left()).abs() <= px(0.5),
            "{label:?} on {frame:?}"
        );
        assert!(field.top() >= frame.bottom(), "{field:?} under {frame:?}");

        // MyXterm's own "truncated" note is on the label row, never inside the frame.
        let long = "word ".repeat(400);
        let (_pane, _reply, cx) = open(cx, false, kbd_round("", "", &[(&long, true)]));
        cx.simulate_resize(gpui::size(px(560.0), px(800.0)));
        cx.run_until_parked();
        let frame = bounds(cx, "kbd-prompt-0");
        let note = bounds(cx, "truncated-note");
        assert!(
            note.bottom() <= frame.top() + px(0.5),
            "{note:?} above {frame:?}"
        );
    }

    /// The most server text one round can carry: a 2000-byte name, 40 lines of instructions, eight 40-line prompts
    /// (the round budget keeps 48 lines of it), and a 30-line banner.
    fn maximum_server_text(
        cx: &mut TestAppContext,
        prod: bool,
    ) -> (Entity<AuthPane>, &mut VisualTestContext) {
        let block: String = (1..=40)
            .map(|j| format!("line {j} of server text\n"))
            .collect();
        let prompts: Vec<(&str, bool)> = (0..myxterm_ssh::MAX_KBD_PROMPTS)
            .map(|i| (block.as_str(), i % 2 == 1))
            .collect();
        let (pane, _reply, cx) = open(cx, prod, kbd_round(&"N".repeat(2000), &block, &prompts));
        pane.update(cx, |p, cx| {
            p.handle(
                Request::Banner {
                    hop: hop(),
                    text: Unverified::new(&"BANNER LINE\n".repeat(30)),
                },
                cx,
            );
            cx.notify();
        });
        cx.run_until_parked();
        // Past the card's first moment: keys act.
        wait(cx, 600);
        (pane, cx)
    }

    /// BUG-180 (Fable M6, M2, M4) with UI_SPEC §5's PROD variant: at the maximum server text, in a tall, a short and
    /// a wide-but-very-short pane, the header (hop plate, and the PROD plate on PROD) and the buttons are inside the
    /// pane; scrolling the body to its end with PageDown moves neither; Tab to each field scrolls that field into
    /// the visible body.
    fn header_and_buttons_stay_in_the_pane(cx: &mut TestAppContext, prod: bool) {
        let (pane, cx) = maximum_server_text(cx, prod);
        let mut pinned = vec!["auth-card-header", "pw-ok", "pw-cancel"];
        if prod {
            pinned.push("auth-card-prod");
        }
        for (w, h) in [(560.0, 800.0), (420.0, 300.0), (900.0, 240.0)] {
            cx.simulate_resize(gpui::size(px(w), px(h)));
            cx.run_until_parked();
            let window = gpui::Bounds::new(gpui::point(px(0.0), px(0.0)), gpui::size(px(w), px(h)));
            let at_top: Vec<_> = pinned.iter().map(|s| bounds(cx, s)).collect();
            for (s, b) in pinned.iter().zip(&at_top) {
                assert!(inside(*b, window), "{s} {b:?} in a {w}x{h} pane");
            }
            let max = pane.read_with(cx, |p, _| p.card_scroll.handle.max_offset().y);
            assert!(max > px(0.0), "the body scrolls at {w}x{h}");
            for _ in 0..60 {
                cx.simulate_keystrokes("pagedown");
            }
            cx.run_until_parked();
            let offset = pane.read_with(cx, |p, _| p.card_scroll.handle.offset().y);
            assert_eq!(offset, -max, "PageDown reaches the end at {w}x{h}");
            for (s, b) in pinned.iter().zip(&at_top) {
                assert_eq!(bounds(cx, s), *b, "{s} did not move at {w}x{h}");
            }
            for _ in 0..60 {
                cx.simulate_keystrokes("pageup");
            }
            cx.run_until_parked();
            assert_eq!(
                pane.read_with(cx, |p, _| p.card_scroll.handle.offset().y),
                px(0.0),
                "PageUp goes back to the top"
            );
            // Focus in the first field, scrolled into view as a new card does; Tab walks the fields, each scrolled
            // into view.
            let fields: Vec<FocusHandle> = pane.read_with(cx, |p, cx| {
                p.active
                    .as_ref()
                    .expect("card")
                    .fields
                    .iter()
                    .map(|f| f.focus(cx))
                    .collect()
            });
            cx.update(|window, cx| window.focus(&fields[0], cx));
            pane.update(cx, |p, cx| p.scroll_field_into_view(0, cx));
            cx.run_until_parked();
            for (i, f) in fields.iter().enumerate() {
                if i > 0 {
                    cx.simulate_keystrokes("tab");
                    cx.run_until_parked();
                }
                assert!(
                    cx.update(|window, _| f.is_focused(window)),
                    "field {i} focused"
                );
                let sel: &'static str = [
                    "kbd-field-0",
                    "kbd-field-1",
                    "kbd-field-2",
                    "kbd-field-3",
                    "kbd-field-4",
                    "kbd-field-5",
                    "kbd-field-6",
                    "kbd-field-7",
                ][i];
                let field = bounds(cx, sel);
                let view = pane.read_with(cx, |p, _| p.card_scroll.handle.bounds());
                assert!(
                    inside(field, view),
                    "field {i} {field:?} in the body {view:?} at {w}x{h}"
                );
            }
            // Back to the top for the next size.
            pane.update(cx, |p, _| {
                p.card_scroll
                    .handle
                    .set_offset(gpui::point(px(0.0), px(0.0)))
            });
            cx.run_until_parked();
        }
    }

    #[gpui::test]
    fn header_and_buttons_stay_in_the_pane_at_maximum_server_text(cx: &mut TestAppContext) {
        header_and_buttons_stay_in_the_pane(cx, false);
    }

    fn code_card(
        cx: &mut TestAppContext,
        offer: myxterm_sshterm::CodeOffer,
    ) -> (
        Entity<AuthPane>,
        oneshot::Receiver<Reply>,
        &mut VisualTestContext,
    ) {
        let (pane, _old, cx) = open(cx, false, password());
        let (card, reply) = Card::for_test(
            kbd_round("", "", &[("Verification code: ", false)]),
            None,
            RememberOffer::None,
        );
        pane.update(cx, |p, cx| {
            p.active = None;
            p.show(card.with_code(offer), cx);
            cx.notify();
        });
        cx.update(|window, cx| {
            let target = pane.read(cx).focus_target(cx).expect("a card is up");
            window.focus(&target, cx);
        });
        cx.run_until_parked();
        (pane, reply, cx)
    }

    /// Issue #539: another session's login is named, and goes nowhere without its button.
    #[gpui::test]
    fn another_sessions_login_needs_its_button(cx: &mut TestAppContext) {
        login_needs_its_button(cx, password);
    }

    /// The same with the system's ssh, whose card is another one.
    #[gpui::test]
    fn another_sessions_login_needs_its_button_with_the_systems_ssh(cx: &mut TestAppContext) {
        login_needs_its_button(cx, || {
            let Ask::Ssh(p) = password() else {
                unreachable!("an SSH prompt")
            };
            Ask::SystemPassword { hop: p.hop }
        });
    }

    fn login_needs_its_button(cx: &mut TestAppContext, ask: fn() -> Ask) {
        fn card(
            cx: &mut TestAppContext,
            ask: fn() -> Ask,
        ) -> (
            Entity<AuthPane>,
            oneshot::Receiver<Reply>,
            &mut VisualTestContext,
        ) {
            let (pane, _old, cx) = open(cx, false, password());
            let remember = RememberOffer::Offered {
                label: "new".into(),
                store: "keychain".into(),
            };
            let (card, reply) = Card::for_test(ask(), None, remember);
            let login = myxterm_sshterm::LoginOffer {
                label: "ops@db".into(),
                from: "db 1".into(),
                unproven: true,
            };
            pane.update(cx, |p, cx| {
                p.active = None;
                p.show(card.with_login(login), cx);
                cx.notify();
            });
            cx.update(|window, cx| {
                let target = pane.read(cx).focus_target(cx).expect("a card is up");
                window.focus(&target, cx);
            });
            cx.run_until_parked();
            (pane, reply, cx)
        }
        let (pane, mut reply, cx) = card(cx, ask);
        assert!(cx.debug_bounds("login-unproven").is_some(), "VAULT-103");
        click(cx, "login-use");
        unanswered(&pane, &mut reply, cx);
        wait(cx, 1_000);
        click(cx, "login-use");
        assert!(matches!(
            reply.try_recv(),
            Ok(Reply::UseOffered { always: false })
        ));
        // Enter in the field signs in with what was typed, never with the named login.
        let (_pane, mut reply, cx) = card(cx, ask);
        wait(cx, 1_000);
        cx.simulate_input("typed");
        press(cx, "enter");
        assert!(matches!(
            reply.try_recv(),
            Ok(Reply::Answer(Answer::Secret(_)))
        ));
        // By keyboard: the field, the box, the login's button; ticked, the session gets the login.
        let (_pane, mut reply, cx) = card(cx, ask);
        wait(cx, 1_000);
        cx.simulate_keystrokes("tab");
        wait(cx, 1_000);
        press(cx, "space");
        cx.simulate_keystrokes("tab");
        wait(cx, 1_000);
        press(cx, "enter");
        assert!(matches!(
            reply.try_recv(),
            Ok(Reply::UseOffered { always: true })
        ));
    }

    /// OTP_STORE_R1 S2: the field has the keyboard, a click in the card's first moment does nothing, and Enter never
    /// sends a stored code.
    #[gpui::test]
    fn a_stored_code_needs_a_click_after_the_cards_first_moment(cx: &mut TestAppContext) {
        let offer = myxterm_sshterm::CodeOffer {
            target: "ops@gate.example".into(),
            available_at: None,
            saved: Some("lab".into()),
        };
        let (pane, mut reply, cx) = code_card(cx, offer.clone());
        click(cx, "code-fill");
        unanswered(&pane, &mut reply, cx);
        wait(cx, 1_000);
        click(cx, "code-fill");
        assert!(matches!(reply.try_recv(), Ok(Reply::FillCode(_))));

        let (_pane, mut reply, cx) = code_card(cx, offer.clone());
        wait(cx, 1_000);
        click(cx, "code-saved");
        assert!(matches!(reply.try_recv(), Ok(Reply::SendSaved)));

        // By keyboard: Tab from the field reaches it first.
        let (_pane, mut reply, cx) = code_card(cx, offer.clone());
        wait(cx, 1_000);
        cx.simulate_keystrokes("tab");
        wait(cx, 1_000);
        press(cx, "enter");
        assert!(matches!(reply.try_recv(), Ok(Reply::FillCode(_))));

        let (_pane, mut reply, cx) = code_card(cx, offer);
        wait(cx, 1_000);
        press(cx, "enter");
        assert!(
            !matches!(reply.try_recv(), Ok(Reply::FillCode(_) | Reply::SendSaved)),
            "Enter in the field answers with the field"
        );
    }

    /// S7: a used code shows when the next one comes, with one timer; then the button is back.
    #[gpui::test]
    fn the_next_code_is_waited_for_without_a_countdown(cx: &mut TestAppContext) {
        let (_pane, _reply, cx) = code_card(
            cx,
            myxterm_sshterm::CodeOffer {
                target: "ops@gate.example".into(),
                available_at: Some(unix_now() + 20),
                saved: None,
            },
        );
        assert!(cx.debug_bounds("code-fill").is_none());
        assert!(cx.debug_bounds("code-wait").is_some());
        wait(cx, 21_000);
        assert!(cx.debug_bounds("code-fill").is_some());
        assert!(cx.debug_bounds("code-wait").is_none());
    }

    /// UI_SPEC §5 release gate, PROD variant: the PROD plate never scrolls away.
    #[gpui::test]
    fn prod_plate_stays_in_the_pane_at_maximum_server_text(cx: &mut TestAppContext) {
        header_and_buttons_stay_in_the_pane(cx, true);
    }

    /// BUG-180 (Fable M4): a new card with long server text before its field scrolls that field (it has the
    /// keyboard) into view at once.
    #[gpui::test]
    fn a_new_cards_focused_field_is_scrolled_into_view(cx: &mut TestAppContext) {
        let (pane, _reply, cx) = open(cx, false, password());
        cx.simulate_resize(gpui::size(px(420.0), px(300.0)));
        cx.run_until_parked();
        // The next card comes to a short pane.
        let block: String = (1..=24).map(|j| format!("menu line {j}\n")).collect();
        let (card, _reply) = Card::for_test(
            kbd_round("", &block, &[(&block, false)]),
            None,
            RememberOffer::None,
        );
        pane.update(cx, |p, cx| {
            p.active = None;
            p.show(card, cx);
            cx.notify();
        });
        cx.update(|window, cx| {
            let target = pane.read(cx).focus_target(cx).expect("a card is up");
            window.focus(&target, cx);
        });
        cx.run_until_parked();
        let field = bounds(cx, "kbd-field-0");
        let view = pane.read_with(cx, |p, _| p.card_scroll.handle.bounds());
        assert!(
            pane.read_with(cx, |p, _| p.card_scroll.handle.offset().y) < px(0.0),
            "scrolled down to the field"
        );
        assert!(inside(field, view), "{field:?} in {view:?}");
    }
}

/// For the terminal view's type-ahead tests (BUG-083). Kept after the test modules: their source checks read the code
/// before the first `#[cfg(test)]`.
#[cfg(test)]
impl AuthPane {
    /// Whether anything was typed into the visible card's fields (`None`: no card).
    pub(crate) fn card_has_text(&self, cx: &App) -> Option<bool> {
        self.active
            .as_ref()
            .map(|a| a.fields.iter().any(|f| !f.is_empty(cx)))
    }
}
