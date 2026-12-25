//! The NT calls. Every function borrows an open `File`, so its handle lives through the call; errors are NTSTATUS codes.

use crate::{Kind, Make, Plan, Rights, is_cloud_file, one_name, plan};
use std::fs::File;
use std::io::Write as _;
use std::mem::{offset_of, size_of};
use std::os::windows::fs::OpenOptionsExt as _;
use std::os::windows::io::{AsRawHandle as _, FromRawHandle as _};
use std::path::Path;
use windows_sys::Wdk::Foundation::OBJECT_ATTRIBUTES;
use windows_sys::Wdk::Storage::FileSystem::{
    FILE_BASIC_INFORMATION, FILE_DISPOSITION_INFORMATION, FILE_ID_BOTH_DIR_INFORMATION,
    FILE_INFORMATION_CLASS, FILE_INTERNAL_INFORMATION, FILE_RENAME_INFORMATION,
    FILE_STANDARD_INFORMATION, FileAttributeTagInformation, FileBasicInformation,
    FileDispositionInformation, FileEndOfFileInformation, FileFsSizeInformation,
    FileFsVolumeInformation, FileIdBothDirectoryInformation, FileInternalInformation,
    FileRenameInformation, FileStandardInformation, NtCreateFile, NtQueryDirectoryFile,
    NtQueryInformationFile, NtQueryVolumeInformationFile, NtSetInformationFile,
};
use windows_sys::Wdk::System::SystemServices::{
    FILE_ATTRIBUTE_TAG_INFORMATION, FILE_END_OF_FILE_INFORMATION, FILE_FS_SIZE_INFORMATION,
    FILE_FS_VOLUME_INFORMATION,
};
use windows_sys::Win32::Foundation::{HANDLE, UNICODE_STRING};
use windows_sys::Win32::Storage::FileSystem::GetFinalPathNameByHandleW;
use windows_sys::Win32::System::IO::{DeviceIoControl, IO_STATUS_BLOCK};

const SHARE_ALL: u32 = 7;
const REPARSE_POINT: u32 = 0x400;
const FILE_CREATED: usize = 2;
const ACCESS_DENIED: u32 = 0xC000_0022;
const NAME_INVALID: u32 = 0xC000_0033;
const NO_MORE_FILES: u32 = 0x8000_0006;
const NO_SUCH_FILE: u32 = 0xC000_000F;
const FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
const FSCTL_SET_SPARSE: u32 = 0x0009_00C4;
const FSCTL_QUERY_FILE_REGIONS: u32 = 0x0009_0284;

type Nt<T> = Result<T, u32>;

fn check(status: i32) -> Nt<()> {
    if status >= 0 {
        Ok(())
    } else {
        Err(status as u32)
    }
}

fn handle(f: &File) -> HANDLE {
    f.as_raw_handle()
}

/// Opens the folder a person chose, by its path and following links: the one time a path is used.
pub fn open_root(path: &Path) -> std::io::Result<File> {
    std::fs::OpenOptions::new()
        // List, traverse, read attributes, synchronize.
        .access_mode(0x1 | 0x20 | 0x80 | 0x10_0000)
        .share_mode(SHARE_ALL)
        .custom_flags(FLAG_BACKUP_SEMANTICS)
        .open(path)
}

fn create(parent: &File, name: &[u16], p: Plan) -> Nt<(File, bool)> {
    let bytes = u16::try_from(name.len() * 2).map_err(|_| NAME_INVALID)?;
    let text = UNICODE_STRING {
        Length: bytes,
        MaximumLength: bytes,
        Buffer: name.as_ptr().cast_mut(),
    };
    let object = OBJECT_ATTRIBUTES {
        Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
        RootDirectory: handle(parent),
        ObjectName: &text,
        Attributes: p.object as _,
        SecurityDescriptor: std::ptr::null(),
        SecurityQualityOfService: std::ptr::null(),
    };
    let mut out: HANDLE = std::ptr::null_mut();
    // SAFETY: an all-zero status block is valid.
    let mut status: IO_STATUS_BLOCK = unsafe { std::mem::zeroed() };
    // SAFETY: `object`, `text` and `name` outlive the call and describe `bytes` readable bytes (the kernel only reads
    // the name); the root handle is borrowed from `parent`; the out-pointers are valid; no extended attributes.
    check(unsafe {
        NtCreateFile(
            &mut out,
            p.access,
            &object,
            &mut status,
            std::ptr::null(),
            p.attributes,
            SHARE_ALL,
            p.disposition,
            p.options,
            std::ptr::null(),
            0,
        )
    })?;
    // SAFETY: success gives a new handle that nobody else owns.
    let file = unsafe { File::from_raw_handle(out) };
    Ok((file, status.Information == FILE_CREATED))
}

