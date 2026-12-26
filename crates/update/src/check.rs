//! One update check (feature `checker`): try the sources in order, verify the signature, check freshness and the
//! channel, compare versions. Plus the download of the chosen artifact.
//!
//! The app runs it in three steps so the attempt is persisted before any packet leaves:
//! [`begin`] (UI thread: gate + stamp, returns the [`Permit`]) → [`check`] (worker thread) → [`finish`] (UI thread).

use crate::keys::Anchors;
use crate::metadata::{Channel, Target};
use crate::net::{Client, NetError};
use crate::schedule::{self, Environment, Gate, Permit, Trigger};
use crate::source::{self, Policy, Source};
use crate::state::{LastResult, SavedOffer, State};
use crate::target::{self, Arch, InstallKind, Method, Os};
use crate::url::HttpsUrl;
use crate::verify::{self, Freshness, KeyRecord, KeyState, Verified, VerifyError};
use crate::version::{self, Version};
use crate::{METADATA_MAX, SIGNATURE_MAX, Secs};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

/// What a check needs to know about this copy.
#[derive(Debug, Clone)]
pub struct Context {
    pub installed: Version,
    pub os: Os,
    pub arch: Arch,
    pub kind: InstallKind,
    pub anchors: Anchors,
    pub policy: Policy,
    pub previews: bool,
}

/// A verified, newer release for this copy.
#[derive(Debug, Clone)]
pub struct Found {
    pub verified: Verified,
    pub metadata: Vec<u8>,
    pub signature: String,
    /// Host the metadata came from.
    pub source: String,
    pub target_id: Option<String>,
    /// This version failed to start on this computer and was rolled back. Still reported (a security release must
    /// not disappear), but installing it again takes an explicit "Try again".
    pub failed_here: bool,
}

impl Found {
    pub fn version(&self) -> &Version {
        &self.verified.release.version
    }

    pub fn target(&self) -> Option<&Target> {
        target::select(&self.verified.release, self.target_id.as_deref())
    }

    pub fn method(&self, kind: &InstallKind) -> Method {
        target::method(kind, self.target())
    }

    /// Where to download the target from, and the hosts that download may touch, decided from the **current**
    /// policy (not from where the offer was found: an offer saved before a restart, or before the admin added a
    /// mirror, must not reach the internet). With a mirror configured the file comes from the mirror's folder under
    /// its release name, or not at all; without one only from this repository's GitHub releases.
    pub fn download_url(&self, policy: &Policy) -> Result<(HttpsUrl, Vec<String>), String> {
        let t = self
            .target()
            .ok_or("the release has no download for this system")?;
        let name = t.url.file_name().ok_or("the release names no plain file")?;
        if !policy.mirrors.is_empty() {
            let mirrors: Vec<HttpsUrl> = policy
                .mirrors
                .iter()
                .filter_map(|m| source::mirror_metadata_url(m).ok())
                .collect();
            let base = mirrors
                .iter()
                .find(|m| m.host() == self.source)
                .or(mirrors.first())
                .ok_or("the update mirror address in the policy is invalid")?
                .to_string();
            let dir = &base[..base.rfind('/').ok_or("invalid mirror address")? + 1];
            let url = HttpsUrl::parse(&format!("{dir}{name}"))?;
            let host = url.host().to_string();
            return Ok((url, vec![host]));
        }
        let prefix = format!("/{}/releases/download/", source::REPO);
        if t.url.host() != "github.com"
            || t.url.port() != 443
            || !t.url.target().starts_with(&prefix)
        {
            return Err("the release's download address is not a MyXterm release on GitHub".into());
        }
        Ok((
            t.url.clone(),
            source::GITHUB_HOSTS.iter().map(|h| h.to_string()).collect(),
        ))
    }
}

/// Why a check didn't produce an answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    /// Mirror mode with no usable mirror URL.
    NoSource,
    /// Every source failed; the last error.
    Network { source: String, error: NetError },
    /// Signed data was rejected: "Do not install from this source." (the attention state).
    Rejected { source: String, error: VerifyError },
    /// The newest metadata is past `expires`: can't confirm it's current.
    Expired { source: String },
    /// The clock is earlier than the signing date.
    ClockWrong { source: String },
    /// Signed and fresh, but older than metadata already seen: a replayed, superseded file.
    Older { source: String },
}

impl Failure {
    /// The "Update check needs attention" state (shown even after automatic checks): signed data refused, expired
    /// or older than already seen, or a clock that makes it unverifiable. Network failures are not.
    pub fn needs_attention(&self) -> bool {
        matches!(
            self,
            Failure::Rejected { .. }
                | Failure::Older { .. }
                | Failure::Expired { .. }
                | Failure::ClockWrong { .. }
        )
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Failure::NoSource => write!(f, "No update source is configured that can be reached."),
            Failure::Network { source, error } => write!(f, "{source}: {error}"),
            Failure::Rejected { source, error } => {
                write!(f, "{source}: {error}. Do not install from this source.")
            }
            Failure::Expired { source } => write!(
                f,
                "{source}: the update information is older than its validity, so it can't confirm this is the newest version."
            ),
            Failure::ClockWrong { source } => write!(
                f,
                "{source}: the system clock looks wrong (earlier than the update's signing date)."
            ),
            Failure::Older { source } => write!(
                f,
                "{source} serves older update information than already seen here. Do not install from this source."
            ),
        }
    }
}

/// The result of one check.
#[derive(Debug, Clone)]
pub enum Outcome {
    UpToDate {
        latest: Version,
        /// This copy's version (for the wording: "MyXterm 0.1.0-rc.5 is up to date").
        installed: Version,
        source: String,
        /// Root-signed key rotation accepted in this file: persist it even though nothing is offered.
        key_state: Option<KeyState>,
        /// [`crate::metadata::Release::x_server_stop`] of this file: holds although nothing is offered.
        x_server_stop: Option<u32>,
        /// The verified signing date (for "newest seen").
        date: Secs,
    },
    /// Every public source answered "not found": nothing is published on the channel this copy follows (today: no
    /// stable release yet, BUG-059). An answer, not a failure: no backoff, no error line. Never used in mirror mode,
    /// where a missing file is the administrator's to fix and stays a failure.
    NothingPublished {
        installed: Version,
        /// Pre-releases were looked for too.
        previews: bool,
    },
    Available(Box<Found>),
    Failed(Failure),
}

/// The "Last check" line of a found update (also how [`forget_installed_offer`] recognises it).
pub fn available_text(v: &Version) -> String {
    format!("{v} is available. Verified.")
}

/// The "Last check" line when nothing newer was found (DES-002 §5.3: "1.2.4 is the latest").
pub fn up_to_date_text(installed: &Version, latest: &Version) -> String {
    if version::is_unversioned(installed) {
        return format!(
            "This build ({installed}) is not a release, so no release is offered to it. The newest release is {latest}. Verified."
        );
    }
    match version::compare(installed, latest) {
        std::cmp::Ordering::Less => {
            format!("MyXterm {installed} is up to date (newest release: {latest}). Verified.")
        }
        _ => format!("MyXterm {installed} is up to date. Verified."),
    }
}

/// The "Last check" line when no source has update information (BUG-059): calm, never "not found".
pub fn nothing_published_text(installed: &Version, previews: bool) -> String {
    if previews {
        format!("MyXterm {installed} is up to date: no release is published yet.")
    } else if version::is_prerelease(installed) || version::is_unversioned(installed) {
        "No stable release yet. Release candidates come with Include preview builds.".into()
    } else {
        format!("You have the newest stable release ({installed}).")
    }
}

impl Outcome {
    /// What verified, fresh metadata says about our X server; the outer `None`: there was no such metadata.
    pub fn x_server_stop(&self) -> Option<Option<u32>> {
        match self {
            Outcome::UpToDate { x_server_stop, .. } => Some(*x_server_stop),
            Outcome::Available(f) => Some(f.verified.release.x_server_stop),
            Outcome::NothingPublished { .. } | Outcome::Failed(_) => None,
        }
    }

