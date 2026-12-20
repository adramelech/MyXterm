//! "Copy config" for a paired client (MCP-001 step 3d, design addendum 7.5): the exact snippet that makes Claude Code,
//! Codex CLI or OpenCode start `myxterm mcp --client <id>`. MyXterm writes nothing into the clients' own files; the
//! human pastes the snippet. Every generator is tested by parsing its output back (JSON, TOML) or running it through
//! a stub that prints its argv (POSIX shell).

use std::path::Path;

/// The programs a client can be added for. One client id per program, so the audit log names the agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Program {
    ClaudeCode,
    Codex,
    OpenCode,
}

impl Program {
    pub(crate) const ALL: [Program; 3] = [Program::ClaudeCode, Program::Codex, Program::OpenCode];

    /// The value stored in the clients file, and the client id's prefix.
    pub(crate) fn key(self) -> &'static str {
        match self {
            Program::ClaudeCode => "claude-code",
            Program::Codex => "codex",
            Program::OpenCode => "opencode",
        }
    }

    pub(crate) fn from_key(k: &str) -> Option<Program> {
        Program::ALL.into_iter().find(|p| p.key() == k)
    }

    /// Product names, never translated.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Program::ClaudeCode => "Claude Code", // l10n: not-ui product name
            Program::Codex => "Codex CLI",        // l10n: not-ui product name
            Program::OpenCode => "OpenCode",      // l10n: not-ui product name
        }
    }
}

/// The name under which the clients list the server.
pub(crate) const SERVER_NAME: &str = "myxterm";

/// Why there is no snippet for this copy of MyXterm.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum NoSnippet {
    /// macOS runs it from a translocated or mounted copy: the path changes on the next start.
    MoveToApplications,
    /// The program's path is not valid UTF-8: no client config format can carry it safely.
    PathNotUtf8,
    /// The program's path could not be found.
    Unknown,
    /// A Flatpak: the path inside the sandbox can't be started from the host (not built yet).
    Flatpak,
    /// Windows: the agents endpoint and its snippet forms come with the named-pipe step.
    Windows,
}

/// Where this copy of MyXterm runs, as [`launcher_from`] needs it.
#[derive(Debug, Default)]
pub(crate) struct Here<'a> {
    /// `$APPIMAGE` and `$APPDIR`, set by the AppImage runtime (and inherited by anything started from an AppImage).
    pub appimage: Option<&'a Path>,
    pub appdir: Option<&'a Path>,
    /// The program as started (`current_exe`, symlinks kept: a stable `bin` link survives updates; review S10).
    pub exe: Option<&'a Path>,
    pub flatpak: bool,
}

/// The stable command that starts this install of MyXterm: the AppImage file for an AppImage, else the program as
/// started.
pub(crate) fn launcher() -> Result<String, NoSnippet> {
    let appimage = std::env::var_os("APPIMAGE");
    let appdir = std::env::var_os("APPDIR");
    let exe = std::env::current_exe().ok();
    launcher_from(&Here {
        appimage: appimage.as_deref().map(Path::new),
        appdir: appdir.as_deref().map(Path::new),
        exe: exe.as_deref(),
        flatpak: Path::new("/.flatpak-info").exists(),
    })
}

pub(crate) fn launcher_from(h: &Here) -> Result<String, NoSnippet> {
    if cfg!(windows) {
        return Err(NoSnippet::Windows);
    }
    if h.flatpak {
        return Err(NoSnippet::Flatpak);
    }
    let exe = h.exe.ok_or(NoSnippet::Unknown)?;
    // `$APPIMAGE` names this program only when this program runs from inside `$APPDIR`: a .deb or .rpm MyXterm
    // started from another AppImage's terminal inherits both (review M3).
    let path = match (h.appimage, h.appdir) {
        (Some(a), Some(d)) if a.is_absolute() && d.is_absolute() && exe.starts_with(d) => a,
        _ => exe,
    };
    let s = path.to_str().ok_or(NoSnippet::PathNotUtf8)?;
    if cfg!(target_os = "macos") && (s.contains("/AppTranslocation/") || s.starts_with("/Volumes/"))
    {
        return Err(NoSnippet::MoveToApplications);
    }
    Ok(s.to_string())
}

/// One snippet and where it goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Snippet {
    pub kind: SnippetKind,
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SnippetKind {
    /// A command to run once in a POSIX shell.
    PosixCommand,
    /// A fragment to add to `~/.codex/config.toml`.
    CodexToml,
    /// A fragment to merge into OpenCode's global `opencode.json`.
    OpenCodeJson,
}

