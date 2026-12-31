//! The vault file on a real disk, with a cheap key derivation (test hook of the format crate). Another process is this test
//! binary again ([`child`]).

use super::*;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

const PW: &str = "fixture-Correct horse 7";
const PW2: &str = "fixture-Battery staple 9";

fn kdf() -> vf::KdfParams {
    vf::KdfParams::insecure_for_tests(8, 1, 1)
}

struct Place {
    dir: tempfile::TempDir,
}

impl Place {
    fn new() -> Place {
        Place {
            dir: tempfile::tempdir().expect("tempdir"),
        }
    }
    fn path(&self) -> PathBuf {
        self.dir.path().join("vault").join(FILE_NAME)
    }
    fn file(&self) -> VaultFile {
        VaultFile::new(self.path(), self.dir.path().join("state/vault-seen"), None)
    }
    /// A vault that is open, with nothing in it.
    fn made(&self) -> VaultFile {
        let v = self.file();
        v.create(PW, kdf()).expect("create");
        v
    }
    /// A second MyXterm at the same file.
    fn second(&self) -> VaultFile {
        let v = self.file();
        v.unlock(PW, false).expect("unlock");
        v
    }
    fn bytes(&self) -> Vec<u8> {
        std::fs::read(self.path()).expect("vault file")
    }
    fn backup(&self) -> PathBuf {
        store::backup_path(&self.path())
    }
}

fn s(text: &str) -> Secret {
    Secret::from_slice(text.as_bytes())
}

fn text(v: &VaultFile, id: &str) -> Option<String> {
    v.get(id)
        .expect("get")
        .map(|s| String::from_utf8(s.expose().to_vec()).expect("utf-8"))
}

fn problem<T: std::fmt::Debug>(r: Result<T>) -> Problem {
    match r {
        Err(Error::VaultFile(p)) => p,
        other => panic!("expected a vault problem, got {other:?}"),
    }
}

fn all_files(dir: &Path, out: &mut Vec<(PathBuf, Vec<u8>)>) {
    for e in std::fs::read_dir(dir).expect("read_dir").flatten() {
        if e.path().is_dir() {
            all_files(&e.path(), out);
        } else {
            out.push((e.path(), std::fs::read(e.path()).expect("read")));
        }
    }
}

#[test]
fn keeps_changes_and_deletes_secrets_across_runs() {
    let p = Place::new();
    let v = p.made();
    assert_eq!(v.state(), LockState::Open);
    v.set("b", &s("two")).unwrap();
    v.set("a", &s("one")).unwrap();
    v.set("c", &s("three")).unwrap();
    v.set("b", &s("2")).unwrap();
    assert!(v.delete("c").unwrap());
    assert!(!v.delete("c").unwrap());
    assert!(!v.delete("never").unwrap());

    let again = p.file();
    let u = again.unlock(PW, false).unwrap();
    assert_eq!((u.secrets, u.older), (2, None));
    // The cheap derivation of these tests counts as weak.
    assert!(u.weak);
    assert_eq!(text(&again, "a").as_deref(), Some("one"));
    assert_eq!(text(&again, "b").as_deref(), Some("2"));
    assert_eq!(text(&again, "c"), None);
    assert_eq!(again.ids().unwrap(), ["a", "b"]);
}

#[test]
fn an_unchanged_secret_writes_nothing() {
    let p = Place::new();
    let v = p.made();
    v.set("a", &s("one")).unwrap();
    let before = p.bytes();
    v.set("a", &s("one")).unwrap();
    v.delete("b").unwrap();
    assert_eq!(p.bytes(), before);
}

