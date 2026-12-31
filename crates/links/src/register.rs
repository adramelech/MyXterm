//! How Windows and Linux are told that MyXterm opens the links, for this user only and only when the user asks for it.
//! Bytes and arguments, so all of it is tested on every system. macOS: `mac`.

use crate::{OPTION, Scheme};
use myxterm_shortcut::Refused;
use std::path::Path;

type Args = Vec<String>;

fn class(s: Scheme) -> String {
    format!(r"HKCU\Software\Classes\{}", s.name())
}

/// Windows: the runs of `reg.exe` that make `program` the one for both kinds of links.
pub fn windows_add(program: &Path) -> Result<Vec<Args>, Refused> {
    let path = program.to_str().ok_or(Refused::Program)?;
    // Windows replaces %…% in the command; a quote can't be in a path.
    if path.contains(['%', '"']) || path.contains(char::is_control) {
        return Err(Refused::Program);
    }
    let set = |key: String, name: &[&str], value: &str| -> Args {
        let mut a = vec!["add".to_owned(), key];
        a.extend(name.iter().map(|n| n.to_string()));
        a.extend(["/t", "REG_SZ", "/d", value, "/f"].map(str::to_owned));
        a
    };
    let mut runs = Vec::new();
    for s in Scheme::ALL {
        let key = class(s);
        let name = format!("URL:{} (MyXterm)", s.name());
        runs.push(set(key.clone(), &["/ve"], &name));
        runs.push(set(key.clone(), &["/v", "URL Protocol"], ""));
        let command = format!(r#""{path}" {OPTION} "%1""#);
        runs.push(set(
            format!(r"{key}\shell\open\command"),
            &["/ve"],
            &command,
        ));
    }
    Ok(runs)
}

/// Windows: the runs that take it back.
pub fn windows_remove() -> Vec<Args> {
    (Scheme::ALL.into_iter())
        .map(|s| vec!["delete".into(), class(s), "/f".into()])
        .collect()
}

/// Windows: the run that reads which program opens links of kind `s`; `myxterm_shortcut::explorer::program_in` reads
/// what it prints.
pub fn windows_query(s: Scheme) -> Args {
    vec![
        "query".into(),
        format!(r"{}\shell\open\command", class(s)),
        "/ve".into(),
    ]
}

/// Linux: the entry's file in `~/.local/share/applications`.
pub const LINUX_FILE: &str = "org.myxterm.MyXterm.links.desktop";

/// Linux: a desktop entry that is in no menu and opens the links with `program`.
pub fn linux_entry(program: &Path) -> Result<String, Refused> {
    let path = (program.to_str())
        .filter(|p| p.starts_with('/'))
        .ok_or(Refused::Program)?;
    if path.contains(char::is_control) {
        return Err(Refused::Control);
    }
    let kinds: String = Scheme::ALL.map(mime).map(|m| m + ";").concat();
    Ok(format!(
        "[Desktop Entry]\nType=Application\nVersion=1.4\nName=MyXterm\nNoDisplay=true\nIcon=org.myxterm.MyXterm\n\
         Exec={} {OPTION} %u\nTerminal=false\nMimeType={kinds}\n",
        myxterm_shortcut::exec_value(path),
    ))
}

fn mime(s: Scheme) -> String {
    format!("x-scheme-handler/{}", s.name())
}

/// Linux: the arguments of `xdg-mime` that make the entry the one for both kinds.
pub fn linux_add() -> Args {
    let mut a = vec!["default".into(), LINUX_FILE.into()];
    a.extend(Scheme::ALL.map(mime));
    a
}

/// Linux: the arguments of `xdg-mime` that name the entry for `s`.
pub fn linux_query(s: Scheme) -> Args {
    vec!["query".into(), "default".into(), mime(s)]
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXE: &str = r"C:\Program Files\MyXterm\MyXterm.exe";

    #[test]
    fn only_this_users_two_schemes_are_touched() {
        let runs = windows_add(Path::new(EXE)).unwrap();
        for r in runs.iter().chain(&windows_remove()) {
            let of = |s: &str| {
                let key = format!(r"HKCU\Software\Classes\{s}");
                r[1] == key || r[1] == format!(r"{key}\shell\open\command")
            };
            assert!(of("ssh") || of("telnet"), "{r:?}");
            assert_eq!(r.last().map(String::as_str), Some("/f"));
        }
        assert_eq!(runs.len(), 6);
        assert_eq!(
            runs[2][6],
            r#""C:\Program Files\MyXterm\MyXterm.exe" --link "%1""#
        );
    }

    #[test]
    fn a_path_can_not_add_an_argument() {
        for bad in [
            r"C:\%TEMP%\MyXterm.exe",
            "C:\\a\" --x \"b\\MyXterm.exe",
            "C:\\a\nb",
        ] {
            assert_eq!(windows_add(Path::new(bad)), Err(Refused::Program), "{bad}");
        }
        assert_eq!(linux_entry(Path::new("myxterm")), Err(Refused::Program));
        assert_eq!(linux_entry(Path::new("/a\nExec=x")), Err(Refused::Control));
        let e = linux_entry(Path::new("/opt/My $X/100%/myxterm")).unwrap();
        assert!(
            e.contains("\nExec=\"/opt/My \\\\$X/100%%/myxterm\" --link %u\n"),
            "{e}"
        );
        assert!(e.contains("\nMimeType=x-scheme-handler/ssh;x-scheme-handler/telnet;\n"));
        assert!(e.contains("\nNoDisplay=true\n"));
    }

    #[test]
    fn the_desktop_is_asked_for_both() {
        assert_eq!(
            linux_add().join(" "),
            "default org.myxterm.MyXterm.links.desktop x-scheme-handler/ssh x-scheme-handler/telnet"
        );
        assert_eq!(
            linux_query(Scheme::Ssh).join(" "),
            "query default x-scheme-handler/ssh"
        );
    }
}
