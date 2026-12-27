//! The desktop side of the update system (UPD-001, UPD-002): `myxterm-update` decides, this module wires it to this
//! process (paths, the install probe, the policy file, staging with the OS's own archive tools, the quit-time swap,
//! the Windows helper) and keeps the state the Updates page shows. The GPUI parts are in `update_view.rs`.
//!
//! Nothing here runs before the first frame except [`early_start`] (file reads only, no network): it finishes an
//! interrupted swap and rolls back a version that failed to start twice, before the session store is read. On
//! Windows every swap (install, rollback, revert) and the MSI install run from a helper after this process exits,
//! because a running executable can't be replaced. That helper never runs elevated (Fable review of #438, M2): its
//! job and the staged files live in a folder unelevated code can write, so an elevated MyXterm installs nothing and
//! the helper refuses to run as administrator; the update waits for the next normal start.
// The Flatpak build (no `update-checker`) keeps the page and the state but has no network or install path.
#![cfg_attr(not(feature = "update-checker"), allow(dead_code, unused_imports))]

use crate::about;
use myxterm_l10n::tr;
use myxterm_spawn_lock::SpawnAlone as _;
use myxterm_update::boot::{self, Layout, Notice, Start};
use myxterm_update::decision::{self, Offer, Snooze};
use myxterm_update::policy::{self, Loaded};
use myxterm_update::schedule::{self, Consent, Environment, Frequency, Trigger};
use myxterm_update::source::Policy;
use myxterm_update::state::{self, State};
use myxterm_update::target::{self, InstallKind, Method, Os, Probe};
use myxterm_update::verify::KeyRecord;
use myxterm_update::{Secs, now_secs, version};
use std::path::{Path, PathBuf};

/// `<data dir>/updates`: `<exe dir>/data/config/updates` in portable mode (`MyXterm.portable` next to the
/// executable), otherwise the per-user folder; resolved by `myxterm-paths` through `myxterm_sessions::data_dir()`.
pub fn dir() -> Option<PathBuf> {
    if std::env::var_os("MYXTERM_DEMO").is_some() {
        return None; // demo mode never persists anything and never checks
    }
    myxterm_sessions::data_dir().map(|d| d.join("updates"))
}

pub fn layout() -> Option<Layout> {
    dir().map(Layout::new)
}

/// `$APPIMAGE`, only when this executable runs from that image's mount (`$APPDIR`); see
/// [`target::trusted_appimage`].
pub(crate) fn own_appimage(exe: &Path) -> Option<PathBuf> {
    let image = std::env::var_os("APPIMAGE").map(PathBuf::from)?;
    let appdir = std::env::var_os("APPDIR").and_then(|d| std::fs::canonicalize(d).ok());
    let exe = std::fs::canonicalize(exe).ok()?;
    let is_file = std::fs::symlink_metadata(&image).is_ok_and(|m| m.is_file());
    target::trusted_appimage(Some(&image), appdir.as_deref(), &exe, is_file)
}

/// Whether the installed `myxterm` .deb lists this executable (Linux; [`target::dpkg_lists`]). Reads one bounded file.
fn dpkg_owns(exe: &Path) -> bool {
    use std::io::Read;
    if !cfg!(target_os = "linux") {
        return false;
    }
    let Ok(f) = std::fs::File::open(target::DPKG_LIST) else {
        return false;
    };
    let mut list = String::new();
    if f.take(target::DPKG_LIST_MAX)
        .read_to_string(&mut list)
        .is_err()
    {
        return false;
    }
    let exe = std::fs::canonicalize(exe).unwrap_or_else(|_| exe.to_path_buf());
    target::dpkg_lists(&list, &exe, |p| std::fs::canonicalize(p).ok())
}

/// The Scoop app this executable belongs to (Windows; [`target::scoop_app`]). File checks only.
fn scoop_app(exe: &Path) -> Option<String> {
    if !cfg!(windows) {
        return None;
    }
    target::scoop_app(exe, &crate::platform::scoop_roots(), |p| p.is_file())
}

/// [`probe`] without the write test (what start-up uses: no file is created).
fn probe_paths() -> Probe {
    let exe = std::env::current_exe().unwrap_or_default();
    Probe {
        portable_marker: exe
            .parent()
            .is_some_and(|d| d.join(target::PORTABLE_MARKER).is_file()),
        appimage: own_appimage(&exe),
        flatpak: Path::new("/.flatpak-info").exists(),
        store_build: myxterm_paths::is_store_build(),
        scoop: scoop_app(&exe),
        dpkg_owns: dpkg_owns(&exe),
        program_files: crate::platform::program_files(),
        writable: false,
        exe,
    }
}

/// How this copy was installed, from file checks only (no write test): whether "Open as administrator" is offered
/// (issue #360). The folder's real permissions are checked separately ([`myxterm_elevation::folder`]).
pub fn install_kind() -> InstallKind {
    target::detect(Os::current(), target::PACKAGE_MARKER, &probe_paths())
}

/// What this process looks like on disk (for [`target::detect`]).
pub fn probe() -> Probe {
    let exe = std::env::current_exe().unwrap_or_default();
    let appimage = own_appimage(&exe);
    let replaced: Option<PathBuf> = match (&appimage, target::mac_bundle(&exe)) {
        (Some(a), _) => a.parent().map(Path::to_path_buf),
        (None, Some(b)) => b.parent().map(Path::to_path_buf),
        (None, None) => exe.parent().map(Path::to_path_buf),
    };
    let file_ok = appimage
        .as_ref()
        .is_none_or(|a| std::fs::metadata(a).is_ok_and(|m| !m.permissions().readonly()));
    Probe {
        portable_marker: exe
            .parent()
            .is_some_and(|d| d.join(target::PORTABLE_MARKER).is_file()),
        writable: file_ok && replaced.as_deref().is_some_and(dir_writable),
        dpkg_owns: dpkg_owns(&exe),
        scoop: scoop_app(&exe),
        exe,
        appimage,
        flatpak: Path::new("/.flatpak-info").exists(),
        store_build: myxterm_paths::is_store_build(),
        program_files: crate::platform::program_files(),
    }
}

/// Whether this user can create files in `dir` (tried, then removed).
fn dir_writable(dir: &Path) -> bool {
    let probe = dir.join(format!(".myxterm-write-test-{}", std::process::id()));
    match std::fs::File::create(&probe) {
        Ok(_) => {
            let _ = std::fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

/// Runs once in `main`, before the window and before the session store is read.
pub enum Early {
    /// Go on; show this line (if any) once the window is up.
    Continue(Option<Notice>),
    /// The previous version was restored and relaunched: exit now.
    Exit,
}

/// This process's claim on the updates folder while a new version is on probation ([`boot::Running`]).
static RUNNING: std::sync::Mutex<Option<boot::Running>> = std::sync::Mutex::new(None);

/// At a normal quit: this start was not a failed one.
pub fn clean_exit() {
    if let Some(r) = RUNNING.lock().ok().and_then(|mut r| r.take()) {
        r.clean_exit();
    }
}

pub fn early_start() -> Early {
    // The Store package is updated by the Store (ADR-0012): it keeps no swap journal and no probation record, and
    // it must not act on one left in the shared data folder by an MSI or zip copy of MyXterm.
    if myxterm_paths::is_store_build() || crate::edition::STORE {
        return Early::Continue(None);
    }
    let Some(l) = layout() else {
        return Early::Continue(None);
    };
    let _ = myxterm_update::swap::private_dir(&l.dir);
    report_stale_job(&l);
    let now = now_secs();
    let mut notice = None;
    let (start, running) = boot::on_start(&l, about::version());
    if let Ok(mut r) = RUNNING.lock() {
        *r = running;
    }
    match start {
        Start::Rollback(rec) => {
            let data = myxterm_sessions::data_dir().unwrap_or_default();
            if cfg!(windows) && myxterm_elevation::app_elevated() {
                // M2: no helper runs elevated. This start goes on; if it fails too, the next normal start (or
                // the one after it) returns to the previous version.
                notice = Some(Notice::SwapFailed {
                    reason: format!(
                        // l10n: not-ui the reason is written into the update notice file, English in every language
                        "{} failed to start twice, but MyXterm runs as administrator, so it did not return to {}; if it fails again, start MyXterm normally and it will",
                        rec.to, rec.from
                    ),
                });
            } else if cfg!(windows) {
                // This executable is the one to replace: the helper does it after this process has exited.
                if spawn_helper(
                    &l,
                    &data,
                    HelperTask::GoBack {
                        why: boot::Back::Rollback,
                    },
                    true,
                )
                .is_ok()
                {
                    return Early::Exit;
                }
            } else {
                match boot::go_back(&l, &data, &rec, boot::Back::Rollback, now) {
                    Ok(()) => {
                        mark_rolled_back(&l, &rec.to);
                        if relaunch().is_ok() {
                            return Early::Exit;
                        }
                    }
                    Err(e) => boot::set_notice(
                        &l,
                        &Notice::SwapFailed {
                            // l10n: not-ui the reason is written into the update notice file, English in every language
                            reason: format!("returning to {} failed: {e}", rec.from),
                        },
                    ),
                }
            }
        }
        Start::Restart => {
            if relaunch().is_ok() {
                return Early::Exit;
            }
        }
        Start::FirstAfterUpdate { from, to } => notice = Some(Notice::Updated { from, to }),
        Start::Probation { .. } | Start::Normal => {}
    }
    boot::prune(&l, now);
    Early::Continue(boot::take_notice(&l).or(notice))
}

/// The App Store edition: see [`start_next_copy`].
#[cfg(all(target_os = "macos", feature = "mac-app-store"))]
pub fn relaunch() -> std::io::Result<()> {
    Err(std::io::ErrorKind::Unsupported.into())
}

/// Starts this install's executable again (after an update or a rollback), detached.
#[cfg(not(all(target_os = "macos", feature = "mac-app-store")))]
pub fn relaunch() -> std::io::Result<()> {
    let exe = std::env::current_exe()?;
    let mut cmd = match target::mac_bundle(&exe) {
        Some(bundle) => {
            let mut c = std::process::Command::new("/usr/bin/open");
            c.arg("-n").arg(bundle);
            c
        }
        // An AppImage's executable lives in a mount that ends with this process: start the image itself.
        None => std::process::Command::new(own_appimage(&exe).unwrap_or(exe)),
    };
    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn_alone()
        .map(|_| ())
}

/// What [`start_next_copy`] says in a test, where it starts nothing.
#[cfg(test)]
pub(crate) static NEXT_COPY: std::sync::Mutex<Option<&'static str>> = std::sync::Mutex::new(None);

/// The App Store edition: starts the next copy of this app and waits until it is up (BUG-306, review MAS code R1, H7). It
/// touches nothing before this process has ended.
pub fn start_next_copy() -> Result<(), String> {
    #[cfg(test)]
    {
        if let Some(e) = *NEXT_COPY.lock().unwrap() {
            return Err(e.to_owned());
        }
        crate::workspace::quit_tests::RELAUNCHES.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    }
    #[cfg(all(not(test), target_os = "macos", feature = "mac-app-store"))]
    return next_copy_of(
        &std::env::current_exe().map_err(|e| e.to_string())?,
        &myxterm_sessions::data_dir().ok_or("no data folder")?, // l10n: not-ui stderr log
    );
    #[cfg(not(any(test, all(target_os = "macos", feature = "mac-app-store"))))]
    Err("not this edition".into()) // l10n: not-ui never reached
}

#[cfg(all(target_os = "macos", feature = "mac-app-store"))]
fn next_copy_of(exe: &Path, data: &Path) -> Result<(), String> {
    use myxterm_mac_sandbox::restart::Gate;
    /// Closed until this process is gone.
    static GATE: std::sync::Mutex<Option<Gate>> = std::sync::Mutex::new(None);
    let bundle = target::mac_bundle(exe).ok_or("not started from an app")?; // l10n: not-ui stderr log
    let gate = Gate::new(data).map_err(|e| e.to_string())?;
    myxterm_mac_sandbox::start_another(&bundle, &|| gate.is_met())?;
    if let Ok(mut g) = GATE.lock() {
        *g = Some(gate);
    }
    Ok(())
}

/// Where an update is in its life.
#[derive(Debug, Clone)]
pub enum Phase {
    Idle,
    Checking {
        since: Secs,
    },
    Downloading {
        bytes: u64,
        total: u64,
    },
    Verifying,
    /// Staged: installs when the app quits.
    Ready {
        version: String,
    },
    Failed(String),
}

/// What the status-bar indicator says (DES-002 §5.2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Indicator {
    Available(String),
    Security(String),
    BelowMinSafe,
    Downloading(u64),
    Ready(String),
    Attention,
}

impl Indicator {
    pub fn text(&self) -> String {
        match self {
            Indicator::Available(v) => tr!("{v} available", v = v),
            Indicator::Security(v) => tr!("Security update {v}", v = v),
            Indicator::BelowMinSafe => tr!("This version has a known security issue").into(),
            Indicator::Downloading(p) => tr!("Update · {p}%", p = p),
            Indicator::Ready(v) => tr!("{v} installs when you quit", v = v),
            Indicator::Attention => tr!("Update check needs attention").into(),
        }
    }

    /// Accessible name (UI_SPEC: the full sentence).
    pub fn accessible(&self) -> String {
        match self {
            Indicator::Security(v) => tr!(
                safety,
                "Security update {v} available, high severity",
                v = v
            ),
            other => other.text(),
        }
    }

    pub fn warning(&self) -> bool {
        matches!(
            self,
            Indicator::Security(_) | Indicator::BelowMinSafe | Indicator::Attention
        )
    }
}

/// A verified file ready to install, and how.
#[derive(Debug, Clone)]
pub enum Prepared {
    /// (install path, staged new copy) pairs for the journaled swap.
    Swap { pairs: Vec<(PathBuf, PathBuf)> },
    /// A verified MSI and its signed hash/size (re-checked right before `msiexec` runs).
    Msi {
        file: PathBuf,
        target: myxterm_update::metadata::Target,
    },
}

/// The restart sheet's buttons (DES-002 §5.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SheetButton {
    InstallOnQuit,
    RestartNow,
    Cancel,
}

/// What a key does on the restart sheet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SheetAction {
    InstallOnQuit,
    RestartNow,
    Cancel,
    Focus(SheetButton),
    Nothing,
}

/// Whether "Restart now" must go through the restart sheet (DES-002 §5.4) instead of quitting at once: live
/// sessions, an open session editor, or anything else a restart would stop: running tunnels, transfers and file
/// operations (BUG-064: those were stopped without a question when no session was open). On the sheet Enter installs
/// at quit and never restarts ([`sheet_key`]).
pub fn restart_asks(
    live_sessions: usize,
    editor_open: bool,
    work: &crate::close_sheet::Sharing,
) -> bool {
    live_sessions > 0 || editor_open || !work.is_empty()
}

/// The sheet's keyboard rules: Esc cancels; **Enter always means "Install when I quit"**, whatever has focus; the
/// restart button is reached with Tab and pressed with Space (or a click). Unsaved work disables restart.
pub fn sheet_key(key: &str, focus: SheetButton, restart_enabled: bool) -> SheetAction {
    use SheetButton as B;
    let order: &[B] = if restart_enabled {
        &[B::InstallOnQuit, B::RestartNow, B::Cancel]
    } else {
        &[B::InstallOnQuit, B::Cancel]
    };
    key_in(
        order,
        SheetAction::InstallOnQuit,
        key,
        focus,
        restart_enabled,
    )
}

/// The same sheet for a setting that applies at the next start (review TAB_LOOK_R1 M7): "Later" ([`SheetButton::Cancel`])
/// and "Restart now". **Enter and Esc both mean Later**; the restart button is reached with Tab and pressed with Space
/// (or a click).
pub fn settings_sheet_key(key: &str, focus: SheetButton, restart_enabled: bool) -> SheetAction {
    use SheetButton as B;
    let order: &[B] = if restart_enabled {
        &[B::Cancel, B::RestartNow]
    } else {
        &[B::Cancel]
    };
    key_in(order, SheetAction::Cancel, key, focus, restart_enabled)
}

fn key_in(
    order: &[SheetButton],
    enter: SheetAction,
    key: &str,
    focus: SheetButton,
    restart_enabled: bool,
) -> SheetAction {
    use SheetButton as B;
    let pos = order.iter().position(|b| *b == focus).unwrap_or(0);
    match key {
        "escape" => SheetAction::Cancel,
        "enter" => enter,
        "space" => match focus {
            B::InstallOnQuit => SheetAction::InstallOnQuit,
            B::RestartNow if restart_enabled => SheetAction::RestartNow,
            B::RestartNow => SheetAction::Nothing,
            B::Cancel => SheetAction::Cancel,
        },
        "tab" | "right" | "down" => SheetAction::Focus(order[(pos + 1) % order.len()]),
        "shift-tab" | "left" | "up" => {
            SheetAction::Focus(order[(pos + order.len() - 1) % order.len()])
        }
        _ => SheetAction::Nothing,
    }
}

