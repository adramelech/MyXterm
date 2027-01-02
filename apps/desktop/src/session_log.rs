//! Session logging in the app (TERM-014): what a pane's log is doing, the names its file template sees, and what
//! the user is told. The writing itself is `myxterm-sessionlog`; the pane wiring is in `terminal_view.rs`.

use crate::app_settings::LogSettings;
use crate::terminal_view::Identity;
use myxterm_sessionlog::{Event, Names};
use myxterm_sessions::{Entry, LogFormat, LogMode, LogOptions, LogStamps};
use std::path::PathBuf;

/// A pane's log, as the identity strip shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LogState {
    /// Started; the file isn't open yet (it is created off the UI thread).
    Starting,
    On(PathBuf),
    /// Nothing is written until Retry or Stop; the message says why.
    Failed(String),
}

/// What the workspace should tell the user about a log event, if anything.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Tell {
    /// A warning banner that stays until dismissed (never auto-withdrawn, UI_SPEC toasts rule).
    Warn(String),
    /// A short confirmation toast.
    Info(String),
}

/// The strip state after `e`, and what to tell the user (in the same event: UI_SPEC §8 "loud failure").
pub fn on_event(e: &Event) -> (Option<LogState>, Option<Tell>) {
    match e {
        Event::Opened { path } | Event::Rotated { path } => {
            (Some(LogState::On(path.clone())), None)
        }
        Event::Failed(f) => {
            let m = f.message();
            (Some(LogState::Failed(m.clone())), Some(Tell::Warn(m)))
        }
        Event::Resumed {
            path,
            unlogged_bytes,
        } => {
            let tell = if *unlogged_bytes > 0 {
                Tell::Warn(format!(
                    "Logging resumed in {}. {} received while logging had failed are missing from the log.",
                    path.display(),
                    bytes_text(*unlogged_bytes)
                ))
            } else {
                Tell::Info(format!("Logging resumed in {}.", path.display()))
            };
            (Some(LogState::On(path.clone())), Some(tell))
        }
        // A session log has no size cap (`Full` is a recording's, REC-001).
        Event::Stopped { .. } | Event::Full { .. } => (None, None),
        Event::Note(m) => (None, Some(Tell::Info(m.clone()))),
    }
}

/// How a pane logs: whether it starts by itself, and with which settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Effective {
    /// Start logging when the pane opens.
    pub auto: bool,
    pub settings: LogSettings,
}

/// The app's log settings with a saved session's own settings over them, field by field (TERM-014). The one way a
/// pane gets log settings: the automatic start, Pane → Start or stop logging and the editor's preview all use it
/// (SESSION_LOGGING_R1 M7). `forced` (a policy requiring logs for PROD) wins over the session's "never"; "never" only
/// means "not automatically", so a manual start still uses the session's folder and name.
pub fn effective(global: &LogSettings, per: Option<&LogOptions>, forced: bool) -> Effective {
    let mut s = global.clone();
    s.sub_folder = None;
    s.resume = None;
    let Some(o) = per else {
        return Effective {
            auto: global.enabled || forced,
            settings: s,
        };
    };
    let auto = forced
        || match o.mode {
            LogMode::Follow => global.enabled,
            LogMode::Always => true,
            LogMode::Never => false,
        };
    if let Some(f) = o.folder.as_deref().map(str::trim).filter(|f| !f.is_empty()) {
        if o.folder_is_absolute() {
            s.folder = f.to_string();
        } else {
            s.sub_folder = Some(f.to_string());
        }
    }
    if let Some(t) = o
        .template
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty())
    {
        s.template = t.to_string();
    }
    if let Some(x) = o.if_exists {
        s.if_exists = x;
    }
    if let Some(f) = o.format {
        s.format = match f {
            LogFormat::Plain => crate::app_settings::LogFormat::Plain,
            LogFormat::Raw => crate::app_settings::LogFormat::Raw,
        };
    }
    if let Some(t) = o.timestamps {
        s.timestamps = match t {
            LogStamps::Off => crate::app_settings::LogStamps::Off,
            LogStamps::Local => crate::app_settings::LogStamps::Local,
            LogStamps::Utc => crate::app_settings::LogStamps::Utc,
        };
    }
    Effective { auto, settings: s }
}

/// The full path a log would get now with `settings` (the editor's preview). Uses the same template expansion and
/// folder rules as a real log; a file that exists gets a number (or is appended to) when the log starts.
pub fn preview_path(settings: &LogSettings, names: &Names) -> Result<PathBuf, String> {
    let root = settings.root()?;
    let rel = myxterm_sessionlog::expand(
        &settings.template,
        names,
        &jiff::ZonedDateTime::now(),
        std::process::id(),
        myxterm_sessionlog::Os::CURRENT,
    )
    .map_err(|e| format!("file name: {e}"))?;
    Ok(root.join(rel))
}

