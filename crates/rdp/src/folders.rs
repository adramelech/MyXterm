//! Shared folders on the pipe (PROTO-107, docs/design/RDP_FOLDERS_GATEWAY.md): what the helper asks the app to do with a
//! shared folder, and what the app answers. The helper has no file access and never learns a local path; the app checks
//! every request again (crates/rdp-folders).
//!
//! These messages don't go through [`crate::proto::Event`]: the app's reader thread hands them to the folder service
//! ([`myxterm_remote_display::side::Side`]), so that no amount of file traffic fills the UI's queue. Answers come back as
//! [`crate::proto::Command::Folder`]. Bytes travel in pieces of at most [`MAX_PIECE`], so a key press never waits behind
//! megabytes.
//!
//! Names and data of the person's files never appear in `Debug` output.

use crate::proto::{DecodeError, MAX_STRING, Reader, Writer};
use zeroize::Zeroizing;

/// Helper → app: a [`Request`].
pub const REQUEST: u8 = 0x9A;
/// Helper → app: a piece of a write that follows its [`Op::Write`].
pub const WRITE_PIECE: u8 = 0x9B;
/// Helper → app: the server started over (or another server took over): close every file, delete nothing.
pub const RESET: u8 = 0x9C;
/// Helper → app: the server was told that everything asked of a folder so far failed: what hasn't begun must not happen
/// any more. Answers are still sent.
pub const GIVE_UP: u8 = 0x9E;

/// Folders one session can share.
pub const MAX_SHARES: usize = 8;
/// Most file bytes in one message, either way.
pub const MAX_PIECE: usize = 256 << 10;
/// Most bytes one read or write of the server may ask for.
pub const MAX_TRANSFER: u32 = 4 << 20;
/// Longest path the server may send, in UTF-16 units.
pub const MAX_PATH: usize = 1024;
/// Most byte ranges in one lock request.
pub const MAX_LOCKS: usize = 64;

/// An NTSTATUS the server is answered with.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Status(pub u32);

