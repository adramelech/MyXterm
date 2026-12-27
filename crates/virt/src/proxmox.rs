//! Proxmox VE's API (`/api2/json`) with an API token.

use crate::http::{Answer, LIST, Link, block};
use crate::{
    Act, Address, At, Done, Form, Guest, GuestId, Inventory, MAX_GUESTS, Node, State, Token,
    Trouble, shown,
};
use hyper::StatusCode;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const MAX_WORDS: usize = 300;
/// All questions for addresses together.
const ADDRESSES: Duration = Duration::from_secs(20);
/// One question: a guest whose agent hangs doesn't hold up the others.
const ONE_ADDRESS: Duration = Duration::from_secs(5);
/// Connections that ask for addresses.
const ASKERS: usize = 4;
/// How long one guest may take to say how it does.
const ONE_STATE: Duration = Duration::from_secs(5);
const MAX_ADDRESSES: usize = 8;
/// How long an act is followed.
const FOLLOW: Duration = Duration::from_secs(20);

/// `user@realm!name`.
pub(crate) fn is_token_id(id: &str) -> bool {
    let word = |w: &str, more: &[u8]| {
        !w.is_empty()
            && w.bytes()
                .all(|b| b.is_ascii_alphanumeric() || more.contains(&b))
    };
    let Some((user, name)) = id.split_once('!') else {
        return false;
    };
    // A user's name may hold an '@' itself: the realm is after the last one.
    let Some((user, realm)) = user.rsplit_once('@') else {
        return false;
    };
    id.len() <= 200 && word(user, b"._-+@\\") && word(realm, b"._-") && word(name, b"._-")
}

