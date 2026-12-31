//! `scp` as devices and older clients start it: `scp -t path` writes here, `scp -f path` reads. The command line is taken
//! apart by us and never reaches a shell. One file after the other; no folders (SFTP does those).

use crate::place::{Place, names};
use crate::sftp::words;
use myxterm_net_servers::Refusal;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _};
use tokio::time::timeout;

const MAX_COMMAND: usize = 4096;
const MAX_LINE: usize = 4096;
const PIECE: usize = 64 << 10;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Scp {
    /// To this computer.
    upload: bool,
    /// The path must be a folder (`-d`).
    folder: bool,
    times: bool,
    path: String,
}

impl Scp {
    /// Exactly `scp`, known flags and one path. Anything else: `None`.
    pub fn parse(command: &[u8]) -> Option<Scp> {
        if command.len() > MAX_COMMAND {
            return None;
        }
        let words = split_words(std::str::from_utf8(command).ok()?)?;
        let mut words = words.iter().map(String::as_str);
        if words.next() != Some("scp") {
            return None;
        }
        let (mut to, mut from, mut folder, mut times) = (false, false, false, false);
        let mut rest = words.peekable();
        while let Some(w) = rest.next_if(|w| w.starts_with('-') && w.len() > 1) {
            if w == "--" {
                break;
            }
            for flag in w[1..].chars() {
                match flag {
                    't' => to = true,
                    'f' => from = true,
                    'd' => folder = true,
                    'p' => times = true,
                    // A folder is refused when it comes.
                    'r' | 'v' | 'q' => {}
                    _ => return None,
                }
            }
        }
        // "scp -t" alone means the home folder.
        let path = rest.next().unwrap_or(".").to_string();
        (to != from && rest.next().is_none()).then_some(Scp {
            upload: to,
            folder,
            times,
            path,
        })
    }
}

/// Words as a shell would see them, with quotes; nothing is expanded. `None`: an open quote.
fn split_words(text: &str) -> Option<Vec<String>> {
    let (mut out, mut word) = (Vec::new(), None::<String>);
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match c {
            ' ' | '\t' => out.extend(word.take()),
            '\'' | '"' => {
                let w = word.get_or_insert_default();
                loop {
                    match chars.next()? {
                        q if q == c => break,
                        '\\' if c == '"' => w.push(chars.next()?),
                        x => w.push(x),
                    }
                }
            }
            '\\' => word.get_or_insert_default().push(chars.next()?),
            c => word.get_or_insert_default().push(c),
        }
    }
    out.extend(word);
    Some(out)
}

#[derive(Debug, PartialEq, Eq)]
enum Record {
    File { size: u64, name: String },
    Times,
    Folder,
}

/// One part of a path, and not a way up.
fn one_name(n: &str) -> bool {
    !n.contains(['/', '\\']) && n != "." && n != ".."
}

fn record(line: &[u8]) -> Option<Record> {
    let (kind, rest) = std::str::from_utf8(line).ok()?.split_at_checked(1)?;
    let digits = |s: &str, base: u32| s.chars().all(|c| c.is_digit(base)) && !s.is_empty();
    match kind {
        "T" => {
            let fine = rest.split(' ').count() == 4 && rest.split(' ').all(|n| digits(n, 10));
            fine.then_some(Record::Times)
        }
        "D" | "E" => Some(Record::Folder),
        "C" => {
            let (mode, rest) = rest.split_once(' ')?;
            let (size, name) = rest.split_once(' ')?;
            if mode.len() != 4 || !digits(mode, 8) || !digits(size, 10) || !one_name(name) {
                return None;
            }
            Some(Record::File {
                size: size.parse().ok()?,
                name: name.to_string(),
            })
        }
        _ => None,
    }
}

/// The client is gone, takes nothing any more, or doesn't speak the protocol: no more words to it.
struct Gone;

struct Talk<'a, S> {
    s: &'a mut S,
    patience: Duration,
}

