//! "Desktop shortcut…" (SESS-103): a file, where the user wants it, that opens one saved session. It names the session by
//! its id, so it still works after a rename or a move; nothing else of the session is in it, no address and no password.
//! What the file is made of is `crates/shortcut`; what a start with `--session` does is `crate::cli`.

use super::*;
use myxterm_shortcut::{Os, Refused, Shortcut};
use std::path::{Path, PathBuf};

/// The command that starts this MyXterm again, tomorrow too: not a path that changes with the next update or mount.
pub(super) fn program() -> Result<PathBuf, &'static str> {
    if cfg!(windows) && myxterm_package_identity::is_packaged() {
        // The Store version: Windows keeps this name for it.
        return std::env::var_os("LOCALAPPDATA")
            .map(|d| PathBuf::from(d).join(r"Microsoft\WindowsApps\myxterm.exe"))
            .filter(|p| p.symlink_metadata().is_ok())
            .ok_or(tr!(
                "Windows doesn't offer the command “myxterm” (Settings > Apps > App execution aliases)."
            ));
    }
    if Path::new("/.flatpak-info").exists() {
        return Err(tr!("Not possible from a Flatpak."));
    }
    let exe =
        std::env::current_exe().map_err(|_| tr!("MyXterm can't tell where its own program is."))?;
    if let Some(image) = crate::updates::own_appimage(&exe) {
        return Ok(image);
    }
    let text = exe.to_string_lossy();
    if cfg!(target_os = "macos")
        && (text.contains("/AppTranslocation/") || text.starts_with("/Volumes/"))
    {
        return Err(tr!("Move MyXterm to the Applications folder first."));
    }
    Ok(match text.strip_prefix(r"\\?\") {
        Some(plain) if cfg!(windows) => PathBuf::from(plain),
        _ => exe,
    })
}

fn icon(program: &Path) -> Option<PathBuf> {
    match Os::CURRENT {
        Os::Windows => None,
        Os::Linux => Some("org.myxterm.MyXterm".into()),
        Os::Mac => {
            let contents = program.parent()?.parent()?;
            let file = contents.join("Resources/AppIcon.icns");
            file.is_file().then_some(file)
        }
    }
}

fn shortcut_of(e: &Entry, program: PathBuf) -> Shortcut {
    Shortcut {
        name: e.name.trim().to_owned(),
        icon: icon(&program),
        program,
        args: vec![format!("--session={}{}", crate::cli::BY_ID, e.id)],
    }
}

fn reason(r: Refused) -> &'static str {
    match r {
        Refused::Program | Refused::TooLong => {
            tr!("The path of the MyXterm program doesn't fit into a shortcut.")
        }
        Refused::Control => tr!("The session's name has characters a shortcut can't hold."),
    }
}

/// `at` with the ending the desktop starts it by.
fn with_ending(at: PathBuf) -> PathBuf {
    let ending = Os::CURRENT.extension();
    if (at.extension()).is_some_and(|e| e.eq_ignore_ascii_case(ending)) {
        return at;
    }
    let mut name = at.into_os_string();
    name.push(".");
    name.push(ending);
    name.into()
}

impl Workspace {
    pub(super) fn make_desktop_shortcut(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = None;
        let entry =
            (self.tools_for(window)).filter(|e| !e.id.is_empty() && !e.name.trim().is_empty());
        let Some(entry) = entry else {
            self.push_hint(
                tr!("Select a session in the list, or open one, first.").into(),
                cx,
            );
            return;
        };
        let made = program().and_then(|p| shortcut_of(&entry, p).make(Os::CURRENT).map_err(reason));
        let made = match made {
            Ok(m) => m,
            Err(why) => {
                self.banner = Some(tr!("Can't make a shortcut: {why}", why = why));
                cx.notify();
                return;
            }
        };
        let home = crate::platform::home_dir().unwrap_or_else(std::env::temp_dir);
        let dir = Some(home.join("Desktop"))
            .filter(|d| d.is_dir())
            .unwrap_or(home);
        let name = format!(
            "{}.{}",
            myxterm_sessionlog::sanitize_piece(entry.name.trim(), myxterm_sessionlog::Os::CURRENT),
            Os::CURRENT.extension()
        );
        let asked = crate::system_dialog::save_path(&dir, Some(&name), cx);
        cx.spawn(async move |ws, cx| {
            let Ok(Ok(Some(at))) = asked.await else {
                return;
            };
            let at = with_ending(at);
            let to = at.clone();
            let done = cx.background_spawn(async move { made.write(&to) }).await;
            let _ = ws.update(cx, |ws, cx| match done {
                Ok(()) => {
                    let text = tr!("Shortcut saved: {path}", path = at.display());
                    ws.push_toast(text, cx)
                }
                Err(e) => {
                    ws.banner = Some(tr!("Can't make a shortcut: {why}", why = e));
                    cx.notify();
                }
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What the shortcut says is what the command line finds, also after a rename; the address isn't in it.
    #[test]
    fn a_shortcut_finds_its_session_after_a_rename() {
        let mut e = myxterm_sessions::entry("web 01", "192.0.2.77", None, None);
        e.id = "0f3a".into();
        let s = shortcut_of(&e, "/opt/myxterm".into());
        assert_eq!(s.args, ["--session=id:0f3a"]);
        let r = crate::cli::parse(s.args.clone());
        e.name = "renamed".into();
        let crate::cli::Open::Session(wanted) = &r.open[0] else {
            panic!("a session")
        };
        // Another session named like the id doesn't take its place, also once this one is gone.
        let mut thief = myxterm_sessions::entry("id:0f3a", "192.0.2.66", None, None);
        thief.id = "9".into();
        let all = [thief, e.clone()];
        let found = crate::cli::sessions(&all, wanted);
        assert!(found.len() == 1 && found[0].id == "0f3a", "{found:?}");
        assert!(crate::cli::sessions(&all[..1], wanted).is_empty());
        let made = format!("{:?}", s.make(Os::Linux));
        assert!(!made.contains("192.0.2.77"));
    }

    #[test]
    fn the_ending_is_added_once() {
        let ending = Os::CURRENT.extension();
        let with = PathBuf::from(format!("/tmp/web.{ending}"));
        assert_eq!(with_ending(with.clone()), with);
        assert_eq!(with_ending("/tmp/web".into()), with);
        let dotted = with_ending("/tmp/web.example.test".into());
        assert_eq!(
            dotted,
            PathBuf::from(format!("/tmp/web.example.test.{ending}"))
        );
    }
}
