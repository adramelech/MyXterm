//! The pods sheet on a made-up host, and what a tab in a pod is to the rest of the window.

use super::super::close_guard_ui_tests::live_tab_in;
#[cfg(unix)]
use super::super::hosts_ui_tests::in_profile_with;
use super::super::hosts_ui_tests::{in_profile, open};
use super::*;
use crate::auth_card::TYPE_AHEAD_GRACE;
use gpui::{Modifiers, TestAppContext, VisualTestContext};
use myxterm_files::{CommandOutput, OpenError, SftpIo};
use std::sync::Mutex;

const CHILD: &str = "workspace::kube_view::tests::";
const WEB: &str = "4dec6f51-5f94-4355-ade9-0cbcadcc3493";
const ONE: &str = "8dec824b-e8fb-4002-90d2-838d3b3e4db4";

/// The host never answers.
const SILENT: i32 = -2;

/// A host whose kubectl knows two clusters with the same pods.
struct Fake {
    /// Everything it was sent.
    asked: Mutex<Vec<String>>,
    /// Another pod is called "one" when it is looked at again.
    replaced: Mutex<bool>,
    /// Instead of the answer to a delete: -1 is a connection that ends, nothing one that stays silent.
    deletes: Mutex<Option<(i32, String)>>,
    /// Instead of the list of all pods.
    says: Mutex<Option<(i32, String)>>,
}

fn row(ns: &str, name: &str, uid: &str, owner: &str, parts: &[&str]) -> String {
    let names: String = parts.iter().map(|p| format!("{p},")).collect();
    let states: String = (parts.iter())
        .map(|p| format!("{p},true,0,Running;"))
        .collect();
    format!(
        "MYXPOD|{ns}|{name}|{uid}|Running|||node-1|{owner}|2026-12-26T17:01:32Z|{names}|{states}|\n"
    )
}

fn cluster(name: &str) -> Cluster {
    Cluster::new(name).expect("a context")
}

fn name(n: &str) -> Name {
    Name::new(n).expect("a name")
}

impl Default for Fake {
    fn default() -> Fake {
        Fake {
            asked: Default::default(),
            replaced: Default::default(),
            deletes: Mutex::new(Some((0, "{}".into()))),
            says: Default::default(),
        }
    }
}

impl Fake {
    fn asked(&self) -> Vec<String> {
        std::mem::take(&mut *self.asked.lock().unwrap())
    }

    fn reply(&self, command: &str) -> (i32, String) {
        let web = row("apps", "web-1", WEB, "ReplicaSet/web", &["app", "side"]);
        let one = |uid: &str| row("default", "one", uid, "", &["main"]);
        if command == Ask::Contexts.remote() {
            return (0, "shop-prod\nlab\nmy cluster\n".into());
        }
        if command == Ask::Current.remote() {
            return (0, "lab\n".into());
        }
        for c in ["lab", "shop-prod"].map(cluster) {
            if command == Ask::Pods(c.clone(), None).remote() {
                let says = self.says.lock().unwrap().clone();
                return says.unwrap_or_else(|| (0, one(ONE) + &web));
            }
            if command == Ask::Pods(c.clone(), Some(name("apps"))).remote() {
                return (0, web);
            }
            if command == Ask::Namespaces(c.clone()).remote() {
                return (1, "Error from server (Forbidden): no".into());
            }
            if command == Ask::Pod(c.clone(), name("default"), name("one")).remote() {
                return (
                    0,
                    one(if *self.replaced.lock().unwrap() {
                        WEB
                    } else {
                        ONE
                    }),
                );
            }
            if command == Ask::Pod(c.clone(), name("apps"), name("web-1")).remote() {
                return (0, web);
            }
            for (ns, pod, uid) in [("default", "one", ONE), ("apps", "web-1", WEB)] {
                let uid = Uid::new(uid).expect("a uid");
                if command == Ask::Delete(c.clone(), name(ns), name(pod), uid).remote() {
                    let told = self.deletes.lock().unwrap().clone();
                    return told.unwrap_or((SILENT, String::new()));
                }
            }
        }
        panic!("the host was sent something else: {command}");
    }
}

