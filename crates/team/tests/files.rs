//! REG-290: which fields a team gets. REG-291 (A12), REG-297 (A7): the file of a session.

mod common;
use common::*;
use myxterm_sessions::look::{Kept, Look};
use myxterm_sessions::*;
use myxterm_team::keys::Private;
use myxterm_team::session::*;
use proptest::prelude::*;

fn s(t: &str) -> Option<String> {
    Some(t.to_owned())
}

/// Every field set, what a team must never get with MARK in it. No `..Default::default()`: a new field of a session doesn't
/// compile here until somebody has decided about it.
fn full() -> Entry {
    Entry {
        id: "x".into(),
        name: "web".into(),
        folder: vec!["East".into()],
        host: "192.0.2.1".into(),
        user: s("MARKuser"),
        port: Some(2222),
        jump: s("MARKjump@gate:2222,hop2"),
        identity_file: s("MARK/key"),
        environment: s("staging"),
        notes: s("MARK notes"),
        agent_notes: s("MARK agents"),
        kind: Kind::Ssh,
        credential: s("MARKcred"),
        ssh: SshOptions {
            compression: true,
            x11: true,
            x11_trusted: true,
            x11_own: Some(OwnXServer::Full),
            agent_forwarding: true,
            agent_forwarding_use: Some(AgentUse::Always),
            agent_forwarding_keys: vec!["MARK key".into()],
            keepalive_secs: Some(9),
            remote_command: s("MARK start"),
            connect_timeout_secs: Some(8),
            engine: Some(Engine::Builtin),
            proxy_command: vec!["MARK".into()],
            proxy: Some(Proxy {
                kind: ProxyKind::Http,
                host: "MARKproxy".into(),
                port: 3128,
                username: s("MARK"),
                credential: s("MARKproxy"),
            }),
            legacy: SshLegacy {
                sha1_kex: true,
                group1_kex: true,
                ssh_rsa_host_key: true,
                cbc_ciphers: true,
                hmac_sha1: true,
                rsa_sha1_signatures: true,
            },
            forwards: vec![SessionForward {
                kind: ForwardKind::Local,
                bind: "127.0.0.1".into(),
                port: 1,
                to_host: "MARK".into(),
                to_port: 2,
                network: true,
            }],
            no_auto_reconnect: true,
            ask_sign_in: true,
            no_monitor: true,
            files_only: true,
            certificate_file: s("MARK/cert"),
            env: vec!["MARK_NAME=MARK".into()],
            root_password: Some(RootPassword {
                credential: "MARKroot".into(),
                keys: vec!["MARK key".into()],
                unsure: true,
            }),
        },
        serial: SerialOptions {
            port: "MARK".into(),
            ..SerialOptions::default()
        },
        working_dir: s("MARK"),
        shell: s("MARK"),
        wsl_distro: s("MARK"),
        desktop: DesktopOptions {
            tunnel_via: s("MARK"),
            fullscreen: true,
            cert_tofu: true,
            embed: Some(false),
            nla: RdpNla::Require,
            legacy_graphics: true,
            require_tls: true,
            clipboard: Some(true),
            clipboard_on_click: true,
            fast_picture: true,
            keep_alive_mins: Some(4),
            blank_password: true,
            sharp_picture: Some(true),
            keyboard: Some(RdpKeyboard::Remote),
            play_sound: true,
            monitors: Some(RdpMonitors::These(vec!["MARK".into()])),
            gateway: Some(RdpGateway {
                host: "MARKgw".into(),
                port: Some(8443),
                same_user: true,
                user: s("MARK"),
                credential: s("MARK"),
            }),
            shared_folders: vec![SharedFolder {
                path: "MARK".into(),
                changes: true,
            }],
        },
        mosh: MoshOptions {
            client: Some(MoshClient::BuiltIn),
            server: s("MARK"),
            ports: s("MARK"),
        },
        web: web::WebOptions {
            url: "https://192.0.2.1/a?token=MARK#MARK".into(),
        },
        ftp: ftp::FtpOptions {
            mode: ftp::FtpMode::Plain,
            anonymous: true,
            folder: s("MARK"),
        },
        s3: s3::S3Options {
            service: s3::S3Service::Custom,
            region: "MARK".into(),
            security: s3::S3Security::Plain,
            addressing: s3::S3Addressing::VirtualHost,
            bucket: s("MARK"),
            folder: s("MARK"),
        },
        rlogin: rlogin::RloginOptions {
            local_user: s("MARK"),
            command: s("MARK"),
            size: rlogin::SendSize::Never,
        },
        favorite: true,
        log: LogOptions {
            mode: LogMode::Always,
            folder: s("MARK"),
            template: s("MARK"),
            if_exists: Some(LogIfExists::Append),
            format: Some(LogFormat::Raw),
            timestamps: Some(LogStamps::Utc),
            record: true,
        },
        terminal: terminal::TerminalOptions {
            bell: Some(terminal::BellMode::Flash),
            paste_line_ms: Some(200),
            paste_block: Some(16),
            paste_block_ms: Some(20),
            paste_wait: terminal::PasteWait::Echo,
            picture: Some(terminal::Picture {
                file: "MARK.png".into(),
                fit: terminal::PictureFit::Tile,
                strength: terminal::PictureStrength::Strong,
            }),
        },
        term: s("xterm"),
        order: Some(3),
        files_auto: Some(true),
        team: Some(TeamMark {
            team: "MARK".into(),
            id: "MARK".into(),
            ask: Ask::No,
        }),
        look: Look {
            tint: s("MARK"),
            icon: s("MARK"),
            other: [
                ("background".to_owned(), Kept::Text("MARK".into())),
                ("cursor".to_owned(), Kept::Text("MARK".into())),
                ("future".to_owned(), Kept::Text("MARK".into())),
            ]
            .into(),
        },
        own: Own {
            sign_in: true,
            root: true,
        },
        agreed: Some(Agreed {
            v: 1,
            credential: s("MARKagreed"),
            root: Some(BecomeRoot::Sudo),
            place: "MARK".into(),
            prod: true,
        }),
        origin: Origin::Saved,
    }
}

