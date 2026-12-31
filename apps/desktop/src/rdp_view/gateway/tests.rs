//! The tab's side of a gateway, without a helper: what is asked, where each password goes, what is kept for whom.

use super::super::pane_ui_tests::{connected, sent};
use super::*;
use crate::workspace::hosts_ui_tests::in_profile;
use gpui::{Entity, TestAppContext, VisualTestContext};
use myxterm_rdp::Sequence;

type Tab = Entity<RdpView>;

const CHILD: &str = "rdp_view::gateway::tests::";

fn gateway(host: &str, same_user: bool) -> RdpGateway {
    RdpGateway {
        host: host.into(),
        same_user,
        user: (!same_user).then(|| "LAB\\edge".into()),
        ..RdpGateway::default()
    }
}

/// The sign-in card of a saved session behind a gateway.
fn card(g: RdpGateway, cx: &mut TestAppContext) -> (Tab, &mut VisualTestContext) {
    let (tab, _, cx) = connected(cx);
    let entry = cx.update(|_, cx| {
        let mut e = tab.read(cx).entry.clone();
        e.user = Some("me".into());
        e.desktop.gateway = Some(g);
        e
    });
    edit(&tab, &entry, cx);
    (tab, cx)
}

fn edit(tab: &Tab, entry: &Entry, cx: &mut VisualTestContext) {
    cx.update(|_, cx| {
        tab.update(cx, |v, cx| {
            v.phase = Phase::Card;
            v.set_entry(entry, cx);
            v.handed_for_test = Some(Vec::new());
        })
    });
    cx.run_until_parked();
}

fn view<R>(
    tab: &Tab,
    cx: &mut VisualTestContext,
    f: impl FnOnce(&mut RdpView, &mut Context<RdpView>) -> R,
) -> R {
    let r = cx.update(|_, cx| {
        tab.update(cx, |v, cx| {
            cx.notify();
            f(v, cx)
        })
    });
    cx.run_until_parked();
    r
}

fn type_in(tab: &Tab, gateway: &str, computer: &str, cx: &mut VisualTestContext) {
    view(tab, cx, |v, cx| {
        v.gateway
            .password
            .update(cx, |p, cx| p.set_for_test(gateway, cx));
        v.password.update(cx, |p, cx| p.set_for_test(computer, cx));
    });
}

/// What Connect does up to the helper's start, with the order check that a real connection has.
fn start(tab: &Tab, cx: &mut VisualTestContext) -> Result<GatewayRequest, String> {
    view(tab, cx, |v, cx| {
        let (pin, gateway_pin) = v.stored_pins()?;
        let request = v.gateway_request("me", gateway_pin, cx)?;
        v.gate = PasswordGate::new(v.source());
        v.connect_user = "me".into();
        v.phase = Phase::Connecting(Stage::Connecting);
        v.sequence = Some(Sequence::new(NlaPolicy::Require, pin).with_gateway(request.as_ref()));
        Ok(request.expect("a gateway"))
    })
}

fn events(tab: &Tab, events: Vec<Event>, cx: &mut VisualTestContext) {
    view(tab, cx, |v, cx| {
        v.took(events.into_iter().map(Update::Event).collect(), cx)
    });
}

fn handed(tab: &Tab, cx: &mut VisualTestContext) -> Vec<String> {
    view(tab, cx, |v, _| {
        std::mem::take(v.handed_for_test.as_mut().expect("in a test"))
    })
}

fn typed(tab: &Tab, cx: &mut VisualTestContext) -> (bool, bool) {
    view(tab, cx, |v, cx| {
        (
            !v.gateway.password.read(cx).is_empty(),
            !v.password.read(cx).is_empty(),
        )
    })
}

fn cert(n: u8) -> Box<CertInfo> {
    Box::new(CertInfo {
        subject: "CN=x".into(),
        issuer: "CN=x".into(),
        sans: Vec::new(),
        not_before: None,
        not_after: None,
        sha256: [n; 32],
        error: "unknown issuer".into(),
    })
}

fn limits(no_clipboard: bool, no_folders: bool, idle_minutes: u32) -> Event {
    Event::GatewayLimits(GatewayLimits {
        no_clipboard,
        no_folders,
        idle_minutes,
    })
}

const AT_GATEWAY: Event = Event::Stage(Stage::Gateway);
const ASK: Event = Event::NeedGatewayPassword { nonce: 1 };

/// The computer's half after the gateway let the user in.
fn signed_in() -> Vec<Event> {
    vec![
        Event::Stage(Stage::Tls),
        Event::NeedPassword {
            nonce: 2,
            nla: true,
        },
        Event::Stage(Stage::Authenticating),
        Event::Stage(Stage::Negotiating),
        Event::Connected {
            width: 1280,
            height: 720,
            nla: true,
        },
    ]
}

