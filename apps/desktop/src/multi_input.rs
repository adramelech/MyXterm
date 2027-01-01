//! Multi-input membership (issue #342 item 3, PR A1; `MULTI_HOST_SPLIT.md` §2.1–2.4, Fable review M1, M3, M4).
//!
//! Pure rules, so they are tested on every OS without a window; the workspace and the views only ask these
//! functions. This file depends on the standard library and `smallvec` only: `tests/mi_mirror_alloc.rs` compiles it
//! on its own to count the allocations of the mirror path (its tests are in `multi_input_tests.rs` for that reason).
//!
//! - **Membership is an explicit set.** While a tab's multi-input is on, a pane receives only if its [`Member`] is
//!   in. A member is made "in" by exactly three acts, each a function here: [`at_start`] (Start, for panes that are
//!   unguarded and live at that instant), [`included`] (Include on that pane) and [`included_all`] (the confirmed
//!   "Include all"). Every background event (a PROD tag, a sign-in, a reconnect, a pane arriving) can only take a
//!   pane out: [`demoted`].
//! - **Liveness is checked at the moment of use**, on the sending and on the receiving pane ([`Live`]); losing it
//!   also takes the pane out, so the strip never counts a pane that drops the bytes.
//! - **Including a PROD or ADMIN pane takes two acts** ([`Arm`], [`confirm`]): the second one counts only on the
//!   same tab, for the same target, with the tab's panes as they were, 500 ms to 10 s after the first, and never
//!   from a double-click or a held key.

use smallvec::SmallVec;
use std::time::{Duration, Instant};

/// Panes per tab (the workspace's `MAX_PANES`): the inline size of every list here, so none of them allocates.
pub(crate) const MAX: usize = myxterm_sessions::workspaces::MAX_PANES;

/// A confirm sooner than this after arming is ignored (a double activation is not two decisions).
pub(crate) const ARM_MIN: Duration = Duration::from_millis(500);

/// An arm older than this is gone: the first press no longer counts.
pub(crate) const ARM_MAX: Duration = Duration::from_secs(10);

/// A tab's multi-input.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Broadcast {
    Off,
    /// The strip shows and nothing is mirrored until Start ("Open with shared input", MULTI_HOST_SPLIT.md §3a).
    // Made by PR B (`open_split`); every rule here already treats it as "not on".
    #[allow(dead_code)]
    Ready,
    On,
}

/// Why a pane does not receive multi-input.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Why {
    /// A PROD session: in only by a confirmed include.
    Prod,
    /// An elevated local shell (issue #360): like PROD.
    Admin,
    /// The user excluded it.
    You,
    /// It came from another tab (issue #342: "Join tab into").
    Joined,
    /// It was added to the tab (split, duplicate) while multi-input was on.
    New,
    /// It is in a container of a host (PROTO-104), maybe one that is in the group too.
    Container,
    /// A sign-in card waits in it.
    SigningIn,
    /// Its session ended or dropped.
    Ended,
    /// Its input is locked (a failed session log with "lock input on failure", or a transfer that owns the wire).
    Locked,
}

/// Whether a pane receives the tab's multi-input. Only the functions of this module can make one that is in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Member(State);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    In,
    Out(Why),
}

impl Member {
    /// A pane that does not receive, and why.
    pub(crate) const fn out(why: Why) -> Self {
        Self(State::Out(why))
    }

    /// What a pane is when it opens or multi-input stops: out, and nothing asks why while multi-input is off.
    pub(crate) const IDLE: Self = Self::out(Why::New);

    pub(crate) fn is_in(self) -> bool {
        self.0 == State::In
    }

    /// Why the pane is out (`None` when it is in).
    pub(crate) fn why(self) -> Option<Why> {
        match self.0 {
            State::In => None,
            State::Out(w) => Some(w),
        }
    }
}

/// A pane's safety class as far as multi-input is concerned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Guard {
    None,
    Prod,
    Admin,
}

impl Guard {
    /// PROD wins when a pane is both.
    pub(crate) fn of(prod: bool, admin: bool) -> Self {
        if prod {
            Self::Prod
        } else if admin {
            Self::Admin
        } else {
            Self::None
        }
    }

