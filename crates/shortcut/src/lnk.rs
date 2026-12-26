//! A Windows shell link, [MS-SHLLINK]: the header, where the program is, and the strings. The place is there twice: as
//! the list of items Explorer opens (this computer, the drive, each folder, the file; without it Windows 11 finds no
//! target) and as the plain path (LinkInfo), which finds the file again when the list no longer fits.
//! Only what a link to a local program with arguments needs.

use super::Refused;

const HAS_ID_LIST: u32 = 0x01;
const HAS_LINK_INFO: u32 = 0x02;
const HAS_WORKING_DIR: u32 = 0x10;
const HAS_ARGUMENTS: u32 = 0x20;
const HAS_ICON: u32 = 0x40;
const IS_UNICODE: u32 = 0x80;

/// Windows' own limit for a path in a link.
const MAX_PATH: usize = 259;

/// The items from "This PC" down to the program. Only for a path on a drive: `C:\\folder\\program.exe`.
fn id_list(program: &str) -> Result<Vec<u8>, Refused> {
    let mut parts = program.split('\\');
    let drive = parts.next().unwrap_or_default().as_bytes();
    let &[letter, b':'] = drive else {
        return Err(Refused::Program);
    };
    if !letter.is_ascii_alphabetic() {
        return Err(Refused::Program);
    }
    let mut out = vec![0, 0]; // the size, below
    let mut item = |data: &[u8]| {
        let n = u16::try_from(data.len() + 2).map_err(|_| Refused::TooLong)?;
        out.extend(n.to_le_bytes());
        out.extend(data);
        Ok::<(), Refused>(())
    };
    // This PC, {20D04FE0-3AEA-1069-A2D8-08002B30309D}.
    item(&[
        0x1f, 0x50, 0xe0, 0x4f, 0xd0, 0x20, 0xea, 0x3a, 0x69, 0x10, 0xa2, 0xd8, 8, 0, 0x2b, 0x30,
        0x30, 0x9d,
    ])?;
    let mut root = [0u8; 23];
    root[..4].copy_from_slice(&[0x2f, letter, b':', b'\\']);
    item(&root)?;
    let mut parts = parts.peekable();
    while let Some(name) = parts.next() {
        if name.is_empty() || name == "." || name == ".." {
            return Err(Refused::Program);
        }
        // A folder or a file, its name in UTF-16.
        let (kind, attributes) = if parts.peek().is_some() {
            (0x35, 0x10)
        } else {
            (0x36, 0x20)
        };
        let mut data = vec![kind, 0];
        data.extend([0; 8]); // size and time: not known
        data.extend([attributes, 0]);
        let wide = name.encode_utf16().chain([0]);
        data.extend(wide.flat_map(u16::to_le_bytes));
        item(&data)?;
    }
    out.extend([0, 0]);
    let size = u16::try_from(out.len() - 2).map_err(|_| Refused::TooLong)?;
    out[..2].copy_from_slice(&size.to_le_bytes());
    Ok(out)
}

