//! `myxterm --self-check [--keep] [--registry-probe] [--x-server]`: a launch diagnostic with no window (ADR-0012).
//! The MSIX job in `.github/workflows/release-build.yml` runs it through the app execution alias of the installed, test-signed
//! package, so every check below runs with the package's identity, from `C:\Program Files\WindowsApps\…`:
//!
//! - the executable path the app uses for its helpers is the real one, inside the package folder;
//! - that path is accepted as a system-OpenSSH `ProxyCommand` program (`--proxy-connect` / `--proxy-exec`);
//! - the app can start itself again (`--version`), and through `--proxy-exec` (decode, then start with no shell);
//! - the RDP helper next to it starts (run without `--engine` it refuses with exit code 2, which proves the launch);
//! - the helper that shares this screen, where the package has one: it answers MyXterm's first word, and shares nothing;
//! - Windows only, with `--x-server`: MyXterm's X server lies next to it, starts in its cage, lets a made-up program in and
//!   leaves no container behind. It opens no window, but needs a visible desktop: over ssh this check fails. Only when asked,
//!   because the server is off until somebody switches it on;
//! - the config and cache folders from `myxterm-paths` can be written and read back;
//! - Windows only: Credential Manager stores, returns and deletes a test entry (`org.myxterm.MyXterm/myxterm-self-check`);
//! - Windows only, with `--registry-probe`: a child process (`reg.exe`, the way a shell in a tab would) writes
//!   `HKCU\Software\MyXtermSelfCheck` (value `probe`), so the job can check from outside the package whether a child's
//!   registry write reached the real registry (MSIX registry write virtualization), and `cmd.exe` writes the file
//!   [`CHILD_FILE`] straight into `%APPDATA%`, outside the app's own excluded folder, so the job can check that a
//!   shell's new files there reach the real folder and survive an uninstall (MSIX file-system write virtualization).
//!
//! It **writes**: the two test files, the test credential and (with `--registry-probe`) the test key. It never
//! overwrites: if any of them already exists (an earlier `--keep` run) that check fails and the thing is left alone.
//! `--keep` leaves them in place, so the job can see from outside the package where they landed and that uninstalling
//! keeps them; without it they are removed again. Nothing here reads a session, a setting or a secret of the user's,
//! and nothing is sent over the network.

use myxterm_spawn_lock::{RunElsewhere as _, SpawnAlone as _};
use std::io::Write as _;
use std::path::Path;
use std::process::{Command, Stdio};

/// The test file written into the config and cache folders.
pub const FILE: &str = "self-check.txt";
/// The Credential Manager entry id (stored as `<service>/<id>`).
pub const CREDENTIAL_ID: &str = "myxterm-self-check";
/// The registry key a child process writes with `--registry-probe` (under HKCU).
pub const REGISTRY_KEY: &str = r"HKCU\Software\MyXtermSelfCheck";
/// The file a child process creates in `%APPDATA%` with `--registry-probe` (outside `%APPDATA%\MyXterm`).
pub const CHILD_FILE: &str = "MyXtermSelfCheckChild.txt";

/// The options `--self-check` takes.
#[derive(Debug, Default, PartialEq, Eq)]
struct Options {
    keep: bool,
    registry_probe: bool,
    x_server: bool,
}

fn parse(args: &[String]) -> Option<Options> {
    let mut o = Options::default();
    for a in args {
        match a.as_str() {
            "--keep" if !o.keep => o.keep = true,
            "--registry-probe" if !o.registry_probe => o.registry_probe = true,
            "--x-server" if !o.x_server => o.x_server = true,
            _ => return None,
        }
    }
    Some(o)
}
const CONTENT: &[u8] = b"MyXterm self-check: safe to delete\n";

#[derive(Default)]
struct Report {
    failed: usize,
}

impl Report {
    fn check(&mut self, what: &str, r: Result<String, String>) {
        match r {
            Ok(detail) => println!("ok   {what}: {detail}"),
            Err(why) => {
                self.failed += 1;
                println!("FAIL {what}: {why}");
            }
        }
    }
}

