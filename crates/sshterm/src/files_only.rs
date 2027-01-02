//! A connection for files only (SFTP-110): the same connect as a terminal tab's (host keys, sign-in, jump hosts, proxy,
//! one-time codes, all through the same broker), but no PTY, no shell, no remote command, no X11 and no port forwards.
//! Files opens its own `sftp` channel over the tab's [`EngineLink`] and runs no helper command beside it (checksums, `tar`,
//! folder questions); where the server has no SFTP it runs `scp`, for one file at a time. Files as root can't start here.
//!
//! The stream carries no bytes: it lasts as long as the connection, so the pane that holds it shows the sign-in, learns
//! how the connection ended and reconnects as a terminal's pane does. What is typed into it goes nowhere.

use crate::Target;
use crate::broker::UiBroker;
use crate::files::EngineLink;
use crate::shell::{EndOnDrop, connected_line, end_kind};
use myxterm_ssh::Connection;
use myxterm_ssh::timeline::Recorder;
use myxterm_terminal::end::{EndKind, ended};
use myxterm_terminal::{Size, Stream, StreamControl, StreamSpec};
use std::future::Future;
use std::io::{self, ErrorKind, Read};
use std::pin::Pin;
use std::sync::atomic::AtomicUsize;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::runtime::Handle;
use tokio::sync::watch;

/// Builds the stream of a files-only tab. `link` goes up once the connection is signed in and ends with it.
pub fn stream_spec_files(target: &Target, broker: Arc<UiBroker>, link: EngineLink) -> StreamSpec {
    let config = target.connect_config();
    let label = target.label();
    let target_label = target.hop_label();
    StreamSpec {
        connecting: Some(format!("Connecting to {label} (built-in SSH)…")),
        connect: Box::new(move || {
            let guard = EndOnDrop(Some(link.clone()));
            let rt = crate::runtime()?;
            let rec = Recorder::new();
            broker.timeline(&rec);
            let (b, r) = (broker.clone(), rec.clone());
            let conn = rt.block_on(async move {
                tokio::select! {
                    c = crate::shell::connect_asked(config, &target_label, b.clone(), r) => c.map_err(|e| {
                        b.failed(&e);
                        io::Error::other(e.to_string())
                    }),
                    () = b.pane_closed() => Err(io::Error::new(
                        ErrorKind::Interrupted,
                        "cancelled: the tab was closed",
                    )),
                }
            })?;
            let conn = Arc::new(conn);
            // Asked before `connected`, which ends the first use of a replaced key.
            let withheld = broker.withholds_acts(&conn);
            crate::seen_keys::record(conn.hops());
            broker.connected(&conn);
            let banner = connected_line(&conn);
            let over = Box::pin(conn.closed());
            link.set_up_counted(
                &conn,
                rt.handle().clone(),
                Arc::new(AtomicUsize::new(0)), // no shell rides on it
                withheld,
                None, // sudo would be a command
                rec,
                None,
            );
            let (close_tx, close) = watch::channel(false);
            let ctl = Arc::new(Ctl {
                conn: Mutex::new(Some(conn)),
                close: close_tx,
                read_timeout: Mutex::new(None),
                link,
            });
            guard.disarm();
            Ok(Stream {
                reader: Box::new(UntilClosed {
                    rt: rt.handle().clone(),
                    ctl: ctl.clone(),
                    close,
                    over,
                }),
                writer: Box::new(io::sink()),
                control: ctl,
                banner: Some(banner),
            })
        }),
    }
}

/// Holds the only strong reference to the connection: closing the tab drops it, which disconnects every hop.
struct Ctl {
    conn: Mutex<Option<Arc<Connection>>>,
    close: watch::Sender<bool>,
    read_timeout: Mutex<Option<Duration>>,
    link: EngineLink,
}

impl Drop for Ctl {
    fn drop(&mut self) {
        self.link.end("the connection for files ended");
    }
}

impl StreamControl for Ctl {
    fn resize(&self, _: Size) {}

    fn set_read_timeout(&self, timeout: Option<Duration>) {
        *self.read_timeout.lock().unwrap_or_else(|p| p.into_inner()) = timeout;
    }

    fn close(&self) {
        self.close.send_replace(true);
        self.link.end("the connection for files ended");
        let conn = self.conn.lock().unwrap_or_else(|p| p.into_inner()).take();
        drop(conn);
    }
}

/// Nothing to read, until the connection has ended or the tab is closed.
struct UntilClosed {
    rt: Handle,
    ctl: Arc<Ctl>,
    close: watch::Receiver<bool>,
    over: Pin<Box<dyn Future<Output = String> + Send>>,
}

impl Read for UntilClosed {
    fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
        if *self.close.borrow() {
            return Ok(0);
        }
        let timeout = *(self.ctl.read_timeout.lock()).unwrap_or_else(|p| p.into_inner());
        let (over, close) = (&mut self.over, &mut self.close);
        let reason = self.rt.block_on(async move {
            let sleep = async {
                match timeout {
                    Some(t) => tokio::time::sleep(t).await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                _ = close.wait_for(|c| *c) => Ok(None),
                r = over => Ok(Some(r)),
                () = sleep => Err(io::Error::from(ErrorKind::TimedOut)),
            }
        })?;
        let Some(reason) = reason else {
            return Ok(0);
        };
        self.over = Box::pin(std::future::ready(reason.clone()));
        let conn = (self.ctl.conn.lock().unwrap_or_else(|p| p.into_inner())).take();
        let kind = conn.map_or(EndKind::Unknown, |c| end_kind(&c));
        self.ctl.link.end("the connection for files ended");
        Err(ended(
            kind,
            match kind {
                EndKind::Lost => format!("connection lost: {reason}"),
                _ => reason,
            },
        ))
    }
}
