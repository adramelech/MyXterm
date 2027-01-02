//! Sign-in for SSH tabs on the **system OpenSSH** engine (VAULT-101, Unix): the pane's `ssh` asks every question
//! through MyXterm's askpass helper (`myxterm_vault::askpass`), and this module answers the target's password
//! prompt the way the built-in engine's broker does, with the same rules and the same in-pane card:
//!
//! - A saved session's stored password is sent by itself on the first `user@host's password:` prompt of the target,
//!   once, only when OpenSSH verified the host key against known_hosts (no host-key question in this run and
//!   `StrictHostKeyChecking` yes or ask) and inside the credential's scope (vault `release_to`: the resolved host,
//!   PROD never gets an any-host credential, rejected marks, presence confirmation). Never to a host whose changed key
//!   was replaced and whose hold is pending ([`crate::replaced`]); a sign-in here doesn't end that hold.
//! - Otherwise the pane shows the password card ([`Ask::SystemPassword`]) with "Remember this password", never
//!   ticked by default. A remembered password is held in memory until the sign-in is known to have succeeded and is
//!   then stored as a new credential for exactly that host, assigned to the saved session ([`Request::Remembered`]).
//! - A second password prompt means the server refused the previous answer: a stored password is marked rejected
//!   and never sent again; a typed one is wiped. The card comes again (Remember as the user left it, BUG-020).
//! - When the session's own stored password was refused (now, or marked rejected earlier in this run), the card says
//!   so and offers "Update the saved password" instead of "Remember" (ticked, except on PROD): once OpenSSH confirms
//!   the sign-in with the typed one, it replaces the secret of the same credential ([`Vault::update`]).
//! - Everything else (host-key questions, passphrases, keyboard-interactive and 2FA questions, jump hops, Cancel on
//!   the card) is asked by the helper in the terminal, as ssh would ask it without a helper.
//!
//! Success is read from OpenSSH itself: the pane's connection is a ControlMaster, and `ssh -O check` names the
//! master's pid. It is the pane's own when it is the pane's `ssh`, or when it came up after the answer at a control socket
//! where only this pane was signing in ([`crate::sole`]): the ControlPersist master is a daemon and has no parent to go by.
//! That the connection is up doesn't say yet that the password was right. With OpenSSH's own order nothing comes after a
//! wrong one but another question; where the config puts silent methods after it ([`Resolved::silent_after`]), and when
//! any other question came, nothing is stored. Whenever a ticked password isn't, the pane says so (issue #523).

use crate::broker::{Ask, Card, Note, NoteLevel, RememberOffer, Reply, Request, SignIn, Vault};
use crate::sole::{Doubt, Place, Process, Socket, Sole, Turn};
use crate::ssh_says::run_bounded;
use myxterm_ssh::{Answer, HopLabel, Secret};
use myxterm_vault::Destination;
use myxterm_vault::askpass::{self, Accepted, Canceller, Expected, Incoming, Listener};
use myxterm_vault::remember::{Held, HeldUpdate};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};
use tokio::sync::{mpsc, oneshot};

/// Requests queued for the pane at most (cards wait for the user, so this is only a bound).
const QUEUE: usize = 16;
/// While an answer's outcome is pending, OpenSSH is asked whether the connection is up: often right after the answer
/// (a sign-in usually completes within a second), then less and less (F-PERF-7). See [`Core::check_every`].
const CHECK_FIRST: Duration = Duration::from_millis(250);
const CHECK_MAX: Duration = Duration::from_secs(2);
/// An answer whose outcome isn't known after this long is dropped (a held password is wiped, never stored).
const OUTCOME_WINDOW: Duration = Duration::from_secs(120);
/// The same while the master at the control socket is another `ssh`'s.
const OUTCOME_BESIDE: Duration = Duration::from_secs(10);
/// How far a file's date may be behind the clock.
const CLOCK_TICK: Duration = Duration::from_millis(20);
/// A sign-in nobody answered anything for is watched this long after ssh started or the last prompt was answered
/// (checks back off to one per 2 s; while the control socket doesn't exist a check is a `stat`, no process).
const WATCH_WINDOW: Duration = Duration::from_secs(120);

/// A password is stored only when ssh still runs this long after its master came up, and nothing was asked meanwhile. A
/// refused one shows within that time as another question or the end of ssh, so what is left of a mix-up with somebody
/// else's master ends here.
const SETTLE: Duration = Duration::from_secs(3);

/// Stored credentials whose last automatic sign-in never finished (ssh ended without signing in, e.g. a server that
/// drops the connection after one wrong password): not known to be wrong, so not "rejected", but the next automatic
/// release asks first (REMEMBER_PW_R2 S1). Cleared by a completed sign-in or "Change secret".
fn incomplete() -> std::sync::MutexGuard<'static, std::collections::HashSet<String>> {
    static S: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<String>>> =
        std::sync::OnceLock::new();
    S.get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|p| p.into_inner())
}

/// The secret of `id` was changed: its unfinished-sign-in mark goes.
pub fn clear_incomplete(id: &str) {
    incomplete().remove(id);
}

/// What OpenSSH resolved for this connection (`ssh -G`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved {
    pub user: String,
    pub host: String,
    pub port: u16,
    /// `StrictHostKeyChecking` is yes or ask: an unknown or changed host key is never accepted silently.
    pub strict: bool,
    /// known_hosts already holds a key for this host (`HostKeyAlias` if set).
    pub host_key_known: bool,
    /// How many key types known_hosts holds for it: a change between connecting and the password prompt means ssh
    /// added a key in this run (REMEMBER_PW_R2 B1).
    pub known_keys: usize,
    /// The host name ssh's password prompt names: `HostKeyAlias` if set, else `host` (R2 S3).
    pub prompt_host: String,
    /// The ControlMaster socket, when `ssh -G` printed it fully expanded (absolute, no `%` token left). OpenSSH
    /// creates it only once the connection is signed in, so while it is missing `ssh -O check` isn't run (F-PERF-7).
    pub control_path: Option<PathBuf>,
    /// `PreferredAuthentications` has a method after "password" that can sign in without a question (a key, Kerberos,
    /// the computer itself). ssh then may go on to it after a wrong password without asking again.
    pub silent_after: bool,
    /// The agent is forwarded: by this session, or by the person's own ssh config.
    pub agent: bool,
}

/// The two questions put to OpenSSH; a trait so tests can answer them.
pub trait Probe: Send + 'static {
    /// `ssh -G`: the user, host name and port the password prompt will name.
    fn resolve(&self) -> Result<Resolved, String>;
    /// The pid of the ControlMaster at the pane's control socket. OpenSSH opens that socket only when it is signed in.
    fn master(&self) -> Option<u32>;
    /// Whose process `pid` is, and how old.
    fn process(&self, pid: u32) -> Option<Process> {
        Process::of(pid)
    }
    /// Whether `ssh_pid` still runs.
    fn alive(&self, ssh_pid: u32) -> bool {
        askpass::process_alive(ssh_pid)
    }
}

/// [`Probe`] with the system `ssh`: the same options and destination as the pane's command (so `%C` names the same
/// control socket), never a shell, bounded in time.
#[derive(Debug, Clone)]
pub struct OpenSsh {
    pub program: String,
    /// Connection options shared with the terminal's command (ControlPath, port, ProxyCommand / -J, -i).
    pub options: Vec<String>,
    pub destination: String,
}

/// Parses `ssh -G` output into [`Resolved`] (`known` answers whether known_hosts has a key for `(name, port)`).
pub fn parse_resolved(
    text: &str,
    known: impl Fn(&[PathBuf], &str, u16) -> usize,
) -> Result<Resolved, String> {
    let mut user = None;
    let mut host = None;
    let mut port = 22u16;
    let mut strict = false;
    let mut alias = None;
    let mut control_path = None;
    let mut agent = false;
    let mut files: Vec<PathBuf> = Vec::new();
    // OpenSSH's own values. "password" is the last of its methods, so nothing comes after it without the setting.
    let mut preferred: Option<String> = None;
    let (mut keys, mut host_based, mut kerberos, mut interactive) = (true, true, true, true);
    for line in text.lines() {
        let Some((k, v)) = line.split_once(' ') else {
            continue;
        };
        match k {
            "user" => user = Some(v.to_string()),
            "hostname" => host = Some(v.to_string()),
            "port" => port = v.parse().map_err(|_| "ssh -G: bad port")?,
            "stricthostkeychecking" => strict = matches!(v, "true" | "yes" | "ask"),
            "forwardagent" => agent = crate::ssh_says::agent_line(v),
            "hostkeyalias" => alias = Some(v.to_string()),
            "preferredauthentications" => preferred = Some(v.to_ascii_lowercase()),
            "pubkeyauthentication" => keys = !matches!(v, "no" | "false"),
            "hostbasedauthentication" => host_based = !matches!(v, "no" | "false"),
            "gssapiauthentication" => kerberos = !matches!(v, "no" | "false"),
            "kbdinteractiveauthentication" | "challengeresponseauthentication" => {
                interactive = !matches!(v, "no" | "false")
            }
            // Older OpenSSH prints the path unexpanded: then it is not used.
            "controlpath" if !v.contains('%') && Path::new(v).is_absolute() => {
                control_path = Some(PathBuf::from(v));
            }
            "userknownhostsfile" | "globalknownhostsfile" => {
                // ssh -G prints these with `~` already expanded; anything else isn't read (no key known: nothing is
                // released automatically).
                files.extend(v.split_whitespace().map(PathBuf::from));
            }
            _ => {}
        }
    }
    let (Some(user), Some(host)) = (user, host) else {
        return Err("ssh -G didn't name the user and host".into());
    };
    // The first method that asks. An older ssh shows a keyboard-interactive question as the server words it, which may be
    // just like the password's.
    let silent_after = preferred.is_some_and(|list| {
        (list.split(',').map(str::trim))
            .skip_while(|m| *m != "password" && !(*m == "keyboard-interactive" && interactive))
            .skip(1)
            .any(|m| match m {
                "publickey" => keys,
                "hostbased" => host_based,
                "gssapi-with-mic" | "gssapi-keyex" => kerberos,
                // A server may accept it without a question.
                "keyboard-interactive" => interactive,
                _ => false,
            })
    });
    let known_keys = known(&files, alias.as_deref().unwrap_or(&host), port);
    Ok(Resolved {
        user,
        prompt_host: alias.unwrap_or_else(|| host.clone()),
        host,
        port,
        strict,
        host_key_known: known_keys > 0,
        known_keys,
        control_path,
        silent_after,
        agent,
    })
}

/// The pid in `ssh -O check` output ("Master running (pid=1234)").
pub fn master_pid(text: &str) -> Option<u32> {
    let rest = &text[text.find("Master running (pid=")? + "Master running (pid=".len()..];
    rest[..rest.find(')')?].parse().ok()
}

impl Probe for OpenSsh {
    fn resolve(&self) -> Result<Resolved, String> {
        let out = run_bounded(
            std::process::Command::new(&self.program)
                .args(&self.options)
                .args(["-G", "--", &self.destination]),
            Duration::from_secs(5),
        )
        .ok_or("ssh -G didn't finish")?;
        if !out.status.success() {
            return Err("ssh -G failed".into());
        }
        parse_resolved(
            &String::from_utf8_lossy(&out.stdout),
            |files, name, port| {
                // OpenSSH checks the host key itself here; this count only decides whether a stored password may be sent
                // without asking. A read error counts as "no key known", which fails closed: the password is withheld.
                let present: Vec<PathBuf> = files.iter().filter(|f| f.is_file()).cloned().collect();
                myxterm_ssh::KnownHosts::load(&present)
                    .map_or(0, |kh| kh.known_algorithms(name, port).len())
            },
        )
    }

    fn master(&self) -> Option<u32> {
        let out = run_bounded(
            std::process::Command::new(&self.program)
                .args(&self.options)
                .args([
                    "-o",
                    "BatchMode=yes",
                    "-O",
                    "check",
                    "--",
                    &self.destination,
                ]),
            Duration::from_secs(3),
        )?;
        (out.status.success())
            .then(|| master_pid(&String::from_utf8_lossy(&out.stderr)))
            .flatten()
    }
}

/// The askpass socket of a pane's `ssh`, made before the process starts (its variables go into the command).
pub struct SystemSignIn {
    listener: Listener,
}

impl std::fmt::Debug for SystemSignIn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SystemSignIn").finish_non_exhaustive()
    }
}

/// Cancels the pane's sign-in thread when dropped (pane closed, reconnected or ended); the socket goes with it.
#[derive(Debug)]
pub struct SystemGuard(Canceller);

impl Drop for SystemGuard {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

impl SystemSignIn {
    /// Creates the socket in `dir` (the app's private 0700 control directory).
    pub fn bind(dir: &Path) -> Result<SystemSignIn, String> {
        let (listener, _token) = Listener::bind(dir).map_err(|e| e.to_string())?;
        Ok(SystemSignIn { listener })
    }

    /// The environment for the pane's `ssh`: `helper` is MyXterm's own executable (absolute path).
    pub fn env(&self, helper: &Path) -> Vec<(String, String)> {
        self.listener
            .child_env(helper)
            .into_iter()
            .map(|(k, v)| (k.to_string(), v.to_string_lossy().into_owned()))
            .collect()
    }