fn bytes_text(n: u64) -> String {
    match n {
        1 => "1 byte".into(),
        n if n < 10_000 => format!("{n} bytes"),
        n if n < 10_000_000 => format!("{} KB", n / 1000),
        n => format!("{} MB", n / 1_000_000),
    }
}

/// The values a pane's file name template sees: the saved session's folder and name when there is one, otherwise
/// what the pane itself knows.
pub fn names_for(identity: &Identity, entry: Option<&Entry>, title: &str) -> Names {
    let (host, user) = match identity {
        Identity::Local { .. } | Identity::Pod { .. } => ("local".to_string(), String::new()),
        Identity::Ssh(t) => (t.host.clone(), t.user.clone().unwrap_or_default()),
        Identity::Serial { port, .. } => (
            port.rsplit(['/', '\\']).next().unwrap_or(port).to_string(),
            String::new(),
        ),
        Identity::Telnet { host, .. } => (host.clone(), String::new()),
        Identity::Rlogin(p) => (p.host.clone(), p.user.clone()),
        Identity::Mosh { label, .. } => match label.rsplit_once('@') {
            Some((u, h)) => (h.to_string(), u.to_string()),
            None => (label.clone(), String::new()),
        },
    };
    // {port}: the port the pane connects to (22 / 23 when none was given).
    let port = match identity {
        Identity::Ssh(t) => t.port.unwrap_or(22).to_string(),
        Identity::Telnet { port, .. } => port.to_string(),
        Identity::Rlogin(p) => p.port.to_string(),
        Identity::Mosh { .. } => entry.and_then(|e| e.port).unwrap_or(22).to_string(),
        Identity::Local { .. } | Identity::Pod { .. } | Identity::Serial { .. } => String::new(),
    };
    let mut names = match entry {
        Some(e) => Names {
            folder: e.folder.join("/"),
            host: if e.host.trim().is_empty() {
                host
            } else {
                e.host.trim().to_string()
            },
            // Issue #465: a session that asks each time is logged under the name that was given.
            user: e
                .user
                .clone()
                .filter(|u| !u.is_empty() && !(e.ssh.ask_sign_in && !user.is_empty()))
                .unwrap_or(user),
            session: e.name.clone(),
            port,
        },
        None => Names {
            folder: String::new(),
            host,
            user,
            session: title.to_string(),
            port,
        },
    };
    // A container's log is never mixed up with its host's (CONTAINERS_R1 M4).
    if let Some(p) = identity.container() {
        names.host = format!("{}+{}", names.host, p.name);
    }
    names
}

/// The logging part of an administrator policy (UI_SPEC §8: "policy can force logging for PROD"). There is no
/// policy file yet (P1), so [`LogPolicy::current`] forces nothing; the path is exercised by a fixture.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LogPolicy {
    pub force_prod: bool,
}

impl LogPolicy {
    pub fn current() -> LogPolicy {
        LogPolicy::default()
    }