/// Release-note lines the offer card shows before "Show all notes" (owner report: 80 lines of notes above the buttons
/// pushed "Download and install when I quit" off the screen).
pub const NOTES_PREVIEW: usize = 12;
/// Most release-note lines the card ever draws; "Full notes on the web" has the rest.
pub const NOTES_MAX: usize = 80;

/// One row of the "Available" card, in drawing (and Tab) order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OfferRow {
    /// Version, release date, size, and the verification line.
    Title,
    /// "Security update, severity …".
    Security,
    /// "… failed to start on this computer and was rolled back."
    FailedHere,
    /// Install / Copy command / Try again, Skip, Remind me later: right under the title, before any notes.
    Actions,
    /// The first `shown` of `total` note lines; `toggle`: "Show all notes (N lines)" / "Show fewer notes".
    Notes {
        shown: usize,
        total: usize,
        toggle: bool,
    },
    /// "Full notes on the web".
    NotesUrl,
}

/// The rows of the "Available" card. The actions come before the notes, so the install button is on screen whatever
/// the notes' length; the notes show [`NOTES_PREVIEW`] lines until the user asks for all of them.
pub fn offer_rows(
    security: bool,
    failed_here: bool,
    note_lines: usize,
    has_url: bool,
    expanded: bool,
) -> Vec<OfferRow> {
    let mut rows = vec![OfferRow::Title];
    if security {
        rows.push(OfferRow::Security);
    }
    if failed_here {
        rows.push(OfferRow::FailedHere);
    }
    rows.push(OfferRow::Actions);
    let total = note_lines.min(NOTES_MAX);
    if total > 0 {
        rows.push(OfferRow::Notes {
            shown: if expanded {
                total
            } else {
                total.min(NOTES_PREVIEW)
            },
            total,
            toggle: total > NOTES_PREVIEW,
        });
    }
    if has_url {
        rows.push(OfferRow::NotesUrl);
    }
    rows
}

/// The "is available" toast after a check found an update ([`State::toast_due`]: until the user was told, at most
/// three times per version and severity). It offers "Details" only (Fable review F2: it appears unprompted over a
/// terminal, so a click aimed at the terminal must never commit to an install; the card has the install button at its
/// top, next to the signature line and the notes).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateToast {
    pub text: String,
    /// The offered version (marks it "told" when the user acts on the toast).
    pub version: String,
    /// A security release or a fix for an unsafe installed version: stays until closed or Details (UI_SPEC §21, RF-7:
    /// nothing implying a security decision is withdrawn by itself).
    pub sticky: bool,
}

/// Why an elevated MyXterm does not install updates (M2): the Updates page's line, the toast and the card.
pub fn elevated_text() -> &'static str {
    tr!(
        safety,
        "Updates install the next time MyXterm starts normally (not as administrator)."
    )
}

/// The reason in the update notice file when an install, a revert or a way back was not started (or a helper
/// refused) because MyXterm or the helper ran as administrator.
// l10n: not-ui the reason is written into the update notice file, English in every language
const ELEVATED_REASON: &str = "MyXterm was running as administrator, so nothing was changed; updates install the next time MyXterm starts normally (not as administrator)";

/// M2: how this copy installs, when MyXterm itself runs elevated. A method that would hand the swap to the helper
/// (or run the MSI from it) is blocked with [`elevated_text`]; the others (notify-only, managed) are unchanged.
pub fn method_when(m: Method, elevated: bool) -> Method {
    if elevated && m.downloads() {
        Method::Blocked(elevated_text())
    } else {
        m
    }
}

/// Whether the page offers the file in the browser: a copy that only tells about updates, or one that would install
/// them itself but runs elevated (with UAC off MyXterm always does, so "the next normal start" never comes).
/// `method`: how this copy installs, before [`method_when`].
pub fn offers_browser(kind: &InstallKind, method: &Method, elevated: bool) -> bool {
    match method {
        Method::NotifyOnly { .. } => target::offers_browser_download(kind),
        m => elevated && m.downloads() && target::offers_browser_download(kind),
    }
}

/// The card's primary install label.
pub fn install_label() -> &'static str {
    tr!("Download and install when I quit")
}

/// What the toast says for `offer`. "Downloading, installs when you quit" only when it is true: this copy installs
/// updates itself, the version didn't fail here, "Download it, install when I quit" is on, and a download is actually
/// running (`downloading`; the automatic download has silent exits: policy, kind, no staging folder).
pub fn update_toast(
    offer: &Offer,
    method: &Method,
    auto_download: bool,
    failed_here: bool,
    downloading: bool,
) -> UpdateToast {
    let sticky = offer.security_relevant();
    let what = if sticky {
        tr!(
            safety,
            "Security update: {name} {version} is available",
            name = about::NAME,
            version = offer.version
        )
    } else {
        tr!(
            "{name} {version} is available",
            name = about::NAME,
            version = offer.version
        )
    };
    let installs = method.downloads() && !failed_here;
    let text = if installs && auto_download && downloading {
        tr!("{what}: downloading, installs when you quit.", what = what)
    } else {
        tr!("{what}.", what = what)
    };
    UpdateToast {
        text,
        version: offer.version.to_string(),
        sticky,
    }
}

