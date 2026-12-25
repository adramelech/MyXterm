//! The immutable run plan (RUN_ON_N_R1 B1, B3, B6).
//!
//! The app resolves each selected saved session into a [`Candidate`] at Preview: the exact endpoint, user, jump chain,
//! the one authentication method that will be used, and the environment. [`RunPlan::build`] freezes those into
//! [`Target`]s; canary and continue run that plan only. A session edited, deleted or moved after Preview does not
//! change the plan: the app resolves again before every advance and [`RunPlan::changed_since`] reports the difference.

use serde::Serialize;
use std::path::PathBuf;

/// Host (lower-case), port, user: what makes two sessions the same endpoint.
type EndpointKey = (String, u16, String);

/// Most targets in one run (bounded memory: results are held for every target).
pub const MAX_TARGETS: usize = 500;

/// A target's environment for the safety rules. Untagged is never non-PROD (B3).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Env {
    Prod,
    /// An explicit non-production tag (staging, lab, a custom tag), lower-case.
    Other(String),
    /// No environment set (imported sessions, most of all): treated as PROD by every rule.
    Unset,
}

impl Env {
    /// From a saved session's `environment` field.
    pub fn from_tag(tag: Option<&str>) -> Env {
        match tag.map(str::trim).filter(|t| !t.is_empty()) {
            None => Env::Unset,
            // The same words as myxterm_sessions::PROD_ALIASES (this crate doesn't depend on it).
            Some(t)
                if ["prod", "production", "prd", "live"]
                    .iter()
                    .any(|a| t.eq_ignore_ascii_case(a)) =>
            {
                Env::Prod
            }
            Some(t) => Env::Other(t.to_lowercase()),
        }
    }

    /// True for PROD and for untagged targets (B3).
    pub fn counts_as_prod(&self) -> bool {
        !matches!(self, Env::Other(_))
    }

    /// The plate text: `PROD`, the tag in capitals, or `ENV NOT SET`.
    pub fn plate(&self) -> String {
        match self {
            Env::Prod => "PROD".into(),
            Env::Other(t) => t.to_uppercase(),
            Env::Unset => "ENV NOT SET".into(),
        }
    }
}

/// Where a command goes: the resolved address as written in the session (no DNS here), port and login user.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
pub struct Endpoint {
    pub host: String,
    pub port: u16,
    pub user: String,
}

impl Endpoint {
    pub fn new(host: impl Into<String>, port: u16, user: impl Into<String>) -> Endpoint {
        Endpoint {
            host: host.into(),
            port,
            user: user.into(),
        }
    }

    /// `user@host:port`, always with the port (B1: rows are told apart by address).
    pub fn display(&self) -> String {
        if self.host.contains(':') {
            format!("{}@[{}]:{}", self.user, self.host, self.port)
        } else {
            format!("{}@{}:{}", self.user, self.host, self.port)
        }
    }

    fn key(&self) -> EndpointKey {
        (self.host.to_ascii_lowercase(), self.port, self.user.clone())
    }
}

/// The one way a hop authenticates (B5): nothing else is tried, and nothing is asked during the run.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
#[serde(tag = "method", rename_all = "snake_case")]
pub enum AuthPlan {
    /// Keys held by the SSH agent.
    Agent,
    /// These private key files, unencrypted (a passphrase-protected key fails that host; it is never asked for).
    KeyFiles { files: Vec<PathBuf> },
    /// A saved credential's password from the keychain, released only to this target hop (never to a jump host).
    StoredPassword { credential: String, label: String },
}

impl AuthPlan {
    /// How the Preview row says it.
    pub fn describe(&self) -> String {
        match self {
            AuthPlan::Agent => "SSH agent".into(),
            AuthPlan::KeyFiles { files } => match files.as_slice() {
                [one] => format!("key {}", one.display()),
                many => format!("{} key files", many.len()),
            },
            AuthPlan::StoredPassword { label, .. } => format!("saved password \"{label}\""),
        }
    }
}

