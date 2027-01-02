//! "Agent forwarding" in the session's Advanced page (SSH-017, issue #521): how, and with which keys.

use super::{Check, Field, Group, SessionEditor};
use crate::theme::{c, color, size};
use gpui::{Context, div, prelude::*, px};
use myxterm_l10n::tr;
use myxterm_sessions::{ALL_AGENT_KEYS, AgentKeys, AgentUse, Engine, SshOptions};

/// Which keys the server may see and use.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum Which {
    #[default]
    SignedIn,
    Chosen,
    All,
}

#[derive(Debug, Clone, Copy, Default)]
pub(super) struct AgentForm {
    pub(super) on: bool,
    /// As the session has it: without it, the built-in engine asks and the system's ssh doesn't.
    how: Option<AgentUse>,
    which: Which,
}

impl AgentForm {
    pub(super) fn of(o: &SshOptions) -> AgentForm {
        AgentForm {
            on: o.agent_forwarding,
            how: o.agent_forwarding_use,
            which: match &o.agent_forwarding_keys[..] {
                [] => Which::SignedIn,
                [all] if all == ALL_AGENT_KEYS => Which::All,
                _ => Which::Chosen,
            },
        }
    }

    fn asks(&self, engine: Engine) -> bool {
        match self.how {
            Some(h) => h == AgentUse::Ask,
            None => engine == Engine::Builtin,
        }
    }

    pub(super) fn chosen(&self) -> bool {
        self.on && self.which == Which::Chosen
    }

    /// Into the session. `keys`: the text of the field.
    pub(super) fn build(
        &self,
        o: &mut SshOptions,
        engine: Engine,
        keys: &str,
    ) -> Result<(), String> {
        o.no_agent_forwarding();
        if !self.on {
            return Ok(());
        }
        o.agent_forwarding = true;
        // The word is written for a session that asks, so that no computer with the system's ssh hands the agent on.
        o.agent_forwarding_use = match self.how {
            None if engine == Engine::Builtin => Some(AgentUse::Ask),
            h => h,
        };
        o.agent_forwarding_keys = match self.which {
            Which::SignedIn => Vec::new(),
            Which::All => vec![ALL_AGENT_KEYS.into()],
            Which::Chosen => myxterm_sessions::parse_agent_keys(keys).map_err(|bad| match bad {
                None => tr!("agent forwarding: no key is chosen").to_string(),
                Some(k) => tr!(
                    "agent forwarding: \u{201c}{key}\u{201d} is no fingerprint (ssh-add -l shows them: SHA256:…)",
                    key = k
                ),
            })?,
        };
        Ok(())
    }
}

/// The keys in the field, as saved.
pub(super) fn keys_text(o: &SshOptions) -> String {
    match o.agent_forward().map(|f| f.keys) {
        Some(AgentKeys::Only(k)) => k.join(" "),
        _ => String::new(),
    }
}

/// What an edit widens, for the second Save on PROD: the switch, the question, the keys (review M11). English, like the
/// rest of that list.
pub(super) fn widened(old: &SshOptions, new: &SshOptions) -> Vec<String> {
    let how = |o: &SshOptions| match o.agent_forwarding {
        false => "off",
        true if AgentForm::of(o).asks(o.engine()) => "ask",
        true => "without asking",
    };
    let mut out = Vec::new();
    if how(new) != how(old) && how(new) != "off" && how(old) != "without asking" {
        out.push(format!("agent forwarding: {} → {}", how(old), how(new))); // l10n: not-ui change list: an English diff
    }
    if let (Some(a), Some(b)) = (old.agent_forward(), new.agent_forward()) {
        let wider = match (&a.keys, &b.keys) {
            (AgentKeys::All, _) => false,
            (AgentKeys::Only(a), AgentKeys::Only(b)) => b.iter().any(|k| !a.contains(k)),
            // Which key signs in isn't known here.
            (a, b) => a != b,
        };
        if wider {
            out.push("agent forwarding: other keys".into()); // l10n: not-ui change list: an English diff
        }
    }
    out
}

impl SessionEditor {
    pub(super) fn agent_switch(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        self.checkbox(
            Check::Agent,
            self.agent.on,
            tr!("Agent forwarding"),
            Some(tr!("the remote host can use your keys while connected")),
            |t| t.agent.on = !t.agent.on,
            cx,
        )
    }

