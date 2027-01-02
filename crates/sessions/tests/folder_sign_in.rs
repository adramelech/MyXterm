//! Sign-in settings on a folder (SESS-002, acceptance 1): what a session gets from its folders, and that nothing which
//! moves a session or changes where it leads hands it a login the person hasn't agreed to for that place.

use myxterm_sessions::removed::Removal;
use myxterm_sessions::*;
use std::path::Path;

fn path(p: &[&str]) -> Vec<String> {
    p.iter().map(|s| (*s).to_owned()).collect()
}

fn login(id: &str) -> FolderSignIn {
    FolderSignIn {
        with: Some(SignInWith::Login(id.into())),
        root: None,
    }
}

fn keys() -> FolderSignIn {
    FolderSignIn {
        with: Some(SignInWith::Keys),
        root: None,
    }
}

fn root(r: BecomeRoot) -> FolderSignIn {
    FolderSignIn {
        with: None,
        root: Some(r),
    }
}

fn set(folder: &[&str], sign_in: FolderSignIn) -> Op {
    Op::SetFolderSignIn {
        path: path(folder),
        sign_in: Some(sign_in),
    }
}

struct Lab {
    _dir: tempfile::TempDir,
    s: Store,
}

fn lab() -> Lab {
    let dir = tempfile::tempdir().expect("dir");
    let s = Store::load(dir.path().join("sessions.toml")).expect("store");
    Lab { _dir: dir, s }
}

impl Lab {
    fn add(&mut self, name: &str, folder: &[&str]) -> String {
        self.add_as(name, folder, |_| {})
    }

    fn add_as(&mut self, name: &str, folder: &[&str], edit: impl FnOnce(&mut Entry)) -> String {
        let mut e = entry(name, "10.0.0.5", None, None);
        e.folder = path(folder);
        edit(&mut e);
        self.s.add(e).expect("add")
    }

    fn edit(&mut self, id: &str, edit: impl FnOnce(&mut Entry)) {
        let mut e = self.s.get(id).expect("session").clone();
        edit(&mut e);
        assert!(self.s.update(e).expect("update"));
    }

    fn apply(&mut self, op: Op) -> Option<Undo> {
        self.s.apply(op).expect("apply")
    }

    /// As the sheet does it: the setting and the agreement for the sessions it lists, in one write.
    fn use_for_all(&mut self, folder: &[&str], sign_in: FolderSignIn) -> Option<Undo> {
        let offers = self.s.offers(&path(folder), &sign_in);
        self.apply(Op::Batch(vec![
            set(folder, sign_in),
            Op::Agree { offers, prod: true },
        ]))
    }

    /// The person presses "Use it" in the pane.
    fn agree(&mut self, id: &str) {
        let offer = self.s.offer(id).expect("something to agree to");
        self.apply(Op::Agree {
            offers: vec![offer],
            prod: true,
        });
        assert!(self.s.offer(id).is_none());
    }

    fn login(&self, id: &str) -> Option<String> {
        self.s.resolved(id).expect("session").credential
    }

    fn command(&self, id: &str) -> Option<String> {
        self.s.resolved(id).expect("session").remote_command
    }

    fn other(&self) -> Store {
        Store::load(self.s.path()).expect("second window")
    }

    fn text(&self) -> String {
        std::fs::read_to_string(self.s.path()).expect("file")
    }
}

fn waits(s: &Store, id: &str) -> bool {
    let r = s.resolved(id).expect("session");
    r.credential.is_none()
        && matches!(
            r.sign_in,
            Source::Folder {
                state: State::Waits,
                ..
            }
        )
        && s.offer(id).is_some()
}

// ---- What a session gets ----

#[test]
fn the_nearest_folder_gives_and_each_setting_on_its_own() {
    let mut l = lab();
    let deep = l.add("deep", &["A", "B", "C"]);
    let mid = l.add("mid", &["A", "B"]);
    let beside = l.add("beside", &["A", "X"]);
    let out = l.add("out", &["Z"]);
    let top = l.add("top", &[]);
    l.use_for_all(
        &["A"],
        FolderSignIn {
            with: Some(SignInWith::Login("c-a".into())),
            root: Some(BecomeRoot::Sudo),
        },
    );
    l.use_for_all(&["A", "B"], login("c-b"));
    for id in [&deep, &mid] {
        assert_eq!(l.login(id).as_deref(), Some("c-b"));
        assert_eq!(l.command(id).as_deref(), Some("sudo -i"), "root from A");
    }
    assert_eq!(l.login(&beside).as_deref(), Some("c-a"));
    for id in [&out, &top] {
        let r = l.s.resolved(id).unwrap();
        assert_eq!((r.credential, r.remote_command), (None, None));
        assert_eq!(r.sign_in, Source::Nothing);
    }
    let r = l.s.resolved(&deep).unwrap();
    let Source::Folder { path: from, .. } = r.sign_in else {
        panic!("{r:?}")
    };
    assert_eq!(from, path(&["A", "B"]));
    let Source::Folder { path: from, .. } = r.root else {
        panic!("{:?}", r.root)
    };
    assert_eq!(from, path(&["A"]));
}

