//! Local shell profiles (TERM-111): detection per OS and the command a profile runs.
//!
//! - macOS / Linux: every executable listed in `/etc/shells`, plus zsh, bash, fish, nushell and pwsh found on `PATH`
//!   or in the usual install directories (Homebrew shells are often missing from `/etc/shells`).
//! - Windows: PowerShell 7, Windows PowerShell 5, cmd, Git Bash, MSYS2 and Cygwin in their usual locations, and the
//!   installed WSL distributions (`wsl.exe -l -q`, UTF-16LE output), opened as `wsl.exe -d <name>`. MyXterm's own Unix shell
//!   (TOOL-105) is saved as a word, [`myxterm_unix_shell::SAVED_AS`], and checked against its SHA-256 before each start.
//!
//! Detection runs off the UI thread, on demand (when the session editor shows a Local shell session), never at
//! startup. Everything is passed as structured arguments; a saved shell is re-checked when the session opens.

use myxterm_l10n::tr;
use myxterm_unix_shell::{HISTORY_FILE, HISTORY_VARIABLE, Refusal, SAVED_AS};
use std::path::{Path, PathBuf};

/// One detected shell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    /// Chip label: "zsh", "PowerShell 7", "Git Bash", "WSL · Ubuntu".
    pub name: String,
    /// Absolute path of the program (for WSL: `wsl.exe`), or [`SAVED_AS`].
    pub path: String,
    /// Set for WSL distributions.
    pub wsl_distro: Option<String>,
}

/// Shell paths listed in an `/etc/shells` text: absolute, comments and blank lines skipped, duplicates dropped.
/// Not compiled on Windows (no `/etc/shells` there), except for its tests.
#[cfg(any(not(windows), test))]
pub fn parse_etc_shells(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or("").trim();
        if line.starts_with('/')
            && !line.chars().any(char::is_control)
            && !out.iter().any(|s| s == line)
        {
            out.push(line.to_string());
        }
    }
    out
}

/// Whether `name` is a valid WSL distribution name (WSL itself allows letters, digits, `.`, `-` and `_`).
pub fn valid_wsl_distro(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && !name.starts_with('-')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
}

/// Distribution names from `wsl.exe -l -q`: UTF-16LE (BOM optional), CRLF-separated, NULs and blanks dropped. A
/// message instead of a list (no distributions installed, WSL not enabled) yields nothing because it fails
/// [`valid_wsl_distro`]. Older WSL builds print UTF-8; that is accepted too.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn parse_wsl_list(bytes: &[u8]) -> Vec<String> {
    let looks_utf16 = bytes.len() >= 2 && (bytes.starts_with(&[0xFF, 0xFE]) || bytes[1] == 0);
    let text = if looks_utf16 {
        let units: Vec<u16> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .collect();
        String::from_utf16_lossy(&units)
    } else {
        String::from_utf8_lossy(bytes).into_owned()
    };
    let mut out: Vec<String> = Vec::new();
    for line in text.trim_start_matches('\u{feff}').lines() {
        let name = line.replace('\0', "");
        let name = name.trim();
        if valid_wsl_distro(name) && !out.iter().any(|d| d == name) {
            out.push(name.to_string());
        }
    }
    out
}

fn file_stem(path: &str) -> String {
    let base = path.rsplit(['/', '\\']).next().unwrap_or(path);
    let lower = base.to_ascii_lowercase();
    lower.strip_suffix(".exe").unwrap_or(&lower).to_string()
}

/// Arguments for a shell, decided by its file name: Unix shells start as login shells (profile and `PATH` load, like
/// Terminal.app); PowerShell without the banner; Git Bash / MSYS2 / Cygwin bash as interactive login shells. An
/// unknown program gets no arguments.
pub fn shell_args(path: &str, windows: bool) -> Vec<String> {
    let stem = file_stem(path);
    let v = |a: &[&str]| a.iter().map(|s| s.to_string()).collect();
    match stem.as_str() {
        "pwsh" | "powershell" => v(&["-NoLogo"]),
        "cmd" | "wsl" => Vec::new(),
        "bash" if windows => v(&["--login", "-i"]),
        "bash" | "rbash" | "zsh" | "fish" | "nu" | "ksh" | "ksh93" | "rksh" | "mksh" | "sh"
        | "dash" | "tcsh" | "csh" | "elvish" | "xonsh" => {
            if windows {
                Vec::new()
            } else {
                v(&["-l"])
            }
        }
        _ => Vec::new(),
    }
}

