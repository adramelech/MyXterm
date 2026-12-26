//! Against a real cluster, by hand:
//! `MYX_KUBE_SSH="-J jump user@host" cargo test -p myxterm-containers -- --ignored live_host --nocapture` for the kubectl
//! of an SSH host, `MYX_KUBECTL=/path/of/kubectl … live_here` for one of this computer. The cluster has the pods of the
//! variables below; no row of a pod may come that isn't in `kubectl get pods -A` (see [`TEMPLATE`]); the one of `MYX_KUBE_DELETE` ("namespace/name-prefix", with a controller) is restarted.

use super::*;
use std::io::{Read as _, Write as _};
use std::process::{Command, Stdio};
use std::time::Duration;

fn var(n: &str, or: &str) -> String {
    std::env::var(n).unwrap_or_else(|_| or.into())
}

fn feed(mut c: Command, input: &str) -> std::process::Output {
    let mut child = (c.stdin(Stdio::piped()))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("started");
    let mut stdin = child.stdin.take().expect("stdin");
    stdin.write_all(input.as_bytes()).expect("written");
    drop(stdin);
    child.wait_with_output().expect("ended")
}

fn ssh(tty: bool) -> Command {
    let mut c = Command::new("ssh");
    c.args(["-o", "BatchMode=yes"]);
    if tty {
        c.arg("-tt");
    }
    c.args(var("MYX_KUBE_SSH", "").split_whitespace());
    c
}

/// Everything the panel asks, through `run`.
fn list_and_restart(run: &dyn Fn(&Ask) -> Result<Said, Trouble>) -> Pod {
    let (all, odd) = contexts(&run(&Ask::Contexts).unwrap()).unwrap();
    let current = current(&run(&Ask::Current).unwrap()).expect("a current context");
    println!("{} contexts, {odd} odd", all.list.len());
    assert!(all.list.contains(&current));
    let c = Context::new(&var("MYX_KUBE_CONTEXT", current.as_str())).unwrap();
    let ns = namespaces(&run(&Ask::Namespaces(c.clone())).unwrap()).unwrap();
    let list = pods(&run(&Ask::Pods(c.clone(), None)).unwrap())
        .unwrap()
        .list;
    println!("{} namespaces, {} pods", ns.list.len(), list.len());
    for p in &list {
        let parts: Vec<_> = p
            .parts
            .iter()
            .map(|c| format!("{} {}", c.name.as_str(), c.state))
            .collect();
        println!(
            "  {}/{} {} {:?} {:?}",
            p.namespace.as_str(),
            p.name.as_str(),
            p.status,
            parts,
            p.after()
        );
    }
    let which = var("MYX_KUBE_DELETE", "apps/web");
    let (space, prefix) = which.split_once('/').unwrap();
    let find = |list: &[Pod], not: Option<&Uid>| {
        (list.iter())
            .find(|p| {
                p.namespace.as_str() == space
                    && p.name.as_str().starts_with(prefix)
                    && Some(&p.uid) != not
                    && !p.is_leaving()
            })
            .cloned()
    };
    let p = find(&list, None).expect("the pod to restart");
    assert!(matches!(p.after(), After::New(_)));
    let one = Ask::Pod(c.clone(), p.namespace.clone(), p.name.clone());
    assert_eq!(pods(&run(&one).unwrap()).unwrap().list[0].uid, p.uid);
    let delete =
        |uid: &Uid| Ask::Delete(c.clone(), p.namespace.clone(), p.name.clone(), uid.clone());
    let other = Uid::new("11111111-2222-3333-4444-555555555555").unwrap();
    assert_eq!(
        run(&delete(&other)).and_then(|s| deleted(&s)),
        Err(Trouble::Replaced),
        "another UID deletes nothing"
    );
    assert_eq!(pods(&run(&one).unwrap()).unwrap().list[0].uid, p.uid);
    run(&delete(&p.uid)).and_then(|s| deleted(&s)).unwrap();
    for _ in 0..30 {
        let space = Some(p.namespace.clone());
        let now = pods(&run(&Ask::Pods(c.clone(), space)).unwrap())
            .unwrap()
            .list;
        if let Some(new) = find(&now, Some(&p.uid)).filter(|n| n.is_well()) {
            println!("restarted: {} is there", new.name.as_str());
            return new;
        }
        std::thread::sleep(Duration::from_secs(1));
    }
    panic!("no new pod");
}

