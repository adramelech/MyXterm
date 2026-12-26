//! The cage as Windows really makes it (gate R2, M8). The server program isn't needed: a copy of this test program with
//! the server's name takes its place, and the "keymap" it is given says what to try.

use super::*;
use myxterm_x_server::{Launcher, Mark, Mode, Sockets};
use std::io::BufRead;
use std::net::TcpListener;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Instant;
use windows_sys::Win32::System::Memory::{
    MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READWRITE, VirtualAlloc,
};
use windows_sys::Win32::System::Pipes::PeekNamedPipe;
use windows_sys::Win32::System::Registry::{RegCreateKeyW, RegDeleteKeyW};

// ------------------------------------------------------------------------------------------------- the other programs

/// The C runtime calls it before the test harness's `main`, which can't run in the cage and doesn't know these programs.
#[used]
// SAFETY: the section of the runtime's list of initialisers, which are `extern "C" fn()` without arguments.
#[unsafe(link_section = ".CRT$XCU")]
static BEFORE_MAIN: extern "C" fn() = before_main;

extern "C" fn before_main() {
    if std::env::current_exe().is_ok_and(|e| e.file_name() == Some(OsStr::new(PROGRAM))) {
        std::process::exit(stand_in());
    }
    let mut args = std::env::args_os().skip(1);
    match args.next().as_deref().and_then(OsStr::to_str) {
        Some("--count-pipes") => {
            println!("{}", lab::pipes_here());
            std::process::exit(0);
        }
        Some("--host") => host(Path::new(&args.next().unwrap_or_default())),
        _ => {}
    }
}

/// In the cage: reads the start block and does what stands where the keymap should be.
fn stand_in() -> i32 {
    println!("handles {}", lab::pipes_here());
    println!("pid {}", std::process::id());
    let mut there = 0;
    // SAFETY: only asks how much is in the pipe.
    unsafe {
        PeekNamedPipe(
            io::stdin().as_raw_handle(),
            null_mut(),
            0,
            null_mut(),
            &mut there,
            null_mut(),
        )
    };
    println!("there {there}");
    let mut b = Vec::new();
    let _ = io::stdin().read_to_end(&mut b);
    let script = String::from_utf8_lossy(b.get(START_SIZE..).unwrap_or_default()).into_owned();
    let mut words = script.split('|');
    match words.next() {
        Some("look") => {
            let file = words.next().unwrap_or_default();
            let port = words.next().and_then(|p| p.parse().ok()).unwrap_or(0);
            let shell = Path::new(&std::env::var_os("SystemRoot").unwrap_or_default())
                .join("System32\\cmd.exe");
            // SAFETY: a new block of memory, never used.
            let memory = unsafe {
                VirtualAlloc(
                    null(),
                    4096,
                    MEM_COMMIT | MEM_RESERVE,
                    PAGE_EXECUTE_READWRITE,
                )
            };
            let new_file = Path::new(file).with_extension("new");
            let to = ([127, 0, 0, 1], port).into();
            for (what, open) in [
                ("reading", File::open(file).is_ok()),
                ("writing", File::create(new_file).is_ok()),
                (
                    "network",
                    TcpStream::connect_timeout(&to, Duration::from_secs(2)).is_ok(),
                ),
                (
                    "program",
                    Command::new(shell).args(["/c", "exit"]).status().is_ok(),
                ),
                ("code", !memory.is_null()),
            ] {
                println!("{what} {}", if open { "open" } else { "closed" });
            }
            0
        }
        Some("exit") => words.next().and_then(|n| n.parse().ok()).unwrap_or(1),
        _ => loop {
            std::thread::sleep(Duration::from_secs(60));
        },
    }
}

/// Plays a MyXterm that is killed later: starts the server and stays.
fn host(dir: &Path) -> ! {
    let mut cage = cage_in(dir);
    cage.log = |l| println!("{l}");
    let (sockets, _ours) = sockets();
    let running = cage.launch(&with(sockets));
    match running {
        Err(e) => println!("failed {e}"),
        // Only when the server ends by itself: the test kills this program before.
        Ok(r) => println!("gone {:?}", r.gone.blocking_recv()),
    }
    std::thread::sleep(Duration::from_millis(500)); // for the log's last line
    std::process::exit(1);
}

