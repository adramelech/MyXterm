//! A file on the desktop that starts a program with arguments (SESS-103).
//!
//! - Windows: a `.lnk` in Microsoft's documented format ([`lnk`]).
//! - Linux: a `.desktop` entry of the freedesktop specification.
//! - macOS: a small `.app` folder whose program is a two-line shell script; an alias can't carry arguments.
//!
//! All three are made of plain bytes here, on every system, so all are tested everywhere. Every value is quoted for the
//! reader of that file: a session's name can't add an argument, a line or a command.

#![forbid(unsafe_code)]

pub mod explorer;
mod lnk;

use std::io;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Os {
    Windows,
    Linux,
    Mac,
}

impl Os {
    pub const CURRENT: Os = if cfg!(windows) {
        Os::Windows
    } else if cfg!(target_os = "macos") {
        Os::Mac
    } else {
        Os::Linux
    };

    /// Without the dot.
    pub fn extension(self) -> &'static str {
        match self {
            Os::Windows => "lnk",
            Os::Linux => "desktop",
            Os::Mac => "app",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Shortcut {
    /// What the desktop shows (Windows shows the file's name instead).
    pub name: String,
    /// Absolute.
    pub program: PathBuf,
    pub args: Vec<String>,
    /// Linux: an icon's name or file. macOS: an `.icns` file, copied in. Windows takes the program's own.
    pub icon: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    /// The program's path isn't absolute or isn't text.
    Program,
    /// A line break or another control character.
    Control,
    /// Longer than the format holds.
    TooLong,
}

/// What a shortcut consists of.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Made {
    /// One file; `executable`: Linux desktops start only a file that is.
    File { bytes: Vec<u8>, executable: bool },
    /// A folder with files in it: path below it, content, executable.
    Folder(Vec<(&'static str, Vec<u8>, bool)>),
}

/// Longest name, path or argument taken.
const LONGEST: usize = 1024;

impl Shortcut {
    fn program(&self) -> Result<&str, Refused> {
        self.program.to_str().ok_or(Refused::Program)
    }

    fn check(&self, os: Os) -> Result<(), Refused> {
        let program = self.program()?;
        let absolute = match os {
            // Read as text, so that the rule is tested on every system.
            Os::Windows => {
                let b = program.as_bytes();
                b.len() > 3 && b[0].is_ascii_alphabetic() && &b[1..3] == b":\\"
            }
            Os::Linux | Os::Mac => program.starts_with('/'),
        };
        if !absolute {
            return Err(Refused::Program);
        }
        for t in [&self.name, program]
            .into_iter()
            .map(AsRef::<str>::as_ref)
            .chain(self.args.iter().map(String::as_str))
        {
            if t.chars().any(char::is_control) {
                return Err(Refused::Control);
            }
            if t.len() > LONGEST {
                return Err(Refused::TooLong);
            }
        }
        Ok(())
    }

    pub fn make(&self, os: Os) -> Result<Made, Refused> {
        self.check(os)?;
        match os {
            Os::Windows => {
                let args: Vec<String> = self.args.iter().map(|a| windows_arg(a)).collect();
                Ok(Made::File {
                    bytes: lnk::bytes(self.program()?, &args.join(" "))?,
                    executable: false,
                })
            }
            Os::Linux => Ok(Made::File {
                bytes: self.desktop_entry()?.into_bytes(),
                executable: true,
            }),
            Os::Mac => {
                let mut files = vec![
                    ("Contents/Info.plist", self.plist().into_bytes(), false),
                    ("Contents/MacOS/start", self.script()?.into_bytes(), true),
                ];
                if let Some(icon) = self.icon.as_deref().and_then(|p| std::fs::read(p).ok()) {
                    files.push(("Contents/Resources/icon.icns", icon, false));
                }
                Ok(Made::Folder(files))
            }
        }
    }

    fn desktop_entry(&self) -> Result<String, Refused> {
        let words: Vec<String> = std::iter::once(self.program()?)
            .chain(self.args.iter().map(String::as_str))
            .map(exec_word)
            .collect();
        let icon = (self.icon.as_deref().and_then(Path::to_str))
            .filter(|i| !i.chars().any(char::is_control))
            .map(|i| format!("Icon={}\n", entry_value(i)))
            .unwrap_or_default();
        Ok(format!(
            "[Desktop Entry]\nType=Application\nVersion=1.4\nName={}\nExec={}\n{icon}Terminal=false\n",
            entry_value(&self.name),
            entry_value(&words.join(" "))
        ))
    }

    fn plist(&self) -> String {
        let icon = match self.icon {
            Some(_) => "\t<key>CFBundleIconFile</key>\n\t<string>icon</string>\n",
            None => "",
        };
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \
             \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\">\n<dict>\n\
             \t<key>CFBundleExecutable</key>\n\t<string>start</string>\n\
             \t<key>CFBundleName</key>\n\t<string>{}</string>\n\
             \t<key>CFBundlePackageType</key>\n\t<string>APPL</string>\n{icon}\
             \t<key>LSUIElement</key>\n\t<true/>\n</dict>\n</plist>\n",
            xml(&self.name)
        )
    }

    fn script(&self) -> Result<String, Refused> {
        let words: Vec<String> = std::iter::once(self.program()?)
            .chain(self.args.iter().map(String::as_str))
            .map(|w| format!("'{}'", w.replace('\'', r"'\''")))
            .collect();
        Ok(format!("#!/bin/sh\nexec {}\n", words.join(" ")))
    }
}

impl Made {
    /// Writes it to `at`, whole or not at all. A file there is replaced (the save dialog asked); a folder there is not.
    pub fn write(&self, at: &Path) -> io::Result<()> {
        let dir = at.parent().ok_or(io::ErrorKind::InvalidInput)?;
        let own = format!(".myxterm-shortcut-{}", std::process::id());
        let part = dir.join(own);
        let done = self.put(&part).and_then(|()| {
            if matches!(self, Made::Folder(_)) && at.symlink_metadata().is_ok() {
                return Err(io::ErrorKind::AlreadyExists.into());
            }
            std::fs::rename(&part, at)
        });
        if done.is_err() {
            let _ = match self {
                Made::File { .. } => std::fs::remove_file(&part),
                Made::Folder(_) => std::fs::remove_dir_all(&part),
            };
        }
        done
    }

    fn put(&self, part: &Path) -> io::Result<()> {
        match self {
            Made::File { bytes, executable } => new_file(part, bytes, *executable),
            Made::Folder(files) => {
                std::fs::create_dir(part)?;
                for (name, bytes, executable) in files {
                    let file = part.join(name);
                    if let Some(d) = file.parent() {
                        std::fs::create_dir_all(d)?;
                    }
                    new_file(&file, bytes, *executable)?;
                }
                Ok(())
            }
        }
    }
}

fn new_file(at: &Path, bytes: &[u8], executable: bool) -> io::Result<()> {
    use std::io::Write as _;
    let mut open = std::fs::OpenOptions::new();
    open.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        open.mode(if executable { 0o755 } else { 0o644 });
    }
    #[cfg(not(unix))]
    let _ = executable;
    let mut f = open.open(at)?;
    f.write_all(bytes)?;
    f.sync_all()
}

/// One argument as `CommandLineToArgvW` and the C runtime read it.
fn windows_arg(a: &str) -> String {
    if !a.is_empty() && !a.contains([' ', '\t', '"']) {
        return a.to_owned();
    }
    let mut out = String::from('"');
    let mut slashes = 0;
    for ch in a.chars() {
        match ch {
            '\\' => slashes += 1,
            '"' => {
                out.extend(std::iter::repeat_n('\\', slashes * 2 + 1));
                slashes = 0;
                out.push('"');
            }
            _ => {
                out.extend(std::iter::repeat_n('\\', slashes));
                slashes = 0;
                out.push(ch);
            }
        }
    }
    out.extend(std::iter::repeat_n('\\', slashes * 2));
    out.push('"');
    out
}

/// `w` as one word of the value of `Exec=`: both rules of the file format at once.
pub fn exec_value(w: &str) -> String {
    entry_value(&exec_word(w))
}

/// One word of an `Exec` line: always in double quotes, `%` doubled (it starts a field code).
fn exec_word(w: &str) -> String {
    let mut out = String::from('"');
    for ch in w.chars() {
        match ch {
            '"' | '`' | '$' | '\\' => out.extend(['\\', ch]),
            '%' => out.push_str("%%"),
            _ => out.push(ch),
        }
    }
    out.push('"');
    out
}

/// A value of a desktop entry: backslashes doubled, a space at the start kept.
fn entry_value(v: &str) -> String {
    let v = v.replace('\\', r"\\");
    match v.strip_prefix(' ') {
        Some(rest) => format!(r"\s{rest}"),
        None => v,
    }
}

fn xml(t: &str) -> String {
    t.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shortcut(program: &str, args: &[&str]) -> Shortcut {
        Shortcut {
            name: "web 1 & co".into(),
            program: program.into(),
            args: args.iter().map(|a| a.to_string()).collect(),
            icon: None,
        }
    }

    fn text(m: Made) -> String {
        match m {
            Made::File { bytes, .. } => String::from_utf8(bytes).expect("text"),
            Made::Folder(f) => f
                .into_iter()
                .map(|(_, b, _)| String::from_utf8(b).expect("text"))
                .collect(),
        }
    }

    #[test]
    fn a_linux_entry_can_hold_any_name() {
        let s = shortcut(
            "/opt/My Xterm/myxterm",
            &["--session=a \"b\" $(x) 100% \\ `y`"],
        );
        let t = text(s.make(Os::Linux).expect("made"));
        assert!(t.contains("\nName=web 1 & co\n"), "{t}");
        let exec = t.lines().find(|l| l.starts_with("Exec=")).expect("exec");
        assert_eq!(
            exec,
            r#"Exec="/opt/My Xterm/myxterm" "--session=a \\"b\\" \\$(x) 100%% \\\\ \\`y\\`""#
        );
        assert_eq!(t.lines().count(), 6);
    }

    #[test]
    fn windows_arguments_are_quoted_as_programs_read_them() {
        for (a, q) in [
            ("--session=id:1", "--session=id:1"),
            ("a b", "\"a b\""),
            ("", "\"\""),
            ("a\"b", "\"a\\\"b\""),
            ("c:\\x y\\", "\"c:\\x y\\\\\""),
            ("a\\\"b", "\"a\\\\\\\"b\""),
        ] {
            assert_eq!(windows_arg(a), q);
        }
    }

    #[test]
    fn what_a_shortcut_cant_hold_is_refused() {
        let no = |s: Shortcut, os| s.make(os).expect_err("refused");
        assert_eq!(no(shortcut("myxterm", &[]), Os::Linux), Refused::Program);
        assert_eq!(no(shortcut("/bin/x", &[]), Os::Windows), Refused::Program);
        assert_eq!(
            no(shortcut("/bin/x", &["a\nExec=y"]), Os::Linux),
            Refused::Control
        );
        assert_eq!(no(shortcut("/bin/x", &["a\r"]), Os::Mac), Refused::Control);
        let long = "x".repeat(LONGEST + 1);
        assert_eq!(
            no(shortcut("C:\\x.exe", &[&long]), Os::Windows),
            Refused::TooLong
        );
    }

    /// The script is run by a real shell: every argument arrives as it was given.
    #[cfg(unix)]
    #[test]
    fn a_mac_shortcut_passes_its_arguments_unchanged() {
        let dir = tempfile::tempdir().expect("dir");
        let given = ["it's $(id) `id` \\ \"q\"", "--session=id:a b"];
        let s = shortcut("/usr/bin/printf", &["%s|%s", given[0], given[1]]);
        let at = dir.path().join("web.app");
        let made = s.make(Os::Mac).expect("made");
        made.write(&at).expect("written");
        let out = std::process::Command::new(at.join("Contents/MacOS/start"))
            .output()
            .expect("runs");
        assert_eq!(String::from_utf8_lossy(&out.stdout), given.join("|"));
        let plist = std::fs::read_to_string(at.join("Contents/Info.plist")).expect("plist");
        assert!(plist.contains("<string>web 1 &amp; co</string>"), "{plist}");
        // A folder that is there is never replaced, and nothing is left beside it.
        let e = made.write(&at).expect_err("exists");
        assert_eq!(e.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read_dir(dir.path()).expect("dir").count(), 1);
    }

    #[test]
    fn a_file_is_replaced_and_may_be_started() {
        let dir = tempfile::tempdir().expect("dir");
        let at = dir.path().join("web.desktop");
        std::fs::write(&at, "old").expect("old");
        let made = shortcut("/bin/x", &[]).make(Os::Linux).expect("made");
        made.write(&at).expect("written");
        assert!(
            std::fs::read_to_string(&at)
                .expect("read")
                .contains("Exec=\"/bin/x\"")
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = at.metadata().expect("meta").permissions().mode();
            assert_eq!(mode & 0o111, 0o111);
        }
    }
}
