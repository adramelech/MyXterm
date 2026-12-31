use super::*;
use crate::workspace::hosts_ui_tests::in_profile;
use crate::workspace::settings_page::TEST_POLICY;
use myxterm_sessions::rlogin::RloginOptions;
use std::io::Write;
use std::net::TcpListener;

fn session(host: &str) -> Entry {
    Entry {
        id: "s1".into(),
        name: "old".into(),
        kind: Kind::Rlogin,
        host: host.into(),
        user: Some("oper".into()),
        ..Entry::default()
    }
}

fn why(e: &Entry, sessions: &[Entry]) -> String {
    match spec(e, sessions, (80, 24)) {
        Ok(_) => panic!("it opens"),
        Err(why) => why,
    }
}

#[test]
fn the_plan_takes_the_usual_names_ports_and_terminal() {
    let mut e = session("192.0.2.1");
    let p = Plan::of(&e, &[]).unwrap();
    assert_eq!(
        (p.port, p.plate(), p.term.as_str()),
        (513, "RLOGIN", "xterm")
    );
    assert_eq!((p.user.as_str(), p.local_user.as_str()), ("oper", "oper"));
    assert_eq!(p.place(), "oper@192.0.2.1");
    e.rlogin.local_user = Some("ann".into());
    e.rlogin.command = Some("uptime".into());
    e.term = Some("vt100".into());
    let q = Plan::of(&e, &[]).unwrap();
    assert_eq!((q.port, q.plate(), q.term.as_str()), (514, "RSH", "vt100"));
    assert_eq!(q.local_user, "ann");
    assert!(!q.same_destination(&p));
    e.port = Some(2514);
    assert_eq!(Plan::of(&e, &[]).unwrap().place(), "oper@192.0.2.1:2514");
}

/// R-M4: a name from an imported file is never read as an option by the login program of the server.
#[test]
fn a_name_like_an_option_is_not_sent() {
    set_switch(true);
    for bad in ["-froot", "", "a b", "a\nb"] {
        let mut e = session("192.0.2.1");
        e.user = Some(bad.into());
        why(&e, &[]);
        let mut e = session("192.0.2.1");
        e.rlogin.local_user = Some(bad.into());
        assert_eq!(spec(&e, &[], (80, 24)).is_err(), !bad.is_empty(), "{bad:?}");
    }
    let mut e = session("192.0.2.1");
    e.rlogin.command = Some("a\0b".into());
    why(&e, &[]);
}

#[test]
fn nothing_opens_until_settings_allow_it() {
    let e = session("192.0.2.1");
    assert!(why(&e, &[]).contains("Settings"), "off is the default");
    set_switch(true);
    assert!(spec(&e, &[], (80, 24)).is_ok());
    TEST_POLICY.with(|p| {
        *p.borrow_mut() = Some(("test", vec![(SETTING, "locked by a test")]));
    });
    assert!(!rlogin_rsh_allowed(), "a policy keeps it off");
    why(&e, &[]);
    TEST_POLICY.with(|p| *p.borrow_mut() = None);
}

#[test]
fn a_production_host_needs_its_own_switch() {
    in_profile("rlogin::tests::prod_child");
}

