//! Shared by the importers' tests: any bytes may come in.

/// Gives `parse` the file cut at every byte, and with bytes changed all over it (a fixed sequence, so a failure
/// comes back).
pub(crate) fn never_panics(file: &[u8], parse: impl Fn(&[u8])) {
    for cut in 0..file.len() {
        parse(&file[..cut]);
    }
    let mut seed = 0x2545_f491_4f6c_dd1d_u64;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed as usize
    };
    const ODD: &[u8] = b"<>\"'&;[]{}:=\\/\n\r\t -#|*!%@.,\0\xff\xfe\xc3";
    for _ in 0..1500 {
        let mut bytes = file.to_vec();
        for _ in 0..1 + next() % 6 {
            let at = next() % bytes.len();
            match next() % 3 {
                0 => bytes[at] = ODD[next() % ODD.len()],
                1 => bytes.insert(at, ODD[next() % ODD.len()]),
                _ => {
                    let end = (at + 1 + next() % 40).min(bytes.len());
                    bytes.drain(at..end);
                }
            }
            if bytes.is_empty() {
                break;
            }
        }
        parse(&bytes);
    }
}
