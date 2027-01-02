//! Run on N hosts (AUTO-002): saved sessions → run-plan candidates, the vault adapter for stored passwords, and the
//! audit origin. No UI here (the tab is `run_on_view.rs`).
//!
//! Resolution decides, at Preview, the one way each host authenticates (B5): the session's saved credential, else its
//! key file, else the SSH agent, else the default key files; a host with none of these needs a sign-in and is
//! excluded up front, never prompted mid-run. Only sessions on the built-in engine run in this version (B6).

use crate::connect;
use myxterm_l10n::tr;
use myxterm_runon::{AuthPlan, Candidate, Endpoint, Env, Exclusion, HopPlan, Resolved};
use myxterm_sessions::{Engine, Entry, Kind};
use std::path::PathBuf;

/// Run-On's environment for a saved session's tag: PROD for every tag the app treats as PROD (a production-like
/// custom label included, which the runon crate can't know), else the crate's own reading (untagged counts as PROD).
pub(crate) fn env_of(tag: Option<&str>) -> Env {
    if myxterm_sessions::is_prod_tag(tag) {
        Env::Prod
    } else {
        Env::from_tag(tag)
    }
}

/// What this computer offers for non-interactive sign-in.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AuthEnv {
    /// An SSH agent is reachable.
    pub agent: bool,
    /// Default private key files that exist (`~/.ssh/id_ed25519` …).
    pub default_keys: Vec<PathBuf>,
}

impl AuthEnv {
    pub fn detect() -> AuthEnv {
        AuthEnv {
            agent: crate::which_agent::is_there(&crate::which_agent::usual()),
            default_keys: myxterm_ssh::default_identity_files()
                .into_iter()
                .filter(|p| p.is_file())
                .collect(),
        }
    }

    fn fallback(&self) -> Option<AuthPlan> {
        if self.agent {
            Some(AuthPlan::Agent)
        } else if !self.default_keys.is_empty() {
            Some(AuthPlan::KeyFiles {
                files: self.default_keys.clone(),
            })
        } else {
            None
        }
    }
}

/// A saved credential as the resolver sees it (no secret).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CredInfo {
    pub label: String,
    pub username: Option<String>,
    pub require_presence: bool,
    /// Imported and not accepted by a server yet (VAULT-103).
    pub imported: bool,
    pub external: bool,
}

/// Reads a session's credential row and keychain-record details (never the secret). The details come from
/// [`crate::vault_io::cached`]: the view reads them off the UI thread before it builds a plan (BUG-019).
fn cred_info_in(store: &crate::credentials_view::Store, id: &str) -> Option<CredInfo> {
    let row = store
        .get(id)
        .filter(|r| r.kind == myxterm_vault::Kind::Password)?
        .clone();
    let details = crate::vault_io::cached(id);
    Some(CredInfo {
        label: row.label,
        username: details.as_ref().and_then(|d| d.username.clone()),
        require_presence: row.require_presence,
        imported: row.imported.is_some(),
        external: row.provider.is_some() || details.and_then(|d| d.source).is_some(),
    })
}

/// One saved session as a run candidate. `known_hosts` receives the engine's known_hosts files (same for every
/// target). `local_user` stands in for a missing user name, like OpenSSH.
pub fn resolve(
    e: &Entry,
    signs: &myxterm_sessions::Resolved,
    env: &AuthEnv,
    cred: Option<&CredInfo>,
    local_user: Option<&str>,
    known_hosts: &mut Option<Vec<PathBuf>>,
) -> Candidate {
    let resolved = resolve_inner(e, signs, env, cred, local_user, known_hosts);
    Candidate {
        session_id: e.id.clone(),
        name: e.name.clone(),
        folder: e.folder.clone(),
        env: env_of(e.environment.as_deref()),
        resolved,
    }
}

