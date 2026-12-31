//! The servers over real sockets of this computer.

use super::*;
use std::io::{Read as _, Write as _};
use std::net::{Ipv4Addr, TcpStream, UdpSocket};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, channel};

const HOME: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);

/// A new folder of the kind that is handed out: on Windows the usual place for temporary ones is among the settings.
pub(crate) fn ordinary() -> tempfile::TempDir {
    let dir = match cfg!(windows) {
        true => {
            let exe = std::env::current_exe().expect("this program");
            tempfile::tempdir_in(exe.parent().expect("its folder"))
        }
        false => tempfile::tempdir(),
    };
    dir.expect("folder")
}

struct Up {
    run: Run,
    events: Receiver<Event>,
    tftp: SocketAddr,
    http: SocketAddr,
    dir: tempfile::TempDir,
}

/// Both servers of files and what they stand on.
#[derive(Clone)]
struct Config {
    folder: PathBuf,
    env: Env,
    ip: IpAddr,
    card: String,
    tftp: Option<Tftp>,
    http: Option<u16>,
    clients: Clients,
    stop_after: Option<Duration>,
}

fn start(c: Config, notify: impl Fn(Event) + Send + Sync + 'static) -> std::io::Result<Run> {
    let common = Common {
        ip: c.ip,
        card: c.card,
        clients: c.clients,
        stop_after: c.stop_after,
    };
    let files = Files {
        folder: c.folder,
        env: c.env,
        tftp: c.tftp,
        http: c.http,
    };
    super::start(common, || files.services(), notify)
}

fn config(folder: PathBuf, uploads: bool, overwrite: bool) -> Config {
    Config {
        folder,
        env: Env::default(),
        ip: HOME,
        card: "lo0".into(),
        tftp: Some(Tftp {
            port: 0,
            uploads,
            overwrite,
        }),
        http: Some(0),
        clients: Clients::Near {
            own: clients::Net {
                addr: HOME,
                prefix: 8,
            },
            tailnet: false,
        },
        stop_after: None,
    }
}

fn up_with(change: impl FnOnce(&mut Config)) -> Up {
    let dir = ordinary();
    let mut c = config(dir.path().join("files"), false, false);
    std::fs::create_dir(&c.folder).expect("folder");
    change(&mut c);
    let (tx, events) = channel();
    let run = start(c, move |e| {
        let _ = tx.send(e);
    })
    .expect("thread");
    let at = match events.recv_timeout(Duration::from_secs(20)) {
        Ok(Event::Listening(at)) => at,
        other => panic!("{other:?}"),
    };
    let port = |k: Kind| {
        at.iter()
            .find(|a| a.kind == k)
            .map(|a| a.addr)
            .expect("open")
    };
    Up {
        run,
        events,
        tftp: port(Kind::Tftp),
        http: port(Kind::Http),
        dir,
    }
}

impl Up {
    fn put(&self, name: &str, data: &[u8]) {
        std::fs::write(self.dir.path().join("files").join(name), data).expect("write");
    }

    fn has(&self, name: &str) -> Option<Vec<u8>> {
        std::fs::read(self.dir.path().join("files").join(name)).ok()
    }

    /// The end of the next transfer.
    fn end(&self) -> Transfer {
        loop {
            match self.events.recv_timeout(Duration::from_secs(40)) {
                Ok(Event::Transfer(t)) if t.state != State::Running => return t,
                Ok(_) => {}
                Err(e) => panic!("no end: {e}"),
            }
        }
    }
}

fn some_bytes(n: usize) -> Vec<u8> {
    let mut x = 7u32;
    (0..n)
        .map(|_| {
            x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (x >> 24) as u8
        })
        .collect()
}

fn request(op: u8, name: &str, mode: &str, options: &[(&str, usize)]) -> Vec<u8> {
    let mut p = vec![0, op];
    let mut add = |s: &str| {
        p.extend(s.as_bytes());
        p.push(0);
    };
    add(name);
    add(mode);
    for (k, v) in options {
        add(k);
        add(&v.to_string());
    }
    p
}

/// An error's code and text.
type Said = (u16, String);

struct Client {
    sock: UdpSocket,
    server: Option<SocketAddr>,
    first: SocketAddr,
    /// Every so many-th packet from the server is lost.
    lose: usize,
    count: usize,
}

impl Client {
    fn new(first: SocketAddr, lose: usize) -> Client {
        let sock = UdpSocket::bind((HOME, 0)).expect("socket");
        sock.set_read_timeout(Some(Duration::from_millis(400)))
            .expect("time-out");
        Client {
            sock,
            server: None,
            first,
            lose,
            count: 0,
        }
    }

    fn send(&self, p: &[u8]) {
        self.sock
            .send_to(p, self.server.unwrap_or(self.first))
            .expect("send");
    }

    /// `None`: nothing in time, or lost.
    fn hear(&mut self) -> Option<Vec<u8>> {
        let mut b = vec![0; 70_000];
        let (n, from) = self.sock.recv_from(&mut b).ok()?;
        assert_ne!(from, self.first, "answers come from a port of their own");
        self.server = Some(from);
        self.count += 1;
        if self.lose != 0 && self.count.is_multiple_of(self.lose) {
            return None;
        }
        b.truncate(n);
        Some(b)
    }