    pub(crate) fn guarded(self) -> bool {
        self != Self::None
    }

    fn why(self) -> Option<Why> {
        match self {
            Self::None => None,
            Self::Prod => Some(Why::Prod),
            Self::Admin => Some(Why::Admin),
        }
    }
}

/// Whether a pane can take input right now (`TerminalView::liveness`), asked at the moment of use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Live {
    Yes,
    Ended,
    SigningIn,
    Locked,
}

impl Live {
    /// The first fact that stops input wins, in this order.
    pub(crate) fn of(exited: bool, signing_in: bool, locked: bool) -> Self {
        if exited {
            Self::Ended
        } else if signing_in {
            Self::SigningIn
        } else if locked {
            Self::Locked
        } else {
            Self::Yes
        }
    }

    fn why(self) -> Option<Why> {
        match self {
            Self::Yes => None,
            Self::Ended => Some(Why::Ended),
            Self::SigningIn => Some(Why::SigningIn),
            Self::Locked => Some(Why::Locked),
        }
    }
}

/// Whether a pane of a tab in state `b` receives.
pub(crate) fn receives(b: Broadcast, m: Member) -> bool {
    b == Broadcast::On && m.is_in()
}

/// Writer 1 of 3, Start: a pane that is unguarded and live now is in; any other is out with the first reason.
pub(crate) fn at_start(guard: Guard, live: Live) -> Member {
    match guard.why().or(live.why()) {
        Some(w) => Member::out(w),
        None => Member(State::In),
    }
}

/// Writer 2 of 3, Include on one pane that is now `m`: in when it is live now (a guarded pane comes here only after
/// [`confirm`]). A pane that can't take input stays as it was (a PROD pane keeps "out for PROD", so "Include all"
/// still offers it later).
pub(crate) fn included(m: Member, live: Live) -> Member {
    match live {
        Live::Yes => Member(State::In),
        _ => m,
    }
}

/// Writer 3 of 3, the confirmed "Include all PROD/ADMIN": only a pane that is out *because* it is PROD or ADMIN is
/// taken in (never one the user excluded, one that joined or was added), and only when it is live now.
pub(crate) fn included_all(m: Member, live: Live) -> Member {
    match m.why() {
        Some(Why::Prod | Why::Admin) => included(m, live),
        _ => m,
    }
}

/// What a background event leaves of a member: a pane whose guard rose (`was` → `now`: it became PROD or ADMIN, or
/// changed class) or that can't take input goes out; nothing ever comes in here. A guard that goes away changes
/// nothing: a pane out for PROD stays out until it is included.
pub(crate) fn demoted(m: Member, was: Guard, now: Guard, live: Live) -> Member {
    if !m.is_in() {
        return m;
    }
    if now.guarded() && now != was {
        return Member::out(now.why().unwrap_or(Why::Prod));
    }
    match live.why() {
        Some(w) => Member::out(w),
        None => m,
    }
}

/// The reason a pane is out for multi-input after a guard rose, for "Include all": its class.
pub(crate) fn excluded_for(guard: Guard) -> Option<Member> {
    guard.why().map(Member::out)
}

/// The panes that get what pane `from` sends: every other member that is in, when the tab is on and `from` itself is
/// in (typing in an excluded pane stays local). Liveness is the caller's check at delivery. Never allocates.
pub(crate) fn receivers<I>(b: Broadcast, from: usize, members: I) -> SmallVec<[usize; MAX]>
where
    I: IntoIterator<Item = Member>,
{
    let mut out = SmallVec::new();
    if b != Broadcast::On {
        return out;
    }
    let mut from_in = false;
    for (i, m) in members.into_iter().enumerate() {
        if i == from {
            from_in = m.is_in();
        } else if m.is_in() {
            out.push(i);
        }
    }
    if !from_in {
        out.clear();
    }
    out
}

/// What an armed include is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Target {
    /// One guarded pane, by its view's id.
    Pane(u64),
    /// Every pane that is out for PROD or ADMIN.
    AllGuarded,
}

/// One pane as the arm saw it: any difference later cancels the confirm.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Fact {
    pub(crate) id: u64,
    pub(crate) member: Member,
    pub(crate) guard: Guard,
}

