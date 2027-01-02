//! SSH keys tool tab (SSH-014, SSH-111): the keys in `~/.ssh`, the agent's identities, key generation and the
//! known-hosts manager.
//!
//! Safety (KEY_MANAGER_R1):
//! - Nothing here shows private key material or a passphrase. Passphrase fields are taken out (and wiped) when the form
//!   is submitted or closed. Every string read from a file or an agent is display-safe (`keys::display_safe`).
//! - Listing runs off the UI thread; the agent is contacted only when the user asks (some agents show an unlock window).
//! - Removing known-hosts lines is a deliberate act at the changed-host-key floor (UI_SPEC §5): a confirm card that names
//!   every affected host and fingerprint and the consequence, not possible within 5 s of the card opening, and never
//!   confirmed by Enter. A line for a PROD host, or with a wildcard or a negation, also needs the last 6 fingerprint
//!   characters typed (every line, with "Always type the fingerprint" on; HOST_KEY_REPLACE_R1 M6). `@revoked` and
//!   `@cert-authority` lines are listed but never removed here. Nothing links here from the changed-key card.

use crate::assets::icon;
use crate::secure_input::{Again, SecureInput};
use crate::select_text::{SelectText, list_text, page_text};
use crate::text_input::{InputEvent, TextInput};
use crate::theme::{c, color, size};
use crate::workspace::{Workspace, plate};
use gpui::{
    App, ClickEvent, ClipboardItem, Context, Entity, FocusHandle, Focusable, FontWeight,
    KeyDownEvent, KeyboardButton, Subscription, Task, UniformListScrollHandle, Window, div,
    prelude::*, px, uniform_list,
};
use myxterm_l10n::{tr, trn};
use myxterm_ssh::keys::{self, KeyFileEntry, KeyGenRequest, KeyScan, KeyType};
use myxterm_ssh::{AgentListing, HostsView, KnownHostLine, KnownHostsFile};
use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use zeroize::Zeroizing;

/// The page's texts that can be selected: the head of the page and each section or card for itself.
const PAGE: &str = "keys";
const FILES: &str = "keys-files";
const AGENT: &str = "keys-agent";
const HOSTS: &str = "keys-hosts";
const FORM: &str = "keys-form";
const REMOVE: &str = "keys-remove";
const DEPLOY: &str = "keys-deploy";

/// Height of one known-hosts row and of the virtualized list box.
const ROW_H: f32 = 40.0;
const LIST_H: f32 = 360.0;
/// UI_SPEC §5: the removal card can't be confirmed sooner than this after it opened.
const MIN_CONFIRM: Duration = Duration::from_secs(5);
const AGENT_TIMEOUT: Duration = Duration::from_secs(5);

enum Load<T> {
    Loading,
    Ready(T),
    Failed(String),
}

enum AgentState {
    NotAsked,
    Asking,
    Done(Result<Option<AgentListing>, String>),
}

struct GenForm {
    key_type: KeyType,
    name: Entity<TextInput>,
    comment: Entity<TextInput>,
    pass: Entity<SecureInput>,
    again: Entity<SecureInput>,
    no_passphrase: bool,
    busy: bool,
    error: Option<String>,
    /// Focus handles of the form's chips and buttons (its text fields have their own), made on first use.
    stops: RefCell<Vec<(GenStop, FocusHandle)>>,
    _task: Option<Task<()>>,
}

/// One Tab stop of the Generate-key form. The order is explicit ([`gen_tab_order`]): text and secret fields are not
/// GPUI tab stops, and the app's Tab binding is off inside them, so GPUI's window-wide `focus_next` skipped them and
/// Tab did nothing in a field (BUG-077).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum GenStop {
    Type(KeyType),
    Name,
    Comment,
    WithPassphrase,
    NoPassphrase,
    Passphrase,
    Again,
    Cancel,
    Generate,
}

/// The form's Tab order, in visual order: type chips, file name, comment, protection chips, the two passphrase
/// fields (only while a passphrase is chosen), Cancel and Generate (not while a key is being generated). Tab wraps
/// from the last stop to the first.
fn gen_tab_order(no_passphrase: bool, busy: bool) -> Vec<GenStop> {
    let mut v: Vec<GenStop> = KeyType::ALL.iter().map(|&t| GenStop::Type(t)).collect();
    v.extend([
        GenStop::Name,
        GenStop::Comment,
        GenStop::WithPassphrase,
        GenStop::NoPassphrase,
    ]);
    if !no_passphrase {
        v.extend([GenStop::Passphrase, GenStop::Again]);
    }
    if !busy {
        v.extend([GenStop::Cancel, GenStop::Generate]);
    }
    v
}

impl GenForm {
    fn wipe(&self, cx: &mut Context<KeysView>) {
        for f in [&self.pass, &self.again] {
            f.update(cx, |t, cx| t.clear(cx));
        }
    }

    /// The focus handle of `stop`: a field's own, or one the form keeps for a chip or button.
    fn stop_handle(&self, stop: GenStop, cx: &App) -> FocusHandle {
        match stop {
            GenStop::Name => self.name.focus_handle(cx),
            GenStop::Comment => self.comment.focus_handle(cx),
            GenStop::Passphrase => self.pass.focus_handle(cx),
            GenStop::Again => self.again.focus_handle(cx),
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
}

/// What the removal card is titled (rendered when drawn, so the card follows the safety-text rules).
#[derive(Clone)]
enum CardTitle {
    /// One line of known_hosts.
    Line(usize),
    /// Every entry of a host (its name as looked up).
    Host(String),
}

/// Why the removal card refused the button (rendered when drawn).
#[derive(Clone, Copy, PartialEq, Eq)]
enum CardError {
    TooSoon,
    Mismatch,
}

struct RemoveCard {
    title: CardTitle,
    lines: Vec<KnownHostLine>,
    /// What must be typed: the last 6 characters of the first readable fingerprint, else "remove".
    expected: String,
    /// The field it is typed into; `None`: no typing for these lines (host_key_rule.rs).
    typed: Option<Entity<TextInput>>,
    /// The card itself: has the keyboard while nothing is typed.
    focus: FocusHandle,
    opened: Instant,
    error: Option<CardError>,
}

/// Where a public key can be deployed: an open, signed-in SSH pane on the built-in engine (SSH-111).
#[derive(Clone)]
pub struct DeployTarget {
    /// `user@host:port — tab title`, for choosing.
    pub label: String,
    pub prod: bool,
    pub link: myxterm_sshterm::EngineLink,
}

/// A fresh snapshot of the deploy targets (read when the deploy card opens).
pub type TargetSource = std::rc::Rc<dyn Fn(&App) -> Vec<DeployTarget>>;

const DEPLOY_TIMEOUT: Duration = Duration::from_secs(30);

struct DeployCard {
    key_name: String,
    info: keys::KeyInfo,
    /// The exact line that will be sent.
    line: String,
    targets: Vec<DeployTarget>,
    chosen: Option<usize>,
    /// The account read from the chosen pane's connection (its target hop), not from the pane's title.
    account: Option<Result<String, String>>,
    /// PROD: the first press arms, the second sends.
    armed: Option<Instant>,
    busy: bool,
    error: Option<String>,
    _task: Option<Task<()>>,
}

pub struct KeysView {
    /// The page's scroll position and scrollbar (BUG-110).
    pub(crate) scroll: crate::page_scroll::PageScroll,
    targets: TargetSource,
    deploy: Option<DeployCard>,
    focus: FocusHandle,
    key_dir: Option<PathBuf>,
    kh_path: Option<PathBuf>,
    keys: Load<KeyScan>,
    agent: AgentState,
    hosts: Load<Arc<KnownHostsFile>>,
    filter: Entity<TextInput>,
    /// Indices into `hosts.lines` that pass the filter.
    shown: Vec<usize>,
    /// When the filter names one host: that host and the removable lines for it (computed with the filter, off the UI
    /// thread, because hashed lines cost an HMAC each).
    host_lines: Option<(String, u16, Vec<KnownHostLine>)>,
    kh_scroll: UniformListScrollHandle,
    form: Option<GenForm>,
    card: Option<RemoveCard>,
    notice: Option<(u32, String)>,
    _filter_sub: Subscription,
    _keys_task: Option<Task<()>>,
    _hosts_task: Option<Task<()>>,
    _filter_task: Option<Task<()>>,
    _agent_task: Option<Task<()>>,
    _remove_task: Option<Task<()>>,
}

impl Focusable for KeysView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// The known_hosts file this app verifies against: the portable copy in portable mode (ADR-0010), else ~/.ssh's.
pub(crate) fn known_hosts_path() -> Option<PathBuf> {
    myxterm_paths::known_hosts_override().or_else(myxterm_ssh::default_known_hosts)
}

/// Parses a filter that names one host: `host`, `host:port` or `[host]:port`. `None` for patterns and free text.
fn literal_host(q: &str) -> Option<(String, u16)> {
    let q = q.trim();
    if q.is_empty() || q.contains(|c: char| c.is_whitespace() || "*?!,|@".contains(c)) {
        return None;
    }
    if let Some(rest) = q.strip_prefix('[') {
        let (h, p) = rest.split_once("]:")?;
        return Some((h.to_string(), p.parse().ok()?));
    }
    match q.rsplit_once(':') {
        // Exactly one colon: host:port. More colons: an IPv6 address on port 22.
        Some((h, p)) if !h.contains(':') => Some((h.to_string(), p.parse().ok()?)),
        _ => Some((q.to_string(), 22)),
    }
}

type HostLines = Option<(String, u16, Vec<KnownHostLine>)>;

fn host_lines(file: &KnownHostsFile, q: &str) -> HostLines {
    let (h, p) = literal_host(q)?;
    let lines: Vec<KnownHostLine> = file.lines_for_host(&h, p).into_iter().cloned().collect();
    (!lines.is_empty()).then_some((h, p, lines))
}

/// Runs `f`, turning a panic into an error (one bad file costs one message, not the window).
fn guarded<T>(f: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f))
        .unwrap_or_else(|_| Err(tr!("internal error while reading the file").into()))
}

