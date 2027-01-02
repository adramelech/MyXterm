//! "SSH keys from Xshell" (SESS-133): a session file names a key in Xshell's own key store. After the sessions are
//! saved, this sheet copies the keys they use to `~/.ssh` as OpenSSH keys and points the sessions at the copies.
//!
//! - Only keys that a session of this import names, and only when the button is pressed; Skip leaves everything as it is.
//! - Every key is listed with what will become of it. The list is the last thing on the sheet, so that 200 keys push
//!   no warning and no field out of sight.
//! - A key with a passphrase keeps it. One without gets none either, which the sheet says, or a new one that is typed
//!   here. Nothing in `~/.ssh` is overwritten; a key that is there already is used as it is.
//! - Each key is copied as the list shows it ([`nsssh::Ready`]), or not at all.
//! - "Stop" takes effect between two keys, each of which can take a second to open. What is copied by then stays and its
//!   sessions get it, as after a full run; the other keys stay on the list.
//! - The key folder is found beside the sessions, where it is the user's own ([`nsssh::find_dir`]), or chosen here. All
//!   file work runs in the background: the folder may be on a network drive.
//! - Passphrases leave their [`SecureInput`] once, as zeroizing strings for the background job. No key and no
//!   passphrase is shown, logged or written anywhere else.
//! - A saved session gets the key only while it leads to the same place as in the file, has no key of its own and isn't
//!   PROD.

use super::notices::{Closed, sheet_frame};
use super::*;
use crate::secure_input::{Again, SecureInput, problem_text};
use crate::select_text::{list_text, page_text};
use gpui::{ScrollHandle, Task};
use myxterm_ssh::keys::{MIN_PASSPHRASE_CHARS, NotRemoved, display_safe};
use myxterm_ssh::nsssh::{self, Found, NotFound, Problem, Protect, Stop};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use zeroize::Zeroizing;

/// Key names in one line before "and N more".
const NAMES: usize = 8;
/// The texts of the sheet that can be marked and copied ([`crate::select_text`]).
const TEXTS: &str = "xshell-keys"; // l10n: not-ui region name
/// RSA keys below this are refused by more and more servers.
const WEAK_RSA: u32 = 2048;

/// What an import of Xshell sessions says about keys.
#[derive(Clone)]
pub(super) struct Offer {
    /// The sessions as the import has them, and the name of the key each uses.
    pub sessions: Vec<(Entry, String)>,
    /// The file or folder the sessions came from.
    pub from: PathBuf,
    /// Sessions in which Xshell saved the passphrase of the key. It isn't read.
    pub passphrases: usize,
    /// The sessions come from several data folders, each with keys of its own: "lab" of one isn't "lab" of the other.
    several: bool,
    /// Ids of sessions that were saved before this import.
    earlier: std::collections::HashSet<String>,
}

fn is_prod(e: &Entry) -> bool {
    e.environment
        .as_deref()
        .is_some_and(myxterm_sessions::is_prod_env)
}

/// Whether the saved session `now` can take the key of `file`: still the same place, and nothing says how it signs in,
/// neither the session nor its folder (SESS-002): the key would take the place of that.
fn takes_key(now: &Entry, file: &Entry, store: &myxterm_sessions::Store) -> bool {
    store.resolve(now).sign_in == myxterm_sessions::Source::Nothing
        && crate::place::of(now) == crate::place::of(file)
}

/// The data folder of Xshell that `e` comes from, if `from` doesn't lie in one: its folders down to `Sessions`.
fn data_folder(e: &Entry) -> Option<&[String]> {
    let end = e
        .folder
        .iter()
        .position(|f| f.eq_ignore_ascii_case("Sessions"))?;
    Some(&e.folder[..=end])
}

/// What the saved sessions could take now.
struct Wanted {
    /// Key name → how many sessions use it, and how many of these were saved before this import.
    keys: BTreeMap<String, (usize, usize)>,
    /// PROD sessions, which are left as they are.
    prod: usize,
}

impl Offer {
    /// `stored`: (entry id, key name); `None` when no session uses a key.
    pub fn new(
        entries: &[Entry],
        stored: Vec<(String, String)>,
        passphrases: usize,
        from: &Path,
    ) -> Option<Offer> {
        let by_id: std::collections::HashMap<&str, &Entry> =
            entries.iter().map(|e| (e.id.as_str(), e)).collect();
        let sessions: Vec<(Entry, String)> = (stored.into_iter())
            .filter_map(|(id, key)| Some(((*by_id.get(id.as_str())?).clone(), key)))
            .collect();
        // In Xshell's Sessions folder, or below it, another of that name is only one of the user's.
        let named = |p: &Path| {
            p.file_name()
                .is_some_and(|n| n.eq_ignore_ascii_case("Sessions"))
        };
        let in_xshell = |p: &Path| p.parent().is_some_and(|up| up.ends_with("Xshell"));
        let inside = named(from)
            || from.ancestors().any(|p| named(p) && in_xshell(p))
            || from.join("Sessions").is_dir();
        let mut folders = sessions.iter().map(|(e, _)| data_folder(e));
        let first = folders.next().flatten();
        let several = !inside && folders.any(|f| f != first);
        let mut from = from.to_path_buf();
        from.extend(first.filter(|_| !inside && !several).into_iter().flatten());
        (!sessions.is_empty()).then(|| Offer {
            from,
            sessions,
            passphrases,
            several,
            earlier: Default::default(),
        })
    }

    /// What the import question says about the keys.
    pub fn summary(&self) -> String {
        if self.several {
            return crate::lang::sentences(
                several_text(),
                tr!("Import one Sessions folder at a time to be asked about the keys."),
            );
        }
        tr!(
            "Sessions that use an SSH key from Xshell: {n}. MyXterm asks about the keys in the next step.",
            n = self.sessions.len()
        )
    }

    /// Before the import is saved: remembers which sessions are there already.
    pub fn saved_before(&mut self, store: &myxterm_sessions::Store) {
        let ids = self.sessions.iter().map(|(e, _)| &e.id);
        self.earlier = ids.filter(|id| store.get(id).is_some()).cloned().collect();
    }

    fn wanted(&self, store: &myxterm_sessions::Store) -> Wanted {
        let mut out = Wanted {
            keys: BTreeMap::new(),
            prod: 0,
        };
        for (file, key) in &self.sessions {
            match store
                .get(&file.id)
                .filter(|now| takes_key(now, file, store))
            {
                Some(now) if is_prod(now) => out.prod += 1,
                Some(_) => {
                    let (all, earlier) = out.keys.entry(key.clone()).or_default();
                    *all += 1;
                    *earlier += usize::from(self.earlier.contains(&file.id));
                }
                None => {}
            }
        }
        out
    }

    /// Points the sessions at the files their keys have in `~/.ssh` now, with one write. How many changed.
    fn link(
        &self,
        store: &mut myxterm_sessions::Store,
        files: &BTreeMap<String, String>,
    ) -> Result<usize, String> {
        let changed = self.sessions.iter().filter_map(|(file, key)| {
            let now = store.get(&file.id)?;
            let copy = files.get(key)?;
            (takes_key(now, file, store) && !is_prod(now)).then(|| Entry {
                identity_file: Some(format!("~/.ssh/{copy}")),
                ..now.clone()
            })
        });
        let changed: Vec<Entry> = changed.collect();
        store.update_many(changed).map_err(|e| e.to_string())
    }
}

fn several_text() -> &'static str {
    tr!("The sessions come from several data folders of Xshell, each with SSH keys of its own.")
}

impl Workspace {
    /// Whether keys are being copied now: quitting would leave those that are there without their sessions.
    pub(super) fn copies_xshell_keys(&self, cx: &App) -> bool {
        let sheet = self.sheet.as_ref().map(|s| s.view.clone());
        let sheet = sheet.and_then(|v| v.downcast::<KeySheet>().ok());
        sheet.is_some_and(|s| s.read(cx).busy == Some(Busy::Copying))
    }
}

fn another_card() -> &'static str {
    tr!(
        "MyXterm didn't ask about the SSH keys, because another card is open. Close it and import the same file or folder again."
    )
}

/// Key name, file name in `~/.ssh`, and a second name of the file that stayed.
type OneDone = (String, String, Result<Option<NotRemoved>, Problem>);

/// What was typed, for the time of one run.
struct Secrets {
    /// Opens the keys that have one.
    typed: Option<Zeroizing<String>>,
    /// For the copies of those that have none.
    new: Option<Zeroizing<String>>,
}

/// Copies one key, or finds that its file is still there. Blocking.
fn copy_one(name: String, found: Found, dest: &Path, with: &Secrets) -> Option<OneDone> {
    let (it, result) = match found {
        Found::Ready(it) => {
            let protect = match &with.new {
                Some(new) if !it.encrypted => Protect::With(new),
                _ => Protect::AsOriginal,
            };
            let safe = it.encrypted || with.new.is_some();
            let result = match nsssh::import(&it, dest, with.typed.as_ref(), protect) {
                // Something else stored it meanwhile, without a passphrase: the new list says so.
                Ok(done) if safe && !done.encrypted => Err(Problem::NameTaken),
                other => other.map(|done| done.second_copy),
            };
            (it, result)
        }
        Found::InPlace(it) if nsssh::still_there(&it, dest) => (it, Ok(None)),
        Found::InPlace(it) => (it, Err(Problem::AnotherKey)),
        Found::Missing | Found::Unusable(_) => return None,
    };
    Some((name, it.file, result))
}

/// What became of the keys.
struct Done {
    /// Key name → its file in `~/.ssh`, for the keys that are there now.
    files: BTreeMap<String, String>,
    /// Second names of new key files that stayed.
    second: Vec<NotRemoved>,
}

struct Row {
    name: String,
    sessions: usize,
    /// Of these, the ones that were saved before this import.
    earlier: usize,
    found: Found,
}

impl Row {
    fn ready(&self) -> Option<&nsssh::Ready> {
        match &self.found {
            Found::Ready(ready) => Some(ready),
            _ => None,
        }
    }

    /// The key, if there is, or will be, a file in `~/.ssh` for it.
    fn usable(&self) -> Option<&nsssh::Ready> {
        match &self.found {
            Found::Ready(it) | Found::InPlace(it) => Some(it),
            Found::Missing | Found::Unusable(_) => None,
        }
    }

    /// The key can be copied and has no passphrase.
    fn bare(&self) -> bool {
        self.ready().is_some_and(|r| !r.encrypted)
    }

    fn locked(&self) -> bool {
        self.ready().is_some_and(|r| r.encrypted)
    }

    fn weak(&self) -> bool {
        let weak = |r: &nsssh::Ready| r.key.kind == "RSA" && r.key.bits < Some(WEAK_RSA);
        self.usable().is_some_and(weak)
    }

    /// Two lines: the name in Xshell with that of the copy and the sessions that use it, and what else is known.
    fn text(&self) -> (String, String) {
        let name = display_safe(&self.name);
        let known = |it: &nsssh::Ready, there: bool| {
            let sessions = trn!(
                ctx = "key list",
                n = self.sessions,
                one = "{n} session",
                other = "{n} sessions"
            );
            let lock = match (there, it.encrypted) {
                (false, true) => tr!(ctx = "key list", "with passphrase"),
                (false, false) => tr!(ctx = "key list", "no passphrase"),
                (true, true) => tr!("already there, with passphrase"),
                (true, false) => tr!("already there, no passphrase"),
            };
            let bits = it.key.bits.unwrap_or_default();
            (
                format!("{name} \u{2192} {} \u{b7} {sessions}", it.file),
                format!(
                    "{} {bits} \u{b7} {lock} \u{b7} {}",
                    it.key.kind, it.key.sha256
                ),
            )
        };
        match &self.found {
            Found::Ready(it) => known(it, false),
            Found::InPlace(it) => known(it, true),
            Found::Missing => (name.clone(), tr!("not in this folder").into()),
            Found::Unusable(why) => (name.clone(), problem(why)),
        }
    }
}

/// Why a key can't be copied, or wasn't.
fn problem(why: &Problem) -> String {
    match why {
        Problem::Unreadable(e) => tr!("can't be read: {e}", e = e),
        Problem::Key(nsssh::Error::NotAKey) => tr!("not an Xshell key file").into(),
        Problem::Key(nsssh::Error::Damaged) => tr!("the key file is damaged").into(),
        Problem::Key(nsssh::Error::Unsupported) => {
            tr!("this kind of key or encryption is not supported").into()
        }
        Problem::Key(nsssh::Error::NeedsPassphrase) => tr!("needs its passphrase").into(),
        Problem::Key(nsssh::Error::WrongPassphrase) => tr!("the passphrase doesn't open it").into(),
        Problem::SeveralFiles => tr!("several files have this name").into(),
        Problem::NoFreeName => tr!("every name for the copy is taken").into(),
        Problem::AnotherKey => tr!("the file has changed by now: look at the list again").into(),
        Problem::NameTaken => {
            tr!("something else got that name meanwhile: look at the list again").into()
        }
        Problem::ShortPassphrase => short_passphrase(),
        Problem::NotSaved(e) => e.clone(),
    }
}

