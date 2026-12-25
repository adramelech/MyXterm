//! Windows: open, list, rename and delete relative to an open folder's handle, following no symbolic link, junction or
//! mount point (PROTO-107, docs/design/RDP_FOLDERS_GATEWAY.md, review R1 M1).
//!
//! Win32 can only name files by a path, which is looked at from the drive on again with every call. `NtCreateFile` takes a
//! folder handle and a name below it, and `OBJ_DONT_REPARSE` makes the kernel fail at anything it would have to follow.
//!
//! What the caller wants is said with small enums ([`Kind`], [`Make`], [`Rights`]); [`plan`] turns them into the only
//! bits that ever reach the kernel. Nothing from a remote computer is passed on.

#![cfg_attr(not(windows), forbid(unsafe_code))]

#[cfg(windows)]
mod win;
#[cfg(windows)]
pub use win::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Any,
    File,
    Folder,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Make {
    /// Only what is there.
    Open,
    /// Only something new.
    New,
    OpenOrNew,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rights {
    pub read: bool,
    pub write: bool,
    pub delete: bool,
    /// Change times.
    pub attributes: bool,
}

/// The bits `NtCreateFile` gets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Plan {
    pub access: u32,
    pub attributes: u32,
    pub disposition: u32,
    pub options: u32,
    pub object: u32,
}

const READ_DATA: u32 = 0x1;
const WRITE_DATA: u32 = 0x2;
const APPEND_DATA: u32 = 0x4;
const READ_ATTRIBUTES: u32 = 0x80;
const WRITE_ATTRIBUTES: u32 = 0x100;
const DELETE: u32 = 0x1_0000;
const SYNCHRONIZE: u32 = 0x10_0000;
const DIRECTORY_FILE: u32 = 0x1;
const SYNCHRONOUS_IO_NONALERT: u32 = 0x20;
const NON_DIRECTORY_FILE: u32 = 0x40;
const ATTRIBUTE_NORMAL: u32 = 0x80;
const CASE_INSENSITIVE: u32 = 0x40;
const DONT_REPARSE: u32 = 0x1000;

/// See the crate's text. Something new of [`Kind::Any`] is a file.
pub fn plan(kind: Kind, make: Make, rights: Rights) -> Plan {
    let mut access = SYNCHRONIZE | READ_ATTRIBUTES;
    for (on, bits) in [
        (rights.read, READ_DATA),
        (rights.write, WRITE_DATA | APPEND_DATA | WRITE_ATTRIBUTES),
        (rights.delete, DELETE),
        (rights.attributes, WRITE_ATTRIBUTES),
    ] {
        if on {
            access |= bits;
        }
    }
    Plan {
        access,
        attributes: ATTRIBUTE_NORMAL,
        disposition: match make {
            Make::Open => 1,
            Make::New => 2,
            Make::OpenOrNew => 3,
        },
        options: SYNCHRONOUS_IO_NONALERT
            | match kind {
                Kind::Any => 0,
                Kind::File => NON_DIRECTORY_FILE,
                Kind::Folder => DIRECTORY_FILE,
            },
        object: CASE_INSENSITIVE | DONT_REPARSE,
    }
}

/// Whether a name may be one step below a folder: never empty, `.` or `..`, no separator, stream or NUL.
pub fn one_name(name: &str) -> bool {
    !matches!(name, "" | "." | "..") && !name.contains(['\\', '/', ':', '\0'])
}

/// Whether a reparse point is only a file kept in the cloud (OneDrive and others, `IO_REPARSE_TAG_CLOUD*`): its name
/// leads nowhere else.
pub fn is_cloud_file(tag: u32) -> bool {
    tag & 0xFFFF_0FFF == 0x9000_001A
}

#[cfg(test)]
mod tests {
    use super::*;

    /// R1 M1: whatever is wanted, only these bits can reach the kernel. In particular never `FILE_OPEN_BY_FILE_ID`,
    /// `FILE_OPEN_REPARSE_POINT`, `FILE_OPEN_FOR_BACKUP_INTENT`, `FILE_DELETE_ON_CLOSE`, `WRITE_DAC` or a generic right.
    #[test]
    fn only_known_bits_reach_the_kernel() {
        for kind in [Kind::Any, Kind::File, Kind::Folder] {
            for make in [Make::Open, Make::New, Make::OpenOrNew] {
                for bits in 0..16u32 {
                    let on = |n: u32| bits & (1 << n) != 0;
                    let rights = Rights {
                        read: on(0),
                        write: on(1),
                        delete: on(2),
                        attributes: on(3),
                    };
                    let p = plan(kind, make, rights);
                    assert_eq!(p.access & !0x11_0187, 0);
                    assert_eq!(p.access & SYNCHRONIZE, SYNCHRONIZE);
                    assert_eq!(p.access & (WRITE_DATA | APPEND_DATA) != 0, rights.write);
                    assert_eq!(p.access & DELETE != 0, rights.delete);
                    if !(rights.write || rights.delete || rights.attributes) {
                        assert_eq!(p.access & !(SYNCHRONIZE | READ_ATTRIBUTES | READ_DATA), 0);
                    }
                    assert!([0x20, 0x21, 0x60].contains(&p.options));
                    assert!((1..=3).contains(&p.disposition));
                    assert_eq!((p.attributes, p.object), (0x80, 0x1040));
                }
            }
        }
    }

    #[test]
    fn one_step_is_one_step() {
        for bad in ["", ".", "..", "a\\b", "\\a", "a/b", "a:b", "C:", "a\0"] {
            assert!(!one_name(bad), "{bad:?}");
        }
        assert!(one_name("a.txt") && one_name("...x"));
        assert!(is_cloud_file(0x9000_001A) && is_cloud_file(0x9000_701A));
        assert!(!is_cloud_file(0xA000_000C) && !is_cloud_file(0xA000_0003));
    }
}