/// The app's update controller (one per window).
pub struct Updater {
    pub state: State,
    layout: Option<Layout>,
    pub kind: InstallKind,
    /// The policy in force (empty when there is none, or when it is ignored or damaged).
    pub policy: Policy,
    /// What the policy lookup found (a damaged policy makes updates unavailable; an untrusted one is shown).
    pub policy_load: Loaded,
    /// Why this build can't check (no checker, no keys, demo, no data dir, damaged policy); `None` = it can.
    pub unavailable: Option<String>,
    /// The compiled-in signing keys (`None`: not configured).
    anchors: Option<myxterm_update::keys::Anchors>,
    pub phase: Phase,
    /// The "update checks are on" disclosure is showing (this launch).
    pub strip: bool,
    /// Policy or packaging decides about checks: they are not on by default ([`Environment::default_on`]).
    preset: bool,
    /// The offer card shows all release-note lines (this session; a newly found version starts collapsed).
    pub notes_expanded: bool,
    pub notice: Option<Notice>,
    #[cfg(feature = "update-checker")]
    pub found: Option<Box<myxterm_update::check::Found>>,
    #[cfg(feature = "update-checker")]
    ctx: Option<myxterm_update::check::Context>,
    pub prepared: Option<Prepared>,
    /// Restart right after installing at quit ("Restart now").
    pub restart_after: bool,
    /// A revert to the previous version is armed for quit.
    pub revert_on_quit: bool,
    /// MyXterm itself runs elevated (Windows; fail-closed, never true elsewhere): nothing is installed, reverted or
    /// handed to the helper (M2).
    pub elevated: bool,
    /// The running check was "Check now" (only those show their failure as the current state; automatic ones
    /// fail silently into "Last check").
    manual: bool,
    /// Download cancel flag.
    pub cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl Updater {
    pub fn new(notice: Option<Notice>) -> Updater {
        let layout = layout();
        let mut state = layout
            .as_ref()
            .map(|l| state::load(&l.state()))
            .unwrap_or_default();
        if let Some(l) = &layout {
            state.keys = state::load_keys(&l.keys());
            state.x_server = myxterm_update::xserver::load(&l.x_server_stop());
        }
        state.count_launch();
        let policy_load = policy::load();
        let policy = policy_load.policy();
        let kind = target::detect(
            Os::current(),
            target::PACKAGE_MARKER,
            &Probe {
                writable: true,
                ..probe_paths()
            },
        );
        let mut u = Updater {
            unavailable: None,
            // The App Store updates its edition: not even our keys are in it.
            #[cfg(feature = "mac-app-store")]
            anchors: None,
            #[cfg(not(feature = "mac-app-store"))]
            anchors: myxterm_update::keys::compiled().ok(),
            strip: false,
            preset: false,
            notes_expanded: false,
            phase: Phase::Idle,
            notice,
            #[cfg(feature = "update-checker")]
            found: None,
            #[cfg(feature = "update-checker")]
            ctx: None,
            prepared: None,
            restart_after: false,
            revert_on_quit: false,
            elevated: myxterm_elevation::app_elevated(),
            manual: false,
            cancel: Default::default(),
            state,
            layout,
            kind,
            policy,
            policy_load,
        };
        u.unavailable = u.why_unavailable();
        match u.policy.checks.as_deref() {
            Some("on") if u.state.consent == Consent::Undecided => u.state.consent = Consent::On,
            Some("manual") => u.state.frequency = Frequency::OnlyWhenAsked,
            _ => {}
        }
        let preset = u.policy.checks.is_some()
            || matches!(
                u.kind,
                InstallKind::Deb
                    | InstallKind::Rpm
                    | InstallKind::Flatpak
                    | InstallKind::MicrosoftStore
                    | InstallKind::Scoop { .. }
            );
        u.preset = preset;
        // Checks are on by default (owner decision 2026-12-12): the first launches say so, once or twice.
        if schedule::show_disclosure(u.state.consent, u.env(), u.state.disclosure_shown) {
            u.strip = true;
            u.state.disclosure_shown += 1;
        }
        #[cfg(feature = "update-checker")]
        {
            // BUG-061: the update found before is the version running now (or older): drop it and its "is
            // available" line, before anything shows them.
            if let Ok(installed) = version::parse(about::version()) {
                myxterm_update::check::forget_installed_offer(&mut u.state, &installed);
            }
            u.ctx = u.context();
            if let Some(ctx) = &u.ctx {
                u.found = myxterm_update::check::restore(&u.state, ctx, now_secs()).map(Box::new);
            }
        }
        u.save();
        u
    }

    /// Re-detects the install kind with the write test (only before a check or a download, never at start).
    pub fn refresh_kind(&mut self) {
        self.kind = target::detect(Os::current(), target::PACKAGE_MARKER, &probe());
        #[cfg(feature = "update-checker")]
        {
            self.ctx = self.context();
        }
    }

    fn why_unavailable(&self) -> Option<String> {
        if self.layout.is_none() {
            return Some(
                tr!("Update checks are off in demo mode and without a home folder.").into(),
            );
        }
        if self.kind == InstallKind::MicrosoftStore {
            return Some(tr!("Updates come from Microsoft Store.").into());
        }
        if !myxterm_update::has_checker() || self.kind == InstallKind::Flatpak {
            return Some(tr!("Updates are delivered by Flatpak.").into());
        }
        if self.anchors.is_none() {
            return Some(
                tr!("Updates are not configured for this build (no signing keys yet).").into(),
            );
        }
        if let Loaded::Damaged(why) = &self.policy_load {
            return Some(tr!(
                "Updates are off: the update policy set by your administrator can't be used ({why}).",
                why = why
            ));
        }
        None
    }

    /// Reads the policy again (before a download: an offer found earlier must follow today's policy).
    pub fn reload_policy(&mut self) {
        self.policy_load = policy::load();
        self.policy = self.policy_load.policy();
        self.unavailable = self.why_unavailable();
        #[cfg(feature = "update-checker")]
        {
            self.ctx = self.context();
        }
    }

    /// "Try again" on a version that failed to start here.
    pub fn retry(&mut self, version: &str) {
        self.state.decisions.retry(version);
        self.save();
    }

    #[cfg(feature = "update-checker")]
    fn context(&self) -> Option<myxterm_update::check::Context> {
        if self.unavailable.is_some() {
            return None;
        }
        Some(myxterm_update::check::Context {
            installed: version::parse(about::version()).ok()?,
            os: Os::current(),
            arch: target::Arch::current(),
            kind: self.kind.clone(),
            anchors: self.anchors.clone()?,
            policy: self.policy.clone(),
            previews: self.previews(),
        })
    }

    /// Saves the key record first (so a crash between the two never loses a key rotation), then the state.
    pub fn save(&self) {
        if let Some(l) = self.layout.as_ref().filter(|_| !crate::edition::STORE) {
            if let KeyRecord::Known(k) = &self.state.keys
                && state::load_keys(&l.keys()) != KeyRecord::Known(k.clone())
            {
                let _ = state::save_keys(&l.keys(), k);
            }
            let _ = myxterm_update::xserver::save(&l.x_server_stop(), self.state.x_server);
            // After the file: nothing can start in between. Every result of a check passes here.
            crate::own_x::learnt(self.state.x_server);
            let _ = state::save(&l.state(), &self.state);
        }
    }

    pub fn layout(&self) -> Option<&Layout> {
        self.layout.as_ref()
    }

    /// "Include preview builds" in effect (owner decision 3; policy can lock it off). Left untouched, it is on while
    /// this copy is itself a pre-release ([`State::previews`], BUG-051).
    pub fn previews(&self) -> bool {
        match version::parse(about::version()) {
            Ok(installed) => self.state.previews(&self.policy, &installed),
            Err(_) => self.state.include_previews && self.policy.allow_previews != Some(false),
        }
    }

    pub fn env(&self) -> Environment {
        Environment {
            offline: crate::offline::on(),
            policy_off: self.policy.checks.as_deref() == Some("off"),
            unavailable: self.unavailable.is_some(),
            default_on: !self.preset,
        }
    }

    /// Whether signed data reaches this copy without anybody asking for it.
    pub fn checks_by_itself(&self) -> bool {
        let e = self.env();
        !e.offline
            && !e.policy_off
            && !e.unavailable
            && self.consent() == Consent::On
            && !matches!(
                self.state.frequency,
                Frequency::OnlyWhenAsked | Frequency::Off
            )
    }

    /// The consent in force: not chosen counts as On where checks are on by default.
    pub fn consent(&self) -> Consent {
        schedule::effective(self.state.consent, self.env())
    }

    /// Checks run because they are on by default, not because the user chose them.
    pub fn on_by_default(&self) -> bool {
        self.state.consent == Consent::Undecided && self.consent() == Consent::On
    }

    /// The user's answer: "Turn off" on the disclosure or the Updates page (Off, never flipped back by itself), or
    /// "Turn on" where policy or packaging left the question open.
    pub fn answer(&mut self, on: bool) {
        self.state.consent = if on { Consent::On } else { Consent::Off };
        self.acknowledge();
    }

    /// "OK" on the disclosure: it doesn't come back; checks stay on by default.
    pub fn acknowledge(&mut self) {
        self.strip = false;
        self.state.disclosure_shown = schedule::DISCLOSURE_SHOWS;
        self.save();
    }

    pub fn set_frequency(&mut self, f: Frequency) {
        // A choice made here ends the "checks are on" disclosure, as its OK would.
        self.strip = false;
        self.state.disclosure_shown = schedule::DISCLOSURE_SHOWS;
        self.state.frequency = f;
        if f == Frequency::Off {
            self.state.consent = Consent::Off;
        } else if self.state.consent != Consent::On {
            self.state.consent = Consent::On;
        }
        self.save();
    }

    pub fn set_previews(&mut self, on: bool) {
        self.state.set_previews(on);
        #[cfg(feature = "update-checker")]
        {
            self.ctx = self.context();
        }
        self.save();
    }

    /// The offer as the decision logic sees it.
    pub fn offer(&self) -> Option<Offer> {
        #[cfg(feature = "update-checker")]
        {
            let f = self.found.as_ref()?;
            let installed = version::parse(about::version()).ok()?;
            let r = &f.verified.release;
            Some(decision::offer(
                &installed,
                &r.version,
                r.severity,
                r.min_safe_version.as_ref(),
            ))
        }
        #[cfg(not(feature = "update-checker"))]
        None
    }

    /// The status-bar indicator, if any.
    pub fn indicator(&self) -> Option<Indicator> {
        match &self.phase {
            Phase::Downloading { bytes, total } if *total > 0 => {
                return Some(Indicator::Downloading(bytes * 100 / total));
            }
            Phase::Ready { version } => return Some(Indicator::Ready(version.clone())),
            _ => {}
        }
        if self.state.last_result.as_ref().is_some_and(|r| r.attention) {
            return Some(Indicator::Attention);
        }
        let offer = self.offer()?;
        if !self.state.decisions.indicator_visible(&offer, now_secs()) {
            return None;
        }
        Some(if offer.installed_unsafe {
            Indicator::BelowMinSafe
        } else if offer.severity.is_high() {
            Indicator::Security(offer.version.to_string())
        } else {
            Indicator::Available(offer.version.to_string())
        })
    }

    /// How this copy installs the current offer.
    pub fn method(&self) -> Method {
        #[cfg(feature = "update-checker")]
        if let Some(f) = &self.found {
            return method_when(f.method(&self.kind), self.elevated);
        }
        method_when(target::method(&self.kind, None), self.elevated)
    }

    pub fn skip(&mut self) -> Option<decision::SkipOutcome> {
        let o = self.offer()?;
        let r = self.state.decisions.skip(&o, now_secs());
        self.save();
        Some(r)
    }

    pub fn remind_later(&mut self, s: Snooze) -> Option<Secs> {
        let o = self.offer()?;
        let r = self.state.decisions.remind_later(&o, s, now_secs());
        self.save();
        Some(r)
    }

    /// UI thread: may a check run now? On yes the attempt is stamped and saved before the request leaves.
    #[cfg(feature = "update-checker")]
    pub fn begin(
        &mut self,
        trigger: Trigger,
    ) -> Option<(
        myxterm_update::schedule::Permit,
        myxterm_update::check::Context,
        State,
    )> {
        if self.ctx.is_some() {
            self.refresh_kind();
        }
        let ctx = self.ctx.clone()?;
        if matches!(
            self.phase,
            Phase::Checking { .. } | Phase::Downloading { .. }
        ) {
            return None;
        }
        let env = self.env();
        let now = now_secs();
        match myxterm_update::check::begin(&mut self.state, env, trigger, now) {
            Ok(p) => {
                self.save();
                self.phase = Phase::Checking { since: now };
                self.manual = trigger == Trigger::Manual;
                Some((p, ctx, self.state.clone()))
            }
            Err(schedule::Gate::NotYet(t)) if trigger == Trigger::Manual => {
                self.phase = Phase::Failed(tr!(
                    "Checked moments ago; you can check again in {n} s.",
                    n = (t - now).max(1)
                ));
                None
            }
            Err(schedule::Gate::Refused(why)) if trigger == Trigger::Manual => {
                self.phase = Phase::Failed(why.to_string());
                None
            }
            Err(_) => None,
        }
    }

    /// UI thread: starts a check on a worker thread if the schedule allows it (the attempt is stamped and saved
    /// first). This is the only way the app makes an update request; the GUI timers and "Check now" call it.
    #[cfg(feature = "update-checker")]
    pub fn start_check(
        &mut self,
        trigger: Trigger,
    ) -> Option<futures::channel::oneshot::Receiver<myxterm_update::check::Outcome>> {
        let (permit, ctx, state) = self.begin(trigger)?;
        let (tx, rx) = futures::channel::oneshot::channel();
        let spawned = std::thread::Builder::new()
            .name("myxterm-update-check".into())
            .spawn(move || {
                let now = now_secs();
                let out = match myxterm_update::net::Client::system() {
                    Ok(c) => myxterm_update::check::check(&c, &permit, &ctx, &state, now),
                    Err(error) => myxterm_update::check::Outcome::Failed(
                        myxterm_update::check::Failure::Network {
                            // l10n: not-ui part of the update crate's own English error sentence
                            source: "this computer".into(),
                            error,
                        },
                    ),
                };
                let _ = tx.send(out);
            });
        if spawned.is_err() {
            self.phase = Phase::Failed(tr!("couldn't start the update check").into());
            return None;
        }
        Some(rx)
    }

    /// Tests: throwaway signing keys, so a check can run at all (the positive control of the zero-network test).
    #[cfg(all(test, feature = "update-checker"))]
    fn use_test_anchors(&mut self) {
        let key = |b: &str| myxterm_update::keys::Key::from_base64(b).expect("test key");
        self.anchors = Some(myxterm_update::keys::Anchors {
            root: key("RWQBAQEBAQEBAQICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgIC"),
            release: key("RWQDAwMDAwMDAwQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE"),
            release_seq: 0,
        });
        self.unavailable = self.why_unavailable();
        self.ctx = self.context();
        self.strip = schedule::show_disclosure(self.state.consent, self.env(), 0);
    }

    /// UI thread: the check's result.
    #[cfg(feature = "update-checker")]
    pub fn finish(&mut self, outcome: myxterm_update::check::Outcome) {
        use myxterm_update::check::Outcome;
        let now = now_secs();
        myxterm_update::check::finish(&mut self.state, &outcome, now);
        self.phase = match &outcome {
            Outcome::Failed(f) if self.manual => Phase::Failed(f.to_string()),
            _ => Phase::Idle,
        };
        match outcome {
            Outcome::Available(f) => {
                // A newer version replaces a snooze of an older one.
                if self
                    .found
                    .as_ref()
                    .is_some_and(|old| old.version() != f.version())
                {
                    self.state.decisions.update_now();
                    self.notes_expanded = false;
                }
                self.found = Some(f);
            }
            Outcome::UpToDate { .. } | Outcome::NothingPublished { .. } => self.found = None,
            Outcome::Failed(_) => {}
        }
        self.save();
    }

    /// UI thread, right after [`Updater::finish`]: the "is available" toast, if this check found a version the user
    /// hasn't been told about yet (and hasn't skipped or snoozed). Counts one showing (persisted); "told" comes later,
    /// from [`Updater::toast_told`].
    #[cfg(feature = "update-checker")]
    pub fn take_toast(&mut self) -> Option<UpdateToast> {
        let offer = self.offer()?;
        let method = method_when(self.found.as_ref()?.method(&self.kind), self.elevated);
        if !self.state.toast_due(&offer, now_secs()) {
            return None;
        }
        self.state.toast_shown(&offer);
        self.save();
        let failed_here = self
            .state
            .decisions
            .failed
            .contains(&offer.version.to_string());
        let downloading = matches!(self.phase, Phase::Downloading { .. } | Phase::Verifying);
        Some(update_toast(
            &offer,
            &method,
            self.state.auto_download,
            failed_here,
            downloading,
        ))
    }

    /// The user was told about `version`: Details, the toast's close button, or its full time in an active window.
    pub fn toast_told(&mut self, version: &str) {
        self.state.toast_told(version);
        self.save();
    }

    /// When the daily timer should fire next (`None`: no automatic checks).
    pub fn next_due(&self) -> Option<Secs> {
        schedule::next_due(
            self.state.consent,
            self.state.frequency,
            &self.state.schedule,
            self.env(),
        )
    }

    /// M2: an elevated MyXterm starts no helper and swaps nothing (the job and the staged files are in a folder
    /// unelevated code can write). An armed revert or a staged update is dropped with a notice and a helper-log line;
    /// the next normal start checks again and offers it. Returns whether it stopped the quit-time work.
    fn deferred_while_elevated(&mut self, l: &Layout) -> bool {
        if !self.elevated || !(self.revert_on_quit || self.prepared.is_some()) {
            return false;
        }
        self.revert_on_quit = false;
        self.prepared = None;
        // l10n: not-ui helper log line, English in every language
        helper_log(l, "not started: MyXterm runs as administrator");
        boot::set_notice(
            l,
            &Notice::SwapFailed {
                reason: ELEVATED_REASON.into(),
            },
        );
        true
    }

    /// The version the next quit installs, and whether Windows Installer does it (then nothing starts MyXterm again).
    pub fn waiting(&self) -> Option<(&str, bool)> {
        let Phase::Ready { version } = &self.phase else {
            return None;
        };
        let p = self.prepared.as_ref()?;
        (!self.elevated && target::replaces_itself(&self.kind))
            .then_some((version, matches!(p, Prepared::Msi { .. })))
    }

    /// The staging folder for `version`.
    pub fn staging(&self, version: &str) -> Option<PathBuf> {
        self.layout.as_ref().map(|l| l.staging(version))
    }

    /// Runs at quit: installs a staged update (or a revert), then relaunches if asked. Never elevates, and does
    /// nothing while MyXterm runs elevated ([`Updater::deferred_while_elevated`]).
    ///
    /// True: the new start is taken care of (a copy was started, or a helper or Windows Installer has the files now),
    /// so the caller must not start one beside it.
    #[cfg(feature = "mac-app-store")]
    pub fn apply_at_quit(&mut self) -> bool {
        false
    }

    #[cfg(not(feature = "mac-app-store"))]
    pub fn apply_at_quit(&mut self) -> bool {
        clean_exit();
        let Some(l) = self.layout.clone() else {
            return false;
        };
        if self.deferred_while_elevated(&l) {
            return false;
        }
        let data = myxterm_sessions::data_dir().unwrap_or_default();
        let now = now_secs();
        if self.revert_on_quit {
            if cfg!(windows) {
                let task = HelperTask::GoBack {
                    why: boot::Back::Revert,
                };
                if let Err(e) = spawn_helper(&l, &data, task, self.restart_after) {
                    boot::set_notice(
                        &l,
                        &Notice::SwapFailed {
                            // l10n: not-ui the reason is written into the update notice file, English in every language
                            reason: format!("the revert helper didn't start: {e}"),
                        },
                    );
                    return false;
                }
                return true;
            }
            if let Some(rec) = boot::read_installed(&l) {
                match boot::go_back(&l, &data, &rec, boot::Back::Revert, now) {
                    Ok(()) if self.restart_after => return relaunch().is_ok(),
                    Ok(()) => {}
                    Err(e) => boot::set_notice(
                        &l,
                        &Notice::SwapFailed {
                            // l10n: not-ui the reason is written into the update notice file, English in every language
                            reason: format!("returning to {} failed: {e}", rec.from),
                        },
                    ),
                }
            }
            return false;
        }
        let Some(prepared) = self.prepared.take() else {
            return false;
        };
        // Asked again here, whatever was staged: a package manager's copy never replaces its own files.
        if !target::replaces_itself(&self.kind) {
            return false;
        }
        let Phase::Ready { version: to } = self.phase.clone() else {
            return false;
        };
        match prepared {
            Prepared::Swap { pairs } => {
                if cfg!(windows) {
                    let task = HelperTask::Install {
                        pairs,
                        from: about::version().into(),
                        to,
                    };
                    if let Err(e) = spawn_helper(&l, &data, task, self.restart_after) {
                        boot::set_notice(
                            &l,
                            &Notice::SwapFailed {
                                // l10n: not-ui the reason is written into the update notice file, English in every language
                                reason: format!("the update helper didn't start: {e}"),
                            },
                        );
                        return false;
                    }
                    return true;
                }
                let Ok(plan) = boot::prepare(&to, &pairs) else {
                    return false;
                };
                boot::apply(&l, &data, about::version(), &to, plan, now, &mut |_| false).is_ok()
                    && self.restart_after
                    && relaunch().is_ok()
            }
            Prepared::Msi { file, target } => {
                // A checked helper copy re-verifies the MSI through a write-locked handle after this process has
                // exited and runs System32\msiexec.exe; Windows shows its own permission prompt.
                #[cfg(windows)]
                if let Err(e) = spawn_msi_helper(&l, &file, &target) {
                    boot::set_notice(
                        &l,
                        &Notice::SwapFailed {
                            // l10n: not-ui the reason is written into the update notice file, English in every language
                            reason: format!("the installer helper didn't start: {e}"),
                        },
                    );
                    return false;
                }
                #[cfg(not(windows))]
                let _ = (file, target);
                true
            }
        }
    }
}

/// Extracts / prepares a verified download for the swap, with the OS's own tools (structured arguments only).
pub fn stage(
    kind: &InstallKind,
    file: &Path,
    staging: &Path,
) -> Result<Vec<(PathBuf, PathBuf)>, String> {
    let out = staging.join("x");
    let _ = myxterm_update::swap::remove_tree(&out);
    std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
    let run = |cmd: &mut std::process::Command| -> Result<(), String> {
        let s = cmd
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn_alone()
            .and_then(|mut c| c.wait())
            .map_err(|e| e.to_string())?;
        s.success()
            .then_some(())
            .ok_or_else(|| tr!("unpacking failed ({s})", s = s))
    };
    match kind {
        InstallKind::MacApp { bundle } => {
            run(std::process::Command::new("/usr/bin/ditto")
                .args(["-x", "-k"])
                .arg(file)
                .arg(&out))?;
            let app =
                find_named(&out, "MyXterm.app", 2).ok_or(tr!("the archive has no MyXterm.app"))?;
            if !app.join("Contents/MacOS/MyXterm").is_file() {
                return Err(tr!("the new MyXterm.app is incomplete").into());
            }
            Ok(vec![(bundle.clone(), app)])
        }
        InstallKind::AppImage { file: installed } => {
            let name = installed.file_name().ok_or(tr!("no file name"))?;
            let new = out.join(name);
            std::fs::copy(file, &new).map_err(|e| e.to_string())?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&new, std::fs::Permissions::from_mode(0o755))
                    .map_err(|e| e.to_string())?;
            }
            Ok(vec![(installed.clone(), new)])
        }
        InstallKind::WindowsPortable { dir } | InstallKind::WindowsZip { dir } => {
            let tar = crate::platform::system32()
                .map(|s| s.join("tar.exe"))
                .ok_or(tr!("no System32"))?;
            run(std::process::Command::new(tar)
                .arg("-xf")
                .arg(file)
                .arg("-C")
                .arg(&out))?;
            let exe =
                find_named(&out, "myxterm.exe", 2).ok_or(tr!("the archive has no myxterm.exe"))?;
            let folder = exe
                .parent()
                .ok_or(tr!(ctx = "update folder", "no folder"))?
                .to_path_buf();
            let mut pairs = Vec::new();
            for e in std::fs::read_dir(&folder).map_err(|e| e.to_string())? {
                let e = e.map_err(|e| e.to_string())?;
                if e.file_type().map_err(|e| e.to_string())?.is_file() {
                    pairs.push((dir.join(e.file_name()), e.path()));
                }
            }
            Ok(pairs)
        }
        _ => Err(tr!("this copy does not update itself").into()),
    }
}

fn find_named(dir: &Path, name: &str, depth: u32) -> Option<PathBuf> {
    for e in std::fs::read_dir(dir).ok()?.flatten() {
        let p = e.path();
        if e.file_name() == name {
            return Some(p);
        }
        if depth > 0
            && e.file_type().is_ok_and(|t| t.is_dir())
            && let Some(f) = find_named(&p, name, depth - 1)
        {
            return Some(f);
        }
    }
    None
}

/// What the Windows helper does once the app has exited.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum HelperTask {
    /// Swap the staged new files in.
    Install {
        pairs: Vec<(PathBuf, PathBuf)>,
        from: String,
        to: String,
    },
    /// Rollback or revert: the previous version (read from `installed.json`) comes back.
    GoBack { why: boot::Back },
}

#[cfg_attr(not(windows), allow(dead_code))] // the helper side runs on Windows only (main.rs)
/// The Windows swap helper's job file (`<updates>/helper/job.json`).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct HelperJob {
    pub layout: PathBuf,
    pub data: PathBuf,
    pub task: HelperTask,
    /// The executable that must have exited first.
    pub wait_for: PathBuf,
    pub relaunch: bool,
}

/// Windows: a file shared for reading only (no writer, no delete or rename) while the handle lives.
#[cfg(windows)]
fn open_read_locked(path: &Path) -> std::io::Result<std::fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_SHARE_READ: u32 = 1;
    std::fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .open(path)
}

/// Copies `src` to `dst` and returns `dst` opened read-only with writes and deletes locked out, after checking it
/// is byte-for-byte `src`: whatever is started from `dst` while the handle lives is what was checked (another
/// process of the same user can't swap it in between).
#[cfg(windows)]
fn copy_locked(src: &Path, dst: &Path) -> std::io::Result<std::fs::File> {
    let _ = std::fs::remove_file(dst);
    std::fs::copy(src, dst)?;
    let mut held = open_read_locked(dst)?;
    let want = myxterm_update::download::sha256_file(src)?;
    let size = std::fs::metadata(src)?.len();
    myxterm_update::download::verify_open(&mut held, size, &want)
        .map_err(|e| std::io::Error::other(e.to_string()))?;
    Ok(held)
}

/// The helper's folder (fresh each time).
#[cfg(windows)]
fn helper_dir(l: &Layout) -> std::io::Result<PathBuf> {
    let d = l.dir.join(HELPER_DIR);
    let _ = myxterm_update::swap::remove_tree(&d);
    myxterm_update::swap::private_dir(&d)?;
    Ok(d)
}

