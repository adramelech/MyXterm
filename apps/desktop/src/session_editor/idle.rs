//! Anti-idle in the session window (SSH-115, review THREE_REQUESTS_R1 A8 to A10). What is said here is kept on this computer
//! ([`crate::anti_idle_yes`]) and is no part of the session.

use super::*;
use crate::anti_idle_yes::{Yes, address, fits, said};
use myxterm_anti_idle::{HOURS, Keys, Policy, Setting};

/// One minute less than the times devices usually have (5, 10, 15 and 30), and short ones.
const MINUTES: [(u16, &str); 6] = [
    (1, "1"),
    (2, "2"),
    (4, "4"),
    (9, "9"),
    (14, "14"),
    (29, "29"),
];
const HOUR_NAMES: [&str; 5] = ["1", "2", "4", "8", "12"];

/// A yes for PROD is for the address it was given for.
#[derive(Clone, Debug, Default)]
pub(super) struct Form {
    on: bool,
    setting: Setting,
    prod: Option<String>,
    prod_enter: Option<String>,
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct IdleShape {
    pub offered: bool,
    pub on: bool,
    pub prod: bool,
    pub prod_enter: bool,
}

impl Form {
    pub fn of(e: &Entry) -> Form {
        let Some(y) = said(e) else {
            return Form::default();
        };
        Form {
            on: true,
            setting: y.setting,
            prod: y.prod.then(|| y.address.clone()),
            prod_enter: y.prod_enter.then_some(y.address),
        }
    }
}

impl SessionEditor {
    /// As the pane will be guarded: Telnet through a PROD session is PROD, too.
    fn idle_prod(&self) -> bool {
        let via = || self.via_session().is_some_and(|h| h.prod);
        self.editor_prod() || (self.kind == Kind::Telnet && via())
    }

    pub(super) fn idle_shape(&self) -> IdleShape {
        let offered = matches!(self.kind, Kind::Ssh | Kind::Telnet | Kind::Serial)
            && Policy::current().allows(self.idle_prod());
        let on = offered && self.idle.on;
        let prod = on && self.idle_prod();
        IdleShape {
            offered,
            on,
            prod,
            prod_enter: prod && self.idle.setting.keys == Keys::Enter,
        }
    }

    /// The address as the fields have it now; what can't be saved has none.
    fn idle_address(&self, cx: &App) -> Option<String> {
        self.build(cx).ok().map(|e| address(&e))
    }

    /// What Save writes down for `e`, or what is missing.
    pub(crate) fn idle_yes(&self, e: &Entry) -> Result<Option<Yes>, String> {
        if !self.idle.on || !fits(e) {
            return Ok(None);
        }
        let prod = self.idle_prod();
        let address = address(e);
        let same = |a: &Option<String>| a.as_ref() == Some(&address);
        let enter = self.idle.setting.keys == Keys::Enter;
        let (yes, yes_enter) = (same(&self.idle.prod), same(&self.idle.prod_enter));
        if Policy::current().tighten(self.idle.setting, prod).is_none() {
            return Err(tr!("Anti-idle is locked by your administrator's policy").into());
        }
        if prod && !yes {
            return Err(tr!(
                safety,
                "This is a PROD session: anti-idle needs its own yes, on the Terminal page"
            )
            .into());
        }
        if prod && enter && !yes_enter {
            return Err(tr!(
                safety,
                "This is a PROD session: pressing Enter by itself needs a second yes, on the Terminal page"
            )
            .into());
        }
        Ok(Some(Yes {
            prod: prod && yes,
            prod_enter: prod && enter && yes_enter,
            setting: self.idle.setting,
            address,
        }))
    }

