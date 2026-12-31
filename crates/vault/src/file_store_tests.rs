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
    // The same question before a password change and before a backup is opened.
    let is = Problem::KdfHeavy { mib: 0, passes: 11 };
    assert_eq!(problem(v.change_password(PW, PW2, kdf(), false)), is);
    v.set("a", &s("one")).unwrap();
    std::fs::write(p.path(), b"torn").unwrap();
    assert_eq!(problem(v.restore_backup(PW, false, false)), is);
    assert_eq!(p.bytes(), b"torn");
    v.restore_backup(PW, true, false).unwrap();
    v.change_password(PW, PW2, kdf(), true).unwrap();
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
    std::thread::scope(|threads| {
        let r = v.with_table(|t| {
            threads.spawn(|| v.lock());
            while v.state() != LockState::Locked {
                std::thread::sleep(Duration::from_millis(1));
            }
            Ok(t.len())
        });
        assert_eq!(problem(r), Problem::Locked);
    });
}

/// A disk that doesn't answer keeps nobody's key: the write waits for another MyXterm's lock while this one is locked.
#[test]
fn locking_wipes_the_key_while_a_write_waits() {
    let p = Place::new();
    let v = p.made();
    v.set("a", &s("one")).unwrap();
    let before = p.bytes();
    let held = std::fs::File::options()
        .read(true)
        .write(true)
        .open(p.path().with_file_name(format!(".{FILE_NAME}.lock")))
        .unwrap();
    held.lock().unwrap();
    let open = v.current().unwrap();
    std::thread::scope(|threads| {
        let write = threads.spawn(|| v.set("a", &s("two")));
        std::thread::sleep(Duration::from_millis(150));
        v.lock();
        assert!(guard(&open).vault.is_none());
        assert!(!write.is_finished());
        held.unlock().unwrap();
        assert_eq!(problem(write.join().unwrap()), Problem::Locked);
    });
    assert_eq!(p.bytes(), before);
}

/// A lock during the key derivation of a new vault or a new password: the file is written, the vault stays locked.
#[test]
fn locking_wins_over_a_new_vault_and_a_new_password() {
    let slow = || vf::KdfParams::insecure_for_tests(32 * 1024, 10, 1);
    let p = Place::new();
    let v = p.file();
    let locked_while = |f: &(dyn Fn() + Sync)| {
        std::thread::scope(|threads| {
            let work = threads.spawn(f);
            while !work.is_finished() {
                v.lock();
                std::thread::sleep(Duration::from_millis(1));
            }
            work.join().unwrap();
        });
        assert_eq!(v.state(), LockState::Locked);
    };
    locked_while(&|| {
        v.create(PW, slow()).unwrap();
    });
    locked_while(&|| v.change_password(PW, PW2, slow(), true).unwrap());
    // Without a lock meanwhile it is open, also when it was locked before.
    v.change_password(PW2, PW, kdf(), true).unwrap();
    assert_eq!(v.state(), LockState::Open);
}

/// Reads and saves of this MyXterm go on while its password is changed: none is told that it was changed elsewhere.
#[test]
fn a_password_change_disturbs_nobody_in_this_process() {
    let p = Place::new();
    let v = p.made();
    v.set("a", &s("one")).unwrap();
    let done = std::sync::atomic::AtomicBool::new(false);
    std::thread::scope(|threads| {
        let work = threads.spawn(|| {
            let mut n = 0;
            while !done.load(std::sync::atomic::Ordering::Relaxed) {
                n += 1;
                v.set("n", &s(&n.to_string())).expect("set");
                assert_eq!(text(&v, "n"), Some(n.to_string()));
                for _ in 0..20 {
                    assert_eq!(text(&v, "a").as_deref(), Some("one"));
                }
            }
        });
        let (mut now, mut next, mut changed) = (PW, PW2, 0);
        for _ in 0..40 {
            match v.change_password(now, next, kdf(), false) {
                Ok(()) => {
                    std::mem::swap(&mut now, &mut next);
                    changed += 1;
                }
                r => assert_eq!(problem(r), Problem::Busy),
            }
        }
        done.store(true, std::sync::atomic::Ordering::Relaxed);
        work.join().expect("nothing failed");
        assert!(changed > 0);
    });
}

