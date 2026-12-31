//! A web server on 127.0.0.1 inside the program: it serves the test pages and writes down what they report.

use std::{
    io::{Read, Write},
    net::TcpListener,
    sync::{Arc, Mutex},
    time::Instant,
};

#[derive(Clone, Debug)]
pub struct Hit {
    pub at: Instant,
    pub port: u16,
    /// Path with its query.
    pub path: String,
    pub head: String,
}

#[derive(Clone, Default)]
pub struct Hits(Arc<Mutex<Vec<Hit>>>);

impl Hits {
    pub fn all(&self) -> Vec<Hit> {
        self.0.lock().unwrap().clone()
    }
    pub fn clear(&self) {
        self.0.lock().unwrap().clear();
    }
    /// What pages reported as `/ev?kind=…`: the values, in order.
    pub fn events(&self, kind: &str) -> Vec<String> {
        let key = format!("/ev?{kind}=");
        self.all()
            .iter()
            .filter_map(|h| h.path.strip_prefix(&key).map(str::to_owned))
            .collect()
    }
}

/// Every page reports its keys, presses, wheel and focus; `extra` goes into the body.
fn page(colour: &str, extra: &str) -> String {
    format!(
        "<!doctype html><meta charset=utf-8><title>spike</title><style>html,body{{margin:0;height:100%;background:{colour}}}\
         input,select,textarea{{position:absolute;left:20px;width:200px;height:24px}}</style><body>{extra}<script>\
         const ev=(k,v)=>fetch('/ev?'+k+'='+encodeURIComponent(v),{{keepalive:true}});\
         addEventListener('keydown',e=>ev('key',(e.ctrlKey?'ctrl-':'')+e.key));\
         addEventListener('focus',()=>ev('focus','1'));addEventListener('blur',()=>ev('blur','1'));\
         addEventListener('mousedown',e=>ev('down',e.clientX+','+e.clientY));\
         addEventListener('wheel',e=>ev('wheel',Math.sign(e.deltaY)));\
         addEventListener('compositionend',e=>ev('ime',e.data));\
         addEventListener('input',e=>ev('text',e.target.value));\
         addEventListener('load',()=>ev('load',location.pathname));\
         </script>"
    )
}

fn answer(path: &str, head: &str) -> (String, String, String) {
    let ok = "200 OK".to_owned();
    let html = "Content-Type: text/html".to_owned();
    let has = |name: &str| {
        head.lines()
            .find(|l| l.to_ascii_lowercase().starts_with(name))
            .map(|l| l.split_once(':').map_or("", |(_, v)| v.trim()).to_owned())
    };
    match path.split('?').next().unwrap_or("") {
        "/green" => (ok, html, page("#00c853", "")),
        "/blue" => (ok, html, page("#2962ff", "")),
        "/field" => (
            ok,
            html,
            page("#00c853", "<input id=a style='top:20px' autofocus><script>setTimeout(()=>{window.focus();a.focus()},300)</script>"),
        ),
        "/select" => (
            ok,
            html,
            page("#00c853", "<select style='top:20px;background:#fff'><option>one<option style='background:#ff6d00'>two<option style='background:#ff6d00'>three<option style='background:#ff6d00'>four</select>"),
        ),
        "/slow" => {
            std::thread::sleep(std::time::Duration::from_millis(1_500));
            (ok, html, page("#00c853", ""))
        }
        "/cookie" => (
            ok,
            format!("{html}\r\nSet-Cookie: canary=mxspikecanary; Max-Age=9999"),
            page("#00c853", "<script>localStorage.setItem('canary','mxspikecanary');indexedDB.open('mxspikecanary')</script>"),
        ),
        "/seecookie" => (
            ok,
            html,
            page("#00c853", "<script>addEventListener('load',()=>ev('storage',localStorage.getItem('canary')||'none'))</script>"),
        ),
        "/ntlm" | "/negotiate" => {
            let scheme = if path.starts_with("/ntlm") { "NTLM" } else { "Negotiate" };
            if has("authorization").is_some() {
                (ok, html, page("#ff1744", ""))
            } else {
                ("401 Unauthorized".into(), format!("{html}\r\nWWW-Authenticate: {scheme}"), "no".into())
            }
        }
        "/basic" => {
            if has("authorization").is_some() {
                (ok, html, page("#00c853", ""))
            } else {
                ("401 Unauthorized".into(), format!("{html}\r\nWWW-Authenticate: Basic realm=\"spike\""), "no".into())
            }
        }
        "/links" => (
            ok,
            html,
            page("#00c853", "<script>setTimeout(()=>{location.href='ssh://127.0.0.1'},200);setTimeout(()=>{window.open('/blue')},600);setTimeout(()=>{alert('spike')},900);setTimeout(()=>{print()},1300);setTimeout(()=>{ev('after','1')},1900)</script>"),
        ),
        "/upload" => (ok, html, page("#00c853", "<input type=file style='top:20px' onchange=\"ev('file',this.files[0].name)\">")),
        "/drag" => (
            ok,
            html,
            page("#00c853", "<div draggable=true style='position:absolute;left:20px;top:20px;width:200px;height:100px;background:#ff6d00' ondragstart=\"event.dataTransfer.setData('text/plain','mxspikecanary');ev('drag','start')\" ondragend=\"ev('drag','end')\">drag</div>"),
        ),
        "/program" => (
            ok,
            html,
            page("#00c853", "<script>setTimeout(()=>{location.href='mxspike:canary'},300);setTimeout(()=>{ev('after','1')},1500)</script>"),
        ),
        "/pdf" => (ok, "Content-Type: application/pdf".into(), "%PDF-1.1\n1 0 obj<</Type/Catalog/Pages 2 0 R>>endobj 2 0 obj<</Type/Pages/Kids[3 0 R]/Count 1>>endobj 3 0 obj<</Type/Page/Parent 2 0 R/MediaBox[0 0 200 200]>>endobj\ntrailer<</Root 1 0 R>>".into()),
        "/busy" => (
            ok,
            html,
            page("#00c853", "<canvas id=c width=600 height=400></canvas><script>const x=c.getContext('2d');let n=0;(function f(){n++;for(let i=0;i<400;i++){x.fillStyle='hsl('+(n+i)%360+',90%,50%)';x.fillRect(i*37%600,(i*53+n)%400,30,30)}requestAnimationFrame(f)})()</script>"),
        ),
        "/ev" => ("204 No Content".into(), "Cache-Control: no-store".into(), String::new()),
        _ => ("404 Not Found".into(), html, "no".into()),
    }
}

