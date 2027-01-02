//! rlogin and rsh of a session (PROTO-101). They have no tile of their own: they are choices under Telnet, and only where
//! Settings allow them, or for a session that is one already.

use super::*;
use crate::rlogin::Plan;
use myxterm_sessions::rlogin::{RloginOptions, SendSize};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Protocol {
    Telnet,
    Rlogin,
    Rsh,
}

/// What the switch for a production host is about: host, port, the user, this side's name, the command and the way. As
/// typed, so any change of it turns the switch off.
type Bound = (
    String,
    String,
    String,
    String,
    Option<String>,
    Option<String>,
);

pub(super) struct RloginForm {
    /// Settings allow it (read once: the editor is a sheet over everything else).
    pub(super) allowed: bool,
    pub(super) rsh: bool,
    pub(super) port: Entity<TextInput>,
    pub(super) local_user: Entity<TextInput>,
    pub(super) command: Entity<TextInput>,
    pub(super) size: SendSize,
    /// "Allow for this production host" is on for exactly this.
    prod_for: Option<Bound>,
}

/// The place of "xterm" in [`myxterm_sessions::TERM_CHOICES`]: what rlogin sends unless something else is chosen.
const XTERM: usize = 1;

pub(super) fn term_pick_of(e: &Entry) -> (TermPick, String) {
    if e.kind == Kind::Rlogin && e.term.is_none() {
        return (TermPick::Preset(XTERM), String::new());
    }
    super::term_pick_of(e.term.as_deref())
}

impl RloginForm {
    pub(super) fn new(
        e: &Entry,
        mut field: impl FnMut(&str, &str, usize) -> Entity<TextInput>,
    ) -> RloginForm {
        let port = (e.port.filter(|_| e.kind == Kind::Rlogin)).map(|p| p.to_string());
        RloginForm {
            allowed: crate::rlogin::rlogin_rsh_allowed(),
            rsh: e.kind == Kind::Rlogin && e.rlogin.command().is_some(),
            port: field("513 / 514", port.as_deref().unwrap_or(""), 5),
            local_user: field(
                tr!("the same as the user name"),
                e.rlogin.local_user.as_deref().unwrap_or(""),
                255,
            ),
            command: field(
                "uptime", // l10n: not-ui an example command
                e.rlogin.command.as_deref().unwrap_or(""),
                4096,
            ),
            size: e.rlogin.size,
            prod_for: None,
        }
    }
}

impl SessionEditor {
    pub(super) fn protocol_shown(&self) -> bool {
        self.kind == Kind::Rlogin || (self.kind == Kind::Telnet && self.rlogin.allowed)
    }

    fn protocol(&self) -> Protocol {
        match (self.kind, self.rlogin.rsh) {
            (Kind::Rlogin, true) => Protocol::Rsh,
            (Kind::Rlogin, false) => Protocol::Rlogin,
            _ => Protocol::Telnet,
        }
    }

    fn set_protocol(&mut self, p: Protocol, cx: &mut Context<Self>) {
        self.rlogin.rsh = p == Protocol::Rsh;
        self.set_kind(
            match p {
                Protocol::Telnet => Kind::Telnet,
                Protocol::Rlogin | Protocol::Rsh => Kind::Rlogin,
            },
            cx,
        );
        self.error = None;
        cx.notify();
    }

    /// Each kind starts with its own usual terminal type; one that was chosen stays.
    pub(super) fn usual_term(&mut self, from: Kind, to: Kind) {
        self.term_pick = match (self.term_pick, from == Kind::Rlogin, to == Kind::Rlogin) {
            (TermPick::Preset(0), false, true) => TermPick::Preset(XTERM),
            (TermPick::Preset(XTERM), true, false) => TermPick::Preset(0),
            (p, ..) => p,
        };
    }

    fn bound(&self, cx: &App) -> Bound {
        let text = |f: &Entity<TextInput>| self.text(f, cx).trim().to_string();
        (
            text(&self.host).to_lowercase(),
            text(&self.rlogin.port),
            text(&self.user),
            text(&self.rlogin.local_user),
            self.rlogin.rsh.then(|| text(&self.rlogin.command)),
            self.tunnel_via.clone(),
        )
    }