    /// Starts answering for `ssh_pid` on a thread of its own. The pane renders the returned requests (cards and
    /// notes) and keeps the guard for as long as this `ssh` runs.
    pub fn start(
        self,
        ssh_pid: u32,
        probe: impl Probe,
        plan: SignIn,
        at: At,
        vault: Option<Arc<dyn Vault>>,
    ) -> (SystemGuard, mpsc::Receiver<Request>) {
        let (tx, rx) = mpsc::channel(QUEUE);
        let guard = SystemGuard(self.listener.canceller());
        let mut listener = self.listener;
        let spawned = std::thread::Builder::new()
            .name("ssh-askpass".into())
            .spawn(move || {
                let mut core = Core::new(plan, vault, tx);
                core.at = at;
                core.resolve(&probe);
                serve(&mut listener, &mut core, &probe, ssh_pid);
            });
        // Without the thread the helper finds no broker and asks in the terminal.
        drop(spawned);
        (guard, rx)
    }
}

/// A typed password held until OpenSSH confirms the sign-in.
enum Keep {
    /// "Remember this password": a new credential for the saved session.
    New(Held),
    /// "Update the saved password": the new secret of the session's own credential.
    Update(HeldUpdate, crate::broker::Still),
    /// [`SignIn::offered`] was sent with the box ticked: it becomes the session's own login, nothing is stored.
    Assign,
}

/// Where the pane's `ssh` signs in, and whether it is alone there.
#[derive(Debug, Default)]
pub struct At {
    pub place: Option<Place>,
    pub sole: Option<Sole>,
    /// Why this pane's master can't be told from another's, if that is so.
    pub doubt: Option<Doubt>,
    /// The master is a process of its own (`ControlPersist`). If not, it is the pane's `ssh` itself, and nothing about
    /// it is in doubt.
    pub persists: bool,
}

/// The pane's answers and what is pending, for one `ssh` process.
pub struct Core {
    plan: SignIn,
    vault: Option<Arc<dyn Vault>>,
    tx: mpsc::Sender<Request>,
    resolved: Option<Resolved>,
    host_key_asked: bool,
    /// Target password prompts seen.
    attempts: u32,
    /// A stored credential was sent and its outcome is pending: (id, label).
    released: Option<(String, String)>,
    /// The stored credential couldn't be used or was refused: "Remember" may replace it.
    refused: bool,
    /// The server refused the stored password itself (now, or marked rejected earlier in this run): the card offers
    /// "Update the saved password" for it instead.
    server_refused: bool,
    rejected_label: Option<String>,
    /// The person pressed the button of [`SignIn::offered`]: it is `plan.target` from then on.
    pressed: bool,
    /// With "Remember this password" ticked: the login becomes the session's.
    pressed_always: bool,
    /// A typed password with "Remember" (or "Update") ticked, until the outcome is known.
    held: Option<Keep>,
    /// When the last answer was sent (pending outcome).
    answered_at: Option<Instant>,
    /// OpenSSH confirmed the sign-in ([`Request::SignedIn`] was sent).
    confirmed: bool,
    /// Since when the sign-in is watched (ssh started, or the last prompt was answered).
    watch_from: Instant,
    /// Nothing more to watch: ssh ended, or the control socket belongs to another `ssh`.
    watch_done: bool,
    at: At,
    /// The masters that were at the control socket before the last answer: another `ssh`'s.
    before: Vec<u32>,
    /// The clock when the last answer was sent, or when the pane's `ssh` had just started.
    since: SystemTime,
    /// The pane's own master and when it was first seen, while a password waits for [`SETTLE`] to pass.
    settling: Option<(u32, Instant)>,
}

impl Core {
    pub fn new(plan: SignIn, vault: Option<Arc<dyn Vault>>, tx: mpsc::Sender<Request>) -> Core {
        Core {
            plan,
            vault,
            tx,
            resolved: None,
            host_key_asked: false,
            attempts: 0,
            released: None,
            refused: false,
            server_refused: false,
            rejected_label: None,
            pressed: false,
            pressed_always: false,
            held: None,
            answered_at: None,
            confirmed: false,
            watch_from: Instant::now(),
            watch_done: false,
            at: At::default(),
            before: Vec::new(),
            since: SystemTime::now(),
            settling: None,
        }
    }

    /// Whether OpenSSH is asked if the connection is signed in yet, with no answer pending (RC2 S12.07: a bulk "Open
    /// all" holds the tab's place in the queue until then, so no more than four tabs sign in at once). Only with a
    /// known control socket path, which costs a `stat` per check while the socket doesn't exist, and for at most
    /// [`WATCH_WINDOW`] since ssh started or the last prompt was answered.
    pub fn watching(&self) -> bool {
        !self.confirmed
            && !self.watch_done
            && self.watch_from.elapsed() < WATCH_WINDOW
            && self
                .resolved
                .as_ref()
                .is_some_and(|r| r.control_path.is_some())
    }

    /// Stops watching (ssh ended, or the socket is another `ssh`'s master: this one rides it or runs without one).
    pub fn stop_watching(&mut self) {
        self.watch_done = true;
    }

    /// A prompt was answered: the sign-in's outcome comes after this, so the watch window starts again.
    pub fn answered(&mut self) {
        self.watch_from = Instant::now();
    }

    /// Whether OpenSSH needs asking now: an answer's outcome is pending, or the sign-in is watched.
    pub fn checking(&self) -> bool {
        self.pending() || self.watching()
    }

    /// A prompt came, and nothing is answered yet: whoever is master now isn't this `ssh`. A pane that meant to ride a
    /// master which is gone takes its turn now, so that later ones keep away; it proves nothing, as another one may have
    /// come the same way and found the turn taken.
    pub fn before_answer(&mut self, probe: &dyn Probe) {
        if self.at.sole.is_none()
            && let Some(place) = &self.at.place
        {
            self.at.doubt.get_or_insert(Doubt::Late);
            if let Turn::Sole(sole) = place.lock() {
                self.at.sole = Some(sole);
            }
        }
        self.settling = None;
        self.before.clear();
        self.see_master(probe);
    }

    /// The answer is about to be sent. The card may have been up for minutes: what came meanwhile isn't this `ssh`'s
    /// either, and what is this `ssh`'s is younger than now.
    pub fn sending(&mut self, probe: &dyn Probe) {
        self.see_master(probe);
        self.since = SystemTime::now();
        if self.answered_at.is_some() {
            self.answered_at = Some(Instant::now());
        }
    }

    fn see_master(&mut self, probe: &dyn Probe) {
        let up = (!self.socket_absent()).then(|| probe.master()).flatten();
        self.before.extend(up);
    }

    /// Whether `master` is this pane's connection ([`crate::sole`]). What can't be found out counts as no.
    fn is_own(&self, master: u32, ssh_pid: u32, probe: &dyn Probe) -> bool {
        if master == ssh_pid {
            return true;
        }
        let (Some(place), Some(_), None) = (&self.at.place, &self.at.sole, self.at.doubt) else {
            return false;
        };
        let (Some(me), Some(p)) = (place.owner(), probe.process(master)) else {
            return false;
        };
        // A clock that was set back says nothing either.
        let Ok(passed) = self.since.elapsed() else {
            return false;
        };
        // Some file systems date a file by the last tick of a slower clock.
        let earliest = self.since.checked_sub(CLOCK_TICK).unwrap_or(self.since);
        let socket = (self.resolved.as_ref())
            .and_then(|r| r.control_path.as_deref())
            .is_none_or(|at| Socket::at(at).is_some_and(|s| s.owner == me && s.made >= earliest));
        !self.before.contains(&master) && p.owner == me && p.age <= passed + CLOCK_TICK && socket
    }

    /// Whether a connection that is up now means that the last password was right. Another question after it is dealt
    /// with where it is asked ([`Self::another_question`]).
    fn password_was_right(&self) -> bool {
        self.resolved.as_ref().is_some_and(|r| !r.silent_after)
    }

    /// Something else was asked after our answer (a second factor, or the server moved on to another method after
    /// refusing it): the password's outcome can't be known, so it is neither stored nor marked.
    fn another_question(&mut self, what: &str) {
        if self.pending() && self.answered_at.is_some() {
            self.not_saved(what);
            self.released = None;
            self.answered_at = None;
        }
    }

    /// The ticked password isn't stored: `why`.
    fn not_saved(&mut self, why: &str) {
        if self.held.take().is_some() {
            self.note(NoteLevel::Warn, format!("Password not saved: {why}"));
        }
    }

    fn note(&self, level: NoteLevel, text: impl Into<String>) {
        let _ = self.tx.try_send(Request::Note(Note {
            level,
            text: text.into(),
            action: None,
        }));
    }

    /// A request the helper sent that couldn't be classified (unreadable, not UTF-8): it may have been a host-key
    /// question, so nothing is released automatically on this connection (fail closed, R2 B1).
    pub fn unclassified(&mut self) {
        self.host_key_asked = true;
        // It may also have been the same question again.
        self.another_question("ssh asked something after it that MyXterm couldn't read.");
    }

    /// Before the first automatic release: known_hosts must still hold the same keys as when ssh started (a key added
    /// in between means ssh asked and the user accepted it in the terminal, R2 B1).
    pub fn recheck(&mut self, probe: &dyn Probe) {
        let nothing = self.plan.target.is_none() && self.plan.offered.is_none();
        if self.attempts > 0 || nothing || self.host_key_asked {
            return;
        }
        match (probe.resolve(), &self.resolved) {
            (Ok(now), Some(then)) if now == *then => {}
            _ => self.host_key_asked = true,
        }
    }

    pub fn resolve(&mut self, probe: &dyn Probe) {
        match probe.resolve() {
            Ok(r) => {
                if let (Some(place), Some(path)) = (&self.at.place, &r.control_path) {
                    place.socket_is(Some(path));
                }
                if r.agent {
                    let _ = self.tx.try_send(Request::AgentBySystem);
                }
                self.resolved = Some(r);
            }
            Err(e) => {
                // Nothing is answered without knowing the exact prompt: the terminal asks everything.
                if self.plan.target.is_some() || !self.plan.remember.is_empty() {
                    self.note(
                        NoteLevel::Info,
                        format!("Saved passwords aren't used for this connection: {e}. ssh asks in the terminal."),
                    );
                }
            }
        }
    }

    fn hop(&self) -> Option<HopLabel> {
        self.resolved.as_ref().map(|r| HopLabel {
            index: 0,
            count: 1,
            host: r.host.clone(),
            port: r.port,
            user: r.user.clone(),
        })
    }

    /// Whether an answer's outcome is pending (OpenSSH is then asked whether the connection is up).
    pub fn pending(&self) -> bool {
        self.released.is_some() || self.held.is_some()
    }

    /// One prompt from the helper. Returns the secret to send, or `None`: the helper asks in the terminal. `ask`
    /// shows a card in the pane and waits for its reply.
    pub fn on_prompt(
        &mut self,
        prompt: &str,
        trusted: bool,
        ask: &mut dyn FnMut(Card) -> Reply,
    ) -> Option<Secret> {
        if askpass::is_yes_no_question(prompt) {
            // A host-key question (also a jump hop's, or one whose parent couldn't be checked): whatever the answer,
            // a key wasn't known before this run, so nothing is released automatically on this connection.
            self.host_key_asked = true;
            self.another_question("ssh asked further questions after it.");
            return None;
        }
        if !trusted {
            self.another_question("ssh asked further questions after it.");
            // A jump hop's ssh (a grandchild), or a request without our token: never anything but the terminal.
            return None;
        }
        let hop = self.hop()?;
        let prompt_host = self
            .resolved
            .as_ref()
            .map_or(hop.host.clone(), |r| r.prompt_host.clone());
        if !Expected::new(&hop.user, &prompt_host).matches(prompt) {
            self.another_question("the server asked further questions after it.");
            return None;
        }
        self.attempts += 1;
        if self.attempts > 1 {
            // The same prompt again: the server refused the previous answer.
            if let Some((id, label)) = self.released.take() {
                let still = |p: &crate::CredentialPlan| p.still.holds();
                if let Some(v) = &self.vault
                    && self.plan.target.as_ref().is_none_or(still)
                {
                    v.mark_rejected(&id);
                }
                self.refused = true;
                self.server_refused = true;
                self.note(NoteLevel::Warn, crate::broker::rejected_text(&label));
                self.rejected_label = Some(label);
            }
            self.held = None;
            self.answered_at = None;
        }
        let mut note = None;
        if self.attempts == 1 {
            match self.try_release(&hop, ask) {
                Ok(secret) => {
                    self.answered_at = Some(Instant::now());
                    return Some(secret);
                }
                Err(n) => note = n,
            }
        }
        if note.is_none() && self.attempts > 1 {
            note = Some(match &self.rejected_label {
                Some(label) if self.attempts == 2 => crate::broker::rejected_text(label),
                _ => format!("The server didn't accept that. Attempt {}.", self.attempts),
            });
        }
        let (secret, remember, offer) = loop {
            let offer = self.remember_offer(&hop);
            let (reply, _) = oneshot::channel();
            let card = self.password_card(&hop, note.take(), &offer, reply);
            match ask(card) {
                Reply::AnswerAndRemember(Answer::Secret(s)) => break (s, true, offer),
                Reply::Answer(Answer::Secret(s)) => break (s, false, offer),
                Reply::UseOffered { always } => match self.use_offered(&hop, always, ask)? {
                    Ok(secret) => {
                        self.held = always.then_some(Keep::Assign);
                        self.answered_at = Some(Instant::now());
                        return Some(secret);
                    }
                    // It couldn't go out: the same card without it, and why.
                    Err(why) => note = why,
                },
                // Cancel: the helper asks in the terminal instead.
                _ => return None,
            }
        };
        if let Err(e) = askpass::servable(&myxterm_vault::Secret::from_slice(
            secret.expose().as_bytes(),
        )) {
            self.note(
                NoteLevel::Warn,
                format!("That password can't be passed to ssh ({e}); type it in the terminal."),
            );
            return None;
        }
        let typed = || myxterm_vault::Secret::from_slice(secret.expose().as_bytes());
        match &offer {
            RememberOffer::Offered { label, .. } if remember => {
                self.held = Some(Keep::New(Held::new(
                    typed(),
                    Some(&hop.user),
                    &hop.host,
                    label,
                    false,
                )));
            }
            // Only the session's own credential is ever updated.
            RememberOffer::Update {
                credential, label, ..
            } if remember => {
                if let Some(plan) = self.plan.target.as_ref().filter(|p| p.id == *credential) {
                    let held = HeldUpdate::new(credential, label, Some(&hop.user), typed());
                    self.held = Some(Keep::Update(held, plan.still.clone()));
                }
            }
            _ => {}
        }
        self.answered_at = Some(Instant::now());
        Some(secret)
    }