/// Short display name of a shell path: "fish", "PowerShell 7", "Git Bash".
pub fn display_name(path: &str) -> String {
    if path == SAVED_AS {
        return tr!("Unix shell").into();
    }
    let lower = path.to_ascii_lowercase().replace('/', "\\");
    if lower.ends_with("\\git\\bin\\bash.exe") || lower.ends_with("\\git\\usr\\bin\\bash.exe") {
        return "Git Bash".into(); // l10n: not-ui product name
    }
    if lower.contains("\\msys64\\") {
        return "MSYS2".into(); // l10n: not-ui product name
    }
    if lower.contains("\\cygwin") {
        return "Cygwin".into(); // l10n: not-ui product name
    }
    match file_stem(path).as_str() {
        "pwsh" => "PowerShell 7".into(),
        "powershell" => "Windows PowerShell".into(), // l10n: not-ui product name
        "nu" => "nushell".into(),
        s => s.to_string(),
    }
}

/// The folder with MyXterm's own program, and its Unix shell on Windows.
fn own_folder() -> Option<PathBuf> {
    Some(std::env::current_exe().ok()?.parent()?.to_path_buf())
}

/// The built-in Unix shell, checked, or why it can't be opened, in user words.
fn unix_shell() -> Result<PathBuf, String> {
    own_folder()
        .map_or(Err(Refusal::Missing), |dir| {
            myxterm_unix_shell::checked(&dir)
        })
        .map_err(|why| refusal(&why, cfg!(windows)))
}

/// Whether [`session_command`] would read the whole Unix shell first (23 MB, once): [`read_unix_shell`] does it off the UI
/// thread.
pub fn unix_shell_unread(e: &myxterm_sessions::Entry) -> bool {
    e.kind == myxterm_sessions::Kind::Local
        && e.wsl_distro.is_none()
        && e.shell.as_deref() == Some(SAVED_AS)
        && own_folder().is_some_and(|dir| myxterm_unix_shell::unread(&dir))
}

/// Checks the Unix shell beside MyXterm, so that the next [`session_command`] has the answer at once. Blocking.
pub fn read_unix_shell() {
    let _ = unix_shell();
}

fn refusal(why: &Refusal, windows: bool) -> String {
    match why {
        Refusal::Missing if !windows => {
            tr!("MyXterm's built-in Unix shell is only available on Windows").into()
        }
        Refusal::Missing => {
            tr!("the Unix shell isn't beside MyXterm; install MyXterm again to get it").into()
        }
        Refusal::Another => tr!(
            "the Unix shell beside MyXterm belongs to another version; install MyXterm again to get the right one"
        )
        .into(),
        Refusal::Unreadable(error) => tr!(
            "the Unix shell beside MyXterm can't be read ({error})",
            error = error
        ),
    }
}

/// The command a local session runs: program, arguments, display name. Errors say what's wrong in user words.
pub fn command_for(
    shell: Option<&str>,
    wsl_distro: Option<&str>,
    windows: bool,
    wsl_exe: Option<&Path>,
    is_program: &dyn Fn(&Path) -> bool,
) -> Result<Option<(String, Vec<String>, String)>, String> {
    if let Some(d) = wsl_distro {
        if !windows {
            return Err(tr!("WSL distributions are only available on Windows").into());
        }
        if !valid_wsl_distro(d) {
            return Err(tr!("invalid WSL distribution name `{d}`", d = d));
        }
        let wsl = wsl_exe
            .filter(|p| is_program(p))
            .ok_or(tr!("wsl.exe wasn't found: WSL isn't installed on this PC"))?;
        return Ok(Some((
            wsl.to_string_lossy().into_owned(),
            vec!["-d".into(), d.to_string()],
            format!("WSL {d}"),
        )));
    }
    let Some(path) = shell else {
        return Ok(None);
    };
    let p = Path::new(path);
    if !p.is_absolute() || path.chars().any(char::is_control) {
        return Err(tr!("shell `{path}` isn't an absolute path", path = path));
    }
    if !is_program(p) {
        return Err(tr!("{path} isn't an executable any more", path = path));
    }
    Ok(Some((
        path.to_string(),
        shell_args(path, windows),
        display_name(path),
    )))
}

