//! Opens SSH tabs on the built-in engine (SSH-013): target → [`myxterm_sshterm::Target`], the saved session's
//! credential and its jump hosts' own credentials → [`SignIn`], one [`UiBroker`] per connection, and the app's vault
//! adapter (release, rejected marks, "Remember this password").

use crate::connect::{self, SshTarget};
use crate::terminal_view::{Identity, TerminalView};
use gpui::{App, Entity};
use myxterm_l10n::tr;
use myxterm_sessions::{Entry, Kind};
use myxterm_sshterm::{
    CredentialPlan, EngineLink, JumpCredential, Managers, NoteLevel, RememberSlot, SignIn,
    UiBroker, Vault,
};
use std::collections::HashSet;
use std::sync::{Arc, Mutex};

/// Credentials a server rejected in this app run (DES-005 B3: "marked rejected in memory"). The vault's own mark
/// lives on one `CredentialStore` value; the app opens the store per use, so the marks are kept here and applied to
/// every store opened for a release. One wrong stored password is therefore never sent again by any session sharing
/// it, by a reconnect or by a new tab, until it is rotated.
fn rejected() -> &'static Mutex<HashSet<String>> {
    static R: std::sync::OnceLock<Mutex<HashSet<String>>> = std::sync::OnceLock::new();
    R.get_or_init(Mutex::default)
}

/// A server refused the secret of `id`: it is not released again in this app run until it is rotated (no
/// automatic retry with a rejected secret).
pub fn mark_rejected(id: &str) {
    Vault::mark_rejected(&AppVault, id);
}

/// Whether a server rejected the secret of `id` in this app run (shown on the Credentials page).
pub fn is_rejected(id: &str) -> bool {
    rejected()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .contains(id)
}

/// The user rotated or replaced the secret of `id`: it may be released again (also to keyboard-interactive).
pub fn clear_rejected(id: &str) {
    rejected()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .remove(id);
    myxterm_sshterm::broker::clear_kbd_declined(id);
    #[cfg(unix)]
    myxterm_sshterm::system::clear_incomplete(id);
}

/// Releases a stored credential for an explicit destination (Telnet / serial: unencrypted), with the rejected marks.
/// Blocks on the OS store: call it off the UI thread.
///
/// `still`: whether the session it is for still leads there ([`crate::place::still`]), asked once the store has answered.
pub fn release_to(
    id: &str,
    still: &myxterm_sshterm::broker::Still,
    to: &myxterm_vault::Destination<'_>,
) -> Result<myxterm_vault::Release, String> {
    release_if(id, still, to).map_err(|e| match e {
        Some(e) => e.to_string(),
        None => tr!("the session changed meanwhile").to_owned(),
    })
}

/// [`release_to`] with the vault's own reason; `None`: the session changed meanwhile.
pub(crate) fn release_if(
    id: &str,
    still: &myxterm_sshterm::broker::Still,
    to: &myxterm_vault::Destination<'_>,
) -> Result<myxterm_vault::Release, Option<myxterm_vault::Error>> {
    let released = opened_store().and_then(|store| store.release_to(id, to));
    if !still.holds() {
        return Err(None);
    }
    released.map_err(Some)
}

/// A server accepted the credential's secret: an imported one is like any other from now on (VAULT-103). Blocks on two
/// files; call it off the UI thread and off the runtime's workers. A lost write only means one more question.
pub(crate) fn credential_accepted(id: &str) {
    // Without the lock first: nearly always there is nothing to write.
    let waits =
        |s: &crate::credentials_view::Store| s.get(id).is_some_and(|c| c.imported.is_some());
    if !crate::credentials_view::open_store().is_ok_and(|s| waits(&s)) {
        return;
    }
    let _one_at_a_time = crate::vault_io::write_lock();
    if let Ok(mut store) = crate::credentials_view::open_store() {
        let _ = store.accepted(id);
    }
}

pub(crate) fn opened_store() -> Result<crate::credentials_view::Store, myxterm_vault::Error> {
    let mut store =
        crate::credentials_view::open_store().map_err(myxterm_vault::Error::Unavailable)?;
    let marks: Vec<String> = rejected()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .iter()
        .cloned()
        .collect();
    for m in marks {
        store.mark_rejected(&m);
    }
    Ok(store)
}

/// The app's vault: the credential index next to the sessions file, backed by the OS keychain.
struct AppVault;

impl Vault for AppVault {
    fn release_to(
        &self,
        id: &str,
        to: &myxterm_vault::Destination<'_>,
    ) -> Result<myxterm_vault::Release, myxterm_vault::Error> {
        let store = opened_store()?;
        myxterm_sshterm::broker::release_stored_to(&store, id, to)
    }

    fn mark_rejected(&self, id: &str) {
        rejected()
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(id.to_string());
    }

    fn accepted(&self, id: &str) {
        credential_accepted(id);
    }

    fn remember(
        &self,
        held: myxterm_vault::remember::Held,
    ) -> Result<(String, String), myxterm_vault::Error> {
        // Runs on the blocking pool (never the UI thread). Writes are serialized with the Credentials window's: each
        // one loads the index, adds one row and saves it.
        let _one_at_a_time = crate::vault_io::write_lock();
        let mut store =
            crate::credentials_view::open_store().map_err(myxterm_vault::Error::Unavailable)?;
        let (id, label) = held.store(&mut store)?;
        if let Ok(c) = store.details(&id) {
            crate::vault_io::remember_details(&c);
        }
        Ok((id, label))
    }

    fn update(
        &self,
        held: myxterm_vault::remember::HeldUpdate,
    ) -> Result<(String, String), myxterm_vault::Error> {
        // On the blocking pool, serialized with every other credential write. Same credential id: every session
        // using it sends the new password from now on; its rejected mark (process-wide) goes with the old secret.
        let _one_at_a_time = crate::vault_io::write_lock();
        let mut store =
            crate::credentials_view::open_store().map_err(myxterm_vault::Error::Unavailable)?;
        let (id, label) = held.store(&mut store)?;
        clear_rejected(&id);
        Ok((id, label))
    }

    fn release_code(
        &self,
        id: &str,
        to: &myxterm_vault::otp::OtpDestination<'_>,
        now: u64,
        pressed: myxterm_vault::otp::Pressed,
    ) -> Result<myxterm_vault::Secret, myxterm_vault::otp::NoCode> {
        use myxterm_vault::otp::NoCode;
        let refused = |why: String| NoCode::Store(myxterm_vault::Error::Unavailable(why));
        if !crate::one_time_codes::allowed() {
            return Err(refused(crate::one_time_codes::off_text().into()));
        }
        crate::one_time_codes::open_store()
            .map_err(refused)?
            .release_code(id, to, now, pressed)
    }

    fn prepare_external(
        &self,
        id: &str,
        to: &myxterm_vault::Destination<'_>,
        again: bool,
    ) -> Result<myxterm_vault::PendingRelease, myxterm_vault::Error> {
        myxterm_sshterm::broker::prepare_external_in(&opened_store()?, id, to, again)
    }

    fn fetches(&self) -> Option<Arc<myxterm_vault::FetchQueue>> {
        Some(crate::credentials_view::fetches())
    }

    fn finish_external(
        &self,
        pending: myxterm_vault::PendingRelease,
        secret: myxterm_vault::Secret,
    ) -> Result<myxterm_vault::Release, myxterm_vault::Error> {
        // A store opened now, with the marks of now: the fetch may have taken a minute.
        opened_store()?.finish_release(pending, secret)
    }

    fn lift_rejected(&self, id: &str) {
        clear_rejected(id);
    }

    fn store_name(&self) -> String {
        crate::credentials_view::store_name().to_string()
    }
}

/// Whether this build and system can run a password manager's program at all.
fn managers_here(wanted: Managers) -> Managers {
    match managers_work() {
        true => wanted,
        false => Managers::Never,
    }
}

pub(crate) fn managers_work() -> bool {
    myxterm_vault::external::SUPPORTED && !crate::edition::STORE
}

/// The app's vault for FTP sign-in: the same store and the same process-wide rejected marks.
impl myxterm_files::ftp_signin::FtpVault for AppVault {
    fn asks_first(
        &self,
        id: &str,
    ) -> Result<Option<myxterm_files::ftp_signin::AskFirst>, myxterm_vault::Error> {
        let store =
            crate::credentials_view::open_store().map_err(myxterm_vault::Error::Unavailable)?;
        Ok(store
            .get(id)
            .and_then(myxterm_files::ftp_signin::AskFirst::of))
    }

    /// From what was read off the UI thread before connecting ([`crate::vault_io::read_details_blocking`]).
    fn login_name(&self, id: &str) -> myxterm_files::ftp_signin::LoginName {
        use myxterm_files::ftp_signin::LoginName;
        crate::vault_io::cached(id).map_or(LoginName::Unread, |c| LoginName::of(&c))
    }

    fn accepted(&self, id: &str) {
        credential_accepted(id);
    }

    fn release_to(
        &self,
        id: &str,
        to: &myxterm_vault::Destination<'_>,
    ) -> Result<myxterm_vault::Release, myxterm_vault::Error> {
        opened_store()?.release_to(id, to)
    }

    fn mark_rejected(&self, id: &str) {
        mark_rejected(id);
    }

