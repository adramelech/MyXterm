//! Command lines that would lose data on Windows and don't on Linux. Checked before the command runs.
//!
//! * `mv dir file/` and `mv -T dir file/` replace `file` (https://github.com/uutils/coreutils/issues/17961).
//! * Windows drops a dot or a space at the end of a name, so `mv x "file."` replaces `file`, and `rm "file "` deletes it.
//! * `mv file nul` and `mv file /dev/null` delete `file`: Windows writes it into the device.
//! * `rm -rf Q:` empties the drive; uutils refuses only `Q:/`.
//! * `cat a b > b` loses `b`, on Linux too: the shell empties it before `cat` can refuse. Ours asks [`cat_reads_its_output`].

use std::ffi::{OsStr, OsString};
use std::path::Path;

use brush_core::outputs::Redirected;
use uucore::fs::FileInformation;

/// Whether `command` may run with `args` (`args[0]` is the name); otherwise the message to print.
pub fn check(command: &str, app: clap::Command, args: &[OsString]) -> Result<(), String> {
    let writes = matches!(
        command,
        "cp" | "dd"
            | "link"
            | "ln"
            | "mkdir"
            | "mv"
            | "rm"
            | "rmdir"
            | "shred"
            | "shuf"
            | "sort"
            | "split"
            | "tee"
            | "touch"
            | "truncate"
            | "uniq"
            | "unlink"
            | "csplit"
    );
    if !writes {
        return Ok(());
    }
    let positionals: Vec<String> = app
        .get_positionals()
        .map(|arg| arg.get_id().to_string())
        .collect();
    // An unusable command line is for the command itself to complain about.
    let Ok(matches) = app.try_get_matches_from(args) else {
        return Ok(());
    };
    let raw = |id: &str| -> Vec<OsString> {
        match matches.try_get_raw(id) {
            Ok(Some(values)) => values.map(OsStr::to_owned).collect(),
            _ => Vec::new(),
        }
    };
    let flag = |id: &str| matches!(matches.try_get_one::<bool>(id), Ok(Some(true)));
    let operands: Vec<OsString> = positionals.iter().flat_map(|id| raw(id)).collect();
    // Only what is written to, where the command also reads files.
    let named = match command {
        "sort" | "shuf" => raw("output"),
        "csplit" => raw("prefix"),
        "split" | "uniq" => operands.iter().skip(1).cloned().collect(),
        _ => {
            let mut named = operands.clone();
            named.extend(raw("target-directory"));
            named
        }
    };

    for name in &named {
        let shown = name.to_string_lossy();
        // dd's operands are `of=name`.
        let path = if command == "dd" {
            shown.strip_prefix("of=").unwrap_or("")
        } else {
            &shown
        };
        if cfg!(windows) && loses_its_end(path) {
            return Err(format!(
                "{command}: refusing '{shown}': Windows drops a dot or a space at the end of a name, so this would be another file"
            ));
        }
    }
    match command {
        "mv" => {
            if let (true, Some(target)) = (raw("target-directory").is_empty(), operands.last()) {
                let shown = target.to_string_lossy();
                let bare = shown.trim_end_matches(is_separator);
                if cfg!(windows) && is_device(bare) {
                    return Err(format!(
                        "mv: target '{shown}' is a device of Windows: the file would be lost"
                    ));
                }
                if bare.len() < shown.len()
                    && !bare.is_empty()
                    && Path::new(bare).exists()
                    && !Path::new(bare).is_dir()
                {
                    return Err(format!("mv: target '{shown}': Not a directory"));
                }
            }
        }
        // uutils looks only behind a slash: `rm -rf C:.` would empty the current folder of that drive.
        "rm" if operands
            .iter()
            .any(|path| is_dot_on_a_drive(&path.to_string_lossy())) =>
        {
            return Err(
                "rm: refusing to remove '.' or '..' directory on a drive: skipping all".to_owned(),
            );
        }
        "rm" if flag("recursive") && !flag("no-preserve-root") => {
            if let Some(root) = operands
                .iter()
                .find(|path| is_root(&path.to_string_lossy()))
            {
                let shown = root.to_string_lossy();
                return Err(format!(
                    "rm: it is dangerous to operate recursively on '{shown}' (the whole drive)\nrm: use --no-preserve-root to override this failsafe"
                ));
            }
        }
        _ => {}
    }
    Ok(())
}

