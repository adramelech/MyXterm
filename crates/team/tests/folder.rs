//! REG-298 (A6, A9): paths, names, links and floods.

mod common;

use myxterm_team::folder::{At, BadFolder, Folder, MAX_NAMES, SESSIONS, Storage as _, choose};
use std::fs;
use std::path::Path;

const FILE: &str = "00112233445566aa.toml";

#[test]
fn a_file_goes_in_and_comes_out() {
    let t = tempfile::tempdir().unwrap();
    let f = Folder::open(t.path()).unwrap();
    assert!(f.is_free().unwrap());
    f.write(At::Root, "team.toml", b"list").unwrap();
    f.write(At::Sessions, FILE, b"one").unwrap();
    f.write(At::Sessions, FILE, b"three").unwrap();
    assert_eq!(f.read(At::Sessions, FILE, 5).unwrap(), b"three");
    assert_eq!(f.read(At::Root, "team.toml", 9).unwrap(), b"list");
    assert!(f.read(At::Sessions, FILE, 4).is_err());
    let l = f.list().unwrap();
    assert_eq!((l.lists.len(), l.sessions.len(), l.cut), (1, 1, false));
    assert_eq!((l.sessions[0].name.as_str(), l.sessions[0].size), (FILE, 5));
    assert!(!f.is_free().unwrap());
    // Nothing half-written stays.
    assert_eq!(fs::read_dir(t.path().join(SESSIONS)).unwrap().count(), 1);
}

#[test]
fn only_our_names_are_written() {
    let t = tempfile::tempdir().unwrap();
    let f = Folder::open(t.path()).unwrap();
    for name in [
        "",
        "db.toml",
        "../team.toml",
        "00112233445566aa",
        "00112233445566AA.toml",
        "00112233445566aa.toml ",
        "..",
        "con.toml",
        ".git",
        "team.toml",
    ] {
        assert!(f.write(At::Sessions, name, b"x").is_err(), "{name}");
    }
    for name in [FILE, "team (2).toml", ".gitattributes", "Team.toml"] {
        assert!(f.write(At::Root, name, b"x").is_err(), "{name}");
    }
    assert!(fs::read_dir(t.path()).unwrap().next().is_none());
}

/// Conflicted copies are read, whatever they are called; everything else isn't even listed.
#[test]
fn foreign_names_are_read_and_the_rest_is_left_alone() {
    let t = tempfile::tempdir().unwrap();
    let s = t.path().join(SESSIONS);
    fs::create_dir_all(s.join("deep.toml")).unwrap();
    fs::create_dir(t.path().join(".git")).unwrap();
    for (dir, name) in [
        (t.path(), "team.toml"),
        (t.path(), "team (Anna's conflicted copy).toml"),
        (t.path(), "readme.toml"),
        (t.path(), "README.md"),
        (&s, "db-prod--00112233445566aa.toml"),
        (&s, "Маршрутизатор.TOML"),
        (&s, ".hidden.toml"),
        (&s, "x.txt"),
    ] {
        fs::write(dir.join(name), "x").unwrap();
    }
    let f = Folder::open(t.path()).unwrap();
    let l = f.list().unwrap();
    let names =
        |o: &[myxterm_team::folder::Object]| o.iter().map(|o| o.name.clone()).collect::<Vec<_>>();
    assert_eq!(
        names(&l.lists),
        ["team.toml", "team (Anna's conflicted copy).toml"]
    );
    assert_eq!(
        names(&l.sessions),
        ["db-prod--00112233445566aa.toml", "Маршрутизатор.TOML"]
    );
    for n in names(&l.sessions) {
        assert_eq!(f.read(At::Sessions, &n, 9).unwrap(), b"x");
    }
    assert!(f.read(At::Sessions, "x.txt", 9).is_err());
    assert!(f.read(At::Root, "readme.toml", 9).is_err());
    assert!(f.read(At::Sessions, "deep.toml", 9).is_err());
}

/// Makes `link` lead to the folder `to`. On Windows a junction, which needs no privilege.
fn lead(link: &Path, to: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(to, link).unwrap();
    #[cfg(windows)]
    {
        let done = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .arg(link)
            .arg(to)
            .output()
            .unwrap();
        assert!(done.status.success(), "no junction");
    }
}