/// REG-055.
#[test]
fn an_own_value_wins_and_clearing_it_goes_back() {
    type Edit = fn(&mut Entry);
    let own: [(&str, Edit); 6] = [
        ("login", |e| e.credential = Some("c-own".into())),
        ("a login that is gone", |e| {
            e.credential = Some("c-deleted".into())
        }),
        ("key", |e| e.identity_file = Some("~/.ssh/k".into())),
        ("certificate", |e| {
            e.ssh.certificate_file = Some("~/.ssh/k-cert.pub".into())
        }),
        ("ask", |e| e.ssh.ask_sign_in = true),
        ("none on purpose", |e| e.own.sign_in = true),
    ];
    for (what, edit) in own {
        let mut l = lab();
        let id = l.add("one", &["A"]);
        let sibling = l.add("two", &["A"]);
        l.use_for_all(&["A"], login("c-a"));
        l.edit(&id, edit);
        let mine = l.s.get(&id).unwrap().credential.clone();
        assert_eq!(l.login(&id), mine, "{what}: never the folder's");
        assert_eq!(l.s.resolved(&id).unwrap().sign_in, Source::Own, "{what}");
        assert!(l.s.offer(&id).is_none(), "{what}: nothing to agree to");
        assert_eq!(
            l.s.folder_sign_in(&path(&["A"])),
            Some(&login("c-a")),
            "{what}"
        );
        assert_eq!(l.login(&sibling).as_deref(), Some("c-a"), "{what}");
        l.edit(&id, |e| {
            e.credential = None;
            e.identity_file = None;
            e.ssh.certificate_file = None;
            e.ssh.ask_sign_in = false;
            e.own.sign_in = false;
        });
        assert!(waits(&l.s, &id), "{what}: the folder's again, asked once");
        l.agree(&id);
        assert_eq!(l.login(&id).as_deref(), Some("c-a"), "{what}");
    }
}

#[test]
fn becoming_root_is_inherited_the_same_way() {
    let mut l = lab();
    let id = l.add("one", &["A", "B"]);
    l.apply(set(&["A"], root(BecomeRoot::Su)));
    assert_eq!(l.command(&id), None, "not agreed yet");
    l.agree(&id);
    assert_eq!(l.command(&id).as_deref(), Some("su -"));
    assert_eq!(l.login(&id), None);
    // Another way to root is another question.
    l.apply(set(&["A"], root(BecomeRoot::Sudo)));
    assert_eq!(l.command(&id), None);
    l.agree(&id);
    assert_eq!(l.command(&id).as_deref(), Some("sudo -i"));
    // "No" in a subfolder ends it, without a question.
    l.apply(set(&["A", "B"], root(BecomeRoot::No)));
    assert_eq!(l.command(&id), None);
    assert!(l.s.offer(&id).is_none());
    // Any command of its own wins, and so does its own "No".
    l.apply(Op::SetFolderSignIn {
        path: path(&["A", "B"]),
        sign_in: None,
    });
    l.edit(&id, |e| e.ssh.remote_command = Some("tmux attach".into()));
    assert_eq!(l.command(&id).as_deref(), Some("tmux attach"));
    l.edit(&id, |e| {
        e.ssh.remote_command = None;
        e.own.root = true;
    });
    assert_eq!(l.command(&id), None);
    assert_eq!(l.s.resolved(&id).unwrap().root, Source::Own);
}

#[test]
fn keys_in_a_subfolder_end_an_inherited_login_and_need_no_question() {
    let mut l = lab();
    let id = l.add("one", &["A", "B"]);
    l.use_for_all(&["A"], login("c-a"));
    l.apply(set(&["A", "B"], keys()));
    assert_eq!(l.login(&id), None);
    assert!(l.s.offer(&id).is_none());
    let r = l.s.resolved(&id).unwrap();
    assert!(
        matches!(&r.sign_in, Source::Folder { value: SignInWith::Keys, state: State::Given, path: p } if *p == path(&["A", "B"])),
        "{r:?}"
    );
}

#[test]
fn only_ssh_and_remote_desktop_take_a_login() {
    let mut l = lab();
    let of = |l: &mut Lab, kind| {
        l.add_as("x", &["A"], |e| {
            e.kind = kind;
            e.web.url = "https://10.0.0.5/".into();
        })
    };
    let ssh = of(&mut l, Kind::Ssh);
    let rdp = of(&mut l, Kind::Rdp);
    let rest: Vec<String> = [
        Kind::Local,
        Kind::Serial,
        Kind::Telnet,
        Kind::Vnc,
        Kind::Mosh,
        Kind::Web,
        Kind::Ftp,
        Kind::S3,
    ]
    .into_iter()
    .map(|k| of(&mut l, k))
    .collect();
    l.use_for_all(
        &["A"],
        FolderSignIn {
            with: Some(SignInWith::Login("c-a".into())),
            root: Some(BecomeRoot::Sudo),
        },
    );
    assert_eq!(l.login(&ssh).as_deref(), Some("c-a"));
    assert_eq!(l.command(&ssh).as_deref(), Some("sudo -i"));
    assert_eq!(l.login(&rdp).as_deref(), Some("c-a"));
    assert_eq!(l.command(&rdp), None);
    for id in rest {
        let r = l.s.resolved(&id).unwrap();
        assert_eq!(r, Resolved::default(), "{:?}", l.s.get(&id).unwrap().kind);
        assert!(l.s.offer(&id).is_none());
    }
    // "This account has no password" is an answer of its own.
    l.edit(&rdp, |e| e.desktop.blank_password = true);
    assert_eq!(l.login(&rdp), None);
    assert_eq!(l.s.resolved(&rdp).unwrap().sign_in, Source::Own);
}

/// Review R1, A-M3: that gateway would get the folder's password too.
#[test]
fn a_gateway_that_shares_the_password_gets_no_login_from_a_folder() {
    let mut l = lab();
    let gateway = |same_user| {
        Some(RdpGateway {
            host: "gw.example".into(),
            same_user,
            ..RdpGateway::default()
        })
    };
    let id = l.add_as("pc", &["A"], |e| {
        e.kind = Kind::Rdp;
        e.desktop.gateway = gateway(true);
    });
    assert!(l.s.offers(&path(&["A"]), &login("c-a")).is_empty());
    l.apply(set(&["A"], login("c-a")));
    let r = l.s.resolved(&id).unwrap();
    assert_eq!(r.credential, None);
    assert!(
        matches!(
            r.sign_in,
            Source::Folder {
                state: State::SharedWithGateway,
                ..
            }
        ),
        "{r:?}"
    );
    assert!(l.s.offer(&id).is_none());
    // One with a sign-in of its own: the computer's password stays with the computer.
    l.edit(&id, |e| e.desktop.gateway = gateway(false));
    l.agree(&id);
    assert_eq!(l.login(&id).as_deref(), Some("c-a"));
    l.edit(&id, |e| e.desktop.gateway = gateway(true));
    assert_eq!(l.login(&id), None);
}