    pub(super) fn idle_rows(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let shape = self.idle_shape();
        let locked = !Policy::current().allows(self.idle_prod());
        if locked && matches!(self.kind, Kind::Ssh | Kind::Telnet | Kind::Serial) {
            let why = tr!("Anti-idle is locked by your administrator's policy");
            return Some(Self::hint_line(why).into_any_element());
        }
        if !shape.offered {
            return None;
        }
        let tick = self.checkbox(
            Check::Idle,
            shape.on,
            tr!("Press a key when nothing happens, so the device doesn't end the session"),
            None,
            |t| t.idle.on = !t.idle.on,
            cx,
        );
        let g = div()
            .flex()
            .flex_col()
            .gap_1()
            .child(Self::row(tr!("Anti-idle"), tick, None));
        if !shape.on {
            return Some(g.into_any_element());
        }
        let policy = Policy::current();
        let hours: Vec<(u8, &'static str)> = HOURS
            .into_iter()
            .zip(HOUR_NAMES)
            .filter(|(h, _)| policy.max_hours.is_none_or(|m| *h <= m))
            .collect();
        let mut keys = vec![(Keys::SpaceBackspace, tr!("Space and Backspace"))];
        if !policy.forbid_enter {
            keys.push((Keys::Enter, tr!(ctx = "key", "Enter")));
        }
        let s = self.idle.setting;
        let minutes = self.chip_row(
            Group::IdleMinutes,
            &MINUTES,
            s.minutes,
            |t, v| t.idle.setting.minutes = v,
            cx,
        );
        let keys = self.chip_row(
            Group::IdleKeys,
            &keys,
            s.keys,
            |t, v| t.idle.setting.keys = v,
            cx,
        );
        let hours = self.chip_row(
            Group::IdleHours,
            &hours,
            s.hours,
            |t, v| t.idle.setting.hours = v,
            cx,
        );
        let host = self.text(&self.host, cx);
        let at = self.idle_address(cx);
        let given = |a: &Option<String>| a.is_some() && *a == at;
        let (yes, yes_enter) = (given(&self.idle.prod), given(&self.idle.prod_enter));
        let to = at.clone();
        Some(
            g.child(Self::row(tr!("After minutes without a key"), minutes, None))
                .child(Self::row(tr!("What is pressed"), keys, None))
                .child(Self::row(tr!("Ends after hours without you"), hours, None))
                .child(Self::hint_line(tr!(
                    "Only at the prompt that three commands in a row were typed at, with nothing behind it. This setting stays on this computer."
                )))
                .child(
                    Self::hint_line(tr!(
                        safety,
                        "This device logs idle sessions out on purpose. Keeping it awake leaves an open session on this computer. Your organisation's rules may forbid that."
                    ))
                    .debug_selector(|| "editor-idle-warning".into())
                    .text_color(c(color::WARN)),
                )
                .child(Self::hint_line(tr!(
                    "In configuration mode it can hold the device's lock on the configuration for hours."
                )))
                .when(s.keys == Keys::Enter, |d| {
                    d.child(
                        Self::hint_line(tr!(
                            safety,
                            "If the device asks a question at that moment, Enter is the answer."
                        ))
                        .debug_selector(|| "editor-idle-enter".into())
                        .text_color(c(color::WARN)),
                    )
                })
                .when(shape.prod, |d| {
                    d.child(Self::row(
                        "PROD", // l10n: not-ui a plate: English in every language
                        self.checkbox(
                            Check::IdleProd,
                            yes,
                            tr!(safety, "Yes, also on this PROD host"),
                            None,
                            move |t| t.idle.prod = to.clone().filter(|_| !yes),
                            cx,
                        ),
                        None,
                    ))
                })
                .when(shape.prod_enter, |d| {
                    d.child(Self::row(
                        "PROD", // l10n: not-ui a plate: English in every language
                        self.checkbox(
                            Check::IdleProdEnter,
                            yes_enter,
                            tr!(safety, "Yes, press Enter there by itself"),
                            None,
                            move |t| t.idle.prod_enter = at.clone().filter(|_| !yes_enter),
                            cx,
                        ),
                        None,
                    ))
                })
                .when(shape.prod, |d| {
                    d.child(
                        Self::hint_line(tr!(safety, "The host: {host}", host = host))
                            .debug_selector(|| "editor-idle-host".into()),
                    )
                })
                .into_any_element(),
        )
    }
}

#[cfg(test)]
#[path = "idle_tests.rs"]
mod tests;