fn click(id: &'static str, cx: &mut VisualTestContext) {
    let at = cx.debug_bounds(id).expect(id).center();
    cx.simulate_click(at, gpui::Modifiers::none());
    cx.run_until_parked();
}

#[test]
fn each_password_goes_to_its_own_place() {
    in_profile(&format!("{CHILD}each_password_goes_to_its_own_place_child"));
}

/// Two passwords: each to its place, once, when that place asks; both fields are empty once the desktop is up. The
/// helper dials the gateway and gets the computer's name for it only.
#[gpui::test]
#[ignore = "run in a throw-away profile by the test of the same name"]
fn each_password_goes_to_its_own_place_child(cx: &mut TestAppContext) {
    let (tab, cx) = card(gateway("GW.lab.example", false), cx);
    assert!(start(&tab, cx).is_err(), "nothing typed");
    type_in(&tab, "for-gw", "for-pc", cx);
    let r = start(&tab, cx).expect("ready");
    assert_eq!(
        (r.host.as_str(), r.port, r.target_port, r.pin),
        ("GW.lab.example", 443, RDP_PORT, None)
    );
    assert_eq!((r.domain.as_str(), r.username.as_str()), ("LAB", "edge"));
    assert!(handed(&tab, cx).is_empty(), "nobody asked");
    events(&tab, vec![AT_GATEWAY, ASK], cx);
    assert_eq!(handed(&tab, cx), ["gateway: for-gw"]);
    events(&tab, vec![limits(false, false, 0)], cx);
    assert!(handed(&tab, cx).is_empty());
    events(&tab, signed_in(), cx);
    assert_eq!(handed(&tab, cx), ["computer: for-pc"]);
    assert_eq!(typed(&tab, cx), (false, false));
    let (address, marks) = view(&tab, cx, |v, _| (v.address(), v.gateway_marks().len()));
    assert_eq!(address, "GW.lab.example \u{203a} 192.0.2.10:3389");
    assert_eq!(marks, 0);
}

#[test]
fn the_same_password_goes_to_both_only_where_chosen() {
    in_profile(&format!("{CHILD}the_same_password_goes_to_both_child"));
}

/// "Same user": one password for both places. A first-use certificate of the computer in between doesn't lose it; a
/// refusal by the gateway does.
#[gpui::test]
#[ignore = "run in a throw-away profile by the_same_password_goes_to_both_only_where_chosen"]
fn the_same_password_goes_to_both_child(cx: &mut TestAppContext) {
    let (tab, cx) = card(gateway("gw.lab.example", true), cx);
    assert!(start(&tab, cx).is_err());
    type_in(&tab, "", "one-pw", cx);
    view(&tab, cx, |v, _| v.blank = true);
    assert!(
        start(&tab, cx).is_err(),
        "a gateway takes no blank password"
    );
    view(&tab, cx, |v, _| v.blank = false);
    let r = start(&tab, cx).expect("ready");
    assert_eq!(r.username, "me");
    events(
        &tab,
        vec![
            AT_GATEWAY,
            ASK,
            limits(false, false, 0),
            Event::Stage(Stage::Tls),
            Event::CertUntrusted(cert(9)),
        ],
        cx,
    );
    assert_eq!(handed(&tab, cx), ["gateway: one-pw"]);
    assert_eq!(typed(&tab, cx), (false, true), "for the next Connect");
    // Trust by its button: the card that comes back has the keyboard, so Enter connects.
    let trust = cx.debug_bounds("rdp-trust").expect("the button");
    cx.simulate_click(trust.center(), Default::default());
    cx.run_until_parked();
    let on = cx.update(|window, cx| tab.read(cx).card_focus_for_test(window, cx));
    assert_eq!(on, Some(CardStop::Password));
    start(&tab, cx).expect("ready");
    events(&tab, vec![AT_GATEWAY, ASK, limits(false, false, 0)], cx);
    events(&tab, signed_in(), cx);
    assert_eq!(handed(&tab, cx), ["gateway: one-pw", "computer: one-pw"]);
    assert_eq!(typed(&tab, cx), (false, false));

    view(&tab, cx, |v, _| v.phase = Phase::Card);
    type_in(&tab, "", "wrong", cx);
    start(&tab, cx).expect("ready");
    let refused = Event::Failed {
        kind: FailKind::Authentication,
        phase: FailPhase::Gateway,
        message: "401".into(),
    };
    events(&tab, vec![AT_GATEWAY, ASK, refused], cx);
    assert_eq!(typed(&tab, cx), (false, false));
    view(&tab, cx, |v, _| {
        assert!(!v.gate.rejected(), "the computer refused nothing");
        assert!(matches!(v.phase, Phase::Ended { error: true, .. }));
    });
}

#[test]
fn trust_is_kept_for_the_pair() {
    in_profile(&format!("{CHILD}trust_is_kept_for_the_pair_child"));
}

