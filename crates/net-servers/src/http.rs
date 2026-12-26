//! HTTP/1.1, as much as a download needs: GET and HEAD, one range, a plain listing. One request for each connection.
//!
//! A web page on the Internet can make a browser ask this server (DNS rebinding: its own name suddenly means this
//! address), so a request must name the server by address or by a name nobody else can own ([`own_name`]). Files go out
//! as downloads and the listing may run nothing, so a file can't act as a page of this address.

use crate::share::{Item, Open, split};
use crate::tftp::disk;
use crate::{Hub, MAX_TIME, Proto, Refusal, State, clients};
use std::collections::HashMap;
use std::fmt::Write as _;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinSet;
use tokio::time::timeout;

const MAX_HEAD: usize = 8 << 10;
const MAX_HEADERS: usize = 64;
/// For the whole head, however slowly it comes.
const HEAD: Duration = Duration::from_secs(10);
/// For one piece of a file; a client that takes nothing for so long has left.
const PIECE: Duration = Duration::from_secs(30);
const CHUNK: usize = 256 << 10;
/// Open connections, those without a request included.
const MAX_OPEN: usize = 64;
/// Of these with one client. Browsers open six.
const MAX_OPEN_EACH: usize = 8;

#[derive(Debug, PartialEq, Eq)]
struct Asked {
    head: bool,
    path: String,
    range: Option<String>,
    if_range: Option<String>,
    if_none_match: Option<String>,
}

/// The status line's end.
type Status = &'static str;
const BAD: Status = "400 Bad Request";
const NOT_FOUND: Status = "404 Not Found";
const FORBIDDEN: Status = "403 Forbidden";
const BUSY: Status = "503 Service Unavailable";

/// Whether the client named this server in a way a foreign web site can't: an address, `localhost`, one word, or
/// `.local`. Old devices send no name at all.
fn own_name(host: &str) -> bool {
    let name = match host.strip_prefix('[') {
        Some(rest) => {
            return rest
                .split_once(']')
                .is_some_and(|(a, _)| a.parse::<IpAddr>().is_ok());
        }
        None => host.rsplit_once(':').map_or(host, |(n, _)| n),
    };
    name.parse::<IpAddr>().is_ok()
        || !name.contains('.')
        || name.to_ascii_lowercase().ends_with(".local")
}

fn parse(head: &[u8]) -> Result<Asked, Status> {
    let mut space = [httparse::EMPTY_HEADER; MAX_HEADERS];
    let mut r = httparse::Request::new(&mut space);
    match r.parse(head) {
        Ok(httparse::Status::Complete(_)) => {}
        _ => return Err(BAD),
    }
    let head = match r.method {
        Some("GET") => false,
        Some("HEAD") => true,
        _ => return Err("405 Method Not Allowed"),
    };
    let value = |name: &str| {
        r.headers
            .iter()
            .find(|h| h.name.eq_ignore_ascii_case(name))
            .and_then(|h| std::str::from_utf8(h.value).ok())
            .map(|v| v.trim().to_string())
    };
    let hosts = r
        .headers
        .iter()
        .filter(|h| h.name.eq_ignore_ascii_case("host"));
    if hosts.count() > 1 || value("host").is_some_and(|h| !own_name(&h)) {
        return Err("421 Misdirected Request");
    }
    let path = r.path.filter(|p| p.starts_with('/')).ok_or(BAD)?;
    let path = path.split(['?', '#']).next().unwrap_or(path);
    Ok(Asked {
        head,
        path: path.to_string(),
        range: value("range"),
        if_range: value("if-range"),
        if_none_match: value("if-none-match"),
    })
}

/// `%41` as `A`; `None` when it isn't text afterwards. A `%2F` would be a separator that wasn't one: refused.
fn decode(path: &str) -> Option<String> {
    let mut out = Vec::with_capacity(path.len());
    let mut b = path.bytes();
    while let Some(c) = b.next() {
        if c != b'%' {
            out.push(c);
            continue;
        }
        let hex = |c: Option<u8>| (c? as char).to_digit(16).map(|d| d as u8);
        let v = hex(b.next())? << 4 | hex(b.next())?;
        if matches!(v, b'/' | b'\\') {
            return None;
        }
        out.push(v);
    }
    String::from_utf8(out).ok()
}

