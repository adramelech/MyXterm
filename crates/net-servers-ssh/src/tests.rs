//! The server as clients meet it: our own, OpenSSH, and hostile ones.

use crate::client_for_tests::Trusting;
use crate::stuck::common;
use crate::{ClientKey, HostKey, ONLY_FILES, Shell, Ssh, WANTS_A_TERMINAL};
use myxterm_net_servers::login::{Gate, Password, USER};
use myxterm_net_servers::share::Share;
use myxterm_net_servers::shell::{IDLE, NoShell, Running, Shells, Size};
use myxterm_net_servers::{
    Common, End, Env, Event, GuestNews, Left, Refusal, Run, Service, Services, StartError, State,
};
use russh::client::{self, AuthResult, Handle};
use russh::keys::PrivateKeyWithHashAlg;
use russh::{Channel, ChannelMsg, client::Msg};
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _};
use tokio::net::TcpStream;

const WAIT: Duration = Duration::from_secs(20);

struct Up {
    run: Run,
    events: Receiver<Event>,
    at: SocketAddr,
    gate: Arc<Gate>,
    #[cfg_attr(
        not(unix),
        expect(dead_code, reason = "only the tests with OpenSSH need it")
    )]
    host: HostKey,
    dir: tempfile::TempDir,
}

/// A folder that isn't one of the refused kinds: on Windows the temporary folder is a program's own.
fn ordinary() -> tempfile::TempDir {
    match cfg!(windows) {
        true => {
            let exe = std::env::current_exe().expect("this program");
            tempfile::tempdir_in(exe.parent().expect("its folder"))
        }
        false => tempfile::tempdir(),
    }
    .expect("folder")
}

fn begin(
    common: Common,
    dir: &Path,
    uploads: bool,
    key: Option<ClientKey>,
) -> (Run, Receiver<Event>, Arc<Gate>, HostKey) {
    let share = Share::open(dir, &Env::default(), uploads, false).expect("open");
    begin_with(common, Some(Arc::new(share)), None, key)
}

fn begin_with(
    common: Common,
    share: Option<Arc<Share>>,
    shell: Option<Shell>,
    key: Option<ClientKey>,
) -> (Run, Receiver<Event>, Arc<Gate>, HostKey) {
    begin_for(common, share, shell, key, None)
}

/// `old`: also for old devices, with this RSA key.
fn begin_for(
    common: Common,
    share: Option<Arc<Share>>,
    shell: Option<Shell>,
    key: Option<ClientKey>,
    old: Option<HostKey>,
) -> (Run, Receiver<Event>, Arc<Gate>, HostKey) {
    let gate = Arc::new(Gate::new(Password::made().expect("password")));
    let host = HostKey::made().expect("key");
    let ssh = Ssh {
        port: 0,
        share,
        shell,
        gate: Arc::clone(&gate),
        key,
        host: host.clone(),
        old,
    };
    let (tx, events) = channel();
    let run = myxterm_net_servers::start(
        common,
        || Ok(vec![Box::new(ssh) as Box<dyn Service>] as Services),
        move |e| {
            let _ = tx.send(e);
        },
    )
    .expect("thread");
    (run, events, gate, host)
}

/// Only a shell, or beside a folder.
fn up_with_a_shell(shells: Arc<dyn Shells>, idle: Duration, files: bool) -> Up {
    let dir = ordinary();
    let share = files
        .then(|| Arc::new(Share::open(dir.path(), &Env::default(), true, false).expect("open")));
    let begun = begin_with(common(), share, Some(Shell { shells, idle }), None);
    is_up(begun, dir)
}

fn up(uploads: bool, key: Option<ClientKey>) -> Up {
    let dir = ordinary();
    std::fs::write(dir.path().join("fw 1.bin"), piece(300_000)).expect("file");
    std::fs::write(dir.path().join(".secret"), b"secret").expect("file");
    std::fs::create_dir(dir.path().join("ios")).expect("folder");
    let begun = begin(common(), dir.path(), uploads, key);
    is_up(begun, dir)
}

fn is_up(begun: (Run, Receiver<Event>, Arc<Gate>, HostKey), dir: tempfile::TempDir) -> Up {
    let (run, events, gate, host) = begun;
    let at = match events.recv_timeout(WAIT) {
        Ok(Event::Listening(at)) => at[0].addr,
        other => panic!("{other:?}"),
    };
    Up {
        run,
        events,
        at,
        gate,
        host,
        dir,
    }
}

fn piece(n: usize) -> Vec<u8> {
    (0..n).map(|i| (i % 251) as u8).collect()
}

impl Up {
    fn password(&self) -> String {
        self.gate.password().show().to_string()
    }

    async fn connect(&self) -> Handle<Trusting> {
        client::connect(Arc::default(), self.at, Trusting)
            .await
            .expect("connect")
    }

    async fn sign_in(&self) -> Handle<Trusting> {
        let mut s = self.connect().await;
        let r = s.authenticate_password(USER, self.password()).await;
        assert!(r.expect("answer").success());
        s
    }

    async fn sftp(&self) -> Sftp<impl AsyncRead + AsyncWrite + Unpin + use<>> {
        let session = self.sign_in().await;
        let c = session.channel_open_session().await.expect("channel");
        c.request_subsystem(true, "sftp").await.expect("ask");
        let mut s = Sftp {
            s: c.into_stream(),
            next: 0,
            _session: session,
        };
        s.send(1, 3, &[]).await;
        assert_eq!(s.hear().await, (2, 3, vec![]));
        s
    }
}

struct Sftp<S> {
    s: S,
    next: u32,
    _session: Handle<Trusting>,
}