/// Certificates: the gateway's under its own scope, the computer's under this gateway. Neither answers for the other,
/// for the computer reached directly, or for one of that name behind another gateway.
#[gpui::test]
#[ignore = "run in a throw-away profile by the test of the same name"]
fn trust_is_kept_for_the_pair_child(cx: &mut TestAppContext) {
    let (tab, cx) = card(gateway("GW.lab.example", false), cx);
    type_in(&tab, "for-gw", "for-pc", cx);
    start(&tab, cx).expect("ready");
    events(
        &tab,
        vec![AT_GATEWAY, Event::GatewayCertUntrusted(cert(1))],
        cx,
    );
    assert!(
        handed(&tab, cx).is_empty(),
        "no password for an unknown gateway"
    );
    view(&tab, cx, |v, cx| v.trust(cx));
    assert_eq!(start(&tab, cx).expect("ready").pin, Some([1; 32]));
    events(
        &tab,
        vec![
            AT_GATEWAY,
            ASK,
            limits(false, false, 0),
            Event::Stage(Stage::Tls),
            Event::CertUntrusted(cert(2)),
        ],
        cx,
    );
    view(&tab, cx, |v, cx| v.trust(cx));
    let pins = |cx: &mut VisualTestContext| view(&tab, cx, |v, _| v.stored_pins());
    assert_eq!(pins(cx), Ok((Some([2; 32]), Some([1; 32]))));
    let file = std::fs::read_to_string(pins_path().expect("path")).expect("pins");
    assert!(file.contains("rdg gw.lab.example:443 "), "{file}");
    assert!(
        file.contains("rdp@gw.lab.example:443 192.0.2.10:3389 "),
        "{file}"
    );

    let here = view(&tab, cx, |v, _| (v.entry.clone(), v.record_host()));
    let mut e = here.0.clone();
    e.desktop.gateway = Some(gateway("gw2.lab.example", false));
    edit(&tab, &e, cx);
    assert_eq!(pins(cx), Ok((None, None)), "another gateway");
    assert_ne!(view(&tab, cx, |v, _| v.record_host()), here.1);
    e.desktop.gateway = None;
    edit(&tab, &e, cx);
    assert_eq!(pins(cx), Ok((None, None)), "directly");
    edit(&tab, &here.0, cx);

    // Another certificate at the gateway: a stop without a way on.
    type_in(&tab, "for-gw", "for-pc", cx);
    start(&tab, cx).expect("ready");
    let changed = Event::GatewayCertChanged {
        pinned: [1; 32],
        presented: cert(3),
    };
    events(&tab, vec![AT_GATEWAY, changed], cx);
    assert!(handed(&tab, cx).is_empty());
    view(&tab, cx, |v, cx| {
        v.trust(cx);
        assert!(matches!(v.phase, Phase::Changed { .. }));
    });
    assert_eq!(pins(cx), Ok((Some([2; 32]), Some([1; 32]))));
}

#[test]
fn a_replaced_certificate_waits_for_connect() {
    in_profile(&format!(
        "{CHILD}a_replaced_certificate_waits_for_connect_child"
    ));
}

/// The gateway's certificate is replaced by its card: only that pin changes, the tab goes back to the sign-in card, and
/// the second Enter of the same moment doesn't connect.
#[gpui::test]
#[ignore = "run in a throw-away profile by the test of the same name"]
fn a_replaced_certificate_waits_for_connect_child(cx: &mut TestAppContext) {
    let (tab, cx) = card(gateway("gw.lab.example", false), cx);
    type_in(&tab, "for-gw", "for-pc", cx);
    start(&tab, cx).expect("ready");
    events(
        &tab,
        vec![AT_GATEWAY, Event::GatewayCertUntrusted(cert(1))],
        cx,
    );
    view(&tab, cx, |v, cx| v.trust(cx));
    type_in(&tab, "for-gw", "for-pc", cx);
    start(&tab, cx).expect("ready");
    let changed = Event::GatewayCertChanged {
        pinned: [1; 32],
        presented: cert(3),
    };
    events(&tab, vec![AT_GATEWAY, changed], cx);
    view(&tab, cx, |v, cx| {
        let Phase::Changed { card, .. } = &v.phase else {
            panic!("no stop");
        };
        let swap = myxterm_tlstrust::pins::PinStore::open(&pins_path().expect("path")).and_then(
            |mut s| {
                s.replace_seen(
                    "rdg",
                    "gw.lab.example",
                    443,
                    CertPin([1; 32]),
                    CertPin([3; 32]),
                )
            },
        );
        assert_eq!(
            swap.expect("written"),
            myxterm_tlstrust::pins::Swap::Replaced
        );
        card.clone().update(cx, |_, cx| {
            cx.emit(crate::cert_replace::CertReplaceEvent::Replaced)
        });
    });
    assert_eq!(
        view(&tab, cx, |v, _| v.stored_pins()),
        Ok((None, Some([3; 32])))
    );
    cx.update(|window, cx| {
        tab.update(cx, |v, cx| {
            assert!(matches!(v.phase, Phase::Card));
            let said = v.card_error.clone().expect("a line");
            assert!(said.contains("gw.lab.example"), "{said}");
            v.press_connect(window, cx);
            assert_eq!(v.card_error, Some(said), "the same press");
        })
    });
}

