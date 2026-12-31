//! The list of files a drag gives Explorer (`FILEGROUPDESCRIPTORW`), as plain bytes. No `unsafe`; the layout and the
//! limits are tested on every OS.
//!
//! The list is made when the drag starts and never changes (design review M6): Explorer may ask for it at any time,
//! also while the pointer only passes over, and gets the same answer at once.

use super::Item;
use std::path::PathBuf;

/// More entries than this aren't dragged in one go.
pub const MAX_ENTRIES: usize = 10_000;
/// `cFileName` is `WCHAR[260]` with its final zero.
const MAX_PATH_UNITS: usize = 259;

/// One file or folder of the list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// Its path below the folder of the drop, with `\`.
    pub path: String,
    pub is_dir: bool,
    pub size: u64,
    /// Seconds since 1970.
    pub modified: Option<u64>,
    /// The dragged item it belongs to.
    pub item: usize,
    /// Its path below the folder that item was downloaded into.
    pub staged: PathBuf,
}

/// Why a drag can't be handed to Explorer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    /// More than [`MAX_ENTRIES`] files and folders.
    TooMany,
    /// A path longer than Explorer's list can hold.
    TooLong,
    /// Two names that are one name on Windows.
    SameName,
    /// A name with no usable form on Windows.
    BadName,
    /// Nothing to drag.
    Nothing,
}

/// A name that is one plain part of a path on Windows. `name` made it so already; this is the last look before it goes
/// to another program.
fn plain(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name
            .chars()
            .any(|c| matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || c < ' ')
}

/// The entries of a drag of `items`: each item, then what is inside it, folders before their contents. `name` gives the
/// local name of a remote one.
pub fn entries(items: &[Item], name: fn(&str) -> Option<String>) -> Result<Vec<Entry>, Refused> {
    let total = items.iter().map(|i| 1 + i.inside.len()).sum::<usize>();
    if total == 0 {
        return Err(Refused::Nothing);
    }
    if total > MAX_ENTRIES {
        return Err(Refused::TooMany);
    }
    let local = |n: &str| name(n).filter(|n| plain(n)).ok_or(Refused::BadName);
    let mut out = Vec::with_capacity(total);
    let mut seen = std::collections::HashSet::with_capacity(total);
    for (item, i) in items.iter().enumerate() {
        let top = local(&i.remote_name)?;
        let mut add = |parts: &[String], is_dir, size, modified| {
            let path = parts.join("\\");
            if path.encode_utf16().count() > MAX_PATH_UNITS {
                return Err(Refused::TooLong);
            }
            if !seen.insert(path.to_lowercase()) {
                return Err(Refused::SameName);
            }
            out.push(Entry {
                path,
                is_dir,
                size,
                modified,
                item,
                staged: parts.iter().collect(),
            });
            Ok(())
        };
        add(std::slice::from_ref(&top), i.is_dir, i.size, i.modified)?;
        for e in &i.inside {
            let mut parts = vec![top.clone()];
            for p in e.path.split('/') {
                parts.push(local(p)?);
            }
            add(&parts, e.is_dir, e.size, e.modified)?;
        }
    }
    Ok(out)
}

const FD_ATTRIBUTES: u32 = 0x4;
const FD_WRITESTIME: u32 = 0x20;
const FD_FILESIZE: u32 = 0x40;
const FD_PROGRESSUI: u32 = 0x4000;
const FD_UNICODE: u32 = 0x8000_0000;
const DIRECTORY: u32 = 0x10;
const NORMAL: u32 = 0x80;
/// `sizeof(FILEDESCRIPTORW)`.
const DESCRIPTOR: usize = 592;

/// Seconds since 1970 as a `FILETIME` (100 ns since 1601).
fn filetime(secs: u64) -> u64 {
    secs.saturating_add(11_644_473_600)
        .saturating_mul(10_000_000)
}

