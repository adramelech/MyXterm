use super::*;
use crate::OpenError;
#[cfg(unix)]
use crate::{EditAnswer, EditBaseline, EditQuestionKind, Event, Files};
#[cfg(unix)]
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// The person at the pane: answers from a list, remembers the questions.
#[derive(Default)]
struct Person {
    answers: Mutex<Vec<Option<&'static str>>>,
    asked: Mutex<Vec<SudoQuestion>>,
}

impl Person {
    fn who_says(answers: &[Option<&'static str>]) -> Arc<Person> {
        Arc::new(Person {
            answers: Mutex::new(answers.iter().rev().copied().collect()),
            asked: Mutex::default(),
        })
    }

    fn asked(&self) -> Vec<SudoQuestion> {
        self.asked.lock().expect("lock").clone()
    }
}

impl AskSudo for Person {
    fn ask(&self, q: SudoQuestion) -> BoxFuture<'_, Option<Zeroizing<String>>> {
        self.asked.lock().expect("lock").push(q);
        let next = self.answers.lock().expect("lock").pop();
        Box::pin(async move {
            match next {
                Some(a) => a.map(|s| Zeroizing::new(s.to_string())),
                // Nobody is there.
                None => std::future::pending().await,
            }
        })
    }
}

/// A question as sudo asks it first.
fn first(whose: Option<&str>) -> SudoQuestion {
    SudoQuestion {
        whose: whose.map(str::to_string),
        wrong: false,
        more: false,
        said: Vec::new(),
    }
}

#[test]
fn the_programs_go_through_every_shell_unchanged_and_hold_no_path_of_ours() {
    let place = Place::real();
    for program in [server_program(&place), keeper_program(&place)] {
        assert!(
            !program.contains(['\'', '\\', '!', '\n']),
            "csh and fish read these inside quotes: {program}"
        );
        let line = line(&place, &program);
        assert_eq!(line.matches('\'').count(), 4, "two quoted programs");
        assert!(!line.contains(['\\', '!', '\n']));
        assert!(line.starts_with("exec /bin/sh -c '"));
        assert!(line.contains(" -k -S -p "), "no ticket is used or left");
        assert!(line.len() < 8 * 1024);
    }
}

#[test]
fn sudos_mark_is_read_with_whose_password_it_wants() {
    assert_eq!(
        marked("lecture\nMYXSUDO1 ask alice:"),
        Some((Some("alice".into()), "lecture\n"))
    );
    assert_eq!(marked("MYXSUDO1 ask ali"), None, "not all of it yet");
    assert_eq!(marked("Password:"), None);
    // A sudo that doesn't know %p, and names meant to fool the reader.
    assert_eq!(marked("MYXSUDO1 ask %p:"), Some((None, "")));
    assert_eq!(
        marked("MYXSUDO1 ask \u{202e}root\u{1b}[2J:"),
        Some((Some("root[2J".into()), ""))
    );
    // sudo-rs puts its own words around the prompt.
    assert_eq!(
        marked(
            "sudo: Authentication failed, try again.
[sudo: MYXSUDO1 ask bob:] Password: "
        ),
        Some((
            Some("bob".into()),
            "sudo: Authentication failed, try again.
"
        ))
    );
    let long = format!("MYXSUDO1 ask {}:", "x".repeat(100));
    assert_eq!(marked(&long), Some((None, "")));
}

#[test]
fn sudos_words_are_cleaned_and_few() {
    assert_eq!(
        clean("a\u{1b}[31mb\r\n\n  \u{202e}c  \n"),
        ["a[31mb", "c"].map(String::from)
    );
    let many: String = (0..50).map(|i| format!("{i}\n")).collect();
    assert_eq!(clean(&many).len(), 6);
    assert_eq!(clean(&"y".repeat(5000))[0].len(), 200);
}

#[test]
fn the_end_of_sudo_is_named() {
    for (said, stop) in [
        (
            "bob is not in the sudoers file.  This incident will be reported.",
            RootStop::NotAllowed,
        ),
        (
            "Sorry, user bob is not allowed to execute '/bin/sh -c x' as root on db01.",
            RootStop::NotAllowed,
        ),
        (
            "Sorry, user bob may not run sudo on db01.",
            RootStop::NotAllowed,
        ),
        (
            "sudo: I'm sorry bob. I'm afraid I can't do that",
            RootStop::NotAllowed,
        ),
        (
            "sudo: sorry, you must have a tty to run sudo",
            RootStop::NeedsTerminal,
        ),
        (
            "sudo: 3 incorrect password attempts",
            RootStop::WrongPassword,
        ),
        (
            "sudo: account validation failure",
            RootStop::Failed("sudo: account validation failure".into()),
        ),
    ] {
        assert_eq!(meaning(said), stop, "{said}");
    }
}

#[test]
fn the_keeper_is_only_heard_in_its_own_words() {
    assert_eq!(parse_kept("MYXKEEP1 kept"), Some(vec![]));
    assert_eq!(
        parse_kept("MYXKEEP1 lost attributes label acl links"),
        Some(vec![Lost::Attributes, Lost::Label, Lost::Acl, Lost::Links])
    );
    assert_eq!(parse_kept("MYXKEEP1 cannot"), Some(vec![Lost::Unknown]));
    for other in [
        "kept",
        "MYXKEEP1 ",
        "MYXKEEP1 lost",
        "MYXKEEP1 lost ",
        "MYXKEEP1 lost all",
        "cp: /etc/shadow: denied",
    ] {
        assert_eq!(parse_kept(other), None, "{other}");
    }
}