#[test]
fn another_gateway_is_another_place() {
    in_profile(&format!("{CHILD}another_gateway_is_another_place_child"));
}

/// An edit to another gateway: nothing typed goes along, no saved password is ticked, and an NLA sign-in through the
/// first one says nothing about the second.
#[gpui::test]
#[ignore = "run in a throw-away profile by the test of the same name"]
fn another_gateway_is_another_place_child(cx: &mut TestAppContext) {
    let (tab, cx) = card(gateway("gw.lab.example", false), cx);
    let entry = view(&tab, cx, |v, _| v.entry.clone());
    assert!(new_place(&entry));
    type_in(&tab, "for-gw", "for-pc", cx);
    start(&tab, cx).expect("ready");
    events(&tab, vec![AT_GATEWAY, ASK, limits(false, false, 0)], cx);
    events(&tab, signed_in(), cx);
    assert!(!new_place(&entry), "signed in this way before");

    let mut other = entry.clone();
    other.desktop.gateway = Some(gateway("gw2.lab.example", false));
    assert!(new_place(&other));
    let mut direct = entry.clone();
    direct.desktop.gateway = None;
    assert!(!new_place(&direct), "the vault's own rules, as before");
    assert_ne!(Endpoint::of(&entry), Endpoint::of(&other));
    assert_ne!(Endpoint::of(&entry), Endpoint::of(&direct));

    view(&tab, cx, |v, _| v.phase = Phase::Card);
    type_in(&tab, "for-gw", "for-pc", cx);
    view(&tab, cx, |v, _| {
        v.gateway.credential = Some(("c-gw".into(), "RD Gateway".into(), None));
        v.gateway.use_credential = true;
        v.gateway.remember = true;
    });
    edit(&tab, &other, cx);
    assert_eq!(typed(&tab, cx), (false, false));
    view(&tab, cx, |v, _| {
        assert!(!v.gateway.uses_saved() && !v.gateway.remember && !v.use_credential);
    });
}

/// The gateway's message: a card that neither Enter nor a repeat accepts, without characters that hide something.
#[gpui::test]
fn a_message_is_accepted_by_a_click_only(cx: &mut TestAppContext) {
    let (tab, cx) = card(gateway("gw.lab.example", false), cx);
    type_in(&tab, "for-gw", "for-pc", cx);
    let ask = |cx: &mut VisualTestContext| {
        start(&tab, cx).expect("ready");
        let text = "Staff only\u{202e}.\n\u{1b}[31mLogged\tin".into();
        let message = Event::GatewayConsent { nonce: 7, text };
        events(&tab, vec![AT_GATEWAY, ASK, message], cx);
        assert_eq!(handed(&tab, cx), ["gateway: for-gw"]);
    };
    ask(cx);
    view(&tab, cx, |v, _| match &v.phase {
        Phase::GatewayConsent { message, .. } => {
            assert_eq!(message.text, "Staff only.\n[31mLogged in");
            assert!(!message.cut);
        }
        _ => panic!("the message isn't shown"),
    });
    assert!(cx.debug_bounds("rdp-gateway-message").is_some());
    cx.simulate_keystrokes("enter");
    assert!(handed(&tab, cx).is_empty());
    click("rdp-gateway-accept", cx);
    assert_eq!(
        handed(&tab, cx),
        ["GatewayConsent { nonce: 7, accept: true }"]
    );
    events(&tab, vec![limits(false, false, 0)], cx);

    view(&tab, cx, |v, cx| v.cancel(cx));
    type_in(&tab, "for-gw", "for-pc", cx);
    ask(cx);
    click("rdp-gateway-decline", cx);
    assert!(handed(&tab, cx).is_empty(), "nothing is accepted");
    view(&tab, cx, |v, _| assert!(matches!(v.phase, Phase::Card)));
    assert!(!typed(&tab, cx).0);
}

