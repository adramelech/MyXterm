//! Opt-in check against a real host the lead chooses: `MYXTERM_LAB_SSH=user@host` (or `user@host:port`).
//!
//! Uses the system ssh-agent (`SSH_AUTH_SOCK`, or the Windows OpenSSH agent / Pageant) plus the default identity files,
//! a temporary known_hosts accepted on first use **for this test only**, then runs `uname -a` and lists the SFTP home
//! directory. Nothing is written to `~/.ssh`, and no host name is stored in the repository.

mod support;

use myxterm_ssh::{
    AgentSource, AuthMethods, ConnectConfig, HopConfig, PromptKindTag, connect,
    default_identity_files,
};
use std::time::Duration;
use support::*;

#[tokio::test]
async fn lab_agent_exec_and_sftp_home() {
    let Ok(spec) = std::env::var("MYXTERM_LAB_SSH") else {
        eprintln!("SKIP: set MYXTERM_LAB_SSH=user@host[:port]");
        return;
    };
    let (user, hostport) = spec
        .split_once('@')
        .expect("MYXTERM_LAB_SSH=user@host[:port]");
    let (host, port) = match hostport.rsplit_once(':') {
        Some((h, p)) if !h.contains(':') => (h, p.parse().expect("port")),
        _ => (hostport, 22),
    };
    let d = tempfile::tempdir().unwrap();
    let kh = d.path().join("known_hosts");
    let mut target = HopConfig::new(host, port, user).with_methods(AuthMethods {
        agent: true,
        key_files: true,
        password: false,
        keyboard_interactive: false,
    });
    target.default_identity_files = default_identity_files();
    let mut c = ConnectConfig::new(target, vec![kh]);
    c.agent = AgentSource::Env;
    c.timeout = Duration::from_secs(20);

    // First use is accepted for this throwaway known_hosts only. An encrypted default key gets no passphrase (Cancel),
    // so the agent must hold the key.
    let broker = ScriptBroker::new(vec![accept_host()]);
    let conn = connect(c, broker.clone()).await.expect("connect");
    assert_eq!(broker.kinds(), vec![(0, PromptKindTag::HostKey)]);
    let hk = &conn.hops()[0].host_key;
    eprintln!("host key: {} {}", hk.algorithm(), hk.fingerprint());

    let out = conn
        .exec_output(&["uname", "-a"], 64 * 1024)
        .await
        .expect("exec");
    assert_eq!(out.exit_status, Some(0));
    let uname = String::from_utf8_lossy(&out.stdout);
    assert!(!uname.trim().is_empty());
    eprintln!("uname -a: {}", uname.trim());

    let sftp = conn.open_sftp().await.expect("sftp");
    let home = sftp.canonicalize(".").await.expect("canonicalize");
    let entries = sftp.read_dir(home.clone()).await.expect("read_dir").count();
    eprintln!("sftp home {home}: {entries} entries");
    drop(sftp);
    conn.disconnect().await;
}

/// BUG-310 against a real OpenSSH before 7.2, which lists no signatures and takes RSA keys only with SHA-1:
/// `MYXTERM_LAB_OLD_SSH=user@host:port` and `MYXTERM_LAB_OLD_KEY=<unencrypted RSA key file>`.
#[tokio::test]
async fn lab_old_openssh_takes_the_rsa_key_only_with_the_switch() {
    let (Ok(spec), Ok(key)) = (
        std::env::var("MYXTERM_LAB_OLD_SSH"),
        std::env::var("MYXTERM_LAB_OLD_KEY"),
    ) else {
        eprintln!("SKIP: set MYXTERM_LAB_OLD_SSH=user@host:port and MYXTERM_LAB_OLD_KEY");
        return;
    };
    let (user, hostport) = spec.split_once('@').expect("user@host:port");
    let (host, port) = hostport.rsplit_once(':').expect("user@host:port");
    for on in [false, true] {
        let d = tempfile::tempdir().unwrap();
        let mut target = HopConfig::new(host, port.parse().expect("port"), user)
            .with_identity_file(&key)
            .with_methods(AuthMethods {
                agent: false,
                key_files: true,
                password: false,
                keyboard_interactive: false,
            });
        target.legacy.rsa_sha1_user_sig = on;
        let mut c = ConnectConfig::new(target, vec![d.path().join("known_hosts")]);
        c.agent = AgentSource::Disabled;
        c.timeout = Duration::from_secs(20);
        let r = connect(c, ScriptBroker::new(vec![accept_host()])).await;
        if on {
            let conn = r.expect("connect");
            let used = &conn.hops()[0].legacy_used;
            assert!(
                used.iter()
                    .any(|u| u.starts_with("SHA-1 RSA signature (key ")
                        && u.contains("doesn't say which signatures")),
                "{used:?}"
            );
            conn.disconnect().await;
        } else {
            let e = r.expect_err("refused").to_string();
            assert!(
                e.contains("SHA-1 signatures with my RSA key (ssh-rsa)"),
                "{e}"
            );
        }
    }
}