/// The first press of a two-step include: per tab, never workspace-wide (the cross-tab bug).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Arm {
    pub(crate) tab: u64,
    pub(crate) target: Target,
    /// The tab's panes, memberships and guards when armed.
    pub(crate) facts: SmallVec<[Fact; MAX]>,
    /// The view that had the tab's focus when armed.
    pub(crate) focused: u64,
    pub(crate) at: Instant,
}

/// How the press that may confirm reached the control.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Press {
    /// 1 for a single click or a keyboard activation; 2 and up within a multi-click.
    pub(crate) clicks: usize,
    /// The key that activated it is held down (auto-repeat).
    pub(crate) repeat: bool,
}

impl Press {
    #[cfg(test)]
    pub(crate) const CLICK: Self = Self {
        clicks: 1,
        repeat: false,
    };

    /// A press that may arm: one deliberate activation.
    pub(crate) fn single(self) -> bool {
        self.clicks == 1 && !self.repeat
    }
}

/// What a second press does with an arm.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Confirm {
    /// Include now.
    Accept,
    /// Not a confirm (too soon, a double-click, a held key): the arm stays as it is.
    Ignore,
    /// The arm is for something else or is stale: it is cleared, and this press may arm again.
    Cancel,
}

/// The second press of a two-step include, `now`, for `target` on tab `tab` whose panes are `facts` and whose
/// focused view is `focused`.
pub(crate) fn confirm(
    arm: &Arm,
    tab: u64,
    target: Target,
    facts: &[Fact],
    focused: u64,
    now: Instant,
    press: Press,
) -> Confirm {
    if arm.tab != tab || arm.target != target || arm.facts[..] != *facts || arm.focused != focused {
        return Confirm::Cancel;
    }
    let age = now.saturating_duration_since(arm.at);
    if age > ARM_MAX {
        return Confirm::Cancel;
    }
    if !press.single() || age < ARM_MIN {
        return Confirm::Ignore;
    }
    Confirm::Accept
}

/// Whether `arm` still stands for tab `tab` as it is now (what the strip shows as armed).
pub(crate) fn arm_stands(arm: &Arm, tab: u64, facts: &[Fact], focused: u64, now: Instant) -> bool {
    arm.tab == tab
        && arm.facts[..] == *facts
        && arm.focused == focused
        && now.saturating_duration_since(arm.at) <= ARM_MAX
}

/// What a pane's own multi-input control in its identity strip shows (PR A2, MULTI_HOST_SPLIT.md §3b): only while
/// the tab's multi-input is on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Shown {
    /// The pane is a member: a press on its control excludes it (else includes it).
    pub(crate) member: bool,
    /// What the other members type reaches this pane now (a member that can take input).
    pub(crate) receiving: bool,
    /// Why not, when it doesn't: its membership's reason, else why it can't take input.
    pub(crate) why: Option<Why>,
    /// PROD or ADMIN: including it takes two presses.
    pub(crate) guard: Guard,
    /// The first press of a two-step include of this pane stands.
    pub(crate) armed: bool,
}

/// The control a pane shows in a tab in state `b`; `None` hides it (multi-input is off).
pub(crate) fn shown(
    b: Broadcast,
    m: Member,
    live: Live,
    guard: Guard,
    armed: bool,
) -> Option<Shown> {
    if b != Broadcast::On {
        return None;
    }
    let receiving = receives(b, m) && live == Live::Yes;
    Some(Shown {
        member: m.is_in(),
        receiving,
        // A liveness reason only while liveness says so: a pane that signed in or reconnected is out for no reason
        // any more (it stays out until included, §2.1), not "signing in" (Fable A2 review S4).
        why: if receiving {
            None
        } else {
            match m.why() {
                None | Some(Why::SigningIn | Why::Ended | Why::Locked) => live.why(),
                class => class,
            }
        },
        guard,
        armed: armed && !m.is_in(),
    })
}

/// Multi-input after a pane leaves and `remaining` are left: with one pane it ends.
pub(crate) fn after_leave(remaining: usize, b: Broadcast) -> Broadcast {
    if remaining < 2 { Broadcast::Off } else { b }
}