fn text(b: &[u8]) -> Vec<u8> {
    [&(b.len() as u32).to_be_bytes(), b].concat()
}

impl<S: AsyncRead + AsyncWrite + Unpin> Sftp<S> {
    async fn send(&mut self, kind: u8, id: u32, rest: &[u8]) {
        let mut b = (rest.len() as u32 + 5).to_be_bytes().to_vec();
        b.push(kind);
        b.extend(id.to_be_bytes());
        b.extend(rest);
        self.s.write_all(&b).await.expect("send");
        self.s.flush().await.expect("send");
    }

    /// Kind, number, rest.
    async fn hear(&mut self) -> (u8, u32, Vec<u8>) {
        let n = self.s.read_u32().await.expect("length");
        let kind = self.s.read_u8().await.expect("kind");
        let id = self.s.read_u32().await.expect("number");
        let mut b = vec![0; n as usize - 5];
        self.s.read_exact(&mut b).await.expect("rest");
        (kind, id, b)
    }

    async fn ask(&mut self, kind: u8, rest: &[&[u8]]) -> (u8, Vec<u8>) {
        self.next += 1;
        let id = self.next;
        self.send(kind, id, &rest.concat()).await;
        let (kind, of, b) = self.hear().await;
        assert_eq!(of, id);
        (kind, b)
    }

    /// The code of a status answer.
    async fn code(&mut self, kind: u8, rest: &[&[u8]]) -> u32 {
        let (kind, b) = self.ask(kind, rest).await;
        assert_eq!(kind, 101, "a status");
        u32::from_be_bytes(b[..4].try_into().expect("code"))
    }

    /// Opens a file and gives its handle as the client must send it.
    async fn open(&mut self, path: &str, how: u32) -> Result<Vec<u8>, u32> {
        let rest = [
            text(path.as_bytes()),
            how.to_be_bytes().to_vec(),
            vec![0; 4],
        ]
        .concat();
        let (kind, b) = self.ask(3, &[&rest]).await;
        match kind {
            102 => Ok(b),
            _ => Err(u32::from_be_bytes(b[..4].try_into().expect("code"))),
        }
    }
}

fn block<T>(f: impl Future<Output = T>) -> T {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("runtime")
        .block_on(async { tokio::time::timeout(3 * WAIT, f).await.expect("in time") })
}

const NO_SUCH: u32 = 2;
const DENIED: u32 = 3;
const FAILURE: u32 = 4;
const UNKNOWN: u32 = 8;

#[test]
fn files_go_out_and_come_in() {
    let up = up(true, None);
    block(async {
        let mut s = up.sftp().await;
        // The way in is "/", whatever the client calls it.
        for path in ["", ".", "/", "../../.."] {
            let (kind, b) = s.ask(16, &[&text(path.as_bytes())]).await;
            assert_eq!((kind, &b[..9]), (104, &b"\0\0\0\x01\0\0\0\x01/"[..]));
        }
        let (_, folder) = s.ask(11, &[&text(b"/")]).await;
        let (kind, b) = s.ask(12, &[&folder]).await;
        let list = String::from_utf8_lossy(&b).into_owned();
        assert_eq!((kind, &b[..4]), (104, &[0, 0, 0, 2][..]), "{list}");
        assert!(list.contains("fw 1.bin") && list.contains("drwxr-xr-x"));
        assert!(!list.contains("secret"));
        assert_eq!(s.code(12, &[&folder]).await, 1, "the end");
        assert_eq!(s.code(4, &[&folder]).await, 0);
        assert_eq!(s.code(4, &[&folder]).await, UNKNOWN, "closed already");

        let file = s.open("/fw 1.bin", 1).await.expect("open");
        let mut all: Vec<u8> = Vec::new();
        loop {
            let (at, most) = (all.len() as u64, u32::MAX);
            let ask = [&at.to_be_bytes()[..], &most.to_be_bytes()].concat();
            let (kind, b) = s.ask(5, &[&file, &ask]).await;
            if kind == 101 {
                break;
            }
            assert!(b.len() <= (64 << 10) + 4, "a bound of our own");
            all.extend(&b[4..]);
        }
        assert_eq!(all, piece(300_000));
        assert_eq!(s.code(4, &[&file]).await, 0);

        // Under another name first, as WinSCP does it.
        let new = s.open("/ios/up.filepart", 2 | 8 | 16).await.expect("new");
        let write = |at: u64, b: &[u8]| [at.to_be_bytes().to_vec(), text(b)].concat();
        assert_eq!(s.code(6, &[&new, &write(0, b"hello ")]).await, 0);
        assert_eq!(s.code(6, &[&new, &write(6, b"there")]).await, 0);
        assert!(!up.dir.path().join("ios/up.filepart").exists(), "not whole");
        assert_eq!(s.code(10, &[&new, &[0; 4]]).await, 0, "rights: ignored");
        assert_eq!(s.code(4, &[&new]).await, 0);
        let names = [text(b"/ios/up.filepart"), text(b"/ios/up.cfg")].concat();
        assert_eq!(s.code(18, &[&names]).await, 0);
        let there = std::fs::read(up.dir.path().join("ios/up.cfg"));
        assert_eq!(there.expect("read"), b"hello there");
        assert_eq!(s.code(14, &[&text(b"/new"), &[0; 4]]).await, 0);
        assert!(up.dir.path().join("new").is_dir());
    });
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let m = std::fs::metadata(up.dir.path().join("ios/up.cfg")).expect("file");
        assert_eq!(m.permissions().mode() & 0o111, 0, "nothing to run");
    }
}