/// Runs every check; the exit code is 0 only when all of them pass.
pub fn main(args: &[String]) -> i32 {
    let Some(Options {
        keep,
        registry_probe,
        x_server,
    }) = parse(args)
    else {
        // l10n: not-ui command-line diagnostic output that the release job reads: English in every language
        eprintln!("usage: myxterm --self-check [--keep] [--registry-probe] [--x-server]");
        return 2;
    };
    let mut r = Report::default();
    println!(
        "{} {} ({})",
        crate::about::NAME,
        crate::about::version(),
        crate::about::commit()
    );
    let exe = match std::env::current_exe() {
        Ok(e) => e,
        Err(e) => {
            println!("FAIL exe: {e}");
            return 1;
        }
    };
    println!("exe: {}", exe.display());
    match myxterm_package_identity::current() {
        Some(p) => {
            println!("package: {}", p.display_name());
            println!(
                // l10n: not-ui command-line diagnostic output that the release job reads: English in every language
                "package family: {}",
                p.family_name.as_deref().unwrap_or("-")
            );
            let dir = p.install_dir.as_deref();
            println!(
                // l10n: not-ui command-line diagnostic output that the release job reads: English in every language
                "package folder: {}",
                dir.map_or_else(|| "-".into(), |d| d.display().to_string())
            );
            r.check(
                // l10n: not-ui command-line diagnostic output that the release job reads: English in every language
                "exe is the package's own file",
                match dir {
                    // l10n: not-ui command-line diagnostic output that the release job reads: English in every language
                    Some(d) if inside(&exe, d) => Ok("helpers are found next to it".to_string()),
                    Some(d) => Err(format!(
                        // l10n: not-ui command-line diagnostic output that the release job reads: English in every language
                        "{} is not inside {}: helpers would be looked for in the wrong folder",
                        exe.display(),
                        d.display()
                    )),
                    // l10n: not-ui command-line diagnostic output that the release job reads: English in every language
                    None => Err("Windows did not say where the package is installed".into()),
                },
            );
        }
        None => println!("package: -"),
    }
    println!(
        "store: {}",
        if myxterm_paths::is_store_build() {
            "yes"
        } else {
            "no"
        }
    );
    if let Some(offer) = crate::admin_launch::current() {
        let offer = offer.row().map_or_else(|why| why, |()| "offered"); // l10n: not-ui read by the release job
        println!("administrator shell: {offer}"); // l10n: not-ui read by the release job
    }
    println!("data: {}", myxterm_paths::layout().summary());

    if crate::edition::STORE {
        // The Mac App Store edition: nothing here starts itself or another program for a connection.
        r.check("sandbox", sandbox());
        // l10n: not-ui command-line diagnostic output that the release job reads: English in every language
        r.check("other programs", no_other_program());
        r.check("VNC helper", engine(myxterm_vnc::engine_path()));
        // Asked only: nothing is written to a keychain.
        #[cfg(target_os = "macos")]
        r.check("keychain", Ok(myxterm_vault::keychain_place().into()));
    } else {
        // l10n: not-ui command-line diagnostic output that the release job reads: English in every language
        r.check("ProxyCommand program", crate::connect::quote_program(&exe));
        // l10n: not-ui command-line diagnostic output that the release job reads: English in every language
        r.check("relaunch (--version)", own_version(&exe, &[]));
        // l10n: not-ui command-line diagnostic output that the release job reads: English in every language
        r.check("relaunch through --proxy-exec", proxy_exec(&exe));
    }
    r.check("RDP helper", engine(myxterm_rdp::engine_path()));
    if cfg!(windows) {
        match unix_shell(&exe) {
            Some(it) => r.check("Unix shell", it), // l10n: not-ui read by the release job
            None => println!("Unix shell: none"),  // l10n: not-ui read by the release job
        }
    }
    match screen_helper(&exe) {
        Some(it) => r.check("screen sharing", it), // l10n: not-ui read by the release job
        None => println!("screen sharing: none"),  // l10n: not-ui read by the release job
    }
    if x_server {
        // l10n: not-ui command-line diagnostic output that the release job reads: English in every language
        const NONE: &str = "there is none beside this MyXterm";
        let x = crate::own_x::self_check().unwrap_or(Err(NONE.into()));
        // l10n: not-ui command-line diagnostic output that the release job reads: English in every language
        let x = x.map(|()| "starts in its cage, lets a program in, leaves nothing".into());
        // l10n: not-ui command-line diagnostic output that the release job reads: English in every language
        r.check("X server", x);
    }
    let l = myxterm_paths::layout();
    for (what, dir) in [
        // l10n: not-ui command-line diagnostic output that the release job reads: English in every language
        ("config folder", l.config_dir()),
        // l10n: not-ui command-line diagnostic output that the release job reads: English in every language
        ("cache folder", l.cache_dir()),
    ] {
        r.check(what, write_read(dir, keep));
    }
    // l10n: not-ui command-line diagnostic output that the release job reads: English in every language
    r.check("Credential Manager", keychain(keep));
    if registry_probe {
        // l10n: not-ui command-line diagnostic output that the release job reads: English in every language
        r.check("child process registry write", registry(keep));
        // l10n: not-ui command-line diagnostic output that the release job reads: English in every language
        r.check("child process file in %APPDATA%", child_file(keep));
    }

    if r.failed == 0 {
        // l10n: not-ui command-line diagnostic output that the release job reads: English in every language
        println!("self-check passed");
        0
    } else {
        // l10n: not-ui command-line diagnostic output that the release job reads: English in every language
        println!("self-check: {} check(s) failed", r.failed);
        1
    }
}

