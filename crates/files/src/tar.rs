//! The small part of the tar format that folder transfers need (XFER-106): reading headers of an archive that nobody
//! vouches for, and writing plain ones of our own. No I/O and no paths: a name read here is only ever compared with the
//! names that were asked for, never opened or created.
//!
//! Read: ustar, old and GNU headers, GNU long names (`L`, `K`), pax headers (`x`; only `path`, `size` and whether the
//! data is sparse are looked at). Written: ustar with short names.

pub(crate) const BLOCK: usize = 512;
/// The longest long name or pax header that is read.
pub(crate) const MAX_EXTRA: u64 = 64 * 1024;

/// What is wrong with an archive; nothing after it can be trusted.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Broken(pub &'static str);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    /// A regular file; its data follows.
    File,
    /// Another name of a file that was already in the archive; no data.
    HardLink,
    /// A link, folder, device or pipe; no data.
    NoData,
    /// The data is the name of the next entry (GNU).
    LongName,
    /// The data describes the next entry (pax).
    Pax,
    /// The data says something that isn't needed (GNU long link target, global pax header).
    Ignored,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Head {
    pub kind: Kind,
    pub name: Vec<u8>,
    /// Bytes of data that follow (padded to whole blocks); 0 where a kind has none, whatever the header says.
    pub size: u64,
}

/// A field up to its first NUL.
fn text(field: &[u8]) -> &[u8] {
    field.split(|b| *b == 0).next().unwrap_or(field)
}

/// A number field: octal digits, or base 256 when the first bit is set (GNU, for big values).
fn number(field: &[u8]) -> Result<u64, Broken> {
    let bad = Broken("a number in a header can't be read");
    let Some((first, rest)) = field.split_first() else {
        return Err(bad);
    };
    if first & 0x80 != 0 {
        // Bit 7 marks the form, bit 6 is the sign.
        if first & 0x40 != 0 {
            return Err(Broken("a negative number in a header"));
        }
        let mut value = u64::from(first & 0x3f);
        for b in rest {
            value = value
                .checked_mul(256)
                .and_then(|v| v.checked_add(u64::from(*b)))
                .ok_or(Broken("a number in a header is too big"))?;
        }
        return Ok(value);
    }
    let mut value = 0u64;
    let mut digits = field.iter().skip_while(|b| **b == b' ').peekable();
    while let Some(b) = digits.next_if(|b| matches!(b, b'0'..=b'7')) {
        value = value
            .checked_mul(8)
            .and_then(|v| v.checked_add(u64::from(b - b'0')))
            .ok_or(Broken("a number in a header is too big"))?;
    }
    if digits.all(|b| matches!(b, 0 | b' ')) {
        Ok(value)
    } else {
        Err(bad)
    }
}

fn checksum(block: &[u8; BLOCK]) -> u64 {
    // The checksum field counts as spaces.
    let sum = |b: &[u8]| b.iter().map(|b| u64::from(*b)).sum::<u64>();
    sum(&block[..148]) + 8 * u64::from(b' ') + sum(&block[156..])
}

/// One header. `None`: a block of zeros, which ends the archive.
pub(crate) fn head(block: &[u8; BLOCK]) -> Result<Option<Head>, Broken> {
    if block.iter().all(|b| *b == 0) {
        return Ok(None);
    }
    if number(&block[148..156])? != checksum(block) {
        return Err(Broken("a header's checksum is wrong"));
    }
    let kind = match block[156] {
        0 | b'0' | b'7' => Kind::File,
        b'1' => Kind::HardLink,
        b'2'..=b'6' => Kind::NoData,
        b'L' => Kind::LongName,
        b'x' => Kind::Pax,
        b'K' | b'g' => Kind::Ignored,
        // Sparse files, archives over several volumes and whatever comes next: what follows can't be told.
        _ => return Err(Broken("an entry of an unknown kind")),
    };
    let mut name = text(&block[..100]).to_vec();
    // Only POSIX headers have a prefix there; GNU keeps other things in that place.
    let prefix = text(&block[345..500]);
    if &block[257..263] == b"ustar\0" && !prefix.is_empty() {
        name = [prefix, b"/", &name].concat();
    }
    let size = match kind {
        // Old writers put the size of the linked file here, without data.
        Kind::HardLink | Kind::NoData => 0,
        _ => number(&block[124..136])?,
    };
    Ok(Some(Head { kind, name, size }))
}

