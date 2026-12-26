//! The off-switch of MyXterm's own X server (SSH-018, gate R2 M6): the server builds that must not start any more, in a
//! tracked file that every release reads by itself. A copy that never saw the release with the stop learns it from the
//! next one, so the number may never fall again: `cargo xtask stop-x-server <build>` raises it and nothing lowers it.

use std::path::Path;
use std::process::Command;

pub const FILE: &str = "packaging/windows/x-server-stop";
const BUILD_IN: &str = "crates/x-server/src/start.rs";

/// The one number among the comments.
fn number(text: &str) -> Option<u32> {
    let mut lines = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'));
    let n = lines.next()?.parse().ok()?;
    lines.next().is_none().then_some(n)
}

/// The number in the file. A file that is gone or damaged stops the release, it never means "none".
pub fn read(root: &Path) -> Result<u32, String> {
    let text = std::fs::read_to_string(root.join(FILE)).map_err(|e| format!("{FILE}: {e}"))?;
    number(&text).ok_or_else(|| format!("{FILE}: must have one number"))
}

fn git(root: &Path, args: &[&str]) -> Option<String> {
    let o = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(args)
        .output()
        .ok()?;
    (o.status.success()).then(|| String::from_utf8_lossy(&o.stdout).into_owned())
}

/// The highest number this checkout's history knows, on every branch. A shallow checkout knows little: CI compares with
/// the pull request's base as well (ci.yml, "The X server's stop number only rises").
fn highest(root: &Path) -> u32 {
    let commits = git(root, &["log", "--all", "--format=%H", "--", FILE]).unwrap_or_default();
    commits
        .lines()
        .filter_map(|c| git(root, &["show", &format!("{c}:{FILE}")]))
        .filter_map(|t| number(&t))
        .max()
        .unwrap_or(0)
}

/// What a release says: the number in the file, which isn't below any earlier one. `None`: nothing was ever stopped.
pub fn for_release(root: &Path) -> Result<Option<u32>, String> {
    let (n, before) = (read(root)?, highest(root));
    if n < before {
        return Err(format!(
            "{FILE} says {n}, but builds up to {before} were stopped before: the number can only rise"
        ));
    }
    Ok((n > 0).then_some(n))
}

/// `cargo xtask stop-x-server <build>`
pub fn raise(root: &Path, to: &str) -> Result<String, String> {
    let to: u32 = to.parse().map_err(|_| "stop-x-server: a build number")?;
    let now = read(root)?.max(highest(root));
    if to <= now {
        return Err(format!(
            "builds up to {now} are stopped already; the number can only rise"
        ));
    }
    // Too high a number can't be taken back: it would stop the repaired server too.
    let source =
        std::fs::read_to_string(root.join(BUILD_IN)).map_err(|e| format!("{BUILD_IN}: {e}"))?;
    let built: u32 = source
        .split_once("pub const SERVER_BUILD: u32 = ")
        .and_then(|(_, r)| r.split_once(';'))
        .and_then(|(n, _)| n.parse().ok())
        .ok_or_else(|| format!("{BUILD_IN}: no SERVER_BUILD"))?;
    if to > built {
        return Err(format!(
            "there is no build {to} yet (SERVER_BUILD is {built})"
        ));
    }
    let path = root.join(FILE);
    let text = std::fs::read_to_string(&path).map_err(|e| format!("{FILE}: {e}"))?;
    let lines: Vec<String> = text
        .lines()
        .map(|l| match l.starts_with('#') {
            true => l.to_string(),
            false => to.to_string(),
        })
        .collect();
    std::fs::write(&path, lines.join("\n") + "\n").map_err(|e| format!("{FILE}: {e}"))?;
    Ok(format!(
        "{FILE}: builds up to {to} must not start, from the next signed release on"
    ))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A checkout with the file saying `n`, committed.
    pub(crate) fn checkout(n: &str) -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        for f in [FILE, BUILD_IN] {
            std::fs::create_dir_all(d.path().join(f).parent().unwrap()).unwrap();
        }
        std::fs::write(
            d.path().join(BUILD_IN),
            "pub const SERVER_BUILD: u32 = 5;\n",
        )
        .unwrap();
        run(d.path(), &["init", "-q"]);
        commit(d.path(), n);
        d
    }

    fn run(root: &Path, args: &[&str]) {
        let who = [
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.org",
            "-c",
            "commit.gpgsign=false",
        ];
        let args: Vec<&str> = who.iter().chain(args).copied().collect();
        assert!(git(root, &args).is_some(), "{args:?}");
    }

    fn commit(root: &Path, n: &str) {
        std::fs::write(root.join(FILE), format!("# text\n{n}\n")).unwrap();
        run(root, &["add", "-A"]);
        run(root, &["commit", "-q", "-m", n]);
    }

    #[test]
    fn the_number_only_rises() {
        let d = checkout("0");
        let r = d.path();
        assert_eq!(for_release(r), Ok(None));
        raise(r, "2").unwrap();
        assert_eq!(read(r), Ok(2));
        assert_eq!(for_release(r), Ok(Some(2)));
        for lower in ["2", "1", "0", "-1", "x"] {
            assert!(raise(r, lower).is_err(), "{lower}");
        }
        assert!(raise(r, "6").unwrap_err().contains("no build 6 yet"));
        // Lowered by hand after it was committed: no release is made with it, and it can't be raised to less either.
        commit(r, "4");
        commit(r, "1");
        assert!(for_release(r).unwrap_err().contains("can only rise"));
        assert!(raise(r, "3").is_err());
        // Never "none" by accident.
        for bad in ["", "1\n2", "none"] {
            std::fs::write(r.join(FILE), bad).unwrap();
            assert!(for_release(r).is_err(), "{bad:?}");
        }
        std::fs::remove_file(r.join(FILE)).unwrap();
        assert!(for_release(r).is_err());
    }

    #[test]
    fn the_file_of_this_repository_is_right() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        for_release(root).unwrap();
    }
}