/// `exe` lies in `dir` (Windows paths compare without case).
fn inside(exe: &Path, dir: &Path) -> bool {
    let norm = |p: &Path| p.to_string_lossy().replace('/', "\\").to_lowercase();
    let (e, d) = (norm(exe), norm(dir));
    let d = d.trim_end_matches('\\');
    e.strip_prefix(d).is_some_and(|rest| rest.starts_with('\\'))
}

/// Starts `program args… --version`-like and expects this build's version line on stdout.
fn own_version(exe: &Path, prefix: &[&str]) -> Result<String, String> {
    let out = Command::new(exe)
        .args(prefix)
        .arg("--version")
        .stdin(Stdio::null())
        .output_elsewhere()
        // l10n: not-ui command-line diagnostic output that the release job reads: English in every language
        .map_err(|e| format!("can't start {}: {e}", exe.display()))?;
    let text = String::from_utf8_lossy(&out.stdout);
    let line = text.lines().next().unwrap_or("").trim().to_string();
    if out.status.success() && line.contains(crate::about::version()) {
        Ok(line)
    } else {
        // l10n: not-ui command-line diagnostic output that the release job reads: English in every language
        Err(format!("exit {:?}, output {line:?}", out.status.code()))
    }
}

/// `myxterm --proxy-exec <hex [exe, --version]> localhost 22`: the path a system-OpenSSH ProxyCommand takes.
fn proxy_exec(exe: &Path) -> Result<String, String> {
    let program = exe
        .to_str()
        // l10n: not-ui command-line diagnostic output that the release job reads: English in every language
        .ok_or("the program path isn't valid text")?
        .to_string();
    let hex = myxterm_ssh::proxy::encode_argv(&[program, "--version".into()])?;
    let out = Command::new(exe)
        .args(["--proxy-exec", &hex, "localhost", "22"])
        .stdin(Stdio::null())
        .output_elsewhere()
        // l10n: not-ui command-line diagnostic output that the release job reads: English in every language
        .map_err(|e| format!("can't start {}: {e}", exe.display()))?;
    let text = String::from_utf8_lossy(&out.stdout);
    let line = text.lines().next().unwrap_or("").trim().to_string();
    if out.status.success() && line.contains(crate::about::version()) {
        Ok(line)
    } else {
        Err(format!(
            // l10n: not-ui command-line diagnostic output that the release job reads: English in every language
            "exit {:?}, output {line:?}, errors {:?}",
            out.status.code(),
            String::from_utf8_lossy(&out.stderr).trim()
        ))
    }
}