    /// Whether logging must run on a pane (it starts by itself and Stop is refused).
    pub fn forces(&self, prod: bool) -> bool {
        self.force_prod && prod
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connect::SshTarget;
    use myxterm_sessionlog::{Failure, FailureKind};

    fn ssh() -> Identity {
        Identity::Ssh(SshTarget {
            user: Some("ops".into()),
            host: "core1.example.test".into(),
            port: None,
            jump: None,
            identity_file: None,
            options: Default::default(),
            term: None,
            container: None,
            team: false,
            files: None,
            apart: None,
            root: None,
        })
    }

    #[test]
    fn a_failure_is_a_strip_state_and_a_lasting_warning_in_the_same_event() {
        let f = Failure {
            kind: FailureKind::DiskFull,
            path: Some("/logs/x.log".into()),
            detail: "No space left on device".into(),
        };
        let (state, tell) = on_event(&Event::Failed(f));
        let Some(LogState::Failed(m)) = state else {
            panic!("no failure state: {state:?}")
        };
        assert_eq!(tell, Some(Tell::Warn(m.clone())));
        assert!(m.contains("disk is full"), "{m}");
    }

    #[test]
    fn resuming_after_a_gap_says_what_is_missing() {
        let (s, t) = on_event(&Event::Resumed {
            path: "/l/a.log".into(),
            unlogged_bytes: 12_345,
        });
        assert_eq!(s, Some(LogState::On("/l/a.log".into())));
        let Some(Tell::Warn(m)) = t else {
            panic!("{t:?}")
        };
        assert!(m.contains("12 KB") && m.contains("missing"), "{m}");
        let (_, t) = on_event(&Event::Resumed {
            path: "/l/b.log".into(),
            unlogged_bytes: 0,
        });
        assert!(matches!(t, Some(Tell::Info(_))));
        assert_eq!(
            on_event(&Event::Opened {
                path: "/l/c.log".into()
            }),
            (Some(LogState::On("/l/c.log".into())), None)
        );
    }

    #[test]
    fn names_come_from_the_saved_session_or_the_pane() {
        let e = Entry {
            name: "Core 1".into(),
            folder: vec!["DC-East".into(), "Core".into()],
            host: "core1.example.test".into(),
            user: Some("netops".into()),
            ..Entry::default()
        };
        let n = names_for(&ssh(), Some(&e), "ignored");
        assert_eq!(n.folder, "DC-East/Core");
        assert_eq!(n.session, "Core 1");
        assert_eq!(n.user, "netops", "the saved user wins");
        assert_eq!(n.host, "core1.example.test");
        let n = names_for(&ssh(), None, "ops@core1");
        assert_eq!(
            (n.folder.as_str(), n.host.as_str(), n.user.as_str()),
            ("", "core1.example.test", "ops")
        );
        assert_eq!(n.session, "ops@core1");
        let local = names_for(
            &Identity::Local {
                shell: "zsh".into(),
            },
            None,
            "zsh",
        );
        assert_eq!(local.host, "local");
        let serial = names_for(
            &Identity::Serial {
                port: "/dev/cu.usbserial-1".into(),
                settings: "9600 8N1".into(),
                break_len: std::time::Duration::from_millis(250),
            },
            None,
            "x",
        );
        assert_eq!(serial.host, "cu.usbserial-1");
        assert_eq!(serial.port, "");
        assert_eq!(names_for(&ssh(), None, "x").port, "22");
    }

    fn global() -> LogSettings {
        LogSettings {
            enabled: false,
            folder: std::env::temp_dir()
                .join("myxterm-logs")
                .to_string_lossy()
                .into_owned(),
            ..LogSettings::default()
        }
    }

    /// TERM-014: session fields win one by one; absent ones follow the app.
    #[test]
    fn session_settings_override_the_app_field_by_field() {
        let g = global();
        let none = effective(&g, None, false);
        assert!(!none.auto);
        assert_eq!(none.settings, g);
        let follow = effective(&g, Some(&LogOptions::default()), false);
        assert_eq!(follow, none, "an empty table is the app settings");
        let o = LogOptions {
            mode: LogMode::Always,
            folder: Some("DC-East/Core".into()),
            template: Some("{host}.log".into()),
            if_exists: Some(myxterm_sessions::LogIfExists::Append),
            format: Some(LogFormat::Raw),
            timestamps: Some(LogStamps::Utc),
            record: false,
        };
        let e = effective(&g, Some(&o), false);
        assert!(e.auto, "always starts even with the app switch off");
        assert_eq!(
            e.settings.folder, g.folder,
            "a relative folder stays inside"
        );
        assert_eq!(e.settings.sub_folder.as_deref(), Some("DC-East/Core"));
        assert_eq!(e.settings.template, "{host}.log");
        assert_eq!(e.settings.if_exists, myxterm_sessions::LogIfExists::Append);
        assert_eq!(e.settings.format, crate::app_settings::LogFormat::Raw);
        assert_eq!(e.settings.timestamps, crate::app_settings::LogStamps::Utc);
        assert_eq!(e.settings.lock_input, g.lock_input, "not overridable");
        let root = e.settings.root().expect("root");
        assert!(root.starts_with(std::env::temp_dir().join("myxterm-logs")));
        assert!(root.ends_with("DC-East/Core"));
        // Only the template changes; everything else follows the app.
        let t = LogOptions {
            template: Some("{session}.txt".into()),
            ..LogOptions::default()
        };
        let e = effective(&g, Some(&t), false);
        assert_eq!(e.settings.template, "{session}.txt");
        assert_eq!(e.settings.format, g.format);
        assert!(!e.auto);
    }

    #[test]
    fn never_means_not_automatically_and_policy_wins() {
        let g = LogSettings {
            enabled: true,
            ..global()
        };
        let never = LogOptions {
            mode: LogMode::Never,
            template: Some("{host}.log".into()),
            ..LogOptions::default()
        };
        let e = effective(&g, Some(&never), false);
        assert!(!e.auto, "never beats the app switch");
        assert_eq!(
            e.settings.template, "{host}.log",
            "a manual start uses the session's name"
        );
        assert!(
            effective(&g, Some(&never), true).auto,
            "a PROD policy beats never"
        );
        assert!(effective(&global(), None, true).auto);
    }

    #[test]
    fn the_preview_is_the_real_expansion() {
        let g = global();
        let o = LogOptions {
            folder: Some("Lab".into()),
            template: Some("{host}_{port}".into()),
            ..LogOptions::default()
        };
        let e = effective(&g, Some(&o), false);
        let n = names_for(&ssh(), None, "x");
        let p = preview_path(&e.settings, &n).expect("preview");
        assert_eq!(
            p,
            std::env::temp_dir()
                .join("myxterm-logs")
                .join("Lab")
                .join("core1.example.test_22.log"),
            "same folder rules and forced .log as a real log"
        );
    }

    #[test]
    fn a_policy_fixture_forces_logging_on_prod_panes_only() {
        let p = LogPolicy { force_prod: true };
        assert!(p.forces(true));
        assert!(!p.forces(false));
        assert!(
            !LogPolicy::current().forces(true),
            "no policy file: nothing forced"
        );
    }
}