#[test]
fn a_host_of_the_ssh_config_takes_nothing() {
    let mut l = lab();
    l.add("one", &["A"]);
    l.apply(set(&["A"], login("c-a")));
    let mut e = entry("cfg", "10.0.0.5", None, None);
    e.folder = path(&["A"]);
    assert!(!matches!(l.s.resolve(&e).sign_in, Source::Nothing));
    e.origin = Origin::SshConfig;
    assert_eq!(l.s.resolve(&e), Resolved::default());
}

// ---- Agreement ----

#[test]
fn a_folders_login_waits_until_agreed_and_a_new_login_waits_again() {
    let mut l = lab();
    let id = l.add("one", &["A"]);
    l.apply(set(&["A"], login("c-a")));
    assert!(waits(&l.s, &id));
    l.agree(&id);
    assert_eq!(l.login(&id).as_deref(), Some("c-a"));
    assert_eq!(l.s.get(&id).unwrap().credential, None, "never written in");
    // It holds in the next run and for other threads.
    assert_eq!(
        l.other().resolved(&id).unwrap().credential.as_deref(),
        Some("c-a")
    );
    let (raw, r) = l.s.now().resolved(&id).unwrap();
    assert_eq!(
        (raw.credential, r.credential.as_deref()),
        (None, Some("c-a"))
    );
    l.apply(set(&["A"], login("c-other")));
    assert!(waits(&l.s, &id));
    // Back to the first one: the agreement was gone.
    l.apply(set(&["A"], login("c-a")));
    assert!(waits(&l.s, &id));
}

#[test]
fn a_session_that_arrives_waits_however_it_comes() {
    let mut l = lab();
    l.add("here", &["A"]);
    l.use_for_all(&["A"], login("c-a"));
    let moved = l.add("moved", &["Z"]);
    l.apply(Op::Move {
        ids: vec![moved.clone()],
        folder: path(&["A"]),
    });
    let new = l.add("new", &["A"]);
    let mut other = l.other();
    let mut e = entry("window", "10.0.0.8", None, None);
    e.folder = path(&["A"]);
    let window = other.add(e).unwrap();
    // As sync and team folders write.
    l.s.rewrite(|all, _, _| {
        let mut e = entry("synced", "10.0.0.9", None, None);
        e.id = "s-synced".into();
        e.folder = path(&["A"]);
        all.push(e);
    })
    .unwrap();
    for id in [moved.as_str(), &new, &window, "s-synced"] {
        assert!(waits(&l.s, id), "{:?}", l.s.get(id).unwrap().name);
    }
}

#[test]
fn an_import_brings_no_agreement() {
    let mut l = lab();
    let id = l.add("one", &["A"]);
    l.use_for_all(&["A"], login("c-a"));
    let mut e = l.s.get(&id).unwrap().clone();
    assert!(e.agreed.is_some());
    e.id = "s-from-a-file".into();
    l.s.import(vec![e]).unwrap();
    assert!(waits(&l.s, "s-from-a-file"));
}

/// Review R1, A-M1: out and back again by whoever, and the login isn't sent without a question.
#[test]
fn an_agreement_that_ended_never_comes_back_by_itself() {
    type Act = fn(&mut Lab, &str, &[&str]);
    let mover: [(&str, Act); 3] = [
        ("here", |l, id, to| {
            // A window that has seen what the others did.
            l.s = l.other();
            l.apply(Op::Move {
                ids: vec![id.into()],
                folder: path(to),
            });
        }),
        ("another window", |l, id, to| {
            l.other().move_to(&[id.into()], &path(to)).unwrap();
        }),
        ("sync or a team", |l, id, to| {
            l.s.rewrite(|all, _, _| {
                all.iter_mut().find(|e| e.id == id).unwrap().folder = path(to);
            })
            .unwrap();
        }),
    ];
    for (who_out, out) in mover {
        for (who_back, back) in mover {
            let mut l = lab();
            let id = l.add("one", &["T"]);
            l.add("old", &["T", "Old"]);
            l.use_for_all(&["T"], login("c-t"));
            l.apply(set(&["T", "Old"], keys()));
            assert_eq!(l.login(&id).as_deref(), Some("c-t"));
            out(&mut l, &id, &["T", "Old"]);
            back(&mut l, &id, &["T"]);
            // This window sees the others' changes with its next write.
            l.add("later", &[]);
            assert_eq!(l.s.get(&id).unwrap().folder, path(&["T"]));
            assert!(waits(&l.s, &id), "out by {who_out}, back by {who_back}");
            assert!(waits(&l.other(), &id), "on the disk too");
        }
    }
}

#[test]
fn a_folder_that_somebody_else_removes_or_ungroups_leaves_no_login_behind() {
    // Sync takes the subfolder's record away, whose "keys" kept the parent's login out.
    let mut l = lab();
    let id = l.add("one", &["T", "Old"]);
    l.use_for_all(&["T"], login("c-t"));
    l.apply(set(&["T", "Old"], keys()));
    l.s.rewrite(|all, folders, _| {
        folders.retain(|f| *f != path(&["T", "Old"]));
        for e in all.iter_mut().filter(|e| e.id == id) {
            e.folder = path(&["T"]);
        }
    })
    .unwrap();
    assert!(waits(&l.s, &id));
    // The same by Ungroup.
    let mut l = lab();
    let id = l.add("one", &["T", "Old"]);
    l.use_for_all(&["T"], login("c-t"));
    l.apply(set(&["T", "Old"], keys()));
    l.apply(Op::Ungroup(path(&["T", "Old"])));
    assert_eq!(l.s.get(&id).unwrap().folder, path(&["T"]));
    assert!(waits(&l.s, &id));
    // A folder with the old name has nothing of the old one.
    let mut l = lab();
    let id = l.add("one", &["T"]);
    l.use_for_all(&["T"], login("c-t"));
    l.s.rewrite(|_, folders, _| folders.clear()).unwrap();
    assert_eq!(l.s.folder_sign_in(&path(&["T"])), None);
    l.s.rewrite(|_, folders, _| folders.push(path(&["T"])))
        .unwrap();
    assert_eq!(l.login(&id), None);
    assert_eq!(l.s.resolved(&id).unwrap().sign_in, Source::Nothing);
}