    fn get(&mut self, ask: &[u8]) -> Result<(Vec<u8>, String), Said> {
        let mut out = Vec::new();
        let mut agreed = String::new();
        let (mut block, mut window) = (512, 1);
        let mut last_said = ask.to_vec();
        let (mut next, mut since) = (1u64, 0);
        self.send(ask);
        for _ in 0..200_000 {
            let Some(p) = self.hear() else {
                self.send(&last_said.clone());
                since = 0;
                continue;
            };
            match p[1] {
                6 if next == 1 => {
                    let parts: Vec<_> = p[2..].split(|b| *b == 0).collect();
                    agreed = String::from_utf8_lossy(&p[2..]).replace('\0', " ");
                    for kv in parts.chunks(2).filter(|c| c.len() == 2) {
                        let v = || String::from_utf8_lossy(kv[1]).parse().expect("number");
                        match kv[0] {
                            b"blksize" => block = v(),
                            b"windowsize" => window = v(),
                            _ => {}
                        }
                    }
                    last_said = vec![0, 4, 0, 0];
                    self.send(&last_said);
                }
                3 => {
                    let n = u16::from_be_bytes([p[2], p[3]]);
                    let fits = n == next as u16;
                    if fits {
                        out.extend_from_slice(&p[4..]);
                        next += 1;
                        since += 1;
                    }
                    let [a, b] = ((next - 1) as u16).to_be_bytes();
                    last_said = vec![0, 4, a, b];
                    let last = fits && p.len() - 4 < block;
                    if last || !fits || since >= window {
                        self.send(&last_said);
                        since = 0;
                    }
                    if last {
                        return Ok((out, agreed));
                    }
                }
                5 => return Err(said(&p)),
                _ => {}
            }
        }
        panic!("it never ends");
    }

    fn put(&mut self, ask: &[u8], data: &[u8]) -> Result<(), Said> {
        let (mut block, mut window) = (512, 1);
        self.send(ask);
        loop {
            let Some(p) = self.hear() else {
                self.send(ask);
                continue;
            };
            match p[1] {
                4 if p[2..4] == [0, 0] => break,
                6 => {
                    let parts: Vec<_> = p[2..].split(|b| *b == 0).collect();
                    for kv in parts.chunks(2).filter(|c| c.len() == 2) {
                        let v = || String::from_utf8_lossy(kv[1]).parse().expect("number");
                        match kv[0] {
                            b"blksize" => block = v(),
                            b"windowsize" => window = v(),
                            _ => {}
                        }
                    }
                    break;
                }
                5 => return Err(said(&p)),
                _ => {}
            }
        }
        let blocks: Vec<&[u8]> = (0..=data.len() / block)
            .map(|i| &data[i * block..data.len().min((i + 1) * block)])
            .collect();
        let mut base = 0;
        while base < blocks.len() {
            let to = blocks.len().min(base + window);
            for (i, b) in blocks.iter().enumerate().take(to).skip(base) {
                let [x, y] = ((i + 1) as u16).to_be_bytes();
                self.send(&[&[0, 3, x, y], *b].concat());
            }
            while let Some(p) = self.hear() {
                match p[1] {
                    4 => {
                        let n = u16::from_be_bytes([p[2], p[3]]);
                        let new = usize::from(n.wrapping_sub(base as u16));
                        if new > 0 && new <= to - base {
                            base += new;
                            break;
                        }
                        if new == 0 && window > 1 {
                            break;
                        }
                    }
                    5 => return Err(said(&p)),
                    _ => {}
                }
            }
        }
        Ok(())
    }
}

fn said(p: &[u8]) -> Said {
    let text = p[4..].split(|b| *b == 0).next().expect("text");
    (
        u16::from_be_bytes([p[2], p[3]]),
        String::from_utf8_lossy(text).into_owned(),
    )
}

fn http(at: SocketAddr, request: &str) -> (String, Vec<u8>) {
    let mut s = TcpStream::connect(at).expect("connect");
    s.set_read_timeout(Some(Duration::from_secs(20)))
        .expect("time-out");
    s.write_all(request.as_bytes()).expect("send");
    let mut all = Vec::new();
    s.read_to_end(&mut all).expect("answer");
    let end = all.windows(4).position(|w| w == b"\r\n\r\n").expect("head");
    let head = String::from_utf8_lossy(&all[..end]).into_owned();
    (head, all.split_off(end + 4))
}

/// REG-270: every size around a block's edge, with and without options, also when packets get lost.
#[test]
fn reg_270_files_arrive_whole_by_tftp() {
    let up = up_with(|_| {});
    for n in [0, 1, 511, 512, 513, 1024, 100_000] {
        up.put("f.bin", &some_bytes(n));
        for (options, lose) in [
            (&[][..], 0),
            (&[("blksize", 1468), ("tsize", 0)][..], 0),
            (
                &[("blksize", 1024), ("windowsize", 8), ("timeout", 1)][..],
                0,
            ),
            (
                &[("blksize", 8192), ("windowsize", 4), ("timeout", 1)][..],
                5,
            ),
        ] {
            let mut c = Client::new(up.tftp, lose);
            let ask = request(1, "/f.bin", "octet", options);
            let (got, agreed) = c.get(&ask).expect("file");
            assert!(
                got == some_bytes(n),
                "{n} bytes, {options:?}: {}",
                got.len()
            );
            if options.len() == 2 {
                assert!(agreed.contains(&format!("tsize {n} ")), "{agreed}");
            }
            let t = up.end();
            assert_eq!((t.state, t.done, t.upload), (State::Done, n as u64, false));
        }
    }
    // More than 65535 blocks: the number starts again at 0, as every device expects.
    let big = some_bytes(8 * 70_000);
    up.put("big.bin", &big);
    let mut c = Client::new(up.tftp, 0);
    let ask = request(1, "big.bin", "octet", &[("blksize", 8), ("windowsize", 16)]);
    assert!(c.get(&ask).expect("file").0 == big);
    up.put("text.txt", b"one\ntwo\n");
    let mut c = Client::new(up.tftp, 0);
    let got = c.get(&request(1, "text.txt", "netascii", &[("tsize", 0)]));
    assert_eq!(
        got.expect("text"),
        (b"one\r\ntwo\r\n".to_vec(), String::new())
    );
}