impl Channels for Fake {
    fn is_ready(&self) -> bool {
        true
    }
    fn ready(&self) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }
    fn open_sftp(&self) -> BoxFuture<'_, Result<Box<dyn SftpIo>, OpenError>> {
        Box::pin(async { Err(OpenError::Failed("no".into())) })
    }
    fn exec(
        &self,
        _: Vec<String>,
        _: Vec<u8>,
        _: usize,
    ) -> BoxFuture<'_, Result<CommandOutput, String>> {
        Box::pin(async { Err("no".into()) })
    }
    fn closed(&self) -> BoxFuture<'static, String> {
        Box::pin(std::future::pending())
    }
    fn open_exec(&self, command: String) -> BoxFuture<'_, Result<Box<dyn SftpIo>, String>> {
        let (rc, said) = self.reply(&command);
        self.asked.lock().unwrap().push(command);
        Box::pin(async move {
            use tokio::io::AsyncWriteExt as _;
            let (ours, mut theirs) = tokio::io::duplex(1 << 20);
            let text = match rc {
                SILENT => std::future::pending().await,
                -1 => "MYXKUBE1 run\n".to_owned(),
                rc => format!("MYXKUBE1 run\n{said}\nMYXKUBE1 rc {rc}\n"),
            };
            theirs.write_all(text.as_bytes()).await.expect("write");
            Ok(Box::new(ours) as Box<dyn SftpIo>)
        })
    }
    fn server_software(&self) -> Option<String> {
        Some("SSH-2.0-OpenSSH_9.6".into())
    }
}

/// A connection before the sign-in.
#[cfg(unix)]
struct NotYet;

#[cfg(unix)]
impl Channels for NotYet {
    fn is_ready(&self) -> bool {
        false
    }
    fn ready(&self) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(std::future::pending())
    }
    fn open_sftp(&self) -> BoxFuture<'_, Result<Box<dyn SftpIo>, OpenError>> {
        panic!("not signed in")
    }
    fn exec(
        &self,
        _: Vec<String>,
        _: Vec<u8>,
        _: usize,
    ) -> BoxFuture<'_, Result<CommandOutput, String>> {
        panic!("not signed in")
    }
    fn closed(&self) -> BoxFuture<'static, String> {
        Box::pin(std::future::pending())
    }
    fn open_exec(&self, _: String) -> BoxFuture<'_, Result<Box<dyn SftpIo>, String>> {
        panic!("not signed in")
    }
    fn server_software(&self) -> Option<String> {
        None
    }
}

/// A tab of a new session "web-1" in front, the sheet open over it.
fn start(
    ws: &Entity<Workspace>,
    env: Option<&str>,
    cx: &mut VisualTestContext,
) -> (Arc<Fake>, Entity<View>) {
    let host = Arc::new(Fake::default());
    let link: Arc<dyn Channels> = host.clone();
    ws.update_in(cx, |ws, window, cx| {
        let key = live_tab_in(ws, "web-1", env, None, cx);
        ws.containers_fake = Some(link);
        ws.activate(ws.tab_index(key).expect("tab"), window, cx);
    });
    cx.run_until_parked();
    ws.update_in(cx, |ws, window, cx| ws.open_kube(window, cx));
    cx.run_until_parked();
    (host, sheet(ws, cx).expect("open"))
}

