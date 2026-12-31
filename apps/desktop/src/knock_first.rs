//! Port knocking (SSH-114): which sessions knock, and what somebody on this computer has agreed to (review
//! THREE_REQUESTS_R1 K1). A session file may come from anybody, so its row makes this computer send packets only after a
//! person has seen the host and the row here. The agreement is for that session, host, port and whole row; it is kept in
//! `knock-consent.toml` beside the settings, never in the session, a sync folder or a backup.

use super::notices::{Closed, sheet_frame};
use super::*;
use crate::auth_card::TYPE_AHEAD_GRACE;
use myxterm_l10n::tr;
use myxterm_sessions::knock::{IpKind, KnockProblem, KnockRow};
use myxterm_ssh::knock::{Family, Knock, Knocks};
use std::collections::BTreeSet;
use std::sync::{Mutex, PoisonError};

/// Most agreements kept (one per session; far above any real use).
const MAX: usize = 20_000;

#[derive(Default, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Consent {
    #[serde(default)]
    agreed: BTreeSet<String>,
}

impl Consent {
    fn path() -> Option<std::path::PathBuf> {
        // One process runs one test; none writes beside the user's settings.
        (!cfg!(test))
            .then(myxterm_paths::config_dir)?
            .map(|d| d.join("knock-consent.toml"))
    }

    /// Nothing is agreed to when the file is missing or can't be read.
    fn load() -> Consent {
        (Self::path())
            .and_then(|p| myxterm_paths::store::read(&p).ok().flatten())
            .and_then(|b| toml::from_str(std::str::from_utf8(&b).ok()?).ok())
            .unwrap_or_default()
    }

    fn save(&self) -> Result<(), String> {
        let Some(path) = Self::path() else {
            return Ok(());
        };
        let text = toml::to_string(self).map_err(|e| e.to_string())?;
        if let Some(dir) = path.parent() {
            myxterm_paths::store::ensure_private_dir(dir).map_err(|e| e.to_string())?;
        }
        myxterm_paths::store::write_atomic(&path, text.as_bytes(), false).map_err(|e| e.to_string())
    }
}

/// Read at the first session with a row.
fn with<R>(f: impl FnOnce(&mut Consent) -> R) -> R {
    static ALL: Mutex<Option<Consent>> = Mutex::new(None);
    let mut all = ALL.lock().unwrap_or_else(PoisonError::into_inner);
    f(all.get_or_insert_with(Consent::load))
}

/// The row that goes out before `e` connects. Never through another host or a proxy: the knocks would come from the wrong
/// address there.
pub(crate) fn used(e: &Entry) -> Option<&KnockRow> {
    let hops = e.jump.as_deref().is_some_and(|j| !j.trim().is_empty());
    let proxy = e.ssh.proxy.is_some() || !e.ssh.proxy_command.is_empty();
    (e.ssh.knock.as_ref()).filter(|_| e.kind == Kind::Ssh && !hops && !proxy)
}

fn key(e: &Entry, row: &KnockRow) -> String {
    row.consent_key(&e.id, &e.host, e.port.unwrap_or(22))
}

/// Whether `e` has a row to send that nobody here has agreed to.
pub(crate) fn open_question(e: &Entry) -> bool {
    used(e).is_some_and(|row| !with(|c| c.agreed.contains(&key(e, row))))
}

/// Why `e` may not connect yet: every function that makes a connection of a saved session calls this.
pub(crate) fn settled(e: &Entry) -> Result<(), String> {
    match open_question(e) {
        false => Ok(()),
        true => Err(tr!(
            safety,
            "\"{name}\" sends packets to a row of ports before it connects, and nobody has agreed to that on this computer yet: open it by hand once",
            name = e.name
        )),
    }
}

/// A person has seen the rows of these sessions, or typed them. Their older agreements go.
pub(crate) fn agree<'a>(entries: impl IntoIterator<Item = &'a Entry>) -> Result<(), String> {
    with(|c| {
        let mut changed = false;
        for e in entries.into_iter().filter(|e| !e.id.is_empty()) {
            let new = used(e).map(|row| key(e, row));
            if new.as_ref().is_some_and(|k| c.agreed.contains(k)) {
                continue;
            }
            changed |= drop_of(c, &e.id);
            if let Some(k) = new.filter(|_| c.agreed.len() < MAX) {
                changed |= c.agreed.insert(k);
            }
        }
        if changed { c.save() } else { Ok(()) }
    })
}