    fn remember(
        &self,
        held: myxterm_vault::remember::Held,
    ) -> Result<(String, String), myxterm_vault::Error> {
        Vault::remember(self, held)
    }
}

pub(crate) fn login_vault() -> Arc<dyn myxterm_files::ftp_signin::FtpVault> {
    Arc::new(AppVault)
}

/// The saved session's credential for an RDP tab: (id, label, its user name). No secret is read here. Credentials
/// whose secret lives in a password manager are not offered (not fetched at sign-in yet, VAULT_102_R1).
pub fn credential_label(entry: &Entry) -> Option<(String, String, Option<String>)> {
    let plan = plan_for(entry)?;
    if plan.external.is_some() {
        return None;
    }
    Some((plan.id, plan.label, plan.username))
}

/// Whether a credential's host list actually restricts where it may go: a list of only wildcards (`*`, `**`) is the
/// same as "any host" (SSH_PROXIES_R2 N1).
pub(crate) fn restricts_hosts(hosts: &[String]) -> bool {
    hosts.iter().any(|h| {
        let h = h.trim();
        !h.is_empty() && !h.chars().all(|c| c == '*')
    })
}

/// A proxy's stored credential, read before connecting (no secret): its plan and whether its host scope is set. The
/// keychain record's details come from [`crate::vault_io::cached`] (read off the UI thread before connecting).
fn proxy_credential(
    id: &str,
    still: myxterm_sshterm::broker::Still,
) -> Option<myxterm_sshterm::ProxyCredential> {
    let store = crate::credentials_view::open_store().ok()?;
    let row = store.get(id)?.clone();
    let details = crate::vault_io::cached(id)?;
    Some(myxterm_sshterm::ProxyCredential {
        scoped: restricts_hosts(&details.hosts),
        password: row.kind == myxterm_vault::Kind::Password,
        plan: CredentialPlan {
            require_presence: row.asks_first(),
            unproven: row.imported.is_some(),
            id: row.id,
            label: row.label,
            username: details.username.clone(),
            external: row.provider.or_else(|| details.source.map(|s| s.kind())),
            still,
        },
    })
}

/// The saved session's credential, read before connecting: index row plus the user name and source kind from the
/// keychain record. No secret is read here, and the keychain isn't touched: the record's details come from
/// [`crate::vault_io::cached`], read off the UI thread before the connection was opened (BUG-019). Not cached yet
/// (the read failed): the plan has no user name, and the vault re-reads the record at release anyway.
///
/// The login is the session's own or its folder's ([`crate::place::signs`]).
fn plan_for(entry: &Entry) -> Option<CredentialPlan> {
    plan_on(entry, entry.ssh.engine())
}

/// [`plan_for`] for a connection on `engine`.
fn plan_on(entry: &Entry, engine: myxterm_sessions::Engine) -> Option<CredentialPlan> {
    // GHSA-46cm-f6wh-mw2h: the session may be edited while the sign-in is under way. Issue #465: one that asks on every
    // connect has no login here, the saved credential stays unused.
    let id = crate::place::signs_on(entry, engine).credential?;
    plan_with(entry, engine, &id)
}

/// [`plan_for`] for a jump host's own session: only the login it names itself, never a folder's (SESS-002).
fn plan_for_hop(entry: &Entry) -> Option<CredentialPlan> {
    let id = myxterm_sessions::Resolved::own(entry).credential?;
    plan_with(entry, entry.ssh.engine(), &id)
}

/// The login [`plan_for`] would send for `entry`.
#[cfg(test)]
pub(crate) fn planned_login(entry: &Entry) -> Option<String> {
    plan_for(entry).map(|p| p.id)
}

/// The whole plan for a connection on the built-in engine.
#[cfg(all(test, unix, not(feature = "mac-app-store")))]
pub(crate) fn planned(entry: &Entry) -> Option<CredentialPlan> {
    plan_on(entry, myxterm_sessions::Engine::Builtin)
}

/// The same for a jump host's session.
#[cfg(test)]
pub(crate) fn planned_login_as_hop(entry: &Entry) -> Option<String> {
    plan_for_hop(entry).map(|p| p.id)
}

fn plan_with(entry: &Entry, engine: myxterm_sessions::Engine, id: &str) -> Option<CredentialPlan> {
    let store = crate::credentials_view::open_store().ok()?;
    // A key's passphrase is no login: the vault refuses to send it, so nothing is offered either.
    let row = store
        .get(id)
        .filter(|r| r.kind == myxterm_vault::Kind::Password)?
        .clone();
    let details = crate::vault_io::cached(id);
    Some(CredentialPlan {
        require_presence: row.asks_first(),
        unproven: row.imported.is_some(),
        id: row.id,
        label: row.label,
        username: details.as_ref().and_then(|d| d.username.clone()),
        external: row
            .provider
            .or_else(|| details.and_then(|d| d.source).map(|s| s.kind())),
        still: crate::place::still_on(entry, engine, id),
    })
}

/// Whether a password typed for `entry` may be remembered in it.
fn remembers(entry: &Entry) -> bool {
    !entry.id.is_empty() && !entry.ssh.ask_sign_in
}

/// `entry` for a sign-in that must not use what is saved in it (its tab goes to another host than the session does
/// now): no credential, nothing remembered. Its PROD marking still counts.
pub(crate) fn without_saved_sign_in(entry: &Entry) -> Entry {
    let mut e = entry.clone();
    e.credential = None;
    e.id.clear();
    e
}

/// The saved SSH sessions with the address of jump hop `i` of `t`: same host (ASCII case-insensitive), port and login
/// name. A session's user is its own, else its credential's, else the local login name (as the engine would use).
fn sessions_at_hop<'a>(
    t: &myxterm_sshterm::Target,
    i: usize,
    sessions: &'a [Entry],
    local: Option<&str>,
) -> Vec<(&'a Entry, Option<CredentialPlan>)> {
    let hop = &t.jumps[i];
    sessions
        .iter()
        .filter(|e| e.kind == Kind::Ssh && !e.id.is_empty())
        .filter(|e| e.host.trim().eq_ignore_ascii_case(&hop.host))
        // Without a port 22 is meant, also for a session with the system's ssh, whose ~/.ssh/config may name another: this
        // engine doesn't read that file, and the hop's host key is checked before anything is sent.
        .filter(|e| e.port.unwrap_or(22) == hop.port)
        .filter_map(|e| {
            let plan = plan_for_hop(e);
            let user = e
                .user
                .clone()
                .or_else(|| plan.as_ref().and_then(|p| p.username.clone()))
                .or_else(|| local.map(str::to_string));
            (user.as_deref() == Some(hop.user.as_str())).then_some((e, plan))
        })
        .collect()
}

/// The saved SSH session that *is* jump hop `i` of `t`: its address, reached the same way. Two or more matching
/// sessions are ambiguous: none is used (nothing is released, nothing remembered for that hop).
fn jump_session<'a>(
    t: &myxterm_sshterm::Target,
    i: usize,
    sessions: &'a [Entry],
    local: Option<&str>,
) -> Option<(&'a Entry, Option<CredentialPlan>)> {
    let mut found = sessions_at_hop(t, i, sessions, local)
        .into_iter()
        .filter(|(e, _)| same_route(e, t, i, local));
    let first = found.next()?;
    found.next().is_none().then_some(first)
}

/// Whether saved session `e` is reached the way `t` reaches its jump hop `i`: through the same hops and the same proxy.
/// The same private address behind another gateway is another machine (GHSA-46cm-f6wh-mw2h). Only the way is read, so a
/// session that couldn't connect for another reason (agent forwarding, a bad timeout) keeps its login here.
fn same_route(e: &Entry, t: &myxterm_sshterm::Target, i: usize, local: Option<&str>) -> bool {
    use crate::place::Via;
    let before = &t.jumps[..i];
    let own: Vec<&str> = e
        .jump
        .as_deref()
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|h| !h.is_empty())
        .collect();
    Via::of(&e.ssh) == Via::of_engine(t.proxy.as_ref())
        && own.len() == before.len()
        && own.iter().zip(before).all(|(own, hop)| {
            connect::parse_destination(own).is_ok_and(|(user, host, port)| {
                host.eq_ignore_ascii_case(&hop.host)
                    && port.unwrap_or(22) == hop.port
                    && user.as_deref().or(local) == Some(hop.user.as_str())
            })
        })
}

/// What to say in the pane about jump hosts whose saved login isn't used because their saved session is reached another
/// way: else the question for its password has no visible reason.
fn other_route_notes(t: &myxterm_sshterm::Target, sessions: &[Entry]) -> Vec<String> {
    let local = connect::local_user();
    (0..t.jumps.len())
        .filter_map(|i| {
            let at = sessions_at_hop(t, i, sessions, local.as_deref());
            let e = unused_login(t, i, &at, local.as_deref())?;
            Some(tr!(
                "The saved sign-in of \u{201c}{name}\u{201d} isn't used for the jump host {host}: that session reaches this address another way, so it may be another machine.",
                name = e.name,
                host = t.jumps[i].host
            ))
        })
        .collect()
}