fn sheet(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<Entity<View>> {
    ws.read_with(cx, |ws, _| {
        let s = ws.sheet.as_ref()?;
        Some(s.view.clone().downcast::<View>().expect("the pods sheet"))
    })
}

fn press(id: &'static str, cx: &mut VisualTestContext) {
    let at = cx.debug_bounds(id).expect(id).center();
    cx.simulate_click(at, Modifiers::none());
    cx.run_until_parked();
}

fn keys(k: &str, cx: &mut VisualTestContext) {
    cx.simulate_keystrokes(k);
    cx.run_until_parked();
}

/// Past the first moment, in which a question takes no answer.
fn wait(cx: &mut VisualTestContext) {
    cx.executor()
        .advance_clock(TYPE_AHEAD_GRACE + Duration::from_millis(10));
    cx.run_until_parked();
}

fn rows(v: &Entity<View>, cx: &mut VisualTestContext) -> Vec<String> {
    v.read_with(cx, |v, _| {
        (v.s.lines("").iter())
            .map(|l| {
                let cells: Vec<_> = l.cells.iter().map(|c| c.text.as_str()).collect();
                cells.join("|")
            })
            .collect()
    })
}

/// Seen by hand in 1.0.0-rc.13: "the remote command is longer than 1024 bytes" in every pod.
#[test]
fn the_longest_names_still_fit_into_a_command_the_connection_sends() {
    let name = |c: char| Name::new(&c.to_string().repeat(253)).unwrap();
    let place = PodPlace {
        context: kube::Context::new(&"x".repeat(253)).unwrap(),
        namespace: name('n'),
        pod: name('p'),
        uid: Uid::new(&"u".repeat(64)).unwrap(),
        container: name('c'),
        prod: false,
    };
    for what in [What::Shell, What::Logs] {
        let n = place.remote(what).len();
        assert!(n <= myxterm_ssh::MAX_COMMAND, "{n} bytes");
    }
}

/// BUG-276, seen by hand in 1.0.0-rc.15: after the search was closed, what was typed went into the shell behind the
/// sheet, and Escape no longer closed the sheet.
#[test]
fn what_is_typed_stays_in_the_sheet() {
    in_profile(&format!("{CHILD}keyboard_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by what_is_typed_stays_in_the_sheet"]
fn keyboard_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 0);
    let tabs = ["web-1", "web-2"].map(|session| {
        ws.update_in(cx, |ws, window, cx| {
            let key = live_tab_in(ws, session, None, None, cx);
            ws.containers_fake = Some(Arc::new(Fake::default()) as Arc<dyn Channels>);
            ws.activate(ws.tab_index(key).expect("tab"), window, cx);
            key
        })
    });
    ws.update_in(cx, |ws, window, cx| ws.open_kube(window, cx));
    cx.run_until_parked();
    let v = sheet(&ws, cx).expect("open");
    let held = |what: &str, cx: &mut VisualTestContext| {
        cx.run_until_parked();
        let held = cx.update(|w, app| v.focus_handle(app).contains_focused(w, app));
        assert!(held, "{what}");
    };
    held("opened", cx);
    // Neither the search nor the keys for the next tab and pane work over it.
    ws.update_in(cx, |ws, window, cx| {
        ws.open_palette(window, cx);
        assert!(ws.palette.is_none());
        window.dispatch_action(Box::new(super::super::NextTab), cx);
        ws.focus_pane(1, window, cx);
    });
    // Nor any other command that changes a tab, a pane or the page (seen by hand in 1.0.0-rc.16).
    let place = |cx: &mut VisualTestContext| {
        ws.update_in(cx, |ws, window, _| {
            let panes = ws.tabs.iter().map(|t| match t {
                Tab::Terminal(t) => t.panes.len(),
                _ => 0,
            });
            (ws.active_in(window), panes.collect::<Vec<_>>())
        })
    };
    let before = place(cx);
    let all: Vec<(&str, Box<dyn gpui::Action>)> = crate::palette::commands()
        .iter()
        // These leave the program or change the screen of whoever runs the tests.
        .filter(|c| !["a-quit", "a-fullscreen", "a-drop-terminal"].contains(&c.id))
        .map(|c| (c.id, (c.action)()))
        .collect();
    assert!(all.len() > 80, "{}", all.len());
    for (id, action) in all {
        cx.update(|window, cx| window.dispatch_action(action, cx));
        cx.run_until_parked();
        assert_eq!(place(cx), before, "{id}");
        held(id, cx);
    }
    held("the search and the keys", cx);
    ws.update_in(cx, |ws, window, _| {
        assert_eq!(ws.tabs[ws.active_in(window)].key(), tabs[1]);
    });
    // Another tab comes to the front by itself.
    ws.update_in(cx, |ws, window, cx| {
        ws.activate(ws.tab_index(tabs[0]).expect("tab"), window, cx)
    });
    held("another tab", cx);
    // Escape reaches the sheet, and then the tab in front has the keyboard, not the one from before.
    keys("escape", cx);
    if sheet(&ws, cx).is_some() {
        keys("escape", cx);
    }
    assert!(sheet(&ws, cx).is_none());
    ws.update_in(cx, |ws, window, cx| {
        let i = ws.active_in(window);
        assert_eq!(ws.tabs[i].key(), tabs[0]);
        let Tab::Terminal(t) = &ws.tabs[i] else {
            panic!("a terminal")
        };
        assert!(t.pane().view.focus_handle(cx).is_focused(window));
        // The same over the session editor.
        ws.open_editor(None, Vec::new(), window, cx);
        ws.open_palette(window, cx);
        assert!(ws.palette.is_none() && ws.editor.is_some());
        ws.close_editor(window, cx);
        ws.open_palette(window, cx);
        assert!(ws.palette.is_some());
    });
}

#[test]
fn without_a_kubectl_of_this_computer() {
    in_profile(&format!("{CHILD}host_only_child"));
}

/// MAS-001: the App Store edition asks a host's kubectl and offers no other.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by without_a_kubectl_of_this_computer"]
fn host_only_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 0);
    ws.update_in(cx, |ws, window, cx| {
        ws.kubectl_here = false;
        ws.open_kube(window, cx);
        assert!(
            ws.banner
                .as_ref()
                .is_some_and(|b| b.contains("open an SSH tab"))
        );
    });
    assert!(sheet(&ws, cx).is_none());
    let (_, v) = start(&ws, None, cx);
    let offered = |cx: &mut VisualTestContext| {
        v.update(cx, |v, _| {
            let all = v.s.of_all();
            all.iter().any(|p| p.id == "kube-here")
        })
    };
    assert!(!offered(cx));
    v.update(cx, |v, _| v.s.here = true);
    assert!(offered(cx), "elsewhere it is");
}

