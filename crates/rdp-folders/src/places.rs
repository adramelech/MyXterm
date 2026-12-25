//! What kind of place a shared folder is, from the real path of its opened handle. Only an ordinary folder can be shared
//! with changes allowed: in a home folder, on a whole disk or among settings, writing a file is running a program on this
//! computer (`.zshrc`, autostart folders). MyXterm's own folders can't be shared at all.

/// See the module.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Place {
    Ordinary,
    /// A whole disk, a mounted volume or a network share's root.
    Disk,
    /// A person's home folder or the folder above the home folders.
    Home,
    /// Settings, keys and passwords of programs.
    Private,
    /// The operating system's own folders.
    System,
    /// MyXterm's own folders.
    Own,
}

impl Place {
    /// Whether "Allow changes" can be used here.
    pub fn may_change(self) -> bool {
        self == Place::Ordinary
    }

    /// Whether every tab asks before it shares this.
    pub fn wide(self) -> bool {
        self != Place::Ordinary
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Os {
    Mac,
    Linux,
    Windows,
}

impl Os {
    pub const HERE: Os = if cfg!(windows) {
        Os::Windows
    } else if cfg!(target_os = "macos") {
        Os::Mac
    } else {
        Os::Linux
    };
}

/// This person's places.
#[derive(Clone, Debug, Default)]
pub struct Env {
    pub home: Option<String>,
    /// MyXterm's settings, data and cache folders.
    pub own: Vec<String>,
}

/// The path's names, lower case where the system ignores case. Windows: the drive or `\\server\share` is the first.
fn parts(path: &str, os: Os) -> Vec<String> {
    let fold = |s: &str| {
        if os == Os::Linux {
            s.to_string()
        } else {
            s.to_lowercase()
        }
    };
    if os != Os::Windows {
        let p: Vec<String> = path
            .split('/')
            .filter(|s| !s.is_empty())
            .map(fold)
            .collect();
        // macOS shows the same files under the data volume's own path.
        if os == Os::Mac && p.starts_with(&["system".into(), "volumes".into(), "data".into()]) {
            return p[3..].to_vec();
        }
        return p;
    }
    let path = path.replace('/', "\\");
    let (path, network) = match path.strip_prefix("\\\\?\\") {
        Some(p) => match p.get(..4) {
            Some(u) if u.eq_ignore_ascii_case("UNC\\") => (p[4..].to_string(), true),
            _ => (p.to_string(), false),
        },
        None => match path.strip_prefix("\\\\") {
            Some(p) => (p.to_string(), true),
            None => (path, false),
        },
    };
    let mut p: Vec<String> = path
        .split('\\')
        .filter(|s| !s.is_empty())
        .map(fold)
        .collect();
    if network && p.len() >= 2 {
        let share = p.remove(1);
        p[0] = format!("\\\\{}\\{share}", p[0]);
    }
    p
}

/// Windows: the `\\server\share` or device a written path names, `None` for a drive letter. Opening such a path makes this
/// computer sign in there with the person's own account.
pub fn network(path: &str, os: Os) -> Option<String> {
    if os != Os::Windows {
        return None;
    }
    let path = path.trim().replace('/', "\\").to_lowercase();
    let (long, rest) = match (path.strip_prefix("\\\\?\\")).or(path.strip_prefix("\\??\\")) {
        Some(rest) => (true, rest),
        None => (false, path.as_str()),
    };
    if long && !rest.starts_with("unc\\") {
        // `\\?\C:\…` is a drive like any other; a volume, a pipe or anything else isn't.
        let mut c = rest.chars();
        let drive = c.next().is_some_and(|c| c.is_ascii_alphabetic()) && c.next() == Some(':');
        return (!drive).then_some(path);
    }
    if !long && !path.starts_with("\\\\") {
        return None;
    }
    let path = if long { format!("\\\\?\\{rest}") } else { path };
    parts(&path, os).into_iter().next()
}

fn within(inner: &[String], outer: &[String]) -> bool {
    inner.len() >= outer.len() && inner[..outer.len()] == *outer
}

/// `mount_root`: the folder is the root of a file system of its own.
pub fn classify(real: &str, mount_root: bool, os: Os, env: &Env) -> Place {
    let p = parts(real, os);
    let own: Vec<Vec<String>> = env
        .own
        .iter()
        .map(|o| parts(o, os))
        .filter(|o| !o.is_empty())
        .collect();
    if own.iter().any(|o| within(&p, o)) {
        return Place::Own;
    }
    if p.is_empty() || (os == Os::Windows && p.len() == 1) {
        return Place::Disk;
    }
    let home = env.home.as_deref().map(|h| parts(h, os));
    let is = |i: usize, names: &[&str]| p.get(i).is_some_and(|n| names.contains(&n.as_str()));
    let first = usize::from(os == Os::Windows);

    // How many names the home folder has that contains this one, if any.
    let homes = if os == Os::Windows {
        is(1, &["users"])
    } else {
        is(0, &["users", "home"])
    };
    let mut inside_home = None;
    if let Some(h) = &home
        && !h.is_empty()
    {
        if within(h, &p) {
            return Place::Home;
        }
        if within(&p, h) {
            inside_home = Some(h.len());
        }
    }
    if inside_home.is_none() && homes {
        if is(first + 1, &["shared", "public"]) {
            return if own.iter().any(|o| within(o, &p)) {
                Place::Private
            } else {
                Place::Ordinary
            };
        }
        if p.len() <= first + 2 {
            return Place::Home;
        }
        inside_home = Some(first + 2);
    }
    if inside_home.is_none() && os != Os::Windows && is(0, &["root"]) {
        if p.len() == 1 {
            return Place::Home;
        }
        inside_home = Some(1);
    }
    if let Some(n) = inside_home {
        let cloud = p.len() > n + 2
            && is(n, &["library"])
            && is(n + 1, &["cloudstorage", "mobile documents"]);
        let private = p[n].starts_with('.') || (os != Os::Linux && is(n, &["library", "appdata"]));
        if private && !cloud {
            return Place::Private;
        }
    } else {
        let system: &[&str] = match os {
            Os::Windows => &[
                "windows",
                "program files",
                "program files (x86)",
                "programdata",
                "$recycle.bin",
                "system volume information",
            ],
            Os::Mac => &[
                "system",
                "library",
                "applications",
                "etc",
                "bin",
                "sbin",
                "usr",
                "dev",
                "cores",
                "opt",
            ],
            Os::Linux => &[
                "etc", "bin", "sbin", "usr", "dev", "proc", "sys", "boot", "lib", "lib32", "lib64",
                "libx32", "run", "snap", "opt",
            ],
        };
        // Removable disks of a Linux desktop: /run/media/<person>/<disk>/…
        let removable = os == Os::Linux && is(0, &["run"]) && is(1, &["media"]);
        if !removable && is(first, system) {
            return Place::System;
        }
        // macOS: /private holds the real /etc, /var and /tmp.
        let var = usize::from(os == Os::Mac && is(0, &["private"]));
        if os == Os::Mac && is(0, &["private"]) && (p.len() == 1 || is(1, &["etc"])) {
            return Place::System;
        }
        if os != Os::Windows && is(var, &["var"]) && !is(var + 1, &["www", "folders", "tmp"]) {
            return Place::System;
        }
        let disks = match os {
            Os::Windows => false,
            Os::Mac => is(0, &["volumes"]) && p.len() <= 2,
            Os::Linux => {
                (is(0, &["media"]) && p.len() <= 3)
                    || (is(0, &["mnt"]) && p.len() <= 2)
                    || (removable && p.len() <= 4)
            }
        };
        if disks {
            return Place::Disk;
        }
    }
    if own.iter().any(|o| within(o, &p)) {
        return Place::Private;
    }
    if mount_root {
        return Place::Disk;
    }
    Place::Ordinary
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(os: Os, home: &str, own: &str, table: &[(&str, Place)]) {
        let env = Env {
            home: Some(home.into()),
            own: vec![own.into()],
        };
        for (path, want) in table {
            assert_eq!(classify(path, false, os, &env), *want, "{os:?} {path}");
        }
    }

    #[test]
    fn mac_places() {
        use Place::*;
        check(
            Os::Mac,
            "/Users/ann",
            "/Users/ann/Library/Application Support/MyXterm",
            &[
                ("/", Disk),
                ("/Users", Home),
                ("/USERS", Home),
                ("/Users/ann", Home),
                ("/users/Ann", Home),
                ("/System/Volumes/Data", Disk),
                ("/System/Volumes/Data/Users/ann", Home),
                ("/System/Volumes/Data/Users/ann/.ssh", Private),
                ("/Users/bob", Home),
                ("/Users/bob/.gnupg/x", Private),
                ("/Users/Shared", Ordinary),
                ("/Users/ann/.ssh", Private),
                ("/Users/ann/.SSH/keys", Private),
                ("/Users/ann/.config", Private),
                ("/Users/ann/.password-store", Private),
                ("/Users/ann/.local/share/keyrings", Private),
                ("/Users/ann/Library", Private),
                ("/Users/ann/library/LaunchAgents", Private),
                (
                    "/Users/ann/Library/Mobile Documents/com~apple~CloudDocs",
                    Ordinary,
                ),
                ("/Users/ann/Library/CloudStorage", Private),
                ("/Users/ann/Library/Application Support/MyXterm", Own),
                ("/users/ann/library/application support/MYXTERM/vault", Own),
                ("/Users/ann/Documents", Ordinary),
                ("/Users/ann/Projects/.git", Ordinary),
                ("/Volumes", Disk),
                ("/Volumes/Backup", Disk),
                ("/Volumes/Backup/photos", Ordinary),
                ("/etc", System),
                ("/private/etc/ssh", System),
                ("/private", System),
                ("/private/var/root", System),
                ("/private/var/folders/xy/T/share", Ordinary),
                ("/private/tmp/share", Ordinary),
                ("/Applications", System),
                ("/Library/LaunchDaemons", System),
            ],
        );
    }

    #[test]
    fn linux_places() {
        use Place::*;
        check(
            Os::Linux,
            "/home/ann",
            "/home/ann/apps/MyXterm/data",
            &[
                ("/", Disk),
                ("/home", Home),
                ("/home/ann", Home),
                ("/home/bob", Home),
                ("/root", Home),
                ("/root/.ssh", Private),
                ("/home/ann/.mozilla", Private),
                ("/home/ann/.docker", Private),
                ("/home/ann/work", Ordinary),
                ("/home/ann/apps", Private),
                ("/home/ann/apps/MyXterm/data/x", Own),
                ("/Home/ann", Ordinary),
                ("/proc", System),
                ("/proc/self", System),
                ("/sys", System),
                ("/etc", System),
                ("/var", System),
                ("/var/lib/docker", System),
                ("/var/www/site", Ordinary),
                ("/media/ann/USB", Disk),
                ("/media/ann/USB/x", Ordinary),
                ("/mnt/nas", Disk),
                ("/mnt/nas/x", Ordinary),
                ("/run/media/ann/USB", Disk),
                ("/run/media/ann/USB/x", Ordinary),
                ("/run/user/1000", System),
                ("/srv/data", Ordinary),
            ],
        );
    }

    #[test]
    fn windows_places() {
        use Place::*;
        check(
            Os::Windows,
            r"C:\Users\ann",
            r"C:\Users\ann\AppData\Roaming\MyXterm",
            &[
                (r"\\?\C:\", Disk),
                (r"D:\", Disk),
                (r"\\?\D:", Disk),
                (r"\\?\UNC\nas\share", Disk),
                (r"\\nas\share", Disk),
                (r"\\?\UNC\nas\share\reports", Ordinary),
                (r"\\?\C:\Users", Home),
                (r"\\?\C:\USERS\ANN", Home),
                (r"\\?\C:\Users\bob", Home),
                (r"\\?\C:\Users\Public\x", Ordinary),
                (r"\\?\C:\Users\ann\AppData\Local", Private),
                (r"\\?\c:\users\ann\appdata\roaming\myxterm\x", Own),
                (r"\\?\C:\Users\ann\.ssh", Private),
                (r"\\?\C:\Users\ann\Documents", Ordinary),
                (r"C:/Users/ann", Home),
                (r"\\?\C:\Windows\System32", System),
                (r"\\?\C:\Program Files (x86)", System),
                (r"\\?\C:\ProgramData\x", System),
                (r"\\?\D:\work", Ordinary),
            ],
        );
    }

    #[test]
    fn a_path_that_signs_in_somewhere_is_known_by_its_text() {
        let n = |p: &str| network(p, Os::Windows);
        for p in [
            r"\\Host\Share\a",
            r"\\?\UNC\host\share",
            r"//host/share/x/y",
            r" \\host\share",
            r"\??\UNC\host\share\z",
        ] {
            assert_eq!(n(p).as_deref(), Some(r"\\host\share"), "{p}");
        }
        for p in [
            r"\\.\pipe\x",
            r"\\?\GLOBALROOT\Device\Mup\h\s",
            r"\\host",
            r"\\?\Volume{1}\",
        ] {
            assert!(n(p).is_some(), "{p}");
        }
        for p in [r"C:\Work", r"\\?\C:\Work", "C:/Work", "relative", ""] {
            assert_eq!(n(p), None, "{p}");
        }
        assert_eq!(network(r"\\host\share", Os::Linux), None);
    }

    #[test]
    fn only_an_ordinary_folder_can_be_changed_and_a_mounted_disk_is_a_disk() {
        let env = Env::default();
        assert_eq!(classify("/data", true, Os::Linux, &env), Place::Disk);
        assert_eq!(classify("/data", false, Os::Linux, &env), Place::Ordinary);
        for p in [
            Place::Disk,
            Place::Home,
            Place::Private,
            Place::System,
            Place::Own,
        ] {
            assert!(!p.may_change() && p.wide());
        }
        assert!(Place::Ordinary.may_change() && !Place::Ordinary.wide());
    }
}