/// macOS put this process into the app sandbox, and the user's own folders are closed (MAS-001). Reads names only, and
/// only to be refused.
fn sandbox() -> Result<String, String> {
    let id = std::env::var("APP_SANDBOX_CONTAINER_ID")
        // l10n: not-ui command-line diagnostic output that the release job reads: English in every language
        .map_err(|_| "this process is not in the sandbox: wrong signature?")?;
    // …/Library/Containers/<id>/Data: four up is the real home folder.
    let home = std::env::var_os("HOME").unwrap_or_default();
    let home = Path::new(&home);
    let real = home.ancestors().nth(4).unwrap_or(home);
    let support = real.join("Library/Application Support"); // l10n: not-ui a path
    for closed in [real.to_path_buf(), support] {
        if std::fs::read_dir(&closed).is_ok() {
            // l10n: not-ui command-line diagnostic output that the release job reads: English in every language
            return Err(format!("{} can be read", closed.display()));
        }
    }
    // l10n: not-ui command-line diagnostic output that the release job reads: English in every language
    Ok(format!("on ({id}), data in {}", home.display()))
}

/// This edition's own rule holds: only the app's own engines and `ping` start.
fn no_other_program() -> Result<String, String> {
    use myxterm_spawn_lock::SpawnAlone;
    match Command::new("/usr/bin/true").spawn_alone() {
        Err(e) => Ok(format!("refused ({e})")),
        // l10n: not-ui command-line diagnostic output that the release job reads: English in every language
        Ok(_) => Err("/usr/bin/true was started".into()),
    }
}

/// The helper refuses to run without `--engine` (exit 2, a one-line message): reaching that refusal proves it was
/// found and started. It is never given `--engine` here, so it never waits for a connection request.
fn engine(path: Option<std::path::PathBuf>) -> Result<String, String> {
    // l10n: not-ui command-line diagnostic output that the release job reads: English in every language
    let engine = path.ok_or("it is not next to the executable")?;
    let mut cmd = Command::new(&engine);
    cmd.stdin(Stdio::null());
    // CREATE_NO_WINDOW: a console helper started from the GUI app would otherwise flash a console window (#324).
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut cmd, 0x0800_0000);
    let out = cmd
        .output_elsewhere()
        // l10n: not-ui command-line diagnostic output that the release job reads: English in every language
        .map_err(|e| format!("can't start {}: {e}", engine.display()))?;
    let err = String::from_utf8_lossy(&out.stderr);
    if out.status.code() == Some(2) && err.contains(myxterm_remote_display::ENGINE_USAGE_MARKER) {
        Ok(format!("{} starts", engine.display()))
    } else {
        Err(format!(
            "{}: exit {:?}, {:?}",
            engine.display(),
            out.status.code(),
            err.trim()
        ))
    }
}

/// The Unix shell beside `exe` is the one of this build and works with its commands, awk and less.
fn unix_shell(exe: &Path) -> Option<Result<String, String>> {
    let folder = exe.parent()?;
    myxterm_unix_shell::installed(folder).then(|| {
        let ours = myxterm_unix_shell::checked(folder).map_err(|e| format!("{e:?}"))?;
        let mut cmd = Command::new(&ours);
        cmd.arg("-c")
            .arg("seq 9 | grep 7 | awk '{ print $1 * 6 }' | less")
            .stdin(Stdio::null());
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(&mut cmd, 0x0800_0000); // CREATE_NO_WINDOW
        let out = cmd.output_elsewhere().map_err(|e| e.to_string())?;
        if out.status.success() && out.stdout.trim_ascii() == b"42" {
            return Ok(format!("{} works", ours.display()));
        }
        Err(format!(
            "{}: exit {:?}, {:?}, {:?}",
            ours.display(),
            out.status.code(),
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ))
    })
}