#[test]
fn the_cluster_is_chosen_first_and_always_named() {
    in_profile(&format!("{CHILD}choose_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by the_cluster_is_chosen_first_and_always_named"]
fn choose_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 0);
    let (host, v) = start(&ws, None, cx);
    assert_eq!(
        host.asked(),
        [Ask::Contexts.remote(), Ask::Current.remote()],
        "no cluster is asked before one is chosen"
    );
    assert_eq!(
        rows(&v, cx),
        ["lab|kubectl's current context", "shop-prod|"]
    );
    v.read_with(cx, |v, cx| {
        assert!(v.s.notes()[0].1.starts_with("1 context isn't listed"));
        assert_eq!(v.s.whose(cx).1, "through kubectl on ops@web-1.example.test");
    });
    cx.executor().advance_clock(Duration::from_secs(600));
    cx.run_until_parked();
    assert_eq!(host.asked(), [""; 0], "no polling");

    keys("enter", cx);
    assert_eq!(host.asked(), [Ask::Pods(cluster("lab"), None).remote()]);
    let list = rows(&v, cx);
    assert_eq!(list.len(), 3, "one for every container: {list:?}");
    assert!(
        list[0].starts_with("apps/web-1|app|Running|node-1|"),
        "{list:?}"
    );
    v.read_with(cx, |v, cx| {
        let (env, whose) = v.s.whose(cx);
        assert_eq!(env, None);
        assert!(
            whose.starts_with("lab \u{b7} All namespaces \u{b7} through"),
            "{whose}"
        );
    });
    // The account may not list namespaces: one can be typed.
    press("kube-namespaces", cx);
    host.asked();
    v.read_with(cx, |v, _| {
        assert!(
            v.s.trouble
                .as_deref()
                .unwrap_or_default()
                .contains("may not do that")
        );
    });
    cx.simulate_input("apps");
    keys("enter", cx);
    assert_eq!(
        host.asked(),
        [Ask::Pods(cluster("lab"), Some(name("apps"))).remote()]
    );
    assert_eq!(rows(&v, cx).len(), 2);
    // Escape goes back to the clusters, then closes and gives the keyboard back.
    keys("escape", cx);
    v.read_with(cx, |v, _| assert_eq!(v.s.page, Page::Clusters));
    // The one used last heads the list, and it stays so for the next time.
    keys("down enter", cx);
    assert!(
        (host.asked()).contains(&Ask::Pods(cluster("shop-prod"), None).remote()),
        "the second row"
    );
    keys("escape", cx);
    assert_eq!(
        rows(&v, cx),
        ["shop-prod|used recently", "lab|kubectl's current context"]
    );
    host.asked();
    cx.executor().advance_clock(Duration::from_secs(60));
    cx.run_until_parked();
    assert_eq!(host.asked(), [""; 0], "none is chosen by itself");
    assert_eq!(
        crate::app_settings::load().0.recent_clusters,
        ["shop-prod", "lab"]
    );
    keys("escape", cx);
    assert!(sheet(&ws, cx).is_none());
    ws.update_in(cx, |ws, window, cx| {
        let Some(Tab::Terminal(t)) = ws.tabs.last() else {
            panic!("tab")
        };
        assert!(t.panes[0].view.focus_handle(cx).is_focused(window));
    });
}

#[test]
fn a_pod_is_deleted_only_after_the_question() {
    in_profile(&format!("{CHILD}delete_child"));
}

/// REG-265: Cancel is where the keyboard is, the pod is looked at again, and in a production cluster its name is typed.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_pod_is_deleted_only_after_the_question"]
fn delete_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 0);
    let (host, v) = start(&ws, None, cx);
    let look = |c: &str| Ask::Pod(cluster(c), name("default"), name("one")).remote();
    let delete = |c: &str| {
        let uid = Uid::new(ONE).expect("uid");
        Ask::Delete(cluster(c), name("default"), name("one"), uid).remote()
    };
    wait(cx);
    keys("enter", cx);
    cx.simulate_input("default/one");
    host.asked();
    // Shell, logs, delete.
    keys("tab tab tab enter", cx);
    assert_eq!(host.asked(), [look("lab")]);
    // The Enter on its way answers nothing, and the first Enter after it is Cancel.
    keys("tab enter", cx);
    assert_eq!(host.asked(), [""; 0]);
    wait(cx);
    keys("tab enter", cx);
    // One more of the same burst: it opens no shell in the pod under the question.
    keys("enter", cx);
    assert!(sheet(&ws, cx).is_some_and(|s| s == v), "still the list");
    assert_eq!(host.asked(), [""; 0], "Cancel");
    // Another pod has the name: said, and the button does nothing.
    *host.replaced.lock().unwrap() = true;
    press("kube-delete", cx);
    wait(cx);
    press("list-sheet-do", cx);
    assert_eq!(host.asked(), [look("lab")]);
    keys("escape", cx);
    *host.replaced.lock().unwrap() = false;
    press("kube-delete", cx);
    wait(cx);
    press("list-sheet-do", cx);
    assert_eq!(
        host.asked(),
        [
            look("lab"),
            delete("lab"),
            Ask::Pods(cluster("lab"), None).remote()
        ]
    );
    v.read_with(cx, |v, _| {
        assert_eq!(
            v.said,
            Some((
                false,
                "default/one in \u{201c}lab\u{201d} was deleted.".into()
            ))
        );
    });

    // Production by its name: the pod's name is typed first.
    press("kube-clusters", cx);
    wait(cx);
    keys("down enter", cx);
    v.read_with(cx, |v, cx| {
        assert_eq!(v.s.whose(cx).0.as_deref(), Some("prod"))
    });
    cx.simulate_input("default/one");
    press("kube-delete", cx);
    wait(cx);
    host.asked();
    press("list-sheet-do", cx);
    assert_eq!(host.asked(), [""; 0], "not without its name");
    keys("enter", cx);
    cx.simulate_input("one");
    // Enter goes on to the button, which takes one of its own.
    keys("enter", cx);
    assert_eq!(host.asked(), [""; 0]);
    keys("enter", cx);
    assert_eq!(host.asked()[0], delete("shop-prod"));
}