/// Review R1, M6 and section 5.2: one line for each thing that is refused.
#[test]
fn what_sftp_refuses() {
    let up = up(true, None);
    block(async {
        let mut s = up.sftp().await;
        assert_eq!(s.open("/gone", 1).await, Err(NO_SUCH));
        assert_eq!(s.open("/.secret", 1).await, Err(DENIED));
        assert_eq!(s.open("/ios", 1).await, Err(DENIED), "a folder");
        assert_eq!(s.open("/fw 1.bin", 2).await, Err(FAILURE), "there already");
        assert_eq!(s.open("/a", 1 | 2 | 8).await, Err(UNKNOWN), "both ways");
        assert_eq!(s.open("/a", 2 | 4 | 8).await, Err(UNKNOWN), "append");
        assert!(s.open("/a", 0).await.is_err(), "neither way");
        for (kind, rest, what) in [
            (13, text(b"/fw 1.bin"), "remove"),
            (15, text(b"/ios"), "rmdir"),
            (19, text(b"/fw 1.bin"), "readlink"),
            (20, [text(b"/a"), text(b"/etc/passwd")].concat(), "symlink"),
            (200, text(b"posix-rename@openssh.com"), "extension"),
            (99, vec![], "unknown"),
        ] {
            assert_eq!(s.code(kind, &[&rest]).await, UNKNOWN, "{what}");
        }
        let names = [text(b"/fw 1.bin"), text(b"/mine")].concat();
        assert_eq!(s.code(18, &[&names]).await, DENIED, "not one that came in");
        assert_eq!(s.code(17, &[&text(b"/\xff\xfe")]).await, DENIED, "no UTF-8");
        // Far behind the end: a huge file made of nothing.
        // Listings have an end, and each costs memory only as long as its handle.
        for _ in 0..4 {
            assert_eq!(s.ask(11, &[&text(b"/")]).await.0, 102);
        }
        let mut s = up.sftp().await;
        let new = s.open("/gap", 2 | 8).await.expect("new");
        let far = [(4u64 << 30).to_be_bytes().to_vec(), text(b"x")].concat();
        assert_eq!(s.code(6, &[&new, &far]).await, FAILURE);
        assert_ne!(s.code(4, &[&new]).await, 0, "nothing of it stays");
        assert!(!up.dir.path().join("gap").exists());
        // Handles have an end.
        let mut opened = 0;
        while s.open("/fw 1.bin", 1).await.is_ok() {
            opened += 1;
            assert!(opened < 100);
        }
        assert_eq!(opened, 16);
    });
}

#[test]
fn without_uploads_nothing_comes_in() {
    let up = up(false, None);
    block(async {
        let mut s = up.sftp().await;
        assert_eq!(s.open("/a", 2 | 8).await, Err(DENIED));
        assert_eq!(s.code(14, &[&text(b"/new"), &[0; 4]]).await, DENIED);
        let names = [text(b"/fw 1.bin"), text(b"/mine")].concat();
        assert_eq!(s.code(18, &[&names]).await, DENIED);
    });
    assert_eq!(std::fs::read_dir(up.dir.path()).expect("list").count(), 3);
}

/// A packet that isn't one ends the channel; a length costs no memory before its bytes are there.
#[test]
fn broken_packets_end_the_channel() {
    let up = up(true, None);
    block(async {
        for bad in [
            &[0xff; 4][..],
            &[0, 0, 0, 0],
            &[0, 0, 0, 4, 1, 2, 3, 4],
            // stat with a path longer than the packet
            &[0, 0, 0, 9, 17, 0, 0, 0, 1, 0, 0, 1, 0],
            // init for a second time
            &[0, 0, 0, 5, 1, 0, 0, 0, 3],
        ] {
            let mut s = up.sftp().await;
            s.s.write_all(bad).await.expect("send");
            s.s.flush().await.expect("send");
            assert_eq!(s.s.read(&mut [0; 9]).await.expect("end"), 0, "{bad:?}");
        }
    });
}

/// What a channel said until its end: text on both ways, the exit code, and whether requests were granted.
async fn listen(mut c: Channel<Msg>) -> (String, Option<u32>, Vec<bool>) {
    let (mut out, mut code, mut granted) = (Vec::new(), None, Vec::new());
    while let Some(m) = c.wait().await {
        match m {
            ChannelMsg::Data { data } | ChannelMsg::ExtendedData { data, .. } => out.extend(data),
            ChannelMsg::ExitStatus { exit_status } => code = Some(exit_status),
            ChannelMsg::Success => granted.push(true),
            ChannelMsg::Failure => granted.push(false),
            ChannelMsg::Close => break,
            _ => {}
        }
        // The library never says "closed" to the side that closed.
        if granted.last() == Some(&false) {
            c.close().await.expect("close");
            break;
        }
    }
    (String::from_utf8_lossy(&out).into(), code, granted)
}