macro_rules! statuses {
    ($($(#[$doc:meta])* $name:ident = $v:literal;)*) => {
        impl Status {
            $($(#[$doc])* pub const $name: Status = Status($v);)*
        }
        impl std::fmt::Debug for Status {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                match self.0 {
                    $($v => f.write_str(stringify!($name)),)*
                    v => write!(f, "Status({v:#010x})"),
                }
            }
        }
    };
}

statuses! {
    OK = 0x0000_0000;
    NO_MORE_FILES = 0x8000_0006;
    UNSUCCESSFUL = 0xC000_0001;
    INVALID_HANDLE = 0xC000_0008;
    INVALID_PARAMETER = 0xC000_000D;
    NO_SUCH_FILE = 0xC000_000F;
    ACCESS_DENIED = 0xC000_0022;
    OBJECT_NAME_INVALID = 0xC000_0033;
    OBJECT_NAME_NOT_FOUND = 0xC000_0034;
    OBJECT_NAME_COLLISION = 0xC000_0035;
    OBJECT_PATH_NOT_FOUND = 0xC000_003A;
    SHARING_VIOLATION = 0xC000_0043;
    FILE_LOCK_CONFLICT = 0xC000_0054;
    DELETE_PENDING = 0xC000_0056;
    RANGE_NOT_LOCKED = 0xC000_007E;
    DISK_FULL = 0xC000_007F;
    INSUFFICIENT_RESOURCES = 0xC000_009A;
    MEDIA_WRITE_PROTECTED = 0xC000_00A2;
    IO_TIMEOUT = 0xC000_00B5;
    FILE_IS_A_DIRECTORY = 0xC000_00BA;
    NOT_SUPPORTED = 0xC000_00BB;
    NOT_SAME_DEVICE = 0xC000_00D4;
    DIRECTORY_NOT_EMPTY = 0xC000_0101;
    NOT_A_DIRECTORY = 0xC000_0103;
    TOO_MANY_OPENED_FILES = 0xC000_011F;
    CANCELLED = 0xC000_0120;
    IO_DEVICE_ERROR = 0xC000_0185;
}

/// The server's fields of an open, as they came: the app reads the few bits it knows and passes none on.
#[derive(Clone, PartialEq, Eq)]
pub struct Open {
    pub path: String,
    pub access: u32,
    pub disposition: u32,
    pub options: u32,
}

impl std::fmt::Debug for Open {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Open({} chars, access {:#x}, disposition {}, options {:#x})",
            self.path.chars().count(),
            self.access,
            self.disposition,
            self.options
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LockKind {
    Shared,
    Exclusive,
    Unlock,
    UnlockAll,
}

impl LockKind {
    fn code(self) -> u8 {
        self as u8
    }
    fn from_code(c: u8) -> Option<LockKind> {
        Some(match c {
            0 => LockKind::Shared,
            1 => LockKind::Exclusive,
            2 => LockKind::Unlock,
            3 => LockKind::UnlockAll,
            _ => return None,
        })
    }
}

/// `file` is the number an [`Answer::Opened`] gave.
#[derive(Clone, PartialEq, Eq)]
pub enum Op {
    Open(Open),
    Close {
        file: u32,
    },
    Read {
        file: u32,
        offset: u64,
        len: u32,
    },
    /// `data` is complete here; on the pipe it travels in pieces.
    Write {
        file: u32,
        offset: u64,
        data: Vec<u8>,
    },
    /// The next entry. `Some`: start over with this whole path and pattern (`\dir\*.txt`).
    List {
        file: u32,
        pattern: Option<String>,
    },
    Info {
        file: u32,
    },
    Volume,
    /// 100 ns since 1601; 0 or negative: leave it.
    SetTimes {
        file: u32,
        created: i64,
        accessed: i64,
        written: i64,
    },
    SetEnd {
        file: u32,
        size: i64,
    },
    SetAllocation {
        file: u32,
        size: i64,
    },
    SetDelete {
        file: u32,
        on: bool,
    },
    Rename {
        file: u32,
        path: String,
        replace: bool,
    },
    Flush {
        file: u32,
    },
    Lock {
        file: u32,
        kind: LockKind,
        /// `(offset, length)`.
        ranges: Vec<(u64, u64)>,
    },
}

impl std::fmt::Debug for Op {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Op::Open(o) => o.fmt(f),
            Op::Close { file } => write!(f, "Close({file})"),
            Op::Read { file, offset, len } => write!(f, "Read({file}, {offset}, {len})"),
            Op::Write { file, offset, data } => {
                write!(f, "Write({file}, {offset}, {} bytes)", data.len())
            }
            Op::List { file, pattern } => write!(f, "List({file}, first: {})", pattern.is_some()),
            Op::Info { file } => write!(f, "Info({file})"),
            Op::Volume => f.write_str("Volume"),
            Op::SetTimes { file, .. } => write!(f, "SetTimes({file})"),
            Op::SetEnd { file, size } => write!(f, "SetEnd({file}, {size})"),
            Op::SetAllocation { file, size } => write!(f, "SetAllocation({file}, {size})"),
            Op::SetDelete { file, on } => write!(f, "SetDelete({file}, {on})"),
            Op::Rename { file, replace, .. } => write!(f, "Rename({file}, replace: {replace})"),
            Op::Flush { file } => write!(f, "Flush({file})"),
            Op::Lock { file, kind, ranges } => {
                write!(f, "Lock({file}, {kind:?}, {} ranges)", ranges.len())
            }
        }
    }
}

/// One request for shared folder number `share` (its place in the connect request).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    /// The helper's own number; never used twice in one helper.
    pub id: u32,
    pub share: u8,
    pub op: Op,
}

/// What a file is, for every information class.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Meta {
    /// Windows' file attribute bits.
    pub attributes: u32,
    pub created: i64,
    pub accessed: i64,
    pub written: i64,
    pub changed: i64,
    pub size: u64,
    pub allocated: u64,
    pub links: u32,
    pub directory: bool,
    pub delete_pending: bool,
}

#[derive(Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub meta: Meta,
}

impl std::fmt::Debug for Entry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Entry({} chars)", self.name.chars().count())
    }
}

/// How an open ended (MS-RDPEFS' `Information`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum How {
    Superseded,
    Opened,
    Created,
    Overwritten,
}