#[test]
fn what_may_have_happened_is_not_told_as_not_done() {
    in_profile(&format!("{CHILD}unsure_child"));
}

/// Review KM3 (the sentence after a restart without an answer), KS1 (an Enter on its way opens nothing in a list that
/// just came, or after its row left it), KS3 (the mark goes only after a question).
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by what_may_have_happened_is_not_told_as_not_done"]
fn unsure_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 0);
    let (host, v) = start(&ws, None, cx);
    let tabs = ws.read_with(cx, |ws, _| ws.tabs.len());
    host.asked();
    // The Enter that opened the sheet doesn't choose a cluster, nor a second one a pod.
    keys("enter", cx);
    assert_eq!(host.asked(), [""; 0]);
    wait(cx);
    keys("enter", cx);
    keys("enter", cx);
    assert_eq!(host.asked().len(), 1, "the pods");
    assert!(sheet(&ws, cx).is_some());
    assert_eq!(ws.read_with(cx, |ws, _| ws.tabs.len()), tabs);

    let restart = |answer: Option<(i32, String)>, cx: &mut VisualTestContext| {
        *host.deletes.lock().unwrap() = answer;
        cx.simulate_input("default/one");
        press("kube-delete", cx);
        wait(cx);
        press("list-sheet-do", cx);
        cx.executor().advance_clock(HOST_ANSWER);
        cx.run_until_parked();
        let said = v.read_with(cx, |v, _| v.said.clone()).expect("said");
        assert!(said.0);
        v.update_in(cx, |v, window, cx| v.turned(window, cx));
        said.1
    };
    let refused = "Error from server (Forbidden): no".to_owned();
    let said = restart(Some((1, refused)), cx);
    assert!(said.contains("wasn't deleted"), "{said}");
    for lost in [
        // Cut off, ended by the host, no words from the cluster in time, and nothing at all.
        Some((-1, String::new())),
        Some((137, String::new())),
        Some((1, "error: context deadline exceeded".into())),
        None,
    ] {
        let said = restart(lost.clone(), cx);
        assert!(
            said.starts_with("MyXterm doesn't know whether default/one in"),
            "{lost:?}: {said}"
        );
        assert!(!said.contains("wasn't"), "{said}");
    }

    // The highlighted pod leaves the list: Enter does nothing until another one is chosen.
    wait(cx);
    keys("down", cx);
    let only_one = row("default", "one", ONE, "", &["main"]);
    *host.says.lock().unwrap() = Some((0, only_one));
    press("kube-refresh", cx);
    wait(cx);
    host.asked();
    v.read_with(cx, |v, _| assert_eq!(v.offered().len(), 0));
    keys("enter", cx);
    assert!(sheet(&ws, cx).is_some());
    assert_eq!(ws.read_with(cx, |ws, _| ws.tabs.len()), tabs);
    keys("down", cx);
    v.read_with(cx, |v, _| assert_eq!(v.offered().len(), 3));

    press("kube-clusters", cx);
    wait(cx);
    press("kube-mark", cx);
    let marks = |cx: &mut VisualTestContext| ws.read_with(cx, |ws, _| ws.prod_clusters.clone());
    assert_eq!(marks(cx), ["lab"]);
    press("kube-mark", cx);
    v.read_with(cx, |v, _| assert!(v.asks()));
    keys("enter", cx);
    assert_eq!(marks(cx), ["lab"], "Cancel has the keyboard");
    press("kube-mark", cx);
    wait(cx);
    keys("tab enter", cx);
    assert_eq!(marks(cx), [""; 0]);
}

