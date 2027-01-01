//! The local audit record of a run (B9): JSON lines in the session-log folder, owner-only.
//!
//! One file per run, `run-on-hosts/<UTC time>-<run id>.jsonl`:
//! - a **start** record, written and synced before anything is sent: run id, time, OS user, app version, the command
//!   (or a withheld marker with its length), options, the frozen stages (canary hosts), and every target with its
//!   resolved address, port, user, jump chain, environment and auth method, plus the excluded rows and why;
//! - a **stage** record each time a stage starts;
//! - one **host** record per host outcome: state, exit status, connected IP, host-key fingerprint, duration, output
//!   sizes (never the output);
//! - an **end** record: completed, cancelled, stopped by a rule, or ended because the plan changed.
//!
//! A crash mid-run still leaves the start record and every host line written so far. A write failure is returned to
//! the app, which says so loudly and does not start (or continue) a run that includes PROD hosts.

use crate::flow::{Options, Stage, StageKind};
use crate::outcome::HostResult;
use crate::plan::{RunPlan, Target};
use serde::Serialize;
use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// Sub-folder of the session-log folder.
pub const AUDIT_DIR: &str = "run-on-hosts";

/// An open audit file for one run.
#[derive(Debug)]
pub struct AuditLog {
    file: File,
    path: PathBuf,
    run_id: String,
}

fn now() -> String {
    jiff::Timestamp::now().to_string()
}

#[derive(Serialize)]
struct TargetRec<'a> {
    id: usize,
    name: &'a str,
    session_id: &'a str,
    host: &'a str,
    port: u16,
    user: &'a str,
    route: Vec<String>,
    environment: String,
    auth: String,
    included: bool,
    also: &'a [String],
}

impl<'a> TargetRec<'a> {
    fn of(t: &'a Target, included: bool) -> TargetRec<'a> {
        TargetRec {
            id: t.id,
            name: &t.name,
            session_id: &t.session_id,
            host: &t.endpoint.host,
            port: t.endpoint.port,
            user: &t.endpoint.user,
            route: t.jumps.iter().map(|h| h.endpoint.display()).collect(),
            environment: t.env.plate(),
            auth: t.auth.describe(),
            included,
            also: &t.also,
        }
    }
}

fn kind(k: StageKind) -> &'static str {
    match k {
        StageKind::Canary => "canary",
        StageKind::Rest => "rest",
        StageKind::ProdCanary => "prod_canary",
        StageKind::ProdRest => "prod_rest",
    }
}

/// Creates `<log_root>/run-on-hosts/` owner-only (0700 on Unix) and tightens an existing one to 0700 (S2). Refuses
/// a link in its place. Windows: the folder inherits the log folder's ACL (not changed, not verified).
pub fn ensure_dir(log_root: &Path) -> io::Result<PathBuf> {
    let dir = log_root.join(AUDIT_DIR);
    if !dir.is_dir() {
        let mut b = std::fs::DirBuilder::new();
        b.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            b.mode(0o700);
        }
        b.create(&dir)?;
    }
    let meta = std::fs::symlink_metadata(&dir)?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err(io::Error::other("the audit folder is not a plain folder"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o077 != 0 {
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
        }
    }
    Ok(dir)
}

/// One line for a sign-in that no run did: `run-on-hosts/<by>-<year>-<month>.jsonl`. `by` names the feature. Of what it
/// signed in with only the kind and the label are in it. Blocking.
pub fn signed_in(log_root: &Path, by: &str, t: &Target, result: &str) -> io::Result<()> {
    #[derive(Serialize)]
    struct Rec<'a> {
        record: &'static str,
        time: &'a str,
        by: &'a str,
        result: &'a str,
        #[serde(flatten)]
        target: TargetRec<'a>,
    }
    let time = now();
    let month = time.get(..7).unwrap_or("log");
    let path = ensure_dir(log_root)?.join(format!("{by}-{month}.jsonl"));
    if std::fs::symlink_metadata(&path).is_ok_and(|m| !m.is_file()) {
        return Err(io::Error::other("the audit file is not a plain file"));
    }
    let mut line = serde_json::to_vec(&Rec {
        record: "sign_in",
        time: &time,
        by,
        result,
        target: TargetRec::of(t, true),
    })
    .map_err(io::Error::other)?;
    line.push(b'\n');
    let mut o = OpenOptions::new();
    o.append(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    // In one piece: another window may write too.
    o.open(&path)?.write_all(&line)
}

