//! A scripted in-process FTP/FTPS server for the protocol tests (127.0.0.1 / ::1 only, no external host).
//! It logs every command line exactly as received, so tests can assert what the client did and did not send.

#![allow(dead_code)]

use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::{HandshakeKind, ServerConfig};
use std::collections::{BTreeMap, BTreeSet};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::TlsAcceptor;

pub trait Io: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Io for T {}

#[derive(Clone)]
pub struct Opts {
    /// FEAT lines (without the leading space).
    pub feat: Vec<&'static str>,
    pub epsv: bool,
    /// The IP put into PASV replies (the client must ignore it).
    pub pasv_reported_ip: [u8; 4],
    pub tls: Option<Arc<ServerConfig>>,
    /// A different config (certificate) for data connections; default: `tls`.
    pub data_tls: Option<Arc<ServerConfig>>,
    pub refuse_auth: bool,
    pub refuse_prot: bool,
    /// Answer PBSZ/PROT with 530 until logged in.
    pub pbsz_needs_login: bool,
    /// Like vsftpd `require_ssl_reuse=YES`: refuse a data connection whose TLS session is not resumed.
    pub require_reuse: bool,
    /// The connection is closed at the first TLS handshake, without an alert.
    pub drop_first_handshake: bool,
    pub user: &'static str,
    pub pass: &'static str,
    /// Put the attempted password into the 530 reply (a badly written server).
    pub echo_password: bool,
    pub ipv6: bool,
    /// Extra raw lines appended to every listing.
    pub extra_listing_lines: Vec<Vec<u8>>,
}

impl Default for Opts {
    fn default() -> Opts {
        Opts {
            feat: vec![
                "MLST type*;size*;modify*;perm*;",
                "UTF8",
                "EPSV",
                "SIZE",
                "MDTM",
            ],
            epsv: true,
            pasv_reported_ip: [192, 0, 2, 1], // TEST-NET-1: nothing listens there
            tls: None,
            data_tls: None,
            refuse_auth: false,
            refuse_prot: false,
            pbsz_needs_login: false,
            require_reuse: false,
            drop_first_handshake: false,
            user: "tester",
            pass: "pw-for-tests",
            echo_password: false,
            ipv6: false,
            extra_listing_lines: Vec::new(),
        }
    }
}

#[derive(Default)]
pub struct Fs {
    pub files: BTreeMap<Vec<u8>, Vec<u8>>,
    pub dirs: BTreeSet<Vec<u8>>,
}

#[derive(Default)]
pub struct State {
    pub log: Vec<Vec<u8>>,
    pub data_peers: Vec<SocketAddr>,
    /// For each TLS data connection: was the session resumed?
    pub data_resumed: Vec<bool>,
    pub fs: Fs,
}

pub struct Mock {
    pub addr: SocketAddr,
    pub state: Arc<Mutex<State>>,
}

impl Mock {
    pub async fn start(opts: Opts) -> Mock {
        let bind: SocketAddr = if opts.ipv6 {
            "[::1]:0".parse().unwrap()
        } else {
            "127.0.0.1:0".parse().unwrap()
        };
        let listener = TcpListener::bind(bind).await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = Arc::new(Mutex::new(State::default()));
        state.lock().unwrap().fs.dirs.insert(b"/".to_vec());
        let st = state.clone();
        tokio::spawn(async move {
            while let Ok((sock, _)) = listener.accept().await {
                tokio::spawn(handle(sock, opts.clone(), st.clone()));
            }
        });
        Mock { addr, state }
    }

    pub fn add_dir(&self, p: &[u8]) {
        self.state.lock().unwrap().fs.dirs.insert(p.to_vec());
    }

    pub fn add_file(&self, p: &[u8], data: &[u8]) {
        self.state
            .lock()
            .unwrap()
            .fs
            .files
            .insert(p.to_vec(), data.to_vec());
    }

    pub fn file(&self, p: &[u8]) -> Option<Vec<u8>> {
        self.state.lock().unwrap().fs.files.get(p).cloned()
    }

    pub fn log(&self) -> Vec<String> {
        self.state
            .lock()
            .unwrap()
            .log
            .iter()
            .map(|l| String::from_utf8_lossy(l).into_owned())
            .collect()
    }

    pub fn raw_log(&self) -> Vec<Vec<u8>> {
        self.state.lock().unwrap().log.clone()
    }

