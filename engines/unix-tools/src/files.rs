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

/// Makes `path` a file that only this user, the system and administrators may open, whatever its folder allows. It is created when
/// it isn't there; a text in it stays. A disk without rights (FAT) has nothing to set.
#[cfg(windows)]
pub fn only_for_the_owner(path: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt as _;
    use std::os::windows::io::{AsRawHandle as _, FromRawHandle as _, OwnedHandle};
    use std::ptr::null_mut;
    use windows_sys::Win32::Foundation::{
        ERROR_CALL_NOT_IMPLEMENTED, ERROR_INVALID_FUNCTION, ERROR_NOT_SUPPORTED,
        INVALID_HANDLE_VALUE, LocalFree,
    };
    use windows_sys::Win32::Security::Authorization::{
        ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
    };
    use windows_sys::Win32::Security::{
        DACL_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR,
        SECURITY_ATTRIBUTES, SetKernelObjectSecurity,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
        OPEN_ALWAYS, READ_CONTROL, WRITE_DAC,
    };

    struct Descriptor(PSECURITY_DESCRIPTOR);
    impl Drop for Descriptor {
        fn drop(&mut self) {
            // SAFETY: Windows made it and says to free it like this; nobody uses it afterwards.
            unsafe { LocalFree(self.0) };
        }
    }

    // `P`: nothing comes from the folder. Not `OW`, the owner: in a window opened as administrator that is the group.
    let rights = format!("D:P(A;;FA;;;{})(A;;FA;;;SY)(A;;FA;;;BA)", this_users_sid()?);
    let rights: Vec<u16> = rights.encode_utf16().chain([0]).collect();
    let path: Vec<u16> = std::path::absolute(path)?
        .as_os_str()
        .encode_wide()
        .chain([0])
        .collect();
    let mut descriptor = Descriptor(null_mut());
    // SAFETY: a text that ends with a zero and a place for the pointer; nobody asks for the size.
    let made = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            rights.as_ptr(),
            SDDL_REVISION_1,
            &raw mut descriptor.0,
            null_mut(),
        )
    };
    if made == 0 {
        return Err(io::Error::last_os_error());
    }
    let for_a_new_one = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor.0,
        bInheritHandle: 0,
    };
    // SAFETY: the path ends with a zero; `for_a_new_one` and its descriptor live until the call is over.
    let file = unsafe {
        CreateFileW(
            path.as_ptr(),
            READ_CONTROL | WRITE_DAC,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            &raw const for_a_new_one,
            OPEN_ALWAYS,
            FILE_ATTRIBUTE_NORMAL,
            null_mut(),
        )
    };
    if file == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: a new handle that nobody else has.
    let file = unsafe { OwnedHandle::from_raw_handle(file) };
    // SAFETY: the handle is open with the right to do this, and the descriptor is whole.
    let set = unsafe {
        SetKernelObjectSecurity(
            file.as_raw_handle(),
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            descriptor.0,
        )
    };
    if set == 0 {
        let err = io::Error::last_os_error();
        let none_here = [
            ERROR_CALL_NOT_IMPLEMENTED,
            ERROR_INVALID_FUNCTION,
            ERROR_NOT_SUPPORTED,
        ]
        .map(u32::cast_signed);
        if !err
            .raw_os_error()
            .is_some_and(|code| none_here.contains(&code))
        {
            return Err(err);
        }
    }
    Ok(())
}

/// The user this process runs as, as `S-1-5-21-…`.
#[cfg(windows)]
fn this_users_sid() -> io::Result<String> {
    use std::os::windows::io::{AsRawHandle as _, FromRawHandle as _, OwnedHandle};
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
    use windows_sys::Win32::Security::{GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    let mut token = std::ptr::null_mut();
    // SAFETY: the process itself, and a place for the handle.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &raw mut token) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: a new handle that nobody else has.
    let token = unsafe { OwnedHandle::from_raw_handle(token) };
    // Room for the structure and the longest SID (68 bytes), aligned for a pointer.
    let mut room = [0_u64; 16];
    let mut length = 0;
    // SAFETY: the room is as long as it says and aligned for `TOKEN_USER`.
    let got = unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            room.as_mut_ptr().cast(),
            size_of_val(&room) as u32,
            &raw mut length,
        )
    };
    if got == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut text = std::ptr::null_mut();
    // SAFETY: Windows has filled in a `TOKEN_USER`, whose SID lies in `room`; `text` is a place for the pointer.
    let made = unsafe {
        ConvertSidToStringSidW(
            (*room.as_ptr().cast::<TOKEN_USER>()).User.Sid,
            &raw mut text,
        )
    };
    if made == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: a text that ends with a zero; it is read up to there and then freed once.
    unsafe {
        let length = (0..).take_while(|&at| *text.add(at) != 0).count();
        let sid = String::from_utf16_lossy(std::slice::from_raw_parts(text, length));
        LocalFree(text.cast());
        Ok(sid)
    }
}

/// On other systems, as bash does it.
#[cfg(not(windows))]
pub fn only_for_the_owner(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
    let file = std::fs::File::options()
        .append(true)
        .create(true)
        .mode(0o600)
        .open(path)?;
    file.set_permissions(std::fs::Permissions::from_mode(0o600))
}
