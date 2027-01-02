//! Credentials tool tab: MyXterm's answer to MobaXterm's password manager.
//!
//! Named credentials (a login name plus a password or key passphrase) are shared by many sessions; rotating one
//! updates every session that uses it. Secrets live only in the OS store (macOS Keychain, Windows Credential Manager,
//! Linux Secret Service) through `myxterm-vault`. This view never shows a secret: it can add, rotate, rename and
//! delete. DES-005: no reveal, the scope (which hosts may receive the secret) is stored with the secret, and
//! listing never reads the keychain.
//!
//! VAULT-102: a credential's secret may instead live in 1Password, Bitwarden or KeePassXC. The form then takes a
//! reference (kept in the keychain record with the scope) and offers Test, which fetches once off the UI thread and
//! reports only the length; the value is wiped at once.

use crate::assets::icon;
use crate::secure_input::SecureInput;
use crate::select_text::{SelectText, list_text, page_text};
use crate::text_input::TextInput;
use crate::theme::{c, color, size};
use crate::workspace::{ButtonKind, Workspace, keycap, plate, virt_view};
use gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight, KeyDownEvent, Task,
    Window, div, prelude::*, px,
};
use myxterm_l10n::{tr, trn};
use myxterm_vault::credentials::{Credential, CredentialStore, Kind};
use myxterm_vault::external::{
    self, BitwardenField, Cancel, ExecIdentity, ExternalRef, FetchOptions, OwnedUnlockPrompt,
    ProviderKind, TrustProblem,
};
use myxterm_vault::{Error as VaultError, Secret, SecretStore};
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;

pub(crate) type Store = CredentialStore<Box<dyn SecretStore>>;

/// Tells the workspace the credential list changed (the session editor's picker re-reads it).
pub enum CredentialsEvent {
    Changed,
}

enum FormMode {
    Add,
    Rotate { id: String, label: String },
}

/// Reference fields for the external sources (only the chosen provider's are shown).
struct ExternalFields {
    op_ref: Entity<TextInput>,
    bw_id: Entity<TextInput>,
    kp_db: Entity<TextInput>,
    kp_entry: Entity<TextInput>,
    /// KeePassXC database password for Test only: handed to keepassxc-cli's stdin once, never stored.
    kp_password: Entity<SecureInput>,
}

enum TestState {
    Idle,
    /// The program that would run, shown for confirmation before its first run (or again after it changed).
    Confirm {
        found: Box<ExecIdentity>,
        previous: Option<Box<ExecIdentity>>,
    },
    Running,
    Done(Result<String, TestError>),
}

/// A failed Test: MyXterm's own message, the program involved, and what the CLI printed (kept apart, F15).
struct TestError {
    message: String,
    program: Option<String>,
    cli_text: Option<String>,
}

impl TestError {
    fn plain(message: impl Into<String>) -> TestError {
        TestError {
            message: message.into(),
            program: None,
            cli_text: None,
        }
    }

    fn from_vault(e: &VaultError, program: Option<&ExecIdentity>) -> TestError {
        TestError {
            message: e.to_string(),
            program: program.map(|i| i.executed.display().to_string()),
            cli_text: e.cli_text(),
        }
    }
}

/// What a confirmed program receives, for the confirmation card.
fn receives(kind: ProviderKind) -> &'static str {
    match kind {
        ProviderKind::OnePassword => {
            tr!(
                safety,
                "It will be able to read your 1Password vaults through the 1Password app's authorization."
            )
        }
        ProviderKind::Bitwarden => {
            tr!(
                safety,
                "It will receive your Bitwarden session key (BW_SESSION), which unlocks your whole vault."
            )
        }
        ProviderKind::KeePassXc => {
            tr!(
                safety,
                "It will receive the master password of the database you test with."
            )
        }
    }
}

struct Form {
    mode: FormMode,
    label: Entity<TextInput>,
    username: Entity<TextInput>,
    hosts: Entity<TextInput>,
    secret: Entity<SecureInput>,
    confirm: Entity<SecureInput>,
    kind: Kind,
    presence: bool,
    /// "May be sent unencrypted" (plain FTP, Telnet, serial): an explicit choice, off by default.
    unencrypted: bool,
    /// `None` = stored in the system keychain; else the password manager that holds the secret.
    source: Option<ProviderKind>,
    ext: ExternalFields,
    test: TestState,
    /// Show the separate "what the CLI printed" block of a failed Test.
    show_cli: bool,
    test_cancel: Option<Cancel>,
    _test: Option<Task<()>>,
    error: Option<String>,
    /// Focus handles of the form's chips, checkboxes and buttons (its text fields have their own), made on first use.
    stops: RefCell<Vec<(CredStop, FocusHandle)>>,
}

/// One Tab stop of the credential form. The order is explicit ([`cred_tab_order`]): text and secret fields are not
/// GPUI tab stops, so GPUI's window-wide `focus_next` skipped them and Tab never reached Secret, Again or a
/// password manager's fields (BUG-077).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum CredStop {
    Name,
    Kind(Kind),
    Source(Option<ProviderKind>),
    LoginName,
    Hosts,
    Secret,
    Again,
    OpRef,
    BwId,
    KpDb,
    KpEntry,
    KpPassword,
    Test,
    CancelTest,
    Trust,
    DontRun,
    CliText,
    Presence,
    Unencrypted,
    Cancel,
    Save,
}

/// Which controls the Test row shows.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum TestShape {
    /// Test (before a test, or after one ended).
    Ready,
    /// Cancel test.
    Running,
    /// Trust and test, Don't run it.
    Confirm,
}

/// What [`cred_tab_order`] needs to know about the form as it is now.
#[derive(Clone, Copy, Debug)]
struct CredShape {
    adding: bool,
    kind: Kind,
    source: Option<ProviderKind>,
    test: TestShape,
    /// A failed Test left "What the CLI printed" to open.
    cli_text: bool,
}

/// The credential form's Tab order: every control it draws, in visual order (name, type, source, login name, allowed
/// hosts, the secret or the password manager's fields and Test, the two checkboxes, Cancel, Save). Changing a secret
/// shows only Secret, Again, Cancel and Save. Tab wraps from the last stop to the first.
fn cred_tab_order(s: &CredShape) -> Vec<CredStop> {
    let mut v = Vec::new();
    if s.adding {
        v.extend([
            CredStop::Name,
            CredStop::Kind(Kind::Password),
            CredStop::Kind(Kind::KeyPassphrase),
            CredStop::Source(None),
            CredStop::Source(Some(ProviderKind::OnePassword)),
            CredStop::Source(Some(ProviderKind::Bitwarden)),
            CredStop::Source(Some(ProviderKind::KeePassXc)),
            CredStop::LoginName,
            CredStop::Hosts,
        ]);
    }
    match s.source.filter(|_| s.adding) {
        None => v.extend([CredStop::Secret, CredStop::Again]),
        Some(k) => {
            match k {
                ProviderKind::OnePassword => v.push(CredStop::OpRef),
                ProviderKind::Bitwarden => v.push(CredStop::BwId),
                ProviderKind::KeePassXc => {
                    v.extend([CredStop::KpDb, CredStop::KpEntry, CredStop::KpPassword])
                }
            }
            match s.test {
                TestShape::Ready => v.push(CredStop::Test),
                TestShape::Running => v.push(CredStop::CancelTest),
                TestShape::Confirm => v.extend([CredStop::Trust, CredStop::DontRun]),
            }
            if s.cli_text {
                v.push(CredStop::CliText);
            }
        }
    }
    if s.adding {
        v.push(CredStop::Presence);
        if s.source.is_none() && s.kind == Kind::Password {
            v.push(CredStop::Unencrypted);
        }
    }
    v.extend([CredStop::Cancel, CredStop::Save]);
    v
}

impl Form {
    fn shape(&self) -> CredShape {
        CredShape {
            adding: matches!(self.mode, FormMode::Add),
            kind: self.kind,
            source: self.source,
            test: match self.test {
                TestState::Running => TestShape::Running,
                TestState::Confirm { .. } => TestShape::Confirm,
                TestState::Idle | TestState::Done(_) => TestShape::Ready,
            },
            cli_text: matches!(&self.test, TestState::Done(Err(e)) if e.cli_text.is_some()),
        }
    }

    /// The focus handle of `stop`: a field's own, or one the form keeps for a chip, checkbox or button.
    fn stop_handle(&self, stop: CredStop, cx: &App) -> FocusHandle {
        match stop {
            CredStop::Name => self.label.focus_handle(cx),
            CredStop::LoginName => self.username.focus_handle(cx),
            CredStop::Hosts => self.hosts.focus_handle(cx),
            CredStop::Secret => self.secret.focus_handle(cx),
            CredStop::Again => self.confirm.focus_handle(cx),
            CredStop::OpRef => self.ext.op_ref.focus_handle(cx),
            CredStop::BwId => self.ext.bw_id.focus_handle(cx),
            CredStop::KpDb => self.ext.kp_db.focus_handle(cx),
            CredStop::KpEntry => self.ext.kp_entry.focus_handle(cx),
            CredStop::KpPassword => self.ext.kp_password.focus_handle(cx),
            _ => {
                let mut stops = self.stops.borrow_mut();
                if let Some((_, h)) = stops.iter().find(|(s, _)| *s == stop) {
                    return h.clone();
                }
                let h = cx.focus_handle().tab_stop(true);
                stops.push((stop, h.clone()));
                h
            }
        }
    }

    /// Whether the keyboard is in one of the form's text or secret fields.
    fn field_focused(&self, window: &Window, cx: &App) -> bool {
        [
            &self.label.focus_handle(cx),
            &self.username.focus_handle(cx),
            &self.hosts.focus_handle(cx),
            &self.ext.op_ref.focus_handle(cx),
            &self.ext.bw_id.focus_handle(cx),
            &self.ext.kp_db.focus_handle(cx),
            &self.ext.kp_entry.focus_handle(cx),
        ]
        .iter()
        .any(|h| h.is_focused(window))
            || [&self.secret, &self.confirm, &self.ext.kp_password]
                .iter()
                .any(|e| e.focus_handle(cx).is_focused(window))
    }

    /// Stops a running Test and wipes every secret field.
    fn discard(self, cx: &mut Context<CredentialsView>) {
        if let Some(c) = &self.test_cancel {
            c.cancel();
        }
        for f in [&self.secret, &self.confirm, &self.ext.kp_password] {
            f.update(cx, |t, cx| t.clear(cx));
        }
    }

    /// The reference typed for the chosen provider, validated (a KeePassXC database must exist).
    fn external_ref(&self, cx: &App) -> Result<Option<ExternalRef>, String> {
        let text = |e: &Entity<TextInput>| e.read(cx).text().trim().to_string();
        let r = match self.source {
            None => return Ok(None),
            Some(ProviderKind::OnePassword) => ExternalRef::OnePassword {
                item_ref: text(&self.ext.op_ref),
            },
            Some(ProviderKind::Bitwarden) => ExternalRef::Bitwarden {
                item_id: text(&self.ext.bw_id),
                field: BitwardenField::Password,
            },
            Some(ProviderKind::KeePassXc) => ExternalRef::KeePassXc {
                database_path: PathBuf::from(expand_home(&text(&self.ext.kp_db))),
                entry_path: text(&self.ext.kp_entry),
            },
        };
        r.validate().map_err(|e| e.to_string())?;
        Ok(Some(r))
    }
}

/// The page's texts that can be selected: the page, the form and the form's Test row.
const PAGE: &str = "credentials";
const FORM: &str = "credentials-form";
const TEST: &str = "credentials-test";

/// `~/x` → the home directory joined with `x` (the user typed a path, not a shell word: nothing else is expanded).
fn expand_home(p: &str) -> String {
    match (p.strip_prefix("~/").or(p.strip_prefix("~\\")), dirs_home()) {
        (Some(rest), Some(home)) => home.join(rest).to_string_lossy().into_owned(),
        _ => p.to_string(),
    }
}

fn dirs_home() -> Option<PathBuf> {
    crate::platform::home_dir()
}

/// The App Store edition reads no password from another program: an imported credential of that kind says so.
fn password_program() -> &'static str {
    tr!(
        "This credential is read by a password manager's program, and the App Store edition can't start programs. Choose the system keychain and type the password once."
    )
}