/// The session among `at` (the ones with the address of hop `i`) whose login is left out, when none is that hop.
fn unused_login<'a>(
    t: &myxterm_sshterm::Target,
    i: usize,
    at: &[(&'a Entry, Option<CredentialPlan>)],
    local: Option<&str>,
) -> Option<&'a Entry> {
    if at.iter().any(|(e, _)| same_route(e, t, i, local)) {
        return None;
    }
    at.iter().find(|(_, plan)| plan.is_some()).map(|(e, _)| *e)
}

/// The key file each jump host's own saved session names is offered to that host, as when it is opened by itself
/// (issue #460), or that of the only session with this address: a key is no secret that a server could keep, so the route
/// doesn't have to be the same as for a password. The target's key never goes to a jump host.
fn add_jump_keys(t: &mut myxterm_sshterm::Target, sessions: &[Entry]) {
    let local = connect::local_user();
    let own: Vec<Option<connect::SshTarget>> = (0..t.jumps.len())
        .map(|i| {
            let only = || {
                let mut at = sessions_at_hop(t, i, sessions, local.as_deref());
                at.pop().filter(|_| at.is_empty())
            };
            jump_session(t, i, sessions, local.as_deref())
                .or_else(only)
                .and_then(|(e, _)| connect::from_entry(e).ok())
        })
        .collect();
    for (hop, own) in t.jumps.iter_mut().zip(own) {
        let Some(own) = own else { continue };
        if let Some(key) = &own.identity_file {
            hop.identity_files.push(connect::expand_home(key));
        }
        if let Some(cert) = &own.options.certificate_file {
            hop.certificate_files.push(connect::expand_home(cert));
        }
        crate::grants::used(&hop.identity_files);
        crate::grants::used(&hop.certificate_files);
    }
}

/// What a connection's sign-in may use: the session's credential for the target, each jump host's own credential
/// (from its own saved session, never the target's), the hops whose password may be remembered, and PROD.
pub(crate) fn sign_in(
    t: &myxterm_sshterm::Target,
    entry: Option<&Entry>,
    plan: Option<CredentialPlan>,
    sessions: &[Entry],
    prod: bool,
) -> SignIn {
    let local = connect::local_user();
    let mut s = SignIn {
        target: plan,
        prod,
        asks: entry.is_some_and(|e| !e.id.is_empty() && e.ssh.ask_sign_in),
        ..SignIn::default()
    };
    // Stored one-time codes of the hops that are saved sessions (OTP-001). A session that asks for its credentials
    // on every connect uses nothing stored.
    let codes = crate::one_time_codes::rows();
    let code_for = |h: &myxterm_sshterm::Hop| {
        (codes.iter())
            .find(|r| r.is_for(&h.user, &h.host, h.port))
            .cloned()
    };
    if let Some(e) = entry.filter(|e| remembers(e)) {
        s.remember.push(RememberSlot {
            hop: t.jumps.len(),
            host: t.hop.host.clone(),
            port: t.hop.port,
            user: t.hop.user.clone(),
            session: e.id.clone(),
            made_for: crate::place::of(e),
            target: true,
        });
        s.codes.extend(code_for(&t.hop));
        // Issue #539. Not while the folder's login waits for its own answer: one question at a time.
        if s.target.is_none()
            && e.ssh.engine() == myxterm_sessions::Engine::Builtin
            && crate::place::offered(e).is_none()
        {
            s.offered = crate::same_login::find(e, Some(&t.hop.user)).map(|l| l.for_ssh(e));
        }
    }
    for (i, hop) in t.jumps.iter().enumerate() {
        let Some((e, plan)) = jump_session(t, i, sessions, local.as_deref()) else {
            continue;
        };
        if entry.is_some_and(|t| t.id == e.id) {
            continue;
        }
        if remembers(e) {
            s.remember.push(RememberSlot {
                hop: i,
                host: hop.host.clone(),
                port: hop.port,
                user: hop.user.clone(),
                session: e.id.clone(),
                made_for: crate::place::of(e),
                target: false,
            });
            s.codes.extend(code_for(hop));
        }
        if let Some(plan) = plan {
            s.jumps.push(JumpCredential {
                hop: i,
                host: hop.host.clone(),
                port: hop.port,
                user: hop.user.clone(),
                plan,
                prod: is_prod(Some(e)),
            });
        }
    }
    s
}

fn is_prod(entry: Option<&Entry>) -> bool {
    entry
        .and_then(|e| e.environment.as_deref())
        .is_some_and(myxterm_sessions::is_prod_env)
}

/// The system-OpenSSH engine's sign-in for one pane (VAULT-101): the askpass socket made before `ssh` starts, and
/// what its thread needs once `ssh` runs. See [`myxterm_sshterm::system`].
#[cfg(unix)]
pub struct SystemPlan {
    sign_in: myxterm_sshterm::system::SystemSignIn,
    probe: myxterm_sshterm::system::OpenSsh,
    at: myxterm_sshterm::system::At,
    plan: SignIn,
    pub prod: bool,
}

#[cfg(all(test, unix))]
impl SystemPlan {
    /// The stored login it would send for the target.
    pub(crate) fn planned(self) -> Option<CredentialPlan> {
        self.plan.target
    }
}

#[cfg(unix)]
impl SystemPlan {
    /// Starts answering for the pane's `ssh` (`pid`): the guard stops it, the requests drive the pane's cards.
    pub fn start(
        self,
        pid: u32,
    ) -> (
        myxterm_sshterm::system::SystemGuard,
        tokio::sync::mpsc::Receiver<myxterm_sshterm::Request>,
    ) {
        let vault: Arc<dyn Vault> = Arc::new(AppVault);
        (self.sign_in).start(pid, self.probe, self.plan, self.at, Some(vault))
    }
}

/// MyXterm's own executable as recorded at startup (path, device, inode).
#[cfg(unix)]
fn startup_exe() -> &'static Option<(std::path::PathBuf, u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    static EXE: std::sync::OnceLock<Option<(std::path::PathBuf, u64, u64)>> =
        std::sync::OnceLock::new();
    EXE.get_or_init(|| {
        let p = std::env::current_exe().ok()?;
        let m = std::fs::metadata(&p).ok()?;
        Some((p, m.dev(), m.ino()))
    })
}

/// Records the executable now (call early in `main`): later checks compare against it.
#[cfg(unix)]
pub fn note_startup_exe() {
    let _ = startup_exe();
}

/// The askpass helper path, only while it is still the very file this process started from. ssh is forced to use
/// it, so a path that is gone or replaced (an update swapped the binary, an AppImage or portable copy was unmounted)
/// would leave ssh unable to ask anything: then the variables aren't set and ssh asks in the terminal as before
/// (REMEMBER_PW_R2 B3).
#[cfg(unix)]
fn askpass_helper() -> Option<std::path::PathBuf> {
    use std::os::unix::fs::MetadataExt;
    let (path, dev, ino) = startup_exe().as_ref()?;
    let m = std::fs::metadata(path).ok()?;
    (m.is_file() && m.dev() == *dev && m.ino() == *ino && m.mode() & 0o111 != 0)
        .then(|| path.clone())
}

/// Prepares "saved password" and "Remember this password" for a system-OpenSSH pane: adds the askpass variables to
/// `cmd` and returns the plan, or why it can't (no private control directory, no executable path, a target ssh
/// can't share): then ssh asks in the terminal as before, and the pane says so ([`unavailable_note`]). Reads the
/// credential index only (no secret); no process is started here. `target` may get a control socket of its own
/// ([`SshTarget::sign_in_at`]), and `cmd` with it.
#[cfg(unix)]
pub fn system_sign_in(
    target: &mut SshTarget,
    entry: Option<&Entry>,
    prod: bool,
    cmd: &mut myxterm_terminal::Command,
) -> Result<SystemPlan, String> {
    let dir = connect::control_dir().ok_or(tr!(
        "MyXterm has no private folder for ssh's control socket"
    ))?;
    system_sign_in_with(&dir, askpass_helper(), target, entry, prod, cmd)
}

#[cfg(unix)]
fn system_sign_in_with(
    dir: &std::path::Path,
    helper: Option<std::path::PathBuf>,
    target: &mut SshTarget,
    entry: Option<&Entry>,
    prod: bool,
    cmd: &mut myxterm_terminal::Command,
) -> Result<SystemPlan, String> {
    let ready = helper
        .ok_or(tr!("MyXterm's own program file changed or is no longer where it started (an update or an unmounted AppImage); restart MyXterm").to_string())
        .and_then(|helper| {
            let sign_in = myxterm_sshterm::system::SystemSignIn::bind(dir)
                .map_err(|e| tr!("the sign-in helper couldn't start: {e}", e = e))?;
            Ok((helper, sign_in))
        });
    // Nobody would hold this tab's turn at the common socket, so it doesn't sign in there.
    let (helper, sign_in) = ready.inspect_err(|_| target.own_socket(cmd))?;
    cmd.env.extend(sign_in.env(&helper));
    let at = target.sign_in_at(dir, cmd);
    let remote = target.files_remote().ok_or(tr!(
        "this target's ssh options can't be shared with MyXterm's sign-in helper"
    ))?;
    let mut plan = SignIn {
        target: entry.and_then(|e| plan_on(e, myxterm_sessions::Engine::System)),
        prod,
        asks: entry.is_some_and(|e| !e.id.is_empty() && e.ssh.ask_sign_in),
        ..SignIn::default()
    };
    if let Some(e) = entry.filter(|e| remembers(e)) {
        plan.remember.push(RememberSlot {
            // One prompt, the target's: its jump hosts ask in the terminal.
            hop: 0,
            host: target.host.clone(),
            port: target.port.unwrap_or(22),
            user: target.user.clone().unwrap_or_default(),
            session: e.id.clone(),
            made_for: crate::place::of(e),
            target: true,
        });
    }
    // Issue #539, as in [`sign_in`].
    if plan.target.is_none()
        && let Some(e) = entry.filter(|e| e.ssh.engine() == myxterm_sessions::Engine::System)
        && crate::place::offered(e).is_none()
    {
        plan.offered = crate::same_login::find(e, target.user.as_deref()).map(|l| l.for_ssh(e));
    }
    Ok(SystemPlan {
        sign_in,
        probe: myxterm_sshterm::system::OpenSsh {
            program: crate::platform::ssh_program(),
            options: remote.options,
            destination: remote.destination,
        },
        at,
        plan,
        prod,
    })
}

