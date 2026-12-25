//! A scripted in-process FTP server for the engine's FTP tests (127.0.0.1 only, no external host, plain FTP).
//!
//! Copied from `crates/ftp/tests/mock` (TLS removed: the protocol crate's own tests cover FTPS) and extended with
//! what the integrity layer needs to be tested against: `HASH SHA-256`, `MFMT`, a server without `RNFR`/`RNTO`, a
//! server whose `RNTO` refuses to overwrite, and a file that appears while an upload runs. It logs every command
//! line exactly as received, so tests can assert what the client did and did not send.

#![allow(dead_code)]

use sha2::Digest;
use std::collections::{BTreeMap, BTreeSet};
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

#[derive(Clone)]
pub struct Opts {
    /// FEAT lines (without the leading space).
    pub feat: Vec<&'static str>,
    pub user: &'static str,
    pub pass: &'static str,
    /// `RNFR`/`RNTO` implemented (false: 502, like some network gear).
    pub rename: bool,
    /// `RNTO` onto an existing name replaces it silently (many servers); false: 553.
    pub rnto_overwrites: bool,
    /// When a `STOR` of a name containing `.myxterm-` completes, this file appears (another user saving it).
    pub plant_on_temp_stor: Option<(Vec<u8>, Vec<u8>)>,
    /// Read uploads slowly (a pause after every 64 KiB), so a test can act mid-transfer however fast the machine.
    pub slow_stor: Option<std::time::Duration>,
    /// Send downloads slowly, the same way.
    pub slow_retr: Option<std::time::Duration>,
    /// Done to a file each time it is asked for, right before it is sent.
    pub at_retr: Option<fn(&mut Vec<u8>)>,
    /// Lines added to every listing as they are (a form nothing can read, a name that isn't UTF-8).
    pub extra_lines: Vec<&'static [u8]>,
    /// Listings leave this name out (its line is one of `extra_lines`).
    pub unlisted: Option<&'static [u8]>,
    /// `LIST` leaves out names that start with a dot (vsftpd).
    pub hides_dots: bool,
    /// `SIZE` is not implemented (502).
    pub no_size: bool,
    /// `SIZE` answers 550 to everything (a server that means "not supported").
    pub size_550: bool,
    /// `CWD` into a folder whose name starts with a dot gets this reply.
    pub dot_cwd: Option<&'static str>,
    /// The connection is closed when this command arrives.
    pub hang_up_at: Option<&'static str>,
}

/// FEAT of a typical modern server.
pub const FEAT: &[&str] = &[
    "MLST type*;size*;modify*;perm*;",
    "UTF8",
    "EPSV",
    "SIZE",
    "MDTM",
];

impl Default for Opts {
    fn default() -> Opts {
        Opts {
            feat: FEAT.to_vec(),
            user: "tester",
            pass: "pw-for-tests",
            rename: true,
            rnto_overwrites: true,
            plant_on_temp_stor: None,
            slow_stor: None,
            slow_retr: None,
            at_retr: None,
            extra_lines: Vec::new(),
            unlisted: None,
            hides_dots: false,
            no_size: false,
            size_550: false,
            dot_cwd: None,
            hang_up_at: None,
        }
    }
}

impl Opts {
    /// With `HASH SHA-256` and `MFMT`.
    pub fn with_hash() -> Opts {
        let mut o = Opts::default();
        o.feat.extend(["HASH SHA-256*;MD5", "MFMT"]);
        o
    }
}

const DEFAULT_TIME: &str = "20240131235959";

#[derive(Default)]
pub struct Fs {
    pub files: BTreeMap<Vec<u8>, Vec<u8>>,
    pub dirs: BTreeSet<Vec<u8>>,
    pub times: BTreeMap<Vec<u8>, String>,
}

#[derive(Default)]
pub struct State {
    pub log: Vec<Vec<u8>>,
    pub fs: Fs,
    /// No login is accepted from now on.
    pub locked: bool,
}

pub struct Mock {
    pub addr: SocketAddr,
    pub state: Arc<Mutex<State>>,
}

