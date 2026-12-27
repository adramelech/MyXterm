//! Before the system's ssh connects to a host that a team has chosen (TEAM-001, review R2 N1): it is asked what comes out of
//! the final command line and this person's ssh config. It sits where a pane starts a process, so opening, splitting,
//! duplicating, reconnecting, a workspace and "terminal here" all pass it.
//!
//! The question may take a while (a `Match exec` of the config), so it runs on the I/O thread of a session that never opens:
//! a refusal ends that session with the reason, like any connection that fails; else ssh takes its place in the pane.

use crate::terminal_view::{Identity, Launch};
use myxterm_l10n::tr;
use myxterm_terminal::{Command, StreamSpec};
use myxterm_tunnels::config_check::{self, Refused};
use std::sync::mpsc;

/// The answer isn't there yet: the pane shows a session that only waits.
pub(crate) struct Waiting {
    /// Which of the pane's sessions waits.
    pub id: u64,
    pub launch: Launch,
    /// What the pane shows above the new session.
    pub prelude: Vec<u8>,
    pub hold: Hold,
}

/// While it is there, the waiting session doesn't end.
pub(crate) struct Hold(#[allow(dead_code)] mpsc::Sender<()>);

/// The session that asks, and what tells that nothing speaks against connecting.
pub(crate) struct Question {
    pub spec: StreamSpec,
    pub fine: futures::channel::oneshot::Receiver<()>,
    pub hold: Hold,
}

/// `None`: no team chose where `cmd` goes, or it isn't ssh with a config.
pub(crate) fn question(cmd: &Command, identity: &Identity) -> Option<Question> {
    let Identity::Ssh(target) = identity else {
        return None;
    };
    let allowed = target.allowed()?;
    let (program, args, env) = (cmd.program.clone()?, cmd.args.clone(), cmd.env.clone());
    let (tell, fine) = futures::channel::oneshot::channel();
    let (hold, held) = mpsc::channel::<()>();
    let connect = move || {
        config_check::check(&program, &args, &env, &allowed)
            .map_err(|e| std::io::Error::other(refused(&e)))?;
        if tell.send(()).is_ok() {
            // Until ssh has taken this session's place, or the pane is gone.
            let _ = held.recv();
        }
        Err(std::io::Error::from(std::io::ErrorKind::Interrupted))
    };
    Some(Question {
        spec: StreamSpec {
            connecting: None,
            connect: Box::new(connect),
        },
        fine,
        hold: Hold(hold),
    })
}

/// Why nothing was connected, and the two ways out.
pub(crate) fn refused(e: &Refused) -> String {
    match e {
        Refused::Adds(line) => tr!(
            safety,
            "Your ssh config adds {line} to this host, which your team has chosen. Change the config, or set this session to the built-in engine.",
            line = line
        ),
        Refused::NotAsked => tr!(
            safety,
            "ssh didn't say what your ssh config adds to this host, which your team has chosen. Connect again, or set this session to the built-in engine."
        )
        .to_owned(),
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::terminal_view::TerminalView;
    use gpui::{Entity, TestAppContext};
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    /// A folder with an ssh of our own: `-G` gets the text of `config` (`-F none -G` that of `own`), a connection writes
    /// "connected" and stays.
    struct Fake(PathBuf);

    impl Fake {
        fn new(name: &str, config: &str) -> Fake {
            let dir =
                std::env::temp_dir().join(format!("myxterm-gate-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).expect("dir");
            let d = dir.display();
            let text = format!(
                "#!/bin/sh\ncase \"$1 $2 $3\" in\n\"-G -F none\") cat '{d}/own'; exit 0;;\n\
                 \"-G \"*) while [ -e '{d}/hold' ]; do sleep 0.05; done; cat '{d}/config'; exit 0;;\nesac\n\
                 echo run >> '{d}/runs'\necho connected\nexec sleep 60\n"
            );
            std::fs::write(dir.join("ssh"), text).expect("script");
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::Permissions::from_mode(0o755);
            std::fs::set_permissions(dir.join("ssh"), mode).expect("mode");
            std::fs::write(dir.join("own"), "dynamicforward [127.0.0.1]:1081\n").expect("own");
            let f = Fake(dir);
            f.config(config);
            f
        }

        fn config(&self, text: &str) {
            let own = "dynamicforward [127.0.0.1]:1081\n";
            std::fs::write(self.0.join("config"), format!("{own}{text}")).expect("config");
        }

        fn runs(&self) -> usize {
            let text = std::fs::read_to_string(self.0.join("runs")).unwrap_or_default();
            text.lines().count()
        }

        fn command(&self) -> Command {
            Command {
                program: Some(self.0.join("ssh").to_string_lossy().into_owned()),
                args: vec!["--".into(), "db1".into()],
                ..Command::default()
            }
        }
    }

    impl Drop for Fake {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn identity(team: bool) -> Identity {
        let mut t = crate::connect::parse("ssh db1").expect("target");
        t.team = team;
        t.options.engine = Some(myxterm_sessions::Engine::System);
        t.options.forwards = vec![myxterm_sessions::SessionForward {
            kind: myxterm_sessions::ForwardKind::Dynamic,
            bind: "127.0.0.1".into(),
            port: 1081,
            to_host: String::new(),
            to_port: 0,
            network: false,
        }];
        Identity::Ssh(t)
    }

    /// Until `done`, at most ten seconds: processes start and threads answer.
    fn until(cx: &mut TestAppContext, mut done: impl FnMut(&mut TestAppContext) -> bool) -> bool {
        for _ in 0..200 {
            cx.run_until_parked();
            if done(cx) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        false
    }

    fn shows(v: &Entity<TerminalView>, what: &str, cx: &mut TestAppContext) -> bool {
        until(cx, |cx| {
            v.read_with(cx, |v, _| v.text_for_test()).contains(what)
        })
    }

    fn open(f: &Fake, team: bool, cx: &mut TestAppContext) -> Entity<TerminalView> {
        cx.update(|cx| TerminalView::open(f.command(), identity(team), cx))
            .expect("a pane")
    }

    /// REG-296, review R2 N1: the pane says which line of the config stands against it, and ssh never connects; the next
    /// try asks anew.
    #[gpui::test]
    #[cfg_attr(
        feature = "mac-app-store",
        ignore = "the system's ssh, which reads the config, is not started in this edition"
    )]
    fn a_config_that_adds_something_stops_the_pane(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let f = Fake::new("adds", "remoteforward 2222 [localhost]:22\n");
        let v = open(&f, true, cx);
        assert!(until(cx, |cx| v.read_with(cx, |v, _| v.exited())));
        let said = v.read_with(cx, |v, _| v.link().reason().unwrap_or_default().to_owned());
        assert!(said.contains("RemoteForward 2222 [localhost]:22"), "{said}");
        assert_eq!(f.runs(), 0);

        f.config("");
        v.update(cx, |v, cx| {
            v.restart(Launch::Pty(f.command()), identity(true), cx)
        })
        .expect("again");
        assert!(shows(&v, "connected", cx));
        assert_eq!(f.runs(), 1);
        assert!(!v.read_with(cx, |v, _| v.exited()));

        // Reconnect with the line back in the config.
        f.config("gssapidelegatecredentials yes\n");
        v.update(cx, |v, cx| {
            v.restart(Launch::Pty(f.command()), identity(true), cx)
        })
        .expect("again");
        assert!(until(cx, |cx| v.read_with(cx, |v, _| v.exited())));
        assert_eq!(f.runs(), 1);
    }

    /// The same config is a person's own business for a session of their own.
    #[gpui::test]
    #[cfg_attr(
        feature = "mac-app-store",
        ignore = "the system's ssh, which reads the config, is not started in this edition"
    )]
    fn a_session_of_ones_own_is_not_asked_about(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let f = Fake::new("own", "remoteforward 2222 [localhost]:22\n");
        let v = open(&f, false, cx);
        assert!(shows(&v, "connected", cx));
    }

    /// Closed or disconnected while ssh is still asked: it never starts.
    #[gpui::test]
    #[cfg_attr(
        feature = "mac-app-store",
        ignore = "the system's ssh, which reads the config, is not started in this edition"
    )]
    fn nothing_starts_after_a_disconnect(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let f = Fake::new("gone", "");
        let hold: &Path = &f.0.join("hold");
        std::fs::write(hold, "").expect("hold");
        let v = open(&f, true, cx);
        cx.run_until_parked();
        assert!(!v.read_with(cx, |v, _| v.exited()));
        v.update(cx, |v, cx| v.disconnect(cx));
        std::fs::remove_file(hold).expect("go on");
        std::thread::sleep(Duration::from_millis(700));
        cx.run_until_parked();
        assert_eq!(f.runs(), 0);
        assert!(v.read_with(cx, |v, _| v.exited()));
    }
}
