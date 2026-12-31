use super::*;

const T0: u64 = 1_800_000_000;

fn profile() -> (tempfile::TempDir, History) {
    let d = tempfile::tempdir().unwrap();
    let h = History::new(d.path(), "0.1.6");
    put(
        &d,
        "sessions.toml",
        "[[session]]\nname = \"a\"\n[[session]]\nname = \"b\"\n",
    );
    put(&d, "settings.toml", "theme = \"dark\"\n");
    (d, h)
}

fn put(d: &tempfile::TempDir, name: &str, text: &str) {
    std::fs::write(d.path().join(name), text).unwrap();
}

fn get(d: &tempfile::TempDir, name: &str) -> String {
    std::fs::read_to_string(d.path().join(name)).unwrap()
}

#[test]
fn a_restore_brings_every_file_back_and_can_be_undone() {
    let (d, h) = profile();
    let sessions = get(&d, "sessions.toml");
    let first = h.snapshot(Reason::Automatic, T0).unwrap().expect("made");
    put(&d, "sessions.toml", "");
    put(&d, "snippets.toml", "x = 1\n");
    h.stage(&Snapshot::read(&first).unwrap()).unwrap();
    assert_eq!(
        get(&d, "sessions.toml"),
        "",
        "nothing changes while the app runs"
    );
    let r = h.apply_staged(T0 + 60).unwrap().expect("restored");
    assert_eq!(r.created, T0);
    assert_eq!(get(&d, "sessions.toml"), sessions);
    assert_eq!(
        get(&d, "snippets.toml"),
        "x = 1\n",
        "not in the snapshot: stays"
    );
    assert!(!h.staged());
    assert_eq!(h.apply_staged(T0 + 61).unwrap(), None, "once");

    // The way back is the newest entry.
    let (items, damaged) = h.list(&[]).unwrap();
    assert_eq!((items.len(), damaged), (2, 0));
    assert_eq!(items[0].reason, Reason::BeforeRestore);
    h.stage(&Snapshot::read(&items[0].path).unwrap()).unwrap();
    h.apply_staged(T0 + 120).unwrap();
    assert_eq!(get(&d, "sessions.toml"), "");
}

#[test]
fn only_the_listed_files_are_copied() {
    let (d, h) = profile();
    for f in [
        "credentials.toml",
        "cert_pins.txt",
        // An agreement to share folders with a remote desktop holds where it was given.
        "rdp_folders.txt",
        "vault.mxv",
        "agents.toml",
        "sessions.toml.bak",
    ] {
        put(&d, f, "geheim = \"hunter2\"\n");
    }
    let p = h.snapshot(Reason::Manual, T0).unwrap().unwrap();
    let raw = std::fs::read_to_string(&p).unwrap();
    assert!(!raw.contains("hunter2") && !raw.contains("credentials"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&p).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            std::fs::metadata(h.dir()).unwrap().permissions().mode() & 0o777,
            0o700
        );
    }
}

#[test]
fn nothing_new_makes_no_snapshot_and_an_empty_profile_neither() {
    let (d, h) = profile();
    assert!(h.snapshot(Reason::Automatic, T0).unwrap().is_some());
    assert!(h.snapshot(Reason::Automatic, T0 + 9).unwrap().is_none());
    put(&d, "settings.toml", "theme = \"light\"\n");
    assert!(h.snapshot(Reason::Automatic, T0 + 10).unwrap().is_some());
    let e = tempfile::tempdir().unwrap();
    assert!(
        History::new(e.path(), "x")
            .snapshot(Reason::Automatic, T0)
            .unwrap()
            .is_none()
    );
    assert!(!e.path().join("history").exists());
}

