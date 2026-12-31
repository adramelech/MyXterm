//! Signs in to a Mac's Screen Sharing with this crate's own handshake and prints the whole exchange, for the trial on a
//! throw-away Mac (`.github/workflows/mac-sign-in.yml`). What it prints gives the password away: throw-away accounts only.
//!
//! `MAC_USER=… MAC_PASSWORD=… mac_sign_in 127.0.0.1:5900`: 0 the Mac let us in, 2 it refused, 1 anything else.

use myxterm_rfb::handshake::Error;
use myxterm_rfb::{AllowedSet, Choice, Handshake, Outbound, Policy, Secret, Step, appledh};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::process::ExitCode;
use std::time::Duration;

fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}

fn main() -> ExitCode {
    let at = std::env::args().nth(1).expect("host:port");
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