#[test]
fn nothing_without_the_password_and_never_an_empty_vault_instead_of_a_missing_one() {
    let p = Place::new();
    let v = p.file();
    assert_eq!(v.look().unwrap(), Look::None);
    assert_eq!(problem(v.get("a")), Problem::Locked);
    assert_eq!(problem(v.set("a", &s("x"))), Problem::Locked);
    assert_eq!(problem(v.unlock(PW, false)), Problem::Missing);
    // Nobody asked for a vault: no file came to be.
    assert!(!p.path().exists() && !p.path().parent().unwrap().exists());

    let v = p.made();
    v.set("a", &s("one")).unwrap();
    std::fs::remove_file(p.path()).unwrap();
    assert_eq!(v.look().unwrap(), Look::OnlyBackup);
    assert_eq!(problem(v.get("a")), Problem::OnlyBackup);
    assert_eq!(problem(v.set("b", &s("x"))), Problem::OnlyBackup);
    assert_eq!(problem(v.create(PW, kdf())), Problem::OnlyBackup);
    assert!(!p.path().exists());
    std::fs::remove_file(p.backup()).unwrap();
    assert_eq!(problem(v.get("a")), Problem::Missing);
}

#[test]
fn a_vault_is_never_made_over_a_file() {
    let p = Place::new();
    p.made().set("a", &s("one")).unwrap();
    let before = p.bytes();
    assert_eq!(problem(p.file().create(PW2, kdf())), Problem::Exists);
    std::fs::write(p.path(), b"something else").unwrap();
    assert_eq!(problem(p.file().create(PW2, kdf())), Problem::Exists);
    assert_eq!(p.bytes(), b"something else");
    std::fs::write(p.path(), &before).unwrap();
    assert_eq!(text(&p.second(), "a").as_deref(), Some("one"));
}

#[test]
fn each_fault_has_its_own_name() {
    let p = Place::new();
    let v = p.made();
    v.set("a", &s("one")).unwrap();
    let good = p.bytes();
    let v = p.file();
    assert_eq!(
        problem(v.unlock("not the password", false)),
        Problem::WrongPassword
    );
    assert_eq!(v.state(), LockState::Locked);

    let mut bad = good.clone();
    let last = bad.len() - 1;
    bad[last] ^= 1;
    std::fs::write(p.path(), &bad).unwrap();
    assert_eq!(problem(v.unlock(PW, false)), Problem::Damaged);
    std::fs::write(p.path(), &good[..good.len() / 2]).unwrap();
    assert_eq!(problem(v.unlock(PW, false)), Problem::Damaged);
    assert_eq!(v.look().unwrap(), Look::Bad(Problem::Damaged));
    std::fs::write(p.path(), vec![b'x'; 8192]).unwrap();
    assert_eq!(problem(v.unlock(PW, false)), Problem::NotAVault);

    // Another vault at the place of this one.
    let other = Place::new();
    other.made();
    std::fs::write(p.path(), other.bytes()).unwrap();
    let mine = VaultFile::new(p.path(), p.dir.path().join("seen"), Some([7; 16]));
    assert_eq!(problem(mine.unlock(PW, false)), Problem::OtherVault);
}

#[test]
fn a_file_that_asks_for_much_is_opened_only_after_a_yes() {
    let p = Place::new();
    let v = p.file();
    let much = vf::KdfParams::insecure_for_tests(8, vf::CALIBRATION_MAX_T + 1, 1);
    v.create(PW, much).unwrap();
    assert!(matches!(v.look().unwrap(), Look::Vault { heavy: true, .. }));
    let v = p.file();
    assert_eq!(
        problem(v.unlock(PW, false)),
        Problem::KdfHeavy { mib: 0, passes: 11 }
    );
    v.unlock(PW, true).unwrap();
}