/// REG-271: a file comes in whole or not at all, and never over another one unless that was switched on.
#[test]
fn reg_271_an_upload_is_whole_or_nothing() {
    let up = up_with(|c| c.tftp.as_mut().expect("on").uploads = true);
    for (i, (n, options, lose)) in [
        (0, &[][..], 0),
        (512, &[][..], 0),
        (70_000, &[("blksize", 1468), ("tsize", 70_000)][..], 0),
        (
            600_000,
            &[("blksize", 1024), ("windowsize", 8), ("timeout", 1)][..],
            7,
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let name = format!("cfg-{i}");
        let mut c = Client::new(up.tftp, lose);
        c.put(&request(2, &name, "octet", options), &some_bytes(n))
            .expect("taken");
        let t = up.end();
        assert_eq!((t.state, t.done, t.upload), (State::Done, n as u64, true));
        assert!(up.has(&name).expect("there") == some_bytes(n), "{name}");
    }
    // The next request from the same port, as the interactive clients send it, isn't taken for a repeated one.
    let mut c = Client::new(up.tftp, 0);
    for name in ["cfg-4", "cfg-5"] {
        let t0 = Instant::now();
        c.put(&request(2, name, "octet", &[]), b"x").expect("taken");
        assert!(
            t0.elapsed() < Duration::from_secs(1),
            "{name}: {:?}",
            t0.elapsed()
        );
        assert_eq!(up.end().state, State::Done);
        c.server = None;
    }
    // Once more under the same name: refused, and the old one stays.
    let mut c = Client::new(up.tftp, 0);
    let again = c.put(&request(2, "cfg-1", "octet", &[]), b"other");
    assert_eq!(again, Err((6, "File already exists".into())));
    assert_eq!(up.has("cfg-1").expect("there").len(), 512);
    assert_eq!(up.end().state, State::Failed(Refusal::Exists));
    // A client that leaves in the middle leaves nothing behind.
    let c = Client::new(up.tftp, 0);
    c.send(&request(2, "half", "octet", &[]));
    let mut b = [0; 600];
    let (_, from) = c.sock.recv_from(&mut b).expect("ack");
    c.sock
        .send_to(&[&[0u8, 3, 0, 1][..], &[7; 512]].concat(), from)
        .expect("send");
    c.sock.recv_from(&mut b).expect("ack");
    c.sock
        .send_to(b"\0\x05\0\0bye\x1b[31m\0", from)
        .expect("send");
    let t = up.end();
    assert_eq!(
        t.state,
        State::Failed(Refusal::Client("bye\u{FFFD}[31m".into()))
    );
    let names: Vec<_> = std::fs::read_dir(up.dir.path().join("files"))
        .expect("list")
        .map(|e| e.expect("entry").file_name())
        .collect();
    assert_eq!(names.len(), 6, "{names:?}");

    let up = up_with(|c| {
        let t = c.tftp.as_mut().expect("on");
        (t.uploads, t.overwrite) = (true, true);
    });
    up.put("old", &[1; 5000]);
    Client::new(up.tftp, 0)
        .put(&request(2, "old", "octet", &[]), b"new")
        .expect("taken");
    assert_eq!(up.has("old").as_deref(), Some(&b"new"[..]));
}

/// REG-272: nothing outside the folder, no link, nothing hidden, no write without the switch; by both protocols.
#[test]
fn reg_272_no_way_out_of_the_folder() {
    let up = up_with(|_| {});
    std::fs::write(up.dir.path().join("secret"), b"secret").expect("write");
    up.put(".hidden", b"hidden");
    up.put("good", b"good");
    // On Windows also the short names that the system makes up for hidden ones.
    std::fs::create_dir(up.dir.path().join("files/.git")).expect("folder");
    up.put(".git/config", b"hidden");
    up.put("backup~1.cfg", b"hidden");
    let folder = up.dir.path().join("files");
    std::fs::create_dir(folder.join("sub")).expect("folder");
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("../secret", folder.join("link")).expect("link");
        std::os::unix::fs::symlink("..", folder.join("up")).expect("link");
    }
    let outside = up.dir.path().join("secret").display().to_string();
    for bad in [
        "../secret",
        "sub/../../secret",
        "..\\secret",
        outside.as_str(),
        "link",
        "up/secret",
        ".hidden",
        "sub",
        "/",
        "good:stream",
        "CON",
        "\\\\?\\C:\\Windows\\win.ini",
        "GIT~1/config",
        "HIDDEN~1",
        "HIDDE~1",
        "backup~1.cfg",
    ] {
        let e = Client::new(up.tftp, 0).get(&request(1, bad, "octet", &[]));
        assert!(matches!(e, Err((1 | 2, _))), "{bad}: {e:?}");
        let coded: String = bad.bytes().map(|b| format!("%{b:02x}")).collect();
        for path in [bad.replace('\\', "%5C"), coded] {
            let (head, body) = http(up.http, &format!("GET /{path} HTTP/1.1\r\n\r\n"));
            assert!(
                !body.starts_with(b"secret") && !body.starts_with(b"hidden"),
                "{path}"
            );
            assert!(
                !head.starts_with("HTTP/1.1 200") || bad == "/",
                "{path}: {head}"
            );
        }
    }
    let e = Client::new(up.tftp, 0).put(&request(2, "new", "octet", &[]), b"x");
    assert_eq!(e, Err((2, "Uploads are switched off".into())));
    assert_eq!(up.has("new"), None);
    let open = up_with(|c| c.tftp.as_mut().expect("on").uploads = true);
    let git = open.dir.path().join("files/.git");
    std::fs::create_dir(&git).expect("folder");
    for bad in ["GIT~1/new", ".git/new", "../new", "new~1"] {
        let e = Client::new(open.tftp, 0).put(&request(2, bad, "octet", &[]), b"x");
        assert!(matches!(e, Err((2, _))), "{bad}: {e:?}");
    }
    assert_eq!(std::fs::read_dir(&git).expect("list").count(), 0);
    // The list shows what can be had.
    let (_, page) = http(up.http, "GET / HTTP/1.1\r\n\r\n");
    let page = String::from_utf8(page).expect("text");
    assert!(
        page.contains("./good\"") && page.contains("./sub/\""),
        "{page}"
    );
    assert!(
        !page.contains("hidden")
            && !page.contains("~1")
            && !page.contains("link")
            && !page.contains("up/"),
        "{page}"
    );
}

