//! A path as one word of a command line that a person will send.

/// How a shell reads quotes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rules {
    Posix,
    /// csh and tcsh: `!` means history inside single quotes too.
    Csh,
    Fish,
    Nu,
    PowerShell,
    Cmd,
}

/// How a local shell wants paths of this computer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Local {
    pub rules: Rules,
    paths: Paths,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Paths {
    AsIs,
    /// `C:/x`: what the programs of Git Bash, MSYS2 and Cygwin take.
    Slashes,
    /// `/mnt/c/x`.
    Wsl,
}

impl Local {
    /// `shell` is the name a local tab shows ("zsh", "PowerShell 7", "Git Bash", "WSL Ubuntu").
    pub fn of(shell: &str, windows: bool) -> Local {
        let s = shell.to_ascii_lowercase();
        let base = s.rsplit(['/', '\\']).next().unwrap_or(&s);
        let base = base.strip_suffix(".exe").unwrap_or(base);
        let (rules, paths) = match base {
            _ if s.starts_with("wsl") => (Rules::Posix, Paths::Wsl),
            "git bash" | "msys2" | "cygwin" => (Rules::Posix, Paths::Slashes),
            "bash" | "sh" | "zsh" if windows => (Rules::Posix, Paths::Slashes),
            "fish" => (Rules::Fish, Paths::AsIs),
            "nu" | "nushell" => (Rules::Nu, Paths::AsIs),
            "csh" | "tcsh" => (Rules::Csh, Paths::AsIs),
            "pwsh" => (Rules::PowerShell, Paths::AsIs),
            b if b.contains("powershell") => (Rules::PowerShell, Paths::AsIs),
            _ if windows => (Rules::Cmd, Paths::AsIs),
            _ => (Rules::Posix, Paths::AsIs),
        };
        Local { rules, paths }
    }

    /// `path` as this shell's programs find it, quoted.
    pub fn word(self, path: &str) -> Option<String> {
        let path = match self.paths {
            Paths::AsIs => path.to_string(),
            Paths::Slashes => path.replace('\\', "/"),
            Paths::Wsl => {
                let p = path.replace('\\', "/");
                let mut c = p.chars();
                match (c.next(), c.next(), c.next()) {
                    (Some(d), Some(':'), Some('/')) if d.is_ascii_alphabetic() => {
                        format!("/mnt/{}{}", d.to_ascii_lowercase(), &p[2..])
                    }
                    _ => return None,
                }
            }
        };
        word(&path, self.rules)
    }
}

/// `path` as one word, or `None` when it can't be written safely: control characters (a line break would run the line),
/// or something the shell can't quote.
pub fn word(path: &str, rules: Rules) -> Option<String> {
    if path.is_empty() || path.chars().any(char::is_control) {
        return None;
    }
    // Plain names stay readable. A leading `-` would be an option, `~` and `=` mean something in front.
    let extra: &[char] = match rules {
        Rules::Cmd | Rules::PowerShell | Rules::Nu => &['\\', ':'],
        _ => &['+', '@', ':', ','],
    };
    let plain = |c: char| c.is_ascii_alphanumeric() || "/._-".contains(c) || extra.contains(&c);
    if path.chars().all(plain) && !path.starts_with(['-', '@', ':', '+', ',']) {
        return Some(path.to_string());
    }
    Some(match rules {
        Rules::Posix => format!("'{}'", path.replace('\'', r"'\''")),
        Rules::Csh => format!("'{}'", path.replace('\'', r"'\''").replace('!', r"\!")),
        Rules::Fish => format!("'{}'", path.replace('\\', r"\\").replace('\'', r"\'")),
        // PowerShell takes the typographic quotes for quotes too.
        Rules::PowerShell => {
            let mut out = String::from("'");
            for c in path.chars() {
                if matches!(c, '\'' | '\u{2018}'..='\u{201b}') {
                    out.push(c);
                }
                out.push(c);
            }
            out.push('\'');
            out
        }
        Rules::Nu if !path.contains('\'') => format!("'{path}'"),
        Rules::Nu => format!("\"{}\"", path.replace('\\', r"\\").replace('"', "\\\"")),
        // Nothing keeps cmd from replacing %NAME%, and `"` can't be inside quotes.
        Rules::Cmd if path.contains(['%', '"']) => return None,
        Rules::Cmd => format!("\"{path}\""),
    })
}

