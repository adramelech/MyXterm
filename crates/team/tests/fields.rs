//! What becomes of each field of a session when a team sends it to another place (REG-296). It walks over all of them, so that
//! the next feature's field can't be forgotten.

mod common;
use common::*;
use myxterm_sessions::look::{Kept, Look};
use myxterm_sessions::*;
use myxterm_team::plan::Choice;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

fn s(t: &str) -> Option<String> {
    Some(t.to_owned())
}

/// Every field set to something else than its default. No `..Default::default()` anywhere: a new field doesn't compile here
/// until somebody has thought about it, and the test below fails until it is stripped or in its table.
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
        team: Some(TeamMark::default()),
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

fn leaves(prefix: &str, v: &Value, out: &mut BTreeMap<String, Value>) {
    match v {
        Value::Object(m) => {
            for (k, v) in m {
                let p = if prefix.is_empty() {
                    k.clone()
                } else {
                    format!("{prefix}.{k}")
                };
                leaves(&p, v, out);
            }
        }
        _ => {
            out.insert(prefix.to_owned(), v.clone());
        }
    }
}

/// What stays at a host the team has chosen, and why it gives that host nothing. Whatever isn't here has to go off.
const STAYS: &[(&str, &str)] = &[
    (
        "the team's own word, or the same as before",
        "id name folder port jump user environment notes team.id team.team",
    ),
    (
        "how it looks and is found here",
        "agent_notes favorite order files_auto look.background look.cursor look.future look.icon look.tint terminal.bell \
         terminal.picture.file terminal.picture.fit terminal.picture.strength desktop.embed desktop.fullscreen \
         desktop.monitors desktop.fast_picture desktop.sharp_picture desktop.legacy_graphics desktop.keyboard",
    ),
    (
        "how fast and how long",
        "term terminal.paste_block terminal.paste_block_ms terminal.paste_line_ms terminal.paste_wait ssh.compression \
         ssh.connect_timeout_secs ssh.keepalive_secs ssh.no_auto_reconnect ssh.no_monitor desktop.keep_alive_mins",
    ),
    (
        "makes it stricter; the engine's config is asked before it connects",
        "ssh.ask_sign_in ssh.engine ssh.files_only desktop.nla desktop.require_tls",
    ),
    (
        "keeps this person's folder from giving it a login or root (SESS-002)",
        "own.sign_in own.root",
    ),
    (
        "a signature tells a host nothing it could use elsewhere (review M4)",
        "identity_file ssh.certificate_file",
    ),
    (
        "this person's way out, without the password for it",
        "ssh.proxy.host ssh.proxy.kind ssh.proxy.port ssh.proxy.username desktop.gateway.host desktop.gateway.port \
         desktop.gateway.user desktop.tunnel_via",
    ),
    ("about this computer", "mosh.client"),
    (
        "writes on this computer only",
        "log.folder log.format log.if_exists log.mode log.record log.template \
         log.timestamps",
    ),
    (
        "of kinds that no team can share",
        "rlogin.command rlogin.local_user rlogin.size ftp.anonymous ftp.folder ftp.mode s3.addressing \
         s3.bucket s3.folder s3.region s3.security s3.service serial.port \
         shell working_dir wsl_distro",
    ),
];

#[test]
fn every_field_is_decided_for_a_new_place() {
    let mut w = world();
    let id = w.known(&shared("db", "10.0.0.1"));
    w.member.edit(&id, |e| {
        let own = full();
        *e = Entry {
            id: e.id.clone(),
            team: e.team.clone(),
            name: e.name.clone(),
            host: e.host.clone(),
            port: e.port,
            jump: e.jump.clone(),
            kind: e.kind,
            folder: e.folder.clone(),
            ..own
        };
    });
    let map = |e: &Entry| {
        let mut m = BTreeMap::new();
        leaves("", &serde_json::to_value(e).unwrap(), &mut m);
        m
    };
    let before = map(w.member.get(&id).unwrap());
    w.change(&id, &shared("db", "10.0.0.2"));
    w.member.say(&id, Choice::Take);
    let after = map(w.member.get(&id).unwrap());
    assert_eq!(after["host"], "10.0.0.2");
    let stays: BTreeSet<&str> = (before.iter())
        .filter(|(k, v)| after.get(*k) == Some(*v))
        .map(|(k, _)| k.as_str())
        .collect();
    let known: BTreeSet<&str> = (STAYS.iter())
        .flat_map(|(_, all)| all.split_whitespace())
        .collect();
    let new: Vec<_> = stays.difference(&known).collect();
    assert!(new.is_empty(), "stays at a new place: {new:?}");
    let gone: Vec<_> = known.difference(&stays).collect();
    assert!(gone.is_empty(), "goes off by now: {gone:?}");
    assert!(before.len() > stays.len() + 15, "it did set the others");
}
