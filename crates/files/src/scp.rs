//! The SCP back end of [`RemoteFs`] (SFTP-002): for devices that offer `scp` but no SFTP subsystem (routers,
//! switches, appliances).
//!
//! Every operation is one SSH exec channel running the classic rcp/SCP protocol on the device: `scp -f <path>` (the
//! device is the source: download, probe, read-back checksum) or `scp -t <path>` (the device is the sink: upload).
//! The channel is separate from the terminal's shell, so a failing SCP transfer only ever shows in the Files panel
//! (REG-017).
//!
//! Remote data is untrusted: every control line the device sends is read with a hard length cap and parsed strictly
//! (`C`/`D`/`E`/`T` records; four octal mode digits; a decimal size; a name that is not empty, `.`, `..`, has no `/`
//! and no control characters). File bytes are streamed in fixed-size chunks and never more than the size the record
//! announced. Every read and write has an idle timeout, and dropping a stream closes its channel (cancel).
//!
//! SSH exec carries one command string that the device's login shell parses, so the path argument is the only
//! variable part and is quoted for a POSIX shell ([`quote_path`]): plain words pass as they are (so `flash:/x.bin`
//! still reaches a router CLI unchanged), anything else is single-quoted with `'` written as `'\''`. Characters that
//! no single quoting keeps literal in every common login shell (control characters such as newlines, `\` for fish,
//! `!` for csh/tcsh history) are refused instead of sent, and so is a leading `-` (it would read as an option).
//!
//! What SCP can't do, and the integrity layer is told through [`Caps`]: no listing, no temporary name and no rename
//! (an upload is written straight onto its final name: in place), no remove, no times or modes after the fact, no
//! remote checksum command. A read-back over a second `scp -f` gives a real SHA-256 of what the device stored.
//! Downloads keep every local guarantee (temporary file, verify, then commit).

use crate::SftpIo;
use crate::remote::{
    Caps, DirList, ErrorKind, FsError, HashCap, Kind, Meta, NoHash, NoclobberCommit, RemoteFs,
    Seal, Sealed,
};
use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};

/// Longest control line accepted from the device (record or error message), newline included.
pub(crate) const MAX_LINE: usize = 4096 + 64;
/// Longest file name accepted in a record.
const MAX_NAME: usize = 1024;
/// Longest remote path sent to the device.
const MAX_PATH: usize = 4096;
/// Idle timeout for every protocol step and every chunk of file data.
pub(crate) const IO_TIMEOUT: Duration = Duration::from_secs(30);
/// The device's final answer after the last byte of an upload (it may be flushing to slow flash memory).
const COMMIT_TIMEOUT: Duration = Duration::from_secs(120);
/// The whole source handshake (ready, times, file record), whatever the device does byte by byte.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(60);
/// Opening the exec channel (and, for system ssh, starting the child).
const OPEN_TIMEOUT: Duration = Duration::from_secs(20);
/// Chunk for streaming file data.
pub(crate) const CHUNK: usize = 64 * 1024;
/// Records before the file record (`T` lines) accepted at most.
const MAX_PRELUDE: usize = 4;

/// A future that opens an exec channel (not `Send`: the Files engine runs on its own single-threaded runtime).
pub(crate) type OpenFuture<'a> =
    Pin<Box<dyn Future<Output = Result<Box<dyn SftpIo>, String>> + 'a>>;

/// Opens a new exec channel running `command` (already quoted) on the bound host and returns its stdin/stdout.
pub(crate) trait Opener {
    fn open(&self, command: String) -> OpenFuture<'_>;
}

// ---------------------------------------------------------------------------------------------------------------------
// The command line.

/// Quotes a remote path for the device's login shell (POSIX shells and device CLIs). `Err` (with the reason, for the
/// user) when the path can't be sent safely: empty, too long, a leading `-`, control characters, `\` or `!`.
#[cfg(test)]
pub(crate) fn quote_path(path: &str) -> Result<String, String> {
    quote_path_for(path, true)
}

/// Quotes like `quote_path`; with `posix` false (the server is Windows OpenSSH, whose `cmd.exe` or PowerShell doesn't follow
/// POSIX quoting) only plain paths are sent and everything that would need quoting is refused (review R1 S4).
pub(crate) fn quote_path_for(path: &str, posix: bool) -> Result<String, String> {
    if path.is_empty() {
        return Err("no remote path".into());
    }
    if path.len() > MAX_PATH {
        return Err("the remote path is too long".into());
    }
    if path.starts_with('-') {
        return Err("a remote path can't start with “-” (it would read as an option)".into());
    }
    if path.chars().any(char::is_control) {
        return Err(
            "the remote path contains a line break or another control character; SCP can't send it safely".into(),
        );
    }
    if path.contains('\\') || path.contains('!') {
        return Err(
            "the remote path contains “\\” or “!”, which some remote shells don't keep literal; SCP can't send it safely"
                .into(),
        );
    }
    // A leading `%` is quoted too: fish expands `%self` (review R1 S4).
    let plain = !path.starts_with('%')
        && path
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_@%+:,./-".contains(&b));
    if plain {
        Ok(path.to_string())
    } else if posix {
        Ok(format!("'{}'", path.replace('\'', r"'\''")))
    } else {
        Err(
            "this server runs Windows OpenSSH, whose command shell doesn't use POSIX quoting; over SCP only paths made of letters, digits and _@%+:,./- can be sent"
                .into(),
        )
    }
}

/// `scp -f <path>`: the device sends the file.
#[cfg(test)]
pub(crate) fn source_command(path: &str) -> Result<String, String> {
    source_command_for(path, true)
}

fn source_command_for(path: &str, posix: bool) -> Result<String, String> {
    Ok(format!("scp -f {}", quote_path_for(path, posix)?))
}

/// `scp -t <path>`: the device receives a file and writes it at `path`.
#[cfg(test)]
pub(crate) fn sink_command(path: &str) -> Result<String, String> {
    sink_command_for(path, true)
}

fn sink_command_for(path: &str, posix: bool) -> Result<String, String> {
    Ok(format!("scp -t {}", quote_path_for(path, posix)?))
}

