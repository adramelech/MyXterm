//! Windows Hello for our window; where it isn't set up, the system's password window. The password typed there passes
//! through this process to `LogonUserW` and is overwritten at once; it is checked for the account MyXterm runs in and
//! no other. A wrong one counts as at the Windows sign-in.

use crate::{Answer, NoWay, Way};
use std::time::Duration;
use windows::Security::Credentials::UI::{
    UserConsentVerificationResult as Got, UserConsentVerifier, UserConsentVerifierAvailability,
};
use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND};
use windows::Win32::Security::Authentication::Identity::{GetUserNameExW, NameSamCompatible};
use windows::Win32::Security::Credentials::{
    CRED_PACK_FLAGS, CREDUI_INFOW, CREDUIWIN_GENERIC, CredPackAuthenticationBufferW,
    CredUIPromptForWindowsCredentialsW, CredUnPackAuthenticationBufferW,
};
use windows::Win32::Security::{LOGON32_LOGON_INTERACTIVE, LOGON32_PROVIDER_DEFAULT, LogonUserW};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::System::WinRT::IUserConsentVerifierInterop;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
use windows::core::{HSTRING, PCWSTR, PWSTR, factory, w};
use windows_future::IAsyncOperation;
use zeroize::Zeroize;

const ERROR_CANCELLED: u32 = 1223;
const ERROR_LOGON_FAILURE: u32 = 1326;
const ERROR_ACCOUNT_RESTRICTION: u32 = 1327;
/// Longer than any name or password Windows takes there (513 and 256 characters).
const ROOM: usize = 1024;

pub fn way() -> Result<Way, NoWay> {
    let hello = UserConsentVerifier::CheckAvailabilityAsync().and_then(|a| a.join());
    Ok(match hello {
        Ok(UserConsentVerifierAvailability::Available) => Way::WindowsHello,
        // Not there, not set up, forbidden, or a Windows without it.
        _ => Way::WindowsPassword,
    })
}

pub fn ask(way: Way, reason: &str, window: Option<isize>) -> Answer {
    let window = HWND(window.unwrap_or_default() as *mut _);
    match way {
        Way::WindowsHello => match hello(reason, window) {
            Ok(got) => from_hello(got),
            Err(e) => Answer::Failed(e.message()),
        },
        _ => password(reason, window),
    }
}

fn hello(reason: &str, window: HWND) -> windows::core::Result<Got> {
    let interop = factory::<UserConsentVerifier, IUserConsentVerifierInterop>()?;
    // SAFETY: `window` is a window of this process (or null); the message is copied by the call.
    let asked: IAsyncOperation<Got> =
        unsafe { interop.RequestVerificationForWindowAsync(window, &HSTRING::from(reason))? };
    asked.join()
}

/// Only "verified" opens the lock.
fn from_hello(got: Got) -> Answer {
    match got {
        Got::Verified => Answer::Yes,
        Got::Canceled => Answer::Cancelled,
        Got::RetriesExhausted => Answer::No,
        other => Answer::Failed(format!("Windows Hello {}", other.0)),
    }
}

/// `COMPUTER\name` or `DOMAIN\name` of the account of this process, with the 0 at the end.
fn account() -> Option<Vec<u16>> {
    let mut name = vec![0u16; ROOM];
    let mut len = name.len() as u32;
    // SAFETY: the buffer has `len` characters.
    let ok = unsafe { GetUserNameExW(NameSamCompatible, Some(PWSTR(name.as_mut_ptr())), &mut len) };
    ok.then(|| {
        name.truncate(len as usize);
        name.push(0);
        name
    })
}

fn password(reason: &str, window: HWND) -> Answer {
    let Some(mut me) = account() else {
        return Answer::Failed("GetUserNameExW".into());
    };
    let mut typed = match prompt(reason, window, &mut me) {
        Ok(typed) => typed,
        Err(answer) => return answer,
    };
    let answer = check(&me, &typed);
    typed.zeroize();
    answer
}

