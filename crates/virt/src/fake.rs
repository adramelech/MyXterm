//! For tests, also the desktop's: a Proxmox server on this computer with a certificate nobody vouches for.

use crate::CertPin;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

/// The name on its certificate.
pub const HOST: &str = "pve.example.test";

/// The list as the server sends it, read.
pub fn inventory(json: &str) -> crate::Inventory {
    crate::proxmox::read_for_tests(json)
}

/// A server that answers with what `reply` makes of `METHOD path`: status and body.
pub struct Fake {
    pub addr: SocketAddr,
    /// The certificate's fingerprint.
    pub pin: CertPin,
    pub heard: Arc<Mutex<Vec<String>>>,
    _end: std::sync::mpsc::Sender<()>,
}

/// An answer of status 0 closes the connection instead.
pub fn fake(reply: impl Fn(&str) -> (u16, String) + Send + Sync + 'static) -> Fake {
    let key = rcgen::KeyPair::generate().unwrap();
    let cert = (rcgen::CertificateParams::new(vec![HOST.into()]).unwrap())
        .self_signed(&key)
        .unwrap();
    let pin = CertPin(myxterm_tlstrust::sha256_fingerprint(cert.der()));
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![cert.der().clone()],
            rustls::pki_types::PrivateKeyDer::Pkcs8(key.serialize_der().into()),
        )
        .unwrap();
    let tls = tokio_rustls::TlsAcceptor::from(Arc::new(config));
    let heard = Arc::new(Mutex::new(Vec::new()));
    let (reply, log) = (Arc::new(reply), heard.clone());
    let (tell, told) = std::sync::mpsc::channel();
    let (_end, ended) = std::sync::mpsc::channel::<()>();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        rt.spawn(async move {
            let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            tell.send(l.local_addr().unwrap()).unwrap();
            while let Ok((tcp, _)) = l.accept().await {
                let (tls, reply, log) = (tls.clone(), reply.clone(), log.clone());
                tokio::spawn(async move {
                    let Ok(mut s) = tls.accept(tcp).await else {
                        return;
                    };
                    loop {
                        let mut head = Vec::new();
                        while !head.ends_with(b"\r\n\r\n") {
                            match s.read_u8().await {
                                Ok(b) => head.push(b),
                                Err(_) => return,
                            }
                        }
                        let head = String::from_utf8(head).unwrap();
                        let what = head.split(" HTTP/").next().unwrap().to_owned();
                        log.lock().unwrap().push(head);
                        let (status, body) = reply(&what);
                        if status == 0 {
                            return;
                        }
                        let more = if status == 302 {
                            "Location: https://evil.example/\r\n"
                        } else {
                            ""
                        };
                        let text = format!(
                            "HTTP/1.1 {status} x\r\n{more}Content-Length: {}\r\n\r\n{body}",
                            body.len()
                        );
                        if s.write_all(text.as_bytes()).await.is_err() {
                            return;
                        }
                    }
                });
            }
        });
        let _ = ended.recv();
        rt.shutdown_background();
    });
    Fake {
        addr: told.recv().unwrap(),
        pin,
        heard,
        _end,
    }
}

impl Fake {
    /// `METHOD path` of every request so far.
    pub fn asked(&self) -> Vec<String> {
        let first = |h: &String| h.split(" HTTP/").next().unwrap().to_owned();
        self.heard.lock().unwrap().iter().map(first).collect()
    }
}