/// `size` bytes of data with their padding. The size is what a header says, so it may be anything.
pub(crate) fn padded(size: u64) -> Result<u64, Broken> {
    size.checked_next_multiple_of(BLOCK as u64)
        .ok_or(Broken("a file without an end"))
}

/// What a pax header says about the next entry.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Pax {
    pub path: Option<Vec<u8>>,
    pub size: Option<u64>,
    /// The data isn't the file's bytes.
    pub sparse: bool,
}

/// Records of the form `<length> <key>=<value>\n`, the length counting itself.
pub(crate) fn pax(mut data: &[u8]) -> Result<Pax, Broken> {
    let bad = || Broken("a pax header can't be read");
    let mut out = Pax::default();
    while !data.is_empty() {
        let space = data.iter().position(|b| *b == b' ').ok_or_else(bad)?;
        let digits = std::str::from_utf8(&data[..space]).map_err(|_| bad())?;
        if !digits.bytes().all(|b| b.is_ascii_digit()) {
            return Err(bad());
        }
        let len: usize = digits.parse().map_err(|_| bad())?;
        if len <= space + 1 || len > data.len() || data[len - 1] != b'\n' {
            return Err(bad());
        }
        let record = &data[space + 1..len - 1];
        let eq = record.iter().position(|b| *b == b'=').ok_or_else(bad)?;
        let (key, value) = (&record[..eq], &record[eq + 1..]);
        match key {
            b"path" => out.path = Some(value.to_vec()),
            b"size" => {
                let n = std::str::from_utf8(value).ok().and_then(|v| v.parse().ok());
                out.size = Some(n.ok_or_else(bad)?);
            }
            k if k.starts_with(b"GNU.sparse.") => out.sparse = true,
            _ => {}
        }
        data = &data[len..];
    }
    Ok(out)
}