impl<S: AsyncRead + AsyncWrite + Unpin> Talk<'_, S> {
    async fn say(&mut self, b: &[u8]) -> Result<(), Gone> {
        let give = async {
            self.s.write_all(b).await?;
            self.s.flush().await
        };
        match timeout(self.patience, give).await {
            Ok(Ok(())) => Ok(()),
            _ => Err(Gone),
        }
    }

    async fn error(&mut self, why: &str) -> Result<(), Gone> {
        self.say(format!("\u{1}scp: {why}\n").as_bytes()).await
    }

    async fn line(&mut self, first: u8) -> Result<Vec<u8>, Gone> {
        let mut out = vec![first];
        loop {
            match self.s.read_u8().await {
                Ok(b'\n') => return Ok(out),
                Ok(b) if out.len() < MAX_LINE => out.push(b),
                _ => return Err(Gone),
            }
        }
    }

    /// The client's word on what we sent. `false`: it doesn't want it.
    async fn heard(&mut self) -> Result<bool, Gone> {
        match self.s.read_u8().await {
            Ok(0) => Ok(true),
            Ok(1) => self.line(1).await.map(|_| false),
            _ => Err(Gone),
        }
    }
}

/// Runs the transfer; `true`: everything went well, as the exit code says.
pub async fn serve<S: AsyncRead + AsyncWrite + Unpin>(
    s: &mut S,
    place: &Place,
    what: Scp,
    patience: Duration,
) -> bool {
    let mut talk = Talk { s, patience };
    let r = match what.upload {
        true => take(&mut talk, place, &what).await,
        false => give(&mut talk, place, &what).await,
    };
    r.unwrap_or(false)
}

async fn give<S: AsyncRead + AsyncWrite + Unpin>(
    t: &mut Talk<'_, S>,
    place: &Place,
    what: &Scp,
) -> Result<bool, Gone> {
    if !t.heard().await? {
        return Ok(false);
    }
    let mut file = match place.read(&what.path).await {
        Ok(f) => f,
        Err(e) => {
            t.error(words(&e)).await?;
            return Ok(false);
        }
    };
    let (size, changed) = (file.item.size, file.item.changed.max(0));
    let r = async {
        if what.times {
            t.say(format!("T{changed} 0 {changed} 0\n").as_bytes())
                .await?;
            if !t.heard().await? {
                return Ok(Err(Refusal::Client(String::new())));
            }
        }
        let head = format!("C0644 {size} {}\n", file.item.name);
        t.say(head.as_bytes()).await?;
        if !t.heard().await? {
            return Ok(Err(Refusal::Client(String::new())));
        }
        let mut at = 0;
        while at < size {
            let most = usize::try_from(size - at).unwrap_or(PIECE).min(PIECE);
            let piece = match file.piece(place, at, most).await {
                // It became shorter meanwhile; the size is promised already.
                Ok(p) if p.is_empty() => return Ok(Err(Refusal::Disk)),
                Ok(p) => p,
                Err(e) => return Ok(Err(e)),
            };
            t.say(&piece).await?;
            at += piece.len() as u64;
        }
        t.say(&[0]).await?;
        Ok(match t.heard().await? {
            true => Ok(()),
            false => Err(Refusal::Client(String::new())),
        })
    }
    .await;
    match r {
        Ok(Ok(())) => {
            file.end();
            Ok(true)
        }
        Ok(Err(why)) => {
            file.broken(why);
            Ok(false)
        }
        Err(Gone) => {
            file.broken(Refusal::NoAnswer);
            Err(Gone)
        }
    }
}

/// The folder that files go to, or `None`: the path is the one file's name.
async fn target(place: &Place, what: &Scp) -> Result<Option<Vec<String>>, Refusal> {
    let to = names(&what.path)?;
    match place.look(to.clone()).await {
        Ok(i) if i.folder => Ok(Some(to)),
        Ok(_) | Err(Refusal::NotFound) if !what.folder && !what.path.ends_with('/') => Ok(None),
        Ok(_) => Err(Refusal::NotFound),
        Err(e) => Err(e),
    }
}

async fn take<S: AsyncRead + AsyncWrite + Unpin>(
    t: &mut Talk<'_, S>,
    place: &Place,
    what: &Scp,
) -> Result<bool, Gone> {
    let folder = match target(place, what).await {
        Ok(f) => f,
        Err(e) => {
            t.error(words(&e)).await?;
            return Ok(false);
        }
    };
    t.say(&[0]).await?;
    let mut fine = true;
    loop {
        let line = match t.s.read_u8().await {
            // The end; before the first file, too.
            Err(_) => return Ok(fine),
            Ok(first) => t.line(first).await?,
        };
        let (size, name) = match record(&line) {
            Some(Record::File { size, name }) => (size, name),
            // Not kept: the time of a file here is when it came.
            Some(Record::Times) => {
                t.say(&[0]).await?;
                continue;
            }
            Some(Record::Folder) => {
                t.error("no folders over scp, use sftp").await?;
                return Ok(false);
            }
            // Its own warning or error: the client says that a file of its list is not coming.
            None if line[0] == 1 => {
                fine = false;
                continue;
            }
            None => {
                t.error("protocol error").await?;
                return Ok(false);
            }
        };
        let path = match &folder {
            Some(f) => [f.as_slice(), &[name]].concat().join("/"),
            None => what.path.clone(),
        };
        let file = match place.write(&path, Some(size)).await {
            Ok(f) => f,
            Err(e) => {
                // The client goes on with its next file.
                t.error(words(&e)).await?;
                fine = false;
                continue;
            }
        };
        fine &= one(t, file, size).await?;
    }
}

