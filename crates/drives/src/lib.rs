//! The Windows calls behind the Commander's list of drives. Everything that decides something is in
//! `myxterm-files::drives`; this crate only asks Windows. On other systems there are no drive letters and the three
//! functions answer "none".
#![deny(unsafe_op_in_unsafe_fn)]

/// What `GetDriveTypeW` says a drive is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Disk,
    Removable,
    Network,
    Cd,
    Ram,
    Other,
}

/// The drive letters in use: bit 0 is `A:`, bit 25 is `Z:`. Touches no media.
pub fn letters() -> u32 {
    #[cfg(windows)]
    return win::letters();
    #[cfg(not(windows))]
    0
}

/// The kind of drive `letter`. Touches no media.
pub fn kind(letter: char) -> Kind {
    #[cfg(windows)]
    return win::kind(letter);
    #[cfg(not(windows))]
    {
        let _ = letter;
        Kind::Other
    }
}

/// The volume label of drive `letter`. Reads the media: it can block for a long time (a network drive that doesn't
/// answer), so call it off the UI thread and don't wait for it forever.
pub fn volume_label(letter: char) -> Option<String> {
    #[cfg(windows)]
    return win::volume_label(letter);
    #[cfg(not(windows))]
    {
        let _ = letter;
        None
    }
}

#[cfg(windows)]
mod win {
    use super::Kind;
    use windows_sys::Win32::Storage::FileSystem::{
        GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW,
    };
    use windows_sys::Win32::System::Diagnostics::Debug::{
        SEM_FAILCRITICALERRORS, SetThreadErrorMode,
    };

    /// `X:\`, NUL-terminated.
    fn root(letter: char) -> [u16; 4] {
        [letter as u16, u16::from(b':'), u16::from(b'\\'), 0]
    }

    pub(super) fn letters() -> u32 {
        // SAFETY: no arguments.
        unsafe { GetLogicalDrives() }
    }

    pub(super) fn kind(letter: char) -> Kind {
        let root = root(letter);
        // SAFETY: a NUL-terminated string that lives over the call.
        match unsafe { GetDriveTypeW(root.as_ptr()) } {
            // DRIVE_REMOVABLE, DRIVE_FIXED, DRIVE_REMOTE, DRIVE_CDROM, DRIVE_RAMDISK
            2 => Kind::Removable,
            3 => Kind::Disk,
            4 => Kind::Network,
            5 => Kind::Cd,
            6 => Kind::Ram,
            _ => Kind::Other,
        }
    }

    pub(super) fn volume_label(letter: char) -> Option<String> {
        let root = root(letter);
        let mut name = [0u16; 261];
        // SAFETY: this thread's error mode only (an empty drive answers with an error instead of a system dialog); the
        // buffer and its length match; every other output is null, which the call allows.
        let ok = unsafe {
            SetThreadErrorMode(SEM_FAILCRITICALERRORS, std::ptr::null_mut());
            GetVolumeInformationW(
                root.as_ptr(),
                name.as_mut_ptr(),
                name.len() as u32,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                0,
            )
        };
        if ok == 0 {
            return None;
        }
        let len = name.iter().position(|&u| u == 0).unwrap_or(name.len());
        Some(String::from_utf16_lossy(&name[..len]))
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn this_machine_has_its_system_drive() {
        let system = std::env::var("SystemDrive").expect("SystemDrive");
        let letter = system
            .chars()
            .next()
            .expect("a letter")
            .to_ascii_uppercase();
        let mask = letters();
        assert!(mask & (1 << (letter as u32 - 'A' as u32)) != 0, "{mask:#x}");
        assert_eq!(kind(letter), Kind::Disk);
        for (i, l) in ('A'..='Z').enumerate() {
            if mask & (1 << i) != 0 {
                println!("{l}: {:?}", kind(l));
            }
        }
        // A label may be empty; asking must work.
        assert!(volume_label(letter).is_some());
    }
}