fn filter_lines(file: &KnownHostsFile, q: &str) -> Vec<usize> {
    let q = q.trim();
    if q.is_empty() {
        return (0..file.lines.len()).collect();
    }
    let lit = literal_host(q);
    file.lines
        .iter()
        .enumerate()
        .filter(|(_, l)| {
            l.contains(q)
                || lit.as_ref().is_some_and(|(h, p)| l.matches(h, *p))
                || l.key.as_ref().is_ok_and(|(_, fp)| fp.contains(q))
        })
        .map(|(i, _)| i)
        .collect()
}

fn confirm_text(lines: &[KnownHostLine]) -> String {
    lines
        .iter()
        .find_map(|l| l.key.as_ref().ok())
        .map(|(_, fp)| {
            let n = fp.chars().count();
            fp.chars().skip(n.saturating_sub(6)).collect()
        })
        .unwrap_or_else(|| "remove".to_string()) // l10n: not-ui the word the user types to confirm
}

fn hosts_label(h: &HostsView) -> String {
    match h {
        HostsView::Hashed => tr!("hashed entry (name not stored)").into(),
        HostsView::Names(n) => n.join(", "),
    }
}

/// What is said about a new key, and its colour: a warning if a second name of its file stays.
fn created_notice(g: &keys::GeneratedKey) -> (u32, String) {
    let text = if g.encrypted {
        tr!(
            "Created {path} ({kind}, passphrase-protected). Fingerprint {fp}. Public key: {public}.",
            path = g.private_path.display(),
            kind = g.info.kind,
            fp = g.info.sha256,
            public = g.public_path.display()
        )
    } else {
        tr!(
            "Created {path} ({kind}, no passphrase). Fingerprint {fp}. Public key: {public}.",
            path = g.private_path.display(),
            kind = g.info.kind,
            fp = g.info.sha256,
            public = g.public_path.display()
        )
    };
    let Some(second) = &g.second_copy else {
        return (color::OK, text);
    };
    let second = second_name_text(second);
    (color::WARN, crate::lang::sentences(&text, &second))
}

/// A new key file has a second name that stays ([`keys::GeneratedKey::second_copy`]).
pub(crate) fn second_name_text(second: &keys::NotRemoved) -> String {
    tr!(
        safety,
        "The key file has a second name that could not be removed: {path} ({e}). Don't overwrite it to get rid of it: that would destroy the key. MyXterm removes it when the SSH keys page is opened, after an hour at the earliest.",
        path = second.path.display(),
        e = second.why
    )
}

/// An old unfinished key file is still there ([`KeyScan::left_over`]).
fn left_over_text(file: &keys::NotRemoved) -> String {
    tr!(
        "An unfinished key file could not be removed: {path} ({e}). It may be a private key, or a second name of one. Delete it, but don't overwrite it: that could destroy the key.",
        path = file.path.display(),
        e = file.why
    )
}

impl KeysView {
    pub fn new(targets: TargetSource, cx: &mut Context<Self>) -> KeysView {
        let filter = cx.new(|cx| {
            TextInput::new(
                tr!("Filter: host, host:port or fingerprint (hashed entries match the exact host)"),
                "",
                cx,
            )
            .mono()
            .first_line_paste()
            .max_len(256)
        });
        let sub = cx.subscribe(&filter, |this: &mut Self, _, _: &InputEvent, cx| {
            this.refilter(cx)
        });
        let mut v = KeysView {
            scroll: crate::page_scroll::PageScroll::new(),
            focus: cx.focus_handle(),
            key_dir: myxterm_ssh::default_ssh_dir(),
            kh_path: known_hosts_path(),
            keys: Load::Loading,
            agent: AgentState::NotAsked,
            hosts: Load::Loading,
            filter,
            shown: Vec::new(),
            host_lines: None,
            kh_scroll: UniformListScrollHandle::new(),
            form: None,
            card: None,
            notice: None,
            _filter_sub: sub,
            _keys_task: None,
            _hosts_task: None,
            _filter_task: None,
            _agent_task: None,
            _remove_task: None,
            targets,
            deploy: None,
        };
        v.reload_keys(cx);
        v.reload_hosts(cx);
        v
    }

