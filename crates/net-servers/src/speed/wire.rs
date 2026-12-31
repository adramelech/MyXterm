//! What goes over the control connection, and the head of a UDP packet.

use super::{Sum, Why};
use serde_json::{Value, json};
use std::io;
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _};

/// 36 signs and a zero.
pub const COOKIE: usize = 37;
pub type Cookie = [u8; COOKIE];

/// The states, one byte each.
pub const START: u8 = 1;
pub const RUNNING: u8 = 2;
pub const END: u8 = 4;
pub const PARAMS: u8 = 9;
pub const STREAMS: u8 = 10;
pub const SERVER_GOES: u8 = 11;
pub const RESULTS: u8 = 13;
pub const SHOW: u8 = 14;
pub const DONE: u8 = 16;
/// -1 and -2.
pub const BUSY: u8 = 0xff;
pub const ERROR: u8 = 0xfe;

pub const MAX_STREAMS: u32 = 16;
/// Seconds.
pub const MAX_TIME: u32 = 3600;
pub const MAX_LEN: u32 = 1 << 20;
const TCP_LEN: u32 = 128 << 10;
/// It fits through a VPN, too.
pub const UDP_LEN: u32 = 1400;
const UDP_LENGTHS: std::ops::RangeInclusive<u32> = 16..=65_507;
const MAX_JSON: usize = 64 << 10;

/// What a test is to be.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Plan {
    pub udp: bool,
    /// The server sends.
    pub reverse: bool,
    pub streams: u32,
    /// Seconds.
    pub time: u32,
    /// Seconds at the start that don't count.
    pub omit: u32,
    /// Bytes in a block or packet.
    pub len: u32,
    /// Bits in a second for each stream; 0: as fast as it goes.
    pub rate: u64,
    /// For the system's buffers; 0: its own choice.
    pub window: u32,
}

impl Plan {
    pub fn tcp() -> Plan {
        Plan {
            udp: false,
            reverse: false,
            streams: 1,
            time: 10,
            omit: 0,
            len: TCP_LEN,
            rate: 0,
            window: 0,
        }
    }

    pub fn to_json(self) -> Value {
        let mut v = json!({
            if self.udp { "udp" } else { "tcp" }: true,
            "omit": self.omit,
            "time": self.time,
            "num": 0,
            "blockcount": 0,
            "parallel": self.streams,
            "len": self.len,
            "pacing_timer": 1000,
            "client_version": "3.17",
        });
        if self.reverse {
            v["reverse"] = true.into();
        }
        if self.rate > 0 {
            v["bandwidth"] = self.rate.into();
        }
        if self.udp {
            v["udp_counters_64bit"] = 1.into();
        }
        v
    }

    /// What a client wants, and whether its packets have the long counter. `longest`: seconds, the start included.
    /// What isn't here is refused, not ignored; hints for the network's own settings are only hints.
    pub fn from_json(v: &Value, longest: u32) -> Result<(Plan, bool), Why> {
        let yes = |k: &str| match &v[k] {
            Value::Bool(b) => *b,
            Value::Number(n) => n.as_f64() != Some(0.0),
            _ => false,
        };
        let n = |k: &str| number(&v[k]);
        if !v.is_object() {
            return Err(Why::Protocol);
        }
        let udp = yes("udp");
        if yes("sctp") || yes("bidirectional") || udp == yes("tcp") {
            return Err(Why::NotHere);
        }
        let small = |k, else_: u32| match n(k) {
            Some(0) | None => else_,
            Some(n) => u32::try_from(n).unwrap_or(u32::MAX),
        };
        let streams = small("parallel", 1);
        if streams > MAX_STREAMS {
            return Err(Why::TooManyStreams);
        }
        let len = small("len", if udp { UDP_LEN } else { TCP_LEN });
        if !(if udp { UDP_LENGTHS } else { 1..=MAX_LEN }).contains(&len) {
            return Err(Why::BlockSize);
        }
        let omit = small("omit", 0);
        // No time: so many bytes or blocks, and the client says when.
        let time = match small("time", 0) {
            0 => longest.saturating_sub(omit),
            t => t,
        };
        if time == 0 || time.checked_add(omit).is_none_or(|t| t > longest) {
            return Err(Why::TooLong(longest));
        }
        let plan = Plan {
            udp,
            reverse: yes("reverse"),
            streams,
            time,
            omit,
            len,
            rate: n("bandwidth").unwrap_or(0),
            window: small("window", 0),
        };
        Ok((plan, yes("udp_counters_64bit")))
    }
}

/// iperf3 writes large numbers as "1.25e+10". Nothing negative and nothing beyond what a double holds exactly.
fn number(v: &Value) -> Option<u64> {
    let n = v.as_f64()?;
    (n >= 0.0 && n <= (1u64 << 53) as f64).then_some(n as u64)
}

/// The numbers that iperf3's streams have: 1, 3, 4, 5 and so on.
fn id(n: usize) -> usize {
    if n == 0 { 1 } else { n + 2 }
}