/// Opens `names` below `parent` (none: `parent` itself, as a handle of its own). `true`: it is new. A link anywhere on the
/// way, or as the file itself, is an error.
pub fn open_in<S: AsRef<str>>(
    parent: &File,
    names: &[S],
    kind: Kind,
    make: Make,
    rights: Rights,
) -> Nt<(File, bool)> {
    if !names.iter().all(|n| one_name(n.as_ref())) {
        return Err(NAME_INVALID);
    }
    let mut text: Vec<u16> = Vec::new();
    for (i, n) in names.iter().enumerate() {
        if i > 0 {
            text.push(u16::from(b'\\'));
        }
        text.extend(n.as_ref().encode_utf16());
    }
    let (file, new) = create(parent, &text, plan(kind, make, rights))?;
    // The kernel followed nothing; this refuses a link that was opened as itself.
    let tag: FILE_ATTRIBUTE_TAG_INFORMATION = query(&file, FileAttributeTagInformation)?;
    if tag.FileAttributes & REPARSE_POINT != 0 && !is_cloud_file(tag.ReparseTag) {
        return Err(ACCESS_DENIED);
    }
    Ok((file, new))
}

/// # Panics
/// Never: private, and only used with the plain-old-data structures below.
fn query<T: Copy>(f: &File, class: FILE_INFORMATION_CLASS) -> Nt<T> {
    // SAFETY: every `T` used is a C structure of integers, valid when all zero.
    let mut out: T = unsafe { std::mem::zeroed() };
    // SAFETY: as above.
    let mut status: IO_STATUS_BLOCK = unsafe { std::mem::zeroed() };
    // SAFETY: the buffer is `out` with its own size; the handle is borrowed.
    check(unsafe {
        NtQueryInformationFile(
            handle(f),
            &mut status,
            (&raw mut out).cast(),
            size_of::<T>() as u32,
            class,
        )
    })?;
    Ok(out)
}

fn set<T: Copy>(f: &File, class: FILE_INFORMATION_CLASS, value: &T, len: usize) -> Nt<()> {
    // SAFETY: an all-zero status block is valid.
    let mut status: IO_STATUS_BLOCK = unsafe { std::mem::zeroed() };
    // SAFETY: `value` starts a buffer of at least `len` readable bytes (its own size, or the rename buffer below).
    check(unsafe {
        NtSetInformationFile(
            handle(f),
            &mut status,
            (&raw const *value).cast(),
            len as u32,
            class,
        )
    })
}

/// Times in 100 ns since 1601.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Info {
    pub attributes: u32,
    pub created: i64,
    pub accessed: i64,
    pub written: i64,
    pub changed: i64,
    pub size: u64,
    pub allocated: u64,
    pub links: u32,
    pub directory: bool,
}

pub fn info(f: &File) -> Nt<Info> {
    let b: FILE_BASIC_INFORMATION = query(f, FileBasicInformation)?;
    let s: FILE_STANDARD_INFORMATION = query(f, FileStandardInformation)?;
    Ok(Info {
        attributes: b.FileAttributes,
        created: b.CreationTime,
        accessed: b.LastAccessTime,
        written: b.LastWriteTime,
        changed: b.ChangeTime,
        size: s.EndOfFile.max(0) as u64,
        allocated: s.AllocationSize.max(0) as u64,
        links: s.NumberOfLinks,
        directory: s.Directory,
    })
}

/// The file's number on its volume.
pub fn file_id(f: &File) -> Nt<u64> {
    let i: FILE_INTERNAL_INFORMATION = query(f, FileInternalInformation)?;
    Ok(i.IndexNumber as u64)
}