#[test]
fn the_mode_is_over_by_either_clock() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .start_paused(true)
        .build()
        .expect("runtime");
    rt.block_on(async {
        let used = Used::now(ROOT_IDLE);
        let now = std::time::SystemTime::now();
        let minutes = |m: u64| Duration::from_secs(60 * m);
        assert!(!used.over(now + minutes(9)));
        // The computer slept: only the clock on the wall went on.
        assert!(used.over(now + minutes(10)));
        assert!(used.over(now - minutes(60)), "set back: nobody can tell");
        tokio::time::sleep(minutes(10)).await;
        assert!(used.over(now));
    });
}

/// A connection whose commands are played by the test: each opened channel is handed over.
struct Played(mpsc::UnboundedSender<(tokio::io::DuplexStream, mpsc::Sender<Vec<u8>>)>);

impl Channels for Played {
    fn is_ready(&self) -> bool {
        true
    }
    fn ready(&self) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(std::future::ready(Ok(())))
    }
    fn open_sftp(&self) -> BoxFuture<'_, Result<Box<dyn SftpIo>, OpenError>> {
        Box::pin(std::future::ready(Err(OpenError::Failed("no".into()))))
    }
    fn exec(
        &self,
        _: Vec<String>,
        _: Vec<u8>,
        _: usize,
    ) -> BoxFuture<'_, Result<crate::CommandOutput, String>> {
        Box::pin(std::future::ready(Err("no".into())))
    }
    fn closed(&self) -> BoxFuture<'static, String> {
        Box::pin(std::future::pending())
    }
    fn open_exec_with_errors(&self, _: String) -> BoxFuture<'_, Result<Command, String>> {
        let (ours, theirs) = tokio::io::duplex(64 * 1024);
        let (tx, rx) = mpsc::channel(64);
        let _ = self.0.send((theirs, tx));
        Box::pin(std::future::ready(Ok((
            Box::new(ours) as Box<dyn SftpIo>,
            rx,
        ))))
    }
}

fn paused(test: impl Future<Output = ()>) {
    tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .start_paused(true)
        .build()
        .expect("runtime")
        .block_on(test);
}

/// What has arrived on the server's side of a channel by now.
async fn arrived(io: &mut tokio::io::DuplexStream) -> Vec<u8> {
    let mut got = vec![0u8; 4096];
    match tokio::time::timeout(Duration::from_millis(100), io.read(&mut got)).await {
        Ok(Ok(n)) => got[..n].to_vec(),
        _ => Vec::new(),
    }
}

#[test]
fn nothing_is_sent_before_sudo_asks_and_the_password_only_twice() {
    paused(async {
        let (tx, mut opened) = mpsc::unbounded_channel();
        let channels = Played(tx);
        let person = Person::who_says(&[Some("s3cret")]);
        let place = Place::real();
        let server = async {
            let (mut io, err) = opened.recv().await.expect("the first run");
            io.write_all(b"Welcome!\nMYXSUDO1\n").await.expect("noise");
            err.send(b"We trust you.\n".to_vec()).await.expect("said");
            assert_eq!(arrived(&mut io).await, b"", "nobody has asked");
            err.send(b"MYXSUDO1 ask al".to_vec()).await.expect("half");
            assert_eq!(arrived(&mut io).await, b"");
            err.send(b"ice:".to_vec()).await.expect("said");
            assert_eq!(arrived(&mut io).await, b"s3cret\n");
            assert_eq!(arrived(&mut io).await, b"", "sftp waits for root");
            assert!(opened.try_recv().is_err(), "so does the keeper");
            io.write_all(b"MYXSUDO1 in 0\n").await.expect("root");
            // The keeper's run: the same question gets the same answer, once.
            let (mut io2, err2) = opened.recv().await.expect("the keeper");
            assert_eq!(arrived(&mut io2).await, b"");
            err2.send(b"MYXSUDO1 ask alice:".to_vec())
                .await
                .expect("said");
            assert_eq!(arrived(&mut io2).await, b"s3cret\n");
            err2.send(b"Sorry, try again.\nMYXSUDO1 ask alice:".to_vec())
                .await
                .expect("said");
            assert_eq!(arrived(&mut io2).await, b"", "never again");
            (io, io2)
        };
        let (started, _kept) = tokio::join!(start(&channels, &*person, &place), server);
        let (_, as_root) = started.expect("started");
        assert!(!as_root.keeps(), "the mode goes on without the keeper");
        assert_eq!(
            person.asked(),
            [SudoQuestion {
                said: vec!["We trust you.".into()],
                ..first(Some("alice"))
            }],
            "the keeper asks nobody"
        );
    });
}

#[test]
fn the_keeper_gets_no_password_for_another_question() {
    for other in ["MYXSUDO1 ask root:", "Password: ", "One-time code: "] {
        paused(async {
            let (tx, mut opened) = mpsc::unbounded_channel();
            let channels = Played(tx);
            let person = Person::who_says(&[Some("s3cret")]);
            let place = Place::real();
            let server = async {
                let (mut io, err) = opened.recv().await.expect("the first run");
                err.send(b"MYXSUDO1 ask alice:".to_vec())
                    .await
                    .expect("said");
                assert_eq!(arrived(&mut io).await, b"s3cret\n");
                io.write_all(b"MYXSUDO1 in 0\n").await.expect("root");
                let (mut io2, err2) = opened.recv().await.expect("the keeper");
                err2.send(other.as_bytes().to_vec()).await.expect("said");
                let mut got = Vec::new();
                let _ = tokio::time::timeout(Duration::from_secs(10), io2.read_to_end(&mut got))
                    .await
                    .expect("closed");
                assert_eq!(got, b"", "{other}");
                io
            };
            let (started, _io) = tokio::join!(start(&channels, &*person, &place), server);
            assert!(!started.expect("started").1.keeps());
        });
    }
}