fn encode(name: &str) -> String {
    let mut out = String::new();
    for b in name.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

/// What of `size` bytes is wanted: `Ok(None)` all of it (also for a form that isn't here, such as several ranges).
fn range(text: &str, size: u64) -> Result<Option<(u64, u64)>, ()> {
    let Some((a, b)) = text.strip_prefix("bytes=").and_then(|t| t.split_once('-')) else {
        return Ok(None);
    };
    let n = |t: &str| {
        (!t.is_empty() && t.bytes().all(|b| b.is_ascii_digit()))
            .then(|| t.parse().unwrap_or(u64::MAX))
    };
    let (from, to) = match (n(a), n(b)) {
        (Some(a), Some(b)) if a <= b => (a, b.min(size.saturating_sub(1))),
        (Some(a), None) if b.is_empty() => (a, size.saturating_sub(1)),
        (None, Some(last)) if a.is_empty() => {
            if last == 0 {
                return Err(());
            }
            (size.saturating_sub(last), size.saturating_sub(1))
        }
        _ => return Ok(None),
    };
    if from >= size {
        return Err(());
    }
    Ok(Some((from, to + 1)))
}

fn page(path: &[String], items: &[Item], more: bool) -> String {
    let title = escape(&format!("/{}", path.join("/")));
    let mut out = format!(
        "<!DOCTYPE html><html><head><meta charset=\"utf-8\"><title>{title}</title></head><body><h1>{title}</h1><pre>\n"
    );
    if !path.is_empty() {
        out.push_str("<a href=\"../\">../</a>\n");
    }
    for i in items {
        let end = if i.folder { "/" } else { "" };
        let _ = write!(
            out,
            "<a href=\"./{}{end}\">{}{end}</a>",
            encode(&i.name),
            escape(&i.name)
        );
        let _ = if i.folder {
            writeln!(out)
        } else {
            writeln!(out, "  {}", i.size)
        };
    }
    if more {
        out.push_str("(there are more files than this list shows)\n");
    }
    out.push_str("</pre></body></html>\n");
    out
}

fn head_of(status: &str, more: &str) -> String {
    format!(
        "HTTP/1.1 {status}\r\nServer: MyXterm\r\nConnection: close\r\nX-Content-Type-Options: nosniff\r\n\
         Content-Security-Policy: default-src 'none'\r\nCache-Control: no-cache\r\n{more}\r\n"
    )
}

async fn put(s: &mut TcpStream, data: &[u8]) -> Result<(), Refusal> {
    match timeout(PIECE, s.write_all(data)).await {
        Ok(Ok(())) => Ok(()),
        _ => Err(Refusal::NoAnswer),
    }
}

async fn say(s: &mut TcpStream, status: Status, extra: &str, head: bool) {
    let body = format!("{status}\n");
    let more = format!(
        "Content-Type: text/plain\r\nContent-Length: {}\r\n{extra}",
        body.len()
    );
    let mut out = head_of(status, &more);
    if !head {
        out.push_str(&body);
    }
    let _ = put(s, out.as_bytes()).await;
}

/// Ends the connection so that the client reads our answer: what it still sends is read for a moment, because closing
/// with unread bytes makes the system take the answer back.
async fn close(mut s: TcpStream) {
    let _ = s.shutdown().await;
    let mut rest = [0; 1024];
    let mut left = 64;
    let drain = async {
        while left > 0 && matches!(s.read(&mut rest).await, Ok(n) if n > 0) {
            left -= 1;
        }
    };
    let _ = timeout(Duration::from_secs(1), drain).await;
}

async fn read_head(s: &mut TcpStream) -> Option<Vec<u8>> {
    let mut head = Vec::new();
    let mut piece = [0; 1024];
    loop {
        let n = s.read(&mut piece).await.ok().filter(|n| *n > 0)?;
        let seen = head.len().saturating_sub(3);
        head.extend_from_slice(&piece[..n]);
        if head[seen..].windows(4).any(|w| w == b"\r\n\r\n") || head.len() > MAX_HEAD {
            return Some(head);
        }
    }
}

async fn answer(s: &mut TcpStream, client: IpAddr, hub: &Arc<Hub>) {
    let head = match timeout(HEAD, read_head(s)).await {
        Ok(Some(h)) => h,
        Ok(None) => return,
        Err(_) => return say(s, "408 Request Timeout", "", false).await,
    };
    if head.len() > MAX_HEAD {
        return say(s, "431 Request Header Fields Too Large", "", false).await;
    }
    let asked = match parse(&head) {
        Ok(a) => a,
        Err(status) => {
            hub.refused(Proto::Http, client, "", false, Refusal::Protocol);
            return say(s, status, "Allow: GET, HEAD\r\n", false).await;
        }
    };
    let head = asked.head;
    let looked = match decode(&asked.path)
        .ok_or(Refusal::BadName)
        .and_then(|p| split(&p))
    {
        Ok(names) => {
            let share = Arc::clone(&hub.share);
            disk(move || share.look(&names).map(|o| (names, o)))
                .await
                .and_then(|r| r)
        }
        Err(e) => Err(e),
    };
    let (names, file) = match looked {
        Ok(f) => f,
        Err(why) => {
            let status = match why {
                Refusal::NotFound => NOT_FOUND,
                Refusal::BadName | Refusal::Denied => FORBIDDEN,
                _ => "500 Internal Server Error",
            };
            hub.refused(Proto::Http, client, &asked.path, false, why);
            return say(s, status, "", head).await;
        }
    };
    if file.meta.directory {
        return listing(s, &asked, names, file, hub).await;
    }
    download(s, client, &asked, names, file, hub).await;
}

async fn listing(
    s: &mut TcpStream,
    asked: &Asked,
    names: Vec<String>,
    folder: Open,
    hub: &Arc<Hub>,
) {
    if !asked.path.ends_with('/') {
        // Links in the page are relative to the folder.
        let to = names
            .iter()
            .map(|n| encode(n))
            .collect::<Vec<_>>()
            .join("/");
        let to = format!("Location: /{to}/\r\n");
        return say(s, "301 Moved Permanently", &to, asked.head).await;
    }
    let share = Arc::clone(&hub.share);
    let page = disk(move || {
        share
            .list(&folder)
            .map(|(items, more)| page(&names, &items, more))
    });
    match page.await.and_then(|r| r) {
        Ok(body) => {
            let more = format!(
                "Content-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n",
                body.len()
            );
            let mut out = head_of("200 OK", &more);
            if !asked.head {
                out.push_str(&body);
            }
            let _ = put(s, out.as_bytes()).await;
        }
        Err(_) => say(s, "500 Internal Server Error", "", asked.head).await,
    }
}

async fn download(
    s: &mut TcpStream,
    client: IpAddr,
    asked: &Asked,
    names: Vec<String>,
    file: Open,
    hub: &Arc<Hub>,
) {
    let size = file.meta.size;
    let tag = format!("\"{size:x}-{:x}\"", file.meta.written);
    if asked.if_none_match.as_deref() == Some(tag.as_str()) {
        let more = format!("ETag: {tag}\r\n");
        let _ = put(s, head_of("304 Not Modified", &more).as_bytes()).await;
        return;
    }
    // A rest of another version of the file would be a damaged file.
    let same = asked.if_range.as_ref().is_none_or(|t| *t == tag);
    let wanted = match asked.range.as_deref().filter(|_| same) {
        Some(r) => range(r, size),
        None => Ok(None),
    };
    let common = format!(
        "Content-Type: application/octet-stream\r\nContent-Disposition: attachment\r\nAccept-Ranges: bytes\r\n\
         ETag: {tag}\r\n"
    );
    let (status, from, to, more) = match wanted {
        Err(()) => {
            let more = format!("Content-Range: bytes */{size}\r\n");
            return say(s, "416 Range Not Satisfiable", &more, asked.head).await;
        }
        Ok(None) => ("200 OK", 0, size, String::new()),
        Ok(Some((a, b))) => (
            "206 Partial Content",
            a,
            b,
            format!("Content-Range: bytes {a}-{}/{size}\r\n", b - 1),
        ),
    };
    let more = format!("{common}{more}Content-Length: {}\r\n", to - from);
    if asked.head {
        let _ = put(s, head_of(status, &more).as_bytes()).await;
        return;
    }
    let name = names.join("/");
    let Some(_seat) = hub.seat(client) else {
        hub.refused(Proto::Http, client, &name, false, Refusal::Busy);
        return say(s, BUSY, "Retry-After: 10\r\n", false).await;
    };
    let mut follow = hub.follow(Proto::Http, client, &name, false);
    follow.t.total = Some(to - from);
    follow.begin();
    let run = async {
        put(s, head_of(status, &more).as_bytes()).await?;
        let mut file = Some((file, vec![0; CHUNK]));
        let mut at = from;
        while at < to {
            let (f, mut buf) = file.take().ok_or(Refusal::Disk)?;
            let share = Arc::clone(&hub.share);
            let want = CHUNK.min(usize::try_from(to - at).unwrap_or(CHUNK));
            let (f, buf, n) = disk(move || {
                let n = share.read(&f, at, &mut buf[..want]);
                (f, buf, n)
            })
            .await?;
            let n = n?;
            if n == 0 {
                // It became shorter: the client sees that bytes are missing.
                return Err(Refusal::Disk);
            }
            put(s, &buf[..n]).await?;
            at += n as u64;
            follow.at(at - from);
            file = Some((f, buf));
        }
        Ok(())
    };
    let end = match timeout(MAX_TIME, run).await {
        Ok(Ok(())) => State::Done,
        Ok(Err(e)) => State::Failed(e),
        Err(_) => State::Failed(Refusal::TooLong),
    };
    follow.end(end);
}

/// Answers until something breaks for good; what broke is returned. Dropping the future ends every connection.
pub(crate) async fn serve(l: TcpListener, hub: Arc<Hub>) -> String {
    let mut open = JoinSet::new();
    // Each connection holds a copy of its client's mark.
    let mut each: HashMap<IpAddr, Arc<()>> = HashMap::new();
    let mut broken = 0;
    loop {
        while open.try_join_next().is_some() {}
        if open.len() >= MAX_OPEN {
            // Later ones wait in the system's own queue.
            open.join_next().await;
            continue;
        }
        let (mut s, peer): (TcpStream, SocketAddr) = match l.accept().await {
            Ok(r) => {
                broken = 0;
                r
            }
            Err(e) => {
                broken += 1;
                if broken > 100 {
                    return format!("HTTP: {e}");
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
        };
        let client = peer.ip();
        // macOS, a port below 1024: the socket is open on all addresses.
        let here = s.local_addr().is_ok_and(|a| a.ip() == hub.ip);
        if !here || clients::nobody(client) || !hub.clients.allow(client) {
            if here {
                hub.refused(Proto::Http, client, "", false, Refusal::Outside);
            }
            continue;
        }
        each.retain(|_, m| Arc::strong_count(m) > 1);
        let mark = Arc::clone(each.entry(client).or_default());
        if Arc::strong_count(&mark) > MAX_OPEN_EACH + 1 {
            continue;
        }
        let hub = Arc::clone(&hub);
        open.spawn(async move {
            let _mark = mark;
            answer(&mut s, client, &hub).await;
            close(s).await;
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn get(path: &str, headers: &str) -> Result<Asked, Status> {
        parse(format!("GET {path} HTTP/1.1\r\n{headers}\r\n").as_bytes())
    }

    #[test]
    fn a_foreign_site_can_not_borrow_the_browser() {
        for own in [
            "192.0.2.1:8080",
            "192.0.2.1",
            "[2001:db8::1]:8080",
            "localhost:8080",
            "LAPTOP-7",
            "macbook.local:8080",
        ] {
            assert!(get("/", &format!("Host: {own}\r\n")).is_ok(), "{own}");
        }
        for foreign in [
            "evil.example:8080",
            "127.0.0.1.evil.example",
            "[evil]",
            "a.b",
        ] {
            let r = get("/", &format!("Host: {foreign}\r\n"));
            assert_eq!(r, Err("421 Misdirected Request"), "{foreign}");
        }
        assert!(get("/", "").is_ok(), "old devices name nobody");
        assert!(get("/", "Host: a\r\nHost: b\r\n").is_err());
    }

    #[test]
    fn only_downloads() {
        for m in ["POST", "PUT", "DELETE", "OPTIONS", "CONNECT"] {
            let r = parse(format!("{m} /x HTTP/1.1\r\n\r\n").as_bytes());
            assert_eq!(r, Err("405 Method Not Allowed"), "{m}");
        }
        assert_eq!(get("http://other/x", ""), Err(BAD));
        assert_eq!(parse(b"\r\n\r\n"), Err(BAD));
        assert_eq!(get("/a?b=../c", "").expect("path").path, "/a");
    }

    #[test]
    fn paths_and_names() {
        assert_eq!(decode("/a%20b%C3%A9").as_deref(), Some("/a bé"));
        for bad in ["/a%2f..%2fb", "/a%5Cb", "/%", "/%4", "/%zz", "/%ff"] {
            assert_eq!(decode(bad), None, "{bad}");
        }
        // Encoded dots are dots: the names' own rules refuse them.
        assert_eq!(
            split(&decode("/%2e%2e/x").expect("text")),
            Err(Refusal::BadName)
        );
        assert_eq!(encode("a b/é"), "a%20b%2F%C3%A9");
        let item = Item {
            name: "<script>&\"'.txt".into(),
            folder: false,
            size: 7,
        };
        let p = page(&["a<b".into()], &[item], true);
        assert!(!p.contains("<script>") && !p.contains("a<b"), "{p}");
        assert!(p.contains("%3Cscript%3E%26%22%27.txt"), "{p}");
    }

    #[test]
    fn ranges() {
        assert_eq!(range("bytes=0-0", 10), Ok(Some((0, 1))));
        assert_eq!(range("bytes=5-", 10), Ok(Some((5, 10))));
        assert_eq!(range("bytes=5-99", 10), Ok(Some((5, 10))));
        assert_eq!(range("bytes=-3", 10), Ok(Some((7, 10))));
        assert_eq!(range("bytes=-99", 10), Ok(Some((0, 10))));
        assert_eq!(range("bytes=10-", 10), Err(()));
        assert_eq!(range("bytes=0-", 0), Err(()));
        assert_eq!(range("bytes=-0", 10), Err(()));
        for whole in [
            "bytes=1-2,4-5",
            "lines=1-2",
            "bytes=6-5",
            "bytes=-",
            "bytes=+1-2",
        ] {
            assert_eq!(range(whole, 10), Ok(None), "{whole}");
        }
    }
}
