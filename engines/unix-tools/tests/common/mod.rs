//! Runs the finished program, as MyXterm does: directly, or in a real console (ConPTY on Windows).
#![allow(dead_code, reason = "each test file uses a part of this")]

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const PROGRAM: &str = env!("CARGO_BIN_EXE_myxterm-unix");

/// What a finished command left.
#[derive(Debug)]
pub struct Done {
    pub status: i32,
    pub out: String,
    pub err: String,
}

/// A folder of its own for one test.
pub struct Place(tempfile::TempDir);

impl Place {
    pub fn new() -> Self {
        Self(tempfile::tempdir().expect("a temporary folder"))
    }

    pub fn path(&self) -> &Path {
        self.0.path()
    }

    /// Writes a file, with the folders above it.
    pub fn file(&self, name: &str, text: impl AsRef<[u8]>) -> PathBuf {
        let path = self.path().join(name);
        std::fs::create_dir_all(path.parent().expect("a folder")).expect("the folder");
        std::fs::write(&path, text).expect("the file");
        path
    }

    pub fn read(&self, name: &str) -> String {
        std::fs::read_to_string(self.path().join(name))
            .unwrap_or_else(|err| panic!("{name}: {err}"))
    }

    pub fn has(&self, name: &str) -> bool {
        self.path().join(name).exists()
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(PROGRAM);
        command
            .args(args)
            .current_dir(self.path())
            .env("HOME", self.path())
            .env_remove("LANG")
            .env_remove("LC_ALL");
        command
    }

    /// Runs the program with these arguments.
    pub fn run(&self, args: &[&str]) -> Done {
        self.run_with(args, "")
    }

    pub fn run_with(&self, args: &[&str], input: &str) -> Done {
        finish(self.command(args), input)
    }

    /// Runs one command line in the shell, with these variables besides.
    pub fn sh_with(&self, line: &str, variables: &[(&str, &str)]) -> Done {
        let mut command = self.command(&["-c", line]);
        command.envs(variables.iter().copied());
        finish(command, "")
    }

    /// Runs one command line in the shell.
    pub fn sh(&self, line: &str) -> Done {
        self.run(&["-c", line])
    }

    /// The output of a command line that must succeed without a word on stderr.
    #[track_caller]
    pub fn out(&self, line: &str) -> String {
        let done = self.sh(line);
        assert!(done.status == 0 && done.err.is_empty(), "{line}: {done:?}");
        done.out
    }

    /// The shell at a prompt, in a console.
    pub fn console(&self) -> Console {
        Console::start(self.path())
    }
}

fn finish(mut command: Command, input: &str) -> Done {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("the program starts");
    // A program that reads nothing closes the pipe first.
    let _ = child
        .stdin
        .take()
        .expect("stdin")
        .write_all(input.as_bytes());
    let output = child.wait_with_output().expect("the program ends");
    Done {
        status: output.status.code().unwrap_or(-1),
        out: String::from_utf8_lossy(&output.stdout).into_owned(),
        err: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

/// The shell in a real console of 100 × 30.
pub struct Console {
    seen: Arc<Mutex<Vec<u8>>>,
    keys: Box<dyn Write + Send>,
    child: Box<dyn portable_pty::Child + Send + Sync>,
    _pty: Box<dyn portable_pty::MasterPty + Send>,
}

pub const PROMPT: &str = "READY>";

impl Console {
    fn start(folder: &Path) -> Self {
        let size = portable_pty::PtySize {
            rows: 30,
            cols: 100,
            pixel_width: 0,
            pixel_height: 0,
        };
        let pty = portable_pty::native_pty_system()
            .openpty(size)
            .expect("a console");
        let mut command = portable_pty::CommandBuilder::new(PROGRAM);
        command.cwd(folder);
        command.env("HOME", folder);
        command.env("MYXTERM_UNIX_HISTORY", folder.join("history"));
        command.env("PS1", PROMPT);
        command.env("TERM", "xterm-256color");
        let child = pty.slave.spawn_command(command).expect("the shell starts");
        let seen = Arc::new(Mutex::new(Vec::new()));
        let mut reader = pty.master.try_clone_reader().expect("the console's output");
        let keep = Arc::clone(&seen);
        let answers = Arc::new(Mutex::new(
            pty.master.take_writer().expect("the console's input"),
        ));
        let mut writer = Shared(Arc::clone(&answers));
        std::thread::spawn(move || {
            let mut buffer = [0; 4096];
            while let Ok(n @ 1..) = reader.read(&mut buffer) {
                // The terminal's part: where is the cursor?
                if buffer[..n].windows(4).any(|part| part == b"\x1b[6n") {
                    let _ = writer.write_all(b"\x1b[1;1R");
                }
                keep.lock()
                    .expect("the output")
                    .extend_from_slice(&buffer[..n]);
            }
        });
        let mut console = Self {
            seen,
            keys: Box::new(Shared(answers)),
            child,
            _pty: pty.master,
        };
        console.wait_for(PROMPT);
        console
    }

    /// Everything shown so far, without escape sequences.
    pub fn text(&self) -> String {
        plain(&String::from_utf8_lossy(
            &self.seen.lock().expect("the output"),
        ))
    }

    pub fn clear(&mut self) {
        self.seen.lock().expect("the output").clear();
    }

    pub fn press(&mut self, keys: &str) {
        self.keys.write_all(keys.as_bytes()).expect("the keys");
        self.keys.flush().expect("the keys");
    }

    /// Types a line; what was shown before is forgotten.
    pub fn enter(&mut self, line: &str) {
        self.clear();
        self.press(line);
        self.press("\r");
    }

    #[track_caller]
    pub fn wait_for(&mut self, text: &str) {
        assert!(
            self.shows(text, Duration::from_secs(20)),
            "no '{text}' in:\n{}",
            self.text()
        );
    }

    /// Whether `text` is shown within `time`.
    pub fn shows(&mut self, text: &str, time: Duration) -> bool {
        let start = Instant::now();
        while start.elapsed() < time {
            if self.text().contains(text) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        false
    }

    /// The exit status of the last command line, asked at the prompt.
    #[track_caller]
    pub fn status(&mut self) -> i32 {
        self.enter("echo status=$?.");
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(20) {
            let text = self.text();
            // The typed line holds `status=$?.` too.
            for part in text.split("status=").skip(1) {
                if let Some((number, _)) = part.split_once('.')
                    && let Ok(number) = number.parse()
                {
                    return number;
                }
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("the shell doesn't answer:\n{}", self.text());
    }

    pub fn is_alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }
}

impl Drop for Console {
    fn drop(&mut self) {
        let _ = self.child.kill();
    }
}

struct Shared(Arc<Mutex<Box<dyn Write + Send>>>);

impl Write for Shared {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().expect("the console's input").write(bytes)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.0.lock().expect("the console's input").flush()
    }
}

/// `text` without escape sequences.
fn plain(text: &str) -> String {
    let mut out = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\x1b' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('[') => while chars.next().is_some_and(|c| !('@'..='~').contains(&c)) {},
            Some(']') => while chars.next().is_some_and(|c| c != '\x07' && c != '\\') {},
            _ => {}
        }
    }
    out
}