/// A write that failed after it was encrypted leaves everything usable, and the next one has the next number.
#[test]
fn a_failed_write_changes_nothing_and_the_next_one_works() {
    let p = Place::new();
    let v = p.made();
    v.set("a", &s("one")).unwrap();
    let before = p.bytes();
    let generation = |b: &[u8]| vf::peek(b).unwrap().generation;
    // A folder at the backup's name can't be replaced.
    std::fs::remove_file(p.backup()).ok();
    std::fs::create_dir(p.backup()).unwrap();
    std::fs::write(p.backup().join("x"), b"").unwrap();
    assert!(matches!(
        v.set_many(&[("a", &s("two")), ("b", &s("2"))]),
        Err(Error::Io(..))
    ));
    assert_eq!(p.bytes(), before);
    assert_eq!(text(&v, "a").as_deref(), Some("one"));
    // A delete is made, and says that the old backup is still there.
    v.set("a", &s("one")).unwrap();
    assert_eq!(problem(v.delete("a")), Problem::BackupStale);
    assert_eq!(v.ids().unwrap().len(), 0);
    assert_eq!(generation(&p.bytes()), generation(&before) + 1);
    assert_eq!(
        problem(v.change_password(PW, PW2, kdf(), false)),
        Problem::BackupStale
    );
    std::fs::remove_dir_all(p.backup()).unwrap();
    v.set("b", &s("2")).unwrap();
    p.file().unlock(PW2, false).unwrap();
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
        problem(b.change_password("wrong password", PW2, kdf(), false)),
        Problem::WrongPassword
    );
    b.change_password(PW, PW2, kdf(), false).unwrap();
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
    b.change_password(PW2, PW2, vf::KdfParams::insecure_for_tests(16, 2, 1), false)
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
    v.change_password(PW, PW2, kdf(), false).unwrap();
    assert_eq!(read(PW), Err(vf::Error::WrongPassword));
    assert_eq!(read(PW2).unwrap(), ["b"]);
    // Interrupted between the password change and the backup: the next unlock makes up for it.
    std::fs::write(p.backup(), &old).unwrap();
    p.file().unlock(PW2, false).unwrap();
    assert_eq!(read(PW2).unwrap(), ["b"]);
    // The same between a delete and the backup.
    let old = p.bytes();
    v.delete("b").unwrap();
    std::fs::write(p.backup(), &old).unwrap();
    p.file().unlock(PW2, false).unwrap();
    assert!(read(PW2).unwrap().is_empty());
    // Somebody wrote again meanwhile: their newer backup stays.
    v.set("c", &s("3")).unwrap();
    v.set("d", &s("4")).unwrap();
    let newer = std::fs::read(p.backup()).unwrap();
    v.renew_backup(&old).unwrap();
    assert_eq!(std::fs::read(p.backup()).unwrap(), newer);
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
    assert_eq!(problem(v.change_password(PW, PW2, kdf(), false)), is);
    assert_eq!(p.bytes(), old);
    assert_eq!(v.state(), LockState::Older { seen: 4, file: 2 });
    // And in the next run.
    let v = p.file();
    assert_eq!(v.unlock(PW, false).unwrap().older, Some((4, 2)));
    assert_eq!(v.state(), LockState::Older { seen: 4, file: 2 });
    assert_eq!(problem(v.get("a")), is);
    // Only the one that was asked about.
    assert_eq!(problem(v.accept_older(3)), is);
    v.accept_older(2).unwrap();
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
        problem(v.restore_backup("not the password", false, false)),
        Problem::WrongPassword
    );
    assert_eq!(p.bytes(), b"MYXVAULT torn");
    let u = v.restore_backup(PW, false, false).unwrap();
    assert_eq!((u.secrets, u.older), (1, None));
    assert_eq!(text(&v, "a").as_deref(), Some("1"));
    let mut aside = p.path().into_os_string();
    aside.push(".damaged");
    assert_eq!(std::fs::read(aside).unwrap(), b"MYXVAULT torn");
    v.set("c", &s("3")).unwrap();
}