/// Several paths as words of one line; `None` if one of them can't be.
pub fn line(paths: &[String], rules: Rules) -> Option<String> {
    let words: Option<Vec<String>> = paths.iter().map(|p| word(p, rules)).collect();
    words.filter(|w| !w.is_empty()).map(|w| w.join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_paths_stay_as_they_are() {
        for (p, r) in [
            ("/tmp/myxterm-ab12/picture-1.png", Rules::Posix),
            (r"C:\Users\me\a.png", Rules::Cmd),
            (r"C:\Users\me\a.png", Rules::PowerShell),
        ] {
            assert_eq!(word(p, r).as_deref(), Some(p));
        }
        assert_eq!(word("-rf", Rules::Posix).as_deref(), Some("'-rf'"));
        assert_eq!(word("~x", Rules::Posix).as_deref(), Some("'~x'"));
    }

    #[test]
    fn every_shell_quotes_its_own_way() {
        let p = "/a b/it's $x!";
        for (r, want) in [
            (Rules::Posix, r"'/a b/it'\''s $x!'"),
            (Rules::Csh, r"'/a b/it'\''s $x\!'"),
            (Rules::Fish, r"'/a b/it\'s $x!'"),
            (Rules::PowerShell, "'/a b/it''s $x!'"),
            (Rules::Nu, "\"/a b/it's $x!\""),
            (Rules::Cmd, "\"/a b/it's $x!\""),
        ] {
            assert_eq!(word(p, r).as_deref(), Some(want), "{r:?}");
        }
        assert_eq!(
            word("a\u{2019}; calc", Rules::PowerShell).as_deref(),
            Some("'a\u{2019}\u{2019}; calc'")
        );
        assert_eq!(word("C:\\%PATH%", Rules::Cmd), None);
    }

    #[test]
    fn nothing_that_ends_a_line_gets_out() {
        for bad in ["", "a\nb", "a\rb", "a\u{1b}[A", "a\0", "a\u{85}b"] {
            assert_eq!(word(bad, Rules::Posix), None, "{bad:?}");
        }
        assert_eq!(line(&["/a".into(), "/b\n".into()], Rules::Posix), None);
        assert_eq!(line(&[], Rules::Posix), None);
        assert_eq!(
            line(&["/a".into(), "/b c".into()], Rules::Posix).as_deref(),
            Some("/a '/b c'")
        );
    }

    /// What `sh` makes of the word is the path again.
    #[cfg(unix)]
    #[test]
    fn a_real_shell_reads_the_path_back() {
        for p in [
            "/a b",
            "it's",
            "$(id)`id`",
            "a\\b",
            "\"x\"",
            "*?[a]",
            "é ü",
            "a;b&c|d>e#f",
        ] {
            let w = word(p, Rules::Posix).expect("a word");
            let out = std::process::Command::new("/bin/sh")
                .args(["-c", &format!("printf %s {w}")])
                .output()
                .expect("sh");
            assert_eq!(String::from_utf8_lossy(&out.stdout), p, "{w}");
        }
    }

    #[test]
    fn local_shells_get_paths_they_can_use() {
        let win = r"C:\Users\me\a b.png";
        let word = |shell, p| Local::of(shell, true).word(p);
        assert_eq!(
            word("WSL Ubuntu", win).as_deref(),
            Some("'/mnt/c/Users/me/a b.png'")
        );
        assert_eq!(word("WSL Ubuntu", r"\\server\x"), None);
        assert_eq!(
            word("Git Bash", win).as_deref(),
            Some("'C:/Users/me/a b.png'")
        );
        assert_eq!(
            word("PowerShell 7", win).as_deref(),
            Some(r"'C:\Users\me\a b.png'")
        );
        assert_eq!(
            word("Windows PowerShell", win).as_deref(),
            Some(r"'C:\Users\me\a b.png'")
        );
        assert_eq!(
            word("cmd", win).as_deref(),
            Some("\"C:\\Users\\me\\a b.png\"")
        );
        assert_eq!(Local::of("zsh", false).rules, Rules::Posix);
        assert_eq!(
            Local::of("/opt/homebrew/bin/fish", false).rules,
            Rules::Fish
        );
        assert_eq!(Local::of("tcsh", false).rules, Rules::Csh);
        assert_eq!(Local::of("nushell", false).rules, Rules::Nu);
    }
}
