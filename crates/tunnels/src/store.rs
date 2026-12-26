//! `tunnels.toml`: saved tunnels, next to `sessions.toml`. Atomic, durable, private write with a `.bak` of the
//! previous file (`myxterm_paths::store`); a damaged file is an error, never silently replaced. A second MyXterm
//! window's changes are merged by tunnel id on save, and a clash is refused with a message (F-SEC-1). No secret is
//! ever written here.

use crate::{Carrier, Tunnel, ValidationError};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    #[serde(default)]
    version: u32,
    #[serde(default, rename = "tunnel")]
    tunnels: Vec<Tunnel>,
}

#[derive(Debug)]
pub enum Error {
    Io(PathBuf, std::io::Error),
    Parse(PathBuf, String),
    Invalid(ValidationError),
    /// Another MyXterm changed the same tunnel (or the file can't be read any more); nothing was written.
    Conflict(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Io(p, e) => write!(f, "{}: {e}", p.display()),
            Error::Parse(p, e) => write!(f, "{}: {e}", p.display()),
            Error::Invalid(e) => write!(f, "{e}"),
            Error::Conflict(why) => f.write_str(why),
        }
    }
}

impl std::error::Error for Error {}

/// The saved-tunnel store. Order is the user's order (drag to reorder).
#[derive(Debug)]
pub struct TunnelStore {
    path: PathBuf,
    tunnels: Vec<Tunnel>,
    /// The file as last read or written here, and the tunnels it held (the base of a merge).
    disk: myxterm_paths::store::Fingerprint,
    base: Vec<Tunnel>,
    /// After a refused save: the file as it is now, taken over once the refused change is rolled back.
    on_disk: Option<(Vec<Tunnel>, myxterm_paths::store::Fingerprint)>,
}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Error {
        Error::Io(PathBuf::new(), e)
    }
}

fn parse(path: &Path, bytes: &[u8]) -> Result<File, Error> {
    let text =
        std::str::from_utf8(bytes).map_err(|e| Error::Parse(path.to_path_buf(), e.to_string()))?;
    toml::from_str::<File>(text).map_err(|e| Error::Parse(path.to_path_buf(), e.to_string()))
}

fn new_id() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("t-{nanos:x}-{:x}", COUNTER.fetch_add(1, Ordering::Relaxed))
}

impl TunnelStore {
    /// `<data dir>/tunnels.toml` (same directory as `sessions.toml`).
    pub fn default_path() -> Option<PathBuf> {
        myxterm_sessions::data_dir().map(|d| d.join("tunnels.toml"))
    }

    /// Loads `path`; a missing file is an empty store. A damaged file is an error.
    pub fn load(path: impl Into<PathBuf>) -> Result<TunnelStore, Error> {
        let path = path.into();
        let bytes =
            myxterm_paths::store::read_for_load(&path).map_err(|e| Error::Io(path.clone(), e))?;
        let tunnels = match &bytes {
            Some(b) => parse(&path, b)?.tunnels,
            None => Vec::new(),
        };
        Ok(TunnelStore {
            path,
            base: tunnels.clone(),
            tunnels,
            disk: myxterm_paths::store::Fingerprint::of(bytes.as_deref()),
            on_disk: None,
        })
    }

