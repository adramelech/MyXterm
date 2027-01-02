//! Streams for a sign-in in the browser that a command on the server waits for (SSH-113), on the connection a tab has.
//! Neither way ever signs in: without that connection there is no stream. A reconnect ends it, as the command that
//! waited belongs to the old connection.

use crate::files::EngineLink;
use myxterm_sign_in_back::{Coming, Open, Refused, Stream};
use myxterm_ssh::Error;

/// A tab of the built-in engine.
pub struct OnTab {
    pub link: EngineLink,
    /// As the link in the terminal has it, without brackets.
    pub host: String,
    pub port: u16,
}

impl Open for OnTab {
    fn open(&self) -> Coming<Result<Box<dyn Stream>, Refused>> {
        // Held for this one stream only.
        let conn = self.link.shared().map(|s| s.conn);
        let (host, port) = (self.host.clone(), self.port);
        Box::pin(async move {
            let conn = conn.ok_or(Refused::Nobody)?;
            match conn.open_direct(&host, port).await {
                Ok(s) => Ok(Box::new(s) as Box<dyn Stream>),
                Err(e) => Err(why(&e)),
            }
        })
    }

    fn ended(&self) -> Coming<()> {
        Box::pin(self.link.ended())
    }
}

fn why(e: &Error) -> Refused {
    match e {
        // The name of the reason as RFC 4254 and russh have it.
        Error::ChannelOpen(r) if r.contains("AdministrativelyProhibited") => Refused::Forbidden,
        _ => Refused::Nobody,
    }
}

#[cfg(unix)]
pub use system::{ThroughMaster, arguments};

#[cfg(unix)]
mod system {
    use super::*;
    use crate::system::{OpenSsh, Probe as _};
    use myxterm_spawn_lock::SpawnAlone as _;
    use std::os::unix::net::UnixStream as Pair;
    use std::pin::Pin;
    use std::process::{Child, Command, Stdio};
    use std::task::{Context, Poll};
    use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
    use tokio::net::UnixStream;

    /// Stand before every option of the session, as `ssh` takes the first one: when the master goes away between the
    /// check and the stream, this `ssh` has nothing that it could sign in with, and asks nobody.
    const NEVER_ANEW: [&str; 9] = [
        "ControlMaster=no",
        "BatchMode=yes",
        "StrictHostKeyChecking=yes",
        "PermitLocalCommand=no",
        "PubkeyAuthentication=no",
        "PasswordAuthentication=no",
        "KbdInteractiveAuthentication=no",
        "GSSAPIAuthentication=no",
        "HostbasedAuthentication=no",
    ];

    /// A tab of the system's `ssh` whose connection is a master that others can use. The tab ends it with itself:
    /// nothing here sees that the connection is gone before the next stream.
    pub struct ThroughMaster {
        /// Program, options and destination of the tab.
        pub ssh: OpenSsh,
        pub host: String,
        pub port: u16,
    }

    impl ThroughMaster {
        /// Whether the tab's connection is there for others. Starts `ssh -O check`, which asks nobody.
        pub fn there(&self) -> bool {
            self.ssh.master().is_some()
        }
    }

    impl Open for ThroughMaster {
        fn open(&self) -> Coming<Result<Box<dyn Stream>, Refused>> {
            let (ssh, to) = (self.ssh.clone(), place(&self.host, self.port));
            Box::pin(async move {
                let made = tokio::task::spawn_blocking(move || start(&ssh, &to)).await;
                let (ours, child) = made.ok().flatten().ok_or(Refused::Nobody)?;
                let sock = UnixStream::from_std(ours).map_err(|_| Refused::Nobody)?;
                Ok(Box::new(Carried {
                    sock,
                    _child: child,
                }) as Box<dyn Stream>)
            })
        }

        fn ended(&self) -> Coming<()> {
            Box::pin(std::future::pending())
        }
    }

    fn place(host: &str, port: u16) -> String {
        if host.contains(':') {
            format!("[{host}]:{port}")
        } else {
            format!("{host}:{port}")
        }
    }

    /// What `ssh` is started with for a stream to `to` (`host:port`).
    pub fn arguments(ssh: &OpenSsh, to: &str) -> Vec<String> {
        let mut args = Vec::new();
        for o in NEVER_ANEW {
            args.extend(["-o".to_string(), o.to_string()]);
        }
        args.extend(ssh.options.iter().cloned());
        args.extend(["-W", to, "--", &ssh.destination].map(str::to_string));
        args
    }

    fn start(ssh: &OpenSsh, to: &str) -> Option<(Pair, Ended)> {
        ssh.master()?;
        let (ours, theirs) = Pair::pair().ok()?;
        ours.set_nonblocking(true).ok()?;
        let input = Stdio::from(std::os::fd::OwnedFd::from(theirs.try_clone().ok()?));
        let mut cmd = Command::new(&ssh.program);
        cmd.args(arguments(ssh, to))
            .stdin(input)
            .stdout(Stdio::from(std::os::fd::OwnedFd::from(theirs)))
            .stderr(Stdio::null());
        // `cmd` goes with this function, and our copies of the other side with it: then its end is seen here.
        let child = cmd.spawn_alone().ok()?;
        Some((ours, Ended(child)))
    }

    /// The `ssh` ends with its stream.
    struct Ended(Child);

    impl Drop for Ended {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    struct Carried {
        sock: UnixStream,
        _child: Ended,
    }

    impl AsyncRead for Carried {
        fn poll_read(
            mut self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buf: &mut ReadBuf<'_>,
        ) -> Poll<std::io::Result<()>> {
            Pin::new(&mut self.sock).poll_read(cx, buf)
        }
    }

    impl AsyncWrite for Carried {
        fn poll_write(
            mut self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buf: &[u8],
        ) -> Poll<std::io::Result<usize>> {
            Pin::new(&mut self.sock).poll_write(cx, buf)
        }

        fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
            Pin::new(&mut self.sock).poll_flush(cx)
        }

        fn poll_shutdown(
            mut self: Pin<&mut Self>,
            cx: &mut Context<'_>,
        ) -> Poll<std::io::Result<()>> {
            Pin::new(&mut self.sock).poll_shutdown(cx)
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn nothing_to_sign_in_with_stands_before_the_sessions_own_options() {
            let ssh = OpenSsh {
                program: "ssh".into(),
                options: vec!["-o".into(), "ControlMaster=auto".into(), "-i".into()],
                destination: "web-1".into(),
            };
            let args = arguments(&ssh, &place("::1", 8400));
            let own = args.iter().position(|a| a == "ControlMaster=auto");
            for o in NEVER_ANEW {
                assert!(args.iter().position(|a| a == o) < own, "{o}");
            }
            assert_eq!(args[args.len() - 4..], ["-W", "[::1]:8400", "--", "web-1"]);
            assert_eq!(place("localhost", 1), "localhost:1");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_server_that_forbids_it_is_told_from_one_where_nobody_listens() {
        let e = |t: &str| Error::ChannelOpen(t.into());
        assert_eq!(why(&e("AdministrativelyProhibited")), Refused::Forbidden);
        assert_eq!(why(&e("ConnectFailed")), Refused::Nobody);
        assert_eq!(why(&Error::Closed), Refused::Nobody);
    }

    /// The tab has ended: no stream, and no new connection.
    #[tokio::test]
    async fn without_the_tabs_connection_there_is_no_stream() {
        let t = OnTab {
            link: EngineLink::default(),
            host: "localhost".into(),
            port: 8400,
        };
        assert_eq!(t.open().await.err(), Some(Refused::Nobody));
    }
}