/// Sync or a team has pointed these sessions elsewhere.
pub(crate) fn forget(ids: &[String]) -> Result<(), String> {
    with(|c| {
        let any = ids.iter().fold(false, |any, id| drop_of(c, id) | any);
        if any { c.save() } else { Ok(()) }
    })
}

fn drop_of(c: &mut Consent, id: &str) -> bool {
    let (before, start) = (c.agreed.len(), format!("{id}|"));
    c.agreed.retain(|k| !k.starts_with(&start));
    c.agreed.len() != before
}

pub(crate) fn problem(p: &KnockProblem) -> String {
    use myxterm_sessions::knock::{MAX_KNOCKS, MAX_WAIT_MS, PAUSE_MS};
    match p {
        KnockProblem::Empty => tr!("knock first: type at least one port").into(),
        KnockProblem::TooMany => tr!("knock first: at most {n} ports", n = MAX_KNOCKS),
        KnockProblem::Port(word) => tr!(
            "knock first: `{word}` isn't a port such as 7000 or 7000/udp",
            word = word
        ),
        KnockProblem::Pause => tr!(
            "knock first: the pause is {from} to {to} ms",
            from = PAUSE_MS.start(),
            to = PAUSE_MS.end()
        ),
        KnockProblem::Wait => tr!(
            "knock first: the wait is at most {max} ms",
            max = MAX_WAIT_MS
        ),
    }
}

/// The row as the engine sends it.
pub(crate) fn knocks(row: &KnockRow) -> Result<Knocks, String> {
    let ports = row.checked().map_err(|p| problem(&p))?;
    let ports = (ports.into_iter()).map(|(p, udp)| if udp { Knock::Udp(p) } else { Knock::Tcp(p) });
    let ms = |v: u32| std::time::Duration::from_millis(v.into());
    let family = match row.only {
        None => Family::Any,
        Some(IpKind::Ipv4) => Family::V4,
        Some(IpKind::Ipv6) => Family::V6,
    };
    Knocks::new(ports.collect(), ms(row.pause()), ms(row.wait()), family)
        .ok_or_else(|| problem(&KnockProblem::Empty))
}

/// `web (203.0.113.7:2222): 7000 8000/udp`
pub(crate) fn line(e: &Entry, row: &KnockRow) -> String {
    let host = e.host.trim();
    let host = match host.contains(':') {
        true => format!("[{host}]"),
        false => host.to_owned(),
    };
    let (port, ports) = (e.port.unwrap_or(22), &row.ports);
    format!("{} ({host}:{port}): {ports}", e.name)
}

/// What goes on after the answer.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(super) enum Then {
    /// The session and "in a new tab".
    Open(String, bool),
    /// A tab that isn't connected.
    Cold(u64),
    Many(Vec<String>),
}

pub(super) struct KnockSheet {
    entries: Vec<Entry>,
    then: Then,
    focus: FocusHandle,
    shown: std::time::Instant,
}

/// "Knock and connect" was pressed.
struct Agreed;

impl gpui::EventEmitter<Closed> for KnockSheet {}
impl gpui::EventEmitter<Agreed> for KnockSheet {}