/// A message longer than the card shows is never accepted, and however many lines it has, few are drawn.
#[gpui::test]
fn a_message_that_is_cut_cannot_be_accepted(cx: &mut TestAppContext) {
    let whole = "я".repeat(MAX_MESSAGE_CHARS);
    let shown = message_text(&whole);
    assert_eq!((shown.text.as_str(), shown.cut), (whole.as_str(), false));
    let shown = message_text(&format!("{whole}\r\n\r\n"));
    assert_eq!((shown.text.as_str(), shown.cut), (whole.as_str(), false));
    let shown = message_text(&format!("{whole}!"));
    assert_eq!((shown.text.as_str(), shown.cut), (whole.as_str(), true));
    assert!(message_text(&format!("{whole}\nmore")).cut);
    let shown = message_text(&format!("a{}b", "\r\n \r\n".repeat(8000)));
    assert_eq!((shown.text.as_str(), shown.cut), ("a\n\nb", false));
    let shown = message_text(&"x\n".repeat(MAX_MESSAGE_LINES));
    assert_eq!((shown.text.lines().count(), shown.cut), (500, false));
    let shown = message_text(&"x\n".repeat(MAX_MESSAGE_LINES + 1));
    assert_eq!((shown.text.lines().count(), shown.cut), (500, true));

    let (tab, cx) = card(gateway("gw.lab.example", false), cx);
    type_in(&tab, "for-gw", "for-pc", cx);
    start(&tab, cx).expect("ready");
    let text = "x\n".repeat(8000);
    let message = Event::GatewayConsent { nonce: 7, text };
    events(&tab, vec![AT_GATEWAY, ASK, message], cx);
    handed(&tab, cx);
    assert!(cx.debug_bounds("rdp-gateway-decline").is_some());
    assert!(cx.debug_bounds("rdp-gateway-accept").is_none());
    view(&tab, cx, |v, cx| v.answer_gateway(true, cx));
    assert!(handed(&tab, cx).is_empty(), "nothing is accepted");
    view(&tab, cx, |v, _| assert!(matches!(v.phase, Phase::Card)));
}

/// "Same user": a gateway's refusal says nothing about the computer's password. The saved one stays usable everywhere;
/// only this tab doesn't send it again by itself. The gateway's own credential is the gateway's to refuse.
#[gpui::test]
fn a_gateway_does_not_reject_the_computers_credential(cx: &mut TestAppContext) {
    let refused = || Event::Failed {
        kind: FailKind::Authentication,
        phase: FailPhase::Gateway,
        message: "401".into(),
    };
    let (tab, cx) = card(gateway("gw.lab.example", true), cx);
    view(&tab, cx, |v, _| {
        v.credential = Some(("rdg-same".into(), "Computer".into(), None));
        v.use_credential = true;
    });
    start(&tab, cx).expect("ready");
    events(&tab, vec![AT_GATEWAY, refused()], cx);
    assert!(!crate::ssh_tab::is_rejected("rdg-same"));
    view(&tab, cx, |v, _| {
        assert!(!v.use_credential && !v.update_saved);
        assert!(v.refused_credential().is_none());
        assert!(
            matches!(&v.phase, Phase::Ended { summary: Some(s), .. } if s.contains("Computer"))
        );
    });

    let mut e = view(&tab, cx, |v, _| v.entry.clone());
    e.desktop.gateway = Some(gateway("gw.lab.example", false));
    edit(&tab, &e, cx);
    view(&tab, cx, |v, _| {
        v.use_credential = false;
        v.gateway.credential = Some(("rdg-own".into(), "Gateway".into(), None));
        v.gateway.use_credential = true;
    });
    type_in(&tab, "", "for-pc", cx);
    start(&tab, cx).expect("ready");
    events(&tab, vec![AT_GATEWAY, refused()], cx);
    assert!(crate::ssh_tab::is_rejected("rdg-own"));
    view(&tab, cx, |v, _| assert!(!v.gateway.use_credential));
}

/// An attempt that ends before the gateway asks leaves nothing in the hidden field.
#[gpui::test]
fn a_password_nobody_asked_for_is_wiped(cx: &mut TestAppContext) {
    let (tab, cx) = card(gateway("gw.lab.example", false), cx);
    type_in(&tab, "for-gw", "for-pc", cx);
    start(&tab, cx).expect("ready");
    let lost = Event::Failed {
        kind: FailKind::Network,
        phase: FailPhase::Gateway,
        message: "closed".into(),
    };
    events(&tab, vec![AT_GATEWAY, lost], cx);
    assert!(!typed(&tab, cx).0);
}