fn short_passphrase() -> String {
    tr!(
        "Use a passphrase of at least {n} characters.",
        n = MIN_PASSPHRASE_CHARS
    )
}

/// Why there is no list: the key folder wasn't found.
fn not_found(why: &NotFound) -> String {
    let how =
        tr!("Choose it below: it is called UserKeys, in the SECSH folder of Xshell's data folder.");
    let what = match why {
        NotFound::Nowhere => tr!("Xshell's key folder is not near the sessions.").to_owned(),
        NotFound::StoppedAt(at, stop) => {
            let why = match stop {
                Stop::Root => tr!(safety, "it is the root of a drive"),
                Stop::SomebodyElses => tr!(safety, "it isn't yours"),
                Stop::NoOwner => tr!(safety, "nothing says whose it is"),
                Stop::WritableByOthers => tr!(safety, "others can write to it"),
                Stop::Unknown => tr!(safety, "its owner can't be read"),
            };
            tr!(
                safety,
                "Xshell's key folder was not found. The search ended at {folder}, because {why}: a key there could be somebody else's.",
                folder = shown(at),
                why = why
            )
        }
    };
    crate::lang::sentences(&what, how)
}

/// A folder as people write it, not as Windows resolves it (`\\?\C:\…`).
fn shown(folder: &Path) -> String {
    let text = folder.display().to_string();
    myxterm_files::local::without_verbatim(&text).unwrap_or(text)
}

/// Whether others may be able to change the folder `dir` or one of the key files.
fn open_to_others<'a>(dir: &Path, mut keys: impl Iterator<Item = &'a Found>) -> bool {
    let file = |f: &Found| matches!(f, Found::Ready(it) if nsssh::others_may_change(&it.path));
    nsssh::others_may_change(dir) || keys.any(file)
}

/// The key folder that was looked at.
struct Looked {
    dir: PathBuf,
    found: std::io::Result<nsssh::LookUp>,
    /// See [`open_to_others`].
    others: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Busy {
    Looking,
    Choosing,
    Copying,
}

struct KeySheet {
    dest: PathBuf,
    /// Where the keys were looked for, or why nowhere.
    dir: Result<PathBuf, NotFound>,
    /// See [`Looked::others`] and [`nsssh::LookUp::truncated`].
    others: bool,
    truncated: bool,
    rows: Vec<Row>,
    /// See [`Wanted::prod`].
    prod: usize,
    /// See [`Offer::passphrases`].
    passphrases: usize,
    problems: Vec<String>,
    busy: Option<Busy>,
    /// While keys are copied: the key at work, from 1, and how many there are.
    at: (usize, usize),
    /// "Stop" was pressed in the run that is on, or was the last one.
    stop: bool,
    /// Opens the keys that have one.
    passphrase: Entity<SecureInput>,
    /// For the copies of those that have none, twice.
    new: [Entity<SecureInput>; 2],
    /// The card asks whether keys are to be stored without a passphrase; the button says yes.
    asks: bool,
    /// When what is on the card now appeared: an Enter meant for what was there before doesn't answer it.
    since: std::time::Instant,
    opened: std::time::Instant,
    /// The last key that reached the card and no field or button of it: typed for a terminal, perhaps.
    last_key: Option<std::time::Instant>,
    focus: FocusHandle,
    /// The buttons: folder, skip (or stop), use.
    buttons: [FocusHandle; 3],
    scroll: ScrollHandle,
    _task: Option<Task<()>>,
    /// Gives the keyboard to the field after a pause.
    _hand: Option<Task<()>>,
    /// What is done with the keys ([`Workspace::xshell_keys_ready`]) and when the card closes: gone with the card.
    _done: Option<gpui::Subscription>,
}

impl gpui::EventEmitter<Closed> for KeySheet {}
impl gpui::EventEmitter<Done> for KeySheet {}

/// Names from a file for a line of text: safe to show, the first few.
fn listed(names: &[&str]) -> String {
    let shown: Vec<String> = names.iter().take(NAMES).map(|n| display_safe(n)).collect();
    let shown = shown.join(", ");
    match names.len().saturating_sub(NAMES) {
        0 => shown,
        more => tr!("{names} and {more} more", names = shown, more = more),
    }
}

impl KeySheet {
    fn new(
        wanted: Wanted,
        offer: &Offer,
        dest: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> KeySheet {
        let row = |(name, (sessions, earlier))| Row {
            name,
            sessions,
            earlier,
            found: Found::Missing,
        };
        let field = |hint, cx: &mut Context<Self>| cx.new(|cx| SecureInput::new(hint, cx));
        let mut sheet = KeySheet {
            dest,
            dir: Err(NotFound::Nowhere),
            others: false,
            truncated: false,
            rows: wanted.keys.into_iter().map(row).collect(),
            prod: wanted.prod,
            passphrases: offer.passphrases,
            problems: Vec::new(),
            busy: None,
            at: (0, 0),
            stop: false,
            passphrase: field(tr!("passphrase (optional)"), cx),
            new: [
                field(tr!("new passphrase (optional)"), cx),
                field(tr!("type it again"), cx),
            ],
            asks: false,
            since: cx.background_executor().now(),
            opened: cx.background_executor().now(),
            last_key: None,
            focus: cx.focus_handle(),
            buttons: std::array::from_fn(|_| cx.focus_handle().tab_stop(true)),
            scroll: ScrollHandle::new(),
            _task: None,
            _hand: None,
            _done: None,
        };
        // The button says what it does, which the fields decide.
        for field in [&sheet.passphrase].into_iter().chain(&sheet.new) {
            cx.observe(field, |_, _, cx| cx.notify()).detach();
        }
        // Also when the lock or a question in front of the card gives it back.
        cx.on_focus(&sheet.focus, window, |s, window, cx| {
            s.hand_over(window, cx);
        })
        .detach();
        let from = offer.from.clone();
        sheet.look(move || nsssh::find_dir(&from), window, cx);
        sheet
    }

    /// The card has the keyboard and its fields are there: the field gets it. The card can have come up in the middle of a
    /// word for a terminal, so that waits for a pause.
    fn hand_over(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self._hand = None;
        // What comes of the work that is on hands over again.
        if self.busy.is_some() || !self.focus.is_focused(window) {
            return;
        }
        if self.quiet(cx) {
            return self.take_keyboard(window, cx);
        }
        self._hand = Some(cx.spawn_in(window, async move |sheet, cx| {
            (cx.background_executor()
                .timer(crate::auth_card::TYPE_AHEAD_GRACE))
            .await;
            let _ = sheet.update_in(cx, |s, window, cx| s.hand_over(window, cx));
        }));
    }

    /// Looks the keys up in the folder that `find` gives.
    fn look(
        &mut self,
        find: impl FnOnce() -> Result<PathBuf, NotFound> + Send + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.busy = Some(Busy::Looking);
        let dest = self.dest.clone();
        let names: Vec<String> = self.rows.iter().map(|r| r.name.clone()).collect();
        let work = cx.background_spawn(async move {
            let dir = find()?;
            let found = nsssh::look_up(&dir, &dest, &names);
            let others = open_to_others(&dir, found.iter().flat_map(|all| &all.found));
            Ok(Looked { dir, found, others })
        });
        self._task = Some(cx.spawn_in(window, async move |sheet, cx| {
            let got = work.await;
            let _ = sheet.update_in(cx, |s, window, cx| s.looked_up(got, window, cx));
        }));
        cx.notify();
    }

    fn looked_up(
        &mut self,
        got: Result<Looked, NotFound>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.busy = None;
        self.since = cx.background_executor().now();
        match got {
            Err(why) => self.dir = Err(why),
            Ok(Looked {
                dir,
                found: Err(why),
                ..
            }) => self.problems.push(tr!(
                "{folder} can't be read: {why}",
                folder = shown(&dir),
                why = why
            )),
            Ok(Looked {
                dir,
                found: Ok(all),
                others,
            }) => {
                for (row, found) in self.rows.iter_mut().zip(all.found) {
                    row.found = found;
                }
                // What needs a look comes first, then what is copied.
                self.rows.sort_by_key(|r| match &r.found {
                    Found::Unusable(_) => 0,
                    Found::Missing => 1,
                    Found::Ready(_) => 2,
                    Found::InPlace(_) => 3,
                });
                (self.dir, self.others, self.truncated) = (Ok(dir), others, all.truncated);
                self.asks = false;
            }
        }
        self.hand_over(window, cx);
        cx.notify();
    }

    fn choose_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy.is_some() {
            return;
        }
        self.busy = Some(Busy::Choosing);
        let answer = crate::system_dialog::open_paths(
            gpui::PathPromptOptions {
                files: false,
                directories: true,
                multiple: false,
                prompt: Some(tr!("Xshell's key folder (UserKeys)").into()),
            },
            cx,
        );
        self._task = Some(cx.spawn_in(window, async move |sheet, cx| {
            let chosen = match answer.await {
                Ok(Ok(Some(paths))) => paths.into_iter().next(),
                _ => None,
            };
            let _ = sheet.update_in(cx, |s, window, cx| s.folder_chosen(chosen, window, cx));
        }));
    }

    /// The folder dialog is closed; `None`: cancelled. The button that had the keyboard was gone while it was open.
    fn folder_chosen(
        &mut self,
        chosen: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.busy = None;
        match chosen {
            Some(dir) => {
                // What it finds decides where the keyboard goes.
                window.focus(&self.focus, cx);
                self.problems.clear();
                // The data folder or SECSH is as good as UserKeys itself.
                let find = move || {
                    let inside = ["SECSH/UserKeys", "UserKeys"].map(|sub| dir.join(sub));
                    Ok(inside.into_iter().find(|d| d.is_dir()).unwrap_or(dir))
                };
                self.look(find, window, cx);
            }
            None => self.take_keyboard(window, cx),
        }
        cx.notify();
    }

    /// The keyboard goes to the passphrase if one is asked for, else to the card.
    fn take_keyboard(&self, window: &mut Window, cx: &mut Context<Self>) {
        let to = match self.rows.iter().any(Row::locked) {
            true => self.passphrase.focus_handle(cx),
            false => self.focus.clone(),
        };
        window.focus(&to, cx);
    }

    /// Whether the card says something that nobody can have read yet.
    fn unread(&self, cx: &App) -> bool {
        let now = cx.background_executor().now();
        now.duration_since(self.since) < crate::auth_card::TYPE_AHEAD_GRACE
    }

    /// Whether nobody has typed at the card for a moment, nor could have when it came up ([`crate::auth_card`]).
    fn quiet(&self, cx: &App) -> bool {
        let now = cx.background_executor().now();
        now.duration_since(self.last_key.unwrap_or(self.opened))
            >= crate::auth_card::TYPE_AHEAD_GRACE
    }

    fn count(&self, f: impl Fn(&Row) -> bool) -> usize {
        self.rows.iter().filter(|r| f(r)).count()
    }

    /// Whether the button does something for this key: copies it, or uses the file that is there.
    fn takes(&self, row: &Row, cx: &App) -> bool {
        match &row.found {
            Found::Ready(r) => !r.encrypted || !self.passphrase.read(cx).is_empty(),
            Found::InPlace(_) => true,
            Found::Missing | Found::Unusable(_) => false,
        }
    }