    fn password_card(
        &self,
        hop: &HopLabel,
        note: Option<String>,
        offer: &RememberOffer,
        reply: oneshot::Sender<Reply>,
    ) -> Card {
        // Plain words right after the saved password was refused (the password was changed on the server).
        let refused = matches!(offer, RememberOffer::Update { .. })
            && (self.attempts == 1 || (self.attempts == 2 && self.rejected_label.is_some()));
        Card {
            ask: Ask::SystemPassword { hop: hop.clone() },
            note: if refused {
                Some(myxterm_vault::remember::refused_text(&hop.user))
            } else {
                note
            },
            remember: offer.clone(),
            code: None,
            login: self.offered_for(hop).map(crate::broker::LoginOffer::of),
            reply,
        }
    }

    /// Another session's login ([`SignIn::offered`]), only where a press could send it: on the first prompt, for exactly
    /// its own user, with a host key that was known before ssh started.
    fn offered_for(&self, hop: &HopLabel) -> Option<&crate::broker::OfferedLogin> {
        let r = self.resolved.as_ref()?;
        let held = |host: &str| crate::replaced::holds_secrets(host, r.port);
        self.plan.offered.as_ref().filter(|o| {
            self.plan.target.is_none()
                && self.attempts == 1
                && !self.host_key_asked
                && r.host_key_known
                && r.strict
                && !held(&r.host)
                && !held(&r.prompt_host)
                && o.plan.username.as_ref() == Some(&hop.user)
                && o.plan.external.is_none()
        })
    }

    /// The button of the offered login was pressed: its password, or why not. The press is the question that is asked
    /// before a stored password goes out; on PROD one more follows.
    fn use_offered(
        &mut self,
        hop: &HopLabel,
        always: bool,
        ask: &mut dyn FnMut(Card) -> Reply,
    ) -> Option<Result<Secret, Option<String>>> {
        let mut plan = self.offered_for(hop)?.plan.clone();
        let o = self.plan.offered.take()?;
        plan.require_presence = o.prod || self.plan.prod;
        self.plan.target = Some(plan);
        (self.pressed, self.pressed_always) = (true, always);
        let sent = self.try_release(hop, ask);
        if sent.is_err() {
            // The session is without a login again, and its box is offered as before.
            self.plan.target = None;
            self.pressed = false;
            self.refused = false;
            self.server_refused = false;
        }
        Some(sent)
    }

    /// The stored password for the target's first prompt, or why not (a note for the card; `None` = nothing to say).
    fn try_release(
        &mut self,
        hop: &HopLabel,
        ask: &mut dyn FnMut(Card) -> Reply,
    ) -> Result<Secret, Option<String>> {
        let Some(plan) = self.plan.target.clone() else {
            return Err(None);
        };
        let label = plan.label.clone();
        let refuse = |me: &mut Core, text: String| {
            me.refused = true;
            Err(Some(text))
        };
        if let Some(provider) = plan.external {
            return refuse(
                self,
                format!(
                    "\"{label}\" comes from {}; using it at sign-in is not enabled yet. Type the password.",
                    provider.name()
                ),
            );
        }
        let r = self.resolved.clone().ok_or(None)?;
        if self.host_key_asked || !r.host_key_known || !r.strict {
            return Err(Some(format!(
                "\"{label}\" wasn't sent automatically because ssh couldn't check this host's key against a key known before this connection. Type the password this time."
            )));
        }
        // ssh takes the replaced key from known_hosts as a known one; the hold says it isn't yet (HOST_KEY_REPLACE_R3).
        if crate::replaced::holds_secrets(&r.host, r.port)
            || crate::replaced::holds_secrets(&r.prompt_host, r.port)
        {
            return Err(Some(format!(
                "\"{label}\" wasn't sent automatically because this host's key was replaced and nobody has signed in to it since. Type the password."
            )));
        }
        if let Some(u) = &plan.username
            && *u != hop.user
        {
            return refuse(self, crate::broker::other_user_text(&label, u, &hop.user));
        }
        let Some(vault) = self.vault.clone() else {
            return Err(Some(format!(
                "The credential store isn't available, so \"{label}\" can't be used."
            )));
        };
        let unfinished = incomplete().contains(&plan.id);
        let asked = plan.require_presence || unfinished;
        if asked {
            let (reply, rx) = oneshot::channel();
            drop(rx);
            let card = Card {
                ask: Ask::ConfirmRelease {
                    hop: hop.clone(),
                    credential: label.clone(),
                    unproven: plan.unproven,
                    becomes_own: self.pressed && self.pressed_always,
                },
                note: unfinished.then(|| {
                    "The last sign-in with it didn't finish (ssh ended before signing in), so it may be wrong.".to_string()
                }),
                remember: RememberOffer::None,
                code: None,
                login: None,
                reply,
            };
            if !matches!(ask(card), Reply::Confirm(true)) {
                return Err(None);
            }
        }
        let res = vault.release_to(
            &plan.id,
            &Destination {
                user: Some(&hop.user),
                host: &hop.host,
                encrypted: true,
                prod: self.plan.prod,
                exact_scope: self.pressed,
                // Only reached after a Yes on the card when it was shown.
                confirmed: asked || self.pressed,
                in_band: false,
            },
        );
        if !plan.still.holds() {
            return Err(Some(crate::broker::stale_text(&label)));
        }
        match res {
            Err(myxterm_vault::Error::OtherUser { of, .. }) => {
                refuse(self, crate::broker::other_user_text(&label, &of, &hop.user))
            }
            Ok(rel) => {
                let ok = std::str::from_utf8(rel.secret.expose())
                    .ok()
                    .filter(|_| askpass::servable(&rel.secret).is_ok())
                    .map(Secret::new);
                match ok {
                    Some(secret) => {
                        self.released = Some((plan.id.clone(), label));
                        Ok(secret)
                    }
                    None => refuse(
                        self,
                        format!(
                            "\"{label}\" can't be passed to ssh as a password (not one line of text). Type the password."
                        ),
                    ),
                }
            }
            Err(myxterm_vault::Error::Rejected(_)) => {
                let text = crate::broker::rejected_text(&label);
                self.server_refused = true;
                refuse(self, text)
            }
            Err(myxterm_vault::Error::HostNotAllowed { host, .. }) => refuse(
                self,
                format!(
                    "\"{label}\" isn't allowed for {host} (its host list doesn't include it). Type the password or edit the credential."
                ),
            ),
            Err(myxterm_vault::Error::AnyHostToProd(_)) => refuse(
                self,
                format!(
                    "\"{label}\" allows any host, so it isn't sent to a PROD session. Type the password, or give the credential an explicit host list."
                ),
            ),
            Err(e) => refuse(self, format!("\"{label}\" couldn't be used: {e}.")),
        }
    }

    /// Whether the card offers "Remember this password" (never ticked by default).
    fn remember_offer(&self, hop: &HopLabel) -> RememberOffer {
        let Some(vault) = &self.vault else {
            return RememberOffer::None;
        };
        // Said now instead of a note after the sign-in.
        let doubt = (self.at.doubt.filter(|_| self.at.persists))
            .map(|d| RememberOffer::Unavailable(d.text().into()));
        // The server refused the session's own stored password: update it in place, never a second credential.
        if self.server_refused
            && let Some(plan) = &self.plan.target
        {
            if plan.external.is_some() {
                return RememberOffer::None;
            }
            return doubt.unwrap_or_else(|| RememberOffer::Update {
                credential: plan.id.clone(),
                label: plan.label.clone(),
                store: vault.store_name(),
                ticked: !self.pressed && myxterm_vault::remember::update_ticked(self.plan.prod),
            });
        }
        if self.plan.remember.is_empty() {
            return RememberOffer::Unavailable(self.plan.not_remembered());
        }
        // A session with a usable credential keeps it; one that couldn't be used may get a new one.
        if self.plan.target.is_some() && !self.refused {
            return RememberOffer::None;
        }
        if hop.host.contains('*') {
            return RememberOffer::None;
        }
        doubt.unwrap_or_else(|| RememberOffer::Offered {
            label: myxterm_vault::default_label(
                Some(&hop.user),
                &hop.host,
                (hop.port != 22).then_some(hop.port),
            ),
            store: vault.store_name(),
        })
    }

    /// The pane learns once that `ssh` is signed in (bulk connect frees the tab's place in the queue).
    fn tell_signed_in(&mut self) {
        if !self.confirmed {
            self.confirmed = true;
            let _ = self.tx.blocking_send(Request::SignedIn);
        }
    }

    /// `master`, a process of its own, is this pane's. Whether a password that waits for it can be stored now.
    fn settled(&mut self, master: u32) -> bool {
        match self.settling {
            _ if !self.pending() => true,
            Some((m, seen)) if m == master => seen.elapsed() >= SETTLE,
            _ => {
                self.settling = Some((master, Instant::now()));
                false
            }
        }
    }

    /// OpenSSH says the connection is signed in: a released password was right (nothing to do), a held one is stored
    /// now and assigned to the saved session.
    pub fn signed_in(&mut self) {
        self.leave_place();
        self.tell_signed_in();
        self.settling = None;
        let right = self.password_was_right();
        if !right {
            self.not_saved("ssh may have signed in another way after it (PreferredAuthentications in the ssh config has other methods after the password).");
        }
        if let Some((id, _)) = self.released.take().filter(|_| right) {
            incomplete().remove(&id);
            // The pane's own sign-in thread: it may write a file.
            if let (Some(vault), Some(plan)) = (&self.vault, &self.plan.target)
                && (plan.require_presence || self.pressed)
            {
                vault.accepted(&id);
            }
        }
        self.answered_at = None;
        let Some(keep) = self.held.take() else {
            return;
        };
        let held = match keep {
            Keep::New(held) => held,
            Keep::Assign => {
                // The app writes the sessions file, and only if that session still leads there.
                if let (Some(plan), Some(slot), Some(hop)) =
                    (&self.plan.target, self.plan.remember.first(), self.hop())
                    && plan.still.holds()
                {
                    let _ = self.tx.blocking_send(Request::Remembered {
                        hop,
                        session: slot.session.clone(),
                        made_for: slot.made_for.clone(),
                        credential: plan.id.clone(),
                        label: plan.label.clone(),
                    });
                }
                return;
            }
            Keep::Update(held, still) if !still.holds() => {
                self.note(
                    NoteLevel::Warn,
                    crate::broker::stale_update_text(held.label()),
                );
                return;
            }
            Keep::Update(held, _) => {
                // Same credential, new secret: every session using it already points at it.
                let Some(vault) = self.vault.clone() else {
                    return;
                };
                let store = vault.store_name();
                let saved =
                    crate::broker::update_blocking(&vault, held, crate::broker::STORE_SLOW, || {
                        self.note(NoteLevel::Warn, crate::broker::store_slow_text(&store))
                    });
                let (text, error) = myxterm_vault::remember::update_notice(&saved, &store);
                self.note(
                    if error {
                        NoteLevel::Warn
                    } else {
                        NoteLevel::Info
                    },
                    text,
                );
                return;
            }
        };
        let (Some(vault), Some(slot), Some(hop)) =
            (self.vault.clone(), self.plan.remember.first(), self.hop())
        else {
            self.note(
                NoteLevel::Warn,
                "Password not saved: there is no saved session or no keychain to keep it in.",
            );
            return;
        };
        let store = vault.store_name();
        let saved =
            crate::broker::remember_blocking(&vault, held, crate::broker::STORE_SLOW, || {
                self.note(NoteLevel::Warn, crate::broker::store_slow_text(&store))
            });
        let (text, error) = myxterm_vault::remember::notice(&saved, &store);
        self.note(
            if error {
                NoteLevel::Warn
            } else {
                NoteLevel::Info
            },
            text,
        );
        if let Ok((credential, label)) = saved {
            let _ = self.tx.blocking_send(Request::Remembered {
                hop,
                session: slot.session.clone(),
                made_for: slot.made_for.clone(),
                credential,
                label,
            });
        }
    }

    /// ssh ended, or the pane did, before the sign-in was confirmed: a held password is wiped, never stored.
    pub fn give_up(&mut self) {
        let up = self.settling.take().is_some();
        self.not_saved(if up {
            "ssh ended right after the sign-in, before MyXterm could be sure of the password."
        } else {
            "ssh ended before the sign-in was confirmed."
        });
        // A stored one that a connection came up with isn't suspect, only not proven anew.
        if let Some((id, _)) = self.released.take().filter(|_| !up) {
            incomplete().insert(id);
        }
        self.answered_at = None;
    }

