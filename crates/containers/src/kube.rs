//! The pods of a Kubernetes cluster (PROTO-104, CONT-001), through `kubectl`: on an SSH host, or on this computer.
//!
//! [`Ask`] says what is wanted. [`Ask::args`] are kubectl's arguments, for a kubectl of this computer; [`Ask::remote`] is
//! the same as one command for the host of an SSH session, and [`said`] reads what that printed. [`contexts`], [`pods`]
//! and the others then read the answer, whoever ran it. [`PodPlace`] is what a tab in a pod runs.
//!
//! Security: the cluster is always named (`--context`), so another current context changes nothing. Everything that
//! comes back is untrusted: only names of Kubernetes' own form ([`Name`]), a UID ([`Uid`]) and a context without
//! characters that mean something to a shell ([`Context`]) ever go into a command, each as one argument. A pod is its
//! UID: deleting asks the cluster itself to refuse when another pod has the name by now.

use crate::{What, shown};

/// Most pods, contexts or namespaces shown.
pub const MAX_ROWS: usize = 2000;
/// Most bytes of an answer to read.
pub const MAX_ANSWER: usize = 1024 * 1024;
/// How long kubectl waits for the cluster; whoever runs it waits a little longer.
pub const CLUSTER_WAITS: u64 = 8;
/// After how many seconds a host ends kubectl itself, with what it started ([`Ask::remote`]).
pub const HOST_ENDS_IT: u64 = 20;
const MAX_WORDS: usize = 300;
const MARK: &str = "MYXKUBE1";
const ROW: &str = "MYXPOD|";

/// The fields of a row, with the empty one after its last separator.
const FIELDS: usize = 12;

/// One line per pod. Go's template language with neither quotes nor `$`; a missing value prints `<no value>`. What
/// isn't a name, a UID, a time or a number may hold anything, also a separator or a line break: it comes `urlquery`
/// encoded, so no pod can write a row of its own.
const TEMPLATE: &str = "go-template={{range .items}}MYXPOD|{{.metadata.namespace}}|{{.metadata.name}}|{{.metadata.uid}}|{{with .status.phase}}{{urlquery .}}{{end}}|\
{{if .metadata.deletionTimestamp}}1{{end}}|{{with .status.reason}}{{urlquery .}}{{end}}|{{with .spec.nodeName}}{{urlquery .}}{{end}}|\
{{range .metadata.ownerReferences}}{{if .controller}}{{urlquery .kind}}/{{urlquery .name}}{{end}}{{end}}|{{.status.startTime}}|\
{{range .spec.containers}}{{.name}},{{end}}|\
{{range .status.containerStatuses}}{{.name}},{{.ready}},{{.restartCount}},{{with .state}}{{if .running}}Running{{end}}\
{{with .waiting}}{{urlquery .reason}}{{end}}{{with .terminated}}{{urlquery .reason}}{{end}}{{end}};{{end}}|{{println}}{{end}}";

/// The start of every program that runs on a host. k3s' kubectl reads a file only root may read unless it is told to
/// use the account's own, which every other kubectl does by itself.
macro_rules! start {
    () => {
        concat!(
            r#"PATH="$PATH:/usr/local/bin:/opt/homebrew/bin:/opt/local/bin:/snap/bin:/var/lib/rancher/rke2/bin:$HOME/.local/bin:$HOME/bin"; LC_ALL=C; export PATH LC_ALL; "#,
            r#"if [ -z "$KUBECONFIG" ] && [ -r "$HOME/.kube/config" ]; then KUBECONFIG="$HOME/.kube/config"; export KUBECONFIG; fi; "#
        )
    };
}

