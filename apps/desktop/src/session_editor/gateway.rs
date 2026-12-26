//! "Through a Remote Desktop Gateway" of an RDP session (PROTO-106). Its password is asked, and saved, on the tab's
//! sign-in card: only there does MyXterm know which gateway takes it.

use super::*;
use myxterm_sessions::{RDP_GATEWAY_PORT, RdpGateway};

pub(super) struct GatewayForm {
    pub(super) on: bool,
    pub(super) same_user: bool,
    pub(super) host: Entity<TextInput>,
    pub(super) port: Entity<TextInput>,
    pub(super) user: Entity<TextInput>,
}

impl GatewayForm {
    pub(super) fn new(
        saved: Option<&RdpGateway>,
        mut field: impl FnMut(&str, &str, usize) -> Entity<TextInput>,
    ) -> GatewayForm {
        let text = |s: Option<&str>| s.unwrap_or("").to_string();
        let port = saved.and_then(|g| g.port).map(|p| p.to_string());
        GatewayForm {
            on: saved.is_some(),
            same_user: saved.is_some_and(|g| g.same_user),
            host: field(
                "rdgw.example.com", // l10n: not-ui an example address
                &text(saved.map(|g| g.host.as_str())),
                253,
            ),
            port: field("443", &text(port.as_deref()), 5),
            user: field(
                tr!("User name (DOMAIN\\user or user@domain)"),
                &text(saved.and_then(|g| g.user.as_deref())),
                256,
            ),
        }
    }
}

impl SessionEditor {
    /// The gateway the form describes. A password saved for another gateway doesn't come along.
    pub(super) fn build_gateway(&self, cx: &App) -> Result<Option<RdpGateway>, String> {
        let f = &self.gateway;
        if !f.on {
            return Ok(None);
        }
        if self.tunnel_via.is_some() {
            return Err(tr!(
                "Choose one way to the computer: a Remote Desktop Gateway or an SSH tunnel."
            )
            .into());
        }
        let mut g = RdpGateway {
            host: self.text(&f.host, cx).trim().to_string(),
            port: parse_num::<u16>(tr!("gateway port"), &self.text(&f.port, cx))?
                .filter(|p| *p != RDP_GATEWAY_PORT),
            same_user: f.same_user,
            user: none_if_empty(self.text(&f.user, cx)).filter(|_| !f.same_user),
            credential: None,
        };
        if g.host.is_empty() {
            return Err(tr!("Type the gateway's address.").into());
        }
        let user_ok = (g.user.as_deref()).is_none_or(crate::remote_desktop::valid_desktop_user);
        if g.validate().is_err() || !user_ok {
            return Err(tr!("The gateway's address, port or user name can't be used.").into());
        }
        let was = self.base.desktop.gateway.as_ref();
        g.credential = was
            .filter(|w| !g.same_user && w.address() == g.address() && w.user == g.user)
            .and_then(|w| w.credential.clone());
        Ok(Some(g))
    }

    pub(super) fn gateway_group(&self, cx: &mut Context<Self>) -> gpui::Div {
        let f = &self.gateway;
        let small = |text: &'static str| {
            div()
                .text_size(px(size::UI_SECONDARY))
                .text_color(c(color::TEXT_TERTIARY))
                .child(text)
        };
        let d = div().flex().flex_col().gap(px(4.0)).child(self.checkbox(
            Check::Gateway,
            f.on,
            tr!("Through a Remote Desktop Gateway"),
            None,
            |t| t.gateway.on = !t.gateway.on,
            cx,
        ));
        if !f.on {
            return d;
        }
        d.child(
            div()
                .flex()
                .gap_3()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(self.field(tr!("Gateway *"), Field::GatewayHost)),
                )
                .child(div().w(px(76.0)).flex_none().child(self.field(
                    tr!(ctx = "session editor", "Port"),
                    Field::GatewayPort,
                ))),
        )
        .child(self.checkbox(
            Check::GatewaySame,
            f.same_user,
            tr!("Sign in to the gateway as the same user as on the computer"),
            Some(tr!(
                safety,
                "the computer's password is sent to the gateway too"
            )),
            |t| t.gateway.same_user = !t.gateway.same_user,
            cx,
        ))
        .when(!f.same_user, |d| {
            d.child(self.field(tr!("User name on the gateway"), Field::GatewayUser))
        })
        .child(small(tr!(
            "The gateway has to accept a user name and a password (NTLM) over WebSocket. Gateways that need Kerberos, a smart card, Microsoft Entra ID or a second factor don't work. The password is asked in the tab."
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{TestAppContext, VisualTestContext};

    /// PROTO-106: the fields come back as saved, and a password saved for one gateway never moves to another one,
    /// another user or the other way of signing in.
    #[gpui::test]
    fn a_saved_password_stays_with_its_gateway(cx: &mut TestAppContext) {
        let mut e = myxterm_sessions::entry("desk", "desk01.lab.example", Some("me"), None);
        e.kind = Kind::Rdp;
        let gateway = RdpGateway {
            host: "gw.lab.example".into(),
            port: Some(8443),
            same_user: false,
            user: Some("LAB\\edge".into()),
            credential: Some("c-gw".into()),
        };
        e.desktop.gateway = Some(gateway.clone());
        let (ed, cx) = cx.add_window_view(|window, cx| {
            SessionEditor::new(Some(&e), Vec::new(), Vec::new(), Vec::new(), window, cx)
        });
        let built = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| ed.read(cx).build(cx))
                .map(|e| e.desktop.gateway)
        };
        let set =
            |f: fn(&SessionEditor) -> &Entity<TextInput>, t: &str, cx: &mut VisualTestContext| {
                cx.update(|_, cx| {
                    let field = f(ed.read(cx)).clone();
                    field.update(cx, |i, cx| i.set_text(t, cx));
                })
            };
        let credential =
            |cx: &mut VisualTestContext| built(cx).expect("valid").expect("gateway").credential;
        assert_eq!(built(cx), Ok(Some(gateway)));
        for (f, other, was) in [
            (
                (|e| &e.gateway.host) as fn(&SessionEditor) -> &Entity<TextInput>,
                "gw2.lab.example",
                "GW.lab.example",
            ),
            (|e| &e.gateway.port, "443", "8443"),
            (|e| &e.gateway.user, "LAB\\other", "LAB\\edge"),
        ] {
            set(f, other, cx);
            assert_eq!(credential(cx), None, "{other}");
            set(f, was, cx);
            assert_eq!(credential(cx).as_deref(), Some("c-gw"), "{was}");
        }
        ed.update(cx, |e, _| e.gateway.same_user = true);
        assert_eq!(credential(cx), None);
        for bad in ["", "-x", "a b", "gw/x"] {
            set(|e| &e.gateway.host, bad, cx);
            assert!(built(cx).is_err(), "{bad:?}");
        }
        set(|e| &e.gateway.host, "gw.lab.example", cx);
        ed.update(cx, |e, _| e.tunnel_via = Some("hop".into()));
        assert!(built(cx).is_err(), "one way, not two");
        ed.update(cx, |e, _| e.gateway.on = false);
        assert_eq!(built(cx), Ok(None));
        ed.update(cx, |e, _| {
            e.gateway.on = true;
            e.tunnel_via = None;
            e.kind = Kind::Vnc;
        });
        assert_eq!(built(cx), Ok(None), "not for VNC");
    }
}