/// Two places wrote on top of the same version (a share without locks, two computers offline): the same number, but not what
/// was seen here.
#[test]
fn another_version_with_the_same_number_waits_for_a_yes() {
    let p = Place::new();
    let v = p.made();
    v.set("a", &s("1")).unwrap();
    let base = p.bytes();
    let elsewhere = Place::new();
    std::fs::create_dir_all(elsewhere.path().parent().unwrap()).unwrap();
    std::fs::write(elsewhere.path(), &base).unwrap();
    elsewhere.second().set("b", &s("theirs")).unwrap();
    v.set("b", &s("ours")).unwrap();
    std::fs::write(p.path(), elsewhere.bytes()).unwrap();
    let is = Problem::Older { seen: 3, file: 3 };
    assert_eq!(problem(v.get("b")), is);
    // The question was about that one, not about a third that somebody put there since.
    let theirs = elsewhere.bytes();
    std::fs::write(elsewhere.path(), &base).unwrap();
    elsewhere.file().unlock(PW, false).unwrap();
    let third = VaultFile::new(elsewhere.path(), elsewhere.dir.path().join("seen"), None);
    third.unlock(PW, false).unwrap();
    third.set("b", &s("third")).unwrap();
    std::fs::write(p.path(), elsewhere.bytes()).unwrap();
    assert_eq!(problem(v.accept_older(3)), is);
    std::fs::write(p.path(), theirs).unwrap();
    assert_eq!(problem(v.set("c", &s("3"))), is);
    let v = p.file();
    assert_eq!(v.unlock(PW, false).unwrap().older, Some((3, 3)));
    v.accept_older(3).unwrap();
    assert_eq!(text(&v, "b").as_deref(), Some("theirs"));
    // Nothing to ask about: a yes changes nothing.
    v.accept_older(1).unwrap();
    v.set("c", &s("3")).unwrap();
    assert_eq!(v.state(), LockState::Open);
}

/// Another MyXterm saves while the key derivation of this one runs: the file is no old copy, so nobody is asked.
#[test]
fn a_save_elsewhere_during_the_key_derivation_is_no_older_file() {
    let slow = || vf::KdfParams::insecure_for_tests(32 * 1024, 10, 1);
    let p = Place::new();
    let other = p.file();
    other.create(PW, slow()).unwrap();
    let v = p.file();
    std::thread::scope(|threads| {
        let unlock = threads.spawn(|| v.unlock(PW, true).unwrap());
        std::thread::sleep(Duration::from_millis(30));
        assert!(!unlock.is_finished());
        other.set("a", &s("1")).unwrap();
        assert!(
            !unlock.is_finished(),
            "the derivation was too short for this test"
        );
        assert_eq!(unlock.join().unwrap().older, None);
    });
    assert_eq!(text(&v, "a").as_deref(), Some("1"));
    std::thread::scope(|threads| {
        let change = threads.spawn(|| v.change_password(PW, PW2, slow(), true));
        std::thread::sleep(Duration::from_millis(30));
        other.set("a", &s("2")).unwrap();
        change.join().unwrap().unwrap();
    });
    assert_eq!(text(&v, "a").as_deref(), Some("2"));
}