// ---------------------------------------------------------------------------------------------------------------------
// Records.

/// One control record from the device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Record {
    /// `C<mode> <size> <name>`: a file follows.
    File { mode: u32, size: u64, name: String },
    /// `D<mode> 0 <name>`: a folder (recursive mode only; refused here).
    Dir { mode: u32, name: String },
    /// `E`: end of a folder.
    End,
    /// `T<mtime> <usec> <atime> <usec>`: times of the next file.
    Times { mtime: u64, atime: u64 },
}

/// Checks a name the device sent (untrusted): not empty, not `.`/`..`, no `/`, no control characters, UTF-8, bounded.
pub(crate) fn valid_name(name: &str) -> Result<(), String> {
    if name.is_empty() || name == "." || name == ".." {
        return Err("the device sent an empty or relative file name".into());
    }
    if name.len() > MAX_NAME {
        return Err("the device sent an over-long file name".into());
    }
    if name.contains('/') {
        return Err("the device sent a file name with “/” in it".into());
    }
    if name.chars().any(char::is_control) {
        return Err("the device sent a file name with control characters".into());
    }
    Ok(())
}

fn digits(s: &str, max: usize) -> Option<u64> {
    (!s.is_empty() && s.len() <= max && s.bytes().all(|b| b.is_ascii_digit()))
        .then(|| s.parse().ok())
        .flatten()
}

/// Parses one record line (without its newline). Strict: anything not exactly in the protocol's form is refused.
pub(crate) fn parse_record(line: &[u8]) -> Result<Record, String> {
    let bad = |what: &str| Err(format!("the device sent a malformed SCP {what}"));
    let text = std::str::from_utf8(line)
        .map_err(|_| "the device sent a record that isn't UTF-8".to_string())?;
    let Some(kind) = text.chars().next() else {
        return bad("record");
    };
    let rest = &text[1..];
    match kind {
        'C' | 'D' => {
            // Exactly four octal digits, one space, a decimal size, one space, the name (OpenSSH's sink rules).
            let (mode, after) = match (rest.get(..4), rest.get(4..)) {
                (Some(m), Some(a)) => (m, a),
                _ => return bad("file record"),
            };
            if !mode.bytes().all(|b| (b'0'..=b'7').contains(&b)) {
                return bad("file mode");
            }
            let mode = u32::from_str_radix(mode, 8).map_err(|_| "bad mode".to_string())?;
            let Some(after) = after.strip_prefix(' ') else {
                return bad("file record");
            };
            let Some((size, name)) = after.split_once(' ') else {
                return bad("file record");
            };
            let Some(size) = digits(size, 20) else {
                return bad("file size");
            };
            valid_name(name)?;
            if kind == 'C' {
                Ok(Record::File {
                    mode,
                    size,
                    name: name.to_string(),
                })
            } else {
                Ok(Record::Dir {
                    mode,
                    name: name.to_string(),
                })
            }
        }
        'E' if rest.is_empty() => Ok(Record::End),
        'T' => {
            let parts: Vec<&str> = rest.split(' ').collect();
            let [mt, mu, at, au] = parts.as_slice() else {
                return bad("time record");
            };
            let (Some(mtime), Some(mu), Some(atime), Some(au)) =
                (digits(mt, 20), digits(mu, 7), digits(at, 20), digits(au, 7))
            else {
                return bad("time record");
            };
            if mu >= 1_000_000 || au >= 1_000_000 {
                return bad("time record");
            }
            Ok(Record::Times { mtime, atime })
        }
        _ => bad("record"),
    }
}

/// A device message for display: control characters dropped, bounded, trimmed.
fn clean_message(raw: &[u8]) -> String {
    let text = String::from_utf8_lossy(raw);
    let mut out: String = text.chars().filter(|c| !c.is_control()).take(300).collect();
    out = out.trim().to_string();
    if out.is_empty() {
        "the device reported an SCP error".into()
    } else {
        out
    }
}

/// A device error as an [`FsError`]. [`ErrorKind::NotFound`] gates the only write done without asking, so it is
/// decided by the device's own words only: the path asked for is removed, and only the text after the
/// last `": "` counts. A path that itself says "not found" never turns "Permission denied" into "free" (review R1 M3).
pub(crate) fn device_error(message: String, path: &str) -> FsError {
    let mut words = message.clone();
    if !path.is_empty() {
        // The whole path only: removing its name too could cut the device's own words ("No such file").
        words = words.replace(path, "");
    }
    let tail = words
        .rsplit(": ")
        .next()
        .unwrap_or(&words)
        .trim()
        .trim_end_matches('.')
        .to_lowercase();
    let missing = [
        "no such file",
        "file not found",
        "not found",
        "does not exist",
        "file does not exist",
    ]
    .iter()
    .any(|p| tail.starts_with(p));
    FsError::new(
        if missing {
            ErrorKind::NotFound
        } else {
            ErrorKind::Other
        },
        message,
    )
}

const CLOSED: &str = "the device closed the SCP channel without answering (is SCP enabled on it?)";