pub(super) fn bytes(program: &str, args: &str) -> Result<Vec<u8>, Refused> {
    let (folder, _) = program.rsplit_once('\\').ok_or(Refused::Program)?;
    // "C:" alone would mean the current folder of that drive.
    let folder = if folder.len() == 2 {
        &program[..3]
    } else {
        folder
    };
    if program.encode_utf16().count() > MAX_PATH {
        return Err(Refused::TooLong);
    }
    let mut out = Vec::with_capacity(512);
    let long = |out: &mut Vec<u8>, v: u32| out.extend(v.to_le_bytes());
    // ShellLinkHeader.
    long(&mut out, 0x4c);
    // {00021401-0000-0000-C000-000000000046}
    out.extend([1, 0x14, 2, 0, 0, 0, 0, 0, 0xc0, 0, 0, 0, 0, 0, 0, 0x46]);
    long(
        &mut out,
        HAS_ID_LIST | HAS_LINK_INFO | HAS_WORKING_DIR | HAS_ARGUMENTS | HAS_ICON | IS_UNICODE,
    );
    long(&mut out, 0x20); // FILE_ATTRIBUTE_ARCHIVE
    out.extend([0; 24]); // times: not known
    long(&mut out, 0); // size: not known
    long(&mut out, 0); // icon 0 of the icon file
    long(&mut out, 1); // SW_SHOWNORMAL
    out.extend([0; 12]); // no key, reserved
    debug_assert_eq!(out.len(), 0x4c);
    out.extend(id_list(program)?);

    // LinkInfo: the path once in ASCII for old readers (`?` for the rest) and once in UTF-16.
    let header = 0x24u32;
    let volume: [u8; 0x11] = [
        0x11, 0, 0, 0, 3, 0, 0, 0, 0, 0, 0, 0, 0x10, 0, 0, 0,
        0, // a fixed disk, no serial, no label
    ];
    let ascii: Vec<u8> = (program.chars())
        .map(|c| if c.is_ascii() { c as u8 } else { b'?' })
        .chain([0])
        .collect();
    let wide: Vec<u8> = (program.encode_utf16().chain([0]))
        .flat_map(u16::to_le_bytes)
        .collect();
    let base = header + volume.len() as u32;
    let suffix = base + ascii.len() as u32;
    let wide_base = suffix + 1;
    let wide_suffix = wide_base + wide.len() as u32;
    let size = wide_suffix + 2;
    // Size, header, flags (a local path), volume, base, network (none), suffix, and the two UTF-16 ones.
    for v in [
        size,
        header,
        1,
        header,
        base,
        0,
        suffix,
        wide_base,
        wide_suffix,
    ] {
        long(&mut out, v);
    }
    out.extend(volume);
    out.extend(ascii);
    out.push(0);
    out.extend(wide);
    out.extend([0, 0]);

    // StringData, each with its length: the folder it starts in, the arguments, the icon's file.
    for s in [folder, args, program] {
        let w: Vec<u16> = s.encode_utf16().collect();
        let n = u16::try_from(w.len()).map_err(|_| Refused::TooLong)?;
        out.extend(n.to_le_bytes());
        out.extend(w.into_iter().flat_map(u16::to_le_bytes));
    }
    long(&mut out, 0); // no more blocks
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_link_says_the_program_its_folder_and_the_arguments() {
        let b = bytes(r"C:\Прог\myxterm.exe", "--session=id:1").expect("made");
        let at = |i: usize| u32::from_le_bytes(b[i..i + 4].try_into().expect("four")) as usize;
        assert_eq!((at(0), at(0x14)), (0x4c, 0xf3));
        let ids = usize::from(u16::from_le_bytes([b[0x4c], b[0x4d]]));
        let info = 0x4c + 2 + ids;
        // Every item's size leads to the next one, and the last is the end.
        let (mut i, mut kinds) = (0x4e, Vec::new());
        while (b[i], b[i + 1]) != (0, 0) {
            kinds.push(b[i + 2]);
            i += usize::from(u16::from_le_bytes([b[i], b[i + 1]]));
        }
        assert_eq!((kinds, i + 2), (vec![0x1f, 0x2f, 0x35, 0x36], info));
        let wide = info + at(info + 0x1c);
        let path: Vec<u16> = (b[wide..].chunks(2))
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .take_while(|u| *u != 0)
            .collect();
        assert_eq!(String::from_utf16_lossy(&path), r"C:\Прог\myxterm.exe");
        assert_eq!(&b[info + at(info + 0x10)..][..8], b"C:\\????\\");
        // The strings follow at once.
        let mut i = info + at(info);
        let mut said = Vec::new();
        for _ in 0..3 {
            let n = usize::from(u16::from_le_bytes([b[i], b[i + 1]]));
            let w: Vec<u16> = (b[i + 2..i + 2 + n * 2].chunks(2))
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect();
            said.push(String::from_utf16_lossy(&w));
            i += 2 + n * 2;
        }
        assert_eq!(said, [r"C:\Прог", "--session=id:1", r"C:\Прог\myxterm.exe"]);
        assert_eq!(b[i..], [0; 4]);
    }

    #[test]
    fn a_program_at_the_root_starts_in_the_root() {
        let b = bytes(r"C:\x.exe", "").expect("made");
        let root: Vec<u8> = [3u16, 67, 58, 92]
            .into_iter()
            .flat_map(u16::to_le_bytes)
            .collect();
        assert!(b.windows(root.len()).any(|w| w == root));
        assert!(bytes(&format!("C:\\{}", "x".repeat(300)), "").is_err());
        for no in [
            r"\\server\share\x.exe",
            r"C:\a\..\x.exe",
            r"C:\",
            r"x.exe",
            r"CC:\x.exe",
        ] {
            assert!(bytes(no, "").is_err(), "{no}");
        }
    }
}