/// The message when `cat` would read the file that its output goes to. Of our commands only `cat` refuses that itself. Nothing is
/// lost when that file is empty or new.
pub fn cat_reads_its_output(it: &Redirected<'_>) -> Option<String> {
    if it.command != "cat" {
        return None;
    }
    let output = FileInformation::from_file(it.output)
        .ok()
        .filter(|output| output.file_size() > 0)?;
    // None of cat's options has a value.
    let end = it.args.iter().position(|arg| arg == "--");
    let mut names: Vec<&str> = it
        .args
        .iter()
        .enumerate()
        .filter(|&(at, arg)| match end {
            Some(end) if at >= end => at > end,
            _ => arg == "-" || !arg.starts_with('-'),
        })
        .map(|(_, arg)| arg.as_str())
        .collect();
    if names.is_empty() {
        names.push("-");
    }
    let same = |name: &&str| match (*name, it.input) {
        ("-", None) => false,
        ("-", Some(input)) => FileInformation::from_file(input).is_ok_and(|is| is == output),
        (name, _) => {
            FileInformation::from_path(it.folder.join(name), true).is_ok_and(|is| is == output)
        }
    };
    names.into_iter().find(same).map(|name| {
        format!("cat: {name}: input file is output file (nothing was changed; write to another file and rename it)")
    })
}

