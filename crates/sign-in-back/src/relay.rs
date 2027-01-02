//! The bytes between the browser and the server. A stream to the server is opened only when the browser has said
//! something: some commands serve one connection and stop, and a browser opens connections that it doesn't use
//! (review M2). When nobody answers there, this answers the browser with a short page of its own.

use crate::life::{End, Life, Limits};
use crate::link::Family;
use std::future::Future;
use std::net::TcpListener;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant, SystemTime};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::runtime::Handle;
use tokio::sync::watch;
use tokio::task::{JoinHandle, JoinSet};

/// A stream to the server.
pub trait Stream: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Stream for T {}

/// Why no stream came up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    /// Nobody answers on that port there.
    Nobody,
    /// The server allows no forwards.
    Forbidden,
}

pub type Coming<T> = Pin<Box<dyn Future<Output = T> + Send>>;

/// The tab's connection to the server. It opens streams on the connection that is there and never signs in anew.
pub trait Open: Send + Sync + 'static {
    /// A stream to the port that the link names.
    fn open(&self) -> Coming<Result<Box<dyn Stream>, Refused>>;
    /// Resolves when the connection has ended.
    fn ended(&self) -> Coming<()>;
}

/// What the browser shows when no answer came from the server.
#[derive(Debug, Clone, Default)]
pub struct Words {
    pub nobody: String,
    pub forbidden: String,
}

/// What the pane says.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Now {
    /// The last request that got no answer from the server.
    pub refused: Option<Refused>,
    pub ended: Option<End>,
}

/// An open port. Dropping it closes the port and every connection through it.
pub struct Back {
    pub port: u16,
    /// When it ends at the latest, by the clock on the wall.
    pub until: SystemTime,
    now: watch::Receiver<Now>,
    task: Option<JoinHandle<()>>,
}

impl Back {
    pub fn now(&self) -> watch::Receiver<Now> {
        self.now.clone()
    }

    /// Closes it and waits until the port is free again.
    pub async fn stop(mut self) {
        if let Some(t) = self.task.take() {
            t.abort();
            let _ = t.await;
        }
    }
}

impl Drop for Back {
    fn drop(&mut self) {
        if let Some(t) = &self.task {
            t.abort();
        }
    }
}

/// Carries what comes to `listeners` ([`crate::listen`]) to the server, until its end by [`Life`].
pub fn start(
    rt: &Handle,
    listeners: Vec<TcpListener>,
    family: &Family,
    open: Arc<dyn Open>,
    words: Words,
    limits: Limits,
) -> std::io::Result<Back> {
    let _in = rt.enter();
    let port = listeners
        .first()
        .ok_or(std::io::ErrorKind::InvalidInput)?
        .local_addr()?
        .port();
    let listeners = (listeners.into_iter())
        .map(tokio::net::TcpListener::from_std)
        .collect::<Result<Vec<_>, _>>()?;
    let ends_used = matches!(family, Family::Redirect { .. });
    let wall = SystemTime::now();
    let life = Life::new(limits, ends_used, Instant::now(), wall);
    let (tx, now) = watch::channel(Now::default());
    let task = rt.spawn(async move {
        let end = run(&listeners, life, open, Arc::new(words), limits, &tx).await;
        // The port is free before anybody hears of it.
        drop(listeners);
        tx.send_modify(|n| n.ended = Some(end));
    });
    Ok(Back {
        port,
        until: wall + limits.most,
        now,
        task: Some(task),
    })
}

async fn run(
    listeners: &[tokio::net::TcpListener],
    mut life: Life,
    open: Arc<dyn Open>,
    words: Arc<Words>,
    limits: Limits,
    tx: &watch::Sender<Now>,
) -> End {
    let mut all = JoinSet::new();
    let busy = Arc::new(AtomicUsize::new(0));
    let mut ended = open.ended();
    loop {
        let on_its_way = busy.load(Ordering::Acquire) > 0;
        if let Some(end) = life.over(Instant::now(), SystemTime::now(), on_its_way) {
            return end;
        }
        tokio::select! {
            () = &mut ended => return End::Connection,
            Some(done) = all.join_next() => match done {
                Ok(Done::Carried) => life.carried(Instant::now()),
                Ok(Done::Refused(r)) => {
                    tx.send_modify(|n| n.refused = Some(r));
                    if let Some(end) = life.refused() {
                        return end;
                    }
                }
                Ok(Done::Nothing) | Err(_) => {}
            },
            () = tokio::time::sleep(life.wait(Instant::now(), on_its_way)) => {}
            got = accept(listeners) => match got {
                Ok(_) if all.len() >= limits.connections => {}
                // The computer may have slept since the last look at the clock.
                Ok(_) if life.over(Instant::now(), SystemTime::now(), true).is_some() => {}
                Ok(sock) => {
                    let (open, words, busy) = (open.clone(), words.clone(), busy.clone());
                    all.spawn(carry(sock, open, words, limits, busy));
                }
                // No room for more files and the like: a short rest instead of a loop.
                Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
            },
        }
    }
}