// --------------------------------------------------------------------------------------------------------- the bench

static SAID: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// One test at a time: they share the log and count handles of the whole process.
fn one() -> MutexGuard<'static, ()> {
    static ONE: Mutex<()> = Mutex::new(());
    let g = ONE.lock().unwrap_or_else(PoisonError::into_inner);
    SAID.lock().unwrap().clear();
    g
}

/// A service or ssh session has no visible desktop, and no program with windows starts without one.
fn desktop() -> Option<String> {
    static DESKTOP: OnceLock<Option<String>> = OnceLock::new();
    DESKTOP
        .get_or_init(|| lab::stand_in_desktop().expect("a desktop"))
        .clone()
}

fn cage_in(dir: &Path) -> Cage {
    let mut cage = Cage::beside(&dir.join("myxterm.exe"), dir, Box::new(|_| Ok(())));
    cage.owners = dir.join("data");
    cage.any_program = true;
    cage.desktop = desktop();
    cage.log = |l| SAID.lock().unwrap().push(l.into());
    cage
}

/// A folder with the stand-in and `script`.
fn bench(script: &str) -> (tempfile::TempDir, Cage) {
    let dir = tempfile::tempdir().unwrap();
    let mut cage = cage_in(dir.path());
    std::fs::copy(std::env::current_exe().unwrap(), cage.folder.join(PROGRAM)).unwrap();
    cage.keymap = Some(script.into());
    (dir, cage)
}

fn sockets() -> (Sockets, Vec<TcpStream>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut ours = Vec::new();
    let mut theirs = || {
        ours.push(TcpStream::connect(l.local_addr().unwrap()).unwrap());
        l.accept().unwrap().0
    };
    let s = Sockets {
        control: theirs(),
        inner: [theirs(), theirs()],
        outer: [theirs(), theirs()],
    };
    (s, ours)
}

fn with(sockets: Sockets) -> Launch {
    Launch {
        mode: Mode::Limited,
        cookie: zeroize::Zeroizing::new([7; 16]),
        mark: Mark::new("web01", false),
        sockets,
    }
}

/// The suspended process and the ends of its two pipes.
struct Suspended {
    p: Proc,
    thread: OwnedHandle,
    to: OwnedHandle,
    log: OwnedHandle,
    // Last: goes after the process.
    profile: Profile,
}

fn suspended(cage: &Cage) -> Suspended {
    let profile = Profile::new(&cage.owners).unwrap();
    let (stdin, to) = pipe(START_SIZE + KEYMAP_MAX).unwrap();
    let (log, log_in) = pipe(65536).unwrap();
    let (stdin, log_in) = (Arc::new(stdin), Arc::new(log_in));
    let job = make_job().unwrap();
    let (p, thread) = create(cage, &cage.folder, &profile, job, &stdin, &log_in).unwrap();
    Suspended {
        p,
        thread,
        to,
        log,
        profile,
    }
}

impl Drop for Suspended {
    fn drop(&mut self) {
        self.p.end();
        wait(&self.p.process);
    }
}