    pub(super) fn agent_group(&self, cx: &mut Context<Self>) -> gpui::Div {
        let line = |text: &'static str, warn: bool| {
            div()
                .text_size(px(size::UI_SECONDARY))
                .text_color(c(if warn {
                    color::WARN
                } else {
                    color::TEXT_TERTIARY
                }))
                .child(text)
        };
        let system = self.engine == Engine::System;
        let asks = self.agent.asks(self.engine);
        let how = self.chip_row(
            Group::AgentHow,
            &[
                (
                    AgentUse::Ask,
                    tr!(ctx = "agent forwarding", "Ask before each use"),
                ),
                (
                    AgentUse::Always,
                    tr!(ctx = "agent forwarding", "Without asking"),
                ),
            ],
            if asks {
                AgentUse::Ask
            } else {
                AgentUse::Always
            },
            |t, v| t.agent.how = Some(v),
            cx,
        );
        let which = self.chip_row(
            Group::AgentKeys,
            &[
                (
                    Which::SignedIn,
                    tr!(ctx = "agent forwarding", "The key that signed in"),
                ),
                (Which::Chosen, tr!(ctx = "agent forwarding", "Chosen keys")),
                (Which::All, tr!(ctx = "agent forwarding", "All keys")),
            ],
            self.agent.which,
            |t, v| t.agent.which = v,
            cx,
        );
        let cannot = system && (asks || self.agent.which == Which::Chosen);
        // Another sentence: here "Without asking" is no way out.
        let prod = myxterm_sessions::is_prod_tag(self.env.as_deref());
        div()
            .pl(px(162.0))
            .py_1()
            .flex()
            .flex_col()
            .gap_1()
            .child(line(
                tr!(
                    safety,
                    "The server can use the keys in your SSH agent while you are connected: sign in to other computers as you, sign git commits. It can't copy them. Whoever is root there can do the same. To only pass through this server, use a jump host."
                ),
                true,
            ))
            .child(how)
            .when(asks && !system, |d| {
                d.child(line(
                    tr!(
                        safety,
                        "You see each use and where it goes. A server that has been taken over can wait for the moment when you expect a question."
                    ),
                    false,
                ))
            })
            .child(which)
            .when(self.agent.chosen(), |d| {
                d.child(self.input(Field::AgentKeys))
            })
            .when(system, |d| {
                d.child(line(
                    if prod {
                        tr!(
                            safety,
                            "This session is marked PROD: each use is asked for, and the system's ssh can't ask, so it won't connect. Turn on MyXterm's SSH engine below."
                        )
                    } else if cannot {
                        tr!(
                            safety,
                            "The system's ssh can't ask or choose keys, so this session won't connect. Turn on MyXterm's SSH engine below, or choose \u{201c}Without asking\u{201d} and not chosen keys."
                        )
                    } else {
                        tr!(
                            safety,
                            "The system's ssh can't ask or choose keys: it forwards all of them. With MyXterm's SSH engine you can be asked."
                        )
                    },
                    cannot || prod,
                ))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn built(f: &AgentForm, engine: Engine, keys: &str) -> SshOptions {
        let mut o = SshOptions::default();
        o.choose_engine(engine);
        f.build(&mut o, engine, keys).expect("builds");
        o
    }

    /// Opened and saved again nothing changes, except that a question becomes a written one.
    #[test]
    fn the_form_never_widens_what_it_was_given() {
        let key = format!("SHA256:{}", "a".repeat(43));
        for engine in [Engine::Builtin, Engine::System] {
            for how in [None, Some(AgentUse::Ask), Some(AgentUse::Always)] {
                for keys in [vec![], vec![ALL_AGENT_KEYS.into()], vec![key.clone()]] {
                    let mut old = SshOptions {
                        agent_forwarding: true,
                        agent_forwarding_use: how,
                        agent_forwarding_keys: keys,
                        ..SshOptions::default()
                    };
                    old.choose_engine(engine);
                    let new = built(&AgentForm::of(&old), engine, &keys_text(&old));
                    assert_eq!(widened(&old, &new), Vec::<String>::new());
                    assert_eq!(new.agent_forwarding_keys, old.agent_forwarding_keys);
                    if how.is_some() || engine == Engine::System {
                        assert_eq!(new, old);
                    } else {
                        assert_eq!(new.agent_forwarding_use, Some(AgentUse::Ask));
                    }
                }
            }
        }
        assert_eq!(
            built(&AgentForm::default(), Engine::Builtin, "x"),
            {
                let mut o = SshOptions::default();
                o.choose_engine(Engine::Builtin);
                o
            },
            "off leaves nothing behind"
        );
    }

    /// Review M11: Ask → On and more keys are changes of their own, though the switch itself doesn't move.
    #[test]
    fn widening_is_named() {
        let on = |how, keys: &[&str]| SshOptions {
            agent_forwarding: true,
            agent_forwarding_use: Some(how),
            agent_forwarding_keys: keys.iter().map(|k| k.to_string()).collect(),
            ..SshOptions::default()
        };
        let off = SshOptions::default();
        let ask = on(AgentUse::Ask, &[]);
        let always = on(AgentUse::Always, &[]);
        assert_eq!(widened(&off, &ask), ["agent forwarding: off → ask"]);
        assert_eq!(
            widened(&ask, &always),
            ["agent forwarding: ask → without asking"]
        );
        assert!(widened(&always, &ask).is_empty() && widened(&always, &off).is_empty());
        let (a, ab) = (on(AgentUse::Ask, &["a"]), on(AgentUse::Ask, &["a", "b"]));
        let all = on(AgentUse::Ask, &[ALL_AGENT_KEYS]);
        for (old, new, wider) in [
            (&a, &ab, true),
            (&ab, &a, false),
            (&ask, &all, true),
            (&all, &a, false),
            (&ask, &a, true),
        ] {
            assert_eq!(!widened(old, new).is_empty(), wider, "{old:?} {new:?}");
        }
    }

    #[test]
    fn chosen_keys_are_fingerprints() {
        let mut o = SshOptions::default();
        let f = AgentForm {
            on: true,
            how: None,
            which: Which::Chosen,
        };
        for bad in ["", "  ", "work laptop", "all", "SHA256:short"] {
            assert!(f.build(&mut o, Engine::Builtin, bad).is_err(), "{bad:?}");
        }
    }
}
