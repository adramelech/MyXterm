//! "Kubernetes pods…" (CONT-001, PROTO-104): the pods of a cluster, through the `kubectl` of the host in front or of
//! this computer. The context is chosen from a list first and named on every page, tab and question; a shell in a pod or
//! its log opens in a new tab, and a pod can be deleted (which restarts it when a controller owns it) after a question.
//! What is asked and how the answer is read is `crates/containers`' ([`kube`]).
//!
//! A context whose name says production, or that the user marked, follows the PROD rules whatever the host's own session
//! says: its tabs are PROD, and a pod's name is typed before it is deleted.

use super::list_sheet::{Cell, Line, ListSheet, Press, Question, Source, beside};
use super::workspaces_view::ColdTab;
use super::*;
use futures::FutureExt as _;
use futures::future::BoxFuture;
use myxterm_containers::kube::{
    self, After, Ask, Context as Cluster, Name, Pod, PodPlace, Said, Trouble, Uid,
};
use myxterm_containers::{Place, What};
use myxterm_files::Channels;
use std::sync::Arc;
use std::time::Duration;

/// kubectl itself waits [`kube::CLUSTER_WAITS`] seconds, for some questions more than once.
const ANSWER: Duration = Duration::from_secs(20);
/// A host ends kubectl itself where it can, and says so: a little longer than that.
const HOST_ANSWER: Duration = Duration::from_secs(kube::HOST_ENDS_IT + 4);
/// Most contexts the user marks.
const MAX_MARKS: usize = 200;

/// Whose `kubectl` is asked.
enum Via {
    /// The host of an SSH pane, over the pane's own connection.
    Host {
        link: Arc<dyn Channels>,
        view: Entity<TerminalView>,
        name: String,
    },
    /// The tab in front is on another host that can't be asked, and why. This computer's kubectl may know other
    /// clusters, so it is asked only when the user says so (BUG-280).
    Nobody {
        /// The terminal, or the environment of another kind of tab.
        of: Result<Entity<TerminalView>, Option<String>>,
        name: String,
        why: &'static str,
    },
    Here,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Page {
    Clusters,
    Namespaces,
    Pods,
}

pub(super) struct Kube {
    via: Via,
    /// This computer's own can be asked ([`crate::platform::KUBECTL_HERE`]).
    here: bool,
    /// The host of the tab in front when the sheet was opened, to switch back to.
    host: Option<(Arc<dyn Channels>, Entity<TerminalView>, String)>,
    page: Page,
    clusters: Vec<Cluster>,
    /// Contexts whose names MyXterm puts into no command.
    odd: usize,
    current: Option<Cluster>,
    /// The contexts the user marked as production (`prod_clusters` of the settings).
    marks: Vec<String>,
    /// The contexts whose pods were shown last, newest first: they head the list (`recent_clusters` of the settings).
    recent: Vec<String>,
    cluster: Option<Cluster>,
    /// `None`: all.
    namespace: Option<Name>,
    names: Vec<Name>,
    pods: Vec<Pod>,
    more: bool,
    asking: bool,
    trouble: Option<String>,
    /// When the list was read, for the ages.
    now: i64,
}

/// What a question is about.
#[derive(Clone)]
pub(super) enum Act {
    Delete(Delete),
    /// The user's mark is taken off this cluster.
    Unmark(Cluster),
}

#[derive(Clone)]
pub(super) struct Delete {
    cluster: Cluster,
    namespace: Name,
    pod: Name,
    uid: Uid,
    again: bool,
}

fn show_pods() -> &'static str {
    tr!("Show pods")
}

fn all_namespaces() -> &'static str {
    tr!("All namespaces")
}

/// The user's own words for production count too.
fn says_prod(c: &Cluster) -> bool {
    c.says_prod(myxterm_sessions::is_prod_env)
}

/// What a settings file may hold.
pub(super) fn checked_marks(list: &[String]) -> Vec<String> {
    let mut v: Vec<String> = (list.iter())
        .filter_map(|m| Cluster::new(m))
        .map(|m| m.as_str().to_owned())
        .take(MAX_MARKS)
        .collect();
    v.dedup();
    v
}

pub(super) fn checked_recent(list: &[String]) -> Vec<String> {
    let mut v = checked_marks(list);
    v.truncate(crate::app_settings::RECENT_MAX);
    v
}

/// Those used last first, the others as they were.
fn recent_first(clusters: &mut [Cluster], recent: &[String]) {
    let place = |c: &Cluster| recent.iter().position(|r| r == c.as_str());
    clusters.sort_by_key(|c| place(c).unwrap_or(usize::MAX));
}

/// Why there is no answer, and whether what was asked for may have happened all the same.
type No = (String, bool);

/// The desktop starts an app without the shell's profile (macOS: PATH is only the system's four folders).
fn profile_not_seen() -> &'static str {
    tr!(
        "MyXterm started from the Dock or a menu doesn't see a PATH or KUBECONFIG that only your shell's profile sets."
    )
}

