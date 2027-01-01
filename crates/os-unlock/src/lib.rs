//! Asks the operating system whether the person at the computer is the one who is signed in (APP-110).
//!
//! No password of our own and nothing kept: the system asks in its own window and says yes or no. Both functions wait
//! (for a service, or for a person): never call them on the interface's thread.
//!
//! | System | How |
//! |---|---|
//! | macOS | `LAContext`, "device owner": Touch ID, Apple Watch or the account's password |
//! | Windows | Windows Hello (`UserConsentVerifier`); without it the system's password window, checked with `LogonUserW` for the account MyXterm runs in |
//! | Linux | polkit, action [`ACTION`] (installed by the .deb and .rpm) |

pub use myxterm_app_lock::Answer;

#[cfg(target_os = "macos")]
#[path = "mac.rs"]
mod sys;
#[cfg(windows)]
#[path = "win.rs"]
mod sys;
#[cfg(target_os = "linux")]
#[path = "polkit.rs"]
mod sys;
#[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
#[path = "none.rs"]
mod sys;

/// Our polkit action (packaging/linux/org.myxterm.unlock.policy).
pub const ACTION: &str = "org.myxterm.unlock";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Way {
    /// Touch ID, Apple Watch or the account's password.
    MacOwner,
    WindowsHello,
    WindowsPassword,
    Polkit,
}

impl Way {
    pub const ALL: [Way; 4] = [
        Way::MacOwner,
        Way::WindowsHello,
        Way::WindowsPassword,
        Way::Polkit,
    ];

    /// Its name in the settings file.
    pub fn word(self) -> &'static str {
        match self {
            Way::MacOwner => "mac-owner",
            Way::WindowsHello => "windows-hello",
            Way::WindowsPassword => "windows-password",
            Way::Polkit => "polkit",
        }
    }

    /// The system itself said that it can ask. For the others the first question shows it (polkit needs a program of
    /// the desktop that asks; an account can have a rule against a password sign-in): ask once before relying on it.
    pub fn sure(self) -> bool {
        matches!(self, Way::MacOwner | Way::WindowsHello)
    }
}

/// Why this system can't be asked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NoWay {
    /// The account has no password.
    NoPassword,
    /// polkit isn't there.
    NoPolkit,
    /// polkit doesn't know our action: MyXterm wasn't installed by a package.
    NoAction,
    /// It would say yes without asking anybody: for root, or by a rule of the administrator. Then a click unlocks.
    NoQuestion,
    NotHere,
    Failed(String),
}

/// How this system can be asked now.
pub fn way() -> Result<Way, NoWay> {
    sys::way()
}

/// Asks in the way [`way`] found just now, and waits for the answer. `reason` is a sentence of ours in the system's window (not on Linux, where the text is
/// the one of the installed action); `window` the native handle of ours it belongs to (Windows).
pub fn ask(way: Way, reason: &str, window: Option<isize>) -> Answer {
    sys::ask(way, reason, window)
}

/// How long ago anything was typed or moved in the whole session, where the system tells (not on Linux). For what MyXterm
/// can't see itself: keys typed into a web page's own view.
pub fn idle() -> Option<std::time::Duration> {
    sys::idle()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// They are in settings files: never renamed, never twice.
    #[test]
    fn each_way_has_a_word_of_its_own() {
        assert_eq!(
            Way::ALL.map(Way::word),
            ["mac-owner", "windows-hello", "windows-password", "polkit"]
        );
    }
}