/// The pane note when a system-OpenSSH tab of a saved session can't use stored passwords or "Remember this password"
/// (BUG-020): said once, in the pane, instead of a Remember box that would do nothing. `None` for a quick connection
/// (nothing to remember into) when it has no credential either.
pub fn unavailable_note(entry: Option<&Entry>, why: &str) -> Option<String> {
    let e = entry.filter(|e| remembers(e))?;
    Some(if crate::place::signs(e).credential.is_some() {
        tr!(
            "The stored password isn't sent in this tab: {why}. ssh asks for it in the terminal. The built-in SSH engine (session editor, Advanced) can use stored passwords.",
            why = why
        )
    } else {
        tr!(
            "\u{201c}Remember this password\u{201d} isn't available in this tab: {why}. ssh asks in the terminal. The built-in SSH engine (session editor, Advanced) can remember it.",
            why = why
        )
    })
}

/// Opens a built-in-engine SSH tab to `target`. `entry` is the saved session (for its credential), `sessions` the
/// saved sessions (for the jump hosts' own credentials), `prod` its environment. Connecting runs on the session's
/// own thread; this returns at once. The link is the pane's seat for its connection: the Files panel opens SFTP on
/// it once the shell is up (no second sign-in).
pub fn open(
    target: &SshTarget,
    entry: Option<&Entry>,
    sessions: &[Entry],
    prod: bool,
    managers: Managers,
    tmux: Option<&myxterm_tmux_tabs::Client>,
    cx: &mut App,
) -> Result<(Entity<TerminalView>, EngineLink), String> {
    let link = EngineLink::default();
    let (target, spec, requests) = prepare(
        target,
        entry,
        sessions,
        prod,
        (100, 30),
        link.clone(),
        Some(managers),
    )?;
    Ok((started(target, spec, requests, prod, tmux, cx)?, link))
}

/// The terminal of a connection that starts now; `tmux`: it is the one of a session shown as tabs (TERM-113).
fn started(
    target: SshTarget,
    spec: myxterm_terminal::StreamSpec,
    requests: tokio::sync::mpsc::Receiver<myxterm_sshterm::Request>,
    prod: bool,
    tmux: Option<&myxterm_tmux_tabs::Client>,
    cx: &mut App,
) -> Result<Entity<TerminalView>, String> {
    let spec = match tmux {
        Some(client) => client.gateway(spec),
        None => spec,
    };
    let view = TerminalView::open_engine(spec, Identity::Ssh(target), requests, prod, cx)
        .map_err(|e| e.to_string())?;
    if let Some(client) = tmux {
        view.update(cx, |v, cx| v.set_tmux(client.clone(), None, None, cx));
    }
    Ok(view)
}

/// A new built-in-engine connection to `target`, not yet started: the target with the credential's user name
/// filled in, the stream to run and the queue of its broker's sign-in requests. Used for a new tab and for a
/// reconnect (SSH-012), which therefore always gets a fresh broker: the sign-in runs again in the pane and a stored
/// credential is released under the usual rules. Nothing from an earlier connection is reused. `link` is the seat
/// the connection fills once the shell is up (the Files panel opens SFTP on it).
pub fn prepare(
    target: &SshTarget,
    entry: Option<&Entry>,
    sessions: &[Entry],
    prod: bool,
    size: (u16, u16),
    link: EngineLink,
    by: Option<Managers>,
) -> Result<
    (
        SshTarget,
        myxterm_terminal::StreamSpec,
        tokio::sync::mpsc::Receiver<myxterm_sshterm::Request>,
    ),
    String,
> {
    let (target, mut t, broker, requests) = sign_in_parts(target, entry, sessions, prod, by)?;
    shell_forwards(&target, &mut t, prod || is_prod(entry));
    let spec = if target.files.is_some() {
        myxterm_sshterm::stream_spec_files(&t, broker, link)
    } else {
        myxterm_sshterm::stream_spec_linked(&t, broker, size, link)
    };
    Ok((target, spec, requests))
}

/// A tab duplicated on `shared`, the live connection of the tab it copies (SESS-106): a new shell with no new
/// sign-in, falling back to the same new connection [`open`] makes when the connection can't carry it (see
/// [`myxterm_sshterm::stream_spec_shared`]). Only for an explicit Duplicate or split.
pub fn open_duplicate(
    target: &SshTarget,
    entry: Option<&Entry>,
    sessions: &[Entry],
    prod: bool,
    shared: myxterm_sshterm::SharedConnection,
    tmux: Option<&myxterm_tmux_tabs::Client>,
    cx: &mut App,
) -> Result<(Entity<TerminalView>, EngineLink), String> {
    let link = EngineLink::default();
    let size = (100, 30);
    let (target, mut t, broker, requests) =
        sign_in_parts(target, entry, sessions, prod, Some(Managers::Ask))?;
    shell_forwards(&target, &mut t, prod || is_prod(entry));
    let fallback = myxterm_sshterm::stream_spec_linked(&t, broker.clone(), size, link.clone());
    let spec =
        myxterm_sshterm::stream_spec_shared(shared, &t, broker, size, link.clone(), fallback);
    Ok((started(target, spec, requests, prod, tmux, cx)?, link))
}

/// The one place that forwards the SSH agent (SSH-017): the shell of a tab that a person opened.
fn shell_forwards(target: &SshTarget, t: &mut myxterm_sshterm::Target, prod: bool) {
    t.agent_forward = target.agent_wish(prod);
}

/// The engine target, broker and sign-in request queue for a new connection to `target` (see [`prepare`]).
/// `prod`: the tab is PROD, whatever the session says now. `by`: who is there: `None` = nobody
/// (a tunnel's automatic attempt), and the broker asks no question; else what a password manager may be asked on.
#[allow(clippy::type_complexity)]
pub(crate) fn sign_in_parts(
    target: &SshTarget,
    entry: Option<&Entry>,
    sessions: &[Entry],
    prod: bool,
    by: Option<Managers>,
) -> Result<
    (
        SshTarget,
        myxterm_sshterm::Target,
        Arc<UiBroker>,
        tokio::sync::mpsc::Receiver<myxterm_sshterm::Request>,
    ),
    String,
> {
    let unattended = by.is_none();
    let plan = entry.and_then(|e| plan_on(e, myxterm_sessions::Engine::Builtin));
    let mut target = target.clone();
    if target.user.is_none() {
        // The credential's login name, decided before connecting (VAULT_SESSION_EDITOR_R1 §3.3).
        target.user = plan.as_ref().and_then(|p| p.username.clone());
    }
    let mut t = target.builtin(connect::local_user().as_deref())?;
    if let Some(e) = entry.filter(|e| e.origin == myxterm_sessions::Origin::SshConfig) {
        // The file knows it by its `Host` name; its address is what that stands for.
        t.agent = target.agent_for(&t.hop, &e.name);
    }
    add_jump_keys(&mut t, sessions);
    if let Some((mode, own)) = crate::own_x::chosen(&target.options, prod || is_prod(entry)) {
        (t.x11, t.x11_own) = (Some(mode), Some(own));
    }
    // Issue #327 (Fable M4, M5): an automatic reconnect signs in with keys and the agent only, asks nothing and
    // releases no stored secret; the broker reads this from the target.
    t.unattended = unattended;
    // AUTO-107: the command carries a mark of this connection, so that its question can be told from others.
    target.root = crate::terminal_view::root_password::mark_for(&target, unattended);
    if let Some((how, mark)) = &target.root {
        t.command = Some(mark.command(*how));
    }
    // HOST_KEY_REPLACE_R1 M3, R2 MF1: a host whose key was replaced is no known host until a person typed a secret for
    // it, so no stored password goes to it by itself (nor, on the first connection, a remote command, X11 or a remote
    // forward).
    t.replaced = myxterm_sshterm::replaced::pending_for(&t);
    if unattended
        && target
            .options
            .proxy
            .as_ref()
            .is_some_and(|p| p.credential.is_some())
    {
        return Err(tr!("the proxy signs in with a stored password").into());
    }
    // Fable code review 5: a proxy command is a local program that may ask or act on its own; never unattended.
    if unattended && !target.options.proxy_command.is_empty() {
        return Err(tr!("it connects through a proxy command").into());
    }
    let vault: Arc<dyn Vault> = Arc::new(AppVault);
    let mut plan = sign_in(&t, entry, plan, sessions, is_prod(entry));
    plan.managers = managers_here(match by.unwrap_or_default() {
        // PROD asks each time, also where only the tab is PROD.
        Managers::OnConnect if prod => Managers::Ask,
        m => m,
    });
    let (broker, requests) = if unattended {
        UiBroker::unattended(&t, plan, Some(vault))
    } else {
        UiBroker::with_sign_in(&t, plan, Some(vault))
    };
    // Proxy sign-in with a stored credential goes through the broker's gates (SSH_PROXIES_R1 B6); any refusal stops
    // the connection here, before anything is sent.
    if let Some(p) = &target.options.proxy
        && let Some(id) = p.credential.as_deref()
        && let Some(myxterm_ssh::Proxy::Server(server)) = t.proxy.as_mut()
    {
        let still = entry.map_or_else(Default::default, |e| crate::place::still_proxy(e, id));
        let cred =
            proxy_credential(id, still).ok_or(tr!("the proxy's credential no longer exists"))?;
        let auth = broker.proxy_auth(cred, p.username.as_deref(), server)?;
        server.auth = Some(auth);
    }
    for text in other_route_notes(&t, sessions) {
        broker.note(NoteLevel::Info, text);
    }
    if let Some(text) = entry.and_then(|e| {
        let engine = myxterm_sessions::Engine::Builtin;
        crate::workspace::folder_login::other_engine_text(e, engine)
    }) {
        broker.note(NoteLevel::Info, text);
    }
    if target.options.compression {
        broker.note(
            NoteLevel::Info,
            tr!("Compression is set for this session; the built-in SSH engine doesn't use it."),
        );
    }
    Ok((target, t, broker, requests))
}