async fn one<S: AsyncRead + AsyncWrite + Unpin>(
    t: &mut Talk<'_, S>,
    mut file: crate::place::Writing,
    size: u64,
) -> Result<bool, Gone> {
    if t.say(&[0]).await.is_err() {
        file.broken(Refusal::NoAnswer);
        return Err(Gone);
    }
    let (mut at, mut bad) = (0, None);
    let mut buf = vec![0; PIECE];
    while at < size {
        let most = usize::try_from(size - at).unwrap_or(PIECE).min(PIECE);
        let n = match t.s.read(&mut buf[..most]).await {
            Ok(n) if n > 0 => n,
            _ => {
                file.broken(Refusal::NoAnswer);
                return Err(Gone);
            }
        };
        // After an error the rest is still on its way.
        if bad.is_none() {
            bad = file.piece(at, buf[..n].to_vec()).await.err();
        }
        at += n as u64;
    }
    let sent = matches!(t.s.read_u8().await, Ok(0));
    let r = match bad {
        None if sent => file.whole().await,
        Some(e) => {
            file.broken(e.clone());
            Err(e)
        }
        None => {
            file.broken(Refusal::Client(String::new()));
            Err(Refusal::Disk)
        }
    };
    match r {
        Ok(()) => t.say(&[0]).await.map(|()| true),
        Err(e) => t.error(words(&e)).await.map(|()| false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_is_exactly_scp() {
        let p = |c: &str| Scp::parse(c.as_bytes());
        let up = |path: &str, folder, times| {
            Some(Scp {
                upload: true,
                folder,
                times,
                path: path.into(),
            })
        };
        assert_eq!(p("scp -t fw.bin"), up("fw.bin", false, false));
        assert_eq!(p("scp -v -p -d -t -- -x"), up("-x", true, true));
        assert_eq!(p("scp -pdt '/a b/c'\\''d'"), up("/a b/c'd", true, true));
        assert_eq!(p("scp -t"), up(".", false, false));
        assert_eq!(p("scp -t \"a\\\"$HOME\""), up("a\"$HOME", false, false));
        // The signs of a shell are only letters of a name, and that name is refused later or doesn't exist.
        assert_eq!(p("scp -t a;id"), up("a;id", false, false));
        for bad in [
            "",
            "scp",
            "scp x",
            "scp -t -f x",
            "scp -S sh -t x",
            "scp -o ProxyCommand=id -t x",
            "scp -t a b",
            "scp -t a ; id",
            "scp -t 'a",
            "scp -t a\\",
            "/usr/bin/scp -t x",
            "SCP -t x",
            "sh -c 'scp -t x'",
            "id",
            "scp --help",
        ] {
            assert_eq!(p(bad), None, "{bad}");
        }
        assert_eq!(Scp::parse(b"scp -t \xff"), None);
        assert_eq!(Scp::parse(&[b' '; 5000]), None);
    }

    #[test]
    fn records() {
        let file = |size, name: &str| {
            Some(Record::File {
                size,
                name: name.into(),
            })
        };
        assert_eq!(record(b"C0644 12 a b"), file(12, "a b"));
        assert_eq!(record(b"T1 0 2 0"), Some(Record::Times));
        assert_eq!(record(b"D0755 0 x"), Some(Record::Folder));
        for bad in [
            &b""[..],
            b"C",
            b"C0644 12",
            b"C0999 1 a",
            b"C644 1 a",
            b"C0644 -1 a",
            b"C0644 99999999999999999999999 a",
            b"C0644 1 a/b",
            b"C0644 1 a\\b",
            b"C0644 1 ..",
            b"C0644  a",
            b"T1 0 2",
            b"T1 0 2 x",
            b"X",
            b"\xff",
        ] {
            assert_eq!(record(bad), None, "{bad:?}");
        }
    }
}