fn resolve_inner(
    e: &Entry,
    signs: &myxterm_sessions::Resolved,
    env: &AuthEnv,
    cred: Option<&CredInfo>,
    local_user: Option<&str>,
    known_hosts: &mut Option<Vec<PathBuf>>,
) -> Result<Resolved, Exclusion> {
    if e.kind != Kind::Ssh {
        return Err(Exclusion::NotSsh(e.kind.name().to_string()));
    }
    if e.ssh.engine() != Engine::Builtin {
        return Err(Exclusion::SystemEngine);
    }
    // A run connects straight to the address: on the direct route it may belong to another machine, which would get the
    // password and the command (GHSA-46cm-f6wh-mw2h).
    if e.ssh.proxy.is_some() || !e.ssh.proxy_command.is_empty() {
        return Err(Exclusion::Invalid(
            tr!("it connects through a proxy, which a run can't use yet").into(),
        ));
    }
    connect::asks_each_time(e).map_err(Exclusion::NeedsSignIn)?;
    connect::team_settled(e).map_err(Exclusion::Invalid)?;
    // SESS-002: with nobody there a folder's login is used only where the person has agreed to it.
    if let Some((folder, _, _)) = signs.unused_login() {
        return Err(Exclusion::NeedsSignIn(tr!(
            "the login of its folder \"{folder}\" hasn't been used for it yet: open it once by hand",
            folder = folder.join(" / ")
        )));
    }
    let mut target = connect::from_entry(e).map_err(Exclusion::Invalid)?;
    if target.user.is_none() {
        target.user = cred.and_then(|c| c.username.clone());
    }
    let t = target.builtin(local_user).map_err(Exclusion::Invalid)?;
    if known_hosts.is_none() {
        *known_hosts = Some(t.known_hosts.clone());
    }
    let endpoint = Endpoint::new(t.hop.host.clone(), t.hop.port, t.hop.user.clone());
    let mut jumps = Vec::with_capacity(t.jumps.len());
    for j in &t.jumps {
        let auth = env.fallback().ok_or_else(|| {
            Exclusion::NeedsSignIn(tr!(
                "jump host {host} would need a password (no SSH agent or key file)",
                host = j.label()
            ))
        })?;
        jumps.push(HopPlan {
            endpoint: Endpoint::new(j.host.clone(), j.port, j.user.clone()),
            auth,
        });
    }
    let auth = if let Some(id) = &signs.credential {
        match cred {
            None => {
                return Err(Exclusion::NeedsSignIn(
                    tr!("its saved credential isn't available (credential store locked or entry missing)").into(),
                ));
            }
            Some(c) if c.external => {
                return Err(Exclusion::NeedsSignIn(tr!(
                    "\"{label}\" comes from a password manager, not used in runs yet",
                    label = c.label
                )));
            }
            Some(c) if c.imported => {
                return Err(Exclusion::NeedsSignIn(tr!(
                    "\"{label}\" was imported and hasn't been used yet: sign in with it once in a tab",
                    label = c.label
                )));
            }
            Some(c) if c.require_presence => {
                return Err(Exclusion::NeedsSignIn(tr!(
                    "\"{label}\" asks before each use, which a run can't do",
                    label = c.label
                )));
            }
            Some(c) => {
                if c.username.as_deref().is_some_and(|u| u != endpoint.user) {
                    return Err(Exclusion::NeedsSignIn(tr!(
                        "\"{label}\" is for another user name",
                        label = c.label
                    )));
                }
                AuthPlan::StoredPassword {
                    credential: id.clone(),
                    label: c.label.clone(),
                }
            }
        }
    } else if e.identity_file.is_some() {
        // `builtin` puts the session's own key first, then the defaults; only the session's key is used (B5).
        let key = t
            .hop
            .identity_files
            .first()
            .cloned()
            .ok_or_else(|| Exclusion::Invalid(tr!("no key file").into()))?;
        if !key.is_file() {
            return Err(Exclusion::NeedsSignIn(tr!(
                "key file {path} not found",
                path = key.display()
            )));
        }
        AuthPlan::KeyFiles { files: vec![key] }
    } else {
        env.fallback().ok_or_else(|| {
            Exclusion::NeedsSignIn(tr!("no SSH agent, key file or saved password").into())
        })?
    };
    Ok(Resolved {
        endpoint,
        jumps,
        auth,
        certificates: t.hop.certificate_files.clone(),
    })
}

/// Resolves `ids` against `sessions` in the given order. A missing id is skipped (the plan compares by id).
pub fn resolve_all(
    ids: &[String],
    sessions: &[Entry],
    env: &AuthEnv,
) -> (Vec<Candidate>, Option<Vec<PathBuf>>) {
    let local = connect::local_user();
    let mut known = None;
    let mut out = Vec::with_capacity(ids.len());
    // One credential-store open and one id map per pass, not one per session (S11).
    let mut store = None;
    let by_id: std::collections::HashMap<&str, &Entry> =
        sessions.iter().map(|e| (e.id.as_str(), e)).collect();
    let chosen = ids.iter().filter_map(|id| by_id.get(id.as_str()).copied());
    for (e, signs) in crate::place::signs_all(chosen) {
        let cred = signs.credential.as_deref().and_then(|c| {
            let s = store.get_or_insert_with(|| crate::credentials_view::open_store().ok());
            s.as_ref().and_then(|s| cred_info_in(s, c))
        });
        let (cred, local) = (cred.as_ref(), local.as_deref());
        out.push(resolve(e, &signs, env, cred, local, &mut known));
    }
    (out, known)
}

/// Stored passwords for a run: the same release rules as a terminal sign-in (scope, rejected marks), plus the user
/// name check. Runs on the blocking pool.
///
/// Only while a session of the run still leads to that host and names that login: a run can take minutes.
#[derive(Default)]
pub struct RunSecrets(Vec<(String, String, myxterm_sshterm::broker::Still)>);

