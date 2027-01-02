//! Settings > Backups (APP-104): the history of `myxterm-backup` as a card, the automatic snapshots, a restore prepared
//! for the next start, "Restart now", and the bar that offers a backup when the saved sessions can't be read or are gone.
//!
//! Every file is read and written off the interface's thread. No snapshot blocks or asks anything: a failure is said on
//! this page only. A restore replaces nothing now; `main` applies it at the next start, before a settings file is read.

use super::*;
use myxterm_backup::{Contents, History, Item, Reason, Snapshot, Start};
use myxterm_sessions::env_labels::{self, EnvLabels};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The start is over before the first snapshot reads the disk.
const AFTER_START: Duration = Duration::from_secs(3);
/// Changes are kept at most this often.
const EVERY: Duration = Duration::from_secs(30 * 60);
/// Rows shown before "Show all".
const SHOWN: usize = 10;

/// "Restart now": only what comes out of the quit guard restarts, and a cancelled one is forgotten.
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Restart {
    #[default]
    No,
    /// The quit guard asks about live sessions or changed files.
    Asked,
    /// The app quits now, and starts again.
    Going,
}

impl Restart {
    /// The app quits because the guard let it.
    pub(super) fn go(&mut self) {
        if *self == Restart::Asked {
            *self = Restart::Going;
        }
    }

    pub(super) fn going(self) -> bool {
        self == Restart::Going
    }
}

#[derive(Default)]
pub(crate) struct Backups {
    items: Vec<Item>,
    damaged: usize,
    list_error: Option<String>,
    loaded: bool,
    loading: bool,
    /// Something changed while the list was read.
    again: bool,
    /// A restore waits for the next start; when its snapshot was made, if that can be read.
    waiting: Option<Option<u64>>,
    show_all: bool,
    /// The last outcome: (text, is an error).
    notice: Option<(String, bool)>,
    /// The last snapshot nobody asked for failed.
    failed: Option<String>,
    /// `myxterm_paths::store::saves()` as last seen.
    saves: u64,
    timer: bool,
    pub(super) restart: Restart,
    /// The saved sessions couldn't be read, or their file is gone: the newest backup that has some.
    rescue: Option<Box<Snapshot>>,
}

/// The history of this profile. `None`: demo mode, read-only media, no data folder; in tests, anything but the
/// throw-away profile.
fn history() -> Option<History> {
    if std::env::var_os("MYXTERM_DEMO").is_some() || myxterm_sessions::data_writable().is_err() {
        return None;
    }
    let data = myxterm_sessions::data_dir()?;
    #[cfg(test)]
    {
        let own = std::env::var_os("MYXTERM_TEST_PROFILE").map(PathBuf::from)?;
        if !data.starts_with(own) {
            return None;
        }
    }
    Some(History::new(&data, crate::about::version()))
}

/// Starts MyXterm again, after everything of this run is written.
pub(super) fn start_again() {
    #[cfg(test)]
    tests::RESTARTS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    #[cfg(not(test))]
    if let Err(e) = crate::updates::relaunch() {
        eprintln!("myxterm: couldn't start again: {e}"); // l10n: not-ui stderr log
    }
}

pub(crate) fn when(t: u64) -> String {
    i64::try_from(t)
        .ok()
        .and_then(|t| jiff::Timestamp::from_second(t).ok())
        .map(|t| {
            t.to_zoned_datetime(jiff::tz::TimeZone::system())
                .strftime("%Y-%m-%d %H:%M")
                .to_string()
        })
        .unwrap_or_default()
}

/// The button under a list that is cut to its first rows.
pub(super) fn show_label(all: bool, n: usize) -> String {
    if all {
        tr!("Show fewer").into()
    } else {
        tr!("Show all ({n})", n = n)
    }
}

fn reason_text(r: Reason) -> &'static str {
    match r {
        Reason::Automatic => tr!(ctx = "why a backup was made", "Automatic"),
        Reason::BeforeImport => tr!(ctx = "why a backup was made", "Before an import"),
        Reason::BeforeRestore => tr!(ctx = "why a backup was made", "Before a restore"),
        Reason::BeforeSync => tr!(ctx = "why a backup was made", "Before a sync"),
        Reason::Manual => tr!(ctx = "why a backup was made", "Backed up by you"),
    }
}