impl How {
    pub fn code(self) -> u8 {
        self as u8
    }
    fn from_code(c: u8) -> Option<How> {
        Some(match c {
            0 => How::Superseded,
            1 => How::Opened,
            2 => How::Created,
            3 => How::Overwritten,
            _ => return None,
        })
    }
}

#[derive(Clone, PartialEq, Eq)]
pub enum Answer {
    Opened {
        file: u32,
        how: How,
    },
    Done,
    /// File bytes; `more`: another piece of the same answer follows.
    Data {
        bytes: Vec<u8>,
        more: bool,
    },
    Written(u32),
    /// `None`: no (more) entry.
    Entry(Option<Entry>),
    Info(Meta),
    Volume {
        total: u64,
        free: u64,
        read_only: bool,
    },
}

impl std::fmt::Debug for Answer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Answer::Opened { file, how } => write!(f, "Opened({file}, {how:?})"),
            Answer::Done => f.write_str("Done"),
            Answer::Data { bytes, more } => {
                write!(f, "Data({} bytes, more: {more})", bytes.len())
            }
            Answer::Written(n) => write!(f, "Written({n})"),
            Answer::Entry(e) => write!(f, "{e:?}"),
            Answer::Info(m) => m.fmt(f),
            Answer::Volume {
                total,
                free,
                read_only,
            } => write!(f, "Volume({total}, {free}, read-only: {read_only})"),
        }
    }
}

/// The answer to request `id`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reply {
    pub id: u32,
    pub result: Result<Answer, Status>,
}

impl Reply {
    /// Whether this ends the request (a piece of data with more to come doesn't).
    pub fn last(&self) -> bool {
        !matches!(self.result, Ok(Answer::Data { more: true, .. }))
    }

    pub(crate) fn write(&self, w: &mut Writer) {
        w.u32(self.id);
        match &self.result {
            Err(s) => {
                w.u8(0).u32(s.0);
            }
            Ok(Answer::Opened { file, how }) => {
                w.u8(1).u32(*file).u8(how.code());
            }
            Ok(Answer::Done) => {
                w.u8(2);
            }
            Ok(Answer::Data { bytes, more }) => {
                w.u8(3).bool(*more).bytes(bytes);
            }
            Ok(Answer::Written(n)) => {
                w.u8(4).u32(*n);
            }
            Ok(Answer::Entry(None)) => {
                w.u8(5);
            }
            Ok(Answer::Entry(Some(e))) => {
                w.u8(6).str(&e.name);
                write_meta(w, &e.meta);
            }
            Ok(Answer::Info(m)) => {
                w.u8(7);
                write_meta(w, m);
            }
            Ok(Answer::Volume {
                total,
                free,
                read_only,
            }) => {
                w.u8(8).u64(*total).u64(*free).bool(*read_only);
            }
        }
    }

    /// Reads to the end of the payload.
    pub(crate) fn read(r: &mut Reader<'_>, payload_len: usize) -> Result<Reply, DecodeError> {
        let id = r.u32()?;
        let result = match r.u8()? {
            0 => Err(Status(r.u32()?)),
            1 => Ok(Answer::Opened {
                file: r.u32()?,
                how: How::from_code(r.u8()?).ok_or(DecodeError("bad open result"))?,
            }),
            2 => Ok(Answer::Done),
            3 => {
                let more = r.bool()?;
                // id, kind and `more` came before.
                let n = payload_len.saturating_sub(6);
                if n > MAX_PIECE {
                    return Err(DecodeError("file data too long"));
                }
                Ok(Answer::Data {
                    bytes: r.take(n)?.to_vec(),
                    more,
                })
            }
            4 => Ok(Answer::Written(r.u32()?)),
            5 => Ok(Answer::Entry(None)),
            6 => Ok(Answer::Entry(Some(Entry {
                name: r.str()?,
                meta: read_meta(r)?,
            }))),
            7 => Ok(Answer::Info(read_meta(r)?)),
            8 => Ok(Answer::Volume {
                total: r.u64()?,
                free: r.u64()?,
                read_only: r.bool()?,
            }),
            _ => return Err(DecodeError("bad folder answer")),
        };
        Ok(Reply { id, result })
    }
}

