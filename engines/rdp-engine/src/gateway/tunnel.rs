//! The open WebSocket as a line to the computer: MS-TSGU packets in binary frames, the data packets' contents as one
//! `AsyncRead + AsyncWrite`.
//!
//! No timer and no task of its own: everything happens while the session reads or writes. Memory is one buffer each way, a
//! packet that isn't data is collected up to [`packet::MAX_PACKET`], and whatever a gateway asks for (pongs, answers to
//! keep-alives) waits in one slot each, the newest instead of the one before.

use super::packet::{self, HEADER, kind};
use super::ws;
use std::io;
use std::pin::Pin;
use std::task::{Context, Poll, ready};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

/// One read from the gateway's TLS (a TLS record is at most this).
const INBUF: usize = 16 << 10;
/// Data bytes in one packet: small enough that a key press isn't behind much.
const MAX_DATA: usize = 16 << 10;

/// Why the line ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ended {
    /// The computer closed its connection, or the gateway ended the channel as usual.
    Normal,
    /// The connection to the gateway is gone.
    Lost(String),
    /// The gateway closed the channel with this code.
    Closed(u32),
    /// The gateway broke the protocol.
    Broken(&'static str),
}

impl Ended {
    fn error(&self) -> io::Error {
        match self {
            // As a direct connection says it.
            Ended::Normal => io::ErrorKind::UnexpectedEof.into(),
            Ended::Lost(m) => io::Error::other(format!("the connection to the gateway broke: {m}")),
            Ended::Closed(code) => io::Error::other(super::closed_text(*code)),
            Ended::Broken(m) => {
                io::Error::other(format!("the gateway sent something invalid: {m}"))
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Channel {
    /// Not open: data from the gateway breaks the protocol.
    None,
    Open,
    /// Being closed for the next one: data still on its way is dropped.
    Closing,
}

/// Where in the stream of packets the reader is.
enum Place {
    /// The first [`HEADER`] bytes (`.0` of them are here).
    Header(usize),
    /// A data packet's two length bytes; the packet's bytes after its header.
    DataLen(usize, usize),
    /// Data bytes, then what the packet has beyond them.
    Data(usize, usize),
    /// Another packet: its type, and the bytes still missing in `body`.
    Body(u16, usize),
}

pub struct Tunnel<S> {
    io: S,
    /// Received, not yet taken: `[at..end]`, of which `payload` bytes are known to be WebSocket payload.
    inbuf: Box<[u8]>,
    at: usize,
    end: usize,
    payload: usize,
    frames: ws::Decoder,
    place: Place,
    head: [u8; HEADER],
    body: Vec<u8>,
    channel: Channel,
    /// Whole frames to be written, `[sent..]` of them left.
    out: Vec<u8>,
    sent: usize,
    /// Written to TLS, perhaps not flushed.
    unflushed: bool,
    pong: Option<([u8; ws::MAX_CONTROL], usize)>,
    /// The gateway sent a keep-alive that isn't answered yet.
    keepalive: bool,
    ended: Option<Ended>,
}

impl<S: AsyncRead + AsyncWrite + Unpin> Tunnel<S> {
    /// `rest`: what was read behind the HTTP answer. `None` when it is more than one read can be.
    pub fn new(io: S, rest: &[u8]) -> Option<Tunnel<S>> {
        let mut inbuf = vec![0; INBUF].into_boxed_slice();
        inbuf.get_mut(..rest.len())?.copy_from_slice(rest);
        Some(Tunnel {
            io,
            inbuf,
            at: 0,
            end: rest.len(),
            payload: 0,
            frames: ws::Decoder::default(),
            place: Place::Header(0),
            head: [0; HEADER],
            body: Vec::new(),
            channel: Channel::None,
            out: Vec::new(),
            sent: 0,
            unflushed: false,
            pong: None,
            keepalive: false,
            ended: None,
        })
    }

    pub fn get_ref(&self) -> &S {
        &self.io
    }

    pub fn ended(&self) -> Option<&Ended> {
        self.ended.as_ref()
    }

    /// The channel is open from now on: data may come.
    pub fn open(&mut self) {
        self.channel = Channel::Open;
    }

    /// Sends one packet of the setup.
    pub async fn send(&mut self, packet: &[u8]) -> Result<(), Ended> {
        self.queue(&[packet])?;
        std::future::poll_fn(|cx| self.poll_drain(cx)).await
    }

    /// The body of the next packet, which has to be of `kind`.
    pub async fn receive(&mut self, kind: u16) -> Result<&[u8], Ended> {
        let got = std::future::poll_fn(|cx| self.poll_packet(cx, None)).await?;
        match got {
            Some(k) if k == kind => Ok(&self.body),
            _ => Err(self.end(Ended::Broken("another packet than the answer that is due"))),
        }
    }

    /// Closes the channel, for a new one in the same tunnel (a handover: the computer is the same). What the old one still
    /// had is dropped.
    pub async fn close_channel(&mut self) -> Result<(), Ended> {
        self.channel = Channel::Closing;
        // The computer hands over by ending its connection, so the gateway may have closed the channel first.
        if self.ended == Some(Ended::Normal) {
            self.ended = None;
        } else {
            self.send(&packet::close(kind::CLOSE_CHANNEL, 0)).await?;
            let got = std::future::poll_fn(|cx| self.poll_packet(cx, None)).await?;
            if !matches!(
                got,
                Some(kind::CLOSE_CHANNEL_RESPONSE | kind::CLOSE_CHANNEL)
            ) {
                return Err(self.end(Ended::Broken("no answer to the end of the channel")));
            }
        }
        self.channel = Channel::None;
        Ok(())
    }

    fn end(&mut self, why: Ended) -> Ended {
        self.ended.get_or_insert(why).clone()
    }

    fn lost(&mut self, e: &io::Error) -> Ended {
        let why = if e.kind() == io::ErrorKind::UnexpectedEof {
            "it closed the connection".to_string()
        } else {
            e.to_string()
        };
        self.end(Ended::Lost(why))
    }

    /// Frames one packet into `out`.
    fn queue(&mut self, parts: &[&[u8]]) -> Result<(), Ended> {
        let key = self.key()?;
        ws::binary(&mut self.out, parts, key);
        Ok(())
    }

    fn key(&mut self) -> Result<[u8; 4], Ended> {
        let mut key = [0; 4];
        aws_lc_rs::rand::fill(&mut key).map_err(|_| {
            self.end(Ended::Lost(
                "the system's random number generator failed".into(),
            ))
        })?;
        Ok(key)
    }

    /// Writes what waits, answers the gateway's own questions behind it, and flushes. Whole frames only are ever added, so
    /// they can't end up inside each other.
    fn poll_drain(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Ended>> {
        loop {
            while self.sent < self.out.len() {
                match ready!(Pin::new(&mut self.io).poll_write(cx, &self.out[self.sent..])) {
                    Ok(0) => {
                        return Poll::Ready(Err(self.end(Ended::Lost("it takes no more".into()))));
                    }
                    Ok(n) => {
                        self.sent += n;
                        self.unflushed = true;
                    }
                    Err(e) => return Poll::Ready(Err(self.lost(&e))),
                }
            }
            self.out.clear();
            self.sent = 0;
            if std::mem::take(&mut self.keepalive) {
                self.queue(&[&packet::keepalive()])?;
            } else if let Some((body, n)) = self.pong.take() {
                let key = self.key()?;
                ws::pong(&mut self.out, &body[..n], key);
            } else {
                break;
            }
        }
        if self.unflushed {
            ready!(Pin::new(&mut self.io).poll_flush(cx)).map_err(|e| self.lost(&e))?;
            self.unflushed = false;
        }
        Poll::Ready(Ok(()))
    }

    /// Reads on until there is data for `to` (`None` is returned) or a packet that belongs to the setup (its type; the body
    /// is in `self.body`). Without `to`, data is dropped (a channel being closed) or refused.
    fn poll_packet(
        &mut self,
        cx: &mut Context<'_>,
        mut to: Option<&mut ReadBuf<'_>>,
    ) -> Poll<Result<Option<u16>, Ended>> {
        loop {
            if let Some(why) = &self.ended {
                return Poll::Ready(Err(why.clone()));
            }
            if self.payload > 0 {
                let had = to.as_ref().map_or(0, |b| b.filled().len());
                let done = self
                    .take_payload(to.as_deref_mut())
                    .map_err(|m| self.end(Ended::Broken(m)))?;
                if let Some(kind) = done
                    && let Some(kind) = self.packet(kind)?
                {
                    return Poll::Ready(Ok(Some(kind)));
                }
                if to.as_ref().is_some_and(|b| b.filled().len() > had) {
                    return Poll::Ready(Ok(None));
                }
                continue;
            }
            // Answers wait for nothing but room; a full line doesn't stop reading.
            if self.sent < self.out.len() || self.unflushed || self.keepalive || self.pong.is_some()
            {
                let _ = self.poll_drain(cx)?;
            }
            let (n, item) = self
                .frames
                .next(&self.inbuf[self.at..self.end])
                .map_err(|e| self.end(Ended::Broken(e.0)))?;
            self.at += n;
            match item {
                ws::Item::Data(n) => {
                    self.at -= n;
                    self.payload = n;
                }
                ws::Item::Ping(body, n) => self.pong = Some((body, n)),
                ws::Item::Close(code) => {
                    // The answer to a close is a close; whether it still arrives doesn't matter.
                    if let Ok(key) = self.key() {
                        ws::close(&mut self.out, key);
                        let _ = self.poll_drain(cx);
                    }
                    let why = match code {
                        Some(c) => format!("it closed the WebSocket ({c})"),
                        None => "it closed the WebSocket".into(),
                    };
                    return Poll::Ready(Err(self.end(Ended::Lost(why))));
                }
                ws::Item::More => {
                    // Everything was taken: the buffer is free.
                    let mut buf = ReadBuf::new(&mut self.inbuf);
                    let r = ready!(Pin::new(&mut self.io).poll_read(cx, &mut buf));
                    let n = buf.filled().len();
                    if let Err(e) = r {
                        return Poll::Ready(Err(self.lost(&e)));
                    }
                    if n == 0 {
                        return Poll::Ready(Err(self.lost(&io::ErrorKind::UnexpectedEof.into())));
                    }
                    (self.at, self.end) = (0, n);
                }
            }
        }
    }

    /// Takes payload up to the end of a packet, of the data for `to`, or of what is here. A finished packet that isn't data:
    /// its type.
    fn take_payload(&mut self, to: Option<&mut ReadBuf<'_>>) -> Result<Option<u16>, &'static str> {
        let mut to = to;
        while self.payload > 0 {
            let input = &self.inbuf[self.at..self.at + self.payload];
            let taken;
            let mut done = None;
            match &mut self.place {
                Place::Header(have) => {
                    taken = (HEADER - *have).min(input.len());
                    self.head[*have..*have + taken].copy_from_slice(&input[..taken]);
                    *have += taken;
                    if *have == HEADER {
                        let (kind, len) = packet::header(&self.head).map_err(|b| b.0)?;
                        let left = len - HEADER;
                        if kind == kind::DATA {
                            if self.channel == Channel::None {
                                return Err("data without a channel");
                            }
                            if left < 2 {
                                return Err("a data packet without its length");
                            }
                            self.place = Place::DataLen(0, left);
                        } else {
                            self.body.clear();
                            if left == 0 {
                                self.place = Place::Header(0);
                                done = Some(kind);
                            } else {
                                self.place = Place::Body(kind, left);
                            }
                        }
                    }
                }
                Place::DataLen(have, left) => {
                    taken = 1;
                    // The header isn't needed any more: its first bytes hold the length.
                    self.head[*have] = input[0];
                    *have += 1;
                    if *have == 2 {
                        let n = usize::from(u16::from_le_bytes([self.head[0], self.head[1]]));
                        let beyond = (*left - 2)
                            .checked_sub(n)
                            .ok_or("a data packet is shorter than its data")?;
                        self.place = data_place(n, beyond);
                    }
                }
                Place::Data(0, beyond) => {
                    taken = (*beyond).min(input.len());
                    let left = *beyond - taken;
                    self.place = data_place(0, left);
                }
                Place::Data(n, beyond) => {
                    let (n, beyond) = (*n, *beyond);
                    taken = match (&mut to, self.channel) {
                        (_, Channel::Closing) => n.min(input.len()),
                        (Some(to), Channel::Open) => {
                            let m = n.min(input.len()).min(to.remaining());
                            to.put_slice(&input[..m]);
                            m
                        }
                        _ => return Err("data while something else is due"),
                    };
                    self.place = data_place(n - taken, beyond);
                    if self.channel == Channel::Open {
                        // One piece per call: the reader's buffer may be full.
                        self.at += taken;
                        self.payload -= taken;
                        return Ok(None);
                    }
                }
                Place::Body(kind, left) => {
                    taken = (*left).min(input.len());
                    self.body.extend_from_slice(&input[..taken]);
                    *left -= taken;
                    if *left == 0 {
                        done = Some(*kind);
                        self.place = Place::Header(0);
                    }
                }
            }
            self.at += taken;
            self.payload -= taken;
            if done.is_some() {
                return Ok(done);
            }
        }
        Ok(None)
    }

    /// A finished packet that isn't data: handled here, or given back when it belongs to the setup.
    fn packet(&mut self, kind: u16) -> Result<Option<u16>, Ended> {
        match kind {
            kind::KEEPALIVE => self.keepalive = true,
            kind::CLOSE_CHANNEL if self.channel != Channel::None => {
                let status =
                    packet::close_status(&self.body).map_err(|b| self.end(Ended::Broken(b.0)))?;
                self.queue(&[&packet::close(kind::CLOSE_CHANNEL_RESPONSE, status)])?;
                if self.channel == Channel::Closing {
                    return Ok(Some(kind));
                }
                return Err(self.end(if super::ends_normally(status) {
                    Ended::Normal
                } else {
                    Ended::Closed(status)
                }));
            }
            kind::CLOSE_CHANNEL if self.body.len() >= 4 => {
                // During the setup the gateway may say why it stops instead of answering.
                let status =
                    packet::close_status(&self.body).map_err(|b| self.end(Ended::Broken(b.0)))?;
                return Err(self.end(Ended::Closed(status)));
            }
            // The second answer when both sides closed the channel at the same time.
            kind::CLOSE_CHANNEL_RESPONSE if self.channel != Channel::Closing => {}
            kind::HANDSHAKE_RESPONSE
            | kind::TUNNEL_RESPONSE
            | kind::TUNNEL_AUTH_RESPONSE
            | kind::CHANNEL_RESPONSE
            | kind::CLOSE_CHANNEL_RESPONSE => {
                if self.channel == Channel::Open {
                    return Err(self.end(Ended::Broken("an answer to nothing")));
                }
                return Ok(Some(kind));
            }
            // Service messages, requests to sign in again: neither was offered. Other types are unknown. Both have a length,
            // so they can be left out.
            _ => {}
        }
        Ok(None)
    }
}

fn data_place(n: usize, beyond: usize) -> Place {
    if n == 0 && beyond == 0 {
        Place::Header(0)
    } else {
        Place::Data(n, beyond)
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin> AsyncRead for Tunnel<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if buf.remaining() == 0 {
            return Poll::Ready(Ok(()));
        }
        match ready!(self.poll_packet(cx, Some(buf))) {
            Ok(None) => Poll::Ready(Ok(())),
            // After a shutdown: the channel is closed, there is no more.
            Ok(Some(_)) if self.channel == Channel::Closing => Poll::Ready(Ok(())),
            Ok(Some(_)) => {
                Poll::Ready(Err(self.end(Ended::Broken("an answer to nothing")).error()))
            }
            // The end of the stream, as when the computer closes a direct connection.
            Err(Ended::Normal) => {
                let _ = self.poll_drain(cx);
                Poll::Ready(Ok(()))
            }
            Err(why) => {
                let _ = self.poll_drain(cx);
                Poll::Ready(Err(why.error()))
            }
        }
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin> AsyncWrite for Tunnel<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        if let Some(why) = &self.ended {
            return Poll::Ready(Err(match why {
                Ended::Normal => io::ErrorKind::BrokenPipe.into(),
                why => why.error(),
            }));
        }
        if data.is_empty() {
            return Poll::Ready(Ok(0));
        }
        // One packet at a time: what the line doesn't take yet stays with the caller.
        ready!(self.poll_drain(cx)).map_err(|e| e.error())?;
        let data = &data[..data.len().min(MAX_DATA)];
        self.queue(&[&packet::data_head(data.len() as u16), data])
            .map_err(|e| e.error())?;
        // The packet is taken now; what isn't written yet is before the next one, and before a flush is done.
        if let Poll::Ready(Err(e)) = self.poll_drain(cx) {
            return Poll::Ready(Err(e.error()));
        }
        Poll::Ready(Ok(data.len()))
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.poll_drain(cx).map_err(|e| e.error())
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if self.channel == Channel::Open && self.ended.is_none() {
            self.channel = Channel::Closing;
            self.queue(&[&packet::close(kind::CLOSE_CHANNEL, 0)])
                .map_err(|e| e.error())?;
        }
        ready!(self.poll_drain(cx)).map_err(|e| e.error())?;
        Pin::new(&mut self.io).poll_shutdown(cx)
    }
}