/// "12 sessions, 3 tunnels, settings"; what isn't in the backup isn't named.
fn contents_text(c: &Contents) -> String {
    let mut out = Vec::new();
    if let Some(n) = c.sessions {
        out.push(trn!(
            ctx = "backup contents",
            n = n,
            one = "{n} session",
            other = "{n} sessions"
        ));
    }
    if let Some(n) = c.tunnels {
        out.push(trn!(
            ctx = "backup contents",
            n = n,
            one = "{n} tunnel",
            other = "{n} tunnels"
        ));
    }
    if let Some(n) = c.snippets {
        out.push(trn!(
            ctx = "backup contents",
            n = n,
            one = "{n} snippet",
            other = "{n} snippets"
        ));
    }
    if let Some(n) = c.workspaces {
        out.push(trn!(
            ctx = "backup contents",
            n = n,
            one = "{n} workspace",
            other = "{n} workspaces"
        ));
    }
    if let Some(n) = c.labels {
        out.push(trn!(
            ctx = "backup contents",
            n = n,
            one = "{n} environment label",
            other = "{n} environment labels"
        ));
    }
    if c.settings {
        out.push(tr!(ctx = "backup contents", "settings").into());
    }
    out.join(", ")
}

/// The newest backup with sessions this version can open.
fn newest_with_sessions(items: &[Item]) -> Option<Box<Snapshot>> {
    items
        .iter()
        .filter(|i| i.contents.sessions.is_some_and(|n| n > 0))
        .find_map(|i| Snapshot::read(&i.path).ok().filter(readable).map(Box::new))
}

/// Whether this version can open the sessions in it (a backup without any is fine).
fn readable(s: &Snapshot) -> bool {
    s.text("sessions.toml")
        .is_none_or(|t| myxterm_sessions::sessions_in(t).is_some())
}

/// A backup out of a file: what was agreed to about the folders' logins isn't taken over (SESS-002). A file can say that it
/// is from this computer, but nobody can check that, so it always counts as one from another. Sessions that can't be read
/// stay as they are here: [`readable`] refuses them. With whether there is a folder with a sign-in in it.
fn from_elsewhere(s: Snapshot) -> (Snapshot, bool) {
    const NAME: &str = "sessions.toml";
    let folders = s
        .text(NAME)
        .is_some_and(myxterm_sessions::has_folder_sign_in);
    match s.text(NAME).and_then(myxterm_sessions::without_agreements) {
        Some(text) => (s.with_text(NAME, text), folders),
        None => (s, folders),
    }
}

/// The sessions that are PROD now and would have no PROD guards after the restore.
fn prod_lost(now: &[Entry], s: &Snapshot) -> usize {
    let next = s
        .text("sessions.toml")
        .and_then(myxterm_sessions::sessions_in);
    let labels = s
        .text("environments.toml")
        .and_then(|t| EnvLabels::from_toml(t).ok());
    env_labels::guards_lost(now, next.as_deref().unwrap_or(now), labels.as_ref())
}

/// The question before a restore is prepared. `file`: it came from a file, not from this computer's history; `asks_again`:
/// folders in it have a login, which each session is asked about anew ([`from_elsewhere`]).
fn restore_card(s: &Snapshot, file: bool, asks_again: bool, prod: usize) -> sidebar_tree::Confirm {
    let mut lines = vec![
        tr!(
            safety,
            "In it: {contents}. These replace what you have now; anything else stays.",
            contents = contents_text(&s.contents())
        ),
        tr!(
            safety,
            "Saved passwords, keys, known host keys and what AI agents may do stay as they are."
        )
        .into(),
        tr!(
            safety,
            "Nothing changes now: it happens when MyXterm starts next. The state before it is kept as a backup first."
        )
        .into(),
    ];
    if asks_again {
        lines.push(
            tr!(
                safety,
                "Which sessions may use the login of their folder isn't taken from the file: MyXterm asks again before the first use."
            )
            .into(),
        );
    }
    if file {
        lines.push(
            tr!(
                safety,
                "Restore only a file you trust: a backup can hold commands and programs that MyXterm runs."
            )
            .into(),
        );
    }
    if prod > 0 {
        lines.push(trn!(
            safety,
            n = prod,
            one = "{n} session that is PROD now loses its PROD guards.",
            other = "{n} sessions that are PROD now lose their PROD guards."
        ));
    }
    sidebar_tree::Confirm {
        title: tr!(
            safety,
            "Restore the backup of {date}?",
            date = when(s.created)
        ),
        lines,
        prod,
        button: tr!(button, "Restore at next start").into(),
        alt: None,
        action: sidebar_tree::ConfirmAction::Restore(Box::new(s.clone())),
        at: sidebar_tree::Stop::Cancel,
    }
}