/// kubectl ran longer than it may. A sign-in in the browser can't be finished in that time.
fn too_slow(ask: &Ask) -> String {
    match ask.context() {
        None => tr!("kubectl didn't answer.").into(),
        Some(c) => tr!(
            "kubectl didn't answer in time. If this cluster signs in through a browser, run this once in a terminal on the same computer, then refresh: {command}",
            command = format!("kubectl --context={} get pods", c.as_str())
        ),
    }
}

fn unreadable() -> &'static str {
    tr!("kubectl's answer can't be read.")
}

fn words(t: &Trouble, here: bool) -> String {
    let said = |first: &str, w: &str| match w {
        "" => first.to_owned(),
        w => format!("{first} {w}"),
    };
    match t {
        Trouble::NoKubectl if here => {
            let no = tr!(
                "kubectl isn't on this computer, or not where MyXterm looks: the folders of PATH and the usual places."
            );
            match cfg!(windows) {
                true => no.into(),
                false => format!("{no} {}", profile_not_seen()),
            }
        }
        Trouble::TimedOut => tr!("kubectl didn't answer.").into(),
        Trouble::NoKubectl => tr!("This host has no kubectl.").into(),
        Trouble::CutOff => unreadable().into(),
        Trouble::NotUnderstood if here => unreadable().into(),
        Trouble::NotUnderstood => tr!("This host doesn't run commands beside the terminal.").into(),
        Trouble::Forbidden(w) => said(tr!("This account may not do that."), w),
        Trouble::SignIn(w) => said(tr!("The cluster wants a new sign-in."), w),
        Trouble::NoCluster(w) => said(tr!("The cluster doesn't answer."), w),
        Trouble::Gone => tr!("This pod is gone. Look at the list again.").into(),
        Trouble::Replaced => {
            tr!("Another pod has this name by now. Nothing was deleted; look at the list again.")
                .into()
        }
        Trouble::Failed(w) => said(tr!("kubectl failed."), w),
    }
}

#[cfg(not(test))]
use myxterm_local_tool::kubectl;

/// Tests have a made-up one or none: the real one of the computer they run on is never asked.
#[cfg(test)]
fn kubectl() -> Option<myxterm_local_tool::Tool> {
    let dir = std::env::var_os("MYX_TEST_KUBECTL")?;
    let path = std::env::var_os("PATH");
    myxterm_local_tool::find("kubectl", &[dir.into()], path.as_deref())
}

/// Asks this computer's kubectl; blocks.
fn ask_here(ask: &Ask) -> Result<Said, No> {
    let tool = kubectl().ok_or_else(|| (words(&Trouble::NoKubectl, true), false))?;
    let input = ask.input();
    let most = kube::MAX_ANSWER;
    let r = myxterm_local_tool::ask(
        &tool,
        &ask.args(),
        input.as_deref().map(str::as_bytes),
        most,
        ANSWER,
    )
    .map_err(|e| match e {
        myxterm_local_tool::Failed::TimedOut => (too_slow(ask), true),
        myxterm_local_tool::Failed::NotStarted(e) => {
            (tr!("kubectl couldn't be started: {e}", e = e), false)
        }
    })?;
    let text = match r.ok {
        true => String::from_utf8_lossy(&r.out).into_owned(),
        false => format!(
            "{}\n{}",
            String::from_utf8_lossy(&r.out),
            String::from_utf8_lossy(&r.err)
        ),
    };
    Ok(Said {
        well: r.ok,
        text,
        cut: r.cut,
    })
}