fn write_meta(w: &mut Writer, m: &Meta) {
    w.u32(m.attributes)
        .i64(m.created)
        .i64(m.accessed)
        .i64(m.written)
        .i64(m.changed)
        .u64(m.size)
        .u64(m.allocated)
        .u32(m.links)
        .bool(m.directory)
        .bool(m.delete_pending);
}

fn read_meta(r: &mut Reader<'_>) -> Result<Meta, DecodeError> {
    Ok(Meta {
        attributes: r.u32()?,
        created: r.i64()?,
        accessed: r.i64()?,
        written: r.i64()?,
        changed: r.i64()?,
        size: r.u64()?,
        allocated: r.u64()?,
        links: r.u32()?,
        directory: r.bool()?,
        delete_pending: r.bool()?,
    })
}

/// A path as the pipe carries it: 4096 bytes hold [`MAX_PATH`] UTF-16 units of any script (three bytes each at most).
fn path(w: &mut Writer, s: &str) {
    const _: () = assert!(MAX_PATH * 3 <= MAX_STRING);
    w.str(s);
}

/// Whether a path from the server fits the pipe unchanged; a longer one is refused, never cut.
pub fn path_fits(s: &str) -> bool {
    s.encode_utf16().count() <= MAX_PATH
}

/// The frames of one request: one, and for a write its data in pieces behind it.
pub fn encode(r: &Request) -> Vec<Zeroizing<Vec<u8>>> {
    let mut w = Writer::new(REQUEST);
    w.u32(r.id).u8(r.share);
    let mut pieces = Vec::new();
    match &r.op {
        Op::Open(o) => {
            path(w.u8(0), &o.path);
            w.u32(o.access).u32(o.disposition).u32(o.options);
        }
        Op::Close { file } => {
            w.u8(1).u32(*file);
        }
        Op::Read { file, offset, len } => {
            w.u8(2).u32(*file).u64(*offset).u32(*len);
        }
        Op::Write { file, offset, data } => {
            w.u8(3).u32(*file).u64(*offset).u32(data.len() as u32);
            for c in data.chunks(MAX_PIECE) {
                let mut p = Writer::new(WRITE_PIECE);
                p.bytes(c);
                pieces.push(p.finish());
            }
        }
        Op::List { file, pattern } => {
            w.u8(4).u32(*file).bool(pattern.is_some());
            if let Some(p) = pattern {
                path(&mut w, p);
            }
        }
        Op::Info { file } => {
            w.u8(5).u32(*file);
        }
        Op::Volume => {
            w.u8(6);
        }
        Op::SetTimes {
            file,
            created,
            accessed,
            written,
        } => {
            w.u8(7)
                .u32(*file)
                .i64(*created)
                .i64(*accessed)
                .i64(*written);
        }
        Op::SetEnd { file, size } => {
            w.u8(8).u32(*file).i64(*size);
        }
        Op::SetAllocation { file, size } => {
            w.u8(9).u32(*file).i64(*size);
        }
        Op::SetDelete { file, on } => {
            w.u8(10).u32(*file).bool(*on);
        }
        Op::Rename {
            file,
            path: to,
            replace,
        } => {
            w.u8(11).u32(*file).bool(*replace);
            path(&mut w, to);
        }
        Op::Flush { file } => {
            w.u8(12).u32(*file);
        }
        Op::Lock { file, kind, ranges } => {
            w.u8(13)
                .u32(*file)
                .u8(kind.code())
                .u8(ranges.len().min(MAX_LOCKS) as u8);
            for (offset, len) in ranges.iter().take(MAX_LOCKS) {
                w.u64(*offset).u64(*len);
            }
        }
    }
    let mut out = vec![w.finish()];
    out.append(&mut pieces);
    out
}

/// The [`GIVE_UP`] frame.
pub fn encode_give_up(share: u8) -> Zeroizing<Vec<u8>> {
    let mut w = Writer::new(GIVE_UP);
    w.u8(share);
    w.finish()
}

