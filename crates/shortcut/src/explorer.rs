//! "Open in MyXterm" in the right-click menu Windows' Explorer has for folders and drives (APP-109), for this Windows
//! user only (`HKCU`). Written, read and removed by Windows' own `reg.exe`: what is here are its arguments, one by one,
//! never a command line, so all of it is tested on every system.

use crate::Refused;
use std::path::Path;

/// A folder, the empty space inside an open folder, a drive.
const PLACES: [&str; 3] = [
    r"HKCU\Software\Classes\Directory\shell\MyXterm",
    r"HKCU\Software\Classes\Directory\Background\shell\MyXterm",
    r"HKCU\Software\Classes\Drive\shell\MyXterm",
];

/// The option the program is started with.
pub const OPTION: &str = "--folder";

type Args = Vec<String>;

fn text(key: String, name: &[&str], value: &str) -> Args {
    let mut a = vec!["add".to_owned(), key];
    a.extend(name.iter().map(|n| n.to_string()));
    a.extend(["/t", "REG_SZ", "/d", value, "/f"].map(str::to_owned));
    a
}

/// The runs of `reg.exe` that add the entry, called `label`, for `program`.
pub fn add(program: &Path, label: &str) -> Result<Vec<Args>, Refused> {
    let path = program.to_str().ok_or(Refused::Program)?;
    // Explorer replaces %…% in the command; a quote can't be in a path.
    if path.contains(['%', '"']) {
        return Err(Refused::Program);
    }
    if [path, label].iter().any(|t| t.contains(char::is_control)) {
        return Err(Refused::Control);
    }
    // "%V" is the folder. The "\." keeps the quote after "C:\" from being read as \".
    let command = format!(r#""{path}" {OPTION} "%V\.""#);
    let mut runs = Vec::new();
    for place in PLACES {
        runs.push(text(place.into(), &["/ve"], label));
        runs.push(text(place.into(), &["/v", "Icon"], &format!("\"{path}\"")));
        runs.push(text(format!(r"{place}\command"), &["/ve"], &command));
    }
    Ok(runs)
}

/// The runs that take the entry away.
pub fn remove() -> Vec<Args> {
    PLACES
        .map(|p| vec!["delete".into(), p.into(), "/f".into()])
        .into()
}

/// The run that reads which program the entry starts.
pub fn query() -> Args {
    vec![
        "query".into(),
        format!(r"{}\command", PLACES[0]),
        "/ve".into(),
    ]
}

/// The program in what [`query`] printed.
pub fn program_in(printed: &[u8]) -> Option<String> {
    let printed = String::from_utf8_lossy(printed);
    let value = printed.split_once("REG_SZ")?.1.trim_start();
    let (program, _) = value.strip_prefix('"')?.split_once('"')?;
    Some(program.to_owned())
}

/// Whether `found` is `program`. `reg.exe` prints in an old code page, so only the English letters are compared.
pub fn same(found: &str, program: &Path) -> bool {
    let plain = |s: &str| -> String {
        (s.chars())
            .filter(|c| c.is_ascii() && *c != '?')
            .map(|c| c.to_ascii_lowercase())
            .collect()
    };
    plain(found) == plain(&program.to_string_lossy())
}

/// Runs `reg` (its full path) once for each, without a window, and stops at the first that fails.
#[cfg(windows)]
pub fn run(reg: &Path, runs: &[Args]) -> std::io::Result<Vec<u8>> {
    use myxterm_spawn_lock::SpawnAlone as _;
    use std::os::windows::process::CommandExt as _;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let mut printed = Vec::new();
    for args in runs {
        let out = std::process::Command::new(reg)
            .args(args)
            .stdin(std::process::Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn_alone()?
            .wait_with_output()?;
        if !out.status.success() {
            let why = String::from_utf8_lossy(&out.stderr).trim().to_owned();
            return Err(std::io::Error::other(why));
        }
        printed = out.stdout;
    }
    Ok(printed)
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXE: &str = r"C:\Program Files\MyXterm\MyXterm.exe";

    #[test]
    fn only_this_users_classes_are_touched() {
        let runs = add(Path::new(EXE), "Open in MyXterm").expect("add");
        assert_eq!(runs.len(), 9);
        for r in runs.iter().chain(&remove()) {
            assert!(r[1].starts_with(r"HKCU\Software\Classes\D"), "{r:?}");
            assert!(r[1].contains(r"\shell\MyXterm"), "{r:?}");
            assert_eq!(r.last().map(String::as_str), Some("/f"));
        }
        assert_eq!(
            runs[2][6],
            r#""C:\Program Files\MyXterm\MyXterm.exe" --folder "%V\.""#
        );
        assert_eq!(remove().len(), 3);
    }

    #[test]
    fn a_path_can_not_add_an_argument() {
        for bad in [r"C:\%TEMP%\MyXterm.exe", "C:\\a\" --x \"b\\MyXterm.exe"] {
            assert_eq!(add(Path::new(bad), "x"), Err(Refused::Program), "{bad}");
        }
        assert_eq!(add(Path::new(EXE), "a\nb"), Err(Refused::Control));
    }

    #[test]
    fn the_program_is_read_back() {
        let printed = format!(
            "\r\nHKEY_CURRENT_USER\\Software\\Classes\\Directory\\shell\\MyXterm\\command\r\n    (Default)    REG_SZ    \"{EXE}\" --folder \"%V\\.\"\r\n\r\n"
        );
        let found = program_in(printed.as_bytes()).expect("program");
        assert_eq!(found, EXE);
        assert!(same(&found, Path::new(&EXE.to_uppercase())));
        assert!(!same(&found, Path::new(r"D:\MyXterm.exe")));
        // "ф" in the code page of the console.
        assert!(same("C:\\\u{FFFD}\\a.exe", Path::new("C:\\ф\\a.exe")));
        for none in ["", "REG_SZ", "REG_SZ  x", "REG_SZ \"x"] {
            assert_eq!(program_in(none.as_bytes()), None);
        }
    }

    /// The real registry, under a name of its own.
    #[cfg(windows)]
    #[test]
    fn windows_takes_it_and_gives_it_back() {
        let reg = std::path::PathBuf::from(std::env::var_os("SystemRoot").expect("SystemRoot"))
            .join(r"System32\reg.exe");
        let own = |a: Args| -> Args {
            let mark = format!("MyXtermTest{}", std::process::id());
            let key = a[1].replace(r"\MyXterm", &format!(r"\{mark}"));
            a.into_iter()
                .enumerate()
                .map(|(i, s)| if i == 1 { key.clone() } else { s })
                .collect()
        };
        let runs: Vec<Args> = add(Path::new(EXE), "Open in MyXterm")
            .expect("add")
            .into_iter()
            .map(own)
            .collect();
        run(&reg, &runs).expect("added");
        let read = run(&reg, &[own(query())]);
        let gone: Vec<Args> = remove().into_iter().map(own).collect();
        run(&reg, &gone).expect("removed");
        assert_eq!(program_in(&read.expect("read")).as_deref(), Some(EXE));
        assert!(run(&reg, &[own(query())]).is_err(), "nothing is left");
    }
}