async fn accept(listeners: &[tokio::net::TcpListener]) -> std::io::Result<TcpStream> {
    let got = match listeners {
        [one] => one.accept().await,
        [one, two, ..] => tokio::select! { a = one.accept() => a, b = two.accept() => b },
        [] => std::future::pending().await,
    };
    got.map(|(sock, _)| sock)
}

#[derive(Debug, PartialEq, Eq)]
enum Done {
    /// The browser went away or said nothing.
    Nothing,
    /// Bytes went both ways.
    Carried,
    Refused(Refused),
}

/// Counts a request that is on its way, until it is dropped.
struct Busy(Arc<AtomicUsize>);

impl Busy {
    fn new(n: Arc<AtomicUsize>) -> Busy {
        n.fetch_add(1, Ordering::AcqRel);
        Busy(n)
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

async fn carry(
    mut sock: TcpStream,
    open: Arc<dyn Open>,
    words: Arc<Words>,
    limits: Limits,
    busy: Arc<AtomicUsize>,
) -> Done {
    let _ = sock.set_nodelay(true);
    let mut first = vec![0u8; 16 * 1024];
    let n = match tokio::time::timeout(limits.silent, sock.read(&mut first)).await {
        Ok(Ok(n)) if n > 0 => n,
        _ => return Done::Nothing,
    };
    let _busy = Busy::new(busy);
    let opened = tokio::time::timeout(limits.open, open.open()).await;
    let server = match opened.unwrap_or(Err(Refused::Nobody)) {
        Ok(s) => s,
        Err(r) => {
            say(&mut sock, &words, r).await;
            return Done::Refused(r);
        }
    };
    let (mut from_server, mut to_server) = tokio::io::split(server);
    let (mut from_browser, mut to_browser) = sock.split();
    // In a block, so that the browser's half is free again for a page of our own.
    let (any, browser_there) = {
        let up = async {
            if to_server.write_all(&first[..n]).await.is_ok() {
                let _ = tokio::io::copy(&mut from_browser, &mut to_server).await;
                let _ = to_server.shutdown().await;
            }
        };
        let down = async {
            let mut any = false;
            let mut buf = vec![0u8; 16 * 1024];
            while let Ok(n @ 1..) = from_server.read(&mut buf).await {
                any = true;
                if to_browser.write_all(&buf[..n]).await.is_err() {
                    break;
                }
            }
            any
        };
        tokio::pin!(up, down);
        let mut browser_there = true;
        let any = loop {
            tokio::select! {
                any = &mut down => break any,
                () = &mut up, if browser_there => browser_there = false,
            }
        };
        (any, browser_there)
    };
    if any {
        let _ = to_browser.shutdown().await;
        return Done::Carried;
    }
    if !browser_there {
        return Done::Nothing;
    }
    // ssh's own `-W` has no other way to say that nobody was there: it ends without a byte.
    say(&mut to_browser, &words, Refused::Nobody).await;
    Done::Refused(Refused::Nobody)
}

/// A page of MyXterm's own. Nothing of the request is in it.
async fn say(to: &mut (impl AsyncWrite + Unpin), words: &Words, why: Refused) {
    let text = match why {
        Refused::Nobody => &words.nobody,
        Refused::Forbidden => &words.forbidden,
    };
    let page = format!(
        "HTTP/1.1 502 Bad Gateway\r\nContent-Type: text/plain; charset=utf-8\r\nX-Content-Type-Options: nosniff\r\nCache-Control: no-store\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
        text.len()
    );
    let _ = to.write_all(page.as_bytes()).await;
    let _ = to.shutdown().await;
}

#[cfg(test)]
#[path = "relay_tests.rs"]
mod tests;
