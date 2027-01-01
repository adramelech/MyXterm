//! Update UI (DES-002 §5, owner decisions 1–3): the "update checks are on" toast, the status-bar indicator, the
//! "is available" toast, the Updates tab (status, offer with its actions first, then signed plain-text notes and the
//! verification line, Update now / Skip / Remind me later, settings, what is sent, keys, revert) and the restart
//! sheet. Nothing here is modal by itself, nothing takes focus; the sheet appears only after the user asked to
//! restart.
//!
//! Timers: one one-shot after the first frame (10–60 s) for the launch check, one for "started" (10 s), and one for
//! the next due check (re-armed after each check). Network work runs on a worker thread; its result comes back
//! through a channel the UI awaits (no polling; idle stays at 0 %).
// The Flatpak build (no `update-checker`) keeps the page and the state but has no network or install path.
#![cfg_attr(not(feature = "update-checker"), allow(dead_code, unused_imports))]

use super::settings_restart::RestartFor;
use super::*;
use crate::select_text::{SelectText, list_text, page_text, select_text};
use crate::updates::{Indicator, OfferRow, Phase, Prepared, SheetAction, SheetButton};
use myxterm_l10n::trn;
use myxterm_update::decision::Snooze;
use myxterm_update::schedule::{Consent, Frequency, Trigger};
use myxterm_update::target::Method;
use std::time::Duration;

/// The texts that can be selected on the page, each card for itself, and in the restart sheet.
const PAGE: &str = "updates";
const STATUS: &str = "updates-status";
const OFFER: &str = "updates-offer";
const SETTINGS: &str = "updates-settings";
const PREVIOUS: &str = "updates-previous";
const SKIPPED: &str = "updates-skipped";
const SENT: &str = "updates-sent";
const KEYS: &str = "updates-keys";
const SHEET: &str = "updates-sheet";

/// What the restart sheet is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SheetMode {
    Install,
    Revert,
    /// A changed setting that applies at the next start (settings_restart.rs).
    Settings,
}

pub(crate) struct UpdateSheet {
    pub mode: SheetMode,
    pub focus: SheetButton,
}

/// The sheet's Cancel: an opaque secondary button. A ghost button has no fill, so the focus ring (a spread shadow
/// drawn behind the element) filled it with the accent colour and washed out its label (owner report).
pub(crate) const SHEET_CANCEL: ButtonKind = ButtonKind::Secondary;

#[cfg(not(feature = "mac-app-store"))]
/// The fixed request shown under "What is sent" (verbatim: the bytes that go on the wire, English in every language).
const WIRE_REQUEST: &str = "GET /adramelech/MyXterm/releases/latest/download/latest.json HTTP/1.1\nHost: github.com\nUser-Agent: MyXterm-Update\nAccept: */*\nAccept-Encoding: identity\nConnection: close"; // l10n: not-ui the request as sent

/// What the request is, in the language shown (it follows the request on the page).
#[cfg(not(feature = "mac-app-store"))]
fn what_is_sent() -> String {
    format!(
        "{WIRE_REQUEST}\n\n{}",
        tr!(
            "(the same for latest.json.minisig; redirects only to github.com, objects.githubusercontent.com and release-assets.githubusercontent.com, then myxterm.org. No cookies, no query string, no language, no version, no identifiers. With preview builds on, the release list at api.github.com is read first.)"
        )
    )
}

/// What a check sends and to whom (the Updates page, which the disclosure's Details opens).
fn check_disclosure() -> &'static str {
    tr!(
        "Fetches a small signed file from github.com. No identifiers, no version, no system details. GitHub sees your IP address, as with any download."
    )
}

/// The disclosure toast (checks on by default).
fn checks_on() -> &'static str {
    tr!("MyXterm checks GitHub for new versions at launch and once a day.")
}

/// Under "Include preview builds" (BUG-051: a pre-release copy follows pre-releases until the user decides).
fn previews_help() -> &'static str {
    tr!(
        "Release candidates and other pre-release builds, checked against the same MyXterm signature. On by default while this copy is itself a pre-release; a stable copy gets stable releases only unless you turn this on."
    )
}

/// How often checks run, in words. By the typed value, never by the crate's English label.
pub(crate) fn frequency_label(f: Frequency) -> &'static str {
    match f {
        Frequency::LaunchAndDaily => tr!("At launch and daily"),
        Frequency::Daily => tr!(ctx = "update frequency", "Daily"),
        Frequency::Weekly => tr!(ctx = "update frequency", "Weekly"),
        Frequency::OnlyWhenAsked => tr!("Only when I ask"),
        Frequency::Off => tr!(ctx = "update frequency", "Off"),
    }
}

/// A release's severity, in a word. By the typed value.
fn severity_word(s: myxterm_update::metadata::Severity) -> &'static str {
    use myxterm_update::metadata::Severity;
    match s {
        Severity::None => tr!(ctx = "update severity", "none"),
        Severity::Low => tr!(ctx = "update severity", "low"),
        Severity::Medium => tr!(ctx = "update severity", "medium"),
        Severity::High => tr!(ctx = "update severity", "high"),
        Severity::Critical => tr!(ctx = "update severity", "critical"),
    }
}

/// The Updates page's line about how this copy is updated. The two methods that name no text of the update crate are
/// worded here; the others carry the crate's own English sentence, shown as received.
fn method_line(m: &Method) -> String {
    match m {
        Method::SelfReplace => tr!("This copy updates itself when you quit.").into(),
        Method::MsiAfterQuit => tr!(
            safety,
            "The new installer runs after you quit. Windows then asks for permission to run msiexec with the MyXterm installer, which is not code-signed yet, so the prompt shows an unknown publisher. MyXterm never elevates itself."
        )
        .into(),
        other => other.describe(),
    }
}

fn local_time(t: myxterm_update::Secs) -> String {
    jiff::Timestamp::from_second(t)
        .map(|ts| {
            ts.to_zoned_datetime(jiff::tz::TimeZone::system())
                .strftime("%Y-%m-%d %H:%M")
                .to_string()
        })
        .unwrap_or_default()
}

fn size_text(bytes: u64) -> String {
    if bytes >= 1_000_000 {
        format!("{:.1} MB", bytes as f64 / 1_000_000.0)
    } else {
        format!("{} KB", bytes.div_ceil(1000))
    }
}

impl Workspace {
    /// Once, after the first frame: the "started" marker (10 s) and the launch check (10–60 s).
    pub(super) fn updates_after_first_frame(&mut self, cx: &mut Context<Self>) {
        if self.upd_started {
            return;
        }
        self.upd_started = true;
        // The "update checks are on" disclosure (owner decision 2026-12-12; was the first-run question, DES-002
        // §5.1): a toast bottom-right, so it never covers a pane's identity strip or resizes a terminal. It informs
        // and asks nothing, takes no focus and has no timer; Turn off, OK or Details (the Updates page says what a
        // check sends) ends it. Shown on at most two launches.
        if self.upd.strip {
            self.push_disclosure_toast(checks_on().to_string(), cx);
        }
        if let Some(l) = self.upd.layout().cloned() {
            cx.spawn(async move |_, cx| {
                cx.background_executor()
                    .timer(Duration::from_secs(myxterm_update::boot::ALIVE_SECS))
                    .await;
                myxterm_update::boot::mark_started(&l);
            })
            .detach();
        }
        if cfg!(test) {
            return; // a test that moves its clock on would send a real question to GitHub, on a real thread
        }
        let seed = std::process::id() as u64 ^ myxterm_update::now_secs() as u64;
        let delay = myxterm_update::schedule::launch_delay(seed);
        self.upd_timer = Some(cx.spawn(async move |ws, cx| {
            cx.background_executor().timer(delay).await;
            let _ = ws.update(cx, |ws, cx| ws.updates_run(Trigger::Launch, cx));
        }));
    }