/// The header of a regular file in an archive of our own. `name` is one of our numbers.
pub(crate) fn write_head(name: u32, size: u64, mode: u32, mtime: u32) -> [u8; BLOCK] {
    let mut b = [0u8; BLOCK];
    let mut put = |at: usize, text: String| b[at..at + text.len()].copy_from_slice(text.as_bytes());
    put(0, name.to_string());
    put(100, format!("{:07o}", mode & 0o777));
    put(108, "0000000".into());
    put(116, "0000000".into());
    // At most 1 MiB here, far below what eleven digits hold.
    put(124, format!("{size:011o}"));
    put(136, format!("{mtime:011o}"));
    put(156, "0".into());
    put(257, "ustar\0".into());
    put(263, "00".into());
    let sum = checksum(&b);
    b[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
    b
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A header with these fields and a right checksum.
    fn block(name: &[u8], kind: u8, size: &[u8], magic: &[u8], prefix: &[u8]) -> [u8; BLOCK] {
        let mut b = [0u8; BLOCK];
        b[..name.len()].copy_from_slice(name);
        b[124..124 + size.len()].copy_from_slice(size);
        b[156] = kind;
        b[257..257 + magic.len()].copy_from_slice(magic);
        b[345..345 + prefix.len()].copy_from_slice(prefix);
        let sum = checksum(&b);
        b[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
        b
    }

    fn read(b: &[u8; BLOCK]) -> (Kind, String, u64) {
        let h = head(b).expect("good").expect("an entry");
        (h.kind, String::from_utf8(h.name).expect("text"), h.size)
    }

    #[test]
    fn our_own_header_reads_back() {
        let b = write_head(4711, 1025, 0o100640, u32::MAX);
        assert_eq!(read(&b), (Kind::File, "4711".into(), 1025));
        assert_eq!(&b[100..108], b"0000640\0");
        assert_eq!(&b[136..148], b"37777777777\0");
    }

    #[test]
    fn headers_of_the_usual_writers_are_read() {
        let posix = b"ustar\x0000";
        let gnu = b"ustar  \0";
        let b = block(b"./f", b'0', b"00000000012\0", posix, b"./deep/er");
        assert_eq!(read(&b), (Kind::File, "./deep/er/./f".into(), 10));
        // GNU has times where POSIX has the prefix.
        let b = block(b"./f", b'0', b"        12 ", gnu, b"14735621");
        assert_eq!(read(&b), (Kind::File, "./f".into(), 10));
        let b = block(b"./f", 0, b"12", b"", b"");
        assert_eq!(read(&b), (Kind::File, "./f".into(), 10));
        let b = block(b"f", b'0', b"\x80\0\0\0\0\0\0\x01\0\0\0\0", gnu, b"");
        assert_eq!(read(&b).2, 1 << 32);
        for (kind, is) in [
            (b'1', Kind::HardLink),
            (b'2', Kind::NoData),
            (b'3', Kind::NoData),
            (b'5', Kind::NoData),
            (b'6', Kind::NoData),
        ] {
            let b = block(b"x", kind, b"00000001000\0", posix, b"");
            assert_eq!(read(&b), (is, "x".into(), 0), "no data follows");
        }
        assert_eq!(head(&[0; BLOCK]), Ok(None));
    }

    /// busybox 1.38 (Alpine): `tar -cf - -T -` of three files, one with a long name, a hard link, a link and a folder.
    #[test]
    fn an_archive_of_busybox_is_read() {
        let a = include_bytes!("../tests/fixtures/busybox.tar");
        let long = format!("./{:0150}", 0);
        let (mut at, mut got, mut name) = (0, Vec::new(), None);
        while let Some(h) = head(a[at..at + BLOCK].try_into().expect("a block")).expect("good") {
            let data = &a[at + BLOCK..][..h.size as usize];
            at += BLOCK + padded(h.size).expect("small") as usize;
            if h.kind == Kind::LongName {
                let end = data.iter().position(|b| *b == 0).unwrap_or(data.len());
                name = Some(data[..end].to_vec());
                continue;
            }
            let n = String::from_utf8(name.take().unwrap_or(h.name)).expect("text");
            got.push((h.kind, n, String::from_utf8_lossy(data).into_owned()));
        }
        let file = |n: &str, d: &str| (Kind::File, n.to_string(), d.to_string());
        let other = |k, n: &str| (k, n.to_string(), String::new());
        assert_eq!(
            got,
            [
                file("./a", "one"),
                file("./b c", "two"),
                file(&long, "three"),
                other(Kind::HardLink, "./z"),
                other(Kind::NoData, "./l"),
                other(Kind::NoData, "./d/"),
                file("./d/e", "four"),
            ]
        );
        assert!(a[at..].iter().all(|b| *b == 0));
    }

    #[test]
    fn a_wrong_header_ends_the_archive() {
        let posix = b"ustar\x0000";
        let mut b = block(b"f", b'0', b"12", posix, b"");
        b[0] = b'g';
        assert!(head(&b).is_err(), "checksum");
        for kind in *b"SMDVZ" {
            assert!(head(&block(b"f", kind, b"0", posix, b"")).is_err());
        }
        for size in [
            &b"\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff"[..],
            b"\x80\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff",
            b"9",
            b"1x",
            b"-1",
        ] {
            assert!(head(&block(b"f", b'0', size, posix, b"")).is_err());
        }
        assert!(head(&[b'M'; BLOCK]).is_err(), "text isn't a header");
    }

    #[test]
    fn pax_headers_are_read_and_checked() {
        let p = pax(b"14 path=./a b\n13 size=1234\n19 mtime=1.5000000\n").expect("good");
        assert_eq!(p.path.as_deref(), Some(&b"./a b"[..]));
        assert_eq!((p.size, p.sparse), (Some(1234), false));
        assert!(
            pax(b"22 GNU.sparse.major=1\n").expect("good").sparse,
            "not the file's bytes"
        );
        for bad in [
            &b"0 path=x\n"[..],
            b"3 =\n",
            b"99 path=x\n",
            b"9 path=xy",
            b"+9 path=x\n",
            b"18446744073709551616 path=x\n",
            b"path=x\n",
            b"11 size=-1\n",
            b"6 abc\n",
        ] {
            assert!(pax(bad).is_err(), "{:?}", String::from_utf8_lossy(bad));
        }
    }

    /// Whatever comes, reading ends without a panic.
    #[test]
    fn noise_is_survived() {
        let mut x = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x
        };
        for _ in 0..20_000 {
            let mut b = block(b"./f", b'0', b"12", b"ustar\x0000", b"");
            for _ in 0..next() % 4 {
                b[(next() % 512) as usize] = next() as u8;
            }
            let sum = checksum(&b);
            b[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
            let _ = head(&b);
            let mut p = b"14 path=./a b\n13 size=1234\n".to_vec();
            let at = (next() % p.len() as u64) as usize;
            p[at] = next() as u8;
            let _ = pax(&p);
        }
        assert_eq!((padded(0), padded(1)), (Ok(0), Ok(512)));
        assert_eq!((padded(512), padded(513)), (Ok(512), Ok(1024)));
        assert!(padded(u64::MAX).is_err());
    }
}
