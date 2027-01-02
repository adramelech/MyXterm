//! The passwords of an Xshell import (SESS-133), in the sheet, the store steps and the linking of VAULT-103.
//!
//! What differs from MobaXterm: each session file holds the password of its own session, so nothing has to be matched
//! by name, and each has a checksum, so the passwords themselves tell whether the master password is right. The rest is
//! the parent module: a password goes only to its own session while that is still the same login by the same way, marked as
//! imported.
//!
//! One credential for each place ([`crate::place::of`]), also when many sessions have the same password: the first server
//! that accepts a credential ends the question for all of its hosts, and here every host is to be asked about.

use super::*;
use myxterm_xshell_secrets as xshell;
use std::path::Path;

/// `sealed`: (entry id, password as it is in that session's file). `None`: nothing to offer.
/// `from`: the file or folder they come from. Blocking.
pub(crate) fn offer(
    entries: &[Entry],
    sealed: Vec<(String, xshell::Sealed)>,
    from: &Path,
) -> Option<Offer> {
    let by_id: std::collections::HashMap<&str, &Entry> =
        entries.iter().map(|e| (e.id.as_str(), e)).collect();
    let refs: Vec<(Entry, Named)> = (sealed.into_iter())
        .filter_map(|(id, value)| Some(((*by_id.get(id.as_str())?).clone(), Named::Own(value))))
        .collect();
    let others = !refs.is_empty() && others_may_change(&refs, from);
    (!refs.is_empty()).then(|| Offer {
        saved: Saved::default(),
        refs,
        from: Program::Xshell,
        earlier: Default::default(),
        others,
    })
}

/// Whether others may be able to change one of the files or folders under `from` that a password comes from. Who can, puts
/// another server beside the password without having to open it.
fn others_may_change(refs: &[(Entry, Named)], from: &Path) -> bool {
    use myxterm_ssh::nsssh::others_may_change;
    if !from.is_dir() {
        return others_may_change(from) || from.parent().is_some_and(others_may_change);
    }
    let inner = from.join("Sessions");
    let root = if inner.is_dir() { inner } else { from.into() };
    let mut all = std::collections::BTreeSet::from([root.clone()]);
    for (e, _) in refs {
        let mut at = root.clone();
        for folder in &e.folder {
            at.push(folder);
            all.insert(at.clone());
        }
        all.insert(at.join(format!("{}.xsh", e.name)));
    }
    // A name that was made fit for MyXterm isn't that of the file.
    all.iter().any(|p| p.exists() && others_may_change(p))
}

