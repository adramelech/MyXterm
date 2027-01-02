//! Run on Windows (CI). The program that is started is this very test program again, with [`MODE`] saying what it plays.

use super::*;
use std::io::{Read, Write};

const MODE: &str = "MYXTERM_PM_CHILD";
const DATA: &str = "MYXTERM_PM_DATA";

fn limits() -> Limits {
    Limits {
        time: Duration::from_secs(20),
        grace: Duration::from_millis(250),
        stdout: 4096,
        stderr: 4096,
    }
}

/// This program, without the check of its folders: a build folder may be open to others.
fn me() -> Checked {
    let path = std::env::current_exe().expect("exe");
    let held = hold(&path).expect("open");
    let meta = held.metadata().expect("metadata");
    Checked {
        file: file_id(&held).expect("id"),
        owner: String::new(),
        size: meta.len(),
        modified: meta.modified().expect("time"),
        path,
        _held: held,
    }
}

fn play(mode: &str, data: &str, stdin: &[u8], l: &Limits) -> Result<Output, Stop> {
    play_until(mode, data, stdin, l, &|| false)
}

fn play_until(
    mode: &str,
    data: &str,
    stdin: &[u8],
    l: &Limits,
    cancelled: &dyn Fn() -> bool,
) -> Result<Output, Stop> {
    let mut env: Vec<(OsString, OsString)> =
        vec![(MODE.into(), mode.into()), (DATA.into(), data.into())];
    // What a Windows program needs to start at all.
    for k in ["SystemRoot", "TEMP", "TMP"] {
        env.extend(std::env::var_os(k).map(|v| (k.into(), v)));
    }
    let args = ["--exact", "win::tests::child", "--nocapture"].map(OsString::from);
    run(&me(), &args, &env, stdin, l, cancelled)
}

/// Not a test: what the started program does. It leaves before the test program says more.
#[test]
fn child() {
    let Ok(mode) = std::env::var(MODE) else {
        return;
    };
    let data = std::env::var(DATA).unwrap_or_default();
    let say = |s: &str| {
        print!("<{s}>");
        std::io::stdout().flush().unwrap();
    };
    let read_all = || {
        let mut s = String::new();
        std::io::stdin().read_to_string(&mut s).unwrap();
        s
    };
    let sleep = || std::thread::sleep(Duration::from_secs(60));
    match mode.as_str() {
        "echo" => {
            let got = read_all();
            eprint!("to the other pipe");
            say(&got);
            std::process::exit(7);
        }
        "world" => {
            let mut names: Vec<String> = std::env::vars().map(|(k, _)| k).collect();
            names.sort();
            say(&format!(
                "{}|{}",
                names.join(","),
                std::env::current_dir().unwrap().display()
            ));
        }
        // Whether the handle with this number is a pipe here, as it is in the program that started us.
        "handle" => {
            let h = data.parse::<usize>().unwrap() as HANDLE;
            // SAFETY: only asks; a number that is no handle gives FILE_TYPE_UNKNOWN.
            say(&(unsafe { GetFileType(h) } == FILE_TYPE_PIPE).to_string());
        }
        "flood" => {
            let _ = std::io::stdout().write_all(&vec![b'x'; 100_000]);
        }
        "flood-stderr" => {
            let _ = std::io::stderr().write_all(&vec![b'x'; 100_000]);
            say("done");
        }
        // Starts a helper that holds the pipes and writes a file after a while.
        "helper" => {
            // Left behind on purpose: the job has to end it.
            #[allow(clippy::zombie_processes)]
            let _helper = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "win::tests::child", "--nocapture"])
                .env(MODE, "late")
                .spawn()
                .unwrap();
            say("started");
            if data.ends_with("stay") {
                sleep();
            }
        }
        "late" => {
            std::thread::sleep(Duration::from_secs(3));
            std::fs::write(data, b"still here").unwrap();
        }
        _ => sleep(),
    }
    std::process::exit(0);
}

/// What the child said with `say`.
fn said(o: &Output) -> String {
    let all = String::from_utf8_lossy(&o.stdout).into_owned();
    let from = all.find('<').map_or(0, |i| i + 1);
    let to = all.rfind('>').unwrap_or(all.len());
    all[from..to].to_string()
}

#[test]
fn stdin_stdout_stderr_and_the_exit_code() {
    let o = play("echo", "", b"typed password\n", &limits()).expect("run");
    assert_eq!(said(&o), "typed password\n");
    assert_eq!(o.code, 7);
    assert!(String::from_utf8_lossy(&o.stderr).contains("to the other pipe"));
    // Nothing to write: the program sees the end at once and doesn't wait.
    assert_eq!(said(&play("echo", "", b"", &limits()).expect("run")), "");
}

#[test]
fn only_the_given_environment_and_a_folder_of_the_system() {
    let o = play("world", "", b"", &limits()).expect("run");
    let text = said(&o);
    let (names, folder) = text.split_once('|').expect("two parts");
    for name in names.split(',') {
        // Windows adds SystemRoot by itself; the test program's own runner adds nothing.
        assert!(
            [MODE, DATA, "SystemRoot", "SYSTEMROOT", "TEMP", "TMP"].contains(&name),
            "{names}"
        );
    }
    let system = myxterm_elevation::shells::system_dir().unwrap();
    assert!(
        folder.eq_ignore_ascii_case(&system.display().to_string()),
        "{folder}"
    );
}