/// Review R1, M5: every request that isn't "files".
#[test]
fn only_files_and_nothing_else() {
    let up = up(true, None);
    block(async {
        let s = up.sign_in().await;
        let open = async || s.channel_open_session().await.expect("channel");
        let c = open().await;
        c.request_shell(true).await.expect("ask");
        let (text, code, granted) = listen(c).await;
        assert_eq!((code, granted), (Some(1), vec![true]));
        assert!(text.contains(ONLY_FILES));

        let refused = async |c: Channel<Msg>, what: &str| {
            let (text, code, granted) = listen(c).await;
            assert_eq!(
                (text.as_str(), code, granted),
                ("", None, vec![false]),
                "{what}"
            );
        };
        let c = open().await;
        c.request_pty(true, "xterm", 80, 24, 0, 0, &[])
            .await
            .expect("ask");
        refused(c, "pty").await;
        let c = open().await;
        c.set_env(true, "LD_PRELOAD", "x").await.expect("ask");
        refused(c, "env").await;
        let c = open().await;
        c.agent_forward(true).await.expect("ask");
        refused(c, "agent").await;
        let c = open().await;
        c.request_x11(true, false, "MIT-MAGIC-COOKIE-1", "00", 0)
            .await
            .expect("ask");
        refused(c, "x11").await;
        for command in [
            "id",
            "sh",
            "scp -t a; id",
            "scp -S sh -f x",
            "sftp-server",
            "",
        ] {
            let c = open().await;
            c.exec(true, command).await.expect("ask");
            refused(c, command).await;
        }
        for name in ["shell", "netconf", "SFTP", ""] {
            let c = open().await;
            c.request_subsystem(true, name).await.expect("ask");
            refused(c, name).await;
        }
        // One thing for each channel.
        let c = open().await;
        c.request_subsystem(true, "sftp").await.expect("ask");
        c.request_subsystem(true, "sftp").await.expect("ask");
        assert_eq!(listen(c).await.2, [true, false]);

        // No way through this computer to anywhere.
        let there = TcpStreamDoor::open();
        let r = s
            .channel_open_direct_tcpip("127.0.0.1", there.port(), "127.0.0.1", 1)
            .await;
        assert!(r.is_err(), "direct-tcpip");
        let r = s.channel_open_direct_streamlocal("/tmp/x").await;
        assert!(r.is_err(), "streamlocal");
        assert!(there.nobody_came());
        assert!(s.tcpip_forward("127.0.0.1", 0).await.is_err(), "forward");
        assert!(s.streamlocal_forward("/tmp/myxterm-no").await.is_err());
    });
}

struct TcpStreamDoor(std::net::TcpListener);

impl TcpStreamDoor {
    fn open() -> Self {
        let l = std::net::TcpListener::bind("127.0.0.1:0").expect("port");
        l.set_nonblocking(true).expect("mode");
        TcpStreamDoor(l)
    }

    fn port(&self) -> u32 {
        self.0.local_addr().expect("address").port().into()
    }

    fn nobody_came(&self) -> bool {
        self.0.accept().is_err()
    }
}