/// RUSSH_0_67_R1 B1 against a real OpenSSH whose `RekeyLimit` is tiny (`RekeyLimit 1M 10s`), so that keys change in the
/// middle of everything: `MYXTERM_LAB_REKEY=user@host:port[,…]` and `MYXTERM_LAB_REKEY_KEY=<unencrypted key file>`.
/// Every byte is compared, a second channel is answered meanwhile, and an idle connection outlives two timed rekeys.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lab_rekeys_in_the_middle_of_everything() {
    use myxterm_ssh::ChannelEvent;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let (Ok(specs), Ok(key)) = (
        std::env::var("MYXTERM_LAB_REKEY"),
        std::env::var("MYXTERM_LAB_REKEY_KEY"),
    ) else {
        eprintln!("SKIP: set MYXTERM_LAB_REKEY=user@host:port and MYXTERM_LAB_REKEY_KEY");
        return;
    };
    const LINES: u64 = 1_500_000;
    const FILE: usize = 24 << 20;
    for spec in specs.split(',') {
        let (user, hostport) = spec.split_once('@').expect("user@host:port");
        let (host, port) = hostport.rsplit_once(':').expect("user@host:port");
        let d = tempfile::tempdir().unwrap();
        let target = HopConfig::new(host, port.parse().expect("port"), user)
            .with_identity_file(&key)
            .with_methods(AuthMethods {
                agent: false,
                key_files: true,
                password: false,
                keyboard_interactive: false,
            });
        let mut c = ConnectConfig::new(target, vec![d.path().join("known_hosts")]);
        c.agent = AgentSource::Disabled;
        c.timeout = Duration::from_secs(20);
        let conn = connect(c, ScriptBroker::new(vec![accept_host()]))
            .await
            .expect("connect");
        let kex = &conn.hops()[0].negotiated;
        eprintln!("{port}: {kex:?}");

        // A flood read by a reader that stops now and then.
        let started = std::time::Instant::now();
        let flood = async {
            let cmd = format!("awk 'BEGIN{{for(i=0;i<{LINES};i++)printf \"%d %d\\n\",i,i*7}}'");
            let mut ex = conn.exec_command(&cmd).await.expect("exec");
            let (mut line, mut next, mut since) = (Vec::new(), 0u64, 0usize);
            while let Some(ev) = ex.recv().await {
                match ev {
                    ChannelEvent::Data(b) => {
                        since += b.len();
                        for &x in b.iter() {
                            if x != b'\n' {
                                line.push(x);
                                continue;
                            }
                            assert_eq!(
                                String::from_utf8_lossy(&line),
                                format!("{next} {}", next * 7),
                                "line {next}"
                            );
                            next += 1;
                            line.clear();
                        }
                        if since > 6 << 20 {
                            since = 0;
                            tokio::time::sleep(Duration::from_millis(700)).await;
                        }
                    }
                    ChannelEvent::Stderr(b) => panic!("{}", String::from_utf8_lossy(&b)),
                    _ => {}
                }
            }
            assert_eq!(next, LINES);
        };
        // A file up and down again over SFTP at the same time.
        let data: Vec<u8> = (0..FILE)
            .map(|i| (i % 251) as u8 ^ (i >> 13) as u8)
            .collect();
        let name = format!("mxqa-rekey-{port}.bin");
        let file = async {
            let sftp = conn.open_sftp().await.expect("sftp");
            let mut f = sftp.create(&name).await.expect("create");
            f.write_all(&data).await.expect("upload");
            f.shutdown().await.expect("close");
            let mut back = Vec::new();
            let mut f = sftp.open(&name).await.expect("open");
            f.read_to_end(&mut back).await.expect("download");
            assert!(back == data, "the file came back different");
            let _ = sftp.remove_file(&name).await;
        };
        // Someone types in a third channel.
        let echo = async {
            let mut ch = conn.open_exec_stream("cat").await.expect("cat");
            let mut worst = Duration::ZERO;
            for i in 0..60u32 {
                let t = std::time::Instant::now();
                ch.write_all(&i.to_be_bytes()).await.expect("typed");
                ch.flush().await.expect("flush");
                let mut b = [0; 4];
                tokio::time::timeout(Duration::from_secs(20), ch.read_exact(&mut b))
                    .await
                    .expect("an answer within 20 s")
                    .expect("echo");
                assert_eq!(u32::from_be_bytes(b), i);
                worst = worst.max(t.elapsed());
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            worst
        };
        let ((), (), worst) = tokio::join!(flood, file, echo);
        eprintln!(
            "{port}: all data right in {:.1} s, slowest echo {worst:?}",
            started.elapsed().as_secs_f32()
        );

        tokio::time::sleep(Duration::from_secs(23)).await;
        conn.test_rekey().await.expect("a rekey from our side");
        let out = conn.exec_output(&["echo", "still here"], 1024).await;
        assert_eq!(out.expect("after the pause").stdout, b"still here\n");
        conn.disconnect().await;
    }
}