/// The secret is a UUID; anything that fits into the header without changing it is taken.
pub(crate) fn is_secret(s: &str) -> bool {
    (8..=200).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

fn is_node(n: &str) -> bool {
    !n.is_empty()
        && n.len() <= 63
        && !n.starts_with('-')
        && n.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

impl GuestId {
    pub(crate) fn path(&self) -> String {
        let form = match self.form {
            Form::Machine => "qemu",
            Form::Container => "lxc",
        };
        format!("/api2/json/nodes/{}/{form}/{}", self.node, self.number)
    }
}

#[derive(Deserialize)]
struct Data<T> {
    data: Option<T>,
}

/// The server's own words for a refusal.
fn words(a: &Answer) -> String {
    #[derive(Deserialize)]
    struct Said {
        message: Option<String>,
    }
    let said = serde_json::from_slice::<Said>(&a.body);
    let text = said.ok().and_then(|s| s.message).unwrap_or_default();
    let text = shown(&text.replace('\n', " "), MAX_WORDS);
    if text.is_empty() {
        format!("HTTP {}", a.status.as_u16())
    } else {
        text
    }
}

pub(crate) fn data<T: DeserializeOwned>(a: &Answer) -> Result<Option<T>, Trouble> {
    match a.status {
        StatusCode::OK => serde_json::from_slice::<Data<T>>(&a.body)
            .map(|d| d.data)
            .map_err(|_| Trouble::NotUnderstood),
        StatusCode::UNAUTHORIZED => Err(Trouble::Token),
        StatusCode::FORBIDDEN => Err(Trouble::NotAllowed(words(a))),
        s if s.is_redirection() || s == StatusCode::NOT_FOUND => Err(Trouble::NotUnderstood),
        _ => Err(Trouble::Refused(words(a))),
    }
}

/// Every field a server may leave out, or fill with something else, is a value of its own kind: one odd guest
/// doesn't cost the whole list.
#[derive(Deserialize)]
struct Resource {
    #[serde(rename = "type", default)]
    what: String,
    #[serde(default)]
    node: String,
    #[serde(default)]
    vmid: serde_json::Value,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    template: serde_json::Value,
    #[serde(default)]
    tags: Option<String>,
    #[serde(default)]
    lock: Option<String>,
    #[serde(default)]
    maxcpu: serde_json::Value,
    #[serde(default)]
    maxmem: serde_json::Value,
    #[serde(default)]
    uptime: serde_json::Value,
}

/// A number that some versions write as text.
pub(crate) fn whole(v: &serde_json::Value) -> Option<u64> {
    let digits = |s: &&str| s.bytes().all(|b| b.is_ascii_digit());
    (v.as_u64()).or_else(|| v.as_str().filter(digits)?.parse().ok())
}

/// The same for amounts, where a fraction doesn't matter.
fn number(v: &serde_json::Value) -> u64 {
    (whole(v))
        .or_else(|| v.as_f64().map(|f| f as u64))
        .unwrap_or(0)
}

fn state(word: &str) -> State {
    match word {
        "running" => State::Running,
        "stopped" => State::Stopped,
        "paused" | "suspended" => State::Paused,
        "" | "unknown" => State::Unknown,
        w => State::Other(shown(w, 40)),
    }
}

pub(crate) fn inventory(
    at: &At,
    token: &Token,
    touched: &[(GuestId, String)],
) -> Result<Inventory, Trouble> {
    block(async {
        let mut link = Link::new(at, token);
        let a = link.get(LIST).await?;
        let list: Vec<serde_json::Value> = data(&a)?.ok_or(Trouble::NotUnderstood)?;
        let mut all = read(list);
        for (id, name) in touched {
            let Some(g) = all.guests.iter_mut().find(|g| g.id == *id) else {
                continue;
            };
            let now = tokio::time::timeout(ONE_STATE, same(&mut link, id, name)).await;
            match now {
                Ok(Ok(state)) if state != State::Unknown => g.state = state,
                // The list's own word stays.
                Ok(_) => {}
                // The connection is in the middle of an answer.
                Err(_) => break,
            }
        }
        Ok(all)
    })
}

fn read(list: Vec<serde_json::Value>) -> Inventory {
    let mut all = Inventory::default();
    for r in list
        .into_iter()
        .filter_map(|v| serde_json::from_value::<Resource>(v).ok())
    {
        if !is_node(&r.node) {
            continue;
        }
        let form = match r.what.as_str() {
            "node" => {
                all.nodes.push(Node {
                    name: r.node,
                    online: r.status.as_deref() == Some("online"),
                });
                continue;
            }
            "qemu" => Form::Machine,
            "lxc" => Form::Container,
            _ => continue,
        };
        // Whole, and in Proxmox's own range: this one is the guest.
        let vmid = whole(&r.vmid).and_then(|n| u32::try_from(n).ok());
        let Some(vmid) = vmid.filter(|n| (100..1_000_000_000).contains(n)) else {
            continue;
        };
        if number(&r.template) == 1 {
            continue;
        }
        all.guests.push(Guest {
            id: GuestId {
                node: r.node,
                form,
                number: vmid,
            },
            name: shown(r.name.as_deref().unwrap_or_default(), 100),
            state: state(r.status.as_deref().unwrap_or_default()),
            tags: (r.tags.as_deref().unwrap_or_default())
                .split([';', ',', ' '])
                .map(|t| shown(t, 40))
                .filter(|t| !t.is_empty())
                .take(10)
                .collect(),
            lock: shown(r.lock.as_deref().unwrap_or_default(), 40),
            processors: number(&r.maxcpu).min(u32::MAX.into()) as u32,
            memory: number(&r.maxmem),
            uptime: number(&r.uptime),
        });
    }
    all.nodes.sort_by(|a, b| a.name.cmp(&b.name));
    all.nodes.truncate(MAX_GUESTS);
    all.guests
        .sort_by(|a, b| (&a.id.node, a.id.number).cmp(&(&b.id.node, b.id.number)));
    all.more = all.guests.len() > MAX_GUESTS;
    all.guests.truncate(MAX_GUESTS);
    all
}

#[derive(Deserialize)]
struct Interface {
    #[serde(default)]
    name: String,
    #[serde(rename = "ip-addresses", default)]
    list: Option<Vec<Listed>>,
    // Containers of older versions: one of each, with its prefix.
    #[serde(default)]
    inet: Option<String>,
    #[serde(default)]
    inet6: Option<String>,
}

#[derive(Deserialize)]
struct Listed {
    #[serde(rename = "ip-address")]
    ip: String,
}

#[derive(Deserialize)]
struct Agent {
    #[serde(default)]
    result: Vec<Interface>,
}

/// The addresses somebody could connect to: IPv4 first, the ones of container bridges last.
fn usable(list: Vec<Interface>) -> Vec<Address> {
    let mut all: Vec<Address> = Vec::new();
    for i in list.into_iter().take(200) {
        let inner = [
            "docker", "br-", "veth", "cni", "flannel", "virbr", "podman", "cali",
        ]
        .iter()
        .any(|p| i.name.starts_with(p));
        let ips = (i.list.unwrap_or_default().into_iter().map(|a| a.ip))
            .chain(i.inet)
            .chain(i.inet6);
        for ip in ips.filter_map(|t| t.split('/').next()?.parse::<IpAddr>().ok()) {
            // `::ffff:127.0.0.1` is this computer too.
            let ip = ip.to_canonical();
            // Nobody is behind these, or this computer itself.
            let no = ip.is_loopback()
                || ip.is_unspecified()
                || ip.is_multicast()
                || match ip {
                    IpAddr::V4(v) => v.is_link_local() || v.is_broadcast() || v.octets()[0] == 0,
                    IpAddr::V6(v) => v.is_unicast_link_local(),
                };
            if !no && !all.iter().any(|a| a.ip == ip) {
                all.push(Address { ip, inner });
            }
        }
    }
    all.sort_by_key(|a| (a.inner, a.ip.is_ipv6()));
    all.truncate(MAX_ADDRESSES);
    all
}

pub(crate) fn addresses(
    at: &At,
    token: &Token,
    guests: &[GuestId],
    mut found: impl FnMut(&GuestId, Vec<Address>),
) {
    let left = Arc::new(Mutex::new((
        guests.iter().rev().cloned().collect::<Vec<_>>(),
        0,
    )));
    let next = |left: &Mutex<(Vec<GuestId>, usize)>| left.lock().ok()?.0.pop();
    let _ = block(async {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        for _ in 0..ASKERS.min(guests.len()) {
            let (at, token, left, tx) = (at.clone(), token.clone(), left.clone(), tx.clone());
            tokio::spawn(async move {
                let mut link = Link::new(&at, &token);
                while let Some(g) = next(&left) {
                    let one = tokio::time::timeout(ONE_ADDRESS, one_address(&mut link, &g)).await;
                    let ips = match one {
                        Ok(Ok(ips)) => ips,
                        // The guest says nothing: the next one.
                        Ok(Err(
                            Trouble::Refused(_) | Trouble::NotAllowed(_) | Trouble::NotUnderstood,
                        )) => continue,
                        Err(_) => {
                            link = Link::new(&at, &token);
                            continue;
                        }
                        // The server itself is gone.
                        Ok(Err(_)) => return,
                    };
                    if !ips.is_empty() && tx.send((g, ips)).is_err() {
                        return;
                    }
                }
            });
        }
        drop(tx);
        let _ = tokio::time::timeout(ADDRESSES, async {
            while let Some((g, ips)) = rx.recv().await {
                found(&g, ips);
            }
        })
        .await;
        Ok(())
    });
}

async fn one_address(link: &mut Link<'_>, g: &GuestId) -> Result<Vec<Address>, Trouble> {
    Ok(usable(match g.form {
        Form::Machine => {
            let a = link
                .get(&format!("{}/agent/network-get-interfaces", g.path()))
                .await?;
            data::<Agent>(&a)?.map(|a| a.result).unwrap_or_default()
        }
        Form::Container => {
            let a = link.get(&format!("{}/interfaces", g.path())).await?;
            data(&a)?.unwrap_or_default()
        }
    }))
}

/// How the guest does now, if its number still belongs to the one named `name`.
pub(crate) async fn same(link: &mut Link<'_>, g: &GuestId, name: &str) -> Result<State, Trouble> {
    #[derive(Deserialize)]
    struct Now {
        #[serde(default)]
        name: Option<String>,
        #[serde(default)]
        vmid: serde_json::Value,
        #[serde(default)]
        status: Option<String>,
    }
    let now = link.get(&format!("{}/status/current", g.path())).await?;
    // Gone, on another node, or its node is silent: refused in the server's own words, and nothing was done.
    let now: Now = data(&now)?.ok_or(Trouble::NotUnderstood)?;
    let other = whole(&now.vmid).is_some_and(|n| n != u64::from(g.number));
    if other || shown(now.name.as_deref().unwrap_or_default(), 100) != name {
        return Err(Trouble::NotTheSame);
    }
    Ok(state(now.status.as_deref().unwrap_or_default()))
}

pub(crate) fn act(
    at: &At,
    token: &Token,
    g: &GuestId,
    name: &str,
    act: Act,
) -> Result<Done, Trouble> {
    #[derive(Deserialize)]
    struct Task {
        status: String,
        #[serde(default)]
        exitstatus: Option<String>,
    }
    block(async {
        let mut link = Link::new(at, token);
        same(&mut link, g, name).await?;
        let word = match act {
            Act::Start => "start",
            Act::Shutdown => "shutdown",
            Act::Stop => "stop",
        };
        // It was sent: an answer that can't be read doesn't say that nothing happened.
        let sent = |t: Trouble| match t {
            Trouble::NotUnderstood => Trouble::Unsure,
            t => t,
        };
        let a = link.post(&format!("{}/status/{word}", g.path())).await;
        let a = a.map_err(sent)?;
        let task = match data::<serde_json::Value>(&a) {
            Err(Trouble::NotUnderstood) if a.status == StatusCode::OK => None,
            other => other.map_err(sent)?,
        };
        let task = task.as_ref().and_then(|t| t.as_str());
        let Some(task) = task.filter(|t| is_task(t)) else {
            return Ok(Done::StillAtIt);
        };
        let path = format!("/api2/json/nodes/{}/tasks/{task}/status", g.node);
        let follow = async {
            loop {
                tokio::time::sleep(Duration::from_millis(500)).await;
                // A task that can't be read any more was begun all the same.
                let Ok(a) = link.get(&path).await else {
                    return Done::StillAtIt;
                };
                let Ok(Some(t)) = data::<Task>(&a) else {
                    return Done::StillAtIt;
                };
                if t.status == "stopped" {
                    let end = t.exitstatus.unwrap_or_default();
                    return if end == "OK" || end.starts_with("WARNINGS") {
                        Done::Well
                    } else {
                        Done::Failed(shown(&end, MAX_WORDS))
                    };
                }
            }
        };
        Ok(tokio::time::timeout(FOLLOW, follow)
            .await
            .unwrap_or(Done::StillAtIt))
    })
}

/// `UPID:node:…:qmstart:165:user@realm!token:`
fn is_task(t: &str) -> bool {
    t.starts_with("UPID:")
        && t.len() <= 500
        && (t.bytes()).all(|b| b.is_ascii_alphanumeric() || b":@!._+-".contains(&b))
}

#[cfg(any(test, feature = "test-support"))]
pub(crate) fn read_for_tests(text: &str) -> Inventory {
    read(serde_json::from_str::<Data<_>>(text).unwrap().data.unwrap())
}

#[cfg(test)]
pub(crate) fn usable_for_tests(text: &str) -> Vec<Address> {
    usable(serde_json::from_str(text).unwrap())
}