    fn reload_keys(&mut self, cx: &mut Context<Self>) {
        let Some(dir) = self.key_dir.clone() else {
            self.keys =
                Load::Failed(tr!("There is no home directory, so there is no ~/.ssh.").into());
            return;
        };
        self.keys = Load::Loading;
        let scan = cx.background_spawn(async move {
            guarded(|| keys::scan_key_dir(&dir).map_err(|e| e.to_string()))
        });
        self._keys_task = Some(cx.spawn(async move |this, cx| {
            let res = scan.await;
            let _ = this.update(cx, |this, cx| {
                this.keys = match res {
                    Ok(s) => Load::Ready(s),
                    Err(e) => Load::Failed(e),
                };
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn reload_hosts(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.kh_path.clone() else {
            self.hosts = Load::Failed(
                tr!("There is no home directory, so there is no known_hosts file.").into(),
            );
            return;
        };
        self.hosts = Load::Loading;
        let load = cx.background_spawn(async move {
            guarded(|| KnownHostsFile::load(&path).map_err(|e| e.to_string()))
        });
        self._hosts_task = Some(cx.spawn(async move |this, cx| {
            let res = load.await;
            let _ = this.update(cx, |this, cx| {
                this.hosts = match res {
                    Ok(f) => Load::Ready(Arc::new(f)),
                    Err(e) => Load::Failed(e),
                };
                this.refilter(cx);
            });
        }));
        cx.notify();
    }

    /// Filtering hashes the typed name once per hashed line (HMAC-SHA1): off the UI thread (KEY_MANAGER_R1 S10).
    fn refilter(&mut self, cx: &mut Context<Self>) {
        let Load::Ready(file) = &self.hosts else {
            self.shown.clear();
            self.host_lines = None;
            cx.notify();
            return;
        };
        let file = file.clone();
        let q = self.filter.read(cx).text();
        let work =
            cx.background_spawn(async move { (filter_lines(&file, &q), host_lines(&file, &q)) });
        self._filter_task = Some(cx.spawn(async move |this, cx| {
            let (shown, hl) = work.await;
            let _ = this.update(cx, |this, cx| {
                this.shown = shown;
                this.host_lines = hl;
                cx.notify();
            });
        }));
    }

    fn query_agent(&mut self, cx: &mut Context<Self>) {
        // One query at a time (KEY_MANAGER_R2 S6).
        if matches!(self.agent, AgentState::Asking) {
            return;
        }
        let rt = match myxterm_sshterm::runtime() {
            Ok(rt) => rt,
            Err(e) => {
                self.agent =
                    AgentState::Done(Err(tr!("Couldn't start the SSH engine: {e}", e = e)));
                cx.notify();
                return;
            }
        };
        let (tx, rx) = tokio::sync::oneshot::channel();
        rt.spawn(async move {
            let agent = crate::which_agent::usual();
            let _ = tx.send(myxterm_ssh::agent_identities(&agent, AGENT_TIMEOUT).await);
        });
        self.agent = AgentState::Asking;
        self._agent_task = Some(cx.spawn(async move |this, cx| {
            let res = rx
                .await
                .unwrap_or_else(|_| Err(tr!("the agent query stopped").into()));
            let _ = this.update(cx, |this, cx| {
                this.agent = AgentState::Done(res);
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn in_agent(&self, sha256: &str) -> bool {
        matches!(&self.agent, AgentState::Done(Ok(Some(l))) if l.identities.iter().any(|k| k.info.sha256 == sha256))
    }

    // ---- generation ----------------------------------------------------------------------------------------------

    fn open_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let kt = KeyType::default();
        let field = |placeholder: &str, value: &str, max: usize, cx: &mut Context<Self>| {
            let (p, v) = (placeholder.to_string(), value.to_string());
            cx.new(move |cx| {
                TextInput::new(&p, &v, cx)
                    .mono()
                    .first_line_paste()
                    .max_len(max)
            })
        };
        // Passphrase fields: wiped fixed buffers, never a `String` (BUG-074).
        let secret = |placeholder: &'static str, cx: &mut Context<Self>| {
            cx.new(move |cx| SecureInput::new(placeholder, cx))
        };
        let name = field(
            tr!("file name in ~/.ssh"),
            self.free_name(kt).as_str(),
            64,
            cx,
        );
        let form = GenForm {
            key_type: kt,
            name,
            comment: field(
                tr!("comment, e.g. you@laptop (optional)"),
                "",
                keys::MAX_COMMENT_CHARS,
                cx,
            ),
            pass: secret(tr!("passphrase (at least 5 characters)"), cx),
            again: secret(tr!("type it again"), cx),
            no_passphrase: false,
            busy: false,
            error: None,
            stops: RefCell::default(),
            _task: None,
        };
        if let Some(old) = self.form.take() {
            old.wipe(cx);
        }
        window.focus(&form.name.focus_handle(cx), cx);
        self.form = Some(form);
        self.notice = None;
        cx.notify();
    }

    /// The type's default name, or `name_2`, `name_3` … if taken (existing keys are never overwritten).
    fn free_name(&self, kt: KeyType) -> String {
        let base = kt.default_file_name();
        let Some(dir) = &self.key_dir else {
            return base.into();
        };
        let taken = |n: &str| {
            let (a, b) = keys::key_paths(dir, n);
            a.exists() || b.exists()
        };
        if !taken(base) {
            return base.into();
        }
        (2..100)
            .map(|i| format!("{base}_{i}"))
            .find(|n| !taken(n))
            .unwrap_or_else(|| base.into())
    }

    fn set_type(&mut self, kt: KeyType, cx: &mut Context<Self>) {
        let suggested = self.free_name(kt);
        let Some(f) = self.form.as_mut() else { return };
        if f.busy {
            return;
        }
        // Follow the type's default name unless the user typed their own.
        let current = f.name.read(cx).text();
        let was_default = KeyType::ALL.iter().any(|t| {
            current == t.default_file_name()
                || current.starts_with(&format!("{}_", t.default_file_name()))
        });
        f.key_type = kt;
        if was_default {
            f.name.update(cx, |t, cx| t.set_text(&suggested, cx));
        }
        cx.notify();
    }

    fn close_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(f) = self.form.take() {
            f.wipe(cx);
        }
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn submit_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dir) = self.key_dir.clone() else {
            return;
        };
        let Some(f) = self.form.as_mut() else { return };
        if f.busy {
            return;
        }
        // The second entry is compared and counted inside the fields; the passphrase leaves only as the zeroizing
        // string the generator takes.
        // The shared "type it again" rule (BUG-088): not empty, the same value, no input method composing.
        let verdict = f.pass.read(cx).check_again(f.again.read(cx));
        let pass_chars = f.pass.read(cx).char_count();
        let pass: Zeroizing<String> = f.pass.update(cx, |t, cx| t.take_zeroizing(cx));
        f.again.update(cx, |t, cx| t.clear(cx));
        let name = f.name.read(cx).text().trim().to_string();
        let comment = f.comment.read(cx).text();
        let fail = |f: &mut GenForm, msg: String, cx: &mut Context<Self>| {
            f.error = Some(msg);
            cx.notify();
        };
        if let Err(e) = keys::validate_key_name(&name) {
            window.focus(&f.name.focus_handle(cx), cx);
            return fail(f, e, cx);
        }
        if let Err(e) = keys::validate_comment(&comment) {
            return fail(f, e, cx);
        }
        let passphrase = if f.no_passphrase {
            None
        } else {
            if let Err(why) = verdict {
                window.focus(&f.pass.focus_handle(cx), cx);
                return fail(f, passphrase_refused(why).into(), cx);
            }
            if pass_chars < keys::MIN_PASSPHRASE_CHARS {
                window.focus(&f.pass.focus_handle(cx), cx);
                return fail(
                    f,
                    tr!(
                        "Use at least {n} characters.",
                        n = keys::MIN_PASSPHRASE_CHARS
                    ),
                    cx,
                );
            }
            Some(pass)
        };
        let req = KeyGenRequest {
            key_type: f.key_type,
            dir,
            name,
            comment,
            passphrase,
        };
        f.busy = true;
        f.error = None;
        // RSA takes seconds: generated on a background thread; the request (and its passphrase) is dropped there.
        let work = cx.background_spawn(async move { keys::generate_key(&req) });
        f._task = Some(cx.spawn_in(window, async move |this, cx| {
            let res = work.await;
            let _ = this.update_in(cx, |this, window, cx| match res {
                Ok(g) => {
                    this.notice = Some(created_notice(&g));
                    // Refocus only if the user is still here: a finished background job never moves focus
                    // (KEY_MANAGER_R2 M4).
                    let here = this.focus.contains_focused(window, cx);
                    if let Some(f) = this.form.take() {
                        f.wipe(cx);
                    }
                    if here {
                        window.focus(&this.focus, cx);
                    }
                    this.reload_keys(cx);
                }
                Err(e) => {
                    if let Some(f) = this.form.as_mut() {
                        f.busy = false;
                        f.error = Some(e);
                    }
                    cx.notify();
                }
            });
        }));
        cx.notify();
    }

    fn on_form_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(f) = self.form.as_ref() else { return };
        // Enter submits only from a text field: on a focused button GPUI clicks on key-up, and the key-down must not
        // also submit (KEY_MANAGER_R2 M2).
        let in_field = [
            f.name.focus_handle(cx),
            f.comment.focus_handle(cx),
            f.pass.focus_handle(cx),
            f.again.focus_handle(cx),
        ]
        .iter()
        .any(|h| h.is_focused(window));
        let m = &ev.keystroke.modifiers;
        match ev.keystroke.key.as_str() {
            // A running generation can't be stopped half-way; the form stays until it ends (R2 S1).
            "escape" if f.busy => {}
            "escape" => self.close_form(window, cx),
            "enter" if in_field => self.submit_form(window, cx),
            // Inside a field the app's Tab binding is off, so the key arrives here (BUG-077).
            "tab" if !(m.control || m.alt || m.platform) => {
                self.move_form_focus(!m.shift, window, cx)
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    /// Tab (`forward`) / Shift+Tab: the next stop of [`gen_tab_order`], wrapping within the form (BUG-077).
    fn move_form_focus(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(f) = self.form.as_ref() else { return };
        let order = gen_tab_order(f.no_passphrase, f.busy);
        let at = order
            .iter()
            .position(|s| f.stop_handle(*s, cx).is_focused(window));
        let Some(next) = crate::session_editor::step(order.len(), at, forward).map(|i| order[i])
        else {
            return;
        };
        window.focus(&f.stop_handle(next, cx), cx);
    }

    // ---- known-hosts removal -------------------------------------------------------------------------------------

    fn open_card(
        &mut self,
        title: CardTitle,
        lines: Vec<KnownHostLine>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if lines.is_empty() {
            return;
        }
        let typed = crate::host_key_rule::HostKeyRule::of(cx)
            .types_to_remove(&lines)
            .then(|| {
                cx.new(|cx| {
                    TextInput::new(tr!("type the characters shown"), "", cx)
                        .mono()
                        .max_len(16)
                })
            });
        let focus = cx.focus_handle();
        match &typed {
            Some(t) => window.focus(&t.focus_handle(cx), cx),
            None => window.focus(&focus, cx),
        }
        self.card = Some(RemoveCard {
            title,
            expected: confirm_text(&lines),
            lines,
            typed,
            focus,
            opened: cx.background_executor().now(),
            error: None,
        });
        self.notice = None;
        cx.notify();
    }

    fn close_card(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.card = None;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn confirm_card(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.kh_path.clone() else {
            return;
        };
        let Some(card) = self.card.as_mut() else {
            return;
        };
        // A host of these lines became PROD (or the setting was turned on) while the card was open: ask the stricter way.
        if card.typed.is_none()
            && crate::host_key_rule::HostKeyRule::of(cx).types_to_remove(&card.lines)
        {
            let (title, lines) = (card.title.clone(), card.lines.clone());
            return self.open_card(title, lines, window, cx);
        }
        let now = cx.background_executor().now();
        if now.saturating_duration_since(card.opened) < MIN_CONFIRM {
            card.error = Some(CardError::TooSoon);
            cx.notify();
            return;
        }
        if let Some(typed) = &card.typed
            && typed.read(cx).text() != card.expected
        {
            card.error = Some(CardError::Mismatch);
            cx.notify();
            return;
        }
        let refs: Vec<_> = card.lines.iter().map(|l| l.removal()).collect();
        let work = cx.background_spawn(async move { myxterm_ssh::remove_lines(&path, &refs) });
        self.card = None;
        window.focus(&self.focus, cx);
        self._remove_task = Some(cx.spawn(async move |this, cx| {
            let res = work.await;
            let _ = this.update(cx, |this, cx| {
                this.notice = Some(match res {
                    Ok(n) => (
                        color::OK,
                        trn!(
                            safety,
                            n = n,
                            one = "Removed {n} line; the previous file is kept next to it with .old added to its name. A host with no other entry left is offered as a first use on its next connection.",
                            other = "Removed {n} lines; the previous file is kept next to it with .old added to its name. A host with no other entry left is offered as a first use on its next connection."
                        ),
                    ),
                    Err(e) => (color::ERROR, tr!("Removal failed: {e}", e = e)),
                });
                this.reload_hosts(cx);
            });
        }));
        cx.notify();
    }

    fn on_card_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        match ev.keystroke.key.as_str() {
            "escape" => self.close_card(window, cx),
            // UI_SPEC §5: a plain Enter never confirms a removal; the button does.
            "enter" => {}
            _ => return,
        }
        cx.stop_propagation();
    }

    fn on_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.form.is_some() || self.card.is_some() || self.deploy.is_some() {
            return;
        }
        // Page shortcuts when the page itself has focus (not a field): G = generate, A = query agent, F = filter.
        if !self.focus.is_focused(window) || ev.keystroke.modifiers.modified() {
            return;
        }
        match ev.keystroke.key.as_str() {
            "g" => self.open_form(window, cx),
            "a" => self.query_agent(cx),
            "f" => window.focus(&self.filter.focus_handle(cx), cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    // ---- deploy ----------------------------------------------------------------------------------------------------

    fn open_deploy(
        &mut self,
        key_name: String,
        info: keys::KeyInfo,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let targets = (self.targets)(cx);
        let line = myxterm_ssh::deploy::deploy_line(&info);
        let mut card = DeployCard {
            key_name,
            info,
            line,
            targets,
            chosen: None,
            account: None,
            armed: None,
            busy: false,
            error: None,
            _task: None,
        };
        // One open SSH pane: preselected (its account is still shown and confirmed before sending).
        if card.targets.len() == 1 {
            card.chosen = Some(0);
            card.account = Some(card.targets[0].link.deploy_target());
        }
        self.deploy = Some(card);
        self.notice = None;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn choose_target(&mut self, i: usize, cx: &mut Context<Self>) {
        let Some(d) = self.deploy.as_mut() else {
            return;
        };
        if d.busy {
            return;
        }
        let Some(t) = d.targets.get(i) else { return };
        d.account = Some(t.link.deploy_target());
        d.chosen = Some(i);
        d.armed = None;
        d.error = None;
        cx.notify();
    }

    fn close_deploy(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.deploy.as_ref().is_some_and(|d| d.busy) {
            return;
        }
        self.deploy = None;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn confirm_deploy(&mut self, cx: &mut Context<Self>) {
        let Some(d) = self.deploy.as_mut() else {
            return;
        };
        if d.busy {
            return;
        }
        let Some(t) = d.chosen.and_then(|i| d.targets.get(i)).cloned() else {
            d.error = Some(tr!("Choose the SSH tab whose host gets the key.").into());
            cx.notify();
            return;
        };
        let account = match &d.account {
            Some(Ok(a)) => a.clone(),
            Some(Err(e)) => {
                d.error = Some(tr!("That tab's connection can't be used: {e}", e = e));
                cx.notify();
                return;
            }
            None => return,
        };
        // PROD: a second, separate press at least a second later (a double-click is not two decisions, R3 S4).
        if t.prod
            && d.armed
                .is_none_or(|at| at.elapsed() < Duration::from_secs(1))
        {
            d.armed.get_or_insert_with(Instant::now);
            d.error = Some(tr!(
                safety,
                "{account} is PROD. Press \u{201c}Add key to PROD\u{201d} once more to add the key there.",
                account = account
            ));
            cx.notify();
            return;
        }
        d.busy = true;
        d.error = None;
        let fp = d.info.sha256.clone();
        let work = t.link.deploy_key(d.info.clone(), account, DEPLOY_TIMEOUT);
        d._task = Some(cx.spawn(async move |this, cx| {
            let res = work.await;
            let _ = this.update(cx, |this, cx| {
                match res {
                    Ok((outcome, target)) => {
                        this.notice = Some((
                            color::OK,
                            match outcome {
                                myxterm_ssh::deploy::DeployOutcome::Added => tr!(
                                    "Added {fp} to ~/.ssh/authorized_keys of {target}. Test it by opening a new connection with this key (the server may read keys from another file).",
                                    fp = fp,
                                    target = target
                                ),
                                myxterm_ssh::deploy::DeployOutcome::AlreadyPresent => {
                                    tr!(
                                        "{target} already has an active line with {fp} in ~/.ssh/authorized_keys; nothing was changed.",
                                        target = target,
                                        fp = fp
                                    )
                                }
                            },
                        ));
                        this.deploy = None;
                    }
                    Err(e) => {
                        if let Some(d) = this.deploy.as_mut() {
                            d.busy = false;
                            d.armed = None;
                            d.error = Some(tr!("Not deployed: {e}", e = e));
                        }
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn on_deploy_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        match ev.keystroke.key.as_str() {
            "escape" => self.close_deploy(window, cx),
            // Sending a key to a host is a button press, never a stray Enter.
            "enter" => {}
            _ => return,
        }
        cx.stop_propagation();
    }

    fn deploy_view(&self, d: &DeployCard, cx: &mut Context<Self>) -> gpui::AnyElement {
        let mut targets = div().flex().flex_col().gap_1();
        for (i, t) in d.targets.iter().enumerate() {
            let on = d.chosen == Some(i);
            targets = targets.child(
                crate::workspace::focusable_flat(div().id(("deploy-target", i)))
                    .min_h(px(28.0))
                    .px_2()
                    .flex()
                    .items_center()
                    .gap_2()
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
                    .when(t.prod, |d| {
                        d.child(plate("PROD".into(), color::PROD, false)) // l10n: not-ui the PROD plate
                    })
                    .child(div().min_w_0().truncate().child(t.label.clone()))
                    .on_click(cx.listener(move |this, _, _, cx| this.choose_target(i, cx))),
            );
        }
        let account = match &d.account {
            None => None,
            Some(Ok(a)) => Some((
                tr!(
                    "The key will be added for {a} (read from that tab's connection).",
                    a = a
                ),
                color::TEXT,
            )),
            Some(Err(e)) => Some((
                tr!("That tab's connection can't be used: {e}", e = e),
                color::WARN,
            )),
        };
        div()
            .on_key_down(cx.listener(Self::on_deploy_key))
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
                    .child(page_text(DEPLOY, tr!(
                        "Deploy the public key \u{201c}{name}\u{201d}",
                        name = d.key_name
                    ))),
            )
            .child(div().text_color(c(color::TEXT_SECONDARY)).child(page_text(DEPLOY, format!(
                "{} · {}",
                d.info.kind, d.info.sha256
            ))))
            .child(div().text_color(c(color::TEXT_SECONDARY)).child(page_text(DEPLOY, tr!(safety, "This exact line is appended to ~/.ssh/authorized_keys on the host (nothing else in the file changes; a key that is already there is left alone):"))))
            .child(
                div()
                    .font_family(crate::theme::MONO_FONT)
                    .text_size(px(size::CAPTION))
                    .text_color(c(color::TEXT_TERTIARY))
                    .child(page_text(DEPLOY, d.line.clone())),
            )
            .map(|el| {
                if d.targets.is_empty() {
                    el.child(Self::message(
                        page_text(DEPLOY, tr!("Open an SSH tab to the host first (built-in SSH engine): the key is sent over that tab's connection, with no second sign-in. Tabs that use the system ssh are not supported yet.")),
                        color::TEXT_SECONDARY,
                    ))
                } else {
                    el.child(div().text_color(c(color::TEXT_SECONDARY)).child(page_text(DEPLOY, tr!("Send it over the connection of:"))))
                        .child(targets)
                }
            })
            .when_some(account, |el, (t, col)| el.child(div().text_color(c(col)).child(page_text(DEPLOY, t))))
            .child(
                div()
                    .text_size(px(size::CAPTION))
                    .text_color(c(color::TEXT_TERTIARY))
                    .child(page_text(DEPLOY, tr!("Needs a POSIX sh on the host: network devices and Windows servers are not supported."))),
            )
            .when_some(d.error.clone(), |el, e| el.child(div().text_color(c(color::ERROR)).child(page_text(DEPLOY, e))))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .when(!d.busy, |el| {
                        el.child(
                            Workspace::button("deploy-cancel", "", tr!(button, ctx = "key form", "Cancel"), false)
                                .on_click(cx.listener(|this, _, window, cx| this.close_deploy(window, cx))),
                        )
                    })
                    .child(if d.busy {
                        Workspace::button("deploy-busy", "clock", tr!(button, "Adding…"), true).into_any_element()
                    } else {
                        Workspace::button(
                            "deploy-go",
                            "upload",
                            if d.armed.is_some() {
                                tr!(button, "Add key to PROD")
                            } else {
                                tr!(button, "Add key")
                            },
                            true,
                        )
                            .on_click(cx.listener(|this, _, _, cx| this.confirm_deploy(cx)))
                            .into_any_element()
                    }),
            )
            .into_any_element()
    }

    // ---- rendering -----------------------------------------------------------------------------------------------

    fn section_title(text: SelectText, sub: SelectText) -> gpui::Div {
        div()
            .flex()
            .flex_col()
            .child(
                div()
                    .text_size(px(14.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(c(color::TEXT))
                    .child(text),
            )
            .child(
                div()
                    .text_size(px(size::UI_SECONDARY))
                    .text_color(c(color::TEXT_TERTIARY))
                    .child(sub),
            )
    }

    fn panel() -> gpui::Div {
        div()
            .flex()
            .flex_col()
            .rounded(px(8.0))
            .border_1()
            .border_color(c(color::SEPARATOR))
            .overflow_hidden()
    }

    fn message(text: SelectText, col: u32) -> gpui::Div {
        div()
            .px_3()
            .py_2()
            .rounded(px(6.0))
            .bg(c(color::SURFACE))
            .text_color(c(col))
            .child(text)
    }

    fn key_row(&self, i: usize, e: &KeyFileEntry, cx: &mut Context<Self>) -> gpui::AnyElement {
        let mut tags: Vec<gpui::AnyElement> = Vec::new();
        match e.encrypted {
            Some(true) => tags.push(
                plate(tr!(ctx = "key tag", "PASSPHRASE").into(), color::OK, false)
                    .into_any_element(),
            ),
            Some(false) if e.private_path.is_some() => tags.push(
                plate(
                    tr!(ctx = "key tag", "NO PASSPHRASE").into(),
                    color::WARN,
                    false,
                )
                .into_any_element(),
            ),
            _ => {}
        }
        if e.private_path.is_none() {
            tags.push(
                plate(
                    tr!(ctx = "key tag", "PUBLIC ONLY").into(),
                    color::TEXT_SECONDARY,
                    false,
                )
                .into_any_element(),
            );
        }
        if let Some(fmt) = e.format.filter(|f| *f != keys::KeyFormat::OpenSsh) {
            tags.push(
                plate(fmt.label().to_uppercase(), color::TEXT_SECONDARY, false).into_any_element(),
            );
        }
        if e.certificate.is_some() {
            tags.push(
                plate(tr!(ctx = "key tag", "CERT").into(), color::ACCENT, false).into_any_element(),
            );
        }
        if e.key.as_ref().is_some_and(|k| self.in_agent(&k.sha256)) {
            tags.push(
                plate(
                    tr!(ctx = "key tag", "IN AGENT").into(),
                    color::ACCENT,
                    false,
                )
                .into_any_element(),
            );
        }
        let (line1, line2) = match &e.key {
            Some(k) => (
                format!(
                    "{}{}{}",
                    k.kind,
                    k.bits.map(bits_suffix).unwrap_or_default(),
                    if k.comment.is_empty() {
                        String::new()
                    } else {
                        format!(" · {}", k.comment)
                    }
                ),
                format!("{}   {}", k.sha256, k.md5),
            ),
            None => (
                tr!("public key unknown (no .pub file, and the key file does not carry it)").into(),
                String::new(),
            ),
        };
        let cert_line = e.certificate.as_ref().map(|ct| {
            let mut expired = false;
            let until = if ct.valid_before == u64::MAX {
                tr!("no expiry").to_string()
            } else {
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                let when =
                    jiff::Timestamp::from_second(ct.valid_before.min(i64::MAX as u64) as i64)
                        .map(|t| t.strftime("%Y-%m-%d %H:%M UTC").to_string())
                        .unwrap_or_else(|_| ct.valid_before.to_string());
                if ct.valid_before <= now {
                    expired = true;
                    tr!("EXPIRED {when}", when = when)
                } else {
                    tr!("valid until {when}", when = when)
                }
            };
            // The flag, not the wording, picks the warning colour (the text may be translated).
            (
                tr!(
                    "certificate \u{201c}{id}\u{201d} for {principals} \u{b7} {until}",
                    id = ct.key_id,
                    principals = if ct.principals.is_empty() {
                        tr!("no named user").to_string()
                    } else {
                        ct.principals.join(", ")
                    },
                    until = until
                ),
                expired,
            )
        });
        // Deploy only a key whose private file is here and agrees with its .pub (KEY_MANAGER_R1 B4, R2 M3).
        let deployable = e
            .key
            .as_ref()
            .filter(|_| e.private_path.is_some() && e.key_from_private && !e.public_conflict)
            .map(|k| (e.name.clone(), k.clone()));
        let public = e.key.as_ref().filter(|_| !e.public_conflict).map(|k| {
            if k.comment.is_empty() {
                k.openssh_public()
            } else {
                format!("{} {}", k.openssh_public(), k.comment)
            }
        });
        crate::reveal::row(div().id(("key", i)))
            .px_3()
            .py_2()
            .flex()
            .items_start()
            .gap_3()
            .bg(c(color::SURFACE))
            .when(i > 0, |d| d.border_t_1().border_color(c(color::SEPARATOR)))
            .child(div().pt_1().child(icon("key", 16.0, color::TEXT_SECONDARY)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .child(div().text_color(c(color::TEXT)).child(list_text(
                                FILES,
                                i,
                                e.name.clone(),
                            )))
                            .children(tags),
                    )
                    .child(
                        div()
                            .text_size(px(size::CAPTION))
                            .text_color(c(color::TEXT_SECONDARY))
                            .child(list_text(FILES, i, line1)),
                    )
                    .when(!line2.is_empty(), |d| {
                        d.child(
                            div()
                                .font_family(crate::theme::MONO_FONT)
                                .text_size(px(size::CAPTION))
                                .text_color(c(color::TEXT_TERTIARY))
                                .child(list_text(FILES, i, line2)),
                        )
                    })
                    .when_some(cert_line, |d, (t, expired)| {
                        d.child(
                            div()
                                .text_size(px(size::CAPTION))
                                .text_color(c(if expired {
                                    color::WARN
                                } else {
                                    color::TEXT_TERTIARY
                                }))
                                .child(list_text(FILES, i, t)),
                        )
                    })
                    .children(e.problems.iter().enumerate().map(|(n, p)| {
                        div()
                            .text_size(px(size::CAPTION))
                            .text_color(c(color::WARN))
                            .child(list_text(FILES, i, p.clone()).nth(n))
                    })),
            )
            .when_some(deployable, |d, (name, info)| {
                d.child(
                    Workspace::button("key-deploy", "upload", tr!("Deploy…"), false)
                        .id(("deploy", i))
                        .h(px(28.0))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_deploy(name.clone(), info.clone(), window, cx)
                        })),
                )
            })
            .when_some(public, |d, text| {
                d.child(
                    Workspace::button("key-copy", "copy", tr!("Copy public key"), false)
                        .id(("copy", i))
                        .h(px(28.0))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                            this.notice = Some((color::OK, tr!("Public key copied.").into()));
                            cx.notify();
                        })),
                )
            })
            .into_any_element()
    }

    fn keys_section(&self, cx: &mut Context<Self>) -> gpui::Div {
        let dir = self
            .key_dir
            .as_ref()
            .map(|d| d.display().to_string())
            .unwrap_or_else(|| "~/.ssh".into());
        let mut s = div().flex().flex_col().gap_2().child(
            div()
                .flex()
                .items_center()
                .gap_3()
                .child(div().flex_1().min_w_0().child(Self::section_title(
                    page_text(FILES, tr!(ctx = "keys section", "Keys")),
                    page_text(
                        FILES,
                        tr!(
                            "Key files in {dir}. Private keys are never shown or copied.",
                            dir = dir
                        ),
                    ),
                )))
                .child(
                    Workspace::button(
                        "keys-reload",
                        "refresh",
                        tr!(ctx = "keys section", "Reload"),
                        false,
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.reload_keys(cx))),
                ),
        );
        s = match &self.keys {
            Load::Loading => s.child(Self::message(
                page_text(FILES, tr!("Reading key files…")),
                color::TEXT_SECONDARY,
            )),
            Load::Failed(e) => s.child(Self::message(
                page_text(FILES, tr!("Couldn't read {dir}: {e}", dir = dir, e = e)),
                color::WARN,
            )),
            Load::Ready(scan) if scan.entries.is_empty() => s.child(Self::message(
                page_text(FILES, tr!("No SSH keys yet. Generate one (G); it is written to ~/.ssh with the usual name.")),
                color::TEXT_SECONDARY,
            )),
            Load::Ready(scan) => {
                let mut list = Self::panel();
                for (i, e) in scan.entries.iter().enumerate() {
                    list = list.child(self.key_row(i, e, cx));
                }
                s.child(list).when(scan.truncated, |d| {
                    d.child(Self::message(
                        list_text(FILES, scan.entries.len(), tr!(
                            "Only the first {n} files of {dir} were looked at.",
                            n = keys::MAX_SCAN_ENTRIES,
                            dir = dir
                        )),
                        color::WARN,
                    ))
                })
            }
        };
        // Also in a folder without any key.
        if let Load::Ready(scan) = &self.keys {
            for (i, path) in scan.left_over.iter().enumerate() {
                let row = scan.entries.len() + 1 + i;
                s = s.child(Self::message(
                    list_text(FILES, row, left_over_text(path)),
                    color::WARN,
                ));
            }
        }
        s
    }

    fn agent_section(&self, cx: &mut Context<Self>) -> gpui::Div {
        let label = match self.agent {
            AgentState::NotAsked => tr!("Ask the agent"),
            _ => tr!("Ask again"),
        };
        let mut s = div().flex().flex_col().gap_2().child(
            div()
                .flex()
                .items_center()
                .gap_3()
                .child(div().flex_1().min_w_0().child(Self::section_title(
                    page_text(AGENT, tr!(ctx = "keys section", "Agent")),
                    page_text(AGENT, tr!("Keys held by your SSH agent (IdentityAgent in ~/.ssh/config, else SSH_AUTH_SOCK; on Windows the OpenSSH agent or Pageant). Asked only when you click: some agents show an unlock window.")),
                )))
                .child(
                    Workspace::button("agent-ask", "plug", label, false)
                        .on_click(cx.listener(|this, _, _, cx| this.query_agent(cx))),
                ),
        );
        s = match &self.agent {
            AgentState::NotAsked => s,
            AgentState::Asking => s.child(Self::message(
                page_text(AGENT, tr!("Asking the agent…")),
                color::TEXT_SECONDARY,
            )),
            AgentState::Done(Err(e)) => s.child(Self::message(
                page_text(AGENT, tr!("The agent didn't answer: {e}", e = e)),
                color::WARN,
            )),
            AgentState::Done(Ok(None)) => s.child(Self::message(
                page_text(
                    AGENT,
                    tr!("No agent answers (neither IdentityAgent in ~/.ssh/config nor SSH_AUTH_SOCK leads to one)."),
                ),
                color::TEXT_SECONDARY,
            )),
            AgentState::Done(Ok(Some(l))) if l.identities.is_empty() => s.child(Self::message(
                page_text(
                    AGENT,
                    tr!("The agent ({agent}) holds no keys.", agent = l.agent),
                ),
                color::TEXT_SECONDARY,
            )),
            AgentState::Done(Ok(Some(l))) => {
                let mut list = Self::panel();
                for (i, k) in l.identities.iter().enumerate() {
                    list = list.child(
                        div()
                            .id(("agent", i))
                            .px_3()
                            .py_2()
                            .flex()
                            .flex_col()
                            .bg(c(color::SURFACE))
                            .when(i > 0, |d| d.border_t_1().border_color(c(color::SEPARATOR)))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(div().text_color(c(color::TEXT)).child(list_text(
                                        AGENT,
                                        i,
                                        format!(
                                            "{}{}",
                                            k.info.kind,
                                            k.info.bits.map(bits_suffix).unwrap_or_default()
                                        ),
                                    )))
                                    .when(k.certificate, |d| {
                                        d.child(plate(
                                            tr!(ctx = "key tag", "CERT").into(),
                                            color::ACCENT,
                                            false,
                                        ))
                                    })
                                    .child(
                                        div()
                                            .text_size(px(size::CAPTION))
                                            .text_color(c(color::TEXT_SECONDARY))
                                            .child(list_text(AGENT, i, k.info.comment.clone())),
                                    ),
                            )
                            .child(
                                div()
                                    .font_family(crate::theme::MONO_FONT)
                                    .text_size(px(size::CAPTION))
                                    .text_color(c(color::TEXT_TERTIARY))
                                    .child(list_text(AGENT, i, k.info.sha256.clone())),
                            ),
                    );
                }
                s.child(Self::message(
                    page_text(AGENT, tr!("{agent} answered.", agent = l.agent)),
                    color::TEXT_SECONDARY,
                ))
                .child(list)
                .when(l.truncated, |d| {
                    d.child(Self::message(
                        list_text(
                            AGENT,
                            l.identities.len(),
                            tr!(
                                "Only the first {n} keys are listed.",
                                n = keys::MAX_AGENT_IDENTITIES
                            ),
                        ),
                        color::WARN,
                    ))
                })
            }
        };
        s
    }

    fn host_rows(
        &mut self,
        range: std::ops::Range<usize>,
        cx: &mut Context<Self>,
    ) -> Vec<gpui::AnyElement> {
        let Load::Ready(file) = &self.hosts else {
            return Vec::new();
        };
        let file = file.clone();
        range
            .filter_map(|r| {
                let idx = *self.shown.get(r)?;
                let l = file.lines.get(idx)?.clone();
                let (alg, fp) = match &l.key {
                    Ok((a, f)) => (a.clone(), f.clone()),
                    Err(e) => (tr!(ctx = "key list", "unreadable key").into(), e.clone()),
                };
                let removable = l.removable.is_ok();
                let reason = l.removable.err().unwrap_or("");
                let title = CardTitle::Line(l.line);
                Some(
                    crate::reveal::row(div().id(("kh", r)))
                        .h(px(ROW_H))
                        .w_full()
                        .px_3()
                        .flex()
                        .items_center()
                        .gap_3()
                        .bg(c(color::SURFACE))
                        .border_b_1()
                        .border_color(c(color::SEPARATOR))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .min_w_0()
                                        .when_some(l.marker, |d, m| {
                                            d.child(plate(m.to_uppercase(), color::WARN, false))
                                        })
                                        .child(
                                            div()
                                                .min_w_0()
                                                .truncate()
                                                .text_color(c(
                                                    if matches!(l.hosts, HostsView::Hashed) {
                                                        color::TEXT_SECONDARY
                                                    } else {
                                                        color::TEXT
                                                    },
                                                ))
                                                .child(
                                                    list_text(HOSTS, r, hosts_label(&l.hosts))
                                                        .of(self.shown.len()),
                                                ),
                                        ),
                                )
                                .child(
                                    div()
                                        .truncate()
                                        .font_family(crate::theme::MONO_FONT)
                                        .text_size(px(size::CAPTION))
                                        .text_color(c(color::TEXT_TERTIARY))
                                        .child(list_text(
                                            HOSTS,
                                            r,
                                            tr!(
                                                "line {line} \u{b7} {alg} \u{b7} {fp}",
                                                line = l.line,
                                                alg = alg,
                                                fp = fp
                                            ),
                                        )),
                                ),
                        )
                        .map(|d| {
                            if removable {
                                d.child(
                                    Workspace::button(
                                        "kh-remove",
                                        "trash",
                                        tr!(button, ctx = "known hosts row", "Remove…"),
                                        false,
                                    )
                                    .id(("kh-rm", r))
                                    .h(px(28.0))
                                    .on_click(cx.listener(
                                        move |this, _, window, cx| {
                                            this.open_card(
                                                title.clone(),
                                                vec![l.clone()],
                                                window,
                                                cx,
                                            )
                                        },
                                    )),
                                )
                            } else {
                                d.child(
                                    div()
                                        .flex_none()
                                        .text_size(px(size::CAPTION))
                                        .text_color(c(color::TEXT_TERTIARY))
                                        .child(list_text(HOSTS, r, reason)),
                                )
                            }
                        })
                        .into_any_element(),
                )
            })
            .collect()
    }

    fn hosts_section(&self, cx: &mut Context<Self>) -> gpui::Div {
        let path = self
            .kh_path
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "known_hosts".into());
        let mut s = div().flex().flex_col().gap_2().child(
            div()
                .flex()
                .items_center()
                .gap_3()
                .child(div().flex_1().min_w_0().child(Self::section_title(
                    page_text(HOSTS, tr!(ctx = "keys section", "Known hosts")),
                    page_text(HOSTS, tr!(safety, "Host keys MyXterm checks against, from {path}. A changed key is always refused when connecting. To accept a new key, use \u{201c}Replace key\u{2026}\u{201d} on that connection's card.", path = path)),
                )))
                .child(
                    Workspace::button("kh-reload", "refresh", tr!(ctx = "keys section", "Reload"), false)
                        .on_click(cx.listener(|this, _, _, cx| this.reload_hosts(cx))),
                ),
        );
        // The input draws its own box: one more around it made a box in a box (BUG-212).
        s = s.child(self.filter.clone());
        s = match &self.hosts {
            Load::Loading => s.child(Self::message(page_text(HOSTS, tr!("Reading known_hosts…")), color::TEXT_SECONDARY)),
            Load::Failed(e) => s.child(Self::message(page_text(HOSTS, tr!("Couldn't read {path}: {e}", path = path, e = e)), color::WARN)),
            Load::Ready(f) if f.lines.is_empty() => s.child(Self::message(
                page_text(HOSTS, tr!("No known hosts yet. A host is added when you choose \u{201c}Trust and save\u{201d} on its first connection.")),
                color::TEXT_SECONDARY,
            )),
            Load::Ready(f) => {
                let host_action = self.host_lines.clone();
                let count = format!(
                    "{}{}",
                    trn!(
                        n = f.lines.len(),
                        one = "{shown} of {n} entry",
                        other = "{shown} of {n} entries",
                        shown = self.shown.len()
                    ),
                    if f.skipped.is_empty() {
                        String::new()
                    } else {
                        format!(
                            " \u{b7} {}",
                            trn!(
                                n = f.skipped.len(),
                                one = "{n} unreadable line skipped",
                                other = "{n} unreadable lines skipped"
                            )
                        )
                    }
                );
                s = s.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_3()
                        .child(
                            div()
                                .flex_1()
                                .text_size(px(size::CAPTION))
                                .text_color(c(color::TEXT_TERTIARY))
                                .child(page_text(HOSTS, count)),
                        )
                        .when_some(host_action, |d, (h, p, lines)| {
                            let name = myxterm_ssh::lookup_name(&h, p);
                            let label = trn!(
                                n = lines.len(),
                                one = "Remove host {name} ({n} line)…",
                                other = "Remove host {name} ({n} lines)…",
                                name = name
                            );
                            d.child(
                                Workspace::button_kind("kh-remove-host", "trash", label, crate::workspace::ButtonKind::Danger)
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.open_card(CardTitle::Host(name.clone()), lines.clone(), window, cx)
                                    })),
                            )
                        }),
                );
                if self.shown.is_empty() {
                    s.child(Self::message(page_text(HOSTS, tr!("Nothing matches the filter.")), color::TEXT_SECONDARY))
                } else {
                    let rows = self.shown.len();
                    s.child(
                        crate::reveal::region(Self::panel(), &self.kh_scroll.0.borrow().base_handle).h(px(LIST_H.min(rows as f32 * ROW_H + 2.0))).child(
                            crate::page_scroll::tracked_rows("known-hosts-bar", div().size_full(), &self.kh_scroll, uniform_list(
                                "known-hosts",
                                rows,
                                cx.processor(|this: &mut Self, range, _window, cx| this.host_rows(range, cx)),
                            )
                            .track_scroll(&self.kh_scroll)
                            .size_full()
.pr(px(crate::page_scroll::ROOM))),
                        ),
                    )
                }
            }
        };
        s
    }

    fn form_view(&self, f: &GenForm, cx: &mut Context<Self>) -> gpui::AnyElement {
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
        let input = |e: &Entity<TextInput>| e.clone().into_any_element();
        // Every chip and button has the form's own stop handle, so Tab follows `gen_tab_order` (BUG-077).
        let chip = |id: &'static str, text: &'static str, on: bool, stop: GenStop| {
            crate::workspace::focusable_flat(div().id(id))
                .track_focus(&f.stop_handle(stop, cx))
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
                .child(text)
        };
        let mut types = div().flex().flex_wrap().gap_2();
        for kt in KeyType::ALL {
            types = types.child(
                chip(kt.label(), kt.label(), f.key_type == kt, GenStop::Type(kt))
                    .on_click(cx.listener(move |this, _, _, cx| this.set_type(kt, cx))),
            );
        }
        let no_pass = f.no_passphrase;
        let pass_mode = div()
            .flex()
            .gap_2()
            .child(
                chip(
                    "pp-yes",
                    tr!("Passphrase (recommended)"),
                    !no_pass,
                    GenStop::WithPassphrase,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    if let Some(f) = this.form.as_mut() {
                        f.no_passphrase = false;
                    }
                    cx.notify();
                })),
            )
            .child(
                chip(
                    "pp-no",
                    tr!("No passphrase"),
                    no_pass,
                    GenStop::NoPassphrase,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    if let Some(f) = this.form.as_mut() {
                        f.no_passphrase = true;
                        f.pass.update(cx, |t, cx| t.clear(cx));
                        f.again.update(cx, |t, cx| t.clear(cx));
                    }
                    cx.notify();
                })),
            );
        let mut d = div()
            .on_key_down(cx.listener(Self::on_form_key))
            // Tab / Shift+Tab on a chip or button arrive as the workspace's FocusNextControl / FocusPrevControl,
            // which would walk the whole window: the form takes them and keeps its own order.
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
                    .child(page_text(FORM, tr!("Generate an SSH key"))),
            )
            .child(row(
                page_text(FORM, tr!(ctx = "key form", "Type")),
                types.into_any_element(),
            ))
            .child(row(
                page_text(FORM, tr!(ctx = "key form", "File name")),
                input(&f.name),
            ))
            .child(row(
                page_text(FORM, tr!(ctx = "key form", "Comment")),
                input(&f.comment),
            ))
            .child(row(
                page_text(FORM, tr!("Protection")),
                pass_mode.into_any_element(),
            ));
        if !no_pass {
            d = d
                // Secret fields draw their own box (and their keyboard-layout / Caps Lock hint under it).
                .child(row(
                    page_text(FORM, tr!(ctx = "key form", "Passphrase")),
                    f.pass.clone().into_any_element(),
                ))
                .child(row(
                    page_text(FORM, tr!(ctx = "key form", "Again")),
                    f.again.clone().into_any_element(),
                ));
        } else {
            d = d.child(Self::message(
                page_text(FORM, tr!("Anyone who gets a copy of the key file can use it. Prefer a passphrase, or keep the key in your agent.")),
                color::WARN,
            ));
        }
        d = d.child(
            div()
                .text_size(px(size::CAPTION))
                .text_color(c(color::TEXT_TERTIARY))
                .child(page_text(FORM, tr!("OpenSSH format, encrypted with aes256-ctr and bcrypt-pbkdf (24 rounds) like ssh-keygen. Existing files are never overwritten. PuTTY (.ppk) export is not available yet."))),
        );
        if let Some(e) = &f.error {
            d = d.child(
                div()
                    .text_color(c(color::ERROR))
                    .child(page_text(FORM, e.clone())),
            );
        }
        d.child(
            div()
                .flex()
                .justify_end()
                .gap_2()
                .when(!f.busy, |d| {
                    d.child(
                        Workspace::button(
                            "gen-cancel",
                            "",
                            tr!(ctx = "generate key", "Cancel"),
                            false,
                        )
                        .track_focus(&f.stop_handle(GenStop::Cancel, cx))
                        .on_click(cx.listener(|this, _, window, cx| this.close_form(window, cx))),
                    )
                })
                .child(if f.busy {
                    Workspace::button("gen-busy", "clock", tr!("Generating…"), true)
                        .into_any_element()
                } else {
                    Workspace::button("gen-go", "key", tr!("Generate"), true)
                        .track_focus(&f.stop_handle(GenStop::Generate, cx))
                        .on_click(cx.listener(|this, _, window, cx| this.submit_form(window, cx)))
                        .into_any_element()
                }),
        )
        .into_any_element()
    }

    fn card_view(&self, card: &RemoveCard, cx: &mut Context<Self>) -> gpui::AnyElement {
        let mut lines = div().flex().flex_col().gap_1();
        for (i, l) in card.lines.iter().enumerate() {
            let (alg, fp) = match &l.key {
                Ok((a, f)) => (a.clone(), f.clone()),
                Err(e) => (tr!(ctx = "key deploy", "unreadable key").into(), e.clone()),
            };
            lines = lines.child(
                div()
                    .font_family(crate::theme::MONO_FONT)
                    .text_size(px(size::CAPTION))
                    .text_color(c(color::TEXT_SECONDARY))
                    .child(list_text(
                        REMOVE,
                        i,
                        tr!(
                            "line {line}: {hosts} \u{b7} {alg} {fp}",
                            line = l.line,
                            hosts = hosts_label(&l.hosts),
                            alg = alg,
                            fp = fp
                        ),
                    )),
            );
        }
        // A confirmation card: an unreviewed translation shows with its English original under it (review M7).
        let m = myxterm_l10n::modal(|| {
            (
                match &card.title {
                    CardTitle::Line(n) => {
                        tr!(safety, "Remove line {line} of known_hosts", line = n)
                    }
                    CardTitle::Host(name) => {
                        tr!(safety, "Remove every entry for {name}", name = name)
                    }
                },
                tr!(
                    safety,
                    "After removal, a host on these lines that has no other entry left is offered as a first use on its next connection, and whatever key the server then presents can be trusted. Remove a host key only when you know why it changed (reinstalled server, new hardware)."
                ),
                if card.typed.is_some() {
                    tr!(
                        safety,
                        "Type {expected} (the end of the fingerprint) to confirm:",
                        expected = card.expected
                    )
                } else {
                    String::new()
                },
                match card.error {
                    None => String::new(),
                    Some(CardError::TooSoon) => tr!(
                        safety,
                        "Read the card first: removal is possible 5 seconds after it opens."
                    )
                    .to_string(),
                    Some(CardError::Mismatch) => tr!(
                        safety,
                        "Type {expected} to confirm.",
                        expected = card.expected
                    ),
                },
            )
        });
        let (title, body, prompt, error) = m.text;
        let original = m.original;
        div()
            .track_focus(&card.focus)
            .on_key_down(cx.listener(Self::on_card_key))
            .p_4()
            .rounded(px(8.0))
            .bg(c(color::RAISED))
            .border_1()
            .border_color(c(color::PROD))
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .text_size(px(14.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(c(color::TEXT))
                    .child(page_text(REMOVE, title)),
            )
            .child(
                div()
                    .text_color(c(color::TEXT))
                    .child(page_text(REMOVE, body)),
            )
            .child(lines)
            .when_some(card.typed.clone(), |d, typed| {
                d.child(
                    div()
                        .text_color(c(color::TEXT_SECONDARY))
                        .child(crate::auth_card::mono_part(prompt, &card.expected)),
                )
                .child(typed)
            })
            .when(!error.is_empty(), |d| {
                d.child(div().text_color(c(color::ERROR)).child(list_text(
                    REMOVE,
                    card.lines.len(),
                    error.clone(),
                )))
            })
            .when_some(original, |d, (otitle, obody, oprompt, oerror)| {
                d.child(crate::lang::original_block(
                    Some(otitle),
                    vec![obody.to_string(), oprompt, oerror],
                ))
            })
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        Workspace::button("kh-cancel", "", tr!(button, "Keep"), false).on_click(
                            cx.listener(|this, _, window, cx| this.close_card(window, cx)),
                        ),
                    )
                    .child(
                        Workspace::button_kind(
                            "kh-confirm",
                            "trash",
                            tr!(button, ctx = "known hosts card", "Remove"),
                            crate::workspace::ButtonKind::Danger,
                        )
                        .debug_selector(|| "kh-confirm".into())
                        .on_click(cx.listener(
                            |this, ev: &ClickEvent, window, cx| {
                                // Enter never confirms (UI_SPEC §5), not on the focused button either; Space does.
                                if let ClickEvent::Keyboard(k) = ev
                                    && k.button == KeyboardButton::Enter
                                {
                                    return;
                                }
                                this.confirm_card(window, cx)
                            },
                        )),
                    ),
            )
            .into_any_element()
    }
}