#[test]
fn locking_takes_the_key_and_stops_an_unlock_that_is_running() {
    let p = Place::new();
    let v = p.made();
    v.set("a", &s("one")).unwrap();
    let held = Arc::downgrade(&v.current().unwrap());
    v.lock();
    // The key's box is gone, not only out of reach.
    assert!(held.upgrade().is_none());
    assert_eq!(v.state(), LockState::Locked);
    assert_eq!(problem(v.get("a")), Problem::Locked);
    assert_eq!(problem(v.delete("a")), Problem::Locked);
    assert_eq!(problem(v.ids()), Problem::Locked);

    // A lock while the derivation runs (made slow by its passes) wins over the unlock.
    let slow = Place::new();
    slow.file()
        .create(PW, vf::KdfParams::insecure_for_tests(32 * 1024, 10, 1))
        .unwrap();
    let v = Arc::new(slow.file());
    let unlocking = std::thread::spawn({
        let v = v.clone();
        move || v.unlock(PW, true)
    });
    while !unlocking.is_finished() {
        v.lock();
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(problem(unlocking.join().unwrap()), Problem::Locked);
    assert_eq!(v.state(), LockState::Locked);
}

#[test]
fn a_secret_read_while_the_vault_was_locked_is_not_handed_out() {
    let p = Place::new();
    let v = p.made();
    v.set("a", &s("one")).unwrap();
    let r = v.with_table(|t| {
        v.lock();
        Ok(t.len())
    });
    assert_eq!(problem(r), Problem::Locked);
}

#[test]
fn two_at_the_same_file_lose_nothing() {
    let p = Place::new();
    let a = p.made();
    let b = p.second();
    a.set("a", &s("1")).unwrap();
    b.set("b", &s("2")).unwrap();
    a.set("c", &s("3")).unwrap();
    assert!(b.delete("a").unwrap());
    assert_eq!(a.ids().unwrap(), ["b", "c"]);
    assert_eq!(b.ids().unwrap(), ["b", "c"]);
}

#[test]
fn a_password_changed_elsewhere_needs_a_new_unlock_and_loses_nothing() {
    let p = Place::new();
    let a = p.made();
    a.set("a", &s("1")).unwrap();
    let b = p.second();
    assert_eq!(
        problem(b.change_password("wrong password", PW2, kdf())),
        Problem::WrongPassword
    );
    b.change_password(PW, PW2, kdf()).unwrap();
    assert_eq!(text(&b, "a").as_deref(), Some("1"));
    assert_eq!(problem(a.get("a")), Problem::Rekeyed);
    let before = p.bytes();
    assert_eq!(problem(a.set("z", &s("9"))), Problem::Rekeyed);
    assert_eq!(p.bytes(), before);
    assert_eq!(problem(a.unlock(PW, false)), Problem::WrongPassword);
    a.unlock(PW2, false).unwrap();
    a.set("z", &s("9")).unwrap();
    assert_eq!(b.ids().unwrap(), ["a", "z"]);
    // The same password again renews a weak derivation.
    b.change_password(PW2, PW2, vf::KdfParams::insecure_for_tests(16, 2, 1))
        .unwrap();
    assert_eq!(b.ids().unwrap(), ["a", "z"]);
}

#[test]
fn the_backup_keeps_neither_a_deleted_secret_nor_the_old_password() {
    let p = Place::new();
    let v = p.made();
    v.set("a", &s("1")).unwrap();
    v.set("b", &s("2")).unwrap();
    // A normal write keeps the version before it.
    let read = |pw: &str| {
        let bytes = std::fs::read(p.backup()).unwrap();
        vf::open(&bytes, pw).map(|(_, t)| {
            table::entries(&t)
                .unwrap()
                .iter()
                .map(|(i, _)| (*i).to_string())
                .collect::<Vec<_>>()
        })
    };
    assert_eq!(read(PW).unwrap(), ["a"]);
    v.delete("a").unwrap();
    assert_eq!(read(PW).unwrap(), ["b"]);
    let old = std::fs::read(p.backup()).unwrap();
    v.change_password(PW, PW2, kdf()).unwrap();
    assert_eq!(read(PW), Err(vf::Error::WrongPassword));
    assert_eq!(read(PW2).unwrap(), ["b"]);
    // Interrupted between the password change and the backup: the next unlock makes up for it.
    std::fs::write(p.backup(), &old).unwrap();
    p.file().unlock(PW2, false).unwrap();
    assert_eq!(read(PW2).unwrap(), ["b"]);
}

#[test]
fn an_older_file_waits_for_a_yes() {
    let p = Place::new();
    let v = p.made();
    v.set("a", &s("old")).unwrap();
    let old = p.bytes();
    v.set("a", &s("new")).unwrap();
    v.set("b", &s("2")).unwrap();
    std::fs::write(p.path(), &old).unwrap();
    // While it is open.
    let is = Problem::Older { seen: 4, file: 2 };
    assert_eq!(problem(v.get("a")), is);
    assert_eq!(problem(v.set("c", &s("3"))), is);
    assert_eq!(problem(v.change_password(PW, PW2, kdf())), is);
    assert_eq!(p.bytes(), old);
    assert_eq!(v.state(), LockState::Older { seen: 4, file: 2 });
    // And in the next run.
    let v = p.file();
    assert_eq!(v.unlock(PW, false).unwrap().older, Some((4, 2)));
    assert_eq!(v.state(), LockState::Older { seen: 4, file: 2 });
    assert_eq!(problem(v.get("a")), is);
    v.accept_older().unwrap();
    assert_eq!(v.state(), LockState::Open);
    assert_eq!(text(&v, "a").as_deref(), Some("old"));
    v.set("c", &s("3")).unwrap();
    assert_eq!(p.file().unlock(PW, false).unwrap().older, None);
}

#[test]
fn a_damaged_file_is_replaced_by_its_backup_and_kept_aside() {
    let p = Place::new();
    let v = p.made();
    v.set("a", &s("1")).unwrap();
    v.set("b", &s("2")).unwrap();
    std::fs::write(p.path(), b"MYXVAULT torn").unwrap();
    let v = p.file();
    assert_eq!(problem(v.unlock(PW, false)), Problem::Damaged);
    assert_eq!(
        problem(v.restore_backup("not the password")),
        Problem::WrongPassword
    );
    assert_eq!(p.bytes(), b"MYXVAULT torn");
    let u = v.restore_backup(PW).unwrap();
    assert_eq!((u.secrets, u.older), (1, None));
    assert_eq!(text(&v, "a").as_deref(), Some("1"));
    let mut aside = p.path().into_os_string();
    aside.push(".damaged");
    assert_eq!(std::fs::read(aside).unwrap(), b"MYXVAULT torn");
    v.set("c", &s("3")).unwrap();
}

/// REG-022: no byte of a secret, an id or the master password on disk, in any encoding a careless writer would use.
#[test]
fn no_secret_id_or_password_is_readable_in_any_file() {
    let p = Place::new();
    let v = p.made();
    let (id, one, two) = ("fixture-id-41", "fixture-S3cr3t-one", "fixture-S3cr3t-two");
    v.set(id, &s(one)).unwrap();
    v.set(id, &s(two)).unwrap();
    v.set("other", &s(one)).unwrap();
    v.delete("other").unwrap();
    v.change_password(PW, PW2, kdf()).unwrap();
    v.set("other", &s(one)).unwrap();
    let mut files = Vec::new();
    all_files(p.dir.path(), &mut files);
    // Vault, backup, their locks, last seen and its lock: the scan is not empty.
    assert!(
        files.len() >= 4,
        "{:?}",
        files.iter().map(|f| &f.0).collect::<Vec<_>>()
    );
    for (path, bytes) in &files {
        for word in [id, one, two, PW, PW2] {
            let utf16: Vec<u8> = word.encode_utf16().flat_map(u16::to_le_bytes).collect();
            for needle in [
                word.as_bytes().to_vec(),
                utf16,
                data_encoding::BASE64.encode(word.as_bytes()).into_bytes(),
                data_encoding::HEXLOWER.encode(word.as_bytes()).into_bytes(),
            ] {
                assert!(
                    !bytes.windows(needle.len()).any(|w| w == needle),
                    "{word} in {}",
                    path.display()
                );
            }
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(path).unwrap().permissions().mode();
            assert_eq!(mode & 0o077, 0, "{} is {mode:o}", path.display());
        }
    }
}

#[test]
fn the_table_refuses_every_wrong_shape_as_a_whole() {
    let build = |entries: &[(&str, &[u8])]| {
        let mut now = Zeroizing::new(Vec::new());
        for (id, secret) in entries {
            let t = table::entries(&now).unwrap();
            let next = table::with(&t, &[(id, Some(secret))]).unwrap().unwrap();
            now = next;
        }
        now
    };
    let good = build(&[("b", b"2"), ("a", b"1"), ("c", b"\0\xff")]);
    assert_eq!(
        table::entries(&good).unwrap(),
        [("a", &b"1"[..]), ("b", b"2"), ("c", b"\0\xff")]
    );
    for cut in 1..good.len() {
        assert_eq!(
            problem(table::entries(&good[..cut])),
            Problem::Damaged,
            "{cut}"
        );
    }
    let mut long = good.to_vec();
    long.push(0);
    assert_eq!(problem(table::entries(&long)), Problem::Damaged);
    let mut newer = good.to_vec();
    newer[0] = 2;
    assert_eq!(problem(table::entries(&newer)), Problem::Newer);
    let mut twice = good.to_vec();
    twice[7] = b'b';
    assert_eq!(problem(table::entries(&twice)), Problem::Damaged);
    let mut count = good.to_vec();
    count[2..6].copy_from_slice(&u32::MAX.to_le_bytes());
    assert_eq!(problem(table::entries(&count)), Problem::Damaged);
}

#[test]
fn new_master_passwords() {
    use PasswordProblem::*;
    for (password, why) in [
        ("", TooShort),
        ("elevenchars", TooShort),
        ("пароль", TooShort),
        ("aaaaaaaaaaaaaaaa", TooSimple),
        ("abababababababab", TooSimple),
        ("123456789012", TooSimple),
        ("password1234", TooSimple),
        ("Password12345!", TooSimple),
        ("qwertyuiopas", TooSimple),
        ("1qaz2wsx3edc", TooSimple),
        ("PasswordPassword", TooSimple),
        ("MyXterm123456", TooSimple),
        ("210987654321", TooSimple),
    ] {
        assert_eq!(check_new_password(password), Err(why), "{password}");
    }
    assert_eq!(check_new_password(&"xy z4".repeat(1000)), Err(TooLong));
    for password in [
        PW,
        PW2,
        "tram lamp seven kettle",
        "Kr7!vQ2p#Lm9",
        "молоко утром в шесть",
    ] {
        assert_eq!(check_new_password(password), Ok(()), "{password}");
    }
    let p = Place::new();
    assert_eq!(
        problem(p.file().create("password1234", kdf())),
        Problem::Password(TooSimple)
    );
    assert!(!p.path().exists());
    let v = p.made();
    assert_eq!(
        problem(v.change_password(PW, "short", kdf())),
        Problem::Password(TooShort)
    );
}

#[test]
fn a_real_key_derivation_is_never_below_the_floor() {
    let k = new_kdf(1 << 30);
    assert!(!k.below_floor() && heavy(&k).is_none(), "{k:?}");
}

/// Moving 10,000 logins is one write each way, not 10,000, and the backup keeps none that were taken out.
#[test]
fn many_secrets_move_in_and_out_with_one_write() {
    let p = Place::new();
    let v = p.made();
    let old = crate::MemoryStore::new();
    let ids: Vec<String> = (0..10_000).map(|n| format!("c-{n:05}")).collect();
    let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
    for id in &ids {
        old.set(id, &s(id)).unwrap();
    }
    let generation = || vf::peek(&p.bytes()).unwrap().generation;
    let before = generation();
    let start = std::time::Instant::now();
    assert_eq!(crate::moving::copy(&old, &v, &ids).unwrap().written, 10_000);
    assert!(crate::moving::clear(&old, &v, &ids).unwrap().is_empty());
    println!("10,000 in: {:?}", start.elapsed());
    assert_eq!(generation(), before + 1);
    assert!(old.is_empty());
    assert_eq!(text(&v, "c-09999").unwrap(), "c-09999");

    let start = std::time::Instant::now();
    crate::moving::copy(&v, &old, &ids).unwrap();
    crate::moving::clear(&v, &old, &ids).unwrap();
    println!("10,000 out: {:?}", start.elapsed());
    assert_eq!(generation(), before + 2);
    assert_eq!(old.len(), 10_000);
    assert!(v.ids().unwrap().is_empty());
    let backup = std::fs::read(v.backup_path()).unwrap();
    assert_eq!(vf::peek(&backup).unwrap().generation, before + 2);
}

/// Locked: neither side of a move goes on, and nothing is deleted.
#[test]
fn a_locked_vault_stops_a_move() {
    let p = Place::new();
    let v = p.made();
    let old = crate::MemoryStore::new();
    old.set("c-1", &s("one")).unwrap();
    v.lock();
    assert_eq!(problem(crate::moving::copy(&old, &v, &["c-1"])), Problem::Locked);
    assert_eq!(problem(crate::moving::clear(&old, &v, &["c-1"])), Problem::Locked);
    assert_eq!(old.len(), 1);
}

// ---- another process ----

const TASK: &str = "MYXTERM_VAULT_TEST_TASK";
const DIR: &str = "MYXTERM_VAULT_TEST_DIR";

/// Not a test of its own: what the other process does. Without the variable it ends at once.
#[test]
fn child() {
    let (Ok(task), Some(dir)) = (std::env::var(TASK), std::env::var_os(DIR)) else {
        return;
    };
    let dir = PathBuf::from(dir);
    let v = VaultFile::new(dir.join("vault").join(FILE_NAME), dir.join(&task), None);
    v.unlock(PW, false).expect("unlock");
    match task.as_str() {
        // The same number everywhere, one secret after another, until it is killed.
        "forever" => {
            let done: u32 = text(&v, "second").unwrap().parse().unwrap();
            for n in done + 1.. {
                v.set("first", &s(&n.to_string())).expect("set");
                v.set("second", &s(&n.to_string())).expect("set");
                std::fs::write(dir.join("running"), b"").expect("mark");
            }
        }
        name => {
            for n in 0..25 {
                v.set(&format!("{name}-{n}"), &s(name)).expect("set");
            }
        }
    }
}

fn spawn(task: &str, dir: &Path) -> Child {
    Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "file_store::tests::child", "--nocapture"])
        .env(TASK, task)
        .env(DIR, dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("another process")
}