    /// One OS timer for the next due check (none when checks are off or manual).
    pub(super) fn updates_arm_timer(&mut self, cx: &mut Context<Self>) {
        let Some(due) = self.upd.next_due() else {
            self.upd_timer = None;
            return;
        };
        let wait = (due - myxterm_update::now_secs()).clamp(60, 7 * 24 * 3600) as u64;
        self.upd_timer = Some(cx.spawn(async move |ws, cx| {
            cx.background_executor()
                .timer(Duration::from_secs(wait))
                .await;
            let _ = ws.update(cx, |ws, cx| ws.updates_run(Trigger::Timer, cx));
        }));
    }

    /// A check, if the schedule allows it (manual "Check now" included).
    pub(super) fn updates_run(&mut self, trigger: Trigger, cx: &mut Context<Self>) {
        // Idle = no frames without damage: a check that starts (or is not due) changes only the Updates page (its
        // "Checking…" line, a manual check's refusal). With that page closed, the launch and daily checks draw no
        // frame of any window; their result still does when it shows something.
        let shown =
            trigger == Trigger::Manual || self.tabs.iter().any(|t| matches!(t, Tab::Updates));
        #[cfg(feature = "update-checker")]
        {
            let Some(rx) = self.upd.start_check(trigger) else {
                if trigger != Trigger::Manual {
                    self.updates_arm_timer(cx);
                }
                if shown {
                    cx.notify();
                }
                return;
            };
            self.upd_job = Some(cx.spawn(async move |ws, cx| {
                let Ok(outcome) = rx.await else { return };
                let _ = ws.update(cx, |ws, cx| {
                    let auto = ws.upd.state.auto_download;
                    ws.upd.finish(outcome);
                    ws.updates_arm_timer(cx);
                    if auto && ws.upd.indicator().is_some() && ws.upd.method().downloads() {
                        ws.updates_download(None, cx);
                    }
                    // Owner report: a found update showed only as a small status-bar segment. A toast says so until
                    // the user was told (non-modal, takes no focus, opens nothing unless clicked). Not over the
                    // Updates tab, which shows the same offer (Fable F6); after "Check now" there, in an active
                    // window, the user has seen it.
                    let on_updates =
                        matches!(ws.tabs.get(ws.active_of(MAIN_STRIP)), Some(Tab::Updates));
                    if !on_updates {
                        if let Some(t) = ws.upd.take_toast() {
                            ws.push_update_toast(t, cx);
                        }
                    } else if trigger == Trigger::Manual
                        && ws.win_active
                        && let Some(t) = ws.upd.take_toast()
                    {
                        ws.upd.toast_told(&t.version);
                    }
                    cx.notify();
                });
            }));
            if shown {
                cx.notify();
            }
        }
        #[cfg(not(feature = "update-checker"))]
        if shown {
            cx.notify();
        }
    }

    /// Downloads, verifies and stages the offer (a user action, or the opt-in "download it" setting).
    pub(super) fn updates_download(
        &mut self,
        restart: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        #[cfg(feature = "update-checker")]
        {
            use futures::StreamExt;
            if matches!(self.upd.phase, Phase::Ready { .. }) {
                if let Some(window) = restart {
                    self.updates_restart_request(window, cx);
                }
                return;
            }
            if matches!(self.upd.phase, Phase::Downloading { .. } | Phase::Verifying) {
                return;
            }
            // Today's policy decides where the file comes from (a mirror added since the check, a damaged policy).
            self.upd.reload_policy();
            if let Some(why) = self.upd.unavailable.clone() {
                self.upd.phase = Phase::Failed(why);
                cx.notify();
                return;
            }
            let Some(found) = self.upd.found.clone() else {
                return;
            };
            if self
                .upd
                .state
                .decisions
                .failed
                .contains(&found.version().to_string())
            {
                return; // "Try again" first
            }
            let policy = self.upd.policy.clone();
            let Some(permit) = myxterm_update::schedule::download_permit(self.upd.env()) else {
                self.upd.phase = Phase::Failed(tr!("couldn't start the download").into());
                cx.notify();
                return;
            };
            let Some(staging) = self.upd.staging(&found.version().to_string()) else {
                self.upd.phase = Phase::Failed(tr!("couldn't start the download").into());
                cx.notify();
                return;
            };
            self.upd.refresh_kind();
            let kind = self.upd.kind.clone();
            // An elevated MyXterm downloads nothing it could not install (M2: the helper never runs elevated).
            let method = crate::updates::method_when(found.method(&kind), self.upd.elevated);
            if !method.downloads() {
                cx.notify(); // the page says why
                return;
            }
            let total = found.target().map_or(0, |t| t.size);
            self.upd
                .cancel
                .store(false, std::sync::atomic::Ordering::SeqCst);
            let cancel = self.upd.cancel.clone();
            self.upd.state.decisions.update_now();
            self.upd.save();
            self.upd.phase = Phase::Downloading { bytes: 0, total };
            let (tx, mut rx) = futures::channel::mpsc::unbounded::<Result<Option<u64>, String>>();
            let (done_tx, done_rx) =
                futures::channel::oneshot::channel::<Result<Prepared, String>>();
            let version = found.version().to_string();
            let spawned = std::thread::Builder::new()
                .name("myxterm-update-download".into())
                .spawn(move || {
                    let result = (|| {
                        let client =
                            myxterm_update::net::Client::system().map_err(|e| e.to_string())?;
                        let mut last = std::time::Instant::now();
                        let mut progress = |n: u64| {
                            // At most once a second (DES-002 §5.3).
                            if last.elapsed() >= Duration::from_secs(1) {
                                last = std::time::Instant::now();
                                let _ = tx.unbounded_send(Ok(Some(n)));
                            }
                        };
                        let file = myxterm_update::check::download(
                            &client,
                            &permit,
                            &found,
                            &policy,
                            &staging,
                            &mut progress,
                            &cancel,
                        )
                        .map_err(|e| e.to_string())?;
                        let _ = tx.unbounded_send(Ok(None));
                        match method {
                            Method::MsiAfterQuit => Ok(Prepared::Msi {
                                file,
                                target: found.target().cloned().ok_or(tr!("no target"))?,
                            }),
                            _ => crate::updates::stage(&kind, &file, &staging)
                                .map(|pairs| Prepared::Swap { pairs }),
                        }
                    })();
                    let _ = done_tx.send(result);
                });
            if spawned.is_err() {
                self.upd.phase = Phase::Failed(tr!("couldn't start the download").into());
                cx.notify();
                return;
            }
            self.upd_job = Some(cx.spawn(async move |ws, cx| {
                while let Some(msg) = rx.next().await {
                    let _ = ws.update(cx, |ws, cx| {
                        ws.upd.phase = match msg {
                            Ok(Some(bytes)) => Phase::Downloading { bytes, total },
                            _ => Phase::Verifying,
                        };
                        cx.notify();
                    });
                }
                let Ok(result) = done_rx.await else { return };
                let _ = ws.update(cx, |ws, cx| {
                    match result {
                        Ok(p) => {
                            ws.upd.prepared = Some(p);
                            ws.upd.phase = Phase::Ready {
                                version: version.clone(),
                            };
                            // A finished download never opens a sheet, takes focus or quits by itself: it waits as
                            // "installs when you quit", and "Restart now…" is the user's next click.
                        }
                        Err(e) => ws.upd.phase = Phase::Failed(e),
                    }
                    cx.notify();
                });
            }));
            cx.notify();
        }
        #[cfg(not(feature = "update-checker"))]
        {
            let _ = (restart, cx);
        }
    }