/// What stands in the way of sharing, taken off.
fn direct(kind: Kind) -> Entry {
    let mut e = full();
    e.kind = kind;
    e.ssh.proxy = None;
    e.ssh.proxy_command = Vec::new();
    e.desktop.tunnel_via = None;
    e.desktop.gateway = None;
    e
}

const SHARED: [Kind; 6] = [
    Kind::Ssh,
    Kind::Mosh,
    Kind::Telnet,
    Kind::Rdp,
    Kind::Vnc,
    Kind::Web,
];

#[test]
fn nothing_but_the_shared_fields_leaves_the_computer() {
    let k = key(1);
    for kind in SHARED {
        let b = Shared::of(&direct(kind), &["East".into()], true).expect("fit");
        let (bytes, doc) =
            Doc::write(&"a".repeat(64), &"b".repeat(16), 1, Ok(&b), &k, 5).expect("a file");
        let text = String::from_utf8(bytes).unwrap();
        assert!(!text.contains("MARK"), "{kind:?}: {text}");
        assert_eq!(doc.body, Some(b), "{kind:?}");
        assert_eq!(doc.unknown, 0);
    }
    let b = Shared::of(&direct(Kind::Ssh), &["East".into()], true).unwrap();
    let want = Shared {
        name: "web".into(),
        folder: vec!["East".into()],
        kind: Kind::Ssh,
        host: "192.0.2.1".into(),
        port: Some(2222),
        jump: s("gate:2222,hop2"),
        user: None,
        url: None,
        environment: s("staging"),
        production: true,
        term: s("xterm"),
        keepalive_secs: Some(9),
        connect_timeout_secs: Some(8),
        notes: None,
    };
    assert_eq!(b, want);
}

#[test]
fn what_goes_through_something_else_is_not_offered() {
    let of = |e: &Entry| Shared::of(e, &[], false).map(|_| ());
    assert_eq!(of(&full()), Err(Unfit::Through));
    let mut e = direct(Kind::Ssh);
    e.ssh.proxy_command = vec!["nc".into()];
    assert_eq!(of(&e), Err(Unfit::Through));
    let mut e = direct(Kind::Rdp);
    e.desktop.tunnel_via = s("gate");
    assert_eq!(of(&e), Err(Unfit::Through));
    let mut e = direct(Kind::Rdp);
    e.desktop.gateway = full().desktop.gateway;
    assert_eq!(of(&e), Err(Unfit::Through));
    for kind in [Kind::Local, Kind::Serial, Kind::Ftp, Kind::S3, Kind::Rlogin] {
        assert_eq!(of(&direct(kind)), Err(Unfit::Kind), "{kind:?}");
    }
}

const TEAM: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const ID: &str = "00112233445566aa";

fn file(b: &Shared) -> String {
    String::from_utf8(Doc::write(TEAM, ID, 7, Ok(b), &key(1), 5).unwrap().0).unwrap()
}