/// What the policy forbids is off and said; the session's keep-alive doesn't work against the gateway's idle limit.
#[gpui::test]
fn limits_are_kept_and_shown(cx: &mut TestAppContext) {
    let (tab, cx) = card(gateway("gw.lab.example", false), cx);
    type_in(&tab, "for-gw", "for-pc", cx);
    view(&tab, cx, |v, _| {
        v.keep_alive = Some(1);
        v.clip_files = true;
        v.shares.wanted = vec![myxterm_rdp_folders::Spec {
            path: "/tmp/x".into(),
            changes: false,
        }];
    });
    start(&tab, cx).expect("ready");
    events(&tab, vec![AT_GATEWAY, ASK, limits(true, true, 15)], cx);
    events(&tab, signed_in(), cx);
    for id in [
        "rdp-gateway-no-folders",
        "rdp-gateway-no-clipboard",
        "rdp-gateway-idle",
    ] {
        assert!(cx.debug_bounds(id).is_some(), "{id}");
    }
    view(&tab, cx, |v, _| {
        assert!(!v.clip_files && v.keep_alive_task.is_none());
        assert_eq!(v.keep_alive_now(), None);
        assert!(v.shares.live.is_none());
        // The next connection starts without them.
        v.phase = Phase::Card;
    });
    type_in(&tab, "for-gw", "for-pc", cx);
    start(&tab, cx).expect("ready");
    view(&tab, cx, |v, _| assert_eq!(v.keep_alive_now(), Some(1)));
    assert!(sent(&tab, cx).iter().all(|c| !c.contains("Dial")));
}

/// Every control of the gateway's half comes before the computer's; "same user" has none.
#[gpui::test]
fn tab_goes_through_the_gateways_fields_first(cx: &mut TestAppContext) {
    let (tab, cx) = card(gateway("gw.lab.example", false), cx);
    let stops = |cx: &mut VisualTestContext| view(&tab, cx, |v, _| card_stops(v.card_shape()));
    use CardStop as S;
    let first = [
        S::GatewayUser,
        S::GatewayPassword,
        S::GatewayRemember,
        S::User,
    ];
    assert_eq!(stops(cx)[..4], first);
    view(&tab, cx, |v, _| {
        v.gateway.credential = Some(("c-gw".into(), "RD Gateway".into(), None));
        v.gateway.use_credential = true;
    });
    assert_eq!(
        stops(cx)[..3],
        [S::GatewayUser, S::GatewayCredential, S::User]
    );
    let mut e = view(&tab, cx, |v, _| v.entry.clone());
    e.desktop.gateway = Some(gateway("gw.lab.example", true));
    edit(&tab, &e, cx);
    assert_eq!(stops(cx)[0], S::User);
}

/// Two logins on a PROD card are higher than a small window's pane (seen on Windows at 1280x800): the card scrolls, and
/// Tab brings Connect into sight.
#[gpui::test]
fn a_card_higher_than_its_pane_scrolls(cx: &mut TestAppContext) {
    cx.update(crate::reveal::watch_keys);
    let (tab, cx) = card(gateway("gw.lab.example", false), cx);
    view(&tab, cx, |v, _| {
        v.prod = true;
        v.focus_field = true;
    });
    let connect = |cx: &mut VisualTestContext| cx.debug_bounds("rdp-connect").expect("Connect");
    let room =
        |cx: &mut VisualTestContext| view(&tab, cx, |v, _| v.card_scroll.handle.max_offset().y);
    cx.simulate_resize(gpui::size(px(1280.0), px(1000.0)));
    cx.run_until_parked();
    assert_eq!(room(cx), px(0.0), "in the middle of a high pane");
    assert!(connect(cx).bottom() < px(900.0));
    cx.simulate_resize(gpui::size(px(700.0), px(420.0)));
    cx.run_until_parked();
    assert!(room(cx) > px(0.0));
    assert!(connect(cx).top() > px(420.0), "below the window's edge");
    let wheel = |by: f32, cx: &mut VisualTestContext| {
        cx.simulate_event(gpui::ScrollEvent {
            position: gpui::point(px(350.0), px(200.0)),
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.0), px(by))),
            ..Default::default()
        });
        cx.run_until_parked();
    };
    wheel(-2000.0, cx);
    assert!(connect(cx).bottom() <= px(420.0), "the wheel gets there");
    wheel(2000.0, cx);
    assert!(connect(cx).top() > px(420.0));
    for _ in 0..20 {
        cx.simulate_keystrokes("tab");
        cx.run_until_parked();
        let on = cx.update(|window, cx| tab.read(cx).card_focus_for_test(window, cx));
        if on == Some(CardStop::Connect) {
            break;
        }
    }
    let b = connect(cx);
    assert!(b.top() > px(0.0) && b.bottom() <= px(420.0), "{b:?}");
}

/// The strip of a long way (gateway, user, computer) keeps its last button inside the window.
#[gpui::test]
fn the_strips_hint_gives_way_to_its_buttons(cx: &mut TestAppContext) {
    let (tab, cx) = card(gateway("gateway.lab.example", false), cx);
    cx.simulate_resize(gpui::size(px(1020.0), px(700.0)));
    view(&tab, cx, |v, _| v.phase = Phase::Connected);
    let b = cx.debug_bounds("rdp-disconnect").expect("Disconnect");
    assert!(b.right() <= px(1020.0) && b.size.width > px(40.0), "{b:?}");
    // The pane of a 1138 pixels wide window with its sidebar, PROD, and a second monitor to use (seen on Windows).
    view(&tab, cx, |v, _| {
        v.entry.environment = Some("production".into());
        v.nla = true;
        v.monitors.count = 2;
    });
    cx.simulate_resize(gpui::size(px(878.0), px(620.0)));
    cx.run_until_parked();
    cx.debug_bounds("rdp-use-monitors").expect("Use monitors");
    let b = cx.debug_bounds("rdp-disconnect").expect("Disconnect");
    assert!(b.right() <= px(878.0) && b.size.width > px(40.0), "{b:?}");
}