#[test]
fn every_part_of_the_way_ends_the_agreement() {
    type Edit = fn(&mut Entry);
    let proxy = |host: &str| Proxy {
        kind: ProxyKind::Socks5,
        host: host.into(),
        port: 1080,
        username: None,
        credential: None,
    };
    let start = move |e: &mut Entry| {
        e.user = Some("ops".into());
        e.jump = Some("gw1".into());
        e.ssh.engine = Some(Engine::Builtin);
        e.ssh.proxy = Some(proxy("px"));
    };
    let ends: [(&str, Edit); 10] = [
        ("host", |e| e.host = "10.0.0.6".into()),
        ("port", |e| e.port = Some(2222)),
        ("user", |e| e.user = Some("root".into())),
        ("no user", |e| e.user = None),
        ("jump", |e| e.jump = Some("gw1,gw2".into())),
        ("no jump", |e| e.jump = None),
        ("proxy", |e| e.ssh.proxy.as_mut().unwrap().port = 1081),
        ("proxy kind", |e| {
            e.ssh.proxy.as_mut().unwrap().kind = ProxyKind::Http
        }),
        ("proxy command", |e| {
            e.ssh.proxy_command = vec!["nc".into(), "x".into()]
        }),
        ("engine", |e| e.ssh.engine = Some(Engine::System)),
    ];
    for (what, edit) in ends {
        let mut l = lab();
        let id = l.add_as("one", &["A"], start);
        l.use_for_all(&["A"], login("c-a"));
        assert_eq!(l.login(&id).as_deref(), Some("c-a"));
        let before = l.s.get(&id).unwrap().clone();
        l.edit(&id, edit);
        assert!(waits(&l.s, &id), "{what}");
        // And back again: it is asked again.
        l.s.update(Entry {
            agreed: None,
            ..before
        })
        .unwrap();
        assert!(waits(&l.s, &id), "{what}, back");
    }
    let stays: [(&str, Edit); 7] = [
        ("name", |e| e.name = "other".into()),
        ("notes", |e| e.notes = Some("n".into())),
        ("host spelling", |e| e.host = " 10.0.0.5 ".into()),
        ("the usual port", |e| e.port = Some(22)),
        ("timeout", |e| e.ssh.connect_timeout_secs = Some(9)),
        ("the proxy's own login", |e| {
            e.ssh.proxy.as_mut().unwrap().credential = Some("c-p".into())
        }),
        ("lab", |e| e.environment = Some("lab".into())),
    ];
    for (what, edit) in stays {
        let mut l = lab();
        let id = l.add_as("one", &["A"], start);
        l.use_for_all(&["A"], login("c-a"));
        l.edit(&id, edit);
        assert_eq!(l.login(&id).as_deref(), Some("c-a"), "{what}");
    }
}

/// The desktop names the SSH session it goes through; that one may lead elsewhere later.
#[test]
fn a_changed_tunnel_ends_the_agreement_of_the_desktop_behind_it() {
    let mut l = lab();
    let gate = l.add("gate", &[]);
    let pc = l.add_as("pc", &["A"], |e| {
        e.kind = Kind::Rdp;
        e.desktop.tunnel_via = Some(gate.clone());
    });
    l.use_for_all(&["A"], login("c-a"));
    assert_eq!(l.login(&pc).as_deref(), Some("c-a"));
    l.edit(&gate, |e| e.name = "renamed".into());
    assert_eq!(l.login(&pc).as_deref(), Some("c-a"));
    l.edit(&gate, |e| e.host = "10.9.9.9".into());
    assert!(waits(&l.s, &pc));
    l.agree(&pc);
    l.s.remove(&gate).unwrap();
    assert!(waits(&l.s, &pc), "the tunnel's session is gone");
}

#[test]
fn prod_needs_an_agreement_of_its_own() {
    let mut l = lab();
    let id = l.add("one", &["A"]);
    l.use_for_all(&["A"], login("c-a"));
    l.edit(&id, |e| e.environment = Some("prod".into()));
    assert!(waits(&l.s, &id));
    let offer = l.s.offer(&id).unwrap();
    assert!(offer.prod, "the sheet can leave it out");
    l.agree(&id);
    assert_eq!(l.login(&id).as_deref(), Some("c-a"));
    l.edit(&id, |e| e.environment = Some("staging".into()));
    assert_eq!(l.login(&id).as_deref(), Some("c-a"));
}

#[test]
fn a_teams_question_comes_first() {
    let mut l = lab();
    let id = l.add("one", &["A"]);
    l.use_for_all(&["A"], login("c-a"));
    let mark = |l: &mut Lab, ask| {
        l.s.rewrite(|all, _, _| {
            all.iter_mut().find(|e| e.id == id).unwrap().team = Some(TeamMark {
                team: "t".into(),
                id: "9f2a61c07be4d583".into(),
                ask,
            });
        })
        .unwrap();
    };
    for ask in [Ask::New, Ask::Changed] {
        mark(&mut l, ask);
        let r = l.s.resolved(&id).unwrap();
        assert_eq!(r.credential, None);
        assert!(
            matches!(
                r.sign_in,
                Source::Folder {
                    state: State::TeamFirst,
                    ..
                }
            ),
            "{r:?}"
        );
        assert!(l.s.offer(&id).is_none());
        assert!(l.s.offers(&path(&["A"]), &login("c-new")).is_empty());
    }
    // The person kept the place they had agreed to.
    mark(&mut l, Ask::No);
    assert_eq!(l.login(&id).as_deref(), Some("c-a"));
}

#[test]
fn a_copy_keeps_the_agreement_only_for_the_same_place() {
    let mut l = lab();
    let id = l.add("one", &["A"]);
    l.use_for_all(&["A"], login("c-a"));
    let copy = l.s.duplicate(&id).unwrap().unwrap();
    assert_eq!(l.login(&copy).as_deref(), Some("c-a"));
    let mut e = l.s.get(&id).unwrap().clone();
    e.host = "10.0.0.77".into();
    let elsewhere = l.s.add(e).unwrap();
    assert!(waits(&l.s, &elsewhere));
}