/// The terminal command of a saved Local shell session: program and arguments, start directory, display name, and
/// a notice when the saved shell is gone and the platform default runs instead (TERM-111 acceptance 3).
pub fn session_command(
    e: &myxterm_sessions::Entry,
) -> (myxterm_terminal::Command, String, Option<String>) {
    let home = crate::platform::home_dir();
    let dir = e
        .working_dir
        .as_deref()
        .map(|d| match (d.strip_prefix("~/"), &home) {
            (Some(rest), Some(h)) => h.join(rest),
            _ if d == "~" => home.clone().unwrap_or_else(|| PathBuf::from(d)),
            _ => PathBuf::from(d),
        });
    let (dprog, dargs, dname) = crate::platform::local_shell();
    let mut env = local_term_env(e, cfg!(windows));
    let found = if e.wsl_distro.is_none() && e.shell.as_deref() == Some(SAVED_AS) {
        unix_shell().map(|own| {
            if let Some(dir) = myxterm_sessions::data_dir() {
                let file = dir.join(HISTORY_FILE).to_string_lossy().into_owned();
                env.push((HISTORY_VARIABLE.into(), file));
            }
            let path = own.to_string_lossy().into_owned();
            Some((path, Vec::new(), display_name(SAVED_AS)))
        })
    } else {
        let wsl = wsl_exe();
        command_for(
            e.shell.as_deref(),
            e.wsl_distro.as_deref(),
            cfg!(windows),
            wsl.as_deref(),
            &crate::platform::is_executable,
        )
    };
    let (program, mut args, name, notice) = match found {
        Ok(Some((p, a, n))) => (p, a, n, None),
        Ok(None) => (dprog, dargs, dname, None),
        Err(m) => {
            let notice = tr!(
                "\"{name}\": {m}; opened {dname} instead.",
                name = e.name,
                m = m,
                dname = dname
            );
            (dprog, dargs, dname, Some(notice))
        }
    };
    let is_wsl = e.wsl_distro.is_some() && notice.is_none();
    let working_directory = if is_wsl {
        // WSL takes a Linux start directory through `--cd`: `~` or an absolute Linux path.
        if let Some(d) = e
            .working_dir
            .as_deref()
            .filter(|d| *d == "~" || d.starts_with('/'))
        {
            args.extend(["--cd".to_string(), d.to_string()]);
        }
        None
    } else {
        dir.or(home)
    };
    (
        myxterm_terminal::Command {
            program: Some(program),
            args,
            working_directory,
            env,
        },
        name,
        notice,
    )
}

/// The `TERM` a saved local shell session sets (TERM-126). Nothing on Windows, where cmd, PowerShell and WSL (by
/// default) never see it, and nothing for the default or a hand-edited invalid value (the PTY default applies).
fn local_term_env(e: &myxterm_sessions::Entry, windows: bool) -> Vec<(String, String)> {
    match e.term_type() {
        Ok(t) if !windows && t != myxterm_sessions::DEFAULT_TERM => {
            vec![("TERM".to_string(), t.to_string())]
        }
        _ => Vec::new(),
    }
}