fn serve(s: &mut (impl Read + Write), port: u16, hits: &Hits) {
    let mut buf = Vec::new();
    let mut part = [0_u8; 4096];
    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
        match s.read(&mut part) {
            Ok(n) if n > 0 && buf.len() < 65_536 => buf.extend_from_slice(&part[..n]),
            _ => return,
        }
    }
    let head = String::from_utf8_lossy(&buf).into_owned();
    let path = head.split(' ').nth(1).unwrap_or("/").to_owned();
    hits.0.lock().unwrap().push(Hit {
        at: Instant::now(),
        port,
        path: path.replace("%20", " "),
        head: head.clone(),
    });
    let (status, headers, body) = answer(&path, &head);
    let _ = write!(
        s,
        "HTTP/1.1 {status}\r\n{headers}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = s.flush();
}

/// Starts a server and returns its port.
pub fn http(hits: &Hits) -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").expect("a port");
    let port = l.local_addr().unwrap().port();
    let hits = hits.clone();
    std::thread::spawn(move || {
        for s in l.incoming().flatten() {
            let hits = hits.clone();
            std::thread::spawn(move || {
                let mut s = s;
                serve(&mut s, port, &hits);
            });
        }
    });
    port
}

/// Two TLS servers with one self-signed certificate, for the case "same host, other port".
#[cfg(feature = "tls")]
pub fn https_pair(hits: &Hits) -> (u16, u16) {
    use rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};
    let key =
        rcgen::generate_simple_self_signed(vec!["127.0.0.1".to_owned(), "localhost".to_owned()])
            .expect("a certificate");
    let config = Arc::new(
        rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![key.cert.der().clone()],
            PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.signing_key.serialize_der())),
        )
        .unwrap(),
    );
    let start = || {
        let l = TcpListener::bind("127.0.0.1:0").expect("a port");
        let port = l.local_addr().unwrap().port();
        let (hits, config) = (hits.clone(), config.clone());
        std::thread::spawn(move || {
            for mut s in l.incoming().flatten() {
                let (hits, config) = (hits.clone(), config.clone());
                std::thread::spawn(move || {
                    if let Ok(mut c) = rustls::ServerConnection::new(config) {
                        serve(&mut rustls::Stream::new(&mut c, &mut s), port, &hits);
                        c.send_close_notify();
                        let _ = c.write_tls(&mut s);
                    }
                });
            }
        });
        port
    };
    (start(), start())
}