impl Render for KeysView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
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
                            .child(page_text(PAGE, tr!("SSH keys"))),
                    )
                    .child(
                        div()
                            .text_size(px(size::UI_SECONDARY))
                            .text_color(c(color::TEXT_TERTIARY))
                            .child(page_text(PAGE, tr!("Your key files, your agent's keys and the hosts you trust. Shortcuts on this page: G generate, A ask the agent, F filter hosts."))),
                    ),
            )
            .when(self.form.is_none(), |d| {
                d.child(
                    Workspace::button("keys-gen", "plus", tr!("Generate key"), true)
                        .on_click(cx.listener(|this, _, window, cx| this.open_form(window, cx))),
                )
            });
        let mut body = div().flex().flex_col().gap_5();
        if let Some((color, n)) = &self.notice {
            body = body.child(Self::message(page_text(PAGE, n.clone()), *color));
        }
        if let Some(f) = &self.form {
            body = body.child(self.form_view(f, cx));
        }
        if let Some(card) = &self.card {
            body = body.child(self.card_view(card, cx));
        }
        if let Some(d) = &self.deploy {
            body = body.child(self.deploy_view(d, cx));
        }
        body = body
            .child(self.keys_section(cx))
            .child(self.agent_section(cx))
            .child(self.hosts_section(cx));

        let page = div()
            .id("ssh-keys")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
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