/// Whether Windows takes the last part of `path` for a device, in any folder: `nul`, `C:/x/con`, `aux.txt`, `com1:`.
fn is_device(path: &str) -> bool {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    let name = name
        .split(['.', ':'])
        .next()
        .unwrap_or(name)
        .trim_end()
        .to_ascii_lowercase();
    matches!(
        name.as_str(),
        "con" | "prn" | "aux" | "nul" | "conin$" | "conout$"
    ) || name
        .strip_prefix("com")
        .or(name.strip_prefix("lpt"))
        .is_some_and(|number| {
            matches!(
                number,
                "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
}

/// The operands of a command line, without the options and their values. `None`: the command will complain about it.
pub fn operands(app: clap::Command, args: &[OsString]) -> Option<Vec<OsString>> {
    let ids: Vec<String> = app
        .get_positionals()
        .map(|arg| arg.get_id().to_string())
        .collect();
    let matches = app.try_get_matches_from(args).ok()?;
    let mut all = Vec::new();
    for id in &ids {
        if let Ok(Some(values)) = matches.try_get_raw(id) {
            all.extend(values.map(OsStr::to_owned));
        }
    }
    Some(all)
}

fn is_separator(c: char) -> bool {
    c == '/' || (cfg!(windows) && c == '\\')
}

/// Whether Windows would change the last part of `path`. `.` and `..` are what they are; `...` is `.` for Windows.
fn loses_its_end(path: &str) -> bool {
    // Names under \\?\ are taken as they are written.
    if path.starts_with(r"\\?\") || path.starts_with("//?/") {
        return false;
    }
    path.split(['/', '\\'])
        .map(|part| part.rsplit_once(':').map_or(part, |(_, name)| name))
        .any(|part| !matches!(part, "" | "." | "..") && part.ends_with(['.', ' ']))
}

/// `C:.`, `C:..` and `C:x/..`: folders that lead somewhere else on another day.
fn is_dot_on_a_drive(path: &str) -> bool {
    let mut chars = path.chars();
    let drive =
        chars.next().is_some_and(|it| it.is_ascii_alphabetic()) && chars.next() == Some(':');
    let rest = chars.as_str().trim_end_matches(is_separator);
    cfg!(windows)
        && drive
        && !chars.as_str().starts_with(is_separator)
        && matches!(rest.rsplit(is_separator).next(), Some("." | ".."))
}

/// Takes `operands` out of `args`. From the end, where operands are: an option may be spelled like one (`rm -r -- -r`).
pub fn take_out(args: &mut Vec<OsString>, operands: &[OsString]) {
    let mut end = args.len();
    for operand in operands.iter().rev() {
        if let Some(position) = args[1..end].iter().rposition(|arg| arg == operand) {
            end = position + 1;
            args.remove(end);
        }
    }
}

/// Whether `path` is a whole drive or share, however it is written: `Q:`, `Q:/`, `Q:/x/..`, `//server/share`.
pub fn is_root(path: &str) -> bool {
    if path.is_empty() {
        return false;
    }
    let mut chars = path.chars();
    if let (Some(drive), Some(':'), None) = (chars.next(), chars.next(), chars.next()) {
        return cfg!(windows) && drive.is_ascii_alphabetic();
    }
    // `absolute` resolves `..` on Windows only.
    let Ok(absolute) = std::path::absolute(path) else {
        return false;
    };
    // Both: a drive made by `subst` is really a folder, and a folder can be where a whole drive is mounted.
    absolute.parent().is_none()
        || (!absolute.is_symlink()
            && absolute
                .canonicalize()
                .is_ok_and(|real| real.parent().is_none()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_that_windows_changes() {
        for name in [
            "file.", "file ", "dir./x", r"C:\a\b ", "...", "a/... ", "C:x.",
        ] {
            assert!(loses_its_end(name), "{name}");
        }
        for name in [
            "file",
            ".",
            "..",
            "../x",
            ".profile",
            "a.b",
            "./",
            "C:",
            "C:/",
            "a b",
            "",
            r"\\?\C:\x.",
        ] {
            assert!(!loses_its_end(name), "{name}");
        }
    }

    #[test]
    fn devices() {
        for name in [
            "nul",
            "NUL",
            "a/con",
            r"C:\x\Aux",
            "nul.txt",
            "com1",
            "LPT9:",
            "nul ",
            "com¹",
        ] {
            assert!(is_device(name), "{name}");
        }
        for name in [
            "null", "a.nul", "console", "com", "com10", "nul/x", "", "common",
        ] {
            assert!(!is_device(name), "{name}");
        }
    }

    #[test]
    fn dots_on_a_drive() {
        for path in ["C:.", "c:..", "C:./", r"Q:..\\", "C:x/..", r"C:x\."] {
            assert_eq!(is_dot_on_a_drive(path), cfg!(windows), "{path}");
        }
        for path in [
            "C:", "C:/", "C:x", "C:.x", "C:...x", ".", "..", "C:/x/..", "/", "",
        ] {
            assert!(!is_dot_on_a_drive(path), "{path}");
        }
    }

    #[test]
    fn operands_are_taken_out_and_options_stay() {
        let words = |line: &str| -> Vec<OsString> { line.split(' ').map(Into::into).collect() };
        for (line, out, left) in [
            ("rm -r -- -r x", "-r", "rm -r -- x"),
            ("rm a -r b a", "a b a", "rm -r"),
            ("rm a b", "b", "rm a"),
        ] {
            let mut args = words(line);
            take_out(&mut args, &words(out));
            assert_eq!(args, words(left), "{line}");
        }
    }

    /// Only asks; nothing is deleted.
    #[test]
    fn whole_drives() {
        assert!(is_root("/") && is_root("//"));
        assert!(!is_root("") && !is_root(".") && !is_root("a") && !is_root("./a:"));
        if cfg!(windows) {
            for path in [
                "C:",
                "c:",
                "C:/",
                r"C:\",
                "C:/.",
                "C:/Windows/..",
                r"\\?\C:\",
                r"\\server\share",
                r"\\server\share\",
            ] {
                assert!(is_root(path), "{path}");
            }
            for path in ["C:/Windows", "C:x", r"\\server\share\x"] {
                assert!(!is_root(path), "{path}");
            }
        }
    }
}
