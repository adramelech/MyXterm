//! SFTP version 3 (draft-ietf-secsh-filexfer-02), the server's side, for reading and for new files. One request after the
//! other, each with an answer; an answer that nobody takes ends the channel (review R1, M2).

use crate::place::{Listing, Place, Reading, Writing, joined, names};
use myxterm_net_servers::Refusal;
use myxterm_net_servers::listing::{FILE_MODE, FOLDER_MODE, long_line};
use myxterm_net_servers::share::Item;
use std::collections::HashMap;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _};
use tokio::time::timeout;

/// The longest request: 256 KiB of a file, and what is around them.
const MAX_ASK: usize = (256 << 10) + 1024;
/// The longest piece of a file in one answer. Clients take a shorter one than they asked for.
const MAX_PIECE: usize = 64 << 10;
/// Entries of a folder in one answer.
const ENTRIES: usize = 100;
/// Open files and folders of one channel.
const MAX_HANDLES: usize = 16;
/// Folders among them.
const MAX_LISTS: usize = 4;

const INIT: u8 = 1;
const VERSION: u8 = 2;
const OPEN: u8 = 3;
const CLOSE: u8 = 4;
const READ: u8 = 5;
const WRITE: u8 = 6;
const LSTAT: u8 = 7;
const FSTAT: u8 = 8;
const SETSTAT: u8 = 9;
const FSETSTAT: u8 = 10;
const OPENDIR: u8 = 11;
const READDIR: u8 = 12;
const MKDIR: u8 = 14;
const REALPATH: u8 = 16;
const STAT: u8 = 17;
const RENAME: u8 = 18;
const STATUS: u8 = 101;
const HANDLE: u8 = 102;
const DATA: u8 = 103;
const NAME: u8 = 104;
const ATTRS: u8 = 105;

const TO_READ: u32 = 1;
const TO_WRITE: u32 = 2;
const APPEND: u32 = 4;

enum Handle {
    Folder(Listing),
    Read(Reading),
    Write(Writing),
}

/// What an answer says besides data.
enum No {
    End,
    Refused(Refusal),
    /// Words of our own for something that isn't here.
    Not(&'static str),
    /// Not the protocol: the channel ends.
    Broken,
}

impl From<Refusal> for No {
    fn from(r: Refusal) -> No {
        No::Refused(r)
    }
}

/// In English: a device writes it to its console.
pub fn words(why: &Refusal) -> &'static str {
    match why {
        Refusal::NotFound => "No such file",
        Refusal::BadName => "File name not allowed",
        Refusal::Denied | Refusal::Outside => "Permission denied",
        Refusal::ReadOnly => "Uploads are switched off",
        Refusal::Exists => "File already exists",
        Refusal::TooBig => "File too big",
        Refusal::Full => "Disk full",
        Refusal::Busy => "Too many open files",
        Refusal::Limit => "Upload limit reached",
        Refusal::Gap => "Parts of a file must follow each other",
        Refusal::Protocol => "Bad message",
        _ => "Failure",
    }
}

/// Reads one request's fields.
struct Ask<'a>(&'a [u8]);

impl<'a> Ask<'a> {
    fn bytes(&mut self, n: usize) -> Result<&'a [u8], No> {
        let (a, b) = self.0.split_at_checked(n).ok_or(No::Broken)?;
        self.0 = b;
        Ok(a)
    }

    fn u32(&mut self) -> Result<u32, No> {
        let b = self.bytes(4)?;
        Ok(b.iter().fold(0, |n, b| n << 8 | u32::from(*b)))
    }

    fn u64(&mut self) -> Result<u64, No> {
        Ok(u64::from(self.u32()?) << 32 | u64::from(self.u32()?))
    }

    fn data(&mut self) -> Result<&'a [u8], No> {
        let n = self.u32()?;
        self.bytes(n as usize)
    }

    /// Not UTF-8: refused and never guessed.
    fn path(&mut self) -> Result<&'a str, No> {
        std::str::from_utf8(self.data()?).map_err(|_| No::Refused(Refusal::BadName))
    }

    /// Our handles are numbers.
    fn handle(&mut self) -> Result<u32, No> {
        let b: [u8; 4] = self
            .data()?
            .try_into()
            .map_err(|_| No::Not("Invalid handle"))?;
        Ok(u32::from_be_bytes(b))
    }
}

/// An answer in the making. Its length is written last.
struct Answer(Vec<u8>);

impl Answer {
    fn new(kind: u8, id: u32) -> Answer {
        let mut a = Answer(vec![0, 0, 0, 0, kind]);
        a.u32(id);
        a
    }