/// Check P4: what was typed for a question without our mark may be anything; the keeper is not started with it.
#[test]
fn an_answer_to_an_unmarked_question_is_never_given_again() {
    paused(async {
        let (tx, mut opened) = mpsc::unbounded_channel();
        let channels = Played(tx);
        let person = Person::who_says(&[Some("s3cret")]);
        let place = Place::real();
        let server = async {
            let (mut io, err) = opened.recv().await.expect("the first run");
            err.send(b"Password: ".to_vec()).await.expect("said");
            tokio::time::sleep(UNMARKED * 2).await;
            assert_eq!(arrived(&mut io).await, b"s3cret\n");
            io.write_all(b"MYXSUDO1 in 0\n").await.expect("root");
            tokio::time::sleep(Duration::from_secs(1)).await;
            assert!(opened.try_recv().is_err(), "no second run");
            io
        };
        let (started, _io) = tokio::join!(start(&channels, &*person, &place), server);
        assert!(!started.expect("started").1.keeps());
    });
}

/// Check P3: the rest of a word typed when sudo gave up is held back too, until typing has paused.
#[test]
fn typing_is_held_back_until_it_has_paused() {
    let asked = SudoAsked::default();
    let now = std::time::Instant::now;
    assert!(!asked.holds(now()));
    let asking = asked.start();
    assert!(asked.is_on() && asked.holds(now() + TYPING_PAUSE * 9));
    drop(asking);
    let end = now();
    assert!(!asked.is_on() && asked.holds(end));
    // Letters half a second apart go on being held back, however many come.
    let mut at = end;
    for _ in 0..5 {
        at += TYPING_PAUSE / 2;
        assert!(asked.holds(at));
        asked.held_back(at);
    }
    assert!(asked.holds(at + TYPING_PAUSE / 2) && !asked.holds(at + TYPING_PAUSE));
    // Ended by the person: nothing is half typed.
    let asking = asked.start();
    asking.cancelled();
    assert!(!asked.holds(now()));
}

#[test]
fn a_second_factor_and_an_unmarked_question_are_asked_in_the_servers_words() {
    paused(async {
        let (tx, mut opened) = mpsc::unbounded_channel();
        let channels = Played(tx);
        let person = Person::who_says(&[Some("s3cret"), Some("123456")]);
        let place = Place::real();
        let server = async {
            let (mut io, err) = opened.recv().await.expect("the first run");
            err.send(b"MYXSUDO1 ask alice:".to_vec())
                .await
                .expect("said");
            assert_eq!(arrived(&mut io).await, b"s3cret\n");
            err.send(b"\nVerification code: ".to_vec())
                .await
                .expect("said");
            tokio::time::sleep(UNMARKED * 2).await;
            assert_eq!(arrived(&mut io).await, b"123456\n");
            io.write_all(b"MYXSUDO1 in 0\n").await.expect("root");
            tokio::time::sleep(Duration::from_secs(1)).await;
            assert!(opened.try_recv().is_err(), "a code works once: no keeper");
            io
        };
        let (started, _io) = tokio::join!(start(&channels, &*person, &place), server);
        assert!(!started.expect("started").1.keeps());
        assert_eq!(
            person.asked()[1],
            SudoQuestion {
                whose: None,
                wrong: false,
                more: true,
                said: vec!["Verification code:".into()],
            }
        );
    });
}

#[test]
fn silence_too_much_text_another_user_and_a_line_break_end_the_start() {
    async fn ends(says: &'static [u8], on_err: bool, answer: &'static str) -> RootStop {
        let (tx, mut opened) = mpsc::unbounded_channel();
        let channels = Played(tx);
        let person = Person::who_says(&[Some(answer)]);
        let place = Place::real();
        let server = async {
            let (mut io, err) = opened.recv().await.expect("the first run");
            if on_err {
                err.send(says.to_vec()).await.expect("said");
            } else {
                io.write_all(says).await.expect("said");
            }
            let mut got = Vec::new();
            let _ = io.read_to_end(&mut got).await;
            assert_eq!(got, b"", "nothing may be sent");
        };
        // The clock is a played one: an hour of it passes at once when nothing else happens.
        let hour = Duration::from_secs(3600);
        let both = async { tokio::join!(start(&channels, &*person, &place), server) };
        let (r, ()) = (tokio::time::timeout(hour, both).await).expect("it never ended");
        r.err().expect("must end")
    }
    paused(async {
        assert_eq!(ends(b"", false, "").await, RootStop::Silent);
        assert_eq!(
            ends(b"MYXSUDO1 in 1000\n", false, "").await,
            RootStop::NotRoot
        );
        assert_eq!(
            ends(b"MYXSUDO1 nosudo\n", false, "").await,
            RootStop::NoSudo
        );
        assert_eq!(
            ends(b"MYXSUDO1 nosftp\n", false, "").await,
            RootStop::NoServer
        );
        static FLOOD: [u8; MAX_SAID + 100] = [b'x'; MAX_SAID + 100];
        assert_eq!(
            ends(&FLOOD, false, "").await,
            RootStop::Failed(String::new())
        );
        let ask = b"MYXSUDO1 ask alice:";
        assert_eq!(ends(ask, true, "one\ntwo").await, RootStop::Cancelled);
        static LONG: [u8; MAX_ANSWER + 1] = [b'x'; MAX_ANSWER + 1];
        let long = std::str::from_utf8(&LONG).expect("text");
        assert_eq!(ends(ask, true, long).await, RootStop::Cancelled);
    });
}

// ---- With the real programs: this computer's shells and sftp-server, and a script that plays sudo. ----

/// Commands run by this computer's shell, as a server's login shell would.
#[cfg(unix)]
struct Here {
    shell: &'static str,
    commands: Mutex<Vec<String>>,
}