    pub fn tunnels(&self) -> &[Tunnel] {
        &self.tunnels
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn get(&self, id: &str) -> Option<&Tunnel> {
        self.tunnels.iter().find(|t| t.id == id)
    }

    /// Validates, assigns a fresh id and saves. Returns the id. Conflicts don't block saving: the UI shows them
    /// ([`crate::conflicts_with`]) and the runner's pre-flight check refuses to start a clashing tunnel.
    pub fn add(&mut self, mut tunnel: Tunnel) -> Result<String, Error> {
        let snap = self.tunnels.clone();
        tunnel.validate().map_err(Error::Invalid)?;
        tunnel.id = new_id();
        let id = tunnel.id.clone();
        self.tunnels.push(tunnel);
        self.commit(snap)?;
        Ok(id)
    }

    /// Replaces the tunnel with the same id and saves. `Ok(false)` (nothing written) if the id is unknown.
    pub fn update(&mut self, tunnel: Tunnel) -> Result<bool, Error> {
        let snap = self.tunnels.clone();
        tunnel.validate().map_err(Error::Invalid)?;
        let Some(slot) = self.tunnels.iter_mut().find(|t| t.id == tunnel.id) else {
            return Ok(false);
        };
        *slot = tunnel;
        self.commit(snap)?;
        Ok(true)
    }

    /// The sessions with these ids lead to another place now, and a person here decided only that: tunnels through them
    /// don't start by themselves any more, and accept nobody but this computer until they are set up again. Returns the
    /// ids of those tunnels; the file is written only when something changed.
    pub fn rerouted(&mut self, sessions: &[String]) -> Result<Vec<String>, Error> {
        let snap = self.tunnels.clone();
        let mut out = Vec::new();
        for t in &mut self.tunnels {
            if !matches!(&t.via, crate::Via::Session(s) if sessions.contains(s)) {
                continue;
            }
            t.autostart = false;
            if std::mem::take(&mut t.allow_lan) {
                t.bind_host = "127.0.0.1".into();
            }
            out.push(t.id.clone());
        }
        if self.tunnels != snap {
            self.commit(snap)?;
        }
        Ok(out)
    }

    /// Copies a tunnel as "<name> (copy)" right after the original, with autostart off (its port would clash).
    pub fn duplicate(&mut self, id: &str) -> Result<Option<String>, Error> {
        let snap = self.tunnels.clone();
        let Some(pos) = self.tunnels.iter().position(|t| t.id == id) else {
            return Ok(None);
        };
        let mut t = self.tunnels[pos].clone();
        t.name = format!("{} (copy)", t.name);
        t.autostart = false;
        t.id = new_id();
        let new = t.id.clone();
        self.tunnels.insert(pos + 1, t);
        self.commit(snap)?;
        Ok(Some(new))
    }

    pub fn remove(&mut self, id: &str) -> Result<bool, Error> {
        let snap = self.tunnels.clone();
        let before = self.tunnels.len();
        self.tunnels.retain(|t| t.id != id);
        let removed = self.tunnels.len() != before;
        if removed {
            self.commit(snap)?;
        }
        Ok(removed)
    }

    /// Moves a tunnel to `index` (clamped). `Ok(false)` if the id is unknown.
    pub fn reorder(&mut self, id: &str, index: usize) -> Result<bool, Error> {
        let snap = self.tunnels.clone();
        let Some(pos) = self.tunnels.iter().position(|t| t.id == id) else {
            return Ok(false);
        };
        let t = self.tunnels.remove(pos);
        let index = index.min(self.tunnels.len());
        self.tunnels.insert(index, t);
        if index != pos {
            self.commit(snap)?;
        }
        Ok(true)
    }

    /// Distinct group names in first-seen order.
    pub fn groups(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for g in self.tunnels.iter().filter_map(|t| t.group.as_ref()) {
            if !out.contains(g) {
                out.push(g.clone());
            }
        }
        out
    }

    /// Tunnels of one group (start/stop as a unit).
    pub fn in_group<'a>(&'a self, group: &'a str) -> impl Iterator<Item = &'a Tunnel> + 'a {
        self.tunnels
            .iter()
            .filter(move |t| t.group.as_deref() == Some(group))
    }

    /// What to start on app restore: every autostart tunnel with its resolved carrier, or the reason it is skipped.
    /// A PROD carrier is never connected automatically (UI_SPEC §5); the user starts it by hand.
    pub fn autostart_plan(
        &self,
        sessions: &[myxterm_sessions::Entry],
    ) -> Vec<(String, Result<Carrier, String>)> {
        self.tunnels
            .iter()
            .filter(|t| t.autostart)
            .map(|t| {
                let r = t
                    .via
                    .resolve(sessions)
                    .map_err(|e| e.message)
                    .and_then(|c| {
                        if c.is_prod() {
                            Err("PROD carrier: start it by hand".to_string())
                        } else {
                            Ok(c)
                        }
                    });
                (t.id.clone(), r)
            })
            .collect()
    }