/// Windows: the swap (install, rollback or revert) runs after this process exits, from a checked copy of an
/// executable that knows the job: the new one for an install, this one for going back. Never called while MyXterm
/// runs elevated (M2: [`Updater::deferred_while_elevated`], [`early_start`]), so the helper is never elevated;
/// the helper refuses if it is anyway ([`run_helper`]).
#[cfg(windows)]
fn spawn_helper(l: &Layout, data: &Path, task: HelperTask, relaunch: bool) -> std::io::Result<()> {
    let exe = std::env::current_exe()?;
    let source = match &task {
        HelperTask::Install { pairs, .. } => pairs
            .iter()
            .find(|(i, _)| i.file_name() == exe.file_name())
            .map(|(_, n)| n.clone())
            // l10n: not-ui the helper's error becomes the update notice file's reason
            .ok_or_else(|| std::io::Error::other("no new executable"))?,
        HelperTask::GoBack { .. } => exe.clone(),
    };
    let dir = helper_dir(l)?;
    let helper = dir.join(HELPER_EXE);
    let held = copy_locked(&source, &helper)?;
    let job = HelperJob {
        layout: l.dir.clone(),
        data: data.to_path_buf(),
        task,
        wait_for: exe,
        relaunch,
    };
    let job_path = dir.join(JOB_FILE);
    let text = serde_json::to_vec_pretty(&job).map_err(std::io::Error::other)?;
    myxterm_update::swap::write_atomic(&job_path, &text)?;
    let spawned = std::process::Command::new(&helper)
        .arg("--apply-update")
        .arg(&job_path)
        .stdin(std::process::Stdio::null())
        .spawn_alone()
        .map(|_| ());
    drop(held); // the image is mapped by now; a running image can't be changed
    spawned
}

#[cfg(not(windows))]
fn spawn_helper(_l: &Layout, _d: &Path, _t: HelperTask, _r: bool) -> std::io::Result<()> {
    // l10n: not-ui the helper's error becomes the update notice file's reason
    Err(std::io::Error::other("the swap helper is for Windows"))
}

/// Windows: the per-machine MSI is installed by a checked helper copy after this process exits. The expected size
/// and SHA-256 come from this process's verified metadata on the command line (not from a file), and the helper
/// keeps the MSI open with writes and deletes locked out from its check until `msiexec` has finished.
#[cfg(windows)]
fn spawn_msi_helper(
    l: &Layout,
    msi: &Path,
    target: &myxterm_update::metadata::Target,
) -> std::io::Result<()> {
    let exe = std::env::current_exe()?;
    let dir = helper_dir(l)?;
    let helper = dir.join(HELPER_EXE);
    let held = copy_locked(&exe, &helper)?;
    let spawned = std::process::Command::new(&helper)
        .arg("--install-msi")
        .arg(msi)
        .arg(myxterm_update::metadata::hex(&target.sha256))
        .arg(target.size.to_string())
        .arg(&exe)
        .stdin(std::process::Stdio::null())
        .spawn_alone()
        .map(|_| ());
    drop(held);
    spawned
}

#[cfg_attr(not(windows), allow(dead_code))] // the helper side runs on Windows only (main.rs)
/// Waits (≤ 60 s) until `exe` is no longer running.
fn wait_exited(exe: &Path) -> bool {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while !exited(exe) {
        if std::time::Instant::now() > deadline {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
    true
}

/// The helper's folder name inside the updates folder, its executable and its job file.
const HELPER_DIR: &str = "helper";
const HELPER_EXE: &str = "myxterm-update-helper.exe";
const JOB_FILE: &str = "job.json";
/// The helper's log, `<updates>/helper.log`: beside the helper folder, which is recreated for every job, so the
/// record of a failed run survives the retry. Restarted when it passes [`HELPER_LOG_MAX`].
const HELPER_LOG: &str = "helper.log";
const HELPER_LOG_MAX: u64 = 64 * 1024;
/// A job file no helper has taken this long after it was written is reported at start ([`report_stale_job`]).
const STALE_JOB_SECS: u64 = 120;

// Helper exit codes: 0 done; 2 refused (not this install's job, or started as administrator; nothing touched, no
// relaunch); 3 the app was still
// running (nothing touched; relaunched only if it was a helper program of it); 4 and 5 the install or the way back failed and the previous files are in
// place (relaunched if asked). The MSI helper returns msiexec's own code once the installer ran.

/// Whether two paths name the same existing folder or file: both resolved by the OS (links, `..`, 8.3 names, the
/// `\\?\` prefix), then compared without case on Windows, whose file names are case-insensitive. A path that
/// doesn't exist is never "the same".
fn same_path(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(a), Ok(b)) if cfg!(windows) => {
            a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
        }
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

/// `a` starts with `b` (both already resolved), without case on Windows.
fn starts_with_path(a: &Path, b: &Path) -> bool {
    if cfg!(windows) {
        PathBuf::from(a.to_string_lossy().to_lowercase())
            .starts_with(PathBuf::from(b.to_string_lossy().to_lowercase()))
    } else {
        a.starts_with(b)
    }
}

/// Whether `path` lies inside the existing folder `base`: absolute, no `..`, and its nearest existing ancestor,
/// resolved by the OS, is `base` or below it. The rest of `path` may not exist yet (a kept copy, a new file).
fn inside(path: &Path, base: &Path) -> bool {
    use std::path::Component;
    if !path.is_absolute()
        || path
            .components()
            .any(|c| matches!(c, Component::ParentDir | Component::CurDir))
    {
        return false;
    }
    let Ok(base) = std::fs::canonicalize(base) else {
        return false;
    };
    let mut probe = path;
    loop {
        if let Ok(real) = std::fs::canonicalize(probe) {
            return starts_with_path(&real, &base);
        }
        match probe.parent() {
            Some(p) => probe = p,
            None => return false,
        }
    }
}

/// Whether `target` is a file of the install whose executable is `exe`: a plain name in `exe`'s folder (the
/// Windows zip and portable installs are one flat folder; `stage` pairs only its top-level files).
fn in_install(target: &Path, exe: &Path) -> bool {
    use std::path::Component;
    matches!(target.components().next_back(), Some(Component::Normal(_)))
        && !target
            .components()
            .any(|c| matches!(c, Component::ParentDir | Component::CurDir))
        && target
            .parent()
            .zip(exe.parent())
            .is_some_and(|(t, e)| same_path(t, e))
}

/// A version from a job or a record: SemVer only, so no `.`, `..` or separator reaches a folder name.
fn job_version(v: &str) -> Result<(), String> {
    version::parse(v)
        .map(|_| ())
        // l10n: not-ui helper log line, English in every language
        .map_err(|e| format!("{v:?} is not a version: {e}"))
}

/// What an install job writes, tied to the install it passed [`job_matches`] for (Fable review M1): every target is
/// a file in `wait_for`'s folder, every new copy comes from `<updates>/staging`, and both versions are versions.
/// Jobs written by 0.1.3 to 0.1.5 qualify: their pairs are `(<exe dir>/<name>, <updates>/staging/<ver>/x/<name>)`.
fn install_ok(
    updates: &Path,
    wait_for: &Path,
    pairs: &[(PathBuf, PathBuf)],
    from: &str,
    to: &str,
) -> Result<(), String> {
    job_version(from)?;
    job_version(to)?;
    if pairs.is_empty() {
        // l10n: not-ui helper log line, English in every language
        return Err("the job lists no files".into());
    }
    let staging = updates.join("staging");
    for (target, staged) in pairs {
        if !in_install(target, wait_for) {
            return Err(format!(
                // l10n: not-ui helper log line, English in every language
                "{} is not in the folder of {}",
                target.display(),
                wait_for.display()
            ));
        }
        if !inside(staged, &staging) {
            return Err(format!(
                // l10n: not-ui helper log line, English in every language
                "{} is not in {}",
                staged.display(),
                staging.display()
            ));
        }
    }
    Ok(())
}

/// The same for going back: the record `installed.json` gives must restore files of `wait_for`'s install, from
/// `<updates>/previous`, with its snapshot in `<updates>/snapshot`.
fn go_back_ok(updates: &Path, wait_for: &Path, rec: &boot::Installed) -> Result<(), String> {
    job_version(&rec.from)?;
    job_version(&rec.to)?;
    let previous = updates.join("previous");
    for (install, kept, _) in &rec.items {
        if !in_install(install, wait_for) {
            return Err(format!(
                // l10n: not-ui helper log line, English in every language
                "{} is not in the folder of {}",
                install.display(),
                wait_for.display()
            ));
        }
        if !inside(kept, &previous) {
            return Err(format!(
                // l10n: not-ui helper log line, English in every language
                "{} is not in {}",
                kept.display(),
                previous.display()
            ));
        }
    }
    let snapshots = updates.join("snapshot");
    if !inside(&rec.snapshot, &snapshots) {
        return Err(format!(
            // l10n: not-ui helper log line, English in every language
            "{} is not in {}",
            rec.snapshot.display(),
            snapshots.display()
        ));
    }
    Ok(())
}

/// The updates folder a helper serves, from the folder it runs from: `<updates>/helper` → `<updates>`. `None`
/// when it runs from anywhere else (then there is no updates folder to report to, and it does nothing).
fn helper_updates_dir(own_dir: &Path) -> Option<PathBuf> {
    let name = own_dir.file_name()?.to_string_lossy();
    let ok = if cfg!(windows) {
        name.eq_ignore_ascii_case(HELPER_DIR)
    } else {
        name == HELPER_DIR
    };
    ok.then(|| own_dir.parent().map(Path::to_path_buf))
        .flatten()
        .filter(|p| !p.as_os_str().is_empty())
}

/// The updates folder of the install `exe` belongs to, resolved exactly as that install resolves its own
/// ([`myxterm_paths::Layout::resolve`]): `<exe dir>/data/config/updates` when `MyXterm.portable` is next to it,
/// otherwise the per-user folder. `None` for the Store copy (it never swaps its files, ADR-0012) and in demo mode.
fn updates_dir_for(
    os: myxterm_paths::Os,
    exe: &Path,
    var: &dyn Fn(&str) -> Option<std::ffi::OsString>,
) -> Option<PathBuf> {
    if var("MYXTERM_DEMO").is_some() {
        return None;
    }
    let l = myxterm_paths::Layout::resolve(&myxterm_paths::Probe {
        os,
        exe: Some(exe.to_path_buf()),
        var,
        package: None,
    });
    if l.is_store_build() {
        return None;
    }
    l.config_dir().map(|c| c.join("updates"))
}

/// [`updates_dir_for`] with this process's OS and environment.
fn updates_dir_of(exe: &Path) -> Option<PathBuf> {
    updates_dir_for(myxterm_paths::Os::current(), exe, &|k| std::env::var_os(k))
}

/// Ties a job to the install it serves, or says why it can't (for the log; English, never shown translated).
///
/// Why this much: the helper replaces executables. The job file is only data in a user-writable folder, so before
/// acting on it the helper proves three things agree: (1) where it runs from (`<updates>/helper`, a private folder
/// the app recreates for every job), (2) the updates folder the job names, and (3) the updates folder the install
/// being replaced (`wait_for`) resolves for itself. A job that fails any of them (one copied from another copy of
/// MyXterm, written for another portable folder, or planted next to a helper started from elsewhere) could otherwise
/// swap files of an install it was never written for. The helper's *own* data folder doesn't count: a portable
/// helper copy has no `MyXterm.portable` next to it, so it would always resolve the per-user folder (issue #435).
/// This ties the job to an install; [`install_ok`] and [`go_back_ok`] then tie what it writes to that install.
fn job_matches(
    updates: &Path,
    job: &HelperJob,
    updates_of: &dyn Fn(&Path) -> Option<PathBuf>,
) -> Result<(), String> {
    if !same_path(&job.layout, updates) {
        return Err(format!(
            // l10n: not-ui helper log line, English in every language
            "the job names the updates folder {}, not {}",
            job.layout.display(),
            updates.display()
        ));
    }
    // The app writes `data` = its config folder = the parent of its updates folder (every version since 0.1.0).
    if !updates
        .parent()
        .is_some_and(|data| same_path(&job.data, data))
    {
        return Err(format!(
            // l10n: not-ui helper log line, English in every language
            "the job's data folder {} is not the parent of {}",
            job.data.display(),
            updates.display()
        ));
    }
    match updates_of(&job.wait_for) {
        Some(theirs) if same_path(&theirs, updates) => Ok(()),
        Some(theirs) => Err(format!(
            // l10n: not-ui helper log line, English in every language
            "{} keeps its updates in {}, not {}",
            job.wait_for.display(),
            theirs.display(),
            updates.display()
        )),
        None => Err(format!(
            // l10n: not-ui helper log line, English in every language
            "{} has no updates folder (Store copy or demo mode)",
            job.wait_for.display()
        )),
    }
}

/// Appends one line to `<updates>/helper.log` (restarted past [`HELPER_LOG_MAX`]). Best effort.
fn helper_log(l: &Layout, line: &str) {
    use std::io::Write;
    let path = l.dir.join(HELPER_LOG);
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > HELPER_LOG_MAX) {
        let _ = std::fs::remove_file(&path);
    }
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        let _ = writeln!(f, "{} {} {line}", now_secs(), about::version());
    }
}

/// A helper that stopped: the line for the log and the notice the next start shows ("The update could not be
/// installed: …"), then the exit code.
fn helper_failed(l: &Layout, code: i32, reason: &str, detail: Option<&str>) -> i32 {
    helper_log(
        l,
        &format!(
            "exit {code}: {reason}{}",
            detail.map(|d| format!(" ({d})")).unwrap_or_default()
        ),
    );
    boot::set_notice(
        l,
        &Notice::SwapFailed {
            reason: reason.into(),
        },
    );
    code
}

#[cfg_attr(not(windows), allow(dead_code))] // the helper side runs on Windows only (main.rs)
/// `myxterm --apply-update <job.json>` (Windows): waits until the app has exited, runs the job, relaunches if
/// asked (also after a failed install, once the old files are back). Every failure after the helper knows its
/// updates folder leaves a notice for the next start and a line in `<updates>/helper.log`. Returns the exit code.
pub fn helper_main(job_path: &Path) -> i32 {
    if myxterm_paths::is_store_build() {
        return 2; // the Store package never replaces its own files (ADR-0012)
    }
    let Ok(own) = std::env::current_exe() else {
        return 2;
    };
    run_helper(
        &own,
        job_path,
        &updates_dir_of,
        myxterm_elevation::app_elevated(),
    )
}