#[test]
fn a_stale_list_is_refused_as_a_whole() {
    let mut l = lab();
    let one = l.add("one", &["A"]);
    let two = l.add("two", &["A"]);
    let offers = l.s.offers(&path(&["A"]), &login("c-a"));
    assert_eq!(offers.len(), 2);
    l.edit(&two, |e| e.host = "10.0.0.66".into());
    let before = l.text();
    let op = Op::Batch(vec![
        set(&["A"], login("c-a")),
        Op::Agree {
            offers: offers.clone(),
            prod: true,
        },
    ]);
    assert!(l.s.apply(op.clone()).is_err());
    assert_eq!(l.text(), before);
    assert_eq!(l.s.folder_sign_in(&path(&["A"])), None);
    assert_eq!(l.login(&one), None);
    // Changed in another window that this one hasn't seen: refused too.
    let mut l = lab();
    l.add("one", &["A"]);
    let two = l.add("two", &["A"]);
    let offers = l.s.offers(&path(&["A"]), &login("c-a"));
    let mut other = l.other();
    let mut e = other.get(&two).unwrap().clone();
    e.host = "10.0.0.66".into();
    other.update(e).unwrap();
    let op = Op::Batch(vec![
        set(&["A"], login("c-a")),
        Op::Agree { offers, prod: true },
    ]);
    assert!(matches!(l.s.apply(op), Err(Error::Conflict(_))));
    assert_eq!(l.login(&two), None);
    // For a session that turned PROD since the list was shown.
    let mut l = lab();
    let one = l.add("one", &["A"]);
    l.apply(set(&["A"], login("c-a")));
    let offer = l.s.offer(&one).unwrap();
    l.edit(&one, |e| e.environment = Some("PROD".into()));
    assert!(
        l.s.apply(Op::Agree {
            offers: vec![offer],
            prod: true
        })
        .is_err()
    );
    assert!(waits(&l.s, &one));
}

/// The folder's login was changed in another window while this one agreed to the old one.
#[test]
fn an_agreement_that_no_longer_fits_after_a_merge_is_not_written() {
    let mut l = lab();
    let id = l.add("one", &["A"]);
    l.apply(set(&["A"], login("c-a")));
    let offer = l.s.offer(&id).unwrap();
    l.other().apply(set(&["A"], login("c-b"))).unwrap();
    l.apply(Op::Agree {
        offers: vec![offer],
        prod: true,
    });
    assert_eq!(l.s.folder_sign_in(&path(&["A"])), Some(&login("c-b")));
    assert!(waits(&l.s, &id));
    assert!(l.s.get(&id).unwrap().agreed.is_none());
}

// ---- Folders ----

#[test]
fn the_setting_goes_with_its_folder_and_ends_with_it() {
    let at = |s: &Store, p: &[&str]| s.folder_sign_in(&path(p)).cloned();
    let mut l = lab();
    let id = l.add("one", &["A", "B"]);
    l.add("other", &["M"]);
    l.use_for_all(&["A", "B"], login("c-b"));
    l.apply(Op::RenameFolder {
        path: path(&["A"]),
        name: "N".into(),
    });
    assert_eq!(at(&l.s, &["N", "B"]), Some(login("c-b")));
    assert_eq!(at(&l.s, &["A", "B"]), None);
    assert_eq!(
        l.login(&id).as_deref(),
        Some("c-b"),
        "same login, same place"
    );
    l.apply(Op::MoveFolder {
        path: path(&["N", "B"]),
        parent: path(&["M"]),
    });
    assert_eq!(at(&l.s, &["M", "B"]), Some(login("c-b")));
    assert_eq!(l.login(&id).as_deref(), Some("c-b"));
    let undo = l.apply(Op::DeleteFolder(path(&["M"]))).unwrap();
    assert!(l.s.folder_sign_ins().is_empty());
    let again = l.add("again", &["M", "B"]);
    assert_eq!(at(&l.s, &["M", "B"]), None, "a new folder, an old name");
    l.s.remove(&again).unwrap();
    l.s.undo(undo).unwrap();
    assert_eq!(at(&l.s, &["M", "B"]), Some(login("c-b")));
    assert_eq!(l.login(&id).as_deref(), Some("c-b"));
}

#[test]
fn undo_brings_back_setting_and_agreements_in_one_step() {
    let mut l = lab();
    let ids = [l.add("one", &["A"]), l.add("two", &["A"])];
    let undo = l.use_for_all(&["A"], login("c-a")).unwrap();
    l.s.undo(undo).unwrap();
    assert!(l.s.folder_sign_ins().is_empty());
    assert!(ids.iter().all(|id| l.s.get(id).unwrap().agreed.is_none()));
    // A move out ended the agreement; taking the move back is the person's own act.
    l.use_for_all(&["A"], login("c-a"));
    let undo = l
        .apply(Op::Move {
            ids: vec![ids[0].clone()],
            folder: vec![],
        })
        .unwrap();
    assert!(l.s.get(&ids[0]).unwrap().agreed.is_none());
    l.s.undo(undo).unwrap();
    assert_eq!(l.login(&ids[0]).as_deref(), Some("c-a"));
}

#[test]
fn undo_never_puts_a_login_on_a_folder_that_is_gone() {
    let mut l = lab();
    l.add("one", &["A"]);
    l.apply(set(&["A"], login("c-a")));
    let clear = Op::SetFolderSignIn {
        path: path(&["A"]),
        sign_in: None,
    };
    let undo = l.apply(clear).unwrap();
    l.apply(Op::RenameFolder {
        path: path(&["A"]),
        name: "Z".into(),
    });
    assert!(matches!(l.s.undo(undo), Err(Error::Conflict(_))));
    assert!(l.s.folder_sign_ins().is_empty());
    assert_eq!(l.s.folders(), [path(&["Z"])]);
}

