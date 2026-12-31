//! What an administrator (or a leftover of a developer's tools) says about WebView2 in the registry. It wins over what
//! MyXterm asks for, so it is read before a page is made.

use crate::{Unsupported, rules};
use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, REG_ROUTINE_FLAGS, RRF_RT_REG_SZ,
    RRF_SUBKEY_WOW6432KEY, RegGetValueW,
};
use windows::core::PCWSTR;

const KEY: &str = r"Software\Policies\Microsoft\Edge\WebView2";

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

fn value(root: HKEY, what: &str, name: &str) -> Option<String> {
    read(root, &format!(r"{KEY}\{what}"), name, REG_ROUTINE_FLAGS(0))
}

/// The folder of the installed runtime's current version, looked up as Microsoft's loader does: for all users, then
/// for this one, in the part of the registry its 32-bit installer writes.
pub(crate) fn installed_folder(key: &str) -> Option<String> {
    [HKEY_LOCAL_MACHINE, HKEY_CURRENT_USER]
        .into_iter()
        .find_map(|root| read(root, key, "EBWebView", RRF_SUBKEY_WOW6432KEY))
        .filter(|v| !v.is_empty())
}

/// The runtime's folder that a policy names.
pub(crate) fn folder_of_policy() -> Option<String> {
    set("BrowserExecutableFolder")
}

fn read(root: HKEY, key: &str, name: &str, flags: REG_ROUTINE_FLAGS) -> Option<String> {
    let (key, name) = (wide(key), wide(name));
    let mut buffer = vec![0_u16; 4_096];
    let mut bytes = u32::try_from(buffer.len() * 2).ok()?;
    // SAFETY: the strings and the buffer live through the call, and `bytes` is the buffer's size.
    let r = unsafe {
        RegGetValueW(
            root,
            PCWSTR(key.as_ptr()),
            PCWSTR(name.as_ptr()),
            RRF_RT_REG_SZ | flags,
            None,
            Some(buffer.as_mut_ptr().cast()),
            Some(&mut bytes),
        )
    };
    if r != ERROR_SUCCESS {
        return None;
    }
    let text = String::from_utf16_lossy(&buffer[..(bytes as usize / 2).min(buffer.len())]);
    Some(text.trim_end_matches('\0').to_string())
}

/// The policy's value for this program: under its own name or for all.
fn set(what: &str) -> Option<String> {
    let exe = std::env::current_exe().ok();
    let exe = exe.as_ref().and_then(|e| e.file_name()?.to_str());
    [HKEY_LOCAL_MACHINE, HKEY_CURRENT_USER]
        .into_iter()
        .flat_map(|root| {
            [exe, Some("*")]
                .into_iter()
                .flatten()
                .map(move |n| (root, n))
        })
        .find_map(|(root, name)| value(root, what, name))
        .filter(|v| !v.is_empty())
}

/// Refuses pages under a policy that would change MyXterm's own rules, with the name of its value.
pub(crate) fn check() -> Result<(), Unsupported> {
    if set("UserDataFolder").is_some() {
        return Err(Unsupported::Policy("UserDataFolder".into()));
    }
    if let Some(a) = set("AdditionalBrowserArguments")
        && let Some(bad) = rules::foreign_argument(&a)
    {
        return Err(Unsupported::Policy(format!(
            "AdditionalBrowserArguments: {bad}"
        )));
    }
    Ok(())
}

/// Whether a policy chooses the runtime: MyXterm shows that, an administrator may have good reasons.
pub(crate) fn chooses_runtime() -> bool {
    [
        "BrowserExecutableFolder",
        "ReleaseChannels",
        "ChannelSearchKind",
    ]
    .into_iter()
    .any(|w| set(w).is_some())
}

pub(crate) fn clipboard_count() -> u64 {
    // SAFETY: only reads a counter.
    u64::from(unsafe { windows::Win32::System::DataExchange::GetClipboardSequenceNumber() })
}