/// `FILEGROUPDESCRIPTORW` with `entries`.
pub fn descriptor(entries: &[Entry]) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + entries.len() * DESCRIPTOR);
    out.extend((entries.len() as u32).to_le_bytes());
    for e in entries {
        let start = out.len();
        let mut flags = FD_ATTRIBUTES | FD_PROGRESSUI | FD_UNICODE;
        if !e.is_dir {
            flags |= FD_FILESIZE;
        }
        if e.modified.is_some() {
            flags |= FD_WRITESTIME;
        }
        out.extend(flags.to_le_bytes());
        out.extend([0; 16 + 8 + 8]); // class, icon size and place: not given
        out.extend((if e.is_dir { DIRECTORY } else { NORMAL }).to_le_bytes());
        out.extend([0; 16]); // times of creation and of the last access: not given
        out.extend(e.modified.map_or(0, filetime).to_le_bytes());
        let size = if e.is_dir { 0 } else { e.size };
        out.extend(((size >> 32) as u32).to_le_bytes());
        out.extend((size as u32).to_le_bytes());
        for unit in e.path.encode_utf16().take(MAX_PATH_UNITS) {
            out.extend(unit.to_le_bytes());
        }
        out.resize(start + DESCRIPTOR, 0);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Inside;

    fn same(s: &str) -> Option<String> {
        Some(s.to_string())
    }

    fn item(name: &str, inside: &[(&str, bool)]) -> Item {
        Item {
            remote_name: name.into(),
            is_dir: !inside.is_empty(),
            size: 5,
            modified: Some(0),
            inside: (inside.iter())
                .map(|(p, is_dir)| Inside {
                    path: (*p).into(),
                    is_dir: *is_dir,
                    size: 7,
                    modified: None,
                })
                .collect(),
        }
    }

    #[test]
    fn folders_come_before_what_is_in_them() {
        let items = [
            item("a.txt", &[]),
            item("logs", &[("old", true), ("old/x.log", false)]),
        ];
        let e = entries(&items, same).expect("fits");
        let paths: Vec<_> = e.iter().map(|e| (e.path.as_str(), e.item)).collect();
        assert_eq!(
            paths,
            [
                ("a.txt", 0),
                ("logs", 1),
                ("logs\\old", 1),
                ("logs\\old\\x.log", 1)
            ]
        );
        assert_eq!(
            e[3].staged,
            ["logs", "old", "x.log"].iter().collect::<PathBuf>()
        );
    }

    /// What a server names its files never leads out of the folder the user dropped them on.
    #[test]
    fn a_name_that_leads_elsewhere_is_refused() {
        for bad in ["..", ".", "", "a\\b", "C:", "a:stream", "nul\0", "a/b"] {
            assert_eq!(
                entries(&[item(bad, &[])], same),
                Err(Refused::BadName),
                "{bad:?}"
            );
        }
        for bad in ["../x", "x//y", "/x", "x/..", "x\\..\\y"] {
            let i = item("dir", &[(bad, false)]);
            assert_eq!(entries(&[i], same), Err(Refused::BadName), "{bad:?}");
        }
    }

    #[test]
    fn what_explorers_list_cant_hold_is_refused() {
        assert_eq!(entries(&[], same), Err(Refused::Nothing));
        assert_eq!(
            entries(&[item(&"x".repeat(260), &[])], same),
            Err(Refused::TooLong)
        );
        assert!(entries(&[item(&"x".repeat(259), &[])], same).is_ok());
        let many: Vec<_> = (0..=MAX_ENTRIES)
            .map(|i| item(&i.to_string(), &[]))
            .collect();
        assert_eq!(entries(&many, same), Err(Refused::TooMany));
        let twins = [item("Read.me", &[]), item("read.ME", &[])];
        assert_eq!(entries(&twins, same), Err(Refused::SameName));
    }

    #[test]
    fn the_list_has_the_layout_windows_reads() {
        let mut big = item("ä.bin", &[]);
        big.size = 0x1_0000_0002;
        let e = entries(&[big, item("d", &[("f", false)])], same).expect("fits");
        let d = descriptor(&e);
        assert_eq!(d.len(), 4 + 3 * 592);
        let word = |at: usize| u32::from_le_bytes(d[at..at + 4].try_into().expect("four"));
        assert_eq!(word(0), 3);
        assert_eq!(word(4), 0x8000_4064);
        assert_eq!(word(4 + 36), 0x80);
        // 1970 in units of 100 ns since 1601.
        let time = u64::from(word(4 + 56)) | u64::from(word(4 + 60)) << 32;
        assert_eq!(time, 116_444_736_000_000_000);
        assert_eq!((word(4 + 64), word(4 + 68)), (1, 2));
        assert_eq!(&d[4 + 72..4 + 76], &[0xe4, 0, b'.', 0]);
        let dir = 4 + 592;
        assert_eq!((word(dir) & FD_FILESIZE, word(dir + 36)), (0, 0x10));
    }
}