#[test]
fn http_sends_all_a_part_or_only_the_head() {
    let up = up_with(|_| {});
    let data = some_bytes(700_000);
    up.put("fw 1.bin", &data);
    let get = |extra: &str| {
        http(
            up.http,
            &format!("GET /fw%201.bin HTTP/1.1\r\nHost: localhost\r\n{extra}\r\n"),
        )
    };
    let (head, body) = get("");
    assert!(
        head.starts_with("HTTP/1.1 200 OK\r\n") && head.contains("Content-Length: 700000"),
        "{head}"
    );
    assert!(body == data);
    assert_eq!(up.end().state, State::Done);
    let tag = head
        .lines()
        .find_map(|l| l.strip_prefix("ETag: "))
        .expect("tag")
        .to_string();
    let (head, body) = get("Range: bytes=699990-\r\n");
    assert!(
        head.starts_with("HTTP/1.1 206")
            && head.contains("Content-Range: bytes 699990-699999/700000"),
        "{head}"
    );
    assert!(body == data[699_990..]);
    let (head, body) = get(&format!("Range: bytes=0-9\r\nIf-Range: {tag}\r\n"));
    assert!(
        head.starts_with("HTTP/1.1 206") && body == data[..10],
        "{head}"
    );
    let (head, body) = get("Range: bytes=0-9\r\nIf-Range: \"older\"\r\n");
    assert!(head.starts_with("HTTP/1.1 200") && body == data, "{head}");
    assert!(
        get("Range: bytes=700000-\r\n")
            .0
            .starts_with("HTTP/1.1 416")
    );
    assert!(
        get(&format!("If-None-Match: {tag}\r\n"))
            .0
            .starts_with("HTTP/1.1 304")
    );
    let (head, body) = http(up.http, "HEAD /fw%201.bin HTTP/1.1\r\n\r\n");
    assert!(
        head.contains("Content-Length: 700000") && body.is_empty(),
        "{head}"
    );
    assert!(
        http(up.http, "GET /none HTTP/1.0\r\n\r\n")
            .0
            .starts_with("HTTP/1.1 404")
    );
    assert!(
        http(up.http, "PUT /x HTTP/1.1\r\nContent-Length: 1\r\n\r\nx")
            .0
            .starts_with("HTTP/1.1 405")
    );
    assert!(
        http(up.http, "GET / HTTP/1.1\r\nHost: evil.example\r\n\r\n")
            .0
            .starts_with("HTTP/1.1 421")
    );
    let long = format!("GET / HTTP/1.1\r\nX: {}\r\n\r\n", "a".repeat(9000));
    assert!(http(up.http, &long).0.starts_with("HTTP/1.1 431"));
}

/// REG-273: somebody who isn't on the list gets no answer at all, and one client can't take every place.
#[test]
fn reg_273_only_the_clients_that_were_meant() {
    let up = up_with(|c| {
        let own = clients::Net {
            addr: HOME,
            prefix: 8,
        };
        c.clients = Clients::parse("192.0.2.0/24", own, false).expect("list");
    });
    up.put("f", b"x");
    let c = Client::new(up.tftp, 0);
    c.send(&request(1, "f", "octet", &[]));
    assert!(c.sock.recv_from(&mut [0; 100]).is_err(), "no answer");
    assert_eq!(up.end().state, State::Failed(Refusal::Outside));
    let mut s = TcpStream::connect(up.http).expect("connect");
    let _ = s.write_all(b"GET /f HTTP/1.1\r\n\r\n");
    let mut all = Vec::new();
    let _ = s.read_to_end(&mut all);
    assert!(all.is_empty(), "no answer");

    let up = up_with(|_| {});
    up.put("f", &[1; 5000]);
    let clients: Vec<_> = (0..=MAX_PER_CLIENT)
        .map(|_| {
            let mut c = Client::new(up.tftp, 0);
            // An answer must come, however busy the computer is.
            c.sock
                .set_read_timeout(Some(Duration::from_secs(9)))
                .expect("time-out");
            c.send(&request(1, "f", "octet", &[]));
            c.hear().expect("an answer")
        })
        .collect();
    assert!(clients[..MAX_PER_CLIENT].iter().all(|p| p[1] == 3));
    assert_eq!(
        said(&clients[MAX_PER_CLIENT]).1,
        "Too many transfers, try again later"
    );
}

/// A made-up sender gets three small packets and no more.
#[test]
fn silence_ends_a_transfer_soon() {
    let up = up_with(|_| {});
    up.put("f", &[1; 5000]);
    let c = Client::new(up.tftp, 0);
    c.sock
        .set_read_timeout(Some(Duration::from_secs(9)))
        .expect("time-out");
    c.send(&request(1, "f", "octet", &[]));
    let mut b = [0; 600];
    let mut n = 0;
    while c.sock.recv_from(&mut b).is_ok() {
        n += 1;
    }
    assert_eq!(n, 3);
    assert_eq!(up.end().state, State::Failed(Refusal::NoAnswer));
}

#[test]
fn it_stops_when_told_when_dropped_and_after_its_time() {
    let ended = |events: &Receiver<Event>| loop {
        match events
            .recv_timeout(Duration::from_secs(20))
            .expect("an end")
        {
            Event::Ended(e) => return e,
            _ => continue,
        }
    };
    let up = up_with(|_| {});
    up.run.stop();
    assert_eq!(ended(&up.events), End::Stopped);
    assert!(TcpStream::connect(up.http).is_err(), "closed");
    let Up { run, events, .. } = up_with(|_| {});
    drop(run);
    assert_eq!(ended(&events), End::Stopped);
    let up = up_with(|c| c.stop_after = Some(Duration::from_millis(300)));
    assert_eq!(ended(&up.events), End::TimeUp);
}