enum Job {
    Host(Box<Target>, Box<HostResult>),
    Stage(usize, Stage, std::sync::mpsc::Sender<io::Result<()>>),
    End(String, String, std::sync::mpsc::Sender<io::Result<()>>),
}

/// The audit file after its start record: one ordered writer thread, so per-host lines (written and synced) never
/// block the UI thread (S1). Stage and end records wait for their own write (and every line queued before them),
/// so a stage record failure is known before that stage launches (C6). A failed host line is kept in
/// [`AuditWriter::failure`].
pub struct AuditWriter {
    tx: Option<std::sync::mpsc::Sender<Job>>,
    failure: std::sync::Arc<std::sync::Mutex<Option<String>>>,
    thread: Option<std::thread::JoinHandle<()>>,
    path: PathBuf,
}

impl AuditWriter {
    pub fn spawn(mut log: AuditLog) -> io::Result<AuditWriter> {
        let (tx, rx) = std::sync::mpsc::channel::<Job>();
        let failure = std::sync::Arc::new(std::sync::Mutex::new(None));
        let f2 = failure.clone();
        let path = log.path().to_path_buf();
        let thread = std::thread::Builder::new()
            .name("run-audit".into())
            .spawn(move || {
                for job in rx {
                    match job {
                        Job::Host(t, r) => {
                            if let Err(e) = log.host(&t, &r)
                                && let Ok(mut f) = f2.lock()
                            {
                                f.get_or_insert(e.to_string());
                            }
                        }
                        Job::Stage(i, s, reply) => {
                            let _ = reply.send(log.stage(i, &s));
                        }
                        Job::End(reason, summary, reply) => {
                            let _ = reply.send(log.end(&reason, &summary));
                        }
                    }
                }
            })?;
        Ok(AuditWriter {
            tx: Some(tx),
            failure,
            thread: Some(thread),
            path,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Queues one host outcome (returns at once).
    pub fn host(&self, t: &Target, r: &HostResult) {
        if let Some(tx) = &self.tx
            && tx
                .send(Job::Host(Box::new(t.clone()), Box::new(r.clone())))
                .is_err()
            && let Ok(mut f) = self.failure.lock()
        {
            f.get_or_insert("the audit writer stopped".into());
        }
    }

    fn wait(
        &self,
        make: impl FnOnce(std::sync::mpsc::Sender<io::Result<()>>) -> Job,
    ) -> io::Result<()> {
        let (rtx, rrx) = std::sync::mpsc::channel();
        let tx = self
            .tx
            .as_ref()
            .ok_or_else(|| io::Error::other("the audit writer is closed"))?;
        tx.send(make(rtx))
            .map_err(|_| io::Error::other("the audit writer stopped"))?;
        rrx.recv()
            .map_err(|_| io::Error::other("the audit writer stopped"))?
    }

    /// Writes the stage record after every queued line, and waits for it.
    pub fn stage(&self, index: usize, stage: &Stage) -> io::Result<()> {
        self.wait(|r| Job::Stage(index, stage.clone(), r))
    }

    /// Writes the end record after every queued line, and waits for it.
    pub fn end(&self, reason: &str, summary: &str) -> io::Result<()> {
        self.wait(|r| Job::End(reason.to_string(), summary.to_string(), r))
    }

    /// The first host line that failed to write, if any.
    pub fn failure(&self) -> Option<String> {
        self.failure.lock().ok().and_then(|f| f.clone())
    }
}

impl Drop for AuditWriter {
    fn drop(&mut self) {
        drop(self.tx.take());
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Who and what wrote the record.
#[derive(Debug, Clone)]
pub struct Origin {
    pub os_user: String,
    pub app_version: String,
}

impl AuditLog {
    /// Creates `<log_root>/run-on-hosts/` (0700 on Unix, when missing) and a new 0600 file for `plan`. Never opens an
    /// existing file or follows a link at the file's path.
    pub fn create(log_root: &Path, plan: &RunPlan) -> io::Result<AuditLog> {
        let dir = ensure_dir(log_root)?;
        let stamp = jiff::Timestamp::now()
            .strftime("%Y%m%dT%H%M%SZ")
            .to_string();
        let safe_id: String = plan
            .run_id
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
            .take(40)
            .collect();
        let path = dir.join(format!("{stamp}-{safe_id}.jsonl"));
        let mut o = OpenOptions::new();
        o.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            o.mode(0o600);
        }
        let file = o.open(&path)?;
        Ok(AuditLog {
            file,
            path,
            run_id: plan.run_id.clone(),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn write(&mut self, v: &impl Serialize) -> io::Result<()> {
        let mut line = serde_json::to_vec(v).map_err(io::Error::other)?;
        line.push(b'\n');
        self.file.write_all(&line)?;
        self.file.flush()?;
        self.file.sync_data()
    }

    /// The start record. `stages` are the ones the run will use ([`crate::Flow::planned_stages`]); `included` says
    /// which targets run (PROD ticks).
    pub fn start(
        &mut self,
        plan: &RunPlan,
        stages: &[Stage],
        options: &Options,
        included: impl Fn(usize) -> bool,
        origin: &Origin,
    ) -> io::Result<()> {
        #[derive(Serialize)]
        struct StageRec {
            kind: &'static str,
            targets: Vec<usize>,
        }
        #[derive(Serialize)]
        struct ExcludedRec<'a> {
            name: &'a str,
            session_id: &'a str,
            address: Option<String>,
            reason: String,
        }
        #[derive(Serialize)]
        struct Start<'a> {
            r#type: &'static str,
            run_id: &'a str,
            time: String,
            os_user: &'a str,
            app_version: &'a str,
            command: Option<&'a str>,
            command_withheld: bool,
            command_bytes: usize,
            concurrency: usize,
            timeout_secs: u64,
            stop_after_first_failure: bool,
            stop_after_failures: Option<usize>,
            canary_skipped: bool,
            stages: Vec<StageRec>,
            targets: Vec<TargetRec<'a>>,
            excluded: Vec<ExcludedRec<'a>>,
        }
        let rec = Start {
            r#type: "start",
            run_id: &plan.run_id,
            time: now(),
            os_user: &origin.os_user,
            app_version: &origin.app_version,
            command: (!options.withhold_command).then_some(plan.command.as_str()),
            command_withheld: options.withhold_command,
            command_bytes: plan.command.len(),
            concurrency: options.concurrency,
            timeout_secs: options.timeout.as_secs(),
            stop_after_first_failure: options.stop.first_failure,
            stop_after_failures: options.stop.max_failures,
            canary_skipped: !stages.iter().any(|s| s.kind.is_canary()),
            stages: stages
                .iter()
                .map(|s| StageRec {
                    kind: kind(s.kind),
                    targets: s.targets.clone(),
                })
                .collect(),
            targets: plan
                .targets
                .iter()
                .map(|t| TargetRec::of(t, included(t.id)))
                .collect(),
            excluded: plan
                .excluded
                .iter()
                .map(|e| ExcludedRec {
                    name: &e.name,
                    session_id: &e.session_id,
                    address: e.endpoint.as_ref().map(|p| p.display()),
                    reason: e.reason.reason(),
                })
                .collect(),
        };
        self.write(&rec)
    }

    /// A stage is starting.
    pub fn stage(&mut self, index: usize, stage: &Stage) -> io::Result<()> {
        #[derive(Serialize)]
        struct Rec<'a> {
            r#type: &'static str,
            run_id: &'a str,
            time: String,
            stage: usize,
            kind: &'static str,
            targets: &'a [usize],
        }
        let run_id = self.run_id.clone();
        self.write(&Rec {
            r#type: "stage",
            run_id: &run_id,
            time: now(),
            stage: index,
            kind: kind(stage.kind),
            targets: &stage.targets,
        })
    }

    /// One host's final outcome.
    pub fn host(&mut self, target: &Target, r: &HostResult) -> io::Result<()> {
        #[derive(Serialize)]
        struct Rec<'a> {
            r#type: &'static str,
            run_id: &'a str,
            time: String,
            target: usize,
            name: &'a str,
            host: &'a str,
            port: u16,
            user: &'a str,
            status: &'static str,
            knowledge: crate::outcome::Knowledge,
            exit: Option<u32>,
            detail: Option<String>,
            connected_ip: Option<&'a str>,
            host_key: Option<&'a str>,
            duration_ms: Option<u128>,
            stdout_bytes: u64,
            stderr_bytes: u64,
        }
        let run_id = self.run_id.clone();
        self.write(&Rec {
            r#type: "host",
            run_id: &run_id,
            time: now(),
            target: target.id,
            name: &target.name,
            host: &target.endpoint.host,
            port: target.endpoint.port,
            user: &target.endpoint.user,
            status: r.state.word(),
            knowledge: r.state.knowledge(),
            exit: r.state.exit(),
            detail: r.state.detail(),
            connected_ip: r.connected_ip.as_deref(),
            host_key: r.host_key.as_deref(),
            duration_ms: r.duration.map(|d| d.as_millis()),
            stdout_bytes: r.stdout.total,
            stderr_bytes: r.stderr.total,
        })
    }

    /// The end record.
    pub fn end(&mut self, reason: &str, summary: &str) -> io::Result<()> {
        #[derive(Serialize)]
        struct Rec<'a> {
            r#type: &'static str,
            run_id: &'a str,
            time: String,
            reason: &'a str,
            summary: &'a str,
        }
        let run_id = self.run_id.clone();
        self.write(&Rec {
            r#type: "end",
            run_id: &run_id,
            time: now(),
            reason,
            summary,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flow::{Activation, Flow};
    use crate::outcome::HostState;
    use crate::plan::{AuthPlan, Candidate, Endpoint, Env, HopPlan, Resolved};

    fn plan() -> RunPlan {
        let c = |id: &str, env: &str| Candidate {
            session_id: id.into(),
            name: id.into(),
            folder: vec![],
            env: Env::from_tag(Some(env)),
            resolved: Ok(Resolved {
                endpoint: Endpoint::new(format!("{id}.example"), 2222, "ops"),
                jumps: vec![HopPlan {
                    endpoint: Endpoint::new("bastion", 22, "j"),
                    auth: AuthPlan::Agent,
                }],
                auth: AuthPlan::Agent,
                certificates: vec![],
            }),
        };
        RunPlan::build(
            "run-1",
            "systemctl restart x --password=hunter2",
            vec![c("a", "lab"), c("p", "prod")],
        )
    }

    #[test]
    fn a_sign_in_is_one_line_without_a_secret() {
        let d = tempfile::tempdir().unwrap();
        let mut t = plan();
        let at = (t.targets.iter()).position(|t| t.endpoint.host == "a.example");
        let mut t = t.targets.swap_remove(at.unwrap());
        t.auth = AuthPlan::StoredPassword {
            credential: "c-1".into(),
            label: "ops login".into(),
        };
        for result in ["signed in", "refused"] {
            signed_in(d.path(), "board", &t, result).unwrap();
        }
        let dir = d.path().join(AUDIT_DIR);
        let files: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().collect();
        assert_eq!(files.len(), 1);
        let l = lines(&files[0].path());
        assert_eq!((l.len(), &l[1]["result"]), (2, &"refused".into()));
        assert_eq!(l[0]["auth"], "saved password \"ops login\"");
        assert_eq!(
            (&l[0]["host"], &l[0]["user"]),
            (&"a.example".into(), &"ops".into())
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = files[0].metadata().unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    fn origin() -> Origin {
        Origin {
            os_user: "me".into(),
            app_version: "0.0.0".into(),
        }
    }

    fn lines(path: &Path) -> Vec<serde_json::Value> {
        std::fs::read_to_string(path)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    /// B9: the start record is on disk before anything runs, complete enough to identify every host; a "crash" after
    /// it (the log dropped without an end record) still leaves it readable.
    #[test]
    fn start_record_is_complete_and_survives_a_crash() {
        let d = tempfile::tempdir().unwrap();
        let p = plan();
        let mut f = Flow::new();
        f.set_audit_ok(true);
        f.preview(p.clone(), Activation::Pointer).unwrap();
        let mut log = AuditLog::create(d.path(), &p).unwrap();
        log.start(
            &p,
            &f.planned_stages(),
            &f.options,
            |id| f.included(id),
            &origin(),
        )
        .unwrap();
        let path = log.path().to_path_buf();
        let mut r = HostResult::new(HostState::Finished {
            exit: Some(0),
            signal: None,
        });
        r.connected_ip = Some("192.0.2.7".into());
        r.host_key = Some("SHA256:abc".into());
        log.host(&p.targets[1], &r).unwrap();
        drop(log); // crash: no end record
        let v = lines(&path);
        assert_eq!(v.len(), 2);
        assert_eq!(v[0]["type"], "start");
        assert_eq!(v[0]["command"], "systemctl restart x --password=hunter2");
        assert_eq!(v[0]["targets"][0]["environment"], "PROD");
        assert_eq!(v[0]["targets"][0]["included"], false, "PROD not ticked");
        assert_eq!(v[0]["targets"][1]["host"], "a.example");
        assert_eq!(v[0]["targets"][1]["port"], 2222);
        assert_eq!(v[0]["targets"][1]["route"][0], "j@bastion:22");
        assert_eq!(v[0]["stages"][0]["kind"], "canary");
        assert_eq!(v[1]["connected_ip"], "192.0.2.7");
        assert_eq!(v[1]["host_key"], "SHA256:abc");
        assert_eq!(v[1]["knowledge"], "finished");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
    }

    #[test]
    fn the_command_can_be_withheld_and_the_end_is_recorded() {
        let d = tempfile::tempdir().unwrap();
        let p = plan();
        let mut f = Flow::new();
        f.options.withhold_command = true;
        f.preview(p.clone(), Activation::Pointer).unwrap();
        let mut log = AuditLog::create(d.path(), &p).unwrap();
        log.start(
            &p,
            &f.planned_stages(),
            &f.options,
            |id| f.included(id),
            &origin(),
        )
        .unwrap();
        log.stage(0, &f.planned_stages()[0]).unwrap();
        log.end("completed", "Ran on 1 of 2").unwrap();
        let text = std::fs::read_to_string(log.path()).unwrap();
        assert!(!text.contains("hunter2"));
        let v = lines(log.path());
        assert_eq!(v[0]["command"], serde_json::Value::Null);
        assert_eq!(v[0]["command_withheld"], true);
        assert_eq!(v[0]["command_bytes"], p.command.len());
        assert_eq!(v[1]["type"], "stage");
        assert_eq!(v[2]["type"], "end");
    }

    /// S1, S2: lines after the start record go through one ordered writer thread; the folder is owner-only even when
    /// it already existed with a wider mode.
    #[test]
    fn the_writer_keeps_order_and_the_folder_is_private() {
        let d = tempfile::tempdir().unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let dir = d.path().join(AUDIT_DIR);
            std::fs::create_dir(&dir).unwrap();
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let p = plan();
        let mut f = Flow::new();
        f.preview(p.clone(), Activation::Pointer).unwrap();
        let mut log = AuditLog::create(d.path(), &p).unwrap();
        log.start(
            &p,
            &f.planned_stages(),
            &f.options,
            |id| f.included(id),
            &origin(),
        )
        .unwrap();
        let w = AuditWriter::spawn(log).unwrap();
        let path = w.path().to_path_buf();
        let r = HostResult::new(HostState::Finished {
            exit: Some(0),
            signal: None,
        });
        for _ in 0..20 {
            w.host(&p.targets[1], &r);
        }
        w.stage(1, &f.planned_stages()[0]).unwrap();
        w.end("completed", "x").unwrap();
        assert_eq!(w.failure(), None);
        drop(w);
        let v = lines(&path);
        assert_eq!(v.len(), 23);
        assert_eq!(
            v[21]["type"], "stage",
            "the stage record follows every queued host line"
        );
        assert_eq!(v[22]["type"], "end");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let m = std::fs::metadata(d.path().join(AUDIT_DIR)).unwrap();
            assert_eq!(m.permissions().mode() & 0o777, 0o700);
        }
    }

    #[test]
    fn a_write_failure_is_an_error() {
        let d = tempfile::tempdir().unwrap();
        // The audit folder's place is taken by a file: creating the log fails (and the app blocks PROD runs).
        std::fs::write(d.path().join(AUDIT_DIR), b"x").unwrap();
        assert!(AuditLog::create(d.path(), &plan()).is_err());
    }
}