    pub fn data_peers(&self) -> Vec<SocketAddr> {
        self.state.lock().unwrap().data_peers.clone()
    }

    pub fn data_resumed(&self) -> Vec<bool> {
        self.state.lock().unwrap().data_resumed.clone()
    }
}

/// Self-signed certificate for `names`.
pub fn self_signed(names: &[&str]) -> (CertificateDer<'static>, PrivateKeyDer<'static>) {
    let ck =
        rcgen::generate_simple_self_signed(names.iter().map(|s| s.to_string()).collect::<Vec<_>>())
            .unwrap();
    (
        ck.cert.der().clone(),
        PrivateKeyDer::Pkcs8(ck.signing_key.serialize_der().into()),
    )
}

/// A CA and `n` leaf certificates for "localhost" signed by it.
pub fn ca_with_leaves(
    n: usize,
) -> (
    CertificateDer<'static>,
    Vec<(CertificateDer<'static>, PrivateKeyDer<'static>)>,
) {
    use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, DnType, IsCa, KeyPair};
    let mut p = CertificateParams::new(Vec::<String>::new()).unwrap();
    p.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    p.distinguished_name
        .push(DnType::CommonName, "Mock test CA");
    let ca = CertifiedIssuer::self_signed(p, KeyPair::generate().unwrap()).unwrap();
    let leaves = (0..n)
        .map(|_| {
            let key = KeyPair::generate().unwrap();
            let cert = CertificateParams::new(vec!["localhost".to_string()])
                .unwrap()
                .signed_by(&key, &ca)
                .unwrap();
            (
                cert.der().clone(),
                PrivateKeyDer::Pkcs8(key.serialize_der().into()),
            )
        })
        .collect();
    (ca.der().clone(), leaves)
}

pub fn server_config(
    cert: CertificateDer<'static>,
    key: PrivateKeyDer<'static>,
) -> Arc<ServerConfig> {
    server_config_with(
        cert,
        key,
        &[&rustls::version::TLS13, &rustls::version::TLS12],
    )
}

pub fn server_config_with(
    cert: CertificateDer<'static>,
    key: PrivateKeyDer<'static>,
    versions: &[&'static rustls::SupportedProtocolVersion],
) -> Arc<ServerConfig> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    Arc::new(
        ServerConfig::builder_with_provider(provider)
            .with_protocol_versions(versions)
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![cert], key)
            .unwrap(),
    )
}

async fn send(ctl: &mut Box<dyn Io>, line: &str) {
    let _ = ctl.write_all(format!("{line}\r\n").as_bytes()).await;
    let _ = ctl.flush().await;
}

async fn read_line(ctl: &mut Box<dyn Io>) -> Option<Vec<u8>> {
    let mut line = Vec::new();
    loop {
        let b = ctl.read_u8().await.ok()?;
        if b == b'\n' {
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            return Some(line);
        }
        line.push(b);
        if line.len() > 8192 {
            return None;
        }
    }
}

fn undouble_iac(a: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(a.len());
    let mut i = 0;
    while i < a.len() {
        out.push(a[i]);
        if a[i] == 0xFF && a.get(i + 1) == Some(&0xFF) {
            i += 1;
        }
        i += 1;
    }
    out
}

fn parent_and_name(p: &[u8]) -> (&[u8], &[u8]) {
    let i = p.iter().rposition(|&b| b == b'/').unwrap();
    (if i == 0 { b"/" } else { &p[..i] }, &p[i + 1..])
}

fn listing(st: &State, dir: &[u8], mlsd: bool) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    for d in &st.fs.dirs {
        if d.as_slice() != b"/" && parent_and_name(d).0 == dir {
            let name = parent_and_name(d).1;
            out.push(if mlsd {
                [b"type=dir;modify=20240101120000; ".as_slice(), name].concat()
            } else {
                [
                    b"drwxr-xr-x    2 u        g            4096 Jan  1 12:00 ".as_slice(),
                    name,
                ]
                .concat()
            });
        }
    }
    for (f, data) in &st.fs.files {
        if parent_and_name(f).0 == dir {
            let name = parent_and_name(f).1;
            out.push(if mlsd {
                [
                    format!(
                        "type=file;size={};modify=20240131235959;perm=rwd; ",
                        data.len()
                    )
                    .as_bytes(),
                    name,
                ]
                .concat()
            } else {
                [
                    format!(
                        "-rw-r--r--    1 u        g      {:>10} Jan 31 23:59 ",
                        data.len()
                    )
                    .as_bytes(),
                    name,
                ]
                .concat()
            });
        }
    }
    out
}