/// One jump host of a target's chain.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
pub struct HopPlan {
    pub endpoint: Endpoint,
    pub auth: AuthPlan,
}

/// A saved session resolved for running.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
pub struct Resolved {
    pub endpoint: Endpoint,
    /// Nearest first.
    pub jumps: Vec<HopPlan>,
    pub auth: AuthPlan,
    /// The user certificates the session chose (SSH-006), for a key of `auth`. The target's only.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub certificates: Vec<PathBuf>,
}

/// Why a selected session is not a target. Excluded rows stay in the Preview and in the results (B7).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
#[serde(tag = "reason", content = "detail", rename_all = "snake_case")]
pub enum Exclusion {
    /// Not an SSH session (serial, RDP, local shell …).
    NotSsh(String),
    /// Opens with the system OpenSSH client; v1 runs on the built-in engine only (B6).
    SystemEngine,
    /// Would need an interactive sign-in (no agent, no key file, no saved password; a locked credential store).
    NeedsSignIn(String),
    /// The session can't be turned into a connection (bad host, missing user …).
    Invalid(String),
    /// Same endpoint, user and jump chain as another selected session: it runs once (B1).
    Duplicate { of: String },
    /// Removed from the Preview by the user.
    Removed,
    /// A PROD (or untagged) target whose tick was left off (UI_SPEC §5: excluded unless ticked).
    ProdNotTicked,
    /// Beyond [`MAX_TARGETS`].
    TooMany,
}

impl Exclusion {
    pub fn reason(&self) -> String {
        match self {
            Exclusion::NotSsh(kind) => format!("not an SSH session ({kind})"),
            Exclusion::SystemEngine => "uses the system OpenSSH client: not supported in this version (turn on \"Built-in SSH engine\" for the session)".into(),
            Exclusion::NeedsSignIn(why) => format!("needs sign-in: {why}"),
            Exclusion::Invalid(why) => format!("can't connect: {why}"),
            Exclusion::Duplicate { of } => format!("same host, user and route as \"{of}\": runs once"),
            Exclusion::Removed => "removed from this run".into(),
            Exclusion::ProdNotTicked => "PROD, not ticked".into(),
            Exclusion::TooMany => format!("more than {MAX_TARGETS} targets"),
        }
    }
}

/// What the app gives for each selected session.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
pub struct Candidate {
    pub session_id: String,
    pub name: String,
    pub folder: Vec<String>,
    pub env: Env,
    pub resolved: Result<Resolved, Exclusion>,
}

/// One frozen target. `id` is its index in [`RunPlan::targets`] and never changes for the life of the plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Target {
    pub id: usize,
    pub session_id: String,
    pub name: String,
    pub folder: Vec<String>,
    pub env: Env,
    pub endpoint: Endpoint,
    pub jumps: Vec<HopPlan>,
    pub auth: AuthPlan,
    /// See [`Resolved::certificates`].
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub certificates: Vec<PathBuf>,
    /// Other selected sessions with the same endpoint, user and route, folded into this target (shown as a note).
    pub also: Vec<String>,
    /// Session ids of those folded sessions (removing the target removes them too, C4).
    #[serde(skip)]
    pub folded: Vec<String>,
}

impl Target {
    /// The jump chain as `ops@bastion:22 › …`, empty for a direct connection.
    pub fn route(&self) -> String {
        self.jumps
            .iter()
            .map(|h| h.endpoint.display())
            .collect::<Vec<_>>()
            .join(" \u{203A} ")
    }
}

/// A selected session that is not a target, with the reason.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ExcludedRow {
    pub session_id: String,
    pub name: String,
    pub env: Env,
    pub endpoint: Option<Endpoint>,
    pub reason: Exclusion,
}

/// The immutable plan of one run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunPlan {
    pub run_id: String,
    /// The exact command bytes sent to every host.
    pub command: String,
    pub targets: Vec<Target>,
    pub excluded: Vec<ExcludedRow>,
    /// What the plan was built from, to detect later edits.
    source: Vec<Candidate>,
}