/// One line about how each provider unlocks, shown under the source chips.
fn provider_note(kind: ProviderKind) -> String {
    if crate::edition::STORE {
        return password_program().into();
    }
    if !external::SUPPORTED {
        return tr!(
            "Password managers as credential sources are not available on Windows yet: this part hasn't been tried on a real Windows computer."
        )
        .into();
    }
    let note: String = match kind {
        ProviderKind::OnePassword => tr!("Read with the 1Password CLI (op) when a session connects. Turn on Settings > Developer > Integrate with 1Password CLI; the 1Password app asks for Touch ID / Windows Hello. MyXterm never sees your 1Password password.").into(),
        ProviderKind::Bitwarden => tr!(
            "Read with the Bitwarden CLI (bw). When a session connects and Bitwarden is locked, its card asks for the session key that `bw unlock --raw` prints; MyXterm never asks for your master password. {state}",
            state = if fetches().providers().get(ProviderKind::Bitwarden).has_session() {
                tr!("MyXterm has a session key now; only bw receives it.")
            } else {
                tr!("MyXterm has no session key now, so Bitwarden counts as locked.")
            }
        ),
        ProviderKind::KeePassXc => tr!("Read with keepassxc-cli. The database password is asked each time it's needed, goes straight to keepassxc-cli and is never stored. Databases that need a key file or hardware key aren't supported yet.").into(),
    };
    tr!(
        "{note} Allowed hosts are required for password managers.",
        note = note
    )
}

fn kdbx_placeholder() -> &'static str {
    if cfg!(windows) {
        tr!(
            ctx = "placeholder, Windows path",
            r"e.g. C:\Users\you\Documents\Passwords.kdbx"
        )
    } else if cfg!(target_os = "macos") {
        tr!(
            ctx = "placeholder, macOS path",
            "e.g. ~/Documents/Passwords.kdbx (absolute path or ~/)"
        )
    } else {
        tr!(
            ctx = "placeholder, Linux path",
            "e.g. ~/Passwords.kdbx (absolute path or ~/)"
        )
    }
}

pub struct CredentialsView {
    /// The page's scroll position and scrollbar (BUG-110).
    pub(crate) scroll: crate::page_scroll::PageScroll,
    store: Result<Store, String>,
    /// Stored one-time codes (OTP-001): listed under the credentials, removed here.
    codes: Result<Vec<myxterm_vault::otp::OtpRow>, String>,
    confirm_code: Option<String>,
    /// The API tokens of virtualization servers (VIRT-001): id and server. No logins, so not among the credentials.
    tokens: Result<Vec<(String, String)>, String>,
    confirm_token: Option<String>,
    /// credential id → number of saved sessions that reference it.
    usage: HashMap<String, usize>,
    form: Option<Form>,
    confirm_delete: Option<String>,
    /// "Remove unconfirmed" was pressed once (VAULT-103). The task takes that back after a few seconds.
    confirm_unused: Option<Task<()>>,
    /// A row whose "may be sent unencrypted" is about to be turned on (second click confirms).
    confirm_unencrypted: Option<String>,
    notice: Option<String>,
    /// A secret-store operation is running on the vault thread (BUG-019): what it is doing ("Saving ... in the macOS
    /// Keychain…"), later why it is slow. Save, Delete and the toggles wait while it is set.
    busy: Option<String>,
    /// The last secret-store operation failed: shown in the warning colour, never hidden by a later notice.
    failure: Option<String>,
    _job: Option<Task<()>>,
    /// Linux without a Secret Service provider: why nothing can be stored (never a plaintext fallback).
    keyring_problem: Option<String>,
    focus: FocusHandle,
    _probe: Option<Task<()>>,
}

impl EventEmitter<CredentialsEvent> for CredentialsView {}

impl Focusable for CredentialsView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// Opens the credential index next to the sessions file, backed by this platform's secret store.
pub fn open_store() -> Result<Store, String> {
    let (dir, secrets) = store_place()?;
    CredentialStore::load(dir.join("credentials.toml"), secrets)
        .map(|s| s.with_queue(fetches()))
        .map_err(|e| e.to_string())
}

/// The one queue of this process for password managers' programs, and the programs it confirmed. Every store shares it, so
/// many tabs that need the same password get it from one run (VAULT-102). Nothing is looked up or started until first use.
pub(crate) fn fetches() -> std::sync::Arc<external::FetchQueue> {
    static ALL: std::sync::OnceLock<std::sync::Arc<external::FetchQueue>> =
        std::sync::OnceLock::new();
    ALL.get_or_init(|| std::sync::Arc::new(external::FetchQueue::new(Default::default())))
        .clone()
}

/// The folder of the index files and the secret store that goes with it.
pub(crate) fn store_place() -> Result<(PathBuf, Box<dyn SecretStore>), String> {
    // Demo mode (screenshots, UI tests): a throw-away index and an in-memory secret store, so the real
    // keychain is never touched. The memory store lives for the whole process.
    if std::env::var_os("MYXTERM_DEMO").is_some() {
        use std::sync::{Arc, OnceLock};
        static DEMO: OnceLock<Arc<myxterm_vault::MemoryStore>> = OnceLock::new();
        let mem = DEMO
            .get_or_init(|| Arc::new(myxterm_vault::MemoryStore::default()))
            .clone();
        return Ok((crate::workspace::demo_dir(), Box::new(mem)));
    }
    let dir = myxterm_sessions::data_dir().ok_or_else(|| tr!("no home directory").to_string())?;
    Ok((dir, myxterm_vault::platform_store()))
}

/// Ids and labels of the logins, for pickers (never touches the keychain). A key's passphrase is no login.
pub fn labels() -> Vec<(String, String)> {
    open_store()
        .map(|s| {
            s.list()
                .iter()
                .filter(|e| e.kind == Kind::Password)
                .map(|e| (e.id.clone(), e.label.clone()))
                .collect()
        })
        .unwrap_or_default()
}

/// Ids of the saved key passphrases: a session that names one has no login (the editor says which it is).
pub fn key_passphrases() -> Vec<String> {
    open_store()
        .map(|s| {
            s.list()
                .iter()
                .filter(|e| e.kind == Kind::KeyPassphrase)
                .map(|e| e.id.clone())
                .collect()
        })
        .unwrap_or_default()
}

impl CredentialsView {
    pub fn new(usage: HashMap<String, usize>, cx: &mut Context<Self>) -> CredentialsView {
        // Linux: ask the session bus for a Secret Service provider off the UI thread, so a desktop without one gets
        // a clear message before anyone types a password (macOS and Windows always have their store).
        let probe =
            (cfg!(target_os = "linux") && std::env::var_os("MYXTERM_DEMO").is_none()).then(|| {
                let work = cx
                    .background_executor()
                    .spawn(async { myxterm_vault::probe_platform_store() });
                cx.spawn(async move |this, cx| {
                    let r = work.await;
                    let _ = this.update(cx, |v, cx| {
                        v.keyring_problem = r.err().map(|e| e.to_string());
                        cx.notify();
                    });
                })
            });
        CredentialsView {
            scroll: crate::page_scroll::PageScroll::new(),
            store: open_store(),
            codes: crate::one_time_codes::listed(),
            tokens: virt_view::stored_tokens(),
            confirm_token: None,
            confirm_code: None,
            usage,
            form: None,
            confirm_delete: None,
            confirm_unused: None,
            confirm_unencrypted: None,
            notice: None,
            busy: None,
            failure: None,
            _job: None,
            keyring_problem: None,
            focus: cx.focus_handle(),
            _probe: probe,
        }
    }

    /// The "used by N sessions" count of credential `id`, as the tab shows it.
    #[cfg(test)]
    pub(crate) fn used_by(&self, id: &str) -> usize {
        self.usage.get(id).copied().unwrap_or(0)
    }

    /// Re-reads the index (a credential was added elsewhere, e.g. "Remember this password") and the usage counts.
    pub fn reload(&mut self, usage: HashMap<String, usize>, cx: &mut Context<Self>) {
        self.store = open_store();
        self.codes = crate::one_time_codes::listed();
        self.tokens = virt_view::stored_tokens();
        self.usage = usage;
        cx.notify();
    }

    /// Removes a stored one-time code (after a second click): its setup key goes from the system's store.
    fn remove_code(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.confirm_code.as_deref() != Some(id) {
            self.confirm_code = Some(id.to_string());
            cx.notify();
            return;
        }
        self.confirm_code = None;
        self.keep_keyboard(window, cx);
        let id = id.to_string();
        self.store_job(
            tr!("Removing the one-time code\u{2026}").into(),
            move |_| crate::one_time_codes::remove_locked(&id),
            |v, r, _, _| {
                match r {
                    Ok(()) => {
                        v.notice = Some(
                            tr!("The one-time code was removed. Sign-ins ask for it again.").into(),
                        )
                    }
                    Err(e) => {
                        v.failure = Some(tr!("Couldn't remove the one-time code: {e}", e = e))
                    }
                }
                v.codes = crate::one_time_codes::listed();
            },
            window,
            cx,
        );
    }