    /// The switch for this production host is on, and nothing it stands for was changed since.
    pub(crate) fn rlogin_prod(&self, cx: &App) -> bool {
        self.kind == Kind::Rlogin && self.rlogin.prod_for.as_ref() == Some(&self.bound(cx))
    }

    /// What this computer has recorded for the session as it was saved.
    pub(crate) fn set_rlogin_prod(&mut self, on: bool, cx: &App) {
        self.rlogin.prod_for = on.then(|| self.bound(cx));
    }

    pub(super) fn rlogin_prod_shown(&self) -> bool {
        self.kind == Kind::Rlogin
            && (self.editor_prod() || self.via_session().is_some_and(|h| h.prod))
    }

    pub(super) fn build_rlogin(&self, e: &mut Entry, cx: &App) -> Result<(), String> {
        e.host = self.text(&self.host, cx).trim().to_string();
        if e.host.is_empty() {
            return Err(tr!("host is required").into());
        }
        if !connect::valid_host(&e.host) {
            return Err(tr!("invalid host `{host}`", host = e.host));
        }
        e.user = none_if_empty(self.text(&self.user, cx).trim().to_string());
        if e.user.is_none() {
            return Err(tr!("rlogin and rsh need the user name on the server").into());
        }
        let command = self
            .rlogin
            .rsh
            .then(|| self.text(&self.rlogin.command, cx).trim().to_string());
        if command.as_deref() == Some("") {
            return Err(tr!("rsh needs a command; without one, choose rlogin").into());
        }
        e.rlogin = RloginOptions {
            local_user: none_if_empty(self.text(&self.rlogin.local_user, cx).trim().to_string()),
            command,
            size: self.rlogin.size,
        };
        let usual = e.rlogin.default_port();
        e.port = parse_num::<u16>(
            tr!(ctx = "field named in an error", "port"),
            &self.text(&self.rlogin.port, cx),
        )?
        .filter(|p| *p != usual);
        if e.port == Some(0) {
            return Err(tr!("port must be 1–65535").into());
        }
        // "xterm" is what is sent when nothing is written.
        e.term = match self.term_pick {
            TermPick::Preset(XTERM) => None,
            TermPick::Preset(0) => Some(myxterm_sessions::DEFAULT_TERM.into()),
            _ => e.term.take(),
        };
        e.jump = None;
        e.identity_file = None;
        e.credential = None;
        e.ssh = Default::default();
        e.desktop = myxterm_sessions::DesktopOptions {
            tunnel_via: self.tunnel_via.clone(),
            ..Default::default()
        };
        // The names, the command and the terminal type, as they are checked before they are sent.
        let mut direct = e.clone();
        direct.desktop.tunnel_via = None;
        Plan::of(&direct, &[])?;
        e.name = none_if_empty(self.text(&self.name, cx)).unwrap_or_else(|| {
            let how = if self.rlogin.rsh { "rsh" } else { "rlogin" };
            format!("{how} {}", e.host)
        });
        Ok(())
    }

    /// "Telnet / rlogin / rsh", under the type row.
    pub(super) fn protocol_choice(&self, cx: &mut Context<Self>) -> gpui::Div {
        let on = self.protocol();
        let items = [
            (Protocol::Telnet, "Telnet"), // l10n: not-ui protocol name
            (Protocol::Rlogin, "rlogin"), // l10n: not-ui protocol name
            (Protocol::Rsh, "rsh"),       // l10n: not-ui protocol name
        ]
        .into_iter()
        .map(|(p, text)| {
            (
                Self::chip(
                    SharedString::from(format!("protocol-{text}")),
                    text.to_string(),
                    p == on,
                    cx,
                ),
                p == on,
                pick(move |this, _, cx| this.set_protocol(p, cx)),
            )
        })
        .collect();
        div()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .child(Self::label(tr!("Protocol")))
            .child(self.choices(
                Group::Cleartext,
                div().flex().flex_wrap().gap_1(),
                items,
                cx,
            ))
    }