/// [`helper_main`] for the helper at `own_exe`, with the install's updates folder resolved by `updates_of`.
/// `elevated`: the helper's own token is elevated (or unreadable); it then refuses (M2).
fn run_helper(
    own_exe: &Path,
    job_path: &Path,
    updates_of: &dyn Fn(&Path) -> Option<PathBuf>,
    elevated: bool,
) -> i32 {
    // Not in `<updates>/helper`: no updates folder this helper may write to, so not even a notice.
    let Some((own_dir, updates)) = own_exe
        .parent()
        .and_then(|d| helper_updates_dir(d).map(|u| (d, u)))
    else {
        return 2;
    };
    let l = Layout::new(updates.clone());
    if !same_path(job_path, &own_dir.join(JOB_FILE)) {
        return helper_failed(
            &l,
            2,
            // l10n: not-ui the reason is written into the update notice file, English in every language
            "the update job was not in the update helper's folder, so nothing was changed",
            Some(&job_path.display().to_string()),
        );
    }
    // M2: the job and the staged files are writable by unelevated code; an elevated helper acts on neither. The job
    // is this helper's own (checked above), so it is consumed: the refusal is the report.
    if elevated {
        let _ = std::fs::remove_file(job_path);
        return helper_failed(
            &l,
            2,
            ELEVATED_REASON,
            // l10n: not-ui helper log line, English in every language
            Some("the update helper was started as administrator"),
        );
    }
    let job = match std::fs::read(job_path)
        .map_err(|e| e.to_string())
        .and_then(|t| serde_json::from_slice::<HelperJob>(&t).map_err(|e| e.to_string()))
    {
        Ok(j) => j,
        Err(e) => {
            let _ = std::fs::remove_file(job_path);
            return helper_failed(
                &l,
                2,
                // l10n: not-ui the reason is written into the update notice file, English in every language
                "the update job could not be read, so nothing was changed",
                Some(&e),
            );
        }
    };
    // Consumed: a job.json still here at the next start means no helper ever got this far (early_start reports it).
    let _ = std::fs::remove_file(job_path);
    if let Err(why) = job_matches(&updates, &job, updates_of) {
        return helper_failed(
            &l,
            2,
            // l10n: not-ui the reason is written into the update notice file, English in every language
            "the update job did not match this copy of MyXterm, so nothing was changed",
            Some(&why),
        );
    }
    // The record a way back uses is read once, checked, and that copy is the one acted on.
    let rec = match &job.task {
        HelperTask::GoBack { .. } => boot::read_installed(&l),
        HelperTask::Install { .. } => None,
    };
    let contents = match (&job.task, &rec) {
        (HelperTask::Install { pairs, from, to }, _) => {
            install_ok(&updates, &job.wait_for, pairs, from, to)
        }
        (HelperTask::GoBack { .. }, Some(rec)) => go_back_ok(&updates, &job.wait_for, rec),
        (HelperTask::GoBack { .. }, None) => Ok(()),
    };
    if let Err(why) = contents {
        return helper_failed(
            &l,
            2,
            // l10n: not-ui the reason is written into the update notice file, English in every language
            "the update job asked to change files outside this copy of MyXterm, so nothing was changed",
            Some(&why),
        );
    }
    // From here the job is this install's: whatever happens, the user asked for a restart, so the copy that is in place
    // afterwards (new, or the old one) is started. That holds too when a second MyXterm of this copy stays open.
    let finish = |code: i32| -> i32 {
        if job.relaunch {
            // l10n: not-ui helper log line, English in every language
            helper_log(&l, &format!("starting {}", job.wait_for.display()));
            if let Err(e) = std::process::Command::new(&job.wait_for).spawn_alone() {
                // l10n: not-ui helper log line, English in every language
                helper_log(&l, &format!("relaunch failed: {e}"));
            }
        }
        code
    };
    if !wait_exited(&job.wait_for) {
        return finish(helper_failed(
            &l,
            3,
            // l10n: not-ui the reason is written into the update notice file, English in every language
            "MyXterm was still running a minute after it quit, so nothing was changed",
            None,
        ));
    }
    // The data folder is derived, not taken from the job: `job_matches` proved they are the same folder.
    let Some(data) = updates.parent().map(Path::to_path_buf) else {
        return 2;
    };
    let now = now_secs();
    let targets: Vec<&PathBuf> = match (&job.task, &rec) {
        (HelperTask::Install { pairs, .. }, _) => pairs.iter().map(|(t, _)| t).collect(),
        (HelperTask::GoBack { .. }, Some(rec)) => rec.items.iter().map(|(t, ..)| t).collect(),
        (HelperTask::GoBack { .. }, None) => Vec::new(),
    };
    // A remote desktop, VNC or X server program of this copy may take a moment longer to end than the app.
    if let Some(busy) = still_running(&targets, std::time::Duration::from_secs(20)) {
        // l10n: not-ui the reason is written into the update notice file, English in every language
        let why = format!("{busy} was still running, so nothing was changed");
        return finish(helper_failed(&l, 3, &why, None));
    }
    match (&job.task, rec) {
        (HelperTask::Install { pairs, from, to }, _) => {
            let pairs = install_order(pairs, &job.wait_for);
            let plan = match boot::prepare(to, &pairs) {
                Ok(p) => p,
                Err(e) => return finish(helper_failed(&l, 4, &e.to_string(), None)),
            };
            // apply() leaves its own notice when the swap fails, and puts the old files back.
            if let Err(e) = boot::apply(&l, &data, from, to, plan, now, &mut |_| false) {
                // l10n: not-ui helper log line, English in every language
                helper_log(&l, &format!("exit 5: installing {to} failed: {e}"));
                return finish(5);
            }
            // l10n: not-ui helper log line, English in every language
            helper_log(&l, &format!("installed {to} over {from}"));
            if let Some(dir) = job.wait_for.parent() {
                sweep_work_folders(dir);
            }
        }
        (HelperTask::GoBack { .. }, None) => {
            return finish(helper_failed(
                &l,
                4,
                // l10n: not-ui the reason is written into the update notice file, English in every language
                "there is no previous version to return to",
                None,
            ));
        }
        (HelperTask::GoBack { why }, Some(rec)) => {
            if let Err(e) = boot::go_back(&l, &data, &rec, *why, now) {
                return finish(helper_failed(
                    &l,
                    5,
                    // l10n: not-ui the reason is written into the update notice file, English in every language
                    &format!("returning to {} failed: {e}", rec.from),
                    None,
                ));
            }
            if *why == boot::Back::Rollback {
                mark_rolled_back(&l, &rec.to);
            }
            // l10n: not-ui helper log line, English in every language
            helper_log(&l, &format!("returned to {}", rec.from));
        }
    }
    finish(0)
}

/// The files of an install job as the helper swaps them. The program itself comes last, so an update that is stopped
/// half way is found by the old one. The portable marker is the user's: a copy that runs without it keeps its data in
/// the profile, and a marker added by the update would make it start with an empty data folder of its own.
fn install_order(pairs: &[(PathBuf, PathBuf)], exe: &Path) -> Vec<(PathBuf, PathBuf)> {
    let is = |p: &Path, name: &std::ffi::OsStr| {
        p.file_name().is_some_and(|n| {
            n.to_string_lossy().to_lowercase() == name.to_string_lossy().to_lowercase()
        })
    };
    let mut v: Vec<_> = pairs
        .iter()
        .filter(|(t, _)| !is(t, myxterm_paths::MARKER.as_ref()))
        .cloned()
        .collect();
    v.sort_by_key(|(t, _)| exe.file_name().is_some_and(|n| is(t, n)));
    v
}