/// REG-274: no whole disk, no home folder, no settings; and a taken port says so.
#[test]
fn reg_274_a_wrong_folder_or_port_starts_nothing() {
    let fails = |c: Config| {
        let (tx, rx) = channel();
        let _run = start(c, move |e| {
            let _ = tx.send(e);
        })
        .expect("thread");
        match rx.recv_timeout(Duration::from_secs(20)).expect("an end") {
            Event::Ended(End::Failed(e)) => e,
            e => panic!("{e:?}"),
        }
    };
    let dir = ordinary();
    let real = std::fs::canonicalize(dir.path()).expect("path");
    for (home, own, place) in [
        (Some(real.clone()), None, Place::Home),
        (None, Some(real.clone()), Place::Own),
        (None, Some(real.join("inside")), Place::Private),
    ] {
        let text = |p: PathBuf| p.to_string_lossy().into_owned();
        let mut c = config(dir.path().to_path_buf(), false, false);
        c.env = Env {
            home: home.map(text),
            own: own.map(text).into_iter().collect(),
        };
        assert_eq!(fails(c), StartError::FolderKind(place));
    }
    let c = config(dir.path().join("none"), false, false);
    assert_eq!(fails(c), StartError::FolderNotFound);
    let taken = UdpSocket::bind((HOME, 0)).expect("socket");
    let port = taken.local_addr().expect("address").port();
    let mut c = config(dir.path().to_path_buf(), false, false);
    c.tftp.as_mut().expect("on").port = port;
    assert_eq!(fails(c), StartError::PortTaken(Kind::Tftp, port));
    let mut c = config(dir.path().to_path_buf(), false, false);
    c.ip = "192.0.2.1".parse().expect("address");
    assert_eq!(fails(c.clone()), StartError::NoAddress(c.ip));
    (c.tftp, c.http) = (None, None);
    assert_eq!(fails(c), StartError::Nothing);
}

