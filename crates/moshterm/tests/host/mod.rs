//! A fake mosh-server on a UDP port of this computer.

use myxterm_mosh::fake::Server;
use myxterm_mosh::{Datagram, Millis, SessionKey};
use std::net::{SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Made for tests.
pub const KEY: &str = "AAECAwQFBgcICQoLDA0ODw";

pub fn key() -> SessionKey {
    SessionKey::from_text(KEY.as_bytes()).expect("a key")
}

pub struct Host {
    pub server: Arc<Mutex<Server>>,
    pub port: u16,
    /// Hears and says nothing while set.
    pub mute: Arc<AtomicBool>,
    /// Where packets came from, each address once.
    pub callers: Arc<Mutex<Vec<SocketAddr>>>,
    /// How many packets came, also while it is mute.
    pub packets: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
}

impl Host {
    pub fn start() -> Host {
        let socket = UdpSocket::bind("127.0.0.1:0").expect("a port");
        socket
            .set_read_timeout(Some(Duration::from_millis(5)))
            .expect("a timeout");
        let h = Host {
            server: Arc::new(Mutex::new(Server::new(&key()))),
            port: socket.local_addr().expect("an address").port(),
            mute: Arc::default(),
            callers: Arc::default(),
            packets: Arc::default(),
            stop: Arc::default(),
        };
        let (server, mute) = (h.server.clone(), h.mute.clone());
        let (callers, stop) = (h.callers.clone(), h.stop.clone());
        let packets = h.packets.clone();
        std::thread::spawn(move || {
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
        });
        h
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
