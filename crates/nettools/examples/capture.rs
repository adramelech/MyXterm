//! Packet capture without the app: `capture cards`, or `capture <card> <file> <seconds> [filter]`. For tries on a lab
//! machine. `MXQA_SSH='ssh -T user@host'` (words, no quotes) runs it over ssh as the app does over its own connection.

use myxterm_nettools::{
    Event,
    capture::{self as cap, At, Open, Options, Pipe},
};
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

/// ssh's input; shutting it down closes it, as the app's channel does.
struct Input(Option<tokio::process::ChildStdin>);

impl tokio::io::AsyncWrite for Input {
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
    fn poll_shutdown(mut self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        self.0 = None;
        Poll::Ready(Ok(()))
    }
}

fn at() -> At {
    let Ok(ssh) = std::env::var("MXQA_SSH") else {
        return At::Here;
    };
    let open: Open = Box::new(move |command| {
        Box::pin(async move {
            let mut words = ssh.split(' ');
            let mut child = tokio::process::Command::new(words.next().unwrap_or("ssh"))
                .args(words)
                .arg(command)
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .map_err(|e| e.to_string())?;
            let none = || "no pipe".to_string();
            let out = child.stdout.take().ok_or_else(none)?;
            let io = tokio::io::join(out, Input(child.stdin.take()));
            let mut err = child.stderr.take().ok_or_else(none)?;
            let (tx, rx) = tokio::sync::mpsc::channel(8);
            tokio::spawn(async move {
                use tokio::io::AsyncReadExt as _;
                let mut b = [0; 1024];
                while let Ok(n @ 1..) = err.read(&mut b).await {
                    let _ = tx.send(b[..n].to_vec()).await;
                }
                let _ = child.wait().await;
            });
            let pipe: Box<dyn Pipe> = Box::new(io);
            Ok((pipe, rx))
        })
    });
    At::Host(open)
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let word = |i: usize| a.get(i).cloned().unwrap_or_default();
    let (tx, rx) = std::sync::mpsc::channel();
    let notify = move |e| {
        let _ = tx.send(e);
    };
    let run = if word(0) == "cards" {
        cap::cards(at(), notify)
    } else {
        let o = Options {
            card: word(0),
            filter: word(3),
            headers: false,
            max_bytes: std::env::var("MXQA_BYTES")
                .map_or(100_000_000, |b| b.parse().expect("a number")),
            max_time: Duration::from_secs(word(2).parse().expect("seconds")),
            sudo: std::env::var_os("MXQA_SUDO").is_some(),
        };
        cap::capture(at(), o, word(1).into(), notify)
    };
    let run = run.expect("a run");
    let stop_after = std::env::var("MXQA_STOP").ok().and_then(|s| s.parse().ok());
    if let Some(s) = stop_after {
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(s));
            run.stop();
            std::thread::sleep(Duration::from_secs(60));
        });
    } else {
        std::mem::forget(run);
    }
    for e in rx {
        println!("{e:?}");
        if matches!(e, Event::Finished(_)) {
            break;
        }
    }
}