    /// A key rotation to remember, whatever the outcome.
    pub fn key_state(&self) -> Option<&KeyState> {
        match self {
            Outcome::UpToDate { key_state, .. } => key_state.as_ref(),
            Outcome::Available(f) => f.verified.new_key_state.as_ref(),
            Outcome::NothingPublished { .. } | Outcome::Failed(_) => None,
        }
    }
}

/// Judges signed bytes (fresh from the network or saved in the state).
pub fn evaluate(
    metadata: &[u8],
    signature: &str,
    source: &str,
    ctx: &Context,
    state: &State,
    now: Secs,
) -> Outcome {
    let v = match verify::verify(metadata, Some(signature), &ctx.anchors, &state.keys) {
        Ok(v) => v,
        Err(error) => {
            return Outcome::Failed(Failure::Rejected {
                source: source.into(),
                error,
            });
        }
    };
    match verify::freshness(&v.release, now) {
        Freshness::Fresh => {}
        Freshness::Expired => {
            return Outcome::Failed(Failure::Expired {
                source: source.into(),
            });
        }
        Freshness::ClockBehind => {
            return Outcome::Failed(Failure::ClockWrong {
                source: source.into(),
            });
        }
    }
    if let Some((seen, _)) = &state.newest_seen
        && v.release.date < *seen
    {
        return Outcome::Failed(Failure::Older {
            source: source.into(),
        });
    }
    let channel_ok = v.release.channel == Channel::Stable || ctx.previews;
    // Never a downgrade, and nothing for a build that is not a release (BUG-065: a per-commit `0.0.0-dev` build is
    // usually newer than every release, whatever SemVer says).
    let newer = version::is_update(&ctx.installed, &v.release.version);
    if !channel_ok || !newer {
        return Outcome::UpToDate {
            latest: if channel_ok {
                v.release.version.clone()
            } else {
                ctx.installed.clone()
            },
            installed: ctx.installed.clone(),
            source: source.into(),
            key_state: v.new_key_state,
            x_server_stop: v.release.x_server_stop,
            date: v.release.date,
        };
    }
    let failed_here = state
        .decisions
        .failed
        .contains(&v.release.version.to_string());
    Outcome::Available(Box::new(Found {
        target_id: target::target_id(ctx.os, ctx.arch, &ctx.kind),
        verified: v,
        metadata: metadata.to_vec(),
        signature: signature.to_string(),
        source: source.into(),
        failed_here,
    }))
}

/// UI thread, before the request: the schedule's answer; when allowed, the attempt is stamped (persist `state`
/// before handing the permit to the worker).
pub fn begin(
    state: &mut State,
    env: Environment,
    trigger: Trigger,
    now: Secs,
) -> Result<Permit, Gate> {
    match schedule::gate(
        state.consent,
        state.frequency,
        &state.schedule,
        env,
        trigger,
        now,
    ) {
        Gate::Allowed(p) => {
            state.schedule.attempt(now, trigger);
            Ok(p)
        }
        other => Err(other),
    }
}

/// Worker thread: the network part.
///
/// Sources are tried in order. A signed answer from any of them ends the check. When none answers, the result is the
/// most telling failure, not merely the last one: a "not found" from a later fallback (the stable `latest.json`, the
/// website) must not hide why an earlier source failed (BUG-060: a failed release-list request to api.github.com was
/// reported as "github.com, myxterm.org: no update information there (not found)"). When every public source says
/// "not found", nothing is published on this channel: [`Outcome::NothingPublished`], not an error (BUG-059).
pub fn check(client: &Client, permit: &Permit, ctx: &Context, state: &State, now: Secs) -> Outcome {
    let plan = source::plan(&ctx.policy, ctx.previews);
    if plan.sources.is_empty() {
        return Outcome::Failed(Failure::NoSource);
    }
    // The first failure that is not "not found" (the informative one), if any.
    let mut first_error: Option<Failure> = None;
    let mut fail = |f: Failure| {
        let not_found = matches!(
            f,
            Failure::Network {
                error: NetError::NotFound,
                ..
            }
        );
        if !not_found && first_error.is_none() {
            first_error = Some(f);
        }
    };
    for src in &plan.sources {
        let label = src.label();
        let urls = match src {
            Source::Direct { metadata, .. } => {
                source::signature_url(metadata).map(|s| (metadata.clone(), s))
            }
            Source::GithubNewest => {
                let api = HttpsUrl::parse(source::GITHUB_RELEASES_API).expect("constant URL");
                let api_label = api.host().to_string();
                match client.get(permit, &api, &plan.allow, source::RELEASES_API_MAX) {
                    Ok(json) => match source::newest_from_api(&json) {
                        Ok(Some(pair)) => Ok(pair),
                        // No release with signed update data: "not found" on this source.
                        Ok(None) => continue,
                        Err(e) => {
                            fail(Failure::Network {
                                source: api_label,
                                error: NetError::BadResponse(e),
                            });
                            continue;
                        }
                    },
                    Err(error) => {
                        fail(Failure::Network {
                            source: api_label,
                            error,
                        });
                        continue;
                    }
                }
            }
        };
        let (meta_url, sig_url) = match urls {
            Ok(p) => p,
            Err(e) => {
                fail(Failure::Network {
                    source: label,
                    error: NetError::BadResponse(e),
                });
                continue;
            }
        };
        let fetched = client
            .get(permit, &meta_url, &plan.allow, METADATA_MAX)
            .and_then(|m| {
                let s = client.get(permit, &sig_url, &plan.allow, SIGNATURE_MAX)?;
                Ok((m, s))
            });
        match fetched {
            Ok((meta, sig)) => {
                let sig = String::from_utf8_lossy(&sig).into_owned();
                return evaluate(&meta, &sig, &label, ctx, state, now);
            }
            Err(error) => fail(Failure::Network {
                source: label,
                error,
            }),
        }
    }
    if let Some(f) = first_error {
        return Outcome::Failed(f);
    }
    // "Not found" everywhere.
    if !plan.mirror_only {
        return Outcome::NothingPublished {
            installed: ctx.installed.clone(),
            previews: ctx.previews && ctx.policy.allow_previews != Some(false),
        };
    }
    // A mirror without the files: name every mirror, not only the last one tried.
    let mut hosts: Vec<String> = plan.sources.iter().map(Source::label).collect();
    hosts.dedup();
    Outcome::Failed(Failure::Network {
        source: hosts.join(", "),
        error: NetError::NotFound,
    })
}

/// At start: a saved offer of a version this copy already is (or has passed) is dropped, and with it the "is
/// available" line of the last check that found it (BUG-061: after updating to 0.1.0-rc.5 the Updates page still said
/// "0.1.0-rc.5 is available" until the next check). The offer is only parsed here, not verified: dropping needs no
/// trust. Returns whether the state changed (the caller saves it).
pub fn forget_installed_offer(state: &mut State, installed: &Version) -> bool {
    let Some(offered) = state
        .offer
        .as_ref()
        .and_then(|o| crate::metadata::parse(o.metadata.as_bytes()).ok())
        .map(|r| r.version)
    else {
        return false;
    };
    if version::is_update(installed, &offered) {
        return false;
    }
    state.offer = None;
    if let Some(r) = state.last_result.as_mut()
        && r.text == available_text(&offered)
    {
        r.text = if version::compare(installed, &offered) == std::cmp::Ordering::Equal {
            format!("Found {offered}, which is now installed.")
        } else {
            format!("Found {offered}, which is not an update for this copy ({installed}).")
        };
    }
    true
}