    /// Saves; on failure the list goes back to `snap`.
    fn commit(&mut self, snap: Vec<Tunnel>) -> Result<(), Error> {
        let r = self.save();
        if r.is_err() {
            self.tunnels = snap;
            // A clash: show the file as it is now, so the next attempt starts from the other window's version.
            if let Some((tunnels, disk)) = self.on_disk.take() {
                self.base = tunnels.clone();
                self.tunnels = tunnels;
                self.disk = disk;
            }
        }
        r
    }

    /// Writes the file. If another MyXterm changed it since it was read or written here, both are merged by tunnel
    /// id (this store then holds the merged list); the same tunnel changed on both sides is refused and nothing is
    /// written.
    pub fn save(&mut self) -> Result<(), Error> {
        let path = self.path.clone();
        let mut merged = None;
        let mut clash = None;
        let disk = myxterm_paths::store::save_checked(&self.path, self.disk, true, |on_disk| {
            use myxterm_paths::store::OnDisk;
            let tunnels = match on_disk {
                OnDisk::Unchanged | OnDisk::Changed(None) => self.tunnels.clone(),
                OnDisk::Changed(Some(b)) => {
                    let theirs = parse(&path, &b).map_err(|e| {
                        Error::Conflict(format!(
                            "{} was changed outside this window and can't be read now ({e}); nothing was saved.",
                            path.display()
                        ))
                    })?;
                    let fp = myxterm_paths::store::Fingerprint::of(Some(&b));
                    myxterm_paths::store::merge_keyed(&self.base, &self.tunnels, &theirs.tunnels, |t| {
                        t.id.as_str()
                    })
                    .map_err(|ids| {
                        clash = Some((theirs.tunnels.clone(), fp));
                        let names: Vec<String> = ids
                            .iter()
                            .map(|id| {
                                let n = self
                                    .tunnels
                                    .iter()
                                    .chain(&self.base)
                                    .find(|t| &t.id == id)
                                    .map_or(id.as_str(), |t| t.name.as_str());
                                format!("\u{201c}{n}\u{201d}")
                            })
                            .collect();
                        Error::Conflict(format!(
                            "Not saved: tunnel {} was also changed in another MyXterm window at the same time. That version was kept.",
                            names.join(", ")
                        ))
                    })?
                }
            };
            let file = File {
                version: 1,
                tunnels: tunnels.clone(),
            };
            let text = toml::to_string_pretty(&file)
                .map_err(|e| Error::Parse(path.clone(), e.to_string()))?;
            merged = Some(tunnels);
            let header = "# MyXterm SSH tunnels. No passwords or keys are stored here.\n\n";
            Ok(format!("{header}{text}").into_bytes())
        })
        .map_err(|e| match e {
            Error::Io(_, e) => Error::Io(path.clone(), e),
            e => e,
        });
        let disk = match disk {
            Ok(d) => d,
            Err(e) => {
                self.on_disk = clash;
                return Err(e);
            }
        };
        let tunnels = merged.unwrap_or_default();
        self.tunnels = tunnels.clone();
        self.base = tunnels;
        self.disk = disk;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Kind, SshVia, Via};