impl RunPlan {
    /// Freezes `candidates` (in the order given) into a plan. Targets are ordered PROD first, then untagged, then the
    /// rest, each by name and address (S3: the risky rows lead); their ids follow that order.
    pub fn build(
        run_id: impl Into<String>,
        command: impl Into<String>,
        candidates: Vec<Candidate>,
    ) -> RunPlan {
        let mut targets: Vec<Target> = Vec::new();
        let mut excluded = Vec::new();
        let mut seen: Vec<(EndpointKey, Vec<EndpointKey>, usize)> = Vec::new();
        for c in &candidates {
            match &c.resolved {
                Err(reason) => excluded.push(ExcludedRow {
                    session_id: c.session_id.clone(),
                    name: c.name.clone(),
                    env: c.env.clone(),
                    endpoint: None,
                    reason: reason.clone(),
                }),
                Ok(r) => {
                    let key = r.endpoint.key();
                    let route: Vec<_> = r.jumps.iter().map(|h| h.endpoint.key()).collect();
                    if let Some((_, _, i)) = seen.iter().find(|(k, j, _)| *k == key && *j == route)
                    {
                        let first = &mut targets[*i];
                        first.also.push(c.name.clone());
                        first.folded.push(c.session_id.clone());
                        excluded.push(ExcludedRow {
                            session_id: c.session_id.clone(),
                            name: c.name.clone(),
                            env: c.env.clone(),
                            endpoint: Some(r.endpoint.clone()),
                            reason: Exclusion::Duplicate {
                                of: first.name.clone(),
                            },
                        });
                        // The stricter environment wins for the folded target (a PROD duplicate makes it PROD).
                        if c.env.counts_as_prod() && !first.env.counts_as_prod() {
                            first.env = c.env.clone();
                        }
                        continue;
                    }
                    if targets.len() >= MAX_TARGETS {
                        excluded.push(ExcludedRow {
                            session_id: c.session_id.clone(),
                            name: c.name.clone(),
                            env: c.env.clone(),
                            endpoint: Some(r.endpoint.clone()),
                            reason: Exclusion::TooMany,
                        });
                        continue;
                    }
                    seen.push((key, route, targets.len()));
                    targets.push(Target {
                        id: 0,
                        session_id: c.session_id.clone(),
                        name: c.name.clone(),
                        folder: c.folder.clone(),
                        env: c.env.clone(),
                        endpoint: r.endpoint.clone(),
                        jumps: r.jumps.clone(),
                        auth: r.auth.clone(),
                        certificates: r.certificates.clone(),
                        also: Vec::new(),
                        folded: Vec::new(),
                    });
                }
            }
        }
        let rank = |e: &Env| match e {
            Env::Prod => 0,
            Env::Unset => 1,
            Env::Other(_) => 2,
        };
        targets.sort_by(|a, b| {
            (rank(&a.env), a.name.to_lowercase(), a.endpoint.display()).cmp(&(
                rank(&b.env),
                b.name.to_lowercase(),
                b.endpoint.display(),
            ))
        });
        for (i, t) in targets.iter_mut().enumerate() {
            t.id = i;
        }
        RunPlan {
            run_id: run_id.into(),
            command: command.into(),
            targets,
            excluded,
            source: candidates,
        }
    }

    /// The same plan without target `id` (moved to the excluded rows as removed). Removing never adds anything (S3).
    /// Target ids are renumbered; the caller (the flow) resets every per-target choice.
    pub fn without(&self, id: usize) -> RunPlan {
        let mut source = self.source.clone();
        if let Some(t) = self.targets.get(id) {
            // The target and every session folded into it: the host is gone from the run, under any name (C4).
            for c in source.iter_mut() {
                if c.session_id == t.session_id || t.folded.contains(&c.session_id) {
                    c.resolved = Err(Exclusion::Removed);
                }
            }
        }
        RunPlan::build(self.run_id.clone(), self.command.clone(), source)
    }