/// UI thread, after the worker: record the result in the state (persist it afterwards).
pub fn finish(state: &mut State, outcome: &Outcome, now: Secs) {
    // A root-signed key rotation is remembered whatever else the check found (the app writes `keys.json` first).
    if let Some(k) = outcome.key_state() {
        state.keys = KeyRecord::Known(k.clone());
    }
    if let Some(said) = outcome.x_server_stop() {
        state.x_server = state.x_server.after(said);
    }
    let date = match outcome {
        Outcome::UpToDate { date, .. } => Some(*date),
        Outcome::Available(f) => Some(f.verified.release.date),
        Outcome::NothingPublished { .. } | Outcome::Failed(_) => None,
    };
    if let Some(d) = date
        && state.newest_seen.as_ref().is_none_or(|(s, _)| d > *s)
    {
        let v = match outcome {
            Outcome::UpToDate { latest, .. } => latest.to_string(),
            Outcome::Available(f) => f.version().to_string(),
            Outcome::NothingPublished { .. } | Outcome::Failed(_) => String::new(),
        };
        state.newest_seen = Some((d, v));
    }
    let (text, ok, source) = match outcome {
        Outcome::UpToDate {
            latest,
            installed,
            source,
            ..
        } => (up_to_date_text(installed, latest), true, source.clone()),
        Outcome::NothingPublished {
            installed,
            previews,
        } => (
            nothing_published_text(installed, *previews),
            true,
            String::new(),
        ),
        Outcome::Available(f) => (available_text(f.version()), true, f.source.clone()),
        Outcome::Failed(e) => (e.to_string(), false, String::new()),
    };
    if ok {
        state.schedule.succeeded(now);
    } else {
        state.schedule.failed();
    }
    match outcome {
        Outcome::Available(f) => {
            state.offer = Some(SavedOffer {
                metadata: String::from_utf8_lossy(&f.metadata).into_owned(),
                signature: f.signature.clone(),
                source: f.source.clone(),
                verified_at: now,
            });
        }
        Outcome::UpToDate { .. } | Outcome::NothingPublished { .. } => state.offer = None,
        Outcome::Failed(_) => {}
    }
    state.last_result = Some(LastResult {
        at: now,
        text,
        ok,
        source,
        attention: matches!(outcome, Outcome::Failed(f) if f.needs_attention()),
    });
}

/// The saved offer, re-verified (no network): what the indicator shows after a restart.
pub fn restore(state: &State, ctx: &Context, now: Secs) -> Option<Found> {
    let o = state.offer.as_ref()?;
    match evaluate(
        o.metadata.as_bytes(),
        &o.signature,
        &o.source,
        ctx,
        state,
        now,
    ) {
        Outcome::Available(f) => Some(*f),
        _ => None,
    }
}