async fn timed<T>(
    limit: Duration,
    what: &str,
    f: impl Future<Output = std::io::Result<T>>,
) -> Result<T, FsError> {
    match tokio::time::timeout(limit, f).await {
        Ok(Ok(v)) => Ok(v),
        Ok(Err(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => Err(FsError::other(CLOSED)),
        Ok(Err(e)) => Err(FsError::other(format!("SCP {what} failed: {e}"))),
        Err(_) => Err(FsError::other(format!(
            "the device didn't answer within {} s ({what})",
            limit.as_secs()
        ))),
    }
}

async fn read_byte<R: AsyncRead + Unpin + ?Sized>(
    io: &mut R,
    limit: Duration,
) -> Result<u8, FsError> {
    timed(limit, "read", io.read_u8()).await
}

/// Reads one line (up to and without `\n`), at most [`MAX_LINE`] bytes; longer lines are refused. One deadline for
/// the whole line, so a device dripping a byte at a time can't hold it open (review R1 S1).
pub(crate) async fn read_line<R: AsyncRead + Unpin + ?Sized>(
    io: &mut R,
) -> Result<Vec<u8>, FsError> {
    let read = async {
        let mut line = Vec::with_capacity(128);
        loop {
            let b = io.read_u8().await?;
            if b == b'\n' {
                return Ok(line);
            }
            if line.len() + 1 >= MAX_LINE {
                return Err(std::io::Error::other(
                    "the device sent an over-long SCP control line",
                ));
            }
            line.push(b);
        }
    };
    timed(IO_TIMEOUT, "control line", read).await
}

/// Reads the device's one-byte answer: 0 = OK; 1 (warning) and 2 (fatal) are followed by a message line.
pub(crate) async fn read_ack<R: AsyncRead + Unpin + ?Sized>(
    io: &mut R,
    limit: Duration,
) -> Result<(), FsError> {
    match read_byte(io, limit).await? {
        0 => Ok(()),
        1 | 2 => {
            let msg = read_line(io).await?;
            Err(device_error(clean_message(&msg), ""))
        }
        _ => Err(FsError::other("the device sent an unexpected SCP answer")),
    }
}

async fn send<W: AsyncWrite + Unpin + ?Sized>(io: &mut W, bytes: &[u8]) -> Result<(), FsError> {
    timed(IO_TIMEOUT, "write", async {
        io.write_all(bytes).await?;
        io.flush().await
    })
    .await
}

/// The file the device is about to send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Offered {
    pub mode: u32,
    pub size: u64,
    pub mtime: Option<u64>,
}

/// Source handshake on an `scp -f` channel: says "ready", reads (and acknowledges) times, stops at the file record.
/// The data hasn't been asked for yet: the caller acknowledges the record to start it ([`start_data`]) or drops the
/// stream.
pub(crate) async fn offered<S: AsyncRead + AsyncWrite + Unpin + ?Sized>(
    io: &mut S,
    path: &str,
) -> Result<Offered, FsError> {
    match tokio::time::timeout(HANDSHAKE_TIMEOUT, offered_inner(io, path)).await {
        Ok(r) => r,
        Err(_) => Err(FsError::other(format!(
            "the device didn't finish the SCP handshake within {} s",
            HANDSHAKE_TIMEOUT.as_secs()
        ))),
    }
}

async fn offered_inner<S: AsyncRead + AsyncWrite + Unpin + ?Sized>(
    io: &mut S,
    path: &str,
) -> Result<Offered, FsError> {
    send(io, &[0]).await?;
    let mut mtime = None;
    for _ in 0..=MAX_PRELUDE {
        let first = read_byte(io, IO_TIMEOUT).await?;
        if first == 1 || first == 2 {
            let msg = read_line(io).await?;
            return Err(device_error(clean_message(&msg), path));
        }
        let mut line = vec![first];
        line.extend(read_line(io).await?);
        match parse_record(&line).map_err(FsError::other)? {
            Record::Times { mtime: m, .. } => {
                mtime = Some(m);
                send(io, &[0]).await?;
            }
            Record::File { mode, size, .. } => return Ok(Offered { mode, size, mtime }),
            Record::Dir { .. } => {
                return Err(FsError::other(
                    "that's a folder; SCP mode copies single files",
                ));
            }
            Record::End => return Err(FsError::other("the device sent no file")),
        }
    }
    Err(FsError::other(
        "the device sent too many SCP records before the file",
    ))
}

/// Acknowledges the file record: the device starts sending exactly `size` bytes.
pub(crate) async fn start_data<S: AsyncWrite + Unpin + ?Sized>(io: &mut S) -> Result<(), FsError> {
    send(io, &[0]).await
}

/// After the last data byte of a download: the device's status byte, then our final acknowledgement.
pub(crate) async fn end_data<S: AsyncRead + AsyncWrite + Unpin + ?Sized>(
    io: &mut S,
) -> Result<(), FsError> {
    read_ack(io, IO_TIMEOUT).await?;
    send(io, &[0]).await?;
    let _ = io.shutdown().await;
    Ok(())
}

/// Sink handshake on an `scp -t` channel: waits for "ready", announces the file, waits for the go-ahead.
pub(crate) async fn announce<S: AsyncRead + AsyncWrite + Unpin + ?Sized>(
    io: &mut S,
    name: &str,
    size: u64,
    mode: u32,
) -> Result<(), FsError> {
    valid_name(name).map_err(|_| FsError::other("this file name can't be sent over SCP"))?;
    read_ack(io, IO_TIMEOUT).await?;
    send(
        io,
        format!("C{:04o} {size} {name}\n", mode & 0o777).as_bytes(),
    )
    .await?;
    read_ack(io, IO_TIMEOUT).await
}

// ---------------------------------------------------------------------------------------------------------------------
// Streams.

/// An idle deadline that moves on with every bit of progress.
struct Idle(Pin<Box<tokio::time::Sleep>>);

impl Idle {
    fn new() -> Idle {
        Idle(Box::pin(tokio::time::sleep(IO_TIMEOUT)))
    }
    fn progressed(&mut self) {
        self.0
            .as_mut()
            .reset(tokio::time::Instant::now() + IO_TIMEOUT);
    }
    /// Called when the inner stream is pending: `Err` once the device was silent for too long.
    fn check(&mut self, cx: &mut Context<'_>) -> std::io::Result<()> {
        match self.0.as_mut().poll(cx) {
            Poll::Ready(()) => Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                format!("the device stalled for {} s", IO_TIMEOUT.as_secs()),
            )),
            Poll::Pending => Ok(()),
        }
    }
}

/// The data of one file the device is sending: exactly the announced size, then end of file.
pub(crate) struct ScpReader {
    io: Box<dyn SftpIo>,
    left: u64,
    scratch: Vec<u8>,
    idle: Idle,
}

impl ScpReader {
    fn new(io: Box<dyn SftpIo>, size: u64) -> ScpReader {
        ScpReader {
            io,
            left: size,
            scratch: vec![0; CHUNK],
            idle: Idle::new(),
        }
    }
}