#[test]
fn a_link_in_place_of_the_sessions_leads_nowhere() {
    let t = tempfile::tempdir().unwrap();
    let (team, out) = (t.path().join("team"), t.path().join("out"));
    fs::create_dir(&team).unwrap();
    fs::create_dir(&out).unwrap();
    fs::write(out.join(FILE), "secret").unwrap();
    lead(&team.join(SESSIONS), &out);
    let f = Folder::open(&team).unwrap();
    assert!(f.list().is_err());
    assert!(f.read(At::Sessions, FILE, 99).is_err());
    assert!(f.write(At::Sessions, FILE, b"mine").is_err());
    assert_eq!(fs::read(out.join(FILE)).unwrap(), b"secret");
    assert_eq!(fs::read_dir(&out).unwrap().count(), 1);
}

/// Swapped while MyXterm has the folder open.
#[test]
fn a_folder_swapped_for_a_link_leads_nowhere() {
    let t = tempfile::tempdir().unwrap();
    let (team, out) = (t.path().join("team"), t.path().join("out"));
    fs::create_dir(&team).unwrap();
    fs::create_dir(&out).unwrap();
    let f = Folder::open(&team).unwrap();
    f.write(At::Sessions, FILE, b"one").unwrap();
    fs::remove_dir_all(team.join(SESSIONS)).unwrap();
    lead(&team.join(SESSIONS), &out);
    assert!(f.write(At::Sessions, FILE, b"two").is_err());
    assert!(fs::read_dir(&out).unwrap().next().is_none());
}

#[cfg(unix)]
#[test]
fn linked_files_and_pipes_are_not_read() {
    let t = tempfile::tempdir().unwrap();
    let out = t.path().join("out");
    fs::write(&out, "secret").unwrap();
    let team = t.path().join("team");
    fs::create_dir_all(team.join(SESSIONS)).unwrap();
    let link = |to: &Path, at: &Path| std::os::unix::fs::symlink(to, at).unwrap();
    link(&out, &team.join("team.toml"));
    link(&out, &team.join(SESSIONS).join(FILE));
    let pipe = team.join(SESSIONS).join("pipe.toml");
    let made = std::process::Command::new("mkfifo")
        .arg(&pipe)
        .status()
        .unwrap();
    assert!(made.success());
    let f = Folder::open(&team).unwrap();
    let l = f.list().unwrap();
    assert_eq!((l.lists.len(), l.sessions.len()), (0, 0));
    assert!(f.read(At::Root, "team.toml", 99).is_err());
    assert!(f.read(At::Sessions, FILE, 99).is_err());
    // Doesn't wait for a writer.
    assert!(f.read(At::Sessions, "pipe.toml", 99).is_err());
    // Writing replaces the link and never what it leads to.
    f.write(At::Sessions, FILE, b"mine").unwrap();
    f.write(At::Root, "team.toml", b"mine").unwrap();
    assert_eq!(fs::read(&out).unwrap(), b"secret");
    assert_eq!(f.read(At::Sessions, FILE, 99).unwrap(), b"mine");
}

#[test]
fn a_flood_of_files_is_cut() {
    let t = tempfile::tempdir().unwrap();
    let s = t.path().join(SESSIONS);
    fs::create_dir(&s).unwrap();
    for n in 0..MAX_NAMES + 10 {
        fs::write(s.join(format!("{n}.toml")), "").unwrap();
    }
    let l = Folder::open(t.path()).unwrap().list().unwrap();
    assert_eq!((l.sessions.len(), l.cut), (MAX_NAMES, true));
}

#[test]
fn some_folders_are_not_for_a_team() {
    let t = tempfile::tempdir().unwrap();
    let own = t.path().join("own");
    fs::create_dir_all(own.join("in")).unwrap();
    let ok = t.path().join("team");
    fs::create_dir(&ok).unwrap();
    let ask = |p: &Path| choose(p, std::slice::from_ref(&own));
    assert_eq!(ask(&ok), Ok(fs::canonicalize(&ok).unwrap()));
    for p in [&own, &own.join("in"), t.path()] {
        assert_eq!(ask(p), Err(BadFolder::Own));
    }
    assert_eq!(ask(&t.path().join("none")), Err(BadFolder::Missing));
    #[cfg(unix)]
    assert_eq!(choose(Path::new("/"), &[]), Err(BadFolder::Root));
}