/// B, an editor in a hurry, a merge: nothing that wasn't signed as it stands is a session.
#[test]
fn a_file_changed_outside_is_unsigned() {
    let text = file(&shared("db", "10.0.0.1"));
    assert!(Doc::parse(text.as_bytes(), TEAM).is_ok());
    assert!(Doc::parse(text.replace('\n', "\r\n").as_bytes(), TEAM).is_ok());
    assert!(Doc::parse(format!("# hello\n{text}").as_bytes(), TEAM).is_ok());
    for (a, b) in [
        ("10.0.0.1", "10.0.0.2"),
        ("rev = 7", "rev = 8"),
        ("time = 5", "time = 6"),
        (ID, "00112233445566ab"),
        ("production", "x"),
        ("version = 1", "version = 1\nmore = 1"),
    ] {
        let t = text.replace(a, b);
        if t != text {
            assert_eq!(Doc::parse(t.as_bytes(), TEAM), Err(BadDoc::Unsigned), "{a}");
        }
    }
    let other = "b".repeat(64);
    assert_eq!(Doc::parse(text.as_bytes(), &other), Err(BadDoc::Team));
    let t = text.replace("version = 1", "version = 2");
    assert_eq!(Doc::parse(t.as_bytes(), TEAM), Err(BadDoc::Newer));
    let merge = format!("<<<<<<< HEAD\n{text}=======\n{text}>>>>>>> theirs\n");
    assert_eq!(Doc::parse(merge.as_bytes(), TEAM), Err(BadDoc::Format));
    let unsigned = text.split("[signed]").next().unwrap();
    assert_eq!(Doc::parse(unsigned.as_bytes(), TEAM), Err(BadDoc::Unsigned));
}

#[test]
fn a_removal_keeps_the_name_only() {
    let (bytes, d) = Doc::write(TEAM, ID, 8, Err("db"), &key(1), 5).unwrap();
    assert_eq!((d.name.as_str(), &d.body, d.rev), ("db", &None, 8));
    assert_eq!(Doc::parse(&bytes, TEAM), Ok(d));
}

#[test]
fn only_our_ids_make_a_file_name() {
    assert_eq!(file_name(ID).as_deref(), Some("00112233445566aa.toml"));
    for id in [
        "",
        "..",
        "00112233445566AA",
        "00112233445566aa/x",
        "../../etc/passwd",
        "con",
    ] {
        assert_eq!(file_name(id), None);
        assert_eq!(
            Doc::write(TEAM, id, 1, Err("x"), &key(1), 1).map(|_| ()),
            Err(BadDoc::Format)
        );
    }
}

#[test]
fn a_session_that_the_editor_would_refuse_is_refused() {
    let bad = |f: &dyn Fn(&mut Shared), why: Unfit| {
        let mut b = shared("db", "10.0.0.1");
        f(&mut b);
        assert_eq!(b.check(), Err(why), "{b:?}");
        assert_eq!(
            Doc::write(TEAM, ID, 1, Ok(&b), &key(1), 1).map(|_| ()),
            Err(BadDoc::Unfit(why))
        );
    };
    for host in [
        "",
        "-oProxyCommand=x",
        "a b",
        "a;b",
        "h\u{43e}st",
        "a/b",
        "$(x)",
        "a,b",
        "a@b",
    ] {
        bad(&|b| b.host = host.into(), Unfit::Host);
    }
    for jump in [
        "", "a,,b", "-oX", "a:0", "a:99999", "u ser@h", "-u@h", "[::1", "[::1]x", "a b",
    ] {
        bad(&|b| b.jump = s(jump), Unfit::Jump);
    }
    bad(&|b| b.jump = Some(["h"; 9].join(",")), Unfit::Jump);
    // Around a hop too: it is trimmed for the check, but shown as it is.
    for jump in [
        "\tgate",
        "gate\n",
        "gate,\r\nother",
        "gate\u{2028}",
        "\u{a0}gate",
        "  gate",
    ] {
        bad(&|b| b.jump = s(jump), Unfit::Jump);
    }
    bad(&|b| b.kind = Kind::Local, Unfit::Kind);
    bad(&|b| b.kind = Kind::Web, Unfit::Address);
    bad(&|b| b.url = s("https://x/"), Unfit::Address);
    bad(
        &|b| (b.kind, b.url) = (Kind::Web, s("https://x/")),
        Unfit::Host,
    );
    bad(
        &|b| (b.kind, b.host, b.url) = (Kind::Web, String::new(), s("https://u:p@x/")),
        Unfit::Address,
    );
    bad(
        &|b| (b.kind, b.host, b.url) = (Kind::Web, String::new(), s("file:///etc")),
        Unfit::Address,
    );
    bad(&|b| b.port = Some(0), Unfit::Port);
    for user in ["", "-l", "a;b", "a`b", "a\nb"] {
        bad(&|b| b.user = s(user), Unfit::User);
    }
    bad(&|b| b.name = " ".into(), Unfit::Name);
    bad(&|b| b.name = "a\u{202e}b".into(), Unfit::Name);
    bad(&|b| b.name = "a\nb".into(), Unfit::Name);
    bad(&|b| b.folder = vec!["a/b".into()], Unfit::Folder);
    bad(&|b| b.folder = vec!["a".into(); 17], Unfit::Folder);
    bad(&|b| b.term = s("x;y"), Unfit::Option);
    bad(&|b| b.keepalive_secs = Some(0), Unfit::Option);
    bad(&|b| b.notes = Some("x".repeat(40_000)), Unfit::Notes);
    bad(&|b| b.notes = s("a\u{1b}[2J"), Unfit::Notes);
    bad(&|b| b.environment = s(" "), Unfit::Environment);
    for ok in ["bastion", "me@bastion:2222,[2001:db8::1]:22,hop"] {
        let mut b = shared("db", "2001:db8::1");
        b.jump = s(ok);
        assert_eq!(b.check(), Ok(()), "{ok}");
    }
}