/// Which passwords go to which sessions, one item for each place and password. Nothing is stored yet.
pub(super) fn plan(targets: &[Target], master: &str) -> Result<(Plan, Opener), Refused> {
    let own = |t: &Target| match &t.name {
        Named::Own(value) => Some(value.clone()),
        Named::Credential(_) | Named::Login(_) => None,
    };
    let key = (spellings(master).iter())
        .map(|bytes| xshell::Key::derive(bytes))
        .find(|key| {
            (targets.iter().filter_map(own))
                .any(|v| key.open(&v).err() != Some(xshell::NotOpened::OtherKey))
        })
        .ok_or(Refused::OpensNone)?;

    let mut out = Plan::default();
    let mut by_place: BTreeMap<(String, String, xshell::Sealed), Vec<Target>> = BTreeMap::new();
    for t in targets {
        // The import leaves a password out whose session has no user name.
        if let (Some(value), Some(user)) = (own(t), t.file.user.clone()) {
            let place = (user, crate::place::of(&t.file), value);
            by_place.entry(place).or_default().push(t.clone());
        }
    }
    for ((user, _, value), sessions) in by_place {
        let at = &sessions[0].file;
        let name = match at.port {
            None | Some(22 | myxterm_sessions::RDP_PORT) => format!("{user}@{}", at.host.trim()),
            Some(port) => format!("{user}@{}:{port}", at.host.trim()),
        };
        let closed = key.open(&value).err();
        let item = Item {
            name: name.chars().take(LABEL).collect(),
            user,
            sealed: Value::Xshell(value),
            sessions,
        };
        let why = match closed {
            Some(xshell::NotOpened::OtherKey) => Why::OtherMaster,
            Some(xshell::NotOpened::NotText) => Why::NotText,
            None if item.usable() => {
                out.items.push(item);
                continue;
            }
            None => Why::Unusable,
        };
        out.left.entry(why).or_default().push(name);
    }
    Ok((out, Opener::Xshell(key)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use myxterm_sessions::Store;

    // Written by Xshell 8.0 for made-up sessions (see crates/xshell-secrets): `made-up-1` and `made-up-2`.
    const MASTER: &str = "Master-Pass-1";
    const ONE: &str = "1QZPbMkJYYV10vekr/sWOtlfNZP0xvmwW4moEFv80mBBBZZH1j23WJU=";
    /// Not by Xshell, but as it makes them: `made`, a tab, `up-3`.
    const TAB: &str = "1QZPbO0JYYV3CkR4bAHRvHgGjgRq9oJLjeFJwBEE1UFmYHSbKfsqXLU=";
    const TWO: &str = "1QZPbMkJYYV2oIfa62//wIEczMiN+vnLUJ4zYc+MWRn3IzIaRIHbr40=";

    fn file(host: &str, user: &str, more: &str) -> Vec<u8> {
        format!(
            "[CONNECTION]\r\nProtocol=SSH\r\nHost={host}\r\nPort=22\r\n{more}[CONNECTION:AUTHENTICATION]\r\n\
             UserName={user}\r\n"
        )
        .into_bytes()
    }

    /// Sessions of files with these (name, host, user, password), and the offer.
    fn import(list: &[(&str, &str, &str, &str)]) -> (Option<Offer>, Vec<Entry>) {
        let (mut entries, mut sealed) = (Vec::new(), Vec::new());
        for (name, host, user, password) in list {
            let mut text = file(host, user, "");
            text.extend_from_slice(format!("Password={password}\r\n").as_bytes());
            let p = myxterm_sessions::xshell::parse_session(name, &text).expect("a session");
            entries.extend(p.entries);
            sealed.extend(p.sealed);
        }
        (offer(&entries, sealed, Path::new("")), entries)
    }

    fn sessions(name: &str, entries: Vec<Entry>) -> Store {
        let dir =
            std::env::temp_dir().join(format!("myxterm-xsh-pw-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("folder");
        let mut s = Store::load(dir.join("sessions.toml")).expect("store");
        s.import(entries).expect("import");
        s
    }

    #[test]
    fn each_password_goes_to_the_sessions_whose_files_hold_it() {
        // The last byte of the checksum changed: opened by nothing.
        let broken = ONE.replace("WJU=", "WJQ=");
        let (offer, entries) = import(&[
            ("a", "192.0.2.1", "ops", ONE),
            ("b", "192.0.2.2", "ops", ONE),
            ("c", "192.0.2.3", "root", ONE),
            ("d", "192.0.2.4", "ops", TWO),
            ("nobody", "192.0.2.5", "", ONE),
            ("tab", "192.0.2.8", "ops", TAB),
            ("broken", "192.0.2.6", "ops", &broken),
            ("none", "192.0.2.7", "ops", ""),
        ]);
        let offer = offer.expect("passwords");
        let mut s = sessions("plan", entries);
        let mut prod = s.get("xshell:b").expect("b").clone();
        prod.environment = Some("prod".into());
        s.update(prod).expect("update");
        let targets = offer.targets(&s);
        assert_eq!(targets.len(), 6);

        for wrong in ["", "master-pass-1", "\u{fc}"] {
            assert_eq!(plan(&targets, wrong).err(), Some(Refused::OpensNone));
        }
        let (p, key) = plan(&targets, MASTER).expect("the right one");
        let names: Vec<&str> = p.items.iter().map(|i| i.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "ops@192.0.2.1",
                "ops@192.0.2.2",
                "ops@192.0.2.4",
                "root@192.0.2.3"
            ]
        );
        assert_eq!((p.counts(false), p.counts(true)), ((3, 3), (4, 4)));
        assert!(p.new_users(true).is_empty(), "each keeps its own user");
        assert_eq!(p.left[&Why::NotText], ["ops@192.0.2.8"]);
        assert_eq!(p.left[&Why::OtherMaster], ["ops@192.0.2.6"]);

        // One credential for one host: a server that accepts it says nothing about the others.
        for item in &p.items {
            let all = item.credentials(true);
            assert_eq!((all.len(), all[0].0.hosts.len()), (1, 1));
            assert!(!all[0].0.allow_unencrypted);
        }
        assert!(
            p.items[1].credentials(false).is_empty(),
            "PROD without the tick"
        );
        let text = key.open(&p.items[2].sealed).expect("opens");
        assert_eq!(text.as_slice(), b"made-up-2");

        let lines = report(&p, &offer.saved, 0, false);
        assert_eq!(lines[0], "Passwords to import: 3");
        assert!(!lines.iter().any(|l| l.contains("letter outside English")));
        assert!(
            lines
                .iter()
                .any(|l| l.ends_with("such as a tab: ops@192.0.2.8"))
        );
        assert!(!format!("{p:?} {offer:?} {key:?}").contains("made-up"));
    }

    /// The same password on more hosts than one credential may name, one of them with a name the store refuses.
    #[test]
    fn one_bad_host_or_many_hosts_cost_no_other_password() {
        let hosts: Vec<String> = (0..70).map(|i| format!("h{i:02}.example")).collect();
        let mut list: Vec<_> = (hosts.iter())
            .map(|h| (h.as_str(), h.as_str(), "ops", ONE))
            .collect();
        list.push(("odd", "*.example", "ops", ONE));
        // Longer than the name of a credential may be: that is cut, and no reason to leave the password out.
        let long = format!("{}.example", ["a"; 70].join("."));
        list.push(("long", &long, "ops", ONE));
        let (offer, entries) = import(&list);
        let s = sessions("many", entries);
        let targets = offer.expect("passwords").targets(&s);
        let (p, _) = plan(&targets, MASTER).expect("the right one");
        assert_eq!(p.items.len(), 71);
        assert_eq!(p.left[&Why::Unusable], ["ops@*.example"]);
    }

    #[test]
    fn a_session_that_leads_elsewhere_by_now_gets_nothing() {
        let (offer, entries) = import(&[("a", "192.0.2.1", "ops", ONE)]);
        let offer = offer.expect("a password");
        let mut s = sessions("link", entries);
        let original = s.get("xshell:a").expect("a").clone();
        let link_to = |target: Target| Link {
            target,
            credential: "c-1".into(),
            user: "ops".into(),
        };
        let shown = offer.targets(&s).remove(0);
        let changes: [fn(&mut Entry); 8] = [
            |e| e.host = "192.0.2.9".into(),
            |e| e.port = Some(2222),
            |e| e.jump = Some("ops@gw.lab".into()),
            |e| e.ssh.proxy_command = vec!["nc".into()],
            |e| e.credential = Some("c-mine".into()),
            |e| e.user = Some("root".into()),
            // It signs in with that, and "Run on many hosts" would look at the password first.
            |e| e.identity_file = Some("~/.ssh/lab".into()),
            |e| e.ssh.certificate_file = Some("~/.ssh/lab-cert.pub".into()),
        ];
        for change in changes {
            let mut e = original.clone();
            change(&mut e);
            s.update(e.clone()).expect("update");
            assert!(offer.targets(&s).is_empty(), "promised: {e:?}");
            let (n, unused) = link(&mut s, &[link_to(shown.clone())]);
            assert_eq!((n, unused), (Ok(0), vec!["c-1".to_string()]), "{e:?}");
            assert_eq!(s.get("xshell:a").expect("a").credential, e.credential);
        }
        s.update(original).expect("back");
        assert_eq!(link(&mut s, &[link_to(shown)]), (Ok(1), Vec::new()));
        let e = s.get("xshell:a").expect("a");
        assert_eq!(
            (e.credential.as_deref(), e.user.as_deref()),
            (Some("c-1"), Some("ops"))
        );
        assert!(offer.targets(&s).is_empty(), "nothing left to offer");
    }

    /// The same machine is saved twice, and PROD only once: its password comes along only after the tick.
    #[test]
    fn a_session_that_leads_to_a_prod_machine_is_prod() {
        let (offer, entries) = import(&[
            ("a", "192.0.2.1", "ops", ONE),
            ("b", "192.0.2.2", "ops", ONE),
        ]);
        let offer = offer.expect("passwords");
        let mut s = sessions("twice", entries);
        let prod = |host: &str, port| Entry {
            id: format!("prod-{host}"),
            name: "db".into(),
            host: host.into(),
            port,
            environment: Some("prod".into()),
            ..Entry::default()
        };
        // On another port it is another server.
        let others = vec![prod("192.0.2.1", None), prod("192.0.2.2", Some(2222))];
        assert_eq!(s.import(others).expect("import").0, 2);
        let targets = offer.targets(&s);
        let (p, _) = plan(&targets, MASTER).expect("the right one");
        assert_eq!((p.counts(false), p.counts(true)), ((1, 1), (2, 2)));
        assert_eq!(p.prod_sessions(), 1);
        // It became one while the sheet was open: not in what was agreed to.
        let b = targets.into_iter().find(|t| t.file.host == "192.0.2.2");
        let link_b = Link {
            target: b.expect("b"),
            credential: "c-1".into(),
            user: "ops".into(),
        };
        s.import(vec![Entry {
            id: "late".into(),
            ..prod("192.0.2.2", Some(22))
        }])
        .expect("import");
        assert_eq!(link(&mut s, &[link_b]), (Ok(0), vec!["c-1".to_string()]));
    }

    /// A folder's sign-in is the user's choice for the sessions in it (SESS-002): a login of its own would take its place.
    #[test]
    fn a_session_that_signs_in_with_its_folder_gets_nothing() {
        use myxterm_sessions::{FolderSignIn, Op, SignInWith};
        let (offer, mut entries) = import(&[("a", "192.0.2.1", "ops", ONE)]);
        let offer = offer.expect("a password");
        entries[0].folder = vec!["Lab".into(), "Racks".into()];
        let mut s = sessions("folder", entries);
        let link_to = |target: Target| Link {
            target,
            credential: "c-1".into(),
            user: "ops".into(),
        };
        let shown = offer.targets(&s).remove(0);
        for with in [SignInWith::Login("c-folder".into()), SignInWith::Keys] {
            let sign_in = FolderSignIn {
                with: Some(with),
                ..Default::default()
            };
            s.apply(Op::SetFolderSignIn {
                path: vec!["Lab".into()],
                sign_in: Some(sign_in),
            })
            .expect("set");
            assert!(offer.targets(&s).is_empty() && !offer.any_after_import(&s));
            assert_eq!(link(&mut s, &[link_to(shown.clone())]).0, Ok(0));
        }
        s.apply(Op::SetFolderSignIn {
            path: vec!["Lab".into()],
            sign_in: None,
        })
        .expect("gone");
        // "SSH keys / agent", chosen for the session itself, is an answer, too.
        let original = s.get("xshell:a").expect("a").clone();
        let mut e = original.clone();
        e.own.sign_in = true;
        s.update(e).expect("update");
        assert!(offer.targets(&s).is_empty());
        s.update(original).expect("back");
        assert_eq!(link(&mut s, &[link_to(shown)]).0, Ok(1));
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_or_file_that_others_can_change_is_said() {
        use std::os::unix::fs::PermissionsExt as _;
        let root = std::env::temp_dir().join(format!("myxterm-xsh-others-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let folder = root.join("Sessions/Lab");
        std::fs::create_dir_all(&folder).expect("folders");
        let one = folder.join("a.xsh");
        let mut text = file("192.0.2.1", "ops", "");
        text.extend_from_slice(format!("Password={ONE}\r\n").as_bytes());
        std::fs::write(&one, text).expect("a session");
        let mode = |p: &Path, mode| {
            std::fs::set_permissions(p, std::fs::Permissions::from_mode(mode)).expect("rights")
        };
        let all = [root.join("Sessions"), folder, one.clone()];
        all.iter().for_each(|p| mode(p, 0o700));
        let others = |from: &Path| {
            let p = myxterm_sessions::xshell::parse_dir(&root).expect("sessions");
            offer(&p.entries, p.sealed, from)
                .expect("a password")
                .others
        };
        assert!(!others(&root) && !others(&one));
        for p in &all {
            mode(p, 0o777);
            assert!(others(&root), "{p:?}");
            mode(p, 0o700);
        }
        mode(&one, 0o666);
        assert!(others(&one));
        std::fs::remove_dir_all(&root).expect("clean up");
    }

    #[test]
    fn no_password_no_sheet() {
        assert!(import(&[("a", "192.0.2.1", "ops", "")]).0.is_none());
        assert!(
            import(&[("a", "192.0.2.1", "ops", "bm90IG9uZQ==")])
                .0
                .is_none()
        );
    }
}