/// A standalone tunnel on the built-in engine (TUN-004, issue #335): how its attempts are made, and its PROD rule.
/// No secret is read here; credentials are released only by each attempt's broker.
pub struct TunnelPlan {
    /// The carrier or any hop is a PROD saved session (Fable TUNNELS_SIGN_IN M3).
    pub prod: bool,
    /// The credentials it signs in with (carrier, proxy, jump sessions): their details are read before each plan.
    credentials: Vec<String>,
    make: Arc<dyn Fn(bool) -> Result<TunnelAttempt, String> + Send + Sync>,
}

/// One attempt and, for one the user started, the queue its sign-in card is drawn from.
pub struct TunnelAttempt {
    pub attempt: myxterm_sshterm::tunnel::Attempt,
    pub requests: tokio::sync::mpsc::Receiver<myxterm_sshterm::Request>,
}

impl TunnelPlan {
    /// The credentials whose details (login name, kind) aren't read yet: read them off the UI thread
    /// ([`crate::vault_io::read_details_blocking`]) before [`Self::by_hand`], as a tab does (code review C1).
    pub fn unread_credentials(&self) -> Vec<String> {
        self.credentials
            .iter()
            .filter(|id| !crate::vault_io::is_cached(id))
            .cloned()
            .collect()
    }

    /// The attempt the user started: its cards go to the Tunnels page.
    pub fn by_hand(&self) -> Result<TunnelAttempt, String> {
        (self.make)(false)
    }

    /// Unattended attempts (autostart, reconnect): no card is ever asked. Each one first reads the details of the
    /// credentials it signs in with (it runs on the blocking pool); if they can't be read it waits for the user
    /// instead of signing in as someone else (code review C1).
    pub fn automatic(&self) -> myxterm_sshterm::tunnel::MakeAttempt {
        let make = self.make.clone();
        let credentials = self.credentials.clone();
        Arc::new(move || {
            let unread: Vec<String> = credentials
                .iter()
                .filter(|id| !crate::vault_io::is_cached(id))
                .cloned()
                .collect();
            if !unread.is_empty() {
                crate::vault_io::read_details_blocking(&unread)
                    .map_err(myxterm_sshterm::tunnel::Unprepared::SignIn)?;
            }
            make(true)
                .map(|a| myxterm_sshterm::tunnel::Attempt {
                    requests: Some(a.requests),
                    ..a.attempt
                })
                .map_err(myxterm_sshterm::tunnel::Unprepared::Failed)
        })
    }
}

/// The SSH target a built-in tunnel connects to: its saved session's (forced to the built-in engine, with the
/// session's own forwards, X11, remote command and agent forwarding left out: the tunnel carries its one forward), or
/// its explicit `user@host[:port]`, jump chain and key file. A session's login name may come from its credential:
/// built per attempt, after the credential's details were read.
fn tunnel_ssh_target(
    t: &myxterm_tunnels::Tunnel,
    entry: Option<&Entry>,
) -> Result<SshTarget, String> {
    match (&t.via, entry) {
        (myxterm_tunnels::Via::Session(_), Some(e)) => {
            connect::asks_each_time(e)?;
            let signs = crate::place::signs_on(e, myxterm_sessions::Engine::Builtin);
            let mut e = e.clone();
            // Fable M7: a built-in tunnel over a system-engine session is built for the built-in engine.
            e.ssh.engine = Some(myxterm_sessions::Engine::Builtin);
            e.ssh.agent_forwarding = false;
            e.ssh.x11 = false;
            e.ssh.x11_trusted = false;
            e.ssh.x11_own = None;
            e.ssh.remote_command = None;
            e.ssh.forwards.clear();
            if e.user.is_none()
                && let Some(user) = signs
                    .credential
                    .as_deref()
                    .and_then(crate::vault_io::cached)
                    .and_then(|c| c.username)
            {
                e.user = Some(user);
            }
            connect::from_entry(&e)
        }
        (myxterm_tunnels::Via::Ssh(v), _) => {
            let (user, host, port) = v.parts().map_err(|e| e.message)?;
            Ok(SshTarget {
                user,
                host,
                port,
                jump: v.jump.clone(),
                identity_file: v.identity_file.clone(),
                options: myxterm_sessions::SshOptions {
                    engine: Some(myxterm_sessions::Engine::Builtin),
                    certificate_file: v.certificate_file.clone(),
                    ..Default::default()
                },
                term: None,
                container: None,
                team: false,
                files: None,
                apart: None,
                root: None,
            })
        }
        (myxterm_tunnels::Via::Session(_), None) => {
            Err(tr!("the saved session for this tunnel no longer exists").into())
        }
    }
}

/// Whether a saved PROD SSH session is at this host and port. The login name isn't compared: it may live in the
/// session's credential, and counting too much as PROD is the safe side (code review C2). The host counts by what it
/// means (`2130706433` is 127.0.0.1), but no name is looked up.
pub(crate) fn hop_is_prod(host: &str, port: u16, sessions: &[Entry]) -> bool {
    sessions.iter().any(|e| {
        e.kind == Kind::Ssh
            && is_prod(Some(e))
            && myxterm_links::same_host(&e.host, host)
            && e.port.unwrap_or(22) == port
    })
}

/// PROD rule of a built-in tunnel (Fable TUNNELS_SIGN_IN M3): its saved session is PROD, or the target or any jump
/// hop is at a PROD saved session's host and port (an explicit `user@host` through a PROD bastion is PROD too).
fn tunnel_prod(t: &myxterm_sshterm::Target, entry: Option<&Entry>, sessions: &[Entry]) -> bool {
    is_prod(entry)
        || std::iter::once(&t.hop)
            .chain(t.jumps.iter())
            .any(|h| hop_is_prod(&h.host, h.port, sessions))
}

/// Whether the way through SSH session `v` is PROD: by its own environment, or because it or a jump host on the way is at a
/// PROD saved session's host and port (review REMOTE_DESKTOPS_CODE_R1 S8).
pub(crate) fn way_is_prod(v: &Entry, sessions: &[Entry]) -> bool {
    is_prod(Some(v))
        || hop_is_prod(&v.host, v.port.unwrap_or(22), sessions)
        || (v.jump.as_deref().unwrap_or_default().split(','))
            .filter_map(|j| connect::parse_destination(j.trim()).ok())
            .any(|(_, host, port)| hop_is_prod(&host, port.unwrap_or(22), sessions))
}

/// [`way_is_prod`] for many sessions: each is one look, however many there are.
pub(crate) struct ProdHosts(std::collections::HashSet<(String, u16)>);

impl ProdHosts {
    pub(crate) fn of(sessions: &[Entry]) -> ProdHosts {
        let prod = (sessions.iter()).filter(|e| e.kind == Kind::Ssh && is_prod(Some(e)));
        ProdHosts(prod.map(|e| Self::key(&e.host, e.port)).collect())
    }

    /// Two hosts have the same one exactly when [`myxterm_links::same_host`] says so.
    fn key(host: &str, port: Option<u16>) -> (String, u16) {
        let meant = myxterm_links::host_meant(host).unwrap_or_else(|| host.trim().to_owned());
        (meant.to_ascii_lowercase(), port.unwrap_or(22))
    }

    pub(crate) fn way(&self, v: &Entry) -> bool {
        is_prod(Some(v))
            || self.0.contains(&Self::key(&v.host, v.port))
            || (v.jump.as_deref().unwrap_or_default().split(','))
                .filter_map(|j| connect::parse_destination(j.trim()).ok())
                .any(|(_, host, port)| self.0.contains(&Self::key(&host, port)))
    }
}