#[cfg(unix)]
impl Channels for Here {
    fn is_ready(&self) -> bool {
        true
    }
    fn ready(&self) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(std::future::ready(Ok(())))
    }
    fn open_sftp(&self) -> BoxFuture<'_, Result<Box<dyn SftpIo>, OpenError>> {
        Box::pin(std::future::ready(Err(OpenError::Failed(
            "never asked for".into(),
        ))))
    }
    fn exec(
        &self,
        argv: Vec<String>,
        _: Vec<u8>,
        _: usize,
    ) -> BoxFuture<'_, Result<crate::CommandOutput, String>> {
        self.commands.lock().expect("lock").push(argv.join(" "));
        Box::pin(std::future::ready(Err("never asked for".into())))
    }
    fn closed(&self) -> BoxFuture<'static, String> {
        Box::pin(std::future::pending())
    }
    fn open_exec_with_errors(&self, command: String) -> BoxFuture<'_, Result<Command, String>> {
        self.commands.lock().expect("lock").push(command.clone());
        let mut child = tokio::process::Command::new(self.shell)
            .arg("-c")
            .arg(command)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .expect("a shell");
        let (out, inp) = (
            child.stdout.take().expect("out"),
            child.stdin.take().expect("in"),
        );
        let mut err = child.stderr.take().expect("err");
        let (tx, rx) = mpsc::channel(64);
        tokio::spawn(async move {
            let mut buf = [0u8; 512];
            while let Ok(n @ 1..) = err.read(&mut buf).await {
                let _ = tx.send(buf[..n].to_vec()).await;
            }
            drop(tx);
            let _ = child.wait().await;
        });
        let io: Box<dyn SftpIo> = Box::new(tokio::io::join(out, inp));
        Box::pin(std::future::ready(Ok((io, rx))))
    }
}

#[cfg(unix)]
mod played {
    use super::*;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    fn sftp_server() -> Option<&'static str> {
        [
            "/usr/libexec/sftp-server",
            "/usr/lib/openssh/sftp-server",
            "/usr/lib/ssh/sftp-server",
            "/usr/libexec/openssh/sftp-server",
        ]
        .into_iter()
        .find(|p| Path::new(p).exists())
    }

    /// Plays sudo: `right` is the password; writes down how it was called, never what it was told.
    const SUDO: &str = r#"#!/bin/sh