/// REG-013: killed at any moment, the vault is the old or the new version, never torn, never empty.
#[test]
fn killed_while_writing_the_vault_still_opens() {
    let p = Place::new();
    let v = p.made();
    v.set("first", &s("0")).unwrap();
    v.set("second", &s("0")).unwrap();
    drop(v);
    let mut last = 0u64;
    for round in 0..12u64 {
        let _ = std::fs::remove_file(p.dir.path().join("running"));
        let mut c = spawn("forever", p.dir.path());
        let start = std::time::Instant::now();
        while !p.dir.path().join("running").exists() {
            assert!(
                start.elapsed() < Duration::from_secs(60),
                "the child never wrote"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
        std::thread::sleep(Duration::from_micros(round * 3700));
        c.kill().expect("kill");
        c.wait().expect("wait");
        let v = p.file();
        let u = v.unlock(PW, false).expect("opens after a kill");
        assert_eq!(u.secrets, 2);
        let n = |id| text(&v, id).unwrap().parse::<u32>().unwrap();
        let (first, second) = (n("first"), n("second"));
        assert!(first == second || first == second + 1, "{first} {second}");
        let generation = vf::peek(&p.bytes()).unwrap().generation;
        assert!(generation > last, "{generation} after {last}");
        last = generation;
    }
    // Nothing of a killed writer stays once somebody writes again.
    p.second().set("third", &s("3")).unwrap();
    let mut files = Vec::new();
    all_files(&p.dir.path().join("vault"), &mut files);
    let left: Vec<_> = files
        .iter()
        .filter(|(f, _)| f.to_string_lossy().contains(".tmp-"))
        .collect();
    assert!(
        left.is_empty(),
        "{:?}",
        left.iter().map(|f| &f.0).collect::<Vec<_>>()
    );
}

#[test]
fn two_processes_writing_at_once_lose_nothing() {
    let p = Place::new();
    p.made();
    let children = ["left", "right"].map(|t| spawn(t, p.dir.path()));
    for mut c in children {
        assert!(c.wait().expect("wait").success());
    }
    assert_eq!(p.second().ids().unwrap().len(), 50);
}