#[test]
fn clusters_used_last_come_first_and_the_rest_keep_their_order() {
    let mut list = ["a", "b", "c", "d"].map(cluster);
    recent_first(&mut list, &["c".into(), "gone".into(), "b".into()]);
    assert_eq!(list.each_ref().map(Cluster::as_str), ["c", "b", "a", "d"]);
    let many: Vec<String> = (0..40).map(|i| format!("c{i}")).collect();
    assert_eq!(checked_recent(&many).len(), crate::app_settings::RECENT_MAX);
    assert!(checked_recent(&["a b".into(), "a\nb".into()]).is_empty());
}

#[test]
fn a_tab_in_a_production_cluster_is_prod() {
    in_profile(&format!("{CHILD}prod_child"));
}

/// REG-266: whatever the host's own session says, also after that session changed; a mark reaches open tabs.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_tab_in_a_production_cluster_is_prod"]
fn prod_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 0);
    let (_, v) = start(&ws, Some("lab"), cx);
    let place = |context: &str, cx: &mut VisualTestContext| {
        v.update(cx, |v, _| {
            v.s.cluster = Some(cluster(context));
            let pod = kube::pods(&Said {
                well: true,
                text: row("apps", "web-1", WEB, "", &["app"]),
                cut: false,
            });
            let pod = pod.expect("read").list.remove(0);
            v.s.place(&pod, &pod.parts[0], What::Shell).expect("place")
        })
    };
    let (prod, lab) = (place("shop-prod", cx), place("lab", cx));
    ws.update_in(cx, |ws, window, cx| {
        let mut tab = |ws: &mut Workspace, name: &str, p: Place, cx: &mut Context<Workspace>| {
            let key = live_tab_in(ws, name, Some("lab"), Some(p), cx);
            let i = ws.tab_index(key).expect("tab");
            let Tab::Terminal(t) = &ws.tabs[i] else {
                panic!("tab")
            };
            // As a real one is made.
            let (view, session) = (t.panes[0].view.clone(), t.panes[0].session.clone());
            let pane = ws.wire_pane(view, session, window, cx);
            let Tab::Terminal(t) = &mut ws.tabs[i] else {
                panic!("tab")
            };
            t.panes[0] = pane;
            i
        };
        let i = tab(ws, "a", prod, cx);
        let j = tab(ws, "b", lab, cx);
        let is_prod = |ws: &Workspace, i: usize, cx: &App| {
            let Tab::Terminal(t) = &ws.tabs[i] else {
                panic!("tab")
            };
            let p = &t.panes[0];
            let bound = p.view.read(cx).link().prod();
            assert_eq!(bound, ws.pane_is_prod(p, cx));
            assert_eq!(
                bound,
                ws.tab_env(&ws.tabs[i], cx).as_deref() == Some("prod")
            );
            bound
        };
        assert!(is_prod(ws, i, cx) && !is_prod(ws, j, cx));
        assert_eq!(
            ws.tab_title(&ws.tabs[i], cx),
            "web-1 \u{203a} app \u{203a} apps \u{203a} shop-prod \u{203a} a"
        );
        ws.rebind_open(cx);
        assert!(is_prod(ws, i, cx), "the session says lab, the cluster PROD");
        assert_eq!(ws.mark_cluster(&cluster("lab"), true, cx), ["lab"]);
        assert_eq!(ws.mark_cluster(&cluster("lab"), true, cx), ["lab"]);
        assert!(is_prod(ws, j, cx), "at once");
        assert_eq!(crate::app_settings::load().0.prod_clusters, ["lab"]);
        assert_eq!(ws.mark_cluster(&cluster("lab"), false, cx), [""; 0]);
        assert_eq!(ws.mark_cluster(&cluster("lab"), false, cx), [""; 0]);
        assert!(is_prod(ws, j, cx), "no open tab stops being guarded");
    });
}

/// REG-267: this computer's own kubectl; another pod of the same name gets no tab. A made-up `kubectl`.
#[cfg(unix)]
#[test]
#[cfg_attr(
    feature = "mac-app-store",
    ignore = "that edition starts no program of this computer"
)]
fn bug_280_this_computer_is_not_asked_instead_of_the_host_in_front() {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = tempfile::tempdir().expect("dir");
    let f = dir.path().join("kubectl");
    let body = format!(
        "#!/bin/sh\ntouch '{}'\ncase \"$*\" in *get-contexts*) echo of-this-computer;; *) exit 1;; esac\n",
        dir.path().join("ran").display()
    );
    std::fs::write(&f, body).expect("write");
    std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o755)).expect("mode");
    in_profile_with(
        &format!("{CHILD}nobody_child"),
        &[("MYX_TEST_KUBECTL", dir.path().to_str().expect("text"))],
    );
}