d=${0%/*}
echo "$1 $2 $3 $5 $6 $7" >> "$d/calls"
if [ -f "$d/says" ]; then cat "$d/says" >&2; exit 1; fi
i=0
while :; do
  printf '%s' "$4" | sed 's/%p/tester/' >&2
  IFS= read -r pw || exit 1
  [ "$pw" = right ] && break
  i=$((i+1))
  [ $i = 3 ] && { echo "sudo: 3 incorrect password attempts" >&2; exit 1; }
  echo "Sorry, try again." >&2
done
shift 5
exec "$@"
"#;
    /// Plays GNU cp: says what it can do, copies the mode, may fail.
    const CP: &str = r#"#!/bin/sh
d=${0%/*}
[ "$1" = --help ] && { echo "  --attributes-only  don't copy the data"; exit 0; }
echo "$1 $2 $3" >> "$d/cp-calls"
[ -f "$d/cp-empties" ] && : > "$5"
[ -f "$d/cp-rewrites" ] && printf 'x' | dd of="$5" conv=notrunc 2>/dev/null
[ -f "$d/cp-fails" ] && { echo "cp: $4: secret words" >&2; exit 1; }
exit 0
"#;
    /// Plays stat: the label is a file beside it, by inode.
    const STAT: &str = r#"#!/bin/sh
d=${0%/*}
n=$(ls -di "$4"); n=${n%%/*}; n=$(echo $n)
case $2 in
  %C) cat "$d/label-$n" 2>/dev/null || echo none;;
  %h) set -- $(ls -ld "$4"); echo $2;;
esac
"#;
    const CHCON: &str = r#"#!/bin/sh
d=${0%/*}
[ -f "$d/chcon-fails" ] && exit 1
a=${1#--reference=}
n=$(ls -di "$a"); n=${n%%/*}; n=$(echo $n)
m=$(ls -di "$3"); m=${m%%/*}; m=$(echo $m)
cp "$d/label-$n" "$d/label-$m"
"#;

    struct Rig {
        files: Files,
        rx: std::sync::mpsc::Receiver<Event>,
        dir: PathBuf,
        channels: Arc<Here>,
        person: Arc<Person>,
    }

    impl Drop for Rig {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn script(path: &Path, text: &str, mode: u32) {
        std::fs::write(path, text).expect("write");
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).expect("chmod");
    }

    /// The first of `places` that only its owner and root can change, with every folder above it: what the program asks of
    /// a folder before it does anything in it as root.
    fn closed_place(places: impl IntoIterator<Item = PathBuf>) -> Option<PathBuf> {
        let closed = |place: &Path| {
            let uid = place.metadata()?.uid();
            for d in place.canonicalize()?.ancestors() {
                let m = d.metadata()?;
                if m.mode() & 0o022 != 0 || (m.uid() != 0 && m.uid() != uid) {
                    return Ok(false);
                }
            }
            std::io::Result::Ok(true)
        };
        (places.into_iter()).find(|p| closed(p).unwrap_or(false))
    }

    /// The build folder. Where the umask is 002 (Debian, Fedora), cargo makes it writable for the group, and the program
    /// rightly does nothing there: then the home folder. `/tmp` is open to everybody.
    fn folder(tag: &str) -> PathBuf {
        let exe = std::env::current_exe().expect("exe");
        let build = exe.parent().expect("dir").to_path_buf();
        let home = std::env::home_dir();
        let dir = closed_place([Some(build), home].into_iter().flatten())
            .expect("the build folder or the home folder, with all above it, writable for its owner only")
            .join(format!(".mx-root-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for sub in ["bin", "etc", "local"] {
            std::fs::create_dir_all(dir.join(sub)).expect("mkdir");
        }
        let dir = dir.canonicalize().expect("canonical");
        for d in ["", "bin", "etc", "local"] {
            std::fs::set_permissions(dir.join(d), std::fs::Permissions::from_mode(0o755))
                .expect("chmod");
        }
        script(&dir.join("bin/sudo"), SUDO, 0o4755);
        script(&dir.join("bin/cp"), CP, 0o755);
        script(&dir.join("bin/stat"), STAT, 0o755);
        script(&dir.join("bin/chcon"), CHCON, 0o755);
        dir
    }

    #[test]
    fn a_build_folder_the_group_can_change_is_not_used() {
        let dir = folder("place");
        let (build, deps) = (dir.join("build"), dir.join("build/deps"));
        std::fs::create_dir_all(&deps).expect("mkdir");
        let mode = |d: &Path, mode| {
            std::fs::set_permissions(d, std::fs::Permissions::from_mode(mode)).expect("chmod");
        };
        let home = dir.join("local");
        let found = || closed_place([deps.clone(), home.clone()]);
        for (above, itself, want) in [
            (0o755, 0o755, &deps),
            (0o775, 0o755, &home),
            (0o755, 0o775, &home),
        ] {
            mode(&build, above);
            mode(&deps, itself);
            assert_eq!(found().as_ref(), Some(want), "{above:o} {itself:o}");
        }
        mode(&dir, 0o775);
        assert_eq!(found(), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    impl Rig {
        fn new(tag: &str) -> Option<Rig> {
            Rig::with(tag, "/bin/sh", &[Some("right")], ROOT_IDLE, |_| {})
        }

        fn with(
            tag: &str,
            shell: &'static str,
            answers: &[Option<&'static str>],
            idle: Duration,
            prepare: impl FnOnce(&Path),
        ) -> Option<Rig> {
            let Some(server) = sftp_server() else {
                eprintln!("no sftp-server on this machine; engine test skipped");
                return None;
            };
            let dir = folder(tag);
            prepare(&dir);
            let uid = dir.metadata().expect("meta").uid();
            let bin = dir.join("bin").display().to_string();
            let channels = Arc::new(Here {
                shell,
                commands: Mutex::default(),
            });
            let person = Person::who_says(answers);
            let login = RootLogin::new(channels.clone(), person.clone(), Press::by_a_person())
                .fake(&format!("{bin}/sudo"), server, &bin, uid, idle);
            let (tx, rx) = std::sync::mpsc::channel();
            let files = Files::start_as_root(login, tag, move |e| {
                let _ = tx.send(e);
            });
            Some(Rig {
                files,
                rx,
                dir,
                channels,
                person,
            })
        }

        fn next(&self) -> Event {
            loop {
                let e = (self.rx.recv_timeout(Duration::from_secs(30))).expect("event in time");
                if !matches!(e, Event::TransferProgress { .. }) {
                    return e;
                }
            }
        }

        /// Reads the start's events; whether the keeper runs.
        fn ready(&self) -> bool {
            let keeps = match self.next() {
                Event::RootReady { keeps } => keeps,
                e => panic!("{e:?}"),
            };
            assert_eq!(self.next(), Event::Ready { home: "/".into() });
            keeps
        }

        fn etc(&self, name: &str) -> PathBuf {
            self.dir.join("etc").join(name)
        }

        fn write(&self, name: &str, text: &str, mode: u32) {
            script(&self.etc(name), text, mode);
        }

        fn open(&self, name: &str, copy: &str) -> Result<EditBaseline, String> {
            let path = self.etc(name).display().to_string();
            (self.files).download_edit(path, self.dir.join("local").join(copy));
            match self.next() {
                Event::EditDownloaded { baseline, .. } => Ok(baseline),
                Event::TransferFailed { message, .. } => Err(message),
                e => panic!("{e:?}"),
            }
        }

        fn save(&self, copy: &str, text: &str, baseline: &EditBaseline) -> Event {
            let local = self.dir.join("local").join(copy);
            std::fs::write(&local, text).expect("write");
            self.files.upload_edit(local, baseline.clone());
            self.next()
        }

        fn read(&self, name: &str) -> String {
            std::fs::read_to_string(self.etc(name)).expect("read")
        }

        /// What is in `etc`: a temporary file left behind would show.
        fn names(&self) -> Vec<String> {
            let mut all: Vec<String> = std::fs::read_dir(self.dir.join("etc"))
                .expect("dir")
                .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
                .collect();
            all.sort();
            all
        }
    }

    #[test]
    fn a_file_is_opened_and_saved_with_owner_and_mode_kept() {
        let Some(r) = Rig::new("save") else { return };
        assert!(r.ready(), "the keeper runs");
        for (name, mode) in [("shadow", 0o640), ("tool", 0o4755), ("sudoers", 0o440)] {
            r.write(name, "old\n", mode);
            let b = r.open(name, name).expect("opened");
            let copy = r.dir.join("local").join(name).metadata().expect("copy");
            assert_eq!(
                copy.mode() & 0o7777,
                0o600,
                "private here, whatever it is there"
            );
            match r.save(name, "new\n", &b) {
                Event::EditUploaded {
                    baseline, verified, ..
                } => {
                    assert_eq!(baseline.permissions.map(|p| p & 0o7777), Some(mode));
                    assert!(
                        matches!(verified, crate::Verified::Sha256(_)),
                        "read back: {verified:?}"
                    );
                }
                e => panic!("{e:?}"),
            }
            let m = r.etc(name).metadata().expect("meta");
            assert_eq!(m.mode() & 0o7777, mode, "{name}");
            assert_eq!(r.read(name), "new\n");
        }
        assert_eq!(r.names(), ["shadow", "sudoers", "tool"], "nothing is left");
        // One question for both runs, and how sudo was called.
        assert_eq!(r.person.asked(), [first(Some("tester"))]);
        let calls = std::fs::read_to_string(r.dir.join("bin/calls")).expect("calls");
        assert_eq!(calls, "-k -S -p -- /bin/sh -c\n".repeat(2));
        // The password is in no command, and neither is a name.
        for c in r.channels.commands.lock().expect("lock").iter() {
            assert!(!c.contains("right") && !c.contains("shadow"), "{c}");
        }
        assert_eq!(r.channels.commands.lock().expect("lock").len(), 2);
    }

    #[test]
    fn hostile_names_stay_names() {
        let Some(r) = Rig::new("names") else { return };
        r.ready();
        let marker = r.dir.join("owned");
        let evil = [
            format!(
                "$(touch {})",
                marker.display().to_string().replace('/', "_")
            ),
            "a'; touch owned; '".into(),
            "`id`".into(),
            "-rf".into(),
            " lead and trail ".into(),
            "back\\slash \"quoted\" *?[x]".into(),
        ];
        for name in &evil {
            r.write(name, "old", 0o644);
            let b = r.open(name, "copy").expect("opened");
            let done = r.save("copy", "new", &b);
            assert!(
                matches!(done, Event::EditUploaded { .. }),
                "{name}: {done:?}"
            );
            assert_eq!(r.read(name), "new", "{name}");
            std::fs::remove_file(r.dir.join("local/copy")).expect("rm");
        }
        assert_eq!(r.names().len(), evil.len());
        assert!(!marker.exists());
        // The keeper reads lines: a name with a line break never reaches it, and the user is told.
        r.write("two\nlines", "old", 0o644);
        let b = r.open("two\nlines", "copy").expect("opened");
        match r.save("copy", "new", &b) {
            Event::EditQuestion {
                kind: EditQuestionKind::AttributesLost { lost },
                ..
            } => assert_eq!(lost, [Lost::Unknown]),
            e => panic!("{e:?}"),
        }
        assert_eq!(r.read("two\nlines"), "old");
    }

    #[test]
    fn what_would_be_lost_is_asked_before_anything_is_replaced() {
        let Some(r) = Rig::new("lost") else { return };
        r.ready();
        r.write("conf", "old", 0o644);
        let ino = r.etc("conf").metadata().expect("meta").ino();
        let bin = r.dir.join("bin");
        std::fs::write(bin.join(format!("label-{ino}")), "etc_t\n").expect("label");
        // Kept: nobody is asked.
        let b = r.open("conf", "conf").expect("opened");
        let b = match r.save("conf", "one", &b) {
            Event::EditUploaded { baseline, .. } => baseline,
            e => panic!("{e:?}"),
        };
        let ino = r.etc("conf").metadata().expect("meta").ino();
        let label = std::fs::read_to_string(bin.join(format!("label-{ino}")));
        assert_eq!(label.expect("carried over"), "etc_t\n");
        // Not kept: asked, then done as answered.
        std::fs::write(bin.join("chcon-fails"), "").expect("write");
        std::fs::write(bin.join("cp-fails"), "").expect("write");
        std::fs::hard_link(r.etc("conf"), r.etc("other")).expect("link");
        let id = match r.save("conf", "two", &b) {
            Event::EditQuestion {
                id, kind, detail, ..
            } => {
                let lost = vec![Lost::Attributes, Lost::Label, Lost::Links];
                assert_eq!(kind, EditQuestionKind::AttributesLost { lost });
                assert!(!detail.contains("secret words"), "never the tool's words");
                id
            }
            e => panic!("{e:?}"),
        };
        assert_eq!(r.read("conf"), "one", "nothing was replaced");
        // The question comes a moment before the temporary file is removed.
        for _ in 0..500 {
            if r.names().len() == 2 {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(r.names(), ["conf", "other"]);
        r.files.answer_edit(id, EditAnswer::Proceed);
        assert!(matches!(r.next(), Event::EditUploaded { .. }));
        assert_eq!([r.read("conf"), r.read("other")], ["two", "one"]);
    }

    #[test]
    fn without_gnu_cp_the_user_is_told_once_for_each_file() {
        let gone = |d: &Path| std::fs::remove_file(d.join("bin/cp")).expect("rm");
        let Some(r) = Rig::with("no-cp", "/bin/sh", &[Some("right")], ROOT_IDLE, gone) else {
            return;
        };
        assert!(!r.ready(), "no keeper");
        r.write("conf", "old", 0o644);
        let b = r.open("conf", "conf").expect("opened");
        let id = match r.save("conf", "one", &b) {
            Event::EditQuestion {
                id,
                kind: EditQuestionKind::AttributesLost { lost },
                ..
            } => {
                assert_eq!(lost, [Lost::Unknown]);
                id
            }
            e => panic!("{e:?}"),
        };
        assert_eq!(r.read("conf"), "old");
        r.files.answer_edit(id, EditAnswer::Proceed);
        let b = match r.next() {
            Event::EditUploaded { baseline, .. } => baseline,
            e => panic!("{e:?}"),
        };
        assert!(matches!(
            r.save("conf", "two", &b),
            Event::EditUploaded { .. }
        ));
        assert_eq!(r.read("conf"), "two");
    }

    #[test]
    fn a_change_a_new_owner_and_a_missing_file_are_noticed() {
        let Some(r) = Rig::new("changed") else { return };
        r.ready();
        r.write("conf", "old", 0o644);
        let b = r.open("conf", "conf").expect("opened");
        // Only the mode: it is kept as it is now, not as it was.
        script(&r.etc("conf"), "old", 0o600);
        let back = std::time::UNIX_EPOCH + Duration::from_secs(b.mtime.expect("time").into());
        std::fs::File::options()
            .write(true)
            .open(r.etc("conf"))
            .and_then(|f| f.set_modified(back))
            .expect("time");
        let b = match r.save("conf", "one", &b) {
            Event::EditUploaded { baseline, .. } => baseline,
            e => panic!("{e:?}"),
        };
        assert_eq!(
            r.etc("conf").metadata().expect("meta").mode() & 0o7777,
            0o600
        );
        r.write("conf", "somebody else's", 0o600);
        let id = match r.save("conf", "two", &b) {
            Event::EditQuestion {
                id,
                kind: EditQuestionKind::Changed { .. },
                ..
            } => id,
            e => panic!("{e:?}"),
        };
        r.files.answer_edit(id, EditAnswer::Keep);
        assert!(matches!(r.next(), Event::TransferSkipped { .. }));
        assert_eq!(r.read("conf"), "somebody else's");
        std::fs::remove_file(r.etc("conf")).expect("rm");
        let id = match r.save("conf", "two", &b) {
            Event::EditQuestion {
                id,
                kind: EditQuestionKind::Missing,
                ..
            } => id,
            e => panic!("{e:?}"),
        };
        // Whatever the answer: root makes no new file.
        r.files.answer_edit(id, EditAnswer::Proceed);
        assert!(matches!(
            r.next(),
            Event::EditQuestion {
                kind: EditQuestionKind::Missing,
                ..
            }
        ));
        assert!(r.names().is_empty());
    }

    #[test]
    fn a_folder_others_can_change_is_refused_for_opening_and_for_saving() {
        let Some(r) = Rig::new("folders") else { return };
        r.ready();
        r.write("conf", "old", 0o644);
        let b = r.open("conf", "conf").expect("opened");
        let etc = r.dir.join("etc");
        for mode in [0o775, 0o757, 0o1777] {
            std::fs::set_permissions(&etc, std::fs::Permissions::from_mode(mode)).expect("chmod");
            let why = r.open("conf", "again").unwrap_err();
            assert!(why.contains("accounts other than root"), "{why}");
            match r.save("conf", "new", &b) {
                Event::TransferFailed { message, .. } => {
                    assert!(message.contains("accounts other than root"), "{message}");
                }
                e => panic!("{e:?}"),
            }
            assert_eq!(r.read("conf"), "old");
        }
        // A link into such a folder is that folder.
        std::fs::set_permissions(&etc, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        std::os::unix::fs::symlink("/tmp", r.etc("link")).expect("link");
        let name = format!("mx-root-{}", std::process::id());
        std::fs::write(Path::new("/tmp").join(&name), "x").expect("write");
        let why = r.open(&format!("link/{name}"), "tmp").unwrap_err();
        let _ = std::fs::remove_file(Path::new("/tmp").join(&name));
        assert!(why.contains("accounts other than root"), "{why}");
    }

    /// R2 N1: a server's `cp` that touches the content is noticed after it ran, and the old file stays.
    #[test]
    fn a_cp_that_changes_the_content_replaces_nothing() {
        for harm in ["cp-empties", "cp-rewrites"] {
            let Some(r) = Rig::new(harm) else { return };
            r.ready();
            r.write("conf", "old", 0o644);
            let b = r.open("conf", "conf").expect("opened");
            std::fs::write(r.dir.join("bin").join(harm), "").expect("switch");
            match r.save("conf", "new text", &b) {
                Event::TransferFailed { .. } => {}
                e => panic!("{harm}: {e:?}"),
            }
            assert_eq!(r.read("conf"), "old", "{harm}");
            assert_eq!(r.names(), ["conf"], "{harm}: nothing is left over");
            std::fs::remove_file(r.dir.join("bin").join(harm)).expect("switch");
            assert!(matches!(
                r.save("conf", "new text", &b),
                Event::EditUploaded { .. }
            ));
        }
    }

    /// R2 S1: a program that is a link counts as the file it leads to, with all of that file's folders.
    #[test]
    fn a_link_into_a_folder_others_can_change_is_no_sudo() {
        let Some(r) = Rig::new("linked") else { return };
        let (bin, open) = (r.dir.join("bin"), r.dir.join("open"));
        std::fs::create_dir_all(open.join("in")).expect("folders");
        // Whatever the umask is.
        std::fs::set_permissions(open.join("in"), std::fs::Permissions::from_mode(0o755))
            .expect("chmod");
        std::fs::rename(bin.join("sudo"), open.join("in/sudo")).expect("move");
        std::os::unix::fs::symlink(open.join("in/sudo"), bin.join("sudo")).expect("link");
        std::os::unix::fs::symlink(open.join("in/sudo"), bin.join("other")).expect("link");
        let uid = r.dir.metadata().expect("meta").uid();
        let check = format!("{}safe \"$1\" && echo \"$run\"", safe_functions(uid));
        let run = |name: &str| {
            let out = std::process::Command::new("/bin/sh")
                .args(["-c", &check, "x"])
                .arg(bin.join(name))
                .output()
                .expect("sh");
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };
        for mode in [0o777, 0o775] {
            std::fs::set_permissions(&open, std::fs::Permissions::from_mode(mode)).expect("chmod");
            assert_eq!((run("sudo"), run("other")), (String::new(), String::new()));
        }
        std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        let real = std::fs::canonicalize(open.join("in/sudo")).expect("path");
        assert_eq!(run("sudo"), real.display().to_string());
        // By another name it may be another program, so that name stays.
        assert_eq!(run("other"), bin.join("other").display().to_string());

        // Check P5: the first and the last name are fine, one in the middle is where others can write: a file, and a
        // folder on the way.
        let mid = r.dir.join("mid");
        let link = |to: &Path, at: &Path| std::os::unix::fs::symlink(to, at).expect("link");
        std::fs::create_dir(&mid).expect("folder");
        link(&real, &mid.join("sudo"));
        std::fs::remove_file(bin.join("other")).expect("again");
        link(Path::new("../mid/sudo"), &bin.join("other"));
        link(&open.join("in"), &mid.join("folder"));
        link(&mid.join("folder"), &bin.join("folder"));
        for (mode, fine) in [(0o755, true), (0o777, false)] {
            std::fs::set_permissions(&mid, std::fs::Permissions::from_mode(mode)).expect("chmod");
            assert_eq!(!run("other").is_empty(), fine, "{mode:o}");
            assert_eq!(!run("folder/sudo").is_empty(), fine, "{mode:o}");
            assert!(!run("sudo").is_empty());
        }
        // Links in a circle, nowhere, and a name without a folder.
        link(&bin.join("round"), &bin.join("round"));
        link(&bin.join("nothing"), &bin.join("lost"));
        assert_eq!((run("round"), run("lost")), (String::new(), String::new()));
    }

    #[test]
    fn only_lists_and_edits_are_done() {
        let Some(r) = Rig::new("refused") else { return };
        r.ready();
        r.write("conf", "old", 0o644);
        let etc = r.dir.join("etc").display().to_string();
        r.files.list(&etc, 1);
        match r.next() {
            Event::Listing { entries, .. } => assert_eq!(entries[0].name, "conf"),
            e => panic!("{e:?}"),
        }
        r.files.mkdir(&etc, "new", 2);
        assert!(matches!(r.next(), Event::OperationFailed { .. }));
        assert!(matches!(r.next(), Event::Error { generation: 2, .. }));
        let delete = crate::Op::Delete {
            items: vec![crate::DeleteItem::new("conf", false)],
            recursive: true,
        };
        r.files.operate(&etc, delete, 3);
        assert!(matches!(r.next(), Event::OperationFailed { .. }));
        assert!(matches!(r.next(), Event::Error { generation: 3, .. }));
        r.files.preview(format!("{etc}/conf"), 4, |_| 10);
        assert!(matches!(r.next(), Event::Preview { result: Err(_), .. }));
        r.files.download(format!("{etc}/conf"), r.dir.join("local"));
        assert!(matches!(r.next(), Event::TransferFailed { .. }));
        r.files.probe_terminal_folder();
        assert_eq!(
            r.next(),
            Event::TermFolder(crate::TermFolder::Unknown),
            "no command runs"
        );
        assert_eq!(r.names(), ["conf"]);
        assert_eq!(
            std::fs::read_dir(r.dir.join("local")).expect("dir").count(),
            0
        );
        assert_eq!(r.channels.commands.lock().expect("lock").len(), 2);
    }

    #[test]
    fn it_ends_when_it_is_not_used() {
        let second = Duration::from_secs(1);
        let Some(r) = Rig::with("idle", "/bin/sh", &[Some("right")], second, |_| {}) else {
            return;
        };
        r.ready();
        assert_eq!(r.next(), Event::RootStopped(RootStop::Idle));
        r.files.list("/", 1);
        assert!(
            r.rx.recv_timeout(second).is_err(),
            "nobody is there any more"
        );
    }

    #[test]
    fn a_wrong_password_a_refusal_and_a_cancel_end_the_start() {
        let stops = |tag, answers: &[Option<&'static str>], prepare: fn(&Path)| {
            let r = Rig::with(tag, "/bin/sh", answers, ROOT_IDLE, prepare)?;
            match r.next() {
                Event::RootStopped(stop) => Some((stop, r.person.asked())),
                e => panic!("{e:?}"),
            }
        };
        let Some((stop, asked)) = stops("wrong", &[Some("a"), Some("b"), Some("c")], |_| {}) else {
            return;
        };
        assert_eq!(stop, RootStop::WrongPassword);
        assert_eq!(
            asked.iter().map(|q| q.wrong).collect::<Vec<_>>(),
            [false, true, true]
        );
        assert!(asked.iter().all(|q| !q.more && q.said.is_empty()));
        let stopped = |tag, answers: &[_], prepare| stops(tag, answers, prepare).expect("ran").0;
        assert_eq!(stopped("cancel", &[None], |_| {}), RootStop::Cancelled);
        assert_eq!(
            stopped("sudoers", &[], |d| {
                let said = "tester is not in the sudoers file.\n";
                std::fs::write(d.join("bin/says"), said).expect("write");
            }),
            RootStop::NotAllowed
        );
        // Somebody else could have changed it, or it isn't set-uid.
        assert_eq!(
            stopped("open-sudo", &[], |d| script(
                &d.join("bin/sudo"),
                SUDO,
                0o4775
            )),
            RootStop::NoSudo
        );
        assert_eq!(
            stopped("open-bin", &[], |d| script_dir(&d.join("bin"), 0o777)),
            RootStop::NoSudo
        );
        assert_eq!(
            stopped("plain-sudo", &[], |d| script(
                &d.join("bin/sudo"),
                SUDO,
                0o755
            )),
            RootStop::NoSudo
        );
    }

    fn script_dir(dir: &Path, mode: u32) {
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(mode)).expect("chmod");
    }

    #[test]
    fn a_wrong_password_and_then_the_right_one_works_for_both_runs() {
        let answers = [Some("no"), Some("right")];
        let Some(r) = Rig::with("again", "/bin/sh", &answers, ROOT_IDLE, |_| {}) else {
            return;
        };
        assert!(r.ready());
        assert_eq!(r.person.asked().len(), 2);
    }

    #[test]
    fn every_login_shell_hands_the_line_on() {
        for shell in [
            "/bin/bash",
            "/bin/zsh",
            "/bin/csh",
            "/bin/tcsh",
            "/bin/dash",
        ] {
            if !Path::new(shell).exists() {
                continue;
            }
            let tag = format!("shell-{}", shell.rsplit('/').next().expect("name"));
            let Some(r) = Rig::with(&tag, shell, &[Some("right")], ROOT_IDLE, |_| {}) else {
                return;
            };
            assert!(r.ready(), "{shell}");
        }
    }
}