    /// The selected session ids (targets, duplicates and exclusions), for re-resolving before an advance.
    pub fn session_ids(&self) -> Vec<String> {
        self.source.iter().map(|c| c.session_id.clone()).collect()
    }

    /// How many selected sessions resolve differently now than at Preview (edited, deleted, re-imported, moved, or a
    /// new environment). Rows removed by the user in the Preview are compared as removed.
    pub fn changed_since(&self, fresh: &[Candidate]) -> usize {
        self.source
            .iter()
            .filter(|old| {
                if old.resolved == Err(Exclusion::Removed) {
                    return false;
                }
                match fresh.iter().find(|f| f.session_id == old.session_id) {
                    None => true,
                    Some(f) => f != *old,
                }
            })
            .count()
    }

    /// Targets that count as PROD (B3: untagged included).
    pub fn prod_count(&self) -> usize {
        self.targets
            .iter()
            .filter(|t| t.env.counts_as_prod())
            .count()
    }

    /// Every selected session: targets plus excluded rows.
    pub fn selected_count(&self) -> usize {
        self.targets.len() + self.excluded.len()
    }

    /// True when no target is PROD or untagged: only then may the canary be skipped (B3).
    pub fn all_explicitly_non_prod(&self) -> bool {
        self.targets.iter().all(|t| !t.env.counts_as_prod())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) fn cand(id: &str, host: &str, user: &str, env: Option<&str>) -> Candidate {
        Candidate {
            session_id: id.into(),
            name: id.into(),
            folder: vec![],
            env: Env::from_tag(env),
            resolved: Ok(Resolved {
                endpoint: Endpoint::new(host, 22, user),
                jumps: vec![],
                auth: AuthPlan::Agent,
                certificates: vec![],
            }),
        }
    }

    #[test]
    fn untagged_counts_as_prod() {
        assert!(Env::from_tag(None).counts_as_prod());
        assert!(Env::from_tag(Some("  ")).counts_as_prod());
        assert!(Env::from_tag(Some("PROD")).counts_as_prod());
        assert!(Env::from_tag(Some("production")).counts_as_prod());
        assert!(Env::from_tag(Some("PRD")).counts_as_prod());
        assert!(Env::from_tag(Some(" live ")).counts_as_prod());
        assert!(!Env::from_tag(Some("qa")).counts_as_prod());
        assert!(!Env::from_tag(Some("lab")).counts_as_prod());
        assert_eq!(Env::from_tag(None).plate(), "ENV NOT SET");
        let p = RunPlan::build(
            "r",
            "uptime",
            vec![
                cand("a", "h1", "u", Some("lab")),
                cand("b", "h2", "u", None),
            ],
        );
        assert_eq!(p.prod_count(), 1);
        assert!(!p.all_explicitly_non_prod());
    }

    #[test]
    fn duplicates_fold_into_one_target_and_keep_the_stricter_environment() {
        let mut dup = cand("b", "H1", "u", Some("prod"));
        dup.name = "b-alias".into();
        let p = RunPlan::build(
            "r",
            "uptime",
            vec![
                cand("a", "h1", "u", Some("lab")),
                dup,
                cand("c", "h1", "root", Some("lab")),
            ],
        );
        assert_eq!(
            p.targets.len(),
            2,
            "same endpoint+user runs once; another user is another target"
        );
        let a = p.targets.iter().find(|t| t.name == "a").unwrap();
        assert_eq!(a.also, vec!["b-alias".to_string()]);
        assert_eq!(a.env, Env::Prod);
        assert!(matches!(&p.excluded[0].reason, Exclusion::Duplicate { of } if of == "a"));
        // The same address behind different jump hosts is not folded (private address reuse across sites).
        let mut via = cand("d", "h1", "u", Some("lab"));
        if let Ok(r) = &mut via.resolved {
            r.jumps.push(HopPlan {
                endpoint: Endpoint::new("bastion", 22, "ops"),
                auth: AuthPlan::Agent,
            });
        }
        let p = RunPlan::build("r", "x", vec![cand("a", "h1", "u", Some("lab")), via]);
        assert_eq!(p.targets.len(), 2);
    }

