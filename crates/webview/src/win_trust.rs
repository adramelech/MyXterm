//! Whose code Microsoft's loader is about to put into this process: the engine's client library is looked up in the
//! registry, the user's own part of it included. It is loaded only if Microsoft signed it (review W-S1). An attacker
//! who can already write as this user is not kept out by this; a broken or foreign installation is.

use crate::{Unsupported, win_policy};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use windows::Win32::Foundation::{HWND, MAX_PATH};
use windows::Win32::Security::Cryptography::{
    CERT_CHAIN_POLICY_FLAGS, CERT_CHAIN_POLICY_MICROSOFT_ROOT, CERT_CHAIN_POLICY_PARA,
    CERT_CHAIN_POLICY_STATUS, CertVerifyCertificateChainPolicy,
    MICROSOFT_ROOT_CERT_CHAIN_POLICY_CHECK_APPLICATION_ROOT_FLAG,
};
use windows::Win32::Security::WinTrust::*;
use windows::Win32::System::LibraryLoader::{GetModuleFileNameW, GetModuleHandleW};
use windows::core::{PCWSTR, w};

/// Where the installer of the runtime writes the folder of its current version.
const INSTALLED: &str =
    r"Software\Microsoft\EdgeUpdate\ClientState\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}";

#[cfg(target_arch = "x86_64")]
const LIBRARY: &str = r"EBWebView\x64\EmbeddedBrowserWebView.dll";
#[cfg(target_arch = "aarch64")]
const LIBRARY: &str = r"EBWebView\arm64\EmbeddedBrowserWebView.dll";
#[cfg(target_arch = "x86")]
const LIBRARY: &str = r"EBWebView\x86\EmbeddedBrowserWebView.dll";

/// Libraries found to be Microsoft's by this process. Their folders carry the version, so a new one is asked again.
static GOOD: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

/// Before the loader is called.
pub(crate) fn check_installed() -> Result<(), Unsupported> {
    let folder = match win_policy::folder_of_policy() {
        // The policy's folder is the one of the version, as the loader takes it.
        Some(f) => f,
        None => win_policy::installed_folder(INSTALLED).ok_or(Unsupported::NotMicrosofts)?,
    };
    check(&Path::new(&folder).join(LIBRARY))
}

/// After it: the library that is in the process now is one that was checked.
pub(crate) fn check_loaded() -> Result<(), Unsupported> {
    let mut path = vec![0_u16; MAX_PATH as usize * 4];
    // SAFETY: asks for a module's name; the buffer lives through the call.
    let n = unsafe {
        GetModuleHandleW(w!("EmbeddedBrowserWebView.dll"))
            .map(|m| GetModuleFileNameW(Some(m), &mut path) as usize)
    };
    match n {
        Ok(n) if n > 0 && n < path.len() => check(Path::new(&String::from_utf16_lossy(&path[..n]))),
        _ => Err(Unsupported::NotMicrosofts),
    }
}

fn check(library: &Path) -> Result<(), Unsupported> {
    let mut good = GOOD.lock().unwrap_or_else(|e| e.into_inner());
    if good.iter().any(|g| g == library) {
        return Ok(());
    }
    if !signed_by_microsoft(library) {
        return Err(Unsupported::NotMicrosofts);
    }
    good.push(library.to_owned());
    Ok(())
}

/// A valid signature whose certificates end at a root of Microsoft's own. Asks nothing of the network.
pub(crate) fn signed_by_microsoft(file: &Path) -> bool {
    use std::os::windows::ffi::OsStrExt;
    let path: Vec<u16> = file.as_os_str().encode_wide().chain([0]).collect();
    let mut info = WINTRUST_FILE_INFO {
        cbStruct: size_of::<WINTRUST_FILE_INFO>() as u32,
        pcwszFilePath: PCWSTR(path.as_ptr()),
        ..Default::default()
    };
    let mut data = WINTRUST_DATA {
        cbStruct: size_of::<WINTRUST_DATA>() as u32,
        dwUIChoice: WTD_UI_NONE,
        fdwRevocationChecks: WTD_REVOKE_NONE,
        dwUnionChoice: WTD_CHOICE_FILE,
        Anonymous: WINTRUST_DATA_0 { pFile: &mut info },
        dwStateAction: WTD_STATEACTION_VERIFY,
        dwProvFlags: WTD_CACHE_ONLY_URL_RETRIEVAL | WTD_REVOCATION_CHECK_NONE,
        ..Default::default()
    };
    let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    // SAFETY: the structures and the path live until the state is closed below; what is read in between belongs to
    // that state, and every pointer is checked.
    unsafe {
        let valid = WinVerifyTrust(HWND::default(), &mut action, (&raw mut data).cast()) == 0;
        let ours = valid && {
            let state = WTHelperProvDataFromStateData(data.hWVTStateData);
            !state.is_null() && {
                let signer = WTHelperGetProvSignerFromChain(state, 0, false, 0);
                !signer.is_null() && microsofts_chain((*signer).pChainContext)
            }
        };
        data.dwStateAction = WTD_STATEACTION_CLOSE;
        WinVerifyTrust(HWND::default(), &mut action, (&raw mut data).cast());
        ours
    }
}

/// # Safety
/// `chain` is null or a chain that lives through the call.
unsafe fn microsofts_chain(
    chain: *const windows::Win32::Security::Cryptography::CERT_CHAIN_CONTEXT,
) -> bool {
    if chain.is_null() {
        return false;
    }
    // Microsoft's roots for its products, then the one for its programs.
    [
        CERT_CHAIN_POLICY_FLAGS(0),
        MICROSOFT_ROOT_CERT_CHAIN_POLICY_CHECK_APPLICATION_ROOT_FLAG,
    ]
    .into_iter()
    .any(|flags| {
        let para = CERT_CHAIN_POLICY_PARA {
            cbSize: size_of::<CERT_CHAIN_POLICY_PARA>() as u32,
            dwFlags: flags,
            ..Default::default()
        };
        let mut status = CERT_CHAIN_POLICY_STATUS {
            cbSize: size_of::<CERT_CHAIN_POLICY_STATUS>() as u32,
            ..Default::default()
        };
        // SAFETY: the caller's promise for the chain; the rest is ours.
        let asked = unsafe {
            CertVerifyCertificateChainPolicy(
                CERT_CHAIN_POLICY_MICROSOFT_ROOT,
                chain,
                &para,
                &mut status,
            )
        };
        asked.as_bool() && status.dwError == 0
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_microsofts_signature_counts() {
        let me = std::env::current_exe().expect("exe");
        assert!(!signed_by_microsoft(&me), "our own test isn't signed");
        assert!(!signed_by_microsoft(Path::new(r"C:\no\such\file.dll")));
        if win_policy::folder_of_policy().is_none()
            && let Some(f) = win_policy::installed_folder(INSTALLED)
        {
            let real = Path::new(&f).join(LIBRARY);
            assert!(signed_by_microsoft(&real), "{real:?}");
            // One changed byte, and it isn't theirs any more.
            let mut bytes = std::fs::read(&real).expect("read");
            let at = bytes.len() / 2;
            bytes[at] ^= 1;
            let copy = std::env::temp_dir().join(format!("web-trust-{}.dll", std::process::id()));
            std::fs::write(&copy, bytes).expect("write");
            let still = signed_by_microsoft(&copy);
            let _ = std::fs::remove_file(&copy);
            assert!(!still);
        }
    }
}