impl AsyncRead for ScpReader {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        let this = &mut *self;
        if this.left == 0 || buf.remaining() == 0 {
            return Poll::Ready(Ok(()));
        }
        let want = (buf.remaining() as u64).min(this.left).min(CHUNK as u64) as usize;
        let mut tmp = ReadBuf::new(&mut this.scratch[..want]);
        match Pin::new(&mut this.io).poll_read(cx, &mut tmp) {
            Poll::Ready(Ok(())) => {
                let n = tmp.filled().len();
                if n == 0 {
                    return Poll::Ready(Err(std::io::Error::new(
                        std::io::ErrorKind::UnexpectedEof,
                        "the device ended the transfer early",
                    )));
                }
                buf.put_slice(tmp.filled());
                this.left -= n as u64;
                this.idle.progressed();
                Poll::Ready(Ok(()))
            }
            Poll::Ready(Err(e)) => Poll::Ready(Err(e)),
            Poll::Pending => match this.idle.check(cx) {
                Ok(()) => Poll::Pending,
                Err(e) => Poll::Ready(Err(e)),
            },
        }
    }
}

/// The data of one file sent to the device: never more than the announced size.
pub(crate) struct ScpWriter {
    io: Box<dyn SftpIo>,
    left: u64,
    written: u64,
    idle: Idle,
}

impl AsyncWrite for ScpWriter {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        let this = &mut *self;
        if buf.is_empty() {
            return Poll::Ready(Ok(0));
        }
        if this.left == 0 {
            return Poll::Ready(Err(std::io::Error::other(
                "more bytes than the SCP record announced (the local file grew)",
            )));
        }
        let n = (buf.len() as u64).min(this.left) as usize;
        match Pin::new(&mut this.io).poll_write(cx, &buf[..n]) {
            Poll::Ready(Ok(w)) => {
                this.left -= w as u64;
                this.written += w as u64;
                this.idle.progressed();
                Poll::Ready(Ok(w))
            }
            Poll::Ready(Err(e)) => Poll::Ready(Err(e)),
            Poll::Pending => match this.idle.check(cx) {
                Ok(()) => Poll::Pending,
                Err(e) => Poll::Ready(Err(e)),
            },
        }
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.io).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.io).poll_shutdown(cx)
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// The back end.

pub(crate) struct ScpFs<'a> {
    opener: &'a dyn Opener,
    /// The server's exec shell follows POSIX quoting (false: Windows OpenSSH; only plain paths are sent).
    posix: bool,
}

impl<'a> ScpFs<'a> {
    pub fn new(opener: &'a dyn Opener) -> ScpFs<'a> {
        ScpFs {
            opener,
            posix: true,
        }
    }

    /// The server said it is Windows OpenSSH: paths that need quoting are refused instead of quoted.
    pub fn windows_server(mut self) -> ScpFs<'a> {
        self.posix = false;
        self
    }

    async fn open(&self, command: String) -> Result<Box<dyn SftpIo>, FsError> {
        match tokio::time::timeout(OPEN_TIMEOUT, self.opener.open(command)).await {
            Ok(Ok(io)) => Ok(io),
            Ok(Err(e)) => Err(FsError::other(format!(
                "couldn't start SCP on the device: {e}"
            ))),
            Err(_) => Err(FsError::other("the SCP channel didn't open in time")),
        }
    }

    /// Opens `scp -f path` and reads up to the file record.
    async fn source(&self, path: &str) -> Result<(Box<dyn SftpIo>, Offered), FsError> {
        let cmd = source_command_for(path, self.posix).map_err(unsendable)?;
        let mut io = self.open(cmd).await?;
        let offered = offered(&mut io, path).await?;
        Ok((io, offered))
    }

    async fn probe(&self, path: &str) -> Result<Meta, FsError> {
        let (io, o) = self.source(path).await?;
        // Nothing was asked for yet: closing the channel ends the device's scp.
        drop(io);
        Ok(Meta {
            kind: Kind::File,
            size: Some(o.size),
            mtime: o.mtime.and_then(|m| u32::try_from(m).ok()),
            permissions: Some(o.mode),
            uid: None,
            gid: None,
            version: None,
        })
    }

    /// SHA-256 of what the device sends for `path` (a second `scp -f`, streamed, nothing stored).
    async fn read_back(&self, path: &str) -> Result<String, NoHash> {
        use sha2::Digest;
        let this_file = |e: FsError| NoHash::ThisFile(format!("read-back over SCP failed: {e}"));
        let (io, o) = self.source(path).await.map_err(this_file)?;
        let mut io = io;
        start_data(&mut io).await.map_err(this_file)?;
        let mut reader = ScpReader::new(io, o.size);
        let mut h = sha2::Sha256::new();
        let mut buf = vec![0u8; CHUNK];
        loop {
            let n = reader
                .read(&mut buf)
                .await
                .map_err(|e| this_file(FsError::other(e.to_string())))?;
            if n == 0 {
                break;
            }
            h.update(&buf[..n]);
        }
        end_data(&mut reader.io).await.map_err(this_file)?;
        Ok(crate::hex(&h.finalize()))
    }
}

fn unsupported(what: &str) -> FsError {
    FsError::new(
        ErrorKind::Unsupported,
        format!("SCP can't {what} (this device has no SFTP)"),
    )
}

/// A path or name that can't be sent safely: refused before any channel opens (never read as "free" or "missing").
fn unsendable(reason: String) -> FsError {
    FsError::new(ErrorKind::Unsupported, reason)
}

/// The last component of a remote path (`flash:/a.bin` → `a.bin`, `flash:a.bin` → `a.bin`).
pub(crate) fn file_name(path: &str) -> &str {
    match path.rsplit_once('/') {
        // A POSIX path: everything after the last slash (a colon in a name is part of the name).
        Some((_, tail)) => tail,
        // A device path without a slash (`flash:image.bin`).
        None => path.rsplit(':').next().unwrap_or(path),
    }
}