/// The helper that shares the screen starts from this package and talks as this MyXterm does. It is given no screen and
/// opens no door: after the first word its pipe ends. `None`: this package has none.
fn screen_helper(exe: &Path) -> Option<Result<String, String>> {
    use myxterm_screen_share::pipe::{Command as Say, End, Event, VERSION};

    let helper = myxterm_screen_share::link::file(exe)?;
    if !crate::share_screen::screen_here() {
        // l10n: not-ui command-line diagnostic output that the release job reads: English in every language
        let why = "not started: it can't share a screen here";
        return Some(Ok(format!("{} {why}", helper.display())));
    }
    Some((|| {
        let mut cmd = Command::new(&helper);
        cmd.arg("--engine")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = cmd
            .spawn_alone()
            // l10n: not-ui command-line diagnostic output that the release job reads: English in every language
            .map_err(|e| format!("can't start {}: {e}", helper.display()))?;
        // One that ended already is told by its code below.
        if let Some(mut to) = child.stdin.take() {
            let _ = to.write_all(&Say::Hello(VERSION).encode());
        }
        let out = child.wait_with_output().map_err(|e| e.to_string())?;
        let mut want = Event::Hello(VERSION).encode().to_vec();
        want.extend_from_slice(&Event::Ended(End::Asked).encode());
        if out.status.success() && out.stdout == want {
            // l10n: not-ui command-line diagnostic output that the release job reads: English in every language
            return Ok(format!("{} answers", helper.display()));
        }
        Err(format!(
            "{}: exit {:?}, {:?}, {:?}",
            helper.display(),
            out.status.code(),
            out.stdout,
            String::from_utf8_lossy(&out.stderr)
        ))
    })())
}

/// Creates [`FILE`] in `dir` (never over an existing file), reads it back and (unless `keep`) removes it again.
fn write_read(dir: Option<&Path>, keep: bool) -> Result<String, String> {
    myxterm_paths::ensure_writable()?;
    // l10n: not-ui command-line diagnostic output that the release job reads: English in every language
    let dir = dir.ok_or("not resolved (no profile folder)")?;
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let file = dir.join(FILE);
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&file)
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::AlreadyExists {
                format!(
                    // l10n: not-ui command-line diagnostic output that the release job reads: English in every language
                    "{} already exists (an earlier --keep run?): left as it is, delete it and run again",
                    file.display()
                )
            } else {
                format!("{}: {e}", file.display())
            }
        })?;
    f.write_all(CONTENT)
        .map_err(|e| format!("{}: {e}", file.display()))?;
    drop(f);
    let back = std::fs::read(&file).map_err(|e| format!("{}: {e}", file.display()))?;
    if !keep {
        std::fs::remove_file(&file).map_err(|e| format!("{}: {e}", file.display()))?;
    }
    if back == CONTENT {
        Ok(format!(
            "{}{}",
            file.display(),
            if keep { " (kept)" } else { "" }
        ))
    } else {
        // l10n: not-ui command-line diagnostic output that the release job reads: English in every language
        Err(format!("{}: read back different bytes", file.display()))
    }
}

/// Windows: a test entry through the same store the app uses for saved passwords. Elsewhere: skipped (a keychain
/// prompt on macOS, a D-Bus service on Linux; neither is what this diagnostic is for).
fn keychain(keep: bool) -> Result<String, String> {
    if !cfg!(windows) {
        // l10n: not-ui command-line diagnostic output that the release job reads: English in every language
        return Ok("skipped (Windows only)".into());
    }
    use myxterm_vault::{Secret, SecretStore};
    let store = myxterm_vault::platform_store();
    let target = format!("{}/{CREDENTIAL_ID}", myxterm_vault::service_name());
    let value = Secret::from_slice(b"MyXterm self-check (not a password)");
    if store
        .get(CREDENTIAL_ID)
        .map_err(|e| format!("read {target}: {e}"))?
        .is_some()
    {
        return Err(format!(
            // l10n: not-ui command-line diagnostic output that the release job reads: English in every language
            "{target} already exists (an earlier --keep run?): left as it is, remove it (cmdkey /delete:{target}) and run again"
        ));
    }
    store
        .set(CREDENTIAL_ID, &value)
        .map_err(|e| format!("store {target}: {e}"))?;
    let back = store
        .get(CREDENTIAL_ID)
        .map_err(|e| format!("read {target}: {e}"))?
        // l10n: not-ui command-line diagnostic output that the release job reads: English in every language
        .ok_or_else(|| format!("{target} is missing right after it was stored"))?;
    if back.expose() != value.expose() {
        // l10n: not-ui command-line diagnostic output that the release job reads: English in every language
        return Err(format!("{target}: read back a different value"));
    }
    if !keep {
        store
            .delete(CREDENTIAL_ID)
            .map_err(|e| format!("delete {target}: {e}"))?;
    }
    Ok(format!(
        // l10n: not-ui command-line diagnostic output that the release job reads: English in every language
        "{target} stored and read back{}",
        if keep { " (kept)" } else { ", deleted" }
    ))
}