    /// "Restart now": with live sessions, running tunnels, transfers or file operations, or an open session editor,
    /// the sheet (Enter there installs at quit, never restarts); with nothing running, straight to quit-and-install.
    pub(super) fn updates_restart_request(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let live: usize = (0..self.tabs.len()).map(|i| self.live_panes(i, cx).0).sum();
        let work = self.quit_work(cx);
        if !crate::updates::restart_asks(live, self.editor.is_some(), &work) {
            self.restart_now(RestartFor::Update, window, cx);
            return;
        }
        self.upd_sheet = Some(UpdateSheet {
            mode: SheetMode::Install,
            focus: SheetButton::InstallOnQuit,
        });
        self.upd_sheet_focus = true;
        cx.notify();
    }

    pub(super) fn sheet_act(
        &mut self,
        a: SheetAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mode = self.upd_sheet.as_ref().map(|s| s.mode);
        match a {
            SheetAction::Focus(f) => {
                if let Some(s) = self.upd_sheet.as_mut() {
                    s.focus = f;
                }
            }
            SheetAction::Cancel => {
                if mode == Some(SheetMode::Revert) {
                    self.upd.revert_on_quit = false;
                }
                self.upd_sheet = None;
                self.refocus_active(window, cx);
            }
            SheetAction::InstallOnQuit => {
                self.upd.restart_after = false;
                if mode == Some(SheetMode::Revert) {
                    self.upd.revert_on_quit = true;
                }
                self.upd_sheet = None;
                self.refocus_active(window, cx);
            }
            SheetAction::RestartNow if mode == Some(SheetMode::Settings) => {
                self.upd_sheet = None;
                self.restart_now(RestartFor::Setting, window, cx);
            }
            SheetAction::RestartNow => {
                let what = match mode {
                    Some(SheetMode::Revert) => RestartFor::Revert,
                    _ => RestartFor::Update,
                };
                self.upd_sheet = None;
                self.restart_now(what, window, cx);
            }
            SheetAction::Nothing => return,
        }
        cx.notify();
    }

    pub(super) fn open_updates(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if crate::edition::STORE {
            return; // the App Store updates this edition; nothing here leads to the page
        }
        self.menu = None;
        let i = match self.tabs.iter().position(|t| matches!(t, Tab::Updates)) {
            Some(i) => i,
            None => self.push_tab(MAIN_STRIP, Tab::Updates),
        };
        self.activate(i, window, cx);
    }

    /// "Turn off" (the disclosure or the Updates page): consent Off, and the pending launch or daily check is dropped
    /// before it runs.
    pub(crate) fn updates_turn_off(&mut self, cx: &mut Context<Self>) {
        self.upd.answer(false);
        self.upd_timer = None;
        cx.notify();
    }

    /// The status-bar segment (DES-002 §5.2): changes on events only; click opens the Updates tab.
    pub(super) fn updates_indicator(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let ind = self.upd.indicator()?;
        let warn = ind.warning();
        let glyph = match ind {
            Indicator::Security(_) | Indicator::BelowMinSafe => "lock",
            Indicator::Attention => "info",
            Indicator::Ready(_) => "check",
            _ => "arrow-down",
        };
        Some(
            focusable_flat(div().id("upd-indicator"))
                .h(px(20.0))
                .px_2()
                .flex()
                .flex_none()
                .items_center()
                .gap_1()
                .rounded(px(size::R_SM))
                .cursor_pointer()
                .hover(|s| s.bg(c(color::HOVER)))
                .text_color(c(if warn {
                    color::WARN
                } else {
                    color::TEXT_SECONDARY
                }))
                .tooltip(crate::files_panel::tip(ind.accessible(), &[]))
                .on_click(cx.listener(|ws, _, window, cx| ws.open_updates(window, cx)))
                .child(icon(
                    glyph,
                    12.0,
                    if warn {
                        color::WARN
                    } else {
                        color::TEXT_TERTIARY
                    },
                ))
                .child(ind.text())
                .into_any_element(),
        )
    }

    fn upd_card(rows: Vec<gpui::AnyElement>) -> gpui::Div {
        let n = rows.len();
        let mut card = div()
            .rounded(px(size::R_LG))
            .bg(c(color::SURFACE))
            .border_1()
            .border_color(c(color::BORDER))
            .shadow(theme::elevation(1))
            .min_w_0()
            .flex()
            .flex_col();
        for (i, r) in rows.into_iter().enumerate() {
            // Rows may shrink below their text's width (so text wraps) and never paint outside the card.
            card = card.child(
                div()
                    .px_4()
                    .py_3()
                    .min_w_0()
                    .overflow_hidden()
                    .when(i + 1 < n, |d| {
                        d.border_b_1().border_color(c(color::SEPARATOR))
                    })
                    .child(r),
            );
        }
        card
    }

    fn upd_fact(label: SelectText, value: SelectText) -> gpui::AnyElement {
        div()
            .flex()
            .gap_4()
            .child(
                div()
                    .w(px(150.0))
                    .flex_none()
                    .text_color(c(color::TEXT_TERTIARY))
                    .child(label),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_color(c(color::TEXT))
                    .child(value),
            )
            .into_any_element()
    }