/// What the start did with a prepared restore: (text, is a problem).
fn start_text(s: &Start) -> Option<(String, bool)> {
    match s {
        Start::Nothing => None,
        Start::Restored(r) => {
            let mut text = tr!(
                "Restored from the backup of {date}. The state before it is kept under Settings > Backups.",
                date = when(r.created)
            );
            if r.root_passwords > 0 {
                text.push(' ');
                text.push_str(tr!(
                    "The root passwords chosen in its sessions were left out: choose them again where you need them."
                ));
            }
            Some((text, false))
        }
        Start::NotAlone => Some((
            tr!(
                "The backup was not restored: another MyXterm is running. Close every MyXterm, then start it again; the restore still waits."
            )
            .into(),
            true,
        )),
        Start::Failed(e) => Some((
            tr!(
                "The backup was not restored: {e}. See Settings > Backups.",
                e = e
            ),
            true,
        )),
    }
}

impl Workspace {
    /// In `new`: says what the start did, then looks after the first frame whether sessions are missing, and takes the
    /// first snapshot.
    pub(super) fn backups_at_start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.backups.saves = myxterm_paths::store::saves();
        let start = crate::RESTORED.lock().map_or(Start::Nothing, |mut s| {
            std::mem::replace(&mut *s, Start::Nothing)
        });
        self.say_start(&start, cx);
        cx.on_next_frame(window, |ws, _, cx| ws.backups_first_frame(cx));
    }

    fn say_start(&mut self, start: &Start, cx: &mut Context<Self>) {
        match start_text(start) {
            Some((text, false)) => self.push_lasting_toast(text, cx),
            Some((text, true)) => {
                self.data_notice = Some(match self.data_notice.take() {
                    Some(b) => format!("{b} {text}"),
                    None => text,
                });
            }
            None => {}
        }
    }

    fn backups_first_frame(&mut self, cx: &mut Context<Self>) {
        let Some(h) = history() else { return };
        let unreadable = self.store.is_none();
        let look = cx.background_spawn(async move {
            let profile = h.dir();
            let missing = profile
                .parent()
                .is_some_and(|p| !p.join("sessions.toml").exists());
            (unreadable || missing)
                .then(|| {
                    let (items, _) = h.list(&[]).ok()?;
                    newest_with_sessions(&items)
                })
                .flatten()
        });
        cx.spawn(async move |this, cx| {
            let found = look.await;
            let _ = this.update(cx, |ws, cx| {
                if found.is_some() {
                    ws.backups.rescue = found;
                    ws.backups_refresh(cx);
                    cx.notify();
                }
            });
            cx.background_executor().timer(AFTER_START).await;
            let _ = this.update(cx, |ws, cx| ws.backup_by_itself(cx));
        })
        .detach();
    }

    /// Runs after every change of the workspace: a save arms one timer, and a "Restart now" the guard didn't let
    /// through is forgotten.
    pub(super) fn backups_after_change(&mut self, cx: &mut Context<Self>) {
        if self.backups.restart == Restart::Asked
            && !self.pending_quit
            && self.edits_guard.is_none()
        {
            self.backups.restart = Restart::No;
        }
        let saves = myxterm_paths::store::saves();
        if saves == self.backups.saves {
            return;
        }
        self.backups.saves = saves;
        if self.backups.timer || history().is_none() {
            return;
        }
        self.backups.timer = true;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(EVERY).await;
            let _ = this.update(cx, |ws, cx| {
                ws.backups.timer = false;
                ws.backup_by_itself(cx);
            });
        })
        .detach();
    }

    /// A snapshot nobody asked for. Not while the sessions are missing: a state without them must not push out the ones
    /// that have them.
    fn backup_by_itself(&mut self, cx: &mut Context<Self>) {
        if self.store.is_some() && self.backups.rescue.is_none() {
            self.backup(Reason::Automatic, cx, |_, _, _| {});
        }
    }

    /// Takes a snapshot off the interface's thread, then `then` with what came of it (`Ok(false)`: nothing changed
    /// since the newest one). Without a history (demo, read-only) `then` runs at once.
    fn backup(
        &mut self,
        reason: Reason,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Workspace, Result<bool, String>, &mut Context<Workspace>) + 'static,
    ) {
        let Some(h) = history() else {
            return then(self, Ok(false), cx);
        };
        let run = cx.background_spawn(async move {
            h.snapshot(reason, crate::file_list::now_secs())
                .map(|p| p.is_some())
                .map_err(|e| e.to_string())
        });
        cx.spawn(async move |this, cx| {
            let done = run.await;
            let _ = this.update(cx, |ws, cx| {
                ws.backups.failed = done.as_ref().err().cloned();
                if ws.backups.loaded {
                    ws.backups_refresh(cx);
                }
                then(ws, done, cx);
            });
        })
        .detach();
    }

    /// Keeps the present state, then imports. A snapshot that fails stops no import: Backups says so.
    pub(super) fn backup_before_import(
        &mut self,
        cx: &mut Context<Self>,
        import: impl FnOnce(&mut Workspace, &mut Context<Workspace>) + 'static,
    ) {
        self.backup(Reason::BeforeImport, cx, |ws, _, cx| import(ws, cx));
    }

    fn back_up_now(&mut self, cx: &mut Context<Self>) {
        self.backup(Reason::Manual, cx, |ws, done, cx| {
            ws.backups.notice = Some(match done {
                Ok(true) => (tr!("Backed up.").into(), false),
                Ok(false) => (
                    tr!("Nothing has changed since the newest backup.").into(),
                    false,
                ),
                Err(e) => (tr!("Not backed up: {e}.", e = e), true),
            });
            // It is said above.
            ws.backups.failed = None;
            cx.notify();
        });
    }

    /// Reads the history again. Items already known are not read twice.
    pub(super) fn backups_refresh(&mut self, cx: &mut Context<Self>) {
        let Some(h) = history() else { return };
        if self.backups.loading {
            self.backups.again = true;
            return;
        }
        self.backups.loading = true;
        let known = self.backups.items.clone();
        let read = cx.background_spawn(async move {
            let waiting = h.waiting().map(|w| w.ok().map(|s| s.created));
            (h.list(&known), waiting)
        });
        cx.spawn(async move |this, cx| {
            let (list, waiting) = read.await;
            let _ = this.update(cx, |ws, cx| {
                let b = &mut ws.backups;
                b.loading = false;
                b.loaded = true;
                b.waiting = waiting;
                match list {
                    Ok((items, damaged)) => {
                        b.items = items;
                        b.damaged = damaged;
                        b.list_error = None;
                    }
                    Err(e) => b.list_error = Some(e.to_string()),
                }
                if std::mem::take(&mut b.again) {
                    ws.backups_refresh(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn backups_say(&mut self, text: String, error: bool, cx: &mut Context<Self>) {
        self.backups.notice = Some((text, error));
        cx.notify();
    }

    /// Reads a backup, then asks before anything is prepared.
    fn restore_from(&mut self, path: PathBuf, file: bool, cx: &mut Context<Self>) {
        let read = cx.background_spawn(async move {
            Snapshot::read(&path).map(|s| match file {
                true => from_elsewhere(s),
                false => (s, false),
            })
        });
        cx.spawn(async move |this, cx| {
            let s = read.await;
            let _ = this.update(cx, |ws, cx| match s {
                Ok((s, asks_again)) => ws.ask_restore(s, file, asks_again, cx),
                Err(e) => ws.backups_say(tr!("Not restored: {e}.", e = e), true, cx),
            });
        })
        .detach();
    }

    fn ask_restore(&mut self, s: Snapshot, file: bool, asks_again: bool, cx: &mut Context<Self>) {
        if !readable(&s) {
            let text = tr!("Not restored: this version of MyXterm can't read the sessions in it.");
            return self.backups_say(text.into(), true, cx);
        }
        let prod = prod_lost(self.store.as_ref().map_or(&[], |s| s.entries()), &s);
        self.in_main(cx, move |ws, window, cx| {
            ws.ask_modal(|| restore_card(&s, file, asks_again, prod), window, cx)
        });
    }

    /// Restore pressed on the card.
    pub(super) fn stage_restore(&mut self, s: Snapshot, cx: &mut Context<Self>) {
        self.change_waiting(cx, move |h| h.stage(&s));
    }

    fn cancel_restore(&mut self, cx: &mut Context<Self>) {
        self.change_waiting(cx, |h| h.cancel_staged());
    }

    fn change_waiting(
        &mut self,
        cx: &mut Context<Self>,
        change: impl FnOnce(&History) -> Result<(), myxterm_backup::Error> + Send + 'static,
    ) {
        let Some(h) = history() else { return };
        let run = cx.background_spawn(async move { change(&h) });
        cx.spawn(async move |this, cx| {
            let done = run.await;
            let _ = this.update(cx, |ws, cx| {
                ws.backups.notice = done.err().map(|e| (tr!("Not changed: {e}.", e = e), true));
                ws.backups_refresh(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Quits through the same guard as Quit, and starts again if that goes through.
    fn restart_to_restore(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.editor.is_some() {
            let text = tr!("Save or close the session editor first, then restart.");
            self.info = Some(text.into());
            cx.notify();
            return;
        }
        self.backups.restart = Restart::Asked;
        if self.request_quit(window, cx) {
            self.leave(cx);
        }
    }

    fn export_backup(&mut self, cx: &mut Context<Self>) {
        let Some(data) = history().and_then(|h| h.dir().parent().map(Path::to_path_buf)) else {
            return;
        };
        let now = crate::file_list::now_secs();
        let take = cx.background_spawn(async move {
            Snapshot::take(&data, crate::about::version(), Reason::Manual, now)
                .and_then(|s| s.to_bytes())
        });
        cx.spawn(async move |this, cx| {
            let bytes = take.await;
            let _ = this.update(cx, |ws, cx| match bytes {
                Ok(bytes) => {
                    let day = when(now);
                    let name = format!("myxterm-backup-{}.json", day.get(..10).unwrap_or("new")); // l10n: not-ui file name
                    ws.save_as(
                        &name,
                        bytes,
                        |p| tr!("Backup exported to {path}.", path = p.display()),
                        cx,
                    );
                }
                Err(e) => ws.backups_say(tr!("Not exported: {e}.", e = e), true, cx),
            });
        })
        .detach();
    }

    fn restore_from_file(&mut self, cx: &mut Context<Self>) {
        let rx = crate::system_dialog::open_paths(
            gpui::PathPromptOptions {
                files: true,
                directories: false,
                multiple: false,
                prompt: Some(tr!("Restore from a backup file").into()),
            },
            cx,
        );
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            if let Some(path) = paths.into_iter().next() {
                let _ = this.update(cx, |ws, cx| ws.restore_from(path, true, cx));
            }
        })
        .detach();
    }

    /// The right side of the settings row.
    pub(super) fn backups_status(&self) -> String {
        let b = &self.backups;
        if history().is_none() {
            return tr!(ctx = "backup history", "Off").into();
        }
        match b.items.first() {
            _ if b.waiting.is_some() => tr!("A restore is waiting").into(),
            Some(i) => tr!("Newest: {date}", date = when(i.created)),
            None if b.loaded => tr!(ctx = "backup history", "None yet").into(),
            None => String::new(),
        }
    }

    /// The card under the row.
    pub(super) fn backups_card(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let b = &self.backups;
        let secondary = color::TEXT_SECONDARY;
        let mut card = div()
            .rounded(px(size::R_LG))
            .bg(c(color::SURFACE))
            .border_1()
            .border_color(c(color::BORDER))
            .shadow(theme::elevation(1))
            .flex()
            .flex_col();
        let row = || {
            div()
                .px_4()
                .py_2()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_x_3()
                .gap_y_1()
                .border_b_1()
                .border_color(c(color::SEPARATOR))
        };
        let say = |text: String, col| row().child(div().min_w_0().text_color(c(col)).child(text));
        if history().is_none() {
            let why = if self.demo {
                tr!("Demo mode keeps no backups.").into()
            } else {
                myxterm_sessions::data_writable()
                    .err()
                    .unwrap_or_else(|| tr!("MyXterm has no data folder.").into())
            };
            return card
                .child(say(why, secondary).border_b_0())
                .into_any_element();
        }
        if let Some(at) = &b.waiting {
            card = card.child(
                row()
                    .debug_selector(|| "backup-waiting".into())
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(220.0))
                            .text_color(c(color::TEXT))
                            .child(waiting_text(*at)),
                    )
                    .children(self.waiting_buttons("backup", cx)),
            );
        }
        if let Some(e) = &b.failed {
            let text = tr!("The last automatic backup failed: {e}.", e = e);
            card = card.child(say(text, color::PROD_TEXT));
        }
        if let Some(e) = &b.list_error {
            let text = tr!("The backups can't be listed: {e}.", e = e);
            card = card.child(say(text, color::PROD_TEXT));
        } else if !b.loaded {
            card = card.child(say(tr!("Reading the backups…").into(), secondary));
        } else if b.items.is_empty() {
            let text = tr!("No backup yet. The first one is made shortly after the start.");
            card = card.child(say(text.into(), secondary));
        }
        let shown = if b.show_all { b.items.len() } else { SHOWN };
        for (i, item) in b.items.iter().take(shown).enumerate() {
            let path = item.path.clone();
            card =
                card.child(
                    row()
                        .child(
                            div()
                                .w(px(130.0))
                                .flex_none()
                                .text_color(c(color::TEXT))
                                .child(when(item.created)),
                        )
                        .child(
                            div()
                                .w(px(150.0))
                                .flex_none()
                                .text_color(c(secondary))
                                .child(reason_text(item.reason)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(180.0))
                                .text_color(c(secondary))
                                .child(contents_text(&item.contents)),
                        )
                        .child(
                            Self::button_kind(
                                ("backup-restore", i),
                                "",
                                tr!(ctx = "backups", "Restore…"),
                                ButtonKind::Ghost,
                            )
                            .debug_selector(move || format!("backup-restore-{i}"))
                            .on_click(cx.listener(
                                move |ws, _, _, cx| ws.restore_from(path.clone(), false, cx),
                            )),
                        ),
                );
        }
        if b.items.len() > SHOWN {
            let label = show_label(b.show_all, b.items.len());
            card = card.child(
                row().child(
                    Self::button_kind("backup-all", "", label, ButtonKind::Ghost)
                        .debug_selector(|| "backup-all".into())
                        .on_click(cx.listener(|ws, _, _, cx| {
                            ws.backups.show_all = !ws.backups.show_all;
                            cx.notify();
                        })),
                ),
            );
        }
        if b.damaged > 0 {
            card = card.child(say(
                trn!(
                    n = b.damaged,
                    one = "{n} backup file is damaged or from a newer MyXterm, and isn't listed.",
                    other =
                        "{n} backup files are damaged or from a newer MyXterm, and aren't listed."
                ),
                color::WARN,
            ));
        }
        let button = |id: &'static str, label: &'static str| {
            Self::button_kind(id, "", label, ButtonKind::Secondary)
                .debug_selector(move || id.into())
        };
        let buttons = div()
            .flex()
            .flex_wrap()
            .gap_2()
            .child(
                button("backup-now", tr!("Back up now"))
                    .on_click(cx.listener(|ws, _, _, cx| ws.back_up_now(cx))),
            )
            .child(
                button("backup-export", tr!("Export backup…"))
                    .on_click(cx.listener(|ws, _, _, cx| ws.export_backup(cx))),
            )
            .child(
                button("backup-file", tr!("Restore from a file…"))
                    .on_click(cx.listener(|ws, _, _, cx| ws.restore_from_file(cx))),
            );
        let foot = div()
            .px_4()
            .py_3()
            .flex()
            .flex_col()
            .gap_2()
            .child(buttons)
            .child(
                div()
                    .text_size(px(size::UI_SECONDARY))
                    .text_color(c(secondary))
                    .child(tr!(
                        "An exported file has no passwords in it, but host names, user names, notes and snippets can be read."
                    )),
            )
            .children(b.notice.as_ref().map(|(text, err)| {
                div()
                    .text_color(c(if *err { color::PROD_TEXT } else { secondary }))
                    .child(text.clone())
            }));
        card.child(foot).into_any_element()
    }

    /// "Restart now" and "Cancel restore".
    fn waiting_buttons(&self, at: &'static str, cx: &mut Context<Self>) -> [gpui::AnyElement; 2] {
        [
            Self::button_kind(
                (at, 0usize),
                "",
                tr!(button, ctx = "backups", "Restart now"),
                ButtonKind::Secondary,
            )
            .debug_selector(move || format!("{at}-restart"))
            .on_click(cx.listener(|ws, _, window, cx| ws.restart_to_restore(window, cx)))
            .into_any_element(),
            Self::button_kind(
                (at, 1usize),
                "",
                tr!(button, "Cancel restore"),
                ButtonKind::Ghost,
            )
            .debug_selector(move || format!("{at}-cancel"))
            .on_click(cx.listener(|ws, _, _, cx| ws.cancel_restore(cx)))
            .into_any_element(),
        ]
    }

    /// The saved sessions couldn't be read, or their file is gone: the newest backup that has some, one press away.
    pub(super) fn rescue_bar(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let s = self.backups.rescue.as_ref()?;
        let text = match self.backups.waiting {
            Some(at) => waiting_text(at),
            None if self.store.is_none() => tr!(
                "Your saved sessions can't be read. The newest backup with sessions is of {date}: {contents}.",
                date = when(s.created),
                contents = contents_text(&s.contents())
            ),
            None => tr!(
                "The file with your saved sessions is gone. The newest backup with sessions is of {date}: {contents}.",
                date = when(s.created),
                contents = contents_text(&s.contents())
            ),
        };
        let bar = div()
            .debug_selector(|| "rescue-bar".into())
            .min_h(px(30.0))
            .py_1()
            .flex_none()
            .px_3()
            .flex()
            .items_center()
            .gap_2()
            .text_size(px(size::UI_SECONDARY))
            .border_b_1()
            .border_color(c(color::SEPARATOR))
            .bg(c(color::SURFACE))
            .text_color(c(color::TEXT))
            .child(icon("info", 14.0, color::TEXT_SECONDARY))
            .child(div().flex_1().min_w_0().child(text));
        let bar = if self.backups.waiting.is_some() {
            bar.children(self.waiting_buttons("rescue", cx))
        } else {
            bar.child(
                Self::button_kind(
                    "rescue-restore",
                    "",
                    tr!(ctx = "backups", "Restore…"),
                    ButtonKind::Secondary,
                )
                .debug_selector(|| "rescue-restore".into())
                .h(px(22.0))
                .on_click(cx.listener(|ws, _, _, cx| {
                    if let Some(s) = ws.backups.rescue.clone() {
                        ws.ask_restore(*s, false, false, cx);
                    }
                })),
            )
        };
        Some(
            bar.child(
                focusable_flat(div().id("rescue-close"))
                    .debug_selector(|| "rescue-close".into())
                    .size(px(22.0))
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .rounded(px(size::R_SM))
                    .cursor_pointer()
                    .hover(|s| s.bg(c(color::HOVER)))
                    .tooltip(crate::files_panel::tip(tr!(ctx = "banner", "Dismiss"), &[]))
                    .on_click(cx.listener(|ws, _, window, cx| {
                        ws.backups.rescue = None;
                        ws.refocus_active(window, cx);
                        cx.notify();
                    }))
                    .child(icon("close", 12.0, color::TEXT_TERTIARY)),
            ),
        )
    }
}

fn waiting_text(at: Option<u64>) -> String {
    match at {
        Some(t) => tr!(
            "The backup of {date} is restored when MyXterm starts next.",
            date = when(t)
        ),
        None => tr!("A restore waits for the next start, but its file can't be read.").into(),
    }
}

#[cfg(test)]
#[path = "backup_page_tests.rs"]
mod tests;
