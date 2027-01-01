// Modified by the MyXterm project; see MYXTERM_PATCH.md. (This file is new.)
//! Reads a script saved with Windows line ends as if it had Unix ones.

use std::io::{BufRead, BufReader, Read};

/// Turns every CR LF into LF. A CR anywhere else stays.
pub(crate) struct CrLfReader<R> {
    inner: BufReader<R>,
    /// A CR was read and what follows it isn't known yet.
    pending_cr: bool,
}

impl<R: Read> CrLfReader<R> {
    pub(crate) fn new(inner: R) -> Self {
        Self {
            inner: BufReader::new(inner),
            pending_cr: false,
        }
    }
}

impl<R: Read> Read for CrLfReader<R> {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        let mut len = 0;
        while len < out.len() {
            // Don't wait for more while there is something to hand over.
            if len > 0 && self.inner.buffer().is_empty() {
                break;
            }
            let next = self.inner.fill_buf()?.first().copied();
            if self.pending_cr {
                self.pending_cr = false;
                if next != Some(b'\n') {
                    out[len] = b'\r';
                    len += 1;
                    continue;
                }
            }
            let Some(byte) = next else { break };
            self.inner.consume(1);
            if byte == b'\r' {
                self.pending_cr = true;
            } else {
                out[len] = byte;
                len += 1;
            }
        }
        Ok(len)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "test code")]
mod tests {
    use super::*;

    /// Hands out one byte at a time, so that every CR is the last byte of a read.
    struct Slow<'a>(&'a [u8]);

    impl Read for Slow<'_> {
        fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
            let n = self.0.len().min(out.len()).min(1);
            out[..n].copy_from_slice(&self.0[..n]);
            self.0 = &self.0[n..];
            Ok(n)
        }
    }

    #[test]
    fn only_a_cr_before_lf_goes() {
        for (script, want) in [
            ("a\r\nb\r\n", "a\nb\n"),
            ("a\rb\r", "a\rb\r"),
            ("\r\r\n", "\r\n"),
            ("a\n", "a\n"),
            ("", ""),
        ] {
            let mut whole = String::new();
            CrLfReader::new(script.as_bytes())
                .read_to_string(&mut whole)
                .unwrap();
            assert_eq!(whole, want);
            let mut slow = String::new();
            CrLfReader::new(Slow(script.as_bytes()))
                .read_to_string(&mut slow)
                .unwrap();
            assert_eq!(slow, want);
        }
    }
}