/// Detects this machine's shells (blocking: run it off the UI thread).
pub fn detect() -> Vec<Profile> {
    let mut out: Vec<Profile> = Vec::new();
    let mut add = |path: PathBuf, name: Option<String>| {
        let s = path.to_string_lossy().into_owned();
        let dup = out
            .iter()
            .any(|p| p.wsl_distro.is_none() && same_shell(Path::new(&p.path), &path));
        if !dup && crate::platform::is_executable(&path) {
            out.push(Profile {
                name: name.unwrap_or_else(|| display_name(&s)),
                path: s,
                wsl_distro: None,
            });
        }
    };
    #[cfg(not(windows))]
    {
        if let Ok(text) = std::fs::read_to_string("/etc/shells") {
            for s in parse_etc_shells(&text) {
                add(PathBuf::from(s), None);
            }
        }
        for name in ["zsh", "bash", "fish", "nu", "pwsh"] {
            if let Some(p) = crate::platform::find_program(name) {
                add(p, None);
            }
        }
    }
    #[cfg(windows)]
    {
        let pf = crate::platform::program_files();
        let sys = crate::platform::system32();
        let mut candidates: Vec<(PathBuf, Option<&str>)> = Vec::new();
        for d in &pf {
            candidates.push((d.join("PowerShell\\7\\pwsh.exe"), None));
        }
        if let Some(p) = crate::platform::find_program("pwsh") {
            candidates.push((p, None));
        }
        if let Some(s) = &sys {
            candidates.push((s.join("WindowsPowerShell\\v1.0\\powershell.exe"), None));
            candidates.push((s.join("cmd.exe"), None));
        }
        for d in &pf {
            candidates.push((d.join("Git\\bin\\bash.exe"), None));
        }
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            candidates.push((
                PathBuf::from(local).join("Programs\\Git\\bin\\bash.exe"),
                None,
            ));
        }
        candidates.push((PathBuf::from("C:\\msys64\\usr\\bin\\bash.exe"), None));
        candidates.push((PathBuf::from("C:\\cygwin64\\bin\\bash.exe"), None));
        for (p, n) in candidates {
            add(p, n.map(str::to_string));
        }
        if own_folder().is_some_and(|dir| myxterm_unix_shell::installed(&dir)) {
            // Who chooses it gets it at once in every tab of the session.
            read_unix_shell();
            out.push(Profile {
                name: tr!(ctx = "shell list", "Unix shell (built in)").into(),
                path: SAVED_AS.into(),
                wsl_distro: None,
            });
        }
        if let Some(wsl) = sys.map(|s| s.join("wsl.exe")).filter(|p| p.is_file()) {
            for d in wsl_distros(&wsl) {
                out.push(Profile {
                    name: format!("WSL · {d}"),
                    path: wsl.to_string_lossy().into_owned(),
                    wsl_distro: Some(d),
                });
            }
        }
    }
    name_twins(&mut out);
    out
}

/// The same program under the same name (`/bin/zsh` and `/usr/bin/zsh` where `/bin` is a link) is one shell. Another
/// name is another shell, even for the same program (issue #456): a shell looks at the name it is started with
/// (`rksh` is the restricted ksh, `tcsh` started as `csh` reads other files).
fn same_shell(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    a.file_name() == b.file_name()
        && std::fs::canonicalize(a)
            .ok()
            .is_some_and(|c| std::fs::canonicalize(b).ok() == Some(c))
}

/// Two different programs with one name (the system's bash and Homebrew's) show their paths, to tell them apart.
fn name_twins(found: &mut [Profile]) {
    let names: Vec<String> = found.iter().map(|p| p.name.clone()).collect();
    for p in found.iter_mut().filter(|p| p.wsl_distro.is_none()) {
        if names.iter().filter(|n| **n == p.name).count() > 1 {
            p.name = format!("{} · {}", p.name, p.path);
        }
    }
}

/// Runs `wsl.exe -l -q` (no window, bounded output) and parses its list.
#[cfg(windows)]
fn wsl_distros(wsl: &Path) -> Vec<String> {
    use myxterm_spawn_lock::SpawnAlone as _;
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let out = std::process::Command::new(wsl)
        .args(["-l", "-q"])
        .env_remove("BW_SESSION")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn_alone()
        .and_then(std::process::Child::wait_with_output);
    match out {
        Ok(o) if o.status.success() && o.stdout.len() <= 64 * 1024 => parse_wsl_list(&o.stdout),
        _ => Vec::new(),
    }
}

