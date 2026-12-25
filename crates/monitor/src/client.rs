//! One monitored connection's channel: a question out, its answer in, never two at once.

use crate::proc::clean;
use crate::script::Ask;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// What a login script may print before the greeting.
const PREAMBLE: usize = 4 << 10;
const HELLO: &str = "MYXMON1 ";

/// Why a host isn't monitored (any more). The texts are the host's: cleaned, short, for the screen only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stop {
    /// It didn't answer as a shell with our command would: a menu, a device, a command forced by the server. What it
    /// said first.
    NoGreeting(String),
    /// Another system than Linux.
    NotLinux(String),
    /// An answer longer than it may be.
    TooLong,
    /// The channel ended.
    Closed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Greeting {
    /// Bytes per memory page; `None` when the host didn't say (then process memory isn't shown).
    pub page: Option<u64>,
}

pub struct Client<S> {
    io: S,
    buf: Vec<u8>,
}

impl<S: AsyncRead + AsyncWrite + Unpin> Client<S> {
    pub fn new(io: S) -> Self {
        Client {
            io,
            buf: Vec::new(),
        }
    }

    /// The first line that came instead of a greeting.
    pub fn said(&self) -> String {
        let said = String::from_utf8_lossy(&self.buf);
        let said = said.lines().map(str::trim).find(|l| !l.is_empty());
        clean(said.unwrap_or_default())
    }

    /// Waits for the greeting of [`crate::COMMAND`]. The caller limits the time; what had come by then is in
    /// [`Client::said`].
    pub async fn greet(&mut self) -> Result<Greeting, Stop> {
        loop {
            // Whole lines only.
            let end = self
                .buf
                .iter()
                .rposition(|b| *b == b'\n')
                .map_or(0, |i| i + 1);
            let text = String::from_utf8_lossy(&self.buf[..end]).into_owned();
            if let Some(line) = text.lines().find_map(|l| l.strip_prefix(HELLO)) {
                let mut words = line.split_ascii_whitespace();
                let system = words.next().unwrap_or_default();
                if system != "Linux" {
                    return Err(Stop::NotLinux(clean(system)));
                }
                let page = words
                    .next()
                    .and_then(|p| p.parse().ok())
                    .filter(|p| [4096, 8192, 16384, 65536].contains(p));
                self.buf.clear();
                return Ok(Greeting { page });
            }
            if self.buf.len() > PREAMBLE || self.read().await.is_err() {
                return Err(Stop::NoGreeting(self.said()));
            }
        }
    }

    async fn read(&mut self) -> Result<(), Stop> {
        match self.io.read_buf(&mut self.buf).await {
            Ok(n) if n > 0 => Ok(()),
            _ => Err(Stop::Closed),
        }
    }

    /// Asks one question and returns the answer. The caller limits the time; after an error, or when the future was
    /// dropped before its end, the client is of no more use.
    pub async fn ask(&mut self, ask: Ask) -> Result<String, Stop> {
        // An answer ends at its own number, which nobody on the host knows in advance: a process or a mount named
        // like the end line can't cut an answer short and pass the rest off as the next one.
        let mut nonce = [0u8; 8];
        getrandom::fill(&mut nonce).map_err(|_| Stop::Closed)?;
        let nonce: String = nonce.iter().map(|b| format!("{b:02x}")).collect();
        let end = format!("\n{HELLO}END {nonce}\n");
        self.buf.clear();
        let line = format!("{} {nonce}\n", ask.letter());
        let sent = self.io.write_all(line.as_bytes()).await;
        sent.and(self.io.flush().await).map_err(|_| Stop::Closed)?;
        let mut seen = 0;
        loop {
            let from = seen_from(seen, end.len());
            if let Some(i) = find(&self.buf[from..], end.as_bytes()) {
                self.buf.truncate(from + i);
                return Ok(String::from_utf8_lossy(&self.buf).into_owned());
            }
            seen = self.buf.len();
            if seen > ask.cap() {
                return Err(Stop::TooLong);
            }
            self.read().await?;
        }
    }
}

