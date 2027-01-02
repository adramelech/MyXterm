//! The history file: every line at once, and for nobody else.

mod common;

use common::{PROMPT, Place};
use std::path::Path;

/// Whether others than the user, the system and administrators may open the file.
#[cfg(windows)]
fn open_to_others(path: &Path) -> bool {
    let script = format!("(Get-Acl -LiteralPath '{}').Sddl", path.display());
    let output = std::process::Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .output()
        .expect("PowerShell");
    let sddl = String::from_utf8_lossy(&output.stdout);
    assert!(sddl.contains("D:"), "{sddl}");
    // `P`: nothing from the folder. Then only the three that we let in.
    !sddl.contains("D:P") || sddl.matches("(A;").count() != 3
}

/// Everybody who is signed in may change files in `folder`, as below `C:\`.
#[cfg(windows)]
fn let_others_in(folder: &Path) {
    let done = std::process::Command::new("icacls")
        .arg(folder)
        .args(["/grant", "*S-1-5-11:(OI)(CI)M"])
        .output()
        .expect("icacls");
    assert!(done.status.success(), "{done:?}");
}

#[cfg(unix)]
fn open_to_others(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt as _;
    let mode = path.metadata().expect("the file").permissions().mode();
    mode & 0o077 != 0
}

#[cfg(unix)]
fn let_others_in(folder: &Path) {
    use std::os::unix::fs::PermissionsExt as _;
    let all = std::fs::Permissions::from_mode(0o777);
    std::fs::set_permissions(folder, all).expect("the rights");
}

#[test]
fn a_line_is_kept_when_it_is_entered() {
    let place = Place::new();
    {
        let mut console = place.console();
        console.enter("echo fir''st");
        console.wait_for("first");
        console.wait_for(PROMPT);
        console.enter(" echo sec''ret");
        console.wait_for("secret");
        console.wait_for(PROMPT);
        console.enter("echo run''ning; sleep 60");
        console.wait_for("running");
        // The tab is closed: no `exit`, and the last command still runs.
    }
    assert_eq!(
        place.read("history"),
        "echo fir''st\necho run''ning; sleep 60\n"
    );
    // `exit` writes no line twice.
    let mut console = place.console();
    console.enter("exit");
    while console.is_alive() {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert_eq!(
        place.read("history"),
        "echo fir''st\necho run''ning; sleep 60\nexit\n"
    );
}

#[test]
fn nobody_else_reads_it() {
    let place = Place::new();
    let_others_in(place.path());
    // One from before, with the rights of the folder.
    let file = place.file("history", "echo old\n");
    #[cfg(unix)]
    std::fs::set_permissions(&file, std::os::unix::fs::PermissionsExt::from_mode(0o644))
        .expect("the rights");
    assert!(open_to_others(&file), "the test itself");
    let mut console = place.console();
    assert!(!open_to_others(&file));
    console.enter("echo new");
    console.wait_for("new");
    console.wait_for(PROMPT);
    assert_eq!(place.read("history"), "echo old\necho new\n");

    // Deleted to forget everything; the next line makes a new one.
    std::fs::remove_file(&file).expect("deleted");
    console.enter("echo aga''in");
    console.wait_for("again");
    console.wait_for(PROMPT);
    assert_eq!(place.read("history"), "echo aga''in\n");
    assert!(!open_to_others(&file));
}