    /// The new passphrase, if one was typed for the keys without one: checked and taken out of its fields.
    fn new_passphrase(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Result<Option<Zeroizing<String>>, String> {
        let [new, again] = &self.new;
        if !self.rows.iter().any(Row::bare) {
            return Ok(None);
        }
        let typed = new.read(cx);
        if typed.is_empty() && again.read(cx).is_empty() {
            return Ok(None);
        }
        let checked = match typed.check_again(again.read(cx)) {
            Err(Again::Empty) => Err(tr!("Type the new passphrase in both fields.").to_owned()),
            Err(why) => Err(crate::keys_view::passphrase_refused(why).to_owned()),
            Ok(()) if typed.char_count() < MIN_PASSPHRASE_CHARS => Err(short_passphrase()),
            Ok(()) => Ok(()),
        };
        again.update(cx, |t, cx| t.clear(cx));
        checked?;
        Ok(Some(new.update(cx, |t, cx| t.take_zeroizing(cx))))
    }

    /// What the button says. It names the keys that get no passphrase only while that is asked and none is typed.
    fn use_text(&self, cx: &App) -> String {
        if self.asks && self.new.iter().all(|f| f.read(cx).is_empty()) {
            let n = self.count(Row::bare);
            tr!(button, "Use keys, {n} without passphrase", n = n)
        } else {
            let n = self.count(|r| self.takes(r, cx));
            tr!(button, "Use keys ({n})", n = n)
        }
    }

    /// The button, or Enter in a field: copies in the background; the passphrase fields are empty again at once. `yes`: it
    /// was the button, which answers whether keys are to be stored without a passphrase.
    fn go(&mut self, yes: bool, window: &mut Window, cx: &mut Context<Self>) {
        // A second press finds the first one at work.
        if self.busy.is_some() || !self.rows.iter().any(|r| self.takes(r, cx)) {
            return;
        }
        let refused = self.passphrase.read(cx).input_problem();
        let refused = refused.map(|why| problem_text(why).to_owned());
        let new = match refused.map_or_else(|| self.new_passphrase(cx), Err) {
            Ok(new) => new,
            Err(why) => {
                // The question isn't on the card any more.
                self.asks = false;
                self.problems = vec![why];
                return cx.notify();
            }
        };
        // No key is stored without a passphrase before that was asked, also if the original has none.
        let bare = self.count(Row::bare);
        if new.is_none() && bare > 0 && !(yes && self.asks) {
            self.asks = true;
            window.focus(&self.new[0].focus_handle(cx), cx);
            self.since = cx.background_executor().now();
            self.problems = vec![trn!(
                safety,
                n = bare,
                one = "Store {n} key without a passphrase? Press the button again, or type a new passphrase first.",
                other = "Store {n} keys without a passphrase? Press the button again, or type a new passphrase first."
            )];
            return cx.notify();
        }
        self.asks = false;
        let keys: Vec<(String, Found)> = (self.rows.iter().filter(|r| self.takes(r, cx)))
            .map(|r| (r.name.clone(), r.found.clone()))
            .collect();
        let typed = self.passphrase.update(cx, |t, cx| t.take_zeroizing(cx));
        let typed: Option<Zeroizing<String>> = Some(typed).filter(|p| !p.is_empty());
        (self.busy, self.at, self.stop) = (Some(Busy::Copying), (0, keys.len()), false);
        self.problems.clear();
        // The fields and the button are gone while it works.
        window.focus(&self.focus, cx);
        let dest = self.dest.clone();
        let dir = self.dir.clone().unwrap_or_default();
        let said = self.others;
        let judged = cx.background_spawn(async move {
            // Judged once more: what the card says about the folder is still true, or nothing is copied.
            let worse = !said && open_to_others(&dir, keys.iter().map(|(_, f)| f));
            (!worse).then_some(keys)
        });
        let with = Arc::new(Secrets { typed, new });
        self._task = Some(cx.spawn_in(window, async move |sheet, cx| {
            let done = match judged.await {
                None => None,
                Some(keys) => {
                    let mut done = Vec::new();
                    for (name, found) in keys {
                        let goes_on = sheet.update(cx, |s, cx| s.next_key(cx));
                        if !goes_on.unwrap_or(false) {
                            break;
                        }
                        let (dest, with) = (dest.clone(), with.clone());
                        let one =
                            cx.background_spawn(async move { copy_one(name, found, &dest, &with) });
                        let Some(one) = one.await else { continue };
                        // A full disk is full for the next one, too.
                        let full = matches!(one.2, Err(Problem::NotSaved(_)));
                        done.push(one);
                        if full {
                            break;
                        }
                    }
                    Some(done)
                }
            };
            // The passphrases are wiped before anything else is done.
            drop(with);
            let _ = sheet.update_in(cx, |s, window, cx| s.copied(done, window, cx));
        }));
        cx.notify();
    }

    /// Whether the next key is copied: not after "Stop".
    fn next_key(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.stop {
            self.at.0 += 1;
            cx.notify();
        }
        !self.stop
    }

    /// The key at work is still finished, the next one isn't begun.
    fn stop(&mut self, cx: &mut Context<Self>) {
        self.stop = true;
        cx.notify();
    }

    fn copied(&mut self, done: Option<Vec<OneDone>>, window: &mut Window, cx: &mut Context<Self>) {
        self.busy = None;
        self.since = cx.background_executor().now();
        // With the last key it came too late.
        self.stop &= self.at.0 < self.at.1;
        // Somebody may have typed on, and "Stop" is "Skip keys" now: the card has the keyboard, and the field gets it after
        // a pause. It isn't taken from the lock or a question in front of the card.
        if self.focus.contains_focused(window, cx) {
            window.focus(&self.focus, cx);
        }
        let Some(done) = done else {
            self.problems = vec![
                tr!(
                    safety,
                    "Nothing was copied: the key folder can't be checked any more, or others may be able to change it by now."
                )
                .into(),
            ];
            if let Ok(dir) = self.dir.clone() {
                self.look(move || Ok(dir), window, cx);
            }
            return;
        };
        let (mut files, mut second) = (BTreeMap::new(), Vec::new());
        // One line for each reason: a passphrase can open none of a hundred keys.
        let mut failed: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut look_again = false;
        for (name, file, done) in done {
            match done {
                Ok(stays) => {
                    second.extend(stays);
                    files.insert(name, file);
                }
                Err(why) => {
                    look_again |= matches!(why, Problem::AnotherKey | Problem::NameTaken);
                    failed.entry(problem(&why)).or_default().push(name);
                }
            }
        }
        self.rows.retain(|r| !files.contains_key(&r.name));
        let stopped = self.stop.then(|| {
            let there: Vec<&str> = files.values().map(String::as_str).collect();
            match there.is_empty() {
                true => tr!("Stopped before a key was copied.").to_owned(),
                false => tr!(
                    "Stopped. In ~/.ssh now: {names}. The keys that are still on the list were not copied.",
                    names = listed(&there)
                ),
            }
        });
        cx.emit(Done { files, second });
        if failed.is_empty() && stopped.is_none() {
            return cx.emit(Closed);
        }
        let line = |(why, names): (String, Vec<String>)| {
            let names: Vec<&str> = names.iter().map(String::as_str).collect();
            tr!("{names}: {why}.", names = listed(&names), why = why)
        };
        self.problems = (stopped.into_iter())
            .chain(failed.into_iter().map(line))
            .collect();
        // The rest can be tried again, with another passphrase or, if the files have changed, with a new list.
        if let (true, Ok(dir)) = (look_again, self.dir.clone()) {
            self.look(move || Ok(dir), window, cx);
        }
        self.hand_over(window, cx);
        cx.notify();
    }

    /// Skip / Esc. While keys are copied it is "Stop": the card stays and says what is copied and what isn't.
    fn close(&mut self, cx: &mut Context<Self>) {
        if self.busy == Some(Busy::Copying) {
            return self.stop(cx);
        }
        // Meant for a run that has just ended: what came of it is still to be read.
        if self.at.1 > 0 && self.unread(cx) {
            return;
        }
        for field in [&self.passphrase].into_iter().chain(&self.new) {
            field.update(cx, |t, cx| t.clear(cx));
        }
        cx.emit(Closed);
    }

    /// Tab: the fields, then the buttons, of those that are there.
    fn tab(&self, back: bool, window: &mut Window, cx: &mut Context<Self>) {
        let mut stops = Vec::new();
        if self.busy.is_none() {
            if self.rows.iter().any(Row::locked) {
                stops.push(self.passphrase.focus_handle(cx));
            }
            if self.rows.iter().any(Row::bare) {
                stops.extend(self.new.iter().map(|f| f.focus_handle(cx)));
            }
        }
        let [folder, skip, go] = &self.buttons;
        let idle = self.busy.is_none();
        stops.extend(idle.then(|| folder.clone()));
        stops.push(skip.clone());
        let any = self.rows.iter().any(|r| self.takes(r, cx));
        stops.extend((idle && any).then(|| go.clone()));
        let n = stops.len();
        let to = match stops.iter().position(|h| h.is_focused(window)) {
            Some(i) if back => stops.get((i + n - 1) % n),
            Some(i) => stops.get((i + 1) % n),
            None => stops.first(),
        };
        if let Some(to) = to {
            window.focus(to, cx);
        }
    }

    /// What is said above the list: (text, whether it is a warning). Short, and no line grows with the number of keys.
    fn lines(&self) -> Vec<(String, bool)> {
        match self.busy {
            Some(Busy::Looking) => {
                return vec![(tr!("Looking for the keys\u{2026}").into(), false)];
            }
            Some(Busy::Copying) => {
                let (n, all) = self.at;
                let text = match (n, self.stop) {
                    (0, _) => tr!("Copying the keys\u{2026}").to_owned(),
                    (_, false) => {
                        tr!(
                            "Copying the keys: key {n} of {all}\u{2026}",
                            n = n,
                            all = all
                        )
                    }
                    (_, true) => tr!("Stopping after key {n} of {all}\u{2026}", n = n, all = all),
                };
                return vec![(text, false)];
            }
            Some(Busy::Choosing) | None => {}
        }
        let dir = match &self.dir {
            Ok(dir) => dir,
            Err(why) => return vec![(not_found(why), true)],
        };
        let mut out = Vec::new();
        let ready = self.count(|r| r.ready().is_some());
        if ready == 0 {
            out.push((
                tr!("No key to copy in {folder}.", folder = shown(dir)),
                false,
            ));
        } else {
            out.push((
                trn!(
                    n = ready,
                    one = "{n} key to copy from {folder} to {dest}. Xshell's own file stays as it is, and nothing is overwritten.",
                    other = "{n} keys to copy from {folder} to {dest}. Xshell's own files stay as they are, and nothing is overwritten.",
                    folder = shown(dir),
                    dest = self.dest.display()
                ),
                false,
            ));
        }
        let earlier = self.rows.iter().filter(|r| r.usable().is_some());
        let earlier: usize = earlier.map(|r| r.earlier).sum();
        if earlier > 0 {
            out.push((
                tr!(
                    "Sessions saved earlier that also get a key: {n}.",
                    n = earlier
                ),
                false,
            ));
        }
        if self.others {
            out.push((
                tr!(safety, "Others may be able to change the files in this folder: compare the fingerprints.").into(),
                true,
            ));
        }
        let weak = self.count(Row::weak);
        if weak > 0 {
            out.push((
                trn!(
                    safety,
                    n = weak,
                    one = "{n} RSA key has fewer than {bits} bits: many servers refuse it.",
                    other = "{n} RSA keys have fewer than {bits} bits: many servers refuse them.",
                    bits = WEAK_RSA
                ),
                true,
            ));
        }
        let left = self.count(|r| r.usable().is_none());
        if left > 0 {
            let text = trn!(
                n = left,
                one = "{n} key can't be copied, see the list. Its sessions stay without a key.",
                other =
                    "{n} keys can't be copied, see the list. Their sessions stay without a key."
            );
            out.push((text, true));
        }
        if self.truncated {
            out.push((
                tr!("Not all of the folder was read: more keys can be there.").into(),
                true,
            ));
        }
        out
    }

    /// What is said below the list: nothing that has to be read before the button.
    fn notes(&self) -> Vec<String> {
        let mut out = Vec::new();
        let renamed = |r: &Row| r.ready().is_some_and(|ready| ready.file != r.name);
        if self.rows.iter().any(renamed) {
            out.push(tr!("A copy gets another name if its own is taken, has a space or letters like \u{fc}, or starts with id: SSH tools use such keys for every server.").into());
        }
        if self.passphrases > 0 {
            out.push(tr!(
                "Passphrases that Xshell saved with the sessions aren't read: {n}.",
                n = self.passphrases
            ));
        }
        if self.prod > 0 {
            out.push(tr!(
                "PROD sessions that are left as they are: {n}.",
                n = self.prod
            ));
        }
        out.push(tr!("Skipped keys can come later: import the same file or folder again.").into());
        out
    }

    /// What is said above the field for the locked keys. Which they are is in the list.
    fn locked_text(&self) -> String {
        let text = trn!(
            n = self.count(Row::locked),
            one = "{n} key has a passphrase. Type it to copy the key, which keeps it. It is used once and not stored.",
            other = "{n} keys have a passphrase. Type one to copy the keys it opens, which keep it. It is used once and not stored."
        );
        if self.count(|r| r.usable().is_some()) > self.count(Row::locked) {
            crate::lang::sentences(&text, tr!("Leave this empty to go on without."))
        } else {
            text
        }
    }

    /// What is said above the fields for the keys without a passphrase.
    fn bare_text(&self) -> String {
        trn!(
            safety,
            n = self.count(Row::bare),
            one = "{n} key has no passphrase, and neither will its copy: anyone who gets the file can sign in with it. You can set one for the copy here; it is not stored.",
            other = "{n} keys have no passphrase, and neither will their copies: anyone who gets a file can sign in with it. You can set one for the copies here; it is not stored."
        )
    }
}

fn line(text: impl IntoElement, warn: bool) -> gpui::Div {
    div()
        .text_size(px(size::UI_SECONDARY))
        .text_color(c(if warn {
            color::WARN
        } else {
            color::TEXT_SECONDARY
        }))
        .child(text)
}

impl Render for KeySheet {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let idle = self.busy.is_none();
        let n = self.rows.iter().filter(|r| self.takes(r, cx)).count();
        let block = |selector: &'static str| {
            div()
                .debug_selector(move || selector.into())
                .flex()
                .flex_col()
                .gap_2()
        };
        let locked = (idle && self.rows.iter().any(Row::locked)).then(|| {
            block("xshell-keys-locked")
                .child(line(page_text(TEXTS, self.locked_text()), false))
                .child(self.passphrase.clone())
        });
        let bare = (idle && self.rows.iter().any(Row::bare)).then(|| {
            let [new, again] = self.new.clone().map(|f| div().flex_1().min_w_0().child(f));
            block("xshell-keys-bare")
                .child(line(page_text(TEXTS, self.bare_text()), true))
                .child(div().flex().gap_2().child(new).child(again))
        });
        let problems = self.problems.join("\n");
        let problems = (!problems.is_empty()).then(|| {
            line(page_text(TEXTS, problems.clone()), true)
                .id("xshell-keys-problem")
                .debug_selector(|| "xshell-keys-problem".into())
                .role(gpui::Role::Alert)
                .aria_label(problems)
        });
        let list = (idle && self.dir.is_ok()).then(|| {
            let mut list = div().flex().flex_col().gap_2();
            for (i, r) in self.rows.iter().enumerate() {
                let (name, more) = r.text();
                let bad = r.weak() || r.usable().is_none();
                let name = div()
                    .text_color(c(color::TEXT))
                    .child(list_text(TEXTS, i, name));
                let row = div().debug_selector(move || format!("xshell-key-{i}"));
                list = list.child(row.child(name).child(line(list_text(TEXTS, i, more), bad)));
            }
            for (i, note) in self.notes().into_iter().enumerate() {
                list = list.child(line(list_text(TEXTS, i, note), false));
            }
            list
        });
        let [folder, skip, go] = &self.buttons;
        sheet_frame(
            "xshell-keys",
            tr!("SSH keys from Xshell"),
            &self.focus,
            640.0,
        )
        .own_keys(&self.scroll)
        .on_key_down(cx.listener(|s, ev: &KeyDownEvent, window, cx| {
            let k = &ev.keystroke;
            if s.focus.is_focused(window) {
                let now = cx.background_executor().now();
                let settled = now.duration_since(s.opened) >= crate::auth_card::TYPE_AHEAD_GRACE;
                let harmless = matches!(k.key.as_str(), "escape" | "pageup" | "pagedown");
                let passes = s.quiet(cx) || settled && harmless;
                s.last_key = Some(now);
                if !passes {
                    return cx.stop_propagation();
                }
            }
            match k.key.as_str() {
                // The Enter that pressed Import, still held, answers nothing here.
                "enter" | "escape" if crate::held_key::held(ev, cx) => {}
                "escape" => s.close(cx),
                "tab" => s.tab(k.modifiers.shift, window, cx),
                "pageup" | "pagedown" => {
                    crate::page_scroll::by_page(&s.scroll, k.key == "pagedown");
                    cx.notify();
                }
                "enter" => {
                    let fields = [&s.passphrase].into_iter().chain(&s.new);
                    let mut fields = fields.filter(|f| f.focus_handle(cx).is_focused(window));
                    let Some(empty) = fields.next().map(|f| f.read(cx).is_empty()) else {
                        return;
                    };
                    drop(fields);
                    // Without a passphrase it would copy the open keys and leave the locked one that was asked about.
                    if !empty && !s.unread(cx) {
                        s.go(false, window, cx);
                    }
                }
                _ => return,
            }
            cx.stop_propagation();
        }))
        .children(
            (self.lines().into_iter().enumerate())
                .map(|(i, (text, warn))| line(list_text(TEXTS, i, text), warn)),
        )
        .children(locked)
        .children(bare)
        .children(problems)
        .children(list)
        .footer(
            div()
                .flex()
                .flex_wrap()
                .gap_2()
                .when(idle, |d| {
                    d.child(
                        Workspace::button(
                            "xshell-keys-folder",
                            "folder",
                            tr!(button, "Choose key folder\u{2026}"),
                            false,
                        )
                        .track_focus(folder)
                        .on_click(cx.listener(|s, _, window, cx| s.choose_folder(window, cx))),
                    )
                })
                .child(div().flex_1())
                .child(match self.busy {
                    Some(Busy::Copying) => {
                        let label = tr!(button, ctx = "keys from Xshell", "Stop");
                        Workspace::button("xshell-keys-stop", "", label, false)
                            .track_focus(skip)
                            .debug_selector(|| "xshell-keys-stop".into())
                            .when(self.stop, |d| d.opacity(0.5))
                            .on_click(cx.listener(|s, ev: &gpui::ClickEvent, window, cx| {
                                window.focus(&s.focus, cx);
                                // It is where the button was that began: the second half of a double click isn't for it.
                                if ev.click_count() < 2 {
                                    s.stop(cx);
                                }
                            }))
                    }
                    _ => Workspace::button("xshell-keys-skip", "", tr!(button, "Skip keys"), false)
                        .track_focus(skip)
                        .debug_selector(|| "xshell-keys-skip".into())
                        .on_click(cx.listener(|s, _, _, cx| s.close(cx))),
                })
                .when(idle && n > 0, |d| {
                    d.child(
                        Workspace::button_kind(
                            "xshell-keys-use",
                            "",
                            self.use_text(cx),
                            ButtonKind::Primary,
                        )
                        .track_focus(go)
                        .debug_selector(|| "xshell-keys-use".into())
                        .on_click(cx.listener(
                            |s, ev: &gpui::ClickEvent, window, cx| {
                                // Nor does the second half of a double click answer the question.
                                let by_key = matches!(ev, gpui::ClickEvent::Keyboard(_));
                                if !((by_key || s.asks) && s.unread(cx)) {
                                    s.go(true, window, cx);
                                } else if s.asks {
                                    // It took the keyboard along, and Enter would answer.
                                    window.focus(&s.new[0].focus_handle(cx), cx);
                                }
                            },
                        )),
                    )
                }),
        )
        .finish()
    }
}