/// An SSH tab of the system's `ssh`, and one whose connection ended.
#[cfg(unix)]
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by bug_280_this_computer_is_not_asked_instead_of_the_host_in_front"]
fn nobody_child(cx: &mut TestAppContext) {
    let dir = std::path::PathBuf::from(std::env::var_os("MYX_TEST_KUBECTL").expect("set"));
    let ran = || dir.join("ran").exists();
    cx.executor().allow_parking();
    let (ws, cx) = open(cx, 0);
    for (session, own_engine, words) in [
        ("web-1", false, "own SSH engine"),
        ("web-2", true, "sign-in"),
    ] {
        ws.update_in(cx, |ws, window, cx| {
            let key = live_tab_in(ws, session, Some("prod"), None, cx);
            ws.containers_fake = own_engine.then(|| Arc::new(NotYet) as Arc<dyn Channels>);
            ws.activate(ws.tab_index(key).expect("tab"), window, cx);
        });
        cx.run_until_parked();
        ws.update_in(cx, |ws, window, cx| ws.open_kube(window, cx));
        cx.run_until_parked();
        let v = sheet(&ws, cx).expect("open");
        // Also when it is asked for again.
        for _ in 0..2 {
            v.read_with(cx, |v, cx| {
                assert!(matches!(v.s.via, Via::Nobody { .. }));
                let said = v.s.trouble.clone().unwrap_or_default();
                assert!(said.contains(words), "{said}");
                assert_eq!(v.s.notes().len(), 1, "and nothing about its contexts");
                assert_eq!(v.s.whose(cx).0.as_deref(), Some("prod"));
                assert!(!v.s.whose(cx).1.contains("kubectl"));
            });
            assert!(rows(&v, cx).is_empty() && !ran());
            press("kube-refresh", cx);
        }
        assert!(!ran());
        if own_engine {
            press("kube-here", cx);
            for _ in 0..500 {
                cx.run_until_parked();
                if !v.read_with(cx, |v, _| v.s.asking) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            assert_eq!(rows(&v, cx), ["of-this-computer|"]);
            assert!(ran());
        }
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(sheet(&ws, cx).is_none());
    }
    // The same with a desktop of another host in front.
    std::fs::remove_file(dir.join("ran")).expect("it ran before");
    let entry = myxterm_sessions::Entry {
        name: "desk".into(),
        kind: myxterm_sessions::Kind::Rdp,
        host: "192.0.2.10".into(),
        environment: Some("prod".into()),
        ..Default::default()
    };
    ws.update_in(cx, |ws, window, cx| {
        let rdp = cx.new(|cx| crate::rdp_view::RdpView::new(&entry, true, window, cx));
        let at = ws.push_tab(MAIN_STRIP, Tab::Rdp(rdp));
        ws.activate(at, window, cx);
        ws.open_kube(window, cx);
    });
    cx.run_until_parked();
    let v = sheet(&ws, cx).expect("open");
    v.read_with(cx, |v, cx| {
        assert!(matches!(v.s.via, Via::Nobody { .. }));
        let said = v.s.trouble.clone().unwrap_or_default();
        assert!(said.contains("only the host of an SSH terminal"), "{said}");
        assert_eq!(v.s.whose(cx).0.as_deref(), Some("prod"));
        assert!(v.s.whose(cx).1.contains("desk"));
    });
    assert!(rows(&v, cx).is_empty() && !ran());
    assert!(cx.debug_bounds("kube-here").is_some());
}

#[cfg(unix)]
#[test]
#[cfg_attr(
    feature = "mac-app-store",
    ignore = "that edition starts no program of this computer"
)]
fn this_computers_kubectl_opens_only_the_pod_that_was_picked() {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = tempfile::tempdir().expect("dir");
    let list = dir.path().join("pods");
    let body = format!(
        "#!/bin/sh\ncase \"$*\" in *get-contexts*) echo lab;; *current*) exit 1;; *exec*) echo INSIDE; exec sleep 60;; *metadata.name*) while [ -e '{}' ]; do sleep 0.02; done; cat '{}';; *pods*) cat '{}';; *) echo no >&2; exit 1;; esac\n",
        dir.path().join("slow").display(),
        list.display(),
        list.display()
    );
    let f = dir.path().join("kubectl");
    std::fs::write(&f, body).expect("write");
    std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o755)).expect("mode");
    in_profile_with(
        &format!("{CHILD}here_child"),
        &[("MYX_TEST_KUBECTL", dir.path().to_str().expect("text"))],
    );
}