/// Runs kubectl with the arguments after the first, which is its input. One POSIX `sh` program in single quotes without
/// a single quote, backslash, `!` or line break, so every login shell hands it on unchanged. Nothing on the host ends
/// kubectl or a sign-in program that waits when MyXterm stops listening, so `timeout` does where the host has it.
const RUN: &str = concat!(
    "exec sh -c '",
    start!(),
    r#"if command -v kubectl >/dev/null 2>&1; then echo "MYXKUBE1 run"; b="$1"; shift; t=; "#,
    r#"if timeout -s KILL 20 sh -c : >/dev/null 2>&1; then t="timeout -s KILL 20"; fi; "#,
    r#"if [ -n "$b" ]; then printf %s "$b" | $t kubectl "$@" 2>&1; else $t kubectl "$@" 2>&1 </dev/null; fi; "#,
    r#"r=$?; echo; echo "MYXKUBE1 rc $r"; else echo "MYXKUBE1 none"; fi' myxterm-kube"#
);

/// Before a tab goes into a pod: it is still the one that was picked. `$1` context, `$2` namespace, `$3` pod,
/// `$4` container, `$5` UID.
macro_rules! same_pod {
    () => {
        concat!(
            r#"u=$(kubectl "$1" "$2" get -o "jsonpath={.metadata.uid}" -- pod "$3" 2>/dev/null) || { "#,
            r#"kubectl "$1" "$2" get -o name -- pod "$3"; echo "Look at the pods of this cluster again."; exit 1; }; "#,
            r#"case "$u" in "$5") ;; *) echo "This pod was replaced by a new one with the same name: look at the pods of this cluster again."; exit 1;; esac; "#
        )
    };
}

/// The try first tells "no shell" from a shell whose last command ended with an error.
const SHELL: &str = concat!(
    "exec sh -c '",
    start!(),
    same_pod!(),
    r#"e=$(kubectl "$1" "$2" exec "$3" -c "$4" -- sh -c : 2>&1 </dev/null); r=$?; if [ $r = 0 ]; then "#,
    r#"exec kubectl "$1" "$2" exec -it "$3" -c "$4" -- sh -c "command -v bash >/dev/null 2>&1 && exec bash; exec sh"; fi; "#,
    r#"echo "$e"; case "$e" in *"executable file not found"*|*"no such file"*) echo "This container has no shell: neither bash nor sh.";; esac; exit $r' myxterm-kube"#
);

const LOGS: &str = concat!(
    "exec sh -c '",
    start!(),
    same_pod!(),
    r#"exec kubectl "$1" "$2" logs -c "$4" --tail=500 -f -- "$3"' myxterm-kube"#
);

/// What runs in the container of a tab of this computer: bash, else sh.
const ANY_SHELL: &str = "command -v bash >/dev/null 2>&1 && exec bash; exec sh";

/// The name of a context of kubectl's settings that MyXterm puts into a command.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Context(String);