#[test]
fn a_deleted_folder_comes_back_with_its_setting_unless_the_name_is_taken() {
    let del = |l: &mut Lab| {
        let r = Removal::of(&l.s, &[], &[path(&["A"])], 1);
        l.apply(Op::DeleteFolder(path(&["A"])));
        r
    };
    let mut l = lab();
    let id = l.add("one", &["A"]);
    l.use_for_all(&["A"], login("c-a"));
    let r = del(&mut l);
    l.apply(r.restore());
    assert_eq!(l.login(&id).as_deref(), Some("c-a"));
    let r = del(&mut l);
    let new = l.add("new", &["A"]);
    l.apply(r.restore());
    assert_eq!(l.s.folder_sign_in(&path(&["A"])), None);
    assert_eq!((l.login(&id), l.login(&new)), (None, None));
}

#[test]
fn two_windows_never_lose_a_setting_silently() {
    let a = path(&["A"]);
    // Different folders: both.
    let mut l = lab();
    l.add("one", &["A"]);
    l.add("two", &["B"]);
    let mut other = l.other();
    l.apply(set(&["A"], login("c-a")));
    other.apply(set(&["B"], login("c-b"))).unwrap();
    assert_eq!(other.folder_sign_ins().len(), 2);
    // The same folder, differently: refused, the other's is kept.
    let mut other = l.other();
    l.apply(set(&["A"], login("c-1")));
    assert!(matches!(
        other.apply(set(&["A"], login("c-2"))),
        Err(Error::Conflict(_))
    ));
    assert_eq!(other.folder_sign_in(&a), Some(&login("c-1")));
    // The same thing on both sides is no clash.
    let mut other = l.other();
    l.apply(set(&["A"], login("c-3")));
    other.apply(set(&["A"], login("c-3"))).unwrap();
    // Set here on a folder that is gone there: said, not dropped (review R1, A-M2).
    let mut other = l.other();
    l.apply(Op::RenameFolder {
        path: a.clone(),
        name: "Z".into(),
    });
    assert!(matches!(
        other.apply(set(&["A"], login("c-4"))),
        Err(Error::Conflict(_))
    ));
    assert_eq!(other.folder_sign_in(&path(&["Z"])), Some(&login("c-3")));
    // The same for a folder that had none before.
    l.add("three", &["C"]);
    let mut other = l.other();
    l.apply(Op::RenameFolder {
        path: path(&["C"]),
        name: "D".into(),
    });
    assert!(matches!(
        other.apply(set(&["C"], login("c-5"))),
        Err(Error::Conflict(_))
    ));
    assert_eq!(other.folder_sign_in(&path(&["C"])), None);
    // Not touched here: it goes with the folder.
    let mut other = l.other();
    l.apply(Op::DeleteFolder(path(&["Z"])));
    let mut e = entry("later", "h", None, None);
    e.folder = path(&["B"]);
    other.add(e).unwrap();
    assert_eq!(other.folder_sign_in(&path(&["Z"])), None);
}

#[test]
fn a_setting_is_checked_before_it_is_written() {
    let mut l = lab();
    l.add("one", &["A"]);
    let before = l.text();
    for bad in ["", " ", "c a", "c\n", &"c".repeat(129)] {
        assert!(l.s.apply(set(&["A"], login(bad))).is_err(), "{bad:?}");
    }
    assert!(l.s.apply(set(&[], login("c-a"))).is_err(), "the top level");
    assert!(l.s.apply(set(&["Nowhere"], login("c-a"))).is_err());
    assert_eq!(l.text(), before);
    assert!(
        l.s.apply(set(&["A"], FolderSignIn::default()))
            .unwrap()
            .is_none(),
        "nothing set is nothing"
    );
}

// ---- The file ----

#[test]
fn files_without_it_stay_as_they_were_and_files_with_it_are_version_7() {
    let mut l = lab();
    let id = l.add("one", &["A"]);
    l.apply(Op::CreateFolder(path(&["Empty"])));
    let plain = l.text();
    assert!(plain.contains("version = 2"), "{plain}");
    for word in ["own", "agreed", "sign_in"] {
        assert!(!plain.contains(word), "{word}: {plain}");
    }
    let read = |p: &Path| Store::load(p).unwrap();
    read(l.s.path()).save().unwrap();
    assert_eq!(l.text(), plain, "byte for byte");

    l.apply(set(&["A"], login("c-a")));
    let text = l.text();
    assert!(text.contains("version = 7"), "{text}");
    assert!(text.contains("[folder.sign_in]") && text.contains("with = \"login\""));
    l.agree(&id);
    let text = l.text();
    assert!(text.contains("[session.agreed]"), "{text}");
    let again = read(l.s.path());
    assert_eq!(again.entries(), l.s.entries());
    assert_eq!(again.folder_sign_ins(), l.s.folder_sign_ins());
    // Everything cleared: as before.
    l.apply(Op::SetFolderSignIn {
        path: path(&["A"]),
        sign_in: None,
    });
    assert!(l.text().contains("version = 2"), "{}", l.text());
    l.edit(&id, |e| e.own.root = true);
    assert!(
        l.text().contains("version = 7"),
        "an older one would miss it"
    );
}