/// A newer MyXterm's field is counted, not applied and not a reason to drop the session.
#[test]
fn a_field_this_version_does_not_know_is_counted() {
    let text = file(&shared("db", "10.0.0.1"));
    // Signed with it, as a newer version would.
    let more = text.replace("[session]", "[session]\nshade = \"x\"");
    assert_eq!(Doc::parse(more.as_bytes(), TEAM), Err(BadDoc::Unsigned));
    let signed = myxterm_team::session::sign_again(&more, &key(1)).unwrap();
    let d = Doc::parse(&signed, TEAM).unwrap();
    assert_eq!(d.unknown, 1);
    assert_eq!(d.body.unwrap().host, "10.0.0.1");
}

#[test]
fn a_secret_in_the_notes_is_seen() {
    for t in [
        "Password: x",
        "pw: hunter2",
        "-----BEGIN OPENSSH PRIVATE KEY-----",
        "API key abc",
        "ftp://a:b@c",
    ] {
        assert!(tells_a_secret(t), "{t}");
    }
    assert!(!tells_a_secret(
        "Rack 4, reboot on Sunday. See https://wiki.example/db"
    ));
}

fn any_shared() -> impl Strategy<Value = Shared> {
    let text = "[a-zA-Z0-9 é漢\"'\\\\#=\\[\\]]{0,20}";
    (
        "[a-z\"'\\\\ é]{0,20}x",
        proptest::collection::vec("[a-zA-Z é]{0,8}y", 0..4),
        "[a-z0-9][a-z0-9.-]{0,20}",
        proptest::option::of(1u16..),
        proptest::option::of("[a-z]{1,8}(@[a-z]{1,8})?(:22)?"),
        proptest::option::of(text),
        any::<bool>(),
    )
        .prop_map(
            |(name, folder, host, port, jump, notes, production)| Shared {
                name,
                folder,
                host,
                port,
                jump,
                notes,
                production,
                ..Shared::default()
            },
        )
}

proptest! {
    #[test]
    fn a_session_comes_back_as_it_was(b in any_shared(), rev in 1u64..1 << 53, seed in any::<[u8; 32]>()) {
        prop_assume!(b.check().is_ok());
        let k = Private::from_bytes(&seed).unwrap();
        let (bytes, d) = Doc::write(TEAM, ID, rev, Ok(&b), &k, 1).unwrap();
        prop_assert_eq!(d.body.as_ref(), Some(&b));
        prop_assert_eq!((d.rev, d.by), (rev, k.key()));
        prop_assert_eq!(Doc::parse(&bytes, TEAM), Ok(d));
    }

    /// One byte anywhere: the same content, or no session.
    #[test]
    fn no_changed_byte_gets_through(b in any_shared(), at in any::<prop::sample::Index>(), to in any::<u8>()) {
        prop_assume!(b.check().is_ok());
        let (mut bytes, d) = Doc::write(TEAM, ID, 3, Ok(&b), &key(1), 1).unwrap();
        let at = at.index(bytes.len());
        bytes[at] = to;
        if let Ok(x) = Doc::parse(&bytes, TEAM) {
            prop_assert_eq!(x, d);
        }
    }
}