/// The name of a program among `targets` that is still running after `wait`.
fn still_running(targets: &[&PathBuf], wait: std::time::Duration) -> Option<String> {
    let deadline = std::time::Instant::now() + wait;
    loop {
        let busy = targets.iter().find(|t| {
            t.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe"))
                && t.is_file()
                && !exited(t)
        })?;
        if std::time::Instant::now() > deadline {
            return Some(
                busy.file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned(),
            );
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
}

/// After an update that worked: the work folders of earlier tries (every failed update to 1.0.0 left one, BUG-288).
/// Only real folders with our name that hold nothing but `new` and `old`.
fn sweep_work_folders(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let ours = e
            .file_name()
            .to_string_lossy()
            .starts_with(".myxterm-update-")
            && e.file_type().is_ok_and(|t| t.is_dir());
        let only_ours = || {
            std::fs::read_dir(e.path()).is_ok_and(|mut inside| {
                inside.all(|x| x.is_ok_and(|x| x.file_name() == "new" || x.file_name() == "old"))
            })
        };
        if ours && only_ours() {
            let _ = myxterm_update::swap::remove_tree(&e.path());
        }
    }
}

/// At start: a helper job file that no helper consumed (the helper never started, or an older helper refused it
/// without a word, issue #435) becomes the usual "could not be installed" notice, unless something was recorded.
/// Only once it is [`STALE_JOB_SECS`] old and the helper isn't running: another MyXterm started while a helper is
/// still starting (a fresh copy under a virus scan can take seconds) must not take its job away.
fn report_stale_job(l: &Layout) {
    let job = l.dir.join(HELPER_DIR).join(JOB_FILE);
    let Ok(meta) = std::fs::metadata(&job) else {
        return;
    };
    let old = meta
        .modified()
        .ok()
        .and_then(|m| std::time::SystemTime::now().duration_since(m).ok())
        .is_some_and(|age| age.as_secs() >= STALE_JOB_SECS);
    let helper = l.dir.join(HELPER_DIR).join(HELPER_EXE);
    let helper_running = helper.is_file() && !exited(&helper);
    if !meta.is_file() || !old || helper_running {
        return;
    }
    if !l.notice().is_file() {
        boot::set_notice(
            l,
            &Notice::SwapFailed {
                // l10n: not-ui the reason is written into the update notice file, English in every language
                reason: "the update helper did not run, so nothing was changed".into(),
            },
        );
    }
    let _ = std::fs::remove_file(&job);
}

#[cfg_attr(not(windows), allow(dead_code))] // the helper side runs on Windows only (main.rs)
/// `myxterm --install-msi <msi> <sha256> <size> <exe>` (Windows): waits until the app has exited, opens the MSI
/// with writes and deletes locked out, checks size and SHA-256 through that handle, runs
/// `%SystemRoot%\System32\msiexec.exe /i` and keeps the handle until it finishes.
pub fn msi_helper_main(args: &[std::ffi::OsString]) -> i32 {
    if myxterm_paths::is_store_build() {
        return 2; // the Store package never runs an installer (ADR-0012)
    }
    let Ok(own) = std::env::current_exe() else {
        return 2;
    };
    run_msi_helper(
        &own,
        args,
        &updates_dir_of,
        myxterm_elevation::app_elevated(),
    )
}

/// [`msi_helper_main`] for the helper at `own_exe`. The same folder rule as [`run_helper`]: the helper runs from
/// `<updates>/helper`, and that updates folder is the one the installed `exe` resolves for itself; the MSI must be
/// in its `staging` folder. Started elevated, it refuses (M2): only `msiexec` may elevate, through Windows' own
/// prompt.
fn run_msi_helper(
    own_exe: &Path,
    args: &[std::ffi::OsString],
    updates_of: &dyn Fn(&Path) -> Option<PathBuf>,
    elevated: bool,
) -> i32 {
    let (Some(msi), Some(sha), Some(size), Some(exe)) =
        (args.first(), args.get(1), args.get(2), args.get(3))
    else {
        return 2;
    };
    let (Some(sha), Some(size)) = (
        sha.to_str().and_then(myxterm_update::metadata::hex32),
        size.to_str().and_then(|s| s.parse::<u64>().ok()),
    ) else {
        return 2;
    };
    let Some(updates) = own_exe.parent().and_then(helper_updates_dir) else {
        return 2;
    };
    let l = Layout::new(updates.clone());
    if elevated {
        return helper_failed(
            &l,
            2,
            ELEVATED_REASON,
            // l10n: not-ui helper log line, English in every language
            Some("the installer helper was started as administrator"),
        );
    }
    let exe = Path::new(exe);
    if !updates_of(exe).is_some_and(|theirs| same_path(&theirs, &updates)) {
        return helper_failed(
            &l,
            2,
            // l10n: not-ui the reason is written into the update notice file, English in every language
            "the installer helper does not belong to this copy of MyXterm, so nothing was changed",
            Some(&exe.display().to_string()),
        );
    }
    let msi = Path::new(msi);
    let inside = std::fs::canonicalize(msi)
        .ok()
        .zip(std::fs::canonicalize(updates.join("staging")).ok())
        .is_some_and(|(m, s)| m.starts_with(s));
    if !inside {
        return helper_failed(
            &l,
            2,
            // l10n: not-ui the reason is written into the update notice file, English in every language
            "the installer was not in this copy's update folder, so nothing was changed",
            Some(&msi.display().to_string()),
        );
    }
    if !wait_exited(exe) {
        return helper_failed(
            &l,
            3,
            // l10n: not-ui the reason is written into the update notice file, English in every language
            "MyXterm was still running a minute after it quit",
            None,
        );
    }
    match run_msi(msi, size, &sha) {
        Ok(code) => msi_outcome(&l, code),
        Err(e) => helper_failed(&l, 4, &e, None),
    }
}

/// msiexec's exit code: logged, and a failure the user didn't choose becomes the usual notice. 0, 3010 (restart
/// needed) and 1641 (restart started) are success; 1602 is the user cancelling Windows' own prompt.
fn msi_outcome(l: &Layout, code: i32) -> i32 {
    // l10n: not-ui helper log line, English in every language
    helper_log(l, &format!("msiexec exited with {code}"));
    if !matches!(code, 0 | 1602 | 1641 | 3010) {
        boot::set_notice(
            l,
            &Notice::SwapFailed {
                // l10n: not-ui the reason is written into the update notice file, English in every language
                reason: format!("Windows Installer stopped with error {code}"),
            },
        );
    }
    code
}

#[cfg(windows)]
fn run_msi(msi: &Path, size: u64, sha: &[u8; 32]) -> Result<i32, String> {
    let mut held = open_read_locked(msi).map_err(|e| e.to_string())?;
    myxterm_update::download::verify_open(&mut held, size, sha).map_err(|e| e.to_string())?;
    use myxterm_spawn_lock::RunElsewhere as _;
    let msiexec = crate::platform::system32()
        .map(|s| s.join("msiexec.exe"))
        // l10n: not-ui the helper's error becomes the update notice file's reason
        .ok_or("no System32 folder")?;
    let status = std::process::Command::new(msiexec)
        .arg("/i")
        .arg(msi)
        .status_elsewhere()
        .map_err(|e| e.to_string())?;
    drop(held);
    Ok(status.code().unwrap_or(1))
}

#[cfg_attr(not(windows), allow(dead_code))] // the helper side runs on Windows only (main.rs)
#[cfg(not(windows))]
fn run_msi(_msi: &Path, _size: u64, _sha: &[u8; 32]) -> Result<i32, String> {
    // l10n: not-ui the helper's error becomes the update notice file's reason
    Err("MSI installs are for Windows".into())
}

/// After a rollback: the version is "failed to start here" and its offer goes.
fn mark_rolled_back(l: &Layout, version: &str) {
    let mut st = state::load(&l.state());
    st.decisions.mark_failed(version);
    st.offer = None;
    let _ = state::save(&l.state(), &st);
}

/// No process runs from the file `exe` any more (BUG-289: the file alone doesn't tell).
#[cfg_attr(not(windows), allow(dead_code))] // the helper side runs on Windows only (main.rs)
fn exited(exe: &Path) -> bool {
    !myxterm_elevation::running::is_running(exe)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// UPD-002 §3: with live sessions, pressing Enter any number of times, from any focus, never restarts.
    /// BUG-064: a running tunnel or transfer alone sends "Restart now" to the sheet, where Enter never restarts.
    #[test]
    fn restart_with_tunnels_or_transfers_running_asks_first() {
        use crate::close_sheet::Sharing;
        let idle = Sharing::default();
        assert!(
            !restart_asks(0, false, &idle),
            "nothing running: restart at once"
        );
        assert!(restart_asks(1, false, &idle));
        assert!(restart_asks(0, true, &idle));
        for work in [
            Sharing {
                tunnels: 1,
                ..Sharing::default()
            },
            Sharing {
                transfers: 1,
                ..Sharing::default()
            },
            Sharing {
                operations: 1,
                ..Sharing::default()
            },
            Sharing {
                agents_waiting: 1,
                ..Sharing::default()
            },
            Sharing {
                agents_running: 1,
                ..Sharing::default()
            },
        ] {
            assert!(restart_asks(0, false, &work), "{work:?}");
        }
        // On that sheet Enter never restarts (repeat_enter_on_the_restart_sheet_never_restarts covers every focus).
        assert_eq!(
            sheet_key("enter", SheetButton::RestartNow, true),
            SheetAction::InstallOnQuit
        );
    }

    #[test]
    fn repeat_enter_on_the_restart_sheet_never_restarts() {
        for start in [
            SheetButton::InstallOnQuit,
            SheetButton::RestartNow,
            SheetButton::Cancel,
        ] {
            let mut focus = start;
            for i in 0..200 {
                // Interleave Tab presses so every focus position sees Enter.
                let key = if i % 3 == 2 { "tab" } else { "enter" };
                match sheet_key(key, focus, true) {
                    SheetAction::RestartNow => panic!("restart from {start:?} at step {i}"),
                    SheetAction::Focus(f) => focus = f,
                    SheetAction::InstallOnQuit | SheetAction::Cancel | SheetAction::Nothing => {}
                }
            }
        }
        assert_eq!(
            sheet_key("enter", SheetButton::RestartNow, true),
            SheetAction::InstallOnQuit
        );
    }

    /// TAB_LOOK_R1 M7: on the sheet of a changed setting Enter and Esc are both "Later", from every focus and however
    /// often; only Tab and then Space restarts, and unsaved work takes that away.
    #[test]
    fn enter_and_escape_on_the_settings_restart_sheet_mean_later() {
        for start in [SheetButton::Cancel, SheetButton::RestartNow] {
            for key in ["enter", "escape"] {
                for enabled in [true, false] {
                    assert_eq!(
                        settings_sheet_key(key, start, enabled),
                        SheetAction::Cancel,
                        "{key} from {start:?}"
                    );
                }
            }
        }
        assert_eq!(
            settings_sheet_key("tab", SheetButton::Cancel, true),
            SheetAction::Focus(SheetButton::RestartNow)
        );
        assert_eq!(
            settings_sheet_key("space", SheetButton::RestartNow, true),
            SheetAction::RestartNow
        );
        assert_eq!(
            settings_sheet_key("space", SheetButton::Cancel, true),
            SheetAction::Cancel
        );
        assert_eq!(
            settings_sheet_key("tab", SheetButton::Cancel, false),
            SheetAction::Focus(SheetButton::Cancel)
        );
        assert_eq!(
            settings_sheet_key("space", SheetButton::RestartNow, false),
            SheetAction::Nothing
        );
    }

    #[test]
    fn restart_needs_tab_then_space_and_is_disabled_by_unsaved_work() {
        let f = match sheet_key("tab", SheetButton::InstallOnQuit, true) {
            SheetAction::Focus(f) => f,
            other => panic!("{other:?}"),
        };
        assert_eq!(f, SheetButton::RestartNow);
        assert_eq!(
            sheet_key("space", f, true),
            SheetAction::RestartNow,
            "floor 2: Tab, Space"
        );
        assert_eq!(sheet_key("escape", f, true), SheetAction::Cancel);
        // Unsaved editor: the restart button is skipped by Tab and Space on it does nothing.
        assert_eq!(
            sheet_key("tab", SheetButton::InstallOnQuit, false),
            SheetAction::Focus(SheetButton::Cancel)
        );
        assert_eq!(
            sheet_key("space", SheetButton::RestartNow, false),
            SheetAction::Nothing
        );
    }

    #[test]
    fn every_restart_sheet_button_is_opaque_so_the_focus_ring_cannot_wash_it_out() {
        use crate::workspace::ButtonKind;
        // Install-on-quit = Primary, restart = Danger (opaque), Cancel = this.
        assert!(crate::workspace::update_view_sheet_cancel() != ButtonKind::Ghost);
    }

    #[test]
    fn indicator_wording_follows_the_spec() {
        assert_eq!(
            Indicator::Available("1.3.0".into()).text(),
            "1.3.0 available"
        );
        assert_eq!(
            Indicator::Ready("1.3.0".into()).text(),
            "1.3.0 installs when you quit"
        );
        assert!(Indicator::Security("1.3.1".into()).warning());
        assert_eq!(
            Indicator::Security("1.3.1".into()).accessible(),
            "Security update 1.3.1 available, high severity"
        );
        assert!(!Indicator::Downloading(42).warning());
        assert_eq!(Indicator::Downloading(42).text(), "Update · 42%");
    }

    /// Owner report (2026-12-12): the release notes (up to 80 lines) came before the actions, so "Download and install
    /// when I quit" was below the fold. The actions now follow the title; the notes come after, 12 lines at first.
    #[test]
    fn the_offer_actions_come_before_the_notes_and_long_notes_are_folded() {
        let at = |rows: &[OfferRow], f: fn(&OfferRow) -> bool| rows.iter().position(f);
        for security in [false, true] {
            for failed in [false, true] {
                for (lines, url) in [(0, false), (5, true), (80, true), (200, false)] {
                    let rows = offer_rows(security, failed, lines, url, false);
                    assert_eq!(rows[0], OfferRow::Title);
                    let actions = at(&rows, |r| *r == OfferRow::Actions).expect("always actions");
                    if let Some(notes) = at(&rows, |r| matches!(r, OfferRow::Notes { .. })) {
                        assert!(actions < notes, "actions above the notes: {rows:?}");
                    }
                    if let Some(u) = at(&rows, |r| *r == OfferRow::NotesUrl) {
                        assert!(actions < u, "{rows:?}");
                    }
                    if failed {
                        assert!(at(&rows, |r| *r == OfferRow::FailedHere).expect("f") < actions);
                    }
                }
            }
        }
        // Folding.
        let notes = |rows: Vec<OfferRow>| {
            rows.into_iter()
                .find(|r| matches!(r, OfferRow::Notes { .. }))
        };
        assert_eq!(
            notes(offer_rows(false, false, 5, false, false)),
            Some(OfferRow::Notes {
                shown: 5,
                total: 5,
                toggle: false
            })
        );
        assert_eq!(
            notes(offer_rows(false, false, NOTES_PREVIEW, false, false)),
            Some(OfferRow::Notes {
                shown: NOTES_PREVIEW,
                total: NOTES_PREVIEW,
                toggle: false
            })
        );
        assert_eq!(
            notes(offer_rows(false, false, 40, true, false)),
            Some(OfferRow::Notes {
                shown: NOTES_PREVIEW,
                total: 40,
                toggle: true
            })
        );
        assert_eq!(
            notes(offer_rows(false, false, 40, true, true)),
            Some(OfferRow::Notes {
                shown: 40,
                total: 40,
                toggle: true
            })
        );
        assert_eq!(
            notes(offer_rows(false, false, 500, true, true)),
            Some(OfferRow::Notes {
                shown: NOTES_MAX,
                total: NOTES_MAX,
                toggle: true
            }),
            "never more than 80 lines; the web link has the rest"
        );
        assert_eq!(notes(offer_rows(false, false, 0, true, true)), None);
    }

    fn offer(v: &str, severity: myxterm_update::metadata::Severity) -> Offer {
        Offer {
            version: version::parse(v).expect(v),
            severity,
            installed_unsafe: false,
        }
    }

    #[test]
    fn the_update_toast_says_downloading_only_while_a_download_runs() {
        use myxterm_update::metadata::Severity;
        let o = offer("0.1.2", Severity::None);
        let t = update_toast(&o, &Method::SelfReplace, false, false, false);
        assert_eq!(t.text, format!("{} 0.1.2 is available.", about::NAME));
        assert_eq!(t.version, "0.1.2");
        assert!(!t.sticky, "an ordinary release goes away by itself");
        // Auto-download on and a download running: say so.
        for m in [Method::SelfReplace, Method::MsiAfterQuit] {
            let t = update_toast(&o, &m, true, false, true);
            assert!(
                t.text.contains("downloading, installs when you quit"),
                "{m:?}"
            );
        }
        // Fable M2: auto-download on but nothing started (policy, kind, no staging folder): no such claim.
        let t = update_toast(&o, &Method::SelfReplace, true, false, false);
        assert!(!t.text.contains("downloading"), "{}", t.text);
        // Failed here: the automatic download never starts for it.
        assert!(
            !update_toast(&o, &Method::SelfReplace, true, true, true)
                .text
                .contains("downloading")
        );
        // Package managers, the Store, Flatpak, blocked copies never download.
        for m in [
            Method::NotifyOnly {
                how: "sudo apt install ./x.deb".into(),
            },
            Method::Managed(target::STORE_UPDATES),
            Method::Managed("Updates are delivered by Flatpak."),
            Method::Blocked("Move MyXterm to Applications"),
        ] {
            assert!(
                !update_toast(&o, &m, true, false, true)
                    .text
                    .contains("downloading"),
                "{m:?}"
            );
        }
        // Security releases say so and stay until closed (Fable F1).
        let sec = update_toast(
            &offer("0.1.3", Severity::Critical),
            &Method::SelfReplace,
            false,
            false,
            false,
        );
        assert!(sec.text.starts_with("Security update:") && sec.sticky);
        let below_safe = Offer {
            installed_unsafe: true,
            ..offer("0.1.4", Severity::Low)
        };
        assert!(update_toast(&below_safe, &Method::SelfReplace, false, false, false).sticky);
    }

    #[test]
    fn helper_jobs_round_trip_and_foreign_job_files_are_refused() {
        for task in [
            HelperTask::Install {
                pairs: vec![("D:/MyXterm/myxterm.exe".into(), "D:/s/myxterm.exe".into())],
                from: "1.2.4".into(),
                to: "1.3.0".into(),
            },
            HelperTask::GoBack {
                why: boot::Back::Rollback,
            },
        ] {
            let job = HelperJob {
                layout: "C:/Users/me/AppData/Roaming/MyXterm/updates".into(),
                data: "C:/Users/me/AppData/Roaming/MyXterm".into(),
                task,
                wait_for: "D:/MyXterm/myxterm.exe".into(),
                relaunch: false,
            };
            let back: HelperJob =
                serde_json::from_str(&serde_json::to_string(&job).expect("ser")).expect("de");
            assert_eq!(back, job);
        }
        // Minor 9: only <updates>/helper/job.json is a job; anything else exits before reading it.
        let d = std::env::temp_dir().join(format!("myxterm-job-test-{}", std::process::id()));
        std::fs::create_dir_all(&d).expect("d");
        let elsewhere = d.join("job.json");
        std::fs::write(&elsewhere, "{}").expect("w");
        assert_eq!(helper_main(&elsewhere), 2);
        let _ = std::fs::remove_dir_all(&d);
        assert_eq!(helper_main(Path::new("/nonexistent/job.json")), 2);
        assert_eq!(msi_helper_main(&[]), 2);
    }

    /// A fake Windows machine in a temp folder (issue #435): a portable copy (`MyXterm.portable` next to
    /// `myxterm.exe`, data in `data/`), an installed copy whose updates live in `%APPDATA%\MyXterm\updates`, and
    /// each one's helper folder with a helper executable in it.
    struct Machine {
        root: PathBuf,
        appdata: PathBuf,
        portable_exe: PathBuf,
        installed_exe: PathBuf,
    }

    impl Machine {
        fn new(name: &str) -> Machine {
            let root = std::env::temp_dir().join(format!(
                "myxterm-helper-{name}-{}-{}",
                std::process::id(),
                now_secs()
            ));
            let _ = std::fs::remove_dir_all(&root);
            let portable = root.join("USB").join("MyXterm");
            let program = root.join("Program Files").join("MyXterm");
            let appdata = root.join("AppData").join("Roaming");
            for d in [&portable, &program, &appdata] {
                std::fs::create_dir_all(d).expect("dir");
            }
            std::fs::write(portable.join("myxterm.exe"), "old").expect("exe");
            std::fs::write(portable.join(myxterm_paths::MARKER), "").expect("marker");
            std::fs::write(program.join("myxterm.exe"), "old").expect("exe");
            let m = Machine {
                portable_exe: portable.join("myxterm.exe"),
                installed_exe: program.join("myxterm.exe"),
                appdata,
                root,
            };
            for u in [m.portable_updates(), m.installed_updates()] {
                std::fs::create_dir_all(u.join(HELPER_DIR)).expect("helper dir");
                std::fs::write(u.join(HELPER_DIR).join("myxterm-update-helper.exe"), "new")
                    .expect("helper");
            }
            m
        }
        fn portable_updates(&self) -> PathBuf {
            self.portable_exe
                .parent()
                .expect("p")
                .join("data")
                .join("config")
                .join("updates")
        }
        fn installed_updates(&self) -> PathBuf {
            self.appdata.join("MyXterm").join("updates")
        }
        /// What the helper started from `exe` would resolve: Windows rules and this machine's environment.
        fn updates_of(&self, exe: &Path) -> Option<PathBuf> {
            let appdata = self.appdata.clone().into_os_string();
            let local = self.root.join("AppData").join("Local").into_os_string();
            let home = self.root.join("Users").join("me").into_os_string();
            let var = move |k: &str| match k {
                "APPDATA" => Some(appdata.clone()),
                "LOCALAPPDATA" => Some(local.clone()),
                "USERPROFILE" => Some(home.clone()),
                _ => None,
            };
            updates_dir_for(myxterm_paths::Os::Windows, exe, &var)
        }
        fn helper(updates: &Path) -> PathBuf {
            updates.join(HELPER_DIR).join("myxterm-update-helper.exe")
        }
        /// The job the app at `exe` writes (`spawn_helper`) for an install of `to`, its new exe staged.
        fn install_job(&self, exe: &Path, updates: &Path, to: &str) -> HelperJob {
            let staged = updates.join("staging").join(to).join("x");
            std::fs::create_dir_all(&staged).expect("staging");
            std::fs::write(staged.join("myxterm.exe"), "new").expect("staged");
            HelperJob {
                layout: updates.to_path_buf(),
                data: updates.parent().expect("data").to_path_buf(),
                task: HelperTask::Install {
                    pairs: vec![(exe.to_path_buf(), staged.join("myxterm.exe"))],
                    from: "0.1.5".into(),
                    to: to.into(),
                },
                wait_for: exe.to_path_buf(),
                relaunch: false,
            }
        }
        fn write_job(updates: &Path, job: &HelperJob) -> PathBuf {
            let path = updates.join(HELPER_DIR).join(JOB_FILE);
            std::fs::write(&path, serde_json::to_vec_pretty(job).expect("ser")).expect("job");
            path
        }
        fn run(&self, updates: &Path, job_path: &Path) -> i32 {
            run_helper(
                &Machine::helper(updates),
                job_path,
                &|e| self.updates_of(e),
                false,
            )
        }
    }

    impl Drop for Machine {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    fn swap_failed(updates: &Path) -> bool {
        matches!(
            boot::take_notice(&Layout::new(updates)),
            Some(Notice::SwapFailed { .. })
        )
    }

    fn log_of(updates: &Path) -> String {
        std::fs::read_to_string(updates.join(HELPER_LOG)).unwrap_or_default()
    }

    /// Makes `path` look `secs` old.
    fn age(path: &Path, secs: u64) {
        let f = std::fs::File::options()
            .write(true)
            .open(path)
            .expect("open");
        f.set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(secs))
            .expect("mtime");
    }

    #[test]
    #[cfg_attr(feature = "mac-app-store", ignore = "that edition has no updater")]
    fn a_portable_copy_resolves_its_own_updates_folder_and_an_installed_one_the_profile() {
        let m = Machine::new("resolve");
        let p = m.updates_of(&m.portable_exe).expect("portable");
        assert!(same_path(&p, &m.portable_updates()), "{}", p.display());
        let i = m.updates_of(&m.installed_exe).expect("installed");
        assert_eq!(i, m.installed_updates());
        // The helper's own folder has no marker next to it: resolving from the helper itself (the bug in #435)
        // gives the profile folder, never the portable one.
        let own = m
            .updates_of(&Machine::helper(&m.portable_updates()))
            .expect("own");
        assert_eq!(own, m.installed_updates());
        assert_eq!(
            helper_updates_dir(&m.portable_updates().join(HELPER_DIR)),
            Some(m.portable_updates())
        );
        assert_eq!(helper_updates_dir(&m.portable_updates()), None);
    }

    #[test]
    #[cfg_attr(feature = "mac-app-store", ignore = "that edition has no updater")]
    fn a_portable_update_is_installed_by_its_helper() {
        let m = Machine::new("portable");
        let u = m.portable_updates();
        let job = m.install_job(&m.portable_exe, &u, "0.1.6");
        assert_eq!(job_matches(&u, &job, &|e| m.updates_of(e)), Ok(()));
        let path = Machine::write_job(&u, &job);
        assert_eq!(m.run(&u, &path), 0, "log: {}", log_of(&u));
        assert_eq!(
            std::fs::read_to_string(&m.portable_exe).expect("exe"),
            "new"
        );
        assert!(!path.exists(), "the job is consumed");
        assert!(log_of(&u).contains("installed 0.1.6 over 0.1.5"));
        assert!(
            boot::read_pending(&Layout::new(&u)).is_some(),
            "on probation"
        );
        assert!(!swap_failed(&u));
    }

    /// BUG-306: "Restart now" asks macOS for a new copy there. With `open`, which that edition may not start, MyXterm ended
    /// and didn't come back. A copy that can't start leaves nothing the next start would wait for.
    #[cfg(all(target_os = "macos", feature = "mac-app-store"))]
    #[test]
    fn a_restart_of_the_store_edition_starts_no_program() {
        let dir = tempfile::tempdir().expect("tmp");
        let exe = dir.path().join("Gone.app/Contents/MacOS/MyXterm");
        let e = next_copy_of(&std::env::current_exe().expect("exe"), dir.path());
        assert_eq!(e, Err("not started from an app".into()));
        let e = next_copy_of(&exe, dir.path()).expect_err("there is no such app");
        assert!(!e.contains("App Store edition"), "{e}");
        assert_eq!(std::fs::read_dir(dir.path()).expect("dir").count(), 0);
    }

    /// The whole package through the helper, over a portable copy and over a zip copy that runs without the marker:
    /// that one must not become portable (its sessions would seem to be gone), and nothing of an earlier failed try
    /// stays behind.
    #[cfg_attr(feature = "mac-app-store", ignore = "that edition has no updater")]
    #[test]
    fn an_update_never_adds_or_changes_the_portable_marker() {
        for portable in [true, false] {
            let m = Machine::new(if portable { "marker" } else { "nomarker" });
            let (exe, u) = if portable {
                (&m.portable_exe, m.portable_updates())
            } else {
                (&m.installed_exe, m.installed_updates())
            };
            let app = exe.parent().expect("p").to_path_buf();
            if portable {
                std::fs::write(app.join(myxterm_paths::MARKER), "mine").expect("w");
            }
            std::fs::write(app.join("LICENSE"), "old").expect("w");
            let left = app.join(".myxterm-update-1.0.0");
            std::fs::create_dir_all(left.join("new")).expect("d");
            std::fs::write(left.join("new/X-SERVER-NOTICES.txt"), "x").expect("w");
            let other = app.join(".myxterm-update-notes");
            std::fs::create_dir_all(&other).expect("d");
            std::fs::write(other.join("mine.txt"), "x").expect("w");
            let mut job = m.install_job(exe, &u, "1.0.1");
            if let HelperTask::Install { pairs, .. } = &mut job.task {
                for n in ["LICENSE", myxterm_paths::MARKER, "myxterm-rdp-engine.exe"] {
                    let staged = u.join("staging/1.0.1/x").join(n);
                    std::fs::write(&staged, "new").expect("w");
                    pairs.push((app.join(n), staged));
                }
            }
            let path = Machine::write_job(&u, &job);
            assert_eq!(m.run(&u, &path), 0, "log: {}", log_of(&u));
            for n in ["LICENSE", "myxterm-rdp-engine.exe", "myxterm.exe"] {
                assert_eq!(std::fs::read_to_string(app.join(n)).expect(n), "new");
            }
            let marker = std::fs::read_to_string(app.join(myxterm_paths::MARKER)).ok();
            assert_eq!(marker.as_deref(), portable.then_some("mine"));
            assert!(same_path(&m.updates_of(exe).expect("updates"), &u));
            assert!(!left.exists(), "an earlier try is tidied up");
            assert!(other.join("mine.txt").exists(), "not ours, not touched");
            let rec = boot::read_installed(&Layout::new(&u)).expect("record");
            assert_eq!(rec.items.last().map(|i| &i.0), Some(exe), "program last");
        }
    }

    #[test]
    fn an_installed_update_is_installed_by_its_helper() {
        let m = Machine::new("installed");
        let u = m.installed_updates();
        let job = m.install_job(&m.installed_exe, &u, "0.1.6");
        assert_eq!(job_matches(&u, &job, &|e| m.updates_of(e)), Ok(()));
        let path = Machine::write_job(&u, &job);
        assert_eq!(m.run(&u, &path), 0, "log: {}", log_of(&u));
        assert_eq!(
            std::fs::read_to_string(&m.installed_exe).expect("exe"),
            "new"
        );
    }

    #[test]
    fn a_helper_refuses_a_job_it_cannot_tie_to_the_install_it_serves() {
        let m = Machine::new("refuse");
        let pu = m.portable_updates();
        let iu = m.installed_updates();
        let unchanged = |m: &Machine| {
            std::fs::read_to_string(&m.portable_exe).expect("p") == "old"
                && std::fs::read_to_string(&m.installed_exe).expect("i") == "old"
        };

        // The job file is not the one next to the helper: refused before it is read, and reported.
        let job = m.install_job(&m.portable_exe, &pu, "0.1.6");
        let beside = pu.join(JOB_FILE);
        std::fs::write(&beside, serde_json::to_vec(&job).expect("ser")).expect("w");
        assert_eq!(m.run(&pu, &beside), 2);
        assert!(
            beside.exists(),
            "a file the helper doesn't own is left alone"
        );
        assert!(swap_failed(&pu) && log_of(&pu).contains("exit 2"));
        // The portable helper given the installed copy's job file.
        let other = Machine::write_job(&iu, &m.install_job(&m.installed_exe, &iu, "0.1.6"));
        assert_eq!(m.run(&pu, &other), 2);
        assert!(other.exists() && swap_failed(&pu));

        // The helper doesn't run from a folder named `helper`: no updates folder to report to, nothing written.
        let stray = m.root.join("Downloads");
        std::fs::create_dir_all(&stray).expect("d");
        let stray_job = stray.join(JOB_FILE);
        std::fs::write(&stray_job, serde_json::to_vec(&job).expect("ser")).expect("w");
        assert_eq!(
            run_helper(
                &stray.join("myxterm-update-helper.exe"),
                &stray_job,
                &|e| m.updates_of(e),
                false
            ),
            2
        );
        assert!(!m.root.join("notice.json").exists() && !stray.join("notice.json").exists());

        // The job names another updates folder.
        let mut wrong = m.install_job(&m.portable_exe, &pu, "0.1.6");
        wrong.layout = iu.clone();
        assert!(job_matches(&pu, &wrong, &|e| m.updates_of(e)).is_err());
        let path = Machine::write_job(&pu, &wrong);
        assert_eq!(m.run(&pu, &path), 2);
        assert!(!path.exists(), "a refused job is consumed and reported");
        assert!(swap_failed(&pu) && log_of(&pu).contains("names the updates folder"));

        // The job's data folder is not the one its updates folder is in.
        let mut wrong = m.install_job(&m.portable_exe, &pu, "0.1.6");
        wrong.data = m.appdata.join("MyXterm");
        std::fs::create_dir_all(&wrong.data).expect("d");
        assert!(job_matches(&pu, &wrong, &|e| m.updates_of(e)).is_err());

        // The executable to replace keeps its updates elsewhere: the portable folder's job may not replace the
        // installed copy, and the installed copy's helper may not replace the portable one.
        let mut wrong = m.install_job(&m.portable_exe, &pu, "0.1.6");
        wrong.wait_for = m.installed_exe.clone();
        let path = Machine::write_job(&pu, &wrong);
        assert_eq!(m.run(&pu, &path), 2);
        assert!(log_of(&pu).contains("keeps its updates in"));
        let mut wrong = m.install_job(&m.installed_exe, &iu, "0.1.6");
        wrong.wait_for = m.portable_exe.clone();
        let path = Machine::write_job(&iu, &wrong);
        assert_eq!(m.run(&iu, &path), 2);
        assert!(swap_failed(&iu));
        // An unreadable job is reported too.
        std::fs::write(pu.join(HELPER_DIR).join(JOB_FILE), "{").expect("w");
        assert_eq!(m.run(&pu, &pu.join(HELPER_DIR).join(JOB_FILE)), 2);
        assert!(swap_failed(&pu));

        assert!(unchanged(&m), "nothing was swapped");
    }

    /// M2: a helper started as administrator acts on nothing, even on a job that is this install's own: the job is
    /// consumed, the refusal is reported (notice + log) and nothing is relaunched.
    #[test]
    #[cfg_attr(feature = "mac-app-store", ignore = "that edition has no updater")]
    fn a_helper_started_as_administrator_refuses_every_job() {
        let m = Machine::new("elevated");
        for (exe, u) in [
            (&m.portable_exe, m.portable_updates()),
            (&m.installed_exe, m.installed_updates()),
        ] {
            let mut job = m.install_job(exe, &u, "0.1.6");
            job.relaunch = true;
            assert_eq!(job_matches(&u, &job, &|e| m.updates_of(e)), Ok(()));
            let path = Machine::write_job(&u, &job);
            assert_eq!(
                run_helper(&Machine::helper(&u), &path, &|e| m.updates_of(e), true),
                2
            );
            assert_eq!(std::fs::read_to_string(exe).expect("exe"), "old");
            assert!(!path.exists(), "the job is consumed");
            let log = log_of(&u);
            assert!(log.contains("exit 2") && log.contains("started as administrator"));
            assert!(!log.contains("starting "), "nothing is relaunched: {log}");
            assert!(matches!(
                boot::take_notice(&Layout::new(&u)),
                Some(Notice::SwapFailed { reason }) if reason == ELEVATED_REASON
            ));
            assert!(boot::read_pending(&Layout::new(&u)).is_none());
        }
        // A way back is refused the same way.
        let u = m.portable_updates();
        let mut job = m.install_job(&m.portable_exe, &u, "0.1.6");
        job.task = HelperTask::GoBack {
            why: boot::Back::Revert,
        };
        let path = Machine::write_job(&u, &job);
        assert_eq!(
            run_helper(&Machine::helper(&u), &path, &|e| m.updates_of(e), true),
            2
        );
        assert!(swap_failed(&u));
    }

    #[test]
    #[cfg_attr(feature = "mac-app-store", ignore = "that edition has no updater")]
    fn a_check_with_a_stop_ends_running_x_servers() {
        crate::workspace::hosts_ui_tests::in_profile("updates::tests::x_server_stop_child");
    }

    /// Gate R2, M6: "up to date" with a stop in the signed file. The running server ends with a line, the record is
    /// written, and the stop also holds when the record can't be written.
    #[test]
    #[cfg(feature = "update-checker")]
    #[ignore = "changes process-wide state, started by a_check_with_a_stop_ends_running_x_servers"]
    fn x_server_stop_child() {
        use myxterm_x_server::{Launch, Launched, Launcher, Mark, Mode, Own, Pane, SERVER_BUILD};
        use std::sync::{Arc, Mutex};
        struct NoServer;
        impl Launcher for NoServer {
            fn launch(&self, _: &Launch) -> Result<Launched, String> {
                Err("not in this test".into())
            }
        }
        let own = |said: &Arc<Mutex<Vec<String>>>| {
            let to = said.clone();
            Own::new(
                Mode::Limited,
                Mark::new("web01", false),
                zeroize::Zeroizing::new([9; 16]),
                Arc::new(NoServer),
                Pane {
                    ask: None,
                    say: Box::new(move |t| to.lock().unwrap().push(t)),
                },
            )
        };
        let m = Machine::new("x-server-stop");
        let u = m.root.join("data").join("updates");
        std::fs::create_dir_all(&u).expect("updates");
        let l = Layout::new(&u);
        let mut upd = Updater {
            unavailable: None,
            anchors: None,
            strip: false,
            preset: false,
            notes_expanded: false,
            phase: Phase::Idle,
            notice: None,
            #[cfg(feature = "update-checker")]
            found: None,
            #[cfg(feature = "update-checker")]
            ctx: None,
            prepared: None,
            restart_after: false,
            revert_on_quit: false,
            elevated: false,
            manual: false,
            cancel: Default::default(),
            state: State::default(),
            layout: Some(Layout::new(&u)),
            kind: InstallKind::WindowsPortable {
                dir: m.root.clone(),
            },
            policy: Policy::default(),
            policy_load: Loaded::None,
        };
        let answer = |stop| myxterm_update::check::Outcome::UpToDate {
            latest: "0.1.0".parse().expect("version"),
            installed: "0.1.0".parse().expect("version"),
            source: "a test".into(),
            key_state: None,
            x_server_stop: stop,
            date: 1,
        };
        let said: Arc<Mutex<Vec<String>>> = Arc::default();
        let _running = own(&said);
        assert!(upd.checks_by_itself(), "the editor has nothing to say");
        for off in ["off", "manual"] {
            upd.policy.checks = Some(off.into());
            upd.state.frequency = match off {
                "manual" => Frequency::OnlyWhenAsked,
                _ => Default::default(),
            };
            assert!(!upd.checks_by_itself(), "{off}");
        }
        (upd.policy, upd.state.frequency) = Default::default();
        upd.state.consent = Consent::Off;
        assert!(!upd.checks_by_itself(), "switched off by the person");
        upd.state.consent = Consent::On;
        upd.finish(answer(None));
        upd.finish(answer(Some(SERVER_BUILD - 1)));
        assert!(said.lock().unwrap().is_empty());
        // The place of the record is taken by a folder: it can't be written.
        let _ = std::fs::remove_file(l.x_server_stop());
        std::fs::create_dir_all(l.x_server_stop().join("x")).expect("folder");
        upd.finish(answer(Some(SERVER_BUILD)));
        assert!(said.lock().unwrap()[0].contains("switched off by a signed security notice"));
        assert!(crate::own_x::may_start(SERVER_BUILD).is_err());
        std::fs::remove_dir_all(l.x_server_stop()).expect("remove");
        upd.save();
        assert_eq!(
            myxterm_update::xserver::load(&l.x_server_stop()),
            myxterm_update::xserver::Stop::UpTo(SERVER_BUILD)
        );
    }

    /// BUG-311: with UAC off MyXterm always runs elevated. The page shows the reason and the file, not a button that
    /// does nothing.
    #[test]
    fn an_elevated_myxterm_offers_the_file_instead_of_a_dead_button() {
        let kind = InstallKind::WindowsPortable {
            dir: PathBuf::from("x"),
        };
        for m in [Method::SelfReplace, Method::MsiAfterQuit] {
            assert!(!method_when(m.clone(), true).downloads());
            assert!(offers_browser(&kind, &m, true));
            assert!(method_when(m.clone(), false).downloads());
            assert!(!offers_browser(&kind, &m, false));
        }
        for elevated in [false, true] {
            assert!(!offers_browser(&kind, &Method::Blocked("why"), elevated));
            assert!(!offers_browser(&kind, &Method::Managed("why"), elevated));
        }
    }

    /// M2: an elevated MyXterm hands nothing to the helper at quit: a staged update and an armed revert are dropped
    /// with the notice and a log line, no helper folder is made, and the Updates page says why it doesn't install.
    // Nothing is installed at the end in the App Store edition: that code isn't in it.
    #[cfg(not(feature = "mac-app-store"))]
    #[test]
    fn an_elevated_myxterm_starts_no_helper_at_quit_and_says_why() {
        let m = Machine::new("elevated-quit");
        let u = m.root.join("data").join("updates");
        std::fs::create_dir_all(&u).expect("updates");
        // Built here, not with `Updater::new`, which reads and writes this machine's real update state.
        let mut upd = Updater {
            unavailable: None,
            anchors: None,
            strip: false,
            preset: false,
            notes_expanded: false,
            phase: Phase::Idle,
            notice: None,
            #[cfg(feature = "update-checker")]
            found: None,
            #[cfg(feature = "update-checker")]
            ctx: None,
            prepared: None,
            restart_after: false,
            revert_on_quit: false,
            elevated: true,
            manual: false,
            cancel: Default::default(),
            state: State::default(),
            layout: Some(Layout::new(&u)),
            kind: InstallKind::WindowsPortable {
                dir: m.portable_exe.parent().expect("dir").to_path_buf(),
            },
            policy: Policy::default(),
            policy_load: Loaded::None,
        };
        upd.restart_after = true;
        upd.prepared = Some(Prepared::Swap {
            pairs: vec![(m.portable_exe.clone(), u.join("staging").join("new.exe"))],
        });
        upd.phase = Phase::Ready {
            version: "0.1.6".into(),
        };
        upd.apply_at_quit();
        assert!(upd.prepared.is_none());
        assert!(!u.join(HELPER_DIR).exists(), "no helper was prepared");
        assert!(log_of(&u).contains("not started: MyXterm runs as administrator"));
        assert!(matches!(
            boot::take_notice(&Layout::new(&u)),
            Some(Notice::SwapFailed { reason }) if reason == ELEVATED_REASON
        ));
        assert_eq!(
            std::fs::read_to_string(&m.portable_exe).expect("exe"),
            "old"
        );

        upd.revert_on_quit = true;
        upd.apply_at_quit();
        assert!(!upd.revert_on_quit && !u.join(HELPER_DIR).exists());
        assert!(swap_failed(&u));

        // Nothing staged, nothing armed: no notice.
        upd.apply_at_quit();
        assert!(boot::take_notice(&Layout::new(&u)).is_none());

        // The methods that would use the helper are blocked with the reason; the others are unchanged.
        for m in [Method::SelfReplace, Method::MsiAfterQuit] {
            assert_eq!(method_when(m.clone(), false), m);
            let blocked = method_when(m, true);
            assert!(!blocked.downloads());
            assert_eq!(blocked.describe(), elevated_text());
        }
        let notify = Method::NotifyOnly { how: "x".into() };
        assert_eq!(method_when(notify.clone(), true), notify);
        assert!(!upd.method().downloads());
    }

    #[test]
    fn a_helper_refuses_a_job_whose_files_or_versions_are_not_this_installs() {
        let m = Machine::new("contents");
        let pu = m.portable_updates();
        let refused = |job: &HelperJob, why: &str| {
            assert!(
                install_or_back_err(&pu, job).contains(why),
                "{why}: {}",
                install_or_back_err(&pu, job)
            );
            let path = Machine::write_job(&pu, job);
            assert_eq!(m.run(&pu, &path), 2, "{why}");
            assert!(swap_failed(&pu), "{why}");
        };
        // A pair whose target is another install (the installed copy), with everything else right.
        let mut job = m.install_job(&m.portable_exe, &pu, "0.1.6");
        if let HelperTask::Install { pairs, .. } = &mut job.task {
            pairs[0].0 = m.installed_exe.clone();
        }
        refused(&job, "is not in the folder of");
        // A target that climbs out of the install's folder.
        let mut job = m.install_job(&m.portable_exe, &pu, "0.1.6");
        if let HelperTask::Install { pairs, .. } = &mut job.task {
            pairs[0].0 = m.portable_exe.parent().expect("p").join("..").join("x.exe");
        }
        refused(&job, "is not in the folder of");
        // A new copy taken from outside the staging folder.
        let loose = m.root.join("myxterm.exe");
        std::fs::write(&loose, "evil").expect("w");
        let mut job = m.install_job(&m.portable_exe, &pu, "0.1.6");
        if let HelperTask::Install { pairs, .. } = &mut job.task {
            pairs[0].1 = loose.clone();
        }
        refused(&job, "is not in");
        assert!(loose.exists(), "never moved");
        // Versions that would name a folder outside `snapshot` / `previous`, and an empty list.
        for (from, to) in [
            ("0.1.5", ".."),
            ("..", "0.1.6"),
            ("0.1.5", "0.1.6/../.."),
            ("0.1.5", ""),
        ] {
            let mut job = m.install_job(&m.portable_exe, &pu, "0.1.6");
            if let HelperTask::Install { from: f, to: t, .. } = &mut job.task {
                *f = from.into();
                *t = to.into();
            }
            refused(&job, "is not a version");
        }
        let mut job = m.install_job(&m.portable_exe, &pu, "0.1.6");
        if let HelperTask::Install { pairs, .. } = &mut job.task {
            pairs.clear();
        }
        refused(&job, "no files");
        assert!(
            pu.join("snapshot").read_dir().is_err(),
            "no snapshot was made"
        );
        assert_eq!(std::fs::read_to_string(&m.portable_exe).expect("p"), "old");
        assert_eq!(std::fs::read_to_string(&m.installed_exe).expect("i"), "old");
    }

    /// The check `run_helper` makes on a job's contents, as text ("" = accepted).
    fn install_or_back_err(updates: &Path, job: &HelperJob) -> String {
        match &job.task {
            HelperTask::Install { pairs, from, to } => {
                install_ok(updates, &job.wait_for, pairs, from, to)
            }
            HelperTask::GoBack { .. } => boot::read_installed(&Layout::new(updates))
                .map_or(Ok(()), |r| go_back_ok(updates, &job.wait_for, &r)),
        }
        .err()
        .unwrap_or_default()
    }

    #[test]
    #[cfg_attr(feature = "mac-app-store", ignore = "that edition has no updater")]
    fn going_back_through_the_helper_restores_this_install_and_nothing_else() {
        let m = Machine::new("goback");
        let pu = m.portable_updates();
        let path = Machine::write_job(&pu, &m.install_job(&m.portable_exe, &pu, "0.1.6"));
        assert_eq!(m.run(&pu, &path), 0, "log: {}", log_of(&pu));
        assert_eq!(std::fs::read_to_string(&m.portable_exe).expect("p"), "new");
        let back = |m: &Machine| HelperJob {
            layout: pu.clone(),
            data: pu.parent().expect("d").to_path_buf(),
            task: HelperTask::GoBack {
                why: boot::Back::Revert,
            },
            wait_for: m.portable_exe.clone(),
            relaunch: false,
        };
        // A record that points a restore at another install, at a kept copy or a snapshot outside the updates
        // folder, or at a version that isn't one: refused before anything is touched.
        let good = boot::read_installed(&Layout::new(&pu)).expect("installed.json");
        let mut tampered = Vec::new();
        let mut r = good.clone();
        r.items[0].0 = m.installed_exe.clone();
        tampered.push(r);
        let mut r = good.clone();
        r.items[0].1 = m.root.join("myxterm.exe");
        tampered.push(r);
        let mut r = good.clone();
        r.snapshot = pu.clone();
        tampered.push(r);
        let mut r = good.clone();
        r.from = "..".into();
        tampered.push(r);
        for r in tampered {
            std::fs::write(
                Layout::new(&pu).installed(),
                serde_json::to_vec(&r).expect("ser"),
            )
            .expect("w");
            assert!(!install_or_back_err(&pu, &back(&m)).is_empty());
            let path = Machine::write_job(&pu, &back(&m));
            assert_eq!(m.run(&pu, &path), 2, "{r:?}");
            assert!(swap_failed(&pu));
            assert_eq!(std::fs::read_to_string(&m.portable_exe).expect("p"), "new");
            assert_eq!(std::fs::read_to_string(&m.installed_exe).expect("i"), "old");
        }
        assert!(pu.is_dir(), "the updates folder is intact");
        // The record the install wrote is accepted and the previous version comes back.
        std::fs::write(
            Layout::new(&pu).installed(),
            serde_json::to_vec(&good).expect("ser"),
        )
        .expect("w");
        let path = Machine::write_job(&pu, &back(&m));
        assert_eq!(m.run(&pu, &path), 0, "log: {}", log_of(&pu));
        assert_eq!(std::fs::read_to_string(&m.portable_exe).expect("p"), "old");
        assert!(log_of(&pu).contains("returned to 0.1.5"));
    }

    #[test]
    #[cfg_attr(feature = "mac-app-store", ignore = "that edition has no updater")]
    fn after_a_failed_install_the_old_copy_is_restarted_but_never_after_a_refusal() {
        let m = Machine::new("relaunch");
        let pu = m.portable_updates();
        // The staged copy is gone by the time the helper runs: the install fails, the old files stay, and the user
        // who pressed "Restart now" gets the old copy back (here a text file, so starting it fails and is logged).
        let mut job = m.install_job(&m.portable_exe, &pu, "0.1.6");
        job.relaunch = true;
        if let HelperTask::Install { pairs, .. } = &job.task {
            std::fs::remove_file(&pairs[0].1).expect("rm");
        }
        let path = Machine::write_job(&pu, &job);
        assert_eq!(m.run(&pu, &path), 4, "log: {}", log_of(&pu));
        assert!(swap_failed(&pu));
        assert!(log_of(&pu).contains("starting"), "log: {}", log_of(&pu));
        assert_eq!(std::fs::read_to_string(&m.portable_exe).expect("p"), "old");
        // A refused job never starts anything.
        let iu = m.installed_updates();
        let mut job = m.install_job(&m.installed_exe, &iu, "0.1.6");
        job.relaunch = true;
        job.layout = pu.clone();
        let path = Machine::write_job(&iu, &job);
        assert_eq!(m.run(&iu, &path), 2);
        assert!(!log_of(&iu).contains("starting"), "log: {}", log_of(&iu));
    }

    #[test]
    fn a_failed_msi_install_is_reported_but_a_cancelled_one_is_not() {
        let m = Machine::new("msi-code");
        let l = Layout::new(m.installed_updates());
        for ok in [0, 1602, 1641, 3010] {
            assert_eq!(msi_outcome(&l, ok), ok);
            assert_eq!(boot::take_notice(&l), None, "{ok}");
        }
        assert_eq!(msi_outcome(&l, 1603), 1603);
        assert!(matches!(
            boot::take_notice(&l),
            Some(Notice::SwapFailed { reason }) if reason.contains("1603")
        ));
        assert!(log_of(&m.installed_updates()).contains("msiexec exited with 1603"));
    }

    #[test]
    fn the_helper_log_stays_bounded() {
        let m = Machine::new("log");
        let l = Layout::new(m.portable_updates());
        let line = "x".repeat(1000);
        for _ in 0..200 {
            helper_log(&l, &line);
        }
        // Beside the helper folder (recreated for every job), not in it.
        assert!(
            !m.portable_updates()
                .join(HELPER_DIR)
                .join(HELPER_LOG)
                .exists()
        );
        let len = std::fs::metadata(m.portable_updates().join(HELPER_LOG))
            .expect("log")
            .len();
        assert!(len <= HELPER_LOG_MAX + 2048, "{len}");
    }

    #[test]
    fn a_job_no_helper_consumed_is_reported_at_the_next_start() {
        let m = Machine::new("stale");
        let u = m.portable_updates();
        let l = Layout::new(&u);
        let path = Machine::write_job(&u, &m.install_job(&m.portable_exe, &u, "0.1.6"));
        // Just written: a helper may still be starting, so it is left alone and nothing is said.
        report_stale_job(&l);
        assert!(path.exists());
        assert_eq!(boot::take_notice(&l), None);
        age(&path, STALE_JOB_SECS + 60);
        report_stale_job(&l);
        assert!(!path.exists());
        assert!(matches!(
            boot::take_notice(&l),
            Some(Notice::SwapFailed { reason }) if reason.contains("did not run")
        ));
        // A result that was recorded wins; without a job file nothing is said.
        let path = Machine::write_job(&u, &m.install_job(&m.portable_exe, &u, "0.1.6"));
        age(&path, STALE_JOB_SECS + 60);
        let told = Notice::SwapFailed {
            reason: "the swap failed".into(),
        };
        boot::set_notice(&l, &told);
        report_stale_job(&l);
        assert!(!path.exists());
        assert_eq!(boot::take_notice(&l), Some(told));
        report_stale_job(&l);
        assert_eq!(boot::take_notice(&l), None);
    }

    #[test]
    fn job_files_written_by_0_1_3_to_0_1_5_still_load() {
        // Byte for byte what `serde_json::to_vec_pretty(&HelperJob)` wrote in v0.1.3 and v0.1.5 (same struct).
        let install = r#"{
  "layout": "D:\\MyXterm\\data\\config\\updates",
  "data": "D:\\MyXterm\\data\\config",
  "task": {
    "kind": "install",
    "pairs": [
      [
        "D:\\MyXterm\\myxterm.exe",
        "D:\\MyXterm\\data\\config\\updates\\staging\\0.1.6\\x\\myxterm.exe"
      ]
    ],
    "from": "0.1.3",
    "to": "0.1.6"
  },
  "wait_for": "D:\\MyXterm\\myxterm.exe",
  "relaunch": true
}"#;
        let job: HelperJob = serde_json::from_str(install).expect("install job");
        assert_eq!(job.wait_for, Path::new("D:\\MyXterm\\myxterm.exe"));
        assert!(job.relaunch);
        assert!(matches!(job.task, HelperTask::Install { ref to, .. } if to == "0.1.6"));
        let back = r#"{"layout":"C:\\Users\\me\\AppData\\Roaming\\MyXterm\\updates","data":"C:\\Users\\me\\AppData\\Roaming\\MyXterm","task":{"kind":"go-back","why":"rollback"},"wait_for":"C:\\Program Files\\MyXterm\\myxterm.exe","relaunch":false}"#;
        let job: HelperJob = serde_json::from_str(back).expect("go-back job");
        assert_eq!(
            job.task,
            HelperTask::GoBack {
                why: boot::Back::Rollback
            }
        );
    }

    #[test]
    #[cfg_attr(feature = "mac-app-store", ignore = "that edition has no updater")]
    fn the_msi_helper_follows_the_same_folder_rule() {
        let m = Machine::new("msi");
        let iu = m.installed_updates();
        let staging = iu.join("staging").join("0.1.6");
        std::fs::create_dir_all(&staging).expect("s");
        let msi = staging.join("MyXterm.msi");
        std::fs::write(&msi, "not an msi").expect("msi");
        let args = |msi: &Path, exe: &Path| -> Vec<std::ffi::OsString> {
            vec![msi.into(), "00".repeat(32).into(), "10".into(), exe.into()]
        };
        let run_as = |updates: &Path, a: &[std::ffi::OsString], elevated: bool| {
            run_msi_helper(&Machine::helper(updates), a, &|e| m.updates_of(e), elevated)
        };
        let run = |updates: &Path, a: &[std::ffi::OsString]| run_as(updates, a, false);
        // Started as administrator (M2): refused before anything is checked or run, and reported.
        assert_eq!(run_as(&iu, &args(&msi, &m.installed_exe), true), 2);
        assert!(log_of(&iu).contains("started as administrator"));
        assert!(matches!(
            boot::take_notice(&Layout::new(&iu)),
            Some(Notice::SwapFailed { reason }) if reason == ELEVATED_REASON
        ));
        // Past every folder check, then the MSI's checksum is wrong (so no installer ever runs in a test): 4.
        assert_eq!(run(&iu, &args(&msi, &m.installed_exe)), 4);
        assert!(swap_failed(&iu));
        // The executable keeps its updates elsewhere (a portable copy), or the MSI isn't in this staging folder.
        assert_eq!(run(&iu, &args(&msi, &m.portable_exe)), 2);
        assert!(swap_failed(&iu));
        let outside = m.root.join("MyXterm.msi");
        std::fs::write(&outside, "x").expect("w");
        assert_eq!(run(&iu, &args(&outside, &m.installed_exe)), 2);
        // A helper outside `<updates>/helper`.
        assert_eq!(
            run_msi_helper(
                &m.root.join("myxterm-update-helper.exe"),
                &args(&msi, &m.installed_exe),
                &|e| m.updates_of(e),
                false
            ),
            2
        );
    }

    /// Windows end to end (issue #435), with this process's real resolver and environment: a portable folder's
    /// helper, started from `data\config\updates\helper`, installs the staged exe over the portable copy.
    #[cfg(windows)]
    #[test]
    fn windows_portable_update_end_to_end_with_the_real_resolver() {
        let m = Machine::new("win-e2e");
        let u = m.portable_updates();
        let job = m.install_job(&m.portable_exe, &u, "0.1.6");
        let path = Machine::write_job(&u, &job);
        assert_eq!(
            run_helper(&Machine::helper(&u), &path, &updates_dir_of, false),
            0,
            "log: {}",
            log_of(&u)
        );
        assert_eq!(
            std::fs::read_to_string(&m.portable_exe).expect("exe"),
            "new"
        );
        // Paths in another case are the same folder on Windows.
        let upper = PathBuf::from(u.to_string_lossy().to_uppercase());
        assert!(same_path(&upper, &u));
    }

    /// M8, process level, with checks on by default (owner decision 2026-12-12). CI runs this test binary alone under
    /// `strace -f -e trace=connect,mkdir` with a fresh HOME and HTTPS_PROXY set to a closed loopback port (ci.yml,
    /// "Zero network before the launch check"), through the app's real start-up path (`early_start`,
    /// `Updater::new`) and the call the GUI's launch and daily timers make (`start_check`). Start-up connects to
    /// nothing; an explicit Off, offline mode (APP-011), a policy that turns checks off, and a preset install (deb, rpm, Flatpak, Store, Scoop)
    /// never connect. The harness fails the job if any connect() happens before the LAUNCH-MARKER folder is created
    /// (standing for the launch timer, 10–60 s after the first frame), or none after it (the default-on launch check
    /// as the positive control).
    #[cfg(feature = "update-checker")]
    #[test]
    #[ignore = "run by the zero-network harness in CI (strace)"]
    fn startup_connects_only_for_the_launch_check_and_never_when_off() {
        let home = std::env::var_os("MYXTERM_ZERO_NET_HOME").expect("run by the harness");
        assert_eq!(std::env::var_os("HOME"), Some(home.clone()), "fresh HOME");
        assert!(matches!(early_start(), Early::Continue(None)));
        let mut u = Updater::new(None);
        u.use_test_anchors();
        assert!(u.unavailable.is_none(), "{:?}", u.unavailable);
        assert!(!u.preset, "the test binary is not a packaged install");
        assert_eq!(u.consent(), Consent::On, "on by default");
        assert!(u.strip, "a fresh profile is told that checks are on");
        // The launch check waits for the first frame plus 10–60 s.
        for seed in 0..100 {
            assert!(schedule::launch_delay(seed) >= std::time::Duration::from_secs(10));
        }
        let none = |u: &mut Updater, why: &str| {
            for _ in 0..3 {
                for trigger in [Trigger::Launch, Trigger::Timer] {
                    assert!(u.start_check(trigger).is_none(), "{trigger:?}: {why}");
                }
            }
        };
        // Turned off: never.
        u.answer(false);
        none(&mut u, "turned off");
        u.state.consent = Consent::Undecided;
        // Policy turns checks off (manual checks included).
        u.policy.checks = Some("off".into());
        none(&mut u, "policy off");
        assert!(
            u.start_check(Trigger::Manual).is_none(),
            "policy off: manual too"
        );
        u.policy.checks = None;
        crate::offline::apply(true);
        none(&mut u, "offline mode");
        assert!(
            u.start_check(Trigger::Manual).is_none(),
            "offline mode: manual too"
        );
        crate::offline::apply(false);
        // A package manager's copy: not on by default.
        u.preset = true;
        none(&mut u, "preset install");
        u.preset = false;
        // Give any stray thread time to act before the marker.
        std::thread::sleep(std::time::Duration::from_secs(3));
        std::fs::create_dir(PathBuf::from(&home).join("LAUNCH-MARKER")).expect("marker");
        // The launch timer fires: the default-on launch check runs without an answer.
        let rx = u
            .start_check(Trigger::Launch)
            .expect("checks are on by default");
        let out = futures::executor::block_on(rx).expect("outcome");
        assert!(
            matches!(out, myxterm_update::check::Outcome::Failed(_)),
            "the proxy port is closed: {out:?}"
        );
        assert_eq!(
            u.state.consent,
            Consent::Undecided,
            "a check never answers for the user"
        );
    }
}