impl Workspace {
    /// Opens the sheet when a saved session can take one of the keys. Otherwise says why there is none.
    /// `passwords`: taken if the sheet will open, and offered when it is closed.
    pub(super) fn offer_xshell_keys(
        &mut self,
        offer: Option<Offer>,
        passwords: &mut Option<Arc<crate::moba_passwords::Offer>>,
        cx: &mut Context<Self>,
    ) -> Option<String> {
        let (offer, dest) = (offer?, myxterm_ssh::default_ssh_dir()?);
        let store = self.store.as_ref()?;
        if offer.several {
            return Some(crate::lang::sentences(
                several_text(),
                tr!(
                    "To be asked about the keys, delete these sessions first and import one Sessions folder at a time."
                ),
            ));
        }
        // The sessions couldn't point at the copies.
        if store.read_only() || myxterm_sessions::data_writable().is_err() {
            return Some(tr!("The SSH keys were left out: the sessions can't be saved.").into());
        }
        let wanted = offer.wanted(store);
        if wanted.keys.is_empty() {
            return Some(tr!("No session takes an SSH key from Xshell: they already have a key or another login, lead elsewhere by now, or are PROD.").into());
        }
        if self.sheet.is_some() {
            return Some(another_card().into());
        }
        let passwords = passwords.take();
        self.in_main(cx, move |ws, window, cx| {
            // One can have come up since: then no card is made that nobody sees, and no folder is read for it.
            if ws.sheet.is_some() {
                let said = ws.info.take();
                let said = said.map(|s| crate::lang::sentences(&s, another_card()));
                ws.info = Some(said.unwrap_or_else(|| another_card().into()));
                ws.passwords_after_keys(passwords.as_ref(), cx);
                return cx.notify();
            }
            let sheet = cx.new(|cx| KeySheet::new(wanted, &offer, dest, window, cx));
            let mut linked = 0;
            let sub = cx.subscribe(&sheet, move |ws, _, done: &Done, cx| {
                ws.xshell_keys_ready(&offer, done, &mut linked, cx);
            });
            // The card closes by itself after the last key. If MyXterm asks about quitting then, the keyboard stays there.
            let stays = ws.hub_subscribe(&sheet, cx, |ws, _, _: &Closed, _, _| {
                if let (true, Some(s)) = (ws.pending_close.is_some(), &mut ws.sheet) {
                    s.back = Some(ws.close_focus.clone());
                }
            });
            let then = cx.subscribe(&sheet, move |ws, _, _: &Closed, cx| {
                ws.passwords_after_keys(passwords.as_ref(), cx);
            });
            sheet.update(cx, |s, _| {
                let stays = gpui::Subscription::join(stays, then);
                s._done = Some(gpui::Subscription::join(sub, stays));
            });
            let focus = sheet.read(cx).focus.clone();
            ws.open_sheet(sheet, &focus, window, cx);
        });
        None
    }

    /// The card of the keys is closed, or didn't come up after all: the passwords that the import promised to ask about.
    fn passwords_after_keys(
        &mut self,
        passwords: Option<&Arc<crate::moba_passwords::Offer>>,
        cx: &mut Context<Self>,
    ) {
        if passwords.is_none() || self.offer_passwords(passwords, cx) {
            return;
        }
        let text = tr!(
            "The saved passwords from Xshell weren't imported: no session takes one now, or another card is open."
        );
        let said = self.info.take();
        self.info = Some(said.map_or_else(|| text.into(), |s| crate::lang::sentences(&s, text)));
        cx.notify();
    }