/// The environment `e` counts as wherever PROD is asked about, one rule for tabs, the board, the monitor and links from
/// outside: a Telnet, rlogin or RDP session that goes through the SSH session `via` has the more severe one of the two. The
/// other kinds as they are; VNC does it in its own tab. A folder has no environment.
pub(crate) fn guarded_env(e: &Entry, via: Option<&Entry>, sessions: &[Entry]) -> Option<String> {
    let guards = matches!(e.kind, Kind::Telnet | Kind::Rlogin | Kind::Rdp);
    let through = via.filter(|_| guards).and_then(|v| {
        if !is_prod(Some(v)) && way_is_prod(v, sessions) {
            return Some("prod".to_string());
        }
        v.environment.clone()
    });
    crate::workspace::most_severe_env([e.environment.clone(), through].into_iter())
}

/// [`guarded_env`] of a saved session among `sessions`.
pub(crate) fn env_of(e: &Entry, sessions: &[Entry]) -> Option<String> {
    let via = e.desktop.tunnel_via.as_deref();
    let via = via.and_then(|id| sessions.iter().find(|v| v.id == id));
    guarded_env(e, via, sessions)
}

/// Whether tunnel `t` is PROD by its carrier or any hop, for either engine (no autostart, no automatic reconnect,
/// the two-step Start). A carrier that can't be resolved counts by its saved session only.
pub fn tunnel_is_prod(t: &myxterm_tunnels::Tunnel, sessions: &[Entry]) -> bool {
    let entry = t.via.session(sessions).ok().flatten();
    // Any login name will do: PROD is decided by host and port.
    let any_user = Some("prod-check");
    match tunnel_ssh_target(t, entry).and_then(|st| st.builtin(any_user)) {
        Ok(target) => tunnel_prod(&target, entry, sessions),
        Err(_) => is_prod(entry),
    }
}