/// Windows: `reg.exe` started by this process writes [`REGISTRY_KEY`] (never over an existing key) and reads it back;
/// the CI job then looks for it from outside the package.
fn registry(keep: bool) -> Result<String, String> {
    if !cfg!(windows) {
        // l10n: not-ui command-line diagnostic output that the release job reads: English in every language
        return Ok("skipped (Windows only)".into());
    }
    let reg = crate::platform::system32()
        .map(|d| d.join("reg.exe"))
        // l10n: not-ui command-line diagnostic output that the release job reads: English in every language
        .ok_or("no SystemRoot")?;
    let run = |args: &[&str]| {
        Command::new(&reg)
            .args(args)
            .stdin(Stdio::null())
            .output_elsewhere()
            // l10n: not-ui command-line diagnostic output that the release job reads: English in every language
            .map_err(|e| format!("can't start {}: {e}", reg.display()))
    };
    if run(&["query", REGISTRY_KEY])?.status.success() {
        return Err(format!(
            // l10n: not-ui command-line diagnostic output that the release job reads: English in every language
            "{REGISTRY_KEY} already exists (an earlier --keep run?): left as it is, delete it and run again"
        ));
    }
    let pid = std::process::id().to_string();
    let add = run(&[
        "add",
        REGISTRY_KEY,
        "/v",
        "probe",
        "/t",
        "REG_SZ",
        "/d",
        &pid,
    ])?;
    if !add.status.success() {
        return Err(format!(
            // l10n: not-ui command-line diagnostic output that the release job reads: English in every language
            "reg add: exit {:?}, {}",
            add.status.code(),
            String::from_utf8_lossy(&add.stderr).trim()
        ));
    }
    let back = run(&["query", REGISTRY_KEY, "/v", "probe"])?;
    let seen = String::from_utf8_lossy(&back.stdout).contains(&pid);
    if !keep {
        run(&["delete", REGISTRY_KEY, "/f"])?;
    }
    if seen {
        Ok(format!(
            // l10n: not-ui command-line diagnostic output that the release job reads: English in every language
            "{REGISTRY_KEY} written by a child process and read back{}",
            if keep { " (kept)" } else { ", deleted" }
        ))
    } else {
        // l10n: not-ui command-line diagnostic output that the release job reads: English in every language
        Err(format!("{REGISTRY_KEY}: written, but not read back"))
    }
}