    pub(super) fn rlogin_basic(&self, cx: &mut Context<Self>) -> gpui::Div {
        let rsh = self.rlogin.rsh;
        let warn = |text: String| {
            div()
                .flex()
                .items_start()
                .gap_1()
                .text_size(px(size::UI_SECONDARY))
                .text_color(c(color::WARN))
                .child(
                    div()
                        .flex_none()
                        .pt(px(2.0))
                        .child(icon("lock", 12.0, color::WARN)),
                )
                .child(div().flex_1().min_w_0().child(text))
        };
        let small = |text: &'static str| {
            div()
                .text_size(px(size::UI_SECONDARY))
                .text_color(c(color::TEXT_TERTIARY))
                .child(text)
        };
        let mut text: String = tr!(
            safety,
            "Nothing is encrypted and nothing proves the server: the names, everything you type, passwords included, and everything shown can be read and changed on the way. Use SSH where the device has it."
        )
        .into();
        if rsh {
            text.push(' ');
            text.push_str(tr!(
                "rsh runs this one command and shows its output, errors included. It gets no input, and Ctrl+C doesn't reach it: after you close the tab it may still be running."
            ));
        }
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .gap_3()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(self.field(tr!("Remote host *"), Field::Host)),
                    )
                    .child(div().w(px(150.0)).flex_none().child(self.field(
                        tr!(ctx = "session editor", "Username"),
                        Field::User,
                    )))
                    .child(div().w(px(84.0)).flex_none().child(self.field(
                        tr!(ctx = "session editor", "Port"),
                        Field::RloginPort,
                    ))),
            )
            .when(rsh, |d| {
                d.child(self.field(tr!("Command *"), Field::RloginCommand))
            })
            .child(self.field(
                tr!("User name on this computer, as the server is told"),
                Field::RloginLocalUser,
            ))
            .when(!rsh, |d| {
                d.child(self.chip_group(
                    Group::RloginSize,
                    tr!("Send the window size"),
                    &[
                        (SendSize::Auto, tr!("When the server asks")),
                        (SendSize::AtStart, tr!("At the start")),
                        (SendSize::Never, tr!("Never")),
                    ],
                    self.rlogin.size,
                    |t, v| t.rlogin.size = v,
                    cx,
                ))
            })
            .child(self.via_row(cx))
            .when(self.tunnel_via.is_some(), |d| {
                d.child(small(tr!(
                    safety,
                    "Through SSH only the way from that server on is readable. The connection comes from an ordinary port there, which strict servers refuse, and from that server's address: everybody on it is trusted like you. The window size is sent at the start."
                )))
            })
            .child(warn(text))
            .when(!self.rlogin.allowed, |d| {
                d.child(warn(
                    tr!("rlogin and rsh are turned off on this computer, so this session doesn't open. Settings > Hosts > \"Allow rlogin and rsh\" turns them on.").into(),
                ))
            })
            .when(self.rlogin_prod_shown(), |d| {
                let on = self.rlogin_prod(cx);
                let bound = self.bound(cx);
                d.child(self.checkbox(
                    Check::RloginProd,
                    on,
                    tr!("Allow for this production host"),
                    Some(tr!(
                        safety,
                        "everything you type there, passwords included, can be read and changed on the way; this computer only, until host, port, names, command or way change"
                    )),
                    move |t| t.rlogin.prod_for = (!on).then(|| bound.clone()),
                    cx,
                ))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{TestAppContext, VisualTestContext};

    fn open<'a>(
        e: &Entry,
        cx: &'a mut TestAppContext,
    ) -> (Entity<SessionEditor>, &'a mut VisualTestContext) {
        let e = e.clone();
        cx.add_window_view(|window, cx| {
            SessionEditor::new(Some(&e), Vec::new(), Vec::new(), Vec::new(), window, cx)
        })
    }

    fn session(kind: Kind) -> Entry {
        Entry {
            kind,
            ..myxterm_sessions::entry("old", "192.0.2.1", Some("oper"), None)
        }
    }

    fn stops(ed: &Entity<SessionEditor>, cx: &mut VisualTestContext) -> Vec<Stop> {
        ed.read_with(cx, |ed, cx| tab_order(&ed.shape(cx)))
    }

    #[gpui::test]
    fn the_choice_shows_only_where_it_is_allowed(cx: &mut TestAppContext) {
        let (ed, cx) = open(&session(Kind::Telnet), cx);
        assert!(!stops(&ed, cx).contains(&Group::Cleartext.into()));
        crate::rlogin::set_switch(true);
        let (ed, cx) = open(&session(Kind::Telnet), cx);
        let o = stops(&ed, cx);
        assert!(o.contains(&Group::Cleartext.into()) && !o.contains(&Field::RloginPort.into()));

        ed.update(cx, |ed, cx| ed.set_protocol(Protocol::Rsh, cx));
        let o = stops(&ed, cx);
        assert!(o.contains(&Field::RloginCommand.into()) && !o.contains(&Group::RloginSize.into()));
        ed.read_with(cx, |ed, cx| ed.build(cx).unwrap_err());
        ed.update(cx, |ed, cx| ed.set_protocol(Protocol::Rlogin, cx));
        let o = stops(&ed, cx);
        assert!(!o.contains(&Field::RloginCommand.into()) && o.contains(&Group::RloginSize.into()));
        let e = ed.read_with(cx, |ed, cx| ed.build(cx)).unwrap();
        assert_eq!((e.kind, e.port, &e.term), (Kind::Rlogin, None, &None));
        assert_eq!(e.rlogin, RloginOptions::default());

        // Back to Telnet: nothing of it stays, and Telnet's usual terminal type is back.
        ed.update(cx, |ed, cx| ed.set_protocol(Protocol::Telnet, cx));
        let e = ed.read_with(cx, |ed, cx| ed.build(cx)).unwrap();
        assert_eq!((e.kind, &e.term), (Kind::Telnet, &None));
        assert_eq!(ed.read_with(cx, |ed, _| ed.term_pick), TermPick::Preset(0));
    }

    /// A session that is one already opens in the editor also where Settings don't allow it, and is kept as it is.
    #[gpui::test]
    fn what_is_saved_comes_back_the_same(cx: &mut TestAppContext) {
        let mut e = session(Kind::Rlogin);
        e.port = Some(2514);
        e.term = Some("vt100".into());
        e.rlogin = RloginOptions {
            local_user: Some("ann".into()),
            command: Some("df -k".into()),
            size: SendSize::Never,
        };
        let (ed, cx) = open(&e, cx);
        assert!(stops(&ed, cx).contains(&Group::Cleartext.into()));
        let built = ed.read_with(cx, |ed, cx| ed.build(cx)).unwrap();
        assert_eq!(
            (built.port, &built.term, &built.rlogin),
            (e.port, &e.term, &e.rlogin)
        );
        // The usual port isn't written.
        ed.update(cx, |ed, cx| {
            ed.rlogin.port.update(cx, |i, cx| i.set_text("514", cx))
        });
        let built = ed.read_with(cx, |ed, cx| ed.build(cx)).unwrap();
        assert_eq!(built.port, None);
        for bad in ["-froot", ""] {
            ed.update(cx, |ed, cx| ed.user.update(cx, |i, cx| i.set_text(bad, cx)));
            assert!(ed.read_with(cx, |ed, cx| ed.build(cx)).is_err(), "{bad:?}");
        }
    }

    /// R-M5: the switch is about this host, port, names, command and way.
    #[gpui::test]
    fn the_production_switch_turns_itself_off_after_a_change(cx: &mut TestAppContext) {
        let mut e = session(Kind::Rlogin);
        let (ed, cx) = open(&e, cx);
        assert!(!stops(&ed, cx).contains(&Check::RloginProd.into()));
        e.environment = Some("prod".into());
        let (ed, cx) = open(&e, cx);
        assert!(stops(&ed, cx).contains(&Check::RloginProd.into()));
        let on = |ed: &Entity<SessionEditor>, cx: &mut VisualTestContext| {
            ed.read_with(cx, |ed, cx| ed.rlogin_prod(cx))
        };
        assert!(!on(&ed, cx), "never on by itself");
        ed.update(cx, |ed, cx| ed.set_rlogin_prod(true, cx));
        assert!(on(&ed, cx));
        ed.update(cx, |ed, cx| {
            ed.host.update(cx, |i, cx| i.set_text("192.0.2.2", cx))
        });
        assert!(!on(&ed, cx));
        ed.update(cx, |ed, cx| {
            ed.host.update(cx, |i, cx| i.set_text("192.0.2.1", cx))
        });
        assert!(on(&ed, cx), "typed back");
        ed.update(cx, |ed, cx| ed.set_protocol(Protocol::Rsh, cx));
        assert!(!on(&ed, cx));
    }
}