struct Conn {
    opts: Opts,
    st: Arc<Mutex<State>>,
    ctl: Box<dyn Io>,
    local_ip: IpAddr,
    pasv: Option<TcpListener>,
    prot_p: bool,
}

impl Conn {
    /// After the command was accepted: 150, accept the data connection, TLS if PROT P.
    async fn data(&mut self) -> Option<Box<dyn Io>> {
        send(&mut self.ctl, "150 Opening data connection").await;
        let l = self.pasv.take()?;
        let (s, peer) = tokio::time::timeout(Duration::from_secs(5), l.accept())
            .await
            .ok()?
            .ok()?;
        self.st.lock().unwrap().data_peers.push(peer);
        if !self.prot_p {
            return Some(Box::new(s));
        }
        let cfg = self.opts.data_tls.clone().or(self.opts.tls.clone())?;
        let tls = tokio::time::timeout(Duration::from_secs(5), TlsAcceptor::from(cfg).accept(s))
            .await
            .ok()?
            .ok()?;
        let resumed = tls.get_ref().1.handshake_kind() == Some(HandshakeKind::Resumed);
        self.st.lock().unwrap().data_resumed.push(resumed);
        if self.opts.require_reuse && !resumed {
            return None;
        }
        Some(Box::new(tls))
    }

    async fn open_listener(&mut self) -> u16 {
        let l = TcpListener::bind(SocketAddr::new(self.local_ip, 0))
            .await
            .unwrap();
        let port = l.local_addr().unwrap().port();
        self.pasv = Some(l);
        port
    }
}