/// Real servers, old and new, and one behind another: `MYXTERM_LAB_SERVERS=user@host:port[/old][/via=user@host:port],…`
/// with `MYXTERM_LAB_SERVERS_KEY=<unencrypted key file>`. `old`: it has only algorithms behind the legacy switches, so it
/// is refused without them and named with them. `nosftp` skips the file. Each one: sign-in, a command, 8 MiB through a
/// command and back, and 8 MiB up and down over SFTP, every byte compared.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lab_servers_old_and_new() {
    use myxterm_ssh::LegacyAlgorithms;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let (Ok(specs), Ok(key)) = (
        std::env::var("MYXTERM_LAB_SERVERS"),
        std::env::var("MYXTERM_LAB_SERVERS_KEY"),
    ) else {
        eprintln!("SKIP: set MYXTERM_LAB_SERVERS and MYXTERM_LAB_SERVERS_KEY");
        return;
    };
    let hop = |at: &str| {
        let (user, hostport) = at.split_once('@').expect("user@host:port");
        let (host, port) = hostport.rsplit_once(':').expect("user@host:port");
        HopConfig::new(host, port.parse().expect("port"), user)
            .with_identity_file(&key)
            .with_methods(AuthMethods {
                agent: false,
                key_files: true,
                password: false,
                keyboard_interactive: false,
            })
    };
    let data: Vec<u8> = (0..8usize << 20)
        .map(|i| (i % 251) as u8 ^ (i >> 13) as u8)
        .collect();
    for (n, spec) in specs.split(',').enumerate() {
        let mut words = spec.split('/');
        let at = words.next().expect("user@host:port");
        let words: Vec<&str> = words.collect();
        let (old, via) = (
            words.contains(&"old"),
            words.iter().find_map(|w| w.strip_prefix("via=")),
        );
        let config = |legacy, known: &std::path::Path| {
            let mut target = hop(at);
            target.legacy = legacy;
            let mut c = ConnectConfig::new(target, vec![known.to_path_buf()]);
            if let Some(via) = via {
                c = c.with_jump(hop(via));
            }
            c.agent = AgentSource::Disabled;
            c.timeout = Duration::from_secs(20);
            c
        };
        let d = tempfile::tempdir().unwrap();
        let known = d.path().join("known_hosts");
        let answers = || ScriptBroker::new(vec![accept_host(), accept_host()]);
        let mut legacy = LegacyAlgorithms::default();
        if old {
            let e = connect(config(legacy, &known), answers())
                .await
                .expect_err("refused without the switches");
            eprintln!("{n}: without the switches: {e}");
            legacy = LegacyAlgorithms {
                rsa_sha1_user_sig: true,
                sha1_kex: true,
                group1_kex: true,
                ssh_rsa_host_key: true,
                cbc_ciphers: true,
                hmac_sha1: true,
            };
        }
        let conn = connect(config(legacy, &known), answers())
            .await
            .unwrap_or_else(|e| panic!("{n} {spec}: {e}"));
        let last = conn.hops().last().expect("a hop");
        eprintln!(
            "{n}: {} hops, {:?}, legacy {:?}",
            conn.hops().len(),
            last.negotiated,
            last.legacy_used
        );
        assert_eq!(!last.legacy_used.is_empty(), old, "{spec}");

        let out = conn.exec_output(&["echo", "hello"], 1024).await;
        assert_eq!(out.expect("exec").stdout, b"hello\n");

        let ch = conn.open_exec_stream("cat").await.expect("cat");
        let (mut from, mut to) = tokio::io::split(ch);
        let mut back = Vec::new();
        let (sent, got) = tokio::join!(
            async {
                to.write_all(&data).await?;
                to.shutdown().await
            },
            from.read_to_end(&mut back)
        );
        sent.expect("sent");
        got.expect("received");
        assert!(back == data, "{spec}: the bytes came back different");

        if !words.contains(&"nosftp") {
            let name = format!("mxqa-servers-{n}.bin");
            let sftp = conn.open_sftp().await.expect("sftp");
            let mut f = sftp.create(&name).await.expect("create");
            f.write_all(&data).await.expect("upload");
            f.shutdown().await.expect("close");
            let mut back = Vec::new();
            let mut f = sftp.open(&name).await.expect("open");
            f.read_to_end(&mut back).await.expect("download");
            assert!(back == data, "{spec}: the file came back different");
            sftp.remove_file(&name).await.expect("removed");
        }
        conn.disconnect().await;
    }
}