    /// `linked`: how many sessions got a key from this card so far.
    fn xshell_keys_ready(
        &mut self,
        offer: &Offer,
        done: &Done,
        linked: &mut usize,
        cx: &mut Context<Self>,
    ) {
        let now = match self.store.as_mut() {
            Some(store) => offer.link(store, &done.files),
            None => Err(tr!("saved sessions are unavailable").to_owned()),
        };
        let second = done.second.first().map(crate::keys_view::second_name_text);
        let failed = match now {
            Ok(0) if done.files.is_empty() => None,
            Ok(0) => {
                let m = tr!("The keys are in ~/.ssh, but no session takes them any more.");
                self.info = Some(m.into());
                None
            }
            Ok(n) => {
                *linked += n;
                self.info = Some(tr!(
                    "Sessions that got a key from Xshell: {n}.",
                    n = *linked
                ));
                None
            }
            Err(e) => Some(tr!(
                "The keys are in ~/.ssh, but the sessions couldn't be saved: {e}",
                e = e
            )),
        };
        self.banner = match (failed, second) {
            (Some(a), Some(b)) => Some(crate::lang::sentences(&a, &b)),
            (None, None) => self.banner.take(),
            (a, b) => a.or(b),
        };
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::super::hosts_ui_tests;
    use super::*;
    use gpui::{TestAppContext, VisualTestContext};
    use myxterm_sessions::Store;

    /// A made-up key (the seed is 32 times 42), as Xshell writes it: open, and with the passphrase [`PHRASE`].
    const OPEN: &str = "bnNzc2gta2V5LXY2AAAAAARub25lAAAABG5vbmUAAAAAAAAAAQAAAFgHBwcHBwcH\n\
        BwAAAEAqKioqKioqKioqKioqKioqKioqKioqKioqKioqKioqKhl/ayPhbIUyxqvI\n\
        OPrNXqeJvgx2spIDNAOb+os9No1hAAAAA29wcwECAwQF";
    const LOCKED: &str = "bnNzc2gta2V5LXY2AAAAAAphZXMyNTYtY2JjAAAABmJjcnlwdAAAABgAAAAQCQkJ\n\
        CQkJCQkJCQkJCQkJCQAAABAAAAABAAAAYPsIXW2BCDQGY+v9Rj0UbTdF+sYv0dp5\n\
        YvyON1YSyNCNhk4+HIcFQPLfgl7XX3biUx6OdoEyNm0OpzT9qssoyLYgYi5AJv7h\n\
        MQP7zP5x1iqm2r4fe6tbuFpW4vWimtqT1w==";
    const PHRASE: &str = "made-up passphrase";

    fn key_file(private: &str) -> String {
        // Split, as in nsssh.rs: secret scanners look for the whole line.
        let line = |what: &str| format!("---- {what} NSSSH {} ----", "PRIVATE KEY");
        let public = "AAAAC3NzaC1lZDI1NTE5AAAAIBl/ayPhbIUyxqvIOPrNXqeJvgx2spIDNAOb+os9\nNo1h";
        format!(
            "{}\nComment: ops\nKey: 2, ssh-ed25519\n{public}\n{private}\n{}\n",
            line("BEGIN"),
            line("END")
        )
    }

    fn session(id: &str, host: &str) -> Entry {
        Entry {
            id: id.into(),
            name: id.into(),
            host: host.into(),
            port: Some(22),
            user: Some("ops".into()),
            ..Entry::default()
        }
    }

    /// Only a session that is still what the file says, without a key and not PROD, is offered one and gets one.
    #[test]
    fn a_key_goes_only_to_the_session_of_the_file() {
        use myxterm_sessions::{FolderSignIn, Op, SignInWith};
        let dir = std::env::temp_dir().join(format!("myxterm-xshell-keys-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("folder");
        let mut store = Store::load(dir.join("sessions.toml")).expect("store");
        let (a, b) = (session("a", "192.0.2.1"), session("b", "192.0.2.2"));
        let entries = vec![a.clone(), b.clone()];
        let stored = vec![
            ("a".into(), "lab".into()),
            ("b".into(), "gone".into()),
            ("nobody".into(), "lab".into()),
        ];
        assert!(Offer::new(&entries, Vec::new(), 0, Path::new("/x")).is_none());
        let offer = Offer::new(&entries, stored, 0, Path::new("/x")).expect("keys");
        store.import(entries).expect("import");
        let files = BTreeMap::from([("lab".to_string(), "xshell-lab".to_string())]);
        assert_eq!(offer.wanted(&store).keys.len(), 2);

        let changes: [fn(&mut Entry); 9] = [
            |e| e.host = "192.0.2.9".into(),
            |e| e.port = Some(2222),
            |e| e.user = Some("root".into()),
            |e| e.jump = Some("ops@gw.lab".into()),
            |e| e.identity_file = Some("~/.ssh/mine".into()),
            |e| e.environment = Some("prod".into()),
            |e| e.credential = Some("c1".into()),
            |e| e.ssh.ask_sign_in = true,
            |e| e.own.sign_in = true,
        ];
        for (i, change) in changes.into_iter().enumerate() {
            let mut e = a.clone();
            change(&mut e);
            store.update(e.clone()).expect("update");
            let now = offer.wanted(&store);
            let got = (now.keys.contains_key("lab"), now.prod);
            assert_eq!(got, (false, usize::from(i == 5)), "{i}");
            assert_eq!(offer.link(&mut store, &files), Ok(0), "{i}");
            let now = store.get("a").expect("a");
            assert_eq!(now.identity_file, e.identity_file, "{i}");
        }
        // Its folder says how it signs in: the key would take the place of that.
        let mut e = a.clone();
        e.folder = vec!["Lab".into()];
        store.update(e).expect("moved");
        let with = Some(SignInWith::Login("c-folder".into()));
        let sign_in = Some(FolderSignIn {
            with,
            ..Default::default()
        });
        let path = vec!["Lab".into()];
        store
            .apply(Op::SetFolderSignIn { path, sign_in })
            .expect("set");
        assert!(!offer.wanted(&store).keys.contains_key("lab"));
        assert_eq!(offer.link(&mut store, &files), Ok(0));
        store.update(a).expect("back");
        assert_eq!(offer.link(&mut store, &files), Ok(1));
        let saved = Store::load(dir.join("sessions.toml")).expect("read again");
        let key = |id: &str| saved.get(id).expect("session").identity_file.clone();
        assert_eq!(key("a").as_deref(), Some("~/.ssh/xshell-lab"));
        assert_eq!(key("b"), None, "its key wasn't copied");
        std::fs::remove_dir_all(&dir).expect("clean up");
    }

    fn offer(sessions: Vec<(Entry, String)>, from: &Path) -> Offer {
        Offer {
            sessions,
            from: from.into(),
            passphrases: 0,
            several: false,
            earlier: Default::default(),
        }
    }

    fn wanted(keys: &[&str]) -> Wanted {
        Wanted {
            keys: keys.iter().map(|k| (k.to_string(), (1, 0))).collect(),
            prod: 0,
        }
    }

    /// `n` keys of all sorts, as a look-up gives them.
    fn rows(n: usize) -> Vec<Row> {
        let key = nsssh::parse(key_file(OPEN).as_bytes())
            .expect("a key")
            .info();
        let row = |i: usize| {
            let mut key = key.clone();
            if i % 10 == 3 {
                (key.kind, key.bits) = ("RSA", Some(1024));
            }
            let name = format!("Work key {i:03}");
            let found = match i % 10 {
                7 => Found::Missing,
                8 => Found::Unusable(Problem::SeveralFiles),
                n => {
                    let it = Box::new(nsssh::Ready {
                        path: format!("/x/{name}.pri").into(),
                        key,
                        encrypted: i % 2 == 1 && i != 19,
                        file: format!("Work-key-{i:03}"),
                    });
                    match n {
                        9 => Found::InPlace(it),
                        _ => Found::Ready(it),
                    }
                }
            };
            Row {
                name,
                sessions: 1,
                earlier: 1,
                found,
            }
        };
        (0..n).map(row).collect()
    }

    #[test]
    fn a_row_says_what_a_key_is_and_what_becomes_of_it() {
        let print = "SHA256:";
        let text: Vec<_> = rows(20).iter().map(Row::text).collect();
        assert_eq!(
            text[0].0,
            "Work key 000 \u{2192} Work-key-000 \u{b7} 1 session"
        );
        let start = format!("Ed25519 256 \u{b7} no passphrase \u{b7} {print}");
        assert!(text[0].1.starts_with(&start), "{:?}", text[0]);
        let start = format!("RSA 1024 \u{b7} with passphrase \u{b7} {print}");
        assert!(text[3].1.starts_with(&start), "{:?}", text[3]);
        assert_eq!(
            text[7],
            ("Work key 007".into(), "not in this folder".into())
        );
        assert_eq!(text[8].1, "several files have this name");
        let start = format!("Ed25519 256 \u{b7} already there, with passphrase \u{b7} {print}");
        assert!(text[9].1.starts_with(&start), "{:?}", text[9]);
        assert!(text[19].1.contains("already there, no passphrase"));
        let mut bad = rows(1).remove(0);
        bad.name = "lab\u{202e}\n".into();
        assert!(bad.text().0.starts_with("lab\u{fffd}\u{fffd} "));
    }

    #[test]
    fn why_there_is_no_list_is_said() {
        let near = not_found(&NotFound::Nowhere);
        assert!(near.starts_with("Xshell's key folder is not near the sessions. Choose it"));
        let at = |stop| not_found(&NotFound::StoppedAt("/tmp/xts".into(), stop));
        for (stop, why) in [
            (Stop::Root, "the root of a drive"),
            (Stop::SomebodyElses, "it isn't yours"),
            (Stop::NoOwner, "whose it is"),
            (Stop::WritableByOthers, "others can write to it"),
            (Stop::Unknown, "its owner can't be read"),
        ] {
            let text = at(stop);
            assert!(
                text.contains("ended at /tmp/xts, because") && text.contains(why),
                "{text}"
            );
            assert!(text.contains("UserKeys"), "the way out: {text}");
        }
    }

    fn sheet_of(ws: &Entity<Workspace>, n: usize, cx: &mut VisualTestContext) -> Entity<KeySheet> {
        ws.update_in(cx, |ws, window, cx| {
            let offer = Offer {
                passphrases: 3,
                ..offer(Vec::new(), "/nowhere".as_ref())
            };
            let sheet = cx.new(|cx| {
                let wanted = Wanted {
                    prod: 2,
                    ..wanted(&["x"])
                };
                let mut s = KeySheet::new(wanted, &offer, "/home/ops/.ssh".into(), window, cx);
                (s._task, s.busy) = (None, None);
                s.rows = rows(n);
                s.dir = Ok("/home/ops/Documents/NetSarang Computer/8/SECSH/UserKeys".into());
                (s.others, s.truncated) = (true, true);
                s
            });
            let focus = sheet.read(cx).focus.clone();
            ws.open_sheet(sheet.clone(), &focus, window, cx);
            sheet
        })
    }

    #[test]
    fn one_ten_and_two_hundred_keys_fit() {
        hosts_ui_tests::in_profile("workspace::xshell_keys::tests::sizes_child");
    }

    /// Every warning there is, in every language, at 1024 x 700: the fields and the buttons are in sight, the list
    /// begins there, and Page Down reaches its end.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by one_ten_and_two_hundred_keys_fit"]
    fn sizes_child(cx: &mut TestAppContext) {
        use myxterm_l10n::Lang;
        let (ws, cx) = hosts_ui_tests::open(cx, 0);
        cx.update(|_, cx| crate::bindings(cx));
        cx.simulate_resize(gpui::size(px(1024.0), px(700.0)));
        for lang in Lang::SHIPPED {
            for n in [1, 10, 200] {
                myxterm_l10n::with_lang(lang, || {
                    let sheet = sheet_of(&ws, n, cx);
                    cx.run_until_parked();
                    let at = |cx: &mut VisualTestContext, s: String| {
                        cx.debug_bounds(Box::leak(s.into_boxed_str()))
                            .expect("drawn")
                    };
                    let card = at(cx, "xshell-keys".into());
                    let go = at(cx, "xshell-keys-use".into());
                    let skip = at(cx, "xshell-keys-skip".into());
                    let what = format!("{lang:?} {n}: {card:?}");
                    assert!(
                        card.top() >= px(0.0) && card.bottom() <= px(700.0),
                        "{what}"
                    );
                    assert!(go.bottom() <= card.bottom() && skip.bottom() <= card.bottom());
                    let bare = at(cx, "xshell-keys-bare".into());
                    assert!(bare.bottom() <= skip.top(), "{what} {bare:?}");
                    let last = format!("xshell-key-{}", n - 1);
                    let shown = |cx: &mut VisualTestContext, s: &str| {
                        at(cx, s.to_owned()).bottom() <= skip.top()
                    };
                    assert!(
                        shown(cx, "xshell-key-0"),
                        "{what}: the list begins in sight"
                    );
                    cx.executor()
                        .advance_clock(crate::auth_card::TYPE_AHEAD_GRACE * 2);
                    cx.run_until_parked();
                    for _ in 0..100 {
                        cx.simulate_keystrokes("pagedown");
                    }
                    assert!(shown(cx, &last), "{what}");
                    assert_eq!(at(cx, "xshell-keys-use".into()), go);
                    // The button that has the keyboard answers Enter.
                    sheet.update_in(cx, |s, window, cx| window.focus(&s.buttons[1], cx));
                });
                cx.simulate_keystrokes("enter");
                let keystroke = gpui::Keystroke::parse("enter").expect("a key");
                cx.simulate_event(gpui::KeyUpEvent { keystroke });
                cx.run_until_parked();
                assert!(ws.read_with(cx, |ws, _| ws.sheet.is_none()), "skipped");
            }
        }
    }

    #[test]
    fn a_key_without_a_passphrase_can_get_one() {
        hosts_ui_tests::in_profile_with(
            "workspace::xshell_keys::tests::new_child",
            &[("MYXTERM_DEMO", "1")],
        );
    }

    /// The new passphrase is refused when it is short or typed differently, and then nothing is copied. Tab goes from
    /// field to field. The button pressed twice at once copies once. A name that something else took meanwhile isn't
    /// used, and the list is new then.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by a_key_without_a_passphrase_can_get_one"]
    fn new_child(cx: &mut TestAppContext) {
        const NEW: &str = "made-up new one";
        let (ws, cx) = hosts_ui_tests::open(cx, 0);
        cx.executor().allow_parking();
        cx.update(|window, cx| {
            crate::bindings(cx);
            window.activate_window();
        });
        let home = myxterm_paths::home_dir().expect("the throw-away home");
        assert!(home.starts_with(std::env::temp_dir()), "{home:?}");
        let (keys, ssh) = (home.join("UserKeys"), home.join(".ssh"));
        std::fs::create_dir_all(&keys).expect("keys");
        std::fs::create_dir_all(&ssh).expect("ssh");
        std::fs::write(keys.join("open.pri"), key_file(OPEN)).expect("a key");
        std::fs::write(keys.join("safe.pri"), key_file(LOCKED)).expect("a key");
        let sheet = ws.update_in(cx, |ws, window, cx| {
            let offer = offer(Vec::new(), &home.join("nothing"));
            let wanted = wanted(&["open", "safe"]);
            let sheet = cx.new(|cx| KeySheet::new(wanted, &offer, ssh.clone(), window, cx));
            let focus = sheet.read(cx).focus.clone();
            ws.open_sheet(sheet.clone(), &focus, window, cx);
            sheet
        });
        let idle = |cx: &mut VisualTestContext| sheet.read_with(cx, |s, _| s.busy.is_none());
        until(cx, "no folder", idle);
        sheet.read_with(cx, |s, _| {
            assert!(
                matches!(&s.dir, Err(NotFound::StoppedAt(..))),
                "{:?}",
                s.dir
            );
        });
        sheet.update_in(cx, |s, window, cx| {
            s.folder_chosen(Some(keys.clone()), window, cx)
        });
        until(cx, "the keys", |cx| {
            cx.debug_bounds("xshell-keys-bare").is_some()
        });
        let problem = |cx: &mut VisualTestContext| sheet.read_with(cx, |s, _| s.problems.join(" "));
        let later = |cx: &mut VisualTestContext| {
            let grace = crate::auth_card::TYPE_AHEAD_GRACE;
            cx.executor().advance_clock(grace * 2);
        };
        // The end of a line for a terminal goes nowhere; after a pause the field has the keyboard.
        cx.simulate_input("ls -l");
        cx.simulate_keystrokes("enter escape");
        cx.run_until_parked();
        sheet.update_in(cx, |s, window, cx| {
            assert!(s.focus.is_focused(window) && s.passphrase.read(cx).is_empty());
        });
        later(cx);
        cx.run_until_parked();
        // Round the three fields and the three buttons, never out of the card.
        let at = |cx: &mut VisualTestContext| {
            sheet.update_in(cx, |s, window, cx| {
                let fields = [&s.passphrase].into_iter().chain(&s.new);
                let fields = fields.map(|f| f.focus_handle(cx));
                let mut all = fields.chain(s.buttons.iter().cloned());
                all.position(|h| h.is_focused(window))
            })
        };
        for i in 0..6 {
            assert_eq!(at(cx), Some(i));
            cx.simulate_keystrokes("tab");
        }
        cx.simulate_keystrokes("shift-tab");
        assert_eq!(at(cx), Some(5));
        // From the field for the locked key to the two for the new passphrase.
        cx.simulate_keystrokes("tab tab");
        for (new, again, says) in [
            ("abcd", "abcd", "at least 5 characters"),
            (NEW, "made-up other", "don't match"),
            ("", NEW, "in both fields"),
        ] {
            cx.simulate_input(new);
            cx.simulate_keystrokes("tab");
            cx.simulate_input(again);
            cx.simulate_keystrokes("enter");
            cx.run_until_parked();
            assert!(problem(cx).contains(says), "{}", problem(cx));
            assert_eq!(std::fs::read_dir(&ssh).expect("~/.ssh").count(), 0);
            sheet.update(cx, |s, cx| {
                s.new[0].update(cx, |t, cx| t.clear(cx));
            });
            cx.simulate_keystrokes("shift-tab");
        }
        // Something takes the name between the list and the button.
        std::fs::write(ssh.join("open"), "x").expect("in the way");
        let press = |cx: &mut VisualTestContext| {
            cx.simulate_input(NEW);
            cx.simulate_keystrokes("tab");
            cx.simulate_input(NEW);
            sheet.update_in(cx, |s, window, cx| {
                s.go(true, window, cx);
                s.go(true, window, cx);
            });
        };
        press(cx);
        let renamed = |s: &KeySheet| {
            let open = s.rows.iter().find(|r| r.name == "open");
            open.and_then(Row::ready)
                .is_some_and(|r| r.file == "open-2")
        };
        until(cx, "a new list", |cx| {
            idle(cx) && sheet.read_with(cx, |s, _| renamed(s))
        });
        assert!(problem(cx).starts_with("open: something else got that name"));
        later(cx);
        // The passphrase isn't kept. A copy without one is asked about, and a second press at once is no answer.
        let button = |cx: &mut VisualTestContext| {
            let at = cx
                .debug_bounds("xshell-keys-use")
                .expect("the button")
                .center();
            cx.simulate_click(at, gpui::Modifiers::default());
            cx.run_until_parked();
        };
        for _ in 0..2 {
            button(cx);
            assert!(problem(cx).starts_with("Store 1 key without a passphrase?"));
            assert!(idle(cx) && !ssh.join("open-2").exists());
        }
        // The button says what it does now: one of the keys has a passphrase, and this one can get a new one.
        let says = |cx: &mut VisualTestContext| sheet.read_with(cx, |s, cx| s.use_text(cx));
        assert_eq!(says(cx), "Use keys, 1 without passphrase");
        cx.simulate_input("a");
        assert_eq!(says(cx), "Use keys (1)");
        // Refused, and the question is gone with it: the next press asks again.
        later(cx);
        cx.simulate_keystrokes("enter backspace");
        assert!(problem(cx).contains("don't match"), "{}", problem(cx));
        assert_eq!(says(cx), "Use keys (1)");
        button(cx);
        assert!(idle(cx) && problem(cx).starts_with("Store 1 key"));
        later(cx);
        sheet.update_in(cx, |s, window, cx| {
            window.focus(&s.new[0].focus_handle(cx), cx);
        });
        press(cx);
        let copied = |s: &KeySheet| !s.rows.iter().any(|r| r.name == "open");
        until(cx, "the copy", |cx| {
            sheet.read_with(cx, |s, _| copied(s)) || ws.read_with(cx, |ws, _| ws.sheet.is_none())
        });
        let mut files: Vec<_> = (std::fs::read_dir(&ssh).expect("~/.ssh"))
            .map(|e| e.expect("a file").file_name())
            .collect();
        files.sort();
        assert_eq!(files, ["open", "open-2", "open-2.pub"]);
        let scan = myxterm_ssh::keys::scan_key_dir(&ssh).expect("the copy");
        assert_eq!(scan.entries[0].encrypted, Some(true));
        super::super::import_view::never_on_disk(&[NEW], vec![home]);
    }

    #[test]
    fn what_the_card_leaves_out_is_said() {
        hosts_ui_tests::in_profile_with(
            "workspace::xshell_keys::tests::said_child",
            &[("MYXTERM_DEMO", "1")],
        );
    }

    /// A key that was in `~/.ssh` and isn't any more is not used. A full disk (here: a closed folder) ends the copying at
    /// the first key. The number of sessions counts all presses, and none is no news. A card that can't come up says why.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by what_the_card_leaves_out_is_said"]
    fn said_child(cx: &mut TestAppContext) {
        let (ws, cx) = hosts_ui_tests::open(cx, 0);
        cx.executor().allow_parking();
        let home = myxterm_paths::home_dir().expect("the throw-away home");
        assert!(home.starts_with(std::env::temp_dir()), "{home:?}");
        let (keys, ssh) = (home.join("UserKeys"), home.join(".ssh"));
        std::fs::create_dir_all(&keys).expect("keys");
        std::fs::create_dir_all(&ssh).expect("ssh");
        for name in ["a", "b", "c"] {
            std::fs::write(keys.join(format!("{name}.pri")), key_file(OPEN)).expect("a key");
        }
        let all = [session("a", "192.0.2.1"), session("b", "192.0.2.2")];
        let used = [(all[0].clone(), "a".into()), (all[1].clone(), "b".into())];
        let used = offer(used.to_vec(), &home.join("nothing"));

        // Numbers: none, one, one more.
        let done = |name: &str| Done {
            files: BTreeMap::from([(name.to_string(), name.to_string())]),
            second: Vec::new(),
        };
        ws.update(cx, |ws, cx| {
            let store = ws.store.as_mut().expect("store");
            store.import(all.to_vec()).expect("saved");
            let mut linked = 0;
            for (name, says) in [("a", "Xshell: 1."), ("b", "Xshell: 2.")] {
                ws.info = None;
                ws.xshell_keys_ready(&used, &done(name), &mut linked, cx);
                let info = ws.info.as_deref().unwrap_or_default();
                assert!(info.ends_with(says), "{info}");
            }
            // The keys are there, but nobody takes them any more.
            ws.info = None;
            ws.xshell_keys_ready(&used, &done("a"), &mut linked, cx);
            let info = ws.info.as_deref().unwrap_or_default();
            assert!(info.contains("no session takes them"), "{info}");
            // Both have one now.
            let why = ws
                .offer_xshell_keys(Some(used.clone()), &mut None, cx)
                .expect("a reason");
            assert!(why.contains("already have a key"), "{why}");
            // Everything is saved by now: once more from another folder would be every session twice.
            let several = Offer {
                several: true,
                ..used.clone()
            };
            assert!(!several.summary().contains("elete"));
            let why = ws
                .offer_xshell_keys(Some(several), &mut None, cx)
                .expect("a reason");
            assert!(why.contains("delete these sessions first"), "{why}");
            let store = ws.store.as_mut().expect("store");
            store
                .update_many(all.to_vec())
                .expect("without a key again");
        });
        // Another card comes up before this one: none is made behind it, and that is said.
        ws.update_in(cx, |ws, window, cx| {
            ws.info = Some("2 sessions added.".into());
            assert!(
                ws.offer_xshell_keys(Some(used.clone()), &mut None, cx)
                    .is_none()
            );
            ws.open_notices(window, cx);
        });
        cx.run_until_parked();
        ws.update(cx, |ws, _| {
            let said = (ws.toasts.pop()).map(|t| t.text).or(ws.info.take());
            let said = said.unwrap_or_default();
            assert!(
                said.starts_with("2 sessions added. MyXterm didn't ask"),
                "{said}"
            );
            let open = ws.sheet.take().expect("the other one");
            assert!(open.view.downcast::<KeySheet>().is_err());
        });

        let sheet = ws.update_in(cx, |ws, window, cx| {
            let wanted = wanted(&["a", "b", "c"]);
            let sheet = cx.new(|cx| KeySheet::new(wanted, &used, ssh.clone(), window, cx));
            let focus = sheet.read(cx).focus.clone();
            ws.open_sheet(sheet.clone(), &focus, window, cx);
            sheet
        });
        ws.update(cx, |ws, cx| {
            let why = ws
                .offer_xshell_keys(Some(used.clone()), &mut None, cx)
                .expect("a reason");
            assert!(why.contains("another card is open"), "{why}");
        });
        let look = |cx: &mut VisualTestContext| {
            sheet.update_in(cx, |s, window, cx| {
                s.folder_chosen(Some(keys.clone()), window, cx)
            });
            until(cx, "looked up", |cx| {
                sheet.read_with(cx, |s, _| s.busy.is_none())
            });
        };
        let press = |cx: &mut VisualTestContext| {
            sheet.update_in(cx, |s, window, cx| {
                s.asks = true; // answered
                s.go(true, window, cx)
            });
            until(cx, "done", |cx| {
                sheet.read_with(cx, |s, _| s.busy.is_none())
            });
            sheet.read_with(cx, |s, _| (s.problems.clone(), s.rows.len()))
        };
        until(cx, "no folder", |cx| {
            sheet.read_with(cx, |s, _| s.busy.is_none())
        });
        // One and the same made-up key: it is there under its first name, then gone.
        std::fs::write(ssh.join("a"), "x").expect("in the way");
        look(cx);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |m| {
                std::fs::set_permissions(&ssh, std::fs::Permissions::from_mode(m)).expect("mode")
            };
            // Others can write to the key folder by now: nothing is copied, and the new list says so.
            let shared = |m| {
                std::fs::set_permissions(&keys, std::fs::Permissions::from_mode(m)).expect("mode")
            };
            shared(0o700);
            look(cx);
            shared(0o777);
            let (problems, left) = press(cx);
            assert!(
                problems[0].starts_with("Nothing was copied"),
                "{problems:?}"
            );
            assert_eq!(
                (left, std::fs::read_dir(&ssh).expect("ssh").count()),
                (3, 1)
            );
            assert!(sheet.read_with(cx, |s, _| s.others));
            shared(0o700);
            look(cx);
            mode(0o500);
            let (problems, left) = press(cx);
            mode(0o700);
            if std::fs::metadata("/proc/self")
                .is_ok_and(|m| std::os::unix::fs::MetadataExt::uid(&m) != 0)
            {
                assert_eq!((problems.len(), left), (1, 3), "{problems:?}");
                assert!(problems[0].starts_with("a: "), "{problems:?}");
            }
        }
        let ready = nsssh::look_up(&keys, &ssh, &["b".into()]).expect("b").found;
        let [Found::Ready(b)] = &ready[..] else {
            panic!("{ready:?}");
        };
        nsssh::import(b, &ssh, None, Protect::AsOriginal).expect("there already");
        look(cx);
        let there = |s: &KeySheet| s.rows.iter().any(|r| matches!(r.found, Found::InPlace(_)));
        assert!(sheet.read_with(cx, |s, _| there(s)));
        std::fs::remove_file(ssh.join("b")).expect("gone");
        std::fs::remove_file(ssh.join("b.pub")).expect("gone");
        let (problems, _) = press(cx);
        assert!(
            problems
                .iter()
                .any(|p| p.starts_with("b: the file has changed")),
            "{problems:?}"
        );
        assert!(!sheet.read_with(cx, |s, _| there(s) && s.rows.is_empty()));

        // Another import is faster and stores the key without the passphrase that was typed here: not in silence.
        look(cx);
        let ready = nsssh::look_up(&keys, &ssh, &["b".into()]).expect("b").found;
        let [Found::Ready(b)] = &ready[..] else {
            panic!("{ready:?}");
        };
        nsssh::import(b, &ssh, None, Protect::AsOriginal).expect("faster");
        sheet.update(cx, |s, cx| {
            s.rows.retain(|r| r.name == "b");
            for field in &s.new {
                field.update(cx, |t, cx| t.set_for_test("made-up new one", cx));
            }
        });
        let (problems, left) = press(cx);
        assert_eq!((problems.len(), left), (1, 1), "{problems:?}");
        assert!(sheet.read_with(cx, |s, _| there(s)), "the list says it");
    }

    /// Two versions of Xshell under one folder: "lab" of the one isn't "lab" of the other, so no key is offered. One of them
    /// is looked for beside its own sessions. A folder of the user's that is called Sessions is no data folder.
    #[test]
    fn two_data_folders_never_share_a_key() {
        let of = |folders: &[&str], from: &str| {
            let entries: Vec<Entry> = (folders.iter().enumerate())
                .map(|(i, f)| Entry {
                    folder: f
                        .split('/')
                        .filter(|f| !f.is_empty())
                        .map(String::from)
                        .collect(),
                    ..session(&format!("s{i}"), "192.0.2.1")
                })
                .collect();
            let stored = entries
                .iter()
                .map(|e| (e.id.clone(), "lab".into()))
                .collect();
            let offer = Offer::new(&entries, stored, 0, Path::new(from)).expect("keys");
            (
                offer.several,
                offer.from.to_string_lossy().replace('\\', "/"),
            )
        };
        let (seven, eight) = ("7/Xshell/Sessions/Lab", "8/Xshell/Sessions");
        let (several, _) = of(&[seven, eight], "/d/NetSarang Computer");
        assert!(several);
        assert!(
            of(&[eight, ""], "/d/NetSarang Computer").0,
            "one beside the data folder"
        );
        let one = of(&[eight, "8/Xshell/Sessions/A/B"], "/d/NetSarang Computer");
        assert_eq!(
            one,
            (false, "/d/NetSarang Computer/8/Xshell/Sessions".into())
        );
        assert!(
            of(&[seven, eight], "/home/ops/Sessions/NetSarang Computer").0,
            "below a folder of the user's"
        );
        let from = "/d/8/Xshell/Sessions/Lab";
        assert_eq!(of(&["", "Sessions"], from), (false, from.into()));
        let from = "/d/8/Xshell/Sessions";
        assert_eq!(of(&["", "Lab/Sessions/x"], from), (false, from.into()));
    }

    #[test]
    fn keys_follow_their_sessions() {
        hosts_ui_tests::in_profile_with(
            "workspace::xshell_keys::tests::keys_child",
            &[("MYXTERM_DEMO", "1")],
        );
    }

    fn until(
        cx: &mut VisualTestContext,
        what: &str,
        mut ok: impl FnMut(&mut VisualTestContext) -> bool,
    ) {
        let start = std::time::Instant::now();
        loop {
            cx.run_until_parked();
            if ok(cx) {
                return;
            }
            let late = start.elapsed() > std::time::Duration::from_secs(20);
            assert!(!late, "{what}");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    /// The whole way with files on a disk: Skip changes nothing; Enter does nothing before the card can have been read,
    /// nor in an empty field; a wrong passphrase copies the open key only, says so and leaves the keyboard in the field;
    /// the right one brings the other. The passphrase is in no file.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by keys_follow_their_sessions"]
    fn keys_child(cx: &mut TestAppContext) {
        let (ws, cx) = hosts_ui_tests::open(cx, 0);
        cx.executor().allow_parking();
        cx.update(|window, cx| {
            crate::bindings(cx);
            window.activate_window();
        });
        let home = myxterm_paths::home_dir().expect("the throw-away home");
        assert!(home.starts_with(std::env::temp_dir()), "{home:?}");
        let data = home.join("NetSarang Computer/8");
        let (sessions, keys) = (data.join("Xshell/Sessions"), data.join("SECSH/UserKeys"));
        std::fs::create_dir_all(&sessions).expect("sessions");
        std::fs::create_dir_all(&keys).expect("keys");
        for (name, host, key) in [
            ("one", "192.0.2.1", "id_rsa"),
            ("two", "192.0.2.2", "safe"),
            ("three", "192.0.2.3", "gone"),
        ] {
            let text = format!(
                "[CONNECTION]\nProtocol=SSH\nHost={host}\nPort=22\n[CONNECTION:AUTHENTICATION]\nUserName=ops\n\
                 UserKey={key}\nPassphrase=c2VhbGVk\nAuthMethodList=00,11,20,30\n"
            );
            std::fs::write(sessions.join(format!("{name}.xsh")), text).expect("a session");
        }
        std::fs::write(keys.join("id_rsa.pri"), key_file(OPEN)).expect("a key");
        std::fs::write(keys.join("safe.pri"), key_file(LOCKED)).expect("a key");

        let import = |cx: &mut VisualTestContext| {
            let p = super::super::import_view::parse_for_test(ImportSource::Xshell, &sessions);
            assert_eq!(p.keys.as_ref().map(|k| k.sessions.len()), Some(3));
            ws.update(cx, |ws, cx| ws.finish_import(p, cx));
            cx.run_until_parked();
        };
        let open = |cx: &mut VisualTestContext| ws.read_with(cx, |ws, _| ws.sheet.is_some());
        let key_of = |name: &str, cx: &mut VisualTestContext| {
            ws.read_with(cx, |ws, _| {
                let store = ws.store.as_ref().expect("store");
                let e = store.entries().iter().find(|e| e.name == name);
                e.expect("session").identity_file.clone()
            })
        };
        let ready = |cx: &mut VisualTestContext| cx.debug_bounds("xshell-keys-use").is_some();
        let ssh = home.join(".ssh");

        let later = |cx: &mut VisualTestContext| {
            let grace = crate::auth_card::TYPE_AHEAD_GRACE;
            cx.executor().advance_clock(grace * 2);
            cx.run_until_parked();
        };
        import(cx);
        until(cx, "the keys are found", ready);
        later(cx);
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(!open(cx) && !ssh.exists());
        assert_eq!(key_of("one", cx), None);

        // The same folder again: nothing is new, and the card says that these sessions were saved earlier.
        let p = super::super::import_view::parse_for_test(ImportSource::Xshell, &sessions);
        ws.update_in(cx, |ws, window, cx| ws.ask_import(p, window, cx));
        until(cx, "found again", ready);
        later(cx);
        // The folder dialog, cancelled and answered: the keyboard is on the card again, in the field.
        let sheet = ws.read_with(cx, |ws, _| {
            let view = ws.sheet.as_ref().expect("the card").view.clone();
            view.downcast::<KeySheet>().expect("the keys")
        });
        // Of three saved earlier, one names a key that isn't there.
        let earlier = |s: &KeySheet| {
            let lines = s.lines().into_iter().map(|(text, _)| text);
            lines
                .filter(|t| t.contains("saved earlier"))
                .collect::<String>()
        };
        let says = sheet.read_with(cx, |s, _| earlier(s));
        assert!(says.ends_with(": 2."), "{says}");
        let gone = home.join("no such folder");
        for chosen in [None, Some(gone), Some(data.clone())] {
            sheet.update_in(cx, |s, window, cx| {
                window.blur(cx);
                s.folder_chosen(chosen, window, cx)
            });
            until(cx, "looked up", ready);
            let typing = sheet.update_in(cx, |s, window, cx| {
                s.passphrase.focus_handle(cx).is_focused(window)
            });
            assert!(typing);
        }
        // The passphrase field has the keyboard: one key is locked. A second Enter from the import card, then an empty
        // field, then typing ahead.
        cx.simulate_keystrokes("enter");
        later(cx);
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert!(open(cx) && !ssh.exists(), "nothing was typed");
        cx.simulate_input("wrong");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert!(!ssh.exists(), "asked first: one has no passphrase");
        // Enter is no answer, neither where the keyboard is now nor in the field it came from. The button is.
        let new = sheet.update_in(cx, |s, window, cx| {
            s.new[0].focus_handle(cx).is_focused(window)
        });
        assert!(new, "a new passphrase can be typed");
        for back in [false, true] {
            if back {
                cx.simulate_keystrokes("shift-tab");
            }
            later(cx);
            cx.simulate_keystrokes("enter");
            cx.run_until_parked();
            assert!(!ssh.exists() && sheet.read_with(cx, |s, _| s.busy.is_none()));
        }
        later(cx);
        let at = cx.debug_bounds("xshell-keys-use").expect("the button");
        cx.simulate_click(at.center(), gpui::Modifiers::default());
        until(cx, "the open key", |cx| key_of("one", cx).is_some());
        assert_eq!(key_of("one", cx).as_deref(), Some("~/.ssh/xshell-id_rsa"));
        assert_eq!(key_of("two", cx), None);
        assert!(open(cx), "it says what is missing");
        assert!(!ssh.join("safe").exists());
        assert!(!ready(cx), "nothing to use without the passphrase");
        // At once: the answer to the wrong one hasn't been read.
        cx.simulate_input(PHRASE);
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert!(!ssh.join("safe").exists());
        later(cx);
        cx.simulate_keystrokes("enter");
        until(cx, "the locked key", |cx| !open(cx));
        assert_eq!(key_of("two", cx).as_deref(), Some("~/.ssh/safe"));
        assert_eq!(key_of("three", cx), None);

        let mut files: Vec<String> = (std::fs::read_dir(&ssh).expect("~/.ssh"))
            .map(|e| {
                e.expect("a file")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        files.sort();
        let want = ["safe", "safe.pub", "xshell-id_rsa", "xshell-id_rsa.pub"];
        assert_eq!(files, want);
        let copy = std::fs::read_to_string(ssh.join("safe")).expect("the copy");
        assert!(copy.starts_with("-----BEGIN OPENSSH"));
        // Neither in the home folder nor where demo mode keeps its files.
        super::super::import_view::never_on_disk(&[PHRASE], vec![home]);
    }

    #[test]
    fn a_stop_takes_effect_between_two_keys() {
        hosts_ui_tests::in_profile_with(
            "workspace::xshell_keys::tests::stop_child",
            &[("MYXTERM_DEMO", "1")],
        );
    }

    /// Esc after the first of three keys: that one is there, whole, and its session has it, as after a full run. Nothing of
    /// the others is. The card says both, has the keyboard in the field, and the rest can be copied or skipped.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by a_stop_takes_effect_between_two_keys"]
    fn stop_child(cx: &mut TestAppContext) {
        let (ws, cx) = hosts_ui_tests::open(cx, 0);
        cx.executor().allow_parking();
        cx.update(|window, cx| {
            crate::bindings(cx);
            window.activate_window();
        });
        let home = myxterm_paths::home_dir().expect("the throw-away home");
        assert!(home.starts_with(std::env::temp_dir()), "{home:?}");
        let data = home.join("NetSarang Computer/8");
        let (sessions, keys) = (data.join("Xshell/Sessions"), data.join("SECSH/UserKeys"));
        std::fs::create_dir_all(&sessions).expect("sessions");
        std::fs::create_dir_all(&keys).expect("keys");
        for (i, name) in ["id_k1", "k2", "k3"].into_iter().enumerate() {
            let text = format!(
                "[CONNECTION]\nProtocol=SSH\nHost=192.0.2.{i}\nPort=22\n[CONNECTION:AUTHENTICATION]\nUserName=ops\n\
                 UserKey={name}\nAuthMethodList=00,11,20,30\n"
            );
            std::fs::write(sessions.join(format!("{name}.xsh")), text).expect("a session");
            std::fs::write(keys.join(format!("{name}.pri")), key_file(LOCKED)).expect("a key");
        }
        let p = super::super::import_view::parse_for_test(ImportSource::Xshell, &sessions);
        ws.update(cx, |ws, cx| ws.finish_import(p, cx));
        until(cx, "the keys are found", |cx| {
            cx.debug_bounds("xshell-keys-locked").is_some()
        });
        let later = |cx: &mut VisualTestContext| {
            let grace = crate::auth_card::TYPE_AHEAD_GRACE;
            cx.executor().advance_clock(grace * 2);
            cx.run_until_parked();
        };
        later(cx);
        let sheet = ws.read_with(cx, |ws, _| {
            let view = ws.sheet.as_ref().expect("the card").view.clone();
            view.downcast::<KeySheet>().expect("the keys")
        });
        cx.simulate_input(PHRASE);
        sheet.update_in(cx, |s, window, cx| s.go(false, window, cx));
        let ssh = home.join(".ssh");
        for _ in 0..1000 {
            if ssh.join("xshell-id_k1").exists() {
                break;
            }
            cx.executor().tick();
        }
        let says = |cx: &mut VisualTestContext| {
            sheet.read_with(cx, |s, _| {
                let lines = s.lines().into_iter().map(|(text, _)| text);
                lines.chain(s.problems.clone()).collect::<Vec<_>>()
            })
        };
        assert_eq!(says(cx), ["Copying the keys: key 1 of 3\u{2026}"]);
        // Quitting asks now.
        assert!(ws.update(cx, |ws, cx| ws.quit_loses(cx).asks));
        // Twice: the second one isn't for what the card says then.
        for _ in 0..2 {
            let escape = gpui::Keystroke::parse("escape").expect("a key");
            cx.update(|window, cx| window.dispatch_keystroke(escape, cx));
        }
        assert_eq!(says(cx), ["Stopping after key 1 of 3\u{2026}"]);
        until(cx, "stopped", |cx| {
            sheet.read_with(cx, |s, _| s.busy.is_none())
        });
        let files = || {
            let all = std::fs::read_dir(&ssh).expect("~/.ssh");
            let name = |e: std::io::Result<std::fs::DirEntry>| {
                let name = e.expect("a file").file_name();
                name.to_string_lossy().into_owned()
            };
            all.map(name).collect::<std::collections::BTreeSet<_>>()
        };
        assert_eq!(
            files(),
            ["xshell-id_k1", "xshell-id_k1.pub"]
                .map(String::from)
                .into()
        );
        let scan = myxterm_ssh::keys::scan_key_dir(&ssh).expect("the copy");
        assert_eq!(scan.entries[0].encrypted, Some(true));
        let with_key = |cx: &mut VisualTestContext| {
            ws.read_with(cx, |ws, _| {
                let store = ws.store.as_ref().expect("store");
                let all = store.entries().iter();
                let mut all: Vec<_> = all.filter_map(|e| e.identity_file.clone()).collect();
                all.sort();
                all
            })
        };
        assert_eq!(with_key(cx), ["~/.ssh/xshell-id_k1"]);
        assert!(!ws.update(cx, |ws, cx| ws.quit_loses(cx).asks));
        let stopped = "Stopped. In ~/.ssh now: xshell-id_k1. The keys that are still on the list were not copied.";
        assert_eq!(says(cx).last().map(String::as_str), Some(stopped));
        cx.simulate_keystrokes("escape");
        // What is typed for a terminal meanwhile is no passphrase, and its Enter starts nothing. After a pause the card
        // asks for the passphrase again.
        let typing = |cx: &mut VisualTestContext| {
            sheet.update_in(cx, |s, window, cx| {
                s.passphrase.focus_handle(cx).is_focused(window)
            })
        };
        let left = |cx: &mut VisualTestContext| {
            sheet.read_with(cx, |s, cx| {
                assert!(s.busy.is_none() && s.passphrase.read(cx).is_empty());
                s.rows.iter().map(|r| r.name.clone()).collect::<Vec<_>>()
            })
        };
        cx.simulate_input("ls");
        cx.simulate_keystrokes("enter");
        assert!(!typing(cx));
        assert_eq!(left(cx), ["k2", "k3"]);
        later(cx);
        assert!(typing(cx));
        // The lock, or another card, gives the keyboard back to the card: the field has it again.
        sheet.update_in(cx, |s, window, cx| window.focus(&s.focus, cx));
        cx.run_until_parked();
        assert!(typing(cx));
        // "Stop" with the mouse: the keyboard isn't on the button that is there then.
        cx.simulate_input(PHRASE);
        sheet.update_in(cx, |s, window, cx| s.go(false, window, cx));
        for _ in 0..1000 {
            if ssh.join("k2").exists() {
                break;
            }
            cx.executor().tick();
        }
        let at = cx.debug_bounds("xshell-keys-stop").expect("Stop");
        // Not `simulate_click`: that lets the whole run end before the button is up.
        cx.update(|window, cx| {
            let down = gpui::MouseDownEvent {
                position: at.center(),
                click_count: 1,
                ..Default::default()
            };
            let up = gpui::MouseUpEvent {
                position: at.center(),
                click_count: 1,
                ..Default::default()
            };
            window.dispatch_event(gpui::PlatformInput::MouseDown(down), cx);
            window.dispatch_event(gpui::PlatformInput::MouseUp(up), cx);
        });
        assert!(sheet.read_with(cx, |s, _| s.stop));
        later(cx);
        until(cx, "stopped again", |cx| {
            sheet.read_with(cx, |s, _| s.busy.is_none())
        });
        later(cx);
        assert_eq!(left(cx), ["k3"]);
        assert!(typing(cx));
        // Esc for the last key comes too late to stop it, and doesn't close what the card says about it.
        cx.simulate_input("wrong one");
        sheet.update_in(cx, |s, window, cx| s.go(false, window, cx));
        until(cx, "the last one", |cx| {
            sheet.read_with(cx, |s, _| s.busy.is_none())
        });
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(ws.read_with(cx, |ws, _| ws.sheet.is_some()), "unread");
        assert_eq!(
            says(cx).last().map(String::as_str),
            Some("k3: the passphrase doesn't open it.")
        );
        later(cx);
        assert!(typing(cx));
        cx.simulate_input(PHRASE);
        // The card closes by itself while MyXterm asks about quitting: the keyboard stays with that question.
        sheet.update_in(cx, |s, window, cx| s.go(false, window, cx));
        let quits = ws.update_in(cx, |ws, window, cx| ws.request_quit(window, cx));
        assert!(!quits && ws.read_with(cx, |ws, _| ws.sheet.is_some()));
        until(cx, "the rest", |cx| {
            ws.read_with(cx, |ws, _| ws.sheet.is_none())
        });
        let asked = ws.update_in(cx, |ws, window, _| {
            ws.pending_close.is_some() && ws.close_focus.is_focused(window)
        });
        assert!(asked, "the question has the keyboard");
        later(cx);
        cx.simulate_keystrokes("enter");
        ws.read_with(cx, |ws, _| {
            assert!(ws.pending_close.is_none() && matches!(ws.tabs[..], [Tab::Home]));
        });
        assert_eq!(
            with_key(cx),
            ["~/.ssh/k2", "~/.ssh/k3", "~/.ssh/xshell-id_k1"]
        );
        assert_eq!(files().len(), 6);
        // The card and the list of sessions it had are gone.
        let card = sheet.downgrade();
        drop(sheet);
        cx.run_until_parked();
        assert!(card.upgrade().is_none());
        super::super::import_view::never_on_disk(&[PHRASE], vec![home]);
    }

    #[test]
    fn the_passwords_are_asked_about_after_the_keys() {
        hosts_ui_tests::in_profile_with(
            "workspace::xshell_keys::tests::then_passwords_child",
            &[("MYXTERM_DEMO", "1")],
        );
    }

    /// After "Stop" the card of the keys is still up, and the passwords wait until it is closed. A session that got its key
    /// gets no password beside it. Nothing comes up behind another card or the question about quitting: then it is said.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by the_passwords_are_asked_about_after_the_keys"]
    fn then_passwords_child(cx: &mut TestAppContext) {
        // `made-up-1`, as Xshell 8.0 wrote it (see crates/xshell-secrets).
        const MASTER: &str = "Master-Pass-1";
        const PLAIN: &str = "made-up-1";
        const VALUE: &str = "1QZPbMkJYYV10vekr/sWOtlfNZP0xvmwW4moEFv80mBBBZZH1j23WJU=";
        let (ws, cx) = hosts_ui_tests::open(cx, 0);
        cx.executor().allow_parking();
        cx.update(|window, cx| {
            crate::bindings(cx);
            window.activate_window();
        });
        let home = myxterm_paths::home_dir().expect("the throw-away home");
        assert!(home.starts_with(std::env::temp_dir()), "{home:?}");
        let data = home.join("NetSarang Computer/8");
        let (sessions, keys) = (data.join("Xshell/Sessions"), data.join("SECSH/UserKeys"));
        std::fs::create_dir_all(&sessions).expect("sessions");
        std::fs::create_dir_all(&keys).expect("keys");
        let add = |i: usize| {
            let text = format!(
                "[CONNECTION]\nProtocol=SSH\nHost=203.0.113.{i}\nPort=22\n[CONNECTION:AUTHENTICATION]\nUserName=ops\n\
                 UserKey=k{i}\nPassword={VALUE}\n"
            );
            std::fs::write(sessions.join(format!("s{i}.xsh")), text).expect("a session");
            std::fs::write(keys.join(format!("k{i}.pri")), key_file(LOCKED)).expect("a key");
        };
        let parse = || super::super::import_view::parse_for_test(ImportSource::Xshell, &sessions);
        let later = |cx: &mut VisualTestContext| {
            let grace = crate::auth_card::TYPE_AHEAD_GRACE;
            cx.executor().advance_clock(grace * 2);
            cx.run_until_parked();
        };
        let card = |cx: &mut VisualTestContext| {
            until(cx, "the keys are found", |cx| {
                cx.debug_bounds("xshell-keys-locked").is_some()
            });
            later(cx);
            ws.read_with(cx, |ws, _| {
                let view = ws.sheet.as_ref().expect("the card").view.clone();
                view.downcast::<KeySheet>().expect("the keys")
            })
        };
        let passwords = |cx: &mut VisualTestContext| {
            ws.read_with(cx, |ws, _| ws.moba_sheet.as_ref().map(|s| s.0.clone()))
        };
        let logins = |cx: &mut VisualTestContext| {
            ws.read_with(cx, |ws, _| {
                let all = ws.store.as_ref().expect("store").entries().iter();
                let of = |e: &Entry| (e.identity_file.is_some(), e.credential.is_some());
                all.filter(|e| e.id.starts_with("xshell:"))
                    .map(|e| (e.name.clone(), of(e)))
                    .collect::<BTreeMap<_, _>>()
            })
        };
        add(1);
        add(2);
        ws.update(cx, |ws, cx| ws.finish_import(parse(), cx));
        let sheet = card(cx);
        cx.simulate_input(PHRASE);
        sheet.update_in(cx, |s, window, cx| {
            s.go(false, window, cx);
        });
        for _ in 0..1000 {
            if home.join(".ssh/k1").exists() {
                break;
            }
            cx.executor().tick();
        }
        sheet.update(cx, |s, cx| s.stop(cx));
        until(cx, "stopped", |cx| {
            sheet.read_with(cx, |s, _| s.busy.is_none())
        });
        later(cx);
        assert!(passwords(cx).is_none(), "the card of the keys is still up");
        cx.simulate_keystrokes("escape");
        until(cx, "the passwords", |cx| passwords(cx).is_some());
        assert!(ws.read_with(cx, |ws, _| ws.sheet.is_none()));
        let pw = passwords(cx).expect("the sheet");
        later(cx);
        cx.simulate_input(MASTER);
        cx.simulate_keystrokes("enter");
        until(cx, "the report", |cx| {
            pw.read_with(cx, |s, _| s.at_report())
        });
        later(cx);
        let main = cx.debug_bounds("moba-main").expect("Import").center();
        cx.simulate_click(main, gpui::Modifiers::none());
        until(cx, "imported", |cx| passwords(cx).is_none());
        let want = [
            ("s1".to_string(), (true, false)),
            ("s2".to_string(), (false, true)),
        ];
        assert_eq!(logins(cx), want.into());
        let store = crate::credentials_view::open_store().expect("store");
        assert_eq!(store.list().len(), 1);

        // Another card comes up before that of the keys: nothing comes up behind it, and both are said.
        add(3);
        ws.update_in(cx, |ws, window, cx| {
            ws.finish_import(parse(), cx);
            ws.open_notices(window, cx);
        });
        cx.run_until_parked();
        assert!(passwords(cx).is_none());
        ws.update(cx, |ws, _| {
            let all = ws.toasts.drain(..).map(|t| t.text.to_string());
            let said = all.chain(ws.info.take()).collect::<Vec<_>>().join("\n");
            assert!(
                said.contains("didn't ask about the SSH keys")
                    && said.contains("saved passwords weren't imported"),
                "{said}"
            );
            ws.sheet = None;
        });

        // The last key is copied while MyXterm asks about quitting: nothing comes up over that question.
        add(4);
        // One without a key: there is something to ask about.
        let text = std::fs::read_to_string(sessions.join("s4.xsh")).expect("s4");
        let text = text
            .replace("203.0.113.4", "203.0.113.5")
            .replace("UserKey=k4", "UserKey=");
        std::fs::write(sessions.join("s5.xsh"), text).expect("a session");
        ws.update(cx, |ws, cx| ws.finish_import(parse(), cx));
        let sheet = card(cx);
        cx.simulate_input(PHRASE);
        sheet.update_in(cx, |s, window, cx| s.go(false, window, cx));
        assert!(!ws.update_in(cx, |ws, window, cx| ws.request_quit(window, cx)));
        until(cx, "the keys", |cx| {
            ws.read_with(cx, |ws, _| ws.sheet.is_none())
        });
        assert!(passwords(cx).is_none());
        let asked = ws.update_in(cx, |ws, window, _| {
            ws.pending_close.is_some() && ws.close_focus.is_focused(window)
        });
        assert!(asked, "the question has the keyboard");
        let said = ws.read_with(cx, |ws, _| {
            let all = ws.toasts.iter().map(|t| t.text.to_string());
            all.chain(ws.info.clone()).collect::<Vec<_>>().join("\n")
        });
        assert!(
            said.contains("got a key") && said.contains("saved passwords weren't imported"),
            "{said}"
        );
        super::super::import_view::never_on_disk(&[PLAIN, MASTER, PHRASE], vec![home]);
    }
}
