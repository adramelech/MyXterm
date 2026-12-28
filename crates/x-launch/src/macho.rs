//! The checksum of a macOS program file without its signature. The release signs the server after MyXterm was built, and
//! signing changes the file, so the sum compiled into MyXterm is that of everything the signature doesn't touch: all bytes
//! before it, with the four numbers that tell its place and size set to zero. The same rule for the build scripts is in
//! `packaging/macos/x-server/sum.py`.
//!
//! What the signature itself says (hardened runtime, entitlements) is not in this sum. The server checks that at its start,
//! and the release checks the packaged file.
//!
//! The file may be anybody's, so every number in it is checked, and only the one shape that our build makes is taken: one
//! architecture, one signature at the very end of the file, inside a `__LINKEDIT` that is the last segment and ends there.

use sha2::{Digest, Sha256};

/// More than the server needs, much less than would hurt.
pub(crate) const LARGEST: u64 = 64 << 20;

const MAGIC: u32 = 0xfeed_facf; // 64 bits, this byte order
const SEGMENT: u32 = 0x19;
const SIGNATURE: u32 = 0x1d;
const LINKEDIT: [u8; 16] = *b"__LINKEDIT\0\0\0\0\0\0";

/// In small hex letters. `None`: not such a file.
pub(crate) fn sum(mut file: Vec<u8>) -> Option<String> {
    let end = strip(&mut file)?;
    let sum = Sha256::digest(file.get(..end)?);
    Some(sum.iter().map(|b| format!("{b:02x}")).collect())
}

/// Zeroes the four numbers; returns where the signature begins.
fn strip(f: &mut [u8]) -> Option<usize> {
    fn number<const N: usize>(f: &[u8], at: usize) -> Option<[u8; N]> {
        f.get(at..at.checked_add(N)?)?.try_into().ok()
    }
    let n4 = |f: &[u8], at| number(f, at).map(u32::from_le_bytes);
    let n8 = |f: &[u8], at| number(f, at).map(u64::from_le_bytes);
    if n4(f, 0)? != MAGIC {
        return None;
    }
    let (count, size) = (n4(f, 16)?, n4(f, 20)? as usize);
    let commands = 32usize.checked_add(size)?;
    let (mut at, mut signature, mut linkedit, mut last) = (32usize, None, None, 0u64);
    for _ in 0..count {
        let (kind, len) = (n4(f, at)?, n4(f, at + 4)? as usize);
        let next = at.checked_add(len)?;
        if len < 8 || next > commands {
            return None;
        }
        match kind {
            SIGNATURE if signature.is_none() && len == 16 => {
                signature = Some((at, n4(f, at + 8)? as usize, n4(f, at + 12)? as usize));
            }
            SIGNATURE => return None,
            SEGMENT if len >= 72 => {
                let (from, bytes) = (n8(f, at + 40)?, n8(f, at + 48)?);
                let ends = from.checked_add(bytes)?;
                last = last.max(ends);
                if number::<16>(f, at + 8)? == LINKEDIT && linkedit.replace((at, ends)).is_some() {
                    return None;
                }
            }
            SEGMENT => return None,
            _ => {}
        }
        at = next;
    }
    let (sig, from, bytes) = signature?;
    let (link, link_end) = linkedit?;
    let end = f.len();
    let right = at == commands
        && from >= commands
        && from.checked_add(bytes)? == end
        && link_end == end as u64
        && last == link_end;
    if !right {
        return None;
    }
    f[sig + 8..sig + 16].fill(0);
    f[link + 32..link + 40].fill(0); // its size in memory
    f[link + 48..link + 56].fill(0); // and in the file
    Some(from)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Text, a signature of `sig` bytes.
    fn file(sig: usize) -> Vec<u8> {
        let mut f = Vec::new();
        let n4 = |f: &mut Vec<u8>, n: usize| f.extend((n as u32).to_le_bytes());
        let n8 = |f: &mut Vec<u8>, n: usize| f.extend((n as u64).to_le_bytes());
        let from = 32 + 2 * 72 + 16 + 40;
        [MAGIC as usize, 1, 2, 2, 3, 2 * 72 + 16, 0, 0]
            .iter()
            .for_each(|n| n4(&mut f, *n));
        let end = from + sig;
        for (name, at, size) in [
            (*b"__TEXT\0\0\0\0\0\0\0\0\0\0", 0, 200),
            (LINKEDIT, 200, end - 200),
        ] {
            n4(&mut f, SEGMENT as usize);
            n4(&mut f, 72);
            f.extend(name);
            [1 << 32, size.next_multiple_of(1 << 14), at, size]
                .iter()
                .for_each(|n| n8(&mut f, *n));
            f.extend([0; 16]);
        }
        [SIGNATURE as usize, 16, from, sig]
            .iter()
            .for_each(|n| n4(&mut f, *n));
        f.extend([7; 40]);
        f.extend(vec![sig as u8; sig]);
        f
    }

    #[test]
    fn only_the_signature_may_differ() {
        let is = sum(file(100)).unwrap();
        assert_eq!(sum(file(60_000)).unwrap(), is);
        let (long, sig) = (file(100), 32 + 2 * 72 + 16 + 40);
        for at in 0..sig {
            let mut f = long.clone();
            f[at] ^= 1;
            let zeroed = [
                32 + 72 + 32..32 + 72 + 40,
                32 + 72 + 48..32 + 72 + 56,
                32 + 144 + 8..32 + 144 + 16,
            ];
            match zeroed.iter().any(|z| z.contains(&at)) {
                true => {} // refused, or the size in memory, which the system checks
                false => assert_ne!(sum(f), Some(is.clone()), "{at}"),
            }
        }
    }

    #[test]
    fn a_file_of_any_other_shape_is_refused() {
        let good = file(100);
        let bad = |change: &dyn Fn(&mut Vec<u8>)| {
            let mut f = good.clone();
            change(&mut f);
            assert_eq!(sum(f), None);
        };
        bad(&|f| f.push(0)); // something behind the signature
        bad(&|f| f[0] = 0xca);
        bad(&|f| f[16] = 200); // more commands than there are
        bad(&|f| f[20] = 0xff);
        bad(&|f| f[36] = 0); // a command without a length
        bad(&|f| f[32 + 144] = 0x1b); // no signature
        bad(&|f| f[32 + 72 + 8] = b'x'); // no __LINKEDIT
        bad(&|f| f[32 + 40..32 + 48].fill(0xff)); // a segment past everything
        for len in 0..good.len() {
            assert_eq!(sum(good[..len].to_vec()), None, "{len}");
        }
    }
}