impl Context {
    pub fn new(name: &str) -> Option<Context> {
        let fits = |b: u8| b.is_ascii_alphanumeric() || b"._:/@+=-~,".contains(&b);
        (!name.is_empty() && name.len() <= 253 && name.bytes().all(fits))
            .then(|| Context(name.into()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Whether the name itself says production: "prod", "shop-prod", "eu_production_2", but not "non-prod" or
    /// "preprod". `label` knows the words of the user's own environment labels.
    pub fn says_prod(&self, label: impl Fn(&str) -> bool) -> bool {
        let words: Vec<String> = (self.0.split(|c: char| !c.is_ascii_alphanumeric()))
            .filter(|w| !w.is_empty())
            .map(|w| {
                w.trim_end_matches(|c: char| c.is_ascii_digit())
                    .to_lowercase()
            })
            .collect();
        words.iter().enumerate().any(|(i, w)| {
            let not = i > 0 && matches!(words[i - 1].as_str(), "non" | "not" | "no" | "pre");
            !not && !w.is_empty()
                && (matches!(w.as_str(), "prod" | "production" | "prd") || label(w))
        })
    }

    fn arg(&self) -> String {
        format!("--context={}", self.0)
    }
}

/// A name Kubernetes gives: small letters, digits, `-` and `.`, a letter or digit at both ends. So none is ever read as
/// an option, also where kubectl takes no `--` before it (`exec`, whose `--` comes before the program).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Name(String);

impl Name {
    pub fn new(name: &str) -> Option<Name> {
        let end = |b: Option<u8>| b.is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit());
        (name.len() <= 253
            && end(name.bytes().next())
            && end(name.bytes().last())
            && (name.bytes())
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'.'))
        .then(|| Name(name.into()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// The one thing that tells a pod from a later one of the same name.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Uid(String);

impl Uid {
    pub fn new(uid: &str) -> Option<Uid> {
        ((8..=64).contains(&uid.len())
            && uid.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
        .then(|| Uid(uid.into()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Part {
    pub name: Name,
    pub ready: bool,
    pub restarts: u32,
    /// "Running", "CrashLoopBackOff", "Completed"; empty when the cluster says nothing yet.
    pub state: String,
}

impl Part {
    pub fn runs(&self) -> bool {
        self.state == "Running"
    }
}

/// What deleting a pod comes to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum After {
    /// This controller starts a new one in its place: this is how a pod is restarted.
    New(String),
    /// This owner decides whether there will be another.
    Maybe(String),
    /// Nothing starts it again.
    Gone,
    /// The node itself runs it, from a file there: the cluster can't end it.
    Stays,
}

/// One pod. Everything that isn't a [`Name`] or [`Uid`] is for showing only, and clean.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pod {
    pub namespace: Name,
    pub name: Name,
    pub uid: Uid,
    /// As kubectl's STATUS column: "Running", "CrashLoopBackOff", "Terminating".
    pub status: String,
    pub node: String,
    pub parts: Vec<Part>,
    /// When it started, in seconds since 1970.
    pub since: Option<i64>,
    /// "ReplicaSet/web-6f44"
    owner: Option<(String, String)>,
    leaving: bool,
}

impl Pod {
    pub fn ready(&self) -> usize {
        self.parts.iter().filter(|p| p.ready).count()
    }

    pub fn restarts(&self) -> u32 {
        self.parts
            .iter()
            .map(|p| p.restarts)
            .fold(0, u32::saturating_add)
    }

    /// Every container runs and is ready.
    pub fn is_well(&self) -> bool {
        !self.leaving && !self.parts.is_empty() && self.ready() == self.parts.len()
    }

    /// It ended, as it was meant to.
    pub fn is_done(&self) -> bool {
        self.status == "Completed" || self.status == "Succeeded"
    }

    pub fn is_leaving(&self) -> bool {
        self.leaving
    }

    pub fn after(&self) -> After {
        match &self.owner {
            None => After::Gone,
            Some((kind, _)) if kind == "Node" => After::Stays,
            Some((kind, name)) => {
                let who = shown(&format!("{kind} {name}"), MAX_WORDS);
                match kind.as_str() {
                    "ReplicaSet" | "StatefulSet" | "DaemonSet" | "ReplicationController" => {
                        After::New(who)
                    }
                    _ => After::Maybe(who),
                }
            }
        }
    }
}

/// Why there is no answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Trouble {
    NoKubectl,
    /// It ran longer than it may and was ended.
    TimedOut,
    /// Not kubectl's answer: a device, a restricted shell.
    NotUnderstood,
    /// kubectl was started, and its answer stopped before the end: a cut-off connection.
    CutOff,
    /// This account may not see or do it. kubectl's words.
    Forbidden(String),
    /// The cluster wants a new sign-in. kubectl's words.
    SignIn(String),
    /// The cluster doesn't answer. kubectl's words.
    NoCluster(String),
    /// The pod is gone.
    Gone,
    /// Another pod has the name by now; nothing was deleted.
    Replaced,
    Failed(String),
}

impl Trouble {
    /// After a change was asked for: whether it may have been carried out all the same. Only an answer of the cluster,
    /// or a question that never got there, says that it wasn't.
    pub fn leaves_open(&self) -> bool {
        match self {
            Trouble::TimedOut | Trouble::NotUnderstood | Trouble::CutOff | Trouble::Failed(_) => {
                true
            }
            Trouble::NoCluster(w) => {
                let w = w.to_ascii_lowercase();
                !(w.contains("was refused")
                    || w.contains("connection refused")
                    || w.contains("no such host"))
            }
            Trouble::NoKubectl
            | Trouble::Forbidden(_)
            | Trouble::SignIn(_)
            | Trouble::Gone
            | Trouble::Replaced => false,
        }
    }
}

/// What kubectl is asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ask {
    /// The names of all contexts. Asks no cluster.
    Contexts,
    /// The context kubectl uses by itself. Asks no cluster.
    Current,
    Namespaces(Context),
    /// The pods of one namespace, or of all.
    Pods(Context, Option<Name>),
    /// One pod again, in the form of [`Ask::Pods`].
    Pod(Context, Name, Name),
    /// Deletes the pod with this UID, and no other.
    Delete(Context, Name, Name, Uid),
}

/// What kubectl printed, and whether it ended well.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Said {
    pub well: bool,
    pub text: String,
    /// There was more than is read.
    pub cut: bool,
}

/// A list, and whether there is more than it holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed<T> {
    pub list: Vec<T>,
    pub more: bool,
}

impl Ask {
    /// kubectl's arguments.
    pub fn args(&self) -> Vec<String> {
        let words = |w: &[&str]| w.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let on = |c: &Context, rest: &[&str]| {
            let mut v = vec![c.arg(), format!("--request-timeout={CLUSTER_WAITS}s")];
            v.extend(words(rest));
            v
        };
        match self {
            Ask::Contexts => words(&["config", "get-contexts", "-o", "name"]),
            Ask::Current => words(&["config", "current-context"]),
            Ask::Namespaces(c) => on(c, &["get", "namespaces", "-o", "name"]),
            Ask::Pods(c, None) => on(c, &["get", "pods", "--all-namespaces", "-o", TEMPLATE]),
            Ask::Pods(c, Some(n)) => on(c, &[&in_namespace(n), "get", "pods", "-o", TEMPLATE]),
            Ask::Pod(c, n, pod) => {
                let only = format!("--field-selector=metadata.name={}", pod.0);
                on(c, &[&in_namespace(n), "get", "pods", &only, "-o", TEMPLATE])
            }
            Ask::Delete(c, n, pod, _) => {
                let path = format!("--raw=/api/v1/namespaces/{}/pods/{}", n.0, pod.0);
                on(c, &["delete", &path, "-f", "-"])
            }
        }
    }

    /// The cluster it goes to, if it goes to one.
    pub fn context(&self) -> Option<&Context> {
        match self {
            Ask::Contexts | Ask::Current => None,
            Ask::Namespaces(c) | Ask::Pods(c, _) | Ask::Pod(c, _, _) | Ask::Delete(c, _, _, _) => {
                Some(c)
            }
        }
    }

    /// What kubectl reads from its input: the cluster deletes nothing when the UID is another.
    pub fn input(&self) -> Option<String> {
        match self {
            Ask::Delete(_, _, _, uid) => Some(format!(
                r#"{{"kind":"DeleteOptions","apiVersion":"v1","preconditions":{{"uid":"{}"}}}}"#,
                uid.0
            )),
            _ => None,
        }
    }

    /// The same as one command for the host of an SSH session; [`said`] reads what it prints.
    pub fn remote(&self) -> String {
        let mut c = format!("{RUN} {}", quoted(&self.input().unwrap_or_default()));
        for a in self.args() {
            c.push(' ');
            c.push_str(&quoted(&a));
        }
        c
    }
}

fn in_namespace(n: &Name) -> String {
    format!("--namespace={}", n.0)
}

/// One word for every login shell. Nothing given to it can hold a quote, backslash, `!` or line break: the types of
/// [`Ask`] don't let one in.
fn quoted(word: &str) -> String {
    debug_assert!(!word.contains(['\'', '\\', '!', '\n']));
    format!("'{word}'")
}

/// Reads what [`Ask::remote`] printed on the host. A login shell's own greeting before it is skipped.
pub fn said(output: &[u8]) -> Result<Said, Trouble> {
    let cut = output.len() > MAX_ANSWER;
    let text = String::from_utf8_lossy(&output[..output.len().min(MAX_ANSWER)]);
    let mut body: Option<String> = None;
    for l in text.lines().map(|l| l.trim_end_matches('\r')) {
        match (l.strip_prefix(MARK).map(str::trim), &mut body) {
            (Some("none"), None) => return Err(Trouble::NoKubectl),
            (Some("run"), None) => body = Some(String::new()),
            // `timeout` ended it.
            (Some("rc 137" | "rc 124"), Some(_)) => return Err(Trouble::TimedOut),
            (Some(m), Some(b)) if m.starts_with("rc ") => {
                return Ok(Said {
                    well: m == "rc 0",
                    text: std::mem::take(b),
                    cut: false,
                });
            }
            (Some(_), _) => return Err(Trouble::NotUnderstood),
            (None, Some(b)) => {
                b.push_str(l);
                b.push('\n');
            }
            (None, None) => {}
        }
    }
    // Cut off by us: what is there can be shown. Cut off by anybody else: nobody knows how it ended.
    match body {
        Some(text) if cut => Ok(Said {
            well: true,
            text,
            cut,
        }),
        Some(_) => Err(Trouble::CutOff),
        None => Err(Trouble::NotUnderstood),
    }
}

/// What kubectl's error message means.
fn trouble(text: &str) -> Trouble {
    // klog's lines ("E1226 19:03:31.190155 …") say the same before the sentence that is meant for people.
    let log = |l: &str| {
        l.starts_with(['E', 'W', 'I'])
            && l.as_bytes()
                .get(1..5)
                .is_some_and(|d| d.iter().all(u8::is_ascii_digit))
    };
    let lines = || text.lines().filter(|l| !l.trim().is_empty());
    let line = (lines().rfind(|l| !log(l)).or_else(|| lines().next_back())).unwrap_or_default();
    let words = shown(line, MAX_WORDS);
    let s = text.to_ascii_lowercase();
    let has = |any: &[&str]| any.iter().any(|w| s.contains(w));
    if has(&["(conflict)", "uid in the precondition"]) {
        Trouble::Replaced
    } else if has(&["(notfound)"]) {
        Trouble::Gone
    } else if has(&["(forbidden)"]) {
        Trouble::Forbidden(words)
    } else if has(&[
        "(unauthorized)",
        "must be logged in",
        "provide credentials",
        "getting credentials",
        "certificate has expired",
    ]) {
        Trouble::SignIn(words)
    } else if has(&[
        "was refused",
        "unable to connect to the server",
        "i/o timeout",
        "no such host",
        "context deadline exceeded",
        "client.timeout",
        "timed out waiting",
    ]) {
        Trouble::NoCluster(words)
    } else {
        Trouble::Failed(words)
    }
}

fn well(said: &Said) -> Result<&Said, Trouble> {
    if said.well {
        Ok(said)
    } else {
        Err(trouble(&said.text))
    }
}

fn at_most<T>(mut list: Vec<T>, cut: bool) -> Listed<T> {
    let more = cut || list.len() > MAX_ROWS;
    list.truncate(MAX_ROWS);
    Listed { list, more }
}

/// The answer to [`Ask::Contexts`]: the contexts, and how many have a name that MyXterm puts into no command.
pub fn contexts(said: &Said) -> Result<(Listed<Context>, usize), Trouble> {
    let said = well(said)?;
    let names: Vec<&str> = (said.text.lines())
        .filter(|l| !l.trim().is_empty())
        .collect();
    let mut list: Vec<Context> = names.iter().filter_map(|n| Context::new(n)).collect();
    let odd = names.len() - list.len();
    list.sort_by_cached_key(|c| (c.0.to_lowercase(), c.0.clone()));
    list.dedup();
    Ok((at_most(list, said.cut), odd))
}

/// The answer to [`Ask::Current`]; none is no error.
pub fn current(said: &Said) -> Option<Context> {
    let line = said.text.lines().rfind(|l| !l.trim().is_empty())?;
    said.well.then(|| Context::new(line.trim())).flatten()
}

/// The answer to [`Ask::Namespaces`].
pub fn namespaces(said: &Said) -> Result<Listed<Name>, Trouble> {
    let said = well(said)?;
    let list = (said.text.lines())
        .filter_map(|l| Name::new(l.trim().strip_prefix("namespace/")?))
        .collect();
    Ok(at_most(list, said.cut))
}

/// The answer to [`Ask::Pods`] and [`Ask::Pod`]: by namespace and name.
pub fn pods(said: &Said) -> Result<Listed<Pod>, Trouble> {
    let said = well(said)?;
    let mut list: Vec<Pod> = said.text.lines().filter_map(pod).collect();
    list.sort_by(|a, b| (&a.namespace, &a.name).cmp(&(&b.namespace, &b.name)));
    Ok(at_most(list, said.cut))
}

/// The answer to [`Ask::Delete`].
pub fn deleted(said: &Said) -> Result<(), Trouble> {
    well(said).map(|_| ())
}

/// `urlquery` undone; nothing for a missing value.
fn plain(text: &str) -> String {
    let b = text.as_bytes();
    let hex = |i: usize| (*b.get(i)? as char).to_digit(16);
    let (mut out, mut i) = (Vec::with_capacity(b.len()), 0);
    while i < b.len() {
        let code = hex(i + 1).zip(hex(i + 2)).filter(|_| b[i] == b'%');
        out.push(match (b[i], code) {
            (_, Some((h, l))) => (h * 16 + l) as u8,
            (b'+', _) => b' ',
            (c, _) => c,
        });
        i += if code.is_some() { 3 } else { 1 };
    }
    match String::from_utf8_lossy(&out).into_owned() {
        t if t == "<no value>" || t == "<nil>" => String::new(),
        t => t,
    }
}

fn pod(line: &str) -> Option<Pod> {
    let f: Vec<&str> = line.strip_prefix(ROW)?.split('|').collect();
    // The last field ends with a separator: a row that was cut off is none, nor is one with more than was asked for.
    if f.len() != FIELDS || !f[FIELDS - 1].is_empty() {
        return None;
    }
    let mut f = f.into_iter();
    let (namespace, name) = (Name::new(f.next()?)?, Name::new(f.next()?)?);
    let uid = Uid::new(f.next()?)?;
    let phase = shown(&plain(f.next()?), 40);
    let leaving = f.next()? == "1";
    let reason = shown(&plain(f.next()?), 60);
    let node = shown(&plain(f.next()?), MAX_WORDS);
    let owner =
        (f.next()?.split_once('/')).map(|(k, n)| (shown(&plain(k), 60), shown(&plain(n), 253)));
    let since = epoch(f.next()?);
    let (named, states) = (f.next()?, f.next()?);
    let states: Vec<Part> = (states.split(';').filter(|s| !s.is_empty()))
        .filter_map(part)
        .collect();
    let parts: Vec<Part> = (named.split(',').filter_map(Name::new))
        .map(|name| {
            (states.iter().find(|s| s.name == name).cloned()).unwrap_or(Part {
                name,
                ready: false,
                restarts: 0,
                state: String::new(),
            })
        })
        .collect();
    let bad = (parts.iter()).find(|p| !matches!(p.state.as_str(), "" | "Running" | "Completed"));
    let done = parts.iter().any(|p| p.state == "Completed");
    let status = if leaving {
        "Terminating".into()
    } else if !reason.is_empty() {
        reason
    } else if let Some(p) = bad {
        p.state.clone()
    } else if done && !parts.iter().any(Part::runs) {
        "Completed".into()
    } else {
        phase
    };
    Some(Pod {
        namespace,
        name,
        uid,
        status,
        node,
        parts,
        since,
        owner,
        leaving,
    })
}

fn part(text: &str) -> Option<Part> {
    let mut f = text.splitn(4, ',');
    Some(Part {
        name: Name::new(f.next()?)?,
        ready: f.next()? == "true",
        restarts: f.next()?.parse().ok()?,
        state: shown(&plain(f.next()?), 60),
    })
}

/// `2026-12-26T17:02:36Z` in seconds since 1970.
fn epoch(t: &str) -> Option<i64> {
    let n = |r: std::ops::Range<usize>| t.get(r)?.parse::<i64>().ok();
    if t.len() != 20 || !t.ends_with('Z') {
        return None;
    }
    let (y, m, d) = (n(0..4)?, n(5..7)?, n(8..10)?);
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    // Days since 1970-01-01 (Howard Hinnant's `days_from_civil`).
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let year = y.rem_euclid(400);
    let day = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let days = era * 146_097 + year * 365 + year / 4 - year / 100 + day - 719_468;
    Some(days * 86_400 + n(11..13)? * 3600 + n(14..16)? * 60 + n(17..19)?)
}

/// How long ago, as kubectl writes it: "45s", "12m", "7h", "3d".
pub fn age(since: i64, now: i64) -> String {
    let s = (now - since).max(0);
    match s {
        0..120 => format!("{s}s"),
        120..7_200 => format!("{}m", s / 60),
        7_200..172_800 => format!("{}h", s / 3600),
        _ => format!("{}d", s / 86_400),
    }
}

/// A container of a pod a tab is in, or whose log it shows.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PodPlace {
    pub context: Context,
    pub namespace: Name,
    pub pod: Name,
    pub uid: Uid,
    pub container: Name,
    /// The cluster counts as production: its tabs follow the PROD rules, whatever the host's session says.
    pub prod: bool,
}

impl PodPlace {
    /// "shop-prod › apps/web-7d9f › app": the cluster always first.
    pub fn label(&self) -> String {
        format!(
            "{} \u{203a} {}/{} \u{203a} {}",
            self.context.0, self.namespace.0, self.pod.0, self.container.0
        )
    }

    /// What a tab on the host of an SSH session runs.
    pub fn remote(&self, what: What) -> String {
        let program = match what {
            What::Shell => SHELL,
            What::Logs => LOGS,
        };
        let args = [
            &self.context.arg(),
            &in_namespace(&self.namespace),
            &self.pod.0,
            &self.container.0,
            &self.uid.0,
        ];
        (args.into_iter()).fold(program.to_owned(), |c, a| c + " " + &quoted(a))
    }

    /// What a tab of this computer gives to kubectl. Nothing checks the UID here: ask with [`Ask::Pod`] first.
    pub fn args(&self, what: What) -> Vec<String> {
        let mut v = vec![self.context.arg(), in_namespace(&self.namespace)];
        let c = &self.container.0;
        v.extend(
            match what {
                What::Shell => vec![
                    "exec",
                    "-it",
                    &self.pod.0,
                    "-c",
                    c,
                    "--",
                    "sh",
                    "-c",
                    ANY_SHELL,
                ],
                What::Logs => vec!["logs", "-c", c, "--tail=500", "-f", "--", &self.pod.0],
            }
            .into_iter()
            .map(str::to_owned),
        );
        v
    }
}

#[cfg(test)]
#[path = "kube_live.rs"]
mod live;
#[cfg(test)]
#[path = "kube_tests.rs"]
mod tests;