/// The arguments after the program: the bridge subcommand and the client id.
fn bridge_args(client: &str) -> [String; 3] {
    ["mcp".into(), "--client".into(), client.into()]
}

/// The snippet for `program`, starting `exe` as client `client`.
pub(crate) fn snippet(program: Program, exe: &str, client: &str) -> Snippet {
    match program {
        Program::ClaudeCode => {
            let mut argv: Vec<String> = vec![
                "claude".into(),
                "mcp".into(),
                "add".into(),
                // For every project of this user, not only the folder it is run in (review S10).
                "--scope".into(),
                "user".into(),
                SERVER_NAME.into(),
                "--".into(),
            ];
            argv.push(exe.into());
            argv.extend(bridge_args(client));
            Snippet {
                kind: SnippetKind::PosixCommand,
                text: argv
                    .iter()
                    .map(|a| posix_quote(a))
                    .collect::<Vec<_>>()
                    .join(" "),
            }
        }
        Program::Codex => {
            let mut server = toml::map::Map::new();
            server.insert("command".into(), toml::Value::String(exe.into()));
            server.insert(
                "args".into(),
                toml::Value::Array(
                    bridge_args(client)
                        .into_iter()
                        .map(toml::Value::String)
                        .collect(),
                ),
            );
            let mut servers = toml::map::Map::new();
            servers.insert(SERVER_NAME.into(), toml::Value::Table(server));
            let mut root = toml::map::Map::new();
            root.insert("mcp_servers".into(), toml::Value::Table(servers));
            Snippet {
                kind: SnippetKind::CodexToml,
                text: toml::to_string(&toml::Value::Table(root)).unwrap_or_default(),
            }
        }
        Program::OpenCode => {
            let mut command = vec![serde_json::Value::String(exe.into())];
            command.extend(
                bridge_args(client)
                    .into_iter()
                    .map(serde_json::Value::String),
            );
            let v = serde_json::json!({
                "mcp": {
                    SERVER_NAME: {
                        "type": "local",
                        "command": command,
                        "enabled": true
                    }
                }
            });
            Snippet {
                kind: SnippetKind::OpenCodeJson,
                text: serde_json::to_string_pretty(&v).unwrap_or_default(),
            }
        }
    }
}