fn soon(what: &str, f: impl Fn() -> bool) {
    let t = Instant::now();
    while !f() {
        assert!(t.elapsed() < Duration::from_secs(10), "{what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn owner_files(cage: &Cage) -> usize {
    std::fs::read_dir(&cage.owners).unwrap().count()
}

// --------------------------------------------------------------------------------------------------------- the tests

#[test]
fn windows_confirms_the_cage_and_tells_every_other_process_apart() {
    let _one = one();
    let (_dir, cage) = bench("wait");
    let s = suspended(&cage);
    let right = seen(&s.p.process, &s.p.job, &s.profile.sid);
    assert!(right.is_the_cage(), "{right:?}");

    let other_job = seen(&s.p.process, &make_job().unwrap(), &s.profile.sid);
    assert_eq!(
        other_job,
        Seen {
            in_our_job: Some(false),
            ..right
        }
    );
    let other = Profile::new(&cage.owners).unwrap();
    let other_container = seen(&s.p.process, &s.p.job, &other.sid);
    assert_eq!(
        other_container,
        Seen {
            container: Some(false),
            ..right
        }
    );
    // This test program: nothing of the cage.
    // SAFETY: this process's own number; the handle is ours.
    let me = unsafe {
        let h = OpenProcess(PROCESS_QUERY_INFORMATION, 0, GetCurrentProcessId());
        assert!(!h.is_null());
        OwnedHandle::from_raw_handle(h)
    };
    let me = seen(&me, &s.p.job, &s.profile.sid);
    let packaged = myxterm_package_identity::is_packaged(); // the lab runs these tests from a package too
    assert_eq!(me.packaged, Some(packaged));
    let names = attributes(&own_token(TOKEN_QUERY).unwrap()).unwrap();
    let claimed = names.iter().any(|n| is_package_claim(n));
    assert_eq!(claimed, packaged, "{names:?}");
    assert_eq!(
        (me.container, me.user_deny_only, me.in_our_job),
        (Some(false), Some(false), Some(false))
    );
    assert_ne!(me.integrity, right.integrity);
    assert!(me.integrity.is_some() && me.privileges > right.privileges);
}

#[test]
fn the_job_has_every_limit() {
    let _one = one();
    let j = make_job().unwrap();
    // SAFETY: plain C structures for which zero is valid, each with its own class and size.
    let (x, u) = unsafe {
        let mut x: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = zeroed();
        let mut u: JOBOBJECT_BASIC_UI_RESTRICTIONS = zeroed();
        check(QueryInformationJobObject(
            j.as_raw_handle(),
            JobObjectExtendedLimitInformation,
            (&raw mut x).cast(),
            size_of_val(&x) as u32,
            null_mut(),
        ))
        .unwrap();
        check(QueryInformationJobObject(
            j.as_raw_handle(),
            JobObjectBasicUIRestrictions,
            (&raw mut u).cast(),
            size_of_val(&u) as u32,
            null_mut(),
        ))
        .unwrap();
        (x, u)
    };
    assert_eq!(
        x.BasicLimitInformation.LimitFlags,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
            | JOB_OBJECT_LIMIT_ACTIVE_PROCESS
            | JOB_OBJECT_LIMIT_PROCESS_MEMORY
            | JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION
    );
    assert_eq!(x.BasicLimitInformation.ActiveProcessLimit, 1);
    assert_eq!(x.ProcessMemoryLimit, 256 << 20);
    assert_eq!(u.UIRestrictionsClass, 0xff);
}

/// Started as in the app: what the program in the cage can reach.
#[test]
fn files_network_programs_and_new_code_are_closed_to_the_server() {
    let _one = one();
    let private = tempfile::tempdir().unwrap();
    let file = private.path().join("private.txt");
    std::fs::write(&file, "x").unwrap();
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    TcpStream::connect(("127.0.0.1", port)).expect("open to everybody else");
    let script = format!("look|{}|{port}", file.display());
    let (_dir, cage) = bench(&script);
    let (sockets, _ours) = sockets();
    let started = cage.launch(&with(sockets)).unwrap();
    assert_eq!(started.gone.blocking_recv(), Ok(None));
    let whole = |l: &[String]| l.iter().any(|l| l.starts_with("code"));
    let t = Instant::now();
    while !whole(&SAID.lock().unwrap()) {
        assert!(
            t.elapsed() < Duration::from_secs(10),
            "{:?}",
            SAID.lock().unwrap()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    // The server ends at once when its whole start block isn't there at its first instruction.
    assert_eq!(
        SAID.lock().unwrap()[2],
        format!("there {}", START_SIZE + script.len())
    );
    let said = SAID.lock().unwrap()[3..].to_vec();
    let closed =
        ["reading", "writing", "network", "program", "code"].map(|w| format!("{w} closed"));
    assert_eq!(said, closed);
    assert!(!file.with_extension("new").exists());
    soon("the profile is removed", || owner_files(&cage) == 0);
}

/// `MYXTERM_FAT` is a folder on a FAT or exFAT drive.
#[test]
#[ignore = "needs a FAT or exFAT drive"]
fn nothing_starts_from_a_drive_without_permissions() {
    let _one = one();
    let fat = std::path::PathBuf::from(std::env::var_os("MYXTERM_FAT").expect("MYXTERM_FAT"));
    std::fs::write(fat.join("secret.txt"), b"secret").unwrap();
    // Why: a server in the cage, started from a good drive, gets at the files there.
    let look = format!("look|{}|0", fat.join("secret.txt").display());
    let (_dir, cage) = bench(&look);
    let (sockets, _ours) = sockets();
    cage.launch(&with(sockets))
        .unwrap()
        .gone
        .blocking_recv()
        .unwrap();
    let said = |what: &str| SAID.lock().unwrap().iter().any(|l| l.contains(what));
    soon("the look", || said("code "));
    eprintln!(
        "on this drive the cage leaves reading {}, writing {}",
        said("reading open"),
        said("writing open")
    );

    for (folder, owners) in [(&fat, None), (&cage.folder, Some(fat.join("data")))] {
        let mut on_fat = cage_in(folder);
        std::fs::copy(std::env::current_exe().unwrap(), folder.join(PROGRAM)).unwrap();
        on_fat.owners = owners.unwrap_or(cage.owners.clone());
        let (sockets, _ours) = self::sockets();
        assert_eq!(
            on_fat.launch(&with(sockets)).err().as_deref(),
            Some(crate::NO_RIGHTS)
        );
    }
    assert!(!fat.join("data").exists(), "nothing was prepared");
}

#[test]
fn the_server_gets_two_handles_and_no_more() {
    let _one = one();
    // Some of ours that could be inherited, if the list of handles didn't say otherwise.
    let (a, b) = pipe(1).unwrap();
    inheritable(&a, true).unwrap();
    inheritable(&b, true).unwrap();
    let (_dir, cage) = bench("unused");
    let mut s = suspended(&cage);
    // SAFETY: the main thread of the process, suspended once.
    unsafe { ResumeThread(s.thread.as_raw_handle()) };
    let (_, unused) = pipe(1).unwrap();
    let mut to = File::from(std::mem::replace(&mut s.to, unused));
    to.write_all(&[0; START_SIZE]).unwrap();
    to.write_all(b"exit|0").unwrap();
    drop(to);
    let (unused, _) = pipe(1).unwrap();
    let mut said = String::new();
    File::from(std::mem::replace(&mut s.log, unused))
        .read_to_string(&mut said)
        .unwrap();
    let code = wait(&s.p.process);
    assert!(said.starts_with("handles 2\n"), "{code:#x}: {said}");
}

#[test]
fn a_program_of_another_build_is_named() {
    let _one = one();
    let (_dir, cage) = bench(&format!("exit|{EXIT_OTHER_BUILD}"));
    let (sockets, _ours) = sockets();
    let started = cage.launch(&with(sockets)).unwrap();
    let gone = started.gone.blocking_recv();
    let said = SAID.lock().unwrap().clone();
    assert_eq!(gone, Ok(Some(OTHER_BUILD.to_string())), "{said:?}");
}

#[test]
fn a_start_block_that_doesnt_fit_costs_the_limit_and_no_more() {
    let _one = one();
    let block = || vec![0u8; 4 << 20];
    let (reader, writer) = pipe(1).unwrap();
    let t = Instant::now();
    let e = hand_over(writer, block(), Duration::from_millis(300)).unwrap_err();
    assert_eq!(e.kind(), io::ErrorKind::TimedOut);
    assert!(t.elapsed() < Duration::from_secs(5));
    drop(reader);
    let (reader, writer) = pipe(1).unwrap();
    drop(reader);
    let e = hand_over(writer, block(), Duration::from_secs(10)).unwrap_err();
    assert_ne!(e.kind(), io::ErrorKind::TimedOut, "told at once");
}

fn count_pipes(start: impl FnOnce(&mut Command) -> io::Result<Child>) -> u32 {
    let mut c = Command::new(std::env::current_exe().unwrap());
    c.arg("--count-pipes")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let out = start(&mut c).unwrap().wait_with_output().unwrap();
    String::from_utf8_lossy(&out.stdout).trim().parse().unwrap()
}

struct Raise<'a>(&'a AtomicBool);

impl Drop for Raise<'_> {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

/// Gate R2, M1 and M8: a program that MyXterm starts meanwhile never gets the server's two handles.
#[test]
fn no_other_program_inherits_the_servers_handles() {
    let _one = one();
    let ordinary = || count_pipes(|c| myxterm_spawn_lock::start(|| c.spawn()));
    let alone = ordinary();

    // In the very moment in which the two can be inherited: a start that doesn't ask for its turn gets them, which shows
    // that the counting works, and one that asks doesn't.
    let (a, b) = pipe(1).unwrap();
    let two = Arc::new([a, b]);
    let reach = {
        let two = two.clone();
        move |on| two.iter().for_each(|h| inheritable(h, on).unwrap())
    };
    std::thread::scope(|s| {
        let made = myxterm_spawn_lock::start_alone(TURN, reach, || {
            let other = s.spawn(ordinary);
            std::thread::sleep(Duration::from_millis(300));
            (count_pipes(|c| c.spawn()), other)
        });
        let Ok(((without_a_turn, other), false)) = made else {
            panic!("no turn");
        };
        assert_eq!(without_a_turn, alone + 2);
        assert_eq!(other.join().unwrap(), alone);
    });

    let (_dir, cage) = bench("wait");
    let done = AtomicBool::new(false);
    let counts = std::thread::scope(|s| {
        let others = s.spawn(|| {
            let mut n = Vec::new();
            while !done.load(Ordering::SeqCst) {
                n.push(ordinary());
            }
            n
        });
        {
            // Said also when a start fails, or this test would never end.
            let _end = Raise(&done);
            for _ in 0..100 {
                drop(suspended(&cage));
            }
        }
        others.join().unwrap()
    });
    assert!(counts.len() > 10, "{counts:?}");
    // The other thread's own pipe may be open at that moment, but not ours: none of them is inheritable.
    assert!(counts.iter().all(|n| *n == alone), "{alone}: {counts:?}");
}

/// Profiles of the app container kind that a test makes itself, removed at its end whatever happens.
struct Left(Owner);

impl Drop for Left {
    fn drop(&mut self) {
        let _ = delete_profile(&self.0.name);
    }
}

/// What a killed MyXterm leaves: the profile, and its file with `who` and `tag` inside.
fn left(owners: &Path, change: impl FnOnce(&mut Owner)) -> Left {
    let mut p = Profile::new(owners).unwrap();
    drop(p.file.take());
    let file = owners.join(p.owner.file_name());
    let text = std::fs::read_to_string(&file).unwrap();
    let mut o = Owner::read(&p.owner.file_name(), &text).unwrap();
    // SAFETY: the SID is freed here instead; the profile stays, which is the point.
    unsafe { FreeSid(p.sid.0) };
    std::mem::forget(p);
    change(&mut o);
    std::fs::write(&file, o.text()).unwrap();
    Left(o)
}

#[test]
fn only_what_is_provably_ours_is_swept() {
    let _one = one();
    let dir = tempfile::tempdir().unwrap();
    let owners = dir.path();
    let swept = |removed, in_use, strange| Swept {
        removed,
        in_use,
        strange,
    };
    let there = |l: &Left| {
        let file = owners.join(l.0.file_name()).exists();
        (file, profile_tag(&l.0).unwrap().is_some())
    };
    assert_eq!(sweep(owners), swept(0, 0, 0));

    let live = Profile::new(owners).unwrap();
    let dead = left(owners, |_| {});
    assert_eq!(there(&dead), (true, true));
    assert_eq!(sweep(owners), swept(1, 1, 0));
    assert_eq!(there(&dead), (false, false));
    // Killed before the container's SID was in the file.
    let unnamed = left(owners, |o| o.sid = None);
    assert_eq!(there(&unnamed), (true, true));
    assert_eq!(sweep(owners), swept(1, 1, 0));
    assert_eq!(there(&unnamed), (false, false));
    let ended = live.owner.clone();
    assert!(ended.sid.is_some());
    drop(live);
    assert_eq!(profile_tag(&ended).unwrap(), None);
    assert_eq!(sweep(owners), swept(0, 0, 0));

    // Another computer or account, another mark on the profile: both stay.
    let elsewhere = left(owners, |o| o.who.push('2'));
    let marked = left(owners, |o| o.tag.push('2'));
    // Killed between the file and its content; a file of nobody; a folder.
    let early = Owner::new(&[0x11; 24], who().unwrap());
    std::fs::write(owners.join(early.file_name()), "").unwrap();
    std::fs::write(owners.join("notes.txt"), "x").unwrap();
    std::fs::create_dir(owners.join("folder.lock")).unwrap();
    assert_eq!(sweep(owners), swept(1, 0, 4));
    assert!(!owners.join(early.file_name()).exists());
    assert_eq!(
        (there(&elsewhere), there(&marked)),
        ((true, true), (true, true))
    );
}

/// Gate R2, SHOULD 2: Windows' record of a profile that can't be read is not "no profile".
#[test]
fn a_profile_that_cant_be_looked_up_keeps_its_file() {
    struct Key(Vec<u16>);
    impl Drop for Key {
        fn drop(&mut self) {
            // SAFETY: a zero-terminated name of a key that this test made.
            unsafe { RegDeleteKeyW(HKEY_CURRENT_USER, self.0.as_ptr()) };
        }
    }
    let _one = one();
    let dir = tempfile::tempdir().unwrap();
    let mut random = [0u8; 24];
    getrandom::fill(&mut random).unwrap();
    let o = Owner::new(&random, who().unwrap());
    let file = dir.path().join(o.file_name());
    std::fs::write(&file, o.text()).unwrap();
    // The record without the name in it.
    let mut sid: PSID = null_mut();
    // SAFETY: a zero-terminated name; on success `sid` is ours to free.
    hresult(unsafe { DeriveAppContainerSidFromAppContainerName(wide(&o.name).as_ptr(), &mut sid) })
        .unwrap();
    let sid = Sid(sid);
    let key = Key(wide(format!(
        "Software\\Classes\\Local Settings\\Software\\Microsoft\\Windows\\CurrentVersion\\AppContainer\\Mappings\\{}",
        mapping(&sid_text(sid.0).unwrap().to_string_lossy())
    )));
    let mut open: HKEY = null_mut();
    // SAFETY: a zero-terminated name; the handle is closed once.
    unsafe {
        assert_eq!(
            RegCreateKeyW(HKEY_CURRENT_USER, key.0.as_ptr(), &mut open),
            ERROR_SUCCESS
        );
        RegCloseKey(open);
    }
    assert!(profile_tag(&o).is_err());
    assert_eq!(sweep(dir.path()).removed, 0);
    assert!(file.exists());
    drop(key);
    assert_eq!(sweep(dir.path()).removed, 1, "no profile any more");
    assert!(!file.exists());
}

/// A killed MyXterm takes its server along, and the next one removes what is left.
#[test]
fn a_killed_myxterm_leaves_no_server_behind() {
    let _one = one();
    let (dir, cage) = bench("wait");
    let mut host = myxterm_spawn_lock::start(|| {
        Command::new(std::env::current_exe().unwrap())
            .arg("--host")
            .arg(dir.path())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
    })
    .unwrap();
    let said = io::BufReader::new(host.stdout.take().unwrap()).lines();
    let mut all = Vec::new();
    let pid = said.map_while(Result::ok).find_map(|l| {
        let pid = l.strip_prefix("pid ").and_then(|p| p.parse().ok());
        all.push(l);
        pid
    });
    // SAFETY: a process number; the handle is ours if there is one.
    let server = unsafe {
        let h = OpenProcess(
            PROCESS_SYNCHRONIZE,
            0,
            pid.unwrap_or_else(|| panic!("the server runs: {all:?}")),
        );
        assert!(!h.is_null());
        OwnedHandle::from_raw_handle(h)
    };
    let ended = |ms| {
        // SAFETY: a process handle of ours.
        unsafe { WaitForSingleObject(server.as_raw_handle(), ms) == WAIT_OBJECT_0 }
    };
    assert!(!ended(200));
    assert_eq!((sweep(&cage.owners).in_use, owner_files(&cage)), (1, 1));
    host.kill().unwrap();
    host.wait().unwrap();
    assert!(ended(10_000));
    soon("the profile is swept", || sweep(&cage.owners).removed == 1);
    assert_eq!(owner_files(&cage), 0);
}