/// Downloads and verifies the target of `found` into `dir`. `policy` is the policy in force now.
#[allow(clippy::too_many_arguments)]
pub fn download(
    client: &Client,
    permit: &Permit,
    found: &Found,
    policy: &Policy,
    dir: &Path,
    progress: &mut dyn FnMut(u64),
    cancel: &AtomicBool,
) -> Result<PathBuf, NetError> {
    let target = found
        .target()
        .ok_or_else(|| NetError::Url("no download for this system in the release".into()))?;
    let (url, allow) = found.download_url(policy).map_err(NetError::Url)?;
    client.download(permit, &url, &allow, target, dir, progress, cancel)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metadata::tests::sample;
    use crate::net::{Config, ProxyMode};
    use crate::schedule::{Consent, Frequency};
    use crate::testserver::{ProxyServer, Reply, Server};
    use crate::verify::tests::{World, world};
    use std::sync::Arc;
    use std::sync::atomic::AtomicUsize;
    use std::time::Duration;

    const NOW: Secs = 1_796_220_000; // 2026-12-02, inside the sample's validity

    fn ctx(w: &World, installed: &str, policy: Policy, previews: bool) -> Context {
        Context {
            installed: version::parse(installed).expect("v"),
            os: Os::Macos,
            arch: Arch::Arm64,
            kind: InstallKind::MacApp {
                bundle: "/Applications/MyXterm.app".into(),
            },
            anchors: w.anchors.clone(),
            policy,
            previews,
        }
    }

    fn client(s: &Server, proxy: ProxyMode) -> Client {
        Client::new(Config {
            tls: s.client_tls(),
            resolver: s.resolver(),
            proxy,
            timeout: Duration::from_secs(5),
            idle: Duration::from_secs(5),
            connects: Arc::new(AtomicUsize::new(0)),
        })
    }

    /// Serves signed metadata for `version` at every `latest.json` path, unless `route` answers first.
    fn signed_server(
        w: &World,
        version: &str,
        route: impl Fn(&str) -> Option<Reply> + Send + Sync + 'static,
    ) -> Server {
        let meta = sample(version, "stable");
        let sig = w.release.sign(meta.as_bytes());
        Server::start(move |r| {
            if let Some(reply) = route(&format!("{}{}", r.host, r.path)) {
                return reply;
            }
            if r.path.ends_with("latest.json") {
                Reply::ok(meta.clone().into_bytes())
            } else if r.path.ends_with("latest.json.minisig") {
                Reply::ok(sig.clone().into_bytes())
            } else {
                Reply::status(404)
            }
        })
    }

    #[test]
    fn a_newer_signed_release_is_available_and_recorded() {
        let w = world();
        let s = signed_server(&w, "1.3.0", |_| None);
        let c = client(&s, ProxyMode::Direct);
        let cx = ctx(&w, "1.2.4", Policy::default(), false);
        let mut st = State {
            consent: Consent::On,
            ..State::default()
        };
        let permit = begin(&mut st, Environment::default(), Trigger::Launch, NOW).expect("allowed");
        assert_eq!(
            st.schedule.last_attempt,
            Some(NOW),
            "stamped before the request"
        );
        let out = check(&c, &permit, &cx, &st, NOW);
        let Outcome::Available(found) = &out else {
            panic!("{out:?}");
        };
        assert_eq!(found.version().to_string(), "1.3.0");
        assert_eq!(found.target_id.as_deref(), Some("macos-arm64-app"));
        assert_eq!(found.method(&cx.kind), Method::SelfReplace);
        assert_eq!(found.source, "github.com");
        finish(&mut st, &out, NOW);
        assert_eq!(st.schedule.last_success, Some(NOW));
        assert!(st.last_result.as_ref().is_some_and(|r| r.ok));
        // After a restart the offer comes back from the state, re-verified, with no network.
        let n = s.requests().len();
        assert!(restore(&st, &cx, NOW + 60).is_some());
        assert_eq!(s.requests().len(), n);
        // A tampered saved offer is not restored.
        let mut bad = st.clone();
        if let Some(o) = bad.offer.as_mut() {
            o.metadata = o.metadata.replace("1.3.0", "9.9.9");
        }
        assert!(restore(&bad, &cx, NOW).is_none());
    }

    /// Owner report (2026-12-12): "Check now" while undecided finds the update, and only that. A manual check is
    /// consent for that one request; it never turns automatic checks on (the Updates page asks separately), and
    /// the next automatic check is still refused.
    #[test]
    fn a_manual_check_while_undecided_never_changes_consent() {
        let w = world();
        let s = signed_server(&w, "1.3.0", |_| None);
        let c = client(&s, ProxyMode::Direct);
        let cx = ctx(&w, "1.2.4", Policy::default(), false);
        let mut st = State::default();
        assert_eq!(st.consent, Consent::Undecided);
        let env = Environment::default();
        let permit = begin(&mut st, env, Trigger::Manual, NOW).expect("the user asked");
        let out = check(&c, &permit, &cx, &st, NOW);
        assert!(matches!(out, Outcome::Available(_)), "{out:?}");
        finish(&mut st, &out, NOW);
        assert_eq!(st.consent, Consent::Undecided, "still undecided");
        assert!(st.offer.is_some(), "the offer is kept");
        assert_eq!(st.frequency, Frequency::default());
        // A failed manual check doesn't either.
        let failed = Outcome::Failed(Failure::NoSource);
        finish(&mut st, &failed, NOW + 120);
        assert_eq!(st.consent, Consent::Undecided);
        // Nothing automatic follows from it.
        for t in [Trigger::Launch, Trigger::Timer] {
            assert!(
                matches!(
                    begin(&mut st, env, t, NOW + 30 * 86_400),
                    Err(Gate::Refused(_))
                ),
                "{t:?}"
            );
        }
    }

    #[test]
    fn downgrades_same_versions_and_wrong_channels_are_up_to_date() {
        let w = world();
        let s = signed_server(&w, "1.3.0", |_| None);
        let c = client(&s, ProxyMode::Direct);
        let st = State::default();
        for installed in ["1.3.0", "1.4.0", "1.3.0+local"] {
            let out = check(
                &c,
                &Permit::test(),
                &ctx(&w, installed, Policy::default(), false),
                &st,
                NOW,
            );
            assert!(
                matches!(out, Outcome::UpToDate { .. }),
                "{installed}: {out:?}"
            );
        }
        let meta = sample("1.4.0-rc.1", "preview");
        let sig = w.release.sign(meta.as_bytes());
        let stable_ctx = ctx(&w, "1.3.0", Policy::default(), false);
        assert!(matches!(
            evaluate(meta.as_bytes(), &sig, "x", &stable_ctx, &st, NOW),
            Outcome::UpToDate { .. }
        ));
        let preview_ctx = ctx(&w, "1.3.0", Policy::default(), true);
        assert!(matches!(
            evaluate(meta.as_bytes(), &sig, "x", &preview_ctx, &st, NOW),
            Outcome::Available(_)
        ));
        // A version that failed to start here is still reported (marked), so a security release can't vanish.
        let mut failed = State::default();
        failed.decisions.mark_failed("1.4.0-rc.1");
        let Outcome::Available(f) =
            evaluate(meta.as_bytes(), &sig, "x", &preview_ctx, &failed, NOW)
        else {
            panic!("a failed version is still reported");
        };
        assert!(f.failed_here);
    }

    /// SSH-018: a signed entry switches our X server off, whether an update is offered or not, on either channel; it
    /// holds without a network and through a restart; what isn't signed by us, or is old, says nothing.
    #[test]
    fn a_signed_entry_stops_the_x_server_and_nothing_unsigned_does() {
        use crate::xserver::{Stop, Stopped, load, save};
        let w = world();
        let meta = |stop: &str, channel: &str| {
            sample("1.3.0", channel).replacen(
                "\"schema\": 1,",
                &format!("\"schema\": 1, \"x_server\": {stop},"),
                1,
            )
        };
        let dir = tempfile::tempdir().expect("d");
        let file = dir.path().join("x-server-stop");
        for (installed, channel) in [
            ("1.2.4", "stable"),
            ("1.3.0", "stable"),
            ("1.2.4", "preview"),
        ] {
            let _ = std::fs::remove_file(&file);
            let cx = ctx(&w, installed, Policy::default(), false);
            let m = meta("{\"stop_up_to\": 2}", channel);
            let sig = w.release.sign(m.as_bytes());
            let mut st = State::default();

            let forged = crate::keys::tests::TestKey::new().sign(m.as_bytes());
            let out = evaluate(m.as_bytes(), &forged, "x", &cx, &st, NOW);
            finish(&mut st, &out, NOW);
            assert_eq!(st.x_server, Stop::None, "not our signature");
            let out = evaluate(m.as_bytes(), &sig, "x", &cx, &st, NOW + 200 * 86_400);
            finish(&mut st, &out, NOW);
            assert_eq!(st.x_server, Stop::None, "expired");

            let out = evaluate(m.as_bytes(), &sig, "x", &cx, &st, NOW);
            finish(&mut st, &out, NOW);
            save(&file, st.x_server).expect("save");
            // Later, offline: only the file is left.
            let known = load(&file);
            for build in [1, 2] {
                assert_eq!(known.may_start(build), Err(Stopped::BySignedNotice));
            }
            assert_eq!(known.may_start(3), Ok(()), "the fixed one");
            // The next file doesn't mention it: still off.
            let plain = sample("1.3.0", channel);
            let sig = w.release.sign(plain.as_bytes());
            let out = evaluate(plain.as_bytes(), &sig, "x", &cx, &st, NOW);
            finish(&mut st, &out, NOW);
            assert_eq!(st.x_server, Stop::UpTo(2));
        }
        for bad in [
            "{\"stop_up_to\": -1}",
            "{\"stop_up_to\": \"all\"}",
            "{}",
            "3",
        ] {
            assert!(
                crate::metadata::parse(meta(bad, "stable").as_bytes()).is_err(),
                "{bad}"
            );
        }
    }

    #[test]
    fn expired_metadata_and_a_wrong_clock_are_never_installable() {
        let w = world();
        let meta = sample("1.3.0", "stable");
        let sig = w.release.sign(meta.as_bytes());
        let cx = ctx(&w, "1.2.4", Policy::default(), false);
        let st = State::default();
        let r = crate::metadata::parse(meta.as_bytes()).expect("r");
        assert!(matches!(
            evaluate(meta.as_bytes(), &sig, "github.com", &cx, &st, r.expires + 1),
            Outcome::Failed(Failure::Expired { .. })
        ));
        assert!(matches!(
            evaluate(meta.as_bytes(), &sig, "github.com", &cx, &st, 1_000_000_000),
            Outcome::Failed(Failure::ClockWrong { .. })
        ));
    }

    #[test]
    fn a_bad_signature_stops_the_check_without_falling_back() {
        let w = world();
        let s = signed_server(&w, "1.3.0", |p| {
            p.starts_with("github.com/")
                .then(|| p.ends_with(".minisig"))
                .filter(|m| *m)
                .map(|_| {
                    Reply::ok(
                        crate::keys::tests::TestKey::new()
                            .sign(b"other")
                            .into_bytes(),
                    )
                })
        });
        let c = client(&s, ProxyMode::Direct);
        let out = check(
            &c,
            &Permit::test(),
            &ctx(&w, "1.2.4", Policy::default(), false),
            &State::default(),
            NOW,
        );
        assert!(
            matches!(out, Outcome::Failed(Failure::Rejected { .. })),
            "{out:?}"
        );
        assert!(out_text(&out).contains("Do not install from this source"));
        assert!(
            !s.resolved().contains(&"myxterm.org".to_string()),
            "no fallback after a signature failure"
        );
        // A missing signature file is rejected too (never "unsigned is fine").
        let s = signed_server(&w, "1.3.0", |p| {
            p.ends_with(".minisig").then(|| Reply::ok(Vec::new()))
        });
        let c = client(&s, ProxyMode::Direct);
        let out = check(
            &c,
            &Permit::test(),
            &ctx(&w, "1.2.4", Policy::default(), false),
            &State::default(),
            NOW,
        );
        assert!(matches!(
            out,
            Outcome::Failed(Failure::Rejected {
                error: VerifyError::MissingSignature,
                ..
            })
        ));
    }

    fn out_text(o: &Outcome) -> String {
        match o {
            Outcome::Failed(f) => f.to_string(),
            _ => String::new(),
        }
    }

    #[test]
    fn github_not_found_falls_back_to_the_website() {
        let w = world();
        let s = signed_server(&w, "1.3.0", |p| {
            p.starts_with("github.com/").then(|| Reply::status(404))
        });
        let c = client(&s, ProxyMode::Direct);
        let out = check(
            &c,
            &Permit::test(),
            &ctx(&w, "1.2.4", Policy::default(), false),
            &State::default(),
            NOW,
        );
        let Outcome::Available(f) = out else {
            panic!("{out:?}")
        };
        assert_eq!(f.source, "myxterm.org");
    }

    #[test]
    fn previews_use_the_newest_release_from_the_api() {
        let w = world();
        let meta = sample("1.4.0-rc.1", "preview");
        let sig = w.release.sign(meta.as_bytes());
        let api = r#"[{"tag_name":"v1.4.0-rc.1","draft":false,"prerelease":true,"assets":[
            {"name":"latest.json","browser_download_url":"https://github.com/adramelech/MyXterm/releases/download/v1.4.0-rc.1/latest.json"},
            {"name":"latest.json.minisig","browser_download_url":"https://github.com/adramelech/MyXterm/releases/download/v1.4.0-rc.1/latest.json.minisig"}]}]"#;
        let s = Server::start(move |r| match r.path.as_str() {
            "/repos/adramelech/MyXterm/releases" => Reply::chunked(api.as_bytes().to_vec()),
            p if p.ends_with("v1.4.0-rc.1/latest.json") => Reply::ok(meta.clone().into_bytes()),
            p if p.ends_with("v1.4.0-rc.1/latest.json.minisig") => {
                Reply::ok(sig.clone().into_bytes())
            }
            _ => Reply::status(404),
        });
        let c = client(&s, ProxyMode::Direct);
        let out = check(
            &c,
            &Permit::test(),
            &ctx(&w, "1.3.0", Policy::default(), true),
            &State::default(),
            NOW,
        );
        let Outcome::Available(f) = out else {
            panic!("{out:?}")
        };
        assert_eq!(f.version().to_string(), "1.4.0-rc.1");
        assert!(
            s.requests()
                .iter()
                .any(|r| r.starts_with("GET /repos/adramelech/MyXterm/releases HTTP/1.1"))
        );
    }

    /// Today's situation (BUG-051): only release candidates are published, each with signed `preview` metadata; the
    /// stable URLs answer 404; GitHub lists the releases by date with test builds in between.
    fn rc_only_server(w: &World) -> Server {
        let mut files = std::collections::HashMap::new();
        for rc in ["0.1.0-rc.2", "0.1.0-rc.3", "0.1.0-rc.4"] {
            let meta = sample(rc, "preview");
            let sig = w.release.sign(meta.as_bytes());
            files.insert(format!("v{rc}/latest.json"), meta.into_bytes());
            files.insert(format!("v{rc}/latest.json.minisig"), sig.into_bytes());
        }
        let entry = |tag: &str, signed: bool| {
            let base = format!("https://github.com/adramelech/MyXterm/releases/download/{tag}");
            let files = if signed {
                format!(
                    r#"{{"name":"latest.json","browser_download_url":"{base}/latest.json"}},{{"name":"latest.json.minisig","browser_download_url":"{base}/latest.json.minisig"}}"#
                )
            } else {
                format!(r#"{{"name":"x.tar.gz","browser_download_url":"{base}/x.tar.gz"}}"#)
            };
            format!(r#"{{"tag_name":"{tag}","draft":false,"prerelease":true,"assets":[{files}]}}"#)
        };
        // Deliberately not by version: rc.3 first, rc.4 after a test build.
        let api = format!(
            "[{},{},{},{}]",
            entry("v0.1.0-rc.3", true),
            entry("preview-1773c83", false),
            entry("v0.1.0-rc.4", true),
            entry("v0.1.0-rc.2", true)
        );
        Server::start(move |r| {
            if r.path == "/repos/adramelech/MyXterm/releases" {
                return Reply::chunked(api.clone().into_bytes());
            }
            match r.path.rsplit_once("/download/") {
                Some((_, file)) if files.contains_key(file) => Reply::ok(files[file].clone()),
                _ => Reply::status(404),
            }
        })
    }

    /// The context the app builds: "Include preview builds" in effect as the state and the policy decide.
    fn app_ctx(w: &World, installed: &str, policy: Policy, state: &State) -> Context {
        let v = version::parse(installed).expect("v");
        let previews = state.previews(&policy, &v);
        ctx(w, installed, policy, previews)
    }

    #[test]
    fn an_rc_install_with_default_settings_is_offered_the_next_rc() {
        let w = world();
        let s = rc_only_server(&w);
        let c = client(&s, ProxyMode::Direct);
        let st = State {
            consent: Consent::On,
            ..State::default()
        };
        let cx = app_ctx(&w, "0.1.0-rc.3", Policy::default(), &st);
        assert!(cx.previews, "untouched switch on an RC install");
        let out = check(&c, &Permit::test(), &cx, &st, NOW);
        let Outcome::Available(f) = &out else {
            panic!("{out:?}")
        };
        assert_eq!(
            f.version().to_string(),
            "0.1.0-rc.4",
            "the highest, not the first listed"
        );
        assert_eq!(f.source, "github.com");
        // Restored at the next launch, with no network.
        let mut after = st.clone();
        finish(&mut after, &out, NOW);
        let n = s.requests().len();
        assert!(restore(&after, &cx, NOW + 60).is_some());
        assert_eq!(s.requests().len(), n);

        // Never the installed version or an older one.
        for installed in ["0.1.0-rc.4", "0.1.0-rc.4+rebuild", "0.1.0"] {
            let out = check(
                &c,
                &Permit::test(),
                &app_ctx(&w, installed, Policy::default(), &st),
                &st,
                NOW,
            );
            assert!(
                !matches!(out, Outcome::Available(_)),
                "{installed}: {out:?}"
            );
        }
    }

    /// The day the first stable release ships: v0.1.0 (signed `stable` metadata, also behind the stable URL
    /// `releases/latest/download/latest.json`) is published after the release candidates, which stay listed.
    fn first_stable_server(w: &World) -> Server {
        release_server(
            w,
            &[
                ("0.1.0-rc.4", "preview"),
                ("0.1.0-rc.5", "preview"),
                ("0.1.0", "stable"),
            ],
            &[
                ("v0.1.0-rc.5", true),
                ("v0.1.0", false),
                ("v0.1.0-rc.4", true),
            ],
        )
    }

    /// The day after: v0.1.1 is published next to 0.1.0 and the release candidates. `versions` run oldest to
    /// newest, so the newest `stable` one is what the stable URL serves; `listed` is the releases API's answer.
    fn release_server(w: &World, versions: &[(&str, &str)], listed: &[(&str, bool)]) -> Server {
        let mut files = std::collections::HashMap::new();
        for &(v, channel) in versions {
            let meta = sample(v, channel);
            let sig = w.release.sign(meta.as_bytes());
            files.insert(format!("v{v}/latest.json"), meta.clone().into_bytes());
            files.insert(
                format!("v{v}/latest.json.minisig"),
                sig.clone().into_bytes(),
            );
            if channel == "stable" {
                files.insert("latest.json".into(), meta.into_bytes());
                files.insert("latest.json.minisig".into(), sig.into_bytes());
            }
        }
        let entry = |tag: &str, prerelease: bool| {
            let base = format!("https://github.com/adramelech/MyXterm/releases/download/{tag}");
            format!(
                r#"{{"tag_name":"{tag}","draft":false,"prerelease":{prerelease},"assets":[{{"name":"latest.json","browser_download_url":"{base}/latest.json"}},{{"name":"latest.json.minisig","browser_download_url":"{base}/latest.json.minisig"}}]}}"#
            )
        };
        let api = format!(
            "[{}]",
            listed
                .iter()
                .map(|&(tag, prerelease)| entry(tag, prerelease))
                .collect::<Vec<_>>()
                .join(",")
        );
        Server::start(move |r| {
            if r.path == "/repos/adramelech/MyXterm/releases" {
                return Reply::chunked(api.clone().into_bytes());
            }
            match r.path.rsplit_once("/download/") {
                Some((_, file)) if files.contains_key(file) => Reply::ok(files[file].clone()),
                _ => Reply::status(404),
            }
        })
    }

    /// 0.1.0 > 0.1.0-rc.N (SemVer): every release-candidate install is offered the first stable release, whether it
    /// follows pre-releases (default on an RC), has the switch off, or is locked off by policy. Once 0.1.0 is installed
    /// with the switch untouched it is a stable copy: no pre-release of 0.1.0 is ever offered to it.
    #[test]
    fn the_first_stable_release_reaches_every_release_candidate() {
        let w = world();
        let s = first_stable_server(&w);
        let c = client(&s, ProxyMode::Direct);
        let untouched = State {
            consent: Consent::On,
            ..State::default()
        };
        let mut off = untouched.clone();
        off.set_previews(false);
        let mut on = untouched.clone();
        on.set_previews(true);
        let locked = Policy {
            allow_previews: Some(false),
            ..Policy::default()
        };
        let cases = [
            (
                "rc.5, default",
                "0.1.0-rc.5",
                Policy::default(),
                &untouched,
                true,
            ),
            (
                "rc.4, default",
                "0.1.0-rc.4",
                Policy::default(),
                &untouched,
                true,
            ),
            (
                "rc.1, explicit off",
                "0.1.0-rc.1",
                Policy::default(),
                &off,
                false,
            ),
            (
                "rc.5, policy lock",
                "0.1.0-rc.5",
                locked.clone(),
                &on,
                false,
            ),
        ];
        for (name, installed, policy, st, previews) in cases {
            let cx = app_ctx(&w, installed, policy, st);
            assert_eq!(cx.previews, previews, "{name}");
            let out = check(&c, &Permit::test(), &cx, st, NOW);
            let Outcome::Available(f) = &out else {
                panic!("{name}: {out:?}")
            };
            assert_eq!(f.version().to_string(), "0.1.0", "{name}");
            assert_eq!(f.source, "github.com", "{name}");
        }
        // Installed 0.1.0: a stable copy, up to date on every channel.
        let stable = app_ctx(&w, "0.1.0", Policy::default(), &untouched);
        assert!(!stable.previews, "0.1.0 follows stable releases by default");
        for (name, cx, st) in [
            ("0.1.0, default", stable, &untouched),
            (
                "0.1.0, previews on",
                app_ctx(&w, "0.1.0", Policy::default(), &on),
                &on,
            ),
        ] {
            let out = check(&c, &Permit::test(), &cx, st, NOW);
            assert!(!matches!(out, Outcome::Available(_)), "{name}: {out:?}");
        }
    }

    /// 1.0.0 follows 0.1.5 directly: every 0.1.x copy is offered it, and an installed 1.0.0 never goes back.
    #[test]
    fn the_first_major_release_reaches_every_copy_before_it() {
        let w = world();
        let s = release_server(
            &w,
            &[
                ("0.1.3", "stable"),
                ("0.1.5", "stable"),
                ("1.0.0", "stable"),
            ],
            &[("v1.0.0", false), ("v0.1.5", false), ("v0.1.3", false)],
        );
        let c = client(&s, ProxyMode::Direct);
        let st = State {
            consent: Consent::On,
            ..State::default()
        };
        for installed in ["0.1.0", "0.1.3", "0.1.5", "1.0.0-rc.1"] {
            let cx = app_ctx(&w, installed, Policy::default(), &st);
            let out = check(&c, &Permit::test(), &cx, &st, NOW);
            let Outcome::Available(f) = &out else {
                panic!("{installed}: {out:?}")
            };
            assert_eq!(f.version().to_string(), "1.0.0", "{installed}");
        }
        let cx = app_ctx(&w, "1.0.0", Policy::default(), &st);
        let out = check(&c, &Permit::test(), &cx, &st, NOW);
        assert!(!matches!(out, Outcome::Available(_)), "{out:?}");
    }

    /// A patch release (0.1.1) after 0.1.0: every 0.1.0 copy and every release-candidate copy is offered it, with
    /// previews on, off or locked off by policy, and an installed 0.1.1 is up to date. A pre-release listed above it
    /// never reaches a stable copy.
    #[test]
    fn a_patch_release_reaches_stable_copies_and_release_candidates() {
        let w = world();
        let s = release_server(
            &w,
            &[
                ("0.1.0-rc.5", "preview"),
                ("0.1.0", "stable"),
                ("0.1.1", "stable"),
            ],
            &[("v0.1.1", false), ("v0.1.0", false), ("v0.1.0-rc.5", true)],
        );
        let c = client(&s, ProxyMode::Direct);
        let untouched = State {
            consent: Consent::On,
            ..State::default()
        };
        let mut off = untouched.clone();
        off.set_previews(false);
        let mut on = untouched.clone();
        on.set_previews(true);
        let locked = Policy {
            allow_previews: Some(false),
            ..Policy::default()
        };
        let cases = [
            ("0.1.0, default", "0.1.0", Policy::default(), &untouched),
            ("0.1.0, previews on", "0.1.0", Policy::default(), &on),
            ("0.1.0, previews off", "0.1.0", Policy::default(), &off),
            ("0.1.0, policy lock", "0.1.0", locked, &on),
            ("rc.5, default", "0.1.0-rc.5", Policy::default(), &untouched),
        ];
        for (name, installed, policy, st) in cases {
            let cx = app_ctx(&w, installed, policy, st);
            let out = check(&c, &Permit::test(), &cx, st, NOW);
            let Outcome::Available(f) = &out else {
                panic!("{name}: {out:?}")
            };
            assert_eq!(f.version().to_string(), "0.1.1", "{name}");
            assert_eq!(f.source, "github.com", "{name}");
        }
        for (name, st) in [("default", &untouched), ("previews on", &on)] {
            let cx = app_ctx(&w, "0.1.1", Policy::default(), st);
            let out = check(&c, &Permit::test(), &cx, st, NOW);
            assert!(
                !matches!(out, Outcome::Available(_)),
                "0.1.1, {name}: {out:?}"
            );
        }
    }

    #[test]
    fn explicit_off_the_policy_lock_and_stable_installs_get_no_pre_release() {
        let w = world();
        let s = rc_only_server(&w);
        let c = client(&s, ProxyMode::Direct);
        let mut off = State {
            consent: Consent::On,
            ..State::default()
        };
        off.set_previews(false);
        let locked = Policy {
            allow_previews: Some(false),
            ..Policy::default()
        };
        let mut on = off.clone();
        on.set_previews(true);
        let cases = [
            (
                "explicit off",
                app_ctx(&w, "0.1.0-rc.3", Policy::default(), &off),
                &off,
            ),
            (
                "policy lock",
                app_ctx(&w, "0.1.0-rc.3", locked.clone(), &on),
                &on,
            ),
            (
                "stable install, default",
                app_ctx(&w, "0.0.9", Policy::default(), &State::default()),
                &off,
            ),
        ];
        for (name, cx, st) in cases {
            assert!(!cx.previews, "{name}");
            let out = check(&c, &Permit::test(), &cx, st, NOW);
            assert!(!matches!(out, Outcome::Available(_)), "{name}: {out:?}");
        }
        assert!(
            !s.requests().iter().any(|r| r.contains("/releases HTTP")),
            "the release list is never read with previews off"
        );
    }

    /// The text a finished check leaves on the Updates page ("Last check").
    fn last_text(out: &Outcome) -> (String, bool) {
        let mut st = State::default();
        finish(&mut st, out, NOW);
        let r = st.last_result.expect("recorded");
        (r.text, r.ok)
    }

    /// BUG-059: no stable release exists yet (`releases/latest` and the website answer 404). An RC with "Include
    /// preview builds" off, and a stable copy, get a calm answer, not "no update information there (not found)".
    #[test]
    fn nothing_published_is_an_answer_not_a_not_found_error() {
        let w = world();
        let s = rc_only_server(&w);
        let c = client(&s, ProxyMode::Direct);
        let mut off = State {
            consent: Consent::On,
            ..State::default()
        };
        off.set_previews(false);
        let cx = app_ctx(&w, "0.1.0-rc.4", Policy::default(), &off);
        let out = check(&c, &Permit::test(), &cx, &off, NOW);
        assert!(
            matches!(
                out,
                Outcome::NothingPublished {
                    previews: false,
                    ..
                }
            ),
            "{out:?}"
        );
        let mut st = off.clone();
        finish(&mut st, &out, NOW);
        let r = st.last_result.as_ref().expect("recorded");
        assert_eq!(
            r.text,
            "No stable release yet. Release candidates come with Include preview builds."
        );
        assert!(r.ok && !r.attention);
        assert_eq!(st.schedule.last_success, Some(NOW), "an answer: no backoff");
        // A stable copy.
        let stable = app_ctx(&w, "0.0.9", Policy::default(), &State::default());
        let out = check(&c, &Permit::test(), &stable, &State::default(), NOW);
        assert_eq!(
            last_text(&out),
            (
                "You have the newest stable release (0.0.9).".to_string(),
                true
            )
        );
        // A mirror without the files is still the administrator's error, naming the mirror.
        let mirror = ctx(
            &w,
            "0.1.0-rc.4",
            Policy {
                mirrors: vec!["https://mirror.corp.test/myxterm/".into()],
                ..Policy::default()
            },
            false,
        );
        let out = check(&c, &Permit::test(), &mirror, &State::default(), NOW);
        assert!(
            matches!(&out, Outcome::Failed(Failure::Network { source, error: NetError::NotFound }) if source == "mirror.corp.test"),
            "{out:?}"
        );
    }

    /// BUG-060 (QA, RC5 with previews on): the newest RC is installed. With the release list readable it is "up to
    /// date"; when the release list fails (here: GitHub's rate limit), the check reports that failure, not the 404s
    /// of the stable `latest.json` and the website that are tried after it.
    #[test]
    fn the_newest_rc_is_up_to_date_and_a_failed_release_list_is_not_reported_as_not_found() {
        let w = world();
        let s = rc_only_server(&w);
        let c = client(&s, ProxyMode::Direct);
        let st = State {
            consent: Consent::On,
            ..State::default()
        };
        let cx = app_ctx(&w, "0.1.0-rc.4", Policy::default(), &st);
        assert!(cx.previews);
        let out = check(&c, &Permit::test(), &cx, &st, NOW);
        assert!(matches!(out, Outcome::UpToDate { .. }), "{out:?}");
        assert_eq!(
            last_text(&out),
            (
                "MyXterm 0.1.0-rc.4 is up to date. Verified.".to_string(),
                true
            )
        );

        // The release list is rate-limited (403 with X-RateLimit-Remaining: 0); the other URLs are 404 as today.
        let limited = Server::start(|r| {
            if r.path == "/repos/adramelech/MyXterm/releases" {
                Reply::status(403).header("X-RateLimit-Remaining", "0")
            } else {
                Reply::status(404)
            }
        });
        let c = client(&limited, ProxyMode::Direct);
        let out = check(&c, &Permit::test(), &cx, &st, NOW);
        let Outcome::Failed(f) = &out else {
            panic!("{out:?}")
        };
        assert_eq!(
            f,
            &Failure::Network {
                source: "api.github.com".into(),
                error: NetError::RateLimited
            }
        );
        let (text, ok) = last_text(&out);
        assert!(!ok);
        assert!(!text.contains("not found"), "{text}");
        assert!(text.starts_with("api.github.com: "), "{text}");
        // Every source was still tried (a stable release would have been found).
        let reqs = limited.requests();
        assert!(
            reqs.iter()
                .any(|r| r.contains("/releases/latest/download/latest.json"))
        );
        assert!(limited.resolved().iter().any(|h| h == "myxterm.org"));

        // Any other failure of the release list is reported the same way.
        let down = Server::start(|r| {
            if r.path == "/repos/adramelech/MyXterm/releases" {
                Reply::status(502)
            } else {
                Reply::status(404)
            }
        });
        let c = client(&down, ProxyMode::Direct);
        let out = check(&c, &Permit::test(), &cx, &st, NOW);
        assert!(
            matches!(&out, Outcome::Failed(Failure::Network { source, error: NetError::Status(502) }) if source == "api.github.com"),
            "{out:?}"
        );
    }

    /// BUG-061: after the update is installed, the saved offer and its "is available" line go at the next start.
    #[test]
    fn an_offer_of_the_installed_version_is_forgotten_at_start() {
        let w = world();
        let s = rc_only_server(&w);
        let c = client(&s, ProxyMode::Direct);
        let mut st = State {
            consent: Consent::On,
            ..State::default()
        };
        let old = app_ctx(&w, "0.1.0-rc.3", Policy::default(), &st);
        let out = check(&c, &Permit::test(), &old, &st, NOW);
        finish(&mut st, &out, NOW);
        assert!(st.offer.is_some());
        let rc4 = version::parse("0.1.0-rc.4").expect("v");
        assert_eq!(
            st.last_result.as_ref().map(|r| r.text.as_str()),
            Some(available_text(&rc4).as_str())
        );
        // Still on rc.3: nothing changes.
        let mut same = st.clone();
        assert!(!forget_installed_offer(&mut same, &old.installed));
        assert_eq!(same, st);
        // Now rc.4 runs.
        let mut after = st.clone();
        assert!(forget_installed_offer(&mut after, &rc4));
        assert!(after.offer.is_none());
        let r = after.last_result.as_ref().expect("kept");
        assert_eq!(r.text, "Found 0.1.0-rc.4, which is now installed.");
        assert_eq!(r.at, NOW);
        assert!(!forget_installed_offer(&mut after, &rc4), "once");
        // A copy past the offer.
        let mut past = st.clone();
        assert!(forget_installed_offer(
            &mut past,
            &version::parse("0.1.0").expect("v")
        ));
        assert!(past.offer.is_none());
        // A last-check line about something else is left alone.
        let mut other = st.clone();
        if let Some(r) = other.last_result.as_mut() {
            r.text = "github.com: no answer in time".into();
        }
        assert!(forget_installed_offer(&mut other, &rc4));
        assert_eq!(
            other.last_result.as_ref().map(|r| r.text.as_str()),
            Some("github.com: no answer in time")
        );
    }

    /// BUG-065: a per-commit preview build (`0.0.0-dev+<commit>`) is never offered a release (it is usually newer
    /// than all of them), from the network or from a saved offer; the page names the newest release instead.
    #[test]
    fn a_per_commit_build_is_never_offered_a_release() {
        let w = world();
        let s = rc_only_server(&w);
        let c = client(&s, ProxyMode::Direct);
        let st = State {
            consent: Consent::On,
            ..State::default()
        };
        let dev = app_ctx(&w, "0.0.0-dev+ef426f8", Policy::default(), &st);
        let out = check(&c, &Permit::test(), &dev, &st, NOW);
        assert!(matches!(out, Outcome::UpToDate { .. }), "{out:?}");
        assert_eq!(
            last_text(&out).0,
            "This build (0.0.0-dev+ef426f8) is not a release, so no release is offered to it. The newest release is 0.1.0-rc.4. Verified."
        );
        // An offer saved by an older release copy in the same data folder.
        let rc3 = app_ctx(&w, "0.1.0-rc.3", Policy::default(), &st);
        let mut saved = st.clone();
        finish(&mut saved, &check(&c, &Permit::test(), &rc3, &st, NOW), NOW);
        assert!(restore(&saved, &rc3, NOW).is_some());
        assert!(restore(&saved, &dev, NOW).is_none());
        assert!(forget_installed_offer(&mut saved, &dev.installed));
        assert!(saved.offer.is_none());
    }

    #[test]
    fn an_unreachable_mirror_never_falls_back_to_the_public_internet() {
        let w = world();
        let s = signed_server(&w, "1.3.0", |p| {
            p.starts_with("mirror.corp.test")
                .then(|| Reply::status(503))
        });
        let c = client(&s, ProxyMode::Direct);
        let policy = Policy {
            mirrors: vec!["https://mirror.corp.test/myxterm/".into()],
            ..Policy::default()
        };
        let out = check(
            &c,
            &Permit::test(),
            &ctx(&w, "1.2.4", policy, true),
            &State::default(),
            NOW,
        );
        assert!(
            matches!(out, Outcome::Failed(Failure::Network { .. })),
            "{out:?}"
        );
        let hosts = s.resolved();
        assert!(!hosts.is_empty());
        assert!(hosts.iter().all(|h| h == "mirror.corp.test"), "{hosts:?}");
        // A mirror that works: downloads come from the mirror's folder, not the URLs in the file.
        let s = signed_server(&w, "1.3.0", |_| None);
        let c = client(&s, ProxyMode::Direct);
        let policy = Policy {
            mirrors: vec!["https://mirror.corp.test/myxterm/".into()],
            ..Policy::default()
        };
        let Outcome::Available(f) = check(
            &c,
            &Permit::test(),
            &ctx(&w, "1.2.4", policy, false),
            &State::default(),
            NOW,
        ) else {
            panic!("mirror check");
        };
        let (url, allow) = f.download_url(&cx_mirror_policy()).expect("url");
        assert_eq!(
            url.to_string(),
            "https://mirror.corp.test/myxterm/myxterm-macos-arm64-v1.3.0.zip"
        );
        assert_eq!(allow, ["mirror.corp.test"]);
        assert!(s.resolved().iter().all(|h| h == "mirror.corp.test"));
    }

    fn cx_mirror_policy() -> Policy {
        Policy {
            mirrors: vec!["https://mirror.corp.test/myxterm/".into()],
            ..Policy::default()
        }
    }

    /// B1: an offer found through the mirror, saved, and restored after a restart still downloads from the mirror;
    /// and an offer found on GitHub before the admin added a mirror downloads from the mirror too (or not at all).
    #[test]
    fn a_restored_offer_downloads_from_the_mirror_in_the_current_policy() {
        let w = world();
        let s = signed_server(&w, "1.3.0", |_| None);
        let c = client(&s, ProxyMode::Direct);
        let cx = ctx(&w, "1.2.4", cx_mirror_policy(), false);
        let mut st = State::default();
        let out = check(&c, &Permit::test(), &cx, &st, NOW);
        assert!(matches!(out, Outcome::Available(_)), "{out:?}");
        finish(&mut st, &out, NOW);
        let back = restore(&st, &cx, NOW + 60).expect("restored after a restart");
        let (url, allow) = back.download_url(&cx.policy).expect("url");
        assert_eq!(url.host(), "mirror.corp.test");
        assert_eq!(allow, ["mirror.corp.test"]);
        // Found on GitHub, then the policy gained a mirror.
        let s = signed_server(&w, "1.3.0", |_| None);
        let c = client(&s, ProxyMode::Direct);
        let open = ctx(&w, "1.2.4", Policy::default(), false);
        let Outcome::Available(f) = check(&c, &Permit::test(), &open, &State::default(), NOW)
        else {
            panic!("github check");
        };
        assert_eq!(
            f.download_url(&Policy::default()).expect("gh").0.host(),
            "github.com"
        );
        assert_eq!(
            f.download_url(&cx_mirror_policy())
                .expect("mirror")
                .0
                .host(),
            "mirror.corp.test"
        );
        // A mirror policy whose address is invalid: no download at all, never the internet.
        let typo = Policy {
            mirrors: vec!["htp://mirror".into()],
            ..Policy::default()
        };
        assert!(f.download_url(&typo).is_err());
    }

    /// M2: an up-to-date client still learns a root-signed key rotation, so the retired key stops working for it.
    #[test]
    fn a_rotation_is_remembered_even_when_nothing_is_offered() {
        let w = world();
        let next = crate::keys::tests::TestKey::new();
        let st_text = verify::rotation_statement(1, next.key().base64());
        let rot = w.root.sign(st_text.as_bytes());
        let meta = sample("1.3.0", "stable").replacen(
            "\"schema\": 1,",
            &format!(
                "\"schema\": 1, \"key_rotations\": [{{\"statement\":{},\"signature\":{}}}],",
                serde_json::to_string(&st_text).expect("s"),
                serde_json::to_string(&rot).expect("s")
            ),
            1,
        );
        let sig = next.sign(meta.as_bytes());
        let cx = ctx(&w, "1.3.0", Policy::default(), false); // already on the newest version
        let mut st = State::default();
        let out = evaluate(meta.as_bytes(), &sig, "github.com", &cx, &st, NOW);
        assert!(matches!(out, Outcome::UpToDate { .. }), "{out:?}");
        finish(&mut st, &out, NOW);
        assert!(matches!(st.keys, KeyRecord::Known(ref k) if k.seq == 1));
        // Later metadata signed by the retired key is refused.
        let plain = sample("1.3.1", "stable");
        let old = w.release.sign(plain.as_bytes());
        assert!(matches!(
            evaluate(plain.as_bytes(), &old, "github.com", &cx, &st, NOW),
            Outcome::Failed(Failure::Rejected {
                error: VerifyError::UnknownKey,
                ..
            })
        ));
    }

    /// Minor 1: once newer signed metadata was seen, an older (replayed) file is refused, not offered.
    #[test]
    fn an_older_signed_file_than_already_seen_is_refused() {
        let w = world();
        let cx = ctx(&w, "1.2.0", Policy::default(), false);
        let newer = sample("1.3.0", "stable");
        let older =
            sample("1.2.5", "stable").replace("2026-12-01T10:00:00Z", "2026-11-20T10:00:00Z");
        let mut st = State::default();
        let out = evaluate(
            newer.as_bytes(),
            &w.release.sign(newer.as_bytes()),
            "github.com",
            &cx,
            &st,
            NOW,
        );
        finish(&mut st, &out, NOW);
        let out = evaluate(
            older.as_bytes(),
            &w.release.sign(older.as_bytes()),
            "mirror",
            &cx,
            &st,
            NOW,
        );
        assert!(
            matches!(out, Outcome::Failed(Failure::Older { .. })),
            "{out:?}"
        );
        assert!(match &out {
            Outcome::Failed(f) => f.needs_attention(),
            _ => false,
        });
    }

    /// Fresh profile → zero connections before the first-run answer. Every connection the update client could make
    /// goes through a sentinel proxy socket; the app's real path (begin → check) runs for a simulated week of
    /// launches and timers while undecided, then once after "Turn on" as the positive control.
    #[test]
    fn zero_sockets_before_consent() {
        let w = world();
        let s = signed_server(&w, "1.3.0", |_| None);
        let sentinel = ProxyServer::start(None, false);
        let c = client(&s, ProxyMode::Fixed(sentinel.addr()));
        let cx = ctx(&w, "1.2.4", Policy::default(), false);
        let mut st = State::default();
        let env = Environment::default();
        let mut now = NOW;
        for _ in 0..7 * 24 {
            for trigger in [Trigger::Launch, Trigger::Timer] {
                if let Ok(p) = begin(&mut st, env, trigger, now) {
                    let _ = check(&c, &p, &cx, &st, now);
                }
            }
            now += 3600;
        }
        assert_eq!(c.connects(), 0);
        assert_eq!(
            sentinel.accepted(),
            0,
            "no TCP connection reached the socket"
        );
        assert!(s.requests().is_empty());
        // Offline with consent on: still nothing.
        st.consent = Consent::On;
        let offline = Environment {
            offline: true,
            ..Environment::default()
        };
        assert!(begin(&mut st, offline, Trigger::Manual, now).is_err());
        assert_eq!(sentinel.accepted(), 0);
        // Positive control: after "Turn on", the launch check reaches the sentinel.
        let p = begin(&mut st, env, Trigger::Launch, now).expect("allowed");
        let _ = check(&c, &p, &cx, &st, now);
        std::thread::sleep(Duration::from_millis(50));
        assert!(sentinel.accepted() >= 1);
    }

    #[test]
    fn a_verified_download_comes_from_the_allowed_hosts_only() {
        use sha2::Digest;
        let w = world();
        let artifact = b"zip bytes of 1.3.0".to_vec();
        let meta = sample("1.3.0", "stable")
            .replace(
                &"ab".repeat(32),
                &crate::metadata::hex(&sha2::Sha256::digest(&artifact)),
            )
            .replace("\"size\": 1000", &format!("\"size\": {}", artifact.len()));
        let sig = w.release.sign(meta.as_bytes());
        let body = artifact.clone();
        let s = Server::start(move |r| {
            if r.path.ends_with("latest.json") {
                Reply::ok(meta.clone().into_bytes())
            } else if r.path.ends_with(".minisig") {
                Reply::ok(sig.clone().into_bytes())
            } else if r.path.ends_with(".zip") {
                Reply::redirect("https://release-assets.githubusercontent.com/blob?sig=1")
            } else if r.path.starts_with("/blob") || r.path.ends_with(".deb") {
                Reply::ok(body.clone())
            } else {
                Reply::status(404)
            }
        });
        let c = client(&s, ProxyMode::Direct);
        let cx = ctx(&w, "1.2.4", Policy::default(), false);
        let Outcome::Available(f) = check(&c, &Permit::test(), &cx, &State::default(), NOW) else {
            panic!("check");
        };
        let dir = tempfile::tempdir().expect("d");
        let path = download(
            &c,
            &Permit::test(),
            &f,
            &Policy::default(),
            dir.path(),
            &mut |_| {},
            &AtomicBool::new(false),
        )
        .expect("download");
        assert_eq!(std::fs::read(path).expect("r"), artifact);
        // The deb target in the same file has a different hash: a wrong-target download fails verification.
        let mut linux = (*f).clone();
        linux.target_id = Some("linux-x86_64-deb".into());
        let r = download(
            &c,
            &Permit::test(),
            &linux,
            &Policy::default(),
            dir.path(),
            &mut |_| {},
            &AtomicBool::new(false),
        );
        assert!(matches!(r, Err(NetError::File(_))), "{r:?}");
    }
}