    fn tmp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "myxterm-tunnels-test-{}-{name}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        dir.join("tunnels.toml")
    }

    fn sample() -> Vec<Tunnel> {
        let mut web = Tunnel::new(
            "grafana",
            Kind::Local,
            3000,
            Via::Ssh(SshVia {
                destination: "ops@[2001:db8::1]:2222".into(),
                jump: Some("jump@bastion.example".into()),
                identity_file: Some("~/.ssh/id_ed25519".into()),
                certificate_file: None,
                team: false,
            }),
        );
        web.target_host = Some("127.0.0.1".into());
        web.target_port = Some(3000);
        web.group = Some("monitoring".into());
        web.autostart = true;
        let mut socks = Tunnel::new("socks", Kind::Dynamic, 1080, Via::Session("s-1".into()));
        socks.bind_host = "0.0.0.0".into();
        socks.allow_lan = true;
        let mut rev = Tunnel::new("reverse", Kind::Remote, 9000, Via::Session("s-2".into()));
        rev.target_host = Some("localhost".into());
        rev.target_port = Some(8000);
        rev.group = Some("monitoring".into());
        vec![web, socks, rev]
    }

    #[test]
    fn round_trip_through_the_file() {
        let p = tmp("roundtrip");
        let mut s = TunnelStore::load(&p).expect("missing file is empty");
        assert!(s.tunnels().is_empty());
        let ids: Vec<String> = sample()
            .into_iter()
            .map(|t| s.add(t).expect("add"))
            .collect();
        let text = std::fs::read_to_string(&p).expect("written");
        assert!(text.starts_with("# MyXterm SSH tunnels."));
        let back = TunnelStore::load(&p).expect("reload");
        assert_eq!(back.tunnels(), s.tunnels());
        assert_eq!(back.get(&ids[0]).expect("web").bind_host, "127.0.0.1");
        assert_eq!(back.groups(), ["monitoring"]);
        assert_eq!(back.in_group("monitoring").count(), 2);
        let _ = std::fs::remove_dir_all(p.parent().expect("dir"));
    }

    /// TUN-004 (Fable TUNNELS_SIGN_IN Q7): a file saved before the engine choice loads as system OpenSSH tunnels and
    /// saves byte for byte as it was; only a built-in-engine tunnel writes `engine`.
    #[test]
    fn files_without_an_engine_stay_system_openssh_and_unchanged() {
        let p = tmp("engine");
        let mut s = TunnelStore::load(&p).expect("empty");
        for t in sample() {
            s.add(t).expect("add");
        }
        let before = std::fs::read(&p).expect("written");
        assert!(!String::from_utf8_lossy(&before).contains("engine"));
        let mut back = TunnelStore::load(&p).expect("reload");
        assert!(
            back.tunnels()
                .iter()
                .all(|t| t.engine == crate::Engine::System)
        );
        back.save().expect("save");
        assert_eq!(std::fs::read(&p).expect("saved"), before, "byte for byte");
        let mut t = back.tunnels()[0].clone();
        t.engine = crate::Engine::Builtin;
        back.update(t.clone()).expect("update");
        let text = std::fs::read_to_string(&p).expect("saved");
        assert_eq!(text.matches("engine = \"builtin\"").count(), 1, "{text}");
        let again = TunnelStore::load(&p).expect("reload");
        assert_eq!(
            again.get(&t.id).expect("tunnel").engine,
            crate::Engine::Builtin
        );
        let _ = std::fs::remove_dir_all(p.parent().expect("dir"));
    }

    /// SYNC-001 (code review N4).
    #[test]
    fn a_tunnel_through_a_rerouted_session_waits_for_a_person() {
        let p = tmp("rerouted");
        let mut s = TunnelStore::load(&p).expect("empty");
        for t in sample() {
            let mut t = t;
            t.autostart = true;
            s.add(t).expect("add");
        }
        let before = s.tunnels().to_vec();
        let written = std::fs::read(&p).expect("file");
        assert!(s.rerouted(&["s-9".into()]).expect("none").is_empty());
        assert_eq!(std::fs::read(&p).expect("file"), written);
        assert_eq!(
            s.rerouted(&["s-1".into()]).expect("saved"),
            [before[1].id.clone()]
        );
        let t = &TunnelStore::load(&p).expect("reload").tunnels()[1].clone();
        assert!(!t.autostart && !t.allow_lan);
        assert_eq!((t.bind_host.as_str(), t.bind_port), ("127.0.0.1", 1080));
        assert!(t.validate().expect("can be started by hand").is_empty());
        assert_eq!(s.tunnels()[0], before[0], "the others stay");
        assert_eq!(s.tunnels()[2], before[2]);
        let _ = std::fs::remove_dir_all(p.parent().expect("dir"));
    }

    #[test]
    fn invalid_tunnels_are_refused_and_damaged_files_are_errors() {
        let p = tmp("invalid");
        let mut s = TunnelStore::load(&p).expect("load");
        let mut bad = sample().remove(1);
        bad.allow_lan = false;
        assert!(matches!(s.add(bad), Err(Error::Invalid(_))));
        assert!(!p.exists(), "nothing written for an invalid tunnel");
        std::fs::create_dir_all(p.parent().expect("dir")).expect("dir");
        std::fs::write(&p, "[[tunnel]]\nid='x'\nname='x'\nkind='local'\nbind_port=1\npassword='hunter2'\nvia={session='s'}\n")
            .expect("write");
        assert!(
            matches!(TunnelStore::load(&p), Err(Error::Parse(..))),
            "unknown fields are refused"
        );
        let _ = std::fs::remove_dir_all(p.parent().expect("dir"));
    }

    #[test]
    fn update_duplicate_reorder_remove_and_backup() {
        let p = tmp("ops");
        let mut s = TunnelStore::load(&p).expect("load");
        let ids: Vec<String> = sample()
            .into_iter()
            .map(|t| s.add(t).expect("add"))
            .collect();
        let mut t = s.get(&ids[0]).expect("t").clone();
        t.name = "grafana-2".into();
        assert!(s.update(t).expect("update"));
        assert_eq!(s.get(&ids[0]).expect("t").name, "grafana-2");
        let copy = s.duplicate(&ids[0]).expect("dup").expect("id");
        assert_eq!(s.tunnels()[1].id, copy);
        assert!(!s.tunnels()[1].autostart);
        assert!(s.reorder(&copy, 99).expect("reorder"));
        assert_eq!(s.tunnels().last().expect("last").id, copy);
        assert!(s.remove(&copy).expect("remove"));
        assert!(!s.remove(&copy).expect("remove again"));
        assert!(p.with_extension("toml.bak").exists());
        let _ = std::fs::remove_dir_all(p.parent().expect("dir"));
    }

    #[test]
    fn autostart_skips_prod_carriers() {
        let p = tmp("autostart");
        let mut s = TunnelStore::load(&p).expect("load");
        let mut a = sample().remove(2);
        a.autostart = true;
        let id_prod = s.add(a.clone()).expect("add");
        a.via = Via::Session("s-1".into());
        let id_lab = s.add(a).expect("add");
        let mut prod = myxterm_sessions::entry("p", "prod.example", None, None);
        prod.id = "s-2".into();
        prod.environment = Some("PROD".into());
        let mut lab = myxterm_sessions::entry("l", "lab.example", None, None);
        lab.id = "s-1".into();
        let plan = s.autostart_plan(&[prod, lab]);
        assert_eq!(plan.len(), 2);
        assert_eq!(plan[0].0, id_prod);
        assert!(plan[0].1.is_err());
        assert_eq!(plan[1].0, id_lab);
        assert_eq!(
            plan[1].1.as_ref().expect("lab ok").ssh.destination,
            "lab.example"
        );
        let _ = std::fs::remove_dir_all(p.parent().expect("dir"));
    }

    /// F-SEC-1: a second MyXterm window's tunnels survive this one's save; the same tunnel edited in both is
    /// refused, not overwritten.
    #[test]
    fn two_windows_merge_and_a_clash_is_refused() {
        let p = tmp("two-windows");
        let mut a = TunnelStore::load(&p).expect("load");
        let mut it = sample().into_iter();
        let first = a.add(it.next().unwrap()).expect("add");
        let mut b = TunnelStore::load(&p).expect("second window");
        a.add(it.next().unwrap()).expect("a adds");
        b.add(it.next().unwrap())
            .expect("b adds without seeing a's");
        assert_eq!(TunnelStore::load(&p).expect("reload").tunnels().len(), 3);
        assert_eq!(b.tunnels().len(), 3, "b merged a's tunnel");
        let mut x = a.get(&first).unwrap().clone();
        x.bind_port = 3001;
        a.update(x).expect("a edits");
        let mut y = b.get(&first).unwrap().clone();
        y.bind_port = 3002;
        let e = b.update(y).expect_err("clash");
        assert!(
            matches!(e, Error::Conflict(ref m) if m.contains("grafana")),
            "{e}"
        );
        assert_eq!(
            b.get(&first).unwrap().bind_port,
            3001,
            "b shows a's version now"
        );
        let disk = TunnelStore::load(&p).expect("reload");
        assert_eq!(disk.get(&first).unwrap().bind_port, 3001);
    }
}