/// `System32\wsl.exe` (Windows).
pub fn wsl_exe() -> Option<PathBuf> {
    crate::platform::system32().map(|s| s.join("wsl.exe"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// TERM-126: a local shell session's terminal type becomes its TERM outside Windows; the default and Windows
    /// shells add nothing, and an invalid hand-edited value never reaches the environment.
    #[test]
    fn local_sessions_set_their_terminal_type_outside_windows() {
        let mut e = myxterm_sessions::entry("here", "", None, None);
        e.kind = myxterm_sessions::Kind::Local;
        assert!(local_term_env(&e, false).is_empty());
        e.term = Some("vt220".into());
        assert_eq!(
            local_term_env(&e, false),
            [("TERM".to_string(), "vt220".to_string())]
        );
        assert!(local_term_env(&e, true).is_empty());
        e.term = Some("vt220\nPATH=/tmp".into());
        assert!(local_term_env(&e, false).is_empty());
    }

    #[test]
    fn etc_shells_sample() {
        let text = "# List of acceptable shells for chpass(1).\n#\n/bin/bash\n/bin/csh\n\n/bin/zsh   # default\n/opt/homebrew/bin/fish\n/bin/zsh\nnot-absolute\n";
        assert_eq!(
            parse_etc_shells(text),
            [
                "/bin/bash",
                "/bin/csh",
                "/bin/zsh",
                "/opt/homebrew/bin/fish"
            ]
        );
        assert!(parse_etc_shells("").is_empty());
    }

    fn utf16(s: &str, bom: bool) -> Vec<u8> {
        let mut b: Vec<u8> = if bom { vec![0xFF, 0xFE] } else { Vec::new() };
        for u in s.encode_utf16() {
            b.extend(u.to_le_bytes());
        }
        b
    }

    #[test]
    fn wsl_list_sample_utf16le() {
        let sample = utf16(
            "Ubuntu-24.04\r\ndocker-desktop\r\nkali-linux\r\n\r\n",
            false,
        );
        assert_eq!(
            parse_wsl_list(&sample),
            ["Ubuntu-24.04", "docker-desktop", "kali-linux"]
        );
        assert_eq!(parse_wsl_list(&utf16("Debian\r\n", true)), ["Debian"]);
        // The "no distributions" message is a sentence, not a name.
        let msg = utf16(
            "Windows Subsystem for Linux has no installed distributions.\r\n",
            false,
        );
        assert!(parse_wsl_list(&msg).is_empty());
        assert_eq!(
            parse_wsl_list(b"Ubuntu\nUbuntu\n"),
            ["Ubuntu"],
            "UTF-8 and duplicates"
        );
        assert!(parse_wsl_list(&utf16("-d\r\n", false)).is_empty());
        assert!(parse_wsl_list(&[0xFF]).is_empty());
    }

    #[test]
    fn shell_args_by_name() {
        assert_eq!(shell_args("/bin/zsh", false), ["-l"]);
        assert_eq!(shell_args("/opt/homebrew/bin/fish", false), ["-l"]);
        assert_eq!(shell_args("/usr/local/bin/pwsh", false), ["-NoLogo"]);
        assert!(shell_args("/usr/bin/python3", false).is_empty());
        assert_eq!(
            shell_args("C:\\Program Files\\Git\\bin\\bash.exe", true),
            ["--login", "-i"]
        );
        assert!(shell_args("C:\\Windows\\System32\\cmd.exe", true).is_empty());
        assert_eq!(
            display_name("C:\\Program Files\\Git\\bin\\bash.exe"),
            "Git Bash"
        );
        assert_eq!(
            display_name("C:\\Program Files\\PowerShell\\7\\pwsh.exe"),
            "PowerShell 7"
        );
        assert_eq!(display_name("/opt/homebrew/bin/nu"), "nushell");
    }

    #[test]
    fn command_for_validates_at_open_time() {
        let yes = |_: &Path| true;
        let no = |_: &Path| false;
        assert_eq!(command_for(None, None, false, None, &yes), Ok(None));
        // `/bin/zsh` is an absolute path on Unix only; on Windows it is refused like any relative path.
        if cfg!(windows) {
            assert!(command_for(Some("/bin/zsh"), None, false, None, &yes).is_err());
        } else {
            let (p, a, n) = command_for(Some("/bin/zsh"), None, false, None, &yes)
                .expect("ok")
                .expect("some");
            assert_eq!(
                (p.as_str(), a, n.as_str()),
                ("/bin/zsh", vec!["-l".to_string()], "zsh")
            );
        }
        assert!(command_for(Some("/gone/fish"), None, false, None, &no).is_err());
        assert!(
            command_for(Some("fish"), None, false, None, &yes).is_err(),
            "relative"
        );
        // WSL: Windows only, valid names only, wsl.exe must exist.
        let wsl = PathBuf::from("C:\\Windows\\System32\\wsl.exe");
        let (p, a, _) = command_for(None, Some("Ubuntu"), true, Some(&wsl), &yes)
            .expect("ok")
            .expect("some");
        assert_eq!(p, wsl.to_string_lossy());
        assert_eq!(a, ["-d", "Ubuntu"]);
        assert!(command_for(None, Some("Ubuntu"), false, Some(&wsl), &yes).is_err());
        assert!(command_for(None, Some("-e rm"), true, Some(&wsl), &yes).is_err());
        assert!(command_for(None, Some("Ubuntu"), true, Some(&wsl), &no).is_err());
    }

    /// Issue #456 (RHEL 8): `csh` is a link to `tcsh` and `rksh` to the ksh binary. Each is a shell of its own; only the
    /// same name for the same program (`/bin` as a link to `/usr/bin`) is shown once.
    #[cfg(unix)]
    #[test]
    fn a_link_with_another_name_is_a_shell_of_its_own() {
        use std::os::unix::fs::symlink;
        let dir = std::env::temp_dir().join(format!("myxterm-shells-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let usr = dir.join("usr-bin");
        std::fs::create_dir_all(&usr).expect("usr");
        for f in ["tcsh", "ksh93"] {
            std::fs::write(usr.join(f), "").expect("program");
        }
        symlink(usr.join("tcsh"), usr.join("csh")).expect("csh");
        symlink(usr.join("ksh93"), usr.join("ksh")).expect("ksh");
        symlink(usr.join("ksh93"), usr.join("rksh")).expect("rksh");
        let bin = dir.join("bin");
        symlink(&usr, &bin).expect("bin");
        assert!(!same_shell(&usr.join("tcsh"), &usr.join("csh")));
        assert!(!same_shell(&usr.join("ksh"), &usr.join("rksh")));
        assert!(same_shell(&usr.join("csh"), &bin.join("csh")));
        assert!(!same_shell(&usr.join("gone"), &bin.join("gone")));
        for f in ["rksh", "ksh93", "rbash"] {
            assert_eq!(shell_args(&format!("/usr/bin/{f}"), false), ["-l"]);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn two_programs_with_one_name_show_their_paths() {
        let shell = |path: &str| Profile {
            name: display_name(path),
            path: path.into(),
            wsl_distro: None,
        };
        let mut v = vec![
            shell("/bin/bash"),
            shell("/bin/zsh"),
            shell("/opt/homebrew/bin/bash"),
        ];
        name_twins(&mut v);
        let names: Vec<&str> = v.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(
            names,
            ["bash · /bin/bash", "zsh", "bash · /opt/homebrew/bin/bash"]
        );
    }

    #[test]
    fn detection_finds_at_least_one_shell_here() {
        // Every CI image (macOS, Linux, Windows) has at least one shell.
        let found = detect();
        assert!(!found.is_empty());
        assert!(
            found
                .iter()
                .all(|p| !p.name.is_empty() && Path::new(&p.path).is_absolute())
        );
    }

    #[test]
    fn a_missing_unix_shell_opens_the_usual_one_and_says_so() {
        let e = myxterm_sessions::Entry {
            name: "tools".into(),
            kind: myxterm_sessions::Kind::Local,
            shell: Some(SAVED_AS.into()),
            ..Default::default()
        };
        // Nothing to read first, so it opens at once.
        assert!(!unix_shell_unread(&e));
        let (cmd, name, notice) = session_command(&e);
        let (program, args, usual) = crate::platform::local_shell();
        assert_eq!((cmd.program, cmd.args, name), (Some(program), args, usual));
        assert!(cmd.env.iter().all(|(k, _)| k != HISTORY_VARIABLE));
        let notice = notice.expect("a notice");
        assert!(
            notice.contains(&refusal(&Refusal::Missing, cfg!(windows))),
            "{notice}"
        );
    }
}