    /// `ssh` still runs, but whether it signed in with this password can't be found out. A stored one isn't suspect, for
    /// the server didn't ask again.
    fn never_known(&mut self) {
        self.not_saved("MyXterm couldn't find out from ssh whether the sign-in worked.");
        self.released = None;
        self.answered_at = None;
    }

    /// Nobody waits for this pane's sign-in any more: the next one rides the master, or signs in itself.
    fn leave_place(&mut self) {
        if let Some(place) = &self.at.place
            && (self.resolved.as_ref()).is_none_or(|r| r.control_path.is_none())
        {
            place.socket_is(None);
        }
        self.at.sole = None;
    }

    /// How much longer this pane keeps its turn with nothing to ask OpenSSH; zero: it has to go now. ssh may never make a
    /// socket (the server allows no second session), or an older one doesn't say where it is.
    fn turn_left(&self) -> Option<Duration> {
        self.at.sole.as_ref()?;
        let over = self.confirmed || self.watch_done;
        Some(if over {
            Duration::ZERO
        } else {
            WATCH_WINDOW.saturating_sub(self.watch_from.elapsed())
        })
    }

    /// Gives the turn up after a long wait. A question that comes later finds the pane in doubt.
    fn end_turn(&mut self) {
        self.at.sole = None;
        if !self.confirmed {
            self.at.doubt.get_or_insert(Doubt::Waited);
        }
    }

    /// When to look again without the helper having come: `None`, never.
    fn wake_in(&self) -> Option<Duration> {
        if self.checking() {
            return Some(self.check_every());
        }
        self.turn_left().map(|d| d.max(Duration::from_millis(10)))
    }

    /// How long to wait before asking OpenSSH again: 250 ms right after the answer, doubling to 2 s (F-PERF-7), or until
    /// the pane's own master is old enough.
    pub fn check_every(&self) -> Duration {
        let since = self.answered_at.unwrap_or(self.watch_from).elapsed();
        let next = check_interval(since);
        self.settling.map_or(next, |(_, seen)| {
            let left = SETTLE.saturating_sub(seen.elapsed());
            next.min(left.max(Duration::from_millis(10)))
        })
    }