#[test]
fn the_history_keeps_the_newest_and_one_a_day() {
    let (d, h) = profile();
    // Four a day for 60 days.
    for i in 0..240u64 {
        put(&d, "settings.toml", &format!("n = {i}\n"));
        h.snapshot(Reason::Automatic, T0 + i * DAY / 4).unwrap();
    }
    let names = h.names().unwrap();
    assert_eq!(names.len(), KEEP_NEWEST + KEEP_DAYS);
    let newest = Snapshot::read(&names[0].2).unwrap();
    assert_eq!(newest.text("settings.toml"), Some("n = 239\n"));
    let days: std::collections::HashSet<_> =
        names[KEEP_NEWEST..].iter().map(|n| n.0 / DAY).collect();
    assert_eq!(days.len(), KEEP_DAYS);
    let all = std::fs::read_dir(h.dir()).unwrap().count();
    assert!(
        all <= names.len() + 2,
        "two lock files at most, not one per snapshot: {all}"
    );
}

#[test]
fn a_clock_set_back_does_not_hide_the_latest_state() {
    let (d, h) = profile();
    h.snapshot(Reason::Automatic, T0).unwrap();
    for (i, now) in [T0 - 5000, T0 - 4000].into_iter().enumerate() {
        put(&d, "settings.toml", &format!("n = {i}\n"));
        let p = h.snapshot(Reason::Automatic, now).unwrap().unwrap();
        assert_eq!(h.names().unwrap()[0].2, p);
    }
}

#[test]
fn damaged_and_foreign_backups_are_refused() {
    let (d, h) = profile();
    let p = h.snapshot(Reason::Manual, T0).unwrap().unwrap();
    let good = std::fs::read_to_string(&p).unwrap();
    let err = |s: &str| Snapshot::parse(s.as_bytes()).unwrap_err();
    assert!(
        matches!(err(&good.replace("dark", "dork")), Error::Invalid(_)),
        "sum"
    );
    assert!(
        matches!(err(&good[..good.len() / 2]), Error::Invalid(_)),
        "cut off"
    );
    assert!(
        matches!(
            err(&good.replace("settings.toml", "../../.ssh/x")),
            Error::Invalid(_)
        ),
        "path"
    );
    assert!(matches!(
        err(&good.replace("settings.toml", "credentials.toml")),
        Error::Invalid(_)
    ));
    assert!(
        matches!(
            err(&good.replace("settings.toml", "sessions.toml")),
            Error::Invalid(_)
        ),
        "twice"
    );
    assert_eq!(
        err(&good.replace("\"version\":1", "\"version\":2")),
        Error::Newer(2)
    );
    assert!(matches!(err("{}"), Error::Invalid(_)));
    assert!(matches!(
        Snapshot::parse(&[0xff, 0xfe]),
        Err(Error::Invalid(_))
    ));
    // Deep nesting ends in an error, not in a stack overflow.
    assert!(matches!(err(&"[".repeat(1 << 20)), Error::Invalid(_)));

    // One damaged snapshot is counted; the others stay usable, and a new one is made beside it.
    std::fs::write(&p, "{").unwrap();
    assert!(h.snapshot(Reason::Automatic, T0 + 1).unwrap().is_some());
    let (items, damaged) = h.list(&[]).unwrap();
    assert_eq!((items.len(), damaged), (1, 1));
    drop(d);
}

#[test]
fn a_damaged_prepared_restore_changes_nothing_and_goes_away() {
    let (d, h) = profile();
    let before = get(&d, "sessions.toml");
    h.snapshot(Reason::Manual, T0).unwrap();
    std::fs::write(h.dir().join(STAGED), "{\"format\"").unwrap();
    assert!(h.apply_staged(T0 + 1).is_err());
    assert_eq!(get(&d, "sessions.toml"), before);
    assert_eq!(h.apply_staged(T0 + 2).unwrap(), None);
}

#[test]
fn a_restore_over_an_unreadable_file_keeps_its_bytes() {
    let (d, h) = profile();
    let p = h.snapshot(Reason::Automatic, T0).unwrap().unwrap();
    std::fs::write(d.path().join("sessions.toml"), [0xff, 0x00, 0xfe]).unwrap();
    h.stage(&Snapshot::read(&p).unwrap()).unwrap();
    h.apply_staged(T0 + 5).unwrap().expect("restored");
    assert!(get(&d, "sessions.toml").contains("\"a\""));
    let kept = h
        .dir()
        .join(format!("before-restore-{}", T0 + 5))
        .join("sessions.toml");
    assert_eq!(std::fs::read(kept).unwrap(), [0xff, 0x00, 0xfe]);
}

