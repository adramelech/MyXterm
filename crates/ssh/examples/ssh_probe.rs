//! Read-only interop probe for public SSH servers (docs/testing/PUBLIC_INTEROP_2026-11-28.md).
//!
//! ```text
//! cargo run -p myxterm-ssh --example ssh_probe -- <host> <port> <user> --key <throwaway private key>
//!     [--keys <ssh-keyscan output>] [--modes first-use,pinned,pinned-hashed,wrong-pin]
//! ```
//!
//! Goes only as far as key exchange, the host-key check and the list of authentication methods the server offers.
//! The only credential ever offered is the `--key` file, which must be a freshly generated key registered nowhere;
//! password, keyboard-interactive and the agent are switched off, and any secret prompt is answered with Cancel. No
//! channel (shell, exec, SFTP) is opened. known_hosts is always a temporary file; `~/.ssh` is never read or written.
//!
//! Modes (one connection each):
//! - `first-use`: empty known_hosts. The connection goes through a loopback tap that keeps the two cleartext KEXINIT
//!   packets, so the offered and negotiated algorithms can be shown even though authentication fails (the engine only
//!   reports its negotiated names on success). The host key prompt is answered "connect once".
//! - `pinned`: known_hosts holds the `--keys` lines (every key type, plain host name); the presented key must be
//!   `Known` with no prompt.
//! - `pinned-hashed`: one hashed entry for the ed25519 key, written with `KnownHosts::add`; again `Known`, no prompt.
//! - `wrong-pin`: known_hosts pins a different ed25519 key (the throwaway key's public half) for the host; the engine
//!   must refuse with "host key changed" before any authentication.

use myxterm_ssh::{
    AgentSource, Answer, AuthMethods, Broker, ConnectConfig, HopConfig, HopLabel, HostKey,
    KnownHosts, Notice, Prompt, PromptKind, connect, lookup_name,
};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// Records every prompt and notice; accepts an unknown host key once; cancels anything that asks for a secret.
#[derive(Default)]
struct ProbeBroker {
    log: Mutex<Vec<String>>,
    host_key_prompts: Mutex<Vec<(String, String)>>,
    secret_prompts: Mutex<usize>,
}

impl ProbeBroker {
    fn push(&self, s: String) {
        self.log.lock().expect("log").push(s);
    }
}

impl Broker for ProbeBroker {
    async fn prompt(&self, prompt: Prompt) -> Answer {
        match &prompt.kind {
            PromptKind::HostKey {
                algorithm,
                fingerprint,
                ..
            } => {
                self.push(format!(
                    "prompt: unknown host key {algorithm} {fingerprint} -> connect once"
                ));
                self.host_key_prompts
                    .lock()
                    .expect("hk")
                    .push((algorithm.clone(), fingerprint.clone()));
                Answer::AcceptHostKey
            }
            other => {
                *self.secret_prompts.lock().expect("n") += 1;
                self.push(format!(
                    "prompt: UNEXPECTED secret prompt {:?} -> Cancel",
                    other.tag()
                ));
                Answer::Cancel
            }
        }
    }