impl Mock {
    /// Starts the server on its own thread and runtime (the engine under test is synchronous).
    pub fn spawn(opts: Opts) -> Mock {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            rt.block_on(async move {
                let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
                let addr = listener.local_addr().unwrap();
                let state = Arc::new(Mutex::new(State::default()));
                state.lock().unwrap().fs.dirs.insert(b"/".to_vec());
                tx.send((addr, state.clone())).unwrap();
                while let Ok((sock, _)) = listener.accept().await {
                    tokio::spawn(handle(sock, opts.clone(), state.clone()));
                }
            });
        });
        let (addr, state) = rx.recv().unwrap();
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

    pub fn is_dir(&self, p: &[u8]) -> bool {
        self.state.lock().unwrap().fs.dirs.contains(p)
    }

    pub fn file_names(&self) -> Vec<String> {
        self.state
            .lock()
            .unwrap()
            .fs
            .files
            .keys()
            .map(|k| String::from_utf8_lossy(k).into_owned())
            .collect()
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
}

async fn send(ctl: &mut TcpStream, line: &str) {
    let _ = ctl.write_all(format!("{line}\r\n").as_bytes()).await;
    let _ = ctl.flush().await;
}

async fn read_line(ctl: &mut TcpStream) -> Option<Vec<u8>> {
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

fn parent_and_name(p: &[u8]) -> (&[u8], &[u8]) {
    let i = p.iter().rposition(|&b| b == b'/').unwrap_or(0);
    (if i == 0 { b"/" } else { &p[..i] }, &p[i + 1..])
}

fn time_of(st: &State, p: &[u8]) -> String {
    st.fs
        .times
        .get(p)
        .cloned()
        .unwrap_or_else(|| DEFAULT_TIME.to_string())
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
                        "type=file;size={};modify={};perm=rwd; ",
                        data.len(),
                        time_of(st, f)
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
    ctl: TcpStream,
    local_ip: IpAddr,
    pasv: Option<TcpListener>,
}

impl Conn {
    /// After the command was accepted: 150, then accept the data connection.
    async fn data(&mut self) -> Option<TcpStream> {
        send(&mut self.ctl, "150 Opening data connection").await;
        let l = self.pasv.take()?;
        let (s, _) = tokio::time::timeout(Duration::from_secs(5), l.accept())
            .await
            .ok()?
            .ok()?;
        Some(s)
    }

    async fn open_listener(&mut self) -> u16 {
        let l = TcpListener::bind(SocketAddr::new(self.local_ip, 0))
            .await
            .unwrap();
        let port = l.local_addr().unwrap().port();
        self.pasv = Some(l);
        port
    }

    fn has_feat(&self, prefix: &str) -> bool {
        self.opts.feat.iter().any(|f| f.starts_with(prefix))
    }
}

async fn handle(sock: TcpStream, opts: Opts, st: Arc<Mutex<State>>) {
    let local_ip = sock.local_addr().unwrap().ip();
    let mut c = Conn {
        opts,
        st,
        ctl: sock,
        local_ip,
        pasv: None,
    };
    send(&mut c.ctl, "220 mock FTP ready").await;
    let (mut user_ok, mut logged_in) = (false, false);
    let mut cwd = b"/".to_vec();
    let mut rnfr: Option<Vec<u8>> = None;
    let mut hash_selected = false;
    loop {
        let Some(line) = read_line(&mut c.ctl).await else {
            return;
        };
        c.st.lock().unwrap().log.push(line.clone());
        let (verb, arg) = match line.iter().position(|&b| b == b' ') {
            Some(i) => (
                String::from_utf8_lossy(&line[..i]).to_ascii_uppercase(),
                line[i + 1..].to_vec(),
            ),
            None => (
                String::from_utf8_lossy(&line).to_ascii_uppercase(),
                Vec::new(),
            ),
        };
        let arg_s = String::from_utf8_lossy(&arg).into_owned();
        if c.opts.hang_up_at == Some(verb.as_str()) {
            return;
        }
        match verb.as_str() {
            "AUTH" => {
                send(&mut c.ctl, "500 AUTH not understood").await;
                continue;
            }
            "USER" => {
                user_ok = arg_s == c.opts.user;
                send(&mut c.ctl, "331 Please specify the password").await;
                continue;
            }
            "PASS" => {
                let locked = c.st.lock().unwrap().locked;
                if user_ok && arg_s == c.opts.pass && !locked {
                    logged_in = true;
                    send(&mut c.ctl, "230 Login successful").await;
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
            "OPTS" => {
                if arg_s.eq_ignore_ascii_case("HASH SHA-256") && c.has_feat("HASH") {
                    hash_selected = true;
                    send(&mut c.ctl, "200 SHA-256").await;
                } else {
                    send(&mut c.ctl, "200 Always in UTF8 mode").await;
                }
            }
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
                let dotted = arg
                    .rsplit(|b| *b == b'/')
                    .next()
                    .is_some_and(|n| n.starts_with(b"."));
                if let Some(reply) = c.opts.dot_cwd.filter(|_| dotted) {
                    send(&mut c.ctl, reply).await;
                } else if c.st.lock().unwrap().fs.dirs.contains(&arg) {
                    cwd = arg;
                    send(&mut c.ctl, "250 Directory successfully changed").await;
                } else {
                    send(&mut c.ctl, "550 Failed to change directory").await;
                }
            }
            "EPSV" => {
                let port = c.open_listener().await;
                send(
                    &mut c.ctl,
                    &format!("229 Entering Extended Passive Mode (|||{port}|)"),
                )
                .await;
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
                if c.opts.hides_dots && verb == "LIST" {
                    // "23:59 .name"
                    lines.retain(|l| !l.windows(7).any(|w| w[2] == b':' && &w[5..] == b" ."));
                }
                if let Some(name) = c.opts.unlisted {
                    lines.retain(|l| !l.ends_with(name));
                }
                lines.extend(c.opts.extra_lines.iter().map(|l| l.to_vec()));
                match c.data().await {
                    Some(mut d) => {
                        for l in lines {
                            let _ = d.write_all(&l).await;
                            let _ = d.write_all(b"\r\n").await;
                        }
                        let _ = d.shutdown().await;
                        send(&mut c.ctl, "226 Directory send OK").await;
                    }
                    None => send(&mut c.ctl, "425 No data connection").await,
                }
            }
            "RETR" => {
                let data = c.st.lock().unwrap().fs.files.get_mut(&arg).map(|f| {
                    if let Some(change) = c.opts.at_retr {
                        change(f);
                    }
                    f.clone()
                });
                let Some(data) = data else {
                    send(&mut c.ctl, "550 Failed to open file").await;
                    continue;
                };
                match c.data().await {
                    Some(mut d) => {
                        let mut ok = true;
                        match c.opts.slow_retr {
                            None => ok = d.write_all(&data).await.is_ok(),
                            Some(pause) => {
                                for chunk in data.chunks(64 << 10) {
                                    ok = d.write_all(chunk).await.is_ok();
                                    if !ok {
                                        break;
                                    }
                                    tokio::time::sleep(pause).await;
                                }
                            }
                        }
                        let _ = d.shutdown().await;
                        send(
                            &mut c.ctl,
                            if ok {
                                "226 Transfer complete"
                            } else {
                                "426 Failure writing network stream"
                            },
                        )
                        .await;
                    }
                    None => send(&mut c.ctl, "425 No data connection").await,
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
                        let ok = match c.opts.slow_stor {
                            None => d.read_to_end(&mut buf).await.is_ok(),
                            Some(pause) => {
                                let mut chunk = vec![0u8; 64 << 10];
                                loop {
                                    match d.read(&mut chunk).await {
                                        Ok(0) => break true,
                                        Ok(n) => {
                                            buf.extend_from_slice(&chunk[..n]);
                                            tokio::time::sleep(pause).await;
                                        }
                                        Err(_) => break false,
                                    }
                                }
                            }
                        };
                        {
                            let mut st = c.st.lock().unwrap();
                            st.fs.times.remove(&arg);
                            let temp = arg.windows(9).any(|w| w == b".myxterm-");
                            st.fs.files.insert(arg, buf);
                            if temp && let Some((p, data)) = c.opts.plant_on_temp_stor.take() {
                                st.fs.files.insert(p, data);
                            }
                        }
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
                    None => send(&mut c.ctl, "425 No data connection").await,
                }
            }
            "SIZE" if c.opts.no_size => send(&mut c.ctl, "502 Not implemented").await,
            "SIZE" if c.opts.size_550 => send(&mut c.ctl, "550 SIZE not allowed").await,
            "SIZE" => {
                let size = c.st.lock().unwrap().fs.files.get(&arg).map(Vec::len);
                match size {
                    Some(n) => send(&mut c.ctl, &format!("213 {n}")).await,
                    None => send(&mut c.ctl, "550 Could not get file size").await,
                }
            }
            "MDTM" => {
                let t = {
                    let st = c.st.lock().unwrap();
                    st.fs.files.contains_key(&arg).then(|| time_of(&st, &arg))
                };
                match t {
                    Some(t) => send(&mut c.ctl, &format!("213 {t}")).await,
                    None => send(&mut c.ctl, "550 No such file").await,
                }
            }
            "MFMT" if c.has_feat("MFMT") => {
                let Some(i) = arg.iter().position(|&b| b == b' ') else {
                    send(&mut c.ctl, "501 Syntax error").await;
                    continue;
                };
                let (t, p) = (
                    String::from_utf8_lossy(&arg[..i]).into_owned(),
                    &arg[i + 1..],
                );
                let exists = {
                    let mut st = c.st.lock().unwrap();
                    let exists = st.fs.files.contains_key(p);
                    if exists {
                        st.fs.times.insert(p.to_vec(), t.clone());
                    }
                    exists
                };
                if exists {
                    send(
                        &mut c.ctl,
                        &format!("213 Modify={t}; {}", String::from_utf8_lossy(p)),
                    )
                    .await;
                } else {
                    send(&mut c.ctl, "550 No such file").await;
                }
            }
            "HASH" if c.has_feat("HASH") && hash_selected => {
                let data = c.st.lock().unwrap().fs.files.get(&arg).cloned();
                match data {
                    Some(d) => {
                        let h: String = sha2::Sha256::digest(&d)
                            .iter()
                            .map(|b| format!("{b:02x}"))
                            .collect();
                        let end = d.len().saturating_sub(1);
                        send(&mut c.ctl, &format!("213 SHA-256 0-{end} {h} {arg_s}")).await;
                    }
                    None => send(&mut c.ctl, "550 No such file").await,
                }
            }
            "MLST" => {
                let found = {
                    let st = c.st.lock().unwrap();
                    st.fs.files.get(&arg).map(|d| (d.len(), time_of(&st, &arg)))
                };
                match found {
                    Some((n, t)) => {
                        let r = format!(
                            "250-Listing {arg_s}\r\n type=file;size={n};modify={t}; {arg_s}\r\n250 End"
                        );
                        send(&mut c.ctl, &r).await;
                    }
                    // Folders are not answered here (like servers that only stat files): clients must cope.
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
                let created = {
                    let mut st = c.st.lock().unwrap();
                    let free = !st.fs.files.contains_key(&arg) && !st.fs.dirs.contains(&arg);
                    free && st.fs.dirs.insert(arg.clone())
                };
                if created {
                    send(&mut c.ctl, &format!("257 \"{arg_s}\" created")).await;
                } else {
                    send(&mut c.ctl, "550 Create directory operation failed").await;
                }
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
            "RNFR" if c.opts.rename => {
                if c.st.lock().unwrap().fs.files.contains_key(&arg) {
                    rnfr = Some(arg);
                    send(&mut c.ctl, "350 Ready for RNTO").await;
                } else {
                    send(&mut c.ctl, "550 RNFR command failed").await;
                }
            }
            "RNTO" if c.opts.rename => match rnfr.take() {
                Some(from) => {
                    let done = {
                        let mut st = c.st.lock().unwrap();
                        if !c.opts.rnto_overwrites && st.fs.files.contains_key(&arg) {
                            false
                        } else {
                            let data = st.fs.files.remove(&from).unwrap();
                            if let Some(t) = st.fs.times.remove(&from) {
                                st.fs.times.insert(arg.clone(), t);
                            }
                            st.fs.files.insert(arg, data);
                            true
                        }
                    };
                    if done {
                        send(&mut c.ctl, "250 Rename successful").await;
                    } else {
                        send(&mut c.ctl, "553 File exists").await;
                    }
                }
                None => send(&mut c.ctl, "503 RNFR required first").await,
            },
            _ => send(&mut c.ctl, "502 Command not implemented").await,
        }
    }
}