fn vault(
    name: &str,
) -> (
    std::path::PathBuf,
    myxterm_vault::CredentialStore<myxterm_vault::MemoryStore>,
) {
    let dir = std::env::temp_dir().join(format!("myxterm-rdg-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("dir");
    let file = dir.join("credentials.toml");
    let store = myxterm_vault::CredentialStore::load(file, myxterm_vault::MemoryStore::new());
    (dir, store.expect("store"))
}

fn held(gateway: Option<&str>) -> PendingRemember {
    PendingRemember {
        username: "LAB\\edge".into(),
        password: Zeroizing::new("for-gw".into()),
        update: None,
        gateway: gateway.map(Into::into),
    }
}

/// A remembered gateway password is released to that gateway only: not to another one, not to the computer. One that is
/// for "any host", or for the computer alone, is not released to a gateway at all.
#[test]
fn a_saved_password_is_for_its_own_gateway() {
    let (dir, mut store) = vault("scope");
    let g = gateway("gw.lab.example", false);
    let (id, label) = save_gateway_password(&mut store, &g, &held(None)).expect("saved");
    assert_eq!(label, "RD Gateway gw.lab.example");
    let ok = |store: &myxterm_vault::CredentialStore<_>, id: &str, host: &str| {
        // Not PROD: there "any host" is refused anyway, which would hide what is tested here.
        store.release_to(id, &destination(host, false)).is_ok()
    };
    assert!(ok(&store, &id, "GW.lab.example"));
    assert!(!ok(&store, &id, "gw2.lab.example"));
    assert!(store.release_for_host(&id, "192.0.2.10").is_err());

    let computer = |store: &mut _, also: Option<&str>| {
        save_held(store, "lab", "192.0.2.10", &held(also))
            .expect("saved")
            .0
    };
    let one = computer(&mut store, None);
    assert!(!ok(&store, &one, "gw.lab.example"));
    let both = computer(&mut store, Some("gw.lab.example"));
    assert!(ok(&store, &both, "gw.lab.example") && ok(&store, &both, "192.0.2.10"));
    let any = save_credential(&mut store, "any", Vec::new(), "me", "x")
        .expect("saved")
        .0;
    assert!(!ok(&store, &any, "gw.lab.example"));
    let all = vec!["*.lab.example".to_string()];
    let pattern = save_credential(&mut store, "all", all, "me", "x")
        .expect("saved")
        .0;
    assert!(
        !ok(&store, &pattern, "gw.lab.example"),
        "it doesn't name it"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// The session gets the credential only while it still leads where the password was typed for: through that gateway, to
/// that computer (GHSA-46cm-f6wh-mw2h).
#[test]
fn a_credential_is_not_assigned_to_another_gateway() {
    let (dir, _) = vault("assign");
    let mut store = myxterm_sessions::Store::load(dir.join("sessions.toml")).expect("sessions");
    let mut e = myxterm_sessions::entry("desk", "desk01", Some("me"), None);
    e.kind = myxterm_sessions::Kind::Rdp;
    e.credential = Some("c-pc".into());
    e.desktop.gateway = Some(gateway("gw.lab.example", false));
    let id = store.add(e).expect("add");
    let place = |store: &myxterm_sessions::Store| crate::place::of(store.get(&id).expect("there"));
    let made_for = place(&store);
    let mut assign =
        |at: &str| assign_gateway_credential(&mut store, &id, &made_for, "c-gw", at).is_ok();
    assert!(!assign("gw2.lab.example:443"));
    assert!(!assign("gw.lab.example:8443"));
    type Edit = fn(&mut Entry);
    let edits: [Edit; 3] = [
        |e| e.host = "desk02".into(),
        |e| e.desktop.gateway = Some(gateway("gw.lab.example", true)),
        |e| e.desktop.gateway = None,
    ];
    let before = store.get(&id).expect("there").clone();
    for (n, edit) in edits.iter().enumerate() {
        let mut now = before.clone();
        edit(&mut now);
        store.update(now).expect("edit");
        assert!(
            assign_gateway_credential(&mut store, &id, &made_for, "c-gw", "gw.lab.example:443")
                .is_err(),
            "edit {n}"
        );
        store.update(before.clone()).expect("back");
    }
    assign_gateway_credential(&mut store, &id, &made_for, "c-gw", "gw.lab.example:443")
        .unwrap_or_else(|_| panic!("not assigned"));
    let saved = store.get(&id).expect("there");
    assert_eq!(saved.credential.as_deref(), Some("c-pc"));
    let g = saved.desktop.gateway.as_ref().expect("gateway");
    assert_eq!(g.credential.as_deref(), Some("c-gw"));
    std::fs::remove_dir_all(&dir).ok();
}

/// The gateway's saved login is used only for its own user, and only while the session still goes that way and names it.
#[gpui::test]
fn the_gateways_login_follows_no_edit_and_no_other_user(cx: &mut TestAppContext) {
    let (tab, cx) = card(gateway("gw.lab.example", false), cx);
    type_in(&tab, "", "for-pc", cx);
    let holds = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    let said = holds.clone();
    view(&tab, cx, |v, _| {
        v.gateway.credential = Some(("c-gw-e".into(), "RD Gateway".into(), Some("ann".into())));
        v.gateway.still = myxterm_sshterm::broker::Still::new(move || {
            said.load(std::sync::atomic::Ordering::Relaxed)
        });
        v.gateway.use_credential = true;
        assert!(v.gateway.uses_saved() && v.gateway_shape().is_some_and(|g| g.credential));
    });
    // Another account's name in the field: the saved password isn't sent for it.
    view(&tab, cx, |v, cx| {
        v.gateway.user.update(cx, |u, cx| u.set_text("bob", cx));
        let said = v
            .gateway_request("me", None, cx)
            .err()
            .expect("another user");
        assert!(said.contains("ann") && said.contains("bob"), "{said}");
        assert!(!v.gateway.uses_saved());
        v.gateway.use_credential = true;
        v.gateway
            .user
            .update(cx, |u, cx| u.set_text("LAB\\ann", cx));
        assert!(v.gateway_request("me", None, cx).is_ok_and(|g| g.is_some()));
    });
    // Edited since: the login is no longer offered, and a sign-in on its way gets nothing.
    holds.store(false, std::sync::atomic::Ordering::Relaxed);
    view(&tab, cx, |v, _| {
        assert!(!v.gateway.uses_saved());
        assert!(v.gateway_shape().is_some_and(|g| !g.credential));
    });
}

/// Review GHSA-46cm R5, S1 and S2: somebody else's sign-in at the gateway neither replaces a saved password nor gets it.
#[gpui::test]
fn a_gateways_saved_password_stays_with_its_user(cx: &mut TestAppContext) {
    let (tab, cx) = card(gateway("gw.lab.example", false), cx);
    crate::ssh_tab::mark_rejected("rdg-ann");
    for (who, replaced) in [("LAB\\bob", false), ("LAB\\ann", true)] {
        view(&tab, cx, |v, cx| {
            v.saved = true;
            v.notice = None;
            let g = v.gateway.cfg.as_mut().expect("gateway");
            g.user = None;
            v.gateway.credential = Some(("rdg-ann".into(), "Gate".into(), Some("LAB\\ann".into())));
            v.gateway.still = Default::default();
            v.gateway.remember = true;
            v.gateway.user.update(cx, |u, cx| u.set_text(who, cx));
        });
        type_in(&tab, "for-gw", "for-pc", cx);
        start(&tab, cx).expect("ready");
        view(&tab, cx, |v, cx| {
            v.gateway_password_requested(7, cx);
            assert_eq!(v.gateway.pending.is_some(), replaced, "{who}");
            assert_eq!(v.notice.is_some(), !replaced, "{who}");
        });
    }

    let (dir, mut store) = vault("update");
    let mut g = gateway("gw.lab.example", false);
    let saved = save_gateway_password(&mut store, &g, &held(None)).expect("saved");
    let update = |username: &str| PendingRemember {
        username: username.into(),
        update: Some(saved.clone()),
        ..held(None)
    };
    g.user = None;
    let said = save_gateway_password(&mut store, &g, &update("LAB\\bob")).expect_err("another's");
    assert!(said.contains("edge") && said.contains("bob"), "{said}");
    save_gateway_password(&mut store, &g, &update("LAB\\edge")).expect("its own");
    std::fs::remove_dir_all(&dir).ok();

    let who = |sent: &str, own: Option<&str>| Who {
        sent: sent.into(),
        own: own.map(Into::into),
    };
    let ann = Some("LAB\\ann".to_string());
    assert!(who("LAB\\bob", None).refuses(&ann).is_some());
    assert!(who("LAB\\ann", None).refuses(&ann).is_none());
    assert!(
        who("bob", Some("bob")).refuses(&ann).is_none(),
        "saved with the session"
    );
    assert!(who("bob", None).refuses(&None).is_none(), "nobody's");
}
