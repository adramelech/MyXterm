//! The shell over SSH: off unless the server was given a [`Shell`]. How one is started is not known here.

use myxterm_net_servers::shell::{Input, NoShell, Output, Over, Shells, Size, carry, farewell};
use myxterm_net_servers::{Hub, Kind, Refusal};
use russh::server::Msg;
use russh::{Channel, ChannelMsg, ChannelReadHalf, ChannelWriteHalf};
use std::io::{self, ErrorKind};
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio::time::timeout;

pub const WANTS_A_TERMINAL: &str = "The shell here needs a terminal. Ask for one: ssh -t";

/// Whoever signs in controls this computer, if the server has one of these.
#[derive(Clone)]
pub struct Shell {
    pub shells: Arc<dyn Shells>,
    /// Without a key for so long, a shell ends.
    pub idle: Duration,
}

/// The terminal that a client asked for.
#[derive(Clone, Copy)]
pub(crate) struct Pty {
    pub term: &'static str,
    pub size: Size,
}

struct Keys(ChannelReadHalf);

impl Input for Keys {
    async fn next(&mut self, keys: &mut Vec<u8>) -> io::Result<Option<Size>> {
        match self.0.wait().await {
            Some(ChannelMsg::Data { data }) => keys.extend_from_slice(&data),
            Some(ChannelMsg::WindowChange {
                col_width,
                row_height,
                ..
            }) => return Ok(Some(Size::of(col_width, row_height))),
            Some(ChannelMsg::Close) | None => return Err(ErrorKind::UnexpectedEof.into()),
            // Also the end of its keys: it may wait for the last words.
            Some(_) => {}
        }
        Ok(None)
    }
}

struct Screen<'a>(&'a ChannelWriteHalf<Msg>);

impl Output for Screen<'_> {
    async fn show(&mut self, text: &[u8]) -> io::Result<()> {
        let sent = self.0.data_bytes(text.to_vec()).await;
        sent.map_err(io::Error::other)
    }
}

/// One shell for `ip`, on the channel that asked for it. The channel and the shell end with this function.
pub(crate) async fn serve(
    c: Channel<Msg>,
    shell: &Shell,
    pty: Pty,
    hub: &Arc<Hub>,
    ip: IpAddr,
    patience: Duration,
) {
    let (from, to) = c.split();
    let (code, last) = match shell.shells.start(ip, pty.term, pty.size) {
        Err(no) => {
            if let NoShell::Failed(_) = no {
                hub.refused(Kind::Ssh, ip, "", false, Refusal::NoShell);
            }
            (1, Some(no.to_string()))
        }
        Ok(s) => match carry(s, &mut Keys(from), &mut Screen(&to), shell.idle).await {
            Over::Exit(code) => (code, None),
            Over::Idle => (1, Some(farewell(shell.idle))),
            Over::Gone => return,
        },
    };
    let bye = async {
        if let Some(text) = last {
            let _ = to.extended_data_bytes(1, text + "\r\n").await;
        }
        let _ = to.exit_status(code).await;
        let _ = to.eof().await;
        let _ = to.close().await;
    };
    let _ = timeout(patience, bye).await;
}