/// R-M5: kept outside the files a team, a folder, an import or a backup brings, and only for what it was given for.
#[test]
#[ignore = "runs in a throw-away profile, started by a_production_host_needs_its_own_switch"]
fn prod_child() {
    set_switch(true);
    let mut e = session("192.0.2.1");
    e.environment = Some("prod".into());
    assert!(why(&e, &[]).contains("production"));

    let mut allowed = Allowed::load();
    assert!(allowed.set("s1", Some(&Plan::of(&e, &[]).unwrap())));
    allowed.save().unwrap();
    assert!(spec(&e, &[], (80, 24)).is_ok());

    type Change = fn(&mut Entry);
    let changes: [Change; 6] = [
        |e| e.host = "192.0.2.2".into(),
        |e| e.port = Some(2513),
        |e| e.user = Some("root".into()),
        |e| e.rlogin.local_user = Some("ann".into()),
        |e| e.rlogin.command = Some("reboot".into()),
        |e| e.id = "s2".into(),
    ];
    for (i, change) in changes.iter().enumerate() {
        let mut other = e.clone();
        change(&mut other);
        assert!(why(&other, &[]).contains("production"), "change {i}");
    }

    // Through SSH: the way counts, by the address it really has.
    let mut via = Entry {
        id: "jump".into(),
        name: "jump".into(),
        kind: Kind::Ssh,
        host: "192.0.2.9".into(),
        user: Some("me".into()),
        ..Entry::default()
    };
    e.desktop.tunnel_via = Some("jump".into());
    let all = [via.clone()];
    assert!(why(&e, &all).contains("production"));
    allowed.set("s1", Some(&Plan::of(&e, &all).unwrap()));
    allowed.save().unwrap();
    assert!(spec(&e, &all, (80, 24)).is_ok());
    via.host = "192.0.2.10".into();
    assert!(why(&e, &[via.clone()]).contains("production"));

    // An ordinary host behind a production one is asked about too.
    via.environment = Some("prod".into());
    e.environment = None;
    assert!(why(&e, &[via]).contains("production"));

    // What can't be read allows nothing.
    let file = Allowed::path().unwrap();
    std::fs::write(&file, "prod = 1").unwrap();
    assert_eq!(Allowed::load(), Allowed::default());
    let name = file.file_name().unwrap().to_str().unwrap().to_string();
    assert!(!myxterm_backup::FILES.contains(&name.as_str()));
    assert!(myxterm_backup::KEPT_SETTINGS.contains(&SETTING));
}

/// A session file can't carry either switch: a field of that name is refused.
#[test]
fn the_session_itself_has_no_such_switch() {
    let text = toml::to_string(&RloginOptions {
        local_user: Some("ann".into()),
        command: Some("uptime".into()),
        size: SendSize::Never,
    })
    .unwrap();
    let keys: Vec<_> = text.lines().filter_map(|l| l.split(' ').next()).collect();
    assert_eq!(keys, ["local_user", "command", "size"]);
}

/// The whole way against a server on this computer: the names, the screen, an "s" that would be a window size.
#[test]
fn a_login_reaches_the_server_and_says_what_was_left_out() {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let server = std::thread::spawn(move || {
        let (mut s, _) = l.accept().unwrap();
        let mut hello = [0u8; 24];
        s.read_exact(&mut hello).unwrap();
        s.write_all(b"\0hello\r\n").unwrap();
        let mut typed = [0u8; 4];
        s.read_exact(&mut typed).unwrap();
        s.write_all(b"bye\r\n").unwrap();
        (hello.to_vec(), typed.to_vec())
    });
    set_switch(true);
    let mut e = session("127.0.0.1");
    e.port = Some(port);
    e.rlogin.local_user = Some("ann".into());
    e.rlogin.size = SendSize::Never;
    let (spec, identity) = spec(&e, &[], (80, 24)).unwrap();
    assert!(matches!(identity, Identity::Rlogin(p) if p.port == port));
    let mut s = (spec.connect)().unwrap();
    let banner = s.banner.take().unwrap();
    assert!(banner.contains("Nothing is encrypted") && !banner.contains("Ctrl+C"));
    assert!(!s.control.transfers(), "no file transfer in the terminal");
    s.writer.write_all(b"\xff\xffss!\n").unwrap();
    let mut shown = String::new();
    s.reader.read_to_string(&mut shown).unwrap();
    let (hello, typed) = server.join().unwrap();
    assert_eq!(hello, b"\0ann\0oper\0xterm/38400\0\0"[..24].to_vec());
    assert_eq!(typed, b"\xff\xffs!", "one \"s\" is left out");
    assert!(
        shown.starts_with("hello\r\n") && shown.contains("bye"),
        "{shown}"
    );
    assert!(shown.contains("left out an \"s\""), "{shown}");
}

#[test]
fn a_refusal_names_both_reasons_when_the_port_was_not_low() {
    let mut e = session("192.0.2.1");
    e.rlogin.command = Some("uptime".into());
    let plan = Plan::of(&e, &[]).unwrap();
    let text = |low_port| {
        let said = "Permission denied.".to_string();
        in_words(Error::Refused { said, low_port }, &plan).to_string()
    };
    assert!(text(false).contains("below 1024") && text(false).contains("no password"));
    assert!(!text(true).contains("below 1024"));
    assert!(banner(&plan).contains("may still be running"));
}