async fn handle(sock: TcpStream, opts: Opts, st: Arc<Mutex<State>>) {
    let local_ip = sock.local_addr().unwrap().ip();
    let mut c = Conn {
        opts,
        st,
        ctl: Box::new(sock),
        local_ip,
        pasv: None,
        prot_p: false,
    };
    send(&mut c.ctl, "220 mock FTP ready").await;
    let (mut user_ok, mut logged_in) = (false, false);
    let mut cwd = b"/".to_vec();
    let mut rnfr: Option<Vec<u8>> = None;
    loop {
        let Some(line) = read_line(&mut c.ctl).await else {
            return;
        };
        c.st.lock().unwrap().log.push(line.clone());
        let (verb, arg) = match line.iter().position(|&b| b == b' ') {
            Some(i) => (
                String::from_utf8_lossy(&line[..i]).to_ascii_uppercase(),
                undouble_iac(&line[i + 1..]),
            ),
            None => (
                String::from_utf8_lossy(&line).to_ascii_uppercase(),
                Vec::new(),
            ),
        };
        let arg_s = String::from_utf8_lossy(&arg).into_owned();
        match verb.as_str() {
            "AUTH" => {
                if c.opts.refuse_auth || c.opts.tls.is_none() {
                    send(&mut c.ctl, "500 AUTH not understood").await;
                    continue;
                }
                send(&mut c.ctl, "234 AUTH TLS OK").await;
                let earlier =
                    c.st.lock()
                        .unwrap()
                        .log
                        .iter()
                        .filter(|l| l.starts_with(b"AUTH"))
                        .count();
                if c.opts.drop_first_handshake && earlier == 1 {
                    return;
                }
                let cfg = c.opts.tls.clone().unwrap();
                let plain = std::mem::replace(&mut c.ctl, Box::new(empty::EmptyRw));
                match TlsAcceptor::from(cfg).accept(plain).await {
                    Ok(t) => c.ctl = Box::new(t),
                    Err(_) => return,
                }
                continue;
            }
            "PBSZ" | "PROT" if c.opts.pbsz_needs_login && !logged_in => {
                send(&mut c.ctl, "530 Please login with USER and PASS").await;
                continue;
            }
            "PBSZ" => {
                send(&mut c.ctl, "200 PBSZ=0").await;
                continue;
            }
            "PROT" => {
                if c.opts.refuse_prot {
                    send(&mut c.ctl, "536 PROT P not supported").await;
                } else {
                    c.prot_p = arg == b"P";
                    send(&mut c.ctl, "200 PROT now Private").await;
                }
                continue;
            }
            "USER" => {
                user_ok = arg_s == c.opts.user || arg_s == "anonymous";
                send(&mut c.ctl, "331 Please specify the password").await;
                continue;
            }
            "PASS" => {
                let anon_ok = arg_s == "anonymous@";
                if user_ok && (arg_s == c.opts.pass || anon_ok) {
                    logged_in = true;
                    send(&mut c.ctl, "230 Login successful").await;
                } else if c.opts.echo_password {
                    send(
                        &mut c.ctl,
                        &format!("530 Login incorrect for password {arg_s}"),
                    )
                    .await;
                } else {
                    send(&mut c.ctl, "530 Login incorrect").await;
                }
                continue;
            }
            "QUIT" => {
                send(&mut c.ctl, "221 Goodbye").await;
                return;
            }
            _ if !logged_in && verb != "FEAT" => {
                send(&mut c.ctl, "530 Please login with USER and PASS").await;
                continue;
            }
            _ => {}
        }
        match verb.as_str() {
            "FEAT" => {
                let mut r = String::from("211-Features:\r\n");
                for f in &c.opts.feat {
                    r.push_str(&format!(" {f}\r\n"));
                }
                r.push_str("211 End");
                send(&mut c.ctl, &r).await;
            }
            "OPTS" => send(&mut c.ctl, "200 Always in UTF8 mode").await,
            "TYPE" => send(&mut c.ctl, "200 Switching to Binary mode").await,
            "PWD" => {
                send(
                    &mut c.ctl,
                    &format!(
                        "257 \"{}\" is the current directory",
                        String::from_utf8_lossy(&cwd)
                    ),
                )
                .await
            }
            "CWD" => {
                if c.st.lock().unwrap().fs.dirs.contains(&arg) {
                    cwd = arg;
                    send(&mut c.ctl, "250 Directory successfully changed").await;
                } else {
                    send(&mut c.ctl, "550 Failed to change directory").await;
                }
            }
            "EPSV" => {
                if !c.opts.epsv {
                    send(&mut c.ctl, "500 EPSV not understood").await;
                } else {
                    let port = c.open_listener().await;
                    send(
                        &mut c.ctl,
                        &format!("229 Entering Extended Passive Mode (|||{port}|)"),
                    )
                    .await;
                }
            }
            "PASV" => {
                if c.opts.ipv6 {
                    send(&mut c.ctl, "500 PASV on IPv6").await;
                } else {
                    let port = c.open_listener().await;
                    let [a, b, cc, d] = c.opts.pasv_reported_ip;
                    send(
                        &mut c.ctl,
                        &format!(
                            "227 Entering Passive Mode ({a},{b},{cc},{d},{},{})",
                            port / 256,
                            port % 256
                        ),
                    )
                    .await;
                }
            }
            "MLSD" | "LIST" => {
                let dir = if verb == "MLSD" {
                    arg.clone()
                } else {
                    cwd.clone()
                };
                if !c.st.lock().unwrap().fs.dirs.contains(&dir) {
                    send(&mut c.ctl, "550 No such directory").await;
                    continue;
                }
                let mut lines = listing(&c.st.lock().unwrap(), &dir, verb == "MLSD");
                lines.extend(c.opts.extra_listing_lines.iter().cloned());
                match c.data().await {
                    Some(mut d) => {
                        for l in lines {
                            let _ = d.write_all(&l).await;
                            let _ = d.write_all(b"\r\n").await;
                        }
                        let _ = d.shutdown().await;
                        send(&mut c.ctl, "226 Directory send OK").await;
                    }
                    None => send(&mut c.ctl, "522 Data connection refused").await,
                }
            }
            "RETR" => {
                if arg == b"/slow" {
                    send(&mut c.ctl, "150 Opening data connection").await;
                    tokio::time::sleep(Duration::from_secs(30)).await;
                    return;
                }
                let Some(data) = c.st.lock().unwrap().fs.files.get(&arg).cloned() else {
                    send(&mut c.ctl, "550 Failed to open file").await;
                    continue;
                };
                match c.data().await {
                    Some(mut d) => {
                        let _ = d.write_all(&data).await;
                        let _ = d.shutdown().await;
                        send(&mut c.ctl, "226 Transfer complete").await;
                    }
                    None => send(&mut c.ctl, "522 Data connection refused").await,
                }
            }
            "STOR" => {
                if !c
                    .st
                    .lock()
                    .unwrap()
                    .fs
                    .dirs
                    .contains(parent_and_name(&arg).0)
                {
                    send(&mut c.ctl, "553 Could not create file").await;
                    continue;
                }
                match c.data().await {
                    Some(mut d) => {
                        let mut buf = Vec::new();
                        let ok = d.read_to_end(&mut buf).await.is_ok();
                        c.st.lock().unwrap().fs.files.insert(arg, buf);
                        send(
                            &mut c.ctl,
                            if ok {
                                "226 Transfer complete"
                            } else {
                                "426 Transfer aborted"
                            },
                        )
                        .await;
                    }
                    None => send(&mut c.ctl, "522 Data connection refused").await,
                }
            }
            "SIZE" => {
                let size = c.st.lock().unwrap().fs.files.get(&arg).map(Vec::len);
                match size {
                    Some(n) => send(&mut c.ctl, &format!("213 {n}")).await,
                    None => send(&mut c.ctl, "550 Could not get file size").await,
                }
            }
            "MDTM" => {
                let exists = c.st.lock().unwrap().fs.files.contains_key(&arg);
                send(
                    &mut c.ctl,
                    if exists {
                        "213 20240131235959"
                    } else {
                        "550 No such file"
                    },
                )
                .await;
            }
            "MLST" => {
                let size = c.st.lock().unwrap().fs.files.get(&arg).map(Vec::len);
                match size {
                    Some(n) => {
                        let r = format!(
                            "250-Listing {arg_s}\r\n type=file;size={n};modify=20240131235959; {arg_s}\r\n250 End"
                        );
                        send(&mut c.ctl, &r).await;
                    }
                    None => send(&mut c.ctl, "550 No such file").await,
                }
            }
            "DELE" => {
                let removed = c.st.lock().unwrap().fs.files.remove(&arg).is_some();
                send(
                    &mut c.ctl,
                    if removed {
                        "250 Delete operation successful"
                    } else {
                        "550 Delete operation failed"
                    },
                )
                .await;
            }
            "MKD" => {
                c.st.lock().unwrap().fs.dirs.insert(arg.clone());
                send(&mut c.ctl, &format!("257 \"{arg_s}\" created")).await;
            }
            "RMD" => {
                let removed = c.st.lock().unwrap().fs.dirs.remove(&arg);
                send(
                    &mut c.ctl,
                    if removed {
                        "250 Remove directory operation successful"
                    } else {
                        "550 Remove failed"
                    },
                )
                .await;
            }
            "RNFR" => {
                if c.st.lock().unwrap().fs.files.contains_key(&arg) {
                    rnfr = Some(arg);
                    send(&mut c.ctl, "350 Ready for RNTO").await;
                } else {
                    send(&mut c.ctl, "550 RNFR command failed").await;
                }
            }
            "RNTO" => match rnfr.take() {
                Some(from) => {
                    {
                        let mut st = c.st.lock().unwrap();
                        let data = st.fs.files.remove(&from).unwrap();
                        st.fs.files.insert(arg, data);
                    }
                    send(&mut c.ctl, "250 Rename successful").await;
                }
                None => send(&mut c.ctl, "503 RNFR required first").await,
            },
            _ => send(&mut c.ctl, "502 Command not implemented").await,
        }
    }
}

/// `tokio::io::empty()` is read-only; a placeholder for the moment the control stream is being upgraded.
mod empty {
    use std::pin::Pin;
    use std::task::{Context, Poll};
    use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

    pub struct EmptyRw;
    impl AsyncRead for EmptyRw {
        fn poll_read(
            self: Pin<&mut Self>,
            _: &mut Context<'_>,
            _: &mut ReadBuf<'_>,
        ) -> Poll<std::io::Result<()>> {
            Poll::Ready(Ok(()))
        }
    }
    impl AsyncWrite for EmptyRw {
        fn poll_write(
            self: Pin<&mut Self>,
            _: &mut Context<'_>,
            b: &[u8],
        ) -> Poll<std::io::Result<usize>> {
            Poll::Ready(Ok(b.len()))
        }
        fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<std::io::Result<()>> {
            Poll::Ready(Ok(()))
        }
        fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<std::io::Result<()>> {
            Poll::Ready(Ok(()))
        }
    }
}

/// Loopback IPv4 address of the control peer, for assertions.
pub const LOOPBACK: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);