/// Bytes that were read just before this MyXterm wrote a newer version are read again, not taken for an old copy.
#[test]
fn a_read_that_a_write_overtook_is_no_older_file() {
    let p = Place::new();
    let v = p.made();
    v.set("a", &s("1")).unwrap();
    let read = p.bytes();
    v.set("a", &s("2")).unwrap();
    let open = v.current().unwrap();
    let mut o = guard(&open);
    assert!(o.take(&read, 2).unwrap().is_none());
    assert_eq!(o.older, None);
    // The reading began when the newer one was known: somebody put the old file there.
    assert_eq!(
        problem(o.take(&read, 3).map(|_| ())),
        Problem::Older { seen: 3, file: 2 }
    );
    assert!(o.take(&p.bytes(), 3).unwrap().is_some());
    assert_eq!(o.older, None);
}

#[test]
fn a_whole_vault_file_is_never_replaced_by_the_backup() {
    let p = Place::new();
    let v = p.made();
    v.set("a", &s("1")).unwrap();
    v.set("b", &s("2")).unwrap();
    let (old_backup, before) = (std::fs::read(p.backup()).unwrap(), p.bytes());
    assert_eq!(
        problem(v.restore_backup(PW, false, false)),
        Problem::NotDamaged
    );
    assert_eq!(p.bytes(), before);
    // Nor one whose password was changed since the backup, which looks like a wrong password to the person.
    p.second().change_password(PW, PW2, kdf(), false).unwrap();
    std::fs::write(p.backup(), &old_backup).unwrap();
    let before = p.bytes();
    for older_ok in [false, true] {
        let r = problem(p.file().restore_backup(PW, false, older_ok));
        let asks = Problem::Older { seen: 4, file: 2 };
        assert_eq!(r, if older_ok { Problem::NotDamaged } else { asks });
        assert_eq!(p.bytes(), before);
    }
    // Written by a newer MyXterm, or another vault.
    let other = Place::new();
    other.made();
    std::fs::write(p.path(), other.bytes()).unwrap();
    assert_eq!(
        problem(p.file().restore_backup(PW, false, true)),
        Problem::NotDamaged
    );
    let mine = VaultFile::new(p.path(), p.dir.path().join("seen"), Some([7; 16]));
    assert_eq!(
        problem(mine.restore_backup(PW, false, true)),
        Problem::OtherVault
    );
    assert_eq!(
        problem(mine.change_password(PW, PW2, kdf(), false)),
        Problem::OtherVault
    );
}

#[test]
fn restoring_twice_keeps_every_damaged_file_and_asks_about_an_old_backup() {
    let p = Place::new();
    let v = p.made();
    v.set("a", &s("1")).unwrap();
    let old = p.bytes();
    let aside = |suffix: &str| {
        let mut name = p.path().into_os_string();
        name.push(suffix);
        std::fs::read(name).ok()
    };
    for (n, suffix) in [".damaged", ".damaged-2", ".damaged-3"].iter().enumerate() {
        v.set("b", &s(&n.to_string())).unwrap();
        let torn = format!("MYXVAULT torn {n}").into_bytes();
        std::fs::write(p.path(), &torn).unwrap();
        v.restore_backup(PW, false, false).unwrap();
        assert_eq!(aside(suffix), Some(torn));
    }
    assert_eq!(aside(".damaged").unwrap(), b"MYXVAULT torn 0");
    // Only the backup is there: nothing to keep aside.
    v.set("c", &s("3")).unwrap();
    std::fs::remove_file(p.path()).unwrap();
    v.restore_backup(PW, false, false).unwrap();
    assert_eq!(aside(".damaged-4"), None);
    // Somebody put an old copy at the backup's place.
    for n in 0..5 {
        v.set("d", &s(&n.to_string())).unwrap();
    }
    std::fs::remove_file(p.path()).unwrap();
    std::fs::write(p.backup(), &old).unwrap();
    assert!(matches!(
        problem(v.restore_backup(PW, false, false)),
        Problem::Older { file: 2, .. }
    ));
    assert!(!p.path().exists());
    v.restore_backup(PW, false, true).unwrap();
    assert_eq!(v.ids().unwrap(), ["a"]);
}

