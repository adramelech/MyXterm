//! The folder on the server a paste goes to.

/// What is wrong with a folder somebody typed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BadFolder {
    Empty,
    NotAbsolute,
    /// Control characters, or longer than a path can be.
    Unusable,
}

const MAX_PATH: usize = 4096;

/// Whether a server's start folder is one of Windows OpenSSH (`/C:/Users/name`).
pub fn is_windows(home: &str) -> bool {
    drive(home).is_some()
}

/// `/C:` or `/C:/…` → the drive's letter.
fn drive(path: &str) -> Option<char> {
    let mut c = path.strip_prefix('/')?.chars();
    let letter = c.next().filter(char::is_ascii_alphabetic)?;
    (c.next() == Some(':') && matches!(c.next(), None | Some('/'))).then_some(letter)
}

/// A path of Windows OpenSSH as programs there spell it: `/C:/Users/a b` → `C:\Users\a b`.
pub fn windows_spelling(path: &str) -> String {
    match drive(path) {
        Some(_) => path[1..].replace('/', "\\"),
        None => path.to_string(),
    }
}

/// The folder as the file channel wants it. `~` is the login's start folder `home`; on a Windows host `C:\folder` is
/// understood too.
pub fn folder(typed: &str, home: &str) -> Result<String, BadFolder> {
    let typed = typed.trim();
    if typed.is_empty() {
        return Err(BadFolder::Empty);
    }
    if typed.len() > MAX_PATH || typed.chars().any(char::is_control) {
        return Err(BadFolder::Unusable);
    }
    let home = home.trim_end_matches('/');
    let mut path = match typed.strip_prefix('~') {
        Some(rest) if home.starts_with('/') && (rest.is_empty() || rest.starts_with('/')) => {
            format!("{home}{rest}")
        }
        _ => typed.to_string(),
    };
    if is_windows(home) {
        path = path.replace('\\', "/");
        if drive(&format!("/{path}")).is_some() {
            path.insert(0, '/');
        }
    }
    if !path.starts_with('/') {
        return Err(BadFolder::NotAbsolute);
    }
    let end = path.trim_end_matches('/');
    Ok(if end.is_empty() { "/" } else { end }.to_string())
}

/// A folder of our own under the login's temporary folder: a name nobody can guess, so nobody can be there first.
pub fn private_folder(temp: &str) -> std::io::Result<String> {
    let name = crate::random_hex(8)?;
    Ok(format!("{}/myxterm-{name}", temp.trim_end_matches('/')))
}

/// A picture's name: `stamp` is the time as `20261225-104210`.
pub fn picture_name(stamp: &str, extension: &str) -> String {
    format!("picture-{stamp}.{extension}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_typed_folder_is_checked() {
        let f = |t| folder(t, "/home/me");
        assert_eq!(f("/srv/app/").as_deref(), Ok("/srv/app"));
        assert_eq!(f(" /srv/a b ").as_deref(), Ok("/srv/a b"));
        assert_eq!(f("/").as_deref(), Ok("/"));
        assert_eq!(f("~").as_deref(), Ok("/home/me"));
        assert_eq!(f("~/up").as_deref(), Ok("/home/me/up"));
        assert_eq!(f("~other/up"), Err(BadFolder::NotAbsolute));
        assert_eq!(f("up"), Err(BadFolder::NotAbsolute));
        assert_eq!(f("  "), Err(BadFolder::Empty));
        assert_eq!(f("/a\nb"), Err(BadFolder::Unusable));
        assert_eq!(folder("~", ""), Err(BadFolder::NotAbsolute));
    }

    #[test]
    fn windows_hosts_are_told_by_their_start_folder() {
        assert!(is_windows("/C:/Users/me"));
        for no in ["/home/me", "/c", "C:/Users", "/CC:/x", "/C:x"] {
            assert!(!is_windows(no), "{no}");
        }
        let f = |t| folder(t, "/C:/Users/me");
        assert_eq!(f(r"D:\in box").as_deref(), Ok("/D:/in box"));
        assert_eq!(f("~").as_deref(), Ok("/C:/Users/me"));
        assert_eq!(windows_spelling("/C:/Users/a b.png"), r"C:\Users\a b.png");
        assert_eq!(windows_spelling("/srv/x"), "/srv/x");
    }

    #[test]
    fn the_private_folder_is_under_the_temporary_one() {
        let a = private_folder("/tmp/").expect("random");
        assert!(a.starts_with("/tmp/myxterm-") && a.len() == "/tmp/myxterm-".len() + 16);
        assert_ne!(a, private_folder("/tmp").expect("random"));
    }
}