    #[test]
    fn plan_is_frozen_and_detects_edits_deletes_and_moves() {
        let cands = vec![
            cand("a", "h1", "u", Some("lab")),
            cand("b", "h2", "u", Some("lab")),
        ];
        let p = RunPlan::build("r", "uptime", cands.clone());
        assert_eq!(p.changed_since(&cands), 0);
        // Edited address.
        let mut edited = cands.clone();
        if let Ok(r) = &mut edited[0].resolved {
            r.endpoint.host = "h9".into();
        }
        assert_eq!(p.changed_since(&edited), 1);
        // The plan itself did not follow.
        assert_eq!(
            p.targets
                .iter()
                .find(|t| t.name == "a")
                .unwrap()
                .endpoint
                .host,
            "h1"
        );
        // Deleted.
        assert_eq!(p.changed_since(&cands[1..]), 1);
        // Moved to another folder, or retagged.
        let mut moved = cands.clone();
        moved[1].folder = vec!["Other".into()];
        moved[0].env = Env::Prod;
        assert_eq!(p.changed_since(&moved), 2);
    }

    #[test]
    fn removing_a_row_never_adds_and_is_not_a_change() {
        let cands = vec![
            cand("a", "h1", "u", Some("lab")),
            cand("b", "h2", "u", Some("lab")),
        ];
        let p = RunPlan::build("r", "uptime", cands.clone()).without(0);
        assert_eq!(p.targets.len(), 1);
        assert_eq!(p.excluded[0].reason, Exclusion::Removed);
        assert_eq!(p.changed_since(&cands), 0);
        assert_eq!(p.selected_count(), 2);
    }

    /// C4: removing a target that was selected twice removes the host, never re-adds it under its other name.
    #[test]
    fn removing_a_folded_target_removes_every_name_for_it() {
        let mut alias = cand("b", "H1", "u", Some("lab"));
        alias.name = "b-alias".into();
        let cands = vec![
            cand("a", "h1", "u", Some("lab")),
            alias,
            cand("c", "h2", "u", Some("lab")),
        ];
        let p = RunPlan::build("r", "uptime", cands.clone());
        assert_eq!(p.targets.len(), 2);
        let a = p.targets.iter().find(|t| t.name == "a").unwrap().id;
        let q = p.without(a);
        assert_eq!(q.targets.len(), 1);
        assert_eq!(q.targets[0].name, "c");
        assert!(
            q.targets
                .iter()
                .all(|t| t.endpoint.host.to_lowercase() != "h1")
        );
        assert_eq!(
            q.excluded
                .iter()
                .filter(|e| e.reason == Exclusion::Removed)
                .count(),
            2
        );
        assert_eq!(q.changed_since(&cands), 0);
    }

    #[test]
    fn order_puts_prod_and_unset_first_and_caps_targets() {
        let p = RunPlan::build(
            "r",
            "x",
            vec![
                cand("z-lab", "h1", "u", Some("lab")),
                cand("y-unset", "h2", "u", None),
                cand("x-prod", "h3", "u", Some("prod")),
            ],
        );
        let names: Vec<_> = p.targets.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, ["x-prod", "y-unset", "z-lab"]);
        assert_eq!(p.targets[2].id, 2);
        let many: Vec<_> = (0..MAX_TARGETS + 3)
            .map(|i| cand(&format!("s{i}"), &format!("h{i}"), "u", Some("lab")))
            .collect();
        let p = RunPlan::build("r", "x", many);
        assert_eq!(p.targets.len(), MAX_TARGETS);
        assert_eq!(
            p.excluded
                .iter()
                .filter(|e| e.reason == Exclusion::TooMany)
                .count(),
            3
        );
    }

    #[test]
    fn endpoints_always_show_the_port() {
        assert_eq!(Endpoint::new("db", 22, "root").display(), "root@db:22");
        assert_eq!(
            Endpoint::new("2001:db8::1", 2222, "u").display(),
            "u@[2001:db8::1]:2222"
        );
    }
}