/// `streams`: one for each stream.
pub fn results(streams: &[Sum], sends: bool) -> Value {
    let one = |(i, s): (usize, &Sum)| {
        json!({
            "id": id(i),
            "bytes": s.bytes,
            // Not known: the system isn't asked.
            "retransmits": if sends { 0 } else { -1 },
            "jitter": s.jitter_ms / 1000.0,
            "errors": s.lost,
            "omitted_errors": 0,
            "packets": s.packets,
            "omitted_packets": 0,
            "start_time": 0,
            "end_time": s.seconds,
        })
    };
    json!({
        "cpu_util_total": 0.0,
        "cpu_util_user": 0.0,
        "cpu_util_system": 0.0,
        "sender_has_retransmits": if sends { 0 } else { -1 },
        "streams": streams.iter().enumerate().map(one).collect::<Vec<_>>(),
    })
}

/// The far side's numbers, all streams together. They are shown to a person, so what can't be is no result.
pub fn sum(v: &Value, plan: &Plan) -> Option<Sum> {
    let streams = v["streams"].as_array()?;
    if streams.is_empty() || streams.len() > MAX_STREAMS as usize {
        return None;
    }
    let mut all = Sum::default();
    for s in streams {
        // Packets that came late can make its count of lost ones negative.
        let or_none = |k: &str| match s[k].as_f64() {
            Some(n) if n < 0.0 => Some(0),
            _ => number(&s[k]),
        };
        all.bytes = all.bytes.checked_add(number(&s["bytes"])?)?;
        all.packets = all.packets.checked_add(or_none("packets").unwrap_or(0))?;
        all.lost = all.lost.checked_add(or_none("errors").unwrap_or(0))?;
        let ms = s["jitter"].as_f64().unwrap_or(0.0) * 1000.0;
        all.jitter_ms = all.jitter_ms.max(if ms.is_finite() { ms } else { 0.0 });
        let end = s["end_time"].as_f64().unwrap_or(0.0);
        all.seconds = all.seconds.max(end);
    }
    let most = f64::from(plan.time) * 2.0 + 60.0;
    if !(all.seconds > 0.0 && all.seconds <= most) {
        all.seconds = f64::from(plan.time);
    }
    all.lost = all.lost.min(all.packets);
    Some(all)
}

pub async fn put(s: &mut (impl AsyncWrite + Unpin), state: u8) -> io::Result<()> {
    s.write_all(&[state]).await
}

/// What iperf3 shows its user, by its own numbers.
pub async fn put_error(s: &mut (impl AsyncWrite + Unpin), why: &Why) -> io::Result<()> {
    let n: i32 = match why {
        Why::TooLong(_) => 5,
        Why::TooManyStreams => 6,
        Why::BlockSize => 7,
        // "an option you are trying to set is not implemented yet"
        _ => 13,
    };
    let mut all = vec![ERROR];
    all.extend(n.to_be_bytes());
    all.extend(0i32.to_be_bytes());
    s.write_all(&all).await
}

pub async fn put_json(s: &mut (impl AsyncWrite + Unpin), v: &Value) -> io::Result<()> {
    let text = v.to_string();
    let len = u32::try_from(text.len()).map_err(io::Error::other)?;
    let mut all = len.to_be_bytes().to_vec();
    all.extend(text.as_bytes());
    s.write_all(&all).await
}

pub async fn get_json(s: &mut (impl AsyncRead + Unpin)) -> io::Result<Value> {
    let len = s.read_u32().await? as usize;
    if len > MAX_JSON {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut text = vec![0; len];
    s.read_exact(&mut text).await?;
    Ok(serde_json::from_slice(&text)?)
}

/// The answer to a client's first packet on a stream. iperf3 writes its two numbers as they lie in its memory, so the
/// answer goes back in the order of bytes that the client has.
pub fn hello_back(p: &[u8]) -> Option<[u8; 4]> {
    const ASK: u32 = 0x3637_3839;
    const ANSWER: u32 = 0x3938_3736;
    // Before iperf 3.13 or so.
    const OLD_ASK: u32 = 123_456_789;
    const OLD_ANSWER: u32 = 987_654_321;
    let p: [u8; 4] = p.try_into().ok()?;
    for (ask, answer) in [(ASK, ANSWER), (OLD_ASK, OLD_ANSWER)] {
        if p == ask.to_le_bytes() {
            return Some(answer.to_le_bytes());
        }
        if p == ask.to_be_bytes() {
            return Some(answer.to_be_bytes());
        }
    }
    None
}

pub fn hello() -> [u8; 4] {
    0x3637_3839_u32.to_ne_bytes()
}

/// Time and number of a packet.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Head {
    /// Seconds by the sender's clock.
    pub sent: f64,
    pub number: u64,
}

impl Head {
    pub fn read(p: &[u8], long: bool) -> Option<Head> {
        let four = |at: usize| -> Option<u32> {
            Some(u32::from_be_bytes(p.get(at..at + 4)?.try_into().ok()?))
        };
        let number = match long {
            true => (u64::from(four(8)?) << 32) | u64::from(four(12)?),
            false => four(8)?.into(),
        };
        Some(Head {
            sent: f64::from(four(0)?) + f64::from(four(4)?) / 1e6,
            number,
        })
    }

    pub fn write(self, p: &mut [u8], long: bool) {
        let (s, us) = (self.sent.trunc(), self.sent.fract() * 1e6);
        p[..4].copy_from_slice(&(s as u32).to_be_bytes());
        p[4..8].copy_from_slice(&(us as u32).to_be_bytes());
        match long {
            true => p[8..16].copy_from_slice(&self.number.to_be_bytes()),
            false => p[8..12].copy_from_slice(&(self.number as u32).to_be_bytes()),
        }
    }
}