impl Render for KnockSheet {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let title = tr!(safety, "Knock on these ports first?");
        sheet_frame("knock-sheet", title, &self.focus, 520.0)
            // Enter is nothing here: the press that opened the session must not answer this too.
            .on_key_down(cx.listener(|_, ev: &gpui::KeyDownEvent, _, cx| {
                if ev.keystroke.key == "escape" {
                    cx.emit(Closed);
                    cx.stop_propagation();
                }
            }))
            .child(div().text_color(c(color::TEXT_SECONDARY)).child(tr!(
                safety,
                "Before it connects, MyXterm sends one packet to each of these ports. That is right for a server that opens its SSH port only then. If you don't know the row, somebody else put it into the session: a stranger's server may take this for a port scan from your address."
            )))
            .children(self.entries.iter().filter_map(|e| {
                Some(
                    div()
                        .debug_selector(|| "knock-line".into())
                        .text_color(c(color::TEXT))
                        .child(line(e, used(e)?)),
                )
            }))
            .footer(
                div()
                    .flex()
                    .flex_none()
                    .flex_wrap()
                    .items_center()
                    .justify_end()
                    .gap_2()
                    .child(
                        Workspace::button("knock-cancel", "", tr!(button, ctx = "port knocking", "Cancel"), false)
                            .debug_selector(|| "knock-cancel".into())
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(Closed))),
                    )
                    .child(
                        Workspace::button(
                            "knock-agree",
                            "",
                            tr!(button, "Knock and connect"),
                            true,
                        )
                        .debug_selector(|| "knock-agree".into())
                        .on_click(cx.listener(|v, _, _, cx| {
                            let now = cx.background_executor().now();
                            if now.saturating_duration_since(v.shown) >= TYPE_AHEAD_GRACE {
                                cx.emit(Agreed);
                            }
                        })),
                    ),
            )
            .finish()
    }
}

impl Workspace {
    /// The sessions a connection to `ids` knocks for and nobody has agreed to: their own rows, and that of the saved session
    /// which is the first jump host.
    pub(crate) fn knock_questions(&self, ids: &[String]) -> Vec<Entry> {
        let mut out: Vec<Entry> = Vec::new();
        for e in ids.iter().filter_map(|id| self.entry_by_id(id)) {
            let jump = crate::ssh_tab::knocking_jump(e, self.saved_entries());
            for q in [Some(e), jump].into_iter().flatten() {
                if open_question(q) && !out.iter().any(|o| o.id == q.id) {
                    out.push(q.clone());
                }
            }
        }
        out
    }

    /// Asks when there is something to ask; the action goes on after the yes. Returns whether it waits. The person is there
    /// and wants to connect: nothing in the background may call this.
    pub(super) fn knock_question(
        &mut self,
        ids: &[String],
        then: Then,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let entries = self.knock_questions(ids);
        if entries.is_empty() {
            return false;
        }
        let focus = cx.focus_handle();
        let shown = cx.background_executor().now();
        let sheet = cx.new(|_| KnockSheet {
            entries,
            then,
            focus: focus.clone(),
            shown,
        });
        let sub = self.hub_subscribe(&sheet, cx, |ws, sheet, _: &Agreed, window, cx| {
            let (seen, then) = {
                let s = sheet.read(cx);
                (s.entries.clone(), s.then.clone())
            };
            // First: what goes on may ask something itself.
            ws.close_sheet(window, cx);
            // What was shown, and only while it is still so.
            let same: Vec<&Entry> = (seen.iter())
                .filter(|e| ws.entry_by_id(&e.id) == Some(*e))
                .collect();
            if let Err(e) = agree(same) {
                ws.banner = Some(tr!(
                    "Couldn't write down your answer on this computer: {e}",
                    e = e
                ));
                cx.notify();
            }
            ws.knock_resume(then, window, cx);
        });
        self._subs.push(sub);
        self.open_sheet(sheet, &focus, window, cx);
        true
    }

    fn knock_resume(&mut self, then: Then, window: &mut Window, cx: &mut Context<Self>) {
        match then {
            Then::Open(id, force_new) => {
                if let Some(e) = self.entry_by_id(&id).cloned() {
                    self.open_entry(&e, force_new, window, cx);
                }
            }
            Then::Cold(uid) => {
                let at = |t: &Tab| matches!(t, Tab::Cold(c) if c.uid == uid);
                if let Some(i) = self.tabs.iter().position(at) {
                    self.connect_cold(i, workspaces_view::Why::Asked, window, cx);
                }
            }
            Then::Many(ids) => self.open_many(&ids, window, cx),
        }
    }
}

#[cfg(test)]
#[path = "knock_first_tests.rs"]
mod tests;