#[test]
fn no_other_handle_reaches_the_program() {
    // One that every start of the standard library would hand on.
    let (r, _w) = pipe(0).expect("pipe");
    inheritable(&r, true).expect("inheritable");
    let number = r.as_raw_handle() as usize;
    let o = play("handle", &number.to_string(), b"", &limits()).expect("run");
    assert_eq!(said(&o), "false");
}

#[test]
fn too_much_output_ends_it_and_too_much_talk_does_not() {
    let r = play("flood", "", b"", &limits());
    assert_eq!(r.map(|_| ()), Err(Stop::TooLarge));
    let o = play("flood-stderr", "", b"", &limits()).expect("run");
    assert_eq!(said(&o), "done");
    assert_eq!(o.stderr.len(), 4096);
}

#[test]
fn time_and_cancel_end_the_program_and_its_helpers() {
    let dir = tempfile::tempdir().expect("dir");
    let started = Instant::now();
    let late = dir.path().join("stay");
    let short = Limits {
        time: Duration::from_millis(1500),
        ..limits()
    };
    let r = play("helper", late.to_str().unwrap(), b"", &short);
    assert_eq!(r.map(|_| ()), Err(Stop::Timeout));
    let late2 = dir.path().join("cancel-stay");
    let r = play_until("helper", late2.to_str().unwrap(), b"", &limits(), &|| {
        started.elapsed() > Duration::from_millis(3000)
    });
    assert_eq!(r.map(|_| ()), Err(Stop::Cancelled));
    // The program ended by itself: a helper that holds the pipes costs the grace time only, and ends too.
    let late3 = dir.path().join("left");
    let at = Instant::now();
    let o = play("helper", late3.to_str().unwrap(), b"", &limits()).expect("run");
    assert_eq!(said(&o), "started");
    assert!(
        at.elapsed() < Duration::from_millis(2500),
        "{:?}",
        at.elapsed()
    );
    std::thread::sleep(Duration::from_millis(3500));
    for f in [late, late2, late3] {
        assert!(!f.exists(), "a helper outlived the job: {}", f.display());
    }
}

#[test]
fn a_checked_file_cannot_be_changed_while_it_is_held() {
    let dir = tempfile::tempdir().expect("dir");
    let exe = dir.path().join("op.exe");
    std::fs::copy(std::env::current_exe().unwrap(), &exe).expect("copy");
    // In the person's own temporary folder, so the check itself says yes (it refuses where others may write).
    let held = match check(&exe) {
        Ok(c) => c,
        Err(Refused::Unsafe(why)) => panic!("{why}"),
        Err(e) => panic!("{e:?}"),
    };
    assert!(OpenOptions::new().write(true).open(&exe).is_err());
    assert!(std::fs::remove_file(&exe).is_err());
    assert!(std::fs::rename(&exe, dir.path().join("away.exe")).is_err());
    let before = held.file.clone();
    drop(held);
    std::fs::rename(&exe, dir.path().join("away.exe")).expect("free again");
    std::fs::copy(dir.path().join("away.exe"), &exe).expect("copy");
    assert_ne!(check(&exe).expect("another file").file, before);
}

#[test]
fn what_others_can_change_and_what_is_no_program_is_refused() {
    let system = myxterm_elevation::shells::system_dir().unwrap();
    let whoami = check(&system.join("whoami.exe")).expect("the system's own");
    assert!(whoami.path().is_absolute() && whoami.size > 0);
    assert_eq!(
        check(&system.join("no-such-program.exe")).map(|_| ()),
        Err(Refused::Missing)
    );
    assert_eq!(
        check(Path::new("whoami.exe")).map(|_| ()),
        Err(Refused::NotAProgram)
    );
    let dir = tempfile::tempdir().expect("dir");
    let script = dir.path().join("bw.cmd");
    std::fs::write(&script, "@echo off").unwrap();
    assert_eq!(check(&script).map(|_| ()), Err(Refused::NotAProgram));
    let shims = dir.path().join("shims");
    std::fs::create_dir(&shims).unwrap();
    std::fs::copy(system.join("whoami.exe"), shims.join("bw.exe")).unwrap();
    assert_eq!(
        check(&shims.join("bw.exe")).map(|_| ()),
        Err(Refused::Starter("Scoop"))
    );
    // A folder that everyone may write (S-1-1-0), set with the system's own tool.
    let open = dir.path().join("open");
    std::fs::create_dir(&open).unwrap();
    let exe = open.join("op.exe");
    std::fs::copy(system.join("whoami.exe"), &exe).unwrap();
    check(&exe).expect("still the person's alone");
    let done = std::process::Command::new(system.join("icacls.exe"))
        .arg(&open)
        .args(["/grant", "*S-1-1-0:(M)"])
        .output()
        .expect("icacls");
    assert!(done.status.success());
    assert!(matches!(check(&exe), Err(Refused::Unsafe(_))));
}

#[test]
fn the_account_has_a_name_that_the_check_knows() {
    let me = my_sid().expect("sid");
    assert!(me.starts_with("S-1-5-"), "{me}");
}