    fn u32(&mut self, n: u32) {
        self.0.extend(n.to_be_bytes());
    }

    fn data(&mut self, b: &[u8]) {
        self.u32(u32::try_from(b.len()).unwrap_or(0));
        self.0.extend(b);
    }

    /// Size, owner, rights and times. No real owner and no real rights.
    fn attrs(&mut self, i: &Item) {
        self.u32(1 | 2 | 4 | 8);
        self.0.extend(i.size.to_be_bytes());
        self.u32(0);
        self.u32(0);
        self.u32(if i.folder { FOLDER_MODE } else { FILE_MODE });
        let t = u32::try_from(i.changed.max(0)).unwrap_or(u32::MAX);
        self.u32(t);
        self.u32(t);
    }

    fn status(id: u32, code: u32, text: &str) -> Answer {
        let mut a = Answer::new(STATUS, id);
        a.u32(code);
        a.data(text.as_bytes());
        a.data(b"");
        a
    }

    fn ok(id: u32) -> Answer {
        Answer::status(id, 0, "Success")
    }

    fn done(mut self) -> Vec<u8> {
        let n = u32::try_from(self.0.len() - 4).unwrap_or(0);
        self.0[..4].copy_from_slice(&n.to_be_bytes());
        self.0
    }
}

struct Sftp<'a> {
    place: &'a Place,
    handles: HashMap<u32, Handle>,
    next: u32,
}

/// Serves one channel until it ends. `patience`: how long an answer may wait to be taken.
pub async fn serve<S: AsyncRead + AsyncWrite + Unpin>(
    s: &mut S,
    place: &Place,
    patience: Duration,
) {
    let mut sftp = Sftp {
        place,
        handles: HashMap::new(),
        next: 0,
    };
    sftp.run(s, patience).await;
    for (_, h) in sftp.handles.drain() {
        match h {
            Handle::Folder(_) => {}
            Handle::Read(r) => r.broken(Refusal::NoAnswer),
            Handle::Write(w) => w.broken(Refusal::NoAnswer),
        }
    }
}