#[test]
fn an_interrupted_restore_is_finished_at_the_next_start() {
    let (d, h) = profile();
    let p = h.snapshot(Reason::Automatic, T0).unwrap().unwrap();
    let sessions = get(&d, "sessions.toml");
    put(&d, "sessions.toml", "");
    h.stage(&Snapshot::read(&p).unwrap()).unwrap();
    // The first file can't be replaced: a folder sits in its place.
    std::fs::remove_file(d.path().join("settings.toml")).unwrap();
    std::fs::create_dir(d.path().join("settings.toml")).unwrap();
    assert!(h.apply_staged(T0 + 1).is_err());
    assert!(h.staged(), "still prepared");
    std::fs::remove_dir(d.path().join("settings.toml")).unwrap();
    h.apply_staged(T0 + 2).unwrap().expect("restored");
    assert_eq!(get(&d, "sessions.toml"), sessions);
}

#[test]
fn the_list_says_what_is_inside() {
    let (d, h) = profile();
    put(
        &d,
        "sessions.toml",
        "[[session]]\nname = \"a\"\n[[folder]]\npath = [\"x\"]\n[[folder]]\npath = [\"y\"]\n",
    );
    put(&d, "tunnels.toml", "version = 1\n");
    let p = h.snapshot(Reason::Manual, T0).unwrap().unwrap();
    let (items, _) = h.list(&[]).unwrap();
    let c = items[0].contents;
    assert_eq!(
        (c.sessions, c.tunnels, c.snippets, c.settings),
        (Some(1), Some(0), None, true),
        "folders are no sessions, and a missing file is not an empty one"
    );
    // A known one isn't read again; a restore reads it all the same.
    std::fs::write(&p, "{").unwrap();
    assert_eq!(h.list(&items).unwrap(), (items, 0));
}

#[test]
fn a_restore_needs_to_be_alone_on_the_profile() {
    let (d, h) = profile();
    let short = Duration::from_millis(60);
    let p = h.snapshot(Reason::Automatic, T0).unwrap().unwrap();
    let sessions = get(&d, "sessions.toml");
    let (first, s) = h.start(T0, short);
    assert_eq!(s, Start::Nothing);
    let (second, s) = h.start(T0, short);
    assert_eq!(s, Start::Nothing, "several run side by side");
    assert!(first.is_some() && second.is_some());

    put(&d, "sessions.toml", "");
    h.stage(&Snapshot::read(&p).unwrap()).unwrap();
    assert_eq!(h.waiting().unwrap().unwrap().created, T0);
    drop(first);
    let (third, s) = h.start(T0 + 1, short);
    assert_eq!(s, Start::NotAlone);
    assert_eq!(get(&d, "sessions.toml"), "", "nothing is touched");
    assert!(h.staged() && third.is_some());
    drop(third);

    // "Restart now": the one before ends a moment later.
    let ending = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(100));
        drop(second);
    });
    let (held, s) = h.start(T0 + 2, Duration::from_secs(10));
    ending.join().unwrap();
    assert_eq!(
        s,
        Start::Restored(Restored {
            created: T0,
            icons: Vec::new()
        })
    );
    assert_eq!(get(&d, "sessions.toml"), sessions);
    // It is in use from then on.
    h.stage(&Snapshot::read(&p).unwrap()).unwrap();
    assert_eq!(h.start(T0 + 3, short).1, Start::NotAlone);
    drop(held);
}

#[test]
fn a_restore_does_not_turn_ai_agents_on_again() {
    let (d, h) = profile();
    put(
        &d,
        "settings.toml",
        "theme = \"dark\"\nagents_enabled = true\n",
    );
    let p = h.snapshot(Reason::Automatic, T0).unwrap().unwrap();
    let old = Snapshot::read(&p).unwrap();
    for (now, on) in [
        ("theme = \"light\"\n", false),
        ("agents_enabled = true\n", true),
        ("broken = ", false),
    ] {
        put(&d, "settings.toml", now);
        h.stage(&old).unwrap();
        h.apply_staged(T0 + 1).unwrap().expect("restored");
        let t: toml::Table = get(&d, "settings.toml").parse().unwrap();
        assert_eq!(t.get("theme").and_then(|v| v.as_str()), Some("dark"));
        assert_eq!(t.contains_key("agents_enabled"), on, "{now}");
    }
}