impl Kube {
    /// What kubectl says, and what `read` makes of it.
    fn ask<T: Send + 'static>(
        &self,
        ask: Ask,
        read: impl FnOnce(&Said) -> Result<T, Trouble> + Send + 'static,
        cx: &App,
    ) -> BoxFuture<'static, Result<T, String>> {
        let asked = self.ask_to_change(ask, read, cx);
        async move { asked.await.map_err(|(why, _)| why) }.boxed()
    }

    fn ask_to_change<T: Send + 'static>(
        &self,
        ask: Ask,
        read: impl FnOnce(&Said) -> Result<T, Trouble> + Send + 'static,
        cx: &App,
    ) -> BoxFuture<'static, Result<T, No>> {
        match &self.via {
            Via::Host { link, .. } => {
                let said = containers_view::say(
                    link.clone(),
                    ask.remote(),
                    kube::MAX_ANSWER,
                    HOST_ANSWER,
                    cx.background_executor().clone(),
                );
                async move {
                    let out = said.await.map_err(|e| match e {
                        e if e == containers_view::silent() => (too_slow(&ask), true),
                        e => (e, true),
                    })?;
                    kube::said(&out)
                        .and_then(|s| read(&s))
                        .map_err(|t| match &t {
                            Trouble::TimedOut => (too_slow(&ask), true),
                            t => (words(t, false), t.leaves_open()),
                        })
                }
                .boxed()
            }
            Via::Nobody { why, .. } => {
                let why = (*why).to_owned();
                async move { Err((why, false)) }.boxed()
            }
            Via::Here => async move {
                let no = |t: Trouble| (words(&t, true), t.leaves_open());
                beside(move || ask_here(&ask).and_then(|s| read(&s).map_err(no)))
                    .await
                    .unwrap_or_else(|| Err(no(Trouble::NotUnderstood)))
            }
            .boxed(),
        }
    }

    /// The environment of the host in front.
    fn host_env(&self, cx: &App) -> Option<String> {
        match &self.via {
            Via::Host { view, .. } | Via::Nobody { of: Ok(view), .. } => {
                (view.read(cx).link().prod()).then(|| "prod".to_owned())
            }
            Via::Nobody { of: Err(env), .. } => env.clone(),
            Via::Here => None,
        }
    }

    fn is_prod(&self, c: &Cluster) -> bool {
        says_prod(c) || self.marks.iter().any(|m| m == c.as_str())
    }

    /// The rows of the pods' page: one for every container.
    fn parts(&self) -> impl Iterator<Item = (&Pod, &kube::Part)> {
        (self.pods.iter()).flat_map(|p| p.parts.iter().map(move |c| (p, c)))
    }

    /// The namespaces to choose from: all of them (`None`), the known ones, and the one that was typed.
    fn choices(&self, typed: &str) -> Vec<Option<Name>> {
        let mut v: Vec<Option<Name>> = std::iter::once(None)
            .chain(self.names.iter().cloned().map(Some))
            .collect();
        if let Some(n) = Name::new(typed).filter(|n| !self.names.contains(n)) {
            v.push(Some(n));
        }
        v
    }

    fn place(&self, p: &Pod, c: &kube::Part, what: What) -> Option<Place> {
        let context = self.cluster.clone()?;
        Some(Place::in_pod(
            PodPlace {
                prod: self.is_prod(&context),
                context,
                namespace: p.namespace.clone(),
                pod: p.name.clone(),
                uid: p.uid.clone(),
                container: c.name.clone(),
            },
            what,
        ))
    }
}

fn full(p: &Pod) -> String {
    format!("{}/{}", p.namespace.as_str(), p.name.as_str())
}

/// The state, and how often it was restarted.
fn state_of(p: &Pod, c: &kube::Part) -> (String, String) {
    let state = match (p.is_leaving(), c.state.as_str()) {
        (true, _) | (_, "") => p.status.clone(),
        (_, s) => s.to_owned(),
    };
    let not_ready = c.runs() && !c.ready && !p.is_leaving();
    let mut v = vec![state];
    if not_ready {
        v.push(tr!(ctx = "a container of a pod", "not ready").into());
    }
    let restarts = match c.restarts {
        0 => String::new(),
        n => trn!(
            ctx = "a container of a pod",
            n = n as usize,
            one = "{n} restart",
            other = "{n} restarts"
        ),
    };
    (v.join(" \u{b7} "), restarts)
}

/// Whether the pod with this UID is still there.
fn same(uid: Uid) -> impl FnOnce(&Said) -> Result<(), Trouble> + Send + 'static {
    move |s| match kube::pods(s)?.list.first() {
        None => Err(Trouble::Gone),
        Some(p) if p.uid != uid => Err(Trouble::Replaced),
        Some(_) => Ok(()),
    }
}

type View = ListSheet<Kube>;

fn turn(v: &mut View, page: Page, window: &mut Window, cx: &mut Context<View>) {
    v.s.page = page;
    v.s.trouble = None;
    match page {
        Page::Clusters => v.s.cluster = None,
        Page::Namespaces => v.s.names.clear(),
        Page::Pods => v.s.pods.clear(),
    }
    v.turned(window, cx);
    Kube::refresh(v, cx);
}

impl Source for Kube {
    type Act = Act;
    const ID: &'static str = "kube"; // l10n: not-ui id

