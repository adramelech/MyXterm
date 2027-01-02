//! Which fields are synced, and the bytes two computers compare.

mod common;
use common::*;
use myxterm_sessions::env_labels::EnvLabels;
use myxterm_sessions::look::{Kept, Look};
use myxterm_sessions::*;
use myxterm_sync::item::{
    Body, Col, FIELDS, What, column, hash, leaves, put_session, session_body,
};
use serde_json::Value;
use std::collections::BTreeSet;

fn s(t: &str) -> Option<String> {
    Some(t.to_owned())
}

/// Every field set to something else than its default. No `..Default::default()` anywhere: a new field of a session doesn't
/// compile here until somebody has decided about it, and the test below fails until it is in the table.
fn full() -> Entry {
    Entry {
        id: "x".into(),
        name: "web".into(),
        folder: vec!["East".into()],
        host: "192.0.2.1".into(),
        user: s("root"),
        port: Some(2222),
        jump: s("gate"),
        identity_file: s("MARK/key"),
        environment: s("staging"),
        notes: s("line\nline"),
        agent_notes: s("MARK agents"),
        kind: Kind::Mosh,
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
                host: "proxy.example".into(),
                port: 3128,
                username: s("me"),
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
            tunnel_via: s("gate"),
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
                host: "gw.example".into(),
                port: Some(8443),
                same_user: true,
                user: s("edge"),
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
            url: "https://192.0.2.1/".into(),
        },
        ftp: ftp::FtpOptions {
            mode: ftp::FtpMode::Plain,
            anonymous: true,
            folder: s("pub"),
        },
        s3: s3::S3Options {
            service: s3::S3Service::Custom,
            region: "eu".into(),
            security: s3::S3Security::Plain,
            addressing: s3::S3Addressing::VirtualHost,
            bucket: s("bucket"),
            folder: s("folder"),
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
                file: "/home/me/lab.png".into(),
                fit: terminal::PictureFit::Tile,
                strength: terminal::PictureStrength::Strong,
            }),
        },
        term: s("xterm"),
        order: Some(3),
        files_auto: Some(true),
        team: None,
        look: Look {
            tint: s("none"),
            icon: s("cloud"),
            other: [
                ("background".to_owned(), Kept::Text("#112233".into())),
                ("cursor".to_owned(), Kept::Text("#445566".into())),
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

fn paths(prefix: &str, v: &Value, out: &mut BTreeSet<String>) {
    match v {
        Value::Object(m) if column(prefix).is_none() => {
            for (k, v) in m {
                let p = if prefix.is_empty() {
                    k.clone()
                } else {
                    format!("{prefix}.{k}")
                };
                paths(&p, v, out);
            }
        }
        _ => {
            out.insert(prefix.to_owned());
        }
    }
}

#[test]
fn every_field_of_a_session_is_decided() {
    let mut set = BTreeSet::new();
    let marked = Entry {
        team: Some(TeamMark::default()),
        ..full()
    };
    paths("", &serde_json::to_value(marked).expect("json"), &mut set);
    set.remove("look.future");
    let known: BTreeSet<String> = FIELDS.iter().map(|(p, _)| (*p).to_owned()).collect();
    assert_eq!(set, known, "left: fields of a session, right: the table");
}

#[test]
fn only_the_table_leaves_and_only_the_table_comes_in() {
    let e = full();
    let body = session_body(&e, &|_| None).expect("fit");
    let text = Value::Object(body.clone()).to_string();
    assert!(!text.contains("MARK"), "{text}");
    let sent: BTreeSet<&str> = leaves(&body).into_keys().collect();
    let free: BTreeSet<&str> = (FIELDS.iter())
        .filter(|(_, c)| *c != Col::Local)
        .map(|(p, _)| *p)
        .collect();
    assert_eq!(sent, free);
    // Onto a session that has only local fields: both halves are there.
    let mut bare = put_session(&e, &Body::new(), &|_| None).unwrap_or_default();
    bare.name.clear();
    let whole = put_session(&e, &body, &|_| None).expect("put");
    assert_eq!(whole, e, "a session's own body changes nothing");
    // Onto a session that isn't here: nothing local appears.
    let new = put_session(
        &Entry {
            id: "x".into(),
            ..Entry::default()
        },
        &body,
        &|_| None,
    );
    let new = new.expect("put");
    assert!(!format!("{new:?}").contains("MARK"));
    assert_eq!(session_body(&new, &|_| None).expect("fit"), body);
}

/// S8: another value here means that every item of every user looks edited after an update.
#[test]
fn the_hash_is_fixed() {
    let body = session_body(&full(), &|_| None).expect("fit");
    assert_eq!(
        hash(What::Session, &body),
        include_str!("full.sha256").trim()
    );
    let small = session_body(&ssh("x", "web", "192.0.2.1"), &|_| None).expect("fit");
    assert_eq!(
        Value::Object(small.clone()).to_string().len(),
        r#"{"host":"192.0.2.1","name":"web"}"#.len()
    );
    // sha256 of `session:{"host":"192.0.2.1","name":"web"}`
    assert_eq!(
        hash(What::Session, &small),
        include_str!("small.sha256").trim()
    );
}

/// Every weaker or rerouting field alone, on a session that is here, waits; every other one goes in at once.
#[test]
fn each_field_alone_waits_or_not_as_the_table_says() {
    let full = full();
    let body = session_body(&full, &|_| None).expect("fit");
    let mut bare = ssh("x", "web", "192.0.2.1");
    bare.kind = Kind::Mosh;
    bare.environment = s("staging");
    // The base has a proxy, S3 and so on already, or one field alone would be no whole table.
    bare.ssh.proxy = Some(Proxy {
        kind: ProxyKind::Socks5,
        host: "other.example".into(),
        port: 1080,
        username: None,
        credential: None,
    });
    let empty = session_body(&bare, &|_| None).expect("fit");
    let mut tried = 0;
    for (path, (col, value)) in leaves(&body) {
        if path.starts_with("s3.") || path == "environment" || path == "kind" {
            continue; // Only whole; M7 has its own tests.
        }
        let set = |b: &Body| {
            let mut b = Value::Object(b.clone());
            let at = format!("/{}", path.replace('.', "/"));
            if let Some(v) = b.pointer_mut(&at) {
                *v = value.clone();
            } else {
                let (dir, key) = path.rsplit_once('.').unwrap_or(("", path));
                let mut at = &mut b;
                for d in dir.split('.').filter(|d| !d.is_empty()) {
                    let m = at.as_object_mut().expect("object");
                    at = m.entry(d).or_insert_with(|| Value::Object(Body::new()));
                }
                at.as_object_mut()
                    .expect("object")
                    .insert(key.to_owned(), value.clone());
            }
            let Value::Object(b) = b else { unreachable!() };
            put_session(&bare, &b, &|_| None).expect(path)
        };
        let with = set(&empty);
        if with == bare {
            continue; // The base has the same value (name, host).
        }
        tried += 1;
        for (from, to, waits) in [
            (&bare, &with, matches!(col, Col::Route | Col::On)),
            (&with, &bare, matches!(col, Col::Route | Col::Off)),
        ] {
            let cloud = Cloud::default();
            let (mut a, mut b) = Pc::pair(&cloud);
            a.edit(|l| l.sessions = vec![from.clone(), ssh("gate", "gate", "192.0.2.9")]);
            a.pass();
            let r = b.pass();
            for row in &r.rows {
                b.take(row);
            }
            b.pass();
            a.pass();
            a.edit(|l| l.sessions[0] = to.clone());
            a.pass();
            let r = b.pass();
            assert_eq!(!r.rows.is_empty(), waits, "{path} {col:?} {:?}", r.rows);
            assert_eq!(b.session("x").as_ref() == Some(from), waits, "{path}");
        }
    }
    assert!(tried > 30, "{tried}");
}

/// M7 as a property: whatever another computer does to labels and environments, no session here is guarded less without a
/// row.
#[test]
fn m7_nothing_gets_looser_by_itself() {
    let mut rng = Rng(7);
    let tags = [
        "", "prod", "staging", "lab", "test", "dr", "core", "Live", "x9",
    ];
    for round in 0..150 {
        let cloud = Cloud::default();
        let (mut a, mut b) = Pc::pair(&cloud);
        let shuffle = |rng: &mut Rng, l: &mut myxterm_sync::item::Local| {
            for e in &mut l.sessions {
                if rng.below(2) == 0 {
                    e.environment = s(tags[rng.below(tags.len())]).filter(|t| !t.is_empty());
                }
            }
            let mut new = Vec::new();
            for name in ["dr", "core", "x9"] {
                if rng.below(3) > 0 {
                    new.push(label(name, rng.below(2) == 0));
                }
            }
            l.labels = labels(&new);
        };
        a.edit(|l| {
            l.sessions = (0..4)
                .map(|n| ssh(&format!("s{n}"), &format!("n{n}"), "192.0.2.1"))
                .collect();
        });
        a.edit(|l| shuffle(&mut rng, l));
        a.pass();
        for row in &b.pass().rows {
            b.take(row);
        }
        for w in ["lab", "test", "dr", "core"] {
            if rng.below(2) == 0 {
                b.edit(|l| drop(l.labels.set_lab_class(w, true)));
            }
        }
        for _ in 0..3 {
            a.edit(|l| shuffle(&mut rng, l));
            a.pass();
            let before = b.disk.local.borrow().clone();
            b.pass();
            let after = b.disk.local.borrow().clone();
            let class = |l: &myxterm_sync::item::Local, id: &str, labels: &EnvLabels| {
                let e = l.sessions.iter().find(|e| e.id == id).cloned();
                e.map(|e| myxterm_sync::item::class(e.environment.as_deref(), labels))
            };
            for e in &before.sessions {
                let (x, y) = (
                    class(&before, &e.id, &before.labels),
                    class(&after, &e.id, &after.labels),
                );
                if let (Some(x), Some(y)) = (x, y) {
                    assert!(
                        !myxterm_sync::item::looser(x, y),
                        "round {round} {}: {x:?} {y:?}",
                        e.id
                    );
                }
            }
        }
    }
}