fn seen_from(seen: usize, end: usize) -> usize {
    seen.saturating_sub(end)
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncBufReadExt, BufReader, DuplexStream, duplex, split};

    async fn hello(says: &str) -> Result<Greeting, Stop> {
        let (a, mut b) = duplex(1 << 16);
        b.write_all(says.as_bytes()).await.expect("write");
        drop(b);
        Client::new(a).greet().await
    }

    #[tokio::test]
    async fn only_a_linux_shell_is_a_host() {
        let page = |page| Ok(Greeting { page });
        assert_eq!(hello("MYXMON1 Linux 4096\n").await, page(Some(4096)));
        assert_eq!(hello("MYXMON1 Linux \n").await, page(None));
        assert_eq!(hello("MYXMON1 Linux 12345\n").await, page(None));
        // A login script that prints.
        assert_eq!(
            hello("Welcome\nhi MYXMON1 no\nMYXMON1 Linux 65536\n").await,
            page(Some(65536))
        );
        assert_eq!(
            hello("MYXMON1 Darwin 16384\n").await,
            Err(Stop::NotLinux("Darwin".into()))
        );
        let no = |s: &str| Err(Stop::NoGreeting(s.into()));
        assert_eq!(
            hello("\r\n% Invalid input\u{7} detected\r\n").await,
            no("% Invalid input\u{FFFD} detected")
        );
        assert_eq!(hello("").await, no(""));
        // The command sent back, whole or without its quotes.
        assert!(matches!(
            hello(&format!("{}\n", crate::COMMAND)).await,
            Err(Stop::NoGreeting(_))
        ));
        let bare = crate::COMMAND.replace('\'', "").replace("; ", "\n");
        assert!(hello(&format!("{bare}\n")).await.is_err());
        assert!(matches!(
            hello(&"x\n".repeat(4000)).await,
            Err(Stop::NoGreeting(_))
        ));
        assert!(
            matches!(hello("MYXMON1 Linux 4096").await, Err(Stop::NoGreeting(_))),
            "cut"
        );
    }

    /// A host that answers each question with `answer(question, nonce)`.
    fn host(mut answer: impl FnMut(&str, &str) -> Vec<u8> + Send + 'static) -> DuplexStream {
        let (a, b) = duplex(1 << 16);
        tokio::spawn(async move {
            let (r, mut w) = split(b);
            let _ = w.write_all(b"MYXMON1 Linux 4096\n").await;
            let mut lines = BufReader::new(r).lines();
            while let Ok(Some(l)) = lines.next_line().await {
                let (q, n) = l.split_once(' ').expect("question and number");
                assert!(n.len() == 16 && n.chars().all(|c| c.is_ascii_hexdigit()));
                for part in answer(q, n).chunks(7) {
                    if w.write_all(part).await.is_err() {
                        return;
                    }
                }
            }
        });
        a
    }

    #[tokio::test]
    async fn answers_end_at_their_own_number() {
        let io = host(|q, n| {
            format!("{q}\nMYXMON1 END\nMYXMON1 END 0123456789abcdef\nx\nMYXMON1 END {n}\n").into()
        });
        let mut c = Client::new(io);
        c.greet().await.expect("greeting");
        for (ask, letter) in [
            (Ask::Sample, 's'),
            (Ask::Processes, 'p'),
            (Ask::Sample, 's'),
        ] {
            let got = c.ask(ask).await.expect("answer");
            assert_eq!(
                got,
                format!("{letter}\nMYXMON1 END\nMYXMON1 END 0123456789abcdef\nx")
            );
        }
    }

    #[tokio::test]
    async fn too_long_an_answer_stops() {
        let io = host(|_, _| vec![b'x'; 300 << 10]);
        let mut c = Client::new(io);
        c.greet().await.expect("greeting");
        assert_eq!(c.ask(Ask::Sample).await, Err(Stop::TooLong));
    }

    #[tokio::test]
    async fn a_channel_that_ends_in_an_answer() {
        let (a, mut b) = duplex(1 << 10);
        b.write_all(b"MYXMON1 Linux 4096\n").await.expect("write");
        let mut c = Client::new(a);
        c.greet().await.expect("greeting");
        let gone = tokio::spawn(async move {
            b.write_all(b"cpu 1 2").await.expect("write");
        });
        assert_eq!(c.ask(Ask::Sample).await, Err(Stop::Closed));
        gone.await.expect("host");
    }
}