/// One POSIX shell word: bare when it is only safe characters, else in single quotes with `'` written `'\''`.
pub(crate) fn posix_quote(s: &str) -> String {
    let safe = !s.is_empty()
        && s.chars().all(|c| {
            c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/' | ':' | '=' | '+' | ',')
        });
    if safe {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', r"'\''"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Paths with every character that has broken a quoting before.
    const PATHS: &[&str] = &[
        "/Applications/MyXterm.app/Contents/MacOS/myxterm",
        "/home/a b/My Apps/MyXterm-0.1.5-x86_64.AppImage",
        "/opt/it's \"quoted\"/myxterm",
        "/tmp/a&b%c(d)$e`f\\g/myxterm",
        "/home/Пётр/应用/myxterm",
    ];
    const CLIENT: &str = "codex-7f3a";

    fn argv_tail(exe: &str) -> Vec<String> {
        let mut v = vec![exe.to_string()];
        v.extend(bridge_args(CLIENT));
        v
    }

    #[test]
    fn codex_toml_parses_back_to_the_same_command() {
        for exe in PATHS {
            let s = snippet(Program::Codex, exe, CLIENT);
            assert_eq!(s.kind, SnippetKind::CodexToml);
            let v: toml::Value =
                toml::from_str(&s.text).unwrap_or_else(|e| panic!("{e}\n{}", s.text));
            let server = &v["mcp_servers"][SERVER_NAME];
            assert_eq!(server["command"].as_str(), Some(*exe));
            let args: Vec<&str> = server["args"]
                .as_array()
                .unwrap()
                .iter()
                .map(|a| a.as_str().unwrap())
                .collect();
            assert_eq!(args, ["mcp", "--client", CLIENT]);
        }
    }

    #[test]
    fn opencode_json_parses_back_to_the_same_command() {
        for exe in PATHS {
            let s = snippet(Program::OpenCode, exe, CLIENT);
            let v: serde_json::Value = serde_json::from_str(&s.text).unwrap();
            let server = &v["mcp"][SERVER_NAME];
            assert_eq!(server["type"], "local");
            assert_eq!(server["enabled"], true);
            let command: Vec<String> = server["command"]
                .as_array()
                .unwrap()
                .iter()
                .map(|a| a.as_str().unwrap().to_string())
                .collect();
            assert_eq!(command, argv_tail(exe));
        }
    }

    /// The Claude Code command, run by a real POSIX shell with `claude` replaced by a stub that prints its argv one
    /// per line: every argument arrives as written.
    #[cfg(unix)]
    #[test]
    fn the_claude_code_command_survives_a_real_shell() {
        let dir = std::env::temp_dir().join(format!("myxterm-stub-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let stub = dir.join("claude");
        std::fs::write(
            &stub,
            "#!/bin/sh\nfor a in \"$@\"; do printf '%s\\n' \"$a\"; done\n",
        )
        .unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();
        for exe in PATHS {
            let s = snippet(Program::ClaudeCode, exe, CLIENT);
            assert_eq!(s.kind, SnippetKind::PosixCommand);
            let out = std::process::Command::new("/bin/sh")
                .arg("-c")
                .arg(&s.text)
                .env("PATH", &dir)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
            let got: Vec<String> = String::from_utf8(out.stdout)
                .unwrap()
                .lines()
                .map(str::to_string)
                .collect();
            let mut want: Vec<String> = ["mcp", "add", "--scope", "user", SERVER_NAME, "--"]
                .map(String::from)
                .to_vec();
            want.extend(argv_tail(exe));
            assert_eq!(got, want, "{}", s.text);
        }
    }

    #[test]
    fn a_moving_or_unreadable_path_gets_no_snippet() {
        let exe = |p: &'static str| Here {
            exe: Some(Path::new(p)),
            ..Here::default()
        };
        if cfg!(windows) {
            assert_eq!(launcher_from(&exe("C:/x.exe")), Err(NoSnippet::Windows));
            return;
        }
        assert_eq!(
            launcher_from(&exe("/usr/bin/myxterm")).unwrap(),
            "/usr/bin/myxterm"
        );
        let img = Path::new("/home/u/Apps/MyXterm.AppImage");
        let mounted = Path::new("/tmp/.mount_x");
        assert_eq!(
            launcher_from(&Here {
                appimage: Some(img),
                appdir: Some(mounted),
                exe: Some(Path::new("/tmp/.mount_x/usr/bin/myxterm")),
                flatpak: false,
            })
            .unwrap(),
            "/home/u/Apps/MyXterm.AppImage"
        );
        // Review M3: another AppImage's variables, inherited by an installed MyXterm, are not this program.
        assert_eq!(
            launcher_from(&Here {
                appimage: Some(Path::new("/home/u/Apps/Other.AppImage")),
                appdir: Some(Path::new("/tmp/.mount_other")),
                exe: Some(Path::new("/usr/bin/myxterm")),
                flatpak: false,
            })
            .unwrap(),
            "/usr/bin/myxterm"
        );
        assert_eq!(
            launcher_from(&Here {
                flatpak: true,
                ..exe("/app/bin/myxterm")
            }),
            Err(NoSnippet::Flatpak)
        );
        assert_eq!(launcher_from(&Here::default()), Err(NoSnippet::Unknown));
        if cfg!(target_os = "macos") {
            for moving in [
                "/private/var/folders/x/AppTranslocation/1234/d/MyXterm.app/Contents/MacOS/myxterm",
                "/Volumes/MyXterm/MyXterm.app/Contents/MacOS/myxterm",
            ] {
                assert_eq!(
                    launcher_from(&Here {
                        exe: Some(Path::new(moving)),
                        ..Here::default()
                    }),
                    Err(NoSnippet::MoveToApplications)
                );
            }
        }
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            let bad = std::ffi::OsStr::from_bytes(b"/opt/\xff/myxterm");
            assert_eq!(
                launcher_from(&Here {
                    exe: Some(Path::new(bad)),
                    ..Here::default()
                }),
                Err(NoSnippet::PathNotUtf8)
            );
        }
    }

    #[test]
    fn programs_round_trip_through_their_keys() {
        for p in Program::ALL {
            assert_eq!(Program::from_key(p.key()), Some(p));
            assert!(myxterm_agent_policy::grants::valid_client_id(&format!(
                "{}-7f3a",
                p.key()
            )));
        }
    }
}