/// Windows: `cmd.exe` started by this process creates [`CHILD_FILE`] in `%APPDATA%` (never over an existing file) and
/// this process reads it back; the CI job then looks for it from outside the package and after the uninstall.
fn child_file(keep: bool) -> Result<String, String> {
    if !cfg!(windows) {
        // l10n: not-ui command-line diagnostic output that the release job reads: English in every language
        return Ok("skipped (Windows only)".into());
    }
    let app_data = std::env::var_os("APPDATA").ok_or("no APPDATA")?;
    let path = Path::new(&app_data).join(CHILD_FILE);
    if path.exists() {
        return Err(format!(
            // l10n: not-ui command-line diagnostic output that the release job reads: English in every language
            "{} already exists (an earlier --keep run?): left as it is, delete it and run again",
            path.display()
        ));
    }
    let cmd = crate::platform::system32()
        .map(|d| d.join("cmd.exe"))
        // l10n: not-ui command-line diagnostic output that the release job reads: English in every language
        .ok_or("no SystemRoot")?;
    let pid = std::process::id().to_string();
    // `cmd /d /c echo <pid>> "<path>"`: the path is ours (APPDATA + a constant name), the pid is digits. Passed raw:
    // cmd.exe doesn't follow the C runtime's quoting that `arg` would apply.
    let mut c = Command::new(&cmd);
    c.args(["/d", "/c"]);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.raw_arg(format!("echo {pid}> \"{}\"", path.display()));
    }
    let out = c
        .stdin(Stdio::null())
        .output_elsewhere()
        // l10n: not-ui command-line diagnostic output that the release job reads: English in every language
        .map_err(|e| format!("can't start {}: {e}", cmd.display()))?;
    if !out.status.success() {
        // l10n: not-ui command-line diagnostic output that the release job reads: English in every language
        return Err(format!("cmd.exe: exit {:?}", out.status.code()));
    }
    let seen = std::fs::read_to_string(&path).is_ok_and(|t| t.trim() == pid);
    if !keep {
        let _ = std::fs::remove_file(&path);
    }
    if seen {
        Ok(format!(
            // l10n: not-ui command-line diagnostic output that the release job reads: English in every language
            "{} written by a child process and read back{}",
            path.display(),
            if keep { " (kept)" } else { ", deleted" }
        ))
    } else {
        // l10n: not-ui command-line diagnostic output that the release job reads: English in every language
        Err(format!("{}: written, but not read back", path.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inside_compares_whole_folder_names_without_case() {
        let dir = Path::new(r"C:\Program Files\WindowsApps\X.MyXterm_1.0.0.0_x64__ab");
        assert!(inside(
            Path::new(r"c:\program files\windowsapps\x.myxterm_1.0.0.0_x64__ab\myxterm.exe"),
            dir
        ));
        assert!(!inside(
            Path::new(r"C:\Program Files\WindowsApps\X.MyXterm_1.0.0.0_x64__abc\myxterm.exe"),
            dir
        ));
        assert!(!inside(
            Path::new(r"C:\Users\me\AppData\Local\Microsoft\WindowsApps\myxterm.exe"),
            dir
        ));
        assert!(inside(Path::new("/a/b/c"), Path::new("/a/b/")));
    }

    #[test]
    fn bad_arguments_are_refused_before_any_check() {
        assert_eq!(main(&["--nope".into()]), 2);
        assert_eq!(main(&["--keep".into(), "x".into()]), 2);
        assert_eq!(main(&["--keep".into(), "--keep".into()]), 2);
        let s = |v: &[&str]| v.iter().map(|a| a.to_string()).collect::<Vec<_>>();
        assert_eq!(parse(&[]), Some(Options::default()));
        assert_eq!(
            parse(&s(&["--registry-probe", "--keep"])),
            Some(Options {
                keep: true,
                registry_probe: true,
                x_server: false
            })
        );
        assert!(!parse(&[]).unwrap().x_server, "starts no server unasked");
        assert!(parse(&s(&["--x-server"])).unwrap().x_server);
        assert_eq!(parse(&s(&["--x-server", "--x-server"])), None);
    }

    #[test]
    fn the_test_files_are_written_read_and_removed() {
        let dir =
            std::env::temp_dir().join(format!("myxterm-self-check-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let ok = write_read(Some(&dir), false).expect("write");
        assert!(ok.ends_with(FILE), "{ok}");
        assert!(!dir.join(FILE).exists(), "removed without --keep");
        let kept = write_read(Some(&dir), true).expect("write");
        assert!(kept.ends_with("(kept)"), "{kept}");
        assert_eq!(std::fs::read(dir.join(FILE)).expect("read"), CONTENT);
        // Review R1: an existing file is never overwritten or removed.
        std::fs::write(dir.join(FILE), b"the user's own file").expect("write");
        let refused = write_read(Some(&dir), false).expect_err("exists");
        assert!(refused.contains("already exists"), "{refused}");
        assert_eq!(
            std::fs::read(dir.join(FILE)).expect("read"),
            b"the user's own file"
        );
        assert!(write_read(None, false).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