/// `(total, free for this person)` in bytes.
pub fn volume(f: &File) -> Nt<(u64, u64)> {
    // SAFETY: integers only, valid when all zero.
    let (mut out, mut status): (FILE_FS_SIZE_INFORMATION, IO_STATUS_BLOCK) =
        unsafe { std::mem::zeroed() };
    // SAFETY: the buffer is `out` with its own size; the handle is borrowed.
    check(unsafe {
        NtQueryVolumeInformationFile(
            handle(f),
            &mut status,
            (&raw mut out).cast(),
            size_of::<FILE_FS_SIZE_INFORMATION>() as u32,
            FileFsSizeInformation,
        )
    })?;
    let unit = u64::from(out.SectorsPerAllocationUnit) * u64::from(out.BytesPerSector);
    let bytes = |n: i64| (n.max(0) as u64).saturating_mul(unit);
    Ok((
        bytes(out.TotalAllocationUnits),
        bytes(out.AvailableAllocationUnits),
    ))
}

/// 0 leaves a time as it is.
pub fn set_times(f: &File, created: i64, accessed: i64, written: i64) -> Nt<()> {
    let b = FILE_BASIC_INFORMATION {
        CreationTime: created,
        LastAccessTime: accessed,
        LastWriteTime: written,
        ChangeTime: 0,
        // 0: unchanged.
        FileAttributes: 0,
    };
    set(f, FileBasicInformation, &b, size_of_val(&b))
}

pub fn set_end(f: &File, size: i64) -> Nt<()> {
    let e = FILE_END_OF_FILE_INFORMATION { EndOfFile: size };
    set(f, FileEndOfFileInformation, &e, size_of_val(&e))
}