#[test]
fn a_connection_has_four_channels() {
    let up = up(true, None);
    block(async {
        let s = up.sign_in().await;
        let mut open = Vec::new();
        for _ in 0..4 {
            open.push(s.channel_open_session().await.expect("channel"));
        }
        assert!(s.channel_open_session().await.is_err());
        // One after the other there is no end.
        drop(open.pop().expect("one").close().await);
        let began = Instant::now();
        loop {
            match s.channel_open_session().await {
                Ok(c) => {
                    c.request_shell(true).await.expect("ask");
                    listen(c).await;
                    break;
                }
                Err(_) => assert!(began.elapsed() < WAIT),
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    });
}

/// Review R1, M3 to M5: a password three times, one key if a person chose it, and no other way in.
#[test]
fn who_may_sign_in() {
    let chosen = HostKey::made().expect("key");
    let public = chosen
        .known_hosts("[::1]:22".parse().expect("address"))
        .expect("line");
    let public = public.split_once(' ').expect("host").1;
    let up = up(true, ClientKey::parse(public));
    let with = |k: &HostKey| PrivateKeyWithHashAlg::new(Arc::new(k.0.clone()), None);
    block(async {
        let mut s = up.connect().await;
        let r = s.authenticate_none(USER).await.expect("answer");
        let AuthResult::Failure {
            remaining_methods, ..
        } = r
        else {
            panic!("nobody comes in with nothing")
        };
        let mut names: Vec<String> = remaining_methods
            .iter()
            .map(|m| <&str>::from(m).to_string())
            .collect();
        names.sort();
        assert_eq!(names, ["password", "publickey"]);
        let other = HostKey::made().expect("key");
        let r = s.authenticate_publickey(USER, with(&other)).await;
        assert!(!r.expect("answer").success(), "not the chosen key");
        let r = s.authenticate_publickey("root", with(&chosen)).await;
        assert!(!r.expect("answer").success(), "another name");
        let r = s.authenticate_publickey(USER, with(&chosen)).await;
        assert!(r.expect("answer").success());

        drop(s);
        let mut s = up.connect().await;
        let r = s.authenticate_keyboard_interactive_start(USER, None).await;
        assert!(!format!("{r:?}").contains("Success"));
        let r = s.authenticate_password(USER, "").await;
        assert!(!r.expect("answer").success(), "empty");
        drop(s);
        // Two mistakes are nobody's fault.
        let mut s = up.connect().await;
        for _ in 0..2 {
            let r = s.authenticate_password(USER, "wrong").await;
            assert!(!r.expect("answer").success());
        }
        let r = s.authenticate_password(USER, up.password()).await;
        assert!(r.expect("answer").success());
        drop(s);
        // After more of them even the right one is wrong, for this address and for a while.
        let mut s = up.connect().await;
        for _ in 0..2 {
            let _ = s.authenticate_password(USER, "wrong").await;
        }
        drop(s);
        let mut s = up.connect().await;
        let r = s.authenticate_password(USER, up.password()).await;
        assert!(!r.is_ok_and(|r| r.success()));
    });
}

/// Code review R1, C-S9: a certificate opens nothing, not even one for the chosen key, and takes no way from the client.
#[test]
fn a_certificate_opens_nothing() {
    use russh::keys::ssh_key::certificate::{Builder, CertType};
    let chosen = HostKey::made().expect("key");
    let line = chosen.known_hosts("10.0.0.5:22".parse().expect("address"));
    let line = line.expect("line");
    let up = up(
        false,
        ClientKey::parse(line.split_once(' ').expect("host").1),
    );
    let now = std::time::SystemTime::now();
    let hour = Duration::from_secs(3600);
    let mut b = Builder::new_with_validity_times(
        vec![7; 16],
        chosen.0.public_key().key_data().clone(),
        now - hour,
        now + hour,
    )
    .expect("times");
    b.cert_type(CertType::User).expect("type");
    b.key_id("me").expect("name");
    b.valid_principal(USER).expect("user");
    let cert = b.sign(&chosen.0).expect("signed");
    block(async {
        let mut s = up.connect().await;
        let r = s
            .authenticate_openssh_cert(USER, Arc::new(chosen.0.clone()), cert)
            .await;
        assert!(!r.expect("answer").success());
        let key = PrivateKeyWithHashAlg::new(Arc::new(chosen.0.clone()), None);
        let r = s.authenticate_publickey(USER, key).await;
        assert!(r.expect("answer").success(), "the key itself still does");
    });
}

/// Review R1, M3: the first packet, name by name.
fn first_packet(at: std::net::SocketAddr) -> Vec<String> {
    block(async {
        let mut s = TcpStream::connect(at).await.expect("connect");
        s.write_all(b"SSH-2.0-test\r\n").await.expect("send");
        let mut banner = Vec::new();
        while !banner.ends_with(b"\r\n") {
            banner.push(s.read_u8().await.expect("banner"));
        }
        assert_eq!(banner, b"SSH-2.0-files\r\n", "no version and no program");
        let n = s.read_u32().await.expect("length") as usize;
        let mut p = vec![0; n];
        s.read_exact(&mut p).await.expect("packet");
        assert_eq!(p[1], 20, "KEXINIT");
        let mut rest = &p[18..];
        let mut lists = Vec::new();
        for _ in 0..10 {
            let n = u32::from_be_bytes(rest[..4].try_into().expect("length")) as usize;
            lists.push(String::from_utf8(rest[4..4 + n].to_vec()).expect("names"));
            rest = &rest[4 + n..];
        }
        lists
    })
}

#[test]
fn the_offered_algorithms_are_the_written_ones() {
    let up = up(false, None);
    let lists = first_packet(up.at);
    let ciphers = "chacha20-poly1305@openssh.com,aes256-gcm@openssh.com,aes128-gcm@openssh.com,\
                   aes256-ctr,aes192-ctr,aes128-ctr";
    let macs =
        "hmac-sha2-256-etm@openssh.com,hmac-sha2-512-etm@openssh.com,hmac-sha2-256,hmac-sha2-512";
    let kex = "mlkem768x25519-sha256,curve25519-sha256,curve25519-sha256@libssh.org,\
               ext-info-s,kex-strict-s-v00@openssh.com";
    let want = [
        kex,
        "ssh-ed25519",
        ciphers,
        ciphers,
        macs,
        macs,
        "none",
        "none",
        "",
        "",
    ];
    assert_eq!(lists, want);

    // Code review R1, C-S9: with the switch for old devices the strong ones still come first.
    let dir = ordinary();
    let share = Share::open(dir.path(), &Env::default(), false, false).expect("open");
    let rsa = HostKey::made_rsa().expect("key");
    let begun = begin_for(common(), Some(Arc::new(share)), None, None, Some(rsa));
    let old = is_up(begun, dir);
    let ciphers = format!("{ciphers},aes256-cbc,aes192-cbc,aes128-cbc");
    let macs = format!("{macs},hmac-sha1");
    let want = [
        "mlkem768x25519-sha256,curve25519-sha256,curve25519-sha256@libssh.org,\
         diffie-hellman-group14-sha256,diffie-hellman-group14-sha1,\
         ext-info-s,kex-strict-s-v00@openssh.com",
        "ssh-ed25519,rsa-sha2-512,rsa-sha2-256,ssh-rsa",
        &ciphers,
        &ciphers,
        &macs,
        &macs,
        "none",
        "none",
        "",
        "",
    ];
    assert_eq!(first_packet(old.at), want);
}

/// The page hears who came and what went, and never a password.
#[test]
fn the_page_hears_of_it_and_can_end_it() {
    let up = up(true, None);
    let (id, mut transfers) = block(async {
        let mut s = up.sftp().await;
        let f = s.open("/fw 1.bin", 1).await.expect("open");
        assert_eq!(s.code(4, &[&f]).await, 0);
        s.open("/half", 2 | 8).await.expect("new");
        let here = up.run.present();
        assert_eq!(here.len(), 1);
        up.run.disconnect(Some(here[0].id));
        assert!(s.s.read_u8().await.is_err(), "ended");
        let mut wrong = up.connect().await;
        let _ = wrong.authenticate_password("admin", "Winter2026!").await;
        (here[0].id, Vec::new())
    });
    assert!(!up.dir.path().join("half").exists());
    up.run.stop();
    let mut news = Vec::new();
    let mut said = String::new();
    loop {
        let e = up.events.recv_timeout(WAIT).expect("the end");
        said += &format!("{e:?}");
        match e {
            Event::Guest(g) => news.push(g),
            Event::Transfer(t) if t.state != State::Running => {
                transfers.push((t.name, t.upload, t.state));
            }
            Event::Ended(end) => {
                assert_eq!(end, End::Stopped);
                break;
            }
            _ => {}
        }
    }
    let of = |left| GuestNews {
        id,
        kind: myxterm_net_servers::Kind::Ssh,
        ip: up.at.ip(),
        left,
    };
    assert_eq!(news, [of(None), of(Some(Left::Cut))]);
    assert_eq!(transfers[0], ("/fw 1.bin".into(), false, State::Done));
    assert_eq!((transfers[1].0.as_str(), transfers[1].1), ("/half", true));
    assert!(matches!(
        transfers[1].2,
        State::Failed(Refusal::NoAnswer | Refusal::Stopped)
    ));
    assert!(!said.contains("Winter2026") && !said.contains(&up.password()));
}

/// Review R1, M2, with the real server: a client that takes no answer loses its place.
#[test]
fn a_client_that_never_reads_is_ended() {
    let up = up(true, None);
    block(async {
        let frozen = Arc::new((false.into(), std::sync::Mutex::new(None)));
        let stream = crate::client_for_tests::Freezes {
            sock: TcpStream::connect(up.at).await.expect("connect"),
            frozen: Arc::clone(&frozen),
        };
        let mut s = client::connect_stream(Arc::default(), stream, Trusting)
            .await
            .expect("session");
        let r = s.authenticate_password(USER, up.password()).await;
        assert!(r.expect("answer").success());
        let c = s.channel_open_session().await.expect("channel");
        c.request_subsystem(true, "sftp").await.expect("ask");
        let mut sftp = Sftp {
            s: c.into_stream(),
            next: 0,
            _session: s,
        };
        sftp.send(1, 3, &[]).await;
        sftp.hear().await;
        let f = sftp.open("/fw 1.bin", 1).await.expect("open");
        frozen.0.store(true, std::sync::atomic::Ordering::SeqCst);
        let flood = async {
            for id in 0..1000 {
                let ask = [&f[..], &[0; 8], &(64u32 << 10).to_be_bytes()].concat();
                sftp.send(5, id, &ask).await;
            }
        };
        let _ = tokio::time::timeout(Duration::from_secs(2), flood).await;
        assert_eq!(up.run.present().len(), 1);
        let began = Instant::now();
        while !up.run.present().is_empty() {
            assert!(began.elapsed() < WAIT, "its place is still taken");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    });
}

/// A made-up shell: it says how it was started, gives every key back, and ends with 7 at a "q".
#[derive(Default)]
struct Parrot {
    /// Sizes it heard of later.
    sizes: Arc<std::sync::Mutex<Vec<Size>>>,
    started: std::sync::atomic::AtomicUsize,
    ended: Arc<std::sync::atomic::AtomicUsize>,
}

struct Ends(Arc<std::sync::atomic::AtomicUsize>);

impl Drop for Ends {
    fn drop(&mut self) {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
}

impl Shells for Parrot {
    fn start(&self, _: std::net::IpAddr, term: &str, size: Size) -> Result<Running, NoShell> {
        if self
            .started
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            == 2
        {
            return Err(NoShell::Taken);
        }
        let (mine, mut theirs) = tokio::io::duplex(4096);
        let (tx, rx) = tokio::sync::oneshot::channel();
        let hello = format!("{term} {}x{}\r\n", size.cols, size.rows);
        tokio::spawn(async move {
            theirs.write_all(hello.as_bytes()).await?;
            let mut b = [0; 100];
            loop {
                let n = theirs.read(&mut b).await?;
                if n == 0 || b[..n].contains(&b'q') {
                    let _ = tx.send(7);
                    return std::io::Result::Ok(());
                }
                theirs.write_all(&b[..n]).await?;
            }
        });
        let sizes = Arc::clone(&self.sizes);
        Ok(Running {
            io: Box::new(mine),
            resize: Box::new(move |s| sizes.lock().expect("sizes").push(s)),
            over: Box::pin(async { rx.await.unwrap_or(1) }),
            end: Box::new(Ends(Arc::clone(&self.ended))),
        })
    }
}

/// Until the channel has shown `want`.
async fn shows(c: &mut Channel<Msg>, want: &str) {
    let mut all = String::new();
    while !all.contains(want) {
        match c.wait().await {
            Some(ChannelMsg::Data { data }) => all += &String::from_utf8_lossy(&data),
            Some(ChannelMsg::Success) => {}
            other => panic!("{other:?} after {all:?}"),
        }
    }
}

/// SRV-101, the switch "Also a shell": a terminal and a shell, and still no command and no file.
#[test]
fn a_shell_if_there_is_one() {
    let parrot = Arc::new(Parrot::default());
    let up = up_with_a_shell(Arc::<Parrot>::clone(&parrot), IDLE, false);
    block(async {
        let s = up.sign_in().await;
        let open = async || s.channel_open_session().await.expect("channel");
        let mut c = open().await;
        // The type that isn't known, a size that nobody has, and another one before the shell runs.
        c.request_pty(true, "x;reboot", 0, 9999, 0, 0, &[])
            .await
            .expect("ask");
        c.window_change(101, 9999, 0, 0).await.expect("size");
        c.request_shell(true).await.expect("ask");
        shows(&mut c, "xterm 101x500\r\n").await;
        c.data_bytes("abc").await.expect("keys");
        shows(&mut c, "abc").await;
        c.window_change(90, 30, 0, 0).await.expect("size");
        c.data_bytes("d").await.expect("keys");
        shows(&mut c, "d").await;
        let want = Size { cols: 90, rows: 30 };
        assert_eq!(*parrot.sizes.lock().expect("sizes"), [want]);
        c.data_bytes("q").await.expect("keys");
        let (_, code, _) = listen(c).await;
        assert_eq!(code, Some(7));
        assert_eq!(parrot.ended.load(std::sync::atomic::Ordering::SeqCst), 1);

        // Not without a terminal, no command, no file, no variable.
        let c = open().await;
        c.request_shell(true).await.expect("ask");
        let (text, code, granted) = listen(c).await;
        assert_eq!((code, granted), (Some(1), vec![true]));
        assert!(text.contains(WANTS_A_TERMINAL));
        let c = open().await;
        c.request_pty(true, "xterm", 80, 24, 0, 0, &[])
            .await
            .expect("ask");
        c.set_env(true, "LD_PRELOAD", "x").await.expect("ask");
        assert_eq!(listen(c).await.2, [true, false]);
        let c = open().await;
        c.request_pty(true, "xterm", 80, 24, 0, 0, &[])
            .await
            .expect("ask");
        c.exec(true, "id").await.expect("ask");
        assert_eq!(
            listen(c).await.2,
            [true, false],
            "no command, with a terminal either"
        );
        for command in ["scp -t a", "scp -f a"] {
            let c = open().await;
            c.exec(true, command).await.expect("ask");
            assert_eq!(listen(c).await.2, [false], "{command}");
        }
        let c = open().await;
        c.request_subsystem(true, "sftp").await.expect("ask");
        assert_eq!(listen(c).await.2, [false], "no folder is handed out");

        // One after another on the same connection; then there are no more.
        let mut c = open().await;
        c.request_pty(true, "vt100", 80, 24, 0, 0, &[])
            .await
            .expect("ask");
        c.request_shell(true).await.expect("ask");
        shows(&mut c, "vt100 80x24").await;
        let no = open().await;
        no.request_pty(true, "vt100", 80, 24, 0, 0, &[])
            .await
            .expect("ask");
        no.request_shell(true).await.expect("ask");
        let (text, code, _) = listen(no).await;
        assert_eq!(code, Some(1));
        assert!(text.contains("No more shells"), "{text}");

        // Disconnect ends it, and the shell with it.
        up.run.disconnect(None);
        let began = Instant::now();
        while parrot.ended.load(std::sync::atomic::Ordering::SeqCst) < 2 {
            assert!(began.elapsed() < WAIT, "the shell goes on");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    });
}

/// Without a key it ends by its own time, not by that of the files.
#[test]
fn a_shell_without_keys_ends() {
    let parrot = Arc::new(Parrot::default());
    let up = up_with_a_shell(Arc::<Parrot>::clone(&parrot), Duration::from_secs(8), true);
    block(async {
        let s = up.sign_in().await;
        let c = s.channel_open_session().await.expect("channel");
        c.request_pty(true, "xterm", 80, 24, 0, 0, &[])
            .await
            .expect("ask");
        c.request_shell(true).await.expect("ask");
        let began = Instant::now();
        let (text, code, _) = listen(c).await;
        // Longer than a connection for files may be silent in these tests (6 s).
        assert!(began.elapsed() > Duration::from_secs(7), "{text}");
        assert_eq!(code, Some(1), "{text}");
        assert!(text.contains("this is the end"), "{text}");
        assert_eq!(parrot.ended.load(std::sync::atomic::Ordering::SeqCst), 1);
        // The files are there all the same.
        let c = s.channel_open_session().await.expect("channel");
        c.request_subsystem(true, "sftp").await.expect("ask");
        let mut c = c.into_stream();
        c.write_all(&[0, 0, 0, 5, 1, 0, 0, 0, 3])
            .await
            .expect("hello");
        assert_eq!(c.read_u32().await.expect("answer"), 5);
    });
}

/// Until the code has passed its review.
#[test]
fn it_listens_on_this_computer_only() {
    let dir = ordinary();
    let mut c = common();
    c.ip = "192.0.2.1".parse().expect("address");
    let (_run, events, ..) = begin(c, dir.path(), false, None);
    let e = events.recv_timeout(WAIT).expect("an answer");
    let kind = myxterm_net_servers::Kind::Ssh;
    assert_eq!(e, Event::Ended(End::Failed(StartError::OnlyHere(kind))));
}

/// The programs that people really use.
#[cfg(unix)]
#[expect(clippy::disallowed_types, reason = "the client, not the server")]
mod openssh {
    use super::*;
    use std::process::{Command, Output};

    struct Client {
        up: Up,
        own: tempfile::TempDir,
    }

    impl Client {
        fn new(uploads: bool) -> Client {
            Client::of(up(uploads, None))
        }

        fn of(up: Up) -> Client {
            use std::os::unix::fs::PermissionsExt as _;
            let own = tempfile::tempdir().expect("folder");
            let ask = own.path().join("ask");
            std::fs::write(&ask, "#!/bin/sh\nn=$(cat \"$WRONG\" 2>/dev/null || echo 0)\nif [ \"$n\" -gt 0 ]; then echo $((n-1)) > \"$WRONG\"; echo wrong; else echo \"$RIGHT\"; fi\n").expect("script");
            std::fs::set_permissions(&ask, std::fs::Permissions::from_mode(0o700)).expect("mode");
            let known = up.host.known_hosts(up.at).expect("line");
            std::fs::write(own.path().join("known"), known + "\n").expect("known hosts");
            Client { up, own }
        }

        /// `args` after the options that keep this person's own settings and keys out.
        fn run(&self, program: &str, args: &[&str], wrong: u32) -> Output {
            self.run_with(program, args, wrong, std::process::Stdio::null())
        }

        fn run_with(
            &self,
            program: &str,
            args: &[&str],
            wrong: u32,
            keys: std::process::Stdio,
        ) -> Output {
            let at = |n: &str| self.own.path().join(n);
            std::fs::write(at("wrong"), wrong.to_string()).expect("count");
            let port = self.up.at.port().to_string();
            let mut c = Command::new(program);
            c.args(["-F", "none"]);
            c.args(["-o", &format!("Port={port}")]);
            c.args([
                "-o",
                &format!("UserKnownHostsFile={}", at("known").display()),
            ]);
            for o in [
                "GlobalKnownHostsFile=none",
                "StrictHostKeyChecking=yes",
                "IdentityAgent=none",
                "IdentityFile=none",
                "ControlPath=none",
            ] {
                c.args(["-o", o]);
            }
            c.args(args)
                .current_dir(self.own.path())
                .env("SSH_ASKPASS", at("ask"))
                .env("SSH_ASKPASS_REQUIRE", "force")
                .env("DISPLAY", ":0")
                .env("WRONG", at("wrong"))
                .env("RIGHT", self.up.password())
                .stdin(keys)
                .output()
                .expect("OpenSSH is on every system that tests this")
        }
    }

    fn fine(o: &Output) {
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    }

    #[test]
    fn sftp_and_scp_both_ways() {
        let c = Client::new(true);
        let own = |n: &str| c.own.path().join(n);
        let there = |n: &str| c.up.dir.path().join(n);
        let host = "myxterm@127.0.0.1";
        std::fs::write(own("cfg"), piece(1 << 20)).expect("file");
        let batch =
            "ls -l\nget \"fw 1.bin\" got\nput cfg ios/cfg\nmkdir new\nrename ios/cfg new/cfg\n";
        std::fs::write(own("batch"), batch).expect("file");
        let o = c.run("sftp", &["-o", "BatchMode=no", "-b", "batch", host], 0);
        fine(&o);
        assert!(String::from_utf8_lossy(&o.stdout).contains("fw 1.bin"));
        assert_eq!(std::fs::read(own("got")).expect("got"), piece(300_000));
        assert_eq!(
            std::fs::read(there("new/cfg")).expect("put"),
            piece(1 << 20)
        );
        for (old, name) in [("-O", "a.cfg"), ("-s", "b.cfg")] {
            let to = format!("{host}:{name}");
            fine(&c.run("scp", &[old, "-p", "cfg", &to], 0));
            assert_eq!(std::fs::read(there(name)).expect("put"), piece(1 << 20));
            let o = c.run("scp", &[old, "cfg", &to], 0);
            assert!(!o.status.success(), "it is there already");
            fine(&c.run("scp", &[old, &to, "back"], 0));
            assert_eq!(std::fs::read(own("back")).expect("back"), piece(1 << 20));
            let o = c.run("scp", &[old, &format!("{host}:gone"), "x"], 0);
            assert!(!o.status.success());
        }
        fine(&c.run("scp", &["-O", "cfg", "back", &format!("{host}:ios")], 0));
        assert!(there("ios/cfg").exists() && there("ios/back").exists());
        let o = c.run("scp", &["-O", "-r", ".", &format!("{host}:ios")], 0);
        assert!(!o.status.success(), "no folders");
    }

    /// The whole way: OpenSSH, this server, and a real shell of this computer.
    #[test]
    fn ssh_gets_a_real_shell() {
        use myxterm_net_servers_shell::{LocalShell, Program};
        let shells = LocalShell::new(Program {
            path: "/bin/sh".into(),
            args: Vec::new(),
            home: std::env::temp_dir(),
        });
        let shells = match shells {
            Err(StartError::Elevated) => {
                eprintln!("root's machine: a shell is refused, as it should be");
                return;
            }
            s => s.expect("a full path"),
        };
        let c = Client::of(up_with_a_shell(shells, IDLE, true));
        let keys = c.own.path().join("keys");
        std::fs::write(
            &keys,
            "stty size; echo \"t:$TERM p:$LD_PRELOAD\"; echo $((40+2))\nexit 5\n",
        )
        .expect("keys");
        let keys = std::fs::File::open(keys).expect("keys");
        let o = c.run_with("ssh", &["-tt", "myxterm@127.0.0.1"], 0, keys.into());
        let (out, err) = (
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr),
        );
        assert_eq!(o.status.code(), Some(5), "{out}\n{err}");
        assert!(out.contains("\n42\r\n") && out.contains("t:"), "{out}");
        let o = c.run("ssh", &["myxterm@127.0.0.1", "echo", "it ran"], 0);
        assert!(!o.status.success());
        assert!(!String::from_utf8_lossy(&o.stdout).contains("it ran"));
        let o = c.run("ssh", &["-T", "myxterm@127.0.0.1"], 0);
        assert!(String::from_utf8_lossy(&o.stderr).contains(WANTS_A_TERMINAL));
    }

    /// Review R1, M5: OpenSSH asks for "none" first, and a person may mistype twice.
    #[test]
    fn a_person_may_mistype_twice() {
        let c = Client::new(false);
        // With -O the client sends the name as it is, so the backslash is the person's.
        let to = "myxterm@127.0.0.1:fw\\ 1.bin";
        fine(&c.run("scp", &["-O", to, "a"], 2));
        let o = c.run("ssh", &["myxterm@127.0.0.1"], 0);
        assert_eq!(o.status.code(), Some(1));
        assert!(String::from_utf8_lossy(&o.stderr).contains(ONLY_FILES));
        let o = c.run("scp", &["-O", to, "b"], 3);
        assert!(!o.status.success(), "three times is the end");
    }
}