/// The [`RESET`] frame.
pub fn encode_reset() -> Zeroizing<Vec<u8>> {
    Writer::new(RESET).finish()
}

/// Puts the helper's folder messages together (the app side). Anything out of order or over a limit is an error, which
/// ends the session: the helper is broken or taken over, a server can't cause it.
#[derive(Default)]
pub struct Assembler {
    /// A write whose data is still arriving, and how much is missing.
    write: Option<(Request, usize)>,
}

/// What the helper asked for.
#[derive(Debug, PartialEq, Eq)]
pub enum Asked {
    Request(Request),
    Reset,
    /// Everything asked of this folder so far.
    GiveUp(u8),
}

impl Assembler {
    pub fn is_message(tag: u8) -> bool {
        matches!(tag, REQUEST | WRITE_PIECE | RESET | GIVE_UP)
    }

    /// `Ok(None)`: more pieces must come.
    pub fn push(&mut self, tag: u8, payload: &[u8]) -> Result<Option<Asked>, DecodeError> {
        if let Some((mut r, missing)) = self.write.take() {
            if tag != WRITE_PIECE
                || payload.is_empty()
                || payload.len() > MAX_PIECE
                || payload.len() > missing
            {
                return Err(DecodeError("a write without all of its data"));
            }
            if let Op::Write { data, .. } = &mut r.op {
                data.extend_from_slice(payload);
            }
            let missing = missing - payload.len();
            if missing > 0 {
                self.write = Some((r, missing));
                return Ok(None);
            }
            return Ok(Some(Asked::Request(r)));
        }
        match tag {
            RESET => {
                Reader::new(payload).end()?;
                Ok(Some(Asked::Reset))
            }
            GIVE_UP => {
                let mut r = Reader::new(payload);
                let share = r.u8()?;
                r.end()?;
                if usize::from(share) >= MAX_SHARES {
                    return Err(DecodeError("bad folder number"));
                }
                Ok(Some(Asked::GiveUp(share)))
            }
            REQUEST => {
                let (r, missing) = decode(payload)?;
                if missing > 0 {
                    self.write = Some((r, missing));
                    return Ok(None);
                }
                Ok(Some(Asked::Request(r)))
            }
            _ => Err(DecodeError("file data without a write")),
        }
    }
}