/// The vault may be a link into a synced folder: everything happens beside the target, and nothing is written through a link
/// that somebody put at the backup's place.
#[cfg(unix)]
#[test]
fn a_linked_vault_and_planted_links() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let p = Place::new();
    let shared = p.dir.path().join("shared");
    std::fs::create_dir(&shared).unwrap();
    std::fs::set_permissions(&shared, std::fs::Permissions::from_mode(0o755)).unwrap();
    p.made().set("a", &s("1")).unwrap();
    let target = shared.join("mine.myxvault");
    std::fs::rename(p.path(), &target).unwrap();
    std::fs::remove_file(p.backup()).unwrap();
    symlink("../shared/mine.myxvault", p.path()).unwrap();
    let v = p.second();
    v.set("b", &s("2")).unwrap();
    v.set("c", &s("3")).unwrap();
    let backup = shared.join("mine.myxvault.bak");
    assert_eq!(
        v.backup_path().canonicalize().unwrap(),
        backup.canonicalize().unwrap()
    );
    assert!(!p.backup().exists());
    // The target is gone, the link is still there.
    std::fs::remove_file(&target).unwrap();
    assert_eq!(v.look().unwrap(), Look::OnlyBackup);
    assert_eq!(problem(v.get("a")), Problem::OnlyBackup);
    v.restore_backup(PW, false, false).unwrap();
    assert_eq!(v.ids().unwrap(), ["a", "b"]);
    assert!(target.exists());
    assert!(std::fs::symlink_metadata(p.path()).unwrap().is_symlink());

    let victim = p.dir.path().join("victim");
    std::fs::write(&victim, b"mine").unwrap();
    std::fs::remove_file(&backup).ok();
    symlink(&victim, &backup).unwrap();
    v.delete("a").unwrap();
    assert!(std::fs::symlink_metadata(&backup).unwrap().is_file());
    symlink(&victim, shared.join("mine.myxvault.damaged")).unwrap();
    std::fs::write(&target, b"torn").unwrap();
    v.restore_backup(PW, false, false).unwrap();
    assert_eq!(std::fs::read(&victim).unwrap(), b"mine");
    let mode = std::fs::metadata(&shared).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o755, "the folder is somebody else's choice");
}

