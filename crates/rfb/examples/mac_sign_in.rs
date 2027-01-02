//! Signs in to a Mac's Screen Sharing with this crate's own handshake and prints the whole exchange, for the trial on a
//! throw-away Mac (`.github/workflows/mac-sign-in.yml`). What it prints gives the password away: throw-away accounts only,
//! and this computer only unless `MAC_SIGN_IN_ANY=1`.
//!
//! `MAC_USER=… MAC_PASSWORD=… mac_sign_in 127.0.0.1:5900`: 0 the Mac let us in, 2 it refused, 1 anything else.
//!
//! What the Mac does after the sign-in: `MAC_AFTER=wait` sends nothing for 15 seconds, `MAC_AFTER=ask` asks for the whole
//! screen at once. Both say when the Mac hung up and what came.

use myxterm_rfb::handshake::Error;
use myxterm_rfb::{
    AllowedSet, Choice, Handshake, Outbound, PixelFormat, Policy, Secret, Step, appledh, messages,
};
use std::io::{ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::process::ExitCode;
use std::time::{Duration, Instant};

fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}

/// Reads for 15 seconds after the sign-in, having asked for the screen or not.
fn after(mac: &mut TcpStream, ask: bool, (w, h): (u16, u16)) {
    let start = Instant::now();
    if ask {
        let mut b = messages::set_pixel_format(&PixelFormat::BGRX32).to_vec();
        let list = messages::encodings(false, false);
        let (enc, n) = messages::set_encodings(&list).expect("a short list");
        b.extend_from_slice(&enc[..n]);
        b.extend_from_slice(&messages::update_request(false, 0, 0, w, h));
        println!("asked for the screen: {:?}", mac.write_all(&b));
    }
    mac.set_read_timeout(Some(Duration::from_millis(500)))
        .expect("a time limit");
    let (mut total, mut first) = (0usize, Vec::new());
    let mut buf = vec![0u8; 65536];
    while start.elapsed() < Duration::from_secs(15) {
        match mac.read(&mut buf) {
            Ok(0) => {
                println!("the Mac hung up after {} ms", start.elapsed().as_millis());
                break;
            }
            Ok(n) => {
                if total == 0 {
                    println!("first bytes after {} ms", start.elapsed().as_millis());
                    first = buf[..n.min(24)].to_vec();
                }
                total += n;
            }
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            Err(e) => {
                println!("{e} after {} ms", start.elapsed().as_millis());
                break;
            }
        }
    }
    println!(
        "after the sign-in: {total} bytes, they begin {}",
        hex(&first)
    );
}

fn main() -> ExitCode {
    println!("this output gives the password away: throw-away accounts only");
    let at = std::env::args().nth(1).expect("host:port");
    let here = at.parse::<SocketAddr>().is_ok_and(|a| a.ip().is_loopback());
    if !here && std::env::var_os("MAC_SIGN_IN_ANY").is_none() {
        println!("only this computer (127.0.0.1:5900) without MAC_SIGN_IN_ANY=1");
        return ExitCode::from(1);
    }
    let user = std::env::var("MAC_USER").expect("MAC_USER");
    let password = std::env::var("MAC_PASSWORD").expect("MAC_PASSWORD");
    let mut entropy = [0u8; appledh::ENTROPY];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut entropy))
        .expect("random bytes");

    let mut mac = TcpStream::connect(&at).expect("connect");
    mac.set_read_timeout(Some(Duration::from_secs(20)))
        .expect("a time limit");
    let mut hs = Handshake::new(Policy {
        allowed: AllowedSet::EMPTY.with(Choice::MacAccount),
        max_width: 16384,
        max_height: 16384,
        max_pixels: 64 << 20,
        account_first: true,
    });
    let mut out = Outbound::new();
    let mut got: Vec<u8> = Vec::new();
    // One byte at a time: nothing of the next message is ever taken with it.
    let end = loop {
        let step = hs.step(&mut out);
        if let Ok(Step::Chose {
            version, offered, ..
        }) = step
        {
            let types: Vec<u8> = offered.iter().collect();
            println!(
                "version {version:?} of {:?}",
                String::from_utf8_lossy(&got[..12])
            );
            println!("offered {types:?}");
            hs.proceed(&mut out).expect("go");
        }
        if let Ok(Step::NeedPassword(kind)) = step {
            println!("asked {kind:?}");
            println!("entropy {}", hex(&entropy));
            let secret = Secret::MacAccount {
                user: user.as_bytes(),
                password: password.as_bytes(),
                entropy: &entropy,
            };
            if let Err(e) = hs.password(&secret, &mut out) {
                break Err(e);
            }
        }
        if !out.is_empty() {
            println!("sent {}", hex(out.as_slice()));
            mac.write_all(out.as_slice()).expect("send");
            out.clear();
        }
        match step {
            Ok(Step::Done(init)) => break Ok(init),
            Err(e) => break Err(e),
            Ok(Step::NeedMore) => {
                let mut byte = [0u8];
                match mac.read(&mut byte) {
                    Ok(1) => {
                        got.push(byte[0]);
                        if let Err(e) = hs.receive(&byte) {
                            break Err(e);
                        }
                    }
                    other => {
                        println!("received {}", hex(&got));
                        println!("the Mac stopped at {:?}: {other:?}", hs.stage());
                        return ExitCode::from(1);
                    }
                }
            }
            Ok(_) => {}
        }
    };
    println!("received {}", hex(&got));
    match end {
        Ok(init) => {
            println!("LET IN: {init:?}");
            if let Ok(how) = std::env::var("MAC_AFTER") {
                after(&mut mac, how == "ask", (init.width, init.height));
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            println!(
                "NOT LET IN: {e:?}, reason {:?}",
                String::from_utf8_lossy(hs.reason())
            );
            ExitCode::from(if matches!(e, Error::AuthFailed { .. }) {
                2
            } else {
                1
            })
        }
    }
}