/// A control code without input. Returns how many bytes of `out` were filled.
fn control(f: &File, code: u32, out: &mut [u64]) -> std::io::Result<usize> {
    let mut filled = 0;
    // SAFETY: no input; `out` and its size match (it may be empty); the handle is borrowed and synchronous, so nothing is
    // written after the call.
    let ok = unsafe {
        DeviceIoControl(
            handle(f),
            code,
            std::ptr::null(),
            0,
            out.as_mut_ptr().cast(),
            size_of_val(out) as u32,
            &mut filled,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(filled as usize)
}

/// Up to where the file has contents. Behind it, up to its end, it reads as zeros, and a write there makes Windows write all
/// those zeros first, unless the file is [`sparse`]. Not every file system can say it.
pub fn contents(f: &File) -> std::io::Result<u64> {
    // FILE_REGION_OUTPUT: flags, entries in all, entries here, reserved; then per entry start, length, usage and reserved.
    // There is one entry with contents and one without.
    let mut out = [0u64; 2 + 2 * 3];
    let filled = control(f, FSCTL_QUERY_FILE_REGIONS, &mut out)?;
    let entries = filled.saturating_sub(16) / 24;
    Ok(out[2..]
        .as_chunks::<3>()
        .0
        .iter()
        .take(entries)
        // FILE_REGION_USAGE_VALID_CACHED_DATA
        .filter(|e| e[2] & 1 != 0)
        .map(|e| e[0].saturating_add(e[1]))
        .max()
        .unwrap_or(0))
}

/// Parts nobody has written take no room and no time from now on.
pub fn sparse(f: &File) -> std::io::Result<()> {
    control(f, FSCTL_SET_SPARSE, &mut []).map(|_| ())
}

/// Deletes this very file (or empty folder) when its last handle closes.
pub fn delete(f: &File) -> Nt<()> {
    let d = FILE_DISPOSITION_INFORMATION { DeleteFile: true };
    set(f, FileDispositionInformation, &d, size_of_val(&d))
}

/// Renames this very file to `leaf` in `parent`. The kernel makes "don't replace" one step, and never replaces a folder.
pub fn rename(f: &File, parent: &File, leaf: &str, replace: bool) -> Nt<()> {
    if !one_name(leaf) {
        return Err(NAME_INVALID);
    }
    let name: Vec<u16> = leaf.encode_utf16().collect();
    let at = offset_of!(FILE_RENAME_INFORMATION, FileName);
    let len = (at + name.len() * 2).max(size_of::<FILE_RENAME_INFORMATION>());
    // u64 cells: aligned for the structure's handle.
    let mut buf = vec![0u64; len.div_ceil(8)];
    let info = buf.as_mut_ptr().cast::<FILE_RENAME_INFORMATION>();
    // SAFETY: `buf` is zeroed, aligned and at least `len` bytes, which covers the structure and the whole name behind
    // `at`; the writes stay inside it and go through raw pointers, no reference to the structure is made while writing.
    unsafe {
        (&raw mut (*info).Anonymous.ReplaceIfExists).write(replace);
        (&raw mut (*info).RootDirectory).write(handle(parent));
        (&raw mut (*info).FileNameLength).write((name.len() * 2) as u32);
        let to = info.cast::<u8>().add(at).cast::<u16>();
        std::ptr::copy_nonoverlapping(name.as_ptr(), to, name.len());
    }
    // SAFETY: an all-zero status block is valid.
    let mut status: IO_STATUS_BLOCK = unsafe { std::mem::zeroed() };
    // SAFETY: the buffer holds `len` initialised bytes; both handles are borrowed for the call.
    check(unsafe {
        NtSetInformationFile(
            handle(f),
            &mut status,
            buf.as_ptr().cast(),
            len as u32,
            FileRenameInformation,
        )
    })
}

/// Marks a file as one that came from another computer (the `Zone.Identifier` stream). Not every file system can.
pub fn mark(f: &File) -> std::io::Result<()> {
    let name: Vec<u16> = ":Zone.Identifier".encode_utf16().collect();
    let mut p = plan(
        Kind::File,
        Make::OpenOrNew,
        Rights {
            write: true,
            ..Rights::default()
        },
    );
    p.options &= !crate::NON_DIRECTORY_FILE;
    let (mut s, _) =
        create(f, &name, p).map_err(|s| std::io::Error::other(format!("status {s:#010x}")))?;
    s.set_len(0)?;
    s.write_all(b"[ZoneTransfer]\r\nZoneId=3\r\n")
}

/// The real path of an open file (`\\?\C:\…`, `\\?\UNC\server\share\…`).
pub fn final_path(f: &File) -> std::io::Result<String> {
    let mut buf = vec![0u16; 1024];
    loop {
        // SAFETY: the buffer and its length match; the handle is borrowed.
        let n =
            unsafe { GetFinalPathNameByHandleW(handle(f), buf.as_mut_ptr(), buf.len() as u32, 0) }
                as usize;
        if n == 0 {
            return Err(std::io::Error::last_os_error());
        }
        if n < buf.len() {
            return Ok(String::from_utf16_lossy(&buf[..n]));
        }
        if n > 40_000 {
            return Err(std::io::Error::other("path too long"));
        }
        buf.resize(n + 1, 0);
    }
}

/// The name the open file really has, whatever name it was opened with (an 8.3 name, another case).
pub fn own_name(f: &File) -> std::io::Result<String> {
    let p = final_path(f)?;
    Ok(p.rsplit('\\').next().unwrap_or_default().to_string())
}

/// The number of the volume the file is on: another one than the folder's above means a disk mounted there.
pub fn serial(f: &File) -> Nt<u32> {
    // The structure ends in the disk's label, at most 32 units.
    let mut buf = [0u64; 16];
    // SAFETY: an all-zero status block is valid.
    let mut status: IO_STATUS_BLOCK = unsafe { std::mem::zeroed() };
    // SAFETY: the buffer and its size match; the handle is borrowed.
    check(unsafe {
        NtQueryVolumeInformationFile(
            handle(f),
            &mut status,
            buf.as_mut_ptr().cast(),
            size_of_val(&buf) as u32,
            FileFsVolumeInformation,
        )
    })?;
    const _: () = assert!(size_of::<FILE_FS_VOLUME_INFORMATION>() <= 128);
    // SAFETY: the buffer is larger than the structure, aligned for it and initialised; any bytes but the `bool`'s are
    // valid, and only the serial number is read, through a raw pointer.
    Ok(unsafe { (*buf.as_ptr().cast::<FILE_FS_VOLUME_INFORMATION>()).VolumeSerialNumber })
}

/// Reads a folder. One per handle: the position belongs to the handle.
pub struct Listing {
    buf: Vec<u64>,
    /// Bytes the kernel wrote.
    len: usize,
    /// Where the next entry starts, if one is left in `buf`.
    at: Option<usize>,
    first: bool,
}

impl Default for Listing {
    fn default() -> Listing {
        Listing {
            buf: vec![0; (32 << 10) / 8],
            len: 0,
            at: None,
            first: true,
        }
    }
}

pub struct Found {
    /// `None`: not valid Unicode.
    pub name: Option<String>,
    pub info: Info,
    /// A symbolic link, junction, mount point or the like.
    pub link: bool,
}

impl Listing {
    /// The next entry, `.` and `..` included.
    pub fn next(&mut self, dir: &File) -> Nt<Option<Found>> {
        let at = match self.at {
            Some(at) => at,
            None => {
                // SAFETY: an all-zero status block is valid.
                let mut status: IO_STATUS_BLOCK = unsafe { std::mem::zeroed() };
                let size = self.buf.len() * 8;
                // SAFETY: the buffer and its size match; no event, callback or name filter; the handle was opened for
                // synchronous use, so the buffer isn't written after the call.
                let r = check(unsafe {
                    NtQueryDirectoryFile(
                        handle(dir),
                        std::ptr::null_mut(),
                        None,
                        std::ptr::null(),
                        &mut status,
                        self.buf.as_mut_ptr().cast(),
                        size as u32,
                        FileIdBothDirectoryInformation,
                        false,
                        std::ptr::null(),
                        self.first,
                    )
                });
                match r {
                    Err(NO_MORE_FILES | NO_SUCH_FILE) => return Ok(None),
                    r => r?,
                }
                self.first = false;
                self.len = status.Information.min(size);
                0
            }
        };
        let fixed = offset_of!(FILE_ID_BOTH_DIR_INFORMATION, FileName);
        if at % 8 != 0
            || at + size_of::<FILE_ID_BOTH_DIR_INFORMATION>().max(fixed) > self.buf.len() * 8
        {
            return Err(ACCESS_DENIED);
        }
        // SAFETY: `at` is a multiple of 8 and the whole fixed part lies inside the buffer (checked above); all bytes are
        // initialised and any bit pattern is a valid structure of integers.
        let e: FILE_ID_BOTH_DIR_INFORMATION = unsafe {
            self.buf
                .as_ptr()
                .cast::<u8>()
                .add(at)
                .cast::<FILE_ID_BOTH_DIR_INFORMATION>()
                .read()
        };
        let units = e.FileNameLength as usize / 2;
        if at + fixed + units * 2 > self.len {
            return Err(ACCESS_DENIED);
        }
        // SAFETY: the name's `units` lie inside the written part of the buffer (checked above) and are 2-aligned.
        let name = unsafe {
            std::slice::from_raw_parts(
                self.buf.as_ptr().cast::<u8>().add(at + fixed).cast::<u16>(),
                units,
            )
        };
        let found = Found {
            name: String::from_utf16(name).ok(),
            info: Info {
                attributes: e.FileAttributes,
                created: e.CreationTime,
                accessed: e.LastAccessTime,
                written: e.LastWriteTime,
                changed: e.ChangeTime,
                size: e.EndOfFile.max(0) as u64,
                allocated: e.AllocationSize.max(0) as u64,
                links: 1,
                directory: e.FileAttributes & 0x10 != 0,
            },
            // For a reparse point the "extended attributes' size" is its tag.
            link: e.FileAttributes & REPARSE_POINT != 0 && !is_cloud_file(e.EaSize),
        };
        self.at = match e.NextEntryOffset as usize {
            0 => None,
            n => Some(at + n),
        };
        Ok(Some(found))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const READ: Rights = Rights {
        read: true,
        write: false,
        delete: false,
        attributes: false,
    };
    const ALL: Rights = Rights {
        read: true,
        write: true,
        delete: true,
        attributes: true,
    };

    /// A junction needs no privilege. If it can't be made, the test fails: it would prove nothing.
    fn junction(link: &Path, to: &Path) {
        let ok = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .arg(link)
            .arg(to)
            .output()
            .expect("cmd")
            .status
            .success();
        assert!(ok, "no junction");
    }

    #[test]
    fn no_way_out_through_a_junction() {
        let t = tempfile::tempdir().unwrap();
        let (inside, outside) = (t.path().join("in"), t.path().join("out"));
        std::fs::create_dir(&inside).unwrap();
        std::fs::create_dir(&outside).unwrap();
        std::fs::write(outside.join("secret.txt"), "x").unwrap();
        std::fs::write(inside.join("a.txt"), "abc").unwrap();
        junction(&inside.join("j"), &outside);
        let root = open_root(&inside).unwrap();
        let open = |names: &[&str]| open_in(&root, names, Kind::Any, Make::Open, READ);
        assert!(open(&["a.txt"]).is_ok());
        assert!(open(&["j"]).is_err());
        assert!(open(&["j", "secret.txt"]).is_err());
        assert!(open(&["..", "out"]).is_err());
        assert!(open_in(&root, &["j", "new.txt"], Kind::File, Make::New, ALL).is_err());
        assert!(!outside.join("new.txt").exists());

        assert_eq!(links(&root), 1);
    }

    fn links(dir: &File) -> usize {
        let mut l = Listing::default();
        let mut n = 0;
        while let Some(f) = l.next(dir).unwrap() {
            n += usize::from(f.link);
        }
        n
    }

    /// `inside\sub\<l>` leads to `outside` (review R2 M1): nothing gets through it as the middle of a path, as the last
    /// name, or as the folder a rename goes to; without it the same calls work.
    fn nothing_goes_through(l: &str, make: impl FnOnce(&Path, &Path) -> bool) {
        let t = tempfile::tempdir().unwrap();
        let (inside, outside) = (t.path().join("in"), t.path().join("out"));
        std::fs::create_dir_all(inside.join("sub").join("real")).unwrap();
        std::fs::create_dir_all(outside.join("deep")).unwrap();
        std::fs::write(outside.join("secret.txt"), "x").unwrap();
        std::fs::write(outside.join("deep").join("secret.txt"), "x").unwrap();
        std::fs::write(inside.join("a.txt"), "abc").unwrap();
        if !make(&inside.join("sub").join(l), &outside) {
            return;
        }
        let root = open_root(&inside).unwrap();
        let bad = [
            &["sub", l][..],
            &["sub", l, "secret.txt"],
            &["sub", l, "deep"],
            &["sub", l, "deep", "secret.txt"],
        ];
        for names in bad {
            for kind in [Kind::Any, Kind::File, Kind::Folder] {
                for rights in [READ, ALL] {
                    let r = open_in(&root, names, kind, Make::Open, rights);
                    assert!(r.is_err(), "{names:?} {kind:?}");
                }
            }
        }
        for kind in [Kind::File, Kind::Folder] {
            for make in [Make::New, Make::OpenOrNew] {
                let r = open_in(&root, &["sub", l, "new"], kind, make, ALL);
                assert!(r.is_err(), "{kind:?} {make:?}");
            }
        }
        // As a rename's target folder: it can't be opened, and that is the only way to name one.
        assert!(open_in(&root, &["sub", l], Kind::Folder, Make::Open, READ).is_err());
        let (f, _) = open_in(&root, &["a.txt"], Kind::File, Make::Open, ALL).unwrap();
        let (sub, _) = open_in(&root, &["sub"], Kind::Folder, Make::Open, READ).unwrap();
        for replace in [false, true] {
            assert!(rename(&f, &sub, &format!("{l}\\x"), replace).is_err());
            // On the link itself: refused, never moved into what it leads to.
            assert!(rename(&f, &sub, l, replace).is_err(), "{replace}");
        }
        assert_eq!(links(&sub), 1);
        let all = |p: &Path| std::fs::read_dir(p).unwrap().count();
        assert_eq!((all(&outside), all(&outside.join("deep"))), (2, 1));
        assert_eq!(std::fs::read(outside.join("secret.txt")).unwrap(), b"x");
        // The same without a link.
        let (real, _) = open_in(&root, &["sub", "real"], Kind::Folder, Make::Open, READ).unwrap();
        rename(&f, &real, "x", false).unwrap();
        assert!(inside.join("sub").join("real").join("x").exists());
    }

    #[test]
    fn a_junction_in_the_middle_of_a_path_is_no_way_out() {
        nothing_goes_through("j", |at, to| {
            junction(at, to);
            true
        });
    }

    #[test]
    fn a_symbolic_link_to_a_folder_is_no_way_out() {
        nothing_goes_through("s", |at, to| {
            match std::os::windows::fs::symlink_dir(to, at) {
                Ok(()) => true,
                // ERROR_PRIVILEGE_NOT_HELD: neither an administrator nor developer mode.
                Err(e) if e.raw_os_error() == Some(1314) => {
                    eprintln!("SKIPPED: this account may not make symbolic links ({e})");
                    false
                }
                Err(e) => panic!("no symbolic link: {e}"),
            }
        });
    }

    /// A write far behind the contents: 4 GB of zeros weren't written for it.
    #[test]
    fn a_hole_costs_nothing_in_a_sparse_file() {
        use std::os::windows::fs::FileExt as _;
        let t = tempfile::tempdir().unwrap();
        let root = open_root(t.path()).unwrap();
        let (f, _) = open_in(&root, &["big"], Kind::File, Make::New, ALL).unwrap();
        assert_eq!(f.seek_write(b"start", 0).unwrap(), 5);
        assert_eq!(contents(&f).unwrap(), 5);
        let end = 4i64 << 30;
        set_end(&f, end).unwrap();
        assert_eq!(contents(&f).unwrap(), 5, "the rest has none");
        sparse(&f).unwrap();
        assert_eq!(f.seek_write(b"end", end as u64 - 3).unwrap(), 3);
        let i = info(&f).unwrap();
        assert_eq!(i.size, end as u64);
        assert!(i.allocated < 64 << 20, "{}", i.allocated);
    }

    /// Review R2 S2. Fails where the disk makes no short names: it would prove nothing.
    #[test]
    fn a_file_says_its_own_name_when_opened_by_the_short_one() {
        let t = tempfile::tempdir().unwrap();
        // `desktop.ini` itself fits 8.3 and has no second name.
        std::fs::write(t.path().join(".localized"), "x").unwrap();
        let root = open_root(t.path()).unwrap();
        let (f, new) =
            open_in(&root, &["LOCALI~1"], Kind::File, Make::Open, READ).expect("8.3 names on");
        assert!(!new);
        assert_eq!(own_name(&f).unwrap().to_lowercase(), ".localized");
        assert_eq!(serial(&f).unwrap(), serial(&root).unwrap());
    }

    #[test]
    fn make_write_rename_delete() {
        let t = tempfile::tempdir().unwrap();
        let root = open_root(t.path()).unwrap();
        open_in(&root, &["d"], Kind::Folder, Make::New, READ).unwrap();
        let (f, new) = open_in(&root, &["d", "a.txt"], Kind::File, Make::New, ALL).unwrap();
        assert!(new);
        mark(&f).unwrap();
        std::os::windows::fs::FileExt::seek_write(&f, b"hello", 0).unwrap();
        set_times(&f, 0, 0, 132_000_000_000_000_000).unwrap();
        let i = info(&f).unwrap();
        assert_eq!(
            (i.size, i.written, i.directory),
            (5, 132_000_000_000_000_000, false)
        );
        std::fs::write(t.path().join("b.txt"), "b").unwrap();
        assert!(rename(&f, &root, "b.txt", false).is_err());
        rename(&f, &root, "b.txt", true).unwrap();
        assert_eq!(std::fs::read(t.path().join("b.txt")).unwrap(), b"hello");
        assert!(
            std::fs::read_to_string(t.path().join("b.txt:Zone.Identifier"))
                .unwrap()
                .contains("ZoneId=3")
        );
        delete(&f).unwrap();
        drop(f);
        assert!(!t.path().join("b.txt").exists());
        assert!(volume(&root).unwrap().0 > 0);
        assert!(final_path(&root).unwrap().starts_with(r"\\?\"));
        assert_ne!(file_id(&root).unwrap(), 0);
    }
}