    fn title(&self) -> &'static str {
        match self.page {
            Page::Clusters => tr!("Kubernetes: choose a cluster"),
            Page::Namespaces => tr!("Kubernetes: choose a namespace"),
            Page::Pods => tr!("Kubernetes pods"),
        }
    }

    fn refresh(v: &mut View, cx: &mut Context<View>) {
        v.s.asking = true;
        v.s.trouble = None;
        let failed = |v: &mut View, e: String| v.s.trouble = Some(e);
        match (v.s.page, v.s.cluster.clone()) {
            (Page::Namespaces, Some(c)) => {
                let asked = v.s.ask(Ask::Namespaces(c), kube::namespaces, cx);
                let done = move |v: &mut View,
                                 r: Result<kube::Listed<Name>, String>,
                                 _: &mut Context<View>| {
                    v.s.asking = false;
                    match r {
                        Ok(l) => (v.s.names, v.s.more) = (l.list, l.more),
                        Err(e) => failed(v, e),
                    }
                };
                v.ask(asked, done, cx);
            }
            (Page::Pods, Some(c)) => {
                let asked = (v.s).ask(Ask::Pods(c, v.s.namespace.clone()), kube::pods, cx);
                let done = move |v: &mut View,
                                 r: Result<kube::Listed<Pod>, String>,
                                 _: &mut Context<View>| {
                    v.s.asking = false;
                    v.s.now = now();
                    match r {
                        Ok(l) => (v.s.pods, v.s.more) = (l.list, l.more),
                        // What was listed before may no longer be so.
                        Err(e) => {
                            v.s.pods.clear();
                            failed(v, e);
                        }
                    }
                };
                v.ask(asked, done, cx);
            }
            _ => {
                let list = v.s.ask(Ask::Contexts, kube::contexts, cx);
                let current = v.s.ask(Ask::Current, |s| Ok(kube::current(s)), cx);
                let asked = async move {
                    // kubectl of a host is asked one thing after the other: a host may allow few channels at once.
                    let list = list.await?;
                    Ok((list, current.await.ok().flatten()))
                };
                type Contexts = ((kube::Listed<Cluster>, usize), Option<Cluster>);
                let done =
                    move |v: &mut View, r: Result<Contexts, String>, _: &mut Context<View>| {
                        v.s.asking = false;
                        match r {
                            Ok(((l, odd), current)) => {
                                (v.s.clusters, v.s.more, v.s.odd) = (l.list, l.more, odd);
                                recent_first(&mut v.s.clusters, &v.s.recent);
                                v.s.current = current;
                            }
                            Err(e) => {
                                v.s.clusters.clear();
                                failed(v, e);
                            }
                        }
                    };
                v.ask(asked, done, cx);
            }
        }
    }

    fn lines(&self, typed: &str) -> Vec<Line> {
        match self.page {
            Page::Clusters => (self.clusters.iter())
                .map(|c| Line {
                    key: c.as_str().into(),
                    dot: None,
                    env: self.is_prod(c).then(|| "prod".into()),
                    cells: vec![
                        Cell::name(0.7, c.as_str()),
                        Cell::new(
                            0.3,
                            match self.current.as_ref() == Some(c) {
                                true => tr!("kubectl's current context"),
                                false if self.recent.iter().any(|r| r == c.as_str()) => {
                                    tr!(ctx = "a cluster", "used recently")
                                }
                                false => "",
                            },
                        ),
                    ],
                    whole: c.as_str().into(),
                })
                .collect(),
            Page::Namespaces => (self.choices(typed).iter())
                .map(|n| {
                    let text = n.as_ref().map_or(all_namespaces(), |n| n.as_str());
                    let mut cell = Cell::name(1.0, text);
                    cell.mono = n.is_some();
                    Line {
                        key: n.as_ref().map_or("*", |n| n.as_str()).into(),
                        dot: None,
                        env: None,
                        cells: vec![cell],
                        whole: text.into(),
                    }
                })
                .collect(),
            Page::Pods => (self.parts())
                .map(|(p, c)| {
                    let (state, restarts) = state_of(p, c);
                    let age = p.since.map_or(String::new(), |s| kube::age(s, self.now));
                    let done = c.state == "Completed";
                    let col = match () {
                        _ if done => color::TEXT_TERTIARY,
                        _ if c.ready && !p.is_leaving() => color::OK,
                        _ => color::WARN,
                    };
                    let after = match p.after() {
                        After::New(o) | After::Maybe(o) => o,
                        After::Gone | After::Stays => String::new(),
                    };
                    Line {
                        key: format!("{} {}", p.uid.as_str(), c.name.as_str()),
                        dot: Some((col, c.runs())),
                        env: None,
                        cells: vec![
                            Cell::name(0.42, full(p)),
                            Cell::name(0.16, c.name.as_str()),
                            Cell {
                                end: match restarts.is_empty() {
                                    true => String::new(),
                                    false => format!("\u{b7} {restarts}"),
                                },
                                ..Cell::new(0.25, state.clone())
                            },
                            Cell::new(0.11, p.node.clone()),
                            Cell::new(0.06, age.clone()),
                        ],
                        whole: [
                            format!("{} \u{203a} {}", full(p), c.name.as_str()),
                            [state, restarts]
                                .into_iter()
                                .filter(|t| !t.is_empty())
                                .collect::<Vec<_>>()
                                .join(" \u{b7} "),
                            p.node.clone(),
                            after,
                            age,
                        ]
                        .into_iter()
                        .filter(|t| !t.is_empty())
                        .collect::<Vec<_>>()
                        .join("\n"),
                    }
                })
                .collect(),
        }
    }

    fn whose(&self, cx: &App) -> (Option<String>, String) {
        let through = match &self.via {
            Via::Host { name, .. } => tr!("through kubectl on {host}", host = name),
            Via::Nobody { name, .. } => name.clone(),
            Via::Here => tr!("through kubectl on this computer").to_owned(),
        };
        let host_env = self.host_env(cx);
        match &self.cluster {
            None => (host_env, through),
            Some(c) => {
                let env = match self.is_prod(c) {
                    true => Some("prod".into()),
                    false => host_env,
                };
                let space = match (&self.namespace, self.page) {
                    (_, Page::Namespaces) => String::new(),
                    (Some(n), _) => format!(" \u{b7} {}", n.as_str()),
                    (None, _) => format!(" \u{b7} {}", all_namespaces()),
                };
                (env, format!("{}{space} \u{b7} {through}", c.as_str()))
            }
        }
    }

    fn of_row(&self, i: usize) -> Vec<Press> {
        use ButtonKind::{Primary, Secondary};
        match self.page {
            Page::Clusters => {
                let Some(c) = self.clusters.get(i) else {
                    return Vec::new();
                };
                let mut v = vec![Press::new("kube-open", show_pods(), Primary)];
                // One whose name says it is production stays so.
                if !says_prod(c) {
                    let label = match self.is_prod(c) {
                        true => tr!(ctx = "a cluster", "Not PROD"),
                        false => tr!(ctx = "a cluster", "Mark as PROD"),
                    };
                    v.push(Press::new("kube-mark", label, Secondary));
                }
                v
            }
            Page::Namespaces => vec![Press::new("kube-choose", show_pods(), Primary)],
            Page::Pods => {
                let Some((p, c)) = self.parts().nth(i) else {
                    return Vec::new();
                };
                let mut v = Vec::new();
                if c.runs() {
                    v.push(Press::new("kube-shell", tr!("Open a shell"), Primary));
                }
                let kind = if c.runs() { Secondary } else { Primary };
                v.push(Press::new(
                    "kube-logs",
                    super::containers_view::show_logs(),
                    kind,
                ));
                match p.after() {
                    _ if p.is_leaving() => {}
                    After::Stays => {}
                    After::New(_) => v.push(Press::new(
                        "kube-delete",
                        tr!(ctx = "button: restart a pod, asks first", "Restart\u{2026}"),
                        Secondary,
                    )),
                    After::Maybe(_) | After::Gone => v.push(Press::new(
                        "kube-delete",
                        tr!(ctx = "button: delete a pod, asks first", "Delete\u{2026}"),
                        Secondary,
                    )),
                }
                v
            }
        }
    }

    fn of_all(&self) -> Vec<Press> {
        let ghost = |id, label: String| Press::new(id, label, ButtonKind::Ghost);
        let mut v = Vec::new();
        match self.page {
            Page::Clusters => match (&self.via, &self.host) {
                (Via::Host { .. } | Via::Nobody { .. }, _) if !self.here => {}
                (Via::Host { .. } | Via::Nobody { .. }, _) => v.push(ghost(
                    "kube-here",
                    tr!("Use kubectl on this computer").to_owned(),
                )),
                (Via::Here, Some((_, _, name))) => v.push(ghost(
                    "kube-host",
                    tr!("Use kubectl on {host}", host = name),
                )),
                (Via::Here, None) => {}
            },
            Page::Pods => {
                v.push(ghost("kube-clusters", tr!("Clusters\u{2026}").into()));
                v.push(ghost("kube-namespaces", tr!("Namespace\u{2026}").into()));
            }
            Page::Namespaces => {}
        }
        v.push(ghost(
            "kube-refresh",
            tr!(ctx = "containers of a host", "Refresh").into(),
        ));
        v
    }

    fn press(
        v: &mut View,
        id: &'static str,
        row: Option<usize>,
        window: &mut Window,
        cx: &mut Context<View>,
    ) {
        v.said = None;
        match (id, row) {
            ("kube-refresh", _) => Kube::refresh(v, cx),
            ("kube-clusters", _) => turn(v, Page::Clusters, window, cx),
            ("kube-namespaces", _) => turn(v, Page::Namespaces, window, cx),
            ("kube-here", _) => {
                v.s.via = Via::Here;
                v.s.clusters.clear();
                turn(v, Page::Clusters, window, cx);
            }
            ("kube-host", _) => {
                if let Some((link, view, name)) = v.s.host.clone() {
                    v.s.via = Via::Host { link, view, name };
                    v.s.clusters.clear();
                    turn(v, Page::Clusters, window, cx);
                }
            }
            ("kube-open", Some(i)) => {
                v.s.cluster = v.s.clusters.get(i).cloned();
                v.s.namespace = None;
                if let Some(c) = v.s.cluster.clone() {
                    let recent = (v.ws).update(cx, |ws, _| ws.used_cluster(&c));
                    v.s.recent = recent.unwrap_or_default();
                }
                turn(v, Page::Pods, window, cx);
            }
            ("kube-mark", Some(i)) => {
                if let Some(c) = v.s.clusters.get(i).cloned() {
                    match v.s.is_prod(&c) {
                        true => ask_unmark(v, c, window, cx),
                        false => mark(v, &c, true, cx),
                    }
                }
            }
            ("kube-choose", Some(i)) => {
                let typed = v.search.read(cx).text();
                if let Some(n) = v.s.choices(typed.trim()).get(i).cloned() {
                    v.s.namespace = n;
                    turn(v, Page::Pods, window, cx);
                }
            }
            ("kube-shell", Some(i)) => open(v, i, What::Shell, cx),
            ("kube-logs", Some(i)) => open(v, i, What::Logs, cx),
            ("kube-delete", Some(i)) => ask_delete(v, i, window, cx),
            _ => {}
        }
    }

    fn notes(&self) -> Vec<(bool, String)> {
        let mut v = Vec::new();
        if self.asking {
            v.push((false, tr!("Asking kubectl\u{2026}").into()));
            return v;
        }
        if let Some(t) = &self.trouble {
            v.push((true, t.clone()));
        }
        match self.page {
            Page::Clusters => {
                if self.trouble.is_none() && self.clusters.is_empty() && self.odd == 0 {
                    v.push((
                        false,
                        tr!("kubectl has no contexts: its settings (~/.kube/config) name no cluster.")
                            .into(),
                    ));
                    if matches!(self.via, Via::Here) && !cfg!(windows) {
                        v.push((false, profile_not_seen().into()));
                    }
                }
                if self.odd > 0 {
                    v.push((
                        true,
                        trn!(
                            n = self.odd,
                            one = "{n} context isn't listed: its name has characters that MyXterm doesn't put into a command.",
                            other = "{n} contexts aren't listed: their names have characters that MyXterm doesn't put into a command."
                        ),
                    ));
                }
            }
            Page::Namespaces => v.push((
                false,
                tr!("A namespace that isn't listed: type its name.").into(),
            )),
            Page::Pods => {
                if self.trouble.is_some() && self.namespace.is_none() {
                    v.push((
                        false,
                        tr!("An account that sees one namespace only: choose it with \u{201c}Namespace\u{2026}\u{201d}.")
                            .into(),
                    ));
                } else if self.trouble.is_none() && self.pods.is_empty() {
                    v.push((false, tr!("There are no pods.").into()));
                }
            }
        }
        if self.more {
            v.push((false, tr!("There are more than this list shows.").into()));
        }
        v
    }

    fn back(v: &mut View, window: &mut Window, cx: &mut Context<View>) -> bool {
        match v.s.page {
            Page::Clusters => return false,
            Page::Namespaces => turn(v, Page::Pods, window, cx),
            Page::Pods => turn(v, Page::Clusters, window, cx),
        }
        true
    }

    fn prod(&self, act: &Act, cx: &App) -> bool {
        // Nothing of the cluster changes with its mark.
        let Act::Delete(act) = act else {
            return false;
        };
        myxterm_sessions::is_prod_tag(self.host_env(cx).as_deref()) || self.is_prod(&act.cluster)
    }

    fn go(v: &mut View, act: Act, cx: &mut Context<View>) {
        let d = match act {
            Act::Delete(d) => d,
            Act::Unmark(c) => return mark(v, &c, false, cx),
        };
        let name = format!("{}/{}", d.namespace.as_str(), d.pod.as_str());
        let (context, again) = (d.cluster.as_str().to_owned(), d.again);
        let ask = Ask::Delete(d.cluster, d.namespace, d.pod, d.uid);
        let asked = v.s.ask_to_change(ask, kube::deleted, cx);
        let busy = match again {
            true => tr!("Restarting {name}\u{2026}", name = name),
            false => tr!("Deleting {name}\u{2026}", name = name),
        };
        let work = async move {
            match (asked.await, again) {
                (Ok(()), true) => (
                    false,
                    tr!(
                        "{name} in \u{201c}{context}\u{201d} is ending; a new pod takes its place.",
                        name = name,
                        context = context
                    ),
                ),
                (Ok(()), false) => (
                    false,
                    tr!(
                        "{name} in \u{201c}{context}\u{201d} was deleted.",
                        name = name,
                        context = context
                    ),
                ),
                (Err((why, true)), _) => (
                    true,
                    tr!(
                        "MyXterm doesn't know whether {name} in \u{201c}{context}\u{201d} was deleted. {why} Look at the list again.",
                        name = name,
                        context = context,
                        why = why
                    ),
                ),
                (Err((why, false)), _) => (
                    true,
                    tr!(
                        "{name} in \u{201c}{context}\u{201d} wasn't deleted. {why}",
                        name = name,
                        context = context,
                        why = why
                    ),
                ),
            }
        };
        v.carry_out(busy, work, cx);
    }
}