/// The system's window, with our account's name filled in. The password typed, with the 0 at the end.
fn prompt(reason: &str, window: HWND, me: &mut [u16]) -> Result<Vec<u16>, Answer> {
    let message = HSTRING::from(reason);
    let info = CREDUI_INFOW {
        cbSize: size_of::<CREDUI_INFOW>() as u32,
        hwndParent: window,
        pszMessageText: PCWSTR(message.as_ptr()),
        pszCaptionText: w!("MyXterm"),
        ..Default::default()
    };
    let mut filled = vec![0u8; 4 * ROOM];
    let mut filled_len = filled.len() as u32;
    // SAFETY: both strings end with 0 and the buffer has `filled_len` bytes.
    let packed = unsafe {
        CredPackAuthenticationBufferW(
            CRED_PACK_FLAGS(0),
            PCWSTR(me.as_ptr()),
            w!(""),
            Some(filled.as_mut_ptr()),
            &mut filled_len,
        )
    };
    if packed.is_err() {
        filled_len = 0;
    }
    let (mut out, mut out_len, mut package) = (std::ptr::null_mut(), 0u32, 0u32);
    // SAFETY: every pointer is to a live local; the result buffer is ours to free with CoTaskMemFree.
    let said = unsafe {
        CredUIPromptForWindowsCredentialsW(
            Some(&info),
            0,
            &mut package,
            (filled_len > 0).then_some(filled.as_ptr().cast()),
            filled_len,
            &mut out,
            &mut out_len,
            None,
            CREDUIWIN_GENERIC,
        )
    };
    match said {
        0 if !out.is_null() => {}
        ERROR_CANCELLED => return Err(Answer::Cancelled),
        e => return Err(Answer::Failed(format!("CredUI {e}"))),
    }
    let (mut name, mut pass) = (vec![0u16; ROOM], vec![0u16; ROOM]);
    let (mut name_len, mut pass_len) = (ROOM as u32, ROOM as u32);
    // SAFETY: `out` has `out_len` bytes from the call above; the two buffers have the lengths given.
    let opened = unsafe {
        let r = CredUnPackAuthenticationBufferW(
            CRED_PACK_FLAGS(0),
            out,
            out_len,
            Some(PWSTR(name.as_mut_ptr())),
            &mut name_len,
            None,
            None,
            Some(PWSTR(pass.as_mut_ptr())),
            &mut pass_len,
        );
        std::slice::from_raw_parts_mut(out.cast::<u8>(), out_len as usize).zeroize();
        CoTaskMemFree(Some(out));
        r
    };
    if let Err(e) = opened {
        pass.zeroize();
        return Err(Answer::Failed(e.message()));
    }
    // The name typed doesn't matter: the password is checked for our own account.
    Ok(pass)
}

/// Whether `typed` is the password of `me`.
fn check(me: &[u16], typed: &[u16]) -> Answer {
    // `LogonUserW` wants the two parts of `DOMAIN\name` apart.
    let Some(at) = me.iter().position(|c| *c == u16::from(b'\\')) else {
        return Answer::Failed("GetUserNameExW".into());
    };
    let (mut domain, name) = (me[..at].to_vec(), &me[at + 1..]);
    domain.push(0);
    let mut token = HANDLE::default();
    // SAFETY: the three strings end with 0; a token that was given is closed.
    let result = unsafe {
        let r = LogonUserW(
            PCWSTR(name.as_ptr()),
            PCWSTR(domain.as_ptr()),
            PCWSTR(typed.as_ptr()),
            LOGON32_LOGON_INTERACTIVE,
            LOGON32_PROVIDER_DEFAULT,
            &mut token,
        );
        if !token.is_invalid() {
            let _ = CloseHandle(token);
        }
        r
    };
    match result {
        Ok(()) => Answer::Yes,
        Err(e) => refused((e.code().0 as u32) & 0xffff, typed.first() == Some(&0)),
    }
}

/// Nothing but a sign-in that worked opens the lock. An account without a password can't be checked: Windows refuses an
/// empty one here even if it is right.
fn refused(code: u32, empty: bool) -> Answer {
    match code {
        ERROR_LOGON_FAILURE => Answer::No,
        ERROR_ACCOUNT_RESTRICTION if empty => Answer::NoWay("no password".into()),
        e => Answer::Failed(format!("Windows error {e}")),
    }
}

pub fn idle() -> Option<Duration> {
    let mut last = LASTINPUTINFO {
        cbSize: size_of::<LASTINPUTINFO>() as u32,
        dwTime: 0,
    };
    // SAFETY: the structure is ours and has its size; both calls only read.
    let (known, now) = unsafe { (GetLastInputInfo(&mut last), GetTickCount()) };
    // Both count milliseconds and start again at 0 after 49 days.
    (known.as_bool()).then(|| Duration::from_millis(u64::from(now.wrapping_sub(last.dwTime))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_verified_opens() {
        assert_eq!(from_hello(Got::Verified), Answer::Yes);
        for n in 1..20 {
            assert_ne!(from_hello(Got(n)), Answer::Yes, "{n}");
        }
        for (code, empty) in [
            (1326, true),
            (1326, false),
            (1327, true),
            (1327, false),
            (0, true),
        ] {
            assert_ne!(refused(code, empty), Answer::Yes);
        }
    }

    #[test]
    fn the_own_account_has_a_name() {
        let name = account().expect("a name");
        assert_eq!(name.last(), Some(&0));
        assert!(name.contains(&u16::from(b'\\')));
    }
}