    fn notice(&self, _hop: &HopLabel, notice: Notice) {
        let s = match notice {
            Notice::Phase(p) => format!("phase: {p:?}"),
            Notice::Banner(b) => format!("banner ({} bytes of server text)", b.as_str().len()),
            other => format!("notice: {other:?}"),
        };
        self.push(s);
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// KEXINIT capture (RFC 4253 §7.1): the identification line, then the first binary packet, both in cleartext.

const SNIFF_CAP: usize = 64 * 1024;

struct KexInit {
    ident: String,
    lists: Vec<Vec<String>>,
}

fn parse_kexinit(buf: &[u8]) -> Option<KexInit> {
    // Lines before the identification string are allowed from servers (RFC 4253 §4.2).
    let mut at = 0;
    let ident = loop {
        let nl = buf[at..].iter().position(|&b| b == b'\n')? + at;
        let line = String::from_utf8_lossy(&buf[at..nl]).trim_end().to_string();
        at = nl + 1;
        if line.starts_with("SSH-") {
            break line;
        }
    };
    let pkt = &buf[at..];
    let len = u32::from_be_bytes(pkt.get(0..4)?.try_into().ok()?) as usize;
    let pad = *pkt.get(4)? as usize;
    let payload = pkt.get(5..4 + len - pad)?;
    if *payload.first()? != 20 {
        return None;
    }
    let mut p = 1 + 16; // message type, cookie
    let mut lists = Vec::new();
    for _ in 0..10 {
        let n = u32::from_be_bytes(payload.get(p..p + 4)?.try_into().ok()?) as usize;
        p += 4;
        let s = std::str::from_utf8(payload.get(p..p + n)?).ok()?;
        p += n;
        lists.push(if s.is_empty() {
            Vec::new()
        } else {
            s.split(',').map(str::to_string).collect()
        });
    }
    Some(KexInit { ident, lists })
}

fn first_common(client: &[String], server: &[String], skip: impl Fn(&str) -> bool) -> String {
    client
        .iter()
        .filter(|c| !skip(c))
        .find(|c| server.contains(c))
        .cloned()
        .unwrap_or_else(|| "(none in common)".into())
}

fn is_aead(cipher: &str) -> bool {
    cipher.contains("-gcm@") || cipher.starts_with("chacha20-poly1305")
}

fn report_kex(c: &KexInit, s: &KexInit) {
    println!("  server ident: {}", s.ident);
    println!("  our ident:    {}", c.ident);
    let names = [
        "kex",
        "host key",
        "cipher c->s",
        "cipher s->c",
        "mac c->s",
        "mac s->c",
        "compression c->s",
        "compression s->c",
    ];
    for (i, n) in names.iter().enumerate().take(5) {
        println!("  we offer     {n}: {}", c.lists[i].join(","));
        println!("  server offers {n}: {}", s.lists[i].join(","));
    }
    let pseudo = |a: &str| a.starts_with("ext-info-") || a.starts_with("kex-strict-");
    let kex = first_common(&c.lists[0], &s.lists[0], pseudo);
    let hk = first_common(&c.lists[1], &s.lists[1], |_| false);
    let cs = first_common(&c.lists[2], &s.lists[2], |_| false);
    let sc = first_common(&c.lists[3], &s.lists[3], |_| false);
    let mac = |cipher: &str, ci: &[String], si: &[String]| {
        if is_aead(cipher) {
            "(implicit: AEAD cipher)".to_string()
        } else {
            first_common(ci, si, |_| false)
        }
    };
    let mcs = mac(&cs, &c.lists[4], &s.lists[4]);
    let msc = mac(&sc, &c.lists[5], &s.lists[5]);
    let comp = first_common(&c.lists[6], &s.lists[6], |_| false);
    let strict = c.lists[0]
        .iter()
        .any(|a| a == "kex-strict-c-v00@openssh.com")
        && s.lists[0]
            .iter()
            .any(|a| a == "kex-strict-s-v00@openssh.com");
    let ext_info = s.lists[0].iter().any(|a| a == "ext-info-s");
    println!(
        "  NEGOTIATED (computed from both KEXINITs): kex={kex} hostkey={hk} cipher={cs}/{sc} mac={mcs}/{msc} comp={comp}"
    );
    println!(
        "  strict KEX (Terrapin mitigation) on both sides: {strict}; server ext-info-s: {ext_info}"
    );
}

async fn pump(
    mut from: tokio::net::tcp::OwnedReadHalf,
    mut to: tokio::net::tcp::OwnedWriteHalf,
) -> Vec<u8> {
    let mut sniff = Vec::new();
    let mut buf = vec![0u8; 16 * 1024];
    loop {
        match from.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                if sniff.len() < SNIFF_CAP {
                    let take = n.min(SNIFF_CAP - sniff.len());
                    sniff.extend_from_slice(&buf[..take]);
                }
                if to.write_all(&buf[..n]).await.is_err() {
                    break;
                }
            }
        }
    }
    let _ = to.shutdown().await;
    sniff
}

// ---------------------------------------------------------------------------------------------------------------------

struct Args {
    host: String,
    port: u16,
    user: String,
    key: PathBuf,
    keys: Option<PathBuf>,
    modes: Vec<String>,
}

fn args() -> Args {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let flag = |name: &str| {
        a.iter()
            .position(|x| x == name)
            .and_then(|i| a.get(i + 1).cloned())
    };
    let pos: Vec<&String> = {
        let mut skip = false;
        a.iter()
            .filter(|x| {
                if skip {
                    skip = false;
                    return false;
                }
                if x.starts_with("--") {
                    skip = true;
                    return false;
                }
                true
            })
            .collect()
    };
    if pos.len() < 3 || flag("--key").is_none() {
        eprintln!(
            "usage: ssh_probe <host> <port> <user> --key <throwaway key> [--keys <keyscan file>] [--modes first-use,pinned,pinned-hashed,wrong-pin]"
        );
        std::process::exit(2);
    }
    Args {
        host: pos[0].clone(),
        port: pos[1].parse().expect("port"),
        user: pos[2].clone(),
        key: flag("--key").expect("key").into(),
        keys: flag("--keys").map(PathBuf::from),
        modes: flag("--modes")
            .unwrap_or_else(|| "first-use".into())
            .split(',')
            .map(str::to_string)
            .collect(),
    }
}

/// `<host> <alg> <base64>` lines as ssh-keyscan prints them.
fn keyscan_keys(args: &Args) -> Vec<HostKey> {
    let path = args.keys.as_ref().expect("--keys is needed for this mode");
    std::fs::read_to_string(path)
        .expect("keys file")
        .lines()
        .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
        .filter_map(|l| HostKey::from_openssh(l.split_once(' ')?.1).ok())
        .collect()
}