/// A shell or the log in a new tab.
fn open(v: &mut View, i: usize, what: What, cx: &mut Context<View>) {
    let row = v.s.parts().nth(i);
    let Some(place) = row.and_then(|(p, c)| v.s.place(p, c, what)) else {
        return;
    };
    if let Via::Host { view, .. } = &v.s.via {
        // The tab's own command asks for the UID first.
        let view = view.clone();
        v.close_and(
            move |ws, window, cx| ws.open_container(&view, place, window, cx),
            cx,
        );
        return;
    }
    let Some(pod) = place.pod().cloned() else {
        return;
    };
    let ask = Ask::Pod(pod.context.clone(), pod.namespace.clone(), pod.pod.clone());
    let asked = v.s.ask(ask, same(pod.uid.clone()), cx);
    v.s.asking = true;
    // The answer may take a while. Whoever typed, moved or pressed something meanwhile doesn't expect a shell under the
    // keyboard any more (review KM2).
    let stirred = v.stirred;
    v.ask(
        asked,
        move |v, r, cx| {
            v.s.asking = false;
            match r {
                Ok(()) if v.stirred != stirred => {
                    let there = tr!("The pod is still there. Press again to open it.");
                    v.said = Some((false, there.into()));
                }
                Ok(()) => v.close_and(
                    move |ws, window, cx| ws.open_pod_here(place, window, cx),
                    cx,
                ),
                Err(e) => v.said = Some((true, e)),
            }
        },
        cx,
    );
}