impl Sftp<'_> {
    async fn run<S: AsyncRead + AsyncWrite + Unpin>(&mut self, s: &mut S, patience: Duration) {
        let mut begun = false;
        loop {
            let Ok(len) = s.read_u32().await else { return };
            let len = len as usize;
            if !(5..=MAX_ASK).contains(&len) {
                return;
            }
            // Takes memory as the bytes come, not as the length says.
            let mut ask = Vec::new();
            let mut one = (&mut *s).take(len as u64);
            if !one.read_to_end(&mut ask).await.is_ok_and(|n| n == len) {
                return;
            }
            let (kind, mut fields) = (ask[0], Ask(&ask[1..]));
            let Ok(id) = fields.u32() else { return };
            let answer = match (begun, kind) {
                (false, INIT) => {
                    begun = true;
                    Answer::new(VERSION, 3)
                }
                (false, _) | (true, INIT) => return,
                (true, _) => match self.answer(kind, id, fields).await {
                    Ok(a) => a,
                    Err(No::End) => Answer::status(id, 1, "End of file"),
                    Err(No::Refused(r)) => {
                        let code = match &r {
                            Refusal::NotFound => 2,
                            Refusal::Denied | Refusal::ReadOnly | Refusal::BadName => 3,
                            _ => 4,
                        };
                        Answer::status(id, code, words(&r))
                    }
                    Err(No::Not(text)) => Answer::status(id, 8, text),
                    Err(No::Broken) => return,
                },
            };
            let answer = answer.done();
            let give = async {
                s.write_all(&answer).await?;
                s.flush().await
            };
            if !timeout(patience, give).await.is_ok_and(|r| r.is_ok()) {
                return;
            }
        }
    }

    fn keep(&mut self, id: u32, h: Handle) -> Answer {
        self.next = self.next.wrapping_add(1);
        self.handles.insert(self.next, h);
        let mut a = Answer::new(HANDLE, id);
        a.data(&self.next.to_be_bytes());
        a
    }

    async fn answer(&mut self, kind: u8, id: u32, mut f: Ask<'_>) -> Result<Answer, No> {
        Ok(match kind {
            REALPATH => {
                let path = joined(&names(f.path()?)?);
                let mut a = Answer::new(NAME, id);
                a.u32(1);
                a.data(path.as_bytes());
                a.data(path.as_bytes());
                a.u32(0);
                a
            }
            STAT | LSTAT => {
                let item = self.place.look(names(f.path()?)?).await?;
                let mut a = Answer::new(ATTRS, id);
                a.attrs(&item);
                a
            }
            FSTAT => {
                let mut a = Answer::new(ATTRS, id);
                match self.handles.get(&f.handle()?) {
                    Some(Handle::Read(r)) => a.attrs(&r.item),
                    Some(Handle::Write(w)) => a.attrs(&Item {
                        name: String::new(),
                        folder: false,
                        size: w.written,
                        changed: now(),
                    }),
                    Some(Handle::Folder(_)) => a.attrs(&Item {
                        name: String::new(),
                        folder: true,
                        size: 0,
                        changed: now(),
                    }),
                    None => return Err(No::Not("Invalid handle")),
                }
                a
            }
            OPENDIR => {
                self.room()?;
                let lists = |h: &&Handle| matches!(h, Handle::Folder(_));
                if self.handles.values().filter(lists).count() >= MAX_LISTS {
                    return Err(Refusal::Busy.into());
                }
                let list = self.place.list(names(f.path()?)?).await?;
                self.keep(id, Handle::Folder(list))
            }
            READDIR => {
                let Some(Handle::Folder(list)) = self.handles.get_mut(&f.handle()?) else {
                    return Err(No::Not("Invalid handle"));
                };
                let some: Vec<_> = list.rest.by_ref().take(ENTRIES).collect();
                if some.is_empty() {
                    return Err(No::End);
                }
                let mut a = Answer::new(NAME, id);
                a.u32(some.len() as u32);
                let now = now();
                for i in &some {
                    a.data(i.name.as_bytes());
                    a.data(long_line(i, now).as_bytes());
                    a.attrs(i);
                }
                a
            }
            OPEN => {
                let (path, how) = (f.path()?, f.u32()?);
                self.room()?;
                if how & (TO_READ | TO_WRITE | APPEND) == TO_READ {
                    let r = self.place.read(path).await?;
                    return Ok(self.keep(id, Handle::Read(r)));
                }
                if how & (TO_READ | TO_WRITE | APPEND) != TO_WRITE {
                    return Err(No::Not(
                        "Files can only be read, or written from their start: no append, no resume",
                    ));
                }
                let w = self.place.write(path, None).await?;
                self.keep(id, Handle::Write(w))
            }
            READ => {
                let (h, offset, most) = (f.handle()?, f.u64()?, f.u32()?);
                let Some(Handle::Read(r)) = self.handles.get_mut(&h) else {
                    return Err(No::Not("Invalid handle"));
                };
                let most = MAX_PIECE.min(most as usize);
                let piece = r.piece(self.place, offset, most).await?;
                if piece.is_empty() && most > 0 {
                    return Err(No::End);
                }
                let mut a = Answer::new(DATA, id);
                a.data(&piece);
                a
            }
            WRITE => {
                let (h, offset, data) = (f.handle()?, f.u64()?, f.data()?);
                let Some(Handle::Write(w)) = self.handles.get_mut(&h) else {
                    return Err(No::Not("Invalid handle"));
                };
                w.piece(offset, data.to_vec()).await?;
                Answer::ok(id)
            }
            CLOSE => {
                match self.handles.remove(&f.handle()?) {
                    Some(Handle::Read(r)) => r.end(),
                    Some(Handle::Write(w)) => w.whole().await?,
                    Some(Handle::Folder(_)) => {}
                    None => return Err(No::Not("Invalid handle")),
                }
                Answer::ok(id)
            }
            // Clients set rights and times after a copy and call it failed when that is refused. Nothing of it is done.
            SETSTAT => {
                self.place.look(names(f.path()?)?).await?;
                Answer::ok(id)
            }
            FSETSTAT => match self.handles.get(&f.handle()?) {
                Some(Handle::Write(_)) => Answer::ok(id),
                _ => return Err(No::Refused(Refusal::Denied)),
            },
            MKDIR => {
                self.place.make_folder(names(f.path()?)?).await?;
                Answer::ok(id)
            }
            RENAME => {
                let (from, to) = (names(f.path()?)?, names(f.path()?)?);
                self.place.rename(from, to).await?;
                Answer::ok(id)
            }
            // Delete, links, and everything newer.
            _ => return Err(No::Not("Operation not supported")),
        })
    }

    fn room(&self) -> Result<(), No> {
        match self.handles.len() < MAX_HANDLES {
            true => Ok(()),
            false => Err(Refusal::Busy.into()),
        }
    }
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_secs()).ok())
        .unwrap_or(0)
}