/// Every version this build reads: the file opens for writing, and after a change that is taken back it is what it was, in
/// the same version. What a version is for stands in [`FILE_VERSION`].
#[test]
fn files_of_every_older_version_are_read_and_written_back() {
    let host = |kind: &str, more: &str| {
        format!(
            "[[session]]\nid = \"a\"\nname = \"one\"\nkind = \"{kind}\"\nhost = \"10.0.0.5\"\n{more}"
        )
    };
    let folder = "[[folder]]\npath = [\"Empty\"]\n";
    let sign_in = "[[folder]]\npath = [\"Empty\"]\n\n[folder.sign_in]\nwith = \"login\"\ncredential = \"c-a\"\n";
    let one = "[session.desktop]\nmonitors = \"one\"\n";
    let files = [
        (1, host("ssh", "")),
        (2, format!("{folder}{}", host("ssh", ""))),
        (
            3,
            host("web", "[session.web]\nurl = \"https://10.0.0.5/\"\n"),
        ),
        (4, host("ftp", "")),
        (
            5,
            host(
                "s3",
                "[session.s3]\nservice = \"custom\"\nregion = \"garage\"\n",
            ),
        ),
        (
            6,
            host(
                "ssh",
                "[session.team]\nteam = \"t\"\nid = \"9f2a61c07be4d583\"\nask = \"new\"\n",
            ),
        ),
        (7, format!("{sign_in}{}", host("ssh", ""))),
        (8, host("rdp", one)),
        (8, format!("{sign_in}{}", host("rdp", one))),
        (9, format!("{sign_in}{}", host("rlogin", ""))),
    ];
    for (version, body) in files {
        let mut l = lab();
        let p = l.s.path().to_path_buf();
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, format!("version = {version}\n{body}")).unwrap();
        l.s = Store::load(&p).unwrap_or_else(|e| panic!("version {version}: {e}"));
        assert!(!l.s.read_only(), "version {version}");
        let (entries, signs) = (l.s.entries().to_vec(), l.s.folder_sign_ins().to_vec());
        assert_eq!(entries.len(), 1, "version {version}");
        l.s.save().unwrap();
        let plain = l.text();
        assert!(plain.contains(&format!("version = {version}\n")), "{plain}");

        // A change, and the way back.
        let more = l.add("two", &[]);
        l.s.remove(&more).unwrap();
        assert_eq!(l.text(), plain, "version {version}");
        let again = Store::load(&p).unwrap();
        assert_eq!(again.entries(), entries, "version {version}");
        assert_eq!(again.folder_sign_ins(), signs, "version {version}");
    }
    assert_eq!(FILE_VERSION, 9, "a new version needs a line here");
}

/// The newest of what a file holds decides its version, and nothing of the others is lost (PROTO-105, PROTO-101).
#[test]
fn a_folders_sign_in_with_one_monitor_and_rlogin_in_one_file() {
    let mut l = lab();
    let desk = l.add_as("desk", &["A"], |e| {
        e.kind = Kind::Rdp;
        e.desktop.monitors = Some(RdpMonitors::One);
    });
    assert!(l.text().contains("version = 8"), "{}", l.text());
    l.use_for_all(&["A"], login("c-a"));
    let text = l.text();
    assert!(text.contains("version = 8"), "{text}");
    assert!(text.contains("[folder.sign_in]") && text.contains("monitors = \"one\""));
    assert_eq!(l.other().entries(), l.s.entries());
    assert_eq!(l.login(&desk).as_deref(), Some("c-a"));

    let old = l.add_as("old", &["A"], |e| e.kind = Kind::Rlogin);
    assert!(l.text().contains("version = 9"), "{}", l.text());
    let again = l.other();
    assert_eq!(again.entries(), l.s.entries());
    assert_eq!(again.folder_sign_ins(), l.s.folder_sign_ins());
    // rlogin has no saved login, and the folder's isn't offered to it.
    assert!(l.login(&old).is_none() && l.s.offer(&old).is_none());

    // Without them the file is again one that older builds read.
    l.s.remove(&old).unwrap();
    assert!(l.text().contains("version = 8"), "{}", l.text());
    l.edit(&desk, |e| e.desktop.monitors = None);
    assert!(l.text().contains("version = 7"), "{}", l.text());
}

#[test]
fn a_file_that_says_something_unknown_is_refused() {
    let l = lab();
    let p = l.s.path();
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    let file = |sign_in: &str| {
        format!("version = 7\n[[folder]]\npath = [\"A\"]\n[folder.sign_in]\n{sign_in}\n")
    };
    for bad in [
        "with = \"ask\"",
        "with = \"login\"",
        "with = \"login\"\ncredential = \"\"",
        "with = \"keys\"\ncredential = \"c-a\"",
        "credential = \"c-a\"",
        "root = \"doas\"",
        "wiht = \"keys\"",
    ] {
        std::fs::write(p, file(bad)).unwrap();
        assert!(matches!(Store::load(p), Err(Error::Parse(..))), "{bad}");
        assert_eq!(std::fs::read_to_string(p).unwrap(), file(bad));
    }
    for good in [
        "with = \"keys\"",
        "root = \"no\"",
        "with = \"login\"\ncredential = \"c-a\"",
    ] {
        std::fs::write(p, file(good)).unwrap();
        assert_eq!(Store::load(p).unwrap().folder_sign_ins().len(), 1, "{good}");
    }
}

// ---- Review R2 ----

/// R2 M1: an editor that was open while sync moved the session away saves its old copy, old agreement included.
#[test]
fn a_stale_copy_never_brings_an_agreement_back() {
    type Save = fn(&mut Store, Entry);
    let saves: [(&str, Save); 4] = [
        // The details below the session list (SESS-128).
        ("edit", |s, e| {
            s.apply(Op::Edit(Box::new(e))).unwrap();
        }),
        ("update", |s, e| {
            s.update(e).unwrap();
        }),
        ("update_many", |s, e| {
            s.update_many(vec![e]).unwrap();
        }),
        ("add", |s, e| {
            let old = e.id.clone();
            let id = s.add(e).unwrap();
            assert!(waits(s, &id));
            s.move_to(&[old], &path(&["A"])).unwrap();
        }),
    ];
    for (what, save) in saves {
        let mut l = lab();
        let id = l.add("one", &["A"]);
        l.use_for_all(&["A"], login("c-a"));
        let mut open = l.s.get(&id).unwrap().clone();
        assert!(open.agreed.is_some());
        l.s.rewrite(|all, _, _| {
            all.iter_mut().find(|e| e.id == id).unwrap().folder = path(&["Old"]);
        })
        .unwrap();
        open.notes = Some("edited".into());
        save(&mut l.s, open);
        assert_eq!(l.s.get(&id).unwrap().folder, path(&["A"]), "{what}");
        assert!(waits(&l.s, &id), "{what}");
    }
    // An edit of the notes alone asks nothing again, also from a copy without the agreement.
    let mut l = lab();
    let id = l.add("one", &["A"]);
    let mut open = l.s.get(&id).unwrap().clone();
    l.use_for_all(&["A"], login("c-a"));
    open.notes = Some("edited".into());
    l.s.update(open).unwrap();
    assert_eq!(l.login(&id).as_deref(), Some("c-a"));
}

