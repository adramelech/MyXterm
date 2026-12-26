//! The devices sheet with made-up devices; this computer's Tailscale is never asked.

use super::super::hosts_ui_tests::{in_profile, open};
use super::*;
use gpui::{TestAppContext, VisualTestContext};

const CHILD: &str = "workspace::tailnet_view::tests::";

const STATUS: &str = r#"{"BackendState":"Running","CurrentTailnet":{"Name":"example.test","MagicDNSEnabled":true},
 "Self":{"HostName":"me","DNSName":"me.t.example.test.","OS":"macOS","UserID":1,"TailscaleIPs":["100.64.0.1"],"Online":true},
 "Peer":{
  "a":{"HostName":"web","DNSName":"web.t.example.test.","OS":"linux","UserID":1,"TailscaleIPs":["100.64.0.2"],"Online":true},
  "b":{"HostName":"desk","DNSName":"desk.t.example.test.","OS":"windows","UserID":1,"TailscaleIPs":["100.64.0.3"],"Online":false},
  "c":{"HostName":"phone","DNSName":"phone.t.example.test.","OS":"iOS","UserID":1,"TailscaleIPs":["100.64.0.4"],"Online":true}},
 "User":{"1":{"LoginName":"ops@example.test"}}}"#;

#[test]
fn a_device_is_connected_or_saved_as_a_session() {
    in_profile(&format!("{CHILD}list_child"));
}

/// REG-269: a device that is saved already opens its own session (and so its environment), not a second one.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_device_is_connected_or_saved_as_a_session"]
fn list_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 0);
    let show = |cx: &mut VisualTestContext| {
        ws.update_in(cx, |ws, window, cx| {
            let Answer::Devices {
                tailnet,
                list,
                more,
            } = myxterm_tailnet::parse(STATUS.as_bytes())
            else {
                panic!("read")
            };
            let s = Tailnet {
                tailnet,
                list,
                more,
                trouble: None,
                asking: false,
                saved: ws.saved_ssh(),
                fixed: true,
            };
            ws.open_list(s, window, cx).expect("open")
        })
    };
    let v = show(cx);
    cx.run_until_parked();
    let ids = |name: &str, cx: &mut VisualTestContext| {
        v.read_with(cx, |v, _| {
            let i = v.s.list.iter().position(|d| d.name == name).expect(name);
            v.s.of_row(i).iter().map(|p| p.id).collect::<Vec<_>>()
        })
    };
    assert_eq!(ids("me", cx), [""; 0]);
    assert_eq!(ids("web", cx), ["tailnet-ssh", "tailnet-save"]);
    assert_eq!(ids("phone", cx), ["tailnet-save"]);

    // Saved with its name and address filled in, a Windows computer as Remote Desktop.
    cx.simulate_input("desk");
    cx.simulate_keystrokes("tab tab enter");
    cx.run_until_parked();
    ws.read_with(cx, |ws, cx| {
        assert!(ws.sheet.is_none());
        let e = ws.editor.as_ref().expect("the editor").read(cx);
        let e = e.built(cx).expect("complete");
        assert_eq!(
            (e.name.as_str(), e.host.as_str(), e.kind, e.id.as_str()),
            ("desk", "desk.t.example.test", Kind::Rdp, "")
        );
    });
    ws.update_in(cx, |ws, window, cx| ws.close_editor(window, cx));

    ws.update(cx, |ws, _| {
        let mut e = myxterm_sessions::entry("shop", "WEB.t.example.test", None, None);
        e.environment = Some("prod".into());
        ws.store.as_mut().expect("store").add(e).expect("saved");
    });
    let v = show(cx);
    cx.run_until_parked();
    v.read_with(cx, |v, _| {
        let i = v.s.list.iter().position(|d| d.name == "web").expect("web");
        assert_eq!(v.s.of_row(i)[0].id, "tailnet-saved");
        assert_eq!(v.s.lines("")[i].env.as_deref(), Some("prod"));
    });
}

impl Workspace {
    /// Made-up devices for `picture_tests`.
    pub(in super::super) fn tailnet_for_picture(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Answer::Devices {
            tailnet,
            list,
            more,
        } = myxterm_tailnet::parse(STATUS.as_bytes())
        else {
            panic!("read")
        };
        let s = Tailnet {
            tailnet,
            list,
            more,
            trouble: None,
            asking: false,
            saved: self.saved_ssh(),
            fixed: true,
        };
        self.open_list(s, window, cx);
    }
}