/// The plan of a built-in tunnel: resolves its carrier now (errors are shown at once) and makes a fresh target and
/// broker per attempt (the once-per-connection rules live in the broker). Only the carrier and the jump hosts' own
/// saved sessions are kept for later attempts, never the whole list.
pub fn tunnel_plan(t: &myxterm_tunnels::Tunnel, sessions: &[Entry]) -> Result<TunnelPlan, String> {
    let entry = t.via.session(sessions).map_err(|e| e.message)?.cloned();
    let probe = tunnel_ssh_target(t, entry.as_ref())?.builtin(Some("prod-check"))?;
    let prod = tunnel_prod(&probe, entry.as_ref(), sessions);
    let jumps: Vec<Entry> = sessions
        .iter()
        .filter(|e| {
            e.kind == Kind::Ssh
                && probe
                    .jumps
                    .iter()
                    .any(|h| e.host.trim().eq_ignore_ascii_case(&h.host))
        })
        .cloned()
        .collect();
    let mut credentials: Vec<String> = Vec::new();
    let mut add = |id: Option<&String>| {
        if let Some(id) = id
            && !id.is_empty()
            && !credentials.contains(id)
        {
            credentials.push(id.clone());
        }
    };
    if let Some(e) = &entry {
        let signs = crate::place::signs_on(e, myxterm_sessions::Engine::Builtin);
        add(signs.credential.as_ref());
        add(e.ssh.proxy.as_ref().and_then(|p| p.credential.as_ref()));
    }
    for j in &jumps {
        add(j.credential.as_ref());
    }
    let tunnel = t.clone();
    let make = move |unattended: bool| -> Result<TunnelAttempt, String> {
        // Built now, after the credentials' details were read: the login name may come from one (C1).
        let target = tunnel_ssh_target(&tunnel, entry.as_ref())?;
        let (_, mut engine, broker, requests) = sign_in_parts(
            &target,
            entry.as_ref(),
            &jumps,
            prod,
            // Not from a password manager yet: the terminal tabs come first (VAULT-102).
            (!unattended).then_some(Managers::Never),
        )?;
        // SESS-002: why the password is asked for although the folder has a login. A pane says it by itself.
        if let Some(e) = entry.as_ref().filter(|_| !unattended) {
            use crate::workspace::folder_login::{Logins, unused_text};
            if let Some(text) = unused_text(&crate::place::signs(e), &Logins::default()) {
                broker.note(NoteLevel::Info, text);
            }
        }
        engine.forwards.clear();
        engine.x11 = None;
        engine.x11_own = None;
        engine.command = None;
        Ok(TunnelAttempt {
            attempt: myxterm_sshterm::tunnel::Attempt {
                target: engine,
                broker,
                requests: None,
            },
            requests,
        })
    };
    Ok(TunnelPlan {
        prod,
        credentials,
        make: Arc::new(make),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ssh(id: &str, host: &str, user: Option<&str>, port: Option<u16>) -> Entry {
        Entry {
            id: id.into(),
            name: id.into(),
            host: host.into(),
            user: user.map(str::to_string),
            port,
            ..Entry::default()
        }
    }

    fn target(jumps: &[(&str, u16, &str)]) -> myxterm_sshterm::Target {
        let mut t = myxterm_sshterm::Target::new(
            myxterm_sshterm::Hop::new("db1.lab", 22, "root"),
            vec!["/nonexistent".into()],
        );
        for (h, p, u) in jumps {
            t.jumps.push(myxterm_sshterm::Hop::new(*h, *p, *u));
        }
        t
    }

    #[test]
    fn each_jump_hop_is_matched_to_its_own_saved_session_only() {
        let target_entry = ssh("t", "db1.lab", Some("root"), None);
        let sessions = vec![
            target_entry.clone(),
            // Same host, other user / other port: not this hop.
            ssh("j-other-user", "bastion.lab", Some("bob"), None),
            ssh("j-other-port", "bastion.lab", Some("ops"), Some(2222)),
            ssh("j", "BASTION.lab", Some("ops"), None),
        ];
        let t = target(&[("bastion.lab", 22, "ops")]);
        let s = sign_in(&t, Some(&target_entry), None, &sessions, false);
        let slots: Vec<(&str, &str)> = s
            .remember
            .iter()
            .map(|r| (r.session.as_str(), r.user.as_str()))
            .collect();
        assert_eq!(slots, vec![("t", "root"), ("j", "ops")]);
        // No credential on the jump session: nothing to release there (and the target's is never used for it).
        assert!(s.jumps.is_empty());
        assert!(!s.prod);

        // Two saved sessions that both match the hop: ambiguous, neither is used.
        let mut twice = sessions.clone();
        twice.push(ssh("j2", "bastion.lab", Some("ops"), Some(22)));
        let s = sign_in(&t, Some(&target_entry), None, &twice, false);
        assert_eq!(s.remember.len(), 1, "only the target's slot");
        assert!(s.jumps.is_empty());
    }

    /// GHSA-46cm-f6wh-mw2h case 4: the same address behind another gateway or proxy is another machine: the saved
    /// session of the one is not the jump host of the other, so its password isn't offered there.
    #[test]
    fn a_jump_host_is_its_saved_session_only_on_the_same_route() {
        let slots = |t: &myxterm_sshterm::Target, sessions: &[Entry]| {
            sign_in(t, None, None, sessions, false)
                .remember
                .iter()
                .map(|r| r.session.clone())
                .collect::<Vec<_>>()
        };
        let mut a = ssh("site-a", "10.0.0.1", Some("ops"), None);
        a.jump = Some("ops@gw-a.lab".into());
        let direct = ssh("direct", "10.0.0.1", Some("ops"), None);
        let through = |gw: &str| target(&[(gw, 22, "ops"), ("10.0.0.1", 22, "ops")]);
        assert_eq!(slots(&through("gw-a.lab"), &[a.clone()]), ["site-a"]);
        assert!(slots(&through("gw-b.lab"), &[a.clone()]).is_empty());
        assert!(slots(&through("gw-b.lab"), std::slice::from_ref(&direct)).is_empty());
        let first = target(&[("10.0.0.1", 22, "ops")]);
        assert_eq!(slots(&first, std::slice::from_ref(&direct)), ["direct"]);
        assert!(slots(&first, &[a.clone()]).is_empty());
        // Two saved sessions with that address: the route says which.
        let site_a = a.clone();
        assert_eq!(
            slots(&through("gw-a.lab"), &[a, direct.clone()]),
            ["site-a"]
        );
        // The proxy in front of the first hop is part of the route.
        let mut proxied = first.clone();
        proxied.proxy = Some(myxterm_ssh::Proxy::Command(vec!["nc".into(), "%h".into()]));
        assert!(slots(&proxied, std::slice::from_ref(&direct)).is_empty());
        let mut same = direct;
        same.ssh.proxy_command = vec!["nc".into(), "%h".into()];
        assert_eq!(slots(&proxied, &[same.clone()]), ["direct"]);
        // Another proxy server on the way, or the same one.
        let server = |host: &str| {
            myxterm_ssh::Proxy::Server(myxterm_ssh::ProxyServer {
                kind: myxterm_ssh::ProxyKind::Socks5,
                host: host.into(),
                port: 1080,
                auth: None,
            })
        };
        same.ssh.proxy_command.clear();
        same.ssh.proxy = Some(myxterm_sessions::Proxy {
            kind: myxterm_sessions::ProxyKind::Socks5,
            host: "proxy-a.lab".into(),
            port: 1080,
            username: None,
            credential: Some("proxy-login".into()),
        });
        proxied.proxy = Some(server("proxy-a.lab"));
        assert_eq!(slots(&proxied, &[same.clone()]), ["direct"]);
        proxied.proxy = Some(server("proxy-b.lab"));
        assert!(slots(&proxied, &[same]).is_empty());
        // The pane says whose login was left out, only when there is one and no session is the hop.
        let login = CredentialPlan {
            still: Default::default(),
            id: "c-1".into(),
            label: "site a".into(),
            username: None,
            require_presence: false,
            unproven: false,
            external: None,
        };
        let through_b = through("gw-b.lab");
        let of_a = |plan| vec![(&site_a, plan)];
        let left_out = |t, at: &[(&Entry, Option<CredentialPlan>)]| {
            unused_login(t, 1, at, None).map(|e| e.id.clone())
        };
        assert_eq!(
            left_out(&through_b, &of_a(Some(login.clone()))).as_deref(),
            Some("site-a")
        );
        assert_eq!(left_out(&through_b, &of_a(None)), None);
        assert_eq!(left_out(&through("gw-a.lab"), &of_a(Some(login))), None);
        // Two gateways: both, in order.
        let mut deep = ssh("deep", "10.0.0.1", Some("ops"), None);
        deep.jump = Some("ops@gw-a.lab, ops@gw-b.lab:2222".into());
        // What has nothing to do with the way doesn't count.
        deep.ssh.agent_forwarding = true;
        deep.ssh.connect_timeout_secs = Some(0);
        let two = |a: &str, b: &str, port| {
            target(&[(a, 22, "ops"), (b, port, "ops"), ("10.0.0.1", 22, "ops")])
        };
        let deep = [deep];
        assert_eq!(slots(&two("gw-a.lab", "gw-b.lab", 2222), &deep), ["deep"]);
        assert!(slots(&two("gw-b.lab", "gw-a.lab", 2222), &deep).is_empty());
        assert!(slots(&two("gw-a.lab", "gw-b.lab", 22), &deep).is_empty());
        assert!(slots(&through("gw-a.lab"), &deep).is_empty());
    }

    /// Issue #460: a jump host signs in with the key its own saved session names, never with the target's, and a tab
    /// and a tunnel do the same.
    #[test]
    fn a_jump_host_uses_the_key_of_its_own_saved_session() {
        let key = |mut e: Entry, file: &str| {
            e.identity_file = Some(file.into());
            e
        };
        let mut end = key(ssh("t", "db1.lab", Some("root"), None), "/keys/target");
        end.jump = Some("ops@bastion.lab, ops@inner.lab:2222, ops@plain.lab".into());
        let sessions = vec![
            end.clone(),
            key(ssh("a", "BASTION.lab", Some("ops"), None), "/keys/a"),
            key(ssh("b", "inner.lab", Some("ops"), Some(2222)), "/keys/b"),
            // Another user's session on the same host.
            key(ssh("p", "plain.lab", Some("bob"), None), "/keys/bob"),
        ];
        let files = |t: &myxterm_sshterm::Target| {
            let of = |h: &myxterm_sshterm::Hop| h.identity_files.clone();
            (of(&t.hop), t.jumps.iter().map(of).collect::<Vec<_>>())
        };
        let want = (
            vec!["/keys/target".into()],
            vec![vec!["/keys/a".into()], vec!["/keys/b".into()], vec![]],
        );
        let target = connect::from_entry(&end).expect("target");
        for unattended in [false, true] {
            let (_, t, _, _) = sign_in_parts(
                &target,
                Some(&end),
                &sessions,
                false,
                (!unattended).then_some(Managers::Ask),
            )
            .expect("parts");
            assert_eq!(files(&t), want);
        }
        let tunnel = myxterm_tunnels::Tunnel::new(
            "t",
            myxterm_tunnels::Kind::Local,
            8080,
            myxterm_tunnels::Via::Session(end.id.clone()),
        );
        let plan = tunnel_plan(&tunnel, &sessions).expect("plan");
        let attempt = (plan.make)(true).expect("attempt").attempt;
        assert_eq!(files(&attempt.target), want);
        // Two saved sessions match the first hop: neither key is used.
        let mut twice = sessions.clone();
        twice.push(key(ssh("a2", "bastion.lab", Some("ops"), None), "/keys/a2"));
        let (_, t, _, _) =
            sign_in_parts(&target, Some(&end), &twice, false, Some(Managers::Ask)).expect("parts");
        assert!(t.jumps[0].identity_files.is_empty());
    }

    /// Issue #465: a session that asks who signs in uses no saved credential, offers to remember nothing (as the
    /// target and as a jump host) and never carries a tunnel. A tab whose session moved to another host keeps PROD.
    #[test]
    fn a_session_that_asks_uses_and_remembers_nothing() {
        let mut e = ssh("t", "db1.lab", Some("root"), None);
        e.credential = Some("c-1".into());
        e.environment = Some("prod".into());
        let t = target(&[]);
        assert_eq!(sign_in(&t, Some(&e), None, &[], true).remember.len(), 1);
        let moved = without_saved_sign_in(&e);
        let s = sign_in(&t, Some(&moved), None, &[], true);
        assert!(s.remember.is_empty() && is_prod(Some(&moved)));

        e.ssh.ask_sign_in = true;
        assert!(plan_for(&e).is_none());
        assert!(sign_in(&t, Some(&e), None, &[], true).remember.is_empty());
        let mut via = ssh("v", "behind.lab", Some("ops"), None);
        via.jump = Some("root@db1.lab".into());
        let sessions = [e.clone(), via.clone()];
        let through = connect::from_entry(&via)
            .expect("target")
            .builtin(None)
            .expect("engine target");
        let s = sign_in(&through, Some(&via), None, &sessions, false);
        assert_eq!(s.remember.len(), 1, "only the target's own slot");
        assert!(s.jumps.is_empty());
        let tunnel = myxterm_tunnels::Tunnel::new(
            "t",
            myxterm_tunnels::Kind::Local,
            8080,
            myxterm_tunnels::Via::Session(e.id.clone()),
        );
        assert!(tunnel_plan(&tunnel, &sessions).is_err());
        assert!(connect::asks_each_time(&e).is_err_and(|m| m.contains("by hand")));
        assert!(connect::asks_each_time(&via).is_ok());
    }

    #[test]
    fn a_quick_connection_has_no_remember_slot_for_the_target() {
        let t = target(&[]);
        let s = sign_in(&t, None, None, &[], true);
        assert!(s.remember.is_empty());
        assert!(s.prod);
    }

    /// HOST_KEY_REPLACE_R2 MF3: after "Replace key and connect", every way the app builds a connection says so to the
    /// engine and the broker (else the stored password goes to the new key by itself): a tab to the host, one through
    /// it as a jump host, and a tunnel's attempts, by hand and automatic.
    #[test]
    fn a_replaced_host_key_reaches_every_new_connection() {
        const HOST: &str = "replaced-mf3.lab.example";
        let direct = ssh("t", HOST, Some("root"), Some(2222));
        // Host names of this test only: the list is the process's, and the card's tests use it at the same time.
        let mut via = ssh("v", "behind-mf3.lab.example", Some("root"), None);
        via.jump = Some(format!("ops@{HOST}:2222"));
        let sessions = [direct.clone(), via.clone()];
        let replaced = |e: &Entry, unattended: bool| {
            let target = connect::from_entry(e).expect("target");
            let (_, t, _, _) = sign_in_parts(
                &target,
                Some(e),
                &sessions,
                false,
                (!unattended).then_some(Managers::Ask),
            )
            .expect("sign-in parts");
            t.replaced
        };
        let tunnel = |e: &Entry, unattended| {
            let tunnel = myxterm_tunnels::Tunnel::new(
                "t",
                myxterm_tunnels::Kind::Local,
                8080,
                myxterm_tunnels::Via::Session(e.id.clone()),
            );
            let plan = tunnel_plan(&tunnel, &sessions).expect("plan");
            (plan.make)(unattended)
                .expect("attempt")
                .attempt
                .target
                .replaced
        };
        for e in [&direct, &via] {
            assert!(replaced(e, false).is_empty(), "{}", e.id);
        }
        assert!(myxterm_sshterm::replaced::note(HOST, 2222));
        for e in [&direct, &via] {
            for unattended in [false, true] {
                for (what, r) in [
                    ("tab", replaced(e, unattended)),
                    ("tunnel", tunnel(e, unattended)),
                ] {
                    assert!(
                        r.len() == 1 && r[0].is(HOST, 2222),
                        "{what} on {}, unattended {unattended}: {r:?}",
                        e.id
                    );
                }
            }
        }
        myxterm_sshterm::replaced::withdraw(HOST, 2222);
        assert!(replaced(&direct, false).is_empty());
    }

    /// VAULT-101: a system-OpenSSH pane's ssh gets the askpass variables (the helper is MyXterm itself, forced so
    /// the password prompt reaches the pane), and only a saved session gets a "Remember" slot.
    #[cfg(unix)]
    #[test]
    fn system_ssh_panes_get_the_askpass_helper_and_a_remember_slot_only_when_saved() {
        if connect::control_dir().is_none() {
            return; // no private control directory on this machine: ssh asks in the terminal, nothing to check
        }
        // Turns are taken in a folder of the test's own, not in the one of a MyXterm that runs here. A short path, for the
        // sockets in it.
        let dir = tempfile::Builder::new()
            .prefix("mxcm")
            .permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700))
            .tempdir_in("/tmp")
            .unwrap();
        let system_sign_in = |t: &mut SshTarget, e: Option<&Entry>, prod: bool, cmd: &mut _| {
            system_sign_in_with(dir.path(), askpass_helper(), t, e, prod, cmd)
        };
        let mut t = SshTarget {
            user: Some("ops".into()),
            host: "db1.lab".into(),
            ..SshTarget::default()
        };
        let mut cmd = t.command();
        let plan = system_sign_in(&mut t, None, true, &mut cmd).expect("plan");
        let env: std::collections::HashMap<_, _> = cmd.env.iter().cloned().collect();
        assert_eq!(env["SSH_ASKPASS_REQUIRE"], "force");
        assert_eq!(
            std::path::Path::new(&env["SSH_ASKPASS"]),
            std::env::current_exe().unwrap()
        );
        assert_eq!(env["MYXTERM_ASKPASS_TOKEN"].len(), 64);
        assert!(std::path::Path::new(&env["MYXTERM_ASKPASS_SOCK"]).exists());
        assert!(plan.plan.remember.is_empty() && plan.plan.target.is_none() && plan.prod);
        // The probe asks the same control socket as the terminal.
        assert_eq!(plan.probe.destination, "ops@db1.lab");
        assert!(
            plan.probe
                .options
                .iter()
                .any(|o| o.starts_with("ControlPath="))
        );
        let sock = env["MYXTERM_ASKPASS_SOCK"].clone();
        drop(plan);
        assert!(
            !std::path::Path::new(&sock).exists(),
            "the socket goes with the plan"
        );

        let entry = ssh("sess-9", "db1.lab", Some("ops"), None);
        let mut cmd = t.command();
        let plan = system_sign_in(&mut t, Some(&entry), false, &mut cmd).expect("plan");
        assert_eq!(plan.plan.remember.len(), 1);
        assert_eq!(plan.plan.remember[0].session, "sess-9");

        // BUG-340: a second tab to the same host while the first one is still signing in has a socket of its own, for
        // its ssh, its files, its sign-in helper and "Disconnect" alike.
        let path = |args: &[String]| {
            let p = args.iter().find(|a| a.starts_with("ControlPath="));
            p.expect("a socket").clone()
        };
        if t.is_builtin() {
            // The Mac App Store edition never starts the system's ssh: no common socket, so no turn at one.
            assert!(plan.at.place.is_none() && plan.at.sole.is_none() && t.apart.is_none());
            return;
        }
        assert!(plan.at.sole.is_some() && t.apart.is_none());
        let mut second = t.clone();
        let mut cmd2 = second.command();
        let plan2 = system_sign_in(&mut second, Some(&entry), false, &mut cmd2).expect("plan");
        assert!(plan2.at.sole.is_some() && second.apart.is_some());
        assert_ne!(path(&cmd2.args), path(&cmd.args));
        assert_eq!(path(&cmd2.args), path(&plan2.probe.options));
        assert_eq!(path(&cmd2.args), path(&second.command().args));
        assert_eq!(
            path(&cmd2.args),
            path(&second.control_exit_args().expect("exit"))
        );
        assert_ne!(second.control_key(), t.control_key());
        // The first one is done or gone: the next tab has the usual socket again.
        drop((plan, plan2));
        let mut third = t.clone();
        let mut cmd3 = third.command();
        system_sign_in(&mut third, Some(&entry), false, &mut cmd3).expect("plan");
        assert!(third.apart.is_none() && path(&cmd3.args) == path(&cmd.args));

        // No helper, so nobody holds a turn for this tab: it signs in at a socket of its own, not at the common one.
        let mut fourth = t.clone();
        let mut cmd4 = fourth.command();
        let none = system_sign_in_with(
            dir.path(),
            None,
            &mut fourth,
            Some(&entry),
            false,
            &mut cmd4,
        );
        assert!(none.is_err() && fourth.apart.is_some());
        assert_ne!(path(&cmd4.args), path(&cmd.args));
        assert_eq!(path(&cmd4.args), path(&fourth.shared_options()));

        // The master outlives the tab, unless it runs the tab's forwards.
        let mut fifth = t.clone();
        let mut cmd5 = fifth.command();
        let plan5 = system_sign_in(&mut fifth, Some(&entry), false, &mut cmd5).expect("plan");
        assert!(plan5.at.persists && plan5.at.doubt.is_none());
        drop(plan5);
        let old = cmd5.args.iter_mut().find(|a| *a == "ControlPersist=15");
        *old.expect("a lasting master") = "ControlPersist=no".into();
        let plan5 = system_sign_in(&mut fifth, Some(&entry), false, &mut cmd5).expect("plan");
        assert!(!plan5.at.persists);
    }

    #[test]
    fn only_real_host_lists_count_as_a_scope() {
        let v = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(!super::restricts_hosts(&v(&[])));
        assert!(!super::restricts_hosts(&v(&["*"])));
        assert!(!super::restricts_hosts(&v(&[" ** ", ""])));
        assert!(super::restricts_hosts(&v(&["proxy.lab"])));
        assert!(super::restricts_hosts(&v(&["*", "*.corp.example"])));
    }

    fn tunnel_via(via: myxterm_tunnels::Via) -> myxterm_tunnels::Tunnel {
        myxterm_tunnels::Tunnel {
            id: "t".into(),
            name: "t".into(),
            kind: myxterm_tunnels::Kind::Local,
            bind_port: 18080,
            target_host: Some("localhost".into()),
            target_port: Some(80),
            engine: myxterm_tunnels::Engine::Builtin,
            via,
            ..Default::default()
        }
    }

    fn prod(mut e: Entry) -> Entry {
        e.environment = Some("PROD".into());
        e
    }

    /// Fable TUNNELS_SIGN_IN M3 and code review C2: PROD by the carrier, by the target or by any jump hop, also
    /// when the PROD session's login name lives in its credential (no user of its own).
    #[test]
    fn a_tunnel_is_prod_by_its_session_its_target_or_any_jump_host() {
        let mut bastion = prod(ssh("bastion", "bastion.lab.example", None, None));
        bastion.credential = Some("cred-admin".into());
        let db = ssh("db", "db.lab.example", Some("ops"), None);
        let mut via_bastion = db.clone();
        via_bastion.id = "via".into();
        via_bastion.jump = Some("admin@bastion.lab.example".into());
        let sessions = vec![bastion.clone(), db.clone(), via_bastion.clone()];

        let plain = tunnel_via(myxterm_tunnels::Via::Session("db".into()));
        assert!(!tunnel_is_prod(&plain, &sessions));
        assert!(!tunnel_plan(&plain, &sessions).expect("plan").prod);

        let carried = tunnel_via(myxterm_tunnels::Via::Session("bastion".into()));
        assert!(tunnel_is_prod(&carried, &sessions), "PROD carrier");

        let jumped = tunnel_via(myxterm_tunnels::Via::Session("via".into()));
        assert!(
            tunnel_is_prod(&jumped, &sessions),
            "through a PROD jump session"
        );
        assert!(tunnel_plan(&jumped, &sessions).expect("plan").prod);

        let explicit = tunnel_via(myxterm_tunnels::Via::Ssh(myxterm_tunnels::SshVia {
            destination: "ops@db.lab.example".into(),
            jump: Some("someone@bastion.lab.example".into()),
            ..Default::default()
        }));
        assert!(
            tunnel_is_prod(&explicit, &sessions),
            "an explicit user@host through a PROD bastion, whatever the login name"
        );
        let to_prod = tunnel_via(myxterm_tunnels::Via::Ssh(myxterm_tunnels::SshVia {
            destination: "root@bastion.lab.example".into(),
            ..Default::default()
        }));
        assert!(
            tunnel_is_prod(&to_prod, &sessions),
            "an explicit PROD target"
        );
        let other_port = tunnel_via(myxterm_tunnels::Via::Ssh(myxterm_tunnels::SshVia {
            destination: "root@bastion.lab.example:2222".into(),
            ..Default::default()
        }));
        assert!(
            !tunnel_is_prod(&other_port, &sessions),
            "another port is another server"
        );
    }

    /// Code review C1: the plan lists every credential the tunnel signs in with (carrier, jump sessions), so their
    /// details are read before an attempt is built.
    #[test]
    fn a_tunnel_plan_reads_the_credentials_it_signs_in_with() {
        let mut bastion = ssh("bastion", "bastion.lab.example", None, None);
        bastion.credential = Some("cred-jump".into());
        let mut db = ssh("db", "db.lab.example", None, None);
        db.credential = Some("cred-db".into());
        db.jump = Some("admin@bastion.lab.example".into());
        let sessions = vec![bastion, db];
        let plan = tunnel_plan(
            &tunnel_via(myxterm_tunnels::Via::Session("db".into())),
            &sessions,
        )
        .expect("plan");
        assert_eq!(plan.credentials, ["cred-db", "cred-jump"]);
    }
}