    fn codes_view(&self, cx: &mut Context<Self>) -> Option<gpui::Div> {
        let codes = match &self.codes {
            Ok(codes) if codes.is_empty() => return None,
            Ok(codes) => codes.as_slice(),
            Err(_) => &[],
        };
        let mut list = div()
            .flex()
            .flex_col()
            .rounded(px(8.0))
            .border_1()
            .border_color(c(color::SEPARATOR))
            .overflow_hidden();
        for (i, r) in codes.iter().enumerate() {
            let id = r.id.clone();
            let armed = self.confirm_code.as_deref() == Some(r.id.as_str());
            list =
                list.child(
                    div()
                        .min_h(px(40.0))
                        .py_1()
                        .px_3()
                        .flex()
                        .items_center()
                        .gap_3()
                        .bg(c(color::SURFACE))
                        .when(i > 0, |d| d.border_t_1().border_color(c(color::SEPARATOR)))
                        .child(icon("lock", 16.0, color::TEXT_SECONDARY).flex_none())
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_color(c(color::TEXT))
                                .child(format!("{}@{}:{}", r.user, r.host, r.port)),
                        )
                        .child(
                            Workspace::button(
                                "code-del",
                                "close",
                                if armed {
                                    tr!(button, "Remove? Click again")
                                } else {
                                    tr!(button, ctx = "one-time code", "Remove")
                                },
                                false,
                            )
                            .id(("code-del", i))
                            .h(px(28.0))
                            .when(armed, |d| d.text_color(c(color::ERROR)))
                            .on_click(cx.listener(
                                move |this, _, window, cx| this.remove_code(&id, window, cx),
                            )),
                        ),
                );
        }
        Some(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(tr!("One-time codes")),
                )
                .child(
                    div()
                        .text_size(px(size::UI_SECONDARY))
                        .text_color(c(color::TEXT_TERTIARY))
                        .child(tr!(
                            "Set up in a session's editor. Deleting a session keeps its code here."
                        )),
                )
                .child(match &self.codes {
                    Ok(_) => list,
                    Err(e) => div()
                        .text_size(px(size::UI_SECONDARY))
                        .text_color(c(color::ERROR))
                        .child(tr!("The list of one-time codes can't be read: {e}", e = e)),
                }),
        )
    }

    /// The button pressed goes away with its row, and the keyboard with it: the page takes it (BUG-277).
    fn keep_keyboard(&self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
    }

    /// Forgets a virtualization server and the secret of its token (after a second click).
    pub(crate) fn forget_token(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let mut rows = self.tokens.iter().flatten();
        let Some((id, name)) = rows.find(|t| t.0 == id).cloned() else {
            return;
        };
        if self.confirm_token.as_ref() != Some(&id) {
            self.confirm_token = Some(id);
            cx.notify();
            return;
        }
        self.confirm_token = None;
        self.keep_keyboard(window, cx);
        self.store_job(
            virt_view::removing(&name),
            move |_| virt_view::forget_token_locked(&id),
            move |v, r, _, _| {
                match virt_view::removed(&name, r) {
                    Ok(said) => v.notice = Some(said),
                    Err(said) => v.failure = Some(said),
                }
                v.tokens = virt_view::stored_tokens();
            },
            window,
            cx,
        );
    }

    fn tokens_view(&self, cx: &mut Context<Self>) -> Option<gpui::Div> {
        let small = |text: String, col| {
            div()
                .text_size(px(size::UI_SECONDARY))
                .text_color(c(col))
                .child(text)
        };
        let rows = match &self.tokens {
            Ok(rows) if rows.is_empty() => return None,
            Ok(rows) => rows,
            Err(e) => return Some(small(e.clone(), color::ERROR)),
        };
        let mut list = div().flex().flex_col().gap_2();
        for (i, (id, name)) in rows.iter().enumerate() {
            let armed = self.confirm_token.as_ref() == Some(id);
            let short = crate::vnc_view::cut(name, 24);
            let label = match armed {
                true => tr!("Forget {name}? Click again", name = short),
                false => tr!(
                    ctx = "button: a virtualization server",
                    "Forget {name}",
                    name = short
                ),
            };
            let id = id.clone();
            list = list.child(
                div()
                    .min_h(px(40.0))
                    .py_1()
                    .px_3()
                    .flex()
                    .items_center()
                    .gap_3()
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(c(color::SEPARATOR))
                    .bg(c(color::SURFACE))
                    .child(icon("lock", 16.0, color::TEXT_SECONDARY).flex_none())
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .text_color(c(color::TEXT))
                                    .child(tr!("Proxmox server {name}", name = name)),
                            )
                            .child(small(
                                tr!("The secret of its API token. No session can use it; forgetting it removes the server from the Proxmox list.")
                                    .into(),
                                color::TEXT_TERTIARY,
                            )),
                    )
                    .child(
                        Workspace::button_kind(("token-forget", i), "close", label, ButtonKind::Secondary)
                            .h(px(28.0))
                            .when(armed, |d| d.text_color(c(color::ERROR)))
                            .on_click(cx.listener(move |v, _, window, cx| {
                                v.forget_token(&id, window, cx)
                            })),
                    ),
            );
        }
        Some(list)
    }

    /// Turns "may be sent unencrypted" on (after a second click) or off for credential `id`. The flag lives in the
    /// keychain record (authoritative) and as a hint in the index.
    fn toggle_unencrypted(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Ok(store) = self.store.as_ref() else {
            return;
        };
        let Some(row) = store.get(id) else {
            return;
        };
        let current = row.unencrypted;
        let label = row.label.clone();
        if !current && self.confirm_unencrypted.as_deref() != Some(id) {
            self.confirm_unencrypted = Some(id.to_string());
            cx.notify();
            return;
        }
        self.confirm_unencrypted = None;
        let id = id.to_string();
        self.store_job(
            tr!(
                "Updating \u{201c}{label}\u{201d} in the {store}\u{2026}",
                label = label,
                store = store_name()
            ),
            move |store| {
                let mut c = store.details(&id).map_err(|e| e.to_string())?;
                c.allow_unencrypted = !current;
                store.update(&id, c).map_err(|e| e.to_string())?;
                if let Ok(c) = store.details(&id) {
                    crate::vault_io::remember_details(&c);
                }
                Ok(())
            },
            move |v, r, _, cx| {
                match r {
                    Ok(()) if current => {
                        v.notice = Some(tr!(
                            "\u{201c}{label}\u{201d} is sent only over encrypted connections again.",
                            label = label
                        ))
                    }
                    Ok(()) => v.notice = Some(tr!(
                        safety,
                        "\u{201c}{label}\u{201d} may now be sent over plain FTP, Telnet and serial to its allowed hosts (never to PROD sessions). The identity strip says so whenever it is used.",
                        label = label
                    )),
                    Err(e) => v.failure = Some(tr!("Couldn't change \u{201c}{label}\u{201d}: {e}", label = label, e = e)),
                }
                cx.emit(CredentialsEvent::Changed);
            },
            window,
            cx,
        );
    }

    /// Runs `job` with a freshly opened store on the vault thread, never on the UI thread (BUG-019: RC1 froze in
    /// `SecItemAdd`). While it runs, `busy` is shown and the store's buttons wait; after
    /// [`crate::vault_io::STORE_TIMEOUT`] the text says the store hasn't answered and the job keeps waiting. `done`
    /// gets the outcome on the UI thread, after the index was re-read. One job at a time; writes are serialized with
    /// "Remember this password". Nothing falls back to another store (ADR-0008).
    fn store_job<T: Send + 'static>(
        &mut self,
        busy: String,
        job: impl FnOnce(&mut Store) -> Result<T, String> + Send + 'static,
        done: impl FnOnce(&mut Self, Result<T, String>, &mut Window, &mut Context<Self>) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.busy.is_some() {
            return;
        }
        self.busy = Some(busy);
        self.notice = None;
        self.failure = None;
        let rx = crate::vault_io::spawn(move || {
            let _one_at_a_time = crate::vault_io::write_lock();
            let mut store = open_store()?;
            job(&mut store)
        });
        self._job = Some(cx.spawn_in(window, async move |this, cx| {
            let timer = cx
                .background_executor()
                .timer(crate::vault_io::STORE_TIMEOUT);
            let result = match crate::vault_io::first_or_late(rx, timer).await {
                crate::vault_io::Waited::Done(r) => r,
                crate::vault_io::Waited::Late(rx) => {
                    let _ = this.update(cx, |v, cx| {
                        v.busy = Some(crate::vault_io::slow_text(store_name()));
                        cx.notify();
                    });
                    rx.await.ok()
                }
            };
            let result = result.unwrap_or_else(|| Err(crate::vault_io::lost().to_string()));
            let _ = this.update_in(cx, |v, window, cx| {
                v.busy = None;
                v._job = None;
                // Another write may have changed the index too (a remembered password): re-read it, keeping the
                // confirmed password-manager programs.
                v.reload_index();
                done(v, result, window, cx);
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// Re-reads the index (no keychain access), keeping this view's providers (confirmed programs).
    fn reload_index(&mut self) {
        let queue = self.store.as_ref().ok().map(|s| s.fetch_queue());
        self.store = open_store().map(|s| match queue {
            Some(q) => s.with_queue(q),
            None => s,
        });
    }

    /// Whether a secret-store operation is running (the form's Save and the rows' buttons wait).
    fn is_busy(&self) -> bool {
        self.busy.is_some()
    }

    pub fn set_usage(&mut self, usage: HashMap<String, usize>, cx: &mut Context<Self>) {
        self.usage = usage;
        cx.notify();
    }

    fn field(
        placeholder: &str,
        value: &str,
        mono: bool,
        cx: &mut Context<Self>,
    ) -> Entity<TextInput> {
        cx.new(|cx| {
            let t = TextInput::new(placeholder, value, cx).max_len(256);
            if mono { t.mono() } else { t }
        })
    }

    /// A password or passphrase field: a wiped fixed buffer, never a `String` (BUG-074).
    fn secret_field(placeholder: &'static str, cx: &mut Context<Self>) -> Entity<SecureInput> {
        cx.new(|cx| SecureInput::new(placeholder, cx))
    }

    fn external_fields(cx: &mut Context<Self>) -> ExternalFields {
        let wide = |placeholder: &str, max: usize, cx: &mut Context<Self>| {
            cx.new(|cx| {
                TextInput::new(placeholder, "", cx)
                    .mono()
                    .first_line_paste()
                    .max_len(max)
            })
        };
        ExternalFields {
            op_ref: wide("op://vault/item/password", 512, cx),
            bw_id: wide(
                tr!("item id (UUID) from `bw list items --search <name>`"),
                36,
                cx,
            ),
            kp_db: wide(kdbx_placeholder(), 1024, cx),
            kp_entry: wide(
                tr!("entry path in the database, e.g. Network/core-switch"),
                512,
                cx,
            ),
            kp_password: Self::secret_field(tr!("only for Test: used once, never stored"), cx),
        }
    }

    fn open_add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let form = Form {
            mode: FormMode::Add,
            label: Self::field(tr!("e.g. Lab admin, Core switches (RADIUS)"), "", false, cx),
            username: Self::field(tr!("login name (optional)"), "", true, cx),
            hosts: Self::field(
                tr!("e.g. *.lab.example, 192.0.2.*  (empty = any host)"),
                "",
                true,
                cx,
            ),
            secret: Self::secret_field(tr!("password or key passphrase"), cx),
            confirm: Self::secret_field(tr!(ctx = "password field", "type it again"), cx),
            kind: Kind::Password,
            presence: false,
            unencrypted: false,
            source: None,
            ext: Self::external_fields(cx),
            test: TestState::Idle,
            show_cli: false,
            test_cancel: None,
            _test: None,
            error: None,
            stops: RefCell::default(),
        };
        if let Some(old) = self.form.take() {
            old.discard(cx);
        }
        window.focus(&form.label.focus_handle(cx), cx);
        self.form = Some(form);
        self.notice = None;
        cx.notify();
    }

    fn open_rotate(
        &mut self,
        id: String,
        label: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let form = Form {
            mode: FormMode::Rotate { id, label },
            label: Self::field("", "", false, cx),
            username: Self::field("", "", true, cx),
            hosts: Self::field("", "", true, cx),
            secret: Self::secret_field(tr!("new password or passphrase"), cx),
            confirm: Self::secret_field(tr!(ctx = "password field", "type it again"), cx),
            kind: Kind::Password,
            presence: false,
            unencrypted: false,
            source: None,
            ext: Self::external_fields(cx),
            test: TestState::Idle,
            show_cli: false,
            test_cancel: None,
            _test: None,
            error: None,
            stops: RefCell::default(),
        };
        if let Some(old) = self.form.take() {
            old.discard(cx);
        }
        window.focus(&form.secret.focus_handle(cx), cx);
        self.form = Some(form);
        self.notice = None;
        cx.notify();
    }

    /// The credential fields shared by both storage choices (name, type, login, hosts, presence).
    fn credential_from(form: &Form, cx: &App) -> Result<Credential, String> {
        let text = |e: &Entity<TextInput>| e.read(cx).text().trim().to_string();
        let label = text(&form.label);
        if label.is_empty() {
            return Err(tr!("Give the credential a name.").into());
        }
        Ok(Credential {
            id: String::new(),
            label,
            username: Some(text(&form.username)).filter(|u| !u.is_empty()),
            kind: form.kind,
            hosts: text(&form.hosts)
                .split([',', ' '])
                .map(str::trim)
                .filter(|h| !h.is_empty())
                .map(str::to_string)
                .collect(),
            require_presence: form.presence,
            source: None,
            allow_unencrypted: form.unencrypted && form.source.is_none(),
        })
    }

    /// Saves a credential whose secret lives in a password manager (nothing is fetched here).
    fn submit_external(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = self.form.as_mut() else {
            return;
        };
        let cred = match Self::credential_from(form, cx).and_then(|mut cred| {
            cred.source = form.external_ref(cx)?;
            Ok(cred)
        }) {
            Ok(c) => c,
            Err(e) => {
                form.error = Some(e);
                cx.notify();
                return;
            }
        };
        form.error = None;
        let provider = cred.source.as_ref().map(ExternalRef::kind);
        let label = cred.label.clone();
        self.store_job(
            tr!("Saving \u{201c}{label}\u{201d}\u{2026}", label = label),
            move |store| {
                let id = store.add_external(cred).map_err(|e| e.to_string())?;
                if let Ok(c) = store.details(&id) {
                    crate::vault_io::remember_details(&c);
                }
                Ok(())
            },
            move |v, r, window, cx| match r {
                Ok(()) => {
                    if let Some(f) = v.form.take() {
                        f.discard(cx);
                    }
                    v.notice = Some(tr!(
                        "Saved \u{201c}{label}\u{201d}. The secret stays in {manager} and is fetched only when a session connects.",
                        label = label,
                        manager = provider.map_or(tr!("the password manager"), ProviderKind::name)
                    ));
                    cx.emit(CredentialsEvent::Changed);
                    window.focus(&v.focus, cx);
                }
                Err(e) => v.fail_form(tr!("Not saved: {e}.", e = e), cx),
            },
            window,
            cx,
        );
    }

    /// A failed save: shown on the form if it is still open, else as the page's failure line.
    fn fail_form(&mut self, msg: String, _cx: &mut Context<Self>) {
        match self.form.as_mut() {
            Some(f) => f.error = Some(msg),
            None => self.failure = Some(msg),
        }
    }

    /// Test: is the program the confirmed one, is it installed, does fetching work? Nothing runs before the user
    /// has confirmed the program (path and owner). The run is queued on the provider's worker thread; the result
    /// says only that a value was received (DES-005 §8.1: never the value or its length).
    fn run_test(&mut self, cx: &mut Context<Self>) {
        let Some(form) = self.form.as_mut() else {
            return;
        };
        let Ok(store) = self.store.as_ref() else {
            return;
        };
        if matches!(form.test, TestState::Running) {
            return;
        }
        form.show_cli = false;
        if !external::SUPPORTED {
            form.test = TestState::Done(Err(TestError::plain(if crate::edition::STORE {
                password_program()
            } else {
                tr!("Password managers are not available on Windows yet.")
            })));
            cx.notify();
            return;
        }
        let r = match form.external_ref(cx) {
            Ok(Some(r)) => r,
            Ok(None) => return,
            Err(e) => {
                form.test = TestState::Done(Err(TestError::plain(e)));
                cx.notify();
                return;
            }
        };
        if r.kind() == ProviderKind::KeePassXc && form.ext.kp_password.read(cx).is_empty() {
            form.test = TestState::Done(Err(TestError::plain(tr!(
                "Enter the database password to test."
            ))));
            cx.notify();
            return;
        }
        let kind = r.kind();
        // The confirmed program lives in the OS store: read it on the vault thread (BUG-019), into the same providers
        // this view's store uses.
        let queue = store.fetch_queue();
        form.test = TestState::Running;
        let rx = crate::vault_io::spawn(move || {
            // The person asked to look: a program installed or moved since the last look is found.
            queue.providers().get(kind).look_again();
            open_store().map(|s| s.with_queue(queue).provider_status(kind))
        });
        form._test = Some(cx.spawn(async move |this, cx| {
            let status = rx
                .await
                .unwrap_or_else(|_| Err(crate::vault_io::lost().to_string()));
            let _ = this.update(cx, |v, cx| {
                if let Some(f) = v.form.as_mut() {
                    f.test = TestState::Idle;
                    f._test = None;
                }
                match status {
                    Ok(status) => v.after_provider_status(r, status, cx),
                    Err(e) => {
                        if let Some(f) = v.form.as_mut() {
                            f.test = TestState::Done(Err(TestError::plain(e)));
                        }
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn after_provider_status(
        &mut self,
        r: ExternalRef,
        status: Result<ExecIdentity, VaultError>,
        cx: &mut Context<Self>,
    ) {
        let Some(form) = self.form.as_mut() else {
            return;
        };
        match status {
            Ok(_) => self.start_test(r, cx),
            Err(VaultError::Untrusted(u))
                if matches!(
                    u.problem,
                    TrustProblem::NotConfirmed | TrustProblem::Changed
                ) && u.found.is_some() =>
            {
                let u = *u;
                form.test = TestState::Confirm {
                    found: Box::new(u.found.expect("checked")),
                    previous: u.confirmed.map(Box::new),
                };
                cx.notify();
            }
            Err(e) => {
                let shown = match &e {
                    VaultError::Untrusted(u) => u.found.clone().or(u.confirmed.clone()),
                    _ => None,
                };
                form.test = TestState::Done(Err(TestError::from_vault(&e, shown.as_ref())));
                cx.notify();
            }
        }
    }

    /// The user confirmed the program on the card: remember it (OS keychain) and run the Test.
    fn confirm_and_test(&mut self, cx: &mut Context<Self>) {
        let Some(form) = self.form.as_mut() else {
            return;
        };
        let Ok(store) = self.store.as_ref() else {
            return;
        };
        let TestState::Confirm { found, .. } = &form.test else {
            return;
        };
        let found = (**found).clone();
        // Remembered in the OS store: written on the vault thread (BUG-019), into the same providers this view's
        // store uses.
        let queue = store.fetch_queue();
        form.test = TestState::Running;
        let f2 = found.clone();
        let rx = crate::vault_io::spawn(move || {
            let _one_at_a_time = crate::vault_io::write_lock();
            open_store().and_then(|s| {
                s.with_queue(queue)
                    .confirm_provider(&f2)
                    .map_err(|e| e.to_string())
            })
        });
        form._test = Some(cx.spawn(async move |this, cx| {
            let r = rx
                .await
                .unwrap_or_else(|_| Err(crate::vault_io::lost().to_string()));
            let _ = this.update(cx, |v, cx| {
                if let Some(f) = v.form.as_mut() {
                    f._test = None;
                    match r {
                        Ok(()) => {
                            f.test = TestState::Idle;
                            v.test_after_confirm(cx);
                        }
                        Err(e) => {
                            f.test = TestState::Done(Err(TestError {
                                message: e,
                                program: Some(found.executed.display().to_string()),
                                cli_text: None,
                            }))
                        }
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn test_after_confirm(&mut self, cx: &mut Context<Self>) {
        let Some(form) = self.form.as_mut() else {
            return;
        };
        match form.external_ref(cx) {
            Ok(Some(r)) => self.start_test(r, cx),
            Ok(None) => {}
            Err(e) => {
                if let Some(f) = self.form.as_mut() {
                    f.test = TestState::Done(Err(TestError::plain(e)));
                }
                cx.notify();
            }
        }
    }

    fn start_test(&mut self, r: ExternalRef, cx: &mut Context<Self>) {
        let Some(form) = self.form.as_mut() else {
            return;
        };
        let Ok(store) = self.store.as_ref() else {
            return;
        };
        let program = store.providers().get(r.kind()).confirmed();
        // The KeePassXC password is taken out of the field now: one use, then wiped.
        let pw = form.ext.kp_password.update(cx, |t, cx| {
            t.take_with(cx, |s| Secret::from_slice(s.as_bytes()))
        });
        let unlock: Option<OwnedUnlockPrompt> = (r.kind() == ProviderKind::KeePassXc
            && !pw.is_empty())
        .then(|| {
            let once = std::sync::Mutex::new(Some(pw));
            Box::new(move |_: ProviderKind, _: &str| once.lock().ok()?.take()) as OwnedUnlockPrompt
        });
        let cancel = Cancel::new();
        let handle = store.fetch_queue().test(
            r,
            FetchOptions {
                timeout: external::DEFAULT_TIMEOUT,
                cancel: cancel.clone(),
                unlock,
            },
        );
        form.test_cancel = Some(cancel);
        form.test = TestState::Running;
        // The worker thread wakes this task when done: no UI-thread or shared-pool blocking.
        form._test = Some(cx.spawn(async move |this, cx| {
            let result = handle
                .result()
                .await
                .map(|rep| {
                    tr!(
                        "OK, a secret was received. {cli} {version} at {path} (owner {owner}).",
                        cli = rep.version.identity.provider.cli_name(),
                        version = rep.version.version,
                        path = rep.version.identity.executed.display(),
                        owner = rep.version.identity.owner_label()
                    )
                })
                .map_err(|e| TestError::from_vault(&e, program.as_ref()));
            let _ = this.update(cx, |this, cx| {
                if let Some(f) = this.form.as_mut() {
                    f.test = TestState::Done(result);
                    f.test_cancel = None;
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn cancel_test(&mut self, cx: &mut Context<Self>) {
        if let Some(f) = self.form.as_mut() {
            if let Some(c) = f.test_cancel.take() {
                c.cancel();
            }
            f._test = None;
            f.test = TestState::Done(Err(TestError::plain(tr!(
                "Test cancelled. If the password manager still shows a prompt, dismiss it: the request was abandoned."
            ))));
        }
        cx.notify();
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = self.form.as_mut() else {
            return;
        };
        if matches!(form.mode, FormMode::Add)
            && let Err(why) = index_writable()
        {
            form.error = Some(why);
            cx.notify();
            return;
        }
        if matches!(form.mode, FormMode::Add) && form.source.is_some() {
            return self.submit_external(window, cx);
        }
        if self.busy.is_some() || self.store.is_err() {
            return;
        }
        // Read the two secret fields and clear them immediately, whatever happens next.
        // "Type it again" is compared inside the fields; the value leaves only as the vault's zeroizing secret.
        let verdict = form.secret.read(cx).check_again(form.confirm.read(cx));
        let secret = form.secret.update(cx, |t, cx| {
            t.take_with(cx, |s| Secret::from_slice(s.as_bytes()))
        });
        form.confirm.update(cx, |t, cx| t.clear(cx));
        if let Err(why) = verdict {
            // Nothing is written; the keyboard stays in the form, on the first secret field.
            form.error = Some(again_text(why).into());
            window.focus(&form.secret.focus_handle(cx), cx);
            cx.notify();
            return;
        }
        form.error = None;
        let store = store_name();
        match form.mode {
            FormMode::Add => {
                let cred = match Self::credential_from(form, cx) {
                    Ok(c) => c,
                    Err(e) => {
                        form.error = Some(e);
                        cx.notify();
                        return;
                    }
                };
                let label = cred.label.clone();
                self.store_job(
                    tr!(
                        "Saving \u{201c}{label}\u{201d} in the {store}\u{2026}",
                        label = label,
                        store = store
                    ),
                    move |s| {
                        let id = s.add(cred, &secret).map_err(|e| e.to_string())?;
                        if let Ok(c) = s.details(&id) {
                            crate::vault_io::remember_details(&c);
                        }
                        Ok(())
                    },
                    move |v, r, window, cx| {
                        v.saved(
                            r,
                            tr!(
                                "Saved \u{201c}{label}\u{201d} in the {store}.",
                                label = label,
                                store = store
                            ),
                            None,
                            window,
                            cx,
                        )
                    },
                    window,
                    cx,
                );
            }
            FormMode::Rotate { ref id, ref label } => {
                let (id, label) = (id.clone(), label.clone());
                let id2 = id.clone();
                self.store_job(
                    tr!(
                        "Saving the new secret of \u{201c}{label}\u{201d} in the {store}\u{2026}",
                        label = label,
                        store = store
                    ),
                    move |s| s.rotate(&id2, &secret).map_err(|e| e.to_string()),
                    move |v, r, window, cx| {
                        v.saved(
                            r,
                            tr!(
                                "Updated the secret of \u{201c}{label}\u{201d}.",
                                label = label
                            ),
                            Some(id),
                            window,
                            cx,
                        )
                    },
                    window,
                    cx,
                );
            }
        }
        cx.notify();
    }

    /// The outcome of Save: close the form and say where it went, or keep the form open with why it failed (its
    /// secret fields were already wiped; type them again). `rotated`: a new secret may be released again (it was
    /// rejected only as the old value).
    fn saved(
        &mut self,
        r: Result<(), String>,
        msg: String,
        rotated: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match r {
            Ok(()) => {
                if let Some(id) = rotated {
                    crate::ssh_tab::clear_rejected(&id);
                }
                if let Some(f) = self.form.take() {
                    f.discard(cx);
                }
                self.notice = Some(msg);
                cx.emit(CredentialsEvent::Changed);
                window.focus(&self.focus, cx);
            }
            Err(e) => self.fail_form(
                tr!(
                    "Not saved: {e}. Nothing was written anywhere else; type the secret again to retry.",
                    e = e
                ),
                cx,
            ),
        }
    }

    /// Removes the imported passwords that no server has accepted yet; the second press does it.
    fn remove_unused(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_busy() {
            return;
        }
        if self.confirm_unused.take().is_none() {
            // The question doesn't wait for a press next week.
            self.confirm_unused = Some(cx.spawn(async move |this, cx| {
                (cx.background_executor())
                    .timer(crate::rdp_view::PROD_ARM)
                    .await;
                let _ = this.update(cx, |v, cx| {
                    v.confirm_unused = None;
                    cx.notify();
                });
            }));
            cx.notify();
            return;
        }
        self.store_job(
            tr!(
                "Removing the unconfirmed imported passwords from the {store}\u{2026}",
                store = store_name()
            ),
            |s| {
                let batches: std::collections::BTreeSet<String> =
                    (s.list().iter()).filter_map(|c| c.imported.clone()).collect();
                let mut n = 0;
                for b in batches {
                    let (gone, failed) = s.remove_import(&b);
                    n += gone.len();
                    gone.iter()
                        .for_each(|id| crate::vault_io::forget_details(id));
                    if let Some(e) = failed {
                        return Err(e.to_string());
                    }
                }
                Ok(n)
            },
            |v, r, _, cx| {
                match r {
                    Ok(n) => {
                        v.notice = Some(tr!(
                            "Unconfirmed imported passwords removed: {n}. Sessions that used them ask for the password again.",
                            n = n
                        ))
                    }
                    Err(e) => {
                        v.failure = Some(tr!(
                            "Couldn't remove all of the imported passwords: {e}",
                            e = e
                        ))
                    }
                }
                cx.emit(CredentialsEvent::Changed);
                cx.notify();
            },
            window,
            cx,
        );
    }

    fn delete(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_busy() {
            return;
        }
        if self.confirm_delete.as_deref() != Some(id) {
            self.confirm_delete = Some(id.to_string());
            cx.notify();
            return;
        }
        self.confirm_delete = None;
        self.keep_keyboard(window, cx);
        let label = self
            .store
            .as_ref()
            .ok()
            .and_then(|s| s.get(id))
            .map_or_else(|| id.to_string(), |r| r.label.clone());
        let id = id.to_string();
        self.store_job(
            tr!(
                "Removing \u{201c}{label}\u{201d} from the {store}\u{2026}",
                label = label,
                store = store_name()
            ),
            move |s| {
                let gone = s.delete(&id).map_err(|e| e.to_string())?;
                crate::vault_io::forget_details(&id);
                Ok(gone)
            },
            move |v, r, _, cx| {
                match r {
                    Ok(true) => {
                        v.notice = Some(tr!(
                            "Forgot \u{201c}{label}\u{201d}: the secret was removed from the {store}. Sessions that used it ask for the password again.",
                            label = label,
                            store = store_name()
                        ))
                    }
                    Ok(false) => v.notice = Some(tr!("Already gone.").into()),
                    Err(e) => {
                        v.failure = Some(tr!(
                            "Couldn't forget \u{201c}{label}\u{201d}: {e}",
                            label = label,
                            e = e
                        ))
                    }
                }
                cx.emit(CredentialsEvent::Changed);
            },
            window,
            cx,
        );
    }

    fn on_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = self.form.as_ref() else {
            return;
        };
        // On a focused chip, checkbox or button GPUI clicks it on key-up; the key-down must not also submit.
        let on_control = !form.field_focused(window, cx)
            && cred_tab_order(&form.shape())
                .into_iter()
                .any(|s| form.stop_handle(s, cx).is_focused(window));
        let m = &ev.keystroke.modifiers;
        match ev.keystroke.key.as_str() {
            "escape" => {
                if let Some(f) = self.form.take() {
                    f.discard(cx);
                }
                window.focus(&self.focus, cx);
            }
            "enter" if !on_control => self.submit(window, cx),
            // Inside a field the app's Tab binding is off, so the key arrives here (BUG-077).
            "tab" if !(m.control || m.alt || m.platform) => {
                self.move_form_focus(!m.shift, window, cx)
            }
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    /// Tab (`forward`) / Shift+Tab: the next stop of [`cred_tab_order`], wrapping within the form (BUG-077).
    fn move_form_focus(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = self.form.as_ref() else {
            return;
        };
        let order = cred_tab_order(&form.shape());
        let at = order
            .iter()
            .position(|s| form.stop_handle(*s, cx).is_focused(window));
        let Some(next) = crate::session_editor::step(order.len(), at, forward).map(|i| order[i])
        else {
            return;
        };
        window.focus(&form.stop_handle(next, cx), cx);
    }

    /// The Test row: button, status, the confirmation card and the separate CLI text.
    fn test_view(&self, form: &Form, k: ProviderKind, cx: &mut Context<Self>) -> gpui::AnyElement {
        let caption = |text: SelectText, col: u32| {
            div()
                .text_size(px(size::CAPTION))
                .text_color(c(col))
                .child(text)
        };
        let running = matches!(form.test, TestState::Running);
        let mut col = div().flex().flex_col().gap_2();
        let mut line = div().flex().items_center().gap_3();
        line = if running {
            line.child(
                Workspace::button(
                    "cred-test-cancel",
                    "close",
                    tr!(button, "Cancel test"),
                    false,
                )
                .track_focus(&form.stop_handle(CredStop::CancelTest, cx))
                .h(px(28.0))
                .on_click(cx.listener(|this, _, _, cx| this.cancel_test(cx))),
            )
        } else if !matches!(form.test, TestState::Confirm { .. }) {
            line.child(
                Workspace::button(
                    "cred-test",
                    "bolt",
                    tr!(button, ctx = "password manager test", "Test"),
                    false,
                )
                .track_focus(&form.stop_handle(CredStop::Test, cx))
                .h(px(28.0))
                .on_click(cx.listener(|this, _, _, cx| this.run_test(cx))),
            )
        } else {
            line
        };
        let (status_color, status): (u32, String) = match &form.test {
            TestState::Idle => (
                color::TEXT_TERTIARY,
                tr!("Shows which program will run, then fetches the secret once. The value is never shown.").into(),
            ),
            TestState::Confirm { .. } => (color::WARN, tr!("Confirm the {manager} program first.", manager = k.name())),
            TestState::Running => (
                color::TEXT_SECONDARY,
                tr!("Testing\u{2026} {manager} may ask you to confirm.", manager = k.name()),
            ),
            TestState::Done(Ok(m)) => (color::OK, m.clone()),
            TestState::Done(Err(e)) => (color::ERROR, e.message.clone()),
        };
        line = line.child(
            div()
                .flex_1()
                .min_w_0()
                .child(caption(page_text(TEST, status), status_color)),
        );
        col = col.child(line);
        match &form.test {
            TestState::Confirm { found, previous } => {
                let kv = |key: SelectText, value: SelectText| {
                    div()
                        .flex()
                        .gap_2()
                        .child(
                            div()
                                .w(px(80.0))
                                .flex_none()
                                .text_color(c(color::TEXT_TERTIARY))
                                .child(key),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .font_family(crate::theme::MONO_FONT)
                                .text_color(c(color::TEXT))
                                .child(value),
                        )
                };
                let headline = if previous.is_some() {
                    tr!(
                        safety,
                        "This {manager} program changed since you confirmed it. Run it?",
                        manager = k.name()
                    )
                } else {
                    tr!(
                        safety,
                        "Run this program for {manager}?",
                        manager = k.name()
                    )
                };
                let mut card = div()
                    .p_3()
                    .rounded(px(6.0))
                    .border_1()
                    .border_color(c(color::WARN))
                    .bg(c(color::SURFACE))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .text_size(px(size::UI_SECONDARY))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c(color::TEXT))
                            .child(page_text(TEST, headline)),
                    )
                    .child(kv(
                        page_text(TEST, tr!(ctx = "program card", "Program")),
                        page_text(TEST, found.canonical.display().to_string()),
                    ))
                    .when(found.found_at != found.canonical, |d| {
                        d.child(kv(
                            page_text(TEST, tr!(ctx = "program card", "Found at")),
                            page_text(
                                TEST,
                                tr!(
                                    "{path} ({place})",
                                    path = found.found_at.display(),
                                    place = if found.standard_dir {
                                        tr!("standard install folder")
                                    } else {
                                        "on PATH" // l10n: not-ui the PATH variable
                                    }
                                ),
                            ),
                        ))
                    })
                    .child(kv(
                        page_text(TEST, tr!(ctx = "program card", "Owner")),
                        page_text(TEST, found.owner_label()),
                    ));
                if let Some(prev) = previous {
                    card = card.child(kv(
                        page_text(TEST, tr!(ctx = "program card", "Was")),
                        page_text(
                            TEST,
                            tr!(
                                "{path} ({size} bytes)",
                                path = prev.canonical.display(),
                                size = prev.size
                            ),
                        ),
                    ));
                }
                card = card
                    .child(caption(
                        page_text(TEST, tr!(
                            safety,
                            "{receives} Only confirm a program you installed yourself. MyXterm remembers this choice in the {store} and asks again if the file changes.",
                            receives = receives(k),
                            store = store_name()
                        )),
                        color::TEXT_SECONDARY,
                    ))
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .pt_1()
                            .child(
                                Workspace::button("cred-trust", "check", tr!(button, "Trust and test"), true)
                                    .track_focus(&form.stop_handle(CredStop::Trust, cx))
                                    .h(px(28.0))
                                    .on_click(cx.listener(|this, _, _, cx| this.confirm_and_test(cx))),
                            )
                            .child(
                                Workspace::button("cred-trust-cancel", "close", tr!(button, "Don't run it"), false)
                                    .track_focus(&form.stop_handle(CredStop::DontRun, cx))
                                    .h(px(28.0))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if let Some(f) = this.form.as_mut() {
                                            f.test = TestState::Idle;
                                        }
                                        cx.notify();
                                    })),
                            ),
                    );
                col = col.child(card);
            }
            TestState::Done(Err(e)) => {
                if let Some(p) = &e.program {
                    col = col.child(caption(
                        page_text(TEST, tr!("Program: {path}", path = p)),
                        color::TEXT_TERTIARY,
                    ));
                }
                if let Some(t) = &e.cli_text {
                    let open = form.show_cli;
                    col = col.child(
                        crate::workspace::focusable_flat(div().id("cred-cli-text"))
.px(px(4.0))
.mx(px(-4.0))
                            .track_focus(&form.stop_handle(CredStop::CliText, cx))
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(f) = this.form.as_mut() {
                                    f.show_cli = !f.show_cli;
                                }
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .text_size(px(size::CAPTION))
                                    .text_color(c(color::TEXT_TERTIARY))
                                    .child(if open {
                                    tr!("\u{25be} What the CLI printed (untrusted text, not from MyXterm)")
                                } else {
                                    tr!("\u{25b8} What the CLI printed")
                                    })),
                    );
                    if open {
                        col = col.child(
                            div()
                                .p_2()
                                .rounded(px(size::R_SM))
                                .bg(c(color::SURFACE))
                                .font_family(crate::theme::MONO_FONT)
                                .text_size(px(size::CAPTION))
                                .text_color(c(color::TEXT_SECONDARY))
                                .child(page_text(TEST, t.clone())),
                        );
                    }
                }
            }
            _ => {}
        }
        col.into_any_element()
    }

    fn form_view(&self, form: &Form, cx: &mut Context<Self>) -> gpui::AnyElement {
        let row = |label: SelectText, control: gpui::AnyElement| {
            div()
                .flex()
                .items_center()
                .gap_3()
                .min_h(px(32.0))
                .child(
                    div()
                        .w(px(150.0))
                        .flex_none()
                        .text_color(c(color::TEXT_SECONDARY))
                        .child(label),
                )
                .child(div().flex_1().min_w_0().child(control))
        };
        let (title, adding) = match &form.mode {
            FormMode::Add => (
                tr!(ctx = "credential form", "New credential").to_string(),
                true,
            ),
            FormMode::Rotate { label, .. } => (
                tr!(
                    "Change the secret of \u{201c}{label}\u{201d}",
                    label = label
                ),
                false,
            ),
        };
        // Every chip, checkbox and button has the form's own stop handle, so Tab follows `cred_tab_order` (BUG-077).
        let kind_chip = |k: Kind, id: &'static str, text: &'static str, cx: &mut Context<Self>| {
            let on = form.kind == k;
            crate::workspace::focusable_flat(div().id(id))
                .track_focus(&form.stop_handle(CredStop::Kind(k), cx))
                .h(px(26.0))
                .px_2()
                .flex()
                .items_center()
                .rounded(px(size::R_MD))
                .cursor_pointer()
                .border_1()
                .border_color(c(if on {
                    color::ACCENT
                } else {
                    color::SEPARATOR_STRONG
                }))
                .when(on, |d| d.bg(c(color::SELECTED)))
                .hover(|s| s.bg(c(color::HOVER)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(f) = this.form.as_mut() {
                        f.kind = k;
                    }
                    cx.notify();
                }))
                .child(text)
        };
        let source_chip = |src: Option<ProviderKind>,
                           id: &'static str,
                           text: &'static str,
                           cx: &mut Context<Self>| {
            let on = form.source == src;
            crate::workspace::focusable_flat(div().id(id))
                .track_focus(&form.stop_handle(CredStop::Source(src), cx))
                .h(px(26.0))
                .px_2()
                .flex()
                .items_center()
                .gap_1()
                .rounded(px(size::R_MD))
                .cursor_pointer()
                .border_1()
                .border_color(c(if on {
                    color::ACCENT
                } else {
                    color::SEPARATOR_STRONG
                }))
                .when(on, |d| d.bg(c(color::SELECTED)))
                .hover(|s| s.bg(c(color::HOVER)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(f) = this.form.as_mut()
                        && f.source != src
                    {
                        if let Some(c) = f.test_cancel.take() {
                            c.cancel();
                        }
                        f.ext.kp_password.update(cx, |t, cx| t.clear(cx));
                        f.source = src;
                        f.test = TestState::Idle;
                        f._test = None;
                        f.error = None;
                    }
                    cx.notify();
                }))
                .child(icon(
                    if src.is_none() { "lock" } else { "link" },
                    12.0,
                    if on {
                        color::ACCENT
                    } else {
                        color::TEXT_TERTIARY
                    },
                ))
                .child(text)
        };
        let mut d = div()
            .on_key_down(cx.listener(Self::on_key))
            // Tab / Shift+Tab on a chip, checkbox or button arrive as the workspace's FocusNextControl /
            // FocusPrevControl, which would walk the whole window: the form takes them and keeps its own order.
            .on_action(
                cx.listener(|this, _: &crate::FocusNextControl, window, cx| {
                    this.move_form_focus(true, window, cx)
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::FocusPrevControl, window, cx| {
                    this.move_form_focus(false, window, cx)
                }),
            )
            .p_4()
            .rounded(px(8.0))
            .bg(c(color::RAISED))
            .border_1()
            .border_color(c(color::BORDER))
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .text_size(px(14.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(c(color::TEXT))
                    .child(page_text(FORM, title)),
            );
        if adding {
            d = d
                .child(row(
                    page_text(FORM, tr!(ctx = "credential form", "Name")),
                    form.label.clone().into_any_element(),
                ))
                .child(row(
                    page_text(FORM, tr!(ctx = "credential form", "Type")),
                    div()
                        .flex()
                        .gap_2()
                        .child(kind_chip(
                            Kind::Password,
                            "Login password", // l10n: not-ui element id
                            tr!("Login password"),
                            cx,
                        ))
                        .child(kind_chip(
                            Kind::KeyPassphrase,
                            "Key passphrase", // l10n: not-ui element id
                            tr!(ctx = "credential kind", "Key passphrase"),
                            cx,
                        ))
                        .into_any_element(),
                ))
                .child(row(
                    page_text(FORM, tr!("Secret comes from")),
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .child(source_chip(
                            None,
                            "Stored in system keychain", // l10n: not-ui element id
                            tr!("Stored in system keychain"),
                            cx,
                        ))
                        .when(!crate::edition::STORE, |d| {
                            d.child(source_chip(
                                Some(ProviderKind::OnePassword),
                                "1Password",
                                "1Password", // l10n: not-ui product name
                                cx,
                            ))
                            .child(source_chip(
                                Some(ProviderKind::Bitwarden),
                                "Bitwarden", // l10n: not-ui element id
                                "Bitwarden", // l10n: not-ui product name
                                cx,
                            ))
                            .child(source_chip(
                                Some(ProviderKind::KeePassXc),
                                "KeePassXC",
                                "KeePassXC", // l10n: not-ui product name
                                cx,
                            ))
                        })
                        .into_any_element(),
                ))
                .when_some(form.source, |d, k| {
                    d.child(row(
                        page_text(FORM, ""),
                        div()
                            .text_size(px(size::CAPTION))
                            .text_color(c(color::TEXT_TERTIARY))
                            .child(page_text(FORM, provider_note(k)))
                            .into_any_element(),
                    ))
                })
                .child(row(
                    page_text(FORM, tr!(ctx = "credential form", "Login name")),
                    form.username.clone().into_any_element(),
                ))
                .child(row(
                    page_text(FORM, tr!(ctx = "credential form", "Allowed hosts")),
                    form.hosts.clone().into_any_element(),
                ));
        }
        match form.source.filter(|_| adding) {
            None => {
                d = d
                    .child(row(
                        page_text(FORM, tr!(ctx = "credential form", "Secret")),
                        form.secret.clone().into_any_element(),
                    ))
                    .child(row(
                        page_text(FORM, tr!(ctx = "credential form", "Again")),
                        form.confirm.clone().into_any_element(),
                    ));
            }
            Some(k) => {
                d = match k {
                    ProviderKind::OnePassword => d.child(row(
                        page_text(FORM, tr!("Secret reference")),
                        form.ext.op_ref.clone().into_any_element(),
                    )),
                    ProviderKind::Bitwarden => d.child(row(
                        page_text(FORM, tr!("Item id")),
                        form.ext.bw_id.clone().into_any_element(),
                    )),
                    ProviderKind::KeePassXc => d
                        .child(row(
                            page_text(FORM, tr!(ctx = "KeePassXC", "Database")),
                            form.ext.kp_db.clone().into_any_element(),
                        ))
                        .child(row(
                            page_text(FORM, tr!(ctx = "KeePassXC", "Entry")),
                            form.ext.kp_entry.clone().into_any_element(),
                        ))
                        .child(row(
                            page_text(FORM, tr!("Database password")),
                            form.ext.kp_password.clone().into_any_element(),
                        )),
                };
                d = d.child(row(page_text(FORM, ""), self.test_view(form, k, cx)));
            }
        }
        if adding {
            let on = form.presence;
            d = d.child(row(
                page_text(FORM, ""),
                crate::workspace::focusable_flat(div().id("presence"))
.px_1()
.mx(px(-4.0))
.min_h(px(24.0))
.rounded(px(size::R_SM))
                    .track_focus(&form.stop_handle(CredStop::Presence, cx))
                    .flex()
                    .items_center()
                    .gap_2()
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(f) = this.form.as_mut() {
                            f.presence = !f.presence;
                        }
                        cx.notify();
                    }))
                    .child(
                        div()
                            .size(px(16.0))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(size::R_SM))
                            .border_1()
                            .border_color(c(if on { color::ACCENT } else { color::CONTROL_BORDER }))
                            .when(on, |d| d.bg(c(color::ACCENT)).child(icon("check", 12.0, color::ON_FILL))),
                    )
                    .child(div().flex_1().min_w_0().child(
                        tr!("Ask me to confirm before each use (Touch ID / system prompt, coming with the sign-in broker)"),
                    ))
                    .into_any_element(),
            ));
            if form.source.is_none() && form.kind == Kind::Password {
                d = d.child(row(
                    page_text(FORM, ""),
                    Self::unencrypted_checkbox(
                        form.unencrypted,
                        &form.stop_handle(CredStop::Unencrypted, cx),
                        cx,
                    ),
                ));
            }
        }
        d.when_some(form.error.clone(), |d, e| {
            d.child(div().text_color(c(color::ERROR)).child(page_text(FORM, e)))
        })
        .child(
            div()
                .flex()
                .items_center()
                .gap_3()
                .pt_1()
                .child(
                    div()
                        .flex_1()
                        .flex()
                        .items_center()
                        .gap_1()
                        .text_size(px(size::CAPTION))
                        .text_color(c(color::TEXT_TERTIARY))
                        .child(keycap("↩"))
                        .child(tr!(ctx = "form hint", " save   "))
                        .child(keycap("esc"))
                        .child(if adding && form.source.is_some() {
                            tr!(
                                ctx = "form hint",
                                " cancel   · only the reference is saved, never the secret"
                            )
                        } else {
                            tr!(
                                ctx = "form hint",
                                " cancel   · the secret is never shown again"
                            )
                        }),
                )
                .child(
                    Workspace::button(
                        "cred-cancel",
                        "close",
                        tr!(button, ctx = "credential form", "Cancel"),
                        false,
                    )
                    .track_focus(&form.stop_handle(CredStop::Cancel, cx))
                    .on_click(cx.listener(|this, _, window, cx| {
                        if let Some(f) = this.form.take() {
                            f.discard(cx);
                        }
                        window.focus(&this.focus, cx);
                        cx.notify();
                    })),
                )
                .child(
                    Workspace::button(
                        "cred-save",
                        "lock",
                        if self.is_busy() {
                            tr!(button, ctx = "credential form", "Saving\u{2026}")
                        } else if adding && form.source.is_some() {
                            tr!(button, "Save reference")
                        } else {
                            tr!(button, "Save to system store")
                        },
                        true,
                    )
                    .track_focus(&form.stop_handle(CredStop::Save, cx))
                    .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))),
                ),
        )
        .into_any_element()
    }
}

impl CredentialsView {
    /// "May be sent unencrypted": a real checkbox (DES-007 §5.7), off by default, with what it means.
    fn unencrypted_checkbox(
        on: bool,
        stop: &FocusHandle,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        crate::workspace::focusable_flat(div().id("unencrypted"))
.px_1()
.mx(px(-4.0))
.min_h(px(24.0))
.rounded(px(size::R_SM))
            .track_focus(stop)
            .role(gpui::Role::CheckBox)
            .aria_label(tr!("May be sent unencrypted (plain FTP, Telnet, serial consoles)"))
            .aria_toggled(if on {
                gpui::Toggled::True
            } else {
                gpui::Toggled::False
            })
            .flex()
            .items_center()
            .gap_2()
            .cursor_pointer()
            .on_click(cx.listener(|this, _, _, cx| {
                if let Some(f) = this.form.as_mut() {
                    f.unencrypted = !f.unencrypted;
                }
                cx.notify();
            }))
            .child(
                div()
                    .size(px(16.0))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(size::R_SM))
                    .when(!on, |d| {
                        d.bg(c(color::APP))
                            .border_1()
                            .border_color(c(color::CONTROL_BORDER))
                    })
                    .when(on, |d| {
                        d.bg(c(color::ACCENT_FILL))
                            .child(icon("check", 12.0, color::ON_ACCENT))
                    }),
            )
            .child(
                // Takes the rest of the row and wraps (a long line ran past the form's right edge).
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(tr!("May be sent unencrypted (plain FTP, Telnet, serial consoles)"))
                    .child(
                        div()
                            .text_size(px(size::CAPTION))
                            .text_color(c(if on {
                                color::WARN
                            } else {
                                color::TEXT_TERTIARY
                            }))
                            .child(if on {
                                tr!(safety, "Anyone on the network path can read it. Needs an explicit host list; never sent to PROD sessions; Telnet and serial send it only when you press Send saved password.")
                            } else {
                                tr!("Off: sent only over SSH, FTPS with a verified certificate or RDP with NLA.")
                            }),
                    ),
            )
            .into_any_element()
    }
}

/// The grey line under a credential's name: its kind, where its secret comes from, how many sessions use it and
/// whether a server rejected it. The parts are joined here with the " · " separator.
fn credential_line(
    kind: Kind,
    provider: Option<&str>,
    used: usize,
    folders: &[(String, usize)],
    rejected: bool,
) -> String {
    let mut line = String::from(if kind == Kind::Password {
        tr!(ctx = "credential kind", "login password")
    } else {
        tr!(ctx = "credential kind", "key passphrase")
    });
    if let Some(p) = provider {
        line.push_str(&tr!(" from {manager}", manager = p));
    }
    line.push_str(" \u{b7} ");
    line.push_str(&trn!(
        n = used,
        one = "used by {n} session",
        other = "used by {n} sessions"
    ));
    let through: usize = folders.iter().map(|f| f.1).sum();
    if through > 0 {
        line.push_str(", ");
        line.push_str(&trn!(
            n = through,
            one = "{n} of them through its folder {folders}",
            other = "{n} of them through folders: {folders}",
            folders = folder_names(folders.iter().filter(|f| f.1 > 0))
        ));
    }
    if rejected {
        line.push_str(" \u{b7} ");
        line.push_str(tr!(
            "a server rejected it: not sent again until you change it"
        ));
    }
    line
}

/// At most three names; how many more.
fn folder_names<'a>(folders: impl Iterator<Item = &'a (String, usize)>) -> String {
    let all: Vec<String> = folders
        .map(|(name, _)| format!("\u{201c}{name}\u{201d}")) // l10n: not-ui a name in quotation marks
        .collect();
    let some = all[..all.len().min(3)].join(", ");
    match all.len().saturating_sub(3) {
        0 => some,
        n => tr!(
            ctx = "names of folders",
            "{names} and {n} more",
            names = some,
            n = n
        ),
    }
}

/// Before a login is forgotten: the folders that have it (SESS-002).
fn folders_lose(folders: &[(String, usize)]) -> Option<String> {
    (!folders.is_empty()).then(|| {
        trn!(
            n = folders.len(),
            one = "It is the sign-in of {n} folder: {folders}. Its sessions ask for the password then.",
            other = "It is the sign-in of {n} folders: {folders}. Their sessions ask for the password then.",
            folders = folder_names(folders.iter())
        )
    })
}

/// On a sign-in card, under an imported password that no server has accepted yet (VAULT-103): the person who presses is
/// the only check on it.
pub(crate) fn unproven_text() -> &'static str {
    tr!(
        "This password was imported, and no server has accepted it yet. If it is wrong, it counts as a failed sign-in."
    )
}

/// Whether credential `id` is such a password.
pub(crate) fn is_unproven(id: &str) -> bool {
    open_store().is_ok_and(|s| s.get(id).is_some_and(|c| c.imported.is_some()))
}

fn imported_note(waits: bool) -> &'static str {
    if waits {
        tr!(" \u{b7} imported, not confirmed by a server")
    } else {
        ""
    }
}

/// What the credential form says when Save is refused ([`crate::secure_input::check_again`]).
fn again_text(why: crate::secure_input::Again) -> &'static str {
    match why {
        crate::secure_input::Again::Empty => tr!("Enter the password or passphrase."),
        crate::secure_input::Again::Mismatch => crate::password_change::mismatch_text(),
        crate::secure_input::Again::Composing => crate::secure_input::composing_text(),
        crate::secure_input::Again::Dropped => crate::secure_input::dropped_text(),
    }
}

/// The secret store's name, capitalised for a label of its own.
pub(crate) fn store_name_title() -> String {
    let n = store_name();
    let mut c = n.chars();
    c.next()
        .map(|f| f.to_uppercase().chain(c).collect())
        .unwrap_or_default()
}

/// Adding a credential writes the index next to the sessions file: refused while that folder is read-only.
fn index_writable() -> Result<(), String> {
    if std::env::var_os("MYXTERM_DEMO").is_some() {
        return Ok(());
    }
    myxterm_sessions::data_writable()
}

/// Whether a password can be stored here at all: the folder of the index is writable and the system's store answers.
/// Nothing is read or written there. May take a while on Linux: never on the UI thread.
pub(crate) fn can_store() -> bool {
    index_writable().is_ok()
        && (std::env::var_os("MYXTERM_DEMO").is_some()
            || myxterm_vault::probe_platform_store().is_ok())
}

pub(crate) fn store_name() -> &'static str {
    if std::env::var_os("MYXTERM_DEMO").is_some() {
        tr!("demo memory store (discarded on quit)")
    } else if cfg!(target_os = "macos") {
        "macOS Keychain" // l10n: not-ui product name
    } else if cfg!(windows) {
        "Windows Credential Manager" // l10n: not-ui product name
    } else {
        tr!("system keyring (Secret Service)")
    }
}

impl Render for CredentialsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::share_lock::secret();
        let header = div()
            .flex()
            .items_center()
            .gap_3()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .text_size(px(20.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c(color::TEXT))
                            .child(page_text(PAGE, tr!(ctx = "page title", "Credentials"))),
                    )
                    .child(
                        div()
                            .text_size(px(size::UI_SECONDARY))
                            .text_color(c(color::TEXT_TERTIARY))
                            .child(page_text(PAGE, tr!(
                                "Named logins shared by many sessions. Secrets are kept only in the {store} or in your password manager (1Password, Bitwarden, KeePassXC); MyXterm never shows them.",
                                store = store_name()
                            ))),
                    )
                    // APP-101: the list travels with a portable folder, the keychain secrets don't.
                    .when(myxterm_paths::is_portable(), |d| {
                        d.child(
                            div()
                                .id("cred-portable-note")
                                .pt_1()
                                .flex()
                                .items_start()
                                .gap_2()
                                .text_size(px(size::UI_SECONDARY))
                                .text_color(c(color::WARN))
                                .child(
                                    div()
                                        .flex_none()
                                        .child(crate::workspace::plate("PORTABLE".into(), color::LOCAL, false)),
                                )
                                // Wraps in a narrow window instead of being cut off (Linux lab finding 2026-11-29).
                                .child(div().flex_1().min_w_0().child(page_text(PAGE, crate::about::portable_passwords()))),
                        )
                    }),
            )
            .when(
                self.form.is_none() && self.store.as_ref().is_ok_and(|st| !st.list().is_empty()),
                |d| {
                d.child(
                    Workspace::button("cred-add", "plus", tr!(ctx = "credentials page", "New credential"), true)
                        .on_click(cx.listener(|this, _, window, cx| this.open_add(window, cx))),
                )
            });

        let mut body = div().flex_1().flex().flex_col().gap_3();
        if let Some(p) = &self.keyring_problem {
            body = body.child(
                div()
                    .px_3()
                    .py_2()
                    .rounded(px(6.0))
                    .bg(c(color::SURFACE))
                    .border_1()
                    .border_color(c(color::WARN))
                    .text_color(c(color::WARN))
                    .child(page_text(
                        PAGE,
                        tr!(
                            "Passwords can't be stored on this computer right now: {problem}.",
                            problem = p
                        ),
                    )),
            );
        }
        if fetches()
            .providers()
            .get(ProviderKind::Bitwarden)
            .has_session()
        {
            // The key a person pasted on a sign-in card, or the one MyXterm was started with (VAULT-102).
            body = body.child(
                div()
                    .px_3()
                    .py_2()
                    .flex()
                    .items_center()
                    .gap_3()
                    .rounded(px(6.0))
                    .bg(c(color::SURFACE))
                    .text_color(c(color::TEXT_SECONDARY))
                    .child(div().flex_1().min_w_0().child(page_text(
                        PAGE,
                        tr!(
                            safety,
                            "MyXterm has a session key of Bitwarden in memory. It unlocks your whole vault until you lock it with `bw lock`. MyXterm forgets it when it quits."
                        ),
                    )))
                    .child(
                        Workspace::button(
                            "cred-forget-session",
                            "close",
                            tr!(button, "Forget the session key"),
                            false,
                        )
                        .debug_selector(|| "cred-forget-session".into())
                        .on_click(cx.listener(|_, _, _, cx| {
                            let queue = fetches();
                            queue.providers().get(ProviderKind::Bitwarden).set_session(None);
                            cx.notify();
                        })),
                    ),
            );
        }
        if let Some(b) = &self.busy {
            // The secret-store operation in progress (BUG-019): the window stays usable meanwhile.
            body = body.child(
                div()
                    .id("cred-busy")
                    .role(gpui::Role::Status)
                    .aria_label(b.clone())
                    .px_3()
                    .py_2()
                    .rounded(px(6.0))
                    .bg(c(color::SURFACE))
                    .text_color(c(color::TEXT_SECONDARY))
                    .child(page_text(PAGE, b.clone())),
            );
        }
        if let Some(f) = &self.failure {
            body = body.child(
                div()
                    .id("cred-failure")
                    .role(gpui::Role::Alert)
                    .aria_label(f.clone())
                    .px_3()
                    .py_2()
                    .rounded(px(6.0))
                    .bg(c(color::SURFACE))
                    .border_1()
                    .border_color(c(color::WARN))
                    .text_color(c(color::WARN))
                    .child(page_text(PAGE, f.clone())),
            );
        }
        if let Some(n) = &self.notice {
            body = body.child(
                div()
                    .px_3()
                    .py_2()
                    .rounded(px(6.0))
                    .bg(c(color::SURFACE))
                    .text_color(c(color::OK))
                    .child(page_text(PAGE, n.clone())),
            );
        }
        if let Some(form) = &self.form {
            body = body.child(self.form_view(form, cx));
        }
        match &self.store {
            Err(e) => {
                body = body.child(
                    div()
                        .p_4()
                        .rounded(px(8.0))
                        .bg(c(color::SURFACE))
                        .text_color(c(color::WARN))
                        .child(page_text(PAGE, tr!(
                            "The credential store isn't available: {e}. Passwords are never written to a plain file instead.",
                            e = e
                        ))),
                )
            }
            Ok(store) if store.list().is_empty() && self.form.is_none() => {
                // DES-007 §5.12: the empty state carries the action itself (the header button hides meanwhile).
                body = body.child(Workspace::empty_state(
                    "lock",
                    tr!("No saved credentials yet"),
                    tr!("Create one, then pick it in a session's Basic settings. One change updates every session that uses it."),
                    Workspace::button("cred-add-empty", "plus", tr!(ctx = "credentials page", "New credential"), true)
                                    .on_click(cx.listener(|this, _, window, cx| this.open_add(window, cx))),
                ))
            }
            Ok(store) => {
                let waiting: Vec<&str> = (store.list().iter())
                    .filter(|c| c.imported.is_some())
                    .map(|c| c.id.as_str())
                    .collect();
                let unused = waiting.len();
                if unused > 0 {
                    let armed = self.confirm_unused.is_some();
                    body = body.child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_3()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(220.0))
                                    .text_size(px(size::UI_SECONDARY))
                                    .text_color(c(color::TEXT_SECONDARY))
                                    .child(if armed {
                                        let used = waiting
                                            .iter()
                                            .map(|id| crate::vault_io::sessions_using(id))
                                            .sum::<usize>();
                                        tr!(
                                            "Passwords to remove: {n}. Sessions that use them now: {used}. A password sent over RDP without NLA or over Telnet is never confirmed, even if it works.",
                                            n = unused,
                                            used = used
                                        )
                                    } else {
                                        tr!(
                                            "Imported passwords that no server has accepted yet: {n}. MyXterm asks before it sends one.",
                                            n = unused
                                        )
                                    }),
                            )
                            .child(
                                Workspace::button(
                                    "cred-unused",
                                    "trash",
                                    if armed {
                                        tr!(button, "Remove them?")
                                    } else {
                                        tr!(button, "Remove unconfirmed")
                                    },
                                    false,
                                )
                                .when(armed, |d| d.text_color(c(color::WARN)))
                                .on_click(cx.listener(
                                    |this, _, window, cx| this.remove_unused(window, cx),
                                )),
                            ),
                    );
                }
                let mut list = div()
                    .flex()
                    .flex_col()
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(c(color::SEPARATOR))
                    .overflow_hidden();
                for (i, e) in store.list().iter().enumerate() {
                    let used = self.usage.get(&e.id).copied().unwrap_or(0);
                    let folders = crate::vault_io::folders_using(&e.id);
                    let (id1, id2, label) = (e.id.clone(), e.id.clone(), e.label.clone());
                    let confirming = self.confirm_delete.as_deref() == Some(e.id.as_str());
                    list = list.child(
                        crate::reveal::row(div().id(("cred", i)))
                            // At least one row high, taller when the name or its line wraps: a fixed 44 px cut the
                            // top of the name and the bottom of "used by N sessions" off on a narrow window.
                            .min_h(px(44.0))
                            .py_1()
                            .px_3()
                            .flex()
                            .items_center()
                            .gap_3()
                            .bg(c(color::SURFACE))
                            .when(i > 0, |d| d.border_t_1().border_color(c(color::SEPARATOR)))
                            .child(
                                icon(
                                    if e.kind == Kind::Password { "key" } else { "lock" },
                                    16.0,
                                    color::TEXT_SECONDARY,
                                )
                                .flex_none(),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .child(div().text_color(c(color::TEXT)).child(list_text(PAGE, i, e.label.clone())))
                                    .child(
                                        div()
                                            .text_size(px(size::CAPTION))
                                            .text_color(c(color::TEXT_TERTIARY))
                                            .child(list_text(PAGE, i, credential_line(
                                                e.kind,
                                                e.provider.map(ProviderKind::name),
                                                used,
                                                &folders,
                                                crate::ssh_tab::is_rejected(&e.id),
                                            ) + imported_note(e.imported.is_some()))),
                                    )
                                    .children(folders_lose(&folders).filter(|_| confirming).map(|t| {
                                        div()
                                            .debug_selector(|| "cred-folders".into())
                                            .text_size(px(size::UI_SECONDARY))
                                            .text_color(c(color::WARN))
                                            .child(t)
                                    })),
                            )
                            .when_some(e.provider, |d, p| {
                                d.child(plate(p.name().to_uppercase(), color::TEXT_SECONDARY, false))
                            })
                            .when(e.require_presence, |d| d.child(plate("CONFIRM".into(), color::ACCENT, false)))
                            .when(e.unencrypted, |d| d.child(plate("UNENCRYPTED OK".into(), color::WARN, false)))
                            // A server refused it in this run: it isn't sent again until "Change password" (VAULT-101).
                            .when(crate::ssh_tab::is_rejected(&e.id), |d| {
                                d.child(plate("REJECTED".into(), color::ERROR, false))
                            })
                            .when(e.provider.is_none() && e.kind == Kind::Password, |d| {
                                let id3 = e.id.clone();
                                let asking = self.confirm_unencrypted.as_deref() == Some(e.id.as_str());
                                d.child(
                                    Workspace::button(
                                        "cred-unenc",
                                        "lock",
                                        if e.unencrypted {
                                            tr!(button, "Encrypted only")
                                        } else if asking {
                                            tr!(button, "Allow unencrypted?")
                                        } else {
                                            tr!(button, "Allow unencrypted")
                                        },
                                        false,
                                    )
                                    .id(("unenc", i))
                                    .h(px(28.0))
                                    .when(asking, |d| d.text_color(c(color::WARN)))
                                    .on_click(cx.listener(move |this, _, window, cx| this.toggle_unencrypted(&id3, window, cx))),
                                )
                            })
                            // An external secret is changed in its password manager, not here.
                            .when(e.provider.is_none(), |d| {
                                d.child(
                                    Workspace::button(
                                        "cred-rotate",
                                        "refresh",
                                        if e.kind == Kind::Password { tr!(button, "Change password") } else { tr!(button, "Change passphrase") },
                                        false,
                                    )
                                        .id(("rotate", i))
                                        .h(px(28.0))
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.open_rotate(id1.clone(), label.clone(), window, cx)
                                        })),
                                )
                            })
                            .child(
                                Workspace::button(
                                    "cred-del",
                                    "close",
                                    if confirming {
                                        if used > 0 { tr!(button, "Forget, used by sessions?") } else { tr!(button, "Click to forget") }
                                    } else {
                                        tr!(button, "Forget")
                                    },
                                    false,
                                )
                                .id(("del", i))
                                .h(px(28.0))
                                .when(confirming, |d| d.text_color(c(color::ERROR)))
                                .on_click(cx.listener(move |this, _, window, cx| this.delete(&id2, window, cx))),
                            ),
                    );
                }
                body = body.child(list);
            }
        }
        body = body.children(self.codes_view(cx));
        body = body.children(self.tokens_view(cx));

        let page = div()
            .id("credentials")
            .track_focus(&self.focus)
            .size_full()
            .overflow_y_scroll()
            .bg(c(color::TERMINAL))
            .text_size(px(size::UI_TEXT))
            .text_color(c(color::TEXT))
            .flex()
            .justify_center()
            .items_start() // BUG-098: the page keeps its own height, so it scrolls
            .child(
                div()
                    .w_full()
                    .max_w(px(size::TOOL_PAGE))
                    .px_6()
                    .py_6()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .child(header)
                    .child(body),
            );
        // BUG-110: the scroll position and the scrollbar.
        self.scroll.wrap(page)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn adding(source: Option<ProviderKind>) -> CredShape {
        CredShape {
            adding: true,
            kind: Kind::Password,
            source,
            test: TestShape::Ready,
            cli_text: false,
        }
    }

    /// The stop Tab (`forward`) or Shift+Tab reaches from `from`, as `move_form_focus` picks it.
    fn tab_from(order: &[CredStop], from: CredStop, forward: bool) -> CredStop {
        let at = order.iter().position(|s| *s == from);
        order[crate::session_editor::step(order.len(), at, forward).unwrap()]
    }

    /// REG-131 / BUG-077 (Windows QA): text and secret fields were not GPUI tab stops, so Tab in the credential form
    /// skipped Secret and Again (and a password manager's fields). Tab and Shift+Tab now walk every control in visual
    /// order and wrap.
    #[test]
    fn tab_walks_the_credential_form() {
        let order = cred_tab_order(&adding(None));
        assert_eq!(tab_from(&order, CredStop::Hosts, true), CredStop::Secret);
        assert_eq!(tab_from(&order, CredStop::Secret, true), CredStop::Again);
        assert_eq!(tab_from(&order, CredStop::Again, false), CredStop::Secret);
        assert_eq!(tab_from(&order, CredStop::Again, true), CredStop::Presence);
        assert_eq!(
            tab_from(&order, CredStop::Presence, true),
            CredStop::Unencrypted
        );
        assert_eq!(tab_from(&order, CredStop::Cancel, true), CredStop::Save);
        assert_eq!(tab_from(&order, CredStop::Save, true), CredStop::Name);
        assert_eq!(tab_from(&order, CredStop::Name, false), CredStop::Save);
        assert_eq!(
            tab_from(&order, CredStop::Name, true),
            CredStop::Kind(Kind::Password)
        );
        // A key passphrase can't be sent unencrypted: no checkbox to reach.
        let key = cred_tab_order(&CredShape {
            kind: Kind::KeyPassphrase,
            ..adding(None)
        });
        assert_eq!(tab_from(&key, CredStop::Presence, true), CredStop::Cancel);
        // Changing a secret: only the two fields and the buttons.
        let rotate = cred_tab_order(&CredShape {
            adding: false,
            ..adding(None)
        });
        assert_eq!(
            rotate,
            [
                CredStop::Secret,
                CredStop::Again,
                CredStop::Cancel,
                CredStop::Save
            ]
        );
    }

    /// With a password manager as the source its reference fields and Test take the secret's place.
    #[test]
    fn tab_reaches_the_password_manager_fields() {
        let kp = cred_tab_order(&adding(Some(ProviderKind::KeePassXc)));
        assert!(!kp.contains(&CredStop::Secret) && !kp.contains(&CredStop::Unencrypted));
        assert_eq!(tab_from(&kp, CredStop::Hosts, true), CredStop::KpDb);
        assert_eq!(tab_from(&kp, CredStop::KpDb, true), CredStop::KpEntry);
        assert_eq!(tab_from(&kp, CredStop::KpEntry, true), CredStop::KpPassword);
        assert_eq!(tab_from(&kp, CredStop::KpPassword, true), CredStop::Test);
        let op = cred_tab_order(&adding(Some(ProviderKind::OnePassword)));
        assert_eq!(tab_from(&op, CredStop::OpRef, true), CredStop::Test);
        let bw = cred_tab_order(&CredShape {
            test: TestShape::Confirm,
            ..adding(Some(ProviderKind::Bitwarden))
        });
        assert_eq!(tab_from(&bw, CredStop::BwId, true), CredStop::Trust);
        assert_eq!(tab_from(&bw, CredStop::Trust, true), CredStop::DontRun);
        let running = cred_tab_order(&CredShape {
            test: TestShape::Running,
            ..adding(Some(ProviderKind::Bitwarden))
        });
        assert_eq!(
            tab_from(&running, CredStop::BwId, true),
            CredStop::CancelTest
        );
        let failed = cred_tab_order(&CredShape {
            cli_text: true,
            ..adding(Some(ProviderKind::Bitwarden))
        });
        assert_eq!(tab_from(&failed, CredStop::Test, true), CredStop::CliText);
    }

    /// BUG-088: the credential form (New credential and "Change the secret of …") refuses an empty first entry and
    /// any difference with the shared rule, writes nothing, and keeps the keyboard in the form on the first field.
    #[test]
    fn save_refuses_a_mismatch_before_any_store_job() {
        use crate::secure_input::Again;
        assert_eq!(
            again_text(Again::Mismatch),
            "The two entries don't match. Type them again."
        );
        assert_eq!(
            again_text(Again::Empty),
            "Enter the password or passphrase."
        );
        let src = include_str!("credentials_view.rs");
        let code = src.split("#[cfg(test)]\nmod tests").next().unwrap_or(src);
        let submit = &code[code.find("fn submit(&mut self").unwrap()..];
        let submit = &submit[..submit.find("\n    }\n").unwrap()];
        let check = submit
            .find(".check_again(form.confirm.read(cx))")
            .expect("the shared rule");
        let refused = submit.find("if let Err(why) = verdict").expect("refusal");
        let focus = submit[refused..]
            .find("window.focus(&form.secret.focus_handle(cx), cx);")
            .expect("focus back in the form");
        let ret = submit[refused..].find("return;").expect("returns");
        assert!(focus < ret, "focus is set before returning");
        let job = submit.find("self.store_job(").expect("a store job");
        assert!(check < refused && refused < job, "refused before any write");
    }

    /// UI nits from the same pass: a credential row grows with its two lines instead of cutting them (a fixed 44 px
    /// clipped the name and "used by N sessions" at about 1180 px), and the long checkbox and Telnet warnings wrap.
    #[test]
    fn rows_grow_and_long_warnings_wrap() {
        let src = include_str!("credentials_view.rs");
        let code = src.split("#[cfg(test)]\nmod tests").next().unwrap_or(src);
        let row = &code[code.find(".id((\"cred\", i))").unwrap()..];
        let row = &row[..row.find(".px_3()").unwrap()];
        assert!(row.contains(".min_h(px(44.0))") && !row.contains(".h(px(44.0))"));
        let unenc = &code[code.find("fn unencrypted_checkbox(").unwrap()..];
        let text = &unenc[..unenc
            .find(".child(tr!(\"May be sent unencrypted (plain FTP")
            .unwrap()];
        let text = &text[text.rfind("div()").unwrap()..];
        assert!(text.contains(".flex_1()") && text.contains(".min_w_0()"));
        let editor = include_str!("session_editor.rs");
        let telnet = &editor[..editor
            .find("\"Telnet is unencrypted: everything you type")
            .unwrap()];
        let telnet: String = telnet[telnet.rfind("icon(\"lock\"").unwrap()..]
            .split_whitespace()
            .collect();
        assert!(
            telnet.contains("div().flex_1().min_w_0()"),
            "the Telnet warning wraps: {telnet}"
        );
    }

    /// The wiring: Tab in a field reaches `on_key` and Tab on a control arrives as FocusNextControl /
    /// FocusPrevControl; both go through `move_form_focus`. Nothing uses GPUI's window-wide `focus_next`, and Enter
    /// on a focused control clicks it instead of also submitting.
    #[test]
    fn credential_tab_goes_through_the_explicit_order() {
        let src = include_str!("credentials_view.rs");
        let code = src.split("#[cfg(test)]\nmod tests").next().unwrap_or(src);
        let flat: String = code.split_whitespace().collect();
        assert!(!code.contains("window.focus_next("));
        assert!(!code.contains("window.focus_prev("));
        let key = &code[code.find("fn on_key(").unwrap()..];
        let key = &key[..key.find("\n    }\n").unwrap()];
        assert!(key.contains("self.move_form_focus(!m.shift, window, cx)"));
        assert!(key.contains("\"enter\" if !on_control => self.submit(window, cx)"));
        assert!(flat.contains(
            "_:&crate::FocusNextControl,window,cx|{this.move_form_focus(true,window,cx)"
        ));
        assert!(flat.contains(
            "_:&crate::FocusPrevControl,window,cx|{this.move_form_focus(false,window,cx)"
        ));
        let mv = &code[code.find("fn move_form_focus(").unwrap()..];
        let mv = &mv[..mv.find("\n    }\n").unwrap()];
        assert!(mv.contains("cred_tab_order(&form.shape())"));
        // Every control that isn't a field tracks its stop handle.
        for stop in [
            "Kind(k)",
            "Source(src)",
            "Test",
            "CancelTest",
            "Trust",
            "DontRun",
            "CliText",
            "Presence",
            "Unencrypted",
            "Cancel",
            "Save",
        ] {
            assert!(
                flat.contains(&format!("form.stop_handle(CredStop::{stop},cx)")),
                "{stop} has no stop handle"
            );
        }
    }

    fn view(
        store: Store,
        notice: Option<String>,
        cx: &mut Context<CredentialsView>,
    ) -> CredentialsView {
        CredentialsView {
            scroll: crate::page_scroll::PageScroll::new(),
            store: Ok(store),
            codes: Ok(Vec::new()),
            confirm_code: None,
            tokens: Ok(Vec::new()),
            confirm_token: None,
            confirm_unused: None,
            usage: HashMap::new(),
            form: None,
            confirm_delete: None,
            confirm_unencrypted: None,
            notice,
            busy: None,
            failure: None,
            _job: None,
            keyring_problem: None,
            focus: cx.focus_handle(),
            _probe: None,
        }
    }

    /// PASSWORD_MANAGERS_CODE_R1, S8: the pasted key is forgotten here, for the whole program.
    #[gpui::test]
    fn the_session_key_of_bitwarden_can_be_forgotten(cx: &mut gpui::TestAppContext) {
        let dir = std::env::temp_dir().join(format!("myxterm-cred-bw-{}", std::process::id()));
        let secrets = Box::new(myxterm_vault::MemoryStore::default()) as Box<dyn SecretStore>;
        let store = CredentialStore::load(dir.join("credentials.toml"), secrets).expect("store");
        let queue = fetches();
        let bw = queue.providers().get(ProviderKind::Bitwarden);
        bw.set_session(Some(Secret::new(b"made-up".to_vec())));
        let (_, cx) = cx.add_window_view(|_, cx| view(store, None, cx));
        cx.simulate_resize(gpui::size(px(1200.0), px(800.0)));
        let at = cx.debug_bounds("cred-forget-session").expect("the button");
        cx.simulate_click(at.center(), gpui::Modifiers::none());
        assert!(!bw.has_session());
        cx.run_until_parked();
        assert!(cx.debug_bounds("cred-forget-session").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A credential's name can be marked and copied.
    #[gpui::test]
    fn a_name_can_be_selected_and_copied(cx: &mut gpui::TestAppContext) {
        use crate::select_text::testing::mark_and_copy;
        cx.update(crate::select_text::init);
        let dir = std::env::temp_dir().join(format!("myxterm-cred-ui-{}", std::process::id()));
        let secrets = Box::new(myxterm_vault::MemoryStore::default()) as Box<dyn SecretStore>;
        let mut store =
            CredentialStore::load(dir.join("credentials.toml"), secrets).expect("store");
        let cred = Credential::new("Lab switches", Kind::Password);
        store
            .add(cred, &Secret::new(b"x1".to_vec()))
            .expect("saved");
        let notice = Some("Saved to the keyring.".into());
        let (_, cx) = cx.add_window_view(|_, cx| view(store, notice, cx));
        cx.simulate_resize(gpui::size(px(1200.0), px(800.0)));
        for text in ["Saved to the keyring.", "Lab switches"] {
            assert_eq!(mark_and_copy(text, cx), text);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