impl RunSecrets {
    /// For the sessions the run was planned from.
    pub fn of(ids: &[String], sessions: &[Entry]) -> RunSecrets {
        let ids: std::collections::HashSet<&str> = ids.iter().map(String::as_str).collect();
        let named = |(e, signs): (&Entry, myxterm_sessions::Resolved)| {
            let login = signs.credential?;
            let still = crate::place::still(e, &login);
            Some((login, e.host.trim().to_string(), still))
        };
        let mine = sessions.iter().filter(|e| ids.contains(e.id.as_str()));
        let mine = crate::place::signs_all(mine);
        RunSecrets(mine.into_iter().filter_map(named).collect())
    }

    fn still_named(&self, login: &str, host: &str) -> bool {
        self.0
            .iter()
            .any(|(l, h, still)| l == login && h.eq_ignore_ascii_case(host) && still.holds())
    }
}

impl myxterm_runon::Secrets for RunSecrets {
    fn password(
        &self,
        credential: &str,
        host: &str,
        user: &str,
        prod: bool,
    ) -> Option<myxterm_ssh::Secret> {
        let to = myxterm_vault::Destination {
            user: Some(user),
            host,
            encrypted: true,
            prod,
            exact_scope: false,
            confirmed: false,
            in_band: false,
        };
        let rel = crate::ssh_tab::release_to(credential, &Default::default(), &to).ok()?;
        // Once the store has answered: that can take as long as its own question to the user.
        if !self.still_named(credential, host) {
            return None;
        }
        std::str::from_utf8(rel.secret.expose())
            .ok()
            .map(myxterm_ssh::Secret::new)
    }

    fn host_key_replaced(&self, host: &str, port: u16) -> bool {
        myxterm_sshterm::replaced::holds_secrets(host, port)
    }
}

/// Who writes the audit record.
pub fn origin() -> myxterm_runon::audit::Origin {
    myxterm_runon::audit::Origin {
        os_user: connect::local_user().unwrap_or_default(),
        app_version: crate::about::version().to_string(),
    }
}