/// The details below the session list (SESS-128) save through the same rules: another description asks nothing, another
/// host, port or user name does.
#[test]
fn a_detail_edited_in_place_agrees_to_nothing() {
    type Change = fn(&mut Entry);
    let changes: [(bool, Change); 5] = [
        (false, |e| e.notes = Some("rack 4".into())),
        (false, |e| e.name = "two".into()),
        (true, |e| e.host = "10.0.0.6".into()),
        (true, |e| e.port = Some(2222)),
        (true, |e| e.user = Some("root".into())),
    ];
    for (i, (asks, change)) in changes.into_iter().enumerate() {
        let mut l = lab();
        let id = l.add("one", &["A"]);
        l.use_for_all(&["A"], login("c-a"));
        let mut new = l.s.get(&id).unwrap().clone();
        change(&mut new);
        let undo = l.apply(Op::Edit(Box::new(new))).unwrap();
        assert_eq!(waits(&l.s, &id), asks, "{i}");
        assert_eq!(l.login(&id).is_none(), asks, "{i}");
        l.s.undo(undo).unwrap();
        assert_eq!(l.login(&id).as_deref(), Some("c-a"), "{i}: as it was");
    }
}

/// What the folder's sheet says before anything is set, and what the Credentials page counts.
#[test]
fn a_preview_counts_who_would_take_it() {
    let mut l = lab();
    let one = l.add("one", &["A"]);
    l.add("two", &["A", "B"]);
    l.add_as("own", &["A"], |e| e.credential = Some("c-own".into()));
    l.add_as("telnet", &["A"], |e| e.kind = Kind::Telnet);
    l.add_as("rdp", &["A"], |e| {
        e.kind = Kind::Rdp;
        e.desktop.gateway = Some(RdpGateway {
            host: "gw".into(),
            same_user: true,
            ..RdpGateway::default()
        });
    });
    l.add("elsewhere", &["C"]);
    let p = l.s.preview(&path(&["A"]), &login("c-a"));
    let got = (p.offers.len(), p.given, p.own, p.gateway, p.team);
    assert_eq!(got, (2, 0, 1, 1, 0));
    l.use_for_all(&["A"], login("c-a"));
    let p = l.s.preview(&path(&["A"]), &login("c-a"));
    assert_eq!((p.offers.len(), p.given), (0, 2));
    l.apply(set(&["A", "B"], login("c-b")));
    let all = l.s.folder_logins();
    assert_eq!(
        all,
        [
            ("c-a".to_owned(), path(&["A"]), 2),
            ("c-b".to_owned(), path(&["A", "B"]), 1)
        ],
        "the remote desktop would take it but for its gateway"
    );
    let ids: Vec<String> = l.s.entries().iter().map(|e| e.id.clone()).collect();
    let offers = l.s.offers_of(ids.iter().map(String::as_str));
    assert_eq!(offers.len(), 1, "only the one with another login now");
    assert_ne!(offers[0].id, one);
}

/// R2 S1.
#[test]
fn a_session_that_asks_each_time_has_no_login_to_send() {
    let mut l = lab();
    let id = l.add_as("one", &["A"], |e| {
        e.credential = Some("c-own".into());
        e.ssh.ask_sign_in = true;
    });
    l.apply(set(&["A"], login("c-a")));
    assert_eq!(l.login(&id), None);
    assert_eq!(l.s.resolved(&id).unwrap().sign_in, Source::Own);
}

/// R2 S2: as with "Recently deleted".
#[test]
fn undoing_a_deletion_leaves_a_new_folder_of_that_name_alone() {
    let mut l = lab();
    l.add("one", &["A"]);
    l.use_for_all(&["A"], login("c-a"));
    let undo = l.apply(Op::DeleteFolder(path(&["A"]))).unwrap();
    let new = l.add("new", &["A"]);
    l.s.undo(undo).unwrap();
    assert_eq!(l.s.entries().len(), 2);
    assert_eq!(l.s.folder_sign_in(&path(&["A"])), None);
    assert_eq!(l.s.resolved(&new).unwrap().sign_in, Source::Nothing);
}

/// R2 S3: the other window set it, this one renames or deletes the folder.
#[test]
fn a_setting_of_the_other_window_isnt_dropped_silently_either() {
    let acts = [
        Op::RenameFolder {
            path: path(&["A"]),
            name: "Z".into(),
        },
        Op::DeleteFolder(path(&["A"])),
    ];
    for act in acts {
        let mut l = lab();
        l.add("one", &["A"]);
        let mut other = l.other();
        l.apply(set(&["A"], keys()));
        assert!(
            matches!(other.apply(act.clone()), Err(Error::Conflict(_))),
            "{act:?}"
        );
        assert_eq!(other.folder_sign_in(&path(&["A"])), Some(&keys()));
        // Seen now: it goes the same way as any other change.
        other.apply(act).unwrap();
        assert_eq!(other.folder_sign_in(&path(&["A"])), None);
    }
}

/// R2 S5: PROD is never carried along in a list by accident.
#[test]
fn a_list_with_prod_in_it_has_to_say_so() {
    let mut l = lab();
    l.add("lab", &["A"]);
    let prod = l.add_as("prod", &["A"], |e| e.environment = Some("PROD".into()));
    l.apply(set(&["A"], login("c-a")));
    let offers = l.s.offers(&path(&["A"]), &login("c-a"));
    let agree = |prod| Op::Agree {
        offers: offers.clone(),
        prod,
    };
    assert!(l.s.apply(agree(false)).is_err());
    assert!(l.s.entries().iter().all(|e| e.agreed.is_none()));
    l.apply(agree(true));
    assert_eq!(l.login(&prod).as_deref(), Some("c-a"));
}
