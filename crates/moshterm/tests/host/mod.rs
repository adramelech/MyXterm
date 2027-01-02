//! A fake mosh-server on a UDP port of this computer.

use myxterm_mosh::fake::Server;
use myxterm_mosh::{Datagram, Millis, SessionKey};
use std::net::{SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Made for tests, and another one for each host, as a real server does it: the system gives the port of a host that is
/// gone to the next one, and the last words of a tab to the old host must not open there.
fn new_key() -> String {
    static COUNT: AtomicUsize = AtomicUsize::new(0);
    let time = std::time::UNIX_EPOCH.elapsed().expect("a time").as_nanos() as u64;
    let n = COUNT.fetch_add(1, Ordering::Relaxed) % 0x1_0000;
    format!("{time:016x}{n:04x}Aw")
}

pub fn key(text: &str) -> SessionKey {
    SessionKey::from_text(text.as_bytes()).expect("a key")
}

pub struct Host {
    pub server: Arc<Mutex<Server>>,
    pub port: u16,
    pub key: String,
    /// Hears and says nothing while set.
    pub mute: Arc<AtomicBool>,
    /// Where packets came from, each address once.
    pub callers: Arc<Mutex<Vec<SocketAddr>>>,
    /// How many packets came, also while it is mute.
    pub packets: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Host {
    pub fn start() -> Host {
        Host::start_on(0)
    }

    /// Zero: any free port.
    pub fn start_on(port: u16) -> Host {
        let socket = UdpSocket::bind(("127.0.0.1", port)).expect("a port");
        let text = new_key();
        socket
            .set_read_timeout(Some(Duration::from_millis(5)))
            .expect("a timeout");
        let mut h = Host {
            server: Arc::new(Mutex::new(Server::new(&key(&text)))),
            port: socket.local_addr().expect("an address").port(),
            key: text,
            mute: Arc::default(),
            callers: Arc::default(),
            packets: Arc::default(),
            stop: Arc::default(),
            thread: None,
        };
        let (server, mute) = (h.server.clone(), h.mute.clone());
        let (callers, stop) = (h.callers.clone(), h.stop.clone());
        let packets = h.packets.clone();
        h.thread = Some(std::thread::spawn(move || {
            let began = Instant::now();
            let (mut buffer, mut out) = ([0; 4096], Datagram::default());
            let mut caller = None;
            while !stop.load(Ordering::Relaxed) {
                let got = socket.recv_from(&mut buffer);
                packets.fetch_add(usize::from(got.is_ok()), Ordering::Relaxed);
                if mute.load(Ordering::Relaxed) {
                    continue;
                }
                let now = Millis(1_000 + began.elapsed().as_millis() as u64);
                let mut s = server.lock().unwrap();
                if let Ok((n, from)) = got {
                    s.receive(now, &mut buffer[..n]);
                    caller = Some(from);
                    let mut c = callers.lock().unwrap();
                    if c.last() != Some(&from) {
                        c.push(from);
                    }
                }
                while let Some(to) = caller
                    && s.send(now, &mut out)
                {
                    let _ = socket.send_to(out.bytes(), to);
                }
            }
        }));
        h
    }

    /// Gone, and its port is free.
    #[allow(dead_code)]
    pub fn stop(mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let thread = self.thread.take().expect("it runs");
        thread.join().expect("it ran well");
    }

    pub fn output(&self, text: &str) {
        self.server.lock().unwrap().output(text.as_bytes());
    }

    pub fn keys(&self) -> Vec<u8> {
        self.server.lock().unwrap().keys()
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

pub fn wait_for(what: &str, mut f: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(25);
    while !f() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}