fn mark(v: &mut View, c: &Cluster, on: bool, cx: &mut Context<View>) {
    let marks = (v.ws).update(cx, |ws, cx| ws.mark_cluster(c, on, cx));
    v.s.marks = marks.unwrap_or_default();
    v.changed(cx);
}

/// Without the mark a pod is deleted without its name being typed: not by one key (review KS3).
fn ask_unmark(v: &mut View, c: Cluster, window: &mut Window, cx: &mut Context<View>) {
    let q = Question {
        title: tr!(
            "Take the PROD mark off \u{201c}{name}\u{201d}?",
            name = c.as_str()
        ),
        text: vec![
            tr!(
                "{name} will no longer count as production: its pods are deleted without typing a name, and new tabs aren't PROD. Tabs that are open stay PROD.",
                name = c.as_str()
            ),
            tr!(
                "The mark belongs to the name: every cluster with this name loses it, on whichever host you see it."
            )
            .into(),
        ],
        go: tr!(button, "Take the mark off").into(),
        name: String::new(),
        act: Act::Unmark(c),
    };
    v.question(q, async { Ok(()) }, window, cx);
}

fn ask_delete(v: &mut View, i: usize, window: &mut Window, cx: &mut Context<View>) {
    let Some(c) = v.s.cluster.clone() else {
        return;
    };
    let Some(p) = v.s.parts().nth(i).map(|(p, _)| p.clone()) else {
        return;
    };
    let name = p.name.as_str();
    let after = p.after();
    let (title, go, then) = match &after {
        After::Stays => return,
        After::New(owner) => (
            tr!("Restart the pod \u{201c}{name}\u{201d}?", name = name),
            tr!(
                button,
                ctx = "button: {name} is a pod",
                "Restart {name}",
                name = name
            ),
            tr!(
                "Kubernetes restarts a pod by deleting it: {owner} starts a new one in its place, with empty temporary files. Programs that use it lose their connection.",
                owner = owner
            ),
        ),
        After::Maybe(owner) => (
            tr!("Delete the pod \u{201c}{name}\u{201d}?", name = name),
            tr!(
                button,
                ctx = "button: {name} is a pod",
                "Delete {name}",
                name = name
            ),
            tr!(
                "It belongs to {owner}, which decides whether a new one is started. Its logs go with it.",
                owner = owner
            ),
        ),
        After::Gone => (
            tr!("Delete the pod \u{201c}{name}\u{201d}?", name = name),
            tr!(
                button,
                ctx = "button: {name} is a pod",
                "Delete {name}",
                name = name
            ),
            tr!("Nothing starts it again: it is gone for good, its logs too.").into(),
        ),
    };
    let act = Act::Delete(Delete {
        cluster: c.clone(),
        namespace: p.namespace.clone(),
        pod: p.name.clone(),
        uid: p.uid.clone(),
        again: matches!(after, After::New(_)),
    });
    let ask = Ask::Pod(c, p.namespace.clone(), p.name.clone());
    let look = v.s.ask(ask, same(p.uid.clone()), cx);
    let q = Question {
        act,
        title,
        text: vec![format!("{} \u{b7} {}", full(&p), p.status), then],
        go,
        name: name.to_owned(),
    };
    v.question(q, look, window, cx);
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

impl Workspace {
    /// Through the host of the tab in front, else through this computer's own kubectl. A tab of another host that can't be
    /// asked is no reason to ask this computer: the sheet says why, and the user chooses. Neither chooses a cluster: the
    /// contexts are shown first.
    pub(super) fn open_kube(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let not_ssh = tr!("Of other computers, only the host of an SSH terminal can be asked.");
        let (via, host) = match self.tabs.get(self.active_in(window)) {
            Some(Tab::Terminal(t)) => {
                let p = t.pane();
                let view = p.view.clone();
                let name = match view.read(cx).identity() {
                    Identity::Local { .. } | Identity::Pod { .. } => None,
                    Identity::Ssh(t) => Some(t.label()),
                    other => Some(other.default_title()),
                };
                let link = self.containers_link(p);
                let why = tmux_view::unavailable(p, link.as_deref(), not_ssh, cx);
                match (name, link, why) {
                    (None, ..) => (Via::Here, None),
                    (Some(name), Some(link), None) => {
                        let host = Some((link.clone(), view.clone(), name.clone()));
                        (Via::Host { link, view, name }, host)
                    }
                    (Some(name), _, why) => {
                        let why = why.unwrap_or(not_ssh);
                        (
                            Via::Nobody {
                                of: Ok(view),
                                name,
                                why,
                            },
                            None,
                        )
                    }
                }
            }
            // Files, a desktop, a page or a saved tab of another host.
            Some(
                t @ (Tab::Commander(_)
                | Tab::Preview(_)
                | Tab::Compare(_)
                | Tab::Editor(_)
                | Tab::Rdp(_)
                | Tab::Vnc(_)
                | Tab::Web(_)
                | Tab::Cold(ColdTab {
                    local_only: false, ..
                })),
            ) => {
                let of = Err(self.tab_env(t, cx));
                let name = self.tab_title(t, cx);
                let why = not_ssh;
                (Via::Nobody { of, name, why }, None)
            }
            _ => (Via::Here, None),
        };
        let here = self.kubectl_here;
        if !here && matches!(via, Via::Here) {
            self.banner = Some(crate::edition::pods_on_a_host().into());
            return cx.notify();
        }
        let s = Kube {
            via,
            here,
            host,
            page: Page::Clusters,
            clusters: Vec::new(),
            odd: 0,
            current: None,
            marks: self.prod_clusters.clone(),
            recent: self.recent_clusters.clone(),
            cluster: None,
            namespace: None,
            names: Vec::new(),
            pods: Vec::new(),
            more: false,
            asking: false,
            trouble: None,
            now: now(),
        };
        self.open_list(s, window, cx);
    }

    /// The contexts used last, this one first.
    fn used_cluster(&mut self, c: &Cluster) -> Vec<String> {
        if self.recent_clusters.first().is_none_or(|f| f != c.as_str()) {
            crate::app_settings::push_recent(&mut self.recent_clusters, c.as_str());
            self.save_settings();
        }
        self.recent_clusters.clone()
    }

    /// Marks a context as production (`on`), or takes the mark away; the marks after it. Open tabs of a cluster that became
    /// PROD are PROD at once; none stops being it before it is closed.
    fn mark_cluster(&mut self, c: &Cluster, on: bool, cx: &mut Context<Self>) -> Vec<String> {
        let at = self.prod_clusters.iter().position(|m| m == c.as_str());
        match at {
            Some(i) if !on => {
                self.prod_clusters.remove(i);
            }
            None if on && self.prod_clusters.len() < MAX_MARKS => {
                self.prod_clusters.push(c.as_str().to_owned());
                for t in self.tabs.iter_mut() {
                    let Tab::Terminal(t) = t else { continue };
                    for p in &mut t.panes {
                        let inside = p.view.read(cx).identity().container();
                        if inside
                            .and_then(|p| p.pod())
                            .is_some_and(|p| &p.context == c)
                        {
                            p.prod_cluster = true;
                            (p.view)
                                .update(cx, |v, cx| v.rebind_safety(true, Some("prod".into()), cx));
                        }
                    }
                }
            }
            _ => {}
        }
        self.save_settings();
        cx.notify();
        self.prod_clusters.clone()
    }

    /// A tab that runs this computer's kubectl for a pod.
    fn open_pod_here(&mut self, place: Place, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(tool), Some(pod)) = (kubectl(), place.pod()) else {
            self.banner = Some(words(&Trouble::NoKubectl, true));
            cx.notify();
            return;
        };
        let cmd = Command {
            program: Some(tool.program.to_string_lossy().into_owned()),
            args: pod.args(place.what),
            working_directory: crate::platform::home_dir(),
            // Where kubectl finds the sign-in helpers its settings name.
            env: vec![("PATH".into(), tool.path.to_string_lossy().into_owned())],
        };
        let identity = Identity::Pod {
            place: Box::new(place),
        };
        self.open_terminal(cmd, identity, None, window, cx);
    }
}

#[cfg(test)]
#[path = "kube_view_tests.rs"]
mod tests;