    fn upd_section(region: &'static str, title: &'static str, card: gpui::Div) -> gpui::Div {
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(c(color::TEXT))
                    .child(select_text(region, 0, title)),
            )
            .child(card)
    }

    /// The Updates tab (DES-002 §5.3 + §5.7).
    /// Not compiled into the App Store edition, where nothing leads here (`open_updates`).
    #[cfg(feature = "mac-app-store")]
    pub(super) fn updates_page(&self, _: &mut Context<Self>) -> gpui::AnyElement {
        div().into_any_element()
    }

    #[cfg(not(feature = "mac-app-store"))]
    pub(super) fn updates_page(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let u = &self.upd;
        let mut page = div()
            .w(px(size::TOOL_PAGE))
            .max_w_full()
            .px_6()
            .pt_8()
            .pb_8()
            .flex()
            .flex_col()
            .gap_5()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_size(px(20.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c(color::TEXT))
                            .child(page_text(PAGE, tr!(ctx = "updates page", "Updates"))),
                    )
                    .child(div().text_color(c(color::TEXT_SECONDARY)).child(page_text(
                        PAGE,
                        format!(
                            "{} {} · {}",
                            about::NAME,
                            about::version(),
                            method_line(&u.method())
                        ),
                    ))),
            );

        // Status.
        let mut status: Vec<gpui::AnyElement> = Vec::new();
        if let myxterm_update::policy::Loaded::Untrusted(why) = &u.policy_load {
            status.push(Self::upd_fact(
                page_text(STATUS, tr!(ctx = "updates page", "Policy")),
                page_text(STATUS, why.clone()),
            ));
        }
        if let Some(why) = &u.unavailable {
            status.push(
                div()
                    .text_color(c(color::TEXT_SECONDARY))
                    .child(page_text(STATUS, why.clone()))
                    .into_any_element(),
            );
        } else {
            let offline = crate::offline::on();
            let consent = match u.consent() {
                _ if offline => {
                    tr!("Offline mode is on: MyXterm doesn't look for updates.").to_string()
                }
                Consent::On if u.on_by_default() => tr!(
                    "On by default: {frequency}. {disclosure}",
                    frequency = frequency_label(u.state.frequency),
                    disclosure = check_disclosure()
                ),
                Consent::Undecided => {
                    tr!("You have not chosen yet: no checks are made until you do.").to_string()
                }
                Consent::Off => tr!("Off: checks run only when you press Check now.").to_string(),
                Consent::On => tr!(
                    "On: {frequency}.",
                    frequency = frequency_label(u.state.frequency)
                ),
            };
            status.push(Self::upd_fact(
                page_text(STATUS, tr!(ctx = "updates page", "Checks")),
                page_text(STATUS, consent),
            ));
            status.push(Self::upd_fact(
                page_text(STATUS, tr!("Last check")),
                page_text(
                    STATUS,
                    match &u.state.last_result {
                        Some(r) => format!("{} · {}", local_time(r.at), r.text),
                        None => tr!(ctx = "last update check", "Never").into(),
                    },
                ),
            ));
            status.push(Self::upd_fact(
                page_text(STATUS, tr!("Next check")),
                page_text(
                    STATUS,
                    match u.next_due() {
                        Some(t) => local_time(t.max(myxterm_update::now_secs())),
                        None => tr!("Only when you ask").into(),
                    },
                ),
            ));
            if let Some(contact) = &u.policy.contact {
                status.push(Self::upd_fact(
                    page_text(STATUS, tr!("Managed by")),
                    page_text(STATUS, contact.clone()),
                ));
            }
            if !u.policy.mirrors.is_empty() {
                status.push(Self::upd_fact(
                    page_text(STATUS, tr!(ctx = "update source", "Source")),
                    page_text(
                        STATUS,
                        tr!(
                            "Mirror only: {mirrors}",
                            mirrors = u.policy.mirrors.join(", ")
                        ),
                    ),
                ));
            }
            let phase_line = match &u.phase {
                Phase::Idle => None,
                Phase::Checking { since } => Some(tr!(
                    "Checking… {s} s",
                    s = (myxterm_update::now_secs() - since).max(0)
                )),
                Phase::Downloading { bytes, total } => Some(tr!(
                    "Downloading {done} of {total}",
                    done = size_text(*bytes),
                    total = size_text(*total)
                )),
                Phase::Verifying => Some(tr!("Verifying the download…").into()),
                Phase::Ready { version } => Some(tr!(
                    "{version} is ready and installs when you quit.",
                    version = version
                )),
                Phase::Failed(e) => Some(e.clone()),
            };
            if let Some(p) = phase_line {
                status.push(Self::upd_fact(
                    page_text(STATUS, tr!(ctx = "update progress", "Now")),
                    page_text(STATUS, p),
                ));
            }
            status.push(
                div()
                    .flex()
                    .gap_2()
                    .child(
                        Self::button_kind(
                            "upd-check-now",
                            "refresh",
                            tr!(ctx = "updates page", "Check now"),
                            ButtonKind::Secondary,
                        )
                        .when(offline, |d| d.opacity(0.5).cursor_default())
                        .when(!offline, |d| {
                            d.on_click(
                                cx.listener(|ws, _, _, cx| ws.updates_run(Trigger::Manual, cx)),
                            )
                        }),
                    )
                    .when(u.on_by_default() && !offline, |d| {
                        d.child(
                            Self::button_kind(
                                "upd-status-turn-off",
                                "",
                                tr!(ctx = "update checks", "Turn off"),
                                ButtonKind::Ghost,
                            )
                            .on_click(cx.listener(|ws, _, _, cx| ws.updates_turn_off(cx))),
                        )
                    })
                    .when(matches!(u.phase, Phase::Downloading { .. }), |d| {
                        d.child(
                            Self::button_kind(
                                "upd-cancel",
                                "",
                                tr!("Cancel download"),
                                ButtonKind::Ghost,
                            )
                            .on_click(cx.listener(|ws, _, _, cx| {
                                ws.upd
                                    .cancel
                                    .store(true, std::sync::atomic::Ordering::SeqCst);
                                cx.notify();
                            })),
                        )
                    })
                    .into_any_element(),
            );
        }
        page = page.child(Self::upd_section(
            STATUS,
            tr!(ctx = "updates page", "Status"),
            Self::upd_card(status),
        ));

        // The offer.
        #[cfg(feature = "update-checker")]
        if let Some(f) = &u.found {
            page = page.child(Self::upd_section(
                OFFER,
                tr!(ctx = "updates page", "Available"),
                Self::upd_card(self.updates_offer_rows(f, cx)),
            ));
        }

        // Settings.
        let freq = Frequency::ALL
            .iter()
            .position(|f| *f == u.state.frequency && u.consent() == Consent::On)
            .unwrap_or(4);
        let labels: Vec<&'static str> =
            Frequency::ALL.iter().map(|f| frequency_label(*f)).collect();
        let settings: Vec<gpui::AnyElement> = vec![
            div()
                .flex()
                .flex_col()
                .gap_2()
                .min_w_0()
                .child(
                    div()
                        .text_color(c(color::TEXT))
                        .child(page_text(SETTINGS, tr!("Check for updates"))),
                )
                .child(self.segments(
                    "upd-freq",
                    &labels,
                    freq,
                    u.unavailable.is_none(),
                    cx,
                    |ws, i| {
                        ws.upd.set_frequency(Frequency::ALL[i.min(4)]);
                    },
                ))
                .into_any_element(),
            div()
                .flex()
                .items_center()
                .gap_4()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .text_color(c(color::TEXT))
                                .child(page_text(SETTINGS, tr!("Include preview builds"))),
                        )
                        .child(
                            div()
                                .text_size(px(size::UI_SECONDARY))
                                .text_color(c(color::TEXT_SECONDARY))
                                .child(page_text(SETTINGS, previews_help())),
                        ),
                )
                .child(self.switch(
                    "upd-previews",
                    u.previews(),
                    u.unavailable.is_none() && u.policy.allow_previews != Some(false),
                    cx,
                    |ws, _, cx| {
                        let on = !ws.upd.previews();
                        ws.upd.set_previews(on);
                        cx.notify();
                    },
                ))
                .into_any_element(),
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .text_color(c(color::TEXT))
                        .child(page_text(SETTINGS, tr!("When an update is found"))),
                )
                .child(self.segments(
                    "upd-auto",
                    &[
                        tr!(ctx = "when an update is found", "Tell me"),
                        tr!("Download it, install when I quit"),
                    ],
                    usize::from(u.state.auto_download),
                    u.unavailable.is_none(),
                    cx,
                    |ws, i| {
                        ws.upd.state.auto_download = i == 1;
                        ws.upd.save();
                    },
                ))
                .into_any_element(),
        ];
        page = page.child(Self::upd_section(
            SETTINGS,
            tr!(ctx = "updates page", "Settings"),
            Self::upd_card(settings),
        ));

        // Previous version (revert, 14 days).
        if let Some(l) = u.layout()
            && let Some(rec) = myxterm_update::boot::read_installed(l)
            && myxterm_update::boot::can_revert(&rec, myxterm_update::now_secs())
        {
            let until = local_time(rec.at + myxterm_update::boot::KEEP);
            let armed = u.revert_on_quit;
            page = page.child(Self::upd_section(
                PREVIOUS,
                tr!(ctx = "updates page", "Previous version"),
                Self::upd_card(vec![
                    div()
                        .flex()
                        .items_center()
                        .gap_4()
                        .child(div().flex_1().min_w_0().text_color(c(color::TEXT)).child(page_text(PREVIOUS, if armed {
                                tr!("Reverts to {version} when you quit.", version = rec.from)
                            } else {
                                tr!(
                                    "{version} kept until {until}.",
                                    version = rec.from,
                                    until = until
                                )
                            })))
                        .child(if u.elevated {
                            // M2: a revert runs in the helper, which never runs elevated.
                            div()
                                .text_color(c(color::TEXT_SECONDARY))
                                .child(page_text(PREVIOUS, tr!(
                                    "Reverting works the next time MyXterm starts normally (not as administrator)."
                                )))
                                .into_any_element()
                        } else if armed {
                            Self::button_kind(
                                "upd-revert-cancel",
                                "",
                                tr!("Don't revert"),
                                ButtonKind::Secondary,
                            )
                            .on_click(cx.listener(|ws, _, _, cx| {
                                ws.upd.revert_on_quit = false;
                                cx.notify();
                            }))
                            .into_any_element()
                        } else {
                            Self::button_kind(
                                "upd-revert",
                                "",
                                tr!("Revert…"),
                                ButtonKind::Secondary,
                            )
                            .on_click(cx.listener(
                                |ws, _, window, cx| {
                                    ws.upd_sheet = Some(UpdateSheet {
                                        mode: SheetMode::Revert,
                                        focus: SheetButton::InstallOnQuit,
                                    });
                                    window.focus(&ws.close_focus, cx);
                                    cx.notify();
                                },
                            ))
                            .into_any_element()
                        })
                        .into_any_element(),
                ]),
            ));
        } else if u.unavailable.is_none()
            && let Some(why) = myxterm_update::target::revert_unavailable(&u.kind)
        {
            // BUG-062: an MSI update is Windows Installer's; say why there is no Revert instead of showing nothing.
            page = page.child(Self::upd_section(
                PREVIOUS,
                tr!(ctx = "updates page", "Previous version"),
                Self::upd_card(vec![
                    div()
                        .min_w_0()
                        .text_color(c(color::TEXT_SECONDARY))
                        .child(page_text(PREVIOUS, why))
                        .into_any_element(),
                ]),
            ));
        }

        // Skipped versions.
        if !u.state.decisions.skipped.is_empty() {
            let rows = u
                .state
                .decisions
                .skipped
                .iter()
                .rev()
                .take(8)
                .enumerate()
                .map(|(i, v)| {
                    let v2 = v.clone();
                    div()
                        .flex()
                        .items_center()
                        .gap_4()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .font_family(theme::MONO_FONT)
                                .child(list_text(SKIPPED, i, v.clone())),
                        )
                        .child(
                            focusable_flat(div().id(("upd-unskip", i)))
                                .px_2()
                                .rounded(px(size::R_SM))
                                .cursor_pointer()
                                .text_color(c(color::ACCENT))
                                .hover(|s| s.bg(c(color::HOVER)))
                                .on_click(cx.listener(move |ws, _, _, cx| {
                                    ws.upd.state.decisions.unskip(&v2);
                                    ws.upd.save();
                                    cx.notify();
                                }))
                                .child(tr!("Un-skip")),
                        )
                        .into_any_element()
                })
                .collect();
            page = page.child(Self::upd_section(
                SKIPPED,
                tr!("Skipped versions"),
                Self::upd_card(rows),
            ));
        }

        // What is sent, and the keys.
        let keys = match myxterm_update::keys::compiled() {
            Ok(a) => tr!(
                safety,
                "Release key {release} · root key {root} (published in docs/release/UPDATE_KEYS.md)",
                release = a.release.fingerprint(),
                root = a.root.fingerprint()
            ),
            Err(_) => tr!(
                safety,
                "No signing keys in this build: it trusts no update data."
            )
            .into(),
        };
        page = page
            .child(Self::upd_section(
                SENT,
                tr!("What is sent"),
                Self::upd_card(vec![
                    div()
                        .font_family(theme::MONO_FONT)
                        .text_size(px(size::UI_SECONDARY))
                        .text_color(c(color::TEXT_SECONDARY))
                        .child(page_text(SENT, what_is_sent()))
                        .into_any_element(),
                ]),
            ))
            .child(Self::upd_section(
                KEYS,
                tr!(ctx = "updates page", "Signing keys"),
                Self::upd_card(vec![
                    div()
                        .font_family(theme::MONO_FONT)
                        .text_size(px(size::UI_SECONDARY))
                        .text_color(c(color::TEXT_SECONDARY))
                        .child(page_text(KEYS, keys))
                        .into_any_element(),
                ]),
            ));

        // BUG-110: the scroll position lives in `updates_scroll` (as on Settings), which also draws the scrollbar.
        self.updates_scroll.wrap(
            div()
                .id("updates-page")
                .size_full()
                .overflow_y_scroll()
                .bg(c(color::TERMINAL))
                .flex()
                .justify_center()
                .items_start() // BUG-098: the page keeps its own height, so it scrolls
                .text_size(px(size::UI_TEXT))
                .child(page),
        )
    }

    /// The "Available" card (owner report: the actions come right after the title and the verification line, before
    /// the notes, so the install button is on screen; long notes fold to [`crate::updates::NOTES_PREVIEW`] lines).
    /// Tab order follows: Check now, the actions, "Show all notes", "Full notes on the web".
    #[cfg(feature = "update-checker")]
    fn updates_offer_rows(
        &self,
        f: &myxterm_update::check::Found,
        cx: &mut Context<Self>,
    ) -> Vec<gpui::AnyElement> {
        let r = &f.verified.release;
        let u = &self.upd;
        let security = r.severity.is_high() || u.offer().is_some_and(|o| o.installed_unsafe);
        let failed_here = u.state.decisions.failed.contains(&r.version.to_string());
        let layout = crate::updates::offer_rows(
            security,
            failed_here,
            r.notes.lines().count(),
            r.notes_url.is_some(),
            u.notes_expanded,
        );
        layout
            .into_iter()
            .enumerate()
            .map(|(i, row)| match row {
                OfferRow::Title => self.updates_offer_title(i, f),
                OfferRow::Security => {
                    let mut line = tr!(
                        safety,
                        "Security update, severity {severity}.",
                        severity = severity_word(r.severity)
                    );
                    if !r.advisories.is_empty() {
                        line.push(' ');
                        line.push_str(&r.advisories.join("; "));
                    }
                    if u.offer().is_some_and(|o| o.installed_unsafe) {
                        line.push(' ');
                        line.push_str(tr!(
                            safety,
                            "This version has a known security issue. Nothing will restart unless you choose it."
                        ));
                    }
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .text_color(c(color::WARN))
                        .child(icon("lock", 14.0, color::WARN))
                        .child(list_text(OFFER, i, line))
                        .into_any_element()
                }
                // M5: rolled back here; reported (security releases keep the indicator), installed only after a click.
                OfferRow::FailedHere => div()
                    .text_color(c(color::WARN))
                    .child(list_text(OFFER, i, tr!(
                        safety,
                        "{version} failed to start on this computer and was rolled back.",
                        version = r.version
                    )))
                    .into_any_element(),
                OfferRow::Actions => self.updates_offer_actions(i, f, failed_here, cx),
                OfferRow::Notes {
                    shown,
                    total,
                    toggle,
                } => {
                    // Signed plain text only; never HTML or remote content.
                    let mut notes = div().flex().flex_col().gap_1().text_color(c(color::TEXT));
                    for (n, l) in r.notes.lines().take(shown).enumerate() {
                        let line = list_text(OFFER, i, l.to_string()).nth(n);
                        notes = notes.child(div().min_h(px(16.0)).child(line));
                    }
                    let expanded = u.notes_expanded;
                    notes
                        .when(toggle, |d| {
                            d.child(
                                focusable_flat(div().id("upd-notes-toggle"))
                                    .mt_1()
                                    .px_1()
                                    .rounded(px(size::R_SM))
                                    .cursor_pointer()
                                    .text_color(c(color::ACCENT))
                                    .hover(|s| s.bg(c(color::HOVER)))
                                    .on_click(cx.listener(|ws, _, _, cx| {
                                        ws.upd.notes_expanded = !ws.upd.notes_expanded;
                                        cx.notify();
                                    }))
                                    .child(if expanded {
                                        tr!("Show fewer notes").to_string()
                                    } else {
                                        trn!(
                                            n = total,
                                            one = "Show all notes ({n} line)",
                                            other = "Show all notes ({n} lines)"
                                        )
                                    }),
                            )
                        })
                        .into_any_element()
                }
                OfferRow::NotesUrl => {
                    let url = r.notes_url.as_ref().map(|u| u.to_string()).unwrap_or_default();
                    let s = url.clone();
                    focusable_flat(div().id("upd-notes-url"))
.px(px(4.0))
.mx(px(-4.0))
                        .cursor_pointer()
                        .text_color(c(color::ACCENT))
                        .on_click(cx.listener(move |_, _, _, cx| {
                            // A drag over it selects.
                            if !crate::select_text::in_use(OFFER, cx) {
                                crate::offline::open_own(&s, cx)
                            }
                        }))
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .text_color(c(color::TEXT_SECONDARY))
                                .child(list_text(OFFER, i, tr!("Full notes on the web:")).link()),
                        )
                        .child(div().min_w_0().child(list_text(OFFER, i, url).link()))
                        .into_any_element()
                }
            })
            .collect()
    }

    /// Version, release date, size, and the verification line. `i`: which row of the card, as in
    /// [`Self::updates_offer_actions`].
    #[cfg(feature = "update-checker")]
    fn updates_offer_title(&self, i: usize, f: &myxterm_update::check::Found) -> gpui::AnyElement {
        let r = &f.verified.release;
        let u = &self.upd;
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .text_size(px(16.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(c(color::TEXT))
                    .child(list_text(OFFER, i, format!("{} {}", about::NAME, r.version))),
            )
            .child(div().text_color(c(color::TEXT_SECONDARY)).child(list_text(OFFER, i, {
                let date = myxterm_update::metadata::rfc3339(r.date)
                    .get(..10)
                    .unwrap_or_default()
                    .to_string();
                match f.target() {
                    Some(t) => tr!(
                        "Released {date} · you have {have} · download {size}",
                        date = date,
                        have = about::version(),
                        size = size_text(t.size)
                    ),
                    None => tr!(
                        "Released {date} · you have {have}",
                        date = date,
                        have = about::version()
                    ),
                }
            })))
            .child(
                div()
                    .text_size(px(size::UI_SECONDARY))
                    .text_color(c(color::OK))
                    .child(list_text(OFFER, i, tr!(
                        safety,
                        "Signed by the MyXterm release key …{key} · verified {when} · source: {source}",
                        key = f.verified.signer.short,
                        when = u
                            .state
                            .offer
                            .as_ref()
                            .map(|o| local_time(o.verified_at))
                            .unwrap_or_default(),
                        source = f.source
                    ))),
            )
            .into_any_element()
    }

    /// The card's actions by install type (unchanged rules: only a copy that installs itself downloads; a package
    /// manager's copy shows its command; a version that failed to start here offers only "Try again").
    #[cfg(feature = "update-checker")]
    fn updates_offer_actions(
        &self,
        i: usize,
        f: &myxterm_update::check::Found,
        failed_here: bool,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let r = &f.verified.release;
        let u = &self.upd;
        // The same answer as `updates_download` gives, so no button is shown that would do nothing (BUG-311).
        let method = crate::updates::method_when(f.method(&u.kind), u.elevated);
        let mut actions = div().flex().flex_wrap().items_center().gap_2();
        if failed_here {
            let v = r.version.to_string();
            return actions
                .child(
                    Self::button_kind(
                        "upd-retry",
                        "refresh",
                        tr!(ctx = "updates page", "Try again"),
                        ButtonKind::Secondary,
                    )
                    .on_click(cx.listener(move |ws, _, _, cx| {
                        ws.upd.retry(&v);
                        cx.notify();
                    })),
                )
                .into_any_element();
        }
        let skip_label = if u.offer().is_some_and(|o| o.security_relevant()) {
            tr!("Mute for 7 days")
        } else {
            tr!("Skip this version")
        };
        match &method {
            Method::SelfReplace | Method::MsiAfterQuit => {
                let ready = matches!(u.phase, Phase::Ready { .. });
                actions = actions
                    .when(!ready, |d| {
                        d.child(
                            Self::button_kind(
                                "upd-install-quit",
                                "arrow-down",
                                crate::updates::install_label(),
                                ButtonKind::Primary,
                            )
                            .on_click(cx.listener(|ws, _, _, cx| ws.updates_download(None, cx))),
                        )
                    })
                    .when(ready, |d| {
                        d.child(
                            Self::button_kind(
                                "upd-restart",
                                "",
                                tr!("Restart now…"),
                                ButtonKind::Secondary,
                            )
                            .on_click(cx.listener(|ws, _, w, cx| ws.updates_download(Some(w), cx))),
                        )
                    });
            }
            Method::NotifyOnly { .. } => {
                if let Some(cmd) = myxterm_update::target::notify_command(&u.kind, f.target()) {
                    let copy = cmd.clone();
                    actions = actions
                        .child(
                            div()
                                .px_2()
                                .py_1()
                                .rounded(px(size::R_SM))
                                .bg(c(color::APP))
                                .font_family(theme::MONO_FONT)
                                .child(list_text(OFFER, i, cmd)),
                        )
                        .child(
                            Self::button_kind(
                                "upd-copy-cmd",
                                "copy",
                                tr!("Copy command"),
                                ButtonKind::Primary,
                            )
                            .on_click(cx.listener(
                                move |_, _, _, cx| {
                                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                        copy.clone(),
                                    ))
                                },
                            )),
                        );
                }
            }
            Method::Managed(why) | Method::Blocked(why) => {
                actions = actions.child(
                    div()
                        .text_color(c(color::TEXT_SECONDARY))
                        .child(list_text(OFFER, i, *why)),
                );
            }
        }
        if crate::updates::offers_browser(&u.kind, &f.method(&u.kind), u.elevated)
            && let Ok((url, _)) = f.download_url(&u.policy)
        {
            let s = url.to_string();
            actions = actions.child(
                Self::button_kind(
                    "upd-open-download",
                    "",
                    tr!("Download in the browser"),
                    ButtonKind::Secondary,
                )
                .tooltip(crate::files_panel::tip(
                    crate::offline::own_link_tip(&s),
                    &[],
                ))
                .on_click(cx.listener(move |_, _, _, cx| crate::offline::open_own(&s, cx))),
            );
        }
        actions
            .child(
                Self::button_kind("upd-skip", "", skip_label, ButtonKind::Ghost).on_click(
                    cx.listener(|ws, _, _, cx| {
                        ws.upd.skip();
                        cx.notify();
                    }),
                ),
            )
            .child(
                Self::button_kind(
                    "upd-later-day",
                    "clock",
                    tr!("Remind me tomorrow"),
                    ButtonKind::Ghost,
                )
                .on_click(cx.listener(|ws, _, _, cx| {
                    ws.upd.remind_later(Snooze::Day);
                    cx.notify();
                })),
            )
            .child(
                Self::button_kind("upd-later-week", "", tr!("In a week"), ButtonKind::Ghost)
                    .on_click(cx.listener(|ws, _, _, cx| {
                        ws.upd.remind_later(Snooze::Week);
                        cx.notify();
                    })),
            )
            .into_any_element()
    }

    /// The restart / revert sheet (DES-002 §5.4). Enter = install (or revert) when I quit; restart needs a click or
    /// Tab + Space; Esc cancels. Lists live sessions with PROD flagged; an open session editor disables restart.
    pub(super) fn updates_sheet(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let sheet = self.upd_sheet.as_ref()?;
        let tabs: Vec<usize> = (0..self.tabs.len()).collect();
        let mut live = self.live_in(&tabs, cx);
        // PROD first: the list is cut after a few hosts.
        live.sort_by_key(|p| !crate::close_sheet::is_prod(p.env.as_deref()));
        let n = live.len();
        let prod_n = live
            .iter()
            .filter(|p| p.env.as_deref().is_some_and(myxterm_sessions::is_prod_env))
            .count();
        let text = crate::close_sheet::sheet(&crate::close_sheet::Scope::Quit, &live);
        // BUG-064: tunnels, transfers and file operations stop too; the sheet says so.
        let sharing = self.quit_work(cx);
        let work = sharing.phrase();
        let editing = self.editor.is_some();
        let revert = sheet.mode == SheetMode::Revert;
        let setting = sheet.mode == SheetMode::Settings;
        // A setting can wait; a transfer that is cut off starts again from nothing.
        let copying = setting && sharing.transfers + sharing.operations > 0;
        let unsaved = editing || copying;
        let quit_label = match sheet.mode {
            SheetMode::Revert => tr!(button, "Revert when I quit"),
            SheetMode::Install => tr!(button, "Install when I quit"),
            SheetMode::Settings => tr!(button, ctx = "restart sheet", "Later"),
        };
        // Its default: Enter, and the primary button.
        let default = if setting {
            SheetButton::Cancel
        } else {
            SheetButton::InstallOnQuit
        };
        let runs = self.runs_in(&tabs, cx);
        // What a restart for a setting installs or takes back on its way (TAB_LOOK_R1: no surprise version).
        let version = setting.then(|| self.restart_version_note()).flatten();
        // PRODUCTION is the plate's word: English in every language (it is a value, not part of the translation).
        let production = "PRODUCTION"; // l10n: not-ui the PROD plate's word
        let restart_label = match (n, prod_n, revert) {
            (0, _, true) => tr!(button, ctx = "restart sheet", "Revert now").to_string(),
            (0, _, false) => tr!(button, ctx = "restart sheet", "Restart now").to_string(),
            (_, 0, true) => trn!(
                safety,
                n = n,
                one = "Revert now and close {n} session",
                other = "Revert now and close {n} sessions"
            ),
            (_, 0, false) => trn!(
                safety,
                n = n,
                one = "Restart now and close {n} session",
                other = "Restart now and close {n} sessions"
            ),
            (_, p, true) => trn!(
                safety,
                n = n,
                one = "Revert now and close {n} session ({p} {production})",
                other = "Revert now and close {n} sessions ({p} {production})",
                p = p,
                production = production
            ),
            (_, p, false) => trn!(
                safety,
                n = n,
                one = "Restart now and close {n} session ({p} {production})",
                other = "Restart now and close {n} sessions ({p} {production})",
                p = p,
                production = production
            ),
        };
        let focus = sheet.focus;
        // The sheet owns its keyboard (Tab, Space, Enter, Esc): its buttons take no focus of their own, so the ring
        // drawn here is always the button Space would press.
        let ring =
            |b: SheetButton, id: &'static str, label: gpui::SharedString, kind: ButtonKind| {
                Self::button_kind(id, "", label, kind)
                    .debug_selector(move || id.into())
                    .tab_index(-1)
                    .when(focus == b, |d| d.shadow(theme::focus_ring()))
            };
        let mut hosts = div().flex().flex_col().gap_1();
        for (i, h) in text.hosts.iter().enumerate() {
            hosts = hosts.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .min_w_0()
                    .overflow_hidden()
                    .child(
                        div()
                            .w(px(44.0))
                            .flex_none()
                            .when_some(h.env.as_deref(), |d, e| d.child(env_plate(e, true))),
                    )
                    .child(hop_chain_of(
                        &h.address,
                        h.jump.as_deref(),
                        color::TEXT,
                        |n, text| select_text(SHEET, 1 + i * 100 + n, text).into_any_element(),
                    )),
            );
        }
        if text.more > 0 {
            hosts = hosts.child(
                div()
                    .pl(px(52.0))
                    .text_color(c(color::TEXT_TERTIARY))
                    .child(page_text(SHEET, tr!("and {n} more", n = text.more))),
            );
        }
        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(theme::scrim())
                .occlude()
                .child(
                    div()
                        .track_focus(&self.close_focus)
                        .key_context("UpdateSheet")
                        .on_key_down(cx.listener(move |ws, ev: &KeyDownEvent, window, cx| {
                            let k = &ev.keystroke;
                            let key = if k.key == "tab" && k.modifiers.shift {
                                "shift-tab"
                            } else {
                                k.key.as_str()
                            };
                            let a = if setting {
                                crate::updates::settings_sheet_key(key, focus, !unsaved)
                            } else {
                                crate::updates::sheet_key(key, focus, !unsaved)
                            };
                            if a != SheetAction::Nothing {
                                ws.sheet_act(a, window, cx);
                                cx.stop_propagation();
                                return;
                            }
                            // Ctrl+C without a selection copies the whole sheet, as in every question.
                            let view = cx.entity_id();
                            if crate::select_text::box_key(view, SHEET, ev, window, cx) {
                                cx.stop_propagation();
                            }
                        }))
                        .w(px(520.0))
                        .max_w(gpui::relative(0.92))
                        .p_4()
                        .bg(c(color::SURFACE))
                        .border_1()
                        .border_color(c(if prod_n > 0 { color::PROD } else { color::SEPARATOR_STRONG }))
                        .rounded(px(size::R_XL))
                        .shadow(theme::elevation(3))
                        .flex()
                        .flex_col()
                        .gap_3()
                        .child(
                            div()
                                .text_size(px(14.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(c(color::TEXT))
                                .child(select_text(SHEET, 0, match (n, revert) {
                                    (0, true) => {
                                        tr!(safety, "Reverting stops what is running").to_string()
                                    }
                                    // Only an update is waiting, or the session editor is open.
                                    (0, false) if setting && work.is_empty() && runs == 0 => {
                                        tr!(safety, "Restart MyXterm?").to_string()
                                    }
                                    (0, false) => {
                                        tr!(safety, "Restarting stops what is running").to_string()
                                    }
                                    (_, true) => trn!(
                                        safety,
                                        n = n,
                                        one = "Reverting will close {n} session",
                                        other = "Reverting will close {n} sessions"
                                    ),
                                    (_, false) => trn!(
                                        safety,
                                        n = n,
                                        one = "Restarting will close {n} session",
                                        other = "Restarting will close {n} sessions"
                                    ),
                                })),
                        )
                        .child(hosts)
                        .when(n > 0 && !text.tail.is_empty(), |d| {
                            d.child(div().text_color(c(color::TEXT_SECONDARY)).child(page_text(SHEET, text.tail.clone())))
                        })
                        .when(!work.is_empty(), |d| {
                            d.child(div().text_color(c(color::WARN)).child(page_text(SHEET, tr!(safety, "Also stops: {stops}.", stops = work))))
                        })
                        .when(runs > 0, |d| {
                            d.child(div().text_color(c(color::WARN)).child(page_text(
                                SHEET,
                                crate::close_sheet::runs_cancelled(runs),
                            )))
                        })
                        .when(n > 0 && setting, |d| {
                            d.child(div().text_color(c(color::TEXT_SECONDARY)).child(page_text(SHEET,
                                if self.wsp.apart {
                                    tr!(safety, "A session cannot survive the restart: it is disconnected.")
                                } else {
                                    tr!(
                                        safety,
                                        "A session cannot survive the restart: it is disconnected. Its tab comes back not connected and waits for Connect; nothing connects by itself."
                                    )
                                },
                            )))
                        })
                        .when(n > 0 && !setting, |d| {
                            d.child(div().text_color(c(color::TEXT_SECONDARY)).child(page_text(SHEET, tr!(
                                    safety,
                                    "Sessions will be closed, not suspended. They reopen as cold tabs; nothing reconnects by itself."
                                ))))
                        })
                        .when_some(version, |d, v| {
                            d.child(
                                div()
                                    .debug_selector(|| "restart-version".into())
                                    .text_color(c(color::WARN))
                                    .child(v),
                            )
                        })
                        .when(revert, |d| {
                            d.child(div().text_color(c(color::TEXT_SECONDARY)).child(page_text(SHEET, tr!(
                                    safety,
                                    "Reverting restores the session store from the snapshot taken before the update: changes made since then are lost unless you export them first."
                                ))))
                        })
                        .when(copying, |d| {
                            d.child(div().text_color(c(color::WARN)).child(page_text(SHEET, tr!(
                                    safety,
                                    "Files are being transferred: let that finish, or cancel it, before restarting."
                                ))))
                        })
                        .when(editing, |d| {
                            d.child(div().text_color(c(color::WARN)).child(page_text(SHEET, tr!(
                                    safety,
                                    "The session editor has unsaved changes: save or close it before restarting."
                                ))))
                        })
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .justify_end()
                                .gap_2()
                                .when(!setting, |d| {
                                    d.child(
                                        ring(
                                            SheetButton::Cancel,
                                            "upd-sheet-cancel",
                                            tr!(button, ctx = "restart sheet", "Cancel").into(),
                                            SHEET_CANCEL,
                                        )
                                        .on_click(cx.listener(|ws, _, window, cx| {
                                            ws.sheet_act(SheetAction::Cancel, window, cx)
                                        })),
                                    )
                                })
                                .when(!unsaved, |d| {
                                    d.child(
                                        ring(
                                            SheetButton::RestartNow,
                                            "upd-sheet-restart",
                                            restart_label.clone().into(),
                                            ButtonKind::Danger,
                                        )
                                        .on_click(cx.listener(|ws, _, window, cx| {
                                            ws.sheet_act(SheetAction::RestartNow, window, cx)
                                        })),
                                    )
                                })
                                .child(
                                    ring(
                                        default,
                                        "upd-sheet-quit",
                                        quit_label.into(),
                                        ButtonKind::Primary,
                                    )
                                    .on_click(cx.listener(move |ws, _, window, cx| {
                                        let a = if setting {
                                            SheetAction::Cancel
                                        } else {
                                            SheetAction::InstallOnQuit
                                        };
                                        ws.sheet_act(a, window, cx)
                                    })),
                                ),
                        )
                        .child(
                            div()
                                .text_size(px(size::CAPTION))
                                .text_color(c(color::TEXT_TERTIARY))
                                .child(if setting {
                                    tr!("↩ or esc: later · tab, then space to restart")
                                } else if revert {
                                    tr!(
                                        "↩ reverts when you quit · tab, then space to revert now · esc cancels"
                                    )
                                } else {
                                    tr!(
                                        "↩ installs when you quit · tab, then space to restart · esc cancels"
                                    )
                                }),
                        ),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::super::hosts_ui_tests::{in_profile, open};
    use super::*;
    use crate::select_text::testing::mark_and_copy;

    // The App Store edition has no such page.
    #[cfg(feature = "update-checker")]
    #[test]
    fn texts_of_the_page_can_be_selected_and_copied() {
        in_profile("workspace::update_view::tests::selected_child");
    }

    /// The version, the notes and the link to them; the link opens by a click, not at the end of a drag.
    #[cfg(feature = "update-checker")]
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by texts_of_the_page_can_be_selected_and_copied"]
    fn selected_child(cx: &mut gpui::TestAppContext) {
        use myxterm_update::{check, metadata, url::HttpsUrl, verify, version};
        let (ws, cx) = open(cx, 0);
        cx.simulate_resize(gpui::size(px(1200.0), px(2400.0)));
        let url = "https://example.org/notes";
        let release = metadata::Release {
            channel: metadata::Channel::Stable,
            version: version::parse("9.8.7").expect("version"),
            date: 0,
            expires: 0,
            notes: "First note\n\nSecond note".into(),
            notes_url: Some(HttpsUrl::parse(url).expect("url")),
            severity: metadata::Severity::None,
            advisories: Vec::new(),
            min_safe_version: None,
            x_server_stop: None,
            targets: Default::default(),
            provenance: None,
        };
        let signer = verify::Signer {
            fingerprint: "f".into(),
            short: "f".into(),
            seq: 1,
        };
        let found = check::Found {
            verified: verify::Verified {
                release,
                signer,
                new_key_state: None,
                trusted_comment: String::new(),
            },
            metadata: Vec::new(),
            signature: String::new(),
            source: "example.org".into(),
            target_id: None,
            failed_here: false,
        };
        ws.update_in(cx, |ws, window, cx| {
            ws.upd.found = Some(std::boxed::Box::new(found));
            ws.open_updates(window, cx);
        });
        for text in ["MyXterm 9.8.7", "First note", "Second note", url] {
            assert_eq!(mark_and_copy(text, cx), text);
        }
        assert_eq!(cx.opened_url(), None, "a drag is no click");
    }

    #[test]
    fn the_restart_sheet_can_be_copied() {
        in_profile("workspace::update_view::tests::sheet_child");
    }

    /// A marked text, and with nothing marked all of the sheet.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by the_restart_sheet_can_be_copied"]
    fn sheet_child(cx: &mut gpui::TestAppContext) {
        let (ws, cx) = open(cx, 0);
        ws.update_in(cx, |ws, window, cx| {
            ws.upd_sheet = Some(UpdateSheet {
                mode: SheetMode::Revert,
                focus: SheetButton::InstallOnQuit,
            });
            window.focus(&ws.close_focus, cx);
            cx.notify();
        });
        let title = "Reverting stops what is running";
        assert_eq!(mark_and_copy(title, cx), title);
        cx.simulate_keystrokes(crate::platform::key("cmd-c", "ctrl-c"));
        let all = cx.read_from_clipboard().and_then(|c| c.text());
        let all = all.expect("copied");
        assert!(
            all.starts_with(title) && all.contains("session store"),
            "{all}"
        );
        assert!(
            ws.read_with(cx, |ws, _| ws.upd_sheet.is_some()),
            "still open"
        );
    }
}
