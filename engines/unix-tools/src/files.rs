//! Files in ways that need Windows itself. Unsafe code, like [`crate::console`].

use std::io;
use std::path::Path;

/// Puts `new` in the place of `original`, which keeps its access rights, its data streams and the time it was made. With
/// `backup`, the old text gets that name. When it fails, both texts are still there under one of the three names.
#[cfg(windows)]
pub fn replace(original: &Path, new: &Path, backup: Option<&Path>) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt as _;
    use windows_sys::Win32::Storage::FileSystem::ReplaceFileW;

    let wide = |path: &Path| -> io::Result<Vec<u16>> {
        // The full path, so that the system's own folder rules don't matter.
        let path = std::path::absolute(path)?;
        Ok(path.as_os_str().encode_wide().chain([0]).collect())
    };
    let (original, new) = (wide(original)?, wide(new)?);
    let backup = backup.map(wide).transpose()?;
    // SAFETY: the names end with a zero and live until the call is over; a null backup name, no flags and the two reserved null
    // pointers are what the function's description allows.
    let done = unsafe {
        ReplaceFileW(
            original.as_ptr(),
            new.as_ptr(),
            backup
                .as_ref()
                .map_or(std::ptr::null(), |name| name.as_ptr()),
            0,
            std::ptr::null(),
            std::ptr::null(),
        )
    };
    if done == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn replace(_: &Path, _: &Path, _: Option<&Path>) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}