#[test]
fn two_writers_at_once_make_whole_snapshots() {
    let (d, h) = profile();
    std::thread::scope(|s| {
        for t in 0..4 {
            let (h, d) = (&h, &d);
            s.spawn(move || {
                for i in 0..5 {
                    std::fs::write(
                        d.path().join(format!(".t{t}")),
                        format!("n = \"{i}-{t}\"\n"),
                    )
                    .unwrap();
                    std::fs::rename(
                        d.path().join(format!(".t{t}")),
                        d.path().join("settings.toml"),
                    )
                    .unwrap();
                    h.snapshot(Reason::Automatic, T0).unwrap();
                }
            });
        }
    });
    let (items, damaged) = h.list(&[]).unwrap();
    assert!(!items.is_empty() && damaged == 0);
}

#[test]
fn a_damaged_settings_file_makes_no_backup_and_is_named() {
    let (d, h) = profile();
    let s = Snapshot::take(d.path(), "x", Reason::Manual, T0).unwrap();
    assert_eq!(Snapshot::parse(&s.to_bytes().unwrap()).unwrap(), s);
    put(&d, "sessions.toml", "[[session");
    let e = h.snapshot(Reason::Automatic, T0).unwrap_err();
    assert!(e.to_string().ends_with("sessions.toml is damaged"), "{e}");
    assert_eq!(h.list(&[]).unwrap().0, []);
}

/// SESS-127: an exported file brings the pictures along; the restore hands them to the app.
#[test]
fn an_exported_file_carries_the_own_icons() {
    let (d, h) = profile();
    let icon = |name: &str, len| Icon {
        name: name.into(),
        png: vec![7; len],
    };
    let plain = Snapshot::take(d.path(), "x", Reason::Manual, T0).unwrap();
    let text = String::from_utf8(plain.to_bytes().unwrap()).unwrap();
    assert!(!text.contains("icons"), "as before without any");
    let s = plain.clone().with_icons(vec![
        icon("own-0123456789abcdef Rack.png", 300),
        icon("own-0123456789abcdee.png", MAX_ICON + 1),
    ]);
    let back = Snapshot::parse(&s.to_bytes().unwrap()).unwrap();
    assert_eq!(back, s);
    assert_eq!(back.icons, [icon("own-0123456789abcdef Rack.png", 300)]);
    assert!(back.same_files(&plain));

    h.stage(&back).unwrap();
    let (_held, start) = h.start(T0 + 60, Duration::ZERO);
    let Start::Restored(r) = start else {
        panic!("{start:?}");
    };
    assert_eq!(r.icons, back.icons);
}

#[test]
fn icons_that_are_no_icons_make_the_file_unusable() {
    let (d, _h) = profile();
    let s = Snapshot::take(d.path(), "x", Reason::Manual, T0).unwrap();
    let with = |icon: serde_json::Value| {
        let mut v = serde_json::to_value(&s).unwrap();
        v["icons"] = serde_json::json!([icon]);
        Snapshot::parse(&serde_json::to_vec(&v).unwrap())
    };
    let name = "own-0123456789abcdef.png";
    assert!(with(serde_json::json!({"name": name, "png": "AAAA"})).is_ok());
    let long = "A".repeat(MAX_ICON * 2);
    for odd in [
        serde_json::json!({"name": name, "png": "not base64!"}),
        serde_json::json!({"name": name, "png": long}),
        serde_json::json!({"name": "x".repeat(MAX_ICON_NAME + 1), "png": "AAAA"}),
        serde_json::json!({"name": name, "png": "AAAA", "path": "/etc/passwd"}),
    ] {
        assert!(matches!(with(odd), Err(Error::Invalid(_))));
    }
}
