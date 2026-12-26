//! Windows: which file a program's name means. `CreateProcessW` with a bare name looks in the folder MyXterm was started
//! from before `PATH`, and it cuts an unquoted path at its first space. So a program gets its full path here, in quotes,
//! and the start folder is never looked in. Pure text functions, tested on every system.

/// `program` as the first word of a command line: a full path in quotes. `dirs`: the folders to look in, in this order;
/// those that aren't full paths are left out. `None`: it isn't there, or the name is a relative path.
pub fn quoted(program: &str, dirs: &[String], there: impl Fn(&str) -> bool) -> Option<String> {
    let program = program.trim().trim_matches('"');
    if program.is_empty() || program.contains('"') {
        return None;
    }
    if is_full(program) {
        return Some(format!("\"{program}\""));
    }
    if program.contains(['\\', '/', ':']) {
        return None;
    }
    // As Windows does: a name without a dot gets ".exe".
    let name = match program.contains('.') {
        true => program.to_owned(),
        false => format!("{program}.exe"),
    };
    (dirs.iter())
        .map(|d| d.trim().trim_matches('"'))
        .filter(|d| is_full(d) && !d.contains('"'))
        .map(|d| format!("{}\\{name}", d.trim_end_matches(['\\', '/'])))
        .find(|p| there(p))
        .map(|p| format!("\"{p}\""))
}

/// `C:\…` or `\\server\…`. Not `C:name` or `\name`: those depend on the current folder.
fn is_full(path: &str) -> bool {
    let b = path.as_bytes();
    let slash = |i: usize| matches!(b.get(i), Some(b'\\' | b'/'));
    (b.first().is_some_and(u8::is_ascii_alphabetic) && b.get(1) == Some(&b':') && slash(2))
        || (slash(0) && slash(1))
}

/// The folders for [`quoted`]: the system's, then `PATH`.
#[cfg(windows)]
pub fn folders() -> Vec<String> {
    let mut out = Vec::new();
    if let Ok(system) = myxterm_elevation::shells::system_dir() {
        for inner in ["", "WindowsPowerShell\\v1.0", "OpenSSH"] {
            out.push(system.join(inner).to_string_lossy().into_owned());
        }
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    out.extend(std::env::split_paths(&path).filter_map(|d| d.to_str().map(str::to_owned)));
    out
}

/// Whether a file is there. Programs from the Microsoft Store are links that can't be opened, only seen.
#[cfg(windows)]
pub fn there(path: &str) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| !m.is_dir())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dirs(d: &[&str]) -> Vec<String> {
        d.iter().map(|d| d.to_string()).collect()
    }

    #[test]
    fn a_name_becomes_a_full_quoted_path() {
        let at = dirs(&["C:\\Windows\\System32\\", "D:\\Net Tools"]);
        let there =
            |p: &str| ["C:\\Windows\\System32\\cmd.exe", "D:\\Net Tools\\pwsh.exe"].contains(&p);
        let find = |p: &str| quoted(p, &at, there);
        assert_eq!(
            find("cmd.exe").as_deref(),
            Some("\"C:\\Windows\\System32\\cmd.exe\"")
        );
        assert_eq!(find("pwsh").as_deref(), Some("\"D:\\Net Tools\\pwsh.exe\""));
        // A path with a space can't be cut at it any more.
        assert_eq!(
            find("D:\\Net Tools\\capture.exe").as_deref(),
            Some("\"D:\\Net Tools\\capture.exe\"")
        );
        assert_eq!(
            find("\"C:/a b/c.exe\"").as_deref(),
            Some("\"C:/a b/c.exe\"")
        );
        assert_eq!(
            find("\\\\srv\\t\\a.exe").as_deref(),
            Some("\"\\\\srv\\t\\a.exe\"")
        );
        assert_eq!(find("nosuch.exe"), None);
    }

    /// Nothing that depends on the folder MyXterm was started from.
    #[test]
    fn the_start_folder_is_never_looked_in() {
        let everywhere = |_: &str| true;
        let at = dirs(&["", ".", "bin", "C:", "C:tools", "\\tools", "..\\x"]);
        assert_eq!(quoted("powershell.exe", &at, everywhere), None);
        for relative in [".\\a.exe", "a\\b.exe", "C:a.exe", "\\a.exe", "../a.exe"] {
            assert_eq!(
                quoted(relative, &dirs(&["C:\\x"]), everywhere),
                None,
                "{relative}"
            );
        }
        for odd in ["", " ", "\"\"", "a\" b"] {
            assert_eq!(quoted(odd, &dirs(&["C:\\x"]), everywhere), None);
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_planted_shell_in_the_start_folder_is_not_taken() {
        let dir = std::env::temp_dir().join(format!("myxterm-planted-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("folder");
        std::fs::write(dir.join("powershell.exe"), b"no program").expect("planted");
        let before = std::env::current_dir().expect("folder");
        std::env::set_current_dir(&dir).expect("go there");
        let found = quoted("powershell.exe", &folders(), there).expect("Windows has it");
        let system = myxterm_elevation::shells::system_dir().expect("system folder");
        let system = system.to_string_lossy().to_lowercase();
        assert!(
            found.to_lowercase().starts_with(&format!("\"{system}")),
            "{found}"
        );
        std::env::set_current_dir(before).expect("leave");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