/// A request and how many bytes of write data follow it.
fn decode(payload: &[u8]) -> Result<(Request, usize), DecodeError> {
    let mut r = Reader::new(payload);
    let id = r.u32()?;
    let share = r.u8()?;
    if usize::from(share) >= MAX_SHARES {
        return Err(DecodeError("bad folder number"));
    }
    let text = |r: &mut Reader<'_>| -> Result<String, DecodeError> {
        let s = r.str()?;
        if !path_fits(&s) {
            return Err(DecodeError("path too long"));
        }
        Ok(s)
    };
    let mut missing = 0;
    let op = match r.u8()? {
        0 => Op::Open(Open {
            path: text(&mut r)?,
            access: r.u32()?,
            disposition: r.u32()?,
            options: r.u32()?,
        }),
        1 => Op::Close { file: r.u32()? },
        2 => {
            let (file, offset, len) = (r.u32()?, r.u64()?, r.u32()?);
            if len > MAX_TRANSFER {
                return Err(DecodeError("read too long"));
            }
            Op::Read { file, offset, len }
        }
        3 => {
            let (file, offset, len) = (r.u32()?, r.u64()?, r.u32()?);
            if len > MAX_TRANSFER {
                return Err(DecodeError("write too long"));
            }
            missing = len as usize;
            Op::Write {
                file,
                offset,
                data: Vec::new(),
            }
        }
        4 => Op::List {
            file: r.u32()?,
            pattern: if r.bool()? { Some(text(&mut r)?) } else { None },
        },
        5 => Op::Info { file: r.u32()? },
        6 => Op::Volume,
        7 => Op::SetTimes {
            file: r.u32()?,
            created: r.i64()?,
            accessed: r.i64()?,
            written: r.i64()?,
        },
        8 => Op::SetEnd {
            file: r.u32()?,
            size: r.i64()?,
        },
        9 => Op::SetAllocation {
            file: r.u32()?,
            size: r.i64()?,
        },
        10 => Op::SetDelete {
            file: r.u32()?,
            on: r.bool()?,
        },
        11 => Op::Rename {
            file: r.u32()?,
            replace: r.bool()?,
            path: text(&mut r)?,
        },
        12 => Op::Flush { file: r.u32()? },
        13 => {
            let file = r.u32()?;
            let kind = LockKind::from_code(r.u8()?).ok_or(DecodeError("bad lock"))?;
            let n = usize::from(r.u8()?);
            if n > MAX_LOCKS {
                return Err(DecodeError("too many locks"));
            }
            let mut ranges = Vec::with_capacity(n);
            for _ in 0..n {
                ranges.push((r.u64()?, r.u64()?));
            }
            Op::Lock { file, kind, ranges }
        }
        _ => return Err(DecodeError("bad folder request")),
    };
    r.end()?;
    Ok((Request { id, share, op }, missing))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::Command;

    fn ops() -> Vec<Op> {
        let long: String = "я".repeat(MAX_PATH);
        vec![
            Op::Open(Open {
                path: long,
                access: 0x8000_0000,
                disposition: 1,
                options: 0x20,
            }),
            Op::Close { file: 7 },
            Op::Read {
                file: 7,
                offset: 1 << 40,
                len: MAX_TRANSFER,
            },
            Op::Write {
                file: 7,
                offset: 3,
                data: Vec::new(),
            },
            Op::Write {
                file: 7,
                offset: 3,
                data: (0..MAX_PIECE * 2 + 1).map(|i| i as u8).collect(),
            },
            Op::List {
                file: 1,
                pattern: Some("\\a\\*".into()),
            },
            Op::List {
                file: 1,
                pattern: None,
            },
            Op::Info { file: 2 },
            Op::Volume,
            Op::SetTimes {
                file: 1,
                created: 0,
                accessed: -1,
                written: i64::MAX,
            },
            Op::SetEnd { file: 1, size: -5 },
            Op::SetAllocation { file: 1, size: 5 },
            Op::SetDelete { file: 1, on: true },
            Op::Rename {
                file: 1,
                path: "\\b".into(),
                replace: false,
            },
            Op::Flush { file: 1 },
            Op::Lock {
                file: 1,
                kind: LockKind::UnlockAll,
                ranges: vec![(0, u64::MAX); MAX_LOCKS],
            },
        ]
    }

    #[test]
    fn requests_round_trip_in_pieces_that_fit() {
        for (i, op) in ops().into_iter().enumerate() {
            let want = Request {
                id: i as u32,
                share: 7,
                op,
            };
            let mut a = Assembler::default();
            let frames = encode(&want);
            let mut got = None;
            for (k, f) in frames.iter().enumerate() {
                assert!(f.len() <= MAX_PIECE + 5 + 4096 + 64);
                let r = a.push(f[4], &f[5..]).unwrap();
                assert_eq!(r.is_some(), k + 1 == frames.len(), "{want:?}");
                got = r;
            }
            assert_eq!(got, Some(Asked::Request(want)));
        }
    }

    #[test]
    fn a_cut_or_padded_request_is_an_error() {
        for op in ops() {
            let f = &encode(&Request {
                id: 1,
                share: 0,
                op,
            })[0];
            for n in 5..f.len() {
                assert!(
                    Assembler::default().push(f[4], &f[5..n]).is_err(),
                    "cut at {n}"
                );
            }
            let mut long = f[5..].to_vec();
            long.push(0);
            assert!(Assembler::default().push(f[4], &long).is_err());
        }
    }

    #[test]
    fn a_write_needs_exactly_its_data_and_nothing_between() {
        let frames = encode(&Request {
            id: 1,
            share: 0,
            op: Op::Write {
                file: 1,
                offset: 0,
                data: vec![1; MAX_PIECE + 10],
            },
        });
        let start = || {
            let mut a = Assembler::default();
            assert_eq!(a.push(REQUEST, &frames[0][5..]).unwrap(), None);
            a
        };
        assert!(start().push(RESET, &[]).is_err());
        assert!(start().push(GIVE_UP, &[0]).is_err());
        let give_up = |p: &[u8]| Assembler::default().push(GIVE_UP, p);
        let f = encode_give_up(3);
        assert_eq!(f[4], GIVE_UP);
        assert_eq!(give_up(&f[5..]).unwrap(), Some(Asked::GiveUp(3)));
        for bad in [&[][..], &[8], &[1, 1]] {
            assert!(give_up(bad).is_err());
        }
        assert!(start().push(REQUEST, &frames[0][5..]).is_err());
        assert!(start().push(WRITE_PIECE, &[]).is_err());
        assert!(start().push(WRITE_PIECE, &vec![0; MAX_PIECE + 1]).is_err());
        let mut a = start();
        assert_eq!(a.push(WRITE_PIECE, &vec![0; MAX_PIECE]).unwrap(), None);
        assert!(a.push(WRITE_PIECE, &[0; 11]).is_err(), "more than said");
        assert!(Assembler::default().push(WRITE_PIECE, &[0]).is_err());
    }

    #[test]
    fn limits_are_checked_on_arrival() {
        let bad = |op: Op, share: u8| {
            let f = &encode(&Request { id: 1, share, op })[0];
            Assembler::default().push(f[4], &f[5..]).is_err()
        };
        assert!(bad(Op::Volume, MAX_SHARES as u8));
        assert!(bad(
            Op::Read {
                file: 1,
                offset: 0,
                len: MAX_TRANSFER + 1
            },
            0
        ));
        assert!(bad(
            Op::Rename {
                file: 1,
                path: "a".repeat(MAX_PATH + 1),
                replace: false
            },
            0
        ));
    }

    #[test]
    fn replies_round_trip() {
        let meta = Meta {
            attributes: 0x10,
            created: 1,
            accessed: 2,
            written: -3,
            changed: 4,
            size: u64::MAX,
            allocated: 6,
            links: 7,
            directory: true,
            delete_pending: true,
        };
        let all = [
            Err(Status::IO_TIMEOUT),
            Ok(Answer::Opened {
                file: 9,
                how: How::Overwritten,
            }),
            Ok(Answer::Done),
            Ok(Answer::Data {
                bytes: vec![5; MAX_PIECE],
                more: true,
            }),
            Ok(Answer::Data {
                bytes: vec![],
                more: false,
            }),
            Ok(Answer::Written(3)),
            Ok(Answer::Entry(None)),
            Ok(Answer::Entry(Some(Entry {
                name: "zażółć.txt".into(),
                meta,
            }))),
            Ok(Answer::Info(meta)),
            Ok(Answer::Volume {
                total: 1,
                free: 2,
                read_only: true,
            }),
        ];
        for result in all {
            let want = Reply { id: 77, result };
            let f = Command::Folder(want.clone()).encode();
            match Command::decode(f[4], &f[5..]).unwrap() {
                Command::Folder(got) => assert_eq!(got, want),
                other => panic!("{other:?}"),
            }
            if !matches!(want.result, Ok(Answer::Data { .. })) {
                assert!(Command::decode(f[4], &f[5..f.len() - 1]).is_err());
            }
        }
    }

    /// Names and contents of the person's files stay out of logs and crash text.
    #[test]
    fn debug_output_names_no_file() {
        for op in [
            Op::Open(Open {
                path: "\\secret".into(),
                access: 0,
                disposition: 0,
                options: 0,
            }),
            Op::List {
                file: 1,
                pattern: Some("\\secret".into()),
            },
            Op::Rename {
                file: 1,
                path: "\\secret".into(),
                replace: true,
            },
            Op::Write {
                file: 1,
                offset: 0,
                data: b"secret".to_vec(),
            },
        ] {
            assert!(!format!("{op:?}").contains("secret"), "{op:?}");
        }
        let e = Answer::Entry(Some(Entry {
            name: "secret".into(),
            meta: Meta::default(),
        }));
        assert!(!format!("{e:?}").contains("secret"));
        let d = Answer::Data {
            bytes: b"secret".to_vec(),
            more: false,
        };
        assert!(!format!("{d:?}").contains("115"));
    }
}