    /// The control socket is known and does not exist yet: the connection is certainly not signed in, and no `ssh`
    /// needs to be started to learn that. Any other answer (unknown path, exists, can't tell) means "ask OpenSSH".
    pub fn socket_absent(&self) -> bool {
        self.resolved
            .as_ref()
            .and_then(|r| r.control_path.as_deref())
            .is_some_and(|p| {
                matches!(std::fs::symlink_metadata(p), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
            })
    }

    fn outcome_overdue(&self) -> bool {
        self.answered_at
            .is_some_and(|t| t.elapsed() > OUTCOME_WINDOW)
    }
}

/// 250 ms, doubled every 2 s since the answer, at most 2 s: a few checks in the first seconds, then one per 2 s.
fn check_interval(since: Duration) -> Duration {
    let doublings = (since.as_secs() / 2).min(8) as u32;
    CHECK_FIRST.saturating_mul(1 << doublings).min(CHECK_MAX)
}

/// Shows `card` in the pane and waits for the reply, or until the helper goes away (ssh gave up) or the pane is
/// closed (the card's queue is gone). Polls only while a card is up.
fn ask_pane(tx: &mpsc::Sender<Request>, incoming: &Incoming, card: Card) -> Reply {
    let (reply, mut rx) = oneshot::channel();
    let card = Card { reply, ..card };
    if tx.blocking_send(Request::Card(card)).is_err() {
        return Reply::Answer(Answer::Cancel);
    }
    loop {
        match rx.try_recv() {
            Ok(r) => return r,
            Err(oneshot::error::TryRecvError::Closed) => return Reply::Answer(Answer::Cancel),
            Err(oneshot::error::TryRecvError::Empty) => {}
        }
        if incoming.peer_gone() || tx.is_closed() {
            // Dropping `rx` makes the card dead; the pane removes it when this note arrives.
            drop(rx);
            let _ = tx.try_send(Request::Note(Note {
                level: NoteLevel::Info,
                text: "ssh stopped waiting for the password.".into(),
                action: None,
            }));
            return Reply::Answer(Answer::Cancel);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn serve(listener: &mut Listener, core: &mut Core, probe: &dyn Probe, ssh_pid: u32) {
    let tx = core.tx.clone();
    loop {
        check(core, probe, ssh_pid);
        if listener.is_closed() {
            if !core.checking() {
                return;
            }
            std::thread::sleep(core.check_every());
            continue;
        }
        // Idle: block until the helper or the canceller connects. Pending or watched: wake up to ask OpenSSH again. Neither,
        // but it is still this pane's turn: once more, to give it up.
        let incoming = match listener.accept(core.wake_in(), ssh_pid) {
            Ok(Accepted::Request(i)) => i,
            Ok(Accepted::Cancelled) | Err(askpass::Error::Closed) => {
                core.give_up();
                return;
            }
            Err(askpass::Error::Timeout) => continue,
            // One bad connection: its helper asks in the terminal by itself, unseen, so fail closed.
            Err(_) => {
                core.unclassified();
                continue;
            }
        };
        let Some(prompt) = incoming.prompt().map(str::to_string) else {
            core.unclassified();
            let _ = incoming.to_terminal();
            continue;
        };
        if incoming.trusted() {
            core.recheck(probe);
        }
        core.before_answer(probe);
        let trusted = incoming.trusted();
        let answer = core.on_prompt(&prompt, trusted, &mut |card| ask_pane(&tx, &incoming, card));
        let sent = match answer {
            Some(s) => {
                core.sending(probe);
                let secret = myxterm_vault::Secret::from_slice(s.expose().as_bytes());
                incoming.answer(&secret).is_ok()
            }
            None => {
                let _ = incoming.to_terminal();
                true
            }
        };
        if !sent {
            core.give_up();
        }
        core.answered();
    }
}

/// One look at the sign-in: OpenSSH confirms it (the master is this `ssh`), or ssh ended, or an answer's outcome
/// is overdue, or the control socket turned out to be another `ssh`'s (nothing of this one's to watch).
fn check(core: &mut Core, probe: &dyn Probe, ssh_pid: u32) {
    if !core.checking() {
        if core.turn_left() == Some(Duration::ZERO) {
            core.end_turn();
        }
        return;
    }
    let master = (!core.socket_absent()).then(|| probe.master()).flatten();
    let own = master.filter(|m| core.is_own(*m, ssh_pid, probe));
    if let Some(m) = own {
        // The pane's `ssh` is the master itself: there is nothing to mix up. Else it must still run at this very look: one
        // that ended in the meantime may have been refused.
        if m == ssh_pid || (core.settled(m) && probe.alive(ssh_pid)) {
            core.signed_in();
            return;
        }
        core.tell_signed_in();
    }
    if !probe.alive(ssh_pid) {
        core.give_up();
        core.stop_watching();
        return;
    }
    if own.is_some() {
        return;
    }
    // With another `ssh`'s master there, this one has none, now or later.
    let beside = master.is_some()
        && core
            .answered_at
            .is_some_and(|t| t.elapsed() > OUTCOME_BESIDE);
    if core.outcome_overdue() || beside {
        core.never_known();
    }
    if !core.pending() && core.watching() && !core.socket_absent() {
        // The socket exists but isn't this ssh's master: it rides another tab's connection (no sign-in of its own)
        // or signs in without a master. The pane then goes by what it sees (bulk connect waits a while instead).
        core.stop_watching();
        core.leave_place();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::broker::{CredentialPlan, RememberSlot};
    use myxterm_vault::{Credential, CredentialStore, Kind, MemoryStore, Secret as VaultSecret};
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, Ordering};

    type Store = Mutex<CredentialStore<MemoryStore>>;
    const CANARY: &str = "CANARY-system-ssh-5e1f";
    const PROMPT: &str = "ops@db1.lab's password: ";

    fn store(hosts: &[&str]) -> (Arc<Store>, String) {
        // One directory per call: `cargo test` runs these tests as threads of one process (same pid).
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "myxterm-system-unit-{}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            hosts.join("_").replace('*', "x")
        ));
        let mut store = CredentialStore::load(dir.join("c.toml"), MemoryStore::new()).unwrap();
        let mut c = Credential::new("db1-ops", Kind::Password);
        c.hosts = hosts.iter().map(|h| h.to_string()).collect();
        let id = store
            .add(c, &VaultSecret::from(CANARY.to_string()))
            .unwrap();
        (Arc::new(Mutex::new(store)), id)
    }

    fn plan(id: &str) -> CredentialPlan {
        CredentialPlan {
            still: Default::default(),
            id: id.into(),
            label: "db1-ops".into(),
            username: None,
            require_presence: false,
            unproven: false,
            external: None,
        }
    }

    fn resolved(known: bool) -> Resolved {
        Resolved {
            user: "ops".into(),
            host: "db1.lab".into(),
            port: 22,
            strict: true,
            host_key_known: known,
            known_keys: usize::from(known),
            prompt_host: "db1.lab".into(),
            control_path: None,
            silent_after: false,
            agent: false,
        }
    }

    fn slot() -> RememberSlot {
        RememberSlot {
            hop: 0,
            host: "db1.lab".into(),
            port: 22,
            user: "ops".into(),
            session: "sess-1".into(),
            made_for: "there".into(),
            target: true,
        }
    }

    fn core(
        sign_in: SignIn,
        vault: Option<Arc<dyn Vault>>,
        r: Resolved,
    ) -> (Core, mpsc::Receiver<Request>) {
        let (tx, rx) = mpsc::channel(64);
        let mut c = Core::new(sign_in, vault, tx);
        c.resolved = Some(r);
        (c, rx)
    }

    fn drain(rx: &mut mpsc::Receiver<Request>) -> Vec<String> {
        let mut out = Vec::new();
        while let Ok(r) = rx.try_recv() {
            if matches!(r, Request::SignedIn) {
                // The sign-in fact for bulk connect, tested on its own: these tests look at notes and stores.
                continue;
            }
            out.push(match r {
                Request::Note(n) => format!("note: {}", n.text),
                Request::Remembered { session, label, .. } => {
                    format!("remembered {label} -> {session}")
                }
                other => format!("{other:?}"),
            });
        }
        out
    }

    /// Answers cards from a script; records what each card offered.
    struct Pane {
        replies: Vec<Reply>,
        seen: Vec<(String, Option<String>, RememberOffer)>,
    }

    impl Pane {
        fn new(replies: Vec<Reply>) -> Pane {
            Pane {
                replies,
                seen: Vec::new(),
            }
        }
        fn ask(&mut self) -> impl FnMut(Card) -> Reply + '_ {
            move |card| {
                let kind = match &card.ask {
                    Ask::SystemPassword { hop } => format!("password {}@{}", hop.user, hop.host),
                    Ask::ConfirmRelease {
                        becomes_own: true, ..
                    } => "confirm, its own".into(),
                    Ask::ConfirmRelease { .. } => "confirm".into(),
                    _ => "other".into(),
                };
                self.seen
                    .push((kind, card.note.clone(), card.remember.clone()));
                if self.replies.is_empty() {
                    Reply::Answer(Answer::Cancel)
                } else {
                    self.replies.remove(0)
                }
            }
        }
    }

    fn typed(s: &str) -> Reply {
        Reply::Answer(Answer::Secret(Secret::new(s)))
    }

    fn typed_remember(s: &str) -> Reply {
        Reply::AnswerAndRemember(Answer::Secret(Secret::new(s)))
    }

    /// Another session's login (issue #539): `(card, note, offer)` per card, and what `ssh` got.
    fn offered(id: &str, change: impl FnOnce(&mut SignIn)) -> SignIn {
        let mut s = SignIn {
            offered: Some(crate::broker::OfferedLogin {
                plan: CredentialPlan {
                    username: Some("ops".into()),
                    ..plan(id)
                },
                from: "db 1".into(),
                prod: false,
            }),
            remember: vec![slot()],
            ..SignIn::default()
        };
        change(&mut s);
        s
    }

    #[test]
    fn another_sessions_login_goes_to_ssh_only_after_its_button() {
        for (always, want) in [
            (false, vec![]),
            (true, vec!["remembered db1-ops -> sess-1"]),
        ] {
            let (store, id) = store(&["db1.lab"]);
            let (mut c, mut rx) = core(offered(&id, |_| {}), Some(store.clone()), resolved(true));
            let mut pane = Pane::new(vec![Reply::UseOffered { always }]);
            let s = c.on_prompt(PROMPT, true, &mut pane.ask()).expect("sent");
            assert_eq!(s.expose(), CANARY);
            assert_eq!(pane.seen.len(), 1, "one card, no second question");
            assert!(drain(&mut rx).is_empty(), "nothing before ssh is signed in");
            c.signed_in();
            assert_eq!(drain(&mut rx), want);
            assert_eq!(
                store.lock().unwrap().list().len(),
                1,
                "nothing stored twice"
            );
        }
        // Typed: what was typed goes out.
        let (store, id) = store(&["db1.lab"]);
        let (mut c, _rx) = core(offered(&id, |_| {}), Some(store), resolved(true));
        let mut pane = Pane::new(vec![typed("mine")]);
        let s = c.on_prompt(PROMPT, true, &mut pane.ask()).expect("typed");
        assert_eq!(s.expose(), "mine");
    }

    #[test]
    fn on_prod_another_sessions_login_needs_one_more_yes() {
        type Change = fn(&mut SignIn);
        let here: Change = |s| s.prod = true;
        let there: Change = |s| s.offered.as_mut().unwrap().prod = true;
        for change in [here, there] {
            for (yes, always) in [(false, false), (true, false), (true, true), (false, true)] {
                let (store, id) = store(&["db1.lab"]);
                let (mut c, _rx) = core(offered(&id, change), Some(store), resolved(true));
                let mut pane = Pane::new(vec![
                    Reply::UseOffered { always },
                    Reply::Confirm(yes),
                    typed("mine"),
                ]);
                let s = c.on_prompt(PROMPT, true, &mut pane.ask()).expect("sent");
                assert_eq!(s.expose(), if yes { CANARY } else { "mine" });
                let asked = if always {
                    "confirm, its own"
                } else {
                    "confirm"
                };
                assert_eq!(pane.seen[1].0, asked, "names what the yes does");
                assert_eq!(pane.seen.len(), if yes { 2 } else { 3 });
            }
        }
    }

    #[test]
    fn another_sessions_login_is_not_named_where_ssh_could_not_get_it() {
        let named = |change: fn(&mut SignIn), r: Resolved, asked: bool| {
            let (store, id) = store(&["db1.lab"]);
            let (mut c, _rx) = core(offered(&id, change), Some(store), r);
            c.host_key_asked = asked;
            let mut named = false;
            c.on_prompt(PROMPT, true, &mut |card| {
                named = card.login.is_some();
                Reply::Answer(Answer::Cancel)
            });
            named
        };
        assert!(named(|_| {}, resolved(true), false));
        assert!(!named(|_| {}, resolved(false), false), "a new host key");
        assert!(!named(|_| {}, resolved(true), true), "a key accepted now");
        let other: fn(&mut SignIn) =
            |s| s.offered.as_mut().unwrap().plan.username = Some("root".into());
        assert!(!named(other, resolved(true), false));
        // The key was added while ssh ran: looked at again before the first prompt, for an offer too.
        let (store, id) = store(&["db1.lab"]);
        let (mut c, _rx) = core(offered(&id, |_| {}), Some(store), resolved(true));
        struct Changed;
        impl Probe for Changed {
            fn resolve(&self) -> Result<Resolved, String> {
                Ok(Resolved {
                    known_keys: 2,
                    ..resolved(true)
                })
            }
            fn signed_in(&self, _: u32) -> bool {
                false
            }
        }
        c.recheck(&Changed);
        assert!(c.host_key_asked);
    }

    /// The session changed while the card was up, or the server refuses the login: the person types.
    #[test]
    fn a_stale_or_refused_login_of_another_session_leaves_the_card_for_typing() {
        let (store, id) = store(&["db1.lab"]);
        let stale = |s: &mut SignIn| {
            s.offered.as_mut().unwrap().plan.still = crate::broker::Still::new(|| false);
        };
        let (mut c, _rx) = core(offered(&id, stale), Some(store.clone()), resolved(true));
        let mut pane = Pane::new(vec![Reply::UseOffered { always: true }, typed("mine")]);
        let s = c.on_prompt(PROMPT, true, &mut pane.ask()).expect("typed");
        assert_eq!(s.expose(), "mine");
        assert_eq!(pane.seen[1].1, Some(crate::broker::stale_text("db1-ops")));
        assert!(matches!(pane.seen[1].2, RememberOffer::Offered { .. }));

        let (mut c, mut rx) = core(offered(&id, |_| {}), Some(store.clone()), resolved(true));
        let mut pane = Pane::new(vec![Reply::UseOffered { always: true }, typed("mine")]);
        c.on_prompt(PROMPT, true, &mut pane.ask()).expect("sent");
        c.on_prompt(PROMPT, true, &mut pane.ask()).expect("typed");
        assert!(store.lock().unwrap().is_rejected(&id));
        // It is another session's: replacing its password takes the person's own tick.
        assert!(matches!(
            &pane.seen[1].2,
            RememberOffer::Update { credential, ticked: false, .. } if *credential == id
        ));
        c.signed_in();
        assert!(!drain(&mut rx).iter().any(|t| t.starts_with("remembered")));
    }

    #[test]
    fn a_stored_password_goes_once_to_the_exact_target_prompt_and_a_refusal_marks_it() {
        let (store, id) = store(&["db1.lab"]);
        let sign_in = SignIn {
            target: Some(plan(&id)),
            remember: vec![slot()],
            ..SignIn::default()
        };
        let (mut c, mut rx) = core(sign_in, Some(store.clone()), resolved(true));
        let mut pane = Pane::new(vec![typed_remember("right")]);
        // Other prompts and untrusted requests: the terminal, never the vault.
        assert!(
            c.on_prompt("Enter passphrase for key '/k': ", true, &mut pane.ask())
                .is_none()
        );
        assert!(
            c.on_prompt(PROMPT, false, &mut pane.ask()).is_none(),
            "jump hop / bad token"
        );
        assert!(
            c.on_prompt("ops@db1.lab.evil's password: ", true, &mut pane.ask())
                .is_none()
        );
        let s = c
            .on_prompt(PROMPT, true, &mut pane.ask())
            .expect("released");
        assert_eq!(s.expose(), CANARY);
        assert!(pane.seen.is_empty(), "no card for a stored password");
        assert!(c.pending());
        // Asked again: refused. Marked rejected, never re-sent; the card says so plainly and offers to update the
        // saved password (ticked), never a second credential.
        let s = c.on_prompt(PROMPT, true, &mut pane.ask()).expect("typed");
        assert_eq!(s.expose(), "right");
        assert!(store.lock().unwrap().is_rejected(&id));
        let (kind, note, offer) = &pane.seen[0];
        assert_eq!(kind, "password ops@db1.lab");
        assert_eq!(
            note.as_deref(),
            Some("The saved password for ops was refused. Type the new password.")
        );
        assert!(
            matches!(offer, RememberOffer::Update { credential, label, ticked: true, .. } if *credential == id && label == "db1-ops"),
            "{offer:?}"
        );
        // Signed in: the typed password replaces the secret of the same credential.
        c.signed_in();
        let notes = drain(&mut rx);
        assert!(
            notes
                .iter()
                .any(|n| n.starts_with("note: Saved password updated")),
            "{notes:?}"
        );
        assert!(!notes.iter().any(|n| n.starts_with("remembered")));
        assert!(!notes.join("|").contains(CANARY) && !notes.join("|").contains("right"));
        let st = store.lock().unwrap();
        assert_eq!(st.list().len(), 1, "no duplicate credential");
        assert!(!st.is_rejected(&id));
        assert_eq!(
            st.release_for_host(&id, "db1.lab").unwrap().secret.expose(),
            b"right"
        );
    }

    /// The password typed on an "Update" card is wrong too: nothing is stored, the old one stays marked.
    #[test]
    fn a_wrong_new_password_is_never_stored_over_the_old_one() {
        let (store, id) = store(&["db1.lab"]);
        store.lock().unwrap().mark_rejected(&id);
        let sign_in = SignIn {
            target: Some(plan(&id)),
            remember: vec![slot()],
            prod: true,
            ..SignIn::default()
        };
        let (mut c, mut rx) = core(sign_in, Some(store.clone()), resolved(true));
        let mut pane = Pane::new(vec![typed_remember("wrong"), typed("x")]);
        // Marked earlier in this run: the first card already offers the update (PROD: unticked).
        assert!(c.on_prompt(PROMPT, true, &mut pane.ask()).is_some());
        assert!(
            matches!(&pane.seen[0].2, RememberOffer::Update { ticked: false, .. }),
            "{:?}",
            pane.seen[0].2
        );
        assert_eq!(
            pane.seen[0].1.as_deref(),
            Some("The saved password for ops was refused. Type the new password.")
        );
        // Asked again: the typed one was wrong too; it is wiped, never stored.
        assert!(c.on_prompt(PROMPT, true, &mut pane.ask()).is_some());
        assert!(
            pane.seen[1]
                .1
                .as_deref()
                .is_some_and(|n| n.contains("didn't accept")),
            "{:?}",
            pane.seen[1].1
        );
        c.give_up();
        c.signed_in();
        assert!(
            !drain(&mut rx)
                .iter()
                .any(|n| n.contains("Saved password updated"))
        );
        let st = store.lock().unwrap();
        assert_eq!(st.list().len(), 1);
        assert!(st.is_rejected(&id), "the old one stays marked");
    }

    /// HOST_KEY_REPLACE_R3: ssh finds the replaced key in known_hosts, but nobody signed in to the host since: the vault
    /// isn't read, the card says why, and the password typed here doesn't end the hold. Also when the hold names the
    /// `HostKeyAlias`.
    #[test]
    fn a_replaced_host_key_gets_no_stored_password_and_the_hold_stays() {
        for by_alias in [false, true] {
            let host = format!("replaced-sys-{by_alias}.lab.example");
            let r = Resolved {
                host: if by_alias {
                    "10.0.0.9".into()
                } else {
                    host.clone()
                },
                prompt_host: host.clone(),
                ..resolved(true)
            };
            let prompt = format!("ops@{host}'s password: ");
            let (store, id) = store(&[&r.host]);
            let sign_in = || SignIn {
                target: Some(plan(&id)),
                ..SignIn::default()
            };
            assert!(crate::replaced::note(&host, 22));
            let (mut c, _rx) = core(sign_in(), Some(store.clone()), r.clone());
            let mut pane = Pane::new(vec![typed("by hand")]);
            let s = c.on_prompt(&prompt, true, &mut pane.ask()).expect("typed");
            assert_eq!(s.expose(), "by hand");
            assert_eq!(pane.seen.len(), 1);
            let note = pane.seen[0].1.as_deref().unwrap_or_default();
            assert!(note.contains("key was replaced"), "{note}");
            // Cancel on the card: ssh asks in the terminal.
            let (mut c, _rx2) = core(sign_in(), Some(store.clone()), r.clone());
            let mut pane = Pane::new(vec![]);
            assert!(c.on_prompt(&prompt, true, &mut pane.ask()).is_none());
            assert!(crate::replaced::holds_secrets(&host, 22), "it stays");

            crate::replaced::withdraw(&host, 22);
            let (mut c, _rx3) = core(sign_in(), Some(store.clone()), r);
            let mut pane = Pane::new(vec![]);
            let s = c.on_prompt(&prompt, true, &mut pane.ask()).expect("sent");
            assert_eq!(s.expose(), CANARY);
        }
    }

    #[test]
    fn nothing_is_released_without_a_host_key_known_before_this_connection() {
        let (store, id) = store(&["db1.lab"]);
        for (r, asked) in [
            (resolved(false), false),
            (resolved(true), true),
            (
                Resolved {
                    strict: false,
                    ..resolved(true)
                },
                false,
            ),
        ] {
            let sign_in = SignIn {
                target: Some(plan(&id)),
                ..SignIn::default()
            };
            let (mut c, _rx) = core(sign_in, Some(store.clone()), r);
            if asked {
                assert!(
                    c.on_prompt(
                        "Are you sure you want to continue connecting (yes/no/[fingerprint])? ",
                        true,
                        &mut |_| unreachable!()
                    )
                    .is_none()
                );
            }
            let mut pane = Pane::new(vec![typed("typed")]);
            assert_eq!(
                c.on_prompt(PROMPT, true, &mut pane.ask()).unwrap().expose(),
                "typed"
            );
            assert!(
                pane.seen[0]
                    .1
                    .as_deref()
                    .unwrap()
                    .contains("wasn't sent automatically")
            );
        }
    }

    #[test]
    fn prod_never_gets_an_any_host_credential_and_presence_is_confirmed() {
        let (store, id) = store(&["*"]);
        let sign_in = SignIn {
            target: Some(plan(&id)),
            prod: true,
            ..SignIn::default()
        };
        let (mut c, _rx) = core(sign_in, Some(store.clone()), resolved(true));
        let mut pane = Pane::new(vec![typed("typed")]);
        assert_eq!(
            c.on_prompt(PROMPT, true, &mut pane.ask()).unwrap().expose(),
            "typed"
        );
        assert!(
            pane.seen[0].1.as_deref().unwrap().contains("PROD"),
            "{:?}",
            pane.seen
        );

        let (store, id) = store_scoped();
        let mut p = plan(&id);
        p.require_presence = true;
        for (confirm, released) in [(false, false), (true, true)] {
            let sign_in = SignIn {
                target: Some(p.clone()),
                ..SignIn::default()
            };
            let (mut c, _rx) = core(sign_in, Some(store.clone()), resolved(true));
            let mut pane = Pane::new(vec![Reply::Confirm(confirm), typed("typed")]);
            let s = c.on_prompt(PROMPT, true, &mut pane.ask()).unwrap();
            assert_eq!(s.expose() == CANARY, released);
            assert_eq!(pane.seen[0].0, "confirm");
        }
    }

    /// VAULT-103: signed in with an imported password, so it is one like any other; not before.
    #[test]
    fn an_imported_password_is_accepted_when_ssh_is_signed_in() {
        let (store, _) = store(&["other.lab"]);
        let mut c = myxterm_vault::Credential::new("imported", myxterm_vault::Kind::Password);
        c.hosts = vec!["db1.lab".into()];
        let list = [(c, myxterm_vault::Secret::from_slice(CANARY.as_bytes()))];
        let id = store.lock().unwrap().add_import("i-1", &list).unwrap().0[0].clone();
        let waits = || store.lock().unwrap().get(&id).unwrap().imported.is_some();
        let mut p = plan(&id);
        p.require_presence = true;
        for signed_in in [false, true] {
            let sign_in = SignIn {
                target: Some(p.clone()),
                ..SignIn::default()
            };
            let (mut c, _rx) = core(sign_in, Some(store.clone()), resolved(true));
            let mut pane = Pane::new(vec![Reply::Confirm(true)]);
            let s = c.on_prompt(PROMPT, true, &mut pane.ask()).unwrap();
            assert_eq!(s.expose(), CANARY);
            if signed_in {
                c.signed_in();
            } else {
                c.give_up();
            }
            assert_eq!(waits(), !signed_in);
        }
        incomplete().remove(&id);
    }

    #[test]
    fn a_release_that_never_finished_asks_before_the_next_one() {
        let (store, id) = store(&["db1.lab", "unfinished.lab"]);
        let sign_in = SignIn {
            target: Some(plan(&id)),
            ..SignIn::default()
        };
        let (mut c, _rx) = core(sign_in.clone(), Some(store.clone()), resolved(true));
        let mut pane = Pane::new(vec![]);
        assert_eq!(
            c.on_prompt(PROMPT, true, &mut pane.ask()).unwrap().expose(),
            CANARY
        );
        c.give_up(); // ssh ended without signing in
        assert!(
            !store.lock().unwrap().is_rejected(&id),
            "not known to be wrong"
        );
        let (mut c, _rx) = core(sign_in.clone(), Some(store.clone()), resolved(true));
        let mut pane = Pane::new(vec![Reply::Confirm(true)]);
        assert_eq!(
            c.on_prompt(PROMPT, true, &mut pane.ask()).unwrap().expose(),
            CANARY
        );
        assert_eq!(pane.seen[0].0, "confirm");
        assert!(pane.seen[0].1.as_deref().unwrap().contains("didn't finish"));
        c.signed_in();
        let (mut c, _rx) = core(sign_in, Some(store), resolved(true));
        let mut pane = Pane::new(vec![]);
        assert!(c.on_prompt(PROMPT, true, &mut pane.ask()).is_some());
        assert!(pane.seen.is_empty(), "a completed sign-in clears the mark");
    }

    #[test]
    fn unclassified_requests_and_a_key_added_meanwhile_stop_the_automatic_release() {
        let (store, id) = store(&["db1.lab", "fail.lab"]);
        let sign_in = SignIn {
            target: Some(plan(&id)),
            ..SignIn::default()
        };
        // A jump hop's host-key question (untrusted) still counts.
        let (mut c, _rx) = core(sign_in.clone(), Some(store.clone()), resolved(true));
        assert!(
            c.on_prompt(
                "Are you sure you want to continue connecting (yes/no)? ",
                false,
                &mut |_| unreachable!()
            )
            .is_none()
        );
        let mut pane = Pane::new(vec![typed("t")]);
        assert_eq!(
            c.on_prompt(PROMPT, true, &mut pane.ask()).unwrap().expose(),
            "t"
        );
        // An unreadable request.
        let (mut c, _rx) = core(sign_in.clone(), Some(store.clone()), resolved(true));
        c.unclassified();
        let mut pane = Pane::new(vec![typed("t")]);
        assert_eq!(
            c.on_prompt(PROMPT, true, &mut pane.ask()).unwrap().expose(),
            "t"
        );
        // known_hosts changed between connecting and the prompt.
        struct Changed;
        impl Probe for Changed {
            fn resolve(&self) -> Result<Resolved, String> {
                Ok(Resolved {
                    known_keys: 2,
                    ..resolved(true)
                })
            }
            fn master(&self) -> Option<u32> {
                None
            }
        }
        let (mut c, _rx) = core(sign_in, Some(store), resolved(true));
        c.recheck(&Changed);
        let mut pane = Pane::new(vec![typed("t")]);
        assert_eq!(
            c.on_prompt(PROMPT, true, &mut pane.ask()).unwrap().expose(),
            "t"
        );
        assert!(
            pane.seen[0]
                .1
                .as_deref()
                .unwrap()
                .contains("wasn't sent automatically")
        );
    }

    fn store_scoped() -> (Arc<Store>, String) {
        store(&["db1.lab", "db9.lab"])
    }

    #[test]
    fn a_typed_password_is_remembered_only_when_ticked_and_only_after_signing_in() {
        // Not ticked (the default): never stored.
        let (store, _) = store(&["other.lab"]);
        let sign_in = SignIn {
            remember: vec![slot()],
            ..SignIn::default()
        };
        let (mut c, mut rx) = core(sign_in.clone(), Some(store.clone()), resolved(true));
        let mut pane = Pane::new(vec![typed("pw")]);
        c.on_prompt(PROMPT, true, &mut pane.ask()).unwrap();
        assert!(matches!(pane.seen[0].2, RememberOffer::Offered { .. }));
        c.signed_in();
        assert!(drain(&mut rx).is_empty());
        assert_eq!(store.lock().unwrap().list().len(), 1);

        // Ticked, but the server refused it: wiped, the card comes again.
        let (mut c, mut rx) = core(sign_in.clone(), Some(store.clone()), resolved(true));
        let mut pane = Pane::new(vec![typed_remember("wrong"), typed("right")]);
        c.on_prompt(PROMPT, true, &mut pane.ask()).unwrap();
        c.on_prompt(PROMPT, true, &mut pane.ask()).unwrap();
        assert!(pane.seen[1].1.as_deref().unwrap().contains("didn't accept"));
        c.signed_in();
        assert!(drain(&mut rx).is_empty(), "nothing stored");

        // Ticked, then a further question: the outcome is unknown, so it isn't stored.
        let (mut c, mut rx) = core(sign_in.clone(), Some(store.clone()), resolved(true));
        let mut pane = Pane::new(vec![typed_remember("pw")]);
        c.on_prompt(PROMPT, true, &mut pane.ask()).unwrap();
        assert!(
            c.on_prompt("(ops@db1.lab) Verification code: ", true, &mut pane.ask())
                .is_none()
        );
        c.signed_in();
        let notes = drain(&mut rx);
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert!(notes[0].contains("Password not saved: the server asked further questions"));

        // ssh ended before signing in: wiped.
        let (mut c, mut rx) = core(sign_in, Some(store.clone()), resolved(true));
        let mut pane = Pane::new(vec![typed_remember("pw")]);
        c.on_prompt(PROMPT, true, &mut pane.ask()).unwrap();
        c.give_up();
        c.signed_in();
        let notes = drain(&mut rx);
        assert!(
            notes.len() == 1 && notes[0].contains("Password not saved: ssh ended"),
            "{notes:?}"
        );
        assert_eq!(store.lock().unwrap().list().len(), 1);
    }

    #[test]
    fn remember_needs_a_saved_session_and_isnt_offered_over_a_working_credential() {
        let (store, id) = store(&["db1.lab"]);
        let (mut c, _rx) = core(SignIn::default(), Some(store.clone()), resolved(true));
        let mut pane = Pane::new(vec![]);
        assert!(
            c.on_prompt(PROMPT, true, &mut pane.ask()).is_none(),
            "Cancel: the terminal asks"
        );
        assert!(
            matches!(&pane.seen[0].2, RememberOffer::Unavailable(t) if t.contains("Save this connection"))
        );
        // A credential that works keeps its place: a typed retry (host key just trusted) isn't offered Remember.
        let sign_in = SignIn {
            target: Some(plan(&id)),
            remember: vec![slot()],
            ..SignIn::default()
        };
        let (mut c, _rx) = core(sign_in, Some(store), resolved(false));
        let mut pane = Pane::new(vec![typed("x")]);
        c.on_prompt(PROMPT, true, &mut pane.ask()).unwrap();
        assert_eq!(pane.seen[0].2, RememberOffer::None);
        // No vault: nothing offered.
        let (mut c, _rx) = core(
            SignIn {
                remember: vec![slot()],
                ..SignIn::default()
            },
            None,
            resolved(true),
        );
        let mut pane = Pane::new(vec![typed("x")]);
        c.on_prompt(PROMPT, true, &mut pane.ask()).unwrap();
        assert_eq!(pane.seen[0].2, RememberOffer::None);
    }

    /// A probe whose answers the test sets.
    struct Fake {
        signed_in: Arc<AtomicBool>,
    }

    impl Probe for Fake {
        fn resolve(&self) -> Result<Resolved, String> {
            Ok(resolved(true))
        }
        fn master(&self) -> Option<u32> {
            let ssh = std::os::unix::process::parent_id();
            self.signed_in.load(Ordering::SeqCst).then_some(ssh)
        }
        fn alive(&self, _: u32) -> bool {
            true
        }
    }

    /// End to end over the real socket: the helper's client asks, the pane's card answers with Remember ticked,
    /// OpenSSH (the fake probe) reports the sign-in, and the password is stored and assigned.
    #[test]
    fn the_helper_gets_the_typed_password_and_it_is_remembered_after_sign_in() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("mxs{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        let sys = SystemSignIn::bind(&dir).unwrap();
        let env = sys.env(Path::new("/x/myxterm"));
        let sock = env
            .iter()
            .find(|(k, _)| k == askpass::ENV_SOCK)
            .unwrap()
            .1
            .clone();
        let token = env
            .iter()
            .find(|(k, _)| k == askpass::ENV_TOKEN)
            .unwrap()
            .1
            .clone();
        assert!(
            env.iter()
                .any(|(k, v)| k == "SSH_ASKPASS_REQUIRE" && v == "force")
        );
        let (store, _) = store(&["unrelated.lab"]);
        let flag = Arc::new(AtomicBool::new(false));
        // The test process plays ssh's helper, so "the pane's ssh" is our own parent.
        let (guard, mut rx) = sys.start(
            std::os::unix::process::parent_id(),
            Fake {
                signed_in: flag.clone(),
            },
            SignIn {
                remember: vec![slot()],
                ..SignIn::default()
            },
            At::default(),
            Some(store.clone()),
        );
        let helper = std::thread::spawn(move || {
            let token = askpass::Token::from_hex(&token).unwrap();
            askpass::client(Path::new(&sock), &token, PROMPT)
        });
        let card = match rx.blocking_recv() {
            Some(Request::Card(card)) => card,
            other => panic!("{other:?}"),
        };
        assert!(matches!(card.ask, Ask::SystemPassword { .. }));
        assert!(matches!(card.remember, RememberOffer::Offered { .. }));
        card.answer(typed_remember("s3cret"));
        match helper.join().unwrap().unwrap() {
            askpass::Answer::Secret(s) => assert_eq!(s.expose(), b"s3cret"),
            other => panic!("{other:?}"),
        }
        flag.store(true, Ordering::SeqCst);
        let mut got = Vec::new();
        while let Some(r) = rx.blocking_recv() {
            if let Request::Remembered { session, .. } = &r {
                got.push(session.clone());
                break;
            }
        }
        assert_eq!(got, ["sess-1"]);
        drop(guard);
        assert_eq!(store.lock().unwrap().list().len(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ssh_g_output_is_parsed() {
        let text = "user ops\nhostname db1.lab.example\nport 2222\nstricthostkeychecking ask\nuserknownhostsfile ~/.ssh/known_hosts ~/.ssh/known_hosts2\nglobalknownhostsfile /etc/ssh/ssh_known_hosts\n";
        let r = parse_resolved(text, |files, name, port| {
            usize::from(files.len() == 3 && name == "db1.lab.example" && port == 2222)
        })
        .unwrap();
        assert_eq!(
            r,
            Resolved {
                user: "ops".into(),
                host: "db1.lab.example".into(),
                port: 2222,
                strict: true,
                host_key_known: true,
                known_keys: 1,
                prompt_host: "db1.lab.example".into(),
                control_path: None,
                silent_after: false,
                agent: false,
            }
        );
        // ControlPath: used only when fully expanded and absolute.
        let cp = |line: &str| {
            parse_resolved(&format!("user a\nhostname h\n{line}\n"), |_, _, _| 0)
                .unwrap()
                .control_path
        };
        assert_eq!(
            cp("controlpath /run/mx/449ffdc1144f13bd"),
            Some(PathBuf::from("/run/mx/449ffdc1144f13bd"))
        );
        assert_eq!(
            cp("controlpath /run/mx/%C"),
            None,
            "unexpanded (older OpenSSH)"
        );
        assert_eq!(cp("controlpath none"), None);
        assert_eq!(cp("controlpath rel/sock"), None);
        let r = parse_resolved(
            "user a\nhostname h\nport 22\nstricthostkeychecking accept-new\nhostkeyalias other\n",
            |_, name, _| usize::from(name == "h"),
        )
        .unwrap();
        assert!(!r.strict && !r.host_key_known, "alias is looked up");
        assert_eq!(r.prompt_host, "other", "the prompt names the alias");
        assert!(parse_resolved("port 22\n", |_, _, _| 1).is_err());
        // SSH-017: the strip says it, also when only a `Host *` of the ssh config forwards.
        for (line, on) in [
            ("forwardagent no", false),
            ("forwardagent yes", true),
            ("forwardagent /run/a.sock", true),
        ] {
            let r = parse_resolved(&format!("user a\nhostname h\n{line}\n"), |_, _, _| 0);
            assert_eq!(r.expect("parsed").agent, on, "{line}");
        }
    }

    /// F-PERF-7: OpenSSH is asked less and less often while an outcome is pending.
    #[test]
    fn sign_in_checks_back_off() {
        let ms = |s: u64| check_interval(Duration::from_millis(s)).as_millis();
        assert_eq!(ms(0), 250);
        assert_eq!(ms(1_999), 250);
        assert_eq!(ms(2_000), 500);
        assert_eq!(ms(4_000), 1_000);
        assert_eq!(ms(6_000), 2_000);
        assert_eq!(ms(119_000), 2_000);
        // Checks over the whole 120 s outcome window: 71, instead of 300 at a fixed 400 ms.
        let (mut t, mut n) = (Duration::ZERO, 0);
        while t < OUTCOME_WINDOW {
            t += check_interval(t);
            n += 1;
        }
        assert!(n <= 71, "{n} checks");
    }

    /// F-PERF-7: no `ssh -O check` while the control socket doesn't exist yet.
    #[test]
    fn missing_control_socket_means_not_signed_in() {
        struct WithSocket(PathBuf);
        impl Probe for WithSocket {
            fn resolve(&self) -> Result<Resolved, String> {
                Ok(Resolved {
                    control_path: Some(self.0.clone()),
                    agent: false,
                    ..resolved(true)
                })
            }
            fn master(&self) -> Option<u32> {
                unreachable!()
            }
        }
        let dir = std::env::temp_dir().join(format!("myxterm-cp-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let sock = dir.join("cm");
        let _ = std::fs::remove_file(&sock);
        let (tx, _rx) = mpsc::channel(QUEUE);
        let mut c = Core::new(SignIn::default(), None, tx);
        assert!(!c.socket_absent(), "nothing resolved: ask OpenSSH");
        c.resolve(&WithSocket(sock.clone()));
        assert!(c.socket_absent());
        std::fs::write(&sock, b"").unwrap();
        assert!(!c.socket_absent());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// RC2 S12.07: the sign-in is watched from the start, not only after an answer, so a bulk "Open all" knows when
    /// a system-ssh tab is signed in. The pane hears it once; a socket that isn't this ssh's master, a dead ssh or
    /// an unknown socket path end the watch without a word; while the socket doesn't exist no `ssh` is started.
    #[test]
    fn the_sign_in_is_watched_from_the_start_and_reported_once() {
        use std::sync::atomic::AtomicUsize;
        struct Watch {
            path: Option<PathBuf>,
            ours: Arc<AtomicBool>,
            alive: Arc<AtomicBool>,
            asked: Arc<AtomicUsize>,
        }
        impl Probe for Watch {
            fn resolve(&self) -> Result<Resolved, String> {
                Ok(Resolved {
                    control_path: self.path.clone(),
                    agent: false,
                    ..resolved(true)
                })
            }
            fn master(&self) -> Option<u32> {
                self.asked.fetch_add(1, Ordering::SeqCst);
                Some(if self.ours.load(Ordering::SeqCst) {
                    1
                } else {
                    2
                })
            }
            fn alive(&self, _: u32) -> bool {
                self.alive.load(Ordering::SeqCst)
            }
        }
        let dir = std::env::temp_dir().join(format!("myxterm-watch-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let sock = dir.join("cm");
        let _ = std::fs::remove_file(&sock);
        let probe = |path: Option<PathBuf>| Watch {
            path,
            ours: Arc::new(AtomicBool::new(false)),
            alive: Arc::new(AtomicBool::new(true)),
            asked: Arc::new(AtomicUsize::new(0)),
        };
        let signed_in = |rx: &mut mpsc::Receiver<Request>| {
            std::iter::from_fn(|| rx.try_recv().ok())
                .filter(|r| matches!(r, Request::SignedIn))
                .count()
        };

        // Our master comes up: reported once.
        let p = probe(Some(sock.clone()));
        let (tx, mut rx) = mpsc::channel(QUEUE);
        let mut c = Core::new(SignIn::default(), None, tx);
        c.resolve(&p);
        assert!(c.watching() && c.checking(), "watched before any answer");
        check(&mut c, &p, 1);
        assert_eq!(p.asked.load(Ordering::SeqCst), 0, "no ssh while no socket");
        assert!(c.watching());
        std::fs::write(&sock, b"").unwrap();
        p.ours.store(true, Ordering::SeqCst);
        check(&mut c, &p, 1);
        assert!(!c.watching() && !c.checking());
        check(&mut c, &p, 1);
        c.signed_in();
        assert_eq!(signed_in(&mut rx), 1, "the pane hears it once");

        // The socket is another ssh's master (this one rides it): the watch ends, nothing is reported.
        let p = probe(Some(sock.clone()));
        let (tx, mut rx) = mpsc::channel(QUEUE);
        let mut c = Core::new(SignIn::default(), None, tx);
        c.resolve(&p);
        check(&mut c, &p, 1);
        assert!(!c.watching());
        assert_eq!(signed_in(&mut rx), 0);

        // ssh ended before signing in: the watch ends.
        let _ = std::fs::remove_file(&sock);
        let p = probe(Some(sock.clone()));
        let (tx, mut rx) = mpsc::channel(QUEUE);
        let mut c = Core::new(SignIn::default(), None, tx);
        c.resolve(&p);
        p.alive.store(false, Ordering::SeqCst);
        check(&mut c, &p, 1);
        assert!(!c.watching());
        assert_eq!(signed_in(&mut rx), 0);

        // No usable control socket path: nothing is watched (no `ssh -O check` loop).
        let p = probe(None);
        let (tx, _rx) = mpsc::channel(QUEUE);
        let mut c = Core::new(SignIn::default(), None, tx);
        c.resolve(&p);
        assert!(!c.watching() && !c.checking());
        check(&mut c, &p, 1);
        assert_eq!(p.asked.load(Ordering::SeqCst), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// BUG-340, issue #523: the ControlPersist master is a daemon, so nothing leads from its pid to the pane's `ssh`. It
    /// is the pane's own only if everything speaks for it; else nothing is stored and the pane says so.
    #[test]
    fn a_daemon_master_is_the_panes_own_only_when_everything_speaks_for_it() {
        use std::sync::atomic::AtomicU32;
        const PANE: u32 = 100;
        const DAEMON: u32 = 200;
        struct Master {
            pid: AtomicU32,
            process: Option<Process>,
        }
        impl Probe for Master {
            fn resolve(&self) -> Result<Resolved, String> {
                Ok(resolved(true))
            }
            fn master(&self) -> Option<u32> {
                Some(self.pid.load(Ordering::SeqCst)).filter(|m| *m != 0)
            }
            fn process(&self, _: u32) -> Option<Process> {
                self.process
            }
            fn alive(&self, _: u32) -> bool {
                true
            }
        }
        #[derive(Clone, Copy)]
        struct Case {
            alone: bool,
            /// Master when the prompt came, when the password was sent, and afterwards.
            masters: [u32; 3],
            /// Whose process it is (this user's, another's, unknown) and its age.
            process: Option<(bool, u64)>,
            /// The socket is there from before the answer.
            old_socket: bool,
            stored: bool,
        }
        let good = Case {
            alone: true,
            masters: [0, 0, DAEMON],
            process: Some((true, 0)),
            old_socket: false,
            stored: true,
        };
        let bad = Case {
            stored: false,
            ..good
        };
        let cases = [
            ("its own daemon", good),
            (
                "the pane's ssh itself",
                Case {
                    alone: false,
                    masters: [0, 0, PANE],
                    process: None,
                    ..good
                },
            ),
            (
                "a daemon after another ssh's",
                Case {
                    masters: [300, 300, DAEMON],
                    ..good
                },
            ),
            (
                "another tab signs in there too",
                Case {
                    alone: false,
                    ..bad
                },
            ),
            (
                "a master that takes no more sessions",
                Case {
                    masters: [DAEMON; 3],
                    ..bad
                },
            ),
            (
                "one that came while the card was up",
                Case {
                    masters: [0, DAEMON, DAEMON],
                    ..bad
                },
            ),
            (
                "an older process",
                Case {
                    process: Some((true, 60)),
                    ..bad
                },
            ),
            (
                "another user's process",
                Case {
                    process: Some((false, 0)),
                    ..bad
                },
            ),
            (
                "a process nobody knows",
                Case {
                    process: None,
                    ..bad
                },
            ),
            (
                "an older socket",
                Case {
                    old_socket: true,
                    ..bad
                },
            ),
        ];
        for (what, case) in cases {
            let dir = private();
            let place = Place::new(dir.path(), format!("{what} {}", dir.path().display()));
            let me = place.owner().unwrap();
            let socket = dir.path().join("cm");
            let bind = || std::os::unix::net::UnixListener::bind(&socket).unwrap();
            // Somebody else signs in at the same name.
            let _other = (!case.alone).then(|| place.turn());
            let (store, _) = store(&["other.lab"]);
            let sign_in = SignIn {
                remember: vec![slot()],
                ..SignIn::default()
            };
            let r = Resolved {
                control_path: Some(socket.clone()),
                ..resolved(true)
            };
            let (mut c, mut rx) = core(sign_in, Some(store.clone()), r);
            c.at.place = Some(place.clone());
            if case.alone {
                let Turn::Sole(sole) = place.turn() else {
                    panic!("{what}: nobody else is here");
                };
                c.at.sole = Some(sole);
            }
            let probe = Master {
                pid: AtomicU32::new(case.masters[0]),
                process: case.process.map(|(mine, age)| Process {
                    owner: if mine { me } else { me + 1 },
                    age: Duration::from_secs(age),
                }),
            };
            // A socket has to be there for a master to be asked.
            let mut listener = (case.masters[1] != 0 || case.old_socket).then(bind);
            c.before_answer(&probe);
            assert_eq!(c.at.sole.is_some(), case.alone, "{what}");
            let mut pane = Pane::new(vec![typed_remember("pw")]);
            c.on_prompt(PROMPT, true, &mut pane.ask()).unwrap();
            probe.pid.store(case.masters[1], Ordering::SeqCst);
            if case.old_socket {
                std::thread::sleep(CLOCK_TICK * 5);
            }
            c.sending(&probe);
            if !case.old_socket && case.masters[1] != case.masters[2] {
                // The old one is gone, ssh made a new one.
                drop(listener.take());
                let _ = std::fs::remove_file(&socket);
                listener = Some(bind());
            }
            probe.pid.store(case.masters[2], Ordering::SeqCst);
            check(&mut c, &probe, PANE);
            if case.stored && case.masters[2] == DAEMON {
                assert!(c.pending() && c.at.sole.is_some(), "{what}: not at once");
                settle(&mut c);
                check(&mut c, &probe, PANE);
            }
            assert_eq!(
                store.lock().unwrap().list().len() == 2,
                case.stored,
                "{what}"
            );
            assert_eq!(c.pending(), !case.stored, "{what}");
            if case.stored {
                assert!(c.at.sole.is_none(), "{what}: the next pane's turn");
                continue;
            }
            drain(&mut rx);
            // It stays unknown: said soon, and never stored.
            if let Some(t) = Instant::now().checked_sub(OUTCOME_BESIDE * 2) {
                c.answered_at = Some(t);
                check(&mut c, &probe, PANE);
                let notes = drain(&mut rx);
                assert!(
                    notes
                        .iter()
                        .any(|n| n.contains("Password not saved: MyXterm couldn't find out")),
                    "{what}: {notes:?}"
                );
                assert!(!c.pending(), "{what}");
            }
            assert_eq!(store.lock().unwrap().list().len(), 1, "{what}");
            drop(listener);
        }
    }

    /// A control directory, 0700 as the app's.
    fn private() -> tempfile::TempDir {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        dir
    }

    /// As if the pane's own master had been there for [`SETTLE`].
    fn settle(c: &mut Core) {
        let (_, seen) = c.settling.as_mut().expect("its master was seen");
        *seen = seen.checked_sub(SETTLE).expect("an uptime of some seconds");
    }

    /// A daemon master of this user that is there as soon as `pid` isn't 0.
    struct Daemon {
        pid: std::sync::atomic::AtomicU32,
        alive: AtomicBool,
    }

    impl Daemon {
        fn new() -> Daemon {
            Daemon {
                pid: std::sync::atomic::AtomicU32::new(0),
                alive: AtomicBool::new(true),
            }
        }
        fn comes(&self, pid: u32) {
            self.pid.store(pid, Ordering::SeqCst);
        }
    }

    impl Probe for Daemon {
        fn resolve(&self) -> Result<Resolved, String> {
            Ok(resolved(true))
        }
        fn master(&self) -> Option<u32> {
            Some(self.pid.load(Ordering::SeqCst)).filter(|m| *m != 0)
        }
        fn process(&self, _: u32) -> Option<Process> {
            Some(Process {
                owner: rustix::process::geteuid().as_raw(),
                age: Duration::ZERO,
            })
        }
        fn alive(&self, _: u32) -> bool {
            self.alive.load(Ordering::SeqCst)
        }
    }

    /// The core of a pane at `place` whose ssh doesn't say where the socket is (an older one), so [`Daemon`] is asked.
    fn at(place: &Place, store: &Arc<Store>, turn: bool) -> (Core, mpsc::Receiver<Request>) {
        let sign_in = SignIn {
            remember: vec![slot()],
            ..SignIn::default()
        };
        let (mut c, rx) = core(sign_in, Some(store.clone()), resolved(true));
        c.at.place = Some(place.clone());
        c.at.persists = true;
        if turn {
            let Turn::Sole(sole) = place.turn() else {
                panic!("nobody else is here");
            };
            c.at.sole = Some(sole);
        }
        (c, rx)
    }

    fn here(dir: &tempfile::TempDir) -> Place {
        Place::new(dir.path(), dir.path().display().to_string())
    }

    /// Another ssh's master may come up between a wrong password and the server's next question. It looks like the pane's
    /// own in every way, so the pane waits a little, and the question ends it.
    #[test]
    fn a_master_that_came_after_a_wrong_password_is_no_proof() {
        for stored_one in [false, true] {
            let dir = private();
            let (store, id) = store(&["db1.lab"]);
            let (mut c, mut rx) = at(&here(&dir), &store, true);
            if stored_one {
                c.plan.target = Some(plan(&id));
            }
            let probe = Daemon::new();
            let mut pane = Pane::new(vec![typed_remember("wrong"), typed_remember("right")]);
            c.before_answer(&probe);
            c.on_prompt(PROMPT, true, &mut pane.ask()).unwrap();
            c.sending(&probe);
            probe.comes(200);
            check(&mut c, &probe, 100);
            assert!(c.pending(), "not yet");
            assert!(c.check_every() <= SETTLE);
            c.before_answer(&probe);
            c.on_prompt(PROMPT, true, &mut pane.ask()).unwrap();
            c.sending(&probe);
            check(&mut c, &probe, 100);
            assert!(c.settling.is_none(), "now it is known as another's");
            assert_eq!(store.lock().unwrap().list().len(), 1);
            if let Some(t) = Instant::now().checked_sub(OUTCOME_BESIDE * 2) {
                c.answered_at = Some(t);
                check(&mut c, &probe, 100);
                let notes = drain(&mut rx);
                assert!(
                    notes.iter().any(|n| n.contains("couldn't find out")),
                    "{notes:?}"
                );
            }
            assert!(store.lock().unwrap().list().len() == 1);
        }
    }

    /// ssh ends within that time: a typed password isn't stored, with a word; a stored one isn't suspect for it.
    #[test]
    fn a_connection_that_ends_at_once_proves_nothing_either_way() {
        let dir = private();
        let (store, id) = store(&["other.lab"]);
        let (mut c, mut rx) = at(&here(&dir), &store, true);
        let probe = Daemon::new();
        let mut pane = Pane::new(vec![typed_remember("pw")]);
        c.before_answer(&probe);
        c.on_prompt(PROMPT, true, &mut pane.ask()).unwrap();
        c.sending(&probe);
        probe.comes(200);
        check(&mut c, &probe, 100);
        c.released = Some((id.clone(), "db1-ops".into()));
        probe.alive.store(false, Ordering::SeqCst);
        settle(&mut c);
        check(&mut c, &probe, 100);
        let notes = drain(&mut rx);
        assert!(
            notes
                .iter()
                .any(|n| n.contains("ended right after the sign-in")),
            "{notes:?}"
        );
        assert_eq!(store.lock().unwrap().list().len(), 1);
        assert!(!c.pending() && !incomplete().contains(&id));
    }

    /// Two panes that found a master which is gone by now: the one that gets the turn late can't know that it is alone.
    #[test]
    fn a_turn_taken_late_proves_nothing_and_the_card_says_so() {
        let dir = private();
        let place = here(&dir);
        let (store, _) = store(&["other.lab"]);
        let (mut first, _rx) = at(&place, &store, false);
        let (mut second, _rx2) = at(&place, &store, false);
        let probe = Daemon::new();
        for c in [&mut first, &mut second] {
            c.before_answer(&probe);
            let mut offer = None;
            c.on_prompt(PROMPT, true, &mut |card: Card| {
                offer = Some(card.remember.clone());
                typed_remember("wrong")
            })
            .unwrap();
            c.sending(&probe);
            assert!(
                matches!(&offer, Some(RememberOffer::Unavailable(why)) if why.contains("another connection was there")),
                "{offer:?}"
            );
        }
        assert!(first.at.sole.is_some() && second.at.sole.is_none());
        assert!(matches!(place.turn(), Turn::Busy), "later ones keep away");
        // The second one's sign-in worked: its master looks like the first one's.
        probe.comes(200);
        assert!(!first.is_own(200, 100, &probe));
        check(&mut first, &probe, 100);
        assert!(first.settling.is_none() && !first.confirmed);
        assert_eq!(store.lock().unwrap().list().len(), 1);
        // The pane's own `ssh` is no matter of doubt.
        assert!(first.is_own(100, 100, &probe));
    }

    /// What can't be decided is said on the card, not two minutes after it.
    #[test]
    fn no_box_where_nobody_will_know() {
        let dir = private();
        for doubt in [Doubt::NoLocks, Doubt::Busy, Doubt::Waited, Doubt::Late] {
            for persists in [true, false] {
                for refused in [false, true] {
                    let (store, id) = store(&["db1.lab"]);
                    let (mut c, _rx) = at(&here(&dir), &store, true);
                    c.at.doubt = Some(doubt);
                    c.at.persists = persists;
                    if refused {
                        c.plan.target = Some(plan(&id));
                        (c.refused, c.server_refused) = (true, true);
                    }
                    let hop = c.hop().unwrap();
                    let said = matches!(c.remember_offer(&hop), RememberOffer::Unavailable(why) if why == doubt.text());
                    assert_eq!(said, persists, "{doubt:?} {refused}");
                }
            }
        }
    }

    /// The turn doesn't outlast the sign-in, though the socket never comes or nobody knows where it is.
    #[test]
    fn the_turn_ends_with_the_watch() {
        for path in [None, Some("/nonexistent/myxterm/cm")] {
            let dir = private();
            let place = here(&dir);
            let (store, _) = store(&["other.lab"]);
            let (mut c, _rx) = at(&place, &store, true);
            c.resolved.as_mut().unwrap().control_path = path.map(PathBuf::from);
            let probe = Daemon::new();
            check(&mut c, &probe, 100);
            assert!(c.at.sole.is_some(), "{path:?}: ssh has just started");
            let wake = c.wake_in().expect("a look later");
            assert!(wake <= WATCH_WINDOW && (path.is_some() || wake > WATCH_WINDOW / 2));
            let Some(long_ago) = Instant::now().checked_sub(WATCH_WINDOW) else {
                return;
            };
            c.watch_from = long_ago;
            // A password that waits for its outcome keeps the turn.
            c.held = Some(Keep::New(Held::new(
                VaultSecret::from("pw".to_string()),
                None,
                "db1.lab",
                "x",
                false,
            )));
            check(&mut c, &probe, 100);
            assert!(c.at.sole.is_some());
            c.held = None;
            assert!(c.wake_in().is_some());
            check(&mut c, &probe, 100);
            assert!(c.at.sole.is_none(), "{path:?}");
            assert_eq!(c.wake_in(), None, "{path:?}: nothing wakes it any more");
            assert!(matches!(place.turn(), Turn::Sole(_)));
            // Asked after all: the pane doesn't know who came meanwhile.
            c.before_answer(&probe);
            assert_eq!(c.at.doubt, Some(Doubt::Waited));
        }
    }

    /// An older `ssh -G` doesn't say where the socket is: the first tab's password is stored all the same, and the next
    /// tabs count on its master.
    #[test]
    fn a_socket_nobody_knows_the_place_of() {
        let r = parse_resolved(
            "user ops\nhostname db1.lab\ncontrolpath /run/cm/%C\n",
            |_, _, _| 1,
        );
        assert_eq!(r.unwrap().control_path, None);
        let dir = private();
        let place = here(&dir);
        let (store, _) = store(&["other.lab"]);
        let (mut c, _rx) = at(&place, &store, true);
        let probe = Daemon::new();
        let mut pane = Pane::new(vec![typed_remember("pw")]);
        c.before_answer(&probe);
        c.on_prompt(PROMPT, true, &mut pane.ask()).unwrap();
        c.sending(&probe);
        probe.comes(200);
        check(&mut c, &probe, 100);
        settle(&mut c);
        check(&mut c, &probe, 100);
        assert_eq!(store.lock().unwrap().list().len(), 2);
        assert!(matches!(place.turn(), Turn::Shared));
    }

    /// A jump host asks for its own password between two questions of the target: only the last answer counts.
    #[test]
    fn a_jump_hosts_question_between_two_of_the_targets() {
        let (store, _) = store(&["other.lab"]);
        let sign_in = SignIn {
            remember: vec![slot()],
            ..SignIn::default()
        };
        let (mut c, mut rx) = core(sign_in, Some(store.clone()), resolved(true));
        let mut pane = Pane::new(vec![typed_remember("wrong"), typed_remember("right")]);
        c.on_prompt(PROMPT, true, &mut pane.ask()).unwrap();
        // Its ssh is a child of the pane's, so the request isn't trusted; it goes to the terminal.
        let jump = c.on_prompt("ops@jump.lab's password: ", false, &mut pane.ask());
        assert!(jump.is_none() && !c.pending());
        assert!(drain(&mut rx)[0].contains("Password not saved"));
        c.on_prompt(PROMPT, true, &mut pane.ask()).unwrap();
        c.signed_in();
        let list = store.lock().unwrap();
        assert_eq!(list.list().len(), 2);
        let new = list.list().iter().find(|c| c.label != "db1-ops").unwrap();
        let to = Destination {
            user: Some("ops"),
            host: "db1.lab",
            encrypted: true,
            prod: false,
            exact_scope: false,
            confirmed: true,
            in_band: false,
        };
        let right = list.release_to(&new.id, &to).unwrap();
        assert_eq!(right.secret.expose(), b"right");
    }

    /// The connection is up, but where silent methods come after the password, a key may have followed a wrong one.
    #[test]
    fn a_password_that_a_key_may_have_followed_is_not_stored() {
        for silent_after in [false, true] {
            for typed_in in [1, 3] {
                let (store, _) = store(&["other.lab"]);
                let sign_in = SignIn {
                    remember: vec![slot()],
                    ..SignIn::default()
                };
                let r = Resolved {
                    silent_after,
                    ..resolved(true)
                };
                let (mut c, mut rx) = core(sign_in, Some(store.clone()), r);
                let mut pane = Pane::new((0..typed_in).map(|_| typed_remember("pw")).collect());
                for _ in 0..typed_in {
                    c.on_prompt(PROMPT, true, &mut pane.ask()).unwrap();
                }
                c.signed_in();
                let what = format!("{silent_after} {typed_in}");
                assert_eq!(
                    store.lock().unwrap().list().len() == 2,
                    !silent_after,
                    "{what}"
                );
                let notes = drain(&mut rx);
                let said = notes
                    .iter()
                    .any(|n| n.contains("Password not saved: ssh may have signed in another way"));
                assert_eq!(said, silent_after, "{what}: {notes:?}");
            }
        }
    }

    /// Any question after the answer: the password before it is not stored, and the pane says so.
    #[test]
    fn a_question_after_the_password_ends_the_wait_with_a_word() {
        for case in 0..3 {
            let (store, _) = store(&["other.lab"]);
            let sign_in = SignIn {
                remember: vec![slot()],
                ..SignIn::default()
            };
            let (mut c, mut rx) = core(sign_in, Some(store.clone()), resolved(true));
            let mut pane = Pane::new(vec![typed_remember("wrong")]);
            c.on_prompt(PROMPT, true, &mut pane.ask()).unwrap();
            let next = match case {
                0 => {
                    c.unclassified();
                    None
                }
                // The parent couldn't be read.
                1 => c.on_prompt(PROMPT, false, &mut pane.ask()),
                _ => c.on_prompt(
                    "Are you sure you want to continue connecting (yes/no)? ",
                    true,
                    &mut pane.ask(),
                ),
            };
            assert!(next.is_none());
            c.signed_in();
            assert_eq!(store.lock().unwrap().list().len(), 1, "{case}");
            assert!(drain(&mut rx)[0].contains("Password not saved"), "{case}");
        }
    }

    #[test]
    fn methods_after_the_password_are_read_from_the_config() {
        let after = |more: &str| {
            let r = parse_resolved(&format!("user a\nhostname h\n{more}"), |_, _, _| 0).unwrap();
            r.silent_after
        };
        let after_password =
            |methods: &str| after(&format!("preferredauthentications password,{methods}\n"));
        assert!(!after(""), "OpenSSH's own order ends with the password");
        assert!(!after("preferredauthentications publickey,password\n"));
        assert!(!after("preferredauthentications publickey\n"));
        for (method, off) in [
            ("publickey", "pubkeyauthentication false"),
            ("hostbased", "hostbasedauthentication no"),
            ("gssapi-with-mic", "gssapiauthentication no"),
            ("keyboard-interactive", "kbdinteractiveauthentication no"),
        ] {
            assert!(after_password(method), "{method}");
            assert!(!after_password(&format!("{method}\n{off}")), "{method}");
        }
        assert!(after_password("publickey\npubkeyauthentication unbound"));
        // An older ssh shows a keyboard-interactive question as the server words it: like the password's, if it likes.
        let any = |methods: &str| after(&format!("preferredauthentications {methods}\n"));
        assert!(any("keyboard-interactive,publickey"));
        assert!(any("keyboard-interactive,publickey,password"));
        assert!(!any("keyboard-interactive,password"));
        assert!(!any("publickey,keyboard-interactive,password"));
        assert!(!any(
            "keyboard-interactive,publickey,password\nkbdinteractiveauthentication no"
        ));
    }

    #[test]
    fn master_pid_is_read_from_ssh_o_check() {
        assert_eq!(master_pid("Master running (pid=4242)\r\n"), Some(4242));
        assert_eq!(master_pid("Control socket connect(x): No such file"), None);
    }
}