#[cfg(unix)]
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by this_computers_kubectl_opens_only_the_pod_that_was_picked"]
fn here_child(cx: &mut TestAppContext) {
    let dir = std::path::PathBuf::from(std::env::var_os("MYX_TEST_KUBECTL").expect("set"));
    let list = |uid: &str| {
        std::fs::write(dir.join("pods"), row("apps", "web-1", uid, "", &["app"])).expect("write")
    };
    list(WEB);
    cx.executor().allow_parking();
    let (ws, cx) = open(cx, 0);
    ws.update_in(cx, |ws, window, cx| ws.open_kube(window, cx));
    let v = sheet(&ws, cx).expect("open");
    let settled = |cx: &mut VisualTestContext| {
        for _ in 0..500 {
            cx.run_until_parked();
            if !v.read_with(cx, |v, _| v.s.asking) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("no answer");
    };
    settled(cx);
    assert_eq!(rows(&v, cx), ["lab|"]);
    wait(cx);
    cx.simulate_keystrokes("enter");
    settled(cx);
    assert_eq!(rows(&v, cx).len(), 1);
    let tabs = ws.read_with(cx, |ws, _| ws.tabs.len());
    wait(cx);
    list(ONE);
    cx.simulate_keystrokes("enter");
    settled(cx);
    let said = v.read_with(cx, |v, _| v.said.clone());
    assert!(
        said.as_ref()
            .is_some_and(|(bad, t)| *bad && t.contains("Another pod")),
        "{said:?}"
    );
    assert_eq!(ws.read_with(cx, |ws, _| ws.tabs.len()), tabs);
    list(WEB);
    // Review KM2: the cluster takes its time, and the user goes on: typing, an arrow, the button beside, a question. The
    // tab that was asked for doesn't come under those keys any more.
    let slow = dir.join("slow");
    for keys in ["w", "down", "tab", "tab tab tab enter"] {
        std::fs::write(&slow, "").expect("write");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert!(v.read_with(cx, |v, _| v.s.asking));
        cx.simulate_keystrokes(keys);
        std::fs::remove_file(&slow).expect("removed");
        settled(cx);
        cx.run_until_parked();
        assert!(sheet(&ws, cx).is_some(), "{keys}");
        assert_eq!(ws.read_with(cx, |ws, _| ws.tabs.len()), tabs, "{keys}");
        // Out of the question if there is one, and to the search again.
        let asked = v.read_with(cx, |v, _| v.asks());
        assert_eq!(asked, keys.ends_with("enter"));
        if asked {
            cx.simulate_keystrokes("escape");
        } else {
            let said = v.read_with(cx, |v, _| v.said.clone());
            assert!(
                said.is_some_and(|(_, t)| t.contains("still there")),
                "{keys}"
            );
        }
        v.update_in(cx, |v, window, cx| v.turned(window, cx));
        wait(cx);
    }
    cx.simulate_keystrokes("enter");
    settled(cx);
    cx.run_until_parked();
    assert!(sheet(&ws, cx).is_none());
    ws.read_with(cx, |ws, cx| {
        assert_eq!(ws.tabs.len(), tabs + 1);
        let Some(Tab::Terminal(t)) = ws.tabs.last() else {
            panic!("tab")
        };
        let Identity::Pod { place } = t.panes[0].view.read(cx).identity() else {
            panic!("a pod")
        };
        assert_eq!(place.plate(), "K8S");
        assert_eq!(place.pod().expect("a pod").uid.as_str(), WEB);
        // Whatever session it had, it would never be the tab of that one.
        let session = t.panes[0].session.clone().unwrap_or_default();
        assert!(!t.panes[0].is_session(&session, cx));
    });
}

#[cfg(target_os = "macos")]
impl Workspace {
    /// The made-up host for `picture_tests`: its "clusters", the "pods" of one, or the question to "delete" a pod.
    pub(in super::super) fn kube_for_picture(
        &mut self,
        page: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = live_tab_in(self, "web-1", None, None, cx);
        self.containers_fake = Some(Arc::new(Fake::default()));
        self.activate(self.tab_index(key).expect("tab"), window, cx);
        self.open_kube(window, cx);
        if page == "clusters" {
            return;
        }
        let sheet = self.sheet.as_ref().expect("the sheet").view.clone();
        let v = sheet.downcast::<View>().expect("the pods sheet");
        v.update(cx, |v, cx| {
            let text = row(
                "apps",
                "web-6f44984b65-wxx7t",
                WEB,
                "ReplicaSet/web",
                &["web", "side"],
            ) + &row("default", "one", ONE, "", &["main"]);
            let said = Said {
                well: true,
                text,
                cut: false,
            };
            let s = &mut v.s;
            (s.page, s.asking) = (Page::Pods, false);
            s.cluster = Some(cluster("shop-prod"));
            s.pods = kube::pods(&said).expect("pods").list;
            // In place of the answer that is on its way.
            v.ask(async {}, |_, (), _| {}, cx);
            if page == "delete" {
                ask_delete(v, 2, window, cx);
            }
        });
    }
}