/// " · 256 bits" after a key's type.
fn bits_suffix(b: u32) -> String {
    format!(
        " \u{b7} {}",
        trn!(ctx = "key size", n = b, one = "{n} bit", other = "{n} bits")
    )
}

/// What Keys > New key says when the passphrase pair is refused ([`crate::secure_input::check_again`]).
pub(crate) fn passphrase_refused(why: Again) -> &'static str {
    match why {
        Again::Empty => tr!("Enter a passphrase, or choose \u{201c}No passphrase\u{201d}."),
        Again::Mismatch => tr!("The two passphrases don't match. Type them again."),
        Again::Composing => crate::secure_input::composing_text(),
        Again::Dropped => crate::secure_input::dropped_text(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// BUG-088 / PR #174 review F3: the new-key passphrase uses the shared "type it again" rule, refused before the
    /// generator starts, with the keyboard back in the first field.
    #[test]
    fn the_passphrase_pair_uses_the_shared_rule() {
        assert!(passphrase_refused(Again::Mismatch).contains("don't match"));
        assert!(passphrase_refused(Again::Empty).contains("No passphrase"));
        assert_eq!(
            passphrase_refused(Again::Composing),
            crate::secure_input::composing_text()
        );
        let src = include_str!("keys_view.rs");
        let code = src.split("#[cfg(test)]\nmod tests").next().unwrap_or(src);
        let submit = &code[code.find("fn submit_form(").unwrap()..];
        let submit = &submit[..submit.find("\n    }\n").unwrap()];
        assert!(!submit.contains("same_as("), "no second copy of the rule");
        let check = submit
            .find(".check_again(f.again.read(cx))")
            .expect("the shared rule");
        let refused = submit.find("if let Err(why) = verdict").expect("refused");
        let generate = submit.find("keys::generate_key(").expect("generation");
        assert!(check < refused && refused < generate);
    }

    #[test]
    fn literal_hosts() {
        assert_eq!(literal_host("web1"), Some(("web1".into(), 22)));
        assert_eq!(literal_host("web1:2222"), Some(("web1".into(), 2222)));
        assert_eq!(literal_host("[web1]:2200"), Some(("web1".into(), 2200)));
        assert_eq!(
            literal_host("2001:db8::1"),
            Some(("2001:db8::1".into(), 22))
        );
        assert_eq!(literal_host("*.lab"), None);
        assert_eq!(literal_host("a b"), None);
        assert_eq!(literal_host(""), None);
        assert_eq!(literal_host("web:notaport"), None);
    }

    /// The stop Tab (`forward`) or Shift+Tab reaches from `from`, as `move_form_focus` picks it.
    fn tab_from(order: &[GenStop], from: GenStop, forward: bool) -> GenStop {
        let at = order.iter().position(|s| *s == from);
        order[crate::session_editor::step(order.len(), at, forward).unwrap()]
    }

    /// REG-131 / BUG-077 (Windows QA): in Generate key, Tab in Passphrase did nothing, so Again could only be reached
    /// with the mouse. Tab and Shift+Tab now walk the form's fields, chips and buttons in visual order and wrap.
    #[test]
    fn tab_walks_the_generate_key_form() {
        let order = gen_tab_order(false, false);
        assert_eq!(tab_from(&order, GenStop::Passphrase, true), GenStop::Again);
        assert_eq!(tab_from(&order, GenStop::Again, false), GenStop::Passphrase);
        assert_eq!(tab_from(&order, GenStop::Name, true), GenStop::Comment);
        assert_eq!(
            tab_from(&order, GenStop::NoPassphrase, true),
            GenStop::Passphrase
        );
        assert_eq!(tab_from(&order, GenStop::Again, true), GenStop::Cancel);
        assert_eq!(tab_from(&order, GenStop::Cancel, true), GenStop::Generate);
        // Wraps both ways.
        assert_eq!(
            tab_from(&order, GenStop::Generate, true),
            GenStop::Type(KeyType::ALL[0])
        );
        assert_eq!(
            tab_from(&order, GenStop::Type(KeyType::ALL[0]), false),
            GenStop::Generate
        );
        // Every type chip is a stop, in order, before the file name.
        assert_eq!(
            order[..KeyType::ALL.len()],
            KeyType::ALL.map(GenStop::Type)[..]
        );
        // No passphrase: the hidden fields are no stops.
        let bare = gen_tab_order(true, false);
        assert!(!bare.contains(&GenStop::Passphrase) && !bare.contains(&GenStop::Again));
        assert_eq!(
            tab_from(&bare, GenStop::NoPassphrase, true),
            GenStop::Cancel
        );
        // While generating there are no buttons to reach.
        let busy = gen_tab_order(false, true);
        assert_eq!(busy.last(), Some(&GenStop::Again));
    }

    /// The wiring: Tab in a field reaches `on_form_key` (the app binding is off there) and Tab on a chip or button
    /// arrives as FocusNextControl / FocusPrevControl; both go through `move_form_focus`, and every chip and button
    /// of the form tracks its own stop handle.
    #[test]
    fn generate_key_tab_goes_through_the_explicit_order() {
        let src = include_str!("keys_view.rs");
        let code = src.split("#[cfg(test)]\nmod tests").next().unwrap_or(src);
        let flat: String = code.split_whitespace().collect();
        let key = &code[code.find("fn on_form_key(").unwrap()..];
        let key = &key[..key.find("\n    }\n").unwrap()];
        assert!(key.contains("self.move_form_focus(!m.shift, window, cx)"));
        assert!(flat.contains(
            "_:&crate::FocusNextControl,window,cx|{this.move_form_focus(true,window,cx)"
        ));
        assert!(flat.contains(
            "_:&crate::FocusPrevControl,window,cx|{this.move_form_focus(false,window,cx)"
        ));
        let mv = &code[code.find("fn move_form_focus(").unwrap()..];
        let mv = &mv[..mv.find("\n    }\n").unwrap()];
        assert!(mv.contains("gen_tab_order(f.no_passphrase, f.busy)"));
        assert!(!code.contains("window.focus_next("));
        assert!(!code.contains("window.focus_prev("));
        let form = &code[code.find("fn form_view(").unwrap()..];
        let form = &form[..form.find("\n    }\n").unwrap()];
        for stop in ["GenStop::Cancel", "GenStop::Generate"] {
            assert!(form.contains(&format!(".track_focus(&f.stop_handle({stop}, cx))")));
        }
        assert!(form.contains(".track_focus(&f.stop_handle(stop, cx))"));
    }

    #[test]
    fn a_fingerprint_can_be_selected_and_copied() {
        crate::workspace::hosts_ui_tests::in_profile("keys_view::tests::fingerprint_child");
    }

    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by a_fingerprint_can_be_selected_and_copied"]
    fn fingerprint_child(cx: &mut gpui::TestAppContext) {
        use crate::select_text::testing::mark_and_copy;
        let dir = myxterm_ssh::default_ssh_dir().expect("home");
        std::fs::create_dir_all(&dir).expect("ssh folder");
        let key =
            "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIJ4LUdkLbTZ+YXQOa2cmBl8LbzcAMd2F0Hw7hXO0CGAS";
        std::fs::write(dir.join("id_ed25519.pub"), format!("{key} ops\n")).expect("key");
        // Beside the keys, or in the app's own folder (portable, App Store edition).
        let hosts = known_hosts_path().expect("home");
        std::fs::create_dir_all(hosts.parent().expect("folder")).expect("its folder");
        std::fs::write(&hosts, format!("web1.example {key}\n")).expect("hosts");
        cx.update(crate::select_text::init);
        let (view, cx) =
            cx.add_window_view(|_, cx| KeysView::new(std::rc::Rc::new(|_| Vec::new()), cx));
        cx.simulate_resize(gpui::size(px(1000.0), px(1600.0)));
        cx.run_until_parked();
        let info = view.read_with(cx, |v, _| match &v.keys {
            Load::Ready(s) => s.entries[0].key.clone().expect("a public key"),
            _ => panic!("the keys are read"),
        });
        let line = format!("{}   {}", info.sha256, info.md5);
        assert_eq!(mark_and_copy(&line, cx), line);
        assert_eq!(mark_and_copy("web1.example", cx), "web1.example");
        // One host is all of them. Of many only those on screen are drawn, and that is said.
        assert!(!crate::select_text::testing::copy_all("web1.example", cx).1);
        let many: String = (1..=200)
            .map(|n| format!("web{n}.example {key}\n"))
            .collect();
        std::fs::write(&hosts, many).expect("hosts");
        view.update(cx, |v, cx| v.reload_hosts(cx));
        let (lines, left_out) = crate::select_text::testing::copy_all("web1.example", cx);
        assert!(lines < 200 && left_out, "{lines}");
        // Old unfinished key files that stay are named, also where there is no other key.
        let files = ["a", "b"].map(|n| keys::NotRemoved {
            path: dir.join(format!("{n}.keytmp-0123456789abcdef")),
            why: "in use".into(),
        });
        view.update(cx, |v, cx| {
            let left_over = files.to_vec();
            v.keys = Load::Ready(KeyScan {
                left_over,
                ..Default::default()
            });
            cx.notify();
        });
        cx.run_until_parked();
        for f in &files {
            let text = left_over_text(f);
            cx.update(|window, cx| crate::select_text::select_for_test(&text, window, cx));
        }
        // A new key is good news, but not all of it when a second name of its file stays.
        let mut made = keys::GeneratedKey {
            private_path: dir.join("lab"),
            public_path: dir.join("lab.pub"),
            info,
            encrypted: false,
            second_copy: None,
        };
        let (colour, text) = created_notice(&made);
        assert_eq!(colour, color::OK);
        let [second, _] = files;
        made.second_copy = Some(second);
        let (warning, longer) = created_notice(&made);
        assert_eq!(warning, color::WARN);
        assert!(longer.starts_with(&text) && longer.contains("a.keytmp-0123456789abcdef (in use)"));
    }
}

/// HOST_KEY_REPLACE_R1 test 17 (M6): which removals are typed, and that Enter confirms neither form. Real files, a real
/// window, a fake clock.
#[cfg(test)]
mod remove_tests {
    use super::*;
    use crate::host_key_rule::{HostKeyRule, TestDir};
    use gpui::{KeyUpEvent, Keystroke, Modifiers, TestAppContext, VisualTestContext, px as p};
    use myxterm_sessions::Entry;

    const KEY: &str =
        "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIIM8/1OxuVJfoJwfOegTJmVYKog1p11Ojnp0PmCJDhdF";

    struct Page {
        view: Entity<KeysView>,
        file: PathBuf,
        before: String,
        _dir: TestDir,
    }

    fn page<'a>(cx: &'a mut TestAppContext, prod: &str) -> (Page, &'a mut VisualTestContext) {
        let before = format!(
            "db1.lab.example {KEY}\nweb1.lab.example {KEY}\n*.lab.example,!old.lab.example {KEY}\n"
        );
        let dir = TestDir::new();
        let file = dir.known_hosts(&before);
        let e = Entry {
            id: "s1".into(),
            host: prod.into(),
            environment: Some("prod".into()),
            ..Entry::default()
        };
        cx.update(|cx| cx.set_global(HostKeyRule::new(Some(&[&e]), false)));
        let (view, cx) = cx.add_window_view(|_, cx| {
            let mut v = KeysView::new(std::rc::Rc::new(|_: &App| Vec::new()), cx);
            v.kh_path = Some(file.clone());
            v
        });
        cx.simulate_resize(gpui::size(p(1100.0), p(2400.0)));
        cx.run_until_parked();
        let page = Page {
            view,
            file,
            before,
            _dir: dir,
        };
        (page, cx)
    }

    impl Page {
        fn open(&self, line: usize, cx: &mut VisualTestContext) {
            let lines = KnownHostsFile::load(&self.file).expect("file").lines;
            let line = lines.into_iter().find(|l| l.line == line).expect("line");
            self.view.update_in(cx, |v, window, cx| {
                v.open_card(CardTitle::Line(line.line), vec![line], window, cx)
            });
            cx.run_until_parked();
            draw(cx);
        }

        fn typed(&self, cx: &mut VisualTestContext) -> bool {
            self.view
                .read_with(cx, |v, _| v.card.as_ref().expect("card").typed.is_some())
        }

        fn now(&self) -> String {
            std::fs::read_to_string(&self.file).expect("file")
        }
    }

    fn draw(cx: &mut VisualTestContext) {
        cx.simulate_mouse_move(gpui::point(p(1.0), p(1.0)), None, Modifiers::none());
    }

    fn press(cx: &mut VisualTestContext, key: &'static str) {
        let keystroke = Keystroke::parse(key).expect("key");
        cx.simulate_event(KeyDownEvent {
            keystroke: keystroke.clone(),
            is_held: false,
            prefer_character_input: false,
        });
        cx.simulate_event(KeyUpEvent { keystroke });
        cx.run_until_parked();
    }

    fn click_remove(cx: &mut VisualTestContext) {
        draw(cx);
        let at = cx.debug_bounds("kh-confirm").expect("the button").center();
        cx.simulate_click(at, Modifiers::none());
        cx.run_until_parked();
    }

    #[gpui::test]
    fn prod_and_pattern_lines_are_typed_and_enter_never_confirms(cx: &mut TestAppContext) {
        let (page, cx) = page(cx, "db1.lab.example");
        for (line, typed) in [(1, true), (3, true), (2, false)] {
            page.open(line, cx);
            assert_eq!(page.typed(cx), typed, "line {line}");
            // Too soon, whatever the form.
            click_remove(cx);
            assert_eq!(page.now(), page.before, "line {line}: before 5 seconds");
            cx.executor().advance_clock(MIN_CONFIRM);
            if typed {
                click_remove(cx);
                assert_eq!(page.now(), page.before, "line {line}: nothing typed");
                let type_it = |text: &dyn Fn(&str) -> String, cx: &mut VisualTestContext| {
                    page.view.update(cx, |v, cx| {
                        let card = v.card.as_ref().expect("card");
                        let text = text(&card.expected);
                        card.typed
                            .as_ref()
                            .expect("field")
                            .update(cx, |t, cx| t.set_text(&text, cx));
                    });
                    cx.run_until_parked();
                };
                // Exactly, as on the sign-in card: no space around it is forgiven (HOST_KEY_REPLACE_R2 F11).
                type_it(&|end| format!("{end} "), cx);
                click_remove(cx);
                assert_eq!(page.now(), page.before, "line {line}: a space too much");
                type_it(&|end| end.to_string(), cx);
            }
            // Enter where the card put the keyboard, then on every stop of the card, its button included.
            for _ in 0..4 {
                press(cx, "enter");
                assert_eq!(page.now(), page.before, "line {line}: Enter");
                assert!(
                    page.view.read_with(cx, |v, _| v.card.is_some()) || page.now() == page.before
                );
                if page.view.read_with(cx, |v, _| v.card.is_none()) {
                    break; // Enter on "Keep"
                }
                press(cx, "tab");
            }
            page.view
                .update_in(cx, |v, window, cx| v.close_card(window, cx));
            press(cx, "escape");
        }
        // The untyped form, confirmed with the button after 5 seconds: that line only.
        page.open(2, cx);
        cx.executor().advance_clock(MIN_CONFIRM);
        click_remove(cx);
        assert_eq!(
            page.now(),
            page.before
                .lines()
                .filter(|l| !l.starts_with("web1"))
                .map(|l| format!("{l}\n"))
                .collect::<String>()
        );
    }

    /// The button itself, focused, ignores Enter; and a host that became PROD while the card was open is typed.
    #[gpui::test]
    fn a_host_that_becomes_prod_under_the_card_is_typed(cx: &mut TestAppContext) {
        let (page, cx) = page(cx, "db1.lab.example");
        page.open(2, cx);
        cx.executor().advance_clock(MIN_CONFIRM);
        let e = Entry {
            id: "s2".into(),
            host: "web1.lab.example".into(),
            environment: Some("prod".into()),
            ..Entry::default()
        };
        cx.update(|_, cx| cx.set_global(HostKeyRule::new(Some(&[&e]), false)));
        click_remove(cx);
        assert_eq!(page.now(), page.before);
        assert!(page.typed(cx), "the card asks for the characters now");
        press(cx, "escape");
        assert!(
            page.view.read_with(cx, |v, _| v.card.is_none()),
            "Esc keeps the line"
        );
        assert_eq!(page.now(), page.before);
    }
}