impl RemoteFs for ScpFs<'_> {
    type Reader = ScpReader;
    type Handle = ScpWriter;

    fn caps(&self) -> Caps {
        Caps {
            exclusive_create: false,
            verify_by_handle: false,
            noclobber_commit: NoclobberCommit::None,
            atomic_replace: false,
            // A read-back over a second channel (not a server-side command).
            hash: HashCap::Sha256,
            exact_mtime: false,
            set_mtime: false,
            set_mode: false,
            lstat: false,
            concurrent_ops: true,
            utf8_names: true,
            in_place_new: true,
            staged_upload: false,
            implicit_folders: false,
            read_from: false,
        }
    }

    async fn canonicalize(&self, path: &str) -> Result<String, FsError> {
        Ok(path.to_string())
    }

    async fn list(&self, _path: &str) -> Result<DirList, FsError> {
        Err(unsupported("list folders"))
    }

    async fn stat(&self, path: &str) -> Result<Meta, FsError> {
        self.probe(path).await
    }

    async fn lstat(&self, path: &str) -> Result<Meta, FsError> {
        // SCP follows links; the device can't say whether a name is one.
        self.probe(path).await
    }

    async fn exists(&self, path: &str) -> Result<bool, FsError> {
        match self.probe(path).await {
            Ok(_) => Ok(true),
            Err(e) if e.kind == ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e),
        }
    }

    async fn open_read(&self, path: &str) -> Result<ScpReader, FsError> {
        let (mut io, o) = self.source(path).await?;
        start_data(&mut io).await?;
        Ok(ScpReader::new(io, o.size))
    }

    async fn finish_read(&self, reader: &mut ScpReader) -> Result<(), FsError> {
        if reader.left != 0 {
            return Err(FsError::other("the SCP download ended early"));
        }
        end_data(&mut reader.io).await
    }

    async fn create_temp(&self, _path: &str, _mode: Option<u32>) -> Result<ScpWriter, FsError> {
        Err(unsupported("write a temporary file and rename it"))
    }

    async fn create_direct(
        &self,
        path: &str,
        size: u64,
        mode: Option<u32>,
    ) -> Result<ScpWriter, FsError> {
        let cmd = sink_command_for(path, self.posix).map_err(unsendable)?;
        let name = file_name(path);
        valid_name(name).map_err(|_| unsendable("this file name can't be sent over SCP".into()))?;
        let mut io = self.open(cmd).await?;
        announce(&mut io, name, size, mode.unwrap_or(0o644)).await?;
        Ok(ScpWriter {
            io,
            left: size,
            written: 0,
            idle: Idle::new(),
        })
    }

    async fn finish(&self, handle: &mut ScpWriter) -> Result<u64, FsError> {
        if handle.left != 0 {
            return Err(FsError::other(format!(
                "the upload stopped {} bytes short",
                handle.left
            )));
        }
        send(&mut handle.io, &[0]).await?;
        // The device answers once it has written (and closed) the file.
        read_ack(&mut handle.io, COMMIT_TIMEOUT).await?;
        Ok(handle.written)
    }

    async fn seal(
        &self,
        handle: &mut ScpWriter,
        _path: &str,
        _seal: Seal,
    ) -> Result<Sealed, FsError> {
        // End of input: the device's scp exits. Wait (bounded) for it to close its side.
        let _ = tokio::time::timeout(Duration::from_secs(10), handle.io.shutdown()).await;
        let mut sink = [0u8; 512];
        let drain = async {
            let mut total = 0usize;
            while let Ok(n) = handle.io.read(&mut sink).await {
                total += n;
                if n == 0 || total > 64 * 1024 {
                    break;
                }
            }
        };
        let _ = tokio::time::timeout(Duration::from_secs(10), drain).await;
        // Times and modes can't be set after the fact over SCP.
        Ok(Sealed::default())
    }

    async fn abort(&self, handle: &mut ScpWriter) {
        let _ = tokio::time::timeout(Duration::from_secs(2), handle.io.shutdown()).await;
    }

    async fn commit_free(&self, _from: &str, _to: &str) -> Result<bool, FsError> {
        Ok(false)
    }

    async fn commit_replace(&self, _from: &str, _to: &str) -> Result<bool, FsError> {
        Ok(false)
    }

    async fn rename(&self, _from: &str, _to: &str) -> Result<(), FsError> {
        Err(unsupported("rename files"))
    }

    async fn remove(&self, _path: &str) -> Result<(), FsError> {
        Err(unsupported("delete files"))
    }

    async fn rmdir(&self, _path: &str) -> Result<(), FsError> {
        Err(unsupported("delete folders"))
    }

    async fn mkdir(&self, _path: &str) -> Result<(), FsError> {
        Err(unsupported("create folders"))
    }

    async fn set_mode(&self, _path: &str, _mode: u32) -> Result<(), FsError> {
        Err(unsupported("change permissions"))
    }

    fn hash<'s>(
        &'s self,
        path: &'s str,
        limit: Duration,
    ) -> Result<impl Future<Output = Result<String, NoHash>> + 's, NoHash> {
        Ok(crate::remote::within(limit, self.read_back(path)))
    }

    async fn close(&self) {}
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[test]
    fn plain_paths_pass_unquoted_and_others_are_single_quoted() {
        assert_eq!(quote_path("/tmp/a.bin").unwrap(), "/tmp/a.bin");
        assert_eq!(quote_path("flash:/c2960.bin").unwrap(), "flash:/c2960.bin");
        assert_eq!(quote_path("a b").unwrap(), "'a b'");
        assert_eq!(quote_path("it's").unwrap(), r"'it'\''s'");
        assert_eq!(quote_path("$(rm -rf ~)").unwrap(), "'$(rm -rf ~)'");
        assert_eq!(quote_path("`id`;x").unwrap(), "'`id`;x'");
        assert_eq!(quote_path("ü.txt").unwrap(), "'ü.txt'");
        assert_eq!(quote_path("A=1").unwrap(), "'A=1'");
        assert_eq!(
            source_command("/x/y z").unwrap(),
            "scp -f '/x/y z'".to_string()
        );
        assert_eq!(sink_command("/x/y").unwrap(), "scp -t /x/y");
    }

    #[test]
    fn unsafe_paths_are_refused() {
        for p in [
            "",
            "-oProxyCommand=x",
            "a\nb",
            "a\rb",
            "a\tb",
            "a\0b",
            "a\\'b",
            "a!b",
            "x\u{1b}[2J",
        ] {
            assert!(quote_path(p).is_err(), "{p:?} must be refused");
        }
        assert!(quote_path(&"a".repeat(MAX_PATH + 1)).is_err());
    }

    /// The quoted word reaches the program unchanged in every POSIX-family shell on this machine (the shells SSH
    /// servers hand exec commands to), with nothing expanded or run.
    #[test]
    fn quoted_paths_are_literal_in_real_shells() {
        let hostile = [
            "plain.bin",
            "with space.bin",
            "it's quoted.bin",
            "semi;colon.bin",
            "$(touch PWNED).bin",
            "`touch PWNED`.bin",
            "dollar $HOME and ${PATH}.bin",
            "glob*?[a].bin",
            "pipe|amp&lt<gt>.bin",
            "hash #comment.bin",
            "tilde~.bin",
            "ü-ñ-日本.bin",
            "'\"'\"mixed\"'.bin",
        ];
        let dir = std::env::temp_dir().join(format!("myxterm-scp-quote-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let shells = [
            "/bin/sh",
            "/bin/bash",
            "/bin/zsh",
            "/bin/dash",
            "/bin/ksh",
            "/bin/tcsh",
            "/bin/csh",
            "/usr/bin/fish",
            "/opt/homebrew/bin/fish",
            "/usr/local/bin/fish",
        ];
        let mut tried = 0;
        for sh in shells.iter().filter(|s| std::path::Path::new(s).exists()) {
            tried += 1;
            for name in hostile {
                let cmd = format!("printf '[%s]' {}", quote_path(name).unwrap());
                let out = std::process::Command::new(sh)
                    .arg("-c")
                    .arg(&cmd)
                    .current_dir(&dir)
                    .output()
                    .unwrap();
                assert_eq!(
                    String::from_utf8_lossy(&out.stdout),
                    format!("[{name}]"),
                    "{sh} changed {name:?}"
                );
            }
        }
        assert!(!dir.join("PWNED").exists(), "a remote shell ran a name");
        let _ = std::fs::remove_dir_all(&dir);
        if tried == 0 {
            eprintln!(
                "no POSIX shell on this machine (Windows); quoting checked by the unit tests only"
            );
        }
    }

    #[test]
    fn records_parse_strictly() {
        assert_eq!(
            parse_record(b"C0644 12 a b.txt").unwrap(),
            Record::File {
                mode: 0o644,
                size: 12,
                name: "a b.txt".into()
            }
        );
        assert_eq!(
            parse_record(b"D0755 0 dir").unwrap(),
            Record::Dir {
                mode: 0o755,
                name: "dir".into()
            }
        );
        assert_eq!(parse_record(b"E").unwrap(), Record::End);
        assert_eq!(
            parse_record(b"T1700000000 0 1700000001 999999").unwrap(),
            Record::Times {
                mtime: 1_700_000_000,
                atime: 1_700_000_001
            }
        );
        assert_eq!(
            parse_record(&format!("C0600 {} big", u64::MAX).into_bytes()).unwrap(),
            Record::File {
                mode: 0o600,
                size: u64::MAX,
                name: "big".into()
            }
        );
        for bad in [
            &b""[..],
            b"C644 1 x",
            b"C0648 1 x",
            b"C0644 x",
            b"C0644  1 x",
            b"C0644 -1 x",
            b"C0644 +1 x",
            b"C0644 1",
            b"C0644 1 ",
            b"C0644 1 .",
            b"C0644 1 ..",
            b"C0644 1 ../../etc/passwd",
            b"C0644 1 /etc/passwd",
            b"C0644 1 a/b",
            b"C0644 1 a\rb",
            b"C0644 1 a\x1bb",
            b"C0644 1 a\x7fb",
            b"C0644 99999999999999999999 x",
            b"C0644 123456789012345678901 x",
            b"C0644 1 \xff\xfe",
            b"E0",
            b"T1 0 1",
            b"T1 1000000 1 0",
            b"Tx 0 1 0",
            b"X0644 1 x",
        ] {
            assert!(
                parse_record(bad).is_err(),
                "{:?} must be refused",
                String::from_utf8_lossy(bad)
            );
        }
        assert!(parse_record(format!("C0644 1 {}", "n".repeat(MAX_NAME + 1)).as_bytes()).is_err());
    }

    // ---- The protocol against scripted (hostile) devices ----

    /// What a scripted device does on its side of the channel.
    type Script =
        Box<dyn FnOnce(tokio::io::DuplexStream) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send>;

    struct Scripted {
        scripts: Mutex<Vec<Script>>,
        commands: Arc<Mutex<Vec<String>>>,
    }

    impl Scripted {
        fn new(scripts: Vec<Script>) -> Scripted {
            Scripted {
                scripts: Mutex::new(scripts.into_iter().rev().collect()),
                commands: Arc::default(),
            }
        }
    }

    impl Opener for Scripted {
        fn open(&self, command: String) -> OpenFuture<'_> {
            self.commands.lock().unwrap().push(command);
            let script = self.scripts.lock().unwrap().pop();
            Box::pin(async move {
                let script = script.ok_or("no more scripted channels")?;
                let (ours, theirs) = tokio::io::duplex(256 * 1024);
                tokio::spawn(script(theirs));
                Ok(Box::new(ours) as Box<dyn SftpIo>)
            })
        }
    }

    fn script<F, Fut>(f: F) -> Script
    where
        F: FnOnce(tokio::io::DuplexStream) -> Fut + Send + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        Box::new(move |s| Box::pin(f(s)))
    }

    /// A device that sends `reply` after our first "ready" byte, ends its output, then reads whatever comes until EOF.
    fn sends(reply: Vec<u8>) -> Script {
        script(move |mut s| async move {
            let _ = s.read_u8().await;
            let _ = s.write_all(&reply).await;
            let _ = s.shutdown().await;
            let mut sink = Vec::new();
            let _ = s.read_to_end(&mut sink).await;
        })
    }

    fn rt() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
    }

    fn download_with(reply: Vec<u8>) -> Result<Vec<u8>, String> {
        rt().block_on(async {
            let dev = Scripted::new(vec![sends(reply)]);
            let fs = ScpFs::new(&dev);
            let mut r = fs.open_read("/f").await.map_err(String::from)?;
            let mut out = Vec::new();
            r.read_to_end(&mut out).await.map_err(|e| e.to_string())?;
            fs.finish_read(&mut r).await.map_err(String::from)?;
            Ok(out)
        })
    }

    #[test]
    fn a_well_formed_download_streams_exactly_the_announced_bytes() {
        let mut reply = b"T1700000000 0 1700000000 0\nC0644 5 f\nhello\0".to_vec();
        // The scripted device doesn't wait for our acks between steps; the bytes after the file are never read.
        reply.extend_from_slice(b"C0644 3 extra\nabc\0");
        assert_eq!(download_with(reply).unwrap(), b"hello");
    }

    #[test]
    fn hostile_device_replies_are_refused() {
        let cases: Vec<(&str, Vec<u8>, &str)> = vec![
            (
                "traversal name",
                b"C0644 5 ../../x\nhello\0".to_vec(),
                "“/”",
            ),
            ("dot-dot name", b"C0644 5 ..\nhello\0".to_vec(), "relative"),
            ("absolute name", b"C0644 5 /etc/x\nhello\0".to_vec(), "“/”"),
            (
                "control chars",
                b"C0644 5 a\x1b[2Jb\nhello\0".to_vec(),
                "control",
            ),
            ("bad mode", b"C9999 5 x\nhello\0".to_vec(), "mode"),
            ("bad size", b"C0644 5x x\nhello\0".to_vec(), "size"),
            ("short data", b"C0644 10 x\nhello".to_vec(), "early"),
            (
                "error after data",
                b"C0644 5 x\nhello\x02disk on fire\n".to_vec(),
                "disk on fire",
            ),
            (
                "garbage status",
                b"C0644 5 x\nhello\x07".to_vec(),
                "unexpected",
            ),
            ("folder", b"D0755 0 d\n".to_vec(), "folder"),
            (
                "not found",
                b"\x01scp: /f: No such file or directory\n".to_vec(),
                "No such file",
            ),
            (
                "fatal",
                b"\x02scp: ambiguous target\n".to_vec(),
                "ambiguous",
            ),
            ("unknown record", b"Z0644 5 x\n".to_vec(), "malformed"),
            ("silence then EOF", Vec::new(), "closed the SCP channel"),
            (
                "too many times",
                b"T1 0 1 0\nT1 0 1 0\nT1 0 1 0\nT1 0 1 0\nT1 0 1 0\nT1 0 1 0\n".to_vec(),
                "too many",
            ),
        ];
        for (what, reply, expect) in cases {
            let err = download_with(reply).expect_err(what);
            assert!(err.contains(expect), "{what}: {err}");
        }
        // An endless control line stops at the cap instead of filling memory.
        let mut endless = b"C0644 1 ".to_vec();
        endless.extend(std::iter::repeat_n(b'a', MAX_LINE * 2));
        let err = download_with(endless).expect_err("over-long line");
        assert!(err.contains("over-long"), "{err}");
    }

    #[test]
    fn a_device_message_is_cleaned_before_display() {
        let err = download_with(b"\x01scp: \x1b[31mred\x1b[0m\x07 alert\n".to_vec()).unwrap_err();
        assert!(!err.chars().any(char::is_control), "{err:?}");
        assert!(err.contains("red"), "{err}");
    }

    #[test]
    fn a_silent_device_times_out() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .start_paused(true)
            .build()
            .unwrap();
        let err = rt.block_on(async {
            let dev = Scripted::new(vec![script(|s| async move {
                // Keeps the channel open and never answers.
                std::future::pending::<()>().await;
                drop(s);
            })]);
            let fs = ScpFs::new(&dev);
            fs.open_read("/f").await.err().unwrap()
        });
        assert!(err.message.contains("didn't answer"), "{err}");
    }

    #[test]
    fn a_device_that_stalls_mid_file_times_out() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .start_paused(true)
            .build()
            .unwrap();
        let err = rt.block_on(async {
            let dev = Scripted::new(vec![script(|mut s| async move {
                let _ = s.read_u8().await;
                let _ = s.write_all(b"C0644 100 x\n").await;
                let _ = s.read_u8().await;
                let _ = s.write_all(b"only ten b").await;
                std::future::pending::<()>().await;
            })]);
            let fs = ScpFs::new(&dev);
            let mut r = fs.open_read("/f").await.unwrap();
            let mut out = Vec::new();
            r.read_to_end(&mut out).await.unwrap_err()
        });
        assert_eq!(err.kind(), std::io::ErrorKind::TimedOut, "{err}");
    }

    #[test]
    fn an_upload_speaks_the_sink_protocol_and_never_sends_more_than_announced() {
        let got = Arc::new(Mutex::new(Vec::<u8>::new()));
        let seen = got.clone();
        let dev = Scripted::new(vec![script(move |mut s| async move {
            s.write_all(&[0]).await.unwrap();
            let mut all = Vec::new();
            // C line
            loop {
                let b = s.read_u8().await.unwrap();
                all.push(b);
                if b == b'\n' {
                    break;
                }
            }
            s.write_all(&[0]).await.unwrap();
            let mut data = vec![0u8; 6];
            s.read_exact(&mut data).await.unwrap();
            all.extend_from_slice(&data);
            s.write_all(&[0]).await.unwrap();
            let mut rest = Vec::new();
            let _ = s.read_to_end(&mut rest).await;
            all.extend(rest);
            *seen.lock().unwrap() = all;
        })]);
        let commands = dev.commands.clone();
        rt().block_on(async {
            let fs = ScpFs::new(&dev);
            let mut w = fs
                .create_direct("/up/it's here.bin", 5, Some(0o600))
                .await
                .unwrap();
            w.write_all(b"12345").await.unwrap();
            assert!(w.write_all(b"6").await.is_err(), "past the announced size");
            assert_eq!(fs.finish(&mut w).await.unwrap(), 5);
            let sealed = fs.seal(&mut w, "/up/x", Seal::default()).await;
            assert_eq!(sealed.unwrap(), Sealed::default());
        });
        assert_eq!(&*got.lock().unwrap(), b"C0600 5 it's here.bin\n12345\0");
        assert_eq!(
            commands.lock().unwrap().as_slice(),
            [r"scp -t '/up/it'\''s here.bin'".to_string()]
        );
    }

    #[test]
    fn a_refused_upload_reports_the_devices_words() {
        let dev = Scripted::new(vec![script(|mut s| async move {
            s.write_all(&[0]).await.unwrap();
            let mut line = Vec::new();
            loop {
                let b = s.read_u8().await.unwrap();
                if b == b'\n' {
                    break;
                }
                line.push(b);
            }
            s.write_all(b"\x01scp: /ro/x: Read-only file system\n")
                .await
                .unwrap();
        })]);
        let err = rt().block_on(async {
            ScpFs::new(&dev)
                .create_direct("/ro/x", 1, None)
                .await
                .err()
                .unwrap()
        });
        assert!(err.message.contains("Read-only"), "{err}");
    }

    #[test]
    fn an_unsafe_name_never_opens_a_channel() {
        let dev = Scripted::new(vec![]);
        let commands = dev.commands.clone();
        rt().block_on(async {
            let fs = ScpFs::new(&dev);
            assert!(fs.create_direct("/x/a\nrm -rf ~", 1, None).await.is_err());
            assert!(fs.open_read("-oProxyCommand=sh").await.is_err());
            assert!(fs.stat("/x/a!b").await.is_err());
        });
        assert!(commands.lock().unwrap().is_empty());
    }

    #[test]
    fn probes_tell_missing_files_apart() {
        let dev = Scripted::new(vec![
            sends(b"\x01scp: /nope: No such file or directory\n".to_vec()),
            sends(b"%Error opening flash:/nope (File not found)\n".to_vec()),
            sends(b"\x01scp: /d: not a regular file\n".to_vec()),
            sends(b"C0640 42 there\n".to_vec()),
        ]);
        rt().block_on(async {
            let fs = ScpFs::new(&dev);
            assert_eq!(
                fs.lstat("/nope").await.unwrap_err().kind,
                ErrorKind::NotFound
            );
            // A CLI that answers outside the protocol is never read as "free".
            assert_eq!(
                fs.lstat("flash:/nope").await.unwrap_err().kind,
                ErrorKind::Other
            );
            assert_eq!(fs.lstat("/d").await.unwrap_err().kind, ErrorKind::Other);
            let m = fs.stat("/there").await.unwrap();
            assert_eq!(
                (m.size, m.permissions, m.kind),
                (Some(42), Some(0o640), Kind::File)
            );
        });
    }

    #[test]
    fn a_path_that_says_not_found_never_makes_an_error_read_as_free() {
        let cases = [
            (
                "scp: /backup/not found/x.cfg: Permission denied",
                "/backup/not found/x.cfg",
                ErrorKind::Other,
            ),
            (
                "scp: /does not exist.txt: Permission denied",
                "/does not exist.txt",
                ErrorKind::Other,
            ),
            (
                "scp: /a/No such file: Permission denied",
                "/a/No such file",
                ErrorKind::Other,
            ),
            (
                "scp: /a/No such file: No such file or directory",
                "/a/No such file",
                ErrorKind::NotFound,
            ),
            (
                "scp: /x: No such file or directory",
                "/x",
                ErrorKind::NotFound,
            ),
            ("scp: /x: not a regular file", "/x", ErrorKind::Other),
            ("scp: /x: Connection timed out", "/x", ErrorKind::Other),
            (
                "flash:/x.bin: File not found",
                "flash:/x.bin",
                ErrorKind::NotFound,
            ),
        ];
        for (message, path, kind) in cases {
            assert_eq!(device_error(message.into(), path).kind, kind, "{message}");
        }
    }

    #[test]
    fn windows_servers_get_plain_paths_only() {
        assert_eq!(quote_path_for("/tmp/x.bin", false).unwrap(), "/tmp/x.bin");
        for p in ["a b", "a&b", "it's", "%PATH%x", "ü"] {
            assert!(quote_path_for(p, false).is_err(), "{p:?}");
        }
        // fish expands a leading %: quoted for POSIX shells.
        assert_eq!(quote_path("%self").unwrap(), "'%self'");
    }

    #[test]
    fn a_dripping_device_cant_hold_a_control_line_open() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .start_paused(true)
            .build()
            .unwrap();
        let err = rt.block_on(async {
            let dev = Scripted::new(vec![script(|mut s| async move {
                let _ = s.read_u8().await;
                // One byte every 20 s: each byte alone is within the idle timeout.
                for b in b"C0644 5 slow-name-that-never-ends".iter().cycle() {
                    if s.write_all(&[*b]).await.is_err() {
                        break;
                    }
                    tokio::time::sleep(Duration::from_secs(20)).await;
                }
            })]);
            let started = tokio::time::Instant::now();
            let err = ScpFs::new(&dev).stat("/f").await.unwrap_err();
            (err, started.elapsed())
        });
        assert!(err.1 <= Duration::from_secs(61), "{:?}", err.1);
        assert!(err.0.message.contains("didn't"), "{}", err.0);
    }

    #[test]
    fn file_names_of_device_paths() {
        assert_eq!(file_name("/a/b.bin"), "b.bin");
        assert_eq!(file_name("flash:/b.bin"), "b.bin");
        assert_eq!(file_name("flash:b.bin"), "b.bin");
        assert_eq!(file_name("b.bin"), "b.bin");
        assert_eq!(file_name("/tmp/a:b.bin"), "a:b.bin");
        assert_eq!(file_name("/a/"), "");
    }
}
