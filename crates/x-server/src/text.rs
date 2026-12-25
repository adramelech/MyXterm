//! The server's log is hostile text: printable ASCII, short lines, a hard end.

/// After this many bytes the reader closes the pipe.
pub const LOG_TOTAL: usize = 256 * 1024;
const LINE: usize = 200;

/// Turns raw log bytes into lines that can be shown. The reader should also wait `bytes / 16 KiB` seconds after each read,
/// so that only the server waits.
#[derive(Default)]
pub struct LogText {
    line: String,
    total: usize,
}

impl LogText {
    /// The finished lines in `bytes`; `None` once the limit is reached: close the pipe.
    pub fn feed(&mut self, bytes: &[u8]) -> Option<Vec<String>> {
        if self.total >= LOG_TOTAL {
            return None;
        }
        let take = bytes.len().min(LOG_TOTAL - self.total);
        self.total += take;
        let mut lines = Vec::new();
        for &b in &bytes[..take] {
            match b {
                b'\n' if self.line.is_empty() => {}
                b'\n' => lines.push(std::mem::take(&mut self.line)),
                b'\r' => {}
                _ if self.line.len() >= LINE => {}
                b' '..=b'~' => self.line.push(char::from(b)),
                _ => self.line.push('?'),
            }
        }
        Some(lines)
    }
}