/// A run id: time plus a process-unique counter (no randomness needed; it names a file and links records).
pub fn new_run_id() -> String {
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    format!(
        "{}-{}-{n}",
        jiff::Timestamp::now().as_second(),
        std::process::id()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// HOST_KEY_REPLACE_R3: a run knows the hosts whose key was replaced on the card.
    #[test]
    fn a_run_gets_no_saved_password_for_a_replaced_host_key() {
        use myxterm_runon::Secrets as _;
        const HOST: &str = "replaced-run-on.lab.example";
        assert!(!RunSecrets::default().host_key_replaced(HOST, 2222));
        assert!(myxterm_sshterm::replaced::note(HOST, 2222));
        assert!(RunSecrets::default().host_key_replaced(HOST, 2222));
        assert!(
            !RunSecrets::default().host_key_replaced(HOST, 22),
            "another key"
        );
        myxterm_sshterm::replaced::withdraw(HOST, 2222);
        assert!(!RunSecrets::default().host_key_replaced(HOST, 2222));
    }

    fn entry(id: &str) -> Entry {
        let mut e = Entry {
            id: id.into(),
            name: id.into(),
            host: format!("{id}.example"),
            user: Some("ops".into()),
            ..Default::default()
        };
        e.ssh.engine = Some(Engine::Builtin);
        e
    }

    fn agent() -> AuthEnv {
        AuthEnv {
            agent: true,
            default_keys: vec![],
        }
    }

    fn run(e: &Entry, env: &AuthEnv, cred: Option<&CredInfo>) -> Result<Resolved, Exclusion> {
        let signs = myxterm_sessions::Resolved::own(e);
        resolve(e, &signs, env, cred, Some("me"), &mut None).resolved
    }

    #[test]
    fn only_ssh_on_the_builtin_engine_runs() {
        let mut e = entry("a");
        e.ssh.engine = Some(Engine::System);
        // In the App Store edition such a session runs on the built-in engine, like every other.
        if crate::edition::STORE {
            assert!(run(&e, &agent(), None).is_ok());
        } else {
            assert_eq!(run(&e, &agent(), None), Err(Exclusion::SystemEngine));
        }
        let mut e = entry("a");
        e.kind = Kind::Serial;
        assert!(matches!(run(&e, &agent(), None), Err(Exclusion::NotSsh(_))));
        // A web session never runs commands (PROTO-008 review M11): Run on N skips it.
        let mut e = entry("a");
        e.kind = Kind::Web;
        e.web.url = "https://192.0.2.30/".into();
        assert!(matches!(run(&e, &agent(), None), Err(Exclusion::NotSsh(_))));
        let mut e = entry("a");
        (e.ssh.agent_forwarding, e.ssh.agent_forwarding_use) =
            (true, Some(myxterm_sessions::AgentUse::Always));
        // SSH-017: such a session takes part, and nothing is forwarded (`only_a_shell_forwards_the_agent`).
        if crate::edition::STORE {
            assert!(matches!(
                run(&e, &agent(), None),
                Err(Exclusion::Invalid(_))
            ));
        } else {
            assert!(run(&e, &agent(), None).is_ok());
        }
        // Issue #465: nobody can be asked who signs in on many hosts.
        let mut e = entry("a");
        e.ssh.ask_sign_in = true;
        assert!(matches!(
            run(&e, &agent(), None),
            Err(Exclusion::NeedsSignIn(_))
        ));
    }

    /// GHSA-46cm-f6wh-mw2h case 5: a run connects straight to the address, so a session behind a proxy would reach (and
    /// run the command on) whatever has that address on the direct route.
    #[test]
    fn a_session_behind_a_proxy_never_runs_on_the_direct_route() {
        let mut e = entry("a");
        e.ssh.proxy_command = vec!["nc".into(), "%h".into(), "%p".into()];
        assert!(
            matches!(run(&e, &agent(), None), Err(Exclusion::Invalid(_))),
            "the run would connect without the proxy"
        );
        let mut e = entry("a");
        e.ssh.proxy = Some(myxterm_sessions::Proxy {
            kind: myxterm_sessions::ProxyKind::Socks5,
            host: "proxy.example".into(),
            port: 1080,
            username: None,
            credential: None,
        });
        assert!(matches!(
            run(&e, &agent(), None),
            Err(Exclusion::Invalid(_))
        ));
    }

    #[test]
    fn one_method_is_chosen_and_sign_in_hosts_are_excluded() {
        let r = run(&entry("a"), &agent(), None).unwrap();
        assert_eq!(r.auth, AuthPlan::Agent);
        assert_eq!(r.endpoint, Endpoint::new("a.example", 22, "ops"));
        assert!(matches!(
            run(&entry("a"), &AuthEnv::default(), None),
            Err(Exclusion::NeedsSignIn(_))
        ));
        let keys = AuthEnv {
            agent: false,
            default_keys: vec!["/k/id_ed25519".into()],
        };
        assert_eq!(
            run(&entry("a"), &keys, None).unwrap().auth,
            AuthPlan::KeyFiles {
                files: vec!["/k/id_ed25519".into()]
            }
        );
        let mut e = entry("a");
        e.identity_file = Some("/definitely/missing/key".into());
        assert!(
            matches!(run(&e, &agent(), None), Err(Exclusion::NeedsSignIn(m)) if m.contains("not found"))
        );
    }

    #[test]
    fn saved_credentials_are_used_only_when_they_need_no_prompt() {
        let mut e = entry("a");
        e.credential = Some("c1".into());
        let info = CredInfo {
            label: "ops pw".into(),
            username: Some("ops".into()),
            require_presence: false,
            imported: false,
            external: false,
        };
        assert_eq!(
            run(&e, &AuthEnv::default(), Some(&info)).unwrap().auth,
            AuthPlan::StoredPassword {
                credential: "c1".into(),
                label: "ops pw".into()
            }
        );
        for bad in [
            CredInfo {
                require_presence: true,
                imported: false,
                ..info.clone()
            },
            CredInfo {
                external: true,
                ..info.clone()
            },
            CredInfo {
                username: Some("root".into()),
                ..info.clone()
            },
        ] {
            assert!(
                matches!(
                    run(&e, &agent(), Some(&bad)),
                    Err(Exclusion::NeedsSignIn(_))
                ),
                "{bad:?}"
            );
        }
        assert!(
            matches!(run(&e, &agent(), None), Err(Exclusion::NeedsSignIn(_))),
            "store locked"
        );
    }

    #[test]
    fn jump_hosts_never_get_a_password() {
        let mut e = entry("a");
        e.jump = Some("j@bastion:2200".into());
        let r = run(&e, &agent(), None).unwrap();
        assert_eq!(r.jumps[0].endpoint, Endpoint::new("bastion", 2200, "j"));
        assert_eq!(r.jumps[0].auth, AuthPlan::Agent);
        e.credential = Some("c1".into());
        let info = CredInfo {
            label: "x".into(),
            username: None,
            require_presence: false,
            imported: false,
            external: false,
        };
        assert!(
            matches!(run(&e, &AuthEnv::default(), Some(&info)), Err(Exclusion::NeedsSignIn(m)) if m.contains("jump host")),
            "the stored password is for the target only"
        );
    }

    #[test]
    fn run_ids_are_unique() {
        assert_ne!(new_run_id(), new_run_id());
    }
}