fn place_of(p: &Pod, uid: &Uid) -> PodPlace {
    PodPlace {
        context: Context::new(&var("MYX_KUBE_CONTEXT", "lab-k3s")).unwrap(),
        namespace: p.namespace.clone(),
        pod: p.name.clone(),
        uid: uid.clone(),
        container: p.parts[0].name.clone(),
        prod: false,
    }
}

const TYPED: &str = "echo IN-$((6*7)); exit\n";

#[test]
#[ignore = "needs a cluster behind SSH: MYX_KUBE_SSH"]
fn live_host() {
    let p = list_and_restart(&|ask| {
        let mut c = ssh(false);
        c.arg(ask.remote());
        said(&feed(c, "").stdout)
    });
    let mut c = ssh(true);
    c.arg(place_of(&p, &p.uid).remote(What::Shell));
    let out = String::from_utf8_lossy(&feed(c, TYPED).stdout).into_owned();
    assert!(out.contains("IN-42"), "{out}");
    let other = Uid::new("11111111-2222-3333-4444-555555555555").unwrap();
    let mut c = ssh(true);
    c.arg(place_of(&p, &other).remote(What::Shell));
    let out = String::from_utf8_lossy(&feed(c, TYPED).stdout).into_owned();
    assert!(!out.contains("IN-42") && out.contains("replaced"), "{out}");
    // The log follows: read a little, then the connection ends.
    let mut c = ssh(true);
    c.arg(place_of(&p, &p.uid).remote(What::Logs));
    let mut child = (c.stdin(Stdio::piped()).stdout(Stdio::piped()))
        .spawn()
        .unwrap();
    let mut some = [0u8; 200];
    let n = child.stdout.take().unwrap().read(&mut some).unwrap();
    println!("log: {:?}", String::from_utf8_lossy(&some[..n]));
    assert!(n > 0);
    child.kill().unwrap();
    child.wait().unwrap();
    // A cluster that isn't there: told, in bounded time.
    let broken = Context::new(&var("MYX_KUBE_BROKEN", "broken")).unwrap();
    let mut c = ssh(false);
    c.arg(Ask::Pods(broken, None).remote());
    let t = said(&feed(c, "").stdout).and_then(|s| pods(&s));
    println!("broken: {t:?}");
    assert!(matches!(t, Err(Trouble::NoCluster(_))));
    // A cluster whose sign-in program only waits (`exec: sleep 300` in the kubeconfig): the host ends it with all it
    // started.
    if let Ok(waits) = std::env::var("MYX_KUBE_WAITS") {
        let start = std::time::Instant::now();
        let mut c = ssh(false);
        c.arg(Ask::Pods(Context::new(&waits).unwrap(), None).remote());
        let t = said(&feed(c, "").stdout);
        println!("waits: {t:?} after {:?}", start.elapsed());
        assert_eq!(t, Err(Trouble::TimedOut));
        let mut c = ssh(false);
        c.arg("ps -eo args | grep -c -e [k]ubectl.*request-timeout -e ^[s]leep.300");
        assert_eq!(String::from_utf8_lossy(&feed(c, "").stdout).trim(), "0");
    }
}

#[test]
#[ignore = "needs a kubectl with a cluster: MYX_KUBECTL"]
fn live_here() {
    let kubectl = var("MYX_KUBECTL", "kubectl");
    let p = list_and_restart(&|ask| {
        let mut c = Command::new(&kubectl);
        c.args(ask.args());
        let out = feed(c, &ask.input().unwrap_or_default());
        let text = if out.status.success() {
            out.stdout
        } else {
            out.stderr
        };
        Ok(Said {
            well: out.status.success(),
            text: String::from_utf8_lossy(&text).into_owned(),
            cut: false,
        })
    });
    let mut c = Command::new(&kubectl);
    c.args(place_of(&p, &p.uid).args(What::Shell));
    let out = String::from_utf8_lossy(&feed(c, TYPED).stdout).into_owned();
    assert!(out.contains("IN-42"), "{out}");
}
