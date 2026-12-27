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