fn config(host: &str, port: u16, user: &str, key: &Path, known_hosts: &Path) -> ConnectConfig {
    let hop = HopConfig::new(host, port, user)
        .with_identity_file(key)
        .with_methods(AuthMethods {
            agent: false,
            key_files: true,
            password: false,
            keyboard_interactive: false,
        });
    let mut c = ConnectConfig::new(hop, vec![known_hosts.to_path_buf()]);
    c.agent = AgentSource::Disabled;
    c.timeout = Duration::from_secs(15);
    c.keepalive = None;
    c
}

async fn run(args: &Args, mode: &str, dir: &Path) {
    println!(
        "== {}:{} as {:?}, mode {mode}",
        args.host, args.port, args.user
    );
    let kh = dir.join(format!("known_hosts-{mode}"));
    std::fs::write(&kh, "").expect("known_hosts");
    let broker = Arc::new(ProbeBroker::default());

    let mut tap = None;
    let (host, port) = match mode {
        "first-use" => {
            let addrs: Vec<SocketAddr> = tokio::net::lookup_host((args.host.as_str(), args.port))
                .await
                .expect("resolve")
                .collect();
            let target = *addrs
                .iter()
                .find(|a| a.is_ipv4())
                .or(addrs.first())
                .expect("address");
            let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
            let local_port = listener.local_addr().expect("addr").port();
            println!("  via loopback tap to {target}");
            tap = Some(tokio::spawn(async move {
                let (local, _) = listener.accept().await.ok()?;
                let upstream = TcpStream::connect(target).await.ok()?;
                let _ = upstream.set_nodelay(true);
                let (lr, lw) = local.into_split();
                let (ur, uw) = upstream.into_split();
                let c2s = tokio::spawn(pump(lr, uw));
                let s2c = tokio::spawn(pump(ur, lw));
                Some((c2s.await.ok()?, s2c.await.ok()?))
            }));
            ("127.0.0.1".to_string(), local_port)
        }
        "pinned" => {
            // The keyscan lines as they are (plain host name, every key type): what a user gets from ssh-keyscan or
            // a provider's published known_hosts lines. (`KnownHosts::add` records one key per host, by design.)
            let mut lines = String::new();
            for k in keyscan_keys(args) {
                println!("  pinned {} {}", k.algorithm(), k.fingerprint());
                lines.push_str(&format!(
                    "{} {}\n",
                    lookup_name(&args.host, args.port),
                    k.to_openssh()
                ));
            }
            std::fs::write(&kh, lines).expect("known_hosts");
            (args.host.clone(), args.port)
        }
        "pinned-hashed" | "wrong-pin" => {
            // One hashed entry written by `KnownHosts::add`: the ed25519 key from --keys, or for wrong-pin a
            // different ed25519 key (the throwaway key's public half).
            let key = if mode == "pinned-hashed" {
                keyscan_keys(args)
                    .into_iter()
                    .find(|k| k.algorithm() == "ssh-ed25519")
                    .expect("an ed25519 key in --keys")
            } else {
                let pubkey = std::fs::read_to_string(args.key.with_extension("pub"))
                    .expect("throwaway .pub");
                HostKey::from_openssh(&pubkey).expect("pub key")
            };
            KnownHosts::add(&kh, &args.host, args.port, &key, true).expect("add");
            println!(
                "  pinned (hashed) {} {}",
                key.algorithm(),
                key.fingerprint()
            );
            (args.host.clone(), args.port)
        }
        other => {
            println!("  unknown mode {other}");
            return;
        }
    };

    let t0 = Instant::now();
    let res = connect(
        config(&host, port, &args.user, &args.key, &kh),
        broker.clone(),
    )
    .await;
    let ms = t0.elapsed().as_millis();
    for l in broker.log.lock().expect("log").iter() {
        println!("  {l}");
    }
    match res {
        Ok(conn) => {
            for h in conn.hops() {
                println!(
                    "  CONNECTED in {ms} ms: host key {} {} ({:?}), authenticated with {}, engine negotiated {:?}",
                    h.host_key.algorithm(),
                    h.host_key.fingerprint(),
                    h.host_key_status,
                    h.authenticated_with,
                    h.negotiated
                );
            }
            conn.disconnect().await;
            println!("  disconnected (no channel was opened)");
        }
        Err(e) => {
            println!("  ERROR after {ms} ms [{}]: {e}", e.category());
        }
    }
    println!(
        "  secret prompts: {} (must be 0); known_hosts after run: {} bytes",
        *broker.secret_prompts.lock().expect("n"),
        std::fs::metadata(&kh).map(|m| m.len()).unwrap_or(0)
    );
    if let Some(t) = tap {
        match tokio::time::timeout(Duration::from_secs(10), t).await {
            Ok(Ok(Some((c2s, s2c)))) => match (parse_kexinit(&c2s), parse_kexinit(&s2c)) {
                (Some(c), Some(s)) => report_kex(&c, &s),
                _ => println!("  could not parse both KEXINIT packets"),
            },
            _ => println!("  tap did not finish"),
        }
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let args = args();
    let dir = tempfile::tempdir().expect("tempdir");
    for mode in &args.modes {
        run(&args, mode, dir.path()).await;
    }
}
