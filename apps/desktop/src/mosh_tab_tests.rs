use super::*;
use myxterm_sessions::Kind;

fn entry() -> Entry {
    let mut e = myxterm_sessions::entry("box", "192.0.2.7", Some("ops"), None);
    e.kind = Kind::Mosh;
    e.mosh.client = Some(MoshClient::BuiltIn);
    e
}

#[test]
fn a_session_becomes_a_target_without_the_rest_of_ssh() {
    let mut e = entry();
    e.ssh.agent_forwarding = true;
    e.ssh.x11 = true;
    e.ssh.remote_command = Some("reboot".into());
    e.mosh.server = Some("/opt/bin/mosh-server".into());
    e.mosh.ports = Some("60010-60020".into());
    let b = built_in(&e).unwrap();
    let o = &b.target.options;
    assert!(b.target.is_builtin() && !o.agent_forwarding && !o.x11 && o.remote_command.is_none());
    assert_eq!(b.options.server, "/opt/bin/mosh-server");
    assert_eq!(b.options.ports.to_string(), "60010-60020");
}

#[test]
fn what_cannot_work_is_refused() {
    type Edit = fn(&mut Entry);
    let edits: [Edit; 5] = [
        |e| e.jump = Some("ops@gw.example".into()),
        |e| e.ssh.proxy_command = vec!["nc".into()],
        |e| e.mosh.server = Some("x'; reboot; '".into()),
        |e| e.mosh.ports = Some("22".into()),
        |e| e.host = "-oProxyCommand=x".into(),
    ];
    assert!(built_in(&entry()).is_ok());
    for (i, edit) in edits.iter().enumerate() {
        let mut e = entry();
        edit(&mut e);
        assert!(built_in(&e).is_err(), "{i}");
    }
}

/// A login saved for the new place never goes to the tab that is still at the old one.
#[test]
fn an_edited_session_is_another_place() {
    let b = built_in(&entry()).unwrap();
    assert!(!moved(&entry(), &b));
    type Edit = fn(&mut Entry);
    let edits: [Edit; 4] = [
        |e| e.host = "192.0.2.8".into(),
        |e| e.port = Some(2222),
        |e| e.user = Some("root".into()),
        |e| e.jump = Some("ops@gw.example".into()),
    ];
    for (i, edit) in edits.iter().enumerate() {
        let mut e = entry();
        edit(&mut e);
        assert!(moved(&e, &b), "{i}");
    }
}

#[test]
fn the_strip_speaks_only_while_the_host_is_silent() {
    let s = Duration::from_secs;
    let live = State::Live { round_trip: None };
    for state in [State::Starting, live, State::Ended] {
        assert!(strip(&state, "box", None).is_none() && explained(&state, "box").is_none());
    }
    let waiting = strip(&State::NotConfirmed(s(3)), "box", None).unwrap();
    assert_eq!(waiting.text, "Not confirmed for 3 s. Keys aren't taken.");
    let silent = strip(&State::Silent(s(700)), "box", None).unwrap();
    assert_eq!(
        silent.text,
        "last heard from box 11 min ago. Keys aren't taken."
    );
    for n in [waiting, silent] {
        assert_eq!(n.parts().1, "Keys aren't taken.", "never cut");
    }
    assert_eq!(time(s(7_300)), "2 h");
}

#[test]
fn a_paste_on_its_way_says_how_to_stop_it() {
    let n = sending(60_000).unwrap();
    assert_eq!(
        n.text,
        "Still sending a paste, 59 KB left. Keys aren't taken. Esc stops it."
    );
    assert_eq!(n.parts().1, "Keys aren't taken. Esc stops it.", "never cut");
    let n = paste_waits(&State::NotConfirmed(Duration::from_secs(3)), 60_000).unwrap();
    assert_eq!(
        n.text,
        "Not confirmed for 3 s. Still sending a paste, 59 KB left. Keys aren't taken. Esc stops it."
    );
    assert_eq!(n.parts().1, "Keys aren't taken. Esc stops it.", "never cut");
    assert!(paste_waits(&State::Live { round_trip: None }, 60_000).is_none());
}

#[test]
fn a_paste_that_was_cut_off_says_how_much_went_out() {
    let cut = Some(Cut {
        sent: 12_288,
        of: 60_000,
    });
    let said = "Paste cut off: 12288 of 60000 bytes went out, the rest was dropped.";
    let live = State::Live { round_trip: None };
    assert_eq!(strip(&live, "box", cut).unwrap().text, said);
    let away = strip(&State::NotConfirmed(Duration::from_secs(3)), "box", cut).unwrap();
    assert_eq!(
        away.text,
        format!("Not confirmed for 3 s. {said} Keys aren't taken.")
    );
    assert_eq!(away.parts().1, "Keys aren't taken.");
}

#[test]
fn late_input_is_a_question() {
    let late = Late {
        bytes: 7,
        ago: Duration::from_secs(310),
    };
    assert_eq!(
        late_question(late),
        "The connection is back. Input you typed 5 min ago (7 bytes) didn't arrive. It is sent only if you say so."
    );
}

/// PROTO-112: the byte-based features are refused, not run with gaps (`start_logging` asks the identity).
#[test]
fn only_the_built_in_client_is_a_stream() {
    let built_in = identity(&entry()).unwrap();
    assert!(built_in.is_built_in_mosh() && built_in.is_stream());
    let system = Identity::Mosh {
        label: "ops@192.0.2.7".into(),
        run: MoshRun::System(Command::default()),
    };
    assert!(!system.is_built_in_mosh() && !system.is_stream());
    // The recorder looks at bytes, too (REC-001).
    let start = include_str!("pane_record.rs")
        .split("fn start_recording")
        .nth(1);
    let start = start
        .expect("the start")
        .split("myxterm_recording::record(")
        .next();
    assert!(start.expect("its checks").contains("is_built_in_mosh()"));
}