#[test]
fn what_was_seen_last() {
    let at = |generation, write| Version {
        generation,
        write: [write; vf::NONCE_LEN],
    };
    let id = |n: u8| [n; 16];
    let with = |now: &[u8], n, v, force| seen::with(seen::parse(now), &id(n), v, force);
    let one = with(b"", 1, at(5, 1), false).unwrap();
    assert_eq!(seen::parse(&one), [(id(1), at(5, 1))]);
    // Never lower, nor another one with the same number, unless the person said so.
    for lower in [at(4, 2), at(5, 2), at(5, 1)] {
        assert_eq!(with(&one, 1, lower, false), None);
    }
    let forced = with(&one, 1, at(4, 2), true).unwrap();
    assert_eq!(seen::parse(&forced), [(id(1), at(4, 2))]);
    // The oldest lines go; what isn't such a line is left out.
    let mut all = b"garbage\n00 5\n".to_vec();
    for n in 0..40 {
        all = with(&all, n, at(1, n), false).unwrap();
    }
    let kept = seen::parse(&all);
    assert_eq!((kept.len(), kept[0].0), (seen::MAX, id(39)));

    // Lost: like a computer that never saw the vault.
    let p = Place::new();
    let v = p.made();
    v.set("a", &s("1")).unwrap();
    let old = p.bytes();
    v.set("a", &s("2")).unwrap();
    std::fs::write(p.path(), &old).unwrap();
    std::fs::remove_dir_all(p.dir.path().join("state")).unwrap();
    assert_eq!(p.file().unlock(PW, false).unwrap().older, None);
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
    v.change_password(PW, PW2, kdf(), false).unwrap();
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
        problem(v.change_password(PW, "short", kdf(), false)),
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
    // As the app holds it: a wrapper that forgot the calls for many would write 10,000 times.
    let store: Box<Arc<&VaultFile>> = Box::new(Arc::new(&v));
    let store: &dyn SecretStore = &store;
    let old = crate::MemoryStore::new();
    let ids: Vec<String> = (0..10_000).map(|n| format!("c-{n:05}")).collect();
    let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
    for id in &ids {
        old.set(id, &s(id)).unwrap();
    }
    let generation = || vf::peek(&p.bytes()).unwrap().generation;
    let before = generation();
    let start = std::time::Instant::now();
    assert_eq!(
        crate::moving::copy(&old, store, &ids).unwrap().written,
        10_000
    );
    assert!(crate::moving::clear(&old, store, &ids).unwrap().is_empty());
    println!("10,000 in: {:?}", start.elapsed());
    assert_eq!(generation(), before + 1);
    assert!(old.is_empty());
    assert_eq!(text(&v, "c-09999").unwrap(), "c-09999");

    let start = std::time::Instant::now();
    crate::moving::copy(store, &old, &ids).unwrap();
    crate::moving::clear(store, &old, &ids).unwrap();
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
    assert_eq!(
        problem(crate::moving::copy(&old, &v, &["c-1"])),
        Problem::Locked
    );
    assert_eq!(
        problem(crate::moving::clear(&old, &v, &["c-1"])),
        Problem::Locked
    );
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
    let mut now = (PW, PW2);
    if v.unlock(PW, false).is_err() {
        now = (PW2, PW);
        v.unlock(PW2, false).expect("unlock");
    }
    let mark = || std::fs::write(dir.join("running"), b"").expect("mark");
    match task.as_str() {
        // The same number everywhere, one secret after another, until it is killed.
        "forever" => {
            let done: u32 = text(&v, "second").unwrap().parse().unwrap();
            for n in done + 1..=u32::MAX {
                v.set("first", &s(&n.to_string())).expect("set");
                v.set("second", &s(&n.to_string())).expect("set");
                mark();
            }
        }
        "deletes" => loop {
            v.set("gone", &s("taken away")).expect("set");
            v.delete("gone").expect("delete");
            mark();
        },
        "rekeys" => loop {
            v.change_password(now.0, now.1, kdf(), false)
                .expect("change");
            now = (now.1, now.0);
            mark();
        },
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

/// Starts `task` in another process and kills it a little after its first round.
fn killed(p: &Place, task: &str, after: Duration) {
    let running = p.dir.path().join("running");
    let _ = std::fs::remove_file(&running);
    let mut c = spawn(task, p.dir.path());
    let start = std::time::Instant::now();
    while !running.exists() {
        assert!(
            start.elapsed() < Duration::from_secs(60),
            "the child never wrote"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
    std::thread::sleep(after);
    c.kill().expect("kill");
    c.wait().expect("wait");
}

/// REG-013, REG-022: killed between a delete or a password change and the new backup, the next unlock puts it right.
#[test]
fn killed_while_taking_away_the_backup_keeps_nothing() {
    let p = Place::new();
    p.made().set("a", &s("1")).unwrap();
    for round in 0..16u64 {
        let task = ["deletes", "rekeys"][round as usize % 2];
        killed(&p, task, Duration::from_micros(round * 2300));
        let v = p.file();
        let pw = match v.unlock(PW, false) {
            Ok(_) => PW,
            Err(_) => PW2,
        };
        v.unlock(pw, false).expect("opens after a kill");
        assert_eq!(text(&v, "a").as_deref(), Some("1"));
        let gone = text(&v, "gone").is_none();
        if let Ok(backup) = std::fs::read(p.backup()) {
            let (_, t) = vf::open(&backup, pw).expect("the backup has the present password");
            let kept = table::entries(&t).unwrap();
            assert!(!gone || kept.iter().all(|(id, _)| *id != "gone"), "{round}");
        }
    }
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
        killed(&p, "forever", Duration::from_micros(round * 3700));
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