/// Nobody ends the servers, or floods the page, with packets that lead to nothing.
#[test]
fn a_flood_of_bad_requests_does_nothing() {
    let up = up_with(|_| {});
    up.put("f", b"x");
    let c = Client::new(up.tftp, 0);
    let began = Instant::now();
    for i in 0..3000 {
        // Longer than any request (an error of its own on Windows), and a name that isn't there.
        c.send(&[7; 2000]);
        c.send(&request(1, &format!("none-{i}"), "octet", &[]));
    }
    // Most of that may be lost before the server sees it. These arrive.
    for i in 0..200 {
        c.send(&request(1, &format!("none-{i}"), "octet", &[]));
        if i % 10 == 9 {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    let t0 = Instant::now();
    let got = loop {
        // The queue may still be full of the flood.
        let mut c = Client::new(up.tftp, 0);
        c.send(&request(1, "f", "octet", &[]));
        match c.hear() {
            Some(p) => break p,
            None => assert!(t0.elapsed() < Duration::from_secs(20)),
        }
    };
    assert_eq!(got, b"\0\x03\0\x01x");
    let seconds = began.elapsed().as_secs() as usize + 2;
    up.run.stop();
    let (mut told, mut quiet) = (0, 0);
    loop {
        match up
            .events
            .recv_timeout(Duration::from_secs(20))
            .expect("an end")
        {
            Event::Transfer(_) => told += 1,
            Event::Quiet(n) => quiet += n,
            Event::Ended(e) => break assert_eq!(e, End::Stopped),
            Event::Listening(_) | Event::EndsSoon | Event::Guest(_) | Event::Fresh => {}
        }
    }
    assert!(told <= 40 * seconds, "{told} in {seconds} s");
    assert!(quiet > 0);
}

/// One client can't keep the others out of HTTP by opening every connection.
#[test]
fn one_client_has_a_few_connections() {
    let up = up_with(|_| {});
    up.put("f", b"x");
    let mut open: Vec<_> = (0..12)
        .map(|_| TcpStream::connect(up.http).expect("connect"))
        .collect();
    let mut closed = 0;
    for s in &mut open {
        s.set_read_timeout(Some(Duration::from_millis(300)))
            .expect("time-out");
        closed += usize::from(matches!(s.read(&mut [0; 1]), Ok(0)));
    }
    assert_eq!(closed, 4);
    drop(open);
    let t0 = Instant::now();
    loop {
        let mut s = TcpStream::connect(up.http).expect("connect");
        let _ = s.write_all(b"GET /f HTTP/1.1\r\n\r\n");
        let mut all = Vec::new();
        let _ = s.read_to_end(&mut all);
        if all.starts_with(b"HTTP/1.1 200") {
            break;
        }
        assert!(t0.elapsed() < Duration::from_secs(20));
    }
}

#[test]
fn it_ends_when_its_address_leaves() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let look = Duration::from_millis(20);
    rt.block_on(async {
        let gone: IpAddr = "192.0.2.1".parse().expect("address");
        assert_eq!(place_lost(gone, look).await, End::AddressGone(gone));
        let stays = tokio::time::timeout(look * 10, place_lost(HOME, look));
        assert!(stays.await.is_err());
    });
}

/// BUG-286: open on all addresses (macOS, port 69) isn't answering on all of them. A server for "this computer only"
/// must not hear what was sent to the Mac's address in a network, and the other way round.
#[cfg(target_os = "macos")]
#[test]
fn bug_286_only_the_chosen_address_is_served() {
    // The address packets to the network would leave from. Nothing is sent.
    let s = UdpSocket::bind("0.0.0.0:0").expect("socket");
    let lan = s
        .connect("192.0.2.1:9")
        .and_then(|()| s.local_addr())
        .map(|a| a.ip());
    let v6 = IpAddr::from(std::net::Ipv6Addr::LOCALHOST);
    let mut pairs = vec![(v6, "lo0".to_string(), HOME)];
    match lan {
        Ok(lan) => {
            let cards = nix::ifaddrs::getifaddrs().expect("cards");
            let card = cards
                .filter(|c| {
                    let ip = c.address.as_ref().and_then(|a| a.as_sockaddr_in());
                    ip.is_some_and(|a| IpAddr::from(a.ip()) == lan)
                })
                .map(|c| c.interface_name)
                .next();
            pairs.push((HOME, "lo0".into(), lan));
            pairs.push((lan, card.expect("its card"), HOME));
        }
        Err(e) => eprintln!("no network here, so only loopback is tried: {e}"),
    }
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    rt.block_on(async {
        for (chosen, card, other) in pairs {
            let door = bind::udp_everywhere(chosen, &card);
            let port = door.local_addr().expect("address").port();
            let send = |to: IpAddr, text: &[u8]| {
                let any: IpAddr = match to {
                    IpAddr::V4(_) => Ipv4Addr::UNSPECIFIED.into(),
                    IpAddr::V6(_) => std::net::Ipv6Addr::UNSPECIFIED.into(),
                };
                let c = UdpSocket::bind((any, 0)).expect("client");
                c.send_to(text, (to, port)).map(|_| ())
            };
            // An IPv4 packet never reaches an IPv6 socket here; then only the right one is checked.
            let _ = send(other, b"wrong");
            send(chosen, b"right").expect("send");
            let mut b = [0; 16];
            let (n, from) = tokio::time::timeout(Duration::from_secs(5), door.recv_from(&mut b))
                .await
                .expect("in time")
                .expect("packet");
            assert_eq!(&b[..n], b"right", "{chosen} by {card}, sent to {other}");
            assert_eq!(from.ip(), chosen);
            let more = tokio::time::timeout(Duration::from_millis(200), door.recv_from(&mut b));
            assert!(more.await.is_err(), "nothing else");
        }
    });
}

/// BUG-327: two pages may hand out the same folder. Their temporary files had the same names, so the second upload was
/// refused as long as the first one was on its way.
#[test]
fn bug_327_two_runs_take_files_into_one_folder() {
    let uploads = |c: &mut Config| c.tftp.as_mut().expect("on").uploads = true;
    let one = up_with(uploads);
    let folder = one.dir.path().join("files");
    let two = up_with(|c| {
        uploads(c);
        c.folder = folder;
    });
    let begin = |at: SocketAddr, name: &str| {
        let mut c = Client::new(at, 0);
        c.send(&request(2, name, "octet", &[]));
        let p = (0..20).find_map(|_| c.hear()).expect("answer");
        assert_eq!(p, [0, 4, 0, 0], "{name}: {}", String::from_utf8_lossy(&p));
        c
    };
    let mut a = begin(one.tftp, "a.cfg");
    let mut b = begin(two.tftp, "b.cfg");
    for (c, text) in [(&mut a, "from a"), (&mut b, "from b")] {
        c.send(&[&[0, 3, 0, 1], text.as_bytes()].concat());
        assert_eq!((0..20).find_map(|_| c.hear()), Some(vec![0, 4, 0, 1]));
    }
    assert_eq!(
        (one.end().state, two.end().state),
        (State::Done, State::Done)
    );
    assert_eq!(one.has("a.cfg").as_deref(), Some(&b"from a"[..]));
    assert_eq!(one.has("b.cfg").as_deref(), Some(&b"from b"[..]));
}

/// A tunnel that ends at one of these servers brings a far computer in: whoever connects it can ask.
#[test]
fn the_open_ports_are_known_while_they_are_open() {
    let up = up_with(|_| {});
    assert_eq!(doors::at(up.http), Some(Kind::Http));
    assert_eq!(doors::at(up.tftp), Some(Kind::Tftp));
    let any = SocketAddr::new(Ipv4Addr::UNSPECIFIED.into(), up.http.port());
    let mapped = SocketAddr::new(Ipv4Addr::LOCALHOST.to_ipv6_mapped().into(), up.http.port());
    assert_eq!(doors::at(any), Some(Kind::Http));
    assert_eq!(doors::at(mapped), Some(Kind::Http));
    // Review R1, M9: a tunnel waits for the person's yes, which is for one far host and all servers of this run.
    let nowhere = SocketAddr::from(([127, 0, 0, 1], 9));
    assert!(tunnel_may(nowhere, "far", 22));
    assert!(up.run.tunnels().is_empty());
    assert!(!tunnel_may(up.http, "far", 22));
    assert!(!tunnel_may(any, "far", 22), "asked once, still no");
    let waits = doors::Tunnel {
        host: "far".into(),
        port: 22,
        kind: Kind::Http,
        allowed: false,
    };
    assert_eq!(up.run.tunnels(), [waits]);
    up.run.allow_tunnel("far", 22);
    assert!(tunnel_may(up.http, "far", 22) && tunnel_may(up.tftp, "far", 22));
    assert!(!tunnel_may(up.http, "far", 2222), "another server");
    assert!(!tunnel_may(up.http, "other", 22));
    for i in 0..100 {
        assert!(!tunnel_may(up.http, &format!("h{i}"), 22));
    }
    assert_eq!(up.run.tunnels().len(), 16, "the list has an end");
    up.run.stop();
    while !matches!(
        up.events.recv_timeout(Duration::from_secs(20)),
        Ok(Event::Ended(_))
    ) {}
    assert_eq!(doors::at(up.http), None);
}

fn tunnel_may(to: SocketAddr, host: &str, port: u16) -> bool {
    !matches!(doors::tunnel(to, host, port, None), doors::May::Waits)
}

/// VNC review M8, the same here: who comes through a tunnel is who the far server says, for the page and for the limits.
#[test]
fn one_behind_a_tunnel_is_never_this_computer() {
    use std::io::{Read as _, Write as _};
    let up = up_with(|_| {});
    let by = |s: &str| Some(s.parse::<IpAddr>().expect("address"));
    let come = |by| doors::tunnel(up.http, "far.example", 22, by);
    assert!(matches!(come(by("203.0.113.7")), doors::May::Waits));
    up.run.allow_tunnel("far.example", 22);
    let get = |by| {
        let doors::May::Comes(who) = come(by) else {
            panic!("it was let in")
        };
        let s = socket2::Socket::new(socket2::Domain::IPV4, socket2::Type::STREAM, None);
        let s = s.expect("socket");
        let here = SocketAddr::from((Ipv4Addr::LOCALHOST, 0));
        s.bind(&here.into()).expect("bind");
        let at = s.local_addr().expect("address").as_socket();
        let _known = who.by(at.expect("ip"));
        s.connect(&up.http.into()).expect("connect");
        let mut s = std::net::TcpStream::from(s);
        s.write_all(b"GET /none HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
            .expect("send");
        let _ = s.read_to_end(&mut Vec::new());
        loop {
            match up.events.recv_timeout(Duration::from_secs(20)) {
                Ok(Event::Transfer(t)) if t.name.contains("none") => return t.client,
                Ok(_) => {}
                Err(e) => panic!("{e}"),
            }
        }
    };
    let far = |by| doors::Far {
        host: "far.example".into(),
        port: 22,
        by,
    };
    // Its own loopback is not ours.
    let (a, b, c) = (get(by("203.0.113.7")), get(by("127.0.0.1")), get(None));
    assert_eq!(doors::who(a), Some(far(by("203.0.113.7"))));
    assert_eq!(doors::who(b), Some(far(by("127.0.0.1"))));
    assert_eq!(doors::who(c), Some(far(None)));
    assert_eq!(doors::named(b), "through far.example: 127.0.0.1");
    assert!(a != b && b != c && ![a, b, c].iter().any(IpAddr::is_loopback));
    assert_eq!(get(by("203.0.113.7")), a, "the same one each time");
    let whom = crate::hub::whom;
    assert!(
        whom(a) != whom(b) && whom(b) != whom(c),
        "each has its own limits"
    );
    // Nobody's own address looks like one of these, and a real one is nobody behind a tunnel.
    assert_eq!(doors::who(Ipv4Addr::LOCALHOST.into()), None);

    // Guessing by many of them stops the tunnel, not the person at this computer.
    let gate = login::Gate::new(login::Password::made().expect("made"));
    for i in 0..5u8 {
        let doors::May::Comes(_) = come(by(&format!("198.51.100.{i}"))) else {
            panic!("it was let in")
        };
    }
    let all: Vec<IpAddr> = (0..5u8)
        .map(|i| get(by(&format!("198.51.100.{i}"))))
        .collect();
    for ip in &all {
        for _ in 0..4 {
            assert!(gate.may(*ip));
            assert!(!gate.opens(*ip, login::USER, b"wrong"));
        }
    }
    assert!(!gate.may(all[0]) && !gate.may(a), "the tunnel waits");
    assert!(gate.may(Ipv4Addr::LOCALHOST.into()));
}

#[test]
fn it_says_when_the_end_is_near_and_can_go_on() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .start_paused(true)
        .build()
        .expect("runtime");
    let minutes = |n: u64| Duration::from_secs(60 * n);
    rt.block_on(async {
        for (short, stop_after, more, says, end) in [
            (true, Some(minutes(60)), 0, 1, Some(minutes(60))),
            (true, Some(minutes(60)), 60, 2, Some(minutes(120))),
            (true, Some(minutes(4)), 0, 0, Some(minutes(4))),
            // Without a sign-in nothing stays open for days in a network.
            (true, None, 0, 1, Some(MAX_OPEN_TIME)),
            (
                true,
                Some(minutes(480)),
                480,
                2,
                Some(MAX_OPEN_TIME + minutes(475)),
            ),
            (false, None, 0, 0, None),
        ] {
            let (tell, asked) = watch::channel(Asked::default());
            let run = Run {
                tell,
                guests: Arc::default(),
                tunnels: Arc::new(doors::Tunnels::new(|| {})),
            };
            let (tx, said) = channel();
            let notify: Notify = Arc::new(move |e| {
                let _ = tx.send(e);
            });
            let began = Instant::now();
            let clock = tokio::spawn(async move { clock(asked, stop_after, short, &notify).await });
            let mut heard = 0;
            let took = loop {
                tokio::time::sleep(Duration::from_secs(1)).await;
                if said.try_iter().any(|e| e == Event::EndsSoon) {
                    heard += 1;
                    if heard == 1 && more > 0 {
                        run.longer(minutes(more));
                    }
                }
                if clock.is_finished() {
                    assert_eq!(clock.await.expect("clock"), End::TimeUp);
                    break Some(began.elapsed());
                }
                if began.elapsed() > minutes(3000) {
                    run.stop();
                    assert_eq!(clock.await.expect("clock"), End::Stopped);
                    break None;
                }
            };
            assert_eq!(heard, says);
            match (took, end) {
                (Some(a), Some(b)) => assert!(a.abs_diff(b) < minutes(1), "{a:?} {b:?}"),
                (a, b) => assert_eq!(a, b),
            }
        }
    });
}

/// A server with a sign-in: "in" is the password, what follows comes back. "stuck" never looks at its client again.
struct Echo;

const ECHO: Limits = Limits {
    all: 6,
    each: 4,
    sign_in: Some(SignIn {
        time: Duration::from_secs(3),
        bytes: 1000,
        each: 2,
    }),
    silent: Some(Duration::from_secs(3)),
    total: Some(Duration::from_secs(60)),
};

impl Service for Echo {
    fn kind(&self) -> Kind {
        Kind::Telnet
    }

    fn wants(&self) -> Vec<(Via, u16)> {
        vec![(Via::Tcp, 0)]
    }

    fn serve(self: Box<Self>, mut doors: Vec<Door>, hub: Arc<Hub>) -> Serving {
        Box::pin(async move {
            let Some(Door::Tcp(door)) = doors.pop() else {
                return std::io::ErrorKind::NotFound.into();
            };
            let mut open = JoinSet::new();
            loop {
                let guest = match door.accept(&hub, &ECHO).await {
                    Ok(g) => g,
                    Err(e) => return e,
                };
                open.spawn(async move {
                    let Guest {
                        mut stream, leash, ..
                    } = guest;
                    let inner = leash.clone();
                    leash
                        .hold(async move { echo(&mut stream, &inner).await })
                        .await;
                });
            }
        })
    }
}

async fn echo(s: &mut Stream, leash: &Leash) {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    let mut b = [0; 100];
    while let Ok(n @ 1..) = s.read(&mut b).await {
        if b.starts_with(b"in") {
            leash.signed_in();
        }
        if b.starts_with(b"stuck") {
            return std::future::pending().await;
        }
        if b.starts_with(b"who") {
            let who = s.peer().map(|a| a.to_string()).unwrap_or_default();
            let _ = s.write_all(who.as_bytes()).await;
            continue;
        }
        let _ = s.write_all(&b[..n]).await;
    }
}

struct EchoUp {
    run: Run,
    events: Receiver<Event>,
    at: SocketAddr,
}

fn echo_up() -> EchoUp {
    let c = config(PathBuf::new(), false, false);
    let common = Common {
        ip: c.ip,
        card: c.card,
        clients: c.clients,
        stop_after: None,
    };
    let (tx, events) = channel();
    let run = super::start(
        common,
        || Ok(vec![Box::new(Echo)]),
        move |e| {
            let _ = tx.send(e);
        },
    )
    .expect("thread");
    match events.recv_timeout(Duration::from_secs(20)) {
        Ok(Event::Listening(at)) => EchoUp {
            run,
            events,
            at: at[0].addr,
        },
        other => panic!("{other:?}"),
    }
}

impl EchoUp {
    fn come(&self, say: &[u8]) -> TcpStream {
        let mut s = TcpStream::connect(self.at).expect("connect");
        s.set_read_timeout(Some(Duration::from_secs(9)))
            .expect("time-out");
        s.write_all(say).expect("say");
        s
    }

    fn guest(&self) -> GuestNews {
        loop {
            match self.events.recv_timeout(Duration::from_secs(9)) {
                Ok(Event::Guest(g)) => return g,
                Ok(_) => {}
                Err(e) => panic!("no word of a guest: {e}"),
            }
        }
    }
}

fn answers(s: &mut TcpStream) -> bool {
    matches!(s.read(&mut [0; 100]), Ok(1..))
}

/// The program at the far end is found by its port.
#[test]
fn a_connection_knows_its_far_end() {
    let up = echo_up();
    let mut s = up.come(b"who");
    let mut b = [0; 100];
    let n = s.read(&mut b).expect("an answer");
    let own = s.local_addr().expect("address").to_string();
    assert_eq!(String::from_utf8_lossy(&b[..n]), own);
}

/// The end of a connection never waits for the one who serves it, and its place is free at once.
#[test]
fn a_stuck_connection_is_ended_from_outside() {
    let up = echo_up();
    // Never signed in: the time, and the place for the next one.
    for _ in 0..2 {
        let began = Instant::now();
        let mut two = [up.come(b"stuck"), up.come(b"stuck")];
        let mut third = up.come(b"");
        assert!(!answers(&mut third), "two without a sign-in are enough");
        assert!(began.elapsed() < Duration::from_millis(2500));
        assert!(!answers(&mut two[0]) && !answers(&mut two[1]));
        assert!(began.elapsed() < Duration::from_secs(8));
    }
    assert!(up.run.present().is_empty());
    // Signed in, then stuck: silence.
    let mut s = up.come(b"in");
    assert!(answers(&mut s));
    let here = up.guest();
    assert_eq!((here.left, here.kind), (None, Kind::Telnet));
    s.write_all(b"stuck").expect("say");
    assert!(!answers(&mut s));
    let gone = up.guest();
    assert_eq!((gone.id, gone.left), (here.id, Some(Left::Silent)));
}

#[test]
fn too_much_before_the_sign_in_ends_it() {
    let up = echo_up();
    let mut s = up.come(&[b'x'; 5000]);
    let (began, mut back) = (Instant::now(), 0);
    while let Ok(n @ 1..) = s.read(&mut [0; 4096]) {
        back += n;
    }
    assert!(back <= 1100, "{back} bytes");
    assert!(
        began.elapsed() < Duration::from_millis(2500),
        "not the time"
    );
    // The same after the sign-in is nothing special.
    let mut s = up.come(b"in");
    assert!(answers(&mut s));
    s.write_all(&[b'x'; 5000]).expect("say");
    let mut back = 0;
    while back < 5000 {
        match s.read(&mut [0; 4096]) {
            Ok(n @ 1..) => back += n,
            other => panic!("{back} bytes, then {other:?}"),
        }
    }
}

#[test]
fn a_person_can_disconnect_one_or_all() {
    let up = echo_up();
    let mut all: Vec<_> = (0..3)
        .map(|_| {
            let mut s = up.come(b"in");
            assert!(answers(&mut s));
            s
        })
        .collect();
    let here = up.run.present();
    assert_eq!(here.len(), 3);
    assert!(
        here.iter()
            .all(|g| g.ip == HOME && g.since < Duration::from_secs(3))
    );
    up.run.disconnect(Some(here[1].id));
    assert!(!answers(&mut all[1]));
    assert_eq!(up.run.present().len(), 2);
    all[0].write_all(b"y").expect("say");
    assert!(answers(&mut all[0]), "the others stay");
    up.run.disconnect(None);
    assert!(!answers(&mut all[0]) && !answers(&mut all[2]));
    assert!(up.run.present().is_empty());
    let news: Vec<_> = (0..6).map(|_| up.guest()).collect();
    let cut = news.iter().filter(|g| g.left == Some(Left::Cut));
    assert_eq!(cut.count(), 3);
    let mut again = up.come(b"in");
    assert!(answers(&mut again), "the server goes on");
    up.run.stop();
    assert!(!answers(&mut again));
    assert_eq!(up.guest().left, None);
    assert_eq!(up.guest().left, Some(Left::Stopped));
}
